#!/usr/bin/env bash
# Fake claude binary for tests.
#
# Controlled by environment variables:
#   FAKE_CLAUDE_OUTPUT      - text to return (default: "fake response")
#   FAKE_CLAUDE_EXIT_CODE   - exit code to return (default: 0)
#   FAKE_CLAUDE_SESSION_ID  - session_id in JSON output (default: "fake-session-id")
#   FAKE_CLAUDE_ERROR_MSG   - error message for stderr on non-zero exit
#   FAKE_CLAUDE_STDOUT_AUTH_ERROR - if set, emit two valid stream events,
#       then a stdout-only authentication error and exit non-zero
#   FAKE_CLAUDE_DELAY       - seconds to sleep before any output (default: 0)
#   FAKE_CLAUDE_COST_USD    - cost in JSON output (default: 0.0)
#   FAKE_CLAUDE_NUM_TURNS   - num_turns in JSON output (default: 1)
#   FAKE_CLAUDE_FORKED_SESSION_ID - session_id when --fork-session is present
#   FAKE_CLAUDE_OUTPUT_BYTES - if >0, OUTPUT becomes this many 'x' bytes,
#       generated in-process. Use for large-output tests: passing a big
#       string via FAKE_CLAUDE_OUTPUT hits Linux's 128KB per-env-string
#       limit (MAX_ARG_STRLEN) and fails execve with E2BIG.
#   FAKE_CLAUDE_PID_FILE    - if set, write this process's pid there before
#       any delay or output, so tests can observe the process itself
#       (e.g. that dropping an in-flight future kills it).
#   FAKE_CLAUDE_STDIN_CAPTURE_FILE - if set, copy stdin to this file before
#       emitting output.
#   FAKE_CLAUDE_PROBE_FD - if set, report whether this inherited pipe writer
#       is open. In duplex mode, wait for the first prompt before replying.
#   FAKE_CLAUDE_ENV_CAPTURE_FILE - if set, write the results of the environment
#       checks there before any delay or output.
#   FAKE_CLAUDE_ARGV_CAPTURE_FILE - if set, write NUL-separated arguments
#       there before any delay or output, preserving empty arguments.
#   FAKE_CLAUDE_FAIL_ONCE_FILE - if set, create this marker and exit 75 on
#       the first invocation, then succeed on later invocations.
#   FAKE_CLAUDE_GRANDCHILD_PID_FILE - if set, spawn a long-sleeping
#       same-process-group grandchild that records its pid there, to
#       test that cancellation kills the whole group. Written before
#       FAKE_CLAUDE_PID_FILE, so once the pid file exists the
#       grandchild pid is readable too.
#   FAKE_CLAUDE_CALL_LOG    - if set, append one line per invocation, so
#       tests can assert how many processes a helper started.
#   FAKE_CLAUDE_RESULT_JSON - if set, emitted verbatim as the terminal result
#       for json and stream-json output (stream-json prefixes the init line).
#       Synthetic; used for structured-output and malformed-output cases.
#   FAKE_CLAUDE_USAGE_JSON  - if set, raw JSON embedded as the "usage"
#       field of the result output (stream-json result line and json
#       object), e.g. '{"input_tokens":100,"output_tokens":25}'.
#
# Output format is selected by --output-format argument:
#   stream-json  ->  three NDJSON lines (system/assistant/result)
#   json         ->  single JSON object matching QueryResult
#   (none/other) ->  plain text

OUTPUT="${FAKE_CLAUDE_OUTPUT:-fake response}"
EXIT_CODE="${FAKE_CLAUDE_EXIT_CODE:-0}"

# Generate large output in-process rather than passing it through the
# environment (which would exceed Linux's per-env-string limit).
if [[ -n "${FAKE_CLAUDE_OUTPUT_BYTES:-}" && "${FAKE_CLAUDE_OUTPUT_BYTES}" -gt 0 ]]; then
    OUTPUT=$(head -c "$FAKE_CLAUDE_OUTPUT_BYTES" /dev/zero | tr '\0' 'x')
fi
SESSION_ID="${FAKE_CLAUDE_SESSION_ID:-fake-session-id}"
ERROR_MSG="${FAKE_CLAUDE_ERROR_MSG:-command failed}"
DELAY="${FAKE_CLAUDE_DELAY:-0}"
COST_USD="${FAKE_CLAUDE_COST_USD:-0.0}"
NUM_TURNS="${FAKE_CLAUDE_NUM_TURNS:-1}"

# Spawn the grandchild (and wait for its pid to land) before the pid
# file below, so tests that poll for the pid file can rely on the
# grandchild pid being readable as well. Non-interactive bash does not
# create new process groups for background jobs, so the grandchild
# stays in this process's group.
if [[ -n "${FAKE_CLAUDE_GRANDCHILD_PID_FILE:-}" ]]; then
    # bash -c rather than a subshell: $$ inside a subshell still names
    # the parent, and $BASHPID needs bash 4 (macOS ships 3.2).
    bash -c 'echo $$ > "$0"; exec sleep 300' "$FAKE_CLAUDE_GRANDCHILD_PID_FILE" &
    until [[ -s "$FAKE_CLAUDE_GRANDCHILD_PID_FILE" ]]; do sleep 0.01; done
fi

# Record the pid before any delay so tests can watch the process from
# the moment it starts.
if [[ -n "${FAKE_CLAUDE_PID_FILE:-}" ]]; then
    echo $$ > "$FAKE_CLAUDE_PID_FILE"
fi

if [[ -n "${FAKE_CLAUDE_CALL_LOG:-}" ]]; then
    echo invoked >> "$FAKE_CLAUDE_CALL_LOG"
fi

# Capture the actual child environment before the test-only controls below
# can exit. This lets tests verify both successful and retried spawn attempts.
if [[ -n "${FAKE_CLAUDE_ENV_CAPTURE_FILE:-}" ]]; then
    explicit=
    if [[ "${WRAPPER_EXPLICIT:-}" == present ]]; then explicit=present; fi
    printf 'home=%s removed=%s explicit=%s\n' "${HOME+set}" "${WRAPPER_REMOVED+set}" "$explicit" > "$FAKE_CLAUDE_ENV_CAPTURE_FILE"
fi

if [[ -n "${FAKE_CLAUDE_ARGV_CAPTURE_FILE:-}" ]]; then
    printf '%s\0' "$@" > "$FAKE_CLAUDE_ARGV_CAPTURE_FILE"
fi

if [[ -n "${FAKE_CLAUDE_STDIN_CAPTURE_FILE:-}" ]]; then
    cat > "$FAKE_CLAUDE_STDIN_CAPTURE_FILE"
fi

if [[ -n "${FAKE_CLAUDE_FAIL_ONCE_FILE:-}" && ! -e "$FAKE_CLAUDE_FAIL_ONCE_FILE" ]]; then
    : > "$FAKE_CLAUDE_FAIL_ONCE_FILE"
    echo "transient fake failure" >&2
    exit 75
fi

# Optional delay before any output - used to test timeouts.
if [[ "$DELAY" -gt 0 ]]; then
    sleep "$DELAY"
fi

# Deterministic mixed stream failure: valid events remain stream
# callbacks, while the final non-JSON stdout line is an auth diagnostic.
if [[ -n "${FAKE_CLAUDE_STDOUT_AUTH_ERROR:-}" ]]; then
    printf '{"type":"system","subtype":"init","session_id":"%s","tools":[],"mcp_servers":[]}\n' "$SESSION_ID"
    printf '{"type":"assistant","message":{"role":"assistant","content":[]},"session_id":"%s"}\n' "$SESSION_ID"
    printf 'Not authenticated. Run `claude login`.\n'
    exit 1
fi

if [[ "$EXIT_CODE" -ne 0 ]]; then
    echo "$ERROR_MSG" >&2
    exit "$EXIT_CODE"
fi

# Parse --output-format value and detect --fork-session from args
OUTPUT_FORMAT=""
INPUT_FORMAT=""
FORK_SESSION=false
args=("$@")
for i in "${!args[@]}"; do
    if [[ "${args[$i]}" == "--output-format" ]]; then
        OUTPUT_FORMAT="${args[$((i+1))]}"
    fi
    if [[ "${args[$i]}" == --output-format=* ]]; then
        OUTPUT_FORMAT="${args[$i]#--output-format=}"
    fi
    if [[ "${args[$i]}" == "--input-format" ]]; then
        INPUT_FORMAT="${args[$((i+1))]}"
    fi
    if [[ "${args[$i]}" == "--fork-session" ]]; then
        FORK_SESSION=true
    fi
done

if [[ -n "${FAKE_CLAUDE_PROBE_FD:-}" ]]; then
    if { : >&"$FAKE_CLAUDE_PROBE_FD"; } 2>/dev/null; then
        OUTPUT=fd-open
    else
        OUTPUT=fd-closed
    fi
    if [[ "$INPUT_FORMAT" == "stream-json" ]]; then
        IFS= read -r prompt || exit 1
    else
        cat >/dev/null
    fi
fi

# Override session ID when --fork-session is present.
if [[ "$FORK_SESSION" == "true" && -n "$FAKE_CLAUDE_FORKED_SESSION_ID" ]]; then
    SESSION_ID="$FAKE_CLAUDE_FORKED_SESSION_ID"
fi

# Optional usage object appended to the result output.
USAGE_FIELD=""
if [[ -n "${FAKE_CLAUDE_USAGE_JSON:-}" ]]; then
    USAGE_FIELD=",\"usage\":${FAKE_CLAUDE_USAGE_JSON}"
fi

if [[ -n "${FAKE_CLAUDE_RESULT_JSON:-}" && ( "$OUTPUT_FORMAT" == "json" || "$OUTPUT_FORMAT" == "stream-json" ) ]]; then
    if [[ "$OUTPUT_FORMAT" == "stream-json" ]]; then
        printf '{"type":"system","subtype":"init","session_id":"%s","tools":[],"mcp_servers":[]}\n' "$SESSION_ID"
    fi
    printf '%s\n' "$FAKE_CLAUDE_RESULT_JSON"
elif [[ "$OUTPUT_FORMAT" == "stream-json" ]]; then
    # Emit NDJSON matching real claude's stream-json format.
    # Escape the output for safe embedding in a JSON string value.
    ESCAPED_OUTPUT=$(printf '%s' "$OUTPUT" | sed 's/\\/\\\\/g; s/"/\\"/g; s/	/\\t/g')
    printf '{"type":"system","subtype":"init","session_id":"%s","tools":[],"mcp_servers":[]}\n' "$SESSION_ID"
    printf '{"type":"assistant","message":{"id":"msg_fake","type":"message","role":"assistant","content":[{"type":"text","text":"%s"}],"model":"claude-fake","stop_reason":"end_turn","stop_sequence":null,"usage":{"input_tokens":5,"output_tokens":3}},"session_id":"%s"}\n' "$ESCAPED_OUTPUT" "$SESSION_ID"
    printf '{"type":"result","subtype":"success","result":"%s","session_id":"%s","total_cost_usd":%s,"num_turns":%s,"is_error":false%s}\n' "$ESCAPED_OUTPUT" "$SESSION_ID" "$COST_USD" "$NUM_TURNS" "$USAGE_FIELD"
elif [[ "$OUTPUT_FORMAT" == "json" ]]; then
    # Emit a single JSON object matching QueryResult.
    ESCAPED_OUTPUT=$(printf '%s' "$OUTPUT" | sed 's/\\/\\\\/g; s/"/\\"/g; s/	/\\t/g')
    printf '{"result":"%s","session_id":"%s","total_cost_usd":%s,"num_turns":%s,"is_error":false%s}\n' "$ESCAPED_OUTPUT" "$SESSION_ID" "$COST_USD" "$NUM_TURNS" "$USAGE_FIELD"
else
    # Plain text.
    printf '%s\n' "$OUTPUT"
fi

exit 0

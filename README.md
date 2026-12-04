# claude-wrapper

A type-safe Rust wrapper around the Claude Code CLI.

[![Crates.io](https://img.shields.io/crates/v/claude-wrapper.svg)](https://crates.io/crates/claude-wrapper)
[![Documentation](https://docs.rs/claude-wrapper/badge.svg)](https://docs.rs/claude-wrapper)
[![CI](https://github.com/joshrotenberg/claude-wrapper/actions/workflows/ci.yml/badge.svg)](https://github.com/joshrotenberg/claude-wrapper/actions/workflows/ci.yml)
[![License](https://img.shields.io/crates/l/claude-wrapper.svg)](LICENSE-MIT)

## Overview

`claude-wrapper` gives you a builder-pattern interface for the `claude`
CLI. Each subcommand is a typed builder that produces a typed output.
The design follows the same shape as
[`docker-wrapper`](https://crates.io/crates/docker-wrapper) and
[`terraform-wrapper`](https://crates.io/crates/terraform-wrapper).

Features:

- Full coverage of `claude -p` via `QueryCommand`
- Async (tokio) and blocking (`std::thread` + `wait-timeout`) APIs behind feature flags
- Long-lived `DuplexSession` for hosts (IDE backends, daemons, agent servers, chat UIs): one `claude` subprocess held open across turns, mid-turn interrupts, mid-turn permission decisions, broadcast event subscribers
- Transient `Session` for short-lived processes (CLIs, build scripts, batch jobs): subprocess-per-turn with `--resume` continuity, cumulative cost + history, optional `BudgetTracker` hard-stops, streaming
- `Conversation` for host-side history/cost/budget bookkeeping over a `DuplexSession`
- NDJSON streaming events (`stream_query` / `stream_query_sync`)
- Typed tool-permission patterns (`ToolPattern`)
- Read-side introspection of Claude Code's on-disk state without spawning the CLI: session history, agents, skills, custom commands, settings, background jobs, worktrees
- MCP server management: list, get, add, add-json, remove, add-from-desktop, login, logout, serve, reset-project-choices
- Plugin and marketplace subcommands
- Other subcommands: `doctor`, `install`, `update`, `project purge`, `auto-mode`, and `ultrareview` (cloud-hosted multi-agent code review)
- Auth: `status`, `login`, `logout`, `setup-token`
- `McpConfigBuilder` for programmatic `.mcp.json` generation (with optional tempfile backing)
- Retry policy with fixed or exponential backoff
- Opt-in `DangerousClient` for bypass-permissions mode (env-var gated)
- `RawCommand` escape hatch for subcommands not yet wrapped

## Installation

```bash
cargo add claude-wrapper
```

Default features: `["async", "json", "tempfile"]`. To drop `tokio`
entirely for a sync-only build:

```toml
claude-wrapper = { version = "0.13", default-features = false, features = ["json", "sync"] }
```

## Quick start (async)

```rust
use claude_wrapper::{Claude, QueryCommand};

#[tokio::main]
async fn main() -> claude_wrapper::Result<()> {
    let claude = Claude::builder().build()?;
    let output = QueryCommand::new("explain this error: file not found")
        .model("sonnet")
        .execute(&claude)
        .await?;
    println!("{}", output.stdout);
    Ok(())
}
```

## Quick start (sync)

Enable the `sync` feature and `use ClaudeCommandSyncExt`:

```rust
use claude_wrapper::{Claude, ClaudeCommandSyncExt, QueryCommand};

fn main() -> claude_wrapper::Result<()> {
    let claude = Claude::builder().build()?;
    let output = QueryCommand::new("explain this error")
        .model("sonnet")
        .execute_sync(&claude)?;
    println!("{}", output.stdout);
    Ok(())
}
```

The sync API uses `std::process::Command` plus `wait-timeout` for the
SIGKILL-on-deadline path, with dedicated reader threads for stdout and
stderr so the child never blocks on pipe-buffer backpressure. It matches
the async version's behaviour feature-for-feature (timeouts, retries,
large-output drain, non-`Send` handlers for streaming).

## Two-layer builder

The `Claude` client holds shared configuration (binary path,
environment, timeout, default retry policy). Command builders hold
per-invocation options and call `execute(&claude)` (or `execute_sync`).

```rust
let claude = Claude::builder()
    .env("AWS_REGION", "us-west-2")
    .timeout_secs(300)
    .retry(RetryPolicy::new().max_attempts(3).exponential())
    .build()?;
```

`Claude` options:

- `binary()` -- path to the `claude` binary (auto-detected from PATH by default)
- `working_dir()` / `with_working_dir()` -- working directory for commands
- `env()` / `envs()` -- environment variables applied to every command
- `clear_env()` -- clear inherited child environment before applying `env()` / `envs()`
- `arg()` -- global arg applied before every subcommand
- `timeout_secs()` / `timeout()` -- command timeout (no default)
- `retry()` -- default `RetryPolicy` applied to every command
- `process_group()` -- isolate each child in its own Unix process group (enabled by default)
- `kill_grace()` -- optional grace before SIGKILL on awaited shutdown paths
- `termination_signal()` -- SIGTERM (default) or opt-in SIGINT during that grace
- `output_limit()` -- byte ceiling on captured stdout and stderr (no default)

`Claude` also exposes:

- `cli_version()` / `cli_version_sync()` -- parsed `CliVersion`
- `check_version()` / `check_version_sync()` -- assert a minimum version

### Inherited file descriptors

On macOS and iOS, the wrapper uses fork and exec and marks inherited file
descriptors close-on-exec in the child before exec. Rust creates pipes and sets
their close-on-exec flags in separate calls on these targets. The hook prevents
one wrapper child from keeping another child's pipe open across exec and
delaying EOF.

The scan covers descriptors from 3 up to the lower of the soft open-file limit
and 65,536, exclusive. A descriptor in that range is excluded even if the
embedding program deliberately made it inheritable. Descriptors at or above
the bound can still be inherited. Children the embedding program starts
directly are outside this coverage. Spawn behavior on other targets is
unchanged.

### Awaited cancellation

`QueryCommand::execute_cancellable` and `execute_json_cancellable` accept any
future that resolves to `()`. When it resolves, the wrapper terminates the
owned process group and reaps the direct child before returning
`Error::Cancelled`. A configured timeout uses the same settlement path.

Dropping an ordinary execute future still triggers immediate process-group
cleanup, but a destructor cannot wait for reaping. Use the cancellable methods
when the caller needs terminal settlement before it records a run as stopped.

To let the CLI cancel its detached tools before escalation, opt into SIGINT
and a short grace period:

```rust
use claude_wrapper::{Claude, TerminationSignal};
use std::time::Duration;

let claude = Claude::builder()
    .termination_signal(TerminationSignal::Interrupt)
    .kill_grace(Duration::from_secs(2))
    .build()?;
```

Awaited shutdown drains and discards output with bounded buffers during the
full grace, then sends SIGKILL to the owned group and reaps the direct child.
Cancellation and timeout keep their original error even if the CLI exits
successfully during cleanup. This also applies to blocking timeouts, streaming,
and duplex shutdown overruns; `DuplexSession::interrupt()` remains a protocol
request, separate from process termination.

The defaults are unchanged: no grace means immediate SIGKILL. The soft signal
and grace apply only to owned Unix process groups. With `process_group(false)`
or on other platforms, shutdown kills only the direct child. Dropping a future
always uses immediate hard cleanup. Descendants that leave the owned group
require cooperative cleanup by the CLI; the wrapper cannot guarantee their
termination.

For duplex graceful shutdown on Linux, Android, Apple platforms, FreeBSD,
DragonFly, NetBSD, and OpenBSD, the wrapper observes native exit without reaping,
stops the remaining owned group, then reaps the child. Unlike earlier versions,
even a successful native exit now stops same-group descendants: the default is
immediate SIGKILL; `kill_grace` opts into the configured soft signal followed by
the full grace and SIGKILL. The child keeps its natural exit status, and its group
identity remains reserved until the last signal. Once native exit is observed,
cleanup grace cannot trigger a new operation timeout; an already-expired deadline
still takes precedence over native status.

A configured grace adds time even when only the exited leader remains. A
successful `close()` establishes direct-child settlement and completion of this
signaling sequence, not an inventory proving all descendants are gone. Stopped
orphan descendants may appear as zombies until the system reaps them. Descendants
that leave the group, and abrupt controller death (including SIGKILL), are outside
this contract. The runtime must retain exclusive ownership of reaping its child;
external waiters or automatic SIGCHLD reaping are not supported. Other platforms
and `process_group(false)` retain direct-child-only graceful cleanup. A failure
to observe exit without reaping is reported as an error, rather than silently
weakening the group-cleanup contract.
An observation error starts the configured stop sequence immediately rather than
waiting out the graceful EOF budget, including when a sandbox blocks `waitid`.

### Bounded output capture

A buffered run reads the child's stdout and stderr to EOF, so peak memory is
whatever the CLI decides to print. `output_limit()` sets a ceiling:

```rust
let claude = Claude::builder()
    .output_limit(4 * 1024 * 1024)
    .build()?;
```

The ceiling applies to each stream independently, so the pair holds at most
twice the configured bytes. Reaching it terminates the child's process group
(honoring `kill_grace`), reaps the direct child, and returns
`Error::OutputLimitExceeded { stream, limit_bytes }` naming which stream ran
over. It is not a truncated success: a caller can tell a complete answer from
one that exceeded what it agreed to hold. Output captured before the ceiling
tripped is logged at warn rather than returned.

There is no default ceiling. With `output_limit()` unset, capture behavior is
unchanged.

This bounds the buffered paths (`execute`, `execute_json`, and their
cancellable and blocking forms). Streaming runs deliver events as they arrive
and are unaffected.

### Child environment policy

Children inherit the parent process environment by default for compatibility.
Hosts that need an explicitly constructed environment can opt into clearing it:

```rust
let claude = Claude::builder()
    .clear_env()
    .env("PATH", "/usr/local/bin:/usr/bin:/bin")
    .env("LANG", "C.UTF-8")
    .env("CLAUDE_CONFIG_DIR", "/srv/claude/config")
    .build()?;
```

`clear_env()` is call-order independent: explicit entries survive whether
`env()` / `envs()` appear before or after it. Every buffered, stdin, timeout,
retry, streaming, sync, and duplex child uses the same policy.

Clearing the environment controls only what the direct Claude CLI child
inherits. It is not operating-system or process isolation. A same-UID child
may still read accessible files or inspect other processes where the OS
permits it. Callers are responsible for choosing the minimal `PATH`, locale,
config-home, credential, proxy, Git, and SSH entries appropriate for their
deployment.

## Command builders

| Category | Builders |
|---|---|
| Query | `QueryCommand` |
| MCP | `McpListCommand`, `McpGetCommand`, `McpAddCommand`, `McpAddJsonCommand`, `McpRemoveCommand`, `McpAddFromDesktopCommand`, `McpLoginCommand`, `McpLogoutCommand`, `McpServeCommand`, `McpResetProjectChoicesCommand` |
| Plugins | `PluginListCommand`, `PluginInstallCommand`, `PluginUninstallCommand`, `PluginEnableCommand`, `PluginDisableCommand`, `PluginUpdateCommand`, `PluginValidateCommand`, `PluginDetailsCommand`, `PluginPruneCommand`, `PluginTagCommand` |
| Marketplace | `MarketplaceListCommand`, `MarketplaceAddCommand`, `MarketplaceRemoveCommand`, `MarketplaceUpdateCommand` |
| Auth | `AuthStatusCommand`, `AuthLoginCommand`, `AuthLogoutCommand`, `SetupTokenCommand` |
| Auto-mode | `AutoModeConfigCommand`, `AutoModeDefaultsCommand`, `AutoModeCritiqueCommand` |
| Lifecycle | `InstallCommand`, `UpdateCommand`, `ProjectPurgeCommand` |
| Review | `UltrareviewCommand` |
| Misc | `VersionCommand`, `DoctorCommand`, `AgentsCommand`, `RawCommand` |

Every builder implements `ClaudeCommand` (`args()`, async `execute`).
With the `sync` feature, `ClaudeCommandSyncExt` provides a blanket
`execute_sync` on every command that returns `CommandOutput`.
`QueryCommand` additionally has inherent `execute_sync` /
`execute_json_sync` that honour the retry policy;
`AuthStatusCommand` has `execute_json_sync`.

## QueryCommand

Full coverage of `claude -p`. The common options:

| Method | CLI flag | Purpose |
|---|---|---|
| `model()` | `--model` | Model alias or full ID |
| `system_prompt()` / `append_system_prompt()` | `--system-prompt` / `--append-system-prompt` | Override or extend the system prompt |
| `output_format()` | `--output-format` | `text`, `json`, `stream-json` |
| `effort()` | `--effort` | `low`, `medium`, `high` |
| `max_turns()` | `--max-turns` | Turn cap |
| `max_budget_usd()` | `--max-budget-usd` | Per-call spend cap (CLI-side) |
| `permission_mode()` | `--permission-mode` | `default`, `acceptEdits`, `dontAsk`, `plan`, `auto` |
| `allowed_tool()` / `allowed_tools()` / `disallowed_tool()` / `disallowed_tools()` | tool filter flags | Allow/deny tool patterns |
| `mcp_config()` / `strict_mcp_config()` | `--mcp-config` / `--strict-mcp-config` | MCP server config |
| `json_schema()` | `--json-schema` | Structured output validation |
| `agent()` / `agents_json()` | `--agent` / `--agents` | Agent or custom agents JSON |
| `no_session_persistence()` | `--no-session-persistence` | Don't save the session to disk |
| `input_format()` / `include_partial_messages()` | `--input-format` / `--include-partial-messages` | Input/streaming shape |
| `settings()` / `fallback_model()` / `add_dir()` / `file()` | various | Misc per-turn knobs |
| `retry()` | (client-side) | Per-command retry override |
| `extra_arg()` / `extra_args()` | raw CLI arguments | Unvalidated options for this query |

Use `extra_arg` / `extra_args` for provider options that need to pass through
unchanged. Each value is one argument, including values containing spaces;
the wrapper does not invoke a shell. Repeated calls append in order, after
generated options and before `--` and the prompt. With `prompt_via_stdin(true)`,
they are the final arguments and the prompt is still sent through stdin.

```rust
let cmd = QueryCommand::new("summarize the project")
    .model("sonnet")
    .extra_args(["--plugin-dir", "/path with spaces/plugins"])
    .extra_arg("--brief")
    .prompt_via_stdin(true);
```

Passthrough arguments are not validated, including conflicts with typed
options. The Claude CLI determines how duplicate or unsupported flags behave.
Frontends that depend on a specific input or output format should reject
conflicting passthrough options themselves. Use `ClaudeBuilder::arg` when an
argument should apply to every command instead.

Raw session flags (prefer `Session` for multi-turn):

| Method | CLI flag |
|---|---|
| `continue_session()` | `--continue` |
| `resume()` | `--resume` |
| `session_id()` | `--session-id` |
| `fork_session()` | `--fork-session` |

Bypass-permissions mode is **only** available via
[`DangerousClient`](#dangerous-bypass-mode); see below.

### JSON output

```rust
let result = QueryCommand::new("generate a user struct")
    .output_format(OutputFormat::Json)
    .json_schema(r#"{"type":"object","properties":{"id":{"type":"integer"}}}"#)
    .execute_json(&claude)
    .await?;
println!("{}", result.result);
println!("cost: ${:.4}", result.cost_usd.unwrap_or(0.0));
```

With `--json-schema`, the validated object arrives as `structured_output`.
Decode it into your own type with `decode_structured`, which never runs the
CLI again. `TurnResult::decode_structured` does the same for a duplex turn.

```rust
#[derive(serde::Deserialize)]
struct User { id: u64 }

let user: User = result.decode_structured()?;
```

An error result (`is_error: true`) is `StructuredOutputError::NativeError` even
when it carries a partial object. Absent or `null` output, a non-object value
and a type mismatch are separate variants. The CLI enforces the schema; the
crate does not re-validate the object against it.

### Tool permissions

Use `ToolPattern` for first-class, validated patterns:

```rust
use claude_wrapper::{QueryCommand, ToolPattern};

let cmd = QueryCommand::new("review src/main.rs")
    .allowed_tool(ToolPattern::tool("Read"))
    .allowed_tool(ToolPattern::tool_with_args("Bash", "git log:*"))
    .allowed_tool(ToolPattern::all("Write"))
    .allowed_tool(ToolPattern::mcp("my-server", "*"))
    .disallowed_tool(ToolPattern::tool_with_args("Bash", "rm*"));
```

Bare strings still work via `From<&str>`:

```rust
let cmd = QueryCommand::new("review").allowed_tools(["Read", "Bash(git log:*)"]);
```

`ToolPattern::parse(s)` validates shape (balanced parens, no comma,
non-empty name) and returns a typed `PatternError` on malformed input.

## Multi-turn conversations

Two shapes for multi-turn work, each suited to a different process
model. Pick `DuplexSession` if you can keep a `claude` subprocess
open for the lifetime of the conversation (IDE backends, daemons,
agent servers, chat UIs). Pick `Session` if your process is
short-lived and conversation continuity is the main thing you need
(CLIs, build scripts, batch jobs, lambdas).

| | `DuplexSession` | `Session` |
|---|---|---|
| Process model | one child held open across turns | new subprocess per turn, `--resume` continuity |
| Mid-turn interrupt | yes (`interrupt()`) | no (only `child.kill()` via SIGKILL) |
| Mid-turn permission prompts | yes (`PermissionHandler`) | no |
| Broadcast event subscribers | yes (`subscribe()`) | no (per-turn streaming via `stream_query`) |
| Built-in cost / history tracking | via `Conversation` (`TurnResult` reports the session's running total) | yes (`total_cost_usd`, `history`, `BudgetTracker`) |
| Right for | long-running hosts | short-lived processes |

### `DuplexSession` (recommended for long-running hosts)

Holds one `claude` subprocess open in stream-json duplex mode for
the duration of a conversation. User messages go in over stdin,
NDJSON events come back over stdout. Subscribe to the event stream
for token-by-token UI updates, answer permission prompts via an
async callback, and cancel a turn cleanly with `interrupt()`.

```rust
use claude_wrapper::Claude;
use claude_wrapper::duplex::{DuplexOptions, DuplexSession, InboundEvent};

let claude = Claude::builder().build()?;
let session = DuplexSession::spawn(
    &claude,
    DuplexOptions::default().model("haiku"),
).await?;

let mut events = session.subscribe();
let turn = session.send("what's 2 + 2?").await?;

while let Ok(event) = events.try_recv() {
    if let InboundEvent::Assistant(_) = event {
        // partial or complete assistant message
    }
}

println!("answer: {}", turn.result_text().unwrap_or(""));
session.close().await?;
```

See the [`duplex` module docs](https://docs.rs/claude-wrapper/latest/claude_wrapper/duplex/index.html)
for `interrupt()`, `respond_to_permission()`, and the full surface.

### `Session` (for short-lived processes)

Spawns a transient subprocess per turn and threads `session_id`
across them via `--resume`. Tracks history, cumulative cost, and
integrates with `BudgetTracker` for hard-stop ceilings. The right
fit when each turn can stand on its own and the host process
isn't long-lived.

```rust
use std::sync::Arc;
use claude_wrapper::{Claude, QueryCommand};
use claude_wrapper::session::Session;

let claude = Arc::new(Claude::builder().build()?);
let mut session = Session::new(Arc::clone(&claude));

let first = session.send("what's 2 + 2?").await?;
let second = session
    .execute(QueryCommand::new("explain").model("opus"))
    .await?;

println!("cost: ${:.4}", session.total_cost_usd());
println!("turns: {}", session.total_turns());
```

Resume an existing session:

```rust
let mut resumed = Session::resume(claude, "sess-abc123");
let next = resumed.send("pick up where we left off").await?;
```

`Session` is `Send + Sync`, holds `Arc<Claude>`, and can move
between tasks or sit in long-lived actor state. Streaming turns
use `Session::stream` / `Session::stream_execute` and capture the
session id from the first event that carries one -- persisted even
if the stream errors partway through.

`Session` is currently async-only. Sync callers compose equivalent
state using `execute_sync` / `execute_json_sync` and `BudgetTracker`.

## Budget tracking

Attach a `BudgetTracker` to a session (or share one across several
sessions) to enforce USD ceilings:

```rust
use claude_wrapper::BudgetTracker;

let budget = BudgetTracker::builder()
    .max_usd(5.00)
    .warn_at_usd(4.00)
    .on_warning(|total| eprintln!("warning: ${total:.2} spent"))
    .on_exceeded(|total| eprintln!("budget hit: ${total:.2}"))
    .build();

let mut session = Session::new(claude).with_budget(budget.clone());
session.send("hello").await?;
println!("spent: ${:.4}", budget.total_usd());
println!("remaining: ${:.4}", budget.remaining_usd().unwrap());
```

Callbacks fire exactly once at their thresholds. When `max_usd` is
set, `Session::execute` / `Session::stream_execute` short-circuit with
`Error::BudgetExceeded` before dispatching any turn that would run
with the ceiling already hit -- a hard stop, not just a callback.

Clone a tracker across several sessions to share the running total.
`BudgetTracker` is internally `Arc<Mutex<_>>` so clones are cheap and
the total is coherent.

## Streaming NDJSON

```rust
use claude_wrapper::{Claude, QueryCommand, OutputFormat};
use claude_wrapper::streaming::{StreamEvent, stream_query};

let claude = Claude::builder().build()?;
let cmd = QueryCommand::new("explain quicksort")
    .output_format(OutputFormat::StreamJson);

stream_query(&claude, &cmd, |event: StreamEvent| {
    if event.is_result() {
        println!("result: {}", event.result_text().unwrap_or(""));
        println!("session: {}", event.session_id().unwrap_or(""));
    }
}).await?;
```

Use `stream_query_cancellable` when a host has an explicit stop signal. It
returns only after the owned process group has been terminated and the direct
child reaped. Streaming also honors `QueryCommand::prompt_via_stdin(true)`, so
sensitive prompts do not need to appear in process arguments.

Sync: `stream_query_sync`. The handler runs on the caller's thread, so
it can capture non-`Send` state (`Rc<RefCell<_>>`, etc.).

## On-disk introspection

Read Claude Code's on-disk state under `~/.claude` directly, without
spawning the CLI. Each module exposes a root/loader with `list` / `get`
accessors and returns an empty result when the directory is absent.

| Module | Type | Reads |
|---|---|---|
| `history` | `HistoryRoot` | sessions and transcripts (`projects/<slug>/<id>.jsonl`) |
| `artifacts` | `AgentsRoot` | agent definitions (`agents/<name>.md`) |
| `skills` | `SkillsRoot` | skill definitions (`skills/<name>/SKILL.md`) |
| `commands` | `CommandsRoot` | custom slash commands |
| `settings` | `SettingsLoader` | the four settings layers, merged by precedence |
| `jobs` | `JobsRoot` | background-agent / supervisor state |
| `worktrees` | `WorktreeRoot` | git worktrees for `--worktree` sessions |

```rust
use claude_wrapper::history::HistoryRoot;

let history = HistoryRoot::home()?;
for project in history.list_projects()? {
    println!("{} ({} sessions)", project.decoded_path.display(), project.session_count);
}
```

To follow a running session, `history::read_transcript_from` reads the
records appended since a saved position. `history::read_transcript_chunk`
also limits the size of a read and gives each record's byte offset.
`history::TranscriptLines` reads one line at a time, with its bytes as
written. `HistoryEntry` has typed accessors for message content, prompt
origins, tool calls and results, turn endings, and interruptions.

The `history`, `jobs`, and `settings` modules require the `json`
feature (on by default). See the `inspect_state` example for a tour.

## MCP servers

```rust
// List
McpListCommand::new().execute(&claude).await?;

// HTTP
McpAddCommand::new("sentry", "https://mcp.sentry.dev/mcp")
    .transport(Transport::Http)
    .execute(&claude)
    .await?;

// Stdio
McpAddCommand::new("my-tool", "npx")
    .server_args(["my-mcp-server"])
    .env("API_KEY", "secret")
    .execute(&claude)
    .await?;

// From JSON
McpAddJsonCommand::new("config.json").execute(&claude).await?;

// Remove
McpRemoveCommand::new("old-server").execute(&claude).await?;
```

### Programmatic `.mcp.json`

```rust
use claude_wrapper::McpConfigBuilder;

McpConfigBuilder::new()
    .http_server("hub", "http://127.0.0.1:9090")
    .stdio_server("tool", "npx", ["my-server"])
    .write_to("/tmp/my-project/.mcp.json")?;
```

With the `tempfile` feature (default), `build_temp()` returns a
`TempMcpConfig` that writes to a temp file and deletes it on drop --
useful for one-shot queries.

## Dangerous: bypass mode

`--permission-mode bypassPermissions` is isolated behind
`DangerousClient`, which requires an env-var acknowledgement at
process start:

```rust
use claude_wrapper::{Claude, QueryCommand};
use claude_wrapper::dangerous::DangerousClient;

// Set CLAUDE_WRAPPER_ALLOW_DANGEROUS=1 at process start
let dangerous = DangerousClient::new(Claude::builder().build()?)?;
let output = dangerous
    .query_bypass(QueryCommand::new("do the risky thing"))
    .await?;
```

Construction fails with `Error::DangerousNotAllowed` if the env var is
absent. There is no equivalent on plain `Claude` -- the type-level
isolation is deliberate.

## Retry policy

```rust
use std::time::Duration;
use claude_wrapper::RetryPolicy;

let policy = RetryPolicy::new()
    .max_attempts(3)
    .initial_backoff(Duration::from_secs(1))
    .exponential()
    .retry_on_timeout(true)
    .retry_on_exit_codes([1, 2]);

let claude = Claude::builder().retry(policy).build()?;
```

Retry wraps every `QueryCommand::execute` and `execute_sync` (other
commands don't retry). A per-command override is available via
`QueryCommand::retry(policy)`.

## Execution diagnostics

Normal execution tracing is intended to report operation, argument counts, byte
counts, timing and outcome metadata. Prompts, argument values, native identifiers,
paths, configuration values, process output and rendered errors belong in
caller-controlled command previews, result/error values or explicit native logs.
The wrapper does not install a subscriber. Hosts choose their subscriber and
correlation spans; enabling wrapper tracing must not opt them into content logs.

This contract covers execution, streaming, retries and resident sessions. Read-side
filesystem-inspection modules have separate diagnostics that can include paths and
parse errors; filter those targets when inspecting private local state.


## Error handling

```rust
use claude_wrapper::Error;

match QueryCommand::new("test").execute(&claude).await {
    Ok(output) => println!("{}", output.stdout),
    Err(Error::CommandFailed { stderr, exit_code, .. }) => {
        eprintln!("Command failed (exit {}): {}", exit_code, stderr);
    }
    Err(Error::Timeout { .. }) => eprintln!("Command timed out"),
    Err(Error::BudgetExceeded { total_usd, max_usd }) => {
        eprintln!("Budget ${:.2} / ${:.2}", total_usd, max_usd);
    }
    Err(Error::VersionMismatch { found, minimum }) => {
        eprintln!("Claude CLI {} < required {}", found, minimum);
    }
    Err(e) => eprintln!("Other error: {}", e),
}
```

## Escape hatch: RawCommand

For subcommands not yet wrapped:

```rust
let output = RawCommand::new("custom-subcommand")
    .arg("--unsupported-flag")
    .arg("value")
    .execute(&claude)
    .await?;
```

## Compatible headless options

`QueryCommand` and `DuplexOptions` expose `forward_subagent_text()` for nested
stream-json messages, and `allow_dangerously_skip_permissions()` to make bypass
mode available without enabling it. Both flags are checked at the existing CLI
floor and maximum. Neither is enabled by default; the floor remains 2.1.220.

## Cargo features

| Feature | Default | Purpose |
|---|---|---|
| `async` | yes | tokio-backed async API. Disabling drops tokio from the runtime dep tree. |
| `json` | yes | JSON output parsing (`execute_json`, `StreamEvent`, `Session`, `stream_query`). |
| `tempfile` | yes | `TempMcpConfig` for one-shot MCP config files. |
| `sync` | no | Blocking API: `*_sync` methods on `exec`, `retry`, each command builder, and `Claude`. Pulls in `wait-timeout`. |

Sync-only build with no tokio:

```toml
claude-wrapper = { version = "0.13", default-features = false, features = ["json", "sync"] }
```

## Examples

```bash
cargo run --example oneshot           # Single query
cargo run --example stream_query      # Streaming NDJSON
cargo run --example json_output       # Structured JSON response
cargo run --example mcp_config        # MCP config generation
cargo run --example health_check      # CLI diagnostics
cargo run --example agent_worker      # Agent worker setup
cargo run --example supervised_worker # Restart loop with budget tracking
cargo run --example duplex_chat       # Interactive multi-turn chat (DuplexSession)
cargo run --example duplex_interrupt  # Cancel an in-flight turn
cargo run --example duplex_http_service # One DuplexSession behind HTTP routes
cargo run --example inspect_state --features json # Read on-disk state (no CLI)
```

Most examples use the async API (`--features async`, on by default);
`inspect_state` is read-only and needs just `--features json`.

## Testing

```bash
# Unit + doc tests
cargo test --lib --all-features
cargo test --doc --all-features

# Integration tests against the bundled fake-claude.sh (no real CLI needed)
cargo test --test fake_claude --all-features
cargo test --test fake_claude_sync --all-features

# Sync-only build + tests (no tokio)
cargo test --test fake_claude_sync \
    --no-default-features --features "json,sync"

# Integration tests against a real `claude` binary (requires auth)
cargo test --test integration -- --ignored
```

## Native permission checks

Resident permission handlers run when the CLI asks for approval. Auto-approved
actions can skip the callback; configure an explicit ask rule in `settings()`
for actions that must reach it. Denial and deferred denial are tested with
real Claude 2.1.220 and 2.1.303. These cases keep the resident transport open
and require no injected SDK hook configuration.

Run the focused authenticated checks with:

```sh
cargo test --test integration duplex_native_permission -- --ignored
```

Set `CLAUDE_INTEGRATION_BIN` to test a specific installed CLI. The tests request
a benign Bash file write, always deny it and verify that no file was created.

## License

MIT OR Apache-2.0

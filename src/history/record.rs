//! Typed access to what a transcript record means.
//!
//! Each accessor reads one record and reports what Claude Code wrote.
//! None of them relates records to each other.

use serde_json::Value;

use super::HistoryEntry;

/// Where a prompt came from. See [`HistoryEntry::prompt_origin`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PromptOrigin<'a> {
    /// A person, through the CLI or a host application.
    Human,
    /// A program, through `claude -p` or an SDK.
    Sdk,
    /// A background task reporting its result.
    TaskNotification,
    /// Another agent or Claude Code session.
    Peer,
    /// The agent that started this subagent.
    Coordinator,
    /// A scheduled wakeup.
    Scheduled,
    /// Claude Code or its host, with no more specific origin recorded.
    System,
    /// An origin this crate does not know, as Claude Code wrote it.
    Other(&'a str),
}

impl<'a> PromptOrigin<'a> {
    /// Covers `origin.kind` and the newer `turnOrigin`. They overlap,
    /// but the first joins words with `-` and the second with `_`.
    fn parse(value: &'a str) -> Self {
        match value {
            "human" => Self::Human,
            "sdk" => Self::Sdk,
            "task-notification" | "task_notification" => Self::TaskNotification,
            "peer" => Self::Peer,
            "coordinator" => Self::Coordinator,
            "scheduled" => Self::Scheduled,
            "system" | "host_synthetic" | "auto-continuation" | "auto_continuation" => Self::System,
            other => Self::Other(other),
        }
    }
}

/// One tool call made by the model. See [`HistoryEntry::tool_calls`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ToolCall<'a> {
    /// Identifies the call; [`ToolResult::tool_use_id`] refers to it.
    pub id: &'a str,
    /// Tool name, e.g. `Bash` or `mcp__server__tool`.
    pub name: &'a str,
    /// The arguments, whose shape depends on the tool.
    pub input: &'a Value,
}

/// The result of one tool call. See [`HistoryEntry::tool_results`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ToolResult<'a> {
    /// The [`ToolCall::id`] this answers.
    pub tool_use_id: &'a str,
    /// What the model was given: a string, or an array of content
    /// blocks. [`Self::text`] reads either.
    pub content: &'a Value,
    /// Whether the call failed or was refused.
    pub is_error: bool,
}

impl ToolResult<'_> {
    /// The text of the result, with text blocks joined by newlines.
    /// Empty when the result holds only other content, such as images.
    #[must_use]
    pub fn text(&self) -> String {
        match self.content {
            Value::String(text) => text.clone(),
            Value::Array(blocks) => blocks
                .iter()
                .filter_map(|block| block.get("text")?.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        }
    }
}

/// One block of a message. See [`HistoryEntry::content`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum ContentBlock<'a> {
    /// Text.
    Text(&'a str),
    /// A tool call by the model. Like [`ToolCall`], but also given when a
    /// field is missing.
    #[non_exhaustive]
    ToolCall {
        /// Identifies the call.
        id: Option<&'a str>,
        /// Tool name.
        name: Option<&'a str>,
        /// The arguments.
        input: Option<&'a Value>,
    },
    /// The result of a tool call. Like [`ToolResult`], but also given
    /// without the id of the call.
    #[non_exhaustive]
    ToolResult {
        /// The call this answers.
        tool_use_id: Option<&'a str>,
        /// What the model was given.
        content: &'a Value,
        /// Whether the call failed or was refused.
        is_error: bool,
    },
    /// Any other block, such as thinking or an image, as written.
    Other(&'a Value),
}

impl<'a> ContentBlock<'a> {
    fn parse(block: &'a Value) -> Self {
        let string = |key| block.get(key).and_then(Value::as_str);
        match (string("type"), string("text")) {
            (Some("text"), Some(text)) => Self::Text(text),
            (Some("tool_use"), _) => Self::ToolCall {
                id: string("id"),
                name: string("name"),
                input: block.get("input"),
            },
            (Some("tool_result"), _) => Self::ToolResult {
                tool_use_id: string("tool_use_id"),
                // Absent when the tool returned nothing.
                content: block.get("content").unwrap_or(&Value::Null),
                is_error: block.get("is_error").and_then(Value::as_bool) == Some(true),
            },
            _ => Self::Other(block),
        }
    }
}

/// A sign that a turn ended. See [`HistoryEntry::turn_end`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TurnEnd<'a> {
    /// The model stopped without calling a tool.
    ///
    /// Claude Code writes one record for each content block of a
    /// message and repeats the stop reason on all of them, so one
    /// ending can be reported several times with the same `message_id`,
    /// and the text of the reply can follow the first report.
    Stopped {
        /// The API stop reason, e.g. `end_turn`, `max_tokens`, or
        /// `refusal`.
        reason: &'a str,
        /// Id of the message that ended, when recorded.
        message_id: Option<&'a str>,
    },
    /// The request failed and Claude Code gave up on it.
    Failed {
        /// Claude Code's name for the failure, e.g. `rate_limit`, when
        /// recorded.
        error: Option<&'a str>,
    },
    /// A tool result ended the turn without another model response.
    ToolResult,
    /// The interactive CLI recorded how long the turn took. Written
    /// after one of the other signs, and not by other entrypoints.
    Timed {
        /// Duration of the turn in milliseconds, when recorded.
        duration_ms: Option<u64>,
    },
}

/// A turn that was cut short. See [`HistoryEntry::interruption`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Interruption {
    /// Whether a tool call was running or awaiting permission, rather
    /// than the model responding.
    pub during_tool_use: bool,
    /// Whether Claude Code was shutting down, rather than the user
    /// interrupting.
    pub by_shutdown: bool,
}

impl HistoryEntry {
    /// The working directory recorded on the entry, when present.
    /// Unlike the field on [`Self::User`], this covers every entry
    /// type that records one.
    #[must_use]
    pub fn cwd(&self) -> Option<&str> {
        match self {
            Self::User { cwd, .. } => cwd.as_deref(),
            _ => self.field("cwd")?.as_str(),
        }
    }

    /// The time recorded on the entry, when present. This covers every
    /// entry type.
    #[must_use]
    pub fn timestamp(&self) -> Option<&str> {
        match self {
            Self::User { timestamp, .. } | Self::Assistant { timestamp, .. } => {
                timestamp.as_deref()
            }
            Self::Other { raw, .. } => raw.get("timestamp")?.as_str(),
        }
    }

    /// What the message holds, in order. Empty for an entry without a
    /// message.
    ///
    /// A prompt delivered while a turn was running has no message of its
    /// own, see [`Self::prompt_origin`]. Its content is given the same way.
    ///
    /// ```
    /// use claude_wrapper::history::{ContentBlock, HistoryEntry};
    ///
    /// let line = r#"{"type":"user","message":{"content":"hi"}}"#;
    /// let entry = HistoryEntry::from_line(line)?;
    /// assert_eq!(entry.content().next(), Some(ContentBlock::Text("hi")));
    /// # Ok::<(), serde_json::Error>(())
    /// ```
    pub fn content(&self) -> impl Iterator<Item = ContentBlock<'_>> {
        let content = match self {
            Self::User { message, .. } | Self::Assistant { message, .. } => message.get("content"),
            Self::Other { .. } => self
                .queued_command()
                .and_then(|queued| queued.get("prompt")),
        };
        let text = content.and_then(Value::as_str).map(ContentBlock::Text);
        let blocks = content.and_then(Value::as_array).into_iter().flatten();
        text.into_iter().chain(blocks.map(ContentBlock::parse))
    }

    /// The text of [`Self::content`], with blocks joined by newlines.
    /// `None` when there is none.
    #[must_use]
    pub fn text(&self) -> Option<String> {
        let texts: Vec<_> = self
            .content()
            .filter_map(|block| match block {
                ContentBlock::Text(text) => Some(text),
                _ => None,
            })
            .collect();
        (!texts.is_empty()).then(|| texts.join("\n"))
    }

    /// Id of the model's message, when recorded. Claude Code writes one
    /// entry for each content block, and they share this id.
    #[must_use]
    pub fn message_id(&self) -> Option<&str> {
        self.message()?.get("id")?.as_str()
    }

    /// The API stop reason of the model's message, when recorded. Unlike
    /// [`Self::turn_end`] this covers messages that do not end a turn and
    /// failed requests.
    #[must_use]
    pub fn stop_reason(&self) -> Option<&str> {
        self.message()?.get("stop_reason")?.as_str()
    }

    fn message(&self) -> Option<&Value> {
        match self {
            Self::User { message, .. } | Self::Assistant { message, .. } => Some(message),
            Self::Other { .. } => None,
        }
    }

    /// How Claude Code handles text that was queued while a turn was
    /// running, such as `prompt` or `task-notification`. `None` for any
    /// other entry.
    #[must_use]
    pub fn queued_mode(&self) -> Option<&str> {
        self.queued_command()?.get("commandMode")?.as_str()
    }

    fn queued_command(&self) -> Option<&Value> {
        match self {
            Self::Other { type_tag, raw } if type_tag == "attachment" => raw
                .get("attachment")
                .filter(|attachment| attachment["type"] == "queued_command"),
            _ => None,
        }
    }

    /// Whether the entry is the summary that replaced the conversation
    /// when it was compacted.
    #[must_use]
    pub fn is_compact_summary(&self) -> bool {
        self.field("isCompactSummary").and_then(Value::as_bool) == Some(true)
    }

    /// Where the prompt on this entry came from. `None` when the entry
    /// is not a prompt, or is one whose origin Claude Code did not
    /// record, such as a slash command or the first prompt of a
    /// subagent.
    ///
    /// Complements [`Self::prompt_source`], which is how the prompt
    /// reached the session.
    ///
    /// A prompt delivered while a turn was running is an
    /// [`Self::Other`] entry of type `attachment` rather than a
    /// [`Self::User`] entry. Its text is in `attachment.prompt`.
    ///
    /// ```
    /// use claude_wrapper::history::{HistoryEntry, PromptOrigin};
    ///
    /// let line = r#"{"type":"user","promptSource":"typed","origin":{"kind":"human"},"message":{"role":"user","content":"hi"}}"#;
    /// let entry = HistoryEntry::from_line(line)?;
    /// assert_eq!(entry.prompt_origin(), Some(PromptOrigin::Human));
    /// # Ok::<(), serde_json::Error>(())
    /// ```
    #[must_use]
    pub fn prompt_origin(&self) -> Option<PromptOrigin<'_>> {
        match self {
            Self::User { rest, .. } => {
                if let Some(kind) = rest.get("origin").and_then(origin_kind) {
                    return Some(PromptOrigin::parse(kind));
                }
                // `turnOrigin` is also written on records that are not
                // prompts; `promptSource` is not.
                let source = self.prompt_source()?;
                if let Some(origin) = self.field("turnOrigin").and_then(Value::as_str) {
                    return Some(PromptOrigin::parse(origin));
                }
                Some(match source {
                    "typed" | "queued" | "suggestion_accepted" => PromptOrigin::Human,
                    other => PromptOrigin::parse(other),
                })
            }
            Self::Other { .. } => {
                let attachment = self.queued_command()?;
                if let Some(kind) = attachment.get("origin").and_then(origin_kind) {
                    return Some(PromptOrigin::parse(kind));
                }
                // Older versions record no origin for task notifications.
                let mode = attachment.get("commandMode")?.as_str()?;
                (mode == "task-notification").then_some(PromptOrigin::TaskNotification)
            }
            Self::Assistant { .. } => None,
        }
    }

    /// The tool calls on this entry, in order. Empty for anything but
    /// [`Self::Assistant`].
    ///
    /// ```
    /// use claude_wrapper::history::HistoryEntry;
    ///
    /// let line = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"ls"}}]}}"#;
    /// let entry = HistoryEntry::from_line(line)?;
    /// let call = entry.tool_calls().next().unwrap();
    /// assert_eq!((call.name, call.input["command"].as_str()), ("Bash", Some("ls")));
    /// # Ok::<(), serde_json::Error>(())
    /// ```
    pub fn tool_calls(&self) -> impl Iterator<Item = ToolCall<'_>> {
        let message = match self {
            Self::Assistant { message, .. } => Some(message),
            _ => None,
        };
        blocks(message, "tool_use").filter_map(|block| {
            Some(ToolCall {
                id: block.get("id")?.as_str()?,
                name: block.get("name")?.as_str()?,
                input: block.get("input")?,
            })
        })
    }

    /// The tool results on this entry, in order. Empty for anything but
    /// [`Self::User`], the type Claude Code records results under.
    ///
    /// The structured form some tools also record is available through
    /// [`Self::field`] as `toolUseResult`.
    pub fn tool_results(&self) -> impl Iterator<Item = ToolResult<'_>> {
        let message = match self {
            Self::User { message, .. } => Some(message),
            _ => None,
        };
        blocks(message, "tool_result").filter_map(|block| {
            Some(ToolResult {
                tool_use_id: block.get("tool_use_id")?.as_str()?,
                // Absent when the tool returned nothing.
                content: block.get("content").unwrap_or(&Value::Null),
                is_error: block.get("is_error").and_then(Value::as_bool) == Some(true),
            })
        })
    }

    /// How this entry marks the end of a turn, if it does.
    ///
    /// This reports single records. One turn can produce several signs
    /// of its end, and a stop hook can make the model continue after
    /// one, so deciding where a turn ends is left to the caller. An
    /// interrupted turn may have no sign but [`Self::interruption`].
    #[must_use]
    pub fn turn_end(&self) -> Option<TurnEnd<'_>> {
        let flag = |key| self.field(key).and_then(Value::as_bool) == Some(true);
        match self {
            Self::Assistant { .. } if flag("isApiErrorMessage") => Some(TurnEnd::Failed {
                error: self.field("error").and_then(Value::as_str),
            }),
            Self::Assistant { message, .. } => match message.get("stop_reason")?.as_str()? {
                // The model continues after either of these.
                "tool_use" | "pause_turn" => None,
                reason => Some(TurnEnd::Stopped {
                    reason,
                    message_id: message.get("id").and_then(Value::as_str),
                }),
            },
            Self::User { .. } => flag("toolEndsTurn").then_some(TurnEnd::ToolResult),
            Self::Other { type_tag, raw } => {
                let timed = type_tag == "system" && raw.get("subtype")? == "turn_duration";
                timed.then(|| TurnEnd::Timed {
                    duration_ms: raw.get("durationMs").and_then(Value::as_u64),
                })
            }
        }
    }

    /// The interruption this entry records, if it does.
    #[must_use]
    pub fn interruption(&self) -> Option<Interruption> {
        let Self::User { message, .. } = self else {
            return None;
        };
        // Claude Code records an interruption as a user message with
        // fixed text. A prompt with the same text has a source.
        if self.prompt_source().is_some() {
            return None;
        }
        let [block] = message.get("content")?.as_array()?.as_slice() else {
            return None;
        };
        let during_tool_use = match block.get("text")?.as_str()? {
            "[Request interrupted by user]" => false,
            "[Request interrupted by user for tool use]" => true,
            _ => return None,
        };
        Some(Interruption {
            during_tool_use,
            by_shutdown: self.field("interruptedByShutdown").and_then(Value::as_bool) == Some(true),
        })
    }
}

fn origin_kind(origin: &Value) -> Option<&str> {
    origin.get("kind")?.as_str()
}

/// The content blocks of one type in a message.
fn blocks<'a>(message: Option<&'a Value>, kind: &'static str) -> impl Iterator<Item = &'a Value> {
    message
        .and_then(|message| message.get("content")?.as_array())
        .into_iter()
        .flatten()
        .filter(move |block| block.get("type").and_then(Value::as_str) == Some(kind))
}

// Readings of ordinary records are covered by `tests/transcripts.rs`.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_with_the_interruption_text_is_not_an_interruption() {
        let line = r#"{"type":"user","promptSource":"typed","message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#;
        let entry = HistoryEntry::from_line(line).unwrap();
        assert_eq!(entry.interruption(), None);
        assert_eq!(entry.prompt_origin(), Some(PromptOrigin::Human));
    }

    #[test]
    fn an_interruption_by_shutdown_is_marked() {
        let line = r#"{"type":"user","interruptedByShutdown":true,"message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#;
        let entry = HistoryEntry::from_line(line).unwrap();
        assert!(entry.interruption().unwrap().by_shutdown);
    }

    #[test]
    fn an_automatic_continuation_is_from_the_system() {
        for fields in [
            r#""origin":{"kind":"auto-continuation"}"#,
            r#""turnOrigin":"auto_continuation""#,
        ] {
            let line = format!(
                r#"{{"type":"user","promptSource":"sdk",{fields},"message":{{"content":"x"}}}}"#
            );
            let entry = HistoryEntry::from_line(&line).unwrap();
            assert_eq!(entry.prompt_origin(), Some(PromptOrigin::System));
        }
    }

    #[test]
    fn an_unknown_origin_keeps_its_name() {
        let line = r#"{"type":"user","origin":{"kind":"new-kind"},"message":{"content":"x"}}"#;
        let entry = HistoryEntry::from_line(line).unwrap();
        assert_eq!(entry.prompt_origin(), Some(PromptOrigin::Other("new-kind")));
    }

    #[test]
    fn content_has_blocks_without_an_id() {
        let line = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"a"},{"type":"tool_use"},{"type":"tool_result","is_error":true},{"type":"text"},{"type":"text","text":"b"}]}}"#;
        let entry = HistoryEntry::from_line(line).unwrap();
        assert_eq!(
            entry.content().collect::<Vec<_>>(),
            [
                ContentBlock::Text("a"),
                ContentBlock::ToolCall {
                    id: None,
                    name: None,
                    input: None,
                },
                ContentBlock::ToolResult {
                    tool_use_id: None,
                    content: &Value::Null,
                    is_error: true,
                },
                ContentBlock::Other(&serde_json::json!({"type": "text"})),
                ContentBlock::Text("b"),
            ]
        );
        assert_eq!(entry.text().as_deref(), Some("a\nb"));
        assert_eq!(entry.tool_calls().count(), 0);
        assert_eq!((entry.message_id(), entry.stop_reason()), (None, None));
    }

    // No sample transcript has this record.
    #[test]
    fn a_compaction_summary_is_marked() {
        let line = r#"{"type":"user","isCompactSummary":true,"message":{"content":"x"}}"#;
        assert!(HistoryEntry::from_line(line).unwrap().is_compact_summary());
    }

    #[test]
    fn a_result_without_content_has_no_text() {
        let line =
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t"}]}}"#;
        let entry = HistoryEntry::from_line(line).unwrap();
        let result = entry.tool_results().next().unwrap();
        assert_eq!(result.text(), "");
        assert!(!result.is_error);
    }
}

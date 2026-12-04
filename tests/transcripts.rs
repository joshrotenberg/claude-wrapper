//! Reads a sample transcript from each tested CLI version and checks
//! what the typed accessors make of every record.
//!
//! See `tests/fixtures/transcripts/README.md` for how to add a version.

#![cfg(feature = "json")]

use std::path::PathBuf;

use claude_wrapper::history::{
    ContentBlock, HistoryEntry, TranscriptLines, TranscriptPosition, TranscriptRead,
    read_transcript_from,
};
use claude_wrapper::{TESTED_CLI_VERSION_MAX, TESTED_CLI_VERSION_MIN};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/transcripts")
}

/// The versions with a sample transcript.
fn versions() -> Vec<String> {
    let mut versions: Vec<String> = std::fs::read_dir(fixtures())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter_map(|name| name.strip_suffix(".jsonl").map(String::from))
        .collect();
    versions.sort();
    versions
}

fn read(version: &str) -> Vec<HistoryEntry> {
    match read_transcript_from(
        fixtures().join(format!("{version}.jsonl")),
        &TranscriptPosition::default(),
    ) {
        Ok(TranscriptRead::Appended { entries, .. }) => entries,
        other => panic!("{version}: {other:?}"),
    }
}

/// Everything the typed accessors report about one entry.
fn describe(entry: &HistoryEntry) -> String {
    let mut parts = vec![match entry {
        HistoryEntry::User { .. } => "user".to_string(),
        HistoryEntry::Assistant { .. } => "assistant".to_string(),
        HistoryEntry::Other { type_tag, .. } => type_tag.clone(),
    }];
    parts.extend(entry.cwd().map(|cwd| format!("in {cwd}")));
    parts.extend(entry.prompt_origin().map(|o| format!("from {o:?}")));
    parts.extend(
        entry
            .tool_calls()
            .map(|c| format!("call {} {} {}", c.id, c.name, c.input)),
    );
    parts.extend(entry.tool_results().map(|r| {
        let status = if r.is_error { "error" } else { "result" };
        format!("{status} {} {:?}", r.tool_use_id, r.text())
    }));
    parts.extend(entry.turn_end().map(|end| format!("{end:?}")));
    parts.extend(entry.interruption().map(|i| format!("{i:?}")));
    parts.extend(entry.message_id().map(|id| format!("message {id}")));
    parts.extend(entry.stop_reason().map(|reason| format!("stop {reason}")));
    parts.extend(entry.queued_mode().map(|mode| format!("queued {mode}")));
    parts.extend(entry.is_compact_summary().then(|| "summary".into()));
    let content: Vec<_> = entry
        .content()
        .map(|block| match block {
            ContentBlock::Text(text) => format!("{text:?}"),
            ContentBlock::ToolCall { id, .. } => format!("call {}", id.unwrap()),
            ContentBlock::ToolResult { tool_use_id, .. } => {
                format!("result {}", tool_use_id.unwrap())
            }
            ContentBlock::Other(block) => block["type"].to_string(),
            other => panic!("{other:?}"),
        })
        .collect();
    if !content.is_empty() {
        parts.push(format!("content {}", content.join(", ")));
    }
    parts.join(" | ")
}

#[test]
fn every_record_reads_as_expected() {
    for version in versions() {
        let expected = fixtures().join(format!("{version}.expected.txt"));
        let expected = std::fs::read_to_string(&expected)
            .unwrap_or_else(|e| panic!("{}: {e}", expected.display()));
        let actual: Vec<String> = read(&version).iter().map(describe).collect();
        assert_eq!(
            actual,
            expected.lines().collect::<Vec<_>>(),
            "{version} reads as:\n{}",
            actual.join("\n")
        );
    }
}

#[test]
fn lines_have_the_bytes_and_the_entry_of_each_record() {
    for version in versions() {
        let path = fixtures().join(format!("{version}.jsonl"));
        let contents = std::fs::read(&path).unwrap();
        let mut entries = Vec::new();
        for line in TranscriptLines::at_offset(&path, 0).unwrap() {
            let line = line.unwrap();
            let start = line.offset as usize;
            assert_eq!(line.bytes, contents[start..start + line.bytes.len()]);
            entries.push(line.entry().unwrap());
        }
        assert_eq!(format!("{entries:?}"), format!("{:?}", read(&version)));
        assert!(entries.iter().any(|entry| entry.timestamp().is_some()));
    }
}

#[test]
fn fixtures_record_the_version_they_are_named_for() {
    for version in versions() {
        for entry in read(&version) {
            if let Some(recorded) = entry.field("version") {
                assert_eq!(recorded, &version);
            }
        }
    }
}

/// Raising a tested bound requires a transcript from the new version.
#[test]
fn every_tested_version_has_a_fixture() {
    let versions = versions();
    for bound in [TESTED_CLI_VERSION_MIN, TESTED_CLI_VERSION_MAX] {
        assert!(
            versions.contains(&bound.to_string()),
            "no sample transcript for tested CLI version {bound}; \
             see tests/fixtures/transcripts/README.md"
        );
    }
}

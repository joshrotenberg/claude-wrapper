//! Reading a transcript from a saved position.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{HistoryEntry, parse_entry};
use crate::error::Result;

/// How many bytes before a position its checksum covers. Long enough
/// to take in the uuid and timestamp of the last record read, which
/// Claude Code writes after the message.
const CHECKED_BYTES: u64 = 4096;

/// A place in a transcript to continue reading from. The default is
/// the start of the file.
///
/// Serializable, so a tool can save it and continue after a restart.
/// Besides the byte offset it holds a checksum of the bytes just
/// before that offset, which is how [`read_transcript_from`] notices a
/// replaced file. Treat the serialized form as opaque.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptPosition {
    offset: u64,
    checksum: u32,
}

impl TranscriptPosition {
    /// The byte offset of the next record to read.
    #[must_use]
    pub fn offset(&self) -> u64 {
        self.offset
    }
}

/// The outcome of [`read_transcript_from`].
#[derive(Debug, Clone)]
pub enum TranscriptRead {
    /// The file continues from the given position.
    Appended {
        /// Records completed since that position, in file order. Empty
        /// when there is nothing new.
        entries: Vec<HistoryEntry>,
        /// Where the next read continues.
        position: TranscriptPosition,
    },
    /// The file is shorter than the given position. Nothing was read;
    /// start again from [`TranscriptPosition::default`].
    Truncated,
    /// The bytes before the given position are not the ones read
    /// earlier. Nothing was read; start again from
    /// [`TranscriptPosition::default`].
    Replaced,
}

/// Read the records appended to a transcript since `from`.
///
/// Call this repeatedly, passing back the returned position, to follow
/// a running session. Each call reads only new bytes. A last line that
/// Claude Code has not finished writing is left for the next call.
///
/// A complete line that is not valid JSON is skipped with a tracing
/// warning, as in [`HistoryRoot::read_session`]. Errors when the file
/// cannot be read, including when it does not exist.
///
/// [`HistoryRoot::find_session`] gives the path of a session, and
/// [`SubagentSummary::path`] that of a subagent.
///
/// [`HistoryRoot::read_session`]: super::HistoryRoot::read_session
/// [`HistoryRoot::find_session`]: super::HistoryRoot::find_session
/// [`SubagentSummary::path`]: super::SubagentSummary::path
///
/// ```no_run
/// use claude_wrapper::history::{
///     HistoryRoot, TranscriptPosition, TranscriptRead, read_transcript_from,
/// };
///
/// # fn example() -> claude_wrapper::Result<()> {
/// let Some((path, _slug)) = HistoryRoot::home()?.find_session("session-id")? else {
///     return Ok(());
/// };
/// let mut position = TranscriptPosition::default();
/// loop {
///     match read_transcript_from(&path, &position)? {
///         TranscriptRead::Appended { entries, position: next } => {
///             for call in entries.iter().flat_map(|e| e.tool_calls()) {
///                 println!("{}", call.name);
///             }
///             position = next;
///         }
///         TranscriptRead::Truncated | TranscriptRead::Replaced => {
///             position = TranscriptPosition::default();
///             continue;
///         }
///     }
///     std::thread::sleep(std::time::Duration::from_secs(1));
/// }
/// # }
/// ```
pub fn read_transcript_from(
    path: impl AsRef<Path>,
    from: &TranscriptPosition,
) -> Result<TranscriptRead> {
    let path = path.as_ref();
    let mut file = File::open(path)?;
    if file.metadata()?.len() < from.offset {
        return Ok(TranscriptRead::Truncated);
    }
    if checksum_before(&mut file, from.offset)? != from.checksum {
        return Ok(TranscriptRead::Replaced);
    }

    file.seek(SeekFrom::Start(from.offset))?;
    let mut reader = BufReader::new(file);
    let mut offset = from.offset;
    let mut entries = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') {
            break;
        }
        let start = offset;
        offset += read as u64;
        if line.trim_ascii().is_empty() {
            continue;
        }
        // Lossy so that an invalid byte in a string does not lose the record.
        match parse_entry(&String::from_utf8_lossy(&line)) {
            Ok(entry) => entries.push(entry),
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    offset = start,
                    error = %e,
                    "history: skipping malformed line",
                );
            }
        }
    }

    let checksum = checksum_before(&mut reader.into_inner(), offset)?;
    Ok(TranscriptRead::Appended {
        entries,
        position: TranscriptPosition { offset, checksum },
    })
}

/// Checksum of up to [`CHECKED_BYTES`] ending at `offset`. Zero at the
/// start of the file, matching the default position.
///
/// FNV-1a rather than the standard hasher, whose output may change
/// between Rust releases while positions are saved to disk.
fn checksum_before(file: &mut File, offset: u64) -> std::io::Result<u32> {
    if offset == 0 {
        return Ok(0);
    }
    let len = offset.min(CHECKED_BYTES);
    file.seek(SeekFrom::Start(offset - len))?;
    let mut bytes = Vec::new();
    file.take(len).read_to_end(&mut bytes)?;
    Ok(bytes.iter().fold(0x811c_9dc5, |hash, byte| {
        (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
    }))
}

#[cfg(all(test, feature = "tempfile"))]
mod tests {
    use std::fs;
    use std::io::Write;
    use std::path::PathBuf;

    use super::*;

    fn record(uuid: &str) -> String {
        format!("{{\"type\":\"user\",\"uuid\":\"{uuid}\",\"message\":{{}}}}\n")
    }

    fn append(path: &Path, text: &str) {
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    fn transcript(text: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        fs::write(&path, text).unwrap();
        (dir, path)
    }

    /// Read, expecting a continuation, and return the uuids seen.
    fn appended(path: &Path, position: &mut TranscriptPosition) -> Vec<String> {
        match read_transcript_from(path, position).unwrap() {
            TranscriptRead::Appended {
                entries,
                position: next,
            } => {
                *position = next;
                entries
                    .into_iter()
                    .map(|entry| match entry {
                        HistoryEntry::User { uuid, .. } => uuid.unwrap(),
                        other => panic!("unexpected entry {other:?}"),
                    })
                    .collect()
            }
            other => panic!("expected a continuation, got {other:?}"),
        }
    }

    #[test]
    fn continues_from_the_saved_position() {
        let (_dir, path) = transcript(&(record("a") + &record("b")));
        let mut position = TranscriptPosition::default();
        assert_eq!(appended(&path, &mut position), ["a", "b"]);
        assert_eq!(position.offset(), fs::metadata(&path).unwrap().len());
        assert!(appended(&path, &mut position).is_empty());

        let saved = serde_json::to_string(&position).unwrap();
        append(&path, &record("c"));
        let mut position = serde_json::from_str(&saved).unwrap();
        assert_eq!(appended(&path, &mut position), ["c"]);
    }

    #[test]
    fn leaves_an_incomplete_last_line_for_the_next_read() {
        let (_dir, path) = transcript(&record("a"));
        let mut position = TranscriptPosition::default();
        // Split inside a multi-byte character as well as inside a record.
        let next = record("b\u{e9}");
        let (head, tail) = next.as_bytes().split_at(next.find('\u{e9}').unwrap() + 1);
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(head).unwrap();
        assert_eq!(appended(&path, &mut position), ["a"]);
        assert!(appended(&path, &mut position).is_empty());
        file.write_all(tail).unwrap();
        assert_eq!(appended(&path, &mut position), ["b\u{e9}"]);
    }

    #[test]
    fn a_complete_record_without_its_newline_is_incomplete() {
        let (_dir, path) = transcript(record("a").trim_end());
        let mut position = TranscriptPosition::default();
        assert!(appended(&path, &mut position).is_empty());
        assert_eq!(position, TranscriptPosition::default());
        append(&path, "\n");
        assert_eq!(appended(&path, &mut position), ["a"]);
    }

    #[test]
    fn skips_blank_and_malformed_lines() {
        let (_dir, path) = transcript(&(record("a") + "\n{not json\n" + &record("b")));
        let mut position = TranscriptPosition::default();
        assert_eq!(appended(&path, &mut position), ["a", "b"]);
        assert!(appended(&path, &mut position).is_empty());
    }

    #[test]
    fn reports_a_truncated_file() {
        let (_dir, path) = transcript(&(record("a") + &record("b")));
        let mut position = TranscriptPosition::default();
        appended(&path, &mut position);
        fs::write(&path, record("a")).unwrap();
        assert!(matches!(
            read_transcript_from(&path, &position).unwrap(),
            TranscriptRead::Truncated
        ));
    }

    #[test]
    fn reports_a_replaced_file_of_any_sufficient_length() {
        let (_dir, path) = transcript(&record("a"));
        let mut position = TranscriptPosition::default();
        appended(&path, &mut position);
        for replacement in [record("z"), record("z") + &record("b")] {
            fs::write(&path, replacement).unwrap();
            assert!(matches!(
                read_transcript_from(&path, &position).unwrap(),
                TranscriptRead::Replaced
            ));
        }
    }

    #[test]
    fn a_missing_file_is_an_error() {
        let (_dir, path) = transcript("");
        fs::remove_file(&path).unwrap();
        assert!(read_transcript_from(&path, &TranscriptPosition::default()).is_err());
    }

    /// Positions are saved to disk, so the checksum must not change.
    #[test]
    fn the_saved_form_is_stable() {
        let (_dir, path) = transcript("\n");
        let mut position = TranscriptPosition::default();
        appended(&path, &mut position);
        assert_eq!(
            serde_json::to_string(&position).unwrap(),
            r#"{"offset":1,"checksum":252472541}"#
        );
    }
}

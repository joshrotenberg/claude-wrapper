# Sample transcripts

One transcript for each CLI version in the `claude_version` matrix of
`.github/workflows/ci.yml`, read by `tests/transcripts.rs`:

- `<version>.jsonl`: records with the structure that version writes
- `<version>.expected.txt`: what the typed accessors report, one line per record

All content is synthetic. Never copy text, paths, or ids from a real session.

## Adding a version

1. Run a short session with the new version. Use it to compare the structure
   of each kind of record with the newest file here.
2. Copy that file to `<version>.jsonl`, set `version` on each record, and apply
   the differences. Leave out fields the accessors do not read.
3. Run `cargo test --test transcripts`. The failure prints the new readings.
   Check each one, then save them as `<version>.expected.txt`.

## Records taken from nearby versions

No local transcript of the exact version contained these, so their structure
comes from versions on both sides of it:

| Fixture | Records | Observed in |
|---|---|---|
| 2.1.220 | interruption | 2.1.219, 2.1.221 |
| 2.1.321 | interruption | 2.1.317, 2.1.323 |
| 2.1.321 | API error | 2.1.317, 2.1.325 |

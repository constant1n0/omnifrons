//! The little `engram` prints that this adapter reads, and the shape check
//! of the manifest. Parsing is strict: anything that is not exactly the
//! documented shape is unreadable, never a guess.
//!
//! Shapes, from Engram v3.7.2 (`cmd/engram/main.go`):
//! - `engram version` prints `engram <version>\n` (`main.go:924-926`);
//! - `engram sync --status` (local, not cloud) prints `Sync status:` and the
//!   three lines `  Local chunks:    N`, `  Remote chunks:   N` and
//!   `  Pending import:  N` (`main.go:2479-2482`);
//! - `engram sync --project <p>` (local export) prints, after a banner
//!   line, `Created chunk <id>` or `Created <n> chunks (last <id>)`, or
//!   `Nothing new to sync for project "<p>" — all memories already
//!   exported.` (`main.go:2561-2572`), then detail lines this adapter does
//!   not read. The manifest (`internal/sync/sync.go:84-97`) is
//!   `{"version": n, "chunks": [{"id": "<8 hex>", ...}]}`.

use omnifrons_domain::memory_sync::{ChunkId, EngramVersion, ManifestState, SyncStatusCounts};

/// The version in the stdout of `engram version`: exactly one line,
/// `engram <major>.<minor>.<patch>`. A pre-release or build suffix, a missing
/// component and any other line are unreadable.
pub(super) fn parse_version(stdout: &[u8]) -> Option<EngramVersion> {
    let text = std::str::from_utf8(stdout).ok()?;
    let line = text.strip_suffix('\n').unwrap_or(text);
    let number = line.strip_prefix("engram ")?;
    let mut parts = number.split('.');
    let major = component(parts.next()?)?;
    let minor = component(parts.next()?)?;
    let patch = component(parts.next()?)?;
    parts.next().is_none().then_some(EngramVersion {
        major,
        minor,
        patch,
    })
}

/// A version component: ASCII digits only, so no sign, no space.
fn component(text: &str) -> Option<u32> {
    digits(text)?.try_into().ok()
}

/// A count: ASCII digits only.
fn digits(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The counts in the stdout of `engram sync --status`: the header and the
/// three lines, in this order, and nothing else.
pub(super) fn parse_status(stdout: &[u8]) -> Option<SyncStatusCounts> {
    let text = std::str::from_utf8(stdout).ok()?;
    let mut lines = text.strip_suffix('\n').unwrap_or(text).split('\n');
    if lines.next()? != "Sync status:" {
        return None;
    }
    let local_chunks = labelled(lines.next()?, "Local chunks:")?;
    let remote_chunks = labelled(lines.next()?, "Remote chunks:")?;
    let pending_import = labelled(lines.next()?, "Pending import:")?;
    lines.next().is_none().then_some(SyncStatusCounts {
        local_chunks,
        remote_chunks,
        pending_import,
    })
}

/// The count of a `  <label> <spaces><digits>` line.
fn labelled(line: &str, label: &str) -> Option<u64> {
    let rest = line.strip_prefix("  ")?.strip_prefix(label)?;
    let count = rest.trim_start_matches(' ');
    (count.len() < rest.len()).then_some(())?;
    digits(count)
}

/// What an import printed, by the line that answers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ImportPrinted {
    /// `Imported <n> new chunk(s) from .engram/`.
    Imported(u64),
    /// `No new chunks to import.`
    NothingNew,
}

/// The answer of `engram sync --import` (Engram 3.7.2, `cmdSync`): the
/// first line that starts like either documented answer decides. Lines
/// before it (an update banner, a warning) are skipped; a deciding line
/// that is not exactly one of the two answers, or no such line, is `None`,
/// so a malformed answer is never read as a count.
pub(super) fn parse_import(stdout: &[u8]) -> Option<ImportPrinted> {
    let text = std::str::from_utf8(stdout).ok()?;
    let answer = text
        .lines()
        .find(|line| line.starts_with("Imported ") || *line == "No new chunks to import.")?;
    if answer == "No new chunks to import." {
        return Some(ImportPrinted::NothingNew);
    }
    let count = answer
        .strip_prefix("Imported ")?
        .strip_suffix(" new chunk(s) from .engram/")?;
    digits(count).map(ImportPrinted::Imported)
}

/// What an export printed, by its first lines of stdout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ExportPrinted {
    /// `Created chunk <id>` or `Created <n> chunks (last <id>)`.
    Created(ChunkId),
    /// `Nothing new to sync ...`.
    NothingNew,
}

/// The answer of `engram sync --project <p>`: the first line that is not
/// the banner (`Exporting memories for project "<p>"...` and the prompts
/// notice) decides. Anything else is unreadable.
pub(super) fn parse_export(stdout: &[u8], project: &str) -> Option<ExportPrinted> {
    let text = std::str::from_utf8(stdout).ok()?;
    let answer = text
        .lines()
        .find(|line| line.starts_with("Created ") || line.starts_with("Nothing new to sync"))?;
    if let Some(rest) = answer.strip_prefix("Created chunk ") {
        return ChunkId::parse(rest).ok().map(ExportPrinted::Created);
    }
    if let Some(rest) = answer.strip_prefix("Created ") {
        let (count, last) = rest.split_once(" chunks (last ")?;
        digits(count)?;
        return ChunkId::parse(last.strip_suffix(')')?)
            .ok()
            .map(ExportPrinted::Created);
    }
    let expected = format!(
        "Nothing new to sync for project {} \u{2014} all memories already exported.",
        go_quoted(project)
    );
    (answer == expected).then_some(ExportPrinted::NothingNew)
}

/// `project` quoted the way Engram's Go `%q` prints it: in double quotes,
/// with a backslash before a quote or a backslash. Project names never hold
/// control characters (`is_valid_project`); a name Go would escape further
/// does not match, so its answer reads as unreadable, never as nothing new.
fn go_quoted(project: &str) -> String {
    let mut quoted = String::with_capacity(project.len() + 2);
    quoted.push('"');
    for character in project.chars() {
        if matches!(character, '"' | '\\') {
            quoted.push('\\');
        }
        quoted.push(character);
    }
    quoted.push('"');
    quoted
}

/// The chunk ids of the manifest, in file order. An empty or whitespace-only
/// file has none (Engram treats it as absent); anything that is not the
/// documented shape, or an id that is not 8 lowercase hex characters, is
/// `None`.
pub(super) fn manifest_chunk_ids(bytes: &[u8]) -> Option<Vec<ChunkId>> {
    #[derive(serde::Deserialize)]
    struct Manifest {
        chunks: Vec<Entry>,
    }
    #[derive(serde::Deserialize)]
    struct Entry {
        id: String,
    }
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Some(Vec::new());
    }
    let manifest: Manifest = serde_json::from_slice(bytes).ok()?;
    manifest
        .chunks
        .iter()
        .map(|entry| ChunkId::parse(&entry.id).ok())
        .collect()
}

/// Whether the manifest's bytes carry a merge-conflict marker: a line that
/// starts with `<<<<<<<` or `>>>>>>>`, or is exactly `=======`. A marker in
/// the middle of a line (a JSON string) is not one.
pub(super) fn manifest_state(bytes: &[u8]) -> ManifestState {
    let conflicted = bytes.split(|byte| *byte == b'\n').any(|line| {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        line.starts_with(b"<<<<<<<") || line.starts_with(b">>>>>>>") || line == b"======="
    });
    if conflicted {
        ManifestState::Conflicted
    } else {
        ManifestState::Present
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(major: u32, minor: u32, patch: u32) -> EngramVersion {
        EngramVersion {
            major,
            minor,
            patch,
        }
    }

    #[test]
    fn the_version_line_is_strict() {
        assert_eq!(parse_version(b"engram 3.7.2\n"), Some(version(3, 7, 2)));
        assert_eq!(parse_version(b"engram 3.7.2"), Some(version(3, 7, 2)));
        assert_eq!(parse_version(b"engram 10.0.12\n"), Some(version(10, 0, 12)));
        for bad in [
            &b""[..],
            b"\n",
            b"engram\n",
            b"engram 3.7\n",
            b"engram 3.7.2.1\n",
            b"engram 3.7.2-rc1\n",
            b"engram v3.7.2\n",
            b"engram +3.7.2\n",
            b"engram 3..2\n",
            b"engram  3.7.2\n",
            b"Engram 3.7.2\n",
            b"engram 3.7.2\nextra\n",
            b"engram 3.7.2\n\n",
            b"engram 99999999999.0.0\n",
            b"update available\nengram 3.7.2\n",
            b"engram 3.7.\xff\n",
        ] {
            assert_eq!(parse_version(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_import_answer_is_one_of_the_two_documented() {
        assert_eq!(
            parse_import(b"Imported 3 new chunk(s) from .engram/\n  Sessions: 1\n"),
            Some(ImportPrinted::Imported(3))
        );
        assert_eq!(
            parse_import(b"No new chunks to import.\n"),
            Some(ImportPrinted::NothingNew)
        );
        for bad in [
            &b""[..],
            b"\n",
            b"Imported chunks\n",
            b"Imported -1 new chunk(s) from .engram/\n",
            b"Imported 3 new chunk(s)\n",
            b"Imported 3 new chunk(s) from elsewhere/\n",
            b"No new chunks to import\n",
            b"no new chunks to import.\n",
            b"Imported \xff new chunk(s) from .engram/\n",
        ] {
            assert_eq!(parse_import(bad), None, "{bad:?}");
        }
    }

    const STATUS: &[u8] =
        b"Sync status:\n  Local chunks:    4\n  Remote chunks:   6\n  Pending import:  2\n";

    #[test]
    fn the_status_lines_are_strict() {
        assert_eq!(
            parse_status(STATUS),
            Some(SyncStatusCounts {
                local_chunks: 4,
                remote_chunks: 6,
                pending_import: 2,
            })
        );
        for bad in [
            &b""[..],
            b"Sync status:\n",
            b"Cloud sync status (project=\"p\"):\n  Local chunks:    4\n  Remote chunks:   6\n  Pending import:  2\n",
            b"Sync status:\n  Remote chunks:   6\n  Local chunks:    4\n  Pending import:  2\n",
            b"Sync status:\n  Local chunks:    4\n  Remote chunks:   6\n",
            b"Sync status:\n  Local chunks:    4\n  Remote chunks:   6\n  Pending import:  2\n  More: 1\n",
            b"Sync status:\n  Local chunks:    -4\n  Remote chunks:   6\n  Pending import:  2\n",
            b"Sync status:\n  Local chunks:    4x\n  Remote chunks:   6\n  Pending import:  2\n",
            b"Sync status:\n  Local chunks:4\n  Remote chunks:   6\n  Pending import:  2\n",
            b"Sync status:\n  Local chunks:    \n  Remote chunks:   6\n  Pending import:  2\n",
            b"Sync status:\nLocal chunks:    4\n  Remote chunks:   6\n  Pending import:  2\n",
            b"Sync status:\n  Local chunks:    99999999999999999999\n  Remote chunks:   6\n  Pending import:  2\n",
        ] {
            assert_eq!(parse_status(bad), None, "{:?}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn a_marker_starts_a_line_to_count() {
        assert_eq!(manifest_state(b"{}"), ManifestState::Present);
        assert_eq!(manifest_state(b""), ManifestState::Present);
        assert_eq!(
            manifest_state(b"a\n<<<<<<< HEAD\nb"),
            ManifestState::Conflicted
        );
        assert_eq!(manifest_state(b"a\n=======\nb"), ManifestState::Conflicted);
        assert_eq!(manifest_state(b">>>>>>> theirs"), ManifestState::Conflicted);
        assert_eq!(manifest_state(b"a ======= b"), ManifestState::Present);
        assert_eq!(
            manifest_state(b"  <<<<<<< indented"),
            ManifestState::Present
        );
    }

    fn id(text: &str) -> ChunkId {
        ChunkId::parse(text).expect("a chunk id")
    }

    #[test]
    fn the_export_answer_is_strict() {
        let created = b"Exporting memories for project \"p\"...\nPrompts excluded.\nCreated chunk a1b2c3d4\n  Sessions:     1\n";
        assert_eq!(
            parse_export(created, "p"),
            Some(ExportPrinted::Created(id("a1b2c3d4")))
        );
        assert_eq!(
            parse_export(b"Created 3 chunks (last 0123abcd)\n", "p"),
            Some(ExportPrinted::Created(id("0123abcd")))
        );
        let nothing =
            "Nothing new to sync for project \"p\" \u{2014} all memories already exported.\n";
        assert_eq!(
            parse_export(nothing.as_bytes(), "p"),
            Some(ExportPrinted::NothingNew)
        );
        // Engram quotes the project with Go's `%q`: a quote or a backslash in
        // an accepted project name is escaped in its answer.
        let escaped = "Nothing new to sync for project \"a\\\"b\\\\c\" \u{2014} all memories already exported.\n";
        assert_eq!(
            parse_export(escaped.as_bytes(), "a\"b\\c"),
            Some(ExportPrinted::NothingNew)
        );
        for (bad, project) in [
            (&b""[..], "p"),
            (b"Created chunk A1B2C3D4\n", "p"),
            (b"Created chunk a1b2c3\n", "p"),
            (b"Created chunk a1b2c3d4 x\n", "p"),
            (b"Created x chunks (last a1b2c3d4)\n", "p"),
            (b"Created 2 chunks (last a1b2c3d4\n", "p"),
            (b"Done\n", "p"),
            (nothing.as_bytes(), "q"),
        ] {
            assert_eq!(parse_export(bad, project), None, "{bad:?}");
        }
    }

    #[test]
    fn the_manifest_ids_are_read_in_order() {
        assert_eq!(manifest_chunk_ids(b""), Some(vec![]));
        assert_eq!(
            manifest_chunk_ids(b"{\"version\":1,\"chunks\":[]}"),
            Some(vec![])
        );
        assert_eq!(
            manifest_chunk_ids(
                b"{\"version\":2,\"chunks\":[{\"id\":\"a1b2c3d4\",\"memories\":1},{\"id\":\"0123abcd\"}]}"
            ),
            Some(vec![id("a1b2c3d4"), id("0123abcd")])
        );
        for bad in [
            &b"{"[..],
            b"{\"version\":1}",
            b"{\"chunks\":[{\"id\":\"nope\"}]}",
            b"{\"chunks\":[{}]}",
        ] {
            assert_eq!(manifest_chunk_ids(bad), None, "{bad:?}");
        }
    }
}

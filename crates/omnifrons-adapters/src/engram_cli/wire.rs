//! The little `engram` prints that this adapter reads, and the shape check
//! of the manifest. Parsing is strict: anything that is not exactly the
//! documented shape is unreadable, never a guess.
//!
//! Shapes, from Engram v3.7.2 (`cmd/engram/main.go`):
//! - `engram version` prints `engram <version>\n` (`main.go:924-926`);
//! - `engram sync --status` (local, not cloud) prints `Sync status:` and the
//!   three lines `  Local chunks:    N`, `  Remote chunks:   N` and
//!   `  Pending import:  N` (`main.go:2479-2482`).

use omnifrons_domain::memory_sync::{EngramVersion, ManifestState, SyncStatusCounts};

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
}

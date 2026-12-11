//! What the CLI prints that the adapter reads: the streamed listing, the
//! transfer summary, the trash results, and the few stderr texts that tell a
//! failure's kind (L3 in odd/tasks/proton-drive-provider.md).

use serde::Deserialize;

/// The stderr of a missing session (`AuthRequiredError`).
const LOGIN_TEXT: &str = "You need to login first";
/// The stderr of a path segment that does not exist (`ValidationError`).
const NOT_FOUND_TEXT: &str = "Node not found";

/// What a failed call's stderr says, as far as the adapter acts on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
    /// No session: the user has not run `proton-drive auth login`.
    LoggedOut,
    /// A path segment does not exist.
    NotFound,
    /// Anything else: retryable by the user.
    Other,
}

/// Classify `stderr` by its stable texts; the text itself is never kept.
pub(crate) fn classify(stderr: &[u8]) -> Failure {
    let text = String::from_utf8_lossy(stderr);
    if text.contains(LOGIN_TEXT) {
        Failure::LoggedOut
    } else if text.contains(NOT_FOUND_TEXT) {
        Failure::NotFound
    } else {
        Failure::Other
    }
}

/// The summary `upload` and `download` print in JSON mode.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Summary {
    pub transferred_items: u64,
    pub skipped_items: u64,
    pub failed_items: u64,
    #[serde(default)]
    failures: Vec<FailureDetail>,
}

#[derive(Debug, Deserialize)]
struct FailureDetail {
    #[serde(default)]
    error: String,
}

impl Summary {
    /// Whether a failed item failed for want of a session.
    pub(crate) fn failed_for_login(&self) -> bool {
        self.failures
            .iter()
            .any(|failure| failure.error.contains(LOGIN_TEXT))
    }
}

/// The one-line summary, or `None` if `stdout` is not exactly that.
pub(crate) fn parse_summary(stdout: &[u8]) -> Option<Summary> {
    serde_json::from_slice(stdout).ok()
}

/// One entry of a `list` array; only what confirmation reads.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    name: NodeName,
    #[serde(rename = "type")]
    kind: String,
    active_revision: Option<Revision>,
}

/// `{ok: true, value}` or `{ok: false, error}`.
#[derive(Debug, Deserialize)]
struct NodeName {
    ok: bool,
    value: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Revision {
    claimed_size: Option<u64>,
}

/// A parsed folder listing.
#[derive(Debug)]
pub(crate) struct Listing(Vec<Node>);

impl Listing {
    /// Whether the listing has a file named `name` (a readable name, not a
    /// folder) whose active revision claims `size` bytes.
    pub(crate) fn has_file(&self, name: &str, size: u64) -> bool {
        self.0.iter().any(|node| {
            node.name.ok
                && node.name.value.as_deref() == Some(name)
                && node.kind == "file"
                && node
                    .active_revision
                    .as_ref()
                    .and_then(|revision| revision.claimed_size)
                    == Some(size)
        })
    }
}

impl Listing {
    /// How the listing describes the file named `name`.
    pub(crate) fn file(&self, name: &str) -> Option<ListedFile> {
        self.0
            .iter()
            .find(|node| {
                node.name.ok && node.name.value.as_deref() == Some(name) && node.kind == "file"
            })
            .map(|node| ListedFile {
                claimed_size: node
                    .active_revision
                    .as_ref()
                    .and_then(|revision| revision.claimed_size),
            })
    }
}

/// A file a listing shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ListedFile {
    /// The size its active revision claims, when it claims one.
    pub claimed_size: Option<u64>,
}

/// The streamed array exactly as the CLI prints it (`[\n`, items joined by
/// `,\n`, `\n]\n`), or `None` if `stdout` is not a JSON array of entries.
pub(crate) fn parse_listing(stdout: &[u8]) -> Option<Listing> {
    serde_json::from_slice(stdout).ok().map(Listing)
}

#[derive(Debug, Deserialize)]
struct TrashResult {
    ok: bool,
}

/// Whether `trash` reported every node trashed. The command exits 0 even
/// when a node failed, so the results decide.
pub(crate) fn parse_trash(stdout: &[u8]) -> Option<bool> {
    let results: Vec<TrashResult> = serde_json::from_slice(stdout).ok()?;
    Some(!results.is_empty() && results.iter().all(|result| result.ok))
}

#[cfg(test)]
mod tests {
    use super::{Failure, classify, parse_listing, parse_summary, parse_trash};

    #[test]
    fn stderr_is_classified_by_its_stable_texts() {
        assert_eq!(classify(b"You need to login first\n"), Failure::LoggedOut);
        assert_eq!(classify(b"Node not found: Omnifrons"), Failure::NotFound);
        assert_eq!(classify(b"Network request failed"), Failure::Other);
    }

    #[test]
    fn the_listing_is_read_as_the_cli_streams_it() {
        let stdout = b"[\n{\"uid\":\"a\",\"name\":{\"ok\":true,\"value\":\"f\"},\"type\":\"file\",\
            \"activeRevision\":{\"claimedSize\":5,\"claimedDigests\":{\"sha1\":\"x\"}}}\n,\n\
            {\"uid\":\"b\",\"name\":{\"ok\":false,\"error\":{}},\"type\":\"file\"}\n]\n";
        let listing = parse_listing(stdout).expect("a listing");
        assert!(listing.has_file("f", 5));
        assert!(!listing.has_file("f", 6));
        assert!(!listing.has_file("g", 5));
        assert_eq!(
            listing.file("f").map(|file| file.claimed_size),
            Some(Some(5))
        );
        assert!(listing.file("g").is_none());
        assert!(parse_listing(b"[\n\n]\n").is_some());
        assert!(parse_listing(b"not json").is_none());
    }

    #[test]
    fn the_summary_and_trash_results_are_read() {
        let summary = parse_summary(
            br#"{"transferredItems":0,"transferredBytes":0,"skippedItems":0,"failedItems":1,"failures":[{"name":"x","error":"AuthRequiredError: You need to login first"}]}"#,
        )
        .expect("a summary");
        assert_eq!(summary.failed_items, 1);
        assert!(summary.failed_for_login());
        assert_eq!(
            parse_trash(b"[\n{\"uid\":\"a\",\"ok\":true}\n]\n"),
            Some(true)
        );
        assert_eq!(
            parse_trash(b"[\n{\"uid\":\"a\",\"ok\":false}\n]\n"),
            Some(false)
        );
        assert_eq!(parse_trash(b"nope"), None);
    }
}

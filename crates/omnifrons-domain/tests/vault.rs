//! Vault diagnostics (ADR-0003; target-architecture.md invariant 11):
//! unreadable and cloud-only Markdown block, an empty note is a valid local
//! note, and the verdict is ordered deterministically.

use omnifrons_domain::handoff::manifest::RepoPath;
use omnifrons_domain::vault::{
    BlockReason, BlockingEntry, Incomplete, MarkdownEntry, MarkdownState, VaultDiagnostic, evaluate,
};

fn entry(path: &str, state: MarkdownState) -> MarkdownEntry {
    MarkdownEntry {
        path: RepoPath::new(path).expect("valid path"),
        state,
    }
}

fn blocking(path: &str, reason: BlockReason) -> BlockingEntry {
    BlockingEntry {
        path: RepoPath::new(path).expect("valid path"),
        reason,
    }
}

#[test]
fn no_notes_and_only_local_notes_are_clear() {
    assert_eq!(evaluate(Vec::new(), None), VaultDiagnostic::Clear);
    let diagnostic = evaluate(
        [
            entry("a.md", MarkdownState::Local),
            entry("dir/b.markdown", MarkdownState::Local),
        ],
        None,
    );
    assert_eq!(diagnostic, VaultDiagnostic::Clear);
    assert!(diagnostic.is_clear());
}

#[test]
fn an_unreadable_note_blocks_and_is_named() {
    let diagnostic = evaluate(
        [
            entry("ok.md", MarkdownState::Local),
            entry("locked.md", MarkdownState::Unreadable),
        ],
        None,
    );
    assert_eq!(
        diagnostic,
        VaultDiagnostic::Blocked {
            entries: vec![blocking("locked.md", BlockReason::Unreadable)],
            incomplete: None,
        }
    );
    assert!(!diagnostic.is_clear());
}

#[test]
fn a_cloud_only_note_blocks_and_is_named() {
    let diagnostic = evaluate([entry("remote.md", MarkdownState::CloudOnly)], None);
    assert_eq!(
        diagnostic,
        VaultDiagnostic::Blocked {
            entries: vec![blocking("remote.md", BlockReason::CloudOnly)],
            incomplete: None,
        }
    );
}

#[test]
fn blocking_entries_are_sorted_whatever_the_listing_order() {
    let forward = evaluate(
        [
            entry("b/z.md", MarkdownState::CloudOnly),
            entry("a.md", MarkdownState::Unreadable),
            entry("b/a.md", MarkdownState::CloudOnly),
        ],
        None,
    );
    let backward = evaluate(
        [
            entry("b/a.md", MarkdownState::CloudOnly),
            entry("a.md", MarkdownState::Unreadable),
            entry("b/z.md", MarkdownState::CloudOnly),
        ],
        None,
    );
    assert_eq!(forward, backward);
    assert_eq!(
        forward,
        VaultDiagnostic::Blocked {
            entries: vec![
                blocking("a.md", BlockReason::Unreadable),
                blocking("b/a.md", BlockReason::CloudOnly),
                blocking("b/z.md", BlockReason::CloudOnly),
            ],
            incomplete: None,
        }
    );
}

#[test]
fn a_repeated_entry_is_listed_once() {
    let diagnostic = evaluate(
        [
            entry("x.md", MarkdownState::Unreadable),
            entry("x.md", MarkdownState::Unreadable),
        ],
        None,
    );
    assert_eq!(
        diagnostic,
        VaultDiagnostic::Blocked {
            entries: vec![blocking("x.md", BlockReason::Unreadable)],
            incomplete: None,
        }
    );
}

#[test]
fn an_incomplete_listing_blocks_even_with_no_blocking_note() {
    let diagnostic = evaluate(
        [entry("ok.md", MarkdownState::Local)],
        Some(Incomplete::EntryCapReached),
    );
    assert_eq!(
        diagnostic,
        VaultDiagnostic::Blocked {
            entries: Vec::new(),
            incomplete: Some(Incomplete::EntryCapReached),
        }
    );
}

#[test]
fn an_incomplete_listing_keeps_the_blocking_notes_it_did_see() {
    let diagnostic = evaluate(
        [entry("gone.md", MarkdownState::CloudOnly)],
        Some(Incomplete::DirectoryUnreadable),
    );
    assert_eq!(
        diagnostic,
        VaultDiagnostic::Blocked {
            entries: vec![blocking("gone.md", BlockReason::CloudOnly)],
            incomplete: Some(Incomplete::DirectoryUnreadable),
        }
    );
}

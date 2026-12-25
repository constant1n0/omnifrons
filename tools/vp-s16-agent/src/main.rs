//! VP-S16 fixture agent: a tiny ELF the `pty-cli` adapter launches (its
//! `argv_template` is empty, so this fixture never receives arguments in a
//! packaged run) that emits the shared terminal corpus into its terminal and
//! then ignores `SIGTERM` until it is killed, so one launch exercises both
//! halves of the scenario: the normalizer's wire output and the stop path's
//! `killed` escalation.
//!
//! With no arguments the output is byte-for-byte what `fake-agent
//! --pty-corpus` writes (`crates/omnifrons-supervisor/src/bin/fake-agent.rs`
//! (read-only)): the corpus, a newline, then a `corpus-done` line. Both read
//! `omnifrons_app::terminal_normalizer::corpus::bytes`, so the pinned
//! expectations stay shared.
//!
//! `--expected` prints, as one JSON object, what a faithful rendering of
//! that output carries (the same `corpus` module's expected text, actions
//! and drop counts), so the procedure compares against the source of truth
//! instead of a copy of it. Nothing else is read from argv.
//!
//! Not a shell script, for the same reason as `vp-s6-agent`: the Linux
//! launch path execs a sealed memfd, so shebang resolution through it is not
//! something this evidence should rest on.

use std::io::Write as _;
use std::time::Duration;

use omnifrons_app::terminal_normalizer::corpus;
use omnifrons_domain::terminal::TerminalAction;

/// How long this fixture sleeps after emitting the corpus. Self-bounding:
/// a stop that never reaches it still cannot leave an immortal process
/// behind, on this machine or a CI runner.
const MAX_LIFETIME_SECS: u64 = 120;

/// The file this fixture writes its own pid into, relative to its working
/// directory (the workspace the harness picked for this run). Written only
/// once the SIGTERM-ignore disposition is in place, so the procedure that
/// reads it never signals a child that would still have died to SIGTERM.
const PID_FILE_NAME: &str = "vp-s16-agent.pid";

/// The line the corpus is followed by, as `fake-agent --pty-corpus` prints.
const DONE_LINE: &str = "corpus-done";

/// The hyperlink target the corpus carries in its OSC 8 sequence: it must
/// never reach the renderer.
const HYPERLINK_TARGET: &str = "example.invalid";

/// Everything this fixture writes to its terminal in a run: the corpus, a
/// newline (so the corpus's trailing bare ESC meets a newline, the
/// malformed case the pinned drop counts include), then the done line.
fn run_output() -> Vec<u8> {
    let mut out = corpus::bytes();
    out.extend_from_slice(format!("\n{DONE_LINE}\n").as_bytes());
    out
}

/// The `--expected` document.
fn expected_json() -> serde_json::Value {
    let actions: Vec<serde_json::Value> = corpus::expected_actions()
        .into_iter()
        .map(|action| match action {
            TerminalAction::Title(text) => serde_json::json!({"kind": "title", "text": text}),
            TerminalAction::Notification(text) => {
                serde_json::json!({"kind": "notification", "text": text})
            }
        })
        .collect();
    let drops = corpus::expected_drops();
    serde_json::json!({
        "text": format!("{}{DONE_LINE}\n", corpus::expected_text()),
        "actions": actions,
        "drops": {
            "layout": drops.layout,
            "hyperlink": drops.hyperlink,
            "clipboard": drops.clipboard,
            "fileTransfer": drops.file_transfer,
            "string": drops.string,
            "unknown": drops.unknown,
            "malformed": drops.malformed,
        },
        "forbidden": [corpus::CLIPBOARD_SENTINEL, HYPERLINK_TARGET],
    })
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--expected") {
        println!("{}", expected_json());
        return;
    }

    #[cfg(unix)]
    omnifrons_supervisor::demo::ignore_sigterm();

    std::fs::write(PID_FILE_NAME, format!("{}\n", std::process::id()))
        .expect("the current working directory (the picked workspace) must be writable");

    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(&run_output())
        .expect("stdout must accept the corpus");
    stdout.flush().expect("stdout must flush");
    drop(stdout);

    std::thread::sleep(Duration::from_secs(MAX_LIFETIME_SECS));
}

#[cfg(test)]
mod tests {
    use super::{DONE_LINE, HYPERLINK_TARGET, expected_json, run_output};
    use omnifrons_app::terminal_normalizer::corpus;

    #[test]
    fn run_output_is_the_corpus_a_newline_and_the_done_line() {
        let mut expected = corpus::bytes();
        expected.extend_from_slice(b"\ncorpus-done\n");
        assert_eq!(run_output(), expected);
    }

    #[test]
    fn expected_text_ends_with_the_done_line() {
        let document = expected_json();
        let text = document["text"].as_str().expect("text is a string");
        assert!(text.ends_with(&format!("{DONE_LINE}\n")));
    }

    #[test]
    fn expected_document_reports_the_shared_counts_actions_and_forbidden_strings() {
        let document = expected_json();
        assert_eq!(document["drops"]["layout"], 21);
        assert_eq!(document["drops"]["hyperlink"], 2);
        assert_eq!(document["drops"]["clipboard"], 2);
        assert_eq!(document["drops"]["fileTransfer"], 3);
        assert_eq!(document["drops"]["string"], 3);
        assert_eq!(document["drops"]["unknown"], 1);
        assert_eq!(document["drops"]["malformed"], 3);
        assert_eq!(document["actions"].as_array().map(Vec::len), Some(3));
        assert_eq!(document["actions"][0]["kind"], "title");
        assert_eq!(document["actions"][2]["kind"], "notification");
        assert_eq!(document["forbidden"][0], corpus::CLIPBOARD_SENTINEL);
        assert_eq!(document["forbidden"][1], HYPERLINK_TARGET);
    }

    #[test]
    fn the_forbidden_strings_are_really_in_the_corpus() {
        let corpus_text = String::from_utf8_lossy(&corpus::bytes()).into_owned();
        assert!(corpus_text.contains(corpus::CLIPBOARD_SENTINEL));
        assert!(corpus_text.contains(HYPERLINK_TARGET));
    }
}

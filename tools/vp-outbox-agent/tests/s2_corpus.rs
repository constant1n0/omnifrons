//! The VP-S2 corpus mode (`s2-corpus`), through the built binary: it reads
//! `vp-s2-corpus.json` beside its mode file, emits one assistant text
//! message per case in order and nothing else, writes nothing, and refuses
//! a missing or unreadable corpus before printing anything. Its manifest
//! names the corpus by the SHA-256 of the file's bytes and its case ids.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sha2::{Digest as _, Sha256};

const BIN: &str = env!("CARGO_BIN_EXE_vp-outbox-agent");

/// The committed corpus: the one the VP-S2 procedure copies beside the mode
/// file.
fn committed_corpus() -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("docs")
        .join("evidence")
        .join("VP-001")
        .join("procedures")
        .join("vp-s2-corpus.json");
    std::fs::read(path).expect("the committed corpus is readable")
}

/// A scratch directory under the system temp dir, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("vp-outbox-agent-s2-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch directory");
        std::fs::write(dir.join("vp-outbox-agent.mode"), "s2-corpus\n").expect("mode");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(dir: &Path, args: &[&str]) -> (Option<i32>, String) {
    let output = Command::new(BIN)
        .args(args)
        .current_dir(dir)
        .env_remove("OMNIFRONS_OUTPUT_DIR")
        .stdin(Stdio::null())
        .output()
        .expect("the fixture runs");
    (
        output.status.code(),
        String::from_utf8(output.stdout).expect("utf-8"),
    )
}

/// A corpus text, spelled independently of the fixture: a string, or a
/// `{repeat, times, before?, after?}` object.
fn expand(value: &serde_json::Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_string();
    }
    let repeat = value["repeat"].as_str().expect("repeat");
    let times = usize::try_from(value["times"].as_u64().expect("times")).expect("fits");
    format!(
        "{}{}{}",
        value["before"].as_str().unwrap_or_default(),
        repeat.repeat(times),
        value["after"].as_str().unwrap_or_default()
    )
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

#[test]
fn every_case_is_one_assistant_text_message_in_order_and_nothing_else() {
    let scratch = Scratch::new("run");
    let corpus = committed_corpus();
    std::fs::write(scratch.0.join("vp-s2-corpus.json"), &corpus).expect("corpus");
    let (code, stdout) = run(&scratch.0, &[]);
    assert_eq!(code, Some(0));
    let parsed: serde_json::Value = serde_json::from_slice(&corpus).expect("corpus JSON");
    let cases = parsed["cases"].as_array().expect("cases");
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), cases.len(), "one line per case, no other line");
    for (line, case) in lines.iter().zip(cases) {
        assert!(line.len() < 64 * 1024, "under the shell's line cap");
        let message: serde_json::Value = serde_json::from_str(line).expect("one JSON line");
        assert_eq!(
            message,
            serde_json::json!({
                "type": "assistant",
                "message": {"role": "assistant", "content": [{"type": "text", "text": expand(&case["markdown"])}]},
            }),
            "{}",
            case["id"]
        );
    }
    let mut left: Vec<String> = std::fs::read_dir(&scratch.0)
        .expect("listable")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    left.sort();
    assert_eq!(
        left,
        ["vp-outbox-agent.mode", "vp-s2-corpus.json"],
        "nothing is written"
    );
}

#[test]
fn the_manifest_names_the_corpus_by_digest_and_case_ids() {
    let scratch = Scratch::new("manifest");
    let corpus = committed_corpus();
    std::fs::write(scratch.0.join("vp-s2-corpus.json"), &corpus).expect("corpus");
    let (code, stdout) = run(&scratch.0, &["--manifest"]);
    assert_eq!(code, Some(0));
    let manifest: serde_json::Value = serde_json::from_str(stdout.trim()).expect("JSON");
    let parsed: serde_json::Value = serde_json::from_slice(&corpus).expect("corpus JSON");
    let ids: Vec<serde_json::Value> = parsed["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .map(|case| case["id"].clone())
        .collect();
    assert_eq!(
        manifest,
        serde_json::json!({
            "mode": "s2-corpus",
            "files": [],
            "corpus": {"sha256": hex(&corpus), "cases": ids.len(), "ids": ids},
        })
    );
}

#[test]
fn a_missing_corpus_is_refused_with_exit_2_and_nothing_printed() {
    let scratch = Scratch::new("missing");
    for args in [&[][..], &["--manifest"][..]] {
        let (code, stdout) = run(&scratch.0, args);
        assert_eq!(code, Some(2), "{args:?}");
        assert!(stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn a_corpus_it_cannot_read_whole_is_refused_before_any_message() {
    let scratch = Scratch::new("invalid");
    for text in [
        "not json",
        r#"{"cases": []}"#,
        r#"{"cases": "x"}"#,
        r#"{"cases": [{"id": "a", "markdown": "ok"}, {"id": "b"}]}"#,
        r#"{"cases": [{"id": "a", "markdown": "ok"}, {"id": "b", "markdown": {"repeat": "x", "times": -1}}]}"#,
        r#"{"cases": [{"id": "a", "markdown": "ok"}, {"id": "b", "markdown": {"repeat": "x", "times": 2000000}}]}"#,
        r#"{"cases": [{"id": "a", "markdown": "ok"}, {"id": "a", "markdown": "again"}]}"#,
        r#"{"cases": [{"markdown": "ok"}]}"#,
    ] {
        std::fs::write(scratch.0.join("vp-s2-corpus.json"), text).expect("corpus");
        let (code, stdout) = run(&scratch.0, &[]);
        assert_eq!(code, Some(2), "{text}");
        assert!(
            stdout.is_empty(),
            "{text}: nothing is printed before the refusal"
        );
    }
}

#[test]
fn a_case_too_long_for_one_line_is_refused_before_any_message() {
    let scratch = Scratch::new("too-long");
    let text = serde_json::json!({"cases": [
        {"id": "a", "markdown": "first"},
        {"id": "b", "markdown": {"repeat": "x", "times": 70_000}},
    ]})
    .to_string();
    std::fs::write(scratch.0.join("vp-s2-corpus.json"), text).expect("corpus");
    let (code, stdout) = run(&scratch.0, &[]);
    assert_eq!(code, Some(2));
    assert!(stdout.is_empty());
}

#[test]
fn a_repeat_object_is_spelled_with_its_before_and_after() {
    let scratch = Scratch::new("repeat");
    let text = serde_json::json!({"cases": [
        {"id": "a", "markdown": {"before": "<", "repeat": "> ", "times": 3, "after": "deep"}},
    ]})
    .to_string();
    std::fs::write(scratch.0.join("vp-s2-corpus.json"), text).expect("corpus");
    let (code, stdout) = run(&scratch.0, &[]);
    assert_eq!(code, Some(0));
    let message: serde_json::Value = serde_json::from_str(stdout.trim()).expect("JSON");
    assert_eq!(message["message"]["content"][0]["text"], "<> > > deep");
}

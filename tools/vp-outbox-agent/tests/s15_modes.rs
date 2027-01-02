//! The VP-S15 modes (`s15-flood`, `s15-malformed`, `s15-steady`), through
//! the built binary: each reads the launch nonce from its prompt and refuses
//! a prompt without one before writing anything; every line it writes is
//! numbered and carries the nonce; each keeps its account in
//! `vp-s15-status.json` beside the mode file; each manifest states exactly
//! what the mode writes. The VP-S2 corpus mode, added before them, is
//! pinned here as it was, like the earlier modes in `existing_modes.rs`.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use sha2::{Digest as _, Sha256};

const BIN: &str = env!("CARGO_BIN_EXE_vp-outbox-agent");
const NONCE: &str = "0123abcd-4567-89ef-0123-456789abcdef";

/// A scratch directory under the system temp dir, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str, mode: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "vp-outbox-agent-s15-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch directory");
        std::fs::write(dir.join("vp-outbox-agent.mode"), format!("{mode}\n")).expect("mode");
        Self(dir)
    }

    fn status(&self) -> serde_json::Value {
        let text = std::fs::read_to_string(self.0.join("vp-s15-status.json")).expect("status");
        serde_json::from_str(&text).expect("status JSON")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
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

/// Runs the fixture in `dir` with `prompt` on stdin (closed after it);
/// returns the exit code, stdout and stderr.
fn run(dir: &Path, args: &[&str], prompt: &str) -> (Option<i32>, Vec<u8>, Vec<u8>) {
    let mut child = Command::new(BIN)
        .args(args)
        .current_dir(dir)
        .env_remove("OMNIFRONS_OUTPUT_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the fixture runs");
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(prompt.as_bytes()).expect("prompt");
    drop(stdin);
    let output = child.wait_with_output().expect("the fixture ends");
    (output.status.code(), output.stdout, output.stderr)
}

fn prompt() -> String {
    format!("VP-S15 leg: run={NONCE}")
}

fn message_text(line: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(line).expect("a JSON line");
    assert_eq!(value["type"], "assistant", "{line}");
    let content = value["message"]["content"].as_array().expect("content");
    assert_eq!(content.len(), 1, "one block: {line}");
    assert_eq!(content[0]["type"], "text");
    content[0]["text"].as_str().expect("text").to_string()
}

fn out(n: u64) -> String {
    format!("vp-s15 run={NONCE} out={n}")
}

#[test]
fn the_s2_corpus_mode_prints_the_same_manifest_and_run_as_before() {
    let scratch = Scratch::new("s2-pin", "s2-corpus");
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("docs")
        .join("evidence")
        .join("VP-001")
        .join("procedures")
        .join("vp-s2-corpus.json");
    // A Windows checkout may end its lines with `\r\n`; the digests are of
    // the committed bytes.
    let committed = std::fs::read_to_string(corpus)
        .expect("corpus")
        .replace("\r\n", "\n");
    std::fs::write(scratch.0.join("vp-s2-corpus.json"), committed).expect("corpus");
    let (code, stdout, _) = run(&scratch.0, &["--manifest"], "");
    assert_eq!(code, Some(0));
    assert_eq!(
        hex(&stdout),
        "37ee88443b5ddfd59cef6f7dd9313e8b55f5491950d9c04f5bc205eb7aba0288"
    );
    let (code, stdout, _) = run(&scratch.0, &[], "");
    assert_eq!(code, Some(0));
    assert_eq!(
        hex(&stdout),
        "da7bdad2b0267677f879dc6a774a84145ed04bcaf27f87d63ca43b9ed0a5db6b"
    );
}

#[test]
fn each_manifest_states_exactly_what_its_mode_writes() {
    let expected = [
        (
            "s15-flood",
            serde_json::json!({
                "mode": "s15-flood", "files": [], "status": "vp-s15-status.json",
                "nonce": "run=<uuid> in the prompt",
                "stdout": {"lines": 18000, "text": "vp-s15 run={nonce} out={n}"},
                "stderr": {"lines": 3600, "text": "vp-s15 run={nonce} err={n}"},
                "bursts": 6, "pauseMs": 250,
            }),
        ),
        (
            "s15-malformed",
            serde_json::json!({
                "mode": "s15-malformed", "files": [], "status": "vp-s15-status.json",
                "nonce": "run=<uuid> in the prompt",
                "stdout": [
                    {"kind": "message", "n": 0}, {"kind": "bad", "label": "not-json"},
                    {"kind": "message", "n": 1}, {"kind": "bad", "label": "cut-json"},
                    {"kind": "message", "n": 2}, {"kind": "bad", "label": "wrong-type"},
                    {"kind": "message", "n": 3}, {"kind": "bad", "label": "over-long"},
                    {"kind": "message", "n": 4}, {"kind": "bad", "label": "not-utf8"},
                    {"kind": "message", "n": 5},
                ],
                "stderr": [], "overLongBytes": 70000,
            }),
        ),
        (
            "s15-steady",
            serde_json::json!({
                "mode": "s15-steady", "files": [], "status": "vp-s15-status.json",
                "nonce": "run=<uuid> in the prompt",
                "stdout": {"text": "vp-s15 run={nonce} out={n}", "intervalMs": 50, "maxLines": 12000},
                "stderr": {"lines": 0},
            }),
        ),
    ];
    for (mode, manifest) in expected {
        let scratch = Scratch::new(&format!("manifest-{mode}"), mode);
        let (code, stdout, _) = run(&scratch.0, &["--manifest"], "");
        assert_eq!(code, Some(0), "{mode}");
        let printed: serde_json::Value = serde_json::from_slice(&stdout).expect("JSON");
        assert_eq!(printed, manifest, "{mode}");
        assert!(
            !scratch.0.join("vp-s15-status.json").exists(),
            "{mode}: the manifest writes nothing"
        );
    }
}

#[test]
fn a_prompt_without_the_launch_nonce_is_refused_before_anything_is_written() {
    for mode in ["s15-flood", "s15-malformed", "s15-steady"] {
        let scratch = Scratch::new(&format!("no-nonce-{mode}"), mode);
        let (code, stdout, stderr) = run(&scratch.0, &[], "VP-S15 leg: run=not-a-nonce");
        assert_eq!(code, Some(2), "{mode}");
        assert!(stdout.is_empty(), "{mode}");
        assert_eq!(
            String::from_utf8_lossy(&stderr),
            "vp-outbox-agent: the prompt carries no launch nonce\n"
        );
        let left: Vec<_> = std::fs::read_dir(&scratch.0).expect("dir").collect();
        assert_eq!(left.len(), 1, "{mode}: only the mode file");
    }
}

#[test]
fn the_malformed_mode_writes_its_plan_in_order_and_then_its_account() {
    let scratch = Scratch::new("malformed", "s15-malformed");
    let (code, stdout, stderr) = run(&scratch.0, &[], &prompt());
    assert_eq!(code, Some(0));
    assert!(stderr.is_empty());
    let lines: Vec<&[u8]> = stdout.split(|byte| *byte == b'\n').collect();
    assert_eq!(lines.len(), 12, "eleven lines and the empty rest");
    assert!(lines[11].is_empty());
    for (index, n) in [(0, 0), (2, 1), (4, 2), (6, 3), (8, 4), (10, 5)] {
        assert_eq!(
            message_text(std::str::from_utf8(lines[index]).expect("utf-8")),
            out(n)
        );
    }
    assert_eq!(
        lines[1],
        format!("vp-s15 run={NONCE} bad=not-json <not json>").as_bytes()
    );
    assert!(lines[3].starts_with(br#"{"type":"assistant""#));
    assert!(lines[3].ends_with(format!("run={NONCE} bad=cut-json").as_bytes()));
    assert_eq!(
        lines[5],
        format!(r#"{{"type":"assistant","message":{{"role":"assistant","content":[{{"text":42,"type":"text","vp-s15":"run={NONCE} bad=wrong-type"}}]}}}}"#).as_bytes()
    );
    assert_eq!(lines[7].len(), 70_000);
    assert!(lines[7].starts_with(format!(r#"{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"text","text":"vp-s15 run={NONCE} bad=over-long x"#).as_bytes()));
    let mut not_utf8 = format!("vp-s15 run={NONCE} bad=not-utf8 ").into_bytes();
    not_utf8.extend_from_slice(b"\xff\xfe end");
    assert_eq!(lines[9], not_utf8.as_slice());
    let status = scratch.status();
    assert_eq!(status["mode"], "s15-malformed");
    assert_eq!(status["nonce"], NONCE);
    assert_eq!(
        (status["stdout"].as_u64(), status["stderr"].as_u64()),
        (Some(11), Some(0))
    );
    assert_eq!(
        (status["pending"].as_bool(), status["done"].as_bool()),
        (Some(false), Some(true))
    );
    assert!(status["pid"].as_u64().is_some());
    assert!(!scratch.0.join("vp-s15-status.json.tmp").exists());
}

#[test]
fn the_flood_writes_every_numbered_line_on_both_streams_in_order() {
    let scratch = Scratch::new("flood", "s15-flood");
    let started = Instant::now();
    let (code, stdout, stderr) = run(&scratch.0, &[], &prompt());
    assert_eq!(code, Some(0));
    assert!(
        started.elapsed() >= Duration::from_millis(5 * 250),
        "five pauses between six bursts"
    );
    let stdout = String::from_utf8(stdout).expect("utf-8");
    let texts: Vec<String> = stdout.lines().map(message_text).collect();
    assert_eq!(texts.len(), 18_000);
    for (n, text) in texts.iter().enumerate() {
        assert_eq!(*text, out(n as u64));
    }
    let stderr = String::from_utf8(stderr).expect("utf-8");
    let errs: Vec<&str> = stderr.lines().collect();
    assert_eq!(errs.len(), 3_600);
    for (n, line) in errs.iter().enumerate() {
        assert_eq!(*line, format!("vp-s15 run={NONCE} err={n}"));
    }
    let status = scratch.status();
    assert_eq!(status["mode"], "s15-flood");
    assert_eq!(
        (status["stdout"].as_u64(), status["stderr"].as_u64()),
        (Some(18_000), Some(3_600))
    );
    assert_eq!(status["done"], true);
}

#[test]
fn the_steady_mode_writes_until_killed_and_its_account_stops_with_it() {
    let scratch = Scratch::new("steady", "s15-steady");
    let mut child = Command::new(BIN)
        .current_dir(&scratch.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("the fixture runs");
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(prompt().as_bytes()).expect("prompt");
    drop(stdin);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let written = std::fs::read_to_string(scratch.0.join("vp-s15-status.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|status| status["stdout"].as_u64());
        if written.is_some_and(|written| written >= 5) {
            break;
        }
        assert!(Instant::now() < deadline, "five lines in ten seconds");
        std::thread::sleep(Duration::from_millis(20));
    }
    let status = scratch.status();
    assert_eq!(status["pid"].as_u64(), Some(u64::from(child.id())));
    assert_eq!(status["done"], false);
    #[cfg(target_os = "linux")]
    assert!(
        status["starttime"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );
    child.kill().expect("kill");
    let _ = child.wait();
    let after = scratch.status();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(scratch.status(), after, "nothing is written after the kill");
    let mut stdout = String::new();
    child
        .stdout
        .take()
        .expect("stdout")
        .read_to_string(&mut stdout)
        .expect("read");
    let texts: Vec<String> = stdout.lines().map(message_text).collect();
    let written = after["stdout"].as_u64().expect("count");
    let pending = after["pending"].as_bool().expect("pending");
    let expected = if pending {
        [written, written + 1]
    } else {
        [written, written]
    };
    assert!(
        expected.contains(&(texts.len() as u64)),
        "{} lines, account {written}, pending {pending}",
        texts.len()
    );
    for (n, text) in texts.iter().enumerate() {
        assert_eq!(*text, out(n as u64));
    }
}

#[test]
fn the_s15_mode_names_are_closed() {
    let scratch = Scratch::new("closed", "s15-floods");
    let (code, stdout, _) = run(&scratch.0, &[], &prompt());
    assert_eq!(code, Some(2));
    assert!(stdout.is_empty());
}

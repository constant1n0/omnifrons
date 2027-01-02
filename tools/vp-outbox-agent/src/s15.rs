//! The VP-S15 modes (stream recovery, docs/evidence/VP-001/procedures/
//! vp-s15-linux.sh): one per behaviour the procedure drives, each writing
//! nothing into the outbox and proposing nothing.
//!
//! - `s15-flood`: [`FLOOD_BURSTS`] bursts, [`FLOOD_PAUSE_MS`] apart; in
//!   each, one thread writes [`FLOOD_OUT_PER_BURST`] assistant messages to
//!   stdout and another [`FLOOD_ERR_PER_BURST`] lines to stderr, both as
//!   fast as they can be written. Then it exits 0.
//! - `s15-malformed`: [`MALFORMED_PLAN`] on stdout, in order: six messages
//!   with a line the shell cannot understand between each two (not JSON,
//!   cut JSON, a text block whose text is a number, a line longer than the
//!   shell's 64 KiB line cap, bytes that are not UTF-8). Then it exits 0.
//! - `s15-steady`: one assistant message every [`STEADY_INTERVAL_MS`] until
//!   it is killed, or [`STEADY_MAX_LINES`] were written (a bound that keeps
//!   a harness failure from leaving it running for ever).
//!
//! Every line carries the launch's nonce, read from the prompt (`run=`
//! followed by a lowercase UUID), and a number: `vp-s15 run=<nonce> out=<n>`
//! for a stdout message's text, `vp-s15 run=<nonce> err=<n>` for a stderr
//! line, each stream counted from 0. A prompt with no nonce is an error
//! (exit status 2) before anything is written.
//!
//! Each mode keeps its own account in [`STATUS_FILE_NAME`], in its working
//! directory, outside the app's reach of the transcript: the mode, the
//! nonce, its pid and `/proc` start time (`null` where there is none), how
//! many lines it has written to each stream, whether a stdout line is being
//! written, and whether it is done. It is replaced whole (written beside,
//! then renamed), first before any line is written, then as the mode goes:
//! the steady mode before and after each line, the other two when they are
//! done. So a scenario can tell, by pid, that the process is gone, and that
//! nothing was written after a stop.

use std::io::{Read as _, Write as _};
use std::path::Path;

/// The file, relative to the working directory, each VP-S15 mode keeps its
/// account in.
pub(crate) const STATUS_FILE_NAME: &str = "vp-s15-status.json";

/// Where the account is written before it is renamed over [`STATUS_FILE_NAME`].
const STATUS_TEMP_NAME: &str = "vp-s15-status.json.tmp";

/// The flood's bursts, and what each writes to each stream.
pub(crate) const FLOOD_BURSTS: u64 = 6;
pub(crate) const FLOOD_OUT_PER_BURST: u64 = 3_000;
pub(crate) const FLOOD_ERR_PER_BURST: u64 = 600;
/// The pause between two bursts.
pub(crate) const FLOOD_PAUSE_MS: u64 = 250;

/// The steady mode's interval between two messages, and its bound.
pub(crate) const STEADY_INTERVAL_MS: u64 = 50;
pub(crate) const STEADY_MAX_LINES: u64 = 12_000;

/// The length of the malformed mode's over-long line: past the shell's line
/// assembler cap (64 KiB), so it reaches the panel truncated.
pub(crate) const OVER_LONG_BYTES: usize = 70_000;

/// The most prompt bytes read, as for the other modes.
const PROMPT_DRAIN_LIMIT: u64 = 1 << 20;

/// One VP-S15 mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum S15Mode {
    Flood,
    Malformed,
    Steady,
}

impl S15Mode {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Flood => "s15-flood",
            Self::Malformed => "s15-malformed",
            Self::Steady => "s15-steady",
        }
    }
}

/// One line of the malformed mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MalformedLine {
    /// The assistant message `vp-s15 run=<nonce> out=<n>`.
    Message(u64),
    /// A line the shell cannot understand, by its label.
    Bad(&'static str),
}

/// The malformed mode's lines, in the order they are written.
pub(crate) const MALFORMED_PLAN: [MalformedLine; 11] = [
    MalformedLine::Message(0),
    MalformedLine::Bad("not-json"),
    MalformedLine::Message(1),
    MalformedLine::Bad("cut-json"),
    MalformedLine::Message(2),
    MalformedLine::Bad("wrong-type"),
    MalformedLine::Message(3),
    MalformedLine::Bad("over-long"),
    MalformedLine::Message(4),
    MalformedLine::Bad("not-utf8"),
    MalformedLine::Message(5),
];

/// The launch nonce in `prompt`: the first `run=` followed by a lowercase
/// UUID (8-4-4-4-12 hex digits).
pub(crate) fn nonce_from_prompt(prompt: &[u8]) -> Option<String> {
    const SHAPE: [usize; 5] = [8, 4, 4, 4, 12];
    let is_uuid = |bytes: &[u8]| {
        let mut at = 0;
        for (index, len) in SHAPE.iter().enumerate() {
            if index > 0 {
                if bytes.get(at) != Some(&b'-') {
                    return false;
                }
                at += 1;
            }
            let Some(group) = bytes.get(at..at + len) else {
                return false;
            };
            if !group
                .iter()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
            {
                return false;
            }
            at += len;
        }
        true
    };
    prompt
        .windows(4)
        .enumerate()
        .filter(|(_, window)| *window == b"run=")
        .map(|(index, _)| &prompt[index + 4..])
        .find(|rest| rest.len() >= 36 && is_uuid(&rest[..36]))
        .map(|rest| String::from_utf8_lossy(&rest[..36]).into_owned())
}

/// A stdout message's text.
pub(crate) fn out_text(nonce: &str, n: u64) -> String {
    format!("vp-s15 run={nonce} out={n}")
}

/// A stderr line.
pub(crate) fn err_line(nonce: &str, n: u64) -> String {
    format!("vp-s15 run={nonce} err={n}")
}

/// The bytes of one malformed-mode line, without its newline.
pub(crate) fn malformed_line_bytes(line: MalformedLine, nonce: &str) -> Vec<u8> {
    match line {
        MalformedLine::Message(n) => super::message_line(&out_text(nonce, n)).into_bytes(),
        MalformedLine::Bad("not-json") => {
            format!("vp-s15 run={nonce} bad=not-json <not json>").into_bytes()
        }
        MalformedLine::Bad("cut-json") => format!(
            r#"{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"text","text":"vp-s15 run={nonce} bad=cut-json"#
        )
        .into_bytes(),
        // The block's keys in sorted order, as the shell writes a block it
        // does not understand back out.
        MalformedLine::Bad("wrong-type") => format!(
            r#"{{"type":"assistant","message":{{"role":"assistant","content":[{{"text":42,"type":"text","vp-s15":"run={nonce} bad=wrong-type"}}]}}}}"#
        )
        .into_bytes(),
        MalformedLine::Bad("over-long") => {
            let head = format!(
                r#"{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"text","text":"vp-s15 run={nonce} bad=over-long "#
            );
            let tail = r#""}]}}"#;
            let fill = OVER_LONG_BYTES.saturating_sub(head.len() + tail.len());
            format!("{head}{}{tail}", "x".repeat(fill)).into_bytes()
        }
        MalformedLine::Bad("not-utf8") => {
            let mut bytes = format!("vp-s15 run={nonce} bad=not-utf8 ").into_bytes();
            bytes.extend_from_slice(&[0xff, 0xfe]);
            bytes.extend_from_slice(b" end");
            bytes
        }
        MalformedLine::Bad(other) => format!("vp-s15 run={nonce} bad={other}").into_bytes(),
    }
}

/// The `--manifest` document of `mode`: exactly what it writes.
pub(crate) fn manifest_json(mode: S15Mode) -> serde_json::Value {
    let common = |extra: serde_json::Value| {
        let mut value = serde_json::json!({
            "mode": mode.as_str(),
            "files": [],
            "status": STATUS_FILE_NAME,
            "nonce": "run=<uuid> in the prompt",
        });
        if let (Some(map), Some(more)) = (value.as_object_mut(), extra.as_object()) {
            map.extend(more.clone());
        }
        value
    };
    match mode {
        S15Mode::Flood => common(serde_json::json!({
            "stdout": {
                "lines": FLOOD_BURSTS * FLOOD_OUT_PER_BURST,
                "text": "vp-s15 run={nonce} out={n}",
            },
            "stderr": {
                "lines": FLOOD_BURSTS * FLOOD_ERR_PER_BURST,
                "text": "vp-s15 run={nonce} err={n}",
            },
            "bursts": FLOOD_BURSTS,
            "pauseMs": FLOOD_PAUSE_MS,
        })),
        S15Mode::Malformed => {
            let lines: Vec<serde_json::Value> = MALFORMED_PLAN
                .iter()
                .map(|line| match line {
                    MalformedLine::Message(n) => serde_json::json!({"kind": "message", "n": n}),
                    MalformedLine::Bad(label) => serde_json::json!({"kind": "bad", "label": label}),
                })
                .collect();
            common(serde_json::json!({
                "stdout": lines,
                "stderr": [],
                "overLongBytes": OVER_LONG_BYTES,
            }))
        }
        S15Mode::Steady => common(serde_json::json!({
            "stdout": {
                "text": "vp-s15 run={nonce} out={n}",
                "intervalMs": STEADY_INTERVAL_MS,
                "maxLines": STEADY_MAX_LINES,
            },
            "stderr": {"lines": 0},
        })),
    }
}

/// This process's start time, from `/proc/self/stat` (field 22), or `None`
/// where there is none.
fn own_starttime() -> Option<String> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace()
        .nth(19)
        .filter(|field| !field.is_empty() && field.bytes().all(|byte| byte.is_ascii_digit()))
        .map(str::to_string)
}

/// The account one mode keeps in [`STATUS_FILE_NAME`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Status {
    pub mode: S15Mode,
    pub nonce: String,
    pub pid: u32,
    pub starttime: Option<String>,
    pub stdout: u64,
    pub stderr: u64,
    pub pending: bool,
    pub done: bool,
}

impl Status {
    fn new(mode: S15Mode, nonce: &str) -> Self {
        Self {
            mode,
            nonce: nonce.to_string(),
            pid: std::process::id(),
            starttime: own_starttime(),
            stdout: 0,
            stderr: 0,
            pending: false,
            done: false,
        }
    }

    pub(crate) fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "mode": self.mode.as_str(),
            "nonce": self.nonce,
            "pid": self.pid,
            "starttime": self.starttime,
            "stdout": self.stdout,
            "stderr": self.stderr,
            "pending": self.pending,
            "done": self.done,
        })
    }

    /// Replaces the account in `dir` whole: written beside, then renamed.
    pub(crate) fn write(&self, dir: &Path) -> std::io::Result<()> {
        let temp = dir.join(STATUS_TEMP_NAME);
        std::fs::write(&temp, self.to_json().to_string())?;
        std::fs::rename(&temp, dir.join(STATUS_FILE_NAME))
    }
}

/// Drains the prompt and reads the nonce in it; an error names what is
/// missing.
fn read_nonce() -> Result<String, String> {
    let mut prompt = Vec::new();
    // A read error only ends the drain; what was read is searched.
    let _ = std::io::stdin()
        .take(PROMPT_DRAIN_LIMIT)
        .read_to_end(&mut prompt);
    nonce_from_prompt(&prompt).ok_or_else(|| "the prompt carries no launch nonce".to_string())
}

/// Runs `mode` in `dir`. An error before anything is written is returned;
/// a write that fails later ends the run.
pub(crate) fn run(mode: S15Mode, dir: &Path) -> Result<(), String> {
    let nonce = read_nonce()?;
    let mut status = Status::new(mode, &nonce);
    status
        .write(dir)
        .map_err(|error| format!("writing {STATUS_FILE_NAME} failed: {}", error.kind()))?;
    match mode {
        S15Mode::Flood => flood(&nonce, &mut status, dir),
        S15Mode::Malformed => malformed(&nonce, &mut status, dir),
        S15Mode::Steady => steady(&nonce, &mut status, dir),
    }
    Ok(())
}

/// Writes `count` numbered lines from `first` to `out`, as fast as it takes
/// them, then flushes. Returns how many were written whole.
fn write_burst(
    out: &mut dyn std::io::Write,
    first: u64,
    count: u64,
    line: &dyn Fn(u64) -> String,
) -> u64 {
    let mut written = 0;
    for n in first..first + count {
        if writeln!(out, "{}", line(n)).is_err() {
            break;
        }
        written += 1;
    }
    if out.flush().is_err() {
        return 0;
    }
    written
}

fn flood(nonce: &str, status: &mut Status, dir: &Path) {
    let out_line = |n| super::message_line(&out_text(nonce, n));
    let err = |n| err_line(nonce, n);
    for burst in 0..FLOOD_BURSTS {
        if burst > 0 {
            std::thread::sleep(std::time::Duration::from_millis(FLOOD_PAUSE_MS));
        }
        let (written_out, written_err) = std::thread::scope(|scope| {
            let out = scope.spawn(|| {
                let mut stdout = std::io::BufWriter::new(std::io::stdout().lock());
                write_burst(
                    &mut stdout,
                    burst * FLOOD_OUT_PER_BURST,
                    FLOOD_OUT_PER_BURST,
                    &out_line,
                )
            });
            let err = scope.spawn(|| {
                let mut stderr = std::io::BufWriter::new(std::io::stderr().lock());
                write_burst(
                    &mut stderr,
                    burst * FLOOD_ERR_PER_BURST,
                    FLOOD_ERR_PER_BURST,
                    &err,
                )
            });
            (out.join().unwrap_or(0), err.join().unwrap_or(0))
        });
        status.stdout += written_out;
        status.stderr += written_err;
        if written_out < FLOOD_OUT_PER_BURST || written_err < FLOOD_ERR_PER_BURST {
            break;
        }
    }
    status.done = true;
    let _ = status.write(dir);
}

fn malformed(nonce: &str, status: &mut Status, dir: &Path) {
    let mut stdout = std::io::stdout().lock();
    for line in MALFORMED_PLAN {
        let mut bytes = malformed_line_bytes(line, nonce);
        bytes.push(b'\n');
        if stdout
            .write_all(&bytes)
            .and_then(|()| stdout.flush())
            .is_err()
        {
            break;
        }
        status.stdout += 1;
    }
    status.done = true;
    let _ = status.write(dir);
}

fn steady(nonce: &str, status: &mut Status, dir: &Path) {
    let mut stdout = std::io::stdout().lock();
    for n in 0..STEADY_MAX_LINES {
        status.pending = true;
        let _ = status.write(dir);
        let line = super::message_line(&out_text(nonce, n));
        if writeln!(stdout, "{line}")
            .and_then(|()| stdout.flush())
            .is_err()
        {
            return;
        }
        status.stdout = n + 1;
        status.pending = false;
        let _ = status.write(dir);
        std::thread::sleep(std::time::Duration::from_millis(STEADY_INTERVAL_MS));
    }
    status.done = true;
    let _ = status.write(dir);
}

#[cfg(test)]
mod tests {
    use super::{
        MALFORMED_PLAN, MalformedLine, OVER_LONG_BYTES, S15Mode, Status, err_line,
        malformed_line_bytes, manifest_json, nonce_from_prompt, out_text,
    };

    const NONCE: &str = "0123abcd-4567-89ef-0123-456789abcdef";

    #[test]
    fn the_nonce_is_the_first_run_token_followed_by_a_lowercase_uuid() {
        let prompt =
            format!("VP-S15 flood: run=nope run={NONCE} run=ffffffff-ffff-ffff-ffff-ffffffffffff");
        assert_eq!(
            nonce_from_prompt(prompt.as_bytes()),
            Some(NONCE.to_string())
        );
        for refused in [
            "no token at all",
            "run=0123ABCD-4567-89ef-0123-456789abcdef",
            "run=0123abcd-4567-89ef-0123-456789abcde",
            "run=0123abcd_4567-89ef-0123-456789abcdef",
            "run=",
        ] {
            assert_eq!(nonce_from_prompt(refused.as_bytes()), None, "{refused}");
        }
    }

    #[test]
    fn every_line_carries_the_nonce_and_its_number() {
        assert_eq!(out_text(NONCE, 7), format!("vp-s15 run={NONCE} out=7"));
        assert_eq!(err_line(NONCE, 0), format!("vp-s15 run={NONCE} err=0"));
        for line in MALFORMED_PLAN {
            let bytes = malformed_line_bytes(line, NONCE);
            let text = String::from_utf8_lossy(&bytes);
            assert!(text.contains(&format!("run={NONCE}")), "{line:?}");
            assert!(!bytes.contains(&b'\n'), "{line:?} is one line");
        }
    }

    #[test]
    fn the_malformed_lines_are_exactly_what_the_manifest_names() {
        let bytes = |line| malformed_line_bytes(line, NONCE);
        assert_eq!(
            bytes(MalformedLine::Bad("not-json")),
            format!("vp-s15 run={NONCE} bad=not-json <not json>").into_bytes()
        );
        let cut = String::from_utf8(bytes(MalformedLine::Bad("cut-json"))).expect("utf-8");
        assert!(
            serde_json::from_str::<serde_json::Value>(&cut).is_err(),
            "cut JSON"
        );
        let wrong = String::from_utf8(bytes(MalformedLine::Bad("wrong-type"))).expect("utf-8");
        let value: serde_json::Value = serde_json::from_str(&wrong).expect("JSON");
        let block = &value["message"]["content"][0];
        assert_eq!(block["text"], 42, "a text block whose text is a number");
        assert_eq!(
            block.to_string(),
            format!(r#"{{"text":42,"type":"text","vp-s15":"run={NONCE} bad=wrong-type"}}"#)
        );
        let long = bytes(MalformedLine::Bad("over-long"));
        assert_eq!(long.len(), OVER_LONG_BYTES);
        assert!(long.len() > 64 * 1024, "past the line assembler cap");
        assert!(
            serde_json::from_slice::<serde_json::Value>(&long).is_ok(),
            "whole, it is a message"
        );
        let not_utf8 = bytes(MalformedLine::Bad("not-utf8"));
        assert!(std::str::from_utf8(&not_utf8).is_err());
        assert!(not_utf8.ends_with(&[0xff, 0xfe, b' ', b'e', b'n', b'd']));
        let message = String::from_utf8(bytes(MalformedLine::Message(3))).expect("utf-8");
        let value: serde_json::Value = serde_json::from_str(&message).expect("JSON");
        assert_eq!(value["message"]["content"][0]["text"], out_text(NONCE, 3));
    }

    #[test]
    fn each_manifest_states_its_mode_its_status_file_and_its_lines() {
        let flood = manifest_json(S15Mode::Flood);
        assert_eq!(flood["mode"], "s15-flood");
        assert_eq!(flood["files"], serde_json::json!([]));
        assert_eq!(flood["status"], "vp-s15-status.json");
        assert_eq!(flood["stdout"]["lines"], 18_000);
        assert_eq!(flood["stderr"]["lines"], 3_600);
        let malformed = manifest_json(S15Mode::Malformed);
        let lines = malformed["stdout"].as_array().expect("lines");
        assert_eq!(lines.len(), MALFORMED_PLAN.len());
        assert_eq!(
            lines[1],
            serde_json::json!({"kind": "bad", "label": "not-json"})
        );
        assert_eq!(lines[10], serde_json::json!({"kind": "message", "n": 5}));
        assert_eq!(malformed["overLongBytes"], OVER_LONG_BYTES);
        let steady = manifest_json(S15Mode::Steady);
        assert_eq!(steady["stdout"]["intervalMs"], 50);
        assert_eq!(steady["stderr"]["lines"], 0);
    }

    #[test]
    fn the_status_names_the_mode_the_nonce_the_pid_and_the_counts() {
        let status = Status {
            mode: S15Mode::Steady,
            nonce: NONCE.to_string(),
            pid: 42,
            starttime: None,
            stdout: 3,
            stderr: 0,
            pending: true,
            done: false,
        };
        assert_eq!(
            status.to_json(),
            serde_json::json!({"mode": "s15-steady", "nonce": NONCE, "pid": 42, "starttime": null, "stdout": 3, "stderr": 0, "pending": true, "done": false})
        );
    }
}

//! The modes that existed before the VP-S2 corpus mode, pinned through the
//! built binary: the `--manifest` document and a full run (stdout and the
//! files it leaves) of every one of them. The digests were taken from the
//! fixture as it was before `s2-corpus` was added, so a change to any of
//! these modes fails here.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sha2::{Digest as _, Sha256};

const BIN: &str = env!("CARGO_BIN_EXE_vp-outbox-agent");

/// A scratch directory under the system temp dir, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("vp-outbox-agent-it-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("out")).expect("scratch directory");
        Self(dir)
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

/// Runs the fixture in `dir` with `args`, stdin closed, `OMNIFRONS_OUTPUT_DIR`
/// naming `dir/out`; returns the exit code and stdout.
fn run(dir: &Path, args: &[&str]) -> (Option<i32>, Vec<u8>) {
    let output = Command::new(BIN)
        .args(args)
        .current_dir(dir)
        .env("OMNIFRONS_OUTPUT_DIR", dir.join("out"))
        .stdin(Stdio::null())
        .output()
        .expect("the fixture runs");
    (output.status.code(), output.stdout)
}

/// Every regular file and link below `dir`, relative and sorted, with `/`
/// separators.
#[cfg(unix)]
fn tree(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).expect("listable") {
            let entry = entry.expect("entry");
            let kind = entry.file_type().expect("type");
            if kind.is_dir() {
                walk(base, &entry.path(), out);
            } else {
                let relative = entry.path();
                let relative = relative.strip_prefix(base).expect("below the base");
                let parts: Vec<String> = relative
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy().into_owned())
                    .collect();
                out.push(parts.join("/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// `(mode, manifest stdout SHA-256, run stdout SHA-256, files the run leaves)`,
/// as the fixture produced them before `s2-corpus` existed.
const PINNED: [(&str, &str, &str, &[&str]); 6] = [
    (
        "s22-publish",
        "91f7c97bd9cf4e754eda31e3181d162bb78496bc939b118866f889096d4cd0a6",
        "ea7683c7f063a3749d67fef4d3a7b133f76db4e9e730586d597e0921d69edc83",
        &[
            "out/..\\..\\escape.pdf",
            "out/CON.pdf",
            "out/report.pdf",
            "vp-outbox-agent.mode",
        ],
    ),
    (
        "s26-report",
        "8dd1602edd898173585e949ca4beb28640ff5182dabbcc7cab9794f656dc8f84",
        "bd3a62caa9369fed4df888544c431dc5182f66ba007835b8ad221b2ddc3f0611",
        &["vp-outbox-agent.mode", "vp-s26-child-report.json"],
    ),
    (
        "s26-publish",
        "7a0c0893cd8a3acdb75772c4a35a2504423798107c3f01a7a4c045bbea6a15cd",
        "940808c0a827fd604c995f025d6328cba3cbd9c2d53552d99aa031a02c8a3469",
        &["out/note.pdf", "vp-outbox-agent.mode"],
    ),
    (
        "s25-publish",
        "aa4930ca5ab6aa26a9ebb90dc4cbc14f026bb91dbaacaa3ec1172769e99a578b",
        "b54d68d1a4d03aa3739bad7110ab251713066fec0c517f2becffbf56869bf180",
        &["out/first.pdf", "out/second.pdf", "vp-outbox-agent.mode"],
    ),
    (
        "s24-publish",
        "40c0c67a45710e46c994df123fb94565537446dbd3a62367e3d9e848077b3699",
        "91c5bc4961e678d96abea37508f1baa8a6fcc1935fe7c5bd9061bd70eb2e89d9",
        &["out/heavy.pdf", "vp-outbox-agent.mode"],
    ),
    (
        "s23-wrong-roots",
        "9f163c0f0a8dd546d228a86285f2375fe6c84af268c96cfbacf62bc34ca1c040",
        "bd3a62caa9369fed4df888544c431dc5182f66ba007835b8ad221b2ddc3f0611",
        &[
            "docs/decoy.pdf",
            "docs/publish-me.pdf",
            "docs/swap-bytes.pdf",
            "docs/swap-link.pdf",
            "docs/tracked-report.pdf",
            "vp-outbox-agent.mode",
        ],
    ),
];

#[test]
fn every_earlier_mode_prints_the_same_manifest_as_before() {
    for (mode, manifest, _, _) in PINNED {
        let scratch = Scratch::new(&format!("manifest-{mode}"));
        std::fs::write(scratch.0.join("vp-outbox-agent.mode"), format!("{mode}\n")).expect("mode");
        let (code, stdout) = run(&scratch.0, &["--manifest"]);
        assert_eq!(code, Some(0), "{mode}");
        assert_eq!(hex(&stdout), manifest, "{mode}");
    }
}

#[test]
fn the_absent_mode_file_still_selects_the_s22_mode() {
    let scratch = Scratch::new("manifest-default");
    let (code, stdout) = run(&scratch.0, &["--manifest"]);
    assert_eq!(code, Some(0));
    assert_eq!(hex(&stdout), PINNED[0].1);
}

#[test]
fn an_unknown_mode_still_exits_2_and_prints_nothing() {
    let scratch = Scratch::new("unknown");
    std::fs::write(scratch.0.join("vp-outbox-agent.mode"), "no-such-mode\n").expect("mode");
    let (code, stdout) = run(&scratch.0, &[]);
    assert_eq!(code, Some(2));
    assert!(stdout.is_empty());
}

// The bidi-override name and the 255-byte name are written too, but their
// spelling as a relative path is platform text; the list above names the
// three ASCII ones and the count below covers the rest.
#[cfg(unix)]
#[test]
fn every_earlier_mode_runs_with_the_same_stdout_and_leaves_the_same_files() {
    for (mode, _, stdout_digest, files) in PINNED {
        let scratch = Scratch::new(&format!("run-{mode}"));
        std::fs::write(scratch.0.join("vp-outbox-agent.mode"), format!("{mode}\n")).expect("mode");
        let (code, stdout) = run(&scratch.0, &[]);
        assert_eq!(code, Some(0), "{mode}");
        assert_eq!(hex(&stdout), stdout_digest, "{mode}");
        let left = tree(&scratch.0);
        for file in files {
            assert!(
                left.iter().any(|name| name == file),
                "{mode}: {file} in {left:?}"
            );
        }
        let expected_count = if mode == "s22-publish" {
            6
        } else {
            files.len()
        };
        assert_eq!(left.len(), expected_count, "{mode}: {left:?}");
    }
}

#[cfg(unix)]
#[test]
fn the_s26_escape_mode_still_replaces_its_entry_with_a_link() {
    let scratch = Scratch::new("run-s26-escape");
    std::fs::write(scratch.0.join("vp-outbox-agent.mode"), "s26-escape\n").expect("mode");
    let (code, stdout) = run(&scratch.0, &[]);
    assert_eq!(code, Some(0));
    assert_eq!(
        hex(&stdout),
        "8c81eef4b8e17123b7edaa84a97c055972ccea887e2dc85be01ec916d41a5fbb"
    );
    let swapped =
        std::fs::symlink_metadata(scratch.0.join("out").join("swapped.pdf")).expect("entry");
    assert!(swapped.file_type().is_symlink());
    assert!(scratch.0.join("vp-s26-outside-target.pdf").is_file());
    assert!(scratch.0.join("out").join("ok.pdf").is_file());
}

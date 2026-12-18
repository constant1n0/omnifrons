//! Test doubles of external programs, kept out of the crates that ship: a
//! release build or `cargo install` of `omnifrons-adapters` never produces
//! them.
//!
//! The binaries of this package have no `CARGO_BIN_EXE_` variable in another
//! package's tests, so [`fake_proton_drive`] and [`fake_engram`] ask cargo
//! for the build once and read the artifact path from the build's own JSON
//! messages (correct under any target directory or profile).

use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

/// The path of the `fake-proton-drive` binary of this package, built on
/// demand (once per process).
///
/// # Panics
///
/// Panics when cargo cannot be run, the build fails, or the build does not
/// report the binary: a test that needs the fake cannot go on without it.
#[must_use]
pub fn fake_proton_drive() -> PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    build_once(&BUILT, "fake-proton-drive")
}

/// The path of the `fake-engram` binary of this package, built on demand
/// (once per process).
///
/// # Panics
///
/// Panics when cargo cannot be run, the build fails, or the build does not
/// report the binary: a test that needs the fake cannot go on without it.
#[must_use]
pub fn fake_engram() -> PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    build_once(&BUILT, "fake-engram")
}

/// Build the binary `name` of this package once, into `cell`, and return its
/// path.
fn build_once(cell: &'static OnceLock<PathBuf>, name: &'static str) -> PathBuf {
    cell.get_or_init(|| {
        let output = Command::new(env!("CARGO"))
            .args([
                "build",
                "-p",
                "omnifrons-test-fakes",
                "--bin",
                name,
                "--message-format=json",
                "--quiet",
            ])
            .output()
            .expect("cargo runs");
        assert!(
            output.status.success(),
            "the fake {name} builds: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|message| {
                message["reason"] == "compiler-artifact" && message["target"]["name"] == name
            })
            .filter_map(|message| message["executable"].as_str().map(PathBuf::from))
            .next_back()
            .expect("the build reports the fake's executable")
    })
    .clone()
}

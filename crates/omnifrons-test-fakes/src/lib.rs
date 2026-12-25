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

/// Writes an executable script at `path` that no thread of this process
/// holds a writable descriptor to, so running it at once cannot fail with
/// `ETXTBSY` ("Text file busy").
///
/// `std::fs::write` keeps the new file open for writing for a moment. A
/// test thread that forks in that moment hands the descriptor to a child,
/// which keeps it until its own `exec`, and `execve` of the script fails
/// while any process holds it. Here the content goes to a non-executable
/// sibling first, a child process (`cp`) creates `path` from it and is
/// waited for, and only then is the mode set (a `chmod` needs no
/// descriptor). The first run of the script, by a test or by Git or
/// product code, is therefore never racing a writer.
///
/// # Panics
///
/// Panics when the sibling cannot be written, `cp` cannot create `path`, or
/// the mode cannot be set: a test that needs the script cannot go on
/// without it.
#[cfg(unix)]
pub fn write_executable(path: &std::path::Path, content: impl AsRef<[u8]>) {
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::atomic::{AtomicU32, Ordering};

    static NEXT: AtomicU32 = AtomicU32::new(0);
    let mut name = path.file_name().expect("a file name").to_os_string();
    name.push(format!(
        ".staged-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let staged = path.with_file_name(name);
    std::fs::write(&staged, content).expect("the staged script is written");
    let copied = Command::new("cp").arg(&staged).arg(path).status();
    std::fs::remove_file(&staged).expect("the staged script is removed");
    match copied {
        Ok(status) if status.success() => {}
        outcome => panic!("cp creates the script {}: {outcome:?}", path.display()),
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .expect("the script is made executable");
}

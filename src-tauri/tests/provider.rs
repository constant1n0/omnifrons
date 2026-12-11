//! Pins from source what the Proton Drive provider's commands (issue #269)
//! must keep: they are registered, and the binary is never found on `PATH`
//! or spawned by the shell itself (the adapter runs the one approved
//! absolute path).

use std::fs;

/// A shell source file with its line endings normalized to `\n`.
fn source(relative: &str) -> String {
    let path = format!("{}/{relative}", env!("CARGO_MANIFEST_DIR"));
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {path}: {e}"))
        .replace("\r\n", "\n")
}

/// The production code of a source file: the text before its test module,
/// without its comment lines.
fn production(relative: &str) -> String {
    source(relative)
        .split("#[cfg(test)]")
        .next()
        .expect("production code comes first")
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The provider's setup, retry and hydrate commands are registered with
/// the handler.
#[test]
fn the_provider_commands_are_registered() {
    let lib = source("src/lib.rs");
    for command in [
        "provider_status",
        "provider_pick_and_probe",
        "provider_approve",
        "artifact_retry_upload",
        "artifact_hydrate",
    ] {
        assert!(
            lib.contains(&format!("            {command},\n")),
            "{command} is registered"
        );
    }
}

/// S4: no `PATH` lookup, ever. The shell's provider code names no
/// `PATH`, no `which`, and starts no process of its own.
#[test]
fn the_provider_code_never_looks_a_binary_up_on_path() {
    for file in ["src/ipc/provider.rs", "src/provider_state.rs"] {
        let text = production(file);
        for forbidden in ["PATH", "which", "Command::new", "env::var"] {
            assert!(
                !text.contains(forbidden),
                "{file} mentions {forbidden}: the binary is the approved absolute path only"
            );
        }
    }
}

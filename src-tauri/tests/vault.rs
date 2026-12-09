//! Pins which IPC commands the Markdown vault gates (S3: "Las funciones de
//! la bóveda y los traspasos quedan bloqueados hasta que lo arregles y
//! vuelvas a comprobar. Los agentes de los espacios de trabajo siguen
//! funcionando.").
//!
//! The gate is one call, `crate::ipc::vault::require_usable(&app)?`, that
//! must be the first statement of each command that creates, applies or
//! resumes a handoff. A command takes a real `AppHandle`, which only a
//! running Tauri application provides, so the gate's behaviour per state is
//! tested over the managed state (`vault_state`, `ipc::vault`) and this file
//! pins the other half from source: exactly which commands carry the call,
//! and that every command of the handoff surface was decided.

use std::collections::BTreeSet;
use std::fs;

const GATE_CALL: &str = "crate::ipc::vault::require_usable(&app).await?;";

/// The handoff commands refused while the vault is checking, blocked or
/// unavailable: they create (`prepare`, `approve`, `publish`), apply
/// (`claim`) or resume (`resume_prepare`, `resume_start`) a handoff.
const GATED: [&str; 6] = [
    "handoff_prepare",
    "handoff_approve",
    "handoff_publish",
    "handoff_claim",
    "handoff_resume_prepare",
    "handoff_resume_start",
];

/// The handoff commands that stay available whatever the vault says: the
/// listings and the preview only read; consent, the public-remote
/// confirmation, the cancels, the releases, the cleanup and the discard
/// settle or remove what a handoff already left, which a blocked vault must
/// not trap.
const OPEN: [&str; 13] = [
    "handoff_consent_check",
    "handoff_consent_grant",
    "handoff_confirm_public_remote",
    "handoff_cancel",
    "handoff_list_sent",
    "handoff_list_claimed",
    "handoff_list_remote",
    "handoff_receive_preview",
    "handoff_cleanup_stale",
    "handoff_resume_cancel",
    "handoff_resume_release_preview",
    "handoff_resume_release",
    "handoff_discard_unreadable",
];

/// A shell source file with its line endings normalized to `\n`: a Windows
/// checkout may carry `\r\n`, and the parsing below matches `\n`.
fn source(relative: &str) -> String {
    let path = format!("{}/{relative}", env!("CARGO_MANIFEST_DIR"));
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {path}: {e}"))
        .replace("\r\n", "\n")
}

/// Each `#[tauri::command]` function of `handoff.rs` with its body: the
/// text from its opening brace to the closing brace at column zero.
fn handoff_commands() -> Vec<(String, String)> {
    commands_in(&source("src/ipc/handoff.rs"))
}

/// Each `#[tauri::command]` function in `text`, async or not, with its
/// body. Other attributes (`#[allow(..)]`) and doc lines may sit between
/// the command attribute and the function; anything else there, or an
/// attribute with no function after it, fails loudly so that no command is
/// ever skipped silently.
fn commands_in(text: &str) -> Vec<(String, String)> {
    const ATTRIBUTE: &str = "#[tauri::command]\n";
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(ATTRIBUTE) {
        let after = &rest[at + ATTRIBUTE.len()..];
        let mut offset = 0;
        let mut signature = None;
        for line in after.split_inclusive('\n') {
            let trimmed = line.trim_start();
            if trimmed.starts_with("#[") || trimmed.starts_with("///") {
                offset += line.len();
                continue;
            }
            signature = trimmed
                .strip_prefix("pub async fn ")
                .or_else(|| trimmed.strip_prefix("pub fn "))
                .map(|_| offset);
            break;
        }
        let start = signature.expect("a #[tauri::command] attribute is followed by a function");
        let after = &after[start..];
        let name_start = after.find("fn ").expect("a function") + "fn ".len();
        let name_end = after.find('(').expect("a command has parameters");
        let name = after[name_start..name_end].to_string();
        let open = after.find("{\n").expect("a command has a body") + "{\n".len();
        let close = after.find("\n}\n").expect("a command ends at column zero");
        found.push((name, after[open..close].to_string()));
        rest = &after[close..];
    }
    found
}

/// The gate is the first statement of exactly the gated commands, and every
/// command of the handoff surface is decided here, so a new one is gated or
/// opened on purpose.
#[test]
fn the_gate_is_the_first_statement_of_exactly_the_gated_handoff_commands() {
    let commands = handoff_commands();
    let names: BTreeSet<&str> = commands.iter().map(|(name, _)| name.as_str()).collect();
    let decided: BTreeSet<&str> = GATED.iter().chain(OPEN.iter()).copied().collect();
    assert_eq!(
        names, decided,
        "every handoff command is gated or opened on purpose"
    );
    for (name, body) in &commands {
        let first_statement = body
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with("//") && !line.starts_with("use "));
        if GATED.contains(&name.as_str()) {
            assert_eq!(first_statement, Some(GATE_CALL), "{name} refuses first");
            assert_eq!(body.matches(GATE_CALL).count(), 1, "{name} gates once");
        } else {
            assert!(!body.contains("require_usable"), "{name} stays open");
        }
    }
}

/// S3 "Los agentes de los espacios de trabajo siguen funcionando": nothing
/// outside the vault and the gated handoff commands calls the gate.
#[test]
fn nothing_else_in_the_shell_is_gated_by_the_vault() {
    let allowed = ["src/ipc/handoff.rs", "src/ipc/vault.rs"];
    let mut offenders = Vec::new();
    for dir in ["src", "src/ipc"] {
        let path = format!("{}/{dir}", env!("CARGO_MANIFEST_DIR"));
        for entry in fs::read_dir(&path).expect("list") {
            let entry = entry.expect("entry");
            if entry.path().extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            let relative = format!("{dir}/{}", entry.file_name().to_string_lossy());
            let text = fs::read_to_string(entry.path()).expect("read");
            if text.contains("require_usable") && !allowed.contains(&relative.as_str()) {
                offenders.push(relative);
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "gated outside the handoff: {offenders:?}"
    );
}

/// The three vault commands are registered with the handler.
#[test]
fn the_vault_commands_are_registered() {
    let lib = source("src/lib.rs");
    for command in ["vault_pick", "vault_status", "vault_check"] {
        assert!(
            lib.contains(&format!("            {command},\n")),
            "{command} is registered"
        );
    }
}

/// R2/R3 (T2 review): the source pin must see every command, not only the
/// async ones. A synchronous command is listed (so a new one cannot slip
/// past the decided set), the attributes and doc lines between the command
/// attribute and the function are skipped, and the bodies stay apart.
#[test]
fn the_command_parser_lists_synchronous_commands_too() {
    let text = "\
/// Doc.
#[allow(clippy::needless_pass_by_value)]
#[tauri::command]
/// Doc between.
#[allow(clippy::x)]
pub fn handoff_sync(app: AppHandle) -> Vec<String> {
    app.thing();
}

#[tauri::command]
pub async fn handoff_async(
    app: AppHandle,
) -> Result<(), ShellError> {
    crate::ipc::vault::require_usable(&app).await?;
}
";
    let found = commands_in(text);
    let names: Vec<&str> = found.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["handoff_sync", "handoff_async"]);
    assert_eq!(found[0].1.trim(), "app.thing();");
    assert_eq!(found[1].1.trim(), GATE_CALL);
}

/// A command attribute that no function follows is an error, never a
/// command quietly attached to the next function.
#[test]
#[should_panic(expected = "is followed by a function")]
fn the_command_parser_refuses_an_attribute_with_no_function() {
    let _ = commands_in("#[tauri::command]\nconst NOT_A_FUNCTION: u8 = 1;\n");
}

/// R2 (T2 review): a panic of the picker or registration task is its own
/// code, `vault-picker-unavailable`, never the configuration's
/// `vault-config-unavailable`, which says a write failed.
#[test]
fn a_panicked_picker_task_is_not_reported_as_a_configuration_failure() {
    let text = source("src/ipc/vault.rs");
    let production = text
        .split("#[cfg(test)]")
        .next()
        .expect("production code comes first");
    let panicked: Vec<&str> = production.split("task_panicked(").skip(1).collect();
    assert_eq!(panicked.len(), 2, "the picker and the registration");
    for call in panicked {
        let code = call.lines().nth(1).expect("the code argument").trim();
        assert_eq!(code, "ShellErrorCode::VaultPickerUnavailable,");
    }
}

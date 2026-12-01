//! S6: the execution-capable and security-relevant configuration a Git
//! operation against one remote would use, and a digest input that changes
//! when it changes.

use std::path::{Path, PathBuf};

use omnifrons_adapters::git_cli::{ConfigClass, ConfigScope, RemoteConfig};

use crate::support::Sandbox;

fn finding<'a>(config: &'a RemoteConfig, key: &str) -> Vec<&'a str> {
    config
        .findings
        .iter()
        .filter(|finding| finding.key == key)
        .map(|finding| finding.value.as_deref().unwrap_or(""))
        .collect()
}

fn class(config: &RemoteConfig, key: &str) -> ConfigClass {
    config
        .findings
        .iter()
        .find(|finding| finding.key == key)
        .unwrap_or_else(|| panic!("{key} missing from {config:?}"))
        .class
}

fn set(sandbox: &Sandbox, repo: &Path, key: &str, value: &str) {
    sandbox.git(repo, &["config", "--add", key, value]);
}

/// A repository with consent-requiring configuration in the local and
/// global scopes, and entries that belong to no operation on `origin`.
fn configured(sandbox: &Sandbox) -> PathBuf {
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    let set = |key: &str, value: &str| set(sandbox, &repo, key, value);
    set("remote.origin.url", "https://example.com/project.git");
    set("remote.upstream.url", "https://other.example/unrelated.git");
    set("credential.helper", "store");
    set(
        "credential.https://example.com.helper",
        "cache --timeout=60",
    );
    set("core.sshCommand", "ssh -i ~/.ssh/handoff");
    set(
        "url.ssh://git@example.com/.insteadOf",
        "https://example.com/",
    );
    set(
        "url.https://mirror.invalid/.insteadOf",
        "https://other.example/",
    );
    set("filter.upper.clean", "tr a-z A-Z");
    set("core.fsmonitor", "true");
    set("diff.external", "difftool.sh");
    set("http.proxy", "http://proxy.invalid:3128");
    set("alias.st", "status");
    set("alias.boom", "!rm -rf /");
    // The global scope is read too (the sandbox HOME's .gitconfig).
    sandbox.git(
        &repo,
        &["config", "--global", "credential.helper", "global-helper"],
    );
    repo
}

#[test]
fn classification_lists_credential_helpers_ssh_command_and_remote_rewrites() {
    let sandbox = Sandbox::new("config");
    let repo = configured(&sandbox);
    let config = sandbox
        .cli
        .classify_config(&repo, "origin")
        .expect("classify");
    assert_eq!(config.remote, "origin");
    assert_eq!(
        finding(&config, "credential.helper"),
        ["global-helper", "store"]
    );
    assert_eq!(
        finding(&config, "credential.https://example.com.helper"),
        ["cache --timeout=60"]
    );
    assert_eq!(
        finding(&config, "core.sshcommand"),
        ["ssh -i ~/.ssh/handoff"]
    );
    assert_eq!(
        finding(&config, "remote.origin.url"),
        ["https://example.com/project.git"]
    );
    assert_eq!(
        finding(&config, "url.ssh://git@example.com/.insteadof"),
        ["https://example.com/"]
    );
    assert_eq!(finding(&config, "filter.upper.clean"), ["tr a-z A-Z"]);
    assert_eq!(finding(&config, "core.fsmonitor"), ["true"]);
    assert_eq!(finding(&config, "diff.external"), ["difftool.sh"]);
    assert_eq!(finding(&config, "alias.boom"), ["!rm -rf /"]);
    assert_eq!(
        class(&config, "credential.helper"),
        ConfigClass::ExecutionCapable
    );
    assert_eq!(
        class(&config, "core.sshcommand"),
        ConfigClass::ExecutionCapable
    );
    assert_eq!(class(&config, "http.proxy"), ConfigClass::SecurityRelevant);
    let scopes: Vec<&ConfigScope> = config
        .findings
        .iter()
        .filter(|finding| finding.key == "credential.helper")
        .map(|finding| &finding.scope)
        .collect();
    assert_eq!(scopes, [&ConfigScope::Global, &ConfigScope::Local]);

    // Another remote's URL, a rewrite of another URL, a plain alias, and
    // the adapter's own `-c` hardening are not this remote's concern.
    for absent in [
        "remote.upstream.url",
        "url.https://mirror.invalid/.insteadof",
        "alias.st",
        "core.hookspath",
    ] {
        assert!(
            finding(&config, absent).is_empty(),
            "{absent} listed: {config:?}"
        );
    }
    assert!(
        config
            .findings
            .iter()
            .all(|f| f.scope != ConfigScope::Command)
    );
}

#[test]
fn the_digest_input_is_stable_and_follows_listed_entries_only() {
    let sandbox = Sandbox::new("config-digest");
    let repo = configured(&sandbox);
    let set = |key: &str, value: &str| set(&sandbox, &repo, key, value);
    let config = sandbox
        .cli
        .classify_config(&repo, "origin")
        .expect("classify");
    let again = sandbox
        .cli
        .classify_config(&repo, "origin")
        .expect("classify again");
    assert_eq!(config.digest_input(), again.digest_input());
    set("credential.helper", "osxkeychain");
    let changed = sandbox
        .cli
        .classify_config(&repo, "origin")
        .expect("classify changed");
    assert_ne!(config.digest_input(), changed.digest_input());
    // ... but not with an unrelated, non-executing entry.
    set("user.name", "Someone Else");
    let unrelated = sandbox
        .cli
        .classify_config(&repo, "origin")
        .expect("classify unrelated");
    assert_eq!(changed.digest_input(), unrelated.digest_input());
}

#[test]
fn findings_hide_credentials_embedded_in_urls() {
    let sandbox = Sandbox::new("config-redact");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    sandbox.git(
        &repo,
        &[
            "config",
            "remote.origin.url",
            "https://user:s3cretpassw0rd@example.com/p.git",
        ],
    );
    let config = sandbox
        .cli
        .classify_config(&repo, "origin")
        .expect("classify");
    let shown = format!("{config:?}");
    assert!(!shown.contains("s3cretpassw0rd"), "{shown}");
    assert_eq!(
        finding(&config, "remote.origin.url"),
        ["https://user:<redacted>@example.com/p.git"]
    );
    // The digest still sees the raw value, so a changed password re-asks.
    let before = config.digest_input();
    sandbox.git(
        &repo,
        &[
            "config",
            "remote.origin.url",
            "https://user:other-passw0rd@example.com/p.git",
        ],
    );
    let after = sandbox
        .cli
        .classify_config(&repo, "origin")
        .expect("classify")
        .digest_input();
    assert_ne!(before, after);
}

/// `ssh.variant` decides how Git runs the SSH command (which options it
/// passes, and with `auto` a first `-G` run), so it is listed with
/// `core.sshCommand` and changing it asks for consent again.
#[test]
fn the_ssh_variant_is_listed_with_the_ssh_command() {
    let sandbox = Sandbox::new("config-ssh-variant");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    set(
        &sandbox,
        &repo,
        "remote.origin.url",
        "ssh://example.invalid/p.git",
    );
    set(&sandbox, &repo, "core.sshCommand", "ssh");
    set(&sandbox, &repo, "ssh.variant", "simple");
    let config = sandbox
        .cli
        .classify_config(&repo, "origin")
        .expect("classify");
    assert_eq!(finding(&config, "ssh.variant"), ["simple"]);
    assert_eq!(class(&config, "ssh.variant"), ConfigClass::ExecutionCapable);
    sandbox.git(&repo, &["config", "ssh.variant", "plink"]);
    let changed = sandbox
        .cli
        .classify_config(&repo, "origin")
        .expect("classify changed");
    assert_ne!(config.digest_input(), changed.digest_input());
}

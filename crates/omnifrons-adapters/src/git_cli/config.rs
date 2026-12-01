//! Classifying the configuration a Git operation against one remote would
//! use (S6; TM-001 § Git's two classes), and neutralizing filter drivers.

use std::ffi::OsString;
use std::fmt;
use std::path::Path;

use super::error::GitError;
use super::exec::LISTING_STDOUT_LIMIT;
use super::types::redact_for_display;
use super::{GitCli, not_an_option};

/// Where a configuration entry came from (`git config --show-scope`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConfigScope {
    System,
    Global,
    Local,
    Worktree,
    /// `-c` on the command line: only the adapter's own hardening, so
    /// never reported as a finding.
    Command,
    Other(String),
}

impl ConfigScope {
    fn parse(text: &str) -> Self {
        match text {
            "system" => Self::System,
            "global" => Self::Global,
            "local" => Self::Local,
            "worktree" => Self::Worktree,
            "command" => Self::Command,
            other => Self::Other(other.to_owned()),
        }
    }

    fn as_str(&self) -> &str {
        match self {
            Self::System => "system",
            Self::Global => "global",
            Self::Local => "local",
            Self::Worktree => "worktree",
            Self::Command => "command",
            Self::Other(text) => text,
        }
    }
}

/// TM-001's two classes of consent-requiring configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigClass {
    /// Runs code, or chooses what runs (helpers, commands, filters,
    /// drivers, includes, URL rewriting, the remote's own URL).
    ExecutionCapable,
    /// Runs nothing but redirects or weakens a channel (proxies, TLS
    /// verification, credential options, protocol allowlists).
    SecurityRelevant,
}

/// One consent-requiring configuration entry, display-safe: `key` and
/// `value` have URL userinfo and secret-shaped tokens redacted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigFinding {
    pub scope: ConfigScope,
    /// Git's canonical key (`section.subsection.name`, section and name
    /// lowercased), redacted.
    pub key: String,
    /// `None` for a key set without a value (`[core] fsmonitor`).
    pub value: Option<String>,
    pub class: ConfigClass,
}

/// The consent-requiring configuration a Git operation against `remote`
/// would use, in Git's order (system, global, local, worktree; file order
/// within each).
#[derive(Clone, PartialEq, Eq)]
pub struct RemoteConfig {
    pub remote: String,
    pub findings: Vec<ConfigFinding>,
    /// Raw `(scope, key, value)` triples behind `findings`, for
    /// [`RemoteConfig::digest_input`] only.
    raw: Vec<(ConfigScope, String, Option<String>)>,
}

impl fmt::Debug for RemoteConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteConfig")
            .field("remote", &self.remote)
            .field("findings", &self.findings)
            .finish_non_exhaustive()
    }
}

impl RemoteConfig {
    /// The stable byte string consent for this remote is bound to: a
    /// version tag and the remote, then every finding's raw scope, key,
    /// and value, sorted by key (stably, so a multi-valued key such as
    /// `credential.helper` keeps Git's order, which decides which helper
    /// runs first). Any change to a listed entry changes it.
    ///
    /// It carries raw values, and a URL or header can hold a credential:
    /// hash it, never store or log it.
    #[must_use]
    pub fn digest_input(&self) -> Vec<u8> {
        let mut sorted: Vec<&(ConfigScope, String, Option<String>)> = self.raw.iter().collect();
        sorted.sort_by(|a, b| a.1.cmp(&b.1));
        let mut out = b"omnifrons-git-config-v1\0".to_vec();
        out.extend_from_slice(self.remote.as_bytes());
        out.push(0);
        for (scope, key, value) in sorted {
            out.extend_from_slice(scope.as_str().as_bytes());
            out.push(0);
            out.extend_from_slice(key.as_bytes());
            out.push(0);
            match value {
                Some(value) => {
                    out.push(b'=');
                    out.extend_from_slice(value.as_bytes());
                }
                None => out.push(b'!'),
            }
            out.push(0);
        }
        out
    }
}

/// One `git config --list --show-scope -z` record.
pub(super) struct RawEntry {
    pub scope: ConfigScope,
    pub key: String,
    pub value: Option<String>,
}

impl GitCli {
    /// The consent-requiring configuration a Git operation against
    /// `remote` (a remote name, or a URL or path used directly) would use
    /// in `repo`.
    ///
    /// # Errors
    /// A refused remote, or a failed `git config --list`.
    pub fn classify_config(&self, repo: &Path, remote: &str) -> Result<RemoteConfig, GitError> {
        not_an_option("classify config", "remote", remote)?;
        let entries = self.list_config(repo)?;
        let remote_lower = remote.to_ascii_lowercase();
        // The URLs `insteadOf` rewriting would apply to: the remote's
        // configured `url`/`pushurl`, or the remote itself when it is used
        // as a URL directly.
        let mut urls: Vec<String> = entries
            .iter()
            .filter(|entry| is_remote_url_key(&entry.key, &remote_lower))
            .filter_map(|entry| entry.value.clone())
            .collect();
        if urls.is_empty() {
            urls.push(remote.to_owned());
        }
        let mut findings = Vec::new();
        let mut raw = Vec::new();
        for entry in entries {
            let Some(class) = classify(&entry, &remote_lower, &urls) else {
                continue;
            };
            findings.push(ConfigFinding {
                scope: entry.scope.clone(),
                key: redact_for_display(&entry.key),
                value: entry.value.as_deref().map(redact_for_display),
                class,
            });
            raw.push((entry.scope, entry.key, entry.value));
        }
        Ok(RemoteConfig {
            remote: remote.to_owned(),
            findings,
            raw,
        })
    }

    /// Every configuration entry Git sees in `repo` (`config --list
    /// --show-scope -z`, includes followed), the adapter's own `-c`
    /// hardening left out.
    pub(super) fn list_config(&self, repo: &Path) -> Result<Vec<RawEntry>, GitError> {
        let stdout = self.exec.run_ok(
            self.local("config", repo)
                .args(["config", "--list", "--show-scope", "-z"])
                .stdout_limit(LISTING_STDOUT_LIMIT),
        )?;
        let mut fields = stdout.split(|&b| b == 0);
        let mut entries = Vec::new();
        while let Some(scope) = fields.next() {
            if scope.is_empty() {
                break;
            }
            let record = fields
                .next()
                .ok_or_else(|| GitError::malformed("config", "a scope without an entry"))?;
            let record = String::from_utf8_lossy(record);
            let (key, value) = match record.split_once('\n') {
                Some((key, value)) => (key.to_owned(), Some(value.to_owned())),
                None => (record.into_owned(), None),
            };
            let scope = ConfigScope::parse(&String::from_utf8_lossy(scope));
            if scope != ConfigScope::Command {
                entries.push(RawEntry { scope, key, value });
            }
        }
        Ok(entries)
    }

    /// `-c` options that turn every configured filter driver into a no-op
    /// for one call: an empty `clean`, `smudge`, and `process` command runs
    /// nothing, and `required=false` keeps Git from failing because of it.
    ///
    /// # Errors
    /// [`GitError::UnsupportedFilterDriver`] when a driver's name cannot be
    /// carried by `-c` (see `addressable_by_option`): the call must not
    /// run at all, since that driver would stay live. Or a failed `git
    /// config --list`.
    pub(super) fn filter_neutralizers(&self, repo: &Path) -> Result<Vec<OsString>, GitError> {
        let mut drivers: Vec<String> = self
            .list_config(repo)?
            .into_iter()
            .filter_map(|entry| {
                let (section, subsection, _) = split_key(&entry.key)?;
                (section == "filter")
                    .then(|| subsection.map(str::to_owned))
                    .flatten()
            })
            .collect();
        drivers.sort();
        drivers.dedup();
        if let Some(driver) = drivers.iter().find(|d| !addressable_by_option(d)) {
            return Err(GitError::UnsupportedFilterDriver {
                driver: redact_for_display(driver),
            });
        }
        let mut args = Vec::new();
        for driver in drivers {
            for (name, value) in [
                ("clean", ""),
                ("smudge", ""),
                ("process", ""),
                ("required", "false"),
            ] {
                args.push(OsString::from("-c"));
                args.push(OsString::from(format!("filter.{driver}.{name}={value}")));
            }
        }
        Ok(args)
    }
}

/// Whether a `-c filter.<driver>.<name>=<value>` option reaches the driver
/// named `driver`. Git splits a `-c` parameter at its first `=`, so an `=`
/// in the name moves the rest into the value; a newline is not a valid key
/// character; and a U+FFFD may stand for bytes that were not UTF-8 in the
/// configuration (read lossily), which the option would not reproduce.
fn addressable_by_option(driver: &str) -> bool {
    !driver.contains(['=', '\n', '\0', char::REPLACEMENT_CHARACTER])
}

/// `key` as `(section, subsection, name)`: Git lowercases the section and
/// the name; the subsection (which may contain dots) is kept verbatim.
fn split_key(key: &str) -> Option<(&str, Option<&str>, &str)> {
    let (section, rest) = key.split_once('.')?;
    match rest.rsplit_once('.') {
        Some((subsection, name)) => Some((section, Some(subsection), name)),
        None => Some((section, None, rest)),
    }
}

fn is_remote_url_key(key: &str, remote_lower: &str) -> bool {
    matches!(
        split_key(key),
        Some(("remote", Some(name), "url" | "pushurl")) if name.to_ascii_lowercase() == remote_lower
    )
}

/// The class of `entry` for an operation against the remote named
/// `remote_lower` (lowercased) whose URLs are `urls`, or `None` when the
/// entry does not need consent. The lists are TM-001 § Git's two classes
/// (open decision D2), plus a remote's `uploadpack`/`receivepack`/`vcs`
/// and `core.gitProxy`, which also choose a program Git runs, and
/// `ssh.variant`, which chooses how Git runs the SSH command (its options,
/// and with `auto` a first `-G` run).
fn classify(entry: &RawEntry, remote_lower: &str, urls: &[String]) -> Option<ConfigClass> {
    use ConfigClass::{ExecutionCapable as Exec, SecurityRelevant as Sec};
    let (section, subsection, name) = split_key(&entry.key)?;
    let value = entry.value.as_deref().unwrap_or("");
    match (section, subsection, name) {
        (
            "core",
            None,
            "sshcommand" | "gitproxy" | "fsmonitor" | "pager" | "editor" | "askpass",
        )
        | ("ssh", None, "variant")
        | ("sequence", None, "editor")
        | ("diff", None, "external")
        | ("diff", Some(_), "command" | "textconv")
        | ("merge", Some(_), "driver")
        | ("filter", Some(_), "clean" | "smudge" | "process")
        | ("gpg", _, "program")
        | ("include", None, "path")
        | ("includeif", Some(_), "path")
        | ("safe", None, "directory")
        | ("credential", _, "helper")
        | ("submodule", Some(_), "url") => Some(Exec),
        ("alias", None, _) | ("submodule", Some(_), "update") if value.starts_with('!') => {
            Some(Exec)
        }
        ("remote", Some(remote), name) if remote.to_ascii_lowercase() == remote_lower => match name
        {
            "url" | "pushurl" | "uploadpack" | "receivepack" | "vcs" => Some(Exec),
            "proxy" | "proxyauthmethod" => Some(Sec),
            _ => None,
        },
        ("url", Some(_), "insteadof" | "pushinsteadof")
            if urls.iter().any(|url| url.starts_with(value)) =>
        {
            Some(Exec)
        }
        ("credential", _, _) | ("protocol", _, "allow") => Some(Sec),
        ("http", _, name)
            if name.starts_with("proxy") || name.starts_with("ssl") || name == "extraheader" =>
        {
            Some(Sec)
        }
        _ => None,
    }
}

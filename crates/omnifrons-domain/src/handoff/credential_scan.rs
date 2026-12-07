//! Secret rules for a handoff candidate (S4, threat model GIT-7, target
//! architecture § Initial exclusions and blocks: "Known credential
//! locations and detected high-risk secret material block inclusion").
//!
//! Two independent checks, either of which blocks an included path:
//!
//! - [`credential_path_rule`]: the file name, matched case-insensitively
//!   against these rules:
//!   - [`CredentialPathRule::DotEnv`]: `.env` and `.env.<anything>`, except
//!     the conventional templates `.env.example`, `.env.sample` and
//!     `.env.template` (their content is still scanned);
//!   - [`CredentialPathRule::SshPrivateKey`]: `id_<algorithm>` for `rsa`,
//!     `dsa`, `ecdsa`, `ed25519`, `ecdsa_sk`, `ed25519_sk` or `xmss`,
//!     alone or followed by `_`, `-` or `.` and more (`id_rsa_github`,
//!     `id_rsa.bak`), but never a `.pub` public key; a name like
//!     `id_map.rs` is not a key;
//!   - [`CredentialPathRule::KeyMaterial`]: the extensions `.pem`, `.key`,
//!     `.p12`, `.pfx`, `.jks`, `.keystore` and `.ppk`;
//!   - [`CredentialPathRule::CredentialStore`]: `.netrc`, `_netrc`,
//!     `.git-credentials`, `.pgpass`, `.pypirc` and `.htpasswd`.
//! - [`scan_content`]: the [`scrub_secrets`] heuristic applied to a text
//!   file's bytes: a text whose scrub differs from itself holds a
//!   secret-shaped value (the idiom `switch_checkpoint` applies to paths).
//!   Binary content (a NUL in its first [`BINARY_SNIFF_BYTES`] bytes,
//!   Git's own test) is **not** text-scanned; binary files need an
//!   explicit opt-in instead (S3 assumption).
//!
//! Detection cannot prove absence (RSP-001 D6): the heuristic flags some
//! harmless values (any run of 40 or more token characters that is not a
//! lowercase SHA-256 digest) and misses secrets of other shapes. Git
//! object ids (40 lowercase hex characters) and subresource-integrity
//! values are set aside before it runs (user choice), so a credential of
//! exactly that hex shape passes. The threat model discloses both gaps.

use crate::redaction::scrub_secrets;

use super::manifest::RepoPath;

/// The credential path rule a file name matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CredentialPathRule {
    /// `.env` or `.env.<anything>` but a template.
    DotEnv,
    /// An SSH private key's conventional name.
    SshPrivateKey,
    /// A key or certificate container extension.
    KeyMaterial,
    /// A file that stores credentials for a tool.
    CredentialStore,
}

impl CredentialPathRule {
    /// Every rule.
    pub const ALL: [Self; 4] = [
        Self::DotEnv,
        Self::SshPrivateKey,
        Self::KeyMaterial,
        Self::CredentialStore,
    ];

    /// The rule's stable token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DotEnv => "dot-env",
            Self::SshPrivateKey => "ssh-private-key",
            Self::KeyMaterial => "key-material",
            Self::CredentialStore => "credential-store",
        }
    }

    /// The rule `token` names, or `None`.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|rule| rule.as_str() == token)
    }
}

const DOTENV_TEMPLATES: [&str; 3] = [".env.example", ".env.sample", ".env.template"];
const SSH_KEY_ALGORITHMS: [&str; 7] = [
    "ecdsa_sk",
    "ed25519_sk",
    "rsa",
    "dsa",
    "ecdsa",
    "ed25519",
    "xmss",
];
const KEY_EXTENSIONS: [&str; 7] = [".pem", ".key", ".p12", ".pfx", ".jks", ".keystore", ".ppk"];
const CREDENTIAL_STORES: [&str; 6] = [
    ".netrc",
    "_netrc",
    ".git-credentials",
    ".pgpass",
    ".pypirc",
    ".htpasswd",
];

/// The credential path rule `path`'s file name matches, or `None`.
#[must_use]
pub fn credential_path_rule(path: &RepoPath) -> Option<CredentialPathRule> {
    let text = path.as_str();
    let name = text.rsplit('/').next().unwrap_or(text).to_ascii_lowercase();
    if name == ".env" || (name.starts_with(".env.") && !DOTENV_TEMPLATES.contains(&name.as_str())) {
        return Some(CredentialPathRule::DotEnv);
    }
    if is_ssh_private_key_name(&name) {
        return Some(CredentialPathRule::SshPrivateKey);
    }
    if KEY_EXTENSIONS
        .iter()
        .any(|extension| name.len() > extension.len() && name.ends_with(extension))
    {
        return Some(CredentialPathRule::KeyMaterial);
    }
    if CREDENTIAL_STORES.contains(&name.as_str()) {
        return Some(CredentialPathRule::CredentialStore);
    }
    None
}

/// `id_<algorithm>`, alone or followed by `_`, `-` or `.`, not `.pub`.
fn is_ssh_private_key_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("id_") else {
        return false;
    };
    let public = std::path::Path::new(name)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pub"));
    !public
        && SSH_KEY_ALGORITHMS.iter().any(|algorithm| {
            rest.strip_prefix(algorithm)
                .is_some_and(|tail| tail.is_empty() || tail.starts_with(['_', '-', '.']))
        })
}

/// How many leading bytes [`scan_content`] searches for a NUL, as Git's
/// binary test does.
pub const BINARY_SNIFF_BYTES: usize = 8000;

/// What [`scan_content`] found in a file's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContentScan {
    /// Text with no secret-shaped value.
    Clean,
    /// Text holding a value [`scrub_secrets`] would redact, once Git object
    /// ids and integrity values are set aside.
    SecretShaped,
    /// Binary content, not text-scanned.
    Binary,
}

/// Scan a file's bytes: binary when a NUL appears in the first
/// [`BINARY_SNIFF_BYTES`]; otherwise text, read lossily when it is not
/// UTF-8, and secret-shaped when [`scrub_secrets`] changes it after the
/// known digest shapes are set aside (`mask_known_digests`). A 40-hex run
/// that is the value of a secret-labelled key (`SECRET_KEY_PARTS`, used
/// for that purpose only) is not set aside, so `TOKEN=<40 hex>` is
/// secret-shaped while a bare commit id stays clean.
#[must_use]
pub fn scan_content(bytes: &[u8]) -> ContentScan {
    let head = &bytes[..bytes.len().min(BINARY_SNIFF_BYTES)];
    if head.contains(&0) {
        return ContentScan::Binary;
    }
    let text = mask_known_digests(&String::from_utf8_lossy(bytes));
    if scrub_secrets(&text) == text {
        ContentScan::Clean
    } else {
        ContentScan::SecretShaped
    }
}

/// Subresource-integrity prefixes and the length of their base64 value,
/// padding included.
const INTEGRITY_FORMS: [(&[u8], usize); 3] = [(b"sha256-", 44), (b"sha384-", 64), (b"sha512-", 88)];

/// `text` with each known non-secret digest shape replaced by one space,
/// so the long-run rule of [`scrub_secrets`] does not read it as a
/// secret (user choice, 2026-12-01: lockfiles and docs quote them):
/// - a Git object id: exactly 40 lowercase hex characters, with no letter
///   or digit on either side, unless it is the value of a secret-labelled
///   key: on the same line, a key (letters, digits, `_`, `-`, `.`,
///   optionally quoted) whose lowercase form contains one of
///   `SECRET_KEY_PARTS`, then optional spaces, `=` or `:`, optional
///   spaces and an optional opening quote. The key list serves only this
///   decision and is separate from [`scrub_secrets`];
/// - a subresource-integrity value (`sha256-`, `sha384-` or `sha512-` and
///   its base64 digest, as npm lockfiles write), with no letter or digit
///   before it.
///
/// Every other shape is scanned as before. The shapes replaced are ASCII,
/// so every cut is a character boundary.
fn mask_known_digests(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let (mut index, mut copied) = (0, 0);
    while index < bytes.len() {
        let after_boundary = index == 0 || !bytes[index - 1].is_ascii_alphanumeric();
        if let Some(len) = after_boundary
            .then(|| known_digest_len(&bytes[index..]))
            .flatten()
            .filter(|_| !is_secret_labelled_value(bytes, index))
        {
            out.push_str(&text[copied..index]);
            out.push(' ');
            index += len;
            copied = index;
        } else {
            index += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Key-name fragments (lowercase) that make a key secret-labelled. A key
/// matches when its lowercase form contains a fragment as a substring, so
/// `client_secret` and `github_token` match through `secret` and `token`
/// and need no entry of their own. A bare `auth` is left out on purpose: it
/// would match `author`.
const SECRET_KEY_PARTS: [&str; 15] = [
    "token",
    "secret",
    "password",
    "passwd",
    "passphrase",
    "apikey",
    "api_key",
    "api-key",
    "credential",
    "private_key",
    "privatekey",
    "access_key",
    "accesskey",
    "auth_key",
    "authkey",
];

const fn is_key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
}

/// Whether the value starting at `at` follows, on the same line, a
/// secret-labelled key: optional opening quote, optional spaces, `=` or
/// `:`, optional spaces, then the key, optionally closed by a quote.
fn is_secret_labelled_value(bytes: &[u8], at: usize) -> bool {
    let mut end = at;
    if end > 0 && matches!(bytes[end - 1], b'"' | b'\'') {
        end -= 1;
    }
    while end > 0 && matches!(bytes[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    if end == 0 || !matches!(bytes[end - 1], b'=' | b':') {
        return false;
    }
    end -= 1;
    while end > 0 && matches!(bytes[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    if end > 0 && matches!(bytes[end - 1], b'"' | b'\'') {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && is_key_byte(bytes[start - 1]) {
        start -= 1;
    }
    let key = String::from_utf8_lossy(&bytes[start..end]).to_ascii_lowercase();
    SECRET_KEY_PARTS.iter().any(|part| key.contains(part))
}

/// The length of the known digest shape `rest` starts with, if any.
fn known_digest_len(rest: &[u8]) -> Option<usize> {
    integrity_len(rest).or_else(|| git_object_id_len(rest))
}

fn git_object_id_len(rest: &[u8]) -> Option<usize> {
    let hex = rest
        .iter()
        .take_while(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
        .count();
    let ends = rest
        .get(40)
        .is_none_or(|byte| !byte.is_ascii_alphanumeric());
    (hex == 40 && ends).then_some(40)
}

fn integrity_len(rest: &[u8]) -> Option<usize> {
    INTEGRITY_FORMS.iter().find_map(|&(prefix, value_len)| {
        let tail = rest.strip_prefix(prefix)?;
        let len = tail
            .iter()
            .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
            .count();
        let value = &tail[..len];
        let padding = value.iter().position(|byte| *byte == b'=').unwrap_or(len);
        let padded = value[padding..].iter().all(|byte| *byte == b'=') && len - padding <= 2;
        (len == value_len && padded).then_some(prefix.len() + value_len)
    })
}

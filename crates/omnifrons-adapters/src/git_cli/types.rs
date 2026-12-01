//! Value types [`super::GitCli`] returns: object names, file modes,
//! repository-relative paths, and remote URLs.

use std::fmt;
use std::path::{Path, PathBuf};

/// A Git object name: 40 (SHA-1) or 64 (SHA-256) lowercase hex digits.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectId(String);

impl ObjectId {
    /// `text` as an object name, or `None` when it is not 40 or 64
    /// lowercase hex digits.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        (hex && matches!(text.len(), 40 | 64)).then(|| Self(text.to_owned()))
    }

    /// The all-zero name of `format`: Git's "no object" (a ref that must
    /// not exist yet, a deleted index entry).
    #[must_use]
    pub fn zero(format: ObjectFormat) -> Self {
        Self("0".repeat(format.hex_len()))
    }

    /// The hex digits.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether this is the all-zero name.
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.0.bytes().all(|b| b == b'0')
    }
}

impl fmt::Debug for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The hash a repository names its objects with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectFormat {
    Sha1,
    Sha256,
}

impl ObjectFormat {
    /// How many hex digits one object name has.
    #[must_use]
    pub const fn hex_len(self) -> usize {
        match self {
            Self::Sha1 => 40,
            Self::Sha256 => 64,
        }
    }
}

/// A file mode as Git records it in a tree or the index (octal).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileMode(u32);

impl FileMode {
    /// No entry (`000000`): the path is absent on that side.
    pub const ABSENT: Self = Self(0);
    pub const REGULAR: Self = Self(0o100_644);
    pub const EXECUTABLE: Self = Self(0o100_755);
    pub const SYMLINK: Self = Self(0o120_000);
    /// A submodule pointer.
    pub const GITLINK: Self = Self(0o160_000);
    pub const TREE: Self = Self(0o040_000);

    /// `text` (octal digits, as Git prints a mode) as a mode.
    #[must_use]
    pub fn parse_octal(text: &str) -> Option<Self> {
        if text.is_empty() || text.len() > 6 {
            return None;
        }
        u32::from_str_radix(text, 8).ok().map(Self)
    }

    /// The raw mode bits.
    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }

    #[must_use]
    pub const fn is_absent(self) -> bool {
        self.0 == 0
    }

    /// A regular file, executable or not.
    #[must_use]
    pub const fn is_regular(self) -> bool {
        self.0 == Self::REGULAR.0 || self.0 == Self::EXECUTABLE.0
    }

    #[must_use]
    pub const fn is_symlink(self) -> bool {
        self.0 == Self::SYMLINK.0
    }

    #[must_use]
    pub const fn is_gitlink(self) -> bool {
        self.0 == Self::GITLINK.0
    }

    /// The object type this mode names in a tree (`file`, `symlink`,
    /// `gitlink`, `tree`), so a type change can be told from a content
    /// or permission change.
    pub(super) const fn type_bits(self) -> u32 {
        self.0 & 0o170_000
    }
}

impl fmt::Debug for FileMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:06o}", self.0)
    }
}

impl fmt::Display for FileMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:06o}", self.0)
    }
}

/// A repository-relative path as Git spells it: `/`-separated bytes with
/// no leading `/`, not necessarily UTF-8 (Git paths are bytes on Unix).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GitPath(Vec<u8>);

impl GitPath {
    /// `bytes` as a path, exactly as given.
    #[must_use]
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Self {
        Self(bytes.into())
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The path as text, when it is UTF-8.
    #[must_use]
    pub fn to_str(&self) -> Option<&str> {
        std::str::from_utf8(&self.0).ok()
    }

    /// Whether the path is a plain relative path a candidate may name:
    /// non-empty `/`-separated components, none empty, `.`, `..`, or
    /// `.git` (any case), and no NUL or backslash.
    #[must_use]
    pub fn is_safe_relative(&self) -> bool {
        !self.0.is_empty()
            && !self.0.iter().any(|&b| b == 0 || b == b'\\')
            && self.0.split(|&b| b == b'/').all(|component| {
                !component.is_empty()
                    && component != b"."
                    && component != b".."
                    && !component.eq_ignore_ascii_case(b".git")
            })
    }

    /// This path under `root` on the local filesystem, or `None` when the
    /// bytes cannot name a local file (not UTF-8 on a non-Unix system).
    #[must_use]
    pub fn under(&self, root: &Path) -> Option<PathBuf> {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            Some(root.join(std::ffi::OsStr::from_bytes(&self.0)))
        }
        #[cfg(not(unix))]
        {
            self.to_str().map(|text| root.join(text))
        }
    }
}

impl From<&str> for GitPath {
    fn from(text: &str) -> Self {
        Self(text.as_bytes().to_vec())
    }
}

impl fmt::Debug for GitPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", String::from_utf8_lossy(&self.0))
    }
}

impl fmt::Display for GitPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&String::from_utf8_lossy(&self.0))
    }
}

/// A remote URL as Git resolved it (after `url.*.insteadOf`). It can carry
/// credentials (`https://user:token@host/...`), so `Debug` and
/// [`RemoteUrl::redacted`] hide them; only [`RemoteUrl::as_str`] gives the
/// raw text, for a scheme check or a digest.
#[derive(Clone, PartialEq, Eq)]
pub struct RemoteUrl(String);

impl RemoteUrl {
    pub(super) fn new(raw: String) -> Self {
        Self(raw)
    }

    /// The raw URL, credentials included when the configuration has them.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The URL scheme (`https`, `ssh`, `file`, ...), lowercased, or `None`
    /// for a local path or an scp-like `user@host:path` address.
    #[must_use]
    pub fn scheme(&self) -> Option<String> {
        let (scheme, _) = self.0.split_once("://")?;
        let valid = !scheme.is_empty()
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
        valid.then(|| scheme.to_ascii_lowercase())
    }

    /// The URL with any password and secret-shaped token replaced, safe
    /// for a log or the UI.
    #[must_use]
    pub fn redacted(&self) -> String {
        redact_for_display(&self.0)
    }
}

impl fmt::Debug for RemoteUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RemoteUrl({:?})", self.redacted())
    }
}

/// `text` with the password of every `scheme://user:password@host` it
/// contains replaced and every secret-shaped value scrubbed
/// (`omnifrons_domain::redaction::scrub_secrets`, which also catches a
/// token-shaped user name such as `ghp_...`).
#[must_use]
pub fn redact_for_display(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let authority_end = tail.find(['/', '?', '#']).unwrap_or(tail.len());
        let authority = &tail[..authority_end];
        match authority.rfind('@').map(|at| authority.split_at(at)) {
            Some((userinfo, host)) if userinfo.contains(':') => {
                let user = userinfo.split_once(':').map_or("", |(user, _)| user);
                out.push_str(user);
                out.push(':');
                out.push_str(omnifrons_domain::redaction::REDACTED);
                out.push_str(host);
            }
            _ => out.push_str(authority),
        }
        rest = &tail[authority_end..];
    }
    out.push_str(rest);
    omnifrons_domain::redaction::scrub_secrets(&out)
}

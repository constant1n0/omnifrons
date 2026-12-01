//! The installed Git's version, recorded once when the adapter is built.

use std::fmt;

/// The oldest Git whose flags every adapter call relies on: `fetch
/// --no-write-fetch-head` (2.29) is the newest of them (`config
/// --show-scope` 2.26, `rev-parse --show-object-format` 2.25, `status
/// --no-renames` 2.18, `%(upstream:remotename)` 2.16, `GIT_OPTIONAL_LOCKS`
/// 2.15).
pub const MINIMUM_GIT_VERSION: (u32, u32, u32) = (2, 29, 0);

/// A Git version as `git --version` reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    /// The rest of the version token, when the build adds one
    /// (`windows.1` in `2.45.1.windows.1`), and any trailing text
    /// (`(Apple Git-145)`).
    pub suffix: String,
}

impl GitVersion {
    /// The version in `git --version`'s first line (`git version 2.55.0`).
    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        let rest = line.trim().strip_prefix("git version ")?;
        let (token, trailing) = rest.split_once(' ').unwrap_or((rest, ""));
        let mut parts = token.splitn(4, '.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch_part = parts.next().unwrap_or("0");
        let digits = patch_part.bytes().take_while(u8::is_ascii_digit).count();
        let patch = patch_part[..digits].parse().unwrap_or(0);
        let mut suffix = patch_part[digits..].to_owned();
        if let Some(extra) = parts.next() {
            suffix.push_str(extra);
        }
        if !trailing.is_empty() {
            if !suffix.is_empty() {
                suffix.push(' ');
            }
            suffix.push_str(trailing.trim());
        }
        Some(Self {
            major,
            minor,
            patch,
            suffix,
        })
    }

    /// Whether this version is at least `minimum`.
    #[must_use]
    pub fn at_least(&self, minimum: (u32, u32, u32)) -> bool {
        (self.major, self.minor, self.patch) >= minimum
    }
}

impl fmt::Display for GitVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.suffix.is_empty() {
            write!(f, " ({})", self.suffix)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::GitVersion;

    #[test]
    fn parses_plain_windows_and_apple_versions() {
        let plain = GitVersion::parse("git version 2.55.0\n").unwrap();
        assert_eq!((plain.major, plain.minor, plain.patch), (2, 55, 0));
        assert!(plain.suffix.is_empty());
        let windows = GitVersion::parse("git version 2.45.1.windows.1").unwrap();
        assert_eq!((windows.major, windows.minor, windows.patch), (2, 45, 1));
        assert_eq!(windows.suffix, "windows.1");
        let apple = GitVersion::parse("git version 2.39.3 (Apple Git-145)").unwrap();
        assert_eq!((apple.major, apple.minor, apple.patch), (2, 39, 3));
        assert_eq!(apple.suffix, "(Apple Git-145)");
        assert!(apple.at_least((2, 29, 0)));
        assert!(
            !GitVersion::parse("git version 2.28.9")
                .unwrap()
                .at_least((2, 29, 0))
        );
        assert!(GitVersion::parse("hg version 6").is_none());
    }
}

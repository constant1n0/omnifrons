//! The remote URL policy for publishing and fetching a handoff (threat
//! model § Git: "Remote URL schemes are allowlisted to `https` and
//! `ssh`"; S6).
//!
//! Accepted: `https://host[:port]/...`, `ssh://[user@]host[:port]/...`
//! and the scp-like `[user@]host:path` Git reads as SSH. The scheme is
//! matched case-insensitively.
//!
//! Refused: every other scheme (`http`, `git`, `file`, `git+ssh`...), a
//! remote-helper address (`<transport>::<address>`, which covers `ext::`
//! and `fd::`), a local path (absolute, relative, `~`, a Windows drive or
//! UNC path, or anything with a `/` before its first `:`), a credential in
//! the URL (any user information in an `https` URL, a password in an
//! `ssh` one), a host or user that starts with `-` (it would reach `ssh`
//! as an option) or holds a character outside `[A-Za-z0-9._-]` (a bracketed
//! IPv6 literal excepted), and any whitespace or control character.
//!
//! The policy reads the URL text only; it does not resolve
//! `url.*.insteadOf` rewriting, which TM-001 classifies as
//! execution-capable configuration.

use std::fmt;

/// The transport an accepted URL uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RemoteTransport {
    /// `https://`.
    Https,
    /// `ssh://` or scp-like.
    Ssh,
}

/// A remote URL the policy accepts.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RemoteUrl {
    text: String,
    transport: RemoteTransport,
    host: String,
}

/// Why a remote URL is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemoteUrlError {
    /// The URL is empty.
    #[error("the remote URL is empty")]
    Empty,
    /// The URL holds whitespace or a control character.
    #[error("the remote URL holds whitespace or a control character")]
    ControlOrWhitespace,
    /// The scheme (lowercased) is not `https` or `ssh`.
    #[error("the remote URL scheme `{0}` is not allowed: only https and ssh are")]
    DisallowedScheme(String),
    /// A `<transport>::<address>` remote helper.
    #[error("remote-helper URLs (`<transport>::<address>`) are not allowed")]
    RemoteHelper,
    /// A local path, not a network URL.
    #[error("the remote is a local path: only https and ssh URLs are allowed")]
    LocalPath,
    /// User information that carries, or may carry, a credential.
    #[error("the remote URL embeds a credential")]
    CredentialInUrl,
    /// No host.
    #[error("the remote URL has no host")]
    MissingHost,
    /// A host, user or port that is malformed or starts with `-`.
    #[error("the remote URL's host, user or port is not allowed")]
    InvalidHost,
    /// An scp-like address with nothing after its `:`.
    #[error("the remote address has no path")]
    MissingPath,
}

impl RemoteUrl {
    /// Check `text` against the policy.
    ///
    /// # Errors
    ///
    /// The [`RemoteUrlError`] naming the rule `text` breaks.
    pub fn parse(text: &str) -> Result<Self, RemoteUrlError> {
        if text.is_empty() {
            return Err(RemoteUrlError::Empty);
        }
        if text.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(RemoteUrlError::ControlOrWhitespace);
        }
        let (transport, host) = match text.find("://") {
            Some(index) if is_transport_name(&text[..index]) => {
                url_form(&text[..index], &text[index + 3..])?
            }
            _ => scp_form(text)?,
        };
        Ok(Self {
            text: text.to_string(),
            transport,
            host: host.to_string(),
        })
    }

    /// The transport.
    #[must_use]
    pub const fn transport(&self) -> RemoteTransport {
        self.transport
    }

    /// The host, without user or port (a bracketed IPv6 literal keeps its
    /// brackets).
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The URL as given.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl fmt::Display for RemoteUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// `[A-Za-z0-9+.-]+`, a URL scheme or remote-helper name.
fn is_transport_name(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-'))
}

/// `<scheme>://<rest>`: the transport and the host.
fn url_form<'a>(scheme: &str, rest: &'a str) -> Result<(RemoteTransport, &'a str), RemoteUrlError> {
    let scheme = scheme.to_ascii_lowercase();
    let transport = match scheme.as_str() {
        "https" => RemoteTransport::Https,
        "ssh" => RemoteTransport::Ssh,
        _ => return Err(RemoteUrlError::DisallowedScheme(scheme)),
    };
    let authority = rest.split('/').next().unwrap_or(rest);
    let (user, host_port) = match authority.rfind('@') {
        Some(at) => (Some(&authority[..at]), &authority[at + 1..]),
        None => (None, authority),
    };
    if let Some(user) = user {
        if transport == RemoteTransport::Https || user.contains(':') {
            return Err(RemoteUrlError::CredentialInUrl);
        }
        check_user(user)?;
    }
    let (host, port) = split_port(host_port)?;
    if let Some(port) = port
        && !(port.is_empty() || port.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Err(RemoteUrlError::InvalidHost);
    }
    check_host(host)?;
    Ok((transport, host))
}

/// The host and the text after its `:` port separator, if any.
fn split_port(host_port: &str) -> Result<(&str, Option<&str>), RemoteUrlError> {
    if host_port.starts_with('[') {
        let close = host_port.find(']').ok_or(RemoteUrlError::InvalidHost)?;
        let (host, after) = host_port.split_at(close + 1);
        return match after.strip_prefix(':') {
            Some(port) => Ok((host, Some(port))),
            None if after.is_empty() => Ok((host, None)),
            None => Err(RemoteUrlError::InvalidHost),
        };
    }
    Ok(match host_port.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (host_port, None),
    })
}

/// An scp-like `[user@]host:path`, after the remote-helper and local-path
/// checks: the host.
fn scp_form(text: &str) -> Result<(RemoteTransport, &str), RemoteUrlError> {
    if let Some(index) = text.find("::")
        && is_transport_name(&text[..index])
    {
        return Err(RemoteUrlError::RemoteHelper);
    }
    let (before, path) = text.split_once(':').ok_or(RemoteUrlError::LocalPath)?;
    let drive = before.len() == 1 && before.bytes().all(|byte| byte.is_ascii_alphabetic());
    if drive || before.contains(['/', '\\']) {
        return Err(RemoteUrlError::LocalPath);
    }
    let host = match before.rfind('@') {
        Some(at) => {
            check_user(&before[..at])?;
            &before[at + 1..]
        }
        None => before,
    };
    check_host(host)?;
    if path.is_empty() {
        return Err(RemoteUrlError::MissingPath);
    }
    Ok((RemoteTransport::Ssh, host))
}

/// An SSH user: non-empty, not option-shaped, host characters only.
fn check_user(user: &str) -> Result<(), RemoteUrlError> {
    if user.is_empty() || user.starts_with('-') || !user.bytes().all(is_host_byte) {
        return Err(RemoteUrlError::InvalidHost);
    }
    Ok(())
}

/// A host name, or a bracketed IPv6 literal.
fn check_host(host: &str) -> Result<(), RemoteUrlError> {
    if host.is_empty() {
        return Err(RemoteUrlError::MissingHost);
    }
    if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        let literal = !inner.is_empty()
            && inner
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || matches!(byte, b':' | b'.'));
        return if literal {
            Ok(())
        } else {
            Err(RemoteUrlError::InvalidHost)
        };
    }
    if host.starts_with('-') || !host.bytes().all(is_host_byte) {
        return Err(RemoteUrlError::InvalidHost);
    }
    Ok(())
}

const fn is_host_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')
}

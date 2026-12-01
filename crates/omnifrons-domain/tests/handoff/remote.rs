//! The remote URL policy (threat model § Git: "Remote URL schemes are
//! allowlisted to `https` and `ssh`").

use omnifrons_domain::handoff::remote::{RemoteTransport, RemoteUrl, RemoteUrlError};

fn accepted(text: &str) -> RemoteUrl {
    RemoteUrl::parse(text).unwrap_or_else(|error| panic!("{text:?}: {error}"))
}

#[test]
fn https_and_ssh_urls_are_accepted_with_their_host() {
    for (text, transport, host) in [
        (
            "https://github.com/org/repo.git",
            RemoteTransport::Https,
            "github.com",
        ),
        (
            "HTTPS://Example.com/x",
            RemoteTransport::Https,
            "Example.com",
        ),
        (
            "https://git.example.com:8443/x/y",
            RemoteTransport::Https,
            "git.example.com",
        ),
        (
            "ssh://git@github.com/org/repo.git",
            RemoteTransport::Ssh,
            "github.com",
        ),
        ("ssh://host:2222/repo", RemoteTransport::Ssh, "host"),
        ("ssh://git@[::1]:22/repo", RemoteTransport::Ssh, "[::1]"),
    ] {
        let url = accepted(text);
        assert_eq!(url.transport(), transport, "{text}");
        assert_eq!(url.host(), host, "{text}");
        assert_eq!(url.as_str(), text);
        assert_eq!(url.to_string(), text);
    }
}

#[test]
fn scp_like_ssh_addresses_are_accepted() {
    for (text, host) in [
        ("git@github.com:org/repo.git", "github.com"),
        ("github.com:org/repo.git", "github.com"),
        ("github-work:org/repo", "github-work"),
        ("git@host:/abs/repo.git", "host"),
    ] {
        let url = accepted(text);
        assert_eq!(url.transport(), RemoteTransport::Ssh, "{text}");
        assert_eq!(url.host(), host, "{text}");
    }
}

#[test]
fn other_schemes_are_refused() {
    for (text, scheme) in [
        ("http://host/x", "http"),
        ("git://host/x", "git"),
        ("file:///tmp/x", "file"),
        ("ftp://host/x", "ftp"),
        ("git+ssh://host/x", "git+ssh"),
        ("HTTP://host/x", "http"),
    ] {
        assert_eq!(
            RemoteUrl::parse(text),
            Err(RemoteUrlError::DisallowedScheme(scheme.to_string())),
            "{text}"
        );
    }
    assert_eq!(
        RemoteUrlError::DisallowedScheme("http".into()).to_string(),
        "the remote URL scheme `http` is not allowed: only https and ssh are"
    );
}

#[test]
fn remote_helper_transports_are_refused() {
    for text in ["ext::ssh", "fd::17", "https::host/x", "persistent-https::x"] {
        assert_eq!(
            RemoteUrl::parse(text),
            Err(RemoteUrlError::RemoteHelper),
            "{text}"
        );
    }
}

#[test]
fn local_paths_are_refused() {
    for text in [
        "/srv/repo.git",
        "./repo",
        "../repo",
        "repo",
        "~/repo",
        "C:/repo",
        "c:repo",
        "dir/sub:path",
        "C:\\repo",
        "\\\\server\\share",
    ] {
        assert_eq!(
            RemoteUrl::parse(text),
            Err(RemoteUrlError::LocalPath),
            "{text}"
        );
    }
}

#[test]
fn a_credential_embedded_in_the_url_is_refused() {
    for text in [
        "https://user:pass@host/x",
        "https://ghp_token@host/x",
        "https://@host/x",
        "ssh://git:pw@host/x",
    ] {
        assert_eq!(
            RemoteUrl::parse(text),
            Err(RemoteUrlError::CredentialInUrl),
            "{text}"
        );
    }
}

#[test]
fn an_empty_or_option_shaped_host_and_other_malformed_urls_are_refused() {
    assert_eq!(RemoteUrl::parse(""), Err(RemoteUrlError::Empty));
    for text in ["https://host/a b", "ssh://host/x\n", "git@host:x\ty"] {
        assert_eq!(
            RemoteUrl::parse(text),
            Err(RemoteUrlError::ControlOrWhitespace),
            "{text:?}"
        );
    }
    for text in ["https:///x", "ssh://git@/x", "git@:path", "https://:443/x"] {
        assert_eq!(
            RemoteUrl::parse(text),
            Err(RemoteUrlError::MissingHost),
            "{text}"
        );
    }
    for text in [
        "ssh://-oProxyCommand=x/y",
        "-oProxyCommand=x:path",
        "ssh://-user@host/x",
        "-user@host:path",
        "https://ho%73t/x",
        "ssh://[::1/x",
    ] {
        assert_eq!(
            RemoteUrl::parse(text),
            Err(RemoteUrlError::InvalidHost),
            "{text}"
        );
    }
    assert_eq!(
        RemoteUrl::parse("git@host:"),
        Err(RemoteUrlError::MissingPath)
    );
}

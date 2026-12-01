//! S5, S6: the remote is the branch's upstream; its URLs must pass the
//! https/ssh policy; consent is asked once per remote, kept as a digest,
//! and asked again when the configuration changes.

use omnifrons_app::handoff::{ConsentCheck, HandoffError, check_consent, grant_consent};
use omnifrons_domain::handoff::remote::RemoteUrlError;

use crate::support::{Device, FakeGit, World, absolute};

fn device() -> Device {
    Device::new(FakeGit::new(
        &World::new(),
        &absolute("/work/repo"),
        &[("a.txt", b"a\n")],
    ))
}

fn needed(device: &Device) -> omnifrons_app::handoff::ConsentRequest {
    match check_consent(&device.ports(), device.repo()).expect("check") {
        ConsentCheck::Needed(request) => request,
        ConsentCheck::Granted { .. } => panic!("consent already granted"),
    }
}

#[test]
fn consent_is_asked_once_per_remote_and_kept_as_a_digest() {
    let device = device();
    let request = needed(&device);
    assert_eq!(request.remote, "origin");
    assert_eq!(request.url, "https://example.invalid/project.git");
    assert_eq!(request.findings.len(), 1);
    assert_eq!(request.findings[0].key, "remote.origin.url");
    assert!(request.findings[0].execution_capable);

    grant_consent(&device.ports(), device.repo(), "origin", &request.digest).expect("grant");

    assert_eq!(
        check_consent(&device.ports(), device.repo()).expect("check"),
        ConsentCheck::Granted {
            remote: "origin".into()
        }
    );
    let consents = device.store.consents.borrow();
    assert_eq!(consents.len(), 1);
    let (key, digest) = consents.iter().next().expect("one consent");
    assert_eq!(*digest, request.digest);
    assert!(!key.contains("origin"), "the key is a digest, not the name");
}

#[test]
fn a_changed_configuration_asks_again_and_a_stale_grant_is_refused() {
    let device = device();
    let first = needed(&device);
    grant_consent(&device.ports(), device.repo(), "origin", &first.digest).expect("grant");
    *device.git.config.borrow_mut() = "core.sshcommand=ssh -i other".into();

    let second = needed(&device);
    assert_ne!(second.digest, first.digest);
    let error =
        grant_consent(&device.ports(), device.repo(), "origin", &first.digest).expect_err("stale");
    assert_eq!(
        error,
        HandoffError::ConsentChanged(Box::new(second.clone()))
    );
    assert_eq!(needed(&device), second);
    grant_consent(&device.ports(), device.repo(), "origin", &second.digest).expect("grant");
    assert!(matches!(
        check_consent(&device.ports(), device.repo()),
        Ok(ConsentCheck::Granted { .. })
    ));
}

#[test]
fn only_https_and_ssh_remotes_are_allowed() {
    let device = device();
    for (url, expected) in [
        ("/srv/git/project.git", RemoteUrlError::LocalPath),
        (
            "file:///srv/git/project.git",
            RemoteUrlError::DisallowedScheme("file".into()),
        ),
        (
            "http://example.invalid/p.git",
            RemoteUrlError::DisallowedScheme("http".into()),
        ),
        (
            "https://user:token@example.invalid/p.git",
            RemoteUrlError::CredentialInUrl,
        ),
        (
            "ext::sh -c touch% /tmp/x",
            RemoteUrlError::ControlOrWhitespace,
        ),
    ] {
        *device.git.url.borrow_mut() = url.into();
        assert_eq!(
            check_consent(&device.ports(), device.repo()),
            Err(HandoffError::RemoteRefused(expected)),
            "{url}"
        );
    }
    for url in [
        "https://example.invalid/p.git",
        "git@example.invalid:team/p.git",
        "ssh://example.invalid/p.git",
    ] {
        *device.git.url.borrow_mut() = url.into();
        assert!(
            check_consent(&device.ports(), device.repo()).is_ok(),
            "{url}"
        );
    }
    assert_eq!(
        device.git.count("remote_config"),
        3,
        "a refused URL asks for no consent"
    );
}

#[test]
fn every_fetch_and_push_url_is_held_to_the_policy() {
    // `git push <remote>` reaches every push URL, so a disallowed one in
    // second place is refused like the first.
    let device = device();
    let ok = "ssh://example.invalid/mirror.git".to_owned();
    for (fetch, push, expected) in [
        (vec![], vec!["/srv/git/p.git"], RemoteUrlError::LocalPath),
        (
            vec![],
            vec!["file:///srv/git/p.git"],
            RemoteUrlError::DisallowedScheme("file".into()),
        ),
        (
            vec!["http://example.invalid/p.git"],
            vec![],
            RemoteUrlError::DisallowedScheme("http".into()),
        ),
    ] {
        *device.git.more_fetch_urls.borrow_mut() = fetch.iter().map(|u| (*u).into()).collect();
        *device.git.more_push_urls.borrow_mut() = push.iter().map(|u| (*u).into()).collect();
        assert_eq!(
            check_consent(&device.ports(), device.repo()),
            Err(HandoffError::RemoteRefused(expected)),
            "{fetch:?} {push:?}"
        );
    }
    assert_eq!(device.git.count("remote_config"), 0, "no consent asked");
    *device.git.more_fetch_urls.borrow_mut() = vec![ok.clone()];
    *device.git.more_push_urls.borrow_mut() = vec![ok];
    let request = needed(&device);
    assert_eq!(
        request.url, "https://example.invalid/project.git",
        "the first push URL is shown"
    );
}

#[test]
fn without_an_upstream_there_is_no_remote() {
    let device = device();
    *device.git.upstream.borrow_mut() = None;
    assert_eq!(
        check_consent(&device.ports(), device.repo()),
        Err(HandoffError::NoUpstream)
    );
}

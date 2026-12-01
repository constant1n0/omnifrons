//! Handoff identifiers: their validation and round-trip text forms.

use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::handoff::ids::{
    GitObjectId, GitObjectIdError, HandoffId, HandoffIdError, LogicalAgentId, LogicalAgentIdError,
    ManagedRef, ManagedRefError, ManifestDigest, ObjectFormat, ProjectIdentity,
    ProjectIdentityError,
};

const SHA1_A: &str = "1111111111111111111111111111111111111111";
const SHA1_B: &str = "2222222222222222222222222222222222222222";
const SHA256_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn oid(text: &str) -> GitObjectId {
    GitObjectId::parse(text).expect("a valid object id")
}

// -- HandoffId --

#[test]
fn a_handoff_id_is_a_utc_timestamp_and_a_random_suffix_that_round_trips() {
    // 2026-12-01T10:30:00Z.
    let id = HandoffId::new(
        1_796_121_000,
        [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef],
    )
    .expect("an in-range time");
    assert_eq!(id.as_str(), "20261201T103000Z-0123456789abcdef");
    assert_eq!(id.to_string(), id.as_str());
    assert_eq!(id.unix_seconds(), 1_796_121_000);
    assert_eq!(HandoffId::parse(id.as_str()), Ok(id));
    let epoch = HandoffId::new(0, [0; 8]).expect("the epoch");
    assert_eq!(epoch.as_str(), "19700101T000000Z-0000000000000000");
    let leap_day = HandoffId::new(951_782_400, [0xff; 8]).expect("2000-02-29");
    assert_eq!(leap_day.as_str(), "20000229T000000Z-ffffffffffffffff");
    assert_eq!(HandoffId::parse(leap_day.as_str()), Ok(leap_day));
}

#[test]
fn handoff_ids_order_chronologically() {
    let earlier = HandoffId::new(1_000, [0xff; 8]).expect("valid");
    let later = HandoffId::new(1_001, [0; 8]).expect("valid");
    assert!(earlier < later);
    let a = HandoffId::new(1_000, [0; 8]).expect("valid");
    assert!(a < earlier, "within one second the suffix decides");
}

/// An id minted after `floor` (the greatest this device already issued)
/// always sorts after it: the clock's id when it already does, else one in
/// `floor`'s second with a larger suffix, else the next second. The text
/// form never changes.
#[test]
fn an_id_minted_after_a_floor_always_sorts_after_it() {
    let t = 1_796_121_000;
    let floor = HandoffId::new(t, [0x80, 0, 0, 0, 0, 0, 0, 0]).expect("floor");
    let low = [0x10, 0, 0, 0, 0xff, 0xff, 0xff, 0xff];

    assert_eq!(
        HandoffId::after(None, t, low),
        HandoffId::new(t, low),
        "no floor: the clock's id"
    );
    let later = HandoffId::after(Some(&floor), t + 1, low).expect("a later second");
    assert_eq!(later, HandoffId::new(t + 1, low).expect("id"));

    for (seconds, suffix) in [
        (t, low),
        (t, [0x80, 0, 0, 0, 0, 0, 0, 0]),
        (t - 60, [0xff; 8]),
    ] {
        let id = HandoffId::after(Some(&floor), seconds, suffix).expect("in range");
        assert!(id > floor, "{id} after {floor}");
        assert_eq!(id.unix_seconds(), t, "{id} keeps the floor's second");
        assert_eq!(HandoffId::parse(id.as_str()), Ok(id.clone()));
    }

    let full = HandoffId::new(t, [0xff; 8]).expect("full second");
    let next = HandoffId::after(Some(&full), t, low).expect("the next second");
    assert!(next > full);
    assert_eq!(next.unix_seconds(), t + 1);

    let last = HandoffId::new(253_402_300_799, [0xff; 8]).expect("the last id");
    assert_eq!(
        HandoffId::after(Some(&last), t, low),
        Err(HandoffIdError::OutOfRange)
    );
}

#[test]
fn a_handoff_id_past_year_9999_is_refused() {
    assert_eq!(
        HandoffId::new(253_402_300_800, [0; 8]),
        Err(HandoffIdError::OutOfRange)
    );
    assert!(HandoffId::new(253_402_300_799, [0; 8]).is_ok());
}

#[test]
fn a_malformed_handoff_id_is_refused() {
    for text in [
        "",
        "20261201T103000Z-0123456789abcde",
        "20261201T103000Z-0123456789abcdef0",
        "20261201T103000Z-0123456789ABCDEF",
        "20261201t103000z-0123456789abcdef",
        "20261201T103000Z_0123456789abcdef",
        "20260230T103000Z-0123456789abcdef",
        "20261301T103000Z-0123456789abcdef",
        "20261201T243000Z-0123456789abcdef",
        "20261201T106000Z-0123456789abcdef",
        "20261201T103060Z-0123456789abcdef",
        "2026120xT103000Z-0123456789abcdef",
        "+0261201T103000Z-0123456789abcdef",
    ] {
        assert_eq!(
            HandoffId::parse(text),
            Err(HandoffIdError::Malformed),
            "{text:?}"
        );
    }
}

// -- LogicalAgentId --

#[test]
fn a_logical_agent_id_is_a_lowercase_ref_safe_token() {
    for text in ["a", "agent-1", "my_agent", "0x", &"a".repeat(64)] {
        let id = LogicalAgentId::new(text).expect(text);
        assert_eq!(id.as_str(), text);
        assert_eq!(id.to_string(), text);
    }
}

#[test]
fn a_logical_agent_id_that_a_ref_or_a_file_system_could_misread_is_refused() {
    assert_eq!(LogicalAgentId::new(""), Err(LogicalAgentIdError::Empty));
    assert_eq!(
        LogicalAgentId::new("a".repeat(65)),
        Err(LogicalAgentIdError::TooLong)
    );
    for text in ["Agent", "a.b", "a/b", "a b", "a@{1}", "a~1", "a.lock", "é"] {
        assert_eq!(
            LogicalAgentId::new(text),
            Err(LogicalAgentIdError::InvalidCharacter),
            "{text:?}"
        );
    }
    for text in ["-a", "_a"] {
        assert_eq!(
            LogicalAgentId::new(text),
            Err(LogicalAgentIdError::InvalidStart),
            "{text:?}"
        );
    }
    for text in ["con", "prn", "aux", "nul", "com1", "com9", "lpt1", "lpt9"] {
        assert_eq!(
            LogicalAgentId::new(text),
            Err(LogicalAgentIdError::ReservedName),
            "{text:?}"
        );
    }
    assert!(LogicalAgentId::new("com0").is_ok());
    assert!(LogicalAgentId::new("console").is_ok());
}

// -- GitObjectId --

#[test]
fn a_git_object_id_is_40_or_64_lowercase_hex() {
    let sha1 = oid(SHA1_A);
    assert_eq!(sha1.as_str(), SHA1_A);
    assert_eq!(sha1.to_string(), SHA1_A);
    assert_eq!(sha1.format(), ObjectFormat::Sha1);
    let sha256 = oid(SHA256_A);
    assert_eq!(sha256.format(), ObjectFormat::Sha256);
    assert_eq!(GitObjectId::parse(sha256.as_str()), Ok(sha256));
}

#[test]
fn a_malformed_or_null_git_object_id_is_refused() {
    for text in ["", "abc", &"1".repeat(39), &"1".repeat(41), &"1".repeat(63)] {
        assert_eq!(
            GitObjectId::parse(text),
            Err(GitObjectIdError::Length),
            "{text:?}"
        );
    }
    for text in [&"A".repeat(40), &format!("{}g", "1".repeat(39))] {
        assert_eq!(
            GitObjectId::parse(text),
            Err(GitObjectIdError::NotLowercaseHex),
            "{text:?}"
        );
    }
    for text in ["0".repeat(40), "0".repeat(64)] {
        assert_eq!(GitObjectId::parse(&text), Err(GitObjectIdError::Null));
    }
}

// -- ProjectIdentity --

#[test]
fn a_project_identity_is_the_sorted_set_of_root_commits() {
    let identity =
        ProjectIdentity::from_roots([oid(SHA1_B), oid(SHA1_A), oid(SHA1_B)]).expect("valid");
    assert_eq!(identity.roots(), &[oid(SHA1_A), oid(SHA1_B)]);
    assert_eq!(identity.to_string(), format!("{SHA1_A},{SHA1_B}"));
    assert_eq!(identity.format(), ObjectFormat::Sha1);
    assert_eq!(
        ProjectIdentity::parse(&identity.to_string()),
        Ok(identity.clone())
    );
    let reordered = ProjectIdentity::from_roots([oid(SHA1_A), oid(SHA1_B)]).expect("valid");
    assert_eq!(identity, reordered, "the input order does not matter");
    let single = ProjectIdentity::from_roots([oid(SHA256_A)]).expect("valid");
    assert_eq!(single.to_string(), SHA256_A);
    assert_eq!(ProjectIdentity::parse(SHA256_A), Ok(single));
}

#[test]
fn a_project_identity_without_roots_with_mixed_formats_or_too_many_roots_is_refused() {
    assert_eq!(
        ProjectIdentity::from_roots([]),
        Err(ProjectIdentityError::NoRoots)
    );
    assert_eq!(
        ProjectIdentity::from_roots([oid(SHA1_A), oid(SHA256_A)]),
        Err(ProjectIdentityError::MixedFormats)
    );
    let many = (0..=ProjectIdentity::MAX_ROOTS).map(|n| oid(&format!("{:040x}", n + 1)));
    assert_eq!(
        ProjectIdentity::from_roots(many),
        Err(ProjectIdentityError::TooManyRoots)
    );
}

#[test]
fn a_project_identity_text_that_is_not_canonical_is_refused() {
    for text in [
        String::new(),
        format!("{SHA1_B},{SHA1_A}"),
        format!("{SHA1_A},{SHA1_A}"),
        format!("{SHA1_A},"),
        format!("{SHA1_A}, {SHA1_B}"),
        "not-an-id".to_string(),
    ] {
        assert_eq!(
            ProjectIdentity::parse(&text),
            Err(ProjectIdentityError::Malformed),
            "{text:?}"
        );
    }
    assert_eq!(
        ProjectIdentity::parse(&format!("{SHA1_A},{SHA256_A}")),
        Err(ProjectIdentityError::MixedFormats)
    );
}

// -- ManagedRef --

#[test]
fn the_managed_ref_names_the_agent_and_the_handoff_and_round_trips() {
    let agent = LogicalAgentId::new("agent-1").expect("valid");
    let handoff = HandoffId::new(1_796_121_000, [0xab; 8]).expect("valid");
    let managed = ManagedRef::new(agent.clone(), handoff.clone());
    let text = "refs/omnifrons/handoffs/agent-1/20261201T103000Z-abababababababab";
    assert_eq!(managed.to_string(), text);
    assert_eq!(managed.agent(), &agent);
    assert_eq!(managed.handoff(), &handoff);
    assert_eq!(ManagedRef::parse(text), Ok(managed.clone()));
    assert_eq!(managed.push_refspec(), format!("{text}:{text}"));
    assert!(!managed.push_refspec().starts_with('+'), "never forced");
    assert_eq!(ManagedRef::PREFIX, "refs/omnifrons/handoffs/");
}

#[test]
fn a_ref_outside_the_managed_namespace_or_with_a_bad_component_is_refused() {
    let id = "20261201T103000Z-abababababababab";
    for text in [
        format!("refs/heads/agent/{id}"),
        format!("refs/omnifrons/handoffs/agent/{id}/extra"),
        "refs/omnifrons/handoffs/agent".to_string(),
        format!("refs/omnifrons/handoffs//{id}"),
        format!("+refs/omnifrons/handoffs/agent/{id}"),
    ] {
        assert_eq!(
            ManagedRef::parse(&text),
            Err(ManagedRefError::NotManaged),
            "{text:?}"
        );
    }
    assert_eq!(
        ManagedRef::parse(&format!("refs/omnifrons/handoffs/Agent/{id}")),
        Err(ManagedRefError::Agent(
            LogicalAgentIdError::InvalidCharacter
        ))
    );
    assert_eq!(
        ManagedRef::parse("refs/omnifrons/handoffs/agent/x"),
        Err(ManagedRefError::Handoff(HandoffIdError::Malformed))
    );
}

// -- ManifestDigest --

#[test]
fn a_manifest_digest_is_a_lowercase_sha256_hex_that_round_trips() {
    let hex = "0123456789abcdef".repeat(4);
    let digest = ManifestDigest::from_hex(&hex).expect("valid");
    assert_eq!(digest.to_hex(), hex);
    assert_eq!(digest.to_string(), hex);
    let raw = Sha256Digest::from_hex(&hex).expect("valid");
    assert_eq!(ManifestDigest::from_sha256(raw), digest);
    assert_eq!(digest.as_sha256(), &raw);
    for text in [hex.to_uppercase(), hex[..63].to_string(), format!("{hex}0")] {
        assert_eq!(ManifestDigest::from_hex(&text), None, "{text:?}");
    }
}

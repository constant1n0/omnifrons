//! The unsigned local envelope (S1): always `published-unverified`, claimed
//! by hand, with a `major.minor` schema and a strict parser.

use omnifrons_domain::handoff::FramingError;
use omnifrons_domain::handoff::envelope::{ClaimMode, Envelope, EnvelopeError, EnvelopeFields};
use omnifrons_domain::handoff::ids::{
    GitObjectId, HandoffId, LogicalAgentId, ManagedRef, ManifestDigest, ProjectIdentity,
};
use omnifrons_domain::handoff::state::HandoffState;

const ROOT: &str = "1111111111111111111111111111111111111111";
const BASE: &str = "2222222222222222222222222222222222222222";
const COMMIT: &str = "3333333333333333333333333333333333333333";
const SHA256: &str = "4444444444444444444444444444444444444444444444444444444444444444";

fn oid(text: &str) -> GitObjectId {
    GitObjectId::parse(text).expect("a valid object id")
}

fn handoff(seconds: u64) -> HandoffId {
    HandoffId::new(seconds, [0xab; 8]).expect("valid")
}

fn digest() -> ManifestDigest {
    ManifestDigest::from_hex(&"5".repeat(64)).expect("valid")
}

fn fields() -> EnvelopeFields {
    EnvelopeFields {
        handoff: handoff(1_796_121_000),
        agent: LogicalAgentId::new("agent-1").expect("valid"),
        project: ProjectIdentity::from_roots([oid(ROOT)]).expect("valid"),
        predecessor: None,
        base: oid(BASE),
        commit: oid(COMMIT),
        manifest: digest(),
        vector: None,
    }
}

fn rec(key: &str, value: &str) -> String {
    format!("{key}={}:{value}\n", value.len())
}

fn text_with(predecessor: Option<&str>, state: &str, claim: &str) -> String {
    let mut out = rec("schema", "omnifrons.handoff-envelope/1.0")
        + &rec("handoff", "20261201T103000Z-abababababababab")
        + &rec("agent", "agent-1")
        + &rec("project", ROOT);
    if let Some(predecessor) = predecessor {
        out += &rec("predecessor", predecessor);
    }
    out + &rec("state", state)
        + &rec("claim", claim)
        + &rec("workspace.base", BASE)
        + &rec("workspace.commit", COMMIT)
        + &rec("workspace.manifest", &"5".repeat(64))
}

fn canonical() -> String {
    text_with(None, "published-unverified", "manual")
}

#[test]
fn the_envelope_is_always_published_unverified_with_a_manual_claim() {
    let envelope = Envelope::new(fields()).expect("valid");
    assert_eq!(envelope.state(), HandoffState::PublishedUnverified);
    assert_eq!(envelope.claim(), ClaimMode::Manual);
    assert_eq!(ClaimMode::Manual.as_str(), "manual");
    assert_eq!(envelope.fields(), &fields());
    assert_eq!(envelope.minor(), Envelope::WORKSPACE_ONLY_MINOR);
    assert_eq!(
        envelope.managed_ref(),
        ManagedRef::new(fields().agent, fields().handoff)
    );
}

#[test]
fn the_envelope_encodes_to_versioned_records_and_parses_back() {
    let envelope = Envelope::new(fields()).expect("valid");
    assert_eq!(envelope.encode(), canonical());
    assert_eq!(Envelope::parse(&canonical()), Ok(envelope));
    let mut with_predecessor = fields();
    with_predecessor.predecessor = Some(handoff(1_000));
    let envelope = Envelope::new(with_predecessor).expect("valid");
    let text = text_with(
        Some("19700101T001640Z-abababababababab"),
        "published-unverified",
        "manual",
    );
    assert_eq!(envelope.encode(), text);
    assert_eq!(Envelope::parse(&text), Ok(envelope));
}

#[test]
fn an_envelope_mixing_object_formats_or_naming_itself_as_predecessor_is_refused() {
    let mut mixed = fields();
    mixed.commit = oid(SHA256);
    assert_eq!(Envelope::new(mixed), Err(EnvelopeError::MixedObjectFormats));
    let mut mixed_project = fields();
    mixed_project.project = ProjectIdentity::from_roots([oid(SHA256)]).expect("valid");
    assert_eq!(
        Envelope::new(mixed_project),
        Err(EnvelopeError::MixedObjectFormats)
    );
    let mut own = fields();
    own.predecessor = Some(own.handoff.clone());
    assert_eq!(Envelope::new(own), Err(EnvelopeError::PredecessorIsSelf));
}

#[test]
fn an_unknown_major_is_refused_and_a_newer_minor_keeps_its_unknown_fields() {
    let major = canonical().replace("envelope/1.0", "envelope/2.0");
    assert_eq!(
        Envelope::parse(&major),
        Err(EnvelopeError::UnsupportedMajor(2))
    );
    // From minor 1 the state vector's records are required (handoff-resume
    // S5), so a newer minor carries them too.
    let newer = canonical().replace("envelope/1.0", "envelope/1.3")
        + &rec("runtime.adapter", "agent-1")
        + &rec("runtime.run", "none")
        + &rec("memory.state", "uncertain")
        + &rec("memory.reason", "no-sync-profile")
        + &rec("signature", "later");
    let envelope = Envelope::parse(&newer).expect("a newer minor parses");
    assert_eq!(envelope.minor(), 3);
    assert_eq!(
        envelope.extra_fields(),
        &[("signature".to_string(), "later".to_string())]
    );
    assert_eq!(envelope.encode(), newer);
}

/// The parser's record bound is the most records a text under the byte
/// cap can hold, so it refuses nothing the cap lets through.
#[test]
fn an_envelope_filled_to_its_byte_cap_with_tiny_records_still_parses() {
    let text = canonical();
    let room = Envelope::MAX_BYTES - text.len();
    let (count, spare) = (room / 5, room % 5);
    let full = text + &rec("y", &"a".repeat(spare)) + &"x=0:\n".repeat(count - 1);
    assert_eq!(full.len(), Envelope::MAX_BYTES);
    let envelope = Envelope::parse(&full).expect("a text at the cap parses");
    assert_eq!(envelope.extra_fields().len(), count);
    assert_eq!(envelope.encode(), full);
}

#[test]
fn a_malformed_envelope_is_refused_with_the_rule_it_breaks() {
    let cases = [
        (
            text_with(None, "claimable", "manual"),
            EnvelopeError::InvalidValue("state"),
        ),
        (
            text_with(None, "published-unverified", "automatic"),
            EnvelopeError::InvalidValue("claim"),
        ),
        (
            canonical().replace(&rec("agent", "agent-1"), &rec("agent", "Agent")),
            EnvelopeError::InvalidValue("agent"),
        ),
        (
            canonical().replace(&rec("project", ROOT), &rec("project", "x")),
            EnvelopeError::InvalidValue("project"),
        ),
        (
            canonical().replace(&rec("agent", "agent-1"), ""),
            EnvelopeError::MissingField("agent"),
        ),
        (
            canonical() + &rec("agent", "agent-2"),
            EnvelopeError::DuplicateField("agent"),
        ),
        (
            canonical().replace(&rec("schema", "omnifrons.handoff-envelope/1.0"), "")
                + &rec("schema", "omnifrons.handoff-envelope/1.0"),
            EnvelopeError::MissingField("schema"),
        ),
        (
            canonical() + "x=5:ab\n",
            EnvelopeError::Framing(FramingError::Truncated),
        ),
        (
            canonical() + &rec("pad", &"p".repeat(Envelope::MAX_BYTES)),
            EnvelopeError::TooLarge,
        ),
    ];
    for (text, error) in cases {
        assert_eq!(Envelope::parse(&text), Err(error.clone()), "{error:?}");
    }
}

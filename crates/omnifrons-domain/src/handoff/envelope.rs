//! The unsigned local handoff envelope (S1): the workspace plane's part of
//! HTP-001 § State vector and envelope, before signatures (AEC-001) and
//! writer epochs (RSP-001) exist.
//!
//! Because nothing signs it, the envelope's lifecycle state is always
//! `published-unverified` and its claim is always manual (HTP-001-R5,
//! R9, R10); a parser refuses any other value for either.
//!
//! Fields: the handoff id (whose timestamp is the creation time), the
//! logical agent, the project identity (S9), the optional predecessor
//! handoff, the state, the claim mode, and the workspace state vector:
//! base commit, handoff commit and manifest digest. The managed ref is
//! derived from the agent and the handoff, never stored. The task, scope,
//! inventory digest, source device and signature are not part of this
//! minor. Nothing in it is a secret, an approval or a raw filesystem path
//! (HTP-001-R18): every value is a validated id or digest.
//!
//! # Encoding
//!
//! The manifest's record framing (`key=<byte length>:<value>\n`), first
//! `schema=omnifrons.handoff-envelope/<major>.<minor>`. A parser rejects
//! an unknown major and keeps unknown fields, in order (HTP-001-R13).

use super::ids::{
    GitObjectId, HandoffId, LogicalAgentId, ManagedRef, ManifestDigest, ProjectIdentity,
};
use super::records::{self, FramingError};
use super::state::HandoffState;

/// The envelope's values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvelopeFields {
    /// The handoff.
    pub handoff: HandoffId,
    /// The logical agent handing off.
    pub agent: LogicalAgentId,
    /// The project, by its root commits.
    pub project: ProjectIdentity,
    /// The previous handoff of this agent, if any.
    pub predecessor: Option<HandoffId>,
    /// The base commit the handoff commit is parented to.
    pub base: GitObjectId,
    /// The handoff commit on the managed ref.
    pub commit: GitObjectId,
    /// The digest of the approved manifest's canonical bytes.
    pub manifest: ManifestDigest,
}

/// How a handoff may be claimed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClaimMode {
    /// Only by an explicit user action on the receiver.
    Manual,
}

impl ClaimMode {
    /// The mode's token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
        }
    }
}

/// The unsigned local envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    fields: EnvelopeFields,
    minor: u32,
    extra: Vec<(String, String)>,
}

/// Why fields do not make an envelope, or a text does not parse as one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EnvelopeError {
    /// The commits and the project's roots mix SHA-1 and SHA-256.
    #[error("the envelope mixes SHA-1 and SHA-256 object ids")]
    MixedObjectFormats,
    /// The predecessor is the handoff itself.
    #[error("a handoff cannot be its own predecessor")]
    PredecessorIsSelf,
    /// The text exceeds [`Envelope::MAX_BYTES`].
    #[error("the envelope exceeds 256 KiB")]
    TooLarge,
    /// The records are malformed.
    #[error("the envelope's framing is malformed: {0}")]
    Framing(FramingError),
    /// A required record is missing (`schema` must come first).
    #[error("the envelope lacks its `{0}` record")]
    MissingField(&'static str),
    /// A known record appears twice.
    #[error("the envelope has two `{0}` records")]
    DuplicateField(&'static str),
    /// A record's value is malformed or not allowed.
    #[error("the envelope's `{0}` record is malformed or not allowed")]
    InvalidValue(&'static str),
    /// The schema's major version is not [`Envelope::MAJOR`].
    #[error("the envelope's schema major {0} is not supported")]
    UnsupportedMajor(u32),
}

/// The known keys, in encoding order.
const KEYS: [&str; 9] = [
    "handoff",
    "agent",
    "project",
    "predecessor",
    "state",
    "claim",
    "workspace.base",
    "workspace.commit",
    "workspace.manifest",
];

impl Envelope {
    /// The schema name in the first record.
    pub const SCHEMA_NAME: &'static str = "omnifrons.handoff-envelope";
    /// The schema major this build reads and writes.
    pub const MAJOR: u32 = 1;
    /// The schema minor this build writes.
    pub const MINOR: u32 = 0;
    /// The largest envelope text a parser reads.
    pub const MAX_BYTES: usize = 256 * 1024;

    /// The envelope of `fields`, at [`Self::MINOR`].
    ///
    /// # Errors
    ///
    /// [`EnvelopeError::MixedObjectFormats`] or
    /// [`EnvelopeError::PredecessorIsSelf`].
    pub fn new(fields: EnvelopeFields) -> Result<Self, EnvelopeError> {
        let format = fields.base.format();
        if fields.commit.format() != format || fields.project.format() != format {
            return Err(EnvelopeError::MixedObjectFormats);
        }
        if fields.predecessor.as_ref() == Some(&fields.handoff) {
            return Err(EnvelopeError::PredecessorIsSelf);
        }
        Ok(Self {
            fields,
            minor: Self::MINOR,
            extra: Vec::new(),
        })
    }

    /// The envelope's values.
    #[must_use]
    pub const fn fields(&self) -> &EnvelopeFields {
        &self.fields
    }

    /// Always [`HandoffState::PublishedUnverified`]: nothing signs it.
    #[must_use]
    pub const fn state(&self) -> HandoffState {
        HandoffState::PublishedUnverified
    }

    /// Always [`ClaimMode::Manual`].
    #[must_use]
    pub const fn claim(&self) -> ClaimMode {
        ClaimMode::Manual
    }

    /// The managed ref the handoff commit is published on.
    #[must_use]
    pub fn managed_ref(&self) -> ManagedRef {
        ManagedRef::new(self.fields.agent.clone(), self.fields.handoff.clone())
    }

    /// The schema minor this envelope was written at.
    #[must_use]
    pub const fn minor(&self) -> u32 {
        self.minor
    }

    /// The fields a newer minor wrote that this build does not know, in
    /// order.
    #[must_use]
    pub fn extra_fields(&self) -> &[(String, String)] {
        &self.extra
    }

    /// The envelope's text.
    #[must_use]
    pub fn encode(&self) -> String {
        let fields = &self.fields;
        let mut out = String::new();
        let schema = format!("{}/{}.{}", Self::SCHEMA_NAME, Self::MAJOR, self.minor);
        records::push(&mut out, "schema", &schema);
        records::push(&mut out, "handoff", fields.handoff.as_str());
        records::push(&mut out, "agent", fields.agent.as_str());
        records::push(&mut out, "project", &fields.project.to_string());
        if let Some(predecessor) = &fields.predecessor {
            records::push(&mut out, "predecessor", predecessor.as_str());
        }
        records::push(&mut out, "state", self.state().as_str());
        records::push(&mut out, "claim", self.claim().as_str());
        records::push(&mut out, "workspace.base", fields.base.as_str());
        records::push(&mut out, "workspace.commit", fields.commit.as_str());
        records::push(&mut out, "workspace.manifest", &fields.manifest.to_hex());
        for (key, value) in &self.extra {
            records::push(&mut out, key, value);
        }
        out
    }

    /// Parse an envelope's text strictly.
    ///
    /// # Errors
    ///
    /// An [`EnvelopeError`] naming the first rule the text breaks: size,
    /// framing, `schema` not first, an unknown major, a repeated or
    /// missing known record, a malformed value, a state other than
    /// `published-unverified`, a claim other than `manual`, or what
    /// [`Self::new`] refuses.
    pub fn parse(text: &str) -> Result<Self, EnvelopeError> {
        if text.len() > Self::MAX_BYTES {
            return Err(EnvelopeError::TooLarge);
        }
        // The byte cap above already bounds the records: this is the most
        // a text under it can hold, so it never refuses what the cap lets
        // through.
        let max_records = Self::MAX_BYTES / records::RECORD_MIN_BYTES;
        let all = records::parse(text, max_records).map_err(EnvelopeError::Framing)?;
        let (schema, rest) = all
            .split_first()
            .filter(|(first, _)| first.key == "schema")
            .ok_or(EnvelopeError::MissingField("schema"))?;
        let (major, minor) = records::parse_schema(schema.value, Self::SCHEMA_NAME)
            .ok_or(EnvelopeError::InvalidValue("schema"))?;
        if major != Self::MAJOR {
            return Err(EnvelopeError::UnsupportedMajor(major));
        }
        let mut known: [Option<&str>; KEYS.len()] = [None; KEYS.len()];
        let mut extra = Vec::new();
        for record in rest {
            if record.key == "schema" {
                return Err(EnvelopeError::DuplicateField("schema"));
            }
            match KEYS.iter().position(|key| *key == record.key) {
                Some(index) if known[index].is_some() => {
                    return Err(EnvelopeError::DuplicateField(KEYS[index]));
                }
                Some(index) => known[index] = Some(record.value),
                None => extra.push((record.key.to_string(), record.value.to_string())),
            }
        }
        let optional = |name: &'static str| -> Option<&str> {
            KEYS.iter()
                .position(|key| *key == name)
                .and_then(|index| known[index])
        };
        let required = |name: &'static str| optional(name).ok_or(EnvelopeError::MissingField(name));
        if required("state")? != HandoffState::PublishedUnverified.as_str() {
            return Err(EnvelopeError::InvalidValue("state"));
        }
        if required("claim")? != ClaimMode::Manual.as_str() {
            return Err(EnvelopeError::InvalidValue("claim"));
        }
        let fields = EnvelopeFields {
            handoff: HandoffId::parse(required("handoff")?).map_err(invalid("handoff"))?,
            agent: LogicalAgentId::new(required("agent")?).map_err(invalid("agent"))?,
            project: ProjectIdentity::parse(required("project")?).map_err(invalid("project"))?,
            predecessor: optional("predecessor")
                .map(HandoffId::parse)
                .transpose()
                .map_err(invalid("predecessor"))?,
            base: GitObjectId::parse(required("workspace.base")?)
                .map_err(invalid("workspace.base"))?,
            commit: GitObjectId::parse(required("workspace.commit")?)
                .map_err(invalid("workspace.commit"))?,
            manifest: ManifestDigest::from_hex(required("workspace.manifest")?)
                .ok_or(EnvelopeError::InvalidValue("workspace.manifest"))?,
        };
        let mut envelope = Self::new(fields)?;
        envelope.minor = minor;
        envelope.extra = extra;
        Ok(envelope)
    }
}

/// A `map_err` adapter that reports `name` as malformed, whatever the
/// value's own error was.
fn invalid<E>(name: &'static str) -> impl Fn(E) -> EnvelopeError {
    move |_| EnvelopeError::InvalidValue(name)
}

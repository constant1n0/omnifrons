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
//! handoff, the state, the claim mode, the workspace plane (base commit,
//! handoff commit and manifest digest) and, from minor 1, the rest of the
//! state vector ([`super::vector`]): the task, the runtime plane and the
//! memory plane. The managed ref is derived from the agent and the
//! handoff, never stored. Scope, inventory digest, source device, writer
//! epoch and signature are not part of this minor. Nothing in it is a
//! secret, an approval or a raw filesystem path (HTP-001-R18): every
//! value is a validated id, digest or token, and the task text passes
//! [`HandoffTask::new`]'s check on both sides.
//!
//! # Encoding
//!
//! The manifest's record framing (`key=<byte length>:<value>\n`), first
//! `schema=omnifrons.handoff-envelope/<major>.<minor>`. A parser rejects
//! an unknown major and keeps unknown fields, in order (HTP-001-R13).
//! Minor 0 holds the workspace plane only; from minor 1 the vector's
//! records follow it (`task`, when there is one, `runtime.adapter`,
//! `runtime.run`, `memory.state`, `memory.reason`) and every one but
//! `task` is required. A 1.0 reader keeps them as unknown fields. A
//! minor-0 text holding a vector record is refused.
//!
//! Minor 2 adds the observed memory plane (`memory.observed.state`,
//! `memory.observed.reason` and, only for `current`,
//! `memory.observed.watermark`). The legacy `memory.state` and
//! `memory.reason` records stay `uncertain` and `no-sync-profile`, so a 1.1
//! reader accepts the text and keeps the new records as unknown fields. A
//! minor-1 text holding an observed record is refused, and so is a minor-2
//! observed record the parser cannot read strictly.

use super::ids::{
    GitObjectId, HandoffId, LogicalAgentId, ManagedRef, ManifestDigest, ProjectIdentity,
};
use super::records::{self, FramingError};
use super::state::HandoffState;
use crate::memory_sync::{ChunkId, ContinuityReason, ContinuityState, MemoryContinuity};

use super::vector::{
    AdapterToken, HandoffTask, MemoryPlane, RunOutcome, RuntimePlane, StateVector, TaskError,
};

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
    /// The rest of the state vector; `None` only in a minor-0 envelope.
    pub vector: Option<StateVector>,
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
    /// The task fails [`HandoffTask::new`]'s check.
    #[error("the envelope's task cannot travel: {0}")]
    Task(TaskError),
}

/// The known keys, in encoding order.
const KEYS: [&str; 17] = [
    "handoff",
    "agent",
    "project",
    "predecessor",
    "state",
    "claim",
    "workspace.base",
    "workspace.commit",
    "workspace.manifest",
    "task",
    "runtime.adapter",
    "runtime.run",
    "memory.state",
    "memory.reason",
    "memory.observed.state",
    "memory.observed.reason",
    "memory.observed.watermark",
];

/// The vector's keys, which only minor 1 and later hold.
const VECTOR_KEYS: [&str; 8] = [
    "task",
    "runtime.adapter",
    "runtime.run",
    "memory.state",
    "memory.reason",
    "memory.observed.state",
    "memory.observed.reason",
    "memory.observed.watermark",
];

/// The observed memory records, which only minor 2 and later hold.
const OBSERVED_MEMORY_KEYS: [&str; 3] = [
    "memory.observed.state",
    "memory.observed.reason",
    "memory.observed.watermark",
];

impl Envelope {
    /// The schema name in the first record.
    pub const SCHEMA_NAME: &'static str = "omnifrons.handoff-envelope";
    /// The schema major this build reads and writes.
    pub const MAJOR: u32 = 1;
    /// The schema minor this build writes when the fields hold a state
    /// vector whose memory plane is not observed: the legacy memory records
    /// only, byte for byte what a 1.1 writer wrote.
    pub const MINOR: u32 = 1;
    /// The schema minor this build writes when the vector's memory plane is
    /// observed: the legacy records stay `uncertain`/`no-sync-profile`, so a
    /// 1.1 reader keeps the `memory.observed.*` records as unknown fields
    /// (HTP-001-R13) and reads the memory as not travelling.
    pub const OBSERVED_MEMORY_MINOR: u32 = 2;
    /// The schema minor of fields without a state vector: the workspace
    /// plane alone.
    pub const WORKSPACE_ONLY_MINOR: u32 = 0;
    /// The largest envelope text a parser reads.
    pub const MAX_BYTES: usize = 256 * 1024;

    /// The envelope of `fields`: at [`Self::OBSERVED_MEMORY_MINOR`] with an
    /// observed memory plane, at [`Self::MINOR`] with any other state
    /// vector, at [`Self::WORKSPACE_ONLY_MINOR`] without one.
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
        let minor = match &fields.vector {
            Some(vector) if vector.memory.observed().is_some() => Self::OBSERVED_MEMORY_MINOR,
            Some(_) => Self::MINOR,
            None => Self::WORKSPACE_ONLY_MINOR,
        };
        Ok(Self {
            fields,
            minor,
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
        if let Some(vector) = &fields.vector {
            if let Some(task) = &vector.task {
                records::push(&mut out, "task", task.as_str());
            }
            records::push(&mut out, "runtime.adapter", vector.runtime.adapter.as_str());
            records::push(&mut out, "runtime.run", &vector.runtime.run.as_token());
            records::push(&mut out, "memory.state", vector.memory.state());
            records::push(&mut out, "memory.reason", vector.memory.reason());
            if let Some(observed) = vector.memory.observed() {
                records::push(&mut out, "memory.observed.state", observed.state().as_str());
                records::push(
                    &mut out,
                    "memory.observed.reason",
                    observed.reason().as_str(),
                );
                if let Some(watermark) = observed.watermark() {
                    records::push(&mut out, "memory.observed.watermark", watermark.as_str());
                }
            }
        }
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
    /// `published-unverified`, a claim other than `manual`, a vector record
    /// in a minor-0 text, a missing or malformed vector record from minor
    /// 1 (a run end that is not proven, a memory plane other than
    /// `uncertain`/`no-sync-profile`), an observed memory record in a
    /// minor-1 text, an unknown, partial or watermark-inconsistent observed
    /// memory plane from minor 2, a task [`HandoffTask::new`]
    /// refuses, or what [`Self::new`] refuses.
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
        // A newer minor may change the observed records in ways this build
        // cannot read: a new continuity token, a new watermark form, or a
        // record set this build calls partial (HTP-001-R13). Whatever the
        // reason, its observed records are kept as unknown fields and the
        // plane reads as not observed, as a 1.1 reader reads 1.2: the
        // conservative reading, which claims nothing about the memory. This
        // build's own minor 2 is read strictly.
        if minor > Self::OBSERVED_MEMORY_MINOR {
            let unreadable = {
                let lookup = |name: &'static str| -> Option<&str> {
                    KEYS.iter()
                        .position(|key| *key == name)
                        .and_then(|index| known[index])
                };
                parse_observed_memory(&lookup).is_err()
            };
            if unreadable {
                for (index, key) in KEYS.iter().enumerate() {
                    if OBSERVED_MEMORY_KEYS.contains(key)
                        && let Some(value) = known[index].take()
                    {
                        extra.push(((*key).to_string(), value.to_string()));
                    }
                }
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
            vector: if minor == Self::WORKSPACE_ONLY_MINOR {
                if let Some(key) = VECTOR_KEYS.into_iter().find(|key| optional(key).is_some()) {
                    return Err(EnvelopeError::InvalidValue(key));
                }
                None
            } else {
                Some(parse_vector(&optional, minor)?)
            },
        };
        let mut envelope = Self::new(fields)?;
        envelope.minor = minor;
        envelope.extra = extra;
        Ok(envelope)
    }
}

/// The vector a minor-1 or later text holds, from its known records.
fn parse_vector<'a>(
    optional: &dyn Fn(&'static str) -> Option<&'a str>,
    minor: u32,
) -> Result<StateVector, EnvelopeError> {
    let required = |name: &'static str| optional(name).ok_or(EnvelopeError::MissingField(name));
    let task = optional("task")
        .map(HandoffTask::new)
        .transpose()
        .map_err(EnvelopeError::Task)?;
    let adapter = AdapterToken::new(required("runtime.adapter")?)
        .ok_or(EnvelopeError::InvalidValue("runtime.adapter"))?;
    let run = RunOutcome::parse(required("runtime.run")?)
        .ok_or(EnvelopeError::InvalidValue("runtime.run"))?;
    let state = required("memory.state")?;
    let reason = required("memory.reason")?;
    if state != MemoryPlane::NotObserved.state() {
        return Err(EnvelopeError::InvalidValue("memory.state"));
    }
    let legacy =
        MemoryPlane::parse(state, reason).ok_or(EnvelopeError::InvalidValue("memory.reason"))?;
    let memory = if minor >= Envelope::OBSERVED_MEMORY_MINOR {
        parse_observed_memory(optional)?.map_or(legacy, MemoryPlane::Observed)
    } else {
        if let Some(key) = OBSERVED_MEMORY_KEYS
            .into_iter()
            .find(|key| optional(key).is_some())
        {
            return Err(EnvelopeError::InvalidValue(key));
        }
        legacy
    };
    Ok(StateVector {
        task,
        runtime: RuntimePlane { adapter, run },
        memory,
    })
}

/// The observed memory continuity a minor-2 or later text holds, strictly:
/// known tokens only, `current` with a valid watermark, a watermark with no
/// other state refused. `None` when the text holds no observed record.
fn parse_observed_memory<'a>(
    optional: &dyn Fn(&'static str) -> Option<&'a str>,
) -> Result<Option<MemoryContinuity>, EnvelopeError> {
    if OBSERVED_MEMORY_KEYS
        .into_iter()
        .all(|key| optional(key).is_none())
    {
        return Ok(None);
    }
    let required = |name: &'static str| optional(name).ok_or(EnvelopeError::MissingField(name));
    let state = ContinuityState::parse(required("memory.observed.state")?)
        .ok_or(EnvelopeError::InvalidValue("memory.observed.state"))?;
    let reason = ContinuityReason::parse(required("memory.observed.reason")?)
        .ok_or(EnvelopeError::InvalidValue("memory.observed.reason"))?;
    let watermark = optional("memory.observed.watermark");
    if state == ContinuityState::Current {
        if reason != ContinuityReason::WatermarkPublished {
            return Err(EnvelopeError::InvalidValue("memory.observed.reason"));
        }
        let watermark = ChunkId::parse(required("memory.observed.watermark")?)
            .map_err(invalid("memory.observed.watermark"))?;
        return Ok(Some(MemoryContinuity::current(watermark)));
    }
    if watermark.is_some() {
        return Err(EnvelopeError::InvalidValue("memory.observed.watermark"));
    }
    MemoryContinuity::without_watermark(state, reason)
        .map(Some)
        .map_err(invalid("memory.observed.state"))
}

/// A `map_err` adapter that reports `name` as malformed, whatever the
/// value's own error was.
fn invalid<E>(name: &'static str) -> impl Fn(E) -> EnvelopeError {
    move |_| EnvelopeError::InvalidValue(name)
}

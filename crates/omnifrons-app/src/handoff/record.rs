//! The device-local handoff records the coordinators journal into the
//! [`super::store::HandoffStore`]: one [`SentRecord`] per prepared
//! handoff, one [`ReceivedRecord`] per previewed one.
//!
//! A record is replaced whole at every step, so its fields are the
//! journal: a publish that stops anywhere resumes from the last step the
//! record holds (HTP-001-R15). Records stay on the device; they may name
//! repository-relative paths (the user's selections, the manifest) and
//! the claim's worktree, never a secret: consent is a digest elsewhere.
//!
//! # Encoding
//!
//! The switch checkpoint's record framing, `key=<byte length>:<value>\n`,
//! first `schema=<name>/1.0`; a repeated key is a list (`selected`), and
//! a key this version does not know is ignored.

use std::path::PathBuf;

use omnifrons_domain::handoff::candidate::ApprovalBinding;
use omnifrons_domain::handoff::ids::{
    GitObjectId, HandoffId, LogicalAgentId, ManifestDigest, ProjectIdentity,
};
use omnifrons_domain::handoff::manifest::{Manifest, RepoPath};
use omnifrons_domain::handoff::state::HandoffState;
use omnifrons_domain::handoff::vector::{
    AdapterToken, HandoffTask, MemoryPlane, RunOutcome, RuntimePlane,
};
use omnifrons_domain::memory_sync::{ChunkId, ContinuityReason, ContinuityState, MemoryContinuity};
use omnifrons_domain::outbox::OutboxPath;

use crate::switch::SwitchOutcome;

/// Why a handoff ended `uncertain`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UncertainReason {
    /// The local managed ref points at another commit than the journaled one.
    LocalRefElsewhere,
    /// The remote managed ref holds another commit.
    RemoteRefElsewhere,
    /// The journaled commit is not the approved tree on the base.
    CommitMismatch,
    /// The remote ref was gone or moved when the claim deleted it: another
    /// claim or a cancel may have raced this one.
    ClaimRaced,
}

impl UncertainReason {
    const ALL: [Self; 4] = [
        Self::LocalRefElsewhere,
        Self::RemoteRefElsewhere,
        Self::CommitMismatch,
        Self::ClaimRaced,
    ];

    /// The reason's stable token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LocalRefElsewhere => "local-ref-elsewhere",
            Self::RemoteRefElsewhere => "remote-ref-elsewhere",
            Self::CommitMismatch => "commit-mismatch",
            Self::ClaimRaced => "claim-raced",
        }
    }

    /// The reason `token` names, or `None`.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|reason| reason.as_str() == token)
    }
}

/// A stored text that is not a record this version reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the handoff record is malformed")]
pub struct RecordError;

/// What a claimed handoff's resume has come to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResumeMark {
    /// The target is being started: written before the spawn. Read as an
    /// `uncertain` resume unless the start is known to have made no process
    /// and cleared it.
    Starting,
    /// The resume ended with this outcome, which is final.
    Outcome(SwitchOutcome),
}

impl ResumeMark {
    /// The stored token: `starting`, or the outcome's.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Outcome(outcome) => outcome.as_str(),
        }
    }

    /// The mark `token` names, or `None`.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        if token == "starting" {
            return Some(Self::Starting);
        }
        [
            SwitchOutcome::Claimed,
            SwitchOutcome::Uncertain,
            SwitchOutcome::Aborted,
        ]
        .into_iter()
        .find(|outcome| outcome.as_str() == token)
        .map(Self::Outcome)
    }

    /// The outcome a resume refused for this mark reports: the recorded
    /// one, or `uncertain` for an unfinished start.
    #[must_use]
    pub const fn outcome(self) -> SwitchOutcome {
        match self {
            Self::Starting => SwitchOutcome::Uncertain,
            Self::Outcome(outcome) => outcome,
        }
    }
}

/// What a release found: the resume mark it cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReleasedMark {
    /// An unfinished start (the `starting` marker), read as `uncertain`.
    Starting,
    /// The resume's recorded outcome was `uncertain`.
    Uncertain,
}

impl ReleasedMark {
    /// The stored token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Uncertain => "uncertain",
        }
    }

    /// The mark `token` names, or `None`.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        [Self::Starting, Self::Uncertain]
            .into_iter()
            .find(|mark| mark.as_str() == token)
    }
}

/// The release history of a claimed handoff's resume: the mark the last
/// release cleared, and how many releases happened. The release clears the
/// mark, so the previous `uncertain` stays visible only here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResumeRelease {
    /// The mark the latest release cleared.
    pub previous: ReleasedMark,
    /// How many releases happened, at least one.
    pub count: u32,
}

impl ResumeRelease {
    fn token(self) -> String {
        format!("{}:{}", self.previous.as_str(), self.count)
    }

    fn parse(token: &str) -> Result<Self, RecordError> {
        let (previous, text) = token.split_once(':').ok_or(RecordError)?;
        let count: u32 = text.parse().map_err(|_| RecordError)?;
        if count == 0 || count.to_string() != text {
            return Err(RecordError);
        }
        Ok(Self {
            previous: ReleasedMark::parse(previous).ok_or(RecordError)?,
            count,
        })
    }
}

/// A handoff this device prepared: its approval binding and the publish
/// journal.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent facts, each saved at its own step
pub struct SentRecord {
    /// The handoff.
    pub handoff: HandoffId,
    /// The logical agent handing off.
    pub agent: LogicalAgentId,
    /// The project, by its root commits.
    pub project: ProjectIdentity,
    /// The current, non-terminal state (the store keeps a terminal one).
    pub state: HandoffState,
    /// Why the state is `uncertain`.
    pub reason: Option<UncertainReason>,
    /// What the preview bound: handoff, base, tree, manifest digest.
    pub binding: ApprovalBinding,
    /// The project's declared outbox at prepare.
    pub outbox: OutboxPath,
    /// The branch's upstream remote at prepare.
    pub remote: Option<String>,
    /// The untracked and binary paths the user opted in (S3).
    pub selected: Vec<RepoPath>,
    /// The user approved the binding.
    pub approved: bool,
    /// The user confirmed publishing to a possibly public remote (R17).
    pub public_confirmed: bool,
    /// Journal: the handoff commit, once created.
    pub commit: Option<GitObjectId>,
    /// Journal: the local managed ref points at the commit.
    pub ref_created: bool,
    /// Journal: the remote managed ref points at the commit.
    pub pushed: bool,
    /// The candidate's manifest, kept for a retry (R12).
    pub manifest: Manifest,
    /// The runtime plane at prepare: the source adapter and how its last
    /// run ended. `None` for a record written before the state vector,
    /// which publishes as envelope 1.0.
    pub runtime: Option<RuntimePlane>,
    /// The task the user approved (S4); `None` when there is none.
    pub task: Option<HandoffTask>,
    /// The memory plane observed at prepare. [`MemoryPlane::NotObserved`]
    /// for a device with no memory sync configured and for a record
    /// written before the plane existed: both publish at envelope 1.1.
    pub memory: MemoryPlane,
}

/// The memory watermark the sender's vector carried, as this device's
/// preview saw it (RSP-001 R9). The claim reads it from the record, so it
/// needs no fetch and changes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SenderWatermark {
    /// The record was written before the preview kept this: nothing is
    /// known, and the claim asks for a new preview (the one conservative
    /// reading, since a watermark may have been there).
    Unrecorded,
    /// The preview read the vector (or its absence): it carried no
    /// `current` plane.
    Absent,
    /// The sender's `current` plane named this chunk.
    Published(ChunkId),
}

impl SenderWatermark {
    /// What a preview learns from the handoff's vector memory plane.
    #[must_use]
    pub fn of(plane: Option<&MemoryPlane>) -> Self {
        plane
            .and_then(MemoryPlane::observed)
            .and_then(MemoryContinuity::watermark)
            .map_or(Self::Absent, |chunk| Self::Published(chunk.clone()))
    }
}

/// A handoff this device fetched and previewed, and its claim journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedRecord {
    /// The handoff.
    pub handoff: HandoffId,
    /// The logical agent that handed off.
    pub agent: LogicalAgentId,
    /// The project, by its root commits.
    pub project: ProjectIdentity,
    /// The current, non-terminal state.
    pub state: HandoffState,
    /// Why the state is `uncertain`.
    pub reason: Option<UncertainReason>,
    /// The remote it was fetched from.
    pub remote: String,
    /// The base commit.
    pub base: GitObjectId,
    /// The handoff commit.
    pub commit: GitObjectId,
    /// The validated manifest digest.
    pub manifest: ManifestDigest,
    /// Journal: the worktree the claim created.
    pub worktree: Option<PathBuf>,
    /// Journal: the claim deleted the remote ref.
    pub remote_deleted: bool,
    /// What the resume after the claim has come to: `starting` while the
    /// target is being started (written ahead of the spawn, so a lost
    /// outcome still refuses a second resume), then the first outcome
    /// recorded (the switch's vocabulary); `None` before any. A record
    /// written before resume holds none.
    pub resume: Option<ResumeMark>,
    /// How often the user released an `uncertain` resume, and what the
    /// last release cleared; `None` before any. An older reader ignores
    /// the field and reads the released resume as open.
    pub released: Option<ResumeRelease>,
    /// The sender's memory watermark, kept at preview for the claim's
    /// memory gate. An older record holds [`SenderWatermark::Unrecorded`];
    /// an older reader ignores the `sender-watermark` key.
    pub sender_watermark: SenderWatermark,
}

const SENT_SCHEMA: &str = "omnifrons.handoff-sent/1.0";
const RECEIVED_SCHEMA: &str = "omnifrons.handoff-received/1.0";

impl SentRecord {
    /// The record's text.
    #[must_use]
    pub fn encode(&self) -> String {
        let mut out = String::new();
        push(&mut out, "schema", SENT_SCHEMA);
        push(&mut out, "handoff", self.handoff.as_str());
        push(&mut out, "agent", self.agent.as_str());
        push(&mut out, "project", &self.project.to_string());
        push(&mut out, "state", self.state.as_str());
        if let Some(reason) = self.reason {
            push(&mut out, "reason", reason.as_str());
        }
        push(&mut out, "base", self.binding.base().as_str());
        push(&mut out, "tree", self.binding.tree().as_str());
        push(
            &mut out,
            "manifest-digest",
            &self.binding.manifest().to_hex(),
        );
        push(&mut out, "outbox", &self.outbox.to_string());
        if let Some(remote) = &self.remote {
            push(&mut out, "remote", remote);
        }
        for path in &self.selected {
            push(&mut out, "selected", path.as_str());
        }
        push(&mut out, "approved", flag(self.approved));
        push(&mut out, "public-confirmed", flag(self.public_confirmed));
        if let Some(commit) = &self.commit {
            push(&mut out, "commit", commit.as_str());
        }
        push(&mut out, "ref-created", flag(self.ref_created));
        push(&mut out, "pushed", flag(self.pushed));
        let manifest = String::from_utf8_lossy(&self.manifest.canonical_bytes()).into_owned();
        push(&mut out, "manifest", &manifest);
        if let Some(runtime) = &self.runtime {
            push(&mut out, "runtime-adapter", runtime.adapter.as_str());
            push(&mut out, "runtime-run", &runtime.run.as_token());
        }
        if let Some(task) = &self.task {
            push(&mut out, "task", task.as_str());
        }
        if let Some(observed) = self.memory.observed() {
            push(&mut out, "memory-state", observed.state().as_str());
            push(&mut out, "memory-reason", observed.reason().as_str());
            if let Some(watermark) = observed.watermark() {
                push(&mut out, "memory-watermark", watermark.as_str());
            }
        }
        out
    }

    /// The project a sent record's text names, read without decoding the
    /// rest: a record another version wrote, or one damaged elsewhere, still
    /// says which project it belongs to. `None` when the text is not a sent
    /// record of this schema or names no readable project.
    ///
    /// It is bound to the sent schema: a record of another schema version
    /// gives `None` (it cannot say its project), and a record this version
    /// decodes always gives the project `decode` reads.
    #[must_use]
    pub fn peek_project(text: &str) -> Option<ProjectIdentity> {
        let fields = Fields::parse(text, SENT_SCHEMA).ok()?;
        ProjectIdentity::parse(fields.one("project").ok()?).ok()
    }

    /// Read a record [`Self::encode`] wrote.
    ///
    /// # Errors
    /// [`RecordError`] for any other text.
    pub fn decode(text: &str) -> Result<Self, RecordError> {
        let fields = Fields::parse(text, SENT_SCHEMA)?;
        let runtime = match (
            fields.optional("runtime-adapter"),
            fields.optional("runtime-run"),
        ) {
            (None, None) => None,
            (Some(adapter), Some(run)) => Some(RuntimePlane {
                adapter: AdapterToken::new(adapter).ok_or(RecordError)?,
                run: RunOutcome::parse(run).ok_or(RecordError)?,
            }),
            _ => return Err(RecordError),
        };
        let task = fields
            .optional("task")
            .map(|text| HandoffTask::new(text).map_err(|_| RecordError))
            .transpose()?;
        let handoff = HandoffId::parse(fields.one("handoff")?).map_err(|_| RecordError)?;
        let base = object(fields.one("base")?)?;
        let tree = object(fields.one("tree")?)?;
        let digest = ManifestDigest::from_hex(fields.one("manifest-digest")?).ok_or(RecordError)?;
        Ok(Self {
            binding: ApprovalBinding::new(handoff.clone(), base, tree, digest),
            handoff,
            agent: LogicalAgentId::new(fields.one("agent")?).map_err(|_| RecordError)?,
            project: ProjectIdentity::parse(fields.one("project")?).map_err(|_| RecordError)?,
            state: state(fields.one("state")?)?,
            reason: fields.optional("reason").map(reason).transpose()?,
            outbox: OutboxPath::new(fields.one("outbox")?).map_err(|_| RecordError)?,
            remote: fields.optional("remote").map(str::to_owned),
            selected: fields
                .all("selected")
                .map(|path| RepoPath::new(path).map_err(|_| RecordError))
                .collect::<Result<_, _>>()?,
            approved: read_flag(fields.one("approved")?)?,
            public_confirmed: read_flag(fields.one("public-confirmed")?)?,
            commit: fields.optional("commit").map(object).transpose()?,
            ref_created: read_flag(fields.one("ref-created")?)?,
            pushed: read_flag(fields.one("pushed")?)?,
            manifest: Manifest::decode(fields.one("manifest")?.as_bytes())
                .map_err(|_| RecordError)?,
            runtime,
            task,
            memory: memory_plane(&fields)?,
        })
    }
}

/// The memory plane a sent record's text holds: no `memory-*` key is
/// [`MemoryPlane::NotObserved`], which is also what a record written before
/// the plane existed reads as. The three keys travel as the envelope's
/// observed records do (state and reason together; the watermark only for
/// `current`), so a damaged combination is a corrupt record, never a guess.
fn memory_plane(fields: &Fields<'_>) -> Result<MemoryPlane, RecordError> {
    let (state, reason, watermark) = (
        fields.optional("memory-state"),
        fields.optional("memory-reason"),
        fields.optional("memory-watermark"),
    );
    let (Some(state), Some(reason)) = (state, reason) else {
        return match (state, reason, watermark) {
            (None, None, None) => Ok(MemoryPlane::NotObserved),
            _ => Err(RecordError),
        };
    };
    let state = ContinuityState::parse(state).ok_or(RecordError)?;
    let reason = ContinuityReason::parse(reason).ok_or(RecordError)?;
    let continuity = match (state, watermark) {
        (ContinuityState::Current, Some(watermark))
            if reason == ContinuityReason::WatermarkPublished =>
        {
            MemoryContinuity::current(ChunkId::parse(watermark).map_err(|_| RecordError)?)
        }
        (ContinuityState::Current, _) | (_, Some(_)) => return Err(RecordError),
        (state, None) => {
            MemoryContinuity::without_watermark(state, reason).map_err(|_| RecordError)?
        }
    };
    Ok(MemoryPlane::Observed(continuity))
}

impl ReceivedRecord {
    /// The record's text.
    ///
    /// # Errors
    /// [`RecordError`] when the worktree path is not valid UTF-8: the
    /// format holds text, and a lossy copy would name a path that was never
    /// created, so nothing is written for it.
    pub fn encode(&self) -> Result<String, RecordError> {
        let mut out = String::new();
        push(&mut out, "schema", RECEIVED_SCHEMA);
        push(&mut out, "handoff", self.handoff.as_str());
        push(&mut out, "agent", self.agent.as_str());
        push(&mut out, "project", &self.project.to_string());
        push(&mut out, "state", self.state.as_str());
        if let Some(reason) = self.reason {
            push(&mut out, "reason", reason.as_str());
        }
        push(&mut out, "remote", &self.remote);
        push(&mut out, "base", self.base.as_str());
        push(&mut out, "commit", self.commit.as_str());
        push(&mut out, "manifest-digest", &self.manifest.to_hex());
        if let Some(worktree) = &self.worktree {
            push(&mut out, "worktree", worktree.to_str().ok_or(RecordError)?);
        }
        push(&mut out, "remote-deleted", flag(self.remote_deleted));
        if let Some(resume) = self.resume {
            push(&mut out, "resume", resume.as_str());
        }
        if let Some(released) = self.released {
            push(&mut out, "released", &released.token());
        }
        match &self.sender_watermark {
            SenderWatermark::Unrecorded => {}
            SenderWatermark::Absent => push(&mut out, "sender-watermark", "none"),
            SenderWatermark::Published(chunk) => {
                push(&mut out, "sender-watermark", chunk.as_str());
            }
        }
        Ok(out)
    }

    /// The project a received record's text names, read without decoding
    /// the rest: a record another version wrote, or one damaged elsewhere,
    /// still says which project it belongs to. `None` when the text is not
    /// a received record of this schema or names no readable project.
    #[must_use]
    pub fn peek_project(text: &str) -> Option<ProjectIdentity> {
        let fields = Fields::parse(text, RECEIVED_SCHEMA).ok()?;
        ProjectIdentity::parse(fields.one("project").ok()?).ok()
    }

    /// Read a record [`Self::encode`] wrote.
    ///
    /// # Errors
    /// [`RecordError`] for any other text.
    pub fn decode(text: &str) -> Result<Self, RecordError> {
        let fields = Fields::parse(text, RECEIVED_SCHEMA)?;
        Ok(Self {
            handoff: HandoffId::parse(fields.one("handoff")?).map_err(|_| RecordError)?,
            agent: LogicalAgentId::new(fields.one("agent")?).map_err(|_| RecordError)?,
            project: ProjectIdentity::parse(fields.one("project")?).map_err(|_| RecordError)?,
            state: state(fields.one("state")?)?,
            reason: fields.optional("reason").map(reason).transpose()?,
            remote: fields.one("remote")?.to_owned(),
            base: object(fields.one("base")?)?,
            commit: object(fields.one("commit")?)?,
            manifest: ManifestDigest::from_hex(fields.one("manifest-digest")?)
                .ok_or(RecordError)?,
            worktree: fields.optional("worktree").map(PathBuf::from),
            remote_deleted: read_flag(fields.one("remote-deleted")?)?,
            resume: fields
                .optional("resume")
                .map(|token| ResumeMark::parse(token).ok_or(RecordError))
                .transpose()?,
            released: fields
                .optional("released")
                .map(ResumeRelease::parse)
                .transpose()?,
            sender_watermark: match fields.optional("sender-watermark") {
                None => SenderWatermark::Unrecorded,
                Some("none") => SenderWatermark::Absent,
                Some(chunk) => {
                    SenderWatermark::Published(ChunkId::parse(chunk).map_err(|_| RecordError)?)
                }
            },
        })
    }
}

/// Append `key=<len>:<value>\n`.
pub(super) fn push(out: &mut String, key: &str, value: &str) {
    out.push_str(key);
    out.push('=');
    out.push_str(&value.len().to_string());
    out.push(':');
    out.push_str(value);
    out.push('\n');
}

/// Every `(key, value)` of a framed text, in order, refused once it
/// holds more than `max_records` records (before the excess is stored),
/// so a framed text from a remote cannot grow the vector without bound.
pub(super) fn parse_framed(
    text: &str,
    max_records: usize,
) -> Result<Vec<(&str, &str)>, RecordError> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if out.len() == max_records {
            return Err(RecordError);
        }
        let (key, after) = rest.split_once('=').ok_or(RecordError)?;
        let (len, after) = after.split_once(':').ok_or(RecordError)?;
        let canonical = !len.is_empty()
            && len.bytes().all(|byte| byte.is_ascii_digit())
            && (len == "0" || !len.starts_with('0'));
        let len: usize = canonical
            .then(|| len.parse().ok())
            .flatten()
            .ok_or(RecordError)?;
        let value = after.get(..len).ok_or(RecordError)?;
        rest = after[len..].strip_prefix('\n').ok_or(RecordError)?;
        let key_ok = !key.is_empty()
            && key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'));
        if !key_ok {
            return Err(RecordError);
        }
        out.push((key, value));
    }
    Ok(out)
}

/// A decoded record's fields.
struct Fields<'a>(Vec<(&'a str, &'a str)>);

impl<'a> Fields<'a> {
    fn parse(text: &'a str, schema: &str) -> Result<Self, RecordError> {
        // A record file is this device's own, written owner-only.
        let fields = parse_framed(text, usize::MAX)?;
        if fields.first() != Some(&("schema", schema)) {
            return Err(RecordError);
        }
        Ok(Self(fields))
    }

    fn all(&self, key: &'a str) -> impl Iterator<Item = &'a str> + '_ {
        self.0
            .iter()
            .filter(move |(name, _)| *name == key)
            .map(|(_, value)| *value)
    }

    fn optional(&self, key: &'a str) -> Option<&'a str> {
        self.all(key).next()
    }

    fn one(&self, key: &'a str) -> Result<&'a str, RecordError> {
        let mut values = self.all(key);
        match (values.next(), values.next()) {
            (Some(value), None) => Ok(value),
            _ => Err(RecordError),
        }
    }
}

const fn flag(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

fn read_flag(text: &str) -> Result<bool, RecordError> {
    match text {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(RecordError),
    }
}

fn object(text: &str) -> Result<GitObjectId, RecordError> {
    GitObjectId::parse(text).map_err(|_| RecordError)
}

fn state(text: &str) -> Result<HandoffState, RecordError> {
    HandoffState::parse(text)
        .filter(|state| !state.is_terminal())
        .ok_or(RecordError)
}

fn reason(text: &str) -> Result<UncertainReason, RecordError> {
    UncertainReason::parse(text).ok_or(RecordError)
}

#[cfg(test)]
mod tests {
    use super::parse_framed;

    #[test]
    fn a_framed_text_over_its_record_bound_is_refused() {
        let text = "a=0:\nb=1:x\nc=0:\n";
        assert_eq!(
            parse_framed(text, 3).expect("at the bound").len(),
            3,
            "three records at a bound of three parse"
        );
        assert!(
            parse_framed(text, 2).is_err(),
            "a third record past a bound of two is refused"
        );
        assert!(parse_framed("", 0).expect("empty").is_empty());
    }
}

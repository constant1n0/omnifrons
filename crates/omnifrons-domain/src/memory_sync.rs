//! Memory synchronization for the Engram Git Sync profile (RSP-001
//! Profile A): the readings the Engram adapter returns.
//!
//! These are observations of one memory repository on one device. They
//! carry no credential and no memory content: only chunk counts, the
//! Engram version, and the shape of the manifest file.

/// What `engram sync --status` reports for one memory repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncStatusCounts {
    /// Chunks this device has imported or exported.
    pub local_chunks: u64,
    /// Chunks listed in the memory repository's manifest.
    pub remote_chunks: u64,
    /// Manifest chunks this device has not imported yet.
    pub pending_import: u64,
}

/// An Engram CLI version, as `engram version` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct EngramVersion {
    /// The major component.
    pub major: u32,
    /// The minor component.
    pub minor: u32,
    /// The patch component.
    pub patch: u32,
}

/// The shape of the memory repository's `.engram/manifest.json` on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestState {
    /// No manifest exists: nothing was ever exported to this repository.
    Absent,
    /// A manifest exists and carries no merge-conflict markers.
    Present,
    /// The manifest carries unresolved merge-conflict markers (D7: a human
    /// resolves it; nothing is published or imported until then).
    Conflicted,
}

/// How long a reading stays reusable under the `manual` posture (RSP-001
/// D1: "plus 24 hours").
pub const MAX_READING_AGE_SECS: u64 = 24 * 60 * 60;

/// Whether a reading taken at `read_at_unix_secs` may still be reused at
/// `now_unix_secs`. A reading older than 24 hours is never reused, and a
/// reading dated after `now` (clock skew) is never trusted. The domain has
/// no clock: the caller passes both instants.
#[must_use]
pub fn reading_is_reusable(read_at_unix_secs: u64, now_unix_secs: u64) -> bool {
    now_unix_secs
        .checked_sub(read_at_unix_secs)
        .is_some_and(|age| age <= MAX_READING_AGE_SECS)
}

/// Whether Omnifrons supports reading continuity through this Engram
/// version. Engram 3.7.x is supported; every other version is `detected`
/// only (RSP-001, Engram upstream tracking).
#[must_use]
pub const fn is_supported_engram_version(version: EngramVersion) -> bool {
    version.major == 3 && version.minor == 7
}

/// The memory continuity vocabulary of RSP-001 (seven states). Tokens are
/// stable kebab-case strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContinuityState {
    /// Proven current by a published watermark (delivery 2).
    Current,
    /// Memory is pending import on this device.
    Stale,
    /// Local export exists that is not published (delivery 2).
    PublicationPending,
    /// The memory remote cannot be reached (delivery 2).
    Offline,
    /// The manifest carries unresolved merge-conflict markers.
    Conflicted,
    /// Two authorities hold the same memory (delivery 2).
    AuthorityConflict,
    /// Nothing can be claimed.
    Uncertain,
}

impl ContinuityState {
    /// The stable wire token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Stale => "stale",
            Self::PublicationPending => "publication-pending",
            Self::Offline => "offline",
            Self::Conflicted => "conflicted",
            Self::AuthorityConflict => "authority-conflict",
            Self::Uncertain => "uncertain",
        }
    }

    /// Strict parse of a wire token: exact match only.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        Some(match token {
            "current" => Self::Current,
            "stale" => Self::Stale,
            "publication-pending" => Self::PublicationPending,
            "offline" => Self::Offline,
            "conflicted" => Self::Conflicted,
            "authority-conflict" => Self::AuthorityConflict,
            "uncertain" => Self::Uncertain,
            _ => return None,
        })
    }
}

/// Why a continuity state was derived. Tokens are stable kebab-case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContinuityReason {
    /// No memory repository is configured on this device.
    NotConfigured,
    /// The Engram binary is not approved (or changed since approval).
    BinaryUnapproved,
    /// The Engram version is outside the supported range.
    EngramVersionUnsupported,
    /// The Engram status could not be read.
    StatusUnreadable,
    /// The manifest has unresolved merge-conflict markers.
    ManifestConflict,
    /// Manifest chunks are not imported on this device yet.
    PendingImport,
    /// Nothing proves the export reached the remote.
    ExportUnproven,
    /// The memory remote is unreachable (delivery 2).
    RemoteUnreachable,
    /// An export exists that is not published (delivery 2).
    ExportNotPublished,
    /// A published watermark proves currency (delivery 2).
    WatermarkPublished,
    /// The memory remote equals a workspace remote (delivery 2).
    PublicRemote,
}

impl ContinuityReason {
    /// The stable wire token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotConfigured => "not-configured",
            Self::BinaryUnapproved => "binary-unapproved",
            Self::EngramVersionUnsupported => "engram-version-unsupported",
            Self::StatusUnreadable => "status-unreadable",
            Self::ManifestConflict => "manifest-conflict",
            Self::PendingImport => "pending-import",
            Self::ExportUnproven => "export-unproven",
            Self::RemoteUnreachable => "remote-unreachable",
            Self::ExportNotPublished => "export-not-published",
            Self::WatermarkPublished => "watermark-published",
            Self::PublicRemote => "public-remote",
        }
    }

    /// Strict parse of a wire token: exact match only.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        Some(match token {
            "not-configured" => Self::NotConfigured,
            "binary-unapproved" => Self::BinaryUnapproved,
            "engram-version-unsupported" => Self::EngramVersionUnsupported,
            "status-unreadable" => Self::StatusUnreadable,
            "manifest-conflict" => Self::ManifestConflict,
            "pending-import" => Self::PendingImport,
            "export-unproven" => Self::ExportUnproven,
            "remote-unreachable" => Self::RemoteUnreachable,
            "export-not-published" => Self::ExportNotPublished,
            "watermark-published" => Self::WatermarkPublished,
            "public-remote" => Self::PublicRemote,
            _ => return None,
        })
    }
}

/// The automation posture. Git Sync is always `manual`: Omnifrons never
/// claims a continuous guarantee for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemoryPosture {
    /// Memory moves only when the user acts.
    Manual,
}

impl MemoryPosture {
    /// The stable wire token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
        }
    }

    /// Strict parse of a wire token: exact match only.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        match token {
            "manual" => Some(Self::Manual),
            _ => None,
        }
    }
}

/// An Engram chunk id: the first 8 lowercase hexadecimal characters of the
/// SHA-256 of the chunk payload (Engram 3.7.2,
/// `internal/cloud/chunkcodec.ChunkID`). It names the watermark that proves
/// `current`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ChunkId(String);

/// A string that is not an Engram chunk id.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not an Engram chunk id: expected 8 lowercase hexadecimal characters")]
pub struct ChunkIdError;

impl ChunkId {
    /// Validates a chunk id.
    ///
    /// # Errors
    ///
    /// Returns [`ChunkIdError`] unless `value` is exactly 8 lowercase
    /// hexadecimal characters.
    pub fn parse(value: &str) -> Result<Self, ChunkIdError> {
        let ok = value.len() == 8
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if ok {
            Ok(Self(value.to_owned()))
        } else {
            Err(ChunkIdError)
        }
    }

    /// The chunk id as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ChunkId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A `current` state was requested without a proving watermark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a current memory state needs its proving watermark")]
pub struct CurrentWithoutWatermark;

/// One device's memory continuity: state, reason, posture and, only for
/// `current`, the watermark that proves it (RSP-001 D5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryContinuity {
    state: ContinuityState,
    reason: ContinuityReason,
    watermark: Option<ChunkId>,
}

impl MemoryContinuity {
    /// `current`, proven by `watermark`.
    #[must_use]
    pub const fn current(watermark: ChunkId) -> Self {
        Self {
            state: ContinuityState::Current,
            reason: ContinuityReason::WatermarkPublished,
            watermark: Some(watermark),
        }
    }

    /// Any state other than `current`.
    ///
    /// # Errors
    ///
    /// Returns [`CurrentWithoutWatermark`] when `state` is `current`: build
    /// that with [`MemoryContinuity::current`].
    pub const fn without_watermark(
        state: ContinuityState,
        reason: ContinuityReason,
    ) -> Result<Self, CurrentWithoutWatermark> {
        if matches!(state, ContinuityState::Current) {
            return Err(CurrentWithoutWatermark);
        }
        Ok(Self {
            state,
            reason,
            watermark: None,
        })
    }

    /// The state.
    #[must_use]
    pub const fn state(&self) -> ContinuityState {
        self.state
    }

    /// The reason.
    #[must_use]
    pub const fn reason(&self) -> ContinuityReason {
        self.reason
    }

    /// The proving watermark; present only for `current`.
    #[must_use]
    pub const fn watermark(&self) -> Option<&ChunkId> {
        self.watermark.as_ref()
    }

    /// The posture: always `manual` for Git Sync.
    #[must_use]
    pub const fn posture(&self) -> MemoryPosture {
        MemoryPosture::Manual
    }

    const fn plain(state: ContinuityState, reason: ContinuityReason) -> Self {
        Self {
            state,
            reason,
            watermark: None,
        }
    }
}

/// What the shell observed about one memory repository on this device.
///
/// The shell maps the app port's `MemorySyncError` onto this: `Unapproved`
/// means [`MemoryProbe::BinaryUnapproved`]; `Unavailable` and `Unreadable`
/// both mean a failed reading, expressed as `None` in the `Read` fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryProbe {
    /// No memory repository is configured.
    NotConfigured,
    /// The Engram binary is not approved.
    BinaryUnapproved,
    /// The binary ran (or tried to) against a configured repository.
    Read {
        /// The version, or `None` when it could not be read.
        version: Option<EngramVersion>,
        /// The manifest shape on disk.
        manifest: ManifestState,
        /// The status counts, or `None` when the status call failed.
        status: Option<SyncStatusCounts>,
    },
}

/// Derives delivery 1's continuity (RSP-001 Profile A, S4c order):
///
/// 1. `uncertain`: `not-configured`, `binary-unapproved`, or
///    `engram-version-unsupported`;
/// 2. `conflicted` (`manifest-conflict`), above a failed status read because
///    a conflicted manifest makes `engram sync --status` exit 1;
/// 3. `uncertain` `status-unreadable` (an unreadable version counts here);
/// 4. `stale` `pending-import`;
/// 5. otherwise `uncertain` `export-unproven`.
///
/// Never yields `current`, `offline`, `publication-pending` or
/// `authority-conflict`: those need delivery 2's evidence.
#[must_use]
pub const fn derive_memory_continuity(probe: MemoryProbe) -> MemoryContinuity {
    use ContinuityReason as R;
    use ContinuityState as S;
    let (version, manifest, status) = match probe {
        MemoryProbe::NotConfigured => {
            return MemoryContinuity::plain(S::Uncertain, R::NotConfigured);
        }
        MemoryProbe::BinaryUnapproved => {
            return MemoryContinuity::plain(S::Uncertain, R::BinaryUnapproved);
        }
        MemoryProbe::Read {
            version,
            manifest,
            status,
        } => (version, manifest, status),
    };
    if let Some(v) = version
        && !is_supported_engram_version(v)
    {
        return MemoryContinuity::plain(S::Uncertain, R::EngramVersionUnsupported);
    }
    if matches!(manifest, ManifestState::Conflicted) {
        return MemoryContinuity::plain(S::Conflicted, R::ManifestConflict);
    }
    match (version, status) {
        (Some(_), Some(counts)) if counts.pending_import > 0 => {
            MemoryContinuity::plain(S::Stale, R::PendingImport)
        }
        (Some(_), Some(_)) => MemoryContinuity::plain(S::Uncertain, R::ExportUnproven),
        _ => MemoryContinuity::plain(S::Uncertain, R::StatusUnreadable),
    }
}

/// What the shell's fetch of the memory repository found (delivery 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchOutcome {
    /// The fetch succeeded. Both sets list chunk ids from the manifest: the
    /// one at the upstream head and the one in the local working copy.
    Fetched {
        /// Chunk ids in the manifest at the fetched upstream head.
        upstream_chunks: std::collections::HashSet<ChunkId>,
        /// Chunk ids in the local manifest.
        local_chunks: std::collections::HashSet<ChunkId>,
    },
    /// The remote could not be reached.
    Unreachable,
    /// The memory repository has no upstream configured.
    NoUpstream,
}

/// The last product-run "Publish memory" the R12 ledger records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishRecord {
    /// The chunk id the publish exported (the watermark).
    pub watermark: ChunkId,
    /// When the publish completed, in UTC unix seconds.
    pub published_at_unix_secs: u64,
}

/// The publication evidence the shell gathers in delivery 2. The domain has
/// no clock, IO or Git: the shell reads them and passes the facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicationEvidence {
    /// The fetch outcome.
    pub fetch: FetchOutcome,
    /// The last product-run publish from the ledger, if any.
    pub last_publish: Option<PublishRecord>,
    /// When the latest agent run ended on this device (UTC unix seconds).
    pub last_agent_run_end_unix_secs: Option<u64>,
    /// The current time (UTC unix seconds).
    pub now_unix_secs: u64,
    /// RSP-001 R10: the memory repository's remote equals a workspace
    /// remote.
    pub remote_equals_workspace_remote: bool,
}

/// Derives memory continuity with delivery 2's publication evidence.
///
/// With `None` it is exactly [`derive_memory_continuity`]. With evidence the
/// order extends S4c:
///
/// 1. `uncertain`: `not-configured`, `binary-unapproved`,
///    `engram-version-unsupported`;
/// 2. `conflicted` `manifest-conflict`;
/// 3. `uncertain` `status-unreadable`;
/// 4. `authority-conflict` `public-remote`;
/// 5. `stale` `pending-import`: pending import above 0, or the upstream
///    manifest holds a chunk the local manifest lacks;
/// 6. `offline` `remote-unreachable`: the fetch failed;
/// 7. `uncertain` `export-unproven`: no upstream, no ledger publish, or a
///    publish dated after `now` (nothing proves an export reached a remote);
/// 8. `publication-pending` `export-not-published`, per S5: "It stays
///    `current` while the published chunk is on the remote, nothing is
///    pending import, no agent run has finished on this machine since the
///    publish, and less than 24 h have passed (D1)". So it is pending when
///    the watermark is not in the upstream manifest, an agent run ended
///    at or after the publish (whole seconds: the same second counts), or
///    the publish is older than 24 hours;
/// 9. otherwise `current` (`watermark-published`), proven by the watermark
///    (D5).
#[must_use]
pub fn derive_memory_continuity_with(
    probe: MemoryProbe,
    evidence: Option<&PublicationEvidence>,
) -> MemoryContinuity {
    use ContinuityReason as R;
    use ContinuityState as S;
    let base = derive_memory_continuity(probe);
    let Some(ev) = evidence else {
        return base;
    };
    // Steps 1-3 keep delivery 1's order; step 4 sits right after them.
    let readable = matches!(
        (base.state(), base.reason()),
        (S::Uncertain, R::ExportUnproven | R::PendingImport) | (S::Stale, R::PendingImport)
    );
    if !readable {
        return base;
    }
    if ev.remote_equals_workspace_remote {
        return MemoryContinuity::plain(S::AuthorityConflict, R::PublicRemote);
    }
    if base.state() == S::Stale {
        return base;
    }
    let (upstream, local) = match &ev.fetch {
        FetchOutcome::Unreachable => {
            return MemoryContinuity::plain(S::Offline, R::RemoteUnreachable);
        }
        FetchOutcome::NoUpstream => return base,
        FetchOutcome::Fetched {
            upstream_chunks,
            local_chunks,
        } => (upstream_chunks, local_chunks),
    };
    if !upstream.is_subset(local) {
        return MemoryContinuity::plain(S::Stale, R::PendingImport);
    }
    let Some(publish) = &ev.last_publish else {
        return base;
    };
    if publish.published_at_unix_secs > ev.now_unix_secs {
        return base;
    }
    // Both clocks count whole seconds, so a run that ended in the publish
    // second cannot be proven to have ended before it: it invalidates.
    let ran_after = ev
        .last_agent_run_end_unix_secs
        .is_some_and(|end| end >= publish.published_at_unix_secs);
    if !upstream.contains(&publish.watermark)
        || ran_after
        || !reading_is_reusable(publish.published_at_unix_secs, ev.now_unix_secs)
    {
        return MemoryContinuity::plain(S::PublicationPending, R::ExportNotPublished);
    }
    MemoryContinuity::current(publish.watermark.clone())
}

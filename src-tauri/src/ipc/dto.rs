//! Typed IPC data shapes: the renderer only ever sees these, never a
//! domain type directly (`docs/spike-log.md` § IPC contract). Every field
//! name is `camelCase` on the wire; every closed-set discriminant (a
//! harness kind, a terminal state, an error code, a frame's stream) is a
//! fixed `kebab-case` token.

use omnifrons_app::definition_apply::ApplyOutcome;
use omnifrons_app::definition_plan::PlanOutcome;
use omnifrons_domain::definition_plan::{InputFingerprint, Notice, Operation, PlanRefusal};
use serde::{Deserialize, Serialize};

use crate::ipc::rich_text::RichDocumentDto;

/// The closed set of harness kinds a caller may request, as it crosses
/// IPC.
///
/// Internally tagged (`{"type": "demo-lines", "rateHz": ..., "lines":
/// ...}`, `{"type": "approved", "approvalId": ...}`), each variant
/// bundling exactly the parameters that kind needs, rather than a flat
/// `kind` string plus separate top-level `rateHz`/`lines`/`approvalId`
/// parameters most of which would be meaningless for any given `kind` --
/// the tagged shape makes an invalid combination (e.g. `approved` with a
/// `rateHz`) inexpressible on the wire, instead of merely rejected after
/// the fact (`docs/spike-log.md` § Slice 2 records this choice).
///
/// Not `Copy` as of the spike slice-3 spike: `Adapter`'s `adapter_id` and
/// `prompt` fields are both `String`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum HarnessKindDto {
    DemoLines {
        rate_hz: u16,
        lines: u32,
    },
    DemoIgnoresSigterm {
        rate_hz: u16,
        lines: u32,
    },
    /// Launch the real executable behind this approval id, subject to a
    /// `LaunchGate` decision immediately before launch. Carries no
    /// `rateHz`/`lines`: those parameters describe the synthetic demo
    /// harness's own emission pattern and mean nothing for a real,
    /// caller-supplied executable.
    Approved {
        approval_id: ApprovalIdDto,
    },
    /// Launch the built-in adapter named by `adapter_id` against the
    /// executable behind `approval_id`, delivering `prompt` -- added in
    /// the spike slice-3 spike (`docs/spike-log.md` § Slice 3).
    /// `adapter_id` is validated into a closed
    /// `omnifrons_domain::adapter::AdapterId` (-> `unknown-adapter` if
    /// unrecognized) and `prompt` into a size-capped `AgentPrompt` (->
    /// `prompt-too-large`/`invalid-request`) before either ever reaches
    /// the launch gate or an adapter's own `build_launch`.
    Adapter {
        adapter_id: String,
        approval_id: ApprovalIdDto,
        prompt: String,
    },
}

/// A key `harness_send_input` can send, as it crosses IPC (input only):
/// the closed set of [`omnifrons_domain::terminal_input::TerminalKey`] and
/// nothing else (#187). The renderer names a key; the bytes it writes are
/// fixed on the Rust side
/// ([`omnifrons_domain::terminal_input::TerminalKey::bytes`]), never sent
/// raw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TerminalKeyDto {
    Enter,
    Escape,
    Up,
    Down,
    Left,
    Right,
}

impl From<TerminalKeyDto> for omnifrons_domain::terminal_input::TerminalKey {
    fn from(key: TerminalKeyDto) -> Self {
        match key {
            TerminalKeyDto::Enter => Self::Enter,
            TerminalKeyDto::Escape => Self::Escape,
            TerminalKeyDto::Up => Self::Up,
            TerminalKeyDto::Down => Self::Down,
            TerminalKeyDto::Left => Self::Left,
            TerminalKeyDto::Right => Self::Right,
        }
    }
}

/// What `harness_send_input` forwards to a live pseudo-terminal child, as
/// it crosses IPC (input only, #187).
///
/// Internally tagged on `kind`, like [`HarnessKindDto`]:
/// `{"kind": "line", "text": ...}` or `{"kind": "key", "key": ...}`, and
/// strict -- an unknown `kind` or `key`, a missing field or an extra one is
/// refused by deserialization rather than interpreted. `text` is only
/// carried here; it becomes a domain
/// [`omnifrons_domain::terminal_input::TypedLine`] through the
/// [`TryFrom`] conversion below, which applies the same rule that refuses
/// an untypeable prompt before any supervisor is reached.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum TerminalInputDto {
    /// One line of text; the shell appends its carriage return.
    Line { text: String },
    /// One key of the closed set.
    Key { key: TerminalKeyDto },
}

impl TryFrom<TerminalInputDto> for omnifrons_domain::terminal_input::TerminalInput {
    type Error = ShellError;

    /// `Err` with the code [`ShellError`]'s `From<TypedLineError>` maps
    /// the refusal to: `input-not-typeable` for an empty line or one
    /// holding a line break or an interpreted byte, `input-too-large` for
    /// one over the byte limit. A key always converts.
    fn try_from(input: TerminalInputDto) -> Result<Self, Self::Error> {
        use omnifrons_domain::terminal_input::TypedLine;
        match input {
            TerminalInputDto::Line { text } => Ok(Self::Line(TypedLine::new(text)?)),
            TerminalInputDto::Key { key } => Ok(Self::Key(key.into())),
        }
    }
}

/// A workspace directory, as it crosses IPC. `display_path` is the
/// workspace's canonical filesystem path -- the second explicit exception
/// to RCS-001-R14's no-raw-path rule, alongside
/// [`EvidenceDto::canonical_path`] (`docs/spike-log.md` § Slice 3): both
/// are identity evidence flowing core -> renderer for display only (where
/// the agent actually runs), never a reference the renderer sends back,
/// and never sent to the harness process (which receives the workspace
/// only as its own working directory).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDto {
    pub display_path: String,
    /// Whether the product work area still resolves outside this
    /// workspace: re-checked on every workspace registration (HAP-001-R7;
    /// spike slice 5b), so the next publication command is not the first
    /// to notice a workspace registered over it.
    pub work_area: WorkAreaStateTag,
}

impl WorkspaceDto {
    #[must_use]
    pub fn new(workspace: &omnifrons_app::WorkspaceRoot, work_area: WorkAreaStateTag) -> Self {
        Self {
            display_path: workspace.path().to_string_lossy().into_owned(),
            work_area,
        }
    }
}

/// The product work area's state against the active workspace, as it
/// crosses IPC (spike slice 5b): HAP-001's `work-area-invalid` token, or
/// `valid`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkAreaStateTag {
    Valid,
    WorkAreaInvalid,
}

/// The `schema` of [`VaultDto`], spelled once for the command and its tests.
pub const VAULT_SCHEMA: &str = "omnifrons.vault/1";

/// The most blocking notes one [`VaultDto`] lists; `total_notes` says how
/// many there are, so the renderer can say "and N more".
pub const VAULT_NOTES_MAX: usize = 200;

/// The vault's state, as it crosses IPC: `not-configured` blocks nothing;
/// `checking`, `blocked` and `unavailable` block the gated commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum VaultStateTag {
    NotConfigured,
    Checking,
    Clear,
    Blocked,
    Unavailable,
}

/// Why one note blocks the vault, as it crosses IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum VaultBlockReasonTag {
    CloudOnly,
    Unreadable,
}

/// Why the vault listing may be missing notes, as it crosses IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum VaultIncompleteTag {
    EntryCapReached,
    DirectoryUnreadable,
    UnrepresentableName,
}

/// Why the vault cannot be checked, as it crosses IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum VaultUnavailableTag {
    ConfigUnreadable,
    NotUsable,
    InsideWorkspace,
    InsideWorkArea,
    ContainsWorkspace,
    ContainsWorkArea,
    WorkAreaUnusable,
    RootUnreadable,
    IgnoreRulesUnavailable,
    CheckFailed,
    CheckTimedOut,
}

/// One blocking note. `path` is relative to the vault root and is the
/// user's own file name: untrusted text the renderer shows as plain text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VaultNoteDto {
    pub path: String,
    pub reason: VaultBlockReasonTag,
}

/// The vault and its state, as `vault_pick`, `vault_status` and
/// `vault_check` answer. `display_path` is the vault's canonical
/// filesystem path, for display beside the picker only -- the same
/// exception to RCS-001-R14's no-raw-path rule as
/// [`WorkspaceDto::display_path`], never a reference the renderer sends
/// back. It is `None` when no vault is configured or the stored
/// configuration cannot be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultDto {
    pub schema: String,
    pub display_path: Option<String>,
    pub state: VaultStateTag,
    /// The first [`VAULT_NOTES_MAX`] blocking notes, in path order; empty
    /// unless `state` is `blocked`.
    pub notes: Vec<VaultNoteDto>,
    /// How many notes block, which may exceed `notes`.
    pub total_notes: usize,
    /// Set when the listing may be missing notes.
    pub incomplete: Option<VaultIncompleteTag>,
    /// Set when `state` is `unavailable`.
    pub unavailable: Option<VaultUnavailableTag>,
}

impl VaultDto {
    /// The wire form of `status` for the vault at `path`.
    #[must_use]
    pub fn new(path: Option<&std::path::Path>, status: &crate::vault_state::VaultStatus) -> Self {
        use crate::vault_state::{Unavailable, VaultStatus};
        use omnifrons_domain::vault::{BlockReason, Incomplete};

        let mut dto = Self {
            schema: VAULT_SCHEMA.to_string(),
            display_path: path.map(|path| path.to_string_lossy().into_owned()),
            state: VaultStateTag::NotConfigured,
            notes: Vec::new(),
            total_notes: 0,
            incomplete: None,
            unavailable: None,
        };
        match status {
            VaultStatus::NotConfigured => {}
            VaultStatus::Checking => dto.state = VaultStateTag::Checking,
            VaultStatus::Clear => dto.state = VaultStateTag::Clear,
            VaultStatus::Blocked {
                entries,
                incomplete,
            } => {
                dto.state = VaultStateTag::Blocked;
                dto.total_notes = entries.len();
                dto.notes = entries
                    .iter()
                    .take(VAULT_NOTES_MAX)
                    .map(|entry| VaultNoteDto {
                        path: entry.path.as_str().to_string(),
                        reason: match entry.reason {
                            BlockReason::CloudOnly => VaultBlockReasonTag::CloudOnly,
                            BlockReason::Unreadable => VaultBlockReasonTag::Unreadable,
                        },
                    })
                    .collect();
                dto.incomplete = incomplete.map(|incomplete| match incomplete {
                    Incomplete::EntryCapReached => VaultIncompleteTag::EntryCapReached,
                    Incomplete::DirectoryUnreadable => VaultIncompleteTag::DirectoryUnreadable,
                    Incomplete::UnrepresentableName => VaultIncompleteTag::UnrepresentableName,
                });
            }
            VaultStatus::Unavailable(reason) => {
                dto.state = VaultStateTag::Unavailable;
                dto.unavailable = Some(match reason {
                    Unavailable::ConfigUnreadable => VaultUnavailableTag::ConfigUnreadable,
                    Unavailable::NotUsable => VaultUnavailableTag::NotUsable,
                    Unavailable::InsideWorkspace => VaultUnavailableTag::InsideWorkspace,
                    Unavailable::InsideWorkArea => VaultUnavailableTag::InsideWorkArea,
                    Unavailable::ContainsWorkspace => VaultUnavailableTag::ContainsWorkspace,
                    Unavailable::ContainsWorkArea => VaultUnavailableTag::ContainsWorkArea,
                    Unavailable::WorkAreaUnusable => VaultUnavailableTag::WorkAreaUnusable,
                    Unavailable::RootUnreadable => VaultUnavailableTag::RootUnreadable,
                    Unavailable::IgnoreRulesUnavailable => {
                        VaultUnavailableTag::IgnoreRulesUnavailable
                    }
                    Unavailable::CheckFailed => VaultUnavailableTag::CheckFailed,
                    Unavailable::CheckTimedOut => VaultUnavailableTag::CheckTimedOut,
                });
            }
        }
        dto
    }
}

/// [`omnifrons_domain::adapter::TransportClass`], as it crosses IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TransportClassDto {
    StructuredStreamingCli,
    Pty,
}

impl From<omnifrons_domain::adapter::TransportClass> for TransportClassDto {
    fn from(value: omnifrons_domain::adapter::TransportClass) -> Self {
        match value {
            omnifrons_domain::adapter::TransportClass::StructuredStreamingCli => {
                Self::StructuredStreamingCli
            }
            omnifrons_domain::adapter::TransportClass::Pty => Self::Pty,
        }
    }
}

/// [`omnifrons_domain::adapter::PromptChannel`], as it crosses IPC.
/// `pty-typed` (spike slice 4) is the `pty-cli` adapter's channel: the
/// prompt is typed into the child's controlling terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PromptChannelDto {
    StdinThenClose,
    Argv,
    PtyTyped,
}

impl From<omnifrons_domain::adapter::PromptChannel> for PromptChannelDto {
    fn from(value: omnifrons_domain::adapter::PromptChannel) -> Self {
        match value {
            omnifrons_domain::adapter::PromptChannel::StdinThenClose => Self::StdinThenClose,
            omnifrons_domain::adapter::PromptChannel::Argv => Self::Argv,
            omnifrons_domain::adapter::PromptChannel::PtyTyped => Self::PtyTyped,
        }
    }
}

/// [`omnifrons_domain::scope::ScopeMode`], as it crosses IPC -- the scope
/// badge data `docs/spike-log.md` § Slice 3 keeps as `advisory` for every
/// built-in adapter in this slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScopeModeDto {
    SandboxEnforced,
    HarnessEnforced,
    Advisory,
}

impl From<omnifrons_domain::scope::ScopeMode> for ScopeModeDto {
    fn from(value: omnifrons_domain::scope::ScopeMode) -> Self {
        match value {
            omnifrons_domain::scope::ScopeMode::SandboxEnforced => Self::SandboxEnforced,
            omnifrons_domain::scope::ScopeMode::HarnessEnforced => Self::HarnessEnforced,
            omnifrons_domain::scope::ScopeMode::Advisory => Self::Advisory,
        }
    }
}

/// One built-in adapter's descriptor, as it crosses IPC -- metadata only:
/// deliberately never `argvTemplate` or `declaredEnv`'s resolved values,
/// which are this shell's own launch-time concern, never the renderer's
/// (`docs/spike-log.md` § Slice 3, mirroring the no-argv/no-path
/// discipline `docs/spike-log.md` § IPC contract already established for
/// every other command).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterDescriptorDto {
    pub id: String,
    pub display_name: String,
    pub transport_class: TransportClassDto,
    pub prompt_channel: PromptChannelDto,
    pub scope_mode: ScopeModeDto,
    pub notes: String,
}

impl AdapterDescriptorDto {
    #[must_use]
    pub fn from_descriptor(descriptor: &omnifrons_app::AdapterDescriptor) -> Self {
        Self {
            id: descriptor.id.as_str().to_string(),
            display_name: descriptor.display_name.clone(),
            transport_class: descriptor.transport_class.into(),
            prompt_channel: descriptor.prompt_channel.into(),
            scope_mode: descriptor.scope_mode.into(),
            notes: descriptor.notes.clone(),
        }
    }
}

/// `harness_kept_run`'s answer (RM-4): the latest adapter run this app
/// instance keeps in memory. `kept` frames remain; `evictedFrames` older
/// ones are gone, and they had announced `evictedDrops` frames the
/// supervisor dropped before them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptRunDto {
    pub id: ProcessIdDto,
    pub run_id: String,
    pub adapter_id: String,
    pub prompt: String,
    pub ended: bool,
    pub kept: usize,
    pub evicted_frames: u64,
    pub evicted_drops: u64,
}

/// `harness_attach`'s answer (RM-4): every kept frame, in order, and the
/// evictions as in [`KeptRunDto`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachedRunDto {
    pub frames: Vec<HarnessFrame>,
    pub evicted_frames: u64,
    pub evicted_drops: u64,
}

/// A process identifier crossing IPC: transparently the platform process
/// id, matching [`omnifrons_app::ProcessId`]'s own transparency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessIdDto(pub u32);

impl From<omnifrons_app::ProcessId> for ProcessIdDto {
    fn from(id: omnifrons_app::ProcessId) -> Self {
        Self(id.0)
    }
}

impl From<ProcessIdDto> for omnifrons_app::ProcessId {
    fn from(id: ProcessIdDto) -> Self {
        Self(id.0)
    }
}

/// The closed set of terminal-state tokens, without the `exited` variant's
/// `code` -- see [`ProcessTerminalStateDto`], which pairs this with `code`
/// as an always-present sibling field rather than nesting it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProcessTerminalStateTag {
    Exited,
    Killed,
    /// The literal wire token is `orphan-risk/uncertain` (with the slash),
    /// matching `docs/target-architecture.md` § Required failure states'
    /// own spelling of this outcome verbatim.
    #[serde(rename = "orphan-risk/uncertain")]
    OrphanRiskUncertain,
}

/// A process's terminal state, as it crosses IPC: `state` is always
/// present as one of the three closed tokens, and `code` is always
/// present too -- `null` except when `state` is `exited` and the platform
/// reported an exit code.
///
/// Deliberately flat (not an internally tagged enum with a per-variant
/// field set) so the exact same shape also flattens cleanly into
/// [`HarnessFrame::State`]'s `id`/`seq`/`droppedBefore` fields, and so
/// [`crate::ipc::commands::harness_stop`] can return it directly with no
/// extra wrapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ProcessTerminalStateDto {
    pub state: ProcessTerminalStateTag,
    pub code: Option<i32>,
}

impl From<omnifrons_app::ProcessTerminalState> for ProcessTerminalStateDto {
    fn from(state: omnifrons_app::ProcessTerminalState) -> Self {
        use omnifrons_app::ProcessTerminalState as Domain;
        match state {
            Domain::Exited { code } => Self {
                state: ProcessTerminalStateTag::Exited,
                code,
            },
            Domain::Killed => Self {
                state: ProcessTerminalStateTag::Killed,
                code: None,
            },
            Domain::OrphanRiskUncertain => Self {
                state: ProcessTerminalStateTag::OrphanRiskUncertain,
                code: None,
            },
        }
    }
}

/// A process's observed status, as it crosses IPC: either still running,
/// or terminal with the same flat state/code shape as
/// [`ProcessTerminalStateDto`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum ProcessStatusDto {
    Running,
    Terminal {
        #[serde(flatten)]
        terminal: ProcessTerminalStateDto,
    },
}

impl From<omnifrons_app::ProcessStatus> for ProcessStatusDto {
    fn from(status: omnifrons_app::ProcessStatus) -> Self {
        match status {
            omnifrons_app::ProcessStatus::Running => Self::Running,
            omnifrons_app::ProcessStatus::Terminal(state) => Self::Terminal {
                terminal: state.into(),
            },
        }
    }
}

/// [`omnifrons_domain::adapter::AgentPhase`]'s tag, as it crosses IPC --
/// paired with [`AdapterEventDto::State`]'s own `subtype` as an
/// always-present (`null` unless `finished`) sibling field, mirroring
/// [`ProcessTerminalStateDto`]'s own flat, always-present-`code` shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentPhaseTag {
    Init,
    Finished,
    Exited,
}

/// One named text observation accompanying an
/// [`AdapterEventDto::State`] event, as it crosses IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationDto {
    pub key: String,
    pub value: String,
}

/// The closed set of typed terminal actions a PTY launch's output may
/// produce (spike slice 4): the only two sequence families RCS-001's
/// terminal policy turns into a value, both already sanitized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TerminalActionKindDto {
    Title,
    Notification,
}

/// One entry an `artifact.publish` proposal names, as it crosses IPC: the
/// harness's own claim -- a name and the full digest it asserts -- never
/// a fact Omnifrons verified (spike slice 5, HAP-001-R12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposedEntryDto {
    pub name: String,
    pub sha256: String,
}

/// [`omnifrons_domain::adapter::AdapterEvent`], as it crosses IPC.
/// Adjacently tagged (`kind` + `payload`), matching
/// [`HarnessFrame`]'s own outer `stream`/`body` shape one level down: the
/// literal `kind`/`payload` field names [`HarnessFrame::Event`] flattens
/// this into come from here.
///
/// Four kinds are the shell's own rather than an adapter's:
/// `artifact-publish` is the typed proposal a line agent recognized
/// (spike slice 5); `candidates` is emitted once per adapter launch at run
/// end, before the terminal `state` frame, summarizing the run
/// subdirectory's inventory by state and attribution; and `misplaced`
/// (spike slice 5d) follows it with the wrong-root scan's own counts --
/// HAP-001 D16's post-run scan. Both carry counts only, never a name and
/// never a path (`docs/spike-log.md` § Slice 5, § Slice 5d). `harness-log`
/// names the run's retained harness log once, right after it opens
/// (`crate::harness_log`).
///
/// `Unknown::raw` is rendered as a plain (lossily decoded) string, never
/// base64 or a byte array: every `raw` this slice's own adapters ever
/// produce originates from text that was already valid UTF-8 (a captured
/// line, or `LineAssembler`'s own buffer of concatenated valid-UTF-8
/// frames) -- lossy decoding is a defensive fallback, not the expected
/// path (`docs/spike-log.md` § Slice 3).
///
/// The three `terminal-*` kinds (spike slice 4) are proposed AEC-001 kinds
/// for a PTY launch, emitted only by the shell's PTY forwarder: normalized
/// plain text (newlines kept), a sanitized title/notification shown as
/// text only, and the per-family counts of dropped sequences since the
/// previous `terminal-drops` of the same launch (`docs/spike-log.md` §
/// Slice 4).
///
/// `message` carries the agent's text verbatim and, beside it, `rich`:
/// the tree [`omnifrons_adapters::sanitize_markdown`] made of that text
/// (ADR-0002 remediation RM-1), absent when the core refused it as over a
/// limit, so the renderer shows the text as plain text instead. `text`
/// never changes because `rich` is there: it is the original the
/// renderer offers to show, and every other kind stays plain text.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    content = "payload",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum AdapterEventDto {
    State {
        phase: AgentPhaseTag,
        subtype: Option<String>,
        observations: Vec<ObservationDto>,
    },
    Message {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        rich: Option<RichDocumentDto>,
    },
    ToolCall {
        name: String,
        arguments_text: String,
    },
    Diagnostic {
        text: String,
    },
    Unknown {
        raw: String,
        truncated: bool,
    },
    TerminalText {
        text: String,
    },
    TerminalAction {
        action: TerminalActionKindDto,
        text: String,
    },
    TerminalDrops {
        layout: u64,
        hyperlink: u64,
        clipboard: u64,
        file_transfer: u64,
        string: u64,
        unknown: u64,
        malformed: u64,
    },
    ArtifactPublish {
        entries: Vec<ProposedEntryDto>,
    },
    Candidates {
        run_id: String,
        total: u32,
        candidate: u32,
        outbox_escape: u32,
        outbox_linked: u32,
        attributed: u32,
        unattributed: u32,
        unreadable: u32,
        unmatched_proposals: u32,
    },
    Misplaced {
        scanned: u32,
        findings: u32,
        ignored: u32,
        excluded: u32,
        unreadable: u32,
        truncated: bool,
    },
    /// Emitted once, right after the run's harness log opens (before any
    /// `stdout` or `event` frame of the run): the run id and the fixed
    /// relative name `harness-logs/<run id>.jsonl`, never a path.
    HarnessLog {
        run_id: String,
        name: String,
    },
}

impl AdapterEventDto {
    #[must_use]
    pub fn from_domain(event: omnifrons_domain::adapter::AdapterEvent) -> Self {
        use omnifrons_domain::adapter::{AdapterEvent, AgentPhase};
        match event {
            AdapterEvent::ArtifactPublish(proposal) => Self::ArtifactPublish {
                entries: proposal
                    .entries
                    .into_iter()
                    .map(|entry| ProposedEntryDto {
                        name: entry.name,
                        sha256: entry.sha256.to_hex(),
                    })
                    .collect(),
            },
            AdapterEvent::State {
                phase,
                observations,
            } => {
                let (phase_tag, subtype) = match phase {
                    AgentPhase::Init => (AgentPhaseTag::Init, None),
                    AgentPhase::Finished { subtype } => (AgentPhaseTag::Finished, Some(subtype)),
                    AgentPhase::Exited => (AgentPhaseTag::Exited, None),
                };
                Self::State {
                    phase: phase_tag,
                    subtype,
                    observations: observations
                        .into_iter()
                        .map(|(key, value)| ObservationDto { key, value })
                        .collect(),
                }
            }
            AdapterEvent::Message { text } => Self::Message {
                rich: omnifrons_adapters::sanitize_markdown(&text)
                    .as_ref()
                    .map(RichDocumentDto::from),
                text,
            },
            AdapterEvent::ToolCall(proposal) => Self::ToolCall {
                name: proposal.name,
                arguments_text: proposal.arguments_text,
            },
            AdapterEvent::Diagnostic { text } => Self::Diagnostic { text },
            AdapterEvent::Unknown { raw, truncated } => Self::Unknown {
                raw: String::from_utf8_lossy(&raw).into_owned(),
                truncated,
            },
            AdapterEvent::TerminalText { text } => Self::TerminalText { text },
            AdapterEvent::TerminalAction(action) => {
                use omnifrons_domain::terminal::TerminalAction;
                let (action, text) = match action {
                    TerminalAction::Title(text) => (TerminalActionKindDto::Title, text),
                    TerminalAction::Notification(text) => {
                        (TerminalActionKindDto::Notification, text)
                    }
                };
                Self::TerminalAction { action, text }
            }
            AdapterEvent::TerminalDrops(counts) => Self::TerminalDrops {
                layout: counts.layout,
                hyperlink: counts.hyperlink,
                clipboard: counts.clipboard,
                file_transfer: counts.file_transfer,
                string: counts.string,
                unknown: counts.unknown,
                malformed: counts.malformed,
            },
        }
    }
}

/// One streamed frame delivered over `harness_spawn`'s `onFrame` channel.
///
/// Adjacently tagged: `{"stream": "stdout" | "stderr" | "state" | "event",
/// "body": {...}}`. `stdout`/`stderr` carry decoded text (never emitted
/// for an adapter launch -- see [`Self::event`]) plus `continued`, the
/// capturing side's own statement of whether more of the same logical
/// line follows in the next frame (a forced split at the 8 KiB per-frame
/// cap) -- additive as of spike slice 3, so a consumer that ignores it
/// keeps working (`docs/spike-log.md` § Slice 3); `state` carries the same
/// flat terminal-state shape as [`ProcessTerminalStateDto`], flattened in
/// alongside `id`/`seq`/`droppedBefore` rather than nested; `event`
/// (spike slice 3) carries an [`AdapterEventDto`], flattened the same way
/// -- its own `kind`/`payload` fields land directly on `event`'s body,
/// alongside `id`/`seq`/`droppedBefore`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "stream",
    content = "body",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum HarnessFrame {
    Stdout {
        id: ProcessIdDto,
        seq: u64,
        dropped_before: u64,
        text: String,
        continued: bool,
    },
    Stderr {
        id: ProcessIdDto,
        seq: u64,
        dropped_before: u64,
        text: String,
        continued: bool,
    },
    State {
        id: ProcessIdDto,
        seq: u64,
        dropped_before: u64,
        #[serde(flatten)]
        terminal: ProcessTerminalStateDto,
    },
    Event {
        id: ProcessIdDto,
        seq: u64,
        dropped_before: u64,
        #[serde(flatten)]
        event: AdapterEventDto,
    },
}

impl HarnessFrame {
    /// Build the wire frame for `id` from a captured
    /// [`omnifrons_app::OutputFrame`]. Used for a demo or approved-plain
    /// (non-adapter) launch, whose stdout/stderr are always sent raw,
    /// never parsed.
    #[must_use]
    pub fn from_domain(id: ProcessIdDto, frame: omnifrons_app::OutputFrame) -> Self {
        match frame.payload {
            omnifrons_app::FramePayload::Text {
                stream: omnifrons_app::OutputStream::Stdout,
                text,
                continued,
            } => Self::Stdout {
                id,
                seq: frame.seq,
                dropped_before: frame.dropped_before,
                text,
                continued,
            },
            omnifrons_app::FramePayload::Text {
                stream: omnifrons_app::OutputStream::Stderr,
                text,
                continued,
            } => Self::Stderr {
                id,
                seq: frame.seq,
                dropped_before: frame.dropped_before,
                text,
                continued,
            },
            omnifrons_app::FramePayload::State(state) => Self::State {
                id,
                seq: frame.seq,
                dropped_before: frame.dropped_before,
                terminal: state.into(),
            },
        }
    }

    /// Build an `event` wire frame for `id` from an
    /// [`omnifrons_domain::adapter::AdapterEvent`] an adapter's
    /// `parse_line` (or the shell's own stderr-to-`Diagnostic` mapping)
    /// produced. Used only for an adapter launch.
    #[must_use]
    pub fn event(
        id: ProcessIdDto,
        seq: u64,
        dropped_before: u64,
        event: omnifrons_domain::adapter::AdapterEvent,
    ) -> Self {
        Self::event_dto(id, seq, dropped_before, AdapterEventDto::from_domain(event))
    }

    /// Build an `event` wire frame for `id` from an already-shaped
    /// [`AdapterEventDto`] -- the shell's own `candidates` summary and
    /// the diagnostics it emits at run end (spike slice 5), which have no
    /// domain `AdapterEvent` because no adapter produced them.
    #[must_use]
    pub fn event_dto(
        id: ProcessIdDto,
        seq: u64,
        dropped_before: u64,
        event: AdapterEventDto,
    ) -> Self {
        Self::Event {
            id,
            seq,
            dropped_before,
            event,
        }
    }
}

/// The outbox's state for the active workspace, as it crosses IPC
/// (`outbox_status`, spike slice 5): the three tokens HAP-001's signal
/// mapping assigns to the declaration and the pre-creation check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OutboxStateTag {
    /// The declaration is valid; the outbox exists as a real directory
    /// inside the project, or does not exist yet and the first adapter
    /// launch creates it.
    Valid,
    /// The declared path resolves outside the project root or is a link,
    /// or the policy declaring it could not be loaded (HAP-001-R8).
    OutboxInvalid,
    /// Something that is not a directory sits at the declared path, or
    /// its metadata could not be read (HAP-001-R10).
    OutboxUnavailable,
}

/// Why `outbox_status` reports a non-`valid` state: a fixed token, never
/// the underlying error's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OutboxReasonTag {
    OutsideProject,
    Link,
    NotADirectory,
    Unreadable,
    PolicyUnreadable,
    PolicyCorrupt,
    PolicyInvalid,
}

/// `outbox_status`'s payload. `outbox` is the outbox's canonical
/// filesystem path, present only when the declaration is valid and the
/// directory exists: identity evidence flowing core -> renderer for
/// display (where a run's output lands), the third explicit exception to
/// RCS-001-R14's no-raw-path rule alongside [`EvidenceDto::canonical_path`]
/// and [`WorkspaceDto::display_path`] -- never a reference the renderer
/// sends back, and never shown for a directory that failed validation.
/// `declared` and `policy_path` are project-relative names, not device
/// paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboxStatusDto {
    pub declared: Option<String>,
    pub outbox: Option<String>,
    pub exists: bool,
    pub state: OutboxStateTag,
    pub reason: Option<OutboxReasonTag>,
    pub policy_path: String,
    /// The policy's asset root identity token (spike slice 5b): the
    /// destination HAP-001-R22 shows before the decision, never a path;
    /// `null` when the policy declares none or could not be loaded.
    pub asset_root_id: Option<String>,
}

/// [`omnifrons_domain::outbox::CandidateState`], as it crosses IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CandidateStateTag {
    Candidate,
    OutboxEscape,
    OutboxLinked,
}

impl From<omnifrons_domain::outbox::CandidateState> for CandidateStateTag {
    fn from(state: omnifrons_domain::outbox::CandidateState) -> Self {
        use omnifrons_domain::outbox::CandidateState;
        match state {
            CandidateState::Candidate => Self::Candidate,
            CandidateState::OutboxEscape => Self::OutboxEscape,
            CandidateState::OutboxLinked => Self::OutboxLinked,
        }
    }
}

/// [`omnifrons_domain::outbox::Attribution`], as it crosses IPC:
/// `{"kind": "run", "runId": ...}` or `{"kind": "unattributed"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum AttributionDto {
    Run { run_id: String },
    Unattributed,
}

/// One candidate entry, as `candidates_list` returns it (spike slice 5):
/// its name relative to the outbox (a producer-supplied name, plain text
/// only), the facts taken from its handle -- `null` for a refused entry,
/// where nothing was digested (HAP-001-R20) -- its attribution, and its
/// state. Never a device path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateDto {
    pub name: String,
    pub size: Option<u64>,
    /// The full 64-hex content digest (spike slice 5b): the identity fact
    /// `artifact_approve` names the candidate by, so an approval is made
    /// from the row itself. Identity evidence, not a secret -- the
    /// executable evidence (`EvidenceDto::sha256`) already carries its own
    /// under the same TM-001-R7 display precedent -- and `null` for a
    /// refused entry, where nothing was digested.
    pub sha256: Option<String>,
    pub sha256_short: Option<String>,
    pub detected_type: Option<String>,
    pub class: Option<String>,
    pub attribution: AttributionDto,
    pub state: CandidateStateTag,
}

impl CandidateDto {
    #[must_use]
    pub fn from_candidate(
        entry: &omnifrons_domain::outbox::CandidateEntry,
        state: omnifrons_domain::outbox::CandidateState,
    ) -> Self {
        use omnifrons_domain::outbox::{Attribution, CandidateState};
        let digested = state == CandidateState::Candidate;
        Self {
            name: entry.name.clone(),
            size: digested.then_some(entry.size),
            sha256: digested.then(|| entry.digest.to_hex()),
            sha256_short: digested.then(|| entry.digest.short_hex()),
            detected_type: digested.then(|| entry.detected_type.as_str().to_string()),
            class: digested.then(|| entry.class.as_str().to_string()),
            attribution: match &entry.attribution {
                Attribution::Run(run_id) => AttributionDto::Run {
                    run_id: run_id.as_str().to_string(),
                },
                Attribution::Unattributed => AttributionDto::Unattributed,
            },
            state: state.into(),
        }
    }
}

/// [`omnifrons_domain::publication::ArtifactState`], as it crosses IPC
/// (spike slice 5b): the closed state tokens HAP-001's signal mapping
/// spells, exactly (HAP-001-R26).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ArtifactStateTag {
    Candidate,
    PublishedLocal,
    Registered,
    ProviderSynced,
    RegistrationPending,
    Refused,
    IntegrityMismatch,
    DuplicatePublication,
    OutboxEscape,
    OutboxLinked,
}

impl From<omnifrons_domain::publication::ArtifactState> for ArtifactStateTag {
    fn from(state: omnifrons_domain::publication::ArtifactState) -> Self {
        use omnifrons_domain::publication::ArtifactState;
        match state {
            ArtifactState::Candidate => Self::Candidate,
            ArtifactState::PublishedLocal => Self::PublishedLocal,
            ArtifactState::Registered => Self::Registered,
            ArtifactState::ProviderSynced => Self::ProviderSynced,
            ArtifactState::RegistrationPending => Self::RegistrationPending,
            ArtifactState::Refused => Self::Refused,
            ArtifactState::IntegrityMismatch => Self::IntegrityMismatch,
            ArtifactState::DuplicatePublication => Self::DuplicatePublication,
            ArtifactState::OutboxEscape => Self::OutboxEscape,
            ArtifactState::OutboxLinked => Self::OutboxLinked,
        }
    }
}

/// [`omnifrons_domain::publication::ProviderState`], as it crosses IPC:
/// the record's `provider_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderStateTag {
    Pending,
    Synced,
    Failed,
    Unavailable,
}

impl From<omnifrons_domain::publication::ProviderState> for ProviderStateTag {
    fn from(state: omnifrons_domain::publication::ProviderState) -> Self {
        use omnifrons_domain::publication::ProviderState;
        match state {
            ProviderState::Pending => Self::Pending,
            ProviderState::Synced => Self::Synced,
            ProviderState::Failed => Self::Failed,
            ProviderState::Unavailable => Self::Unavailable,
        }
    }
}

/// This device's own availability observation for a publication
/// (HAP-001-R27, issue #269): `local` when this device verified the bytes
/// (its journal's `published-local`, or a persisted observation after a
/// successful hydrate), `remote-only` when the provider holds them
/// (`synced`) and this device has not verified a copy, `unknown`
/// otherwise. Never inferred from a file's existence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AvailabilityTag {
    Local,
    RemoteOnly,
    Unknown,
}

impl From<omnifrons_domain::publication::Availability> for AvailabilityTag {
    fn from(availability: omnifrons_domain::publication::Availability) -> Self {
        use omnifrons_domain::publication::Availability;
        match availability {
            Availability::Local => Self::Local,
            Availability::RemoteOnly => Self::RemoteOnly,
            Availability::Unknown => Self::Unknown,
        }
    }
}

/// Why a record's provider state is not `synced`, as a closed token set:
/// the adapter's reason token (`docs/heavy-asset-publication.md`
/// HAP-001-R30, R37) read into the tokens the surface can word, so no
/// free provider text crosses IPC. `other` is any token this version does
/// not know.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderReasonTag {
    /// No remote: the local-directory provider never confirms.
    NoRemote,
    /// No provider session: sign in with `proton-drive auth login`.
    UnprovisionedSecret,
    /// A retryable provider failure.
    ProviderUnavailable,
    /// A non-retryable provider refusal.
    ProviderFailed,
    /// The approved provider binary no longer matches its approval (the CLI
    /// was updated in place): nothing ran. Approve the binary again in the
    /// provider settings; the upload can be retried after that.
    ProviderUnapproved,
    /// The provider locator resolves nowhere: no device copy and no remote
    /// object. Terminal.
    LocatorBroken,
    /// A token this version does not know.
    Other,
}

impl ProviderReasonTag {
    /// The tag for an adapter's reason token.
    #[must_use]
    pub fn from_reason(reason: &str) -> Self {
        use omnifrons_app::publication::{
            LOCATOR_BROKEN_REASON, NO_CONFIRMATION_REASON, PROVIDER_FAILED_REASON,
            PROVIDER_UNAPPROVED_REASON, PROVIDER_UNAVAILABLE_REASON, UNPROVISIONED_REASON,
        };
        match reason {
            NO_CONFIRMATION_REASON => Self::NoRemote,
            UNPROVISIONED_REASON => Self::UnprovisionedSecret,
            PROVIDER_UNAVAILABLE_REASON => Self::ProviderUnavailable,
            PROVIDER_FAILED_REASON => Self::ProviderFailed,
            PROVIDER_UNAPPROVED_REASON => Self::ProviderUnapproved,
            LOCATOR_BROKEN_REASON => Self::LocatorBroken,
            _ => Self::Other,
        }
    }
}

/// The act-as identity an approval binds (HAP-001-R22): the device-local
/// user, opaquely -- `omnifrons_domain::executable::DeviceLocalUser` as a
/// wire token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActAsTag {
    DeviceLocalUser,
}

/// The `kind` of an AEC-001 `ref` this shell issues: `artifact` only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReferenceKindTag {
    Artifact,
}

/// AEC-001's `ref` shape for an artifact (HAP-001 § Definitions,
/// "Portable reference"): `{ kind: "artifact", id: <publication identity>,
/// locator: <artifact Catalog identity> }`. Never a device path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortableReferenceDto {
    pub kind: ReferenceKindTag,
    pub id: String,
    pub locator: String,
}

impl PortableReferenceDto {
    #[must_use]
    pub fn from_reference(reference: &omnifrons_domain::publication::PortableReference) -> Self {
        Self {
            kind: ReferenceKindTag::Artifact,
            id: reference.id().to_hex(),
            locator: reference.locator().to_string(),
        }
    }
}

/// `artifact_approve`'s payload (spike slice 5b): the identity-bound facts
/// the approval surface showed (HAP-001-R22), the destination asset root
/// identity, the act-as identity, and the derived ids -- the approval id
/// as 16 lowercase hex characters (a `u64` does not survive a JSON
/// number's 53-bit mantissa), the publication identity as 64. Never a
/// device path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactApprovalDto {
    pub approval_id: String,
    pub publication_id: String,
    /// The run whose run-end inventory listed the candidate; `null` for an
    /// approval made from the whole-outbox inventory (`artifact_approve`
    /// with `runId: null`, spike slice 5c), which lists without a run --
    /// the run subdirectory such an entry sits under, if any, is a location
    /// fact its `name` carries, never provenance (HAP-001-R11).
    pub run_id: Option<String>,
    pub name: String,
    pub display_name: String,
    pub sha256_short: String,
    pub size: u64,
    pub detected_type: String,
    pub class: String,
    pub attribution: AttributionDto,
    pub asset_root_id: String,
    pub act_as: ActAsTag,
    pub approved_at: u64,
    /// The publication this approval's bytes were recovered from
    /// (HAP-001-R18), as a location fact so the surface can show what is
    /// being re-published; `null` for an outbox entry. Never provenance:
    /// the record this approval registers carries `producer:
    /// unattributed` (spike slice 5e).
    pub recovered_from: Option<String>,
    /// Whether the entry's handle is held for the publication that follows
    /// (HAP-001-R17): `false` when HAP-001 D22's cap left no room for it,
    /// in which case the publication re-opens the entry under the
    /// single-handle discipline when its turn comes -- said here rather
    /// than left silent (spike slice 5c).
    pub handle_held: bool,
}

impl ArtifactApprovalDto {
    #[must_use]
    pub fn from_approval(
        approval: &omnifrons_domain::publication::ArtifactApproval,
        handle_held: bool,
    ) -> Self {
        use omnifrons_domain::outbox::Attribution;
        Self {
            approval_id: approval.approval_id.to_hex(),
            publication_id: approval.publication_id.to_hex(),
            run_id: approval
                .run_id
                .as_ref()
                .map(|run_id| run_id.as_str().to_string()),
            name: approval.name.clone(),
            display_name: approval.display_name.as_str().to_string(),
            sha256_short: approval.digest.short_hex(),
            size: approval.size,
            detected_type: approval.detected_type.as_str().to_string(),
            class: approval.class.as_str().to_string(),
            attribution: match &approval.attribution {
                Attribution::Run(run_id) => AttributionDto::Run {
                    run_id: run_id.as_str().to_string(),
                },
                Attribution::Unattributed => AttributionDto::Unattributed,
            },
            asset_root_id: approval.asset_root_id.as_str().to_string(),
            act_as: ActAsTag::DeviceLocalUser,
            approved_at: system_time_to_millis(approval.approved_at),
            recovered_from: approval.recovered_from().map(|id| id.to_hex()),
            handle_held,
        }
    }
}

/// One publication, as `artifact_publish` returns it and
/// `publications_list` lists it (spike slice 5b): the publication
/// identity, its state, the portable reference once `registered`
/// (HAP-001-R24; `null` before), the record's `provider_state` and Catalog
/// identity once a record exists, the sanitized display names, and this
/// device's own availability observation. Never a device path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicationDto {
    pub publication_id: String,
    pub state: ArtifactStateTag,
    pub reference: Option<PortableReferenceDto>,
    pub provider_state: Option<ProviderStateTag>,
    /// Why the provider state is not `synced`; `null` when it is, and
    /// before a record exists.
    pub provider_reason: Option<ProviderReasonTag>,
    pub catalog_id: Option<String>,
    pub names: Vec<String>,
    pub availability: AvailabilityTag,
}

impl PublicationDto {
    /// A registered record, as listed.
    #[must_use]
    pub fn from_record(
        record: &omnifrons_domain::publication::CatalogRecord,
        availability: AvailabilityTag,
    ) -> Self {
        Self {
            publication_id: record.publication_id.to_hex(),
            state: record.state.into(),
            reference: record
                .reference()
                .as_ref()
                .map(PortableReferenceDto::from_reference),
            provider_state: Some(record.provider.state.into()),
            provider_reason: record
                .provider
                .reason
                .as_deref()
                .map(ProviderReasonTag::from_reason),
            catalog_id: Some(record.catalog_id.to_string()),
            names: record
                .names
                .iter()
                .map(|name| name.as_str().to_string())
                .collect(),
            availability,
        }
    }

    /// A publication as the transaction left it: `registered` with its
    /// record's facts, or `registration-pending` with no reference, no
    /// provider state, and no Catalog identity yet. Step 9's outcome
    /// (`published.provider`) is what the provider state and reason say:
    /// the record as written is the pre-upload one.
    #[must_use]
    pub fn from_published(
        published: &omnifrons_app::publication::Published,
        availability: AvailabilityTag,
    ) -> Self {
        use omnifrons_domain::publication::ArtifactState;
        // A registered publication whose confirmation was recorded is
        // `provider-synced`: it keeps its reference and Catalog facts, as
        // the listing reports the same record.
        let registered = matches!(
            published.state,
            ArtifactState::Registered | ArtifactState::ProviderSynced
        );
        let dto = Self {
            publication_id: published.record.publication_id.to_hex(),
            state: published.state.into(),
            reference: published
                .reference
                .as_ref()
                .map(PortableReferenceDto::from_reference),
            provider_state: registered.then(|| published.record.provider.state.into()),
            provider_reason: registered
                .then(|| {
                    published
                        .record
                        .provider
                        .reason
                        .as_deref()
                        .map(ProviderReasonTag::from_reason)
                })
                .flatten(),
            catalog_id: registered.then(|| published.record.catalog_id.to_string()),
            names: published
                .record
                .names
                .iter()
                .map(|name| name.as_str().to_string())
                .collect(),
            availability,
        };
        match (&published.provider, registered) {
            (Some(outcome), true) => dto.with_provider_outcome(outcome),
            _ => dto,
        }
    }

    /// This publication after step 9 ended as `outcome`: the provider
    /// state and reason are the outcome's, and a confirmed upload is
    /// `provider-synced` (the publication states never regress, so no other
    /// outcome changes `state`).
    #[must_use]
    pub fn with_provider_outcome(
        mut self,
        outcome: &omnifrons_app::publication::ProviderOutcome,
    ) -> Self {
        self.provider_state = Some(outcome.provider_state().into());
        self.provider_reason = outcome.reason().map(ProviderReasonTag::from_reason);
        if self.state == ArtifactStateTag::Registered {
            self.state = outcome.artifact_state().into();
        }
        self
    }
}

/// Where this device's heavy-asset provider stands (issue #269): the
/// Proton Drive CLI is `not-configured` until a binary is picked and
/// approved, `configured` while the approval still covers it, and
/// `approval-stale` once the file changed, moved or its approval was
/// revoked (the provider is then refused, never silently replaced).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderStatusTag {
    NotConfigured,
    Configured,
    ApprovalStale,
}

impl From<crate::provider_state::ProviderStatus> for ProviderStatusTag {
    fn from(status: crate::provider_state::ProviderStatus) -> Self {
        use crate::provider_state::ProviderStatus;
        match status {
            ProviderStatus::NotConfigured => Self::NotConfigured,
            ProviderStatus::Configured => Self::Configured,
            ProviderStatus::ApprovalStale => Self::ApprovalStale,
        }
    }
}

/// `provider_status`'s and `provider_approve`'s payload. Never the
/// binary's path: it is device configuration (HAP-001-R5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatusDto {
    pub schema: String,
    pub provider: String,
    pub state: ProviderStatusTag,
}

impl ProviderStatusDto {
    /// The payload for `status`.
    #[must_use]
    pub fn new(status: crate::provider_state::ProviderStatus) -> Self {
        Self {
            schema: "omnifrons.provider/1".to_string(),
            provider: crate::provider_state::PROVIDER_NAME.to_string(),
            state: status.into(),
        }
    }
}

/// `provider_pick_and_probe`'s payload: the candidate to approve and the
/// two facts the surface shows about the picked file, its short digest and
/// size. Never its path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderProbeDto {
    pub candidate_id: CandidateIdDto,
    pub sha256_short: String,
    pub size: u64,
}

/// The proposed AEC-001 kind `artifact.state`, as `artifact_publish`'s
/// `onState` channel carries it on every transition (HAP-001-R35):
/// adjacently tagged like [`AdapterEventDto`], `{ kind: "artifact-state",
/// payload: { publicationId, state, providerState } }`. Never a path; the
/// event observes and controls nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    content = "payload",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ArtifactStateFrame {
    ArtifactState {
        publication_id: String,
        state: ArtifactStateTag,
        provider_state: Option<ProviderStateTag>,
        /// Why the provider state is not `synced`, so an event consumer can
        /// tell `unprovisioned-secret` from an ordinary pending upload.
        provider_reason: Option<ProviderReasonTag>,
    },
}

impl ArtifactStateFrame {
    #[must_use]
    pub fn from_event(event: &omnifrons_app::publication::StateEvent) -> Self {
        Self::ArtifactState {
            publication_id: event.publication_id.to_hex(),
            state: event.state.into(),
            provider_state: event.provider_state.map(Into::into),
            provider_reason: event
                .provider_reason
                .as_deref()
                .map(ProviderReasonTag::from_reason),
        }
    }
}

/// [`omnifrons_domain::guidance::ManagedFileKind`], as it crosses IPC
/// both ways (spike slice 5c): the `kind` of every guidance command,
/// `"guidance"` or `"ignore"` and nothing else. The wire contract stays
/// closed over `Skills` until ADR-0005's sub-slice 1g wires the
/// renderer: the DTO -> domain direction below stays total (every wire
/// token still names a domain kind), but the domain -> DTO direction is
/// fallible ([`TryFrom`]), since [`omnifrons_domain::guidance::ManagedFileKind::Skills`]
/// has no wire token to become.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ManagedFileKindDto {
    Guidance,
    Ignore,
}

impl TryFrom<omnifrons_domain::guidance::ManagedFileKind> for ManagedFileKindDto {
    type Error = ShellError;

    /// `Err` (`invalid-request`) for
    /// [`omnifrons_domain::guidance::ManagedFileKind::Skills`]: that
    /// kind is not exposed over IPC yet (ADR-0005 sub-slice 1g).
    fn try_from(kind: omnifrons_domain::guidance::ManagedFileKind) -> Result<Self, Self::Error> {
        use omnifrons_domain::guidance::ManagedFileKind;
        match kind {
            ManagedFileKind::Guidance => Ok(Self::Guidance),
            ManagedFileKind::Ignore => Ok(Self::Ignore),
            ManagedFileKind::Skills => Err(ShellError::new(
                ShellErrorCode::InvalidRequest,
                "the skills kind is not exposed over IPC yet",
            )),
        }
    }
}

impl From<ManagedFileKindDto> for omnifrons_domain::guidance::ManagedFileKind {
    fn from(kind: ManagedFileKindDto) -> Self {
        match kind {
            ManagedFileKindDto::Guidance => Self::Guidance,
            ManagedFileKindDto::Ignore => Self::Ignore,
        }
    }
}

/// [`omnifrons_domain::guidance::ManagedStatus`], as it crosses IPC: the
/// token only (an outdated block's own version stays inside the shell).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ManagedStatusTag {
    Absent,
    Current,
    Outdated,
    Modified,
    Malformed,
}

impl From<&omnifrons_domain::guidance::ManagedStatus> for ManagedStatusTag {
    fn from(status: &omnifrons_domain::guidance::ManagedStatus) -> Self {
        use omnifrons_domain::guidance::ManagedStatus;
        match status {
            ManagedStatus::Absent => Self::Absent,
            ManagedStatus::Current => Self::Current,
            ManagedStatus::Outdated { .. } => Self::Outdated,
            ManagedStatus::Modified => Self::Modified,
            ManagedStatus::Malformed => Self::Malformed,
        }
    }
}

/// [`omnifrons_app::guidance::WriteRefusal`], as it crosses IPC: why
/// `guidance_preview` and `guidance_apply` would refuse the file whatever
/// it holds. The token is the refusal's own shell error code without its
/// `guidance-` prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GuidanceWriteRefusalTag {
    OutboxIsProjectRoot,
}

impl From<omnifrons_app::guidance::WriteRefusal> for GuidanceWriteRefusalTag {
    fn from(refusal: omnifrons_app::guidance::WriteRefusal) -> Self {
        use omnifrons_app::guidance::WriteRefusal;
        match refusal {
            WriteRefusal::OutboxIsProjectRoot => Self::OutboxIsProjectRoot,
        }
    }
}

/// What a guidance command did or would do (spike slice 5c): the apply
/// plan's `insert`, `replace`, and `no-op`, plus the `remove` and
/// `restore` outcomes of the commands of those names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GuidanceActionTag {
    Insert,
    Replace,
    NoOp,
    Remove,
    Restore,
}

impl From<omnifrons_domain::guidance::ApplyAction> for GuidanceActionTag {
    fn from(action: omnifrons_domain::guidance::ApplyAction) -> Self {
        use omnifrons_domain::guidance::ApplyAction;
        match action {
            ApplyAction::Insert => Self::Insert,
            ApplyAction::Replace => Self::Replace,
            ApplyAction::NoOp => Self::NoOp,
        }
    }
}

/// `guidance_status`'s payload (spike slice 5c): the managed file's name
/// at the workspace root, whether it exists, the block's state, the
/// template version the product would write, the file's full digest
/// (what an apply or a removal binds to) beside its short form, the
/// snapshot counts, and why nothing can be written there, when nothing
/// can. Never a device path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuidanceStatusDto {
    pub kind: ManagedFileKindDto,
    pub file: String,
    pub exists: bool,
    pub managed: ManagedStatusTag,
    pub template_version: String,
    pub file_sha256: Option<String>,
    pub file_sha256_short: Option<String>,
    pub snapshots: u32,
    pub pinned: u32,
    /// Why preview and apply would refuse this file whatever it holds, or
    /// `null` when they may write it. Under a refusal an intact block
    /// still reads as `outdated`: it is one an earlier version wrote, not
    /// one an apply would update.
    pub write_refusal: Option<GuidanceWriteRefusalTag>,
}

impl GuidanceStatusDto {
    /// # Errors
    ///
    /// Propagates [`ManagedFileKindDto`]'s `TryFrom` refusal when `kind`
    /// is [`omnifrons_domain::guidance::ManagedFileKind::Skills`].
    pub fn from_status(
        kind: omnifrons_domain::guidance::ManagedFileKind,
        status: &omnifrons_app::guidance::GuidanceStatus,
    ) -> Result<Self, ShellError> {
        Ok(Self {
            kind: kind.try_into()?,
            file: status.file.clone(),
            exists: status.exists,
            managed: ManagedStatusTag::from(&status.managed),
            template_version: omnifrons_domain::guidance::GUIDANCE_TEMPLATE_VERSION.to_string(),
            file_sha256: status.file_sha256.map(|digest| digest.to_hex()),
            file_sha256_short: status.file_sha256.map(|digest| digest.short_hex()),
            snapshots: u32::try_from(status.snapshots).unwrap_or(u32::MAX),
            pinned: u32::try_from(status.pinned).unwrap_or(u32::MAX),
            write_refusal: status.write_refusal.map(GuidanceWriteRefusalTag::from),
        })
    }
}

/// `guidance_preview`'s payload (spike slice 5c): the proposal the user
/// disposes of (HAP-001 D18) -- the block as it would be written, the
/// action, the file digest an apply must bind to, and the short digest of
/// the whole file afterwards. Never a device path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuidancePreviewDto {
    pub kind: ManagedFileKindDto,
    pub file: String,
    pub action: GuidanceActionTag,
    pub proposed: String,
    pub file_sha256: Option<String>,
    pub file_sha256_short: Option<String>,
    pub result_sha256_short: String,
}

impl GuidancePreviewDto {
    /// # Errors
    ///
    /// Propagates [`ManagedFileKindDto`]'s `TryFrom` refusal when `kind`
    /// is [`omnifrons_domain::guidance::ManagedFileKind::Skills`].
    pub fn from_preview(
        kind: omnifrons_domain::guidance::ManagedFileKind,
        preview: &omnifrons_app::guidance::GuidancePreview,
    ) -> Result<Self, ShellError> {
        Ok(Self {
            kind: kind.try_into()?,
            file: preview.file.clone(),
            action: preview.action.into(),
            proposed: preview.proposed_block.clone(),
            file_sha256: preview.file_sha256.map(|digest| digest.to_hex()),
            file_sha256_short: preview.file_sha256.map(|digest| digest.short_hex()),
            result_sha256_short: preview.result_sha256.short_hex(),
        })
    }
}

/// The payload of `guidance_apply`, `guidance_remove`, and
/// `guidance_restore` (spike slice 5c): what was done, the snapshot taken
/// before the write (`null` for a no-op), and the short digest of the
/// whole file afterwards (`null` when the file was removed). Never a
/// device path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuidanceAppliedDto {
    pub kind: ManagedFileKindDto,
    pub file: String,
    pub action: GuidanceActionTag,
    pub snapshot_id: Option<String>,
    pub result_sha256_short: Option<String>,
}

/// One snapshot, as `guidance_snapshots` lists it (spike slice 5c): its
/// 16-hex id, the kind and file it recorded, whether the file existed,
/// the short digest and size of the bytes recorded, the instant as ms
/// since the epoch, and whether it is pinned. Never a device path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotDto {
    pub id: String,
    pub kind: ManagedFileKindDto,
    pub file: String,
    pub existed: bool,
    pub sha256_short: String,
    pub size: u64,
    pub taken_at: u64,
    pub pinned: bool,
}

impl SnapshotDto {
    /// # Errors
    ///
    /// Propagates [`ManagedFileKindDto`]'s `TryFrom` refusal when
    /// `manifest.kind` is
    /// [`omnifrons_domain::guidance::ManagedFileKind::Skills`].
    pub fn from_manifest(
        manifest: &omnifrons_app::snapshot_store::SnapshotManifest,
    ) -> Result<Self, ShellError> {
        Ok(Self {
            id: manifest.id.to_hex(),
            kind: manifest.kind.try_into()?,
            file: manifest.file.clone(),
            existed: manifest.existed,
            sha256_short: manifest.sha256.short_hex(),
            size: manifest.size,
            taken_at: system_time_to_millis(manifest.taken_at),
            pinned: manifest.pinned,
        })
    }
}

/// [`omnifrons_domain::wrong_root::OutputDiscipline`], as it crosses IPC
/// (spike slice 5d, HAP-001-R33).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OutputDisciplineTag {
    Enforced,
    Advisory,
}

impl From<omnifrons_domain::wrong_root::OutputDiscipline> for OutputDisciplineTag {
    fn from(discipline: omnifrons_domain::wrong_root::OutputDiscipline) -> Self {
        use omnifrons_domain::wrong_root::OutputDiscipline;
        match discipline {
            OutputDiscipline::Enforced => Self::Enforced,
            OutputDiscipline::Advisory => Self::Advisory,
        }
    }
}

/// `wrongroot_status`'s payload (spike slice 5d): the output-discipline
/// label the active scope reports, the scope mode it was derived from,
/// every disclosure HAP-001-R33 and R34 fix -- carried as text so the
/// renderer states them verbatim rather than composing its own -- and
/// whether a scan has run in this session, with how many findings it left
/// standing. Never a path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WrongRootStatusDto {
    pub output_discipline: OutputDisciplineTag,
    pub scope_mode: ScopeModeDto,
    pub disclosures: Vec<String>,
    pub scanned: bool,
    pub findings: u32,
}

impl WrongRootStatusDto {
    /// The status for `discipline` under `mode`, with the disclosures the
    /// domain fixes.
    #[must_use]
    pub fn of(
        discipline: omnifrons_domain::wrong_root::OutputDiscipline,
        mode: omnifrons_domain::scope::ScopeMode,
        scanned: bool,
        findings: u32,
    ) -> Self {
        Self {
            output_discipline: discipline.into(),
            scope_mode: mode.into(),
            disclosures: discipline
                .disclosures()
                .into_iter()
                .map(str::to_string)
                .collect(),
            scanned,
            findings,
        }
    }
}

/// One `misplaced` file, as `misplaced_list` returns it (spike slice 5d):
/// the project-relative name it was found at -- producer-supplied text a
/// consumer renders as plain text only -- the facts taken from its own
/// handle, why it is misplaced, and the three remedies HAP-001-R32 offers.
/// Never a device path (RCS-001-R14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MisplacedDto {
    pub name: String,
    pub size: u64,
    /// The full 64-hex content digest: the identity fact
    /// `misplaced_remedy` names the finding by, exactly as
    /// `artifact_approve` names a candidate.
    pub sha256: String,
    pub sha256_short: String,
    pub detected_type: String,
    pub class: String,
    pub reason: String,
    pub remedies: Vec<String>,
}

impl MisplacedDto {
    /// The row for `finding`.
    #[must_use]
    pub fn from_finding(finding: &omnifrons_domain::wrong_root::MisplacedFinding) -> Self {
        Self {
            name: finding.name().to_string(),
            size: finding.size,
            sha256: finding.digest.to_hex(),
            sha256_short: finding.digest.short_hex(),
            detected_type: finding.detected_type.as_str().to_string(),
            class: finding.class.as_str().to_string(),
            reason: finding.reason.as_str().to_string(),
            remedies: omnifrons_domain::wrong_root::Remedy::ALL
                .iter()
                .map(|remedy| remedy.as_str().to_string())
                .collect(),
        }
    }
}

/// `wrongroot_scan`'s payload (spike slice 5d): what the walk saw. Counts
/// only; the findings themselves come from `misplaced_list`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MisplacedScanDto {
    pub scanned: u32,
    pub findings: u32,
    pub ignored: u32,
    pub excluded: u32,
    pub unreadable: u32,
    pub truncated: bool,
}

/// [`omnifrons_domain::wrong_root::Remedy`], as it crosses IPC: the
/// closed set of three, and nothing else (HAP-001-R32).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RemedyTag {
    Quarantine,
    Publish,
    Ignore,
}

impl From<RemedyTag> for omnifrons_domain::wrong_root::Remedy {
    fn from(tag: RemedyTag) -> Self {
        match tag {
            RemedyTag::Quarantine => Self::Quarantine,
            RemedyTag::Publish => Self::Publish,
            RemedyTag::Ignore => Self::Ignore,
        }
    }
}

/// What a remedy actually did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RemedyOutcomeTag {
    /// The file was moved into the quarantine directory.
    Quarantined,
    /// The file's bytes were copied into the outbox as a new unattributed
    /// entry; nothing is published until that entry is approved.
    CopiedToOutbox,
    /// The decision was recorded against the file's name and digest.
    Ignored,
}

/// `misplaced_remedy`'s payload (spike slice 5d): which remedy ran, what
/// it did, and -- for the two that produce something -- the logical name
/// of what it produced and that thing's digest. `name` is a quarantined
/// file's sanitized name or the new outbox entry's name, one component
/// either way; never a path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MisplacedRemedyDto {
    pub remedy: RemedyTag,
    pub outcome: RemedyOutcomeTag,
    pub name: Option<String>,
    pub sha256: Option<String>,
    /// Quarantine only: whether the original was kept because this
    /// platform could not prove the name still held it or could not
    /// remove it (HAP-001-R19's residual, stated rather than silent).
    pub original_kept: Option<bool>,
    /// A fixed token qualifying the outcome (why the original was kept,
    /// or which move ran); never free text and never a path.
    pub detail: Option<String>,
}

/// One recovery entry (spike slice 5e, HAP-001-R18): the bytes a
/// publication held when its outbox path stopped naming them, kept in the
/// product work area so that what was digested and approved survives.
/// Never a path -- the work area is device configuration (HAP-001-R5).
///
/// **These entries are the device's, not the active project's** (slice 5e
/// review, R1-005). The work area and the journal that accounts for them
/// are one per device, and the `outbox-escape` step that writes one
/// carries no project, so `recovery_list` lists every entry this device
/// holds whatever workspace is active -- including entries an escape wrote
/// while another project was open, and entries whose project is gone.
/// `recovery_approve` then registers the bytes into the project that is
/// active **now**, under that project's identity and its asset root; the
/// entry is not moved between projects, it is published afresh from the
/// one the user is in. Scoping this listing would take a project identity
/// on the escape step, which is a change to a persisted shape, and it
/// would hide exactly the entries HAP-001-R18 exists for -- the ones whose
/// publication "may no longer exist anywhere". So it is stated, on this
/// DTO, on both commands and on the surface, rather than implied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryEntryDto {
    /// The digest the entry is filed under. A locator, not a verified
    /// fact: `usable` says whether the bytes at that name currently hash
    /// to it, and `recovery_approve` re-verifies from its own handle
    /// whatever this said.
    pub sha256: String,
    /// The size read from the entry's own handle, and `null` whenever no
    /// size was taken from one. That is **not** only "it did not open as
    /// a regular file": an entry that opened perfectly well but carries a
    /// link count above one is reported `size: null` too, because the
    /// probe refuses it before it digests anything (HAP-001-R20 applied
    /// to a recovery entry). `null` therefore means "this entry yielded
    /// no facts", and [`Self::usable`] is the flag that says so.
    pub size: Option<u64>,
    /// The publication whose `outbox-escape` wrote it, from this device's
    /// journal -- never inferred from the file name.
    pub recovered_from: String,
    /// When that step was journaled, in milliseconds since the epoch.
    pub recovered_at: u64,
    /// **The name the re-publication would register and write this under**
    /// (slice 5e review, R1-004): the escaped publication's own display
    /// name when this device's journal still carries its approval, and the
    /// entry's digest otherwise -- derived exactly as `recovery_approve`
    /// derives it, so the surface shows the decision's own fact and not an
    /// approximation of it. Sanitized to one component; never a path.
    pub display_name: String,
    /// **The class that decides whether the approval is allowed at all**
    /// (R1-004): the project policy's verdict on [`Self::display_name`]
    /// beside the detected type and size read from this entry's own
    /// handle. `recovery_approve` refuses anything but `generated-heavy`,
    /// so a user who cannot see this cannot see why an entry will be
    /// refused -- and an executable-looking recovered name is exactly the
    /// case that flips it (HAP-001-R4 is name-and-type, never content
    /// shape).
    ///
    /// `null` when no classification was made, which is the same fact
    /// [`Self::size`] reports as `null`: the probe yielded nothing to
    /// classify. A token is never invented for an entry that was not
    /// classified.
    pub class: Option<String>,
    /// Whether the entry opened as a regular file with a link count of
    /// one whose bytes hash to the name it is filed under. `false` is
    /// listed rather than hidden: an entry that stopped being what it was
    /// filed as is exactly what a user needs told.
    pub usable: bool,
}

/// Which repair rule would drop a Catalog line (spike slice 5e). The two
/// rules that delete no registration; the others are refused, never
/// applied (HAP-001-R39).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RepairRuleTag {
    /// The later of two `record` lines carrying one `catalogId`.
    DuplicateRecord,
    /// An `alias` no earlier `record` line carries.
    DanglingAlias,
}

impl From<omnifrons_app::catalog_repair::RepairRule> for RepairRuleTag {
    fn from(rule: omnifrons_app::catalog_repair::RepairRule) -> Self {
        use omnifrons_app::catalog_repair::RepairRule;
        match rule {
            RepairRule::DuplicateRecord => Self::DuplicateRecord,
            RepairRule::DanglingAlias => Self::DanglingAlias,
        }
    }
}

/// Why a Catalog line refuses the whole repair (spike slice 5e).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RepairRefusalTag {
    /// A `record` whose `catalogId` is not `<assetRootId>/<publicationId>`:
    /// the only line registering that artifact, so dropping it would
    /// delete one (HAP-001-R39).
    CatalogIdMismatch,
    /// A `record` carrying a `publicationId` an earlier `record` already
    /// carries, under a **different** `assetRootId`: two `catalogId`s,
    /// so two registered artifacts, and dropping the later one would
    /// delete the second asset root's registration (HAP-001-R39).
    DuplicateAcrossAssetRoots,
    /// A line this version cannot decode. Never dropped: the Catalog is
    /// untrusted synchronized content (HAP-001-R40).
    Unparsable,
}

impl From<omnifrons_app::catalog_repair::RepairRefusal> for RepairRefusalTag {
    fn from(refusal: omnifrons_app::catalog_repair::RepairRefusal) -> Self {
        use omnifrons_app::catalog_repair::RepairRefusal;
        match refusal {
            RepairRefusal::CatalogIdMismatch => Self::CatalogIdMismatch,
            RepairRefusal::DuplicateAcrossAssetRoots => Self::DuplicateAcrossAssetRoots,
            RepairRefusal::Unparsable => Self::Unparsable,
        }
    }
}

/// One line `catalog_repair` would drop, named by its one-based number --
/// never by its content, which is untrusted synchronized text
/// (HAP-001-R40, RCS-001-R14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogRepairDropDto {
    pub line: u32,
    pub rule: RepairRuleTag,
    /// The publication identity the line names, when this version can
    /// parse it; `null` for an alias whose identity is not 64 hex
    /// characters -- which is exactly why no record carries it.
    pub publication_id: Option<String>,
}

/// One line that refuses the repair, named the same way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogRepairRefusalDto {
    pub line: u32,
    pub reason: RepairRefusalTag,
}

/// `catalog_repair_preview`'s answer (spike slice 5e): what a repair
/// would do, and the digest `catalog_repair` has to be given back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogRepairPreviewDto {
    /// The digest of the catalog these lines were read from.
    pub sha256: String,
    /// Whether an apply would run: nothing refuses it, and there is
    /// something to drop.
    pub repairable: bool,
    pub drops: Vec<CatalogRepairDropDto>,
    pub refusals: Vec<CatalogRepairRefusalDto>,
    /// How many registrations the repaired catalog would carry.
    pub kept_records: u32,
}

/// `catalog_repair`'s answer (spike slice 5e). Never a path: the
/// pre-repair copy lives in the product work area, which is device
/// configuration and never crosses IPC (HAP-001-R5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogRepairedDto {
    /// The digest of the bytes that were repaired -- the binding the
    /// request carried, and the content of the copy kept in the work area.
    pub original_sha256: String,
    /// The digest of the catalog as it now stands.
    pub sha256: String,
    pub dropped_lines: u32,
    pub kept_records: u32,
}

/// The closed set of error codes a failed IPC command reports. Fixed and
/// exhaustive: every value the renderer can compare against structurally.
///
/// A command whose blocking task panics answers with one of its own codes,
/// named in its `# Errors` doc, instead of leaving the call unsettled. A
/// code's promise that nothing was changed does not cover that case: the
/// task may have stopped partway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ShellErrorCode {
    UnknownProcess,
    SpawnFailed,
    AlreadySubscribed,
    InvalidRequest,
    TooManyProcesses,
    /// `executable_approve` was called for a candidate id this shell has
    /// no record of (never probed, or evicted from the bounded probed-
    /// candidate table), or `executable_pick_and_probe`'s file dialog
    /// returned nothing (canceled, or its path could not be resolved).
    NoCandidate,
    /// The re-probed target is not a regular, executable file.
    NotExecutable,
    /// The re-probed target could not be read at all.
    ProbeFailed,
    /// The re-probed target exceeds the probe's size cap.
    TooLarge,
    /// No approval is on record for the given id.
    Unapproved,
    /// The executable's content no longer matches what was approved. See
    /// [`ShellErrorDetail`] for the recorded/observed digests.
    ChangedSinceApproval,
    /// The approved path now resolves to a different canonical path.
    ShadowedPath,
    /// The approval on record for this id was revoked.
    Revoked,
    /// The approval store itself could not be read or written.
    ApprovalStoreUnavailable,
    /// `harness_spawn`'s `kind: "adapter"` named an `adapterId` outside
    /// the closed, built-in adapter set (spike slice 3).
    UnknownAdapter,
    /// An adapter launch's prompt exceeds the size cap,
    /// [`AgentPrompt::MAX_BYTES`](omnifrons_domain::adapter::AgentPrompt::MAX_BYTES).
    PromptTooLarge,
    /// An adapter launch was requested with no active workspace picked
    /// (`workspace_pick`), or an adapter's own `build_launch` reported the
    /// cwd it was given resolves outside the workspace.
    WorkspaceUnavailable,
    /// An adapter's own declared (or otherwise requested) environment
    /// variable name looks secret-shaped and was refused.
    SecretShapedEnv,
    /// `workspace_pick`'s folder dialog was canceled (no folder was
    /// selected).
    NoWorkspace,
    /// `harness_spawn`'s `kind: "adapter"` named the `pty-cli` adapter on
    /// a platform where this slice implements no pseudo-terminal launch
    /// (Windows; spike slice 4). Nothing was spawned.
    PtyUnsupported,
    /// A `pty-cli` launch's prompt contains control characters the
    /// terminal's line discipline would interpret rather than type (a C0
    /// control other than newline and tab, or DEL); refused at
    /// plan-building time, nothing was spawned (spike slice 4).
    PromptNotTypeable,
    /// The project's outbox declaration is invalid -- the classification
    /// policy could not be loaded, or the declared path resolves outside
    /// the project or is a link -- so ingestion is blocked
    /// (`candidates_list`; HAP-001-R8, spike slice 5).
    OutboxInvalid,
    /// An adapter launch could not prepare its run subdirectory: the
    /// outbox failed its pre-creation check, something already sits at the
    /// subdirectory's path, or handle verification failed; nothing was
    /// spawned (HAP-001-R10, D14; spike slice 5).
    OutboxUnavailable,
    /// The published copy's digest did not verify, or the held handle's
    /// bytes changed since they were digested; the copy is discarded and
    /// the entry preserved (HAP-001-R21; spike slice 5b).
    IntegrityMismatch,
    /// The publication identity is already registered; the existing record
    /// is acknowledged in [`ShellErrorDetail::DuplicatePublication`] and
    /// nothing new was published (HAP-001-R23; spike slice 5b).
    DuplicatePublication,
    /// The product work area resolves inside a registered workspace root,
    /// or its journal cannot be used; the operation is refused
    /// (HAP-001-R7; spike slice 5b).
    WorkAreaInvalid,
    /// The project declares no asset root, or its device asset path
    /// resolves inside a registered workspace root or cannot be written;
    /// nothing is copied (HAP-001-R6, R14; spike slice 5b).
    DestinationInvalid,
    /// At publish time the entry's path no longer names the held handle's
    /// file, or the handle is not a regular file; nothing is published and
    /// the held bytes are kept as a recovery entry (HAP-001-R18; spike
    /// slice 5b).
    OutboxEscape,
    /// The held handle's link count is greater than one at publish time
    /// (HAP-001-R20; spike slice 5b).
    OutboxLinked,
    /// The candidate cannot be approved in its state or class, its digest
    /// does not match the request, or the re-opened entry's identity facts
    /// changed since approval (HAP-001-R22; spike slice 5b).
    Refused,
    /// The project's Catalog could not be read or written (spike slice
    /// 5b).
    CatalogUnavailable,
    /// `artifact_approve` or `artifact_publish` was called while a
    /// supervised process is running: the publication surface is frozen
    /// until every run has reached its terminal state -- a spike default
    /// mirroring the renderer's own guard so direct IPC cannot bypass it
    /// (spike slice 5b, renderer risk review R1-001). The same-device
    /// switch answers it too: a switch step refused while a launch, a
    /// workspace pick or another step holds the shell's launch slot, or
    /// while another run is still live; and `harness_spawn` and
    /// `workspace_pick` refused while a switch step holds the slot
    /// (`crate::ipc::switch`).
    RunActive,
    /// A guidance command named a file outside RCS-001's file-name rule
    /// (a path, a reserved device name, not Markdown), or the managed file
    /// is not a regular file, exceeds the size bound, is not valid UTF-8,
    /// could not be read or written, or did not read back as written
    /// (spike slice 5c, HAP-001 D18).
    GuidanceFileInvalid,
    /// The managed file's digest (or its absence) differs from the
    /// `fileSha256` the request bound to: the surface is stale, nothing
    /// was written (spike slice 5c).
    GuidanceFileChanged,
    /// The managed block was edited inside its sentinels; Omnifrons
    /// neither replaces nor removes it -- the user resolves by hand or
    /// restores a snapshot (spike slice 5c).
    GuidanceBlockModified,
    /// The managed block's sentinels are not one intact pair (spike slice
    /// 5c).
    GuidanceBlockMalformed,
    /// `guidance_remove` found no managed block, or `guidance_restore` or
    /// `guidance_pin` named a snapshot this project does not hold (spike
    /// slice 5c).
    GuidanceUnmanaged,
    /// `guidance_preview` or `guidance_apply` named the guidance file or
    /// the ignore file while the project's outbox is declared as the
    /// project root (`.`): it holds every path, so the only rule that keeps
    /// all of it out of Git would ignore every file the project ever adds,
    /// and the note would tell an agent to treat the whole project as
    /// write-only. There is no block to show or write. `guidance_status`
    /// still answers for both files.
    GuidanceOutboxIsProjectRoot,
    /// The snapshot store under the work area could not be read, is
    /// corrupt, or could not be written (spike slice 5c).
    SnapshotUnavailable,
    /// `misplaced_remedy` named a finding this shell's last scan did not
    /// report, or reported at a different digest: the surface is stale and
    /// nothing was moved, copied, or recorded (spike slice 5d,
    /// HAP-001-R32).
    MisplacedUnknown,
    /// The quarantine directory resolves inside a registered workspace
    /// root, could not be created owner-only, or could not be written; the
    /// file stays exactly where it was found (spike slice 5d,
    /// RCS-001-R10).
    QuarantineUnavailable,
    /// A scan could not walk its root at all: the wrong-root scan's own
    /// active workspace root (spike slice 5d), or
    /// `definition_status`/`definition_verify`'s
    /// [`omnifrons_app::definition::DefinitionError::Tree`] (ADR-0005
    /// sub-slice 1h). The latter carries
    /// [`ShellErrorDetail::DefinitionReason`].
    ScanFailed,
    /// The project's Catalog is corrupt: it has lines this version cannot
    /// read, and `catalog_repair_preview` says which. Distinct from
    /// [`ShellErrorCode::CatalogUnavailable`], which is a catalog that
    /// could not be read or written at all and has no repair to offer
    /// (spike slice 5e).
    CatalogCorrupt,
    /// `catalog_repair`'s `sha256` is not the catalog's own digest any
    /// more: the preview is stale and nothing was rewritten (spike slice
    /// 5e, the `ProjectTextFile` binding).
    CatalogChanged,
    /// The catalog carries a line this repair may not drop -- a `record`
    /// whose `catalogId` disagrees with its identity, which is the only
    /// line registering that artifact (HAP-001-R39), or a line this
    /// version cannot decode (HAP-001-R40). Nothing was rewritten and the
    /// case needs an owner decision (spike slice 5e).
    RepairRefused,
    /// `recovery_approve` named a digest no recovery entry of this
    /// device's journal carries, or whose entry is no longer a usable
    /// regular file (HAP-001-R18; spike slice 5e).
    RecoveryUnknown,
    /// `definition_status` or `definition_verify`'s own composed scan
    /// result is internally inconsistent: the discovered roots could not
    /// be related
    /// ([`omnifrons_app::definition::DefinitionError::Nesting`]), a
    /// directory's identity files repeated a kind
    /// ([`omnifrons_app::definition::DefinitionError::DuplicateIdentityKind`]),
    /// or the snapshot repeated a path
    /// ([`omnifrons_app::definition::DefinitionError::DuplicateSnapshotPath`]).
    /// Reachable only if the filesystem port itself is malformed, never
    /// from an ordinary workspace (ADR-0005 sub-slice 1h). Carries
    /// [`ShellErrorDetail::DefinitionReason`].
    DefinitionInvalid,
    /// `definition_apply` named a plan id that the definition no longer
    /// produces: a file changed since the preview, an input changed during
    /// the run, or the id was never a plan for this root. Nothing further
    /// is written; the caller previews again (ADR-0005 decision 3).
    /// Carries [`ShellErrorDetail::DefinitionReason`].
    PlanStale,
    /// `harness_spawn`'s launch task panicked (or was cancelled) before it
    /// answered; the message names the last step it reached. A process
    /// forked before the panic (the `spawn`, `subscribe` and `forwarder`
    /// steps) is stopped through the supervisor, and the stop's result is
    /// logged with its id, at error level when the stop fails (#185).
    /// `harness_stop` and `harness_observe` answer it too when their
    /// supervisor task panics, and `harness_kept_run` and `harness_attach`
    /// when theirs does; their message names the call, not a step.
    LaunchPanicked,
    /// `harness_spawn`'s launch did not finish within its budget; the
    /// message names the budget and the last step it reached. A process
    /// forked by then, or by the launch finishing later, is stopped through
    /// the supervisor and the result logged with its id (#185).
    LaunchTimedOut,
    /// `harness_send_input` named a run that is known but not live in a
    /// pseudo-terminal: it has reached its terminal state, it was launched
    /// with pipes rather than a terminal, its terminal is already closed,
    /// or this platform has no pseudo-terminal path. Nothing was written
    /// (#187).
    InputUnavailable,
    /// `harness_send_input`'s line is empty, holds a line break, or holds a
    /// byte the terminal's line discipline would interpret rather than
    /// type -- the rule [`ShellErrorCode::PromptNotTypeable`] applies to a
    /// typed prompt. Refused before the supervisor is reached; nothing was
    /// written (#187).
    InputNotTypeable,
    /// `harness_send_input`'s line exceeds 1,023 UTF-8 bytes, the most that
    /// fits with its Enter in the smallest supported canonical input queue
    /// (macOS, 1,024 bytes). Refused before the supervisor is reached;
    /// nothing was written (#187).
    InputTooLarge,
    /// `harness_send_input`'s write to the run's terminal failed, made no
    /// progress, or did not finish within the supervisor's bounded wait;
    /// part of the input may have reached the terminal (#187).
    InputWriteFailed,
    /// `harness_attach` named a run id that is not the kept run's: no
    /// adapter run was kept under it, or a newer launch replaced it (RM-4).
    /// Nothing was attached.
    RunNotKept,
    /// A launch was refused because the application is deciding or
    /// carrying out a close (S18): its launch gate is shut until the user
    /// goes back. Nothing was started.
    AppClosing,
    /// `switch_prepare` found no live run to stop and no finished run of
    /// this app instance to switch from (checkpoint-and-restart
    /// switching). Nothing was stopped or saved.
    NoRunToSwitch,
    /// `switch_restart` or `switch_cancel` named a checkpoint id the store
    /// does not hold: never issued, or pruned. Nothing was spawned.
    CheckpointUnknown,
    /// The switch checkpoint store could not be read or written. Nothing
    /// was spawned.
    CheckpointStoreUnavailable,
    /// The stored checkpoint's body no longer digests to its sealed value:
    /// integrity is unproven, so no run may start from it
    /// (target-architecture.md § Model and harness switching). Nothing was
    /// spawned.
    CheckpointUnverified,
    /// The stored text is not a sealed checkpoint this version reads, or
    /// the facts gathered did not form a checkpoint. Nothing was spawned.
    CheckpointMalformed,
    /// The active workspace is not the project the checkpoint was taken
    /// in: a switch restarts in the same active project root. Nothing was
    /// spawned.
    ProjectMismatch,
    /// The switch could not inventory the active workspace root at all (a
    /// capped inventory is not this error: it makes the switch
    /// `uncertain`). Nothing was saved or spawned.
    InventoryUnavailable,
    /// `switch_restart` or `switch_cancel` named a switch that already
    /// came to an outcome, which is terminal: a restart spawns nothing
    /// and a cancel changes nothing. A cancel of an `aborted` switch is a
    /// compatible retry and succeeds instead. Carries
    /// [`ShellErrorDetail::CheckpointConcluded`].
    CheckpointConcluded,
    /// The portable-work handoff (`crate::ipc::handoff`): the installed
    /// Git could not be located, is older than the supported minimum, or
    /// did not answer `git --version`. Carries
    /// [`ShellErrorDetail::HandoffReason`] (`not-found`,
    /// `unsupported-version` or `failed`). Nothing was read or written.
    GitUnavailable,
    /// The handoff's harness run is not proven stopped (stop-first, HTP
    /// :148): its end was not observed, or its descendants are unproven.
    /// Carries [`ShellErrorDetail::HandoffReason`] with the switch
    /// checkpoint's token (`run-not-terminal`, `descendants-unproven`).
    /// Nothing was recorded.
    HarnessNotStopped,
    /// The active workspace is not the root of a Git worktree. Nothing was
    /// recorded.
    NotRepositoryRoot,
    /// The repository is a shallow clone: its root commits are a boundary,
    /// not the project's identity (S9). Nothing was recorded.
    ShallowRepository,
    /// The current branch has no upstream remote to hand off through (S5).
    NoUpstream,
    /// The upstream remote's URL is outside the https/ssh policy (S6).
    /// Carries [`ShellErrorDetail::HandoffReason`] naming the rule.
    RemoteRefused,
    /// Git needs the user's consent before it reaches the remote (S6).
    /// Carries [`ShellErrorDetail::HandoffConsent`]: what to show, and the
    /// digest `handoff_consent_grant` takes back.
    ConsentNeeded,
    /// The remote's configuration changed after it was shown; nothing was
    /// granted. Carries [`ShellErrorDetail::HandoffConsent`] with the
    /// configuration as it is now.
    ConsentChanged,
    /// No handoff of this device is recorded under that id.
    HandoffUnknown,
    /// The handoff already ended. Carries [`ShellErrorDetail::HandoffState`]
    /// with its terminal HTP-001-R1 token (`claimed` or `aborted`).
    HandoffConcluded,
    /// The operation does not apply in the handoff's state. Carries
    /// [`ShellErrorDetail::HandoffState`].
    HandoffWrongState,
    /// A block remains, or no candidate was built (S4): the handoff cannot
    /// be approved. Carries [`ShellErrorDetail::HandoffNotApprovable`].
    HandoffNotApprovable,
    /// The task is over 2048 bytes (HTP-001-R18): nothing was recorded.
    HandoffTaskTooLong,
    /// The task holds a control character other than a line feed or a
    /// tab: nothing was recorded.
    HandoffTaskControlCharacter,
    /// The task holds a secret-shaped value: nothing was recorded.
    HandoffTaskSecretShaped,
    /// The task names an absolute filesystem path, which a
    /// repository-relative one can replace: nothing was recorded.
    HandoffTaskAbsolutePath,
    /// The received handoff's task fails the check the sender runs at
    /// approval (HTP-001-R18): nothing was previewed or claimed. Carries
    /// [`ShellErrorDetail::HandoffReason`] with the check's token
    /// (`empty`, `too-long`, `control-character`, `secret-shaped`,
    /// `absolute-path`).
    HandoffReceivedTaskRefused,
    /// The candidate changed after the preview (target architecture
    /// :160): prepare and approve again. Carries
    /// [`ShellErrorDetail::HandoffDrift`].
    HandoffDrift,
    /// Publish before approval. Nothing was published.
    HandoffNotApproved,
    /// The remote may be public and this handoff is not confirmed for it
    /// (HTP-001-R17). Nothing was published.
    PublicRemoteUnconfirmed,
    /// The remote refused the push; the local ref and manifest are kept
    /// for a retry (HTP-001-R12). Carries
    /// [`ShellErrorDetail::HandoffPushRejected`].
    PushRejected,
    /// The handoff is now `uncertain` (HTP-001-R15). Carries
    /// [`ShellErrorDetail::HandoffReason`] with the reason's token.
    HandoffUncertain,
    /// The worktree changed while the candidate was built; prepare again.
    WorktreeChanged,
    /// The remote no longer has the handoff ref.
    HandoffNotOnRemote,
    /// The received handoff commit failed validation (HTP-001-R4): nothing
    /// was previewed or claimed. Carries [`ShellErrorDetail::HandoffReason`].
    HandoffInvalid,
    /// The claim's worktree path is relative or inside the repository.
    WorktreePathRefused,
    /// Another checkout is already at the claim's worktree path.
    WorktreePathTaken,
    /// Claim before a preview validated the handoff (HTP-001-R5).
    HandoffNotPreviewed,
    /// The handoff ref is younger than the 7-day cleanup age (S8).
    HandoffNotStale,
    /// A resume of a handoff this device has not claimed: resume follows
    /// a claim. Nothing was started.
    HandoffNotClaimed,
    /// A 1.0 handoff carries no state vector, so it cannot be resumed.
    /// Nothing was started.
    HandoffNotResumable,
    /// The claimed worktree is gone or cannot be used as a workspace.
    /// Nothing was started.
    HandoffWorktreeMissing,
    /// The resume already came to an outcome, which stays. Carries
    /// [`ShellErrorDetail::CheckpointConcluded`] with the outcome. Nothing
    /// was started.
    HandoffResumeConcluded,
    /// Only an unreadable handoff record can be discarded; the row is not
    /// one any more (or never was), or a never-claimed one this project's
    /// remote does not advertise. Nothing was moved.
    HandoffNotDiscardable,
    /// Only a resume marked `uncertain` or still `starting` can be
    /// released. Nothing was recorded.
    HandoffNotReleasable,
    /// A release needs the user's explicit confirmation. Nothing was
    /// recorded.
    HandoffReleaseUnconfirmed,
    /// The worktree's commit or changes differ from what the release
    /// preview showed, so the release was not recorded.
    HandoffReleaseDrifted,
    /// The worktree's changes are too many or too large to bind a release
    /// to their contents, so no release was previewed or recorded.
    HandoffReleaseTooLarge,
    /// A stored handoff record is not one this version reads.
    HandoffRecordCorrupt,
    /// The handoff store could not be read or written, or a handoff
    /// command's blocking task panicked; the command may have stopped
    /// partway, and every step it journaled is resumed by a retry.
    HandoffStoreUnavailable,
    /// A Git call failed. Carries [`ShellErrorDetail::HandoffGit`]: the
    /// failure's kind and Git's message, scrubbed of secret-shaped values
    /// by the adapter.
    GitFailed,
    /// A configured Git filter driver cannot be turned off for the call,
    /// so the call was refused rather than run it: S4's filter block for
    /// the whole repository. Carries [`ShellErrorDetail::HandoffGit`].
    FilterDriverUnsupported,
    /// A vault feature or a gated handoff command was refused because the
    /// Markdown vault is not usable: a diagnostic is running, notes block
    /// it, or it cannot be checked (S3). `vault_check` is the way out, except when
    /// the stored configuration could not be read: with no stored path a
    /// check has nothing to check, and only picking a vault again lifts
    /// it. Nothing was read or written.
    VaultBlocked,
    /// `vault_pick`: the chosen folder lies inside a registered workspace
    /// (S2). Nothing was stored.
    VaultInsideWorkspace,
    /// `vault_pick`: the chosen folder lies inside the product work area
    /// (HAP-001-R7). Nothing was stored.
    VaultInsideWorkArea,
    /// `vault_pick`: a registered workspace lies inside the chosen folder.
    /// Nothing was stored.
    VaultContainsWorkspace,
    /// `vault_pick`: the product work area lies inside the chosen folder
    /// (HAP-001-R7). Nothing was stored.
    VaultContainsWorkArea,
    /// `vault_pick`: the chosen folder cannot be used as a vault (not a
    /// directory, cannot be resolved, or its path cannot be stored).
    /// Nothing was stored.
    VaultUnusable,
    /// `vault_pick`'s folder dialog returned nothing (canceled, or its
    /// path could not be resolved). The vault is unchanged.
    NoVaultSelected,
    /// The vault's device configuration could not be written. The vault
    /// is unchanged.
    VaultConfigUnavailable,
    /// `vault_pick`: the folder picker's task, or the task that registers
    /// the folder, panicked, so no write was attempted. The vault is
    /// unchanged.
    VaultPickerUnavailable,
    /// A provider command (`artifact_retry_upload`, `artifact_hydrate`)
    /// needs the Proton Drive provider and no `proton-drive` binary is
    /// approved on this device (issue #269). Nothing ran.
    ProviderNotConfigured,
    /// The approved `proton-drive` binary no longer matches its approval
    /// (changed, moved, revoked): the provider is refused, so nothing
    /// ran -- no upload, no download. Approve the binary again.
    ProviderApprovalStale,
    /// The provider's device configuration (`provider.json`) could not be
    /// read or written. The provider is unchanged.
    ProviderConfigUnavailable,
    /// The provider has no session: the user signs in with `proton-drive
    /// auth login`, outside Omnifrons (HAP-001-R37). Blocks the upload or
    /// the download only.
    ProviderUnprovisioned,
    /// The provider's binary no longer matches the digest the user
    /// approved (the CLI was updated in place), so it was not run: no
    /// upload, no download. The user approves the binary again in the
    /// provider settings, then retries. Distinct from
    /// `provider-approval-stale`, which the shell finds before any call.
    ProviderUnapproved,
    /// The provider could not be reached or failed in a way worth
    /// retrying later (HAP-001-R30).
    ProviderUnavailable,
    /// The provider refused the object or the operation, and a retry
    /// cannot help until the cause changes (HAP-001-R30).
    ProviderRefused,
    /// The provider no longer holds the object a record names
    /// (`artifact_hydrate`); the asset stays remote-only.
    ProviderObjectMissing,
    /// The entry exceeds what the provider accepts; refused before any
    /// byte was copied (HAP-001-R31).
    OverLimit,
    /// A hydrated copy verified, but this device could not remember it
    /// (the per-device observation file): availability stays as it was.
    ObservationUnavailable,
    /// `artifact_retry_upload` or `artifact_hydrate` for a publication
    /// whose transfer is already running (issue #269): the second call is
    /// refused before it touches the provider. Other commands proceed.
    TransferInFlight,
    /// `memory_configure`: the memory repository is not an absolute path
    /// to an existing directory. Nothing was stored.
    MemoryRepositoryInvalid,
    /// `memory_configure`: the Engram project name is not one Engram
    /// accepts (blank, leading `-`, or not one line). Nothing was stored.
    MemoryProjectInvalid,
    /// The memory configuration (`memory.json`) could not be read or
    /// written. The configuration is unchanged.
    MemoryConfigUnavailable,
    /// `memory_approve`: the probed file did not answer `engram version`
    /// as Engram does, so it was not approved.
    MemoryNotEngram,
    /// `handoff_claim`: this device's memory is `stale` (Engram has chunks
    /// pending import), so the claim is refused before anything is created
    /// or changed: import the memory first (RSP-001 R9, receiver side).
    MemoryImportPending,
    /// `memory_publish`: the memory repository's manifest holds a merge conflict (RSP-001 D7); nothing was exported, committed or pushed until a person resolves it.
    MemoryConflicted,
    /// `memory_publish`: a remote of the memory repository is also a remote of the active workspace's repository (RSP-001 R10): the memory would travel with the product. Nothing ran.
    AuthorityConflict,
    /// `memory_publish`: Engram's export failed or could not be confirmed. Nothing was committed or pushed.
    MemoryExportFailed,
    /// `memory_publish`: the memory repository's manifest changed while Publish ran in a way its export does not explain, most likely through another Engram export (Engram takes no lock on `.engram`); nothing was committed or pushed. Publish again once the other export has finished.
    MemoryExportConcurrent,
    /// `memory_publish`: a merge, rebase, cherry-pick or revert is in progress in the memory repository, or its index holds a conflict; nothing was committed or pushed. Finish or abort that operation, then publish again.
    MemoryOperationInProgress,
    /// `memory_receive`: the memory repository and its remote each hold commits the other lacks, so the pull cannot fast-forward; nothing was changed. Reconcile them in Git first.
    MemoryDiverged,
    /// `memory_receive`: local changes in the memory repository (for example an unpublished export) would be overwritten by the pull; nothing was changed.
    MemoryLocalChanges,
    /// `memory_receive`: Engram's import failed, could not run, outlived its deadline or answered something undocumented, or the memory manifest could not be read. Chunks imported before the failure stay imported; receive again once the cause is fixed.
    MemoryImportFailed,
    /// `memory_receive`: Engram's import ended, but chunks are still pending import (for example a chunk file missing from the memory repository), or the status could not be read to confirm it. The receive is not complete.
    MemoryImportIncomplete,
    /// `memory_receive`: the pull of the memory repository did not finish: it ran out of time and was stopped, or it failed and what it had written could not be taken back completely. What it had written was taken back where it could be; the repository may need attention before the next receive.
    MemoryPullInterrupted,
    /// `memory_receive`: the pull of the memory repository failed (for example it could not write its files: a read-only folder, a full disk, a file another program holds open) and everything it had written was taken back; nothing was changed. Check the memory repository, then receive again.
    MemoryPullFailed,
    /// `memory_publish`: the remote is ahead of the memory repository, so the push was refused (non-fast-forward): receive the memory first.
    MemoryReceiveFirst,
    /// `memory_publish`: the memory repository has no branch with an upstream to publish to.
    MemoryNoUpstream,
    /// `memory_publish`: the memory remote could not be reached.
    MemoryOffline,
    /// `memory_publish`: the memory remote refused the credentials Git holds.
    MemoryAuthFailed,
    /// `memory_publish`: the memory remote refused the push.
    MemoryPushRejected,
    /// `memory_publish`: the memory repository has no Git identity (`user.name` and `user.email`).
    MemoryNoIdentity,
    /// `memory_publish`: the memory repository's ignore rules ignore `.engram`'s manifest or an untracked file under `.engram/chunks` (a chunk the manifest lists), so the commit would lack it and nothing is committed.
    MemoryEngramIgnored,
    /// `memory_publish`: another Git process is using the memory repository.
    MemoryRepoBusy,
    /// `memory_publish`: Git is unavailable, or the memory folder is not the top level of a readable Git repository.
    MemoryRepoUnusable,
    /// `memory_publish`: the device-local publish ledger could not be written or read.
    MemoryLedgerUnavailable,
    /// `memory_publish`: the approved Engram's version is not in the supported range, or could not be read. Nothing ran beyond the version read: no export, commit or push.
    MemoryEngramUnsupported,
    /// `memory_publish`: the publish task stopped unexpectedly (it panicked), so what it did, if anything, is not known. Never states that nothing happened.
    MemoryPublishInterrupted,
    /// `memory_receive`: the receive task stopped unexpectedly (it panicked), so what it did, if anything, is not known. Never states that nothing happened.
    MemoryReceiveInterrupted,
    /// `memory_publish`: as `memory-receive-first`, and this device also could not write its ledger entry, so the export is not recorded here.
    MemoryReceiveFirstUnrecorded,
}

/// Structured detail for a [`ShellError`], carrying values a fixed
/// catalogue `message` string must not (a full digest is not a secret,
/// but it does not belong interpolated into free text either). Untagged:
/// each carrying code has its own field set, and the wire shape of the
/// slice-2 `changed-since-approval` detail is unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub enum ShellErrorDetail {
    /// [`ShellErrorCode::ChangedSinceApproval`]: both digests as short hex
    /// prefixes.
    ChangedSinceApproval {
        recorded_sha256_short: String,
        observed_sha256_short: String,
    },
    /// [`ShellErrorCode::DuplicatePublication`]: the existing record's
    /// logical identities (HAP-001-R23 "acknowledge the existing record").
    DuplicatePublication {
        publication_id: String,
        catalog_id: String,
    },
    /// [`ShellErrorCode::ScanFailed`] from a definition-tree read failure,
    /// [`ShellErrorCode::DefinitionInvalid`], or
    /// [`ShellErrorCode::PlanStale`]: the wrapped
    /// [`omnifrons_app::definition::DefinitionError`]'s own fixed reason
    /// token (ADR-0005 sub-slice 1h; never a path -- see its own `reason`
    /// method).
    DefinitionReason { reason: String },
    /// [`ShellErrorCode::CheckpointConcluded`] and
    /// [`ShellErrorCode::HandoffResumeConcluded`]: the outcome the switch
    /// or the resume already came to, which stays.
    CheckpointConcluded { outcome: SwitchOutcomeTag },
    /// A handoff refusal's fixed reason token: the domain's or the
    /// application's own `as_str`, never free text.
    HandoffReason { reason: &'static str },
    /// [`ShellErrorCode::HandoffConcluded`] and
    /// [`ShellErrorCode::HandoffWrongState`]: the handoff's HTP-001-R1
    /// state.
    HandoffState { state: &'static str },
    /// [`ShellErrorCode::ConsentNeeded`] and
    /// [`ShellErrorCode::ConsentChanged`]: what to show the user (boxed,
    /// so every `ShellError` stays small).
    HandoffConsent { consent: Box<HandoffConsentDto> },
    /// [`ShellErrorCode::HandoffNotApprovable`]: `blocked` or
    /// `no-candidate`, and how many blocks remain.
    HandoffNotApprovable {
        reason: &'static str,
        path_blocks: usize,
        repository_blocks: usize,
    },
    /// [`ShellErrorCode::HandoffDrift`]: the binding parts that changed,
    /// in order (`handoff`, `base`, `tree`, `manifest`).
    HandoffDrift { changed: Vec<&'static str> },
    /// [`ShellErrorCode::PushRejected`]: the rejection's token and, for a
    /// remote's own refusal, its reason as the adapter scrubbed it.
    HandoffPushRejected {
        reason: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        remote_message: Option<String>,
    },
    /// [`ShellErrorCode::GitFailed`] and
    /// [`ShellErrorCode::FilterDriverUnsupported`]: the port's failure
    /// kind and Git's message, scrubbed of secret-shaped values by the
    /// adapter and capped at [`HANDOFF_GIT_MESSAGE_MAX_CHARS`].
    HandoffGit {
        kind: &'static str,
        git_message: String,
    },
}

/// The most characters of Git's scrubbed message a handoff error carries.
pub const HANDOFF_GIT_MESSAGE_MAX_CHARS: usize = 2000;

/// A failed IPC command's error payload. `message` is always a catalogue
/// string, never the underlying error's own text -- see
/// `crate::ipc::commands`' `SupervisorError`/`InvalidRequest`/
/// `DenialReason`/`ApprovalStoreError` mappings, which is where an
/// `io::Error` carrying a real path would otherwise leak
/// (`docs/spike-log.md` § IPC contract). `detail` is present only for the
/// handful of codes that carry structured, non-path data alongside the
/// message (see [`ShellErrorDetail`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShellError {
    pub code: ShellErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<ShellErrorDetail>,
}

impl ShellError {
    /// Build an error with no structured detail.
    pub(crate) fn new(code: ShellErrorCode, message: &str) -> Self {
        Self {
            code,
            message: message.to_string(),
            detail: None,
        }
    }

    /// Build an error carrying structured `detail`.
    pub(crate) fn with_detail(
        code: ShellErrorCode,
        message: &str,
        detail: ShellErrorDetail,
    ) -> Self {
        Self {
            code,
            message: message.to_string(),
            detail: Some(detail),
        }
    }

    /// Map a failed probe (never [`omnifrons_domain::executable::ProbeOutcome::Identity`],
    /// which is the success case) to its catalogue error. Shared by
    /// `executable_pick_and_probe`'s own probe and by
    /// [`omnifrons_domain::executable::DenialReason::ProbeFailed`] (a
    /// `LaunchGate::decide` re-probe failure), so the two surfaces never
    /// drift onto different codes for the same underlying outcome.
    pub(crate) fn from_probe_failure(outcome: &omnifrons_domain::executable::ProbeOutcome) -> Self {
        use omnifrons_domain::executable::ProbeOutcome;
        match outcome {
            ProbeOutcome::Unreadable => Self::new(
                ShellErrorCode::ProbeFailed,
                "the executable could not be read",
            ),
            ProbeOutcome::NotRegularFile | ProbeOutcome::NotExecutable => Self::new(
                ShellErrorCode::NotExecutable,
                "the target is not a regular, executable file",
            ),
            ProbeOutcome::TooLarge => Self::new(
                ShellErrorCode::TooLarge,
                "the executable exceeds the size limit",
            ),
            // #186: kept under `not-executable`, so the renderer's code
            // list is unchanged; the message names the reason.
            ProbeOutcome::UnsupportedInterpreter => Self::new(
                ShellErrorCode::NotExecutable,
                "the target is a Node.js script, which cannot start from the sealed copy this app launches on Linux",
            ),
            // Never actually produced by a real probe or a real
            // `DenialReason::ProbeFailed` (both only ever wrap a genuine
            // failure outcome) -- folded in defensively so this mapping
            // stays total over every value `ProbeOutcome` allows.
            ProbeOutcome::Identity(_) => Self::new(
                ShellErrorCode::ProbeFailed,
                "an unexpected probe result was returned",
            ),
        }
    }
}

impl From<omnifrons_domain::terminal_input::TypedLineError> for ShellError {
    /// Maps a refused `harness_send_input` line to its catalogue error
    /// (#187). An empty line and a line the terminal would interpret share
    /// `input-not-typeable` -- neither can be typed as one line -- and keep
    /// their own messages; an oversized line is `input-too-large`.
    fn from(error: omnifrons_domain::terminal_input::TypedLineError) -> Self {
        use omnifrons_domain::terminal_input::TypedLineError;
        match error {
            TypedLineError::Empty => Self::new(
                ShellErrorCode::InputNotTypeable,
                "the line to send is empty",
            ),
            TypedLineError::NotTypeable => Self::new(
                ShellErrorCode::InputNotTypeable,
                "the line holds a line break or control characters a terminal would interpret",
            ),
            TypedLineError::TooLarge => Self::new(
                ShellErrorCode::InputTooLarge,
                "the line exceeds the 1023-byte limit of a terminal line",
            ),
        }
    }
}

/// A probed-but-not-yet-approved candidate's opaque handle. Valid only for
/// this shell process's own lifetime -- never persisted, never stable
/// across a restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateIdDto(pub u64);

/// An approval id, as it crosses IPC: 16 lowercase hex characters, the same
/// wire convention [`omnifrons_domain::publication::ArtifactApprovalId`]
/// already uses (its own `to_hex`/`from_hex`). A plain `u64` derive would
/// serialize as a bare JSON number -- but this id is derived from a
/// SHA-256 digest (`derive_approval_id`) and is therefore uniformly random
/// over the full `u64` range, so a bare number does not reliably survive a
/// JSON number's 53-bit mantissa: `JSON.parse` silently rounds it in the
/// renderer, and the rounded id then never matches anything on record.
/// Deserialization is strict: anything other than exactly 16 hex
/// characters is rejected, never guessed at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovalIdDto(pub u64);

impl Serialize for ApprovalIdDto {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&format!("{:016x}", self.0))
    }
}

impl<'de> Deserialize<'de> for ApprovalIdDto {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        if text.len() != 16 {
            return Err(serde::de::Error::custom(
                "approval id must be exactly 16 hex characters",
            ));
        }
        u64::from_str_radix(&text, 16)
            .map(Self)
            .map_err(|_| serde::de::Error::custom("approval id is not valid hex"))
    }
}

impl From<omnifrons_domain::executable::ApprovalId> for ApprovalIdDto {
    fn from(id: omnifrons_domain::executable::ApprovalId) -> Self {
        Self(id.0)
    }
}

impl From<ApprovalIdDto> for omnifrons_domain::executable::ApprovalId {
    fn from(id: ApprovalIdDto) -> Self {
        Self(id.0)
    }
}

/// [`omnifrons_domain::executable::PlatformEvidence`], as it crosses IPC.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "os", rename_all = "kebab-case")]
pub enum PlatformEvidenceDto {
    Unix { mode: u32 },
    Windows { extension: String, attributes: u32 },
}

impl From<&omnifrons_domain::executable::PlatformEvidence> for PlatformEvidenceDto {
    fn from(evidence: &omnifrons_domain::executable::PlatformEvidence) -> Self {
        use omnifrons_domain::executable::PlatformEvidence as Domain;
        match evidence {
            Domain::Unix { mode } => Self::Unix { mode: *mode },
            Domain::Windows {
                extension,
                attributes,
            } => Self::Windows {
                extension: extension.clone(),
                attributes: *attributes,
            },
        }
    }
}

/// Milliseconds since the Unix epoch. Saturates to `0` for a time before
/// the epoch (never expected from a real platform-reported timestamp, but
/// avoids a panic rather than asserting it can never happen) and to
/// [`u64::MAX`] if a duration since the epoch somehow overflowed `u64`
/// milliseconds (equally never expected before the year 292 million or
/// so).
pub(crate) fn system_time_to_millis(time: std::time::SystemTime) -> u64 {
    time.duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

/// An executable identity's evidence, as it crosses IPC.
///
/// `canonical_path` is one of exactly two places a filesystem path
/// reaches the renderer in this surface, both identity evidence shown to
/// the user, never a reference the renderer could send back: this one
/// (the executable's canonical path, `docs/spike-log.md` § Slice 2,
/// TM-001-R7 display) and [`WorkspaceDto::display_path`] (the workspace
/// the agent runs in, `docs/spike-log.md` § Slice 3). The raw path a user
/// picked in the OS file dialog (which may differ, e.g. a symlink) is
/// never returned.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceDto {
    pub canonical_path: String,
    pub size: u64,
    pub sha256: String,
    pub sha256_short: String,
    pub modified_at: Option<u64>,
    pub platform: PlatformEvidenceDto,
}

impl EvidenceDto {
    #[must_use]
    pub fn from_identity(identity: &omnifrons_domain::executable::ExecutableIdentity) -> Self {
        Self {
            canonical_path: identity.canonical_path.to_string_lossy().into_owned(),
            size: identity.size,
            sha256: identity.sha256.to_hex(),
            sha256_short: identity.sha256.short_hex(),
            modified_at: identity.modified_at.map(system_time_to_millis),
            platform: PlatformEvidenceDto::from(&identity.platform),
        }
    }
}

/// `executable_pick_and_probe`'s success payload.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeResultDto {
    pub candidate_id: CandidateIdDto,
    pub evidence: EvidenceDto,
}

/// An approval's status tag, as it crosses IPC -- paired with
/// [`ApprovalDto::revoked_at`] as an always-present sibling field, mirroring
/// [`ProcessTerminalStateDto`]'s own flat, always-present-`code` shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApprovalStatusTag {
    Active,
    Revoked,
}

/// Whether an active approval's executable is still where, and the size,
/// it was approved (#184), as it crosses IPC -- mirrors
/// `omnifrons_domain::executable::ExecutablePresence`. A hint judged at
/// listing time from metadata alone; the launch gate's re-probe stays the
/// authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutablePresenceTag {
    Present,
    Missing,
    Changed,
}

impl From<omnifrons_domain::executable::ExecutablePresence> for ExecutablePresenceTag {
    fn from(presence: omnifrons_domain::executable::ExecutablePresence) -> Self {
        use omnifrons_domain::executable::ExecutablePresence;
        match presence {
            ExecutablePresence::Present => Self::Present,
            ExecutablePresence::Missing => Self::Missing,
            ExecutablePresence::Changed => Self::Changed,
        }
    }
}

/// One approval on record, as it crosses IPC.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalDto {
    pub approval_id: ApprovalIdDto,
    pub evidence: EvidenceDto,
    pub approved_at: u64,
    pub status: ApprovalStatusTag,
    pub revoked_at: Option<u64>,
    /// The executable's presence for an active approval (#184); `null` for
    /// a revoked one, whose file nobody will launch.
    pub presence: Option<ExecutablePresenceTag>,
}

impl ApprovalDto {
    /// The DTO for `record`, carrying `presence` as the caller judged it
    /// (the shell's commands judge it for active records only; this
    /// conversion does no I/O of its own).
    #[must_use]
    pub fn from_record(
        record: &omnifrons_domain::executable::ApprovalRecord,
        presence: Option<omnifrons_domain::executable::ExecutablePresence>,
    ) -> Self {
        use omnifrons_domain::executable::ApprovalStatus;
        let (status, revoked_at) = match record.status {
            ApprovalStatus::Active => (ApprovalStatusTag::Active, None),
            ApprovalStatus::Revoked { revoked_at } => (
                ApprovalStatusTag::Revoked,
                Some(system_time_to_millis(revoked_at)),
            ),
        };
        Self {
            approval_id: record.approval_id.into(),
            evidence: EvidenceDto::from_identity(&record.identity),
            approved_at: system_time_to_millis(record.approved_at),
            status,
            revoked_at,
            presence: presence.map(ExecutablePresenceTag::from),
        }
    }
}

// -- ADR-0005 sub-slice 1h: agent-definition scan and verify --

/// [`omnifrons_domain::definition::RootState`], as it crosses IPC: the
/// same nine states, same [`omnifrons_domain::definition::RootState::ALL`]
/// order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RootStateTag {
    Canonical,
    ClaudeOnly,
    AgentsOnly,
    IdenticalCopies,
    NearWrapper,
    HostExtras,
    Conflict,
    Unsafe,
    None,
}

impl From<omnifrons_domain::definition::RootState> for RootStateTag {
    fn from(state: omnifrons_domain::definition::RootState) -> Self {
        use omnifrons_domain::definition::RootState;
        match state {
            RootState::Canonical => Self::Canonical,
            RootState::ClaudeOnly => Self::ClaudeOnly,
            RootState::AgentsOnly => Self::AgentsOnly,
            RootState::IdenticalCopies => Self::IdenticalCopies,
            RootState::NearWrapper => Self::NearWrapper,
            RootState::HostExtras => Self::HostExtras,
            RootState::Conflict => Self::Conflict,
            RootState::Unsafe => Self::Unsafe,
            RootState::None => Self::None,
        }
    }
}

/// [`omnifrons_domain::warnings::WarningCode`], as it crosses IPC: the
/// same nine tokens in the same `WARNING_ORDER`, spelled with hyphens
/// instead of underscores (for example
/// [`omnifrons_domain::warnings::WarningCode::AncestorExposure`]'s own
/// `"ancestor_exposure"` becomes `"ancestor-exposure"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WarningCodeTag {
    AncestorExposure,
    AncestorShadowing,
    ChildNotMentioned,
    HostImports,
    HostImportsBoundary,
    ExtraHostFile,
    SizeCodex,
    SizeAntigravity,
    GeneratedStateDir,
}

impl From<omnifrons_domain::warnings::WarningCode> for WarningCodeTag {
    fn from(code: omnifrons_domain::warnings::WarningCode) -> Self {
        use omnifrons_domain::warnings::WarningCode;
        match code {
            WarningCode::AncestorExposure => Self::AncestorExposure,
            WarningCode::AncestorShadowing => Self::AncestorShadowing,
            WarningCode::ChildNotMentioned => Self::ChildNotMentioned,
            WarningCode::HostImports => Self::HostImports,
            WarningCode::HostImportsBoundary => Self::HostImportsBoundary,
            WarningCode::ExtraHostFile => Self::ExtraHostFile,
            WarningCode::SizeCodex => Self::SizeCodex,
            WarningCode::SizeAntigravity => Self::SizeAntigravity,
            WarningCode::GeneratedStateDir => Self::GeneratedStateDir,
        }
    }
}

/// One warning on an agent root, as it crosses IPC
/// ([`omnifrons_domain::warnings::Warning`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WarningDto {
    pub code: WarningCodeTag,
    pub hosts: Vec<String>,
    pub detail: String,
}

impl From<&omnifrons_domain::warnings::Warning> for WarningDto {
    fn from(warning: &omnifrons_domain::warnings::Warning) -> Self {
        Self {
            code: warning.code.into(),
            hosts: warning
                .hosts
                .iter()
                .map(|host| (*host).to_string())
                .collect(),
            detail: warning.detail.clone(),
        }
    }
}

/// One identity file found at an agent root, as it crosses IPC (the
/// prototype's own `IdentityFile.to_json`: `{kind, sha256, bytes,
/// symlink}`). `kind` is the identity file's own file name (for example
/// `"AGENTS.md"`, `".claude/CLAUDE.md"`) -- the prototype's own value for
/// this key, via
/// [`omnifrons_domain::definition::IdentityKind::file_name`] -- never the
/// shorter token form [`omnifrons_domain::definition::IdentityKind::as_str`]
/// returns. `symlink` is the link's own target when this file is a
/// symlink, and `null` otherwise -- `null` for an irregular file
/// (neither a regular file nor a symlink) too, exactly like a regular
/// file's own `symlink`, never like an actual symlink's. `sha256` is
/// `null` for an irregular file as well, since only a regular file's
/// content is ever hashed; an irregular file's wire shape is therefore a
/// regular file's with no content and no digest (`sha256: null`,
/// `bytes: 0`, `symlink: null`), never a symlink's -- mirroring
/// [`omnifrons_app::definition::IdentityFileReport`]'s own `bytes: u64`
/// (never `null`, unlike the prototype's own `Optional[int]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityFileDto {
    pub kind: String,
    pub sha256: Option<String>,
    pub bytes: u64,
    pub symlink: Option<String>,
}

impl From<&omnifrons_app::definition::IdentityFileReport> for IdentityFileDto {
    fn from(report: &omnifrons_app::definition::IdentityFileReport) -> Self {
        use omnifrons_domain::definition::FileShape;
        let symlink = match &report.shape {
            FileShape::Symlink { target } => Some(target.clone()),
            FileShape::Regular | FileShape::Irregular => None,
        };
        Self {
            kind: report.kind.file_name().to_string(),
            sha256: report.sha256.clone(),
            bytes: report.bytes,
            symlink,
        }
    }
}

/// One agent's skills-index status, as it crosses IPC
/// ([`omnifrons_app::definition::SkillsReport`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillsDto {
    pub discovered: Vec<String>,
    pub indexed: Vec<String>,
    pub missing: Vec<String>,
    pub dangling: Vec<String>,
    pub precedence: bool,
}

impl From<&omnifrons_app::definition::SkillsReport> for SkillsDto {
    fn from(report: &omnifrons_app::definition::SkillsReport) -> Self {
        Self {
            discovered: report.discovered.clone(),
            indexed: report.indexed.clone(),
            missing: report.missing.clone(),
            dangling: report.dangling.clone(),
            precedence: report.precedence,
        }
    }
}

/// [`omnifrons_domain::nesting::Parent`], as it crosses IPC: an
/// internally tagged `{"kind": "root", "path": ...}` or `{"kind":
/// "outside", "path": ...}` -- the same shape [`AttributionDto`] already
/// uses for a closed, path-carrying enum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ParentDto {
    Root { path: String },
    Outside { path: String },
}

impl From<&omnifrons_domain::nesting::Parent> for ParentDto {
    fn from(parent: &omnifrons_domain::nesting::Parent) -> Self {
        use omnifrons_domain::nesting::Parent;
        match parent {
            Parent::Root(path) => Self::Root { path: path.clone() },
            Parent::Outside(path) => Self::Outside { path: path.clone() },
        }
    }
}

/// One discovered agent root, as it crosses IPC (the prototype's own
/// `AgentReport.to_json`; [`omnifrons_app::definition::AgentReport`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDto {
    pub path: String,
    pub state: RootStateTag,
    pub identity_files: Vec<IdentityFileDto>,
    pub title: Option<String>,
    pub parent: Option<ParentDto>,
    pub nested: Vec<String>,
    pub consent_required: bool,
    pub skills: SkillsDto,
    pub warnings: Vec<WarningDto>,
}

impl From<&omnifrons_app::definition::AgentReport> for AgentDto {
    fn from(report: &omnifrons_app::definition::AgentReport) -> Self {
        Self {
            path: report.path.clone(),
            state: report.state.into(),
            identity_files: report.identity_files.iter().map(Into::into).collect(),
            title: report.title.clone(),
            parent: report.parent.as_ref().map(Into::into),
            nested: report.nested.clone(),
            consent_required: report.consent_required,
            skills: (&report.skills).into(),
            warnings: report.warnings.iter().map(Into::into).collect(),
        }
    }
}

/// An agent root above the scan root, as it crosses IPC (the prototype's
/// own `Ancestor.to_json`; mirrors
/// [`omnifrons_domain::nesting::Ancestor`]). `host_extras` is this
/// port's own extension: the prototype's `ANCESTOR` key set has no such
/// key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AncestorDto {
    pub path: String,
    pub identity_files: Vec<String>,
    pub host_extras: Vec<String>,
}

impl From<&omnifrons_domain::nesting::Ancestor> for AncestorDto {
    fn from(ancestor: &omnifrons_domain::nesting::Ancestor) -> Self {
        Self {
            path: ancestor.path.clone(),
            identity_files: ancestor.identity_files.clone(),
            host_extras: ancestor.host_extras.clone(),
        }
    }
}

/// `definition_status`'s payload (the prototype's own
/// `ScanResult.to_json`, carrying the `schema` and `root` keys that
/// [`omnifrons_app::definition::ScanReport`] itself leaves to its
/// caller).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionStatusDto {
    pub schema: String,
    pub root: String,
    pub ancestors: Vec<AncestorDto>,
    pub agents: Vec<AgentDto>,
}

impl DefinitionStatusDto {
    /// Builds the payload for `report`, scanned at `workspace`.
    #[must_use]
    pub fn from_report(
        workspace: &omnifrons_app::WorkspaceRoot,
        report: &omnifrons_app::definition::ScanReport,
    ) -> Self {
        Self {
            schema: "omnifrons.definition-scan/1".to_string(),
            root: workspace.path().to_string_lossy().into_owned(),
            ancestors: report.ancestors.iter().map(Into::into).collect(),
            agents: report.agents.iter().map(Into::into).collect(),
        }
    }
}

/// The provenance of a loader-table row a switch verdict rests on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchClaimDto {
    pub host: String,
    pub source: String,
    pub accessed: String,
    pub status: String,
}

impl From<&omnifrons_domain::switch_check::Claim> for SwitchClaimDto {
    fn from(claim: &omnifrons_domain::switch_check::Claim) -> Self {
        Self {
            host: claim.host.to_string(),
            source: claim.source.to_string(),
            accessed: claim.accessed.to_string(),
            status: claim.status.to_string(),
        }
    }
}

/// The nearest ancestor file that blocks Claude Code's `AGENTS.md`
/// fallback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchShadowDto {
    pub path: String,
    pub file: String,
}

/// Why a switch check could not decide.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SwitchUncertainReasonTag {
    UnknownHost,
    NoHostChosen,
}

/// A switch verdict. `line` is the domain's own one-line text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum DefinitionSwitchVerdictDto {
    Reaches {
        file: String,
        line: String,
        claim: SwitchClaimDto,
    },
    Unreached {
        expected: Vec<String>,
        shadowed_by: Option<SwitchShadowDto>,
        fallback: Option<String>,
        line: String,
        claim: SwitchClaimDto,
    },
    Uncertain {
        reason: SwitchUncertainReasonTag,
        name: Option<String>,
        line: String,
    },
}

impl From<&omnifrons_domain::switch_check::SwitchVerdict> for DefinitionSwitchVerdictDto {
    fn from(verdict: &omnifrons_domain::switch_check::SwitchVerdict) -> Self {
        use omnifrons_domain::switch_check::{SwitchVerdict, UncertainReason};
        let line = verdict.to_string();
        match verdict {
            SwitchVerdict::Reaches { file, claim } => Self::Reaches {
                file: file.clone(),
                line,
                claim: claim.into(),
            },
            SwitchVerdict::Unreached {
                expected,
                shadowed_by,
                fallback,
                claim,
            } => Self::Unreached {
                expected: expected.iter().map(|file| (*file).to_string()).collect(),
                shadowed_by: shadowed_by.as_ref().map(|shadow| SwitchShadowDto {
                    path: shadow.path.clone(),
                    file: shadow.file.to_string(),
                }),
                fallback: fallback.map(str::to_string),
                line,
                claim: claim.into(),
            },
            SwitchVerdict::Uncertain { reason } => match reason {
                UncertainReason::UnknownHost { name } => Self::Uncertain {
                    reason: SwitchUncertainReasonTag::UnknownHost,
                    name: Some(name.clone()),
                    line,
                },
                UncertainReason::NoHostChosen { .. } => Self::Uncertain {
                    reason: SwitchUncertainReasonTag::NoHostChosen,
                    name: None,
                    line,
                },
            },
        }
    }
}

/// The canonical definition's path and digest, for a startup brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionReferenceDto {
    pub path: String,
    pub digest: String,
}

/// `definition_switch_check`'s payload: whether the host a model switch
/// would restart reaches the canonical definition from the workspace
/// root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionSwitchCheckDto {
    pub schema: String,
    pub adapter: String,
    pub host: Option<String>,
    pub verdict: DefinitionSwitchVerdictDto,
    pub reference: Option<DefinitionReferenceDto>,
}

impl DefinitionSwitchCheckDto {
    /// Builds the payload for `check`, run for `adapter`.
    #[must_use]
    pub fn from_check(
        adapter: &omnifrons_domain::adapter::AdapterId,
        check: &omnifrons_app::switch_check::SwitchCheck,
    ) -> Self {
        Self {
            schema: "omnifrons.definition-switch-check/1".to_string(),
            adapter: adapter.as_str().to_string(),
            host: check.host.clone(),
            verdict: (&check.verdict).into(),
            reference: check
                .reference
                .as_ref()
                .map(|reference| DefinitionReferenceDto {
                    path: reference.path().to_string(),
                    digest: reference.digest().to_string(),
                }),
        }
    }
}

/// `definition_verify`'s payload (the prototype's own `verify_agent`
/// return value, minus `backups`: this port keeps snapshots in its own
/// store rather than reporting them back on this wire shape).
/// `agent` is the verified agent directory's own display path -- the
/// workspace path with each `/`-separated component of the target pushed
/// onto it, so the separators are native on every platform (`"."` is the
/// workspace path itself) -- never a device path of whichever file was
/// actually read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionVerifyDto {
    pub schema: String,
    pub agent: String,
    pub state: RootStateTag,
    pub canonical: bool,
    pub problems: Vec<String>,
}

impl DefinitionVerifyDto {
    /// Builds the payload for `report`, verified at `target` (a clean
    /// relative POSIX path, `"."` for the workspace root) below
    /// `workspace`.
    #[must_use]
    pub fn from_report(
        workspace: &omnifrons_app::WorkspaceRoot,
        target: &str,
        report: &omnifrons_app::definition::VerifyReport,
    ) -> Self {
        Self {
            schema: "omnifrons.definition-verify/1".to_string(),
            agent: display_agent_path(workspace.path(), target)
                .to_string_lossy()
                .into_owned(),
            state: report.state.into(),
            canonical: report.canonical,
            problems: report.problems.clone(),
        }
    }
}

/// The agent directory's display path: `workspace` with each
/// `/`-separated component of `target` pushed on, so the separators are
/// the platform's own. `"."` yields `workspace` unchanged.
fn display_agent_path(workspace: &std::path::Path, target: &str) -> std::path::PathBuf {
    let mut path = workspace.to_path_buf();
    if target != "." {
        for component in target.split('/') {
            path.push(component);
        }
    }
    path
}

/// One input or target file's state, as the plan fingerprinted it. The
/// tokens match the apply record's own file shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum FingerprintDto {
    Sha256 { hex: String },
    Symlink { target: String },
    Irregular,
    Absent,
}

impl From<&InputFingerprint> for FingerprintDto {
    fn from(fingerprint: &InputFingerprint) -> Self {
        match fingerprint {
            InputFingerprint::Sha256(digest) => Self::Sha256 {
                hex: digest.to_hex(),
            },
            InputFingerprint::Symlink(target) => Self::Symlink {
                target: target.clone(),
            },
            InputFingerprint::Irregular => Self::Irregular,
            InputFingerprint::Absent => Self::Absent,
        }
    }
}

/// How a planned block write treats the block already in the file; the
/// tokens are the domain's own [`omnifrons_domain::definition_plan::BlockMode::as_str`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum BlockModeDto {
    #[serde(rename = "append")]
    Append,
    #[serde(rename = "replace")]
    Replace,
    #[serde(rename = "migrate-legacy")]
    MigrateLegacy,
}

impl From<omnifrons_domain::definition_plan::BlockMode> for BlockModeDto {
    fn from(mode: omnifrons_domain::definition_plan::BlockMode) -> Self {
        use omnifrons_domain::definition_plan::BlockMode;
        match mode {
            BlockMode::Append => Self::Append,
            BlockMode::Replace => Self::Replace,
            BlockMode::MigrateLegacy => Self::MigrateLegacy,
        }
    }
}

/// One planned write. `before` is what the file must still look like when
/// the write runs; `after` is the SHA-256 of the whole file afterwards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "op", rename_all = "kebab-case", rename_all_fields = "camelCase")]
pub enum OperationDto {
    #[serde(rename = "write-agents")]
    Agents {
        path: String,
        source: String,
        before: FingerprintDto,
        after: String,
    },
    #[serde(rename = "write-generated")]
    Generated {
        path: String,
        template_version: String,
        answers_digest: String,
        before: FingerprintDto,
        after: String,
    },
    #[serde(rename = "write-wrapper")]
    Wrapper {
        path: String,
        before: FingerprintDto,
        after: String,
    },
    #[serde(rename = "write-block")]
    Block {
        path: String,
        mode: BlockModeDto,
        body: String,
        before: FingerprintDto,
        after: String,
    },
}

impl From<&Operation> for OperationDto {
    fn from(operation: &Operation) -> Self {
        let path = operation.path().to_string();
        let before = operation.before().into();
        let after = operation.after().to_hex();
        match operation {
            Operation::WriteAgents { source, .. } => Self::Agents {
                path,
                source: source.file_name().to_string(),
                before,
                after,
            },
            Operation::WriteGenerated {
                template_version,
                answers_digest,
                ..
            } => Self::Generated {
                path,
                template_version: template_version.clone(),
                answers_digest: answers_digest.to_hex(),
                before,
                after,
            },
            Operation::WriteWrapper { .. } => Self::Wrapper {
                path,
                before,
                after,
            },
            Operation::WriteBlock { mode, body, .. } => Self::Block {
                path,
                mode: (*mode).into(),
                body: body.to_hex(),
                before,
                after,
            },
        }
    }
}

/// The lines of the block a plan adds, replaces or migrates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockDiffDto {
    pub path: String,
    pub before: Vec<String>,
    pub after: Vec<String>,
}

/// Something a dry run reports without acting on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum NoticeDto {
    PortableAgentFolder { path: String },
}

impl From<&Notice> for NoticeDto {
    fn from(notice: &Notice) -> Self {
        match notice {
            Notice::PortableAgentFolder { path } => {
                Self::PortableAgentFolder { path: path.clone() }
            }
        }
    }
}

/// What a preview concluded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum DefinitionPreviewOutcomeDto {
    Planned {
        plan_id: String,
        workspace: String,
        operations: Vec<OperationDto>,
        block_diff: Option<BlockDiffDto>,
        notices: Vec<NoticeDto>,
    },
    Refused {
        code: String,
        message: String,
    },
}

/// `definition_preview`'s payload: what an apply would write, and the id
/// it must name. `agent` is the display path, built like
/// [`DefinitionVerifyDto`]'s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionPreviewDto {
    pub schema: String,
    pub agent: String,
    pub outcome: DefinitionPreviewOutcomeDto,
}

impl DefinitionPreviewDto {
    /// Builds the payload for `outcome`, planned at `target` (a clean
    /// relative POSIX path, `"."` for the workspace root) below
    /// `workspace`.
    #[must_use]
    pub fn from_outcome(
        workspace: &omnifrons_app::WorkspaceRoot,
        target: &str,
        outcome: &PlanOutcome,
    ) -> Self {
        let outcome = match outcome {
            PlanOutcome::Planned(plan) => DefinitionPreviewOutcomeDto::Planned {
                plan_id: plan.id.to_string(),
                workspace: plan.workspace.clone(),
                operations: plan.operations.iter().map(Into::into).collect(),
                block_diff: plan.block_diff.as_ref().map(|diff| BlockDiffDto {
                    path: diff.path.to_string(),
                    before: diff.before.clone(),
                    after: diff.after.clone(),
                }),
                notices: plan.notices.iter().map(Into::into).collect(),
            },
            PlanOutcome::Refused(refusal) => refused_preview(refusal),
        };
        Self {
            schema: "omnifrons.definition-preview/1".to_string(),
            agent: display_agent_path(workspace.path(), target)
                .to_string_lossy()
                .into_owned(),
            outcome,
        }
    }
}

fn refused_preview(refusal: &PlanRefusal) -> DefinitionPreviewOutcomeDto {
    DefinitionPreviewOutcomeDto::Refused {
        code: refusal.code().to_string(),
        message: refusal.message().to_string(),
    }
}

/// One file an apply wrote, as recorded: the snapshot is the way back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppliedFileDto {
    pub path: String,
    pub before: FingerprintDto,
    pub after: Option<String>,
    pub snapshot: Option<String>,
}

/// What an apply did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum DefinitionApplyOutcomeDto {
    Applied {
        plan_id: String,
        record: String,
        files: Vec<AppliedFileDto>,
    },
    #[serde(rename = "noop")]
    NoOp {
        plan_id: String,
    },
    Refused {
        code: String,
        message: String,
    },
}

/// `definition_apply`'s payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionApplyDto {
    pub schema: String,
    pub agent: String,
    pub outcome: DefinitionApplyOutcomeDto,
}

impl DefinitionApplyDto {
    /// Builds the payload for `outcome`, applied at `target`.
    #[must_use]
    pub fn from_outcome(
        workspace: &omnifrons_app::WorkspaceRoot,
        target: &str,
        outcome: &ApplyOutcome,
    ) -> Self {
        let outcome = match outcome {
            ApplyOutcome::Applied {
                plan_id,
                record,
                files,
            } => DefinitionApplyOutcomeDto::Applied {
                plan_id: plan_id.to_string(),
                record: record.to_string(),
                files: files
                    .iter()
                    .map(|file| AppliedFileDto {
                        path: file.path.clone(),
                        before: (&file.before).into(),
                        after: file.after.map(|digest| digest.to_hex()),
                        snapshot: file.snapshot.map(|id| id.to_hex()),
                    })
                    .collect(),
            },
            ApplyOutcome::NoOp { plan_id } => DefinitionApplyOutcomeDto::NoOp {
                plan_id: plan_id.to_string(),
            },
            ApplyOutcome::Refused(refusal) => DefinitionApplyOutcomeDto::Refused {
                code: refusal.code().to_string(),
                message: refusal.message().to_string(),
            },
        };
        Self {
            schema: "omnifrons.definition-apply/1".to_string(),
            agent: display_agent_path(workspace.path(), target)
                .to_string_lossy()
                .into_owned(),
            outcome,
        }
    }
}

/// One refused part of the create answers, for the form to mark: the
/// field (or the unknown key, or `answers` for the whole document), the
/// item index of a list field, the item key, the problem's stable token
/// and its sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnswerProblemDto {
    pub field: String,
    pub index: Option<usize>,
    pub part: Option<String>,
    pub reason: String,
    pub message: String,
}

impl From<&omnifrons_domain::definition_create::AnswerError> for AnswerProblemDto {
    fn from(error: &omnifrons_domain::definition_create::AnswerError) -> Self {
        Self {
            field: error.field.clone(),
            index: error.index,
            part: error.part.clone(),
            reason: error.problem.reason().to_string(),
            message: error.problem.to_string(),
        }
    }
}

/// One generated line of the file and the words the user said behind it.
/// The words are shown beside the line and never enter the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvenanceDto {
    pub line: String,
    pub said: Vec<String>,
}

/// One field of the create interview, as the form asks it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionFieldDto {
    pub key: String,
    pub required: bool,
    pub list: bool,
    pub prompt: String,
}

impl DefinitionFieldDto {
    /// Every field of the interview, in interview order.
    #[must_use]
    pub fn catalogue() -> Vec<Self> {
        omnifrons_domain::definition_create::Field::ALL
            .into_iter()
            .map(|field| Self {
                key: field.key().to_string(),
                required: field.required(),
                list: field.is_list(),
                prompt: field.prompt().to_string(),
            })
            .collect()
    }
}

/// One row of the loader table, as the switch check's host picker lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionHostDto {
    pub name: String,
    pub files: Vec<String>,
    pub fallback_files: Vec<String>,
    /// The date the row was last checked against the host's documentation.
    pub accessed: String,
    pub status: String,
    pub source: String,
}

impl DefinitionHostDto {
    /// Every host of the loader table, in table order.
    #[must_use]
    pub fn catalogue() -> Vec<Self> {
        omnifrons_domain::hosts::HOSTS
            .iter()
            .map(|host| Self {
                name: host.name.to_string(),
                files: host.files.iter().map(ToString::to_string).collect(),
                fallback_files: host
                    .fallback_files
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
                accessed: host.accessed.to_string(),
                status: host.status.to_string(),
                source: host.source.to_string(),
            })
            .collect()
    }
}

/// What a create preview concluded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum DefinitionCreatePreviewOutcomeDto {
    Planned {
        plan_id: String,
        workspace: String,
        operations: Vec<OperationDto>,
        notices: Vec<NoticeDto>,
        provenance: Vec<ProvenanceDto>,
    },
    Refused {
        code: String,
        message: String,
    },
    Invalid {
        problems: Vec<AnswerProblemDto>,
    },
}

/// `definition_create_preview`'s payload: the file a create would write,
/// the user's words beside each generated line, and the id the apply must
/// name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionCreatePreviewDto {
    pub schema: String,
    pub agent: String,
    pub outcome: DefinitionCreatePreviewOutcomeDto,
}

impl DefinitionCreatePreviewDto {
    /// Builds the payload for `outcome`, planned at `target`, with the
    /// `provenance` of the generated lines.
    #[must_use]
    pub fn from_outcome(
        workspace: &omnifrons_app::WorkspaceRoot,
        target: &str,
        outcome: &PlanOutcome,
        provenance: &[omnifrons_domain::definition_create::ProvenanceEntry],
    ) -> Self {
        let outcome = match outcome {
            PlanOutcome::Planned(plan) => DefinitionCreatePreviewOutcomeDto::Planned {
                plan_id: plan.id.to_string(),
                workspace: plan.workspace.clone(),
                operations: plan.operations.iter().map(Into::into).collect(),
                notices: plan.notices.iter().map(Into::into).collect(),
                provenance: provenance
                    .iter()
                    .map(|entry| ProvenanceDto {
                        line: entry.line.clone(),
                        said: entry.said.clone(),
                    })
                    .collect(),
            },
            PlanOutcome::Refused(refusal) => DefinitionCreatePreviewOutcomeDto::Refused {
                code: refusal.code().to_string(),
                message: refusal.message().to_string(),
            },
        };
        Self::with(workspace, target, outcome)
    }

    /// The payload for answers that did not validate: nothing was planned.
    #[must_use]
    pub fn invalid(
        workspace: &omnifrons_app::WorkspaceRoot,
        target: &str,
        problems: &[omnifrons_domain::definition_create::AnswerError],
    ) -> Self {
        Self::with(
            workspace,
            target,
            DefinitionCreatePreviewOutcomeDto::Invalid {
                problems: problems.iter().map(Into::into).collect(),
            },
        )
    }

    fn with(
        workspace: &omnifrons_app::WorkspaceRoot,
        target: &str,
        outcome: DefinitionCreatePreviewOutcomeDto,
    ) -> Self {
        Self {
            schema: "omnifrons.definition-create-preview/1".to_string(),
            agent: display_agent_path(workspace.path(), target)
                .to_string_lossy()
                .into_owned(),
            outcome,
        }
    }
}

/// What a create apply did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum DefinitionCreateApplyOutcomeDto {
    Applied {
        plan_id: String,
        record: String,
        files: Vec<AppliedFileDto>,
    },
    #[serde(rename = "noop")]
    NoOp {
        plan_id: String,
    },
    Refused {
        code: String,
        message: String,
    },
    Invalid {
        problems: Vec<AnswerProblemDto>,
    },
}

/// `definition_create_apply`'s payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionCreateApplyDto {
    pub schema: String,
    pub agent: String,
    pub outcome: DefinitionCreateApplyOutcomeDto,
}

impl DefinitionCreateApplyDto {
    /// Builds the payload for `outcome`, applied at `target`.
    #[must_use]
    pub fn from_outcome(
        workspace: &omnifrons_app::WorkspaceRoot,
        target: &str,
        outcome: &ApplyOutcome,
    ) -> Self {
        let outcome = match DefinitionApplyDto::from_outcome(workspace, target, outcome).outcome {
            DefinitionApplyOutcomeDto::Applied {
                plan_id,
                record,
                files,
            } => DefinitionCreateApplyOutcomeDto::Applied {
                plan_id,
                record,
                files,
            },
            DefinitionApplyOutcomeDto::NoOp { plan_id } => {
                DefinitionCreateApplyOutcomeDto::NoOp { plan_id }
            }
            DefinitionApplyOutcomeDto::Refused { code, message } => {
                DefinitionCreateApplyOutcomeDto::Refused { code, message }
            }
        };
        Self::with(workspace, target, outcome)
    }

    /// The payload for answers that did not validate: nothing was applied.
    #[must_use]
    pub fn invalid(
        workspace: &omnifrons_app::WorkspaceRoot,
        target: &str,
        problems: &[omnifrons_domain::definition_create::AnswerError],
    ) -> Self {
        Self::with(
            workspace,
            target,
            DefinitionCreateApplyOutcomeDto::Invalid {
                problems: problems.iter().map(Into::into).collect(),
            },
        )
    }

    fn with(
        workspace: &omnifrons_app::WorkspaceRoot,
        target: &str,
        outcome: DefinitionCreateApplyOutcomeDto,
    ) -> Self {
        Self {
            schema: "omnifrons.definition-create-apply/1".to_string(),
            agent: display_agent_path(workspace.path(), target)
                .to_string_lossy()
                .into_owned(),
            outcome,
        }
    }
}

// -- Checkpoint-and-restart switching (same device) --

/// One reason a switch is `uncertain`: a condition its checkpoint could not
/// prove (`omnifrons_domain::switch_checkpoint::Unproven`), or a workspace
/// that changed between the stop and the restart, or a target an earlier,
/// interrupted restart may already have spawned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SwitchReasonTag {
    RunNotTerminal,
    DescendantsUnproven,
    InventoryIncomplete,
    WorkspaceChanged,
    PreviouslyStarted,
}

impl From<omnifrons_domain::switch_checkpoint::Unproven> for SwitchReasonTag {
    fn from(reason: omnifrons_domain::switch_checkpoint::Unproven) -> Self {
        use omnifrons_domain::switch_checkpoint::Unproven;
        match reason {
            Unproven::RunNotTerminal => Self::RunNotTerminal,
            Unproven::DescendantsUnproven => Self::DescendantsUnproven,
            Unproven::InventoryIncomplete => Self::InventoryIncomplete,
        }
    }
}

impl From<omnifrons_app::switch::SwitchReason> for SwitchReasonTag {
    fn from(reason: omnifrons_app::switch::SwitchReason) -> Self {
        use omnifrons_app::switch::SwitchReason;
        match reason {
            SwitchReason::Unproven(reason) => reason.into(),
            SwitchReason::WorkspaceChanged => Self::WorkspaceChanged,
            SwitchReason::PreviouslyStarted => Self::PreviouslyStarted,
        }
    }
}

/// Where the workspace walk could not see part of the tree
/// (`omnifrons_domain::switch_checkpoint::InventoryGapKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SwitchInventoryGapKindTag {
    DirectoryUnreadable,
    EntryUnreadable,
    NameNotUtf8,
    NameRefused,
    EntryCapReached,
    ByteBudgetReached,
    ExaminedBoundReached,
}

impl From<omnifrons_domain::switch_checkpoint::InventoryGapKind> for SwitchInventoryGapKindTag {
    fn from(kind: omnifrons_domain::switch_checkpoint::InventoryGapKind) -> Self {
        use omnifrons_domain::switch_checkpoint::InventoryGapKind;
        match kind {
            InventoryGapKind::DirectoryUnreadable => Self::DirectoryUnreadable,
            InventoryGapKind::EntryUnreadable => Self::EntryUnreadable,
            InventoryGapKind::NameNotUtf8 => Self::NameNotUtf8,
            InventoryGapKind::NameRefused => Self::NameRefused,
            InventoryGapKind::EntryCapReached => Self::EntryCapReached,
            InventoryGapKind::ByteBudgetReached => Self::ByteBudgetReached,
            InventoryGapKind::ExaminedBoundReached => Self::ExaminedBoundReached,
        }
    }
}

/// Why a prepare's inventory is incomplete: the first gap the walk met.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchInventoryGapDto {
    pub kind: SwitchInventoryGapKindTag,
    /// The root-relative entry or directory concerned, under the opaque
    /// `redacted/<sha256>` name the checkpoint gives a secret-shaped path;
    /// a directory for a name that cannot be shown. Never absolute.
    /// Omitted from the wire when the kind has none, or for the root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl From<&omnifrons_domain::switch_checkpoint::InventoryGap> for SwitchInventoryGapDto {
    fn from(gap: &omnifrons_domain::switch_checkpoint::InventoryGap) -> Self {
        Self {
            kind: gap.kind.into(),
            path: gap.path.as_ref().map(|path| path.as_str().to_string()),
        }
    }
}

/// A checkpoint's HTP-001-R1 handoff state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SwitchCheckpointStateTag {
    Prepared,
    Uncertain,
}

/// What became of a switch, as an HTP-001-R1 state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SwitchOutcomeTag {
    Claimed,
    Uncertain,
    Aborted,
}

impl From<omnifrons_app::switch::SwitchOutcome> for SwitchOutcomeTag {
    fn from(outcome: omnifrons_app::switch::SwitchOutcome) -> Self {
        use omnifrons_app::switch::SwitchOutcome;
        match outcome {
            SwitchOutcome::Claimed => Self::Claimed,
            SwitchOutcome::Uncertain => Self::Uncertain,
            SwitchOutcome::Aborted => Self::Aborted,
        }
    }
}

/// `switch_prepare`'s payload: the sealed checkpoint's opaque id, its
/// state, and the switch check for the target. No path: the checkpoint
/// itself stays in the app data directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchPrepareDto {
    pub schema: String,
    pub checkpoint_id: String,
    pub state: SwitchCheckpointStateTag,
    /// Every condition the checkpoint could not prove; empty when
    /// `state` is `prepared`.
    pub reasons: Vec<SwitchReasonTag>,
    /// The switch check for the target adapter, with its verdict's `line`
    /// and the definition reference the checkpoint carries.
    pub switch_check: DefinitionSwitchCheckDto,
    /// The UTF-8 bytes the startup brief adds ahead of the user's prompt
    /// at a restart over an unchanged workspace: for any prompt `p`, the
    /// target's prompt is this plus `p`'s own bytes long. A workspace
    /// changed by then can grow the brief, so the restart's own check
    /// stays the authority. Omitted from the wire when `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brief_bytes: Option<usize>,
    /// Why the checkpoint's inventory is incomplete, when the walk said:
    /// the first gap it met. Reported, never stored. Omitted from the wire
    /// when `None`: a complete inventory, or a cause not known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inventory_gap: Option<SwitchInventoryGapDto>,
}

impl SwitchPrepareDto {
    /// The payload for `prepared`.
    #[must_use]
    pub fn from_prepared(prepared: &omnifrons_app::switch::PreparedSwitch) -> Self {
        use omnifrons_domain::switch_checkpoint::CheckpointState;
        let (state, reasons) = match prepared.state() {
            CheckpointState::Prepared => (SwitchCheckpointStateTag::Prepared, Vec::new()),
            CheckpointState::Uncertain(reasons) => (
                SwitchCheckpointStateTag::Uncertain,
                reasons.into_iter().map(SwitchReasonTag::from).collect(),
            ),
        };
        Self {
            schema: "omnifrons.switch-prepare/1".to_string(),
            checkpoint_id: prepared.id.as_str().to_string(),
            state,
            reasons,
            switch_check: DefinitionSwitchCheckDto::from_check(
                &prepared.checkpoint.facts().target,
                &prepared.switch_check,
            ),
            brief_bytes: brief_bytes(prepared),
            inventory_gap: prepared
                .inventory_gap
                .as_ref()
                .map(SwitchInventoryGapDto::from),
        }
    }
}

/// What [`SwitchPrepareDto::brief_bytes`] holds: the brief a restart over
/// an unchanged workspace renders -- its inventory compared with itself,
/// as the restart compares it with the one it takes -- composed with an
/// empty prompt by the restart's own `compose_prompt`, so the separator
/// counts too. `None` only if that composition is refused.
fn brief_bytes(prepared: &omnifrons_app::switch::PreparedSwitch) -> Option<usize> {
    use omnifrons_domain::adapter::AgentPrompt;
    use omnifrons_domain::switch_brief::{compose_prompt, render_brief};
    let inventory = &prepared.checkpoint.facts().inventory;
    let brief = render_brief(
        &prepared.checkpoint,
        &prepared.sealed_digest,
        &inventory.compare(inventory),
    );
    let empty = AgentPrompt::new(String::new()).ok()?;
    compose_prompt(&brief, &empty)
        .ok()
        .map(|composed| composed.as_str().len())
}

/// How the workspace compares with the checkpoint's inventory. Counts
/// only: the changed names are in the startup brief, bounded there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum SwitchConsistencyDto {
    Consistent,
    Changed {
        added: usize,
        removed: usize,
        modified: usize,
    },
    Unproven,
}

impl From<&omnifrons_domain::switch_checkpoint::Consistency> for SwitchConsistencyDto {
    fn from(consistency: &omnifrons_domain::switch_checkpoint::Consistency) -> Self {
        use omnifrons_domain::switch_checkpoint::Consistency;
        match consistency {
            Consistency::Consistent => Self::Consistent,
            Consistency::Changed(changes) => Self::Changed {
                added: changes.added.len(),
                removed: changes.removed.len(),
                modified: changes.modified.len(),
            },
            Consistency::Unproven => Self::Unproven,
        }
    }
}

/// What `switch_restart` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum SwitchRestartResultDto {
    /// The plan is uncertain and `startAnyway` was false: nothing was
    /// spawned and no outcome was recorded, so the switch can still be
    /// started anyway or cancelled.
    NeedsReview,
    /// The target was spawned; follow `process` like any run.
    Started {
        outcome: SwitchOutcomeTag,
        process: ProcessIdDto,
    },
    /// The spawn failed with `error`; the switch is recorded `uncertain`.
    SpawnFailed {
        outcome: SwitchOutcomeTag,
        error: ShellError,
    },
}

/// `switch_restart`'s payload. `brief` is the startup brief exactly as the
/// target receives it ahead of the prompt: the brief capture (VP-S29).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchRestartDto {
    pub schema: String,
    pub checkpoint_id: String,
    pub brief: String,
    /// Why the plan is uncertain; empty when it is ready.
    pub reasons: Vec<SwitchReasonTag>,
    pub consistency: SwitchConsistencyDto,
    pub result: SwitchRestartResultDto,
}

impl SwitchRestartDto {
    /// The payload for `plan`, which ended in `result`.
    #[must_use]
    pub fn from_plan(
        plan: &omnifrons_app::switch::RestartPlan,
        result: SwitchRestartResultDto,
    ) -> Self {
        use omnifrons_app::switch::SwitchState;
        let reasons = match plan.state() {
            SwitchState::Ready => Vec::new(),
            SwitchState::Uncertain(reasons) => {
                reasons.iter().copied().map(SwitchReasonTag::from).collect()
            }
        };
        Self {
            schema: "omnifrons.switch-restart/1".to_string(),
            checkpoint_id: plan.id().as_str().to_string(),
            brief: plan.brief().to_string(),
            reasons,
            consistency: plan.consistency().into(),
            result,
        }
    }
}

/// `switch_cancel`'s payload: the outcome recorded, always `aborted`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchCancelDto {
    pub schema: String,
    pub checkpoint_id: String,
    pub outcome: SwitchOutcomeTag,
}

/// `switch_list_pending`'s payload: the switches with no outcome yet, newest
/// first, for the Switch section to offer to restart or cancel. A row
/// carries ids, adapters, the state and its reasons only: no path, no goal
/// text and no inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchPendingDto {
    pub schema: String,
    pub switches: Vec<SwitchPendingRowDto>,
}

impl SwitchPendingDto {
    /// The payload for `switches`.
    #[must_use]
    pub fn new(switches: Vec<SwitchPendingRowDto>) -> Self {
        Self {
            schema: "omnifrons.switch-pending/1".to_string(),
            switches,
        }
    }
}

/// One pending switch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum SwitchPendingRowDto {
    /// A checkpoint of the active project that opened. It can be restarted
    /// or cancelled.
    Readable {
        checkpoint_id: String,
        created_unix_seconds: u64,
        outgoing_adapter: String,
        target_adapter: String,
        state: SwitchCheckpointStateTag,
        /// Why the switch is uncertain; empty when `state` is `prepared`.
        /// `previously-started` is one of them, with `started` true.
        reasons: Vec<SwitchReasonTag>,
        /// Whether a started mark exists: the target may have run.
        started: bool,
    },
    /// A checkpoint that could not be read or verified: it can never be
    /// restarted. `code` is the error a restart of it answers
    /// (`checkpoint-store-unavailable`, `checkpoint-malformed` or
    /// `checkpoint-unverified`). `cancellable` says whether a cancel can
    /// conclude it: not when its outcome or started mark could not be read,
    /// as a cancel reads those first and fails the same way.
    Unreadable {
        checkpoint_id: String,
        code: ShellErrorCode,
        cancellable: bool,
    },
}

impl SwitchPendingRowDto {
    /// The row for a checkpoint that opened.
    #[must_use]
    pub fn readable(pending: &omnifrons_app::switch::PendingSwitch) -> Self {
        use omnifrons_app::switch::SwitchState;
        let (state, reasons) = match &pending.state {
            SwitchState::Ready => (SwitchCheckpointStateTag::Prepared, Vec::new()),
            SwitchState::Uncertain(reasons) => (
                SwitchCheckpointStateTag::Uncertain,
                reasons.iter().copied().map(SwitchReasonTag::from).collect(),
            ),
        };
        Self::Readable {
            checkpoint_id: pending.id.as_str().to_string(),
            created_unix_seconds: pending.created_unix_seconds,
            outgoing_adapter: pending.outgoing.as_str().to_string(),
            target_adapter: pending.target.as_str().to_string(),
            state,
            reasons,
            started: pending.started,
        }
    }

    /// The row for the checkpoint `checkpoint_id`, which failed with `code`
    /// and which a cancel can conclude when `cancellable`.
    #[must_use]
    pub fn unreadable(checkpoint_id: &str, code: ShellErrorCode, cancellable: bool) -> Self {
        Self::Unreadable {
            checkpoint_id: checkpoint_id.to_string(),
            code,
            cancellable,
        }
    }
}

// The portable-work handoff (`crate::ipc::handoff`). Every token is the
// domain's or the application's own `as_str`, so the wire and the
// manifest never disagree; the only paths are repository-relative ones
// (HTP-001-R18), and the claim's worktree, shown for display.

/// One manifest entry: its repository-relative path, where it came from
/// (`tracked`, or `untracked` once the user selected it, S3), its change
/// (`added`, `modified`, `deleted`, `type-change`) and, unless it is a
/// deletion, the candidate's content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffEntryDto {
    pub path: String,
    pub origin: &'static str,
    pub change: &'static str,
    /// The Git mode (`100644`, `100755`, `120000`, `160000`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<&'static str>,
    /// The blob, or a submodule pointer's commit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary: Option<bool>,
}

impl HandoffEntryDto {
    fn from_entry(entry: &omnifrons_domain::handoff::manifest::ManifestEntry) -> Self {
        let content = entry.content();
        Self {
            path: entry.path().as_str().to_string(),
            origin: entry.origin().as_str(),
            change: entry.kind().as_str(),
            mode: content.map(|content| content.mode.as_str()),
            object: content.map(|content| content.object.as_str().to_string()),
            size: content.map(|content| content.size),
            binary: content.map(|content| content.binary),
        }
    }
}

/// A manifest's entries as the preview groups them (S2): tracked
/// additions, modifications and type changes; deletions; and the
/// untracked files the user selected. Each list is by path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffChangesDto {
    pub tracked_changes: Vec<HandoffEntryDto>,
    pub deletions: Vec<HandoffEntryDto>,
    pub selected_untracked: Vec<HandoffEntryDto>,
}

impl HandoffChangesDto {
    /// `manifest`'s entries, grouped as
    /// `omnifrons_domain::handoff::candidate::Preview`'s
    /// `tracked_changes`, `deletions` and `selected_untracked` group them.
    #[must_use]
    pub fn from_manifest(manifest: &omnifrons_domain::handoff::manifest::Manifest) -> Self {
        use omnifrons_domain::handoff::manifest::{ChangeKind, Origin};
        let entries = manifest.entries();
        let pick = |keep: &dyn Fn(Origin, ChangeKind) -> bool| {
            entries
                .iter()
                .filter(|entry| keep(entry.origin(), entry.kind()))
                .map(HandoffEntryDto::from_entry)
                .collect()
        };
        Self {
            tracked_changes: pick(&|origin, kind| {
                origin == Origin::Tracked && kind != ChangeKind::Deleted
            }),
            deletions: pick(&|_, kind| kind == ChangeKind::Deleted),
            selected_untracked: pick(&|origin, _| origin == Origin::SelectedUntracked),
        }
    }
}

/// A path left out of the candidate, with its class (`ignored`, `outbox`,
/// `product-directory`, `untracked-not-selected`, `binary-not-selected`,
/// `special-file`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffExclusionDto {
    pub path: String,
    pub class: &'static str,
}

/// One reason a path blocks approval (S4): `nested-repository`,
/// `dirty-submodule`, `unreachable-submodule-pointer`,
/// `symlink-escapes-root`, `symlink-target-not-included`, `lfs`,
/// `filter`, `oversized` (with `size` and `limit`), `suspected-secret`
/// (with the `rule` that matched: a credential path rule or
/// `secret-shaped-content`), `content-not-scanned`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffBlockReasonDto {
    pub reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
}

impl From<omnifrons_domain::handoff::candidate::PathBlockReason> for HandoffBlockReasonDto {
    fn from(reason: omnifrons_domain::handoff::candidate::PathBlockReason) -> Self {
        use omnifrons_domain::handoff::candidate::PathBlockReason;
        let (rule, size, limit) = match reason {
            PathBlockReason::Oversized { size, limit } => (None, Some(size), Some(limit)),
            PathBlockReason::SuspectedSecret(rule) => (Some(rule.as_str()), None, None),
            _ => (None, None, None),
        };
        Self {
            reason: reason.as_str(),
            rule,
            size,
            limit,
        }
    }
}

/// A path that blocks approval, with every reason (never empty).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffPathBlockDto {
    pub path: String,
    pub reasons: Vec<HandoffBlockReasonDto>,
}

/// A block on the whole repository: `no-head`, `no-upstream`,
/// `divergent-state` (with its `state`: `merge`, `rebase`, `cherry-pick`,
/// `revert`, `bisect`, `conflicted-index`) or `unrepresentable-paths`
/// (with their `count`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffRepositoryBlockDto {
    pub block: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
}

impl From<omnifrons_domain::handoff::candidate::RepositoryBlock> for HandoffRepositoryBlockDto {
    fn from(block: omnifrons_domain::handoff::candidate::RepositoryBlock) -> Self {
        use omnifrons_domain::handoff::candidate::RepositoryBlock;
        let (state, count) = match block {
            RepositoryBlock::Divergent(state) => (Some(state.as_str()), None),
            RepositoryBlock::UnrepresentablePaths { count } => (None, Some(count)),
            RepositoryBlock::NoHead | RepositoryBlock::NoUpstream => (None, None),
        };
        Self {
            block: block.as_str(),
            state,
            count,
        }
    }
}

/// The preview the user approves (S2): the candidate's base, tree and
/// manifest digest (absent when no candidate could be built), every
/// change, and every exclusion and block, each path in exactly one place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffPreviewDto {
    pub handoff_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tree: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest_digest: Option<String>,
    #[serde(flatten)]
    pub changes: HandoffChangesDto,
    pub exclusions: Vec<HandoffExclusionDto>,
    pub path_blocks: Vec<HandoffPathBlockDto>,
    pub repository_blocks: Vec<HandoffRepositoryBlockDto>,
    /// Whether any block remains: approval is refused while it does.
    pub blocked: bool,
}

impl HandoffPreviewDto {
    /// The wire form of `preview`.
    #[must_use]
    pub fn from_preview(preview: &omnifrons_domain::handoff::candidate::Preview) -> Self {
        let manifest = preview.manifest();
        Self {
            handoff_id: preview.handoff().as_str().to_string(),
            base: manifest.map(|manifest| manifest.base().as_str().to_string()),
            tree: manifest.map(|manifest| manifest.tree().as_str().to_string()),
            manifest_digest: preview
                .manifest_digest()
                .map(omnifrons_domain::handoff::ids::ManifestDigest::to_hex),
            changes: HandoffChangesDto {
                tracked_changes: preview
                    .tracked_changes()
                    .map(HandoffEntryDto::from_entry)
                    .collect(),
                deletions: preview
                    .deletions()
                    .map(HandoffEntryDto::from_entry)
                    .collect(),
                selected_untracked: preview
                    .selected_untracked()
                    .map(HandoffEntryDto::from_entry)
                    .collect(),
            },
            exclusions: preview
                .exclusions()
                .iter()
                .map(|exclusion| HandoffExclusionDto {
                    path: exclusion.path.as_str().to_string(),
                    class: exclusion.class.as_str(),
                })
                .collect(),
            path_blocks: preview
                .path_blocks()
                .iter()
                .map(|block| HandoffPathBlockDto {
                    path: block.path.as_str().to_string(),
                    reasons: block.reasons.iter().copied().map(Into::into).collect(),
                })
                .collect(),
            repository_blocks: preview
                .repository_blocks()
                .iter()
                .copied()
                .map(Into::into)
                .collect(),
            blocked: preview.is_blocked(),
        }
    }
}

/// `handoff_prepare`'s payload: the preview, the remote it would publish
/// to (the branch's upstream, S5), and whether a record was stored (only
/// a built candidate is; `handoff_approve` needs one).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffPrepareDto {
    pub schema: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    pub recorded: bool,
    /// The task the panel prefills: the outgoing run's prompt, unchecked,
    /// or `null` when there was no run or no prompt (S4).
    pub task: Option<String>,
    pub preview: HandoffPreviewDto,
    /// RSP-001-R9, sender side: this device's memory is
    /// `publication-pending`, so the panel proposes "publish memory first".
    /// A proposal, never a block: the prepare is answered either way.
    /// Absent when false, so the wire form is unchanged.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub publish_memory_first: bool,
}

impl HandoffPrepareDto {
    /// `self` with the task prefill `task`.
    #[must_use]
    pub fn with_task(self, task: Option<String>) -> Self {
        Self { task, ..self }
    }

    /// `self` with the memory proposal set.
    #[must_use]
    pub fn with_memory_proposal(self, publish_memory_first: bool) -> Self {
        Self {
            publish_memory_first,
            ..self
        }
    }

    /// The wire form of `prepared`.
    #[must_use]
    pub fn from_prepared(prepared: &omnifrons_app::handoff::Prepared) -> Self {
        Self {
            schema: "omnifrons.handoff-prepare/1".to_string(),
            remote: prepared.remote.clone(),
            recorded: prepared.recorded,
            task: None,
            preview: HandoffPreviewDto::from_preview(&prepared.preview),
            publish_memory_first: false,
        }
    }
}

/// `handoff_approve`'s payload: what the approval binds (S2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffApproveDto {
    pub schema: String,
    pub handoff_id: String,
    pub base: String,
    pub tree: String,
    pub manifest_digest: String,
}

impl HandoffApproveDto {
    /// The wire form of `binding`.
    #[must_use]
    pub fn from_binding(binding: &omnifrons_domain::handoff::candidate::ApprovalBinding) -> Self {
        Self {
            schema: "omnifrons.handoff-approve/1".to_string(),
            handoff_id: binding.handoff().as_str().to_string(),
            base: binding.base().as_str().to_string(),
            tree: binding.tree().as_str().to_string(),
            manifest_digest: binding.manifest().to_hex(),
        }
    }
}

/// One consent-requiring Git configuration entry (S6), display-safe:
/// where it came from, its key and value redacted, and its class
/// (`execution-capable` or `security-relevant`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffConfigFindingDto {
    pub scope: String,
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub class: &'static str,
}

/// What the user consents to before Git reaches a remote (S6): the
/// remote, its URL with any credential redacted, every finding, and the
/// digest `handoff_consent_grant` takes back, so a configuration changed
/// in between is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffConsentDto {
    pub remote: String,
    pub url: String,
    pub findings: Vec<HandoffConfigFindingDto>,
    pub digest: String,
}

impl HandoffConsentDto {
    /// The wire form of `request`.
    #[must_use]
    pub fn from_request(request: &omnifrons_app::handoff::ConsentRequest) -> Self {
        Self {
            remote: request.remote.clone(),
            url: request.url.clone(),
            findings: request
                .findings
                .iter()
                .map(|finding| HandoffConfigFindingDto {
                    scope: finding.scope.clone(),
                    key: finding.key.clone(),
                    value: finding.value.clone(),
                    class: if finding.execution_capable {
                        "execution-capable"
                    } else {
                        "security-relevant"
                    },
                })
                .collect(),
            digest: request.digest.to_hex(),
        }
    }
}

/// `handoff_consent_check`'s payload: `granted` for the upstream remote's
/// current configuration, or the request to show when it is not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffConsentCheckDto {
    pub schema: String,
    pub remote: String,
    pub granted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consent: Option<HandoffConsentDto>,
}

impl HandoffConsentCheckDto {
    /// The wire form of `check`.
    #[must_use]
    pub fn from_check(check: &omnifrons_app::handoff::ConsentCheck) -> Self {
        use omnifrons_app::handoff::ConsentCheck;
        let (remote, consent) = match check {
            ConsentCheck::Granted { remote } => (remote.clone(), None),
            ConsentCheck::Needed(request) => (
                request.remote.clone(),
                Some(HandoffConsentDto::from_request(request)),
            ),
        };
        Self {
            schema: "omnifrons.handoff-consent-check/1".to_string(),
            remote,
            granted: consent.is_none(),
            consent,
        }
    }
}

/// `handoff_consent_grant`'s payload: the remote now consented to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffConsentGrantDto {
    pub schema: String,
    pub remote: String,
}

/// `handoff_confirm_public_remote`'s payload (HTP-001-R17).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffConfirmDto {
    pub schema: String,
    pub handoff_id: String,
}

/// `handoff_publish`'s payload: the managed ref, the handoff commit, and
/// the state, `published-unverified`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffPublishDto {
    pub schema: String,
    pub handoff_id: String,
    pub managed_ref: String,
    pub commit: String,
    pub state: &'static str,
}

impl HandoffPublishDto {
    /// The wire form of `published`.
    #[must_use]
    pub fn from_published(published: &omnifrons_app::handoff::Published) -> Self {
        Self {
            schema: "omnifrons.handoff-publish/1".to_string(),
            handoff_id: published.handoff.as_str().to_string(),
            managed_ref: published.managed_ref.to_string(),
            commit: published.commit.as_str().to_string(),
            state: published.state.as_str(),
        }
    }
}

/// What a cancel did with one ref: `deleted`, `absent` (never created or
/// already gone) or `not-at-expected` (left alone).
#[must_use]
pub const fn handoff_ref_cleanup_token(
    cleanup: &omnifrons_app::handoff::RefCleanup,
) -> &'static str {
    use omnifrons_app::handoff::RefCleanup;
    match cleanup {
        RefCleanup::Deleted => "deleted",
        RefCleanup::Absent => "absent",
        RefCleanup::NotAtExpected => "not-at-expected",
    }
}

/// `handoff_cancel`'s payload: what became of the local and the remote
/// managed ref, and the state, `aborted`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffCancelDto {
    pub schema: String,
    pub handoff_id: String,
    pub local_ref: &'static str,
    pub remote_ref: &'static str,
    pub state: &'static str,
}

impl HandoffCancelDto {
    /// The wire form of `cancelled`, for `handoff`.
    #[must_use]
    pub fn from_cancelled(
        handoff: &omnifrons_domain::handoff::ids::HandoffId,
        cancelled: &omnifrons_app::handoff::Cancelled,
    ) -> Self {
        Self {
            schema: "omnifrons.handoff-cancel/1".to_string(),
            handoff_id: handoff.as_str().to_string(),
            local_ref: handoff_ref_cleanup_token(&cancelled.local_ref),
            remote_ref: handoff_ref_cleanup_token(&cancelled.remote_ref),
            state: omnifrons_domain::handoff::state::HandoffState::Aborted.as_str(),
        }
    }
}

/// One handoff this device prepared, or a sent record this version cannot
/// use. A `sent` row holds its managed ref, its state (terminal ones
/// included), why it is `uncertain`, its commit once created, and when it
/// was prepared. An `unreadable` row holds the handoff id and the `reason`
/// (`record-unreadable` when what the store holds is not valid,
/// `store-unavailable` when the store failed to read it right now); it
/// offers no action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum HandoffSentDto {
    Sent {
        handoff_id: String,
        agent: String,
        managed_ref: String,
        state: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<&'static str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        commit: Option<String>,
        created_unix_seconds: u64,
    },
    Unreadable {
        handoff_id: String,
        reason: &'static str,
    },
}

/// `handoff_list_sent`'s payload: this project's sent handoffs, ascending.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffSentListDto {
    pub schema: String,
    pub handoffs: Vec<HandoffSentDto>,
}

impl HandoffSentListDto {
    /// The wire form of `sent`.
    #[must_use]
    pub fn from_sent(sent: &[omnifrons_app::handoff::SentItem]) -> Self {
        use omnifrons_app::handoff::SentItem;
        use omnifrons_domain::handoff::ids::ManagedRef;
        Self {
            schema: "omnifrons.handoff-sent/1".to_string(),
            handoffs: sent
                .iter()
                .map(|item| match item {
                    SentItem::Ready(summary) => HandoffSentDto::Sent {
                        handoff_id: summary.handoff.as_str().to_string(),
                        agent: summary.agent.as_str().to_string(),
                        managed_ref: ManagedRef::new(
                            summary.agent.clone(),
                            summary.handoff.clone(),
                        )
                        .to_string(),
                        state: summary.state.as_str(),
                        reason: summary
                            .reason
                            .map(omnifrons_app::handoff::UncertainReason::as_str),
                        commit: summary
                            .commit
                            .as_ref()
                            .map(|commit| commit.as_str().to_string()),
                        created_unix_seconds: summary.created_unix_seconds,
                    },
                    SentItem::Unreadable(entry) => HandoffSentDto::Unreadable {
                        handoff_id: entry.handoff.as_str().to_string(),
                        reason: entry.reason.as_str(),
                    },
                })
                .collect(),
        }
    }
}

/// One handoff ref the upstream remote advertises: its managed ref and
/// components, its commit, when it was prepared, whether it is past the
/// 7-day cleanup age (S8), and this device's state for it once previewed.
/// A handoff whose received record this version cannot use has no `received`
/// and an `unreadable` reason (`record-unreadable`, or `store-unavailable`:
/// the store failed to read it right now); the only action on the record is
/// `handoff_discard_unreadable`, which the store refuses for
/// `store-unavailable`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffRemoteDto {
    pub managed_ref: String,
    pub agent: String,
    pub handoff_id: String,
    pub commit: String,
    pub created_unix_seconds: u64,
    pub stale: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub received: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unreadable: Option<&'static str>,
}

/// `handoff_list_remote`'s payload: the remote listed, its handoff refs
/// by name, and how many refs under the namespace are not managed refs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffRemoteListDto {
    pub schema: String,
    pub remote: String,
    pub handoffs: Vec<HandoffRemoteDto>,
    pub unrecognized: usize,
}

impl HandoffRemoteListDto {
    /// The wire form of `listing`.
    #[must_use]
    pub fn from_listing(listing: &omnifrons_app::handoff::RemoteListing) -> Self {
        Self {
            schema: "omnifrons.handoff-remote/1".to_string(),
            remote: listing.remote.clone(),
            handoffs: listing
                .handoffs
                .iter()
                .map(|handoff| HandoffRemoteDto {
                    managed_ref: handoff.managed_ref.to_string(),
                    agent: handoff.managed_ref.agent().as_str().to_string(),
                    handoff_id: handoff.managed_ref.handoff().as_str().to_string(),
                    commit: handoff.commit.as_str().to_string(),
                    created_unix_seconds: handoff.created_unix_seconds,
                    stale: handoff.stale,
                    received: handoff
                        .received
                        .map(omnifrons_domain::handoff::state::HandoffState::as_str),
                    unreadable: handoff
                        .unreadable
                        .map(omnifrons_app::handoff::UnreadableReason::as_str),
                })
                .collect(),
            unrecognized: listing.unrecognized,
        }
    }
}

/// `handoff_receive_preview`'s payload: a validated handoff before any
/// change to the checkout (S7; HTP-001-R4). `project` is the root commits,
/// comma-separated; `remote` and `remoteUrl` (any credential redacted)
/// tell forks apart (S9). `state` is `published-unverified` on first
/// contact (HTP-001-R10), or how an earlier claim ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffReceivePreviewDto {
    pub schema: String,
    pub handoff_id: String,
    pub agent: String,
    pub managed_ref: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub predecessor: Option<String>,
    pub project: String,
    pub remote: String,
    pub remote_url: String,
    pub base: String,
    pub commit: String,
    pub manifest_digest: String,
    #[serde(flatten)]
    pub changes: HandoffChangesDto,
    /// The state vector; `null` for a 1.0 handoff, which carries no task
    /// and cannot be resumed.
    pub vector: Option<HandoffVectorDto>,
    pub state: &'static str,
}

/// A received handoff's state vector (envelope 1.1 and 1.2; S4, S5): the
/// task the sender approved (checked again here), the source adapter with
/// how its last run ended (`none`, `exited`, `exited:<code>` or `killed`),
/// and the memory plane.
///
/// `memoryState` and `memoryReason` are the legacy records, always
/// `uncertain` with `no-sync-profile`. From envelope 1.2 the source device
/// may also have observed its memory: the optional `memoryObservedState`,
/// `memoryObservedReason` and, only for `current`, `memoryWatermark` carry
/// that observation. All three are absent for a plane that was not observed
/// (envelope 1.0 and 1.1), so that wire form is unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffVectorDto {
    pub task: Option<String>,
    pub adapter: String,
    pub run: String,
    pub memory_state: &'static str,
    pub memory_reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_observed_state: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_observed_reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_watermark: Option<String>,
}

impl HandoffVectorDto {
    /// The wire form of `vector`.
    #[must_use]
    pub fn from_vector(vector: &omnifrons_domain::handoff::vector::StateVector) -> Self {
        Self {
            task: vector.task.as_ref().map(|task| task.as_str().to_string()),
            adapter: vector.runtime.adapter.as_str().to_string(),
            run: vector.runtime.run.as_token(),
            memory_state: vector.memory.state(),
            memory_reason: vector.memory.reason(),
            memory_observed_state: vector.memory.observed().map(|seen| seen.state().as_str()),
            memory_observed_reason: vector.memory.observed().map(|seen| seen.reason().as_str()),
            memory_watermark: vector
                .memory
                .observed()
                .and_then(|seen| seen.watermark())
                .map(|chunk| chunk.as_str().to_string()),
        }
    }
}

impl HandoffReceivePreviewDto {
    /// The wire form of `preview`.
    #[must_use]
    pub fn from_preview(preview: &omnifrons_app::handoff::ReceivePreview) -> Self {
        use omnifrons_domain::handoff::ids::ManagedRef;
        Self {
            schema: "omnifrons.handoff-receive-preview/1".to_string(),
            handoff_id: preview.handoff.as_str().to_string(),
            agent: preview.agent.as_str().to_string(),
            managed_ref: ManagedRef::new(preview.agent.clone(), preview.handoff.clone())
                .to_string(),
            predecessor: preview
                .predecessor
                .as_ref()
                .map(|predecessor| predecessor.as_str().to_string()),
            project: preview.project.to_string(),
            remote: preview.remote.clone(),
            remote_url: preview.remote_url.clone(),
            base: preview.base.as_str().to_string(),
            commit: preview.commit.as_str().to_string(),
            manifest_digest: preview.manifest_digest.to_hex(),
            changes: HandoffChangesDto::from_manifest(&preview.manifest),
            vector: preview.vector.as_ref().map(HandoffVectorDto::from_vector),
            state: preview.state.as_str(),
        }
    }
}

/// `handoff_claim`'s payload: the new worktree, detached at the handoff
/// commit, and the state, `claimed`. `worktree_display_path` is the
/// worktree's filesystem path, for display only, like
/// [`WorkspaceDto::display_path`]: the user works in that directory (S7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffClaimDto {
    pub schema: String,
    pub handoff_id: String,
    pub worktree_display_path: String,
    pub state: &'static str,
}

/// One handoff this device claimed, or a claimed record this version
/// cannot use. A `claimed` row holds its managed ref, the worktree the
/// claim created (`worktree_display_path`, for display only, like the
/// claim's), whether that worktree is still there, and what its resume has
/// come to. `resume` is `starting`, `claimed`, `uncertain` or `aborted`;
/// `released` while a released resume has not been started again; and an
/// explicit `null` for a handoff never resumed. `created_unix_seconds` is
/// when it was prepared, from its id. An `unreadable` row holds the
/// handoff id and the `reason` (`record-unreadable`,
/// `worktree-not-recorded`, or `store-unavailable`: the store failed to read
/// it right now); the only action on it is `handoff_discard_unreadable`,
/// which moves its record aside, and the store refuses it for
/// `store-unavailable`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum HandoffClaimedDto {
    Claimed {
        handoff_id: String,
        agent: String,
        managed_ref: String,
        worktree_display_path: String,
        worktree_present: bool,
        resume: Option<&'static str>,
        /// How many times an `uncertain` resume was released.
        releases: u32,
        /// What the last release cleared (`starting` or `uncertain`), or `null`.
        previous_resume: Option<&'static str>,
        /// Whether the claimed commit carries a resume vector: `true`,
        /// `false` (a 1.0 handoff, which cannot resume), or `null` when it
        /// could not be read.
        carries_vector: Option<bool>,
        created_unix_seconds: u64,
    },
    /// A claim that began on this device and did not finish. It is never a
    /// claimed handoff: `state` is always `uncertain` with the `reason` the
    /// record names or `claim-raced`, and `recorded_state` is what the
    /// record says (`published-unverified` for a claim stopped before it was
    /// journaled further, or `uncertain`).
    Interrupted {
        handoff_id: String,
        agent: String,
        managed_ref: String,
        worktree_display_path: String,
        worktree_present: bool,
        state: &'static str,
        reason: &'static str,
        recorded_state: &'static str,
        created_unix_seconds: u64,
    },
    Unreadable {
        handoff_id: String,
        reason: &'static str,
    },
}

/// `handoff_list_claimed`'s payload: this project's claimed handoffs,
/// ascending.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffClaimedListDto {
    pub schema: String,
    pub handoffs: Vec<HandoffClaimedDto>,
}

impl HandoffClaimedListDto {
    /// The wire form of `claimed`.
    #[must_use]
    pub fn from_claimed(claimed: &[omnifrons_app::handoff::ClaimedItem]) -> Self {
        use omnifrons_app::handoff::ClaimedItem;
        use omnifrons_domain::handoff::ids::ManagedRef;
        Self {
            schema: "omnifrons.handoff-claimed/1".to_string(),
            handoffs: claimed
                .iter()
                .map(|item| match item {
                    ClaimedItem::Ready(summary) => HandoffClaimedDto::Claimed {
                        handoff_id: summary.handoff.as_str().to_string(),
                        agent: summary.agent.as_str().to_string(),
                        managed_ref: ManagedRef::new(
                            summary.agent.clone(),
                            summary.handoff.clone(),
                        )
                        .to_string(),
                        worktree_display_path: summary.worktree.to_string_lossy().into_owned(),
                        worktree_present: summary.worktree_present,
                        resume: summary
                            .resume
                            .map(omnifrons_app::handoff::record::ResumeMark::as_str)
                            .or(summary.released.map(|_| "released")),
                        releases: summary.released.map_or(0, |released| released.count),
                        previous_resume: summary
                            .released
                            .map(|released| released.previous.as_str()),
                        carries_vector: summary.carries_vector,
                        created_unix_seconds: summary.created_unix_seconds,
                    },
                    ClaimedItem::Interrupted(claim) => HandoffClaimedDto::Interrupted {
                        handoff_id: claim.handoff.as_str().to_string(),
                        agent: claim.agent.as_str().to_string(),
                        managed_ref: ManagedRef::new(claim.agent.clone(), claim.handoff.clone())
                            .to_string(),
                        worktree_display_path: claim.worktree.to_string_lossy().into_owned(),
                        worktree_present: claim.worktree_present,
                        state: omnifrons_domain::handoff::state::HandoffState::Uncertain.as_str(),
                        reason: claim.reason.as_str(),
                        recorded_state: claim.recorded.as_str(),
                        created_unix_seconds: claim.created_unix_seconds,
                    },
                    ClaimedItem::Unreadable(entry) => HandoffClaimedDto::Unreadable {
                        handoff_id: entry.handoff.as_str().to_string(),
                        reason: entry.reason.as_str(),
                    },
                })
                .collect(),
        }
    }
}

/// `handoff_resume_release_preview`'s payload: what releasing an
/// `uncertain` resume would clear and the worktree as it is now. `head` and
/// `changed` go back with the release, which refuses a worktree that
/// differs (`worktree_digest`). `worktree_display_path` is for display only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffResumeReleasePreviewDto {
    pub schema: String,
    pub handoff_id: String,
    pub worktree_display_path: String,
    pub head: String,
    /// Whether the worktree holds changes, for display.
    pub changed: bool,
    /// A digest of the worktree's commit and status entries; goes back
    /// with the release, which refuses a worktree whose digest differs.
    pub worktree_digest: String,
    /// `starting` or `uncertain`: the mark the release would clear.
    pub previous: &'static str,
    /// How many releases already happened.
    pub releases: u32,
}

impl HandoffResumeReleasePreviewDto {
    /// The wire form of `view`.
    #[must_use]
    pub fn from_view(view: &omnifrons_app::handoff::ReleaseView) -> Self {
        Self {
            schema: "omnifrons.handoff-resume-release-preview/1".to_string(),
            handoff_id: view.handoff.as_str().to_string(),
            worktree_display_path: view.worktree.to_string_lossy().into_owned(),
            head: view.head.as_str().to_string(),
            changed: view.changed,
            worktree_digest: view.state.to_hex(),
            previous: view.mark.as_str(),
            releases: view.releases,
        }
    }
}

/// `handoff_resume_release`'s payload: the release was recorded. `previous`
/// is the mark it cleared, which the record keeps, and `releases` how many
/// releases the handoff has had, this one included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffResumeReleaseDto {
    pub schema: String,
    pub handoff_id: String,
    pub previous: &'static str,
    pub releases: u32,
}

impl HandoffResumeReleaseDto {
    /// The wire form of `released` for `handoff`.
    #[must_use]
    pub fn from_release(
        handoff: &omnifrons_domain::handoff::ids::HandoffId,
        released: omnifrons_app::handoff::record::ResumeRelease,
    ) -> Self {
        Self {
            schema: "omnifrons.handoff-resume-release/1".to_string(),
            handoff_id: handoff.as_str().to_string(),
            previous: released.previous.as_str(),
            releases: released.count,
        }
    }
}

/// `handoff_resume_prepare`'s payload: what the user approves before the
/// claimed worktree becomes the active workspace and the target starts
/// there. `brief` is the startup brief exactly as the target would receive
/// it ahead of the prompt; `vector.memory*` says the memory did not travel.
/// `worktree_display_path` is for display only, like the claim's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffResumePrepareDto {
    pub schema: String,
    pub handoff_id: String,
    pub worktree_display_path: String,
    /// Approving makes the worktree the active workspace and the current
    /// one stops being active: always `true`.
    pub changes_active_workspace: bool,
    pub target_adapter: String,
    pub vector: HandoffVectorDto,
    /// `unchanged`, `moved` or `changed`: what the worktree shows now.
    pub condition: &'static str,
    /// Why the resume would be uncertain; empty when it is ready.
    pub reasons: Vec<&'static str>,
    pub switch_check: DefinitionSwitchCheckDto,
    pub brief: String,
}

impl HandoffResumePrepareDto {
    /// The wire form of `preview` for `target`.
    #[must_use]
    pub fn from_preview(
        preview: &omnifrons_app::handoff::ResumePreview,
        target: &omnifrons_domain::adapter::AdapterId,
    ) -> Self {
        Self {
            schema: "omnifrons.handoff-resume-prepare/1".to_string(),
            handoff_id: preview.handoff.as_str().to_string(),
            worktree_display_path: preview.worktree.to_string_lossy().into_owned(),
            changes_active_workspace: true,
            target_adapter: target.as_str().to_string(),
            vector: HandoffVectorDto::from_vector(&preview.vector),
            condition: resume_condition(preview.condition),
            reasons: preview.condition.risk().into_iter().collect(),
            switch_check: DefinitionSwitchCheckDto::from_check(target, &preview.switch_check),
            brief: preview.brief.clone(),
        }
    }
}

/// The wire token of a worktree's condition.
const fn resume_condition(
    condition: omnifrons_domain::switch_brief::WorktreeCondition,
) -> &'static str {
    use omnifrons_domain::switch_brief::WorktreeCondition;
    match condition {
        WorktreeCondition::Unchanged => "unchanged",
        WorktreeCondition::Moved => "moved",
        WorktreeCondition::Changed => "changed",
    }
}

/// What `handoff_resume_start` did with the spawn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum HandoffResumeResultDto {
    /// The plan is uncertain and `startAnyway` was false: nothing changed,
    /// nothing was spawned, nothing was recorded.
    NeedsReview,
    /// The target was spawned in the claimed worktree; follow `process`.
    Started {
        outcome: SwitchOutcomeTag,
        process: ProcessIdDto,
    },
    /// The spawn failed after a process may have existed; the resume is
    /// recorded `uncertain`.
    SpawnFailed {
        outcome: SwitchOutcomeTag,
        error: ShellError,
    },
    /// The spawn failed before any process existed (a stale approval, an
    /// unavailable adapter): nothing was recorded and the resume is open.
    /// The claimed worktree stays the active workspace, so a retry works
    /// from it.
    NotStarted { error: ShellError },
}

/// `handoff_resume_start`'s payload. `workspace` is the active workspace
/// after the step: the claimed worktree, once it was activated (`null`
/// when the plan was held for review and nothing changed). `result` is the
/// switch restart's own: held for review, started, or a failed spawn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffResumeStartDto {
    pub schema: String,
    pub handoff_id: String,
    /// The startup brief exactly as the target receives it ahead of the prompt.
    pub brief: String,
    /// Why the plan is uncertain; empty when it is ready.
    pub reasons: Vec<&'static str>,
    pub condition: &'static str,
    pub workspace: Option<WorkspaceDto>,
    pub result: HandoffResumeResultDto,
}

impl HandoffResumeStartDto {
    /// The payload for `plan`, which ended in `result` over `workspace`.
    #[must_use]
    pub fn from_plan(
        plan: &omnifrons_app::handoff::ResumePlan,
        workspace: Option<WorkspaceDto>,
        result: HandoffResumeResultDto,
    ) -> Self {
        Self {
            schema: "omnifrons.handoff-resume-start/1".to_string(),
            handoff_id: plan.handoff().as_str().to_string(),
            brief: plan.brief().to_string(),
            reasons: plan.condition().risk().into_iter().collect(),
            condition: resume_condition(plan.condition()),
            workspace,
            result,
        }
    }
}

/// `handoff_resume_cancel`'s payload: the outcome recorded, always `aborted`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffResumeCancelDto {
    pub schema: String,
    pub handoff_id: String,
    pub outcome: SwitchOutcomeTag,
}

/// The `schema` of [`HandoffDiscardDto`], shared by the command and its
/// tests so the literal is spelled once.
pub const HANDOFF_DISCARD_SCHEMA: &str = "omnifrons.handoff-discard/1";

/// `handoff_discard_unreadable`'s payload: the handoff whose record and
/// marker were set aside.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffDiscardDto {
    pub schema: String,
    pub handoff_id: String,
}

/// `handoff_cleanup_stale`'s payload: `deleted`, or `not-at-expected`
/// when the ref was gone or elsewhere and nothing was deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffCleanupDto {
    pub schema: String,
    pub managed_ref: String,
    pub result: &'static str,
}

#[cfg(test)]
mod tests {
    use super::{
        AdapterDescriptorDto, ApprovalDto, ApprovalIdDto, ApprovalStatusTag, CandidateIdDto,
        EvidenceDto, ExecutablePresenceTag, HarnessFrame, HarnessKindDto, PlatformEvidenceDto,
        ProbeResultDto, ProcessIdDto, ProcessStatusDto, ProcessTerminalStateDto,
        ProcessTerminalStateTag, PromptChannelDto, ScopeModeDto, ShellError, ShellErrorCode,
        ShellErrorDetail, TransportClassDto, WorkspaceDto,
    };

    use omnifrons_domain::executable::Sha256Digest;

    fn json(value: &impl serde::Serialize) -> serde_json::Value {
        serde_json::to_value(value).expect("serialization must succeed")
    }

    #[test]
    fn harness_kind_dto_deserializes_from_tagged_objects() {
        let demo_lines: HarnessKindDto =
            serde_json::from_str(r#"{"type":"demo-lines","rateHz":10,"lines":5}"#)
                .expect("demo-lines must deserialize");
        assert_eq!(
            demo_lines,
            HarnessKindDto::DemoLines {
                rate_hz: 10,
                lines: 5
            }
        );

        let ignores_sigterm: HarnessKindDto =
            serde_json::from_str(r#"{"type":"demo-ignores-sigterm","rateHz":20,"lines":10}"#)
                .expect("demo-ignores-sigterm must deserialize");
        assert_eq!(
            ignores_sigterm,
            HarnessKindDto::DemoIgnoresSigterm {
                rate_hz: 20,
                lines: 10
            }
        );

        let approved: HarnessKindDto =
            serde_json::from_str(r#"{"type":"approved","approvalId":"000000000000002a"}"#)
                .expect("approved must deserialize");
        assert_eq!(
            approved,
            HarnessKindDto::Approved {
                approval_id: ApprovalIdDto(42)
            }
        );
    }

    /// R1-006 / R3-010: an unrecognized `type` tag must be rejected, not
    /// silently coerced into some default variant.
    #[test]
    fn harness_kind_dto_rejects_an_unknown_type_tag() {
        let result: Result<HarnessKindDto, _> =
            serde_json::from_str(r#"{"type":"not-a-real-kind","rateHz":10,"lines":5}"#);
        assert!(
            result.is_err(),
            "an unrecognized type tag must be rejected, got {result:?}"
        );
    }

    /// R1-006 / R3-010: `approved` without its required `approvalId`
    /// field must be rejected, not default to some placeholder id.
    #[test]
    fn harness_kind_dto_rejects_approved_missing_approval_id() {
        let result: Result<HarnessKindDto, _> = serde_json::from_str(r#"{"type":"approved"}"#);
        assert!(
            result.is_err(),
            "approved with no approvalId must be rejected, got {result:?}"
        );
    }

    /// R1-006 / R3-010: `#[serde(deny_unknown_fields)]` on `HarnessKindDto`
    /// means an extra, unexpected field on any variant is rejected too --
    /// serde's own default (silently ignoring an unknown field) would
    /// otherwise let a caller send e.g. `approved` with a stray `rateHz`
    /// and have it silently dropped rather than surfaced.
    #[test]
    fn harness_kind_dto_rejects_an_extra_field_on_approved() {
        let result: Result<HarnessKindDto, _> = serde_json::from_str(
            r#"{"type":"approved","approvalId":"000000000000002a","rateHz":10}"#,
        );
        assert!(
            result.is_err(),
            "an extra field on approved must be rejected, got {result:?}"
        );
    }

    #[test]
    fn harness_kind_dto_deserializes_the_adapter_variant() {
        let adapter: HarnessKindDto = serde_json::from_str(
            r#"{"type":"adapter","adapterId":"claude-code","approvalId":"000000000000002a","prompt":"do the thing"}"#,
        )
        .expect("adapter must deserialize");
        assert_eq!(
            adapter,
            HarnessKindDto::Adapter {
                adapter_id: "claude-code".to_string(),
                approval_id: ApprovalIdDto(42),
                prompt: "do the thing".to_string(),
            }
        );
    }

    #[test]
    fn harness_kind_dto_rejects_an_extra_field_on_adapter() {
        let result: Result<HarnessKindDto, _> = serde_json::from_str(
            r#"{"type":"adapter","adapterId":"claude-code","approvalId":"000000000000002a","prompt":"x","rateHz":10}"#,
        );
        assert!(
            result.is_err(),
            "an extra field on adapter must be rejected, got {result:?}"
        );
    }

    #[test]
    fn harness_kind_dto_rejects_adapter_missing_prompt() {
        let result: Result<HarnessKindDto, _> = serde_json::from_str(
            r#"{"type":"adapter","adapterId":"claude-code","approvalId":"000000000000002a"}"#,
        );
        assert!(
            result.is_err(),
            "adapter missing its required prompt field must be rejected, got {result:?}"
        );
    }

    /// `ApprovalIdDto` must follow `ArtifactApprovalId`'s own wire
    /// convention (`omnifrons_domain::publication::ArtifactApprovalId::to_hex`):
    /// 16 lowercase hex characters, never a bare JSON number. An
    /// `ApprovalId` is derived from a SHA-256 digest and is therefore
    /// uniformly random over the full `u64` range, so a bare-number
    /// encoding loses precision the instant the renderer's `JSON.parse`
    /// rounds it past a JS number's 53-bit mantissa -- exactly the defect
    /// this test guards against for both ids exercised here.
    #[test]
    fn approval_id_dto_round_trips_through_a_16_hex_character_string_above_2_53() {
        for (id, hex) in [
            (u64::MAX, "ffffffffffffffff"),
            (16_973_651_968_280_921_777, "eb8e8688ee7e86b1"),
        ] {
            let dto = ApprovalIdDto(id);
            assert_eq!(
                json(&dto),
                serde_json::json!(hex),
                "id {id} must serialize as {hex}"
            );

            let parsed: ApprovalIdDto = serde_json::from_value(serde_json::json!(hex))
                .unwrap_or_else(|error| panic!("{hex} must deserialize back: {error}"));
            assert_eq!(parsed, dto, "{hex} must round-trip back to {id}");
        }
    }

    /// Deserialization is strict: a bare number (the old, precision-losing
    /// encoding), a wrong-length string, and a string with a non-hex
    /// character are all rejected rather than guessed at.
    #[test]
    fn approval_id_dto_rejects_a_malformed_or_non_string_value() {
        let cases = [
            serde_json::json!(42),
            serde_json::json!("2a"),
            serde_json::json!("000000000000002a0"),
            serde_json::json!("000000000000zz2a"),
        ];
        for case in cases {
            let result: Result<ApprovalIdDto, _> = serde_json::from_value(case.clone());
            assert!(result.is_err(), "{case:?} must be rejected, got {result:?}");
        }
    }

    #[test]
    fn process_id_dto_serializes_as_a_bare_number() {
        assert_eq!(json(&ProcessIdDto(42)), serde_json::json!(42));
    }

    #[test]
    fn process_terminal_state_dto_json_shapes() {
        assert_eq!(
            json(&ProcessTerminalStateDto {
                state: ProcessTerminalStateTag::Exited,
                code: Some(0),
            }),
            serde_json::json!({"state": "exited", "code": 0})
        );
        assert_eq!(
            json(&ProcessTerminalStateDto {
                state: ProcessTerminalStateTag::Killed,
                code: None,
            }),
            serde_json::json!({"state": "killed", "code": null})
        );
        assert_eq!(
            json(&ProcessTerminalStateDto {
                state: ProcessTerminalStateTag::OrphanRiskUncertain,
                code: None,
            }),
            serde_json::json!({"state": "orphan-risk/uncertain", "code": null}),
            "the orphan-risk/uncertain token must be transcribed with its slash intact"
        );
    }

    #[test]
    fn process_status_dto_json_shapes() {
        assert_eq!(
            json(&ProcessStatusDto::Running),
            serde_json::json!({"status": "running"})
        );
        assert_eq!(
            json(&ProcessStatusDto::Terminal {
                terminal: ProcessTerminalStateDto {
                    state: ProcessTerminalStateTag::Killed,
                    code: None,
                },
            }),
            serde_json::json!({"status": "terminal", "state": "killed", "code": null})
        );
    }

    /// R3-003: a text frame carries `continued` on the wire (camelCase,
    /// additive), `false` for a frame ending at a genuine line end.
    #[test]
    fn harness_frame_stdout_json_shape() {
        let frame = HarnessFrame::Stdout {
            id: ProcessIdDto(7),
            seq: 3,
            dropped_before: 0,
            text: "line 1 out".to_string(),
            continued: false,
        };
        assert_eq!(
            json(&frame),
            serde_json::json!({
                "stream": "stdout",
                "body": {"id": 7, "seq": 3, "droppedBefore": 0, "text": "line 1 out", "continued": false}
            })
        );
    }

    #[test]
    fn harness_frame_with_nonzero_dropped_before() {
        let frame = HarnessFrame::Stderr {
            id: ProcessIdDto(7),
            seq: 41,
            dropped_before: 12,
            text: "line 205 err".to_string(),
            continued: false,
        };
        assert_eq!(
            json(&frame),
            serde_json::json!({
                "stream": "stderr",
                "body": {"id": 7, "seq": 41, "droppedBefore": 12, "text": "line 205 err", "continued": false}
            })
        );
    }

    /// R3-003: a forced-split domain frame's `continued: true` reaches the
    /// raw (demo/approved) wire shape unchanged via `from_domain`.
    #[test]
    fn harness_frame_from_domain_carries_a_split_frames_continued_flag() {
        let frame = HarnessFrame::from_domain(
            ProcessIdDto(7),
            omnifrons_app::OutputFrame::new(
                4,
                omnifrons_app::FramePayload::Text {
                    stream: omnifrons_app::OutputStream::Stdout,
                    text: "first half of a long line".to_string(),
                    continued: true,
                },
            ),
        );
        assert_eq!(json(&frame)["body"]["continued"], serde_json::json!(true));
        assert_eq!(json(&frame)["stream"], serde_json::json!("stdout"));
    }

    #[test]
    fn harness_frame_state_json_shape() {
        let frame = HarnessFrame::State {
            id: ProcessIdDto(7),
            seq: 13,
            dropped_before: 0,
            terminal: ProcessTerminalStateDto {
                state: ProcessTerminalStateTag::Exited,
                code: Some(0),
            },
        };
        assert_eq!(
            json(&frame),
            serde_json::json!({
                "stream": "state",
                "body": {"id": 7, "seq": 13, "droppedBefore": 0, "state": "exited", "code": 0}
            })
        );
    }

    #[test]
    fn too_many_processes_code_serializes_as_kebab_case() {
        let error = ShellError::new(
            ShellErrorCode::TooManyProcesses,
            "too many processes are already running",
        );
        assert_eq!(
            json(&error),
            serde_json::json!({
                "code": "too-many-processes",
                "message": "too many processes are already running"
            })
        );
    }

    #[test]
    fn shell_error_json_shape() {
        let error = ShellError::new(
            ShellErrorCode::SpawnFailed,
            "failed to start the requested process",
        );
        assert_eq!(
            json(&error),
            serde_json::json!({"code": "spawn-failed", "message": "failed to start the requested process"})
        );
    }

    #[test]
    fn shell_error_with_detail_includes_the_detail_object() {
        let error = ShellError::with_detail(
            ShellErrorCode::ChangedSinceApproval,
            "the executable's content has changed since it was approved",
            ShellErrorDetail::ChangedSinceApproval {
                recorded_sha256_short: "aaaaaaaa".to_string(),
                observed_sha256_short: "bbbbbbbb".to_string(),
            },
        );
        assert_eq!(
            json(&error),
            serde_json::json!({
                "code": "changed-since-approval",
                "message": "the executable's content has changed since it was approved",
                "detail": {
                    "recordedSha256Short": "aaaaaaaa",
                    "observedSha256Short": "bbbbbbbb",
                }
            })
        );
    }

    /// Every catalogue message this slice introduces (via `ShellError::new`/
    /// `with_detail`/`from_probe_failure` -- the fixed catalogue strings
    /// defined in this module) must contain no `/`, matching the existing
    /// no-underlying-path-leak requirement `docs/spike-log.md` § Slice 2
    /// restates for these new codes.
    #[test]
    fn every_new_shell_error_code_message_has_no_slash() {
        let messages = [
            ShellError::new(ShellErrorCode::NoCandidate, "no file was selected").message,
            ShellError::from_probe_failure(&omnifrons_domain::executable::ProbeOutcome::Unreadable)
                .message,
            ShellError::from_probe_failure(
                &omnifrons_domain::executable::ProbeOutcome::NotRegularFile,
            )
            .message,
            ShellError::from_probe_failure(
                &omnifrons_domain::executable::ProbeOutcome::NotExecutable,
            )
            .message,
            ShellError::from_probe_failure(&omnifrons_domain::executable::ProbeOutcome::TooLarge)
                .message,
            ShellError::from_probe_failure(
                &omnifrons_domain::executable::ProbeOutcome::UnsupportedInterpreter,
            )
            .message,
            ShellError::new(
                ShellErrorCode::Unapproved,
                "this executable has not been approved",
            )
            .message,
            ShellError::new(
                ShellErrorCode::Revoked,
                "the approval for this executable was revoked",
            )
            .message,
            ShellError::new(
                ShellErrorCode::ShadowedPath,
                "the approved path now resolves somewhere else",
            )
            .message,
            ShellError::new(
                ShellErrorCode::ApprovalStoreUnavailable,
                "the approval store is unavailable",
            )
            .message,
        ];

        for message in messages {
            assert!(
                !message.contains('/'),
                "catalogue message must contain no '/', got: {message}"
            );
        }
    }

    /// #186: a node script keeps the existing `not-executable` code, so the
    /// renderer's code list is unchanged, and its message names the
    /// reason; a file that is not executable keeps its own message.
    #[test]
    fn an_unsupported_interpreter_is_not_executable_with_its_own_message() {
        use omnifrons_domain::executable::ProbeOutcome;

        let node = ShellError::from_probe_failure(&ProbeOutcome::UnsupportedInterpreter);
        assert_eq!(node.code, ShellErrorCode::NotExecutable);
        assert_eq!(
            node.message,
            "the target is a Node.js script, which cannot start from the sealed copy this app launches on Linux"
        );
        assert!(node.detail.is_none());

        let plain = ShellError::from_probe_failure(&ProbeOutcome::NotExecutable);
        assert_eq!(plain.code, ShellErrorCode::NotExecutable);
        assert_eq!(
            plain.message,
            "the target is not a regular, executable file"
        );
    }

    #[test]
    fn probe_result_dto_json_shape() {
        let dto = ProbeResultDto {
            candidate_id: CandidateIdDto(1),
            evidence: EvidenceDto {
                canonical_path: "/opt/tool/app".to_string(),
                size: 4096,
                sha256: "a".repeat(64),
                sha256_short: "aaaaaaaa".to_string(),
                modified_at: Some(1_000),
                platform: PlatformEvidenceDto::Unix { mode: 0o755 },
            },
        };
        assert_eq!(
            json(&dto),
            serde_json::json!({
                "candidateId": 1,
                "evidence": {
                    "canonicalPath": "/opt/tool/app",
                    "size": 4096,
                    "sha256": "a".repeat(64),
                    "sha256Short": "aaaaaaaa",
                    "modifiedAt": 1000,
                    "platform": {"os": "unix", "mode": 0o755},
                }
            })
        );
    }

    #[test]
    fn approval_dto_json_shape_for_active_and_revoked() {
        let evidence = EvidenceDto {
            canonical_path: "/opt/tool/app".to_string(),
            size: 4096,
            sha256: "a".repeat(64),
            sha256_short: "aaaaaaaa".to_string(),
            modified_at: None,
            platform: PlatformEvidenceDto::Unix { mode: 0o755 },
        };

        let active = ApprovalDto {
            approval_id: ApprovalIdDto(7),
            evidence: evidence.clone(),
            approved_at: 500,
            status: ApprovalStatusTag::Active,
            revoked_at: None,
            presence: Some(ExecutablePresenceTag::Present),
        };
        assert_eq!(json(&active)["status"], serde_json::json!("active"));
        assert_eq!(json(&active)["revokedAt"], serde_json::json!(null));
        assert_eq!(json(&active)["presence"], serde_json::json!("present"));

        let revoked = ApprovalDto {
            approval_id: ApprovalIdDto(7),
            evidence,
            approved_at: 500,
            status: ApprovalStatusTag::Revoked,
            revoked_at: Some(600),
            presence: None,
        };
        assert_eq!(json(&revoked)["status"], serde_json::json!("revoked"));
        assert_eq!(json(&revoked)["revokedAt"], serde_json::json!(600));
        assert_eq!(json(&revoked)["presence"], serde_json::json!(null));
    }

    /// #184: `from_record` carries the presence the caller judged, as its
    /// kebab-case token, and `null` when it was given none.
    #[test]
    fn approval_dto_from_record_carries_the_presence_it_was_given() {
        use omnifrons_domain::executable::{
            ApprovalId, ApprovalRecord, ApprovalStatus, DeviceLocalUser, ExecutableIdentity,
            ExecutablePresence, PlatformEvidence,
        };
        use std::time::{Duration, SystemTime};

        let record = ApprovalRecord {
            approval_id: ApprovalId(7),
            identity: ExecutableIdentity {
                canonical_path: "/opt/tool/app".into(),
                size: 4096,
                sha256: Sha256Digest([0xaa; 32]),
                modified_at: None,
                platform: PlatformEvidence::Unix { mode: 0o755 },
            },
            approved_at: SystemTime::UNIX_EPOCH + Duration::from_millis(500),
            approver: DeviceLocalUser,
            status: ApprovalStatus::Active,
        };

        for (presence, token) in [
            (ExecutablePresence::Present, "present"),
            (ExecutablePresence::Missing, "missing"),
            (ExecutablePresence::Changed, "changed"),
        ] {
            let dto = ApprovalDto::from_record(&record, Some(presence));
            assert_eq!(json(&dto)["presence"], serde_json::json!(token));
        }
        assert_eq!(
            json(&ApprovalDto::from_record(&record, None))["presence"],
            serde_json::json!(null)
        );
    }

    // -- Slice 3: workspace, adapters, and the "event" harness frame --

    #[test]
    fn workspace_dto_json_shape() {
        let dto = WorkspaceDto {
            display_path: "/home/user/project".to_string(),
            work_area: super::WorkAreaStateTag::Valid,
        };
        assert_eq!(
            json(&dto),
            serde_json::json!({"displayPath": "/home/user/project", "workArea": "valid"})
        );
        let invalid = WorkspaceDto {
            display_path: "/home/user/project".to_string(),
            work_area: super::WorkAreaStateTag::WorkAreaInvalid,
        };
        assert_eq!(
            json(&invalid)["workArea"],
            serde_json::json!("work-area-invalid")
        );
    }

    #[test]
    fn adapter_descriptor_dto_json_shape_has_no_argv_or_env() {
        let dto = AdapterDescriptorDto {
            id: "claude-code".to_string(),
            display_name: "Claude Code".to_string(),
            transport_class: TransportClassDto::StructuredStreamingCli,
            prompt_channel: PromptChannelDto::StdinThenClose,
            scope_mode: ScopeModeDto::Advisory,
            notes: "credentials are harness-owned; not exercised in CI".to_string(),
        };
        let value = json(&dto);
        assert_eq!(
            value,
            serde_json::json!({
                "id": "claude-code",
                "displayName": "Claude Code",
                "transportClass": "structured-streaming-cli",
                "promptChannel": "stdin-then-close",
                "scopeMode": "advisory",
                "notes": "credentials are harness-owned; not exercised in CI",
            })
        );
        let keys: std::collections::BTreeSet<&str> = value
            .as_object()
            .expect("must be an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert!(
            !keys.contains("argvTemplate") && !keys.contains("declaredEnv"),
            "adapters_list's DTO must never carry argv or declared-env values, got keys {keys:?}"
        );
    }

    #[test]
    fn harness_frame_event_state_json_shape() {
        let event = super::AdapterEventDto::State {
            phase: super::AgentPhaseTag::Finished,
            subtype: Some("success".to_string()),
            observations: vec![],
        };
        let frame = HarnessFrame::Event {
            id: ProcessIdDto(7),
            seq: 3,
            dropped_before: 0,
            event,
        };
        assert_eq!(
            json(&frame),
            serde_json::json!({
                "stream": "event",
                "body": {
                    "id": 7,
                    "seq": 3,
                    "droppedBefore": 0,
                    "kind": "state",
                    "payload": {"phase": "finished", "subtype": "success", "observations": []},
                }
            })
        );
    }

    #[test]
    fn harness_frame_event_via_constructor_from_domain_adapter_event() {
        let frame = HarnessFrame::event(
            ProcessIdDto(1),
            0,
            0,
            omnifrons_domain::adapter::AdapterEvent::Diagnostic {
                text: "hello".to_string(),
            },
        );
        assert_eq!(
            json(&frame),
            serde_json::json!({
                "stream": "event",
                "body": {"id": 1, "seq": 0, "droppedBefore": 0, "kind": "diagnostic", "payload": {"text": "hello"}}
            })
        );
    }

    /// R3-006: the `message` event's documented wire shape. Since RM-1 the
    /// payload also carries `rich`, the sanitized tree of the same text.
    #[test]
    fn harness_frame_event_message_json_shape() {
        let frame = HarnessFrame::event(
            ProcessIdDto(42),
            4,
            0,
            omnifrons_domain::adapter::AdapterEvent::Message {
                text: "hello".to_string(),
            },
        );
        assert_eq!(
            json(&frame),
            serde_json::json!({
                "stream": "event",
                "body": {
                    "id": 42, "seq": 4, "droppedBefore": 0,
                    "kind": "message",
                    "payload": {
                        "text": "hello",
                        "rich": {
                            "blocks": [{"kind": "paragraph", "inlines": [{"kind": "text", "text": "hello"}]}],
                        },
                    }
                }
            })
        );
    }

    /// The `message` payload of `text`, as JSON.
    fn message_payload(text: &str) -> serde_json::Value {
        let frame = HarnessFrame::event(
            ProcessIdDto(42),
            4,
            0,
            omnifrons_domain::adapter::AdapterEvent::Message {
                text: text.to_string(),
            },
        );
        json(&frame)["body"]["payload"].clone()
    }

    /// RM-1 (S8): `text` is the original, byte for byte, control
    /// characters, line endings and markup included; `rich` rides beside it.
    #[test]
    fn a_message_keeps_its_text_byte_identical_beside_rich() {
        let original = "# T\r\n\u{1b}[31m**x**\u{202e} <b>y</b>\r\n[z](javascript:alert(1))\n";
        let payload = message_payload(original);
        assert_eq!(payload["text"].as_str(), Some(original));
        assert!(payload["rich"].is_object(), "{payload}");
    }

    /// RM-1 (S8): a message the core refuses carries no `rich` key at all,
    /// so the renderer shows it exactly as before.
    #[test]
    fn a_message_over_the_core_limit_carries_no_rich_key() {
        let original = "a".repeat(omnifrons_domain::rich_text::MAX_INPUT_BYTES + 1);
        let payload = message_payload(&original);
        assert_eq!(payload, serde_json::json!({ "text": original }));
    }

    /// RCS-001-R7 at the wire: a removed address appears nowhere in
    /// `rich`, while `text` keeps the original the user may read.
    #[test]
    fn a_removed_address_never_reaches_rich() {
        let original = "[x](javascript:alert(document.cookie))";
        let payload = message_payload(original);
        assert_eq!(payload["text"].as_str(), Some(original));
        assert_eq!(
            payload["rich"]["blocks"][0]["inlines"][0]["target"],
            serde_json::json!({"kind": "removed"})
        );
        let rich = payload["rich"].to_string();
        assert!(!rich.contains("javascript"), "{rich}");
        assert!(!rich.contains("cookie"), "{rich}");
    }

    /// The hostile message the renderer's tests feed through the panel
    /// (`renderer/src/AgentPanel.test.tsx`): one fixture file, read by both
    /// sides, holding its exact wire JSON. The message's text comes from the
    /// fixture too, so the file is the only copy.
    const HOSTILE_MESSAGE_JSON: &str = include_str!("fixtures/hostile-message.json");

    #[test]
    fn a_hostile_message_has_this_exact_wire_json() {
        let expected = HOSTILE_MESSAGE_JSON.trim_end();
        let fixture: serde_json::Value =
            serde_json::from_str(expected).expect("the fixture is JSON");
        let original = fixture["payload"]["text"]
            .as_str()
            .expect("the fixture carries the message text");
        // The fixture must stay hostile: every construct the renderer's test
        // checks is in it.
        for construct in [
            "<script>",
            "onerror=",
            "javascript:",
            "onclick=",
            "**hi**",
            "\n\n",
        ] {
            assert!(
                original.contains(construct),
                "{construct} missing from the fixture"
            );
        }
        let event =
            super::AdapterEventDto::from_domain(omnifrons_domain::adapter::AdapterEvent::Message {
                text: original.to_string(),
            });
        assert_eq!(serde_json::to_string(&event).expect("serializes"), expected);
    }

    /// RM-1 (S8): every kind other than `message` stays plain text, even
    /// when its text is Markdown.
    #[test]
    fn no_other_event_kind_gains_rich() {
        use omnifrons_domain::adapter::{AdapterEvent, ToolCallProposal};
        let markdown = "# **x** [y](https://z.example)";
        let cases = [
            (
                AdapterEvent::Diagnostic {
                    text: markdown.to_string(),
                },
                serde_json::json!({ "text": markdown }),
            ),
            (
                AdapterEvent::TerminalText {
                    text: markdown.to_string(),
                },
                serde_json::json!({ "text": markdown }),
            ),
            (
                AdapterEvent::ToolCall(ToolCallProposal {
                    name: markdown.to_string(),
                    arguments_text: markdown.to_string(),
                }),
                serde_json::json!({ "name": markdown, "argumentsText": markdown }),
            ),
            (
                AdapterEvent::Unknown {
                    raw: markdown.as_bytes().to_vec(),
                    truncated: false,
                },
                serde_json::json!({ "raw": markdown, "truncated": false }),
            ),
        ];
        for (event, payload) in cases {
            let frame = HarnessFrame::event(ProcessIdDto(1), 0, 0, event);
            assert_eq!(json(&frame)["body"]["payload"], payload);
        }
    }

    /// R3-006: the `tool-call` event's documented wire shape, including
    /// the camelCase `argumentsText` and the kebab-case `kind` token.
    #[test]
    fn harness_frame_event_tool_call_json_shape() {
        let frame = HarnessFrame::event(
            ProcessIdDto(42),
            5,
            0,
            omnifrons_domain::adapter::AdapterEvent::ToolCall(
                omnifrons_domain::adapter::ToolCallProposal {
                    name: "write_file".to_string(),
                    arguments_text: r#"{"path":"notes.md"}"#.to_string(),
                },
            ),
        );
        assert_eq!(
            json(&frame),
            serde_json::json!({
                "stream": "event",
                "body": {
                    "id": 42, "seq": 5, "droppedBefore": 0,
                    "kind": "tool-call",
                    "payload": {"name": "write_file", "argumentsText": "{\"path\":\"notes.md\"}"}
                }
            })
        );
    }

    #[test]
    fn harness_frame_event_unknown_carries_truncated_flag() {
        let frame = HarnessFrame::event(
            ProcessIdDto(1),
            0,
            0,
            omnifrons_domain::adapter::AdapterEvent::Unknown {
                raw: b"not json".to_vec(),
                truncated: true,
            },
        );
        assert_eq!(
            json(&frame)["body"]["payload"],
            serde_json::json!({"raw": "not json", "truncated": true})
        );
    }

    // -- Slice 4: the pty-cli descriptor, the three terminal event kinds,
    // and the pty-unsupported error code --

    #[test]
    fn prompt_channel_dto_pty_typed_and_transport_pty_serialize_as_kebab_case() {
        let dto = AdapterDescriptorDto {
            id: "pty-cli".to_string(),
            display_name: "PTY CLI".to_string(),
            transport_class: TransportClassDto::Pty,
            prompt_channel: PromptChannelDto::PtyTyped,
            scope_mode: ScopeModeDto::Advisory,
            notes: "degraded fallback".to_string(),
        };
        assert_eq!(
            json(&dto),
            serde_json::json!({
                "id": "pty-cli",
                "displayName": "PTY CLI",
                "transportClass": "pty",
                "promptChannel": "pty-typed",
                "scopeMode": "advisory",
                "notes": "degraded fallback",
            })
        );
    }

    /// Proposed AEC-001 kind `terminal-text`: the normalized text, newlines
    /// included.
    #[test]
    fn harness_frame_event_terminal_text_json_shape() {
        let frame = HarnessFrame::event(
            ProcessIdDto(42),
            8,
            0,
            omnifrons_domain::adapter::AdapterEvent::TerminalText {
                text: "hello\n".to_string(),
            },
        );
        assert_eq!(
            json(&frame),
            serde_json::json!({
                "stream": "event",
                "body": {
                    "id": 42, "seq": 8, "droppedBefore": 0,
                    "kind": "terminal-text", "payload": {"text": "hello\n"}
                }
            })
        );
    }

    /// Proposed AEC-001 kind `terminal-action`: `action` is one of the two
    /// closed tokens, `text` the already-sanitized text.
    #[test]
    fn harness_frame_event_terminal_action_json_shapes() {
        use omnifrons_domain::terminal::TerminalAction;
        let title = HarnessFrame::event(
            ProcessIdDto(42),
            9,
            0,
            omnifrons_domain::adapter::AdapterEvent::TerminalAction(TerminalAction::Title(
                "build ok".to_string(),
            )),
        );
        assert_eq!(
            json(&title)["body"],
            serde_json::json!({
                "id": 42, "seq": 9, "droppedBefore": 0,
                "kind": "terminal-action", "payload": {"action": "title", "text": "build ok"}
            })
        );
        let notification = HarnessFrame::event(
            ProcessIdDto(42),
            10,
            2,
            omnifrons_domain::adapter::AdapterEvent::TerminalAction(TerminalAction::Notification(
                "done".to_string(),
            )),
        );
        assert_eq!(
            json(&notification)["body"],
            serde_json::json!({
                "id": 42, "seq": 10, "droppedBefore": 2,
                "kind": "terminal-action", "payload": {"action": "notification", "text": "done"}
            })
        );
    }

    /// Proposed AEC-001 kind `terminal-drops`: the seven per-family counts,
    /// camelCase on the wire.
    #[test]
    fn harness_frame_event_terminal_drops_json_shape() {
        let frame = HarnessFrame::event(
            ProcessIdDto(42),
            11,
            0,
            omnifrons_domain::adapter::AdapterEvent::TerminalDrops(
                omnifrons_domain::terminal::DropCounts {
                    layout: 21,
                    hyperlink: 2,
                    clipboard: 2,
                    file_transfer: 3,
                    string: 3,
                    unknown: 1,
                    malformed: 3,
                },
            ),
        );
        assert_eq!(
            json(&frame),
            serde_json::json!({
                "stream": "event",
                "body": {
                    "id": 42, "seq": 11, "droppedBefore": 0,
                    "kind": "terminal-drops",
                    "payload": {
                        "layout": 21, "hyperlink": 2, "clipboard": 2, "fileTransfer": 3,
                        "string": 3, "unknown": 1, "malformed": 3
                    }
                }
            })
        );
    }

    #[test]
    fn pty_unsupported_code_serializes_as_kebab_case_with_a_slash_free_message() {
        let error = ShellError::new(
            ShellErrorCode::PtyUnsupported,
            "pseudo-terminal launches are not available on this platform",
        );
        assert_eq!(
            json(&error),
            serde_json::json!({
                "code": "pty-unsupported",
                "message": "pseudo-terminal launches are not available on this platform"
            })
        );
        assert!(!error.message.contains('/'));
    }

    #[test]
    fn prompt_not_typeable_code_serializes_as_kebab_case_with_a_slash_free_message() {
        let error = ShellError::new(
            ShellErrorCode::PromptNotTypeable,
            "prompt contains control characters a terminal would interpret",
        );
        assert_eq!(
            json(&error),
            serde_json::json!({
                "code": "prompt-not-typeable",
                "message": "prompt contains control characters a terminal would interpret"
            })
        );
        assert!(!error.message.contains('/'));
    }

    /// The two slice-4 error codes each render as their documented
    /// kebab-case token: the closed set the renderer's `ShellErrorCode`
    /// union mirrors.
    #[test]
    fn slice_4_error_codes_serialize_as_kebab_case() {
        let cases = [
            (ShellErrorCode::PtyUnsupported, "pty-unsupported"),
            (ShellErrorCode::PromptNotTypeable, "prompt-not-typeable"),
        ];
        for (code, token) in cases {
            let error = ShellError::new(code, "message");
            assert_eq!(json(&error)["code"], serde_json::json!(token));
        }
    }

    // -- Slice 5: the outbox status, candidates, the artifact-publish and
    // candidates event kinds, and the two outbox error codes --

    /// `outbox_status` for a valid, existing outbox: the canonical outbox
    /// path is identity evidence for display (the third RCS-001-R14
    /// exception), never a reference the renderer sends back.
    #[test]
    fn outbox_status_dto_json_shape_when_valid() {
        let dto = super::OutboxStatusDto {
            declared: Some(".omnifrons/outbox".to_string()),
            outbox: Some("/home/user/project/.omnifrons/outbox".to_string()),
            exists: true,
            state: super::OutboxStateTag::Valid,
            reason: None,
            policy_path: ".omnifrons/asset-policy.json".to_string(),
            asset_root_id: Some("main".to_string()),
        };
        assert_eq!(
            json(&dto),
            serde_json::json!({
                "declared": ".omnifrons/outbox",
                "outbox": "/home/user/project/.omnifrons/outbox",
                "exists": true,
                "state": "valid",
                "reason": null,
                "policyPath": ".omnifrons/asset-policy.json",
                "assetRootId": "main",
            })
        );
    }

    /// An invalid declaration carries the declared project-relative name
    /// (shown as invalid) and a fixed reason token, never a device path.
    #[test]
    fn outbox_status_dto_json_shape_when_invalid_carries_no_device_path() {
        let dto = super::OutboxStatusDto {
            declared: Some("elsewhere/outbox".to_string()),
            outbox: None,
            exists: true,
            state: super::OutboxStateTag::OutboxInvalid,
            reason: Some(super::OutboxReasonTag::Link),
            policy_path: ".omnifrons/asset-policy.json".to_string(),
            asset_root_id: None,
        };
        assert_eq!(
            json(&dto),
            serde_json::json!({
                "declared": "elsewhere/outbox",
                "outbox": null,
                "exists": true,
                "state": "outbox-invalid",
                "reason": "link",
                "policyPath": ".omnifrons/asset-policy.json",
                "assetRootId": null,
            })
        );
        let unavailable = super::OutboxStatusDto {
            declared: None,
            outbox: None,
            exists: false,
            state: super::OutboxStateTag::OutboxUnavailable,
            reason: Some(super::OutboxReasonTag::PolicyCorrupt),
            policy_path: ".omnifrons/asset-policy.json".to_string(),
            asset_root_id: None,
        };
        assert_eq!(
            json(&unavailable)["state"],
            serde_json::json!("outbox-unavailable")
        );
        assert_eq!(
            json(&unavailable)["reason"],
            serde_json::json!("policy-corrupt")
        );
    }

    /// Every reason token is kebab-case and slash-free.
    #[test]
    fn outbox_reason_tags_serialize_as_kebab_case() {
        let cases = [
            (super::OutboxReasonTag::OutsideProject, "outside-project"),
            (super::OutboxReasonTag::Link, "link"),
            (super::OutboxReasonTag::NotADirectory, "not-a-directory"),
            (super::OutboxReasonTag::Unreadable, "unreadable"),
            (
                super::OutboxReasonTag::PolicyUnreadable,
                "policy-unreadable",
            ),
            (super::OutboxReasonTag::PolicyCorrupt, "policy-corrupt"),
            (super::OutboxReasonTag::PolicyInvalid, "policy-invalid"),
        ];
        for (tag, token) in cases {
            assert_eq!(json(&tag), serde_json::json!(token));
        }
    }

    /// A `candidates_list` item for an attributed, validated candidate:
    /// the name relative to the outbox, the facts from its handle, the run
    /// that named it, and the `candidate` state -- never a device path.
    #[test]
    fn candidate_dto_json_shape_for_an_attributed_candidate() {
        use omnifrons_domain::outbox::{
            ArtifactClass, Attribution, CandidateEntry, CandidateState, DetectedType, RunId,
        };
        let entry = CandidateEntry {
            name: "run-1/report.pdf".to_string(),
            size: 4096,
            digest: Sha256Digest([0xab; 32]),
            detected_type: DetectedType::Pdf,
            attribution: Attribution::Run(RunId::new("run-1").expect("valid")),
            class: ArtifactClass::GeneratedHeavy,
        };
        let dto = super::CandidateDto::from_candidate(&entry, CandidateState::Candidate);
        assert_eq!(
            json(&dto),
            serde_json::json!({
                "name": "run-1/report.pdf",
                "size": 4096,
                "sha256": "ab".repeat(32),
                "sha256Short": "abababab",
                "detectedType": "pdf",
                "class": "generated-heavy",
                "attribution": {"kind": "run", "runId": "run-1"},
                "state": "candidate",
            })
        );
        // The full digest is identity evidence the approval names the
        // candidate by (HAP-001-R22), never a device path; the row's keys are
        // exactly these seven plus `sha256`, and none is a path.
        let value = json(&dto);
        let keys: std::collections::BTreeSet<&str> = value
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys.into_iter().collect::<Vec<_>>(),
            vec![
                "attribution",
                "class",
                "detectedType",
                "name",
                "sha256",
                "sha256Short",
                "size",
                "state"
            ]
        );
    }

    /// A refused entry (`outbox-escape`, `outbox-linked`) carries no digest
    /// facts at all: nothing was digested (HAP-001-R20).
    #[test]
    fn candidate_dto_json_shape_for_a_refused_entry_has_no_digest_facts() {
        use omnifrons_domain::outbox::{
            ArtifactClass, Attribution, CandidateEntry, CandidateState, DetectedType,
        };
        let entry = CandidateEntry {
            name: "run-1/linked.bin".to_string(),
            size: 0,
            digest: Sha256Digest([0; 32]),
            detected_type: DetectedType::Unknown,
            attribution: Attribution::Unattributed,
            class: ArtifactClass::Unclassified,
        };
        let dto = super::CandidateDto::from_candidate(&entry, CandidateState::OutboxLinked);
        assert_eq!(
            json(&dto),
            serde_json::json!({
                "name": "run-1/linked.bin",
                "size": null,
                "sha256": null,
                "sha256Short": null,
                "detectedType": null,
                "class": null,
                "attribution": {"kind": "unattributed"},
                "state": "outbox-linked",
            })
        );
        let escape = super::CandidateDto::from_candidate(&entry, CandidateState::OutboxEscape);
        assert_eq!(json(&escape)["state"], serde_json::json!("outbox-escape"));
    }

    /// Proposed AEC-001 kind `artifact-publish`: the harness's own claim,
    /// entries named by full digest -- a proposal only.
    #[test]
    fn harness_frame_event_artifact_publish_json_shape() {
        use omnifrons_domain::outbox::{ProposedEntry, PublishProposal};
        let frame = HarnessFrame::event(
            ProcessIdDto(42),
            6,
            0,
            omnifrons_domain::adapter::AdapterEvent::ArtifactPublish(PublishProposal {
                entries: vec![ProposedEntry {
                    name: "report.pdf".to_string(),
                    sha256: Sha256Digest([0xab; 32]),
                }],
            }),
        );
        assert_eq!(
            json(&frame),
            serde_json::json!({
                "stream": "event",
                "body": {
                    "id": 42, "seq": 6, "droppedBefore": 0,
                    "kind": "artifact-publish",
                    "payload": {"entries": [{"name": "report.pdf", "sha256": "ab".repeat(32)}]}
                }
            })
        );
    }

    /// The `candidates` event the shell emits once at run end, before the
    /// terminal `state` frame: the inventory summary, counts per state and
    /// attribution, no path.
    #[test]
    fn harness_frame_event_candidates_json_shape() {
        let frame = HarnessFrame::event_dto(
            ProcessIdDto(42),
            9,
            0,
            super::AdapterEventDto::Candidates {
                run_id: "run-1".to_string(),
                total: 5,
                candidate: 3,
                outbox_escape: 1,
                outbox_linked: 1,
                attributed: 2,
                unattributed: 3,
                unreadable: 0,
                unmatched_proposals: 1,
            },
        );
        assert_eq!(
            json(&frame),
            serde_json::json!({
                "stream": "event",
                "body": {
                    "id": 42, "seq": 9, "droppedBefore": 0,
                    "kind": "candidates",
                    "payload": {
                        "runId": "run-1", "total": 5, "candidate": 3, "outboxEscape": 1,
                        "outboxLinked": 1, "attributed": 2, "unattributed": 3,
                        "unreadable": 0, "unmatchedProposals": 1
                    }
                }
            })
        );
    }

    /// The `harness-log` event the shell emits once, right after a run's
    /// log opens: the run id and the fixed relative name, never a path.
    #[test]
    fn harness_frame_event_harness_log_json_shape() {
        let frame = HarnessFrame::event_dto(
            ProcessIdDto(42),
            0,
            0,
            super::AdapterEventDto::HarnessLog {
                run_id: "run-1-000000000-0".to_string(),
                name: "harness-logs/run-1-000000000-0.jsonl".to_string(),
            },
        );
        assert_eq!(
            json(&frame),
            serde_json::json!({
                "stream": "event",
                "body": {
                    "id": 42, "seq": 0, "droppedBefore": 0,
                    "kind": "harness-log",
                    "payload": {
                        "runId": "run-1-000000000-0",
                        "name": "harness-logs/run-1-000000000-0.jsonl"
                    }
                }
            })
        );
    }

    /// The two slice-5 error codes each render as their documented
    /// kebab-case token with slash-free messages.
    #[test]
    fn slice_5_error_codes_serialize_as_kebab_case() {
        let cases = [
            (ShellErrorCode::OutboxInvalid, "outbox-invalid"),
            (ShellErrorCode::OutboxUnavailable, "outbox-unavailable"),
        ];
        for (code, token) in cases {
            let error = ShellError::new(code, "message");
            assert_eq!(json(&error)["code"], serde_json::json!(token));
        }
    }

    /// The two launch-watchdog codes render as their documented kebab-case
    /// tokens (#185).
    #[test]
    fn launch_watchdog_error_codes_serialize_as_kebab_case() {
        let cases = [
            (ShellErrorCode::LaunchPanicked, "launch-panicked"),
            (ShellErrorCode::LaunchTimedOut, "launch-timed-out"),
        ];
        for (code, token) in cases {
            let error = ShellError::new(code, "message");
            assert_eq!(
                json(&error),
                serde_json::json!({"code": token, "message": "message"})
            );
        }
    }

    // -- #187: the terminal input `harness_send_input` forwards, and its
    // four error codes --

    /// The four terminal-input codes render as their documented kebab-case
    /// tokens: the closed set the renderer's `ShellErrorCode` union
    /// mirrors.
    #[test]
    fn terminal_input_error_codes_serialize_as_kebab_case() {
        let cases = [
            (ShellErrorCode::InputUnavailable, "input-unavailable"),
            (ShellErrorCode::InputNotTypeable, "input-not-typeable"),
            (ShellErrorCode::InputTooLarge, "input-too-large"),
            (ShellErrorCode::InputWriteFailed, "input-write-failed"),
        ];
        for (code, token) in cases {
            let error = ShellError::new(code, "message");
            assert_eq!(
                json(&error),
                serde_json::json!({"code": token, "message": "message"})
            );
        }
    }

    /// A `line` payload deserializes to its text and converts to the
    /// domain line unchanged: the shell appends the carriage return, the
    /// renderer never sends one.
    #[test]
    fn terminal_input_dto_deserializes_a_line_and_converts_it() {
        use omnifrons_domain::terminal_input::{TerminalInput, TypedLine};

        let dto: super::TerminalInputDto =
            serde_json::from_str(r#"{"kind":"line","text":"yes, trust it"}"#)
                .expect("a line payload must deserialize");
        assert_eq!(
            dto,
            super::TerminalInputDto::Line {
                text: "yes, trust it".to_string()
            }
        );
        let input = TerminalInput::try_from(dto).expect("a plain line converts");
        assert_eq!(
            input,
            TerminalInput::Line(TypedLine::new("yes, trust it").expect("typeable"))
        );
    }

    /// Every `key` token deserializes and converts to its own domain key,
    /// and only the six tokens of the closed set do.
    #[test]
    fn terminal_input_dto_deserializes_every_key_and_converts_it() {
        use omnifrons_domain::terminal_input::{TerminalInput, TerminalKey};

        let cases = [
            ("enter", super::TerminalKeyDto::Enter, TerminalKey::Enter),
            ("escape", super::TerminalKeyDto::Escape, TerminalKey::Escape),
            ("up", super::TerminalKeyDto::Up, TerminalKey::Up),
            ("down", super::TerminalKeyDto::Down, TerminalKey::Down),
            ("left", super::TerminalKeyDto::Left, TerminalKey::Left),
            ("right", super::TerminalKeyDto::Right, TerminalKey::Right),
        ];
        for (token, dto_key, domain_key) in cases {
            let dto: super::TerminalInputDto =
                serde_json::from_str(&format!(r#"{{"kind":"key","key":"{token}"}}"#))
                    .unwrap_or_else(|error| panic!("key {token} must deserialize: {error}"));
            assert_eq!(dto, super::TerminalInputDto::Key { key: dto_key });
            assert_eq!(
                TerminalInput::try_from(dto).expect("a key always converts"),
                TerminalInput::Key(domain_key),
                "{token}"
            );
        }
    }

    /// Rejection, not best-effort interpretation (VP-S13): an unknown
    /// `kind` or `key`, a missing or mistyped field, an extra field (raw
    /// bytes riding next to a key, say), a differently cased token, and
    /// anything that is not an object are all refused by deserialization.
    #[test]
    fn terminal_input_dto_rejects_malformed_payloads() {
        let malformed = [
            r#"{"kind":"paste","text":"x"}"#,
            r#"{"kind":"bytes","bytes":[27,91,65]}"#,
            r#"{"kind":"Line","text":"x"}"#,
            r#"{"kind":"key","key":"tab"}"#,
            r#"{"kind":"key","key":"Enter"}"#,
            r#"{"kind":"key","key":"page-up"}"#,
            r#"{"kind":"line"}"#,
            r#"{"kind":"key"}"#,
            r#"{"text":"x"}"#,
            r#"{"key":"enter"}"#,
            "{}",
            r#"{"kind":"line","text":5}"#,
            r#"{"kind":"line","text":null}"#,
            r#"{"kind":"line","text":["x"]}"#,
            r#"{"kind":"key","key":1}"#,
            r#"{"kind":"key","key":null}"#,
            r#"{"kind":1,"text":"x"}"#,
            r#"{"kind":"line","text":"x","key":"enter"}"#,
            r#"{"kind":"key","key":"enter","text":"x"}"#,
            r#"{"kind":"key","key":"escape","bytes":"\u001b[A"}"#,
            r#""enter""#,
            "null",
        ];
        // Not listed: the sequence form `["key", "enter"]`, which serde's
        // internally tagged enums accept as the tag followed by the fields
        // in order -- `HarnessKindDto` accepts it the same way. It decodes
        // to the same closed values or is refused, never to anything else.
        for payload in malformed {
            assert!(
                serde_json::from_str::<super::TerminalInputDto>(payload).is_err(),
                "must be rejected: {payload}"
            );
        }
    }

    /// Each reason a line is refused maps to its own closed code with a
    /// fixed, slash-free catalogue message: an empty line and a line the
    /// terminal would interpret are both `input-not-typeable`, an oversized
    /// one `input-too-large`.
    #[test]
    fn each_typed_line_error_maps_to_its_input_code() {
        use omnifrons_domain::terminal_input::TypedLineError;

        let cases = [
            (
                TypedLineError::Empty,
                "input-not-typeable",
                "the line to send is empty",
            ),
            (
                TypedLineError::NotTypeable,
                "input-not-typeable",
                "the line holds a line break or control characters a terminal would interpret",
            ),
            (
                TypedLineError::TooLarge,
                "input-too-large",
                "the line exceeds the 1023-byte limit of a terminal line",
            ),
        ];
        for (reason, token, message) in cases {
            let error = ShellError::from(reason);
            assert_eq!(
                json(&error),
                serde_json::json!({"code": token, "message": message}),
                "{reason:?}"
            );
            assert!(!error.message.contains('/'), "{reason:?}");
        }
    }

    /// A line payload the domain refuses is refused by the conversion with
    /// its code -- empty, carrying a line break, carrying an escape
    /// sequence, one byte over the limit -- while a line of exactly
    /// [`omnifrons_domain::terminal_input::TypedLine::MAX_BYTES`] converts.
    #[test]
    fn a_refused_line_converts_to_its_input_code() {
        use omnifrons_domain::terminal_input::{TerminalInput, TypedLine};

        let line = |text: String| super::TerminalInputDto::Line { text };
        let cases = [
            (String::new(), ShellErrorCode::InputNotTypeable),
            ("yes\nno".to_string(), ShellErrorCode::InputNotTypeable),
            ("yes\r".to_string(), ShellErrorCode::InputNotTypeable),
            ("\u{1b}[A".to_string(), ShellErrorCode::InputNotTypeable),
            ("\u{3}".to_string(), ShellErrorCode::InputNotTypeable),
            (
                "a".repeat(TypedLine::MAX_BYTES + 1),
                ShellErrorCode::InputTooLarge,
            ),
        ];
        for (text, code) in cases {
            let error = TerminalInput::try_from(line(text.clone()))
                .expect_err("a refused line must not convert");
            assert_eq!(error.code, code, "{text:?}");
            assert_eq!(error.detail, None, "{text:?}");
        }
        let longest = "a".repeat(TypedLine::MAX_BYTES);
        assert_eq!(
            TerminalInput::try_from(line(longest.clone())).expect("the limit itself is accepted"),
            TerminalInput::Line(TypedLine::new(longest).expect("typeable"))
        );
    }

    /// The five new slice-3 error codes each render as their documented
    /// kebab-case token.
    #[test]
    fn slice_3_error_codes_serialize_as_kebab_case() {
        let cases = [
            (ShellErrorCode::UnknownAdapter, "unknown-adapter"),
            (ShellErrorCode::PromptTooLarge, "prompt-too-large"),
            (
                ShellErrorCode::WorkspaceUnavailable,
                "workspace-unavailable",
            ),
            (ShellErrorCode::SecretShapedEnv, "secret-shaped-env"),
            (ShellErrorCode::NoWorkspace, "no-workspace"),
        ];
        for (code, token) in cases {
            let error = ShellError::new(code, "message");
            assert_eq!(json(&error)["code"], serde_json::json!(token));
        }
    }

    // -- Slice 5b: the artifact approval, the publication, the
    // artifact-state frame, and the publication error codes --

    /// `artifact_approve`'s payload: every identity-bound fact the approval
    /// surface showed (HAP-001-R22), the act-as identity, and the derived
    /// ids as hex strings -- never a device path.
    #[test]
    fn artifact_approval_dto_json_shape() {
        let dto = super::ArtifactApprovalDto {
            approval_id: "0123456789abcdef".to_string(),
            publication_id: "ab".repeat(32),
            run_id: Some("run-1".to_string()),
            name: "run-1/report.pdf".to_string(),
            display_name: "report.pdf".to_string(),
            sha256_short: "abababab".to_string(),
            size: 4096,
            detected_type: "pdf".to_string(),
            class: "generated-heavy".to_string(),
            attribution: super::AttributionDto::Run {
                run_id: "run-1".to_string(),
            },
            asset_root_id: "main".to_string(),
            act_as: super::ActAsTag::DeviceLocalUser,
            approved_at: 1_725_782_401_000,
            recovered_from: None,
            handle_held: true,
        };
        assert_eq!(
            json(&dto),
            serde_json::json!({
                "approvalId": "0123456789abcdef",
                "publicationId": "ab".repeat(32),
                "runId": "run-1",
                "name": "run-1/report.pdf",
                "displayName": "report.pdf",
                "sha256Short": "abababab",
                "size": 4096,
                "detectedType": "pdf",
                "class": "generated-heavy",
                "attribution": {"kind": "run", "runId": "run-1"},
                "assetRootId": "main",
                "actAs": "device-local-user",
                "approvedAt": 1_725_782_401_000u64,
                "recoveredFrom": null,
                "handleHeld": true,
            })
        );
    }

    /// An approval made from the whole-outbox inventory (spike slice 5c)
    /// names no run: `runId` is `null`, the attribution is the
    /// unattributed fact, and `handleHeld` says whether the re-opened
    /// handle is held for the publication (false once the D22 cap is
    /// full). The slice-5b shape is unchanged when a run is present.
    #[test]
    fn artifact_approval_dto_json_shape_for_a_whole_outbox_approval_has_a_null_run() {
        let dto = super::ArtifactApprovalDto {
            approval_id: "0123456789abcdef".to_string(),
            publication_id: "ab".repeat(32),
            run_id: None,
            name: "dropped.pdf".to_string(),
            display_name: "dropped.pdf".to_string(),
            sha256_short: "abababab".to_string(),
            size: 15,
            detected_type: "pdf".to_string(),
            class: "generated-heavy".to_string(),
            attribution: super::AttributionDto::Unattributed,
            asset_root_id: "main".to_string(),
            act_as: super::ActAsTag::DeviceLocalUser,
            approved_at: 1_725_782_401_000,
            recovered_from: None,
            handle_held: false,
        };
        let value = json(&dto);
        assert_eq!(value["runId"], serde_json::Value::Null);
        assert_eq!(
            value["attribution"],
            serde_json::json!({"kind": "unattributed"})
        );
        assert_eq!(value["handleHeld"], serde_json::json!(false));
        assert_eq!(value["name"], serde_json::json!("dropped.pdf"));
        let keys: Vec<&str> = value
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(value["recoveredFrom"], serde_json::Value::Null);
        assert_eq!(
            keys.len(),
            15,
            "the thirteen slice-5b keys plus handleHeld (5c) and recoveredFrom (5e), none a path: \
             {keys:?}"
        );
    }

    /// `artifact_publish`'s and `publications_list`'s payload: a registered
    /// publication carries AEC-001's `ref` shape `{ kind, id, locator }`
    /// with the Catalog identity as `locator`; a pending one carries no
    /// reference (HAP-001-R24). Never a device path.
    #[test]
    fn publication_dto_json_shapes_registered_and_pending() {
        let registered = super::PublicationDto {
            publication_id: "ab".repeat(32),
            state: super::ArtifactStateTag::Registered,
            reference: Some(super::PortableReferenceDto {
                kind: super::ReferenceKindTag::Artifact,
                id: "ab".repeat(32),
                locator: format!("main/{}", "ab".repeat(32)),
            }),
            provider_state: Some(super::ProviderStateTag::Pending),
            provider_reason: Some(super::ProviderReasonTag::NoRemote),
            catalog_id: Some(format!("main/{}", "ab".repeat(32))),
            names: vec!["report.pdf".to_string()],
            availability: super::AvailabilityTag::Local,
        };
        assert_eq!(
            json(&registered),
            serde_json::json!({
                "publicationId": "ab".repeat(32),
                "state": "registered",
                "reference": {"kind": "artifact", "id": "ab".repeat(32), "locator": format!("main/{}", "ab".repeat(32))},
                "providerState": "pending",
                "providerReason": "no-remote",
                "catalogId": format!("main/{}", "ab".repeat(32)),
                "names": ["report.pdf"],
                "availability": "local",
            })
        );
        let pending = super::PublicationDto {
            publication_id: "cd".repeat(32),
            state: super::ArtifactStateTag::RegistrationPending,
            reference: None,
            provider_state: None,
            provider_reason: None,
            catalog_id: None,
            names: vec!["report.pdf".to_string()],
            availability: super::AvailabilityTag::Unknown,
        };
        assert_eq!(
            json(&pending)["state"],
            serde_json::json!("registration-pending")
        );
        assert_eq!(json(&pending)["reference"], serde_json::json!(null));
        assert_eq!(json(&pending)["providerState"], serde_json::json!(null));
        assert_eq!(json(&pending)["catalogId"], serde_json::json!(null));
        assert_eq!(json(&pending)["availability"], serde_json::json!("unknown"));
    }

    /// Every artifact state token the shell can put on the wire is spelled
    /// as HAP-001's signal mapping spells it (HAP-001-R26).
    #[test]
    fn artifact_state_and_provider_state_tags_serialize_as_kebab_case() {
        use omnifrons_domain::publication::{ArtifactState, ProviderState};
        for state in ArtifactState::ALL {
            assert_eq!(
                json(&super::ArtifactStateTag::from(state)),
                serde_json::json!(state.as_str())
            );
        }
        for state in ProviderState::ALL {
            assert_eq!(
                json(&super::ProviderStateTag::from(state)),
                serde_json::json!(state.as_str())
            );
        }
    }

    /// The proposed AEC-001 kind `artifact.state`, as `artifact_publish`'s
    /// `onState` channel carries it: `{ kind: "artifact-state", payload:
    /// { publicationId, state, providerState } }` on every transition.
    #[test]
    fn artifact_state_frame_json_shape() {
        let frame = super::ArtifactStateFrame::ArtifactState {
            publication_id: "ab".repeat(32),
            state: super::ArtifactStateTag::PublishedLocal,
            provider_state: None,
            provider_reason: None,
        };
        assert_eq!(
            json(&frame),
            serde_json::json!({
                "kind": "artifact-state",
                "payload": {"publicationId": "ab".repeat(32), "state": "published-local", "providerState": null, "providerReason": null}
            })
        );
        let registered = super::ArtifactStateFrame::ArtifactState {
            publication_id: "ab".repeat(32),
            state: super::ArtifactStateTag::Registered,
            provider_state: Some(super::ProviderStateTag::Pending),
            provider_reason: Some(super::ProviderReasonTag::UnprovisionedSecret),
        };
        assert_eq!(
            json(&registered)["payload"]["providerState"],
            serde_json::json!("pending")
        );
        assert_eq!(
            json(&registered)["payload"]["providerReason"],
            serde_json::json!("unprovisioned-secret")
        );
    }

    /// The nine slice-5b error codes each render as their documented
    /// kebab-case token, with slash-free messages.
    #[test]
    fn slice_5b_error_codes_serialize_as_kebab_case() {
        let cases = [
            (ShellErrorCode::IntegrityMismatch, "integrity-mismatch"),
            (
                ShellErrorCode::DuplicatePublication,
                "duplicate-publication",
            ),
            (ShellErrorCode::WorkAreaInvalid, "work-area-invalid"),
            (ShellErrorCode::DestinationInvalid, "destination-invalid"),
            (ShellErrorCode::OutboxEscape, "outbox-escape"),
            (ShellErrorCode::OutboxLinked, "outbox-linked"),
            (ShellErrorCode::Refused, "refused"),
            (ShellErrorCode::CatalogUnavailable, "catalog-unavailable"),
            (ShellErrorCode::RunActive, "run-active"),
        ];
        for (code, token) in cases {
            let error = ShellError::new(code, "message");
            assert_eq!(json(&error)["code"], serde_json::json!(token));
        }
    }

    /// The six slice-5c error codes each render as their documented
    /// kebab-case token.
    #[test]
    fn slice_5c_error_codes_serialize_as_kebab_case() {
        let cases = [
            (ShellErrorCode::GuidanceFileInvalid, "guidance-file-invalid"),
            (ShellErrorCode::GuidanceFileChanged, "guidance-file-changed"),
            (
                ShellErrorCode::GuidanceBlockModified,
                "guidance-block-modified",
            ),
            (
                ShellErrorCode::GuidanceBlockMalformed,
                "guidance-block-malformed",
            ),
            (ShellErrorCode::GuidanceUnmanaged, "guidance-unmanaged"),
            (ShellErrorCode::SnapshotUnavailable, "snapshot-unavailable"),
            (
                ShellErrorCode::GuidanceOutboxIsProjectRoot,
                "guidance-outbox-is-project-root",
            ),
        ];
        for (code, token) in cases {
            let error = ShellError::new(code, "message");
            assert_eq!(json(&error)["code"], serde_json::json!(token));
        }
    }

    /// `kind` on every guidance command is `"guidance"` or `"ignore"` and
    /// nothing else.
    #[test]
    fn managed_file_kind_dto_deserializes_from_kebab_case_only() {
        let guidance: super::ManagedFileKindDto =
            serde_json::from_str("\"guidance\"").expect("guidance");
        assert_eq!(guidance, super::ManagedFileKindDto::Guidance);
        let ignore: super::ManagedFileKindDto = serde_json::from_str("\"ignore\"").expect("ignore");
        assert_eq!(ignore, super::ManagedFileKindDto::Ignore);
        assert!(serde_json::from_str::<super::ManagedFileKindDto>("\"other\"").is_err());
        assert!(serde_json::from_str::<super::ManagedFileKindDto>("\"Guidance\"").is_err());
        // Only `Guidance` and `Ignore` have a wire token; `Skills` is
        // refused (`TryFrom`), not silently dropped -- see
        // `src-tauri/src/ipc/guidance.rs`'s own
        // `managed_file_kind_dto_refuses_the_skills_kind_until_it_is_exposed_over_ipc`.
        for kind in [
            omnifrons_domain::guidance::ManagedFileKind::Guidance,
            omnifrons_domain::guidance::ManagedFileKind::Ignore,
        ] {
            let dto = super::ManagedFileKindDto::try_from(kind).expect("representable over IPC");
            assert_eq!(json(&dto), serde_json::json!(kind.as_str()));
            assert_eq!(omnifrons_domain::guidance::ManagedFileKind::from(dto), kind);
        }
    }

    /// The status and preview payloads (spike slice 5c): camelCase keys,
    /// fixed tokens, the digests short except the full `fileSha256` a
    /// request binds to -- never a path.
    #[test]
    fn guidance_status_and_preview_dto_json_shapes() {
        let status = super::GuidanceStatusDto {
            kind: super::ManagedFileKindDto::Guidance,
            file: "AGENTS.md".to_string(),
            exists: true,
            managed: super::ManagedStatusTag::Outdated,
            template_version: "hap-001-guidance-v1".to_string(),
            file_sha256: Some("ab".repeat(32)),
            file_sha256_short: Some("abababab".to_string()),
            snapshots: 2,
            pinned: 1,
            write_refusal: None,
        };
        assert_eq!(
            json(&status),
            serde_json::json!({
                "kind": "guidance",
                "file": "AGENTS.md",
                "exists": true,
                "managed": "outdated",
                "templateVersion": "hap-001-guidance-v1",
                "fileSha256": "ab".repeat(32),
                "fileSha256Short": "abababab",
                "snapshots": 2,
                "pinned": 1,
                "writeRefusal": null,
            })
        );
        assert_eq!(
            json(&super::GuidanceWriteRefusalTag::from(
                omnifrons_app::guidance::WriteRefusal::OutboxIsProjectRoot
            )),
            serde_json::json!("outbox-is-project-root")
        );
        for (status, token) in [
            (omnifrons_domain::guidance::ManagedStatus::Absent, "absent"),
            (
                omnifrons_domain::guidance::ManagedStatus::Current,
                "current",
            ),
            (
                omnifrons_domain::guidance::ManagedStatus::Outdated {
                    version: "v0".to_string(),
                },
                "outdated",
            ),
            (
                omnifrons_domain::guidance::ManagedStatus::Modified,
                "modified",
            ),
            (
                omnifrons_domain::guidance::ManagedStatus::Malformed,
                "malformed",
            ),
        ] {
            assert_eq!(
                json(&super::ManagedStatusTag::from(&status)),
                serde_json::json!(token)
            );
        }

        let preview = super::GuidancePreviewDto {
            kind: super::ManagedFileKindDto::Ignore,
            file: ".gitignore".to_string(),
            action: super::GuidanceActionTag::Insert,
            proposed: "# omnifrons:begin ignore ...".to_string(),
            file_sha256: None,
            file_sha256_short: None,
            result_sha256_short: "cdcdcdcd".to_string(),
        };
        assert_eq!(
            json(&preview),
            serde_json::json!({
                "kind": "ignore",
                "file": ".gitignore",
                "action": "insert",
                "proposed": "# omnifrons:begin ignore ...",
                "fileSha256": null,
                "fileSha256Short": null,
                "resultSha256Short": "cdcdcdcd",
            })
        );
        for (action, token) in [
            (super::GuidanceActionTag::Insert, "insert"),
            (super::GuidanceActionTag::Replace, "replace"),
            (super::GuidanceActionTag::NoOp, "no-op"),
            (super::GuidanceActionTag::Remove, "remove"),
            (super::GuidanceActionTag::Restore, "restore"),
        ] {
            assert_eq!(json(&action), serde_json::json!(token));
        }
    }

    /// The applied and snapshot payloads (spike slice 5c): ids as 16 hex,
    /// short digests, instants as ms since the epoch, a removed file's
    /// digest `null` -- never a path.
    #[test]
    fn guidance_applied_and_snapshot_dto_json_shapes() {
        let applied = super::GuidanceAppliedDto {
            kind: super::ManagedFileKindDto::Guidance,
            file: "AGENTS.md".to_string(),
            action: super::GuidanceActionTag::Remove,
            snapshot_id: Some("0123456789abcdef".to_string()),
            result_sha256_short: None,
        };
        assert_eq!(
            json(&applied),
            serde_json::json!({
                "kind": "guidance",
                "file": "AGENTS.md",
                "action": "remove",
                "snapshotId": "0123456789abcdef",
                "resultSha256Short": null,
            })
        );

        let snapshot = super::SnapshotDto {
            id: "0123456789abcdef".to_string(),
            kind: super::ManagedFileKindDto::Guidance,
            file: "AGENTS.md".to_string(),
            existed: false,
            sha256_short: "e3b0c442".to_string(),
            size: 0,
            taken_at: 1_725_782_401_000,
            pinned: true,
        };
        assert_eq!(
            json(&snapshot),
            serde_json::json!({
                "id": "0123456789abcdef",
                "kind": "guidance",
                "file": "AGENTS.md",
                "existed": false,
                "sha256Short": "e3b0c442",
                "size": 0,
                "takenAt": 1_725_782_401_000u64,
                "pinned": true,
            })
        );
    }

    /// `duplicate-publication` acknowledges the existing record in
    /// `detail`: its publication identity and Catalog identity (logical
    /// ids, never a path); the slice-2 `changed-since-approval` detail
    /// keeps its exact shape.
    #[test]
    fn shell_error_detail_shapes_for_both_carrying_codes() {
        let duplicate = ShellError::with_detail(
            ShellErrorCode::DuplicatePublication,
            "an artifact with this content is already registered for this project",
            ShellErrorDetail::DuplicatePublication {
                publication_id: "ab".repeat(32),
                catalog_id: format!("main/{}", "ab".repeat(32)),
            },
        );
        assert_eq!(
            json(&duplicate)["detail"],
            serde_json::json!({
                "publicationId": "ab".repeat(32),
                "catalogId": format!("main/{}", "ab".repeat(32)),
            })
        );
        let changed = ShellError::with_detail(
            ShellErrorCode::ChangedSinceApproval,
            "the executable's content has changed since it was approved",
            ShellErrorDetail::ChangedSinceApproval {
                recorded_sha256_short: "aaaaaaaa".to_string(),
                observed_sha256_short: "bbbbbbbb".to_string(),
            },
        );
        assert_eq!(
            json(&changed)["detail"],
            serde_json::json!({
                "recordedSha256Short": "aaaaaaaa",
                "observedSha256Short": "bbbbbbbb",
            })
        );
    }

    // -- Slice 5d: wrong-root detection, the three remedies, and the
    // run-end `misplaced` event --

    /// `wrongroot_status`'s payload: the output-discipline label, every
    /// disclosure HAP-001-R33 and R34 fix, and whether a scan has run.
    /// Never a path.
    #[test]
    fn wrong_root_status_dto_json_shape() {
        let dto = super::WrongRootStatusDto::of(
            omnifrons_domain::wrong_root::OutputDiscipline::Advisory,
            omnifrons_domain::scope::ScopeMode::Advisory,
            false,
            0,
        );
        assert_eq!(
            json(&dto),
            serde_json::json!({
                "outputDiscipline": "advisory",
                "scopeMode": "advisory",
                "disclosures": [
                    "a write inside the project but outside the outbox is detected after the \
                     run, never prevented",
                    "a write outside the project is possible and is detected after the run, \
                     not prevented",
                ],
                "scanned": false,
                "findings": 0,
            })
        );
        let enforced = super::WrongRootStatusDto::of(
            omnifrons_domain::wrong_root::OutputDiscipline::Enforced,
            omnifrons_domain::scope::ScopeMode::SandboxEnforced,
            true,
            2,
        );
        assert_eq!(
            json(&enforced)["outputDiscipline"],
            serde_json::json!("enforced")
        );
        assert_eq!(
            json(&enforced)["disclosures"]
                .as_array()
                .expect("array")
                .len(),
            1,
            "HAP-001-R34's disclosure is carried even under sandbox-enforced scope"
        );
    }

    /// `misplaced_list`'s row: the project-relative name, the facts taken
    /// from the file's own handle, the reason, and the three remedies --
    /// never a device path (RCS-001-R14).
    #[test]
    fn misplaced_dto_json_shape() {
        let finding = omnifrons_domain::wrong_root::MisplacedFinding::new(
            "docs/report.pdf",
            4096,
            omnifrons_domain::executable::Sha256Digest([0xab; 32]),
            omnifrons_domain::outbox::DetectedType::Pdf,
            omnifrons_domain::outbox::ArtifactClass::GeneratedHeavy,
            omnifrons_domain::wrong_root::WrongRootReason::InProjectOutsideOutbox,
        )
        .expect("a project-relative name");
        assert_eq!(
            json(&super::MisplacedDto::from_finding(&finding)),
            serde_json::json!({
                "name": "docs/report.pdf",
                "size": 4096,
                "sha256": "ab".repeat(32),
                "sha256Short": "abababab",
                "detectedType": "pdf",
                "class": "generated-heavy",
                "reason": "in-project-outside-outbox",
                "remedies": ["quarantine", "publish", "ignore"],
            })
        );
    }

    /// The run-end `misplaced` event: counts only, never a name or a path.
    #[test]
    fn misplaced_event_frame_json_shape() {
        let frame = HarnessFrame::event_dto(
            ProcessIdDto(42),
            10,
            0,
            super::AdapterEventDto::Misplaced {
                scanned: 12,
                findings: 2,
                ignored: 1,
                excluded: 3,
                unreadable: 0,
                truncated: false,
            },
        );
        assert_eq!(
            json(&frame),
            serde_json::json!({
                "stream": "event",
                "body": {
                    "id": 42, "seq": 10, "droppedBefore": 0,
                    "kind": "misplaced",
                    "payload": {
                        "scanned": 12, "findings": 2, "ignored": 1,
                        "excluded": 3, "unreadable": 0, "truncated": false
                    }
                }
            })
        );
    }

    /// `misplaced_remedy`'s payload, one shape per remedy.
    ///
    /// Each fixture is the shape the command actually emits (R3-021): a
    /// quarantine always carries its fixed `detail` token, an ignore always
    /// carries the digest it bound to and `originalKept: true`, and a
    /// publish carries the new entry's name with a null `detail`. A fixture
    /// that contradicts its producer pins a wire nothing sends.
    #[test]
    fn misplaced_remedy_dto_json_shape() {
        let quarantined = super::MisplacedRemedyDto {
            remedy: super::RemedyTag::Quarantine,
            outcome: super::RemedyOutcomeTag::Quarantined,
            name: Some("abababab-report.pdf".to_string()),
            sha256: Some("ab".repeat(32)),
            original_kept: Some(false),
            detail: Some("renamed".to_string()),
        };
        assert_eq!(
            json(&quarantined),
            serde_json::json!({
                "remedy": "quarantine",
                "outcome": "quarantined",
                "name": "abababab-report.pdf",
                "sha256": "ab".repeat(32),
                "originalKept": false,
                "detail": "renamed",
            })
        );
        let published = super::MisplacedRemedyDto {
            remedy: super::RemedyTag::Publish,
            outcome: super::RemedyOutcomeTag::CopiedToOutbox,
            name: Some("abababab-report.pdf".to_string()),
            sha256: Some("ab".repeat(32)),
            original_kept: Some(true),
            detail: None,
        };
        assert_eq!(
            json(&published),
            serde_json::json!({
                "remedy": "publish",
                "outcome": "copied-to-outbox",
                "name": "abababab-report.pdf",
                "sha256": "ab".repeat(32),
                "originalKept": true,
                "detail": null,
            })
        );
        let ignored = super::MisplacedRemedyDto {
            remedy: super::RemedyTag::Ignore,
            outcome: super::RemedyOutcomeTag::Ignored,
            name: None,
            sha256: Some("ab".repeat(32)),
            original_kept: Some(true),
            detail: None,
        };
        assert_eq!(
            json(&ignored),
            serde_json::json!({
                "remedy": "ignore",
                "outcome": "ignored",
                "name": null,
                "sha256": "ab".repeat(32),
                "originalKept": true,
                "detail": null,
            })
        );
    }

    /// `misplaced_remedy`'s `remedy` field parses the three tokens and
    /// nothing else.
    #[test]
    fn remedy_tag_deserializes_from_kebab_case_only() {
        for remedy in omnifrons_domain::wrong_root::Remedy::ALL {
            let parsed: super::RemedyTag =
                serde_json::from_str(&format!("\"{}\"", remedy.as_str())).expect("token");
            assert_eq!(json(&parsed), serde_json::json!(remedy.as_str()));
        }
        assert!(serde_json::from_str::<super::RemedyTag>("\"delete\"").is_err());
        assert!(serde_json::from_str::<super::RemedyTag>("\"Quarantine\"").is_err());
    }

    /// `catalog_repair_preview`'s payload: line numbers and tokens, never
    /// a line's content -- the Catalog is synchronized, untrusted text
    /// (HAP-001-R40) -- and never a path.
    #[test]
    fn catalog_repair_preview_dto_json_shape() {
        let dto = super::CatalogRepairPreviewDto {
            sha256: "ab".repeat(32),
            repairable: false,
            drops: vec![super::CatalogRepairDropDto {
                line: 4,
                rule: super::RepairRuleTag::DuplicateRecord,
                publication_id: Some("cd".repeat(32)),
            }],
            refusals: vec![super::CatalogRepairRefusalDto {
                line: 7,
                reason: super::RepairRefusalTag::CatalogIdMismatch,
            }],
            kept_records: 2,
        };
        assert_eq!(
            json(&dto),
            serde_json::json!({
                "sha256": "ab".repeat(32),
                "repairable": false,
                "drops": [{
                    "line": 4,
                    "rule": "duplicate-record",
                    "publicationId": "cd".repeat(32),
                }],
                "refusals": [{"line": 7, "reason": "catalog-id-mismatch"}],
                "keptRecords": 2,
            })
        );
        assert_eq!(
            json(&super::RepairRuleTag::DanglingAlias),
            serde_json::json!("dangling-alias")
        );
        assert_eq!(
            json(&super::RepairRefusalTag::Unparsable),
            serde_json::json!("unparsable")
        );
    }

    /// The two `as_str` methods on the app's own `RepairRule` and
    /// `RepairRefusal` publish the same tokens these two tags serialize
    /// to, and nothing else pinned them equal -- so a token renamed on one
    /// side would leave the other rendering the old one with every test
    /// green. Every variant, both directions, from the app's own lists.
    #[test]
    fn every_repair_token_is_the_same_on_both_sides_of_the_wire() {
        use omnifrons_app::catalog_repair::{RepairRefusal, RepairRule};

        for rule in RepairRule::ALL {
            assert_eq!(
                json(&super::RepairRuleTag::from(rule)),
                serde_json::json!(rule.as_str()),
                "{rule:?}",
            );
        }
        for refusal in RepairRefusal::ALL {
            assert_eq!(
                json(&super::RepairRefusalTag::from(refusal)),
                serde_json::json!(refusal.as_str()),
                "{refusal:?}",
            );
        }
        // And the lists are the whole enums: a variant added without being
        // listed leaves this count wrong.
        assert_eq!(RepairRule::ALL.len(), 2);
        assert_eq!(RepairRefusal::ALL.len(), 3);
    }

    /// `catalog_repair`'s payload: the binding it carried, the digest the
    /// file now has, and two counts. The pre-repair copy lives in the
    /// product work area and is never named here (HAP-001-R5).
    #[test]
    fn catalog_repaired_dto_json_shape() {
        let dto = super::CatalogRepairedDto {
            original_sha256: "ab".repeat(32),
            sha256: "cd".repeat(32),
            dropped_lines: 1,
            kept_records: 2,
        };
        assert_eq!(
            json(&dto),
            serde_json::json!({
                "originalSha256": "ab".repeat(32),
                "sha256": "cd".repeat(32),
                "droppedLines": 1,
                "keptRecords": 2,
            })
        );
    }

    /// `recovery_list`'s payload (HAP-001-R18): the digest the entry is
    /// filed under, the facts its own handle gave, the provenance this
    /// device's journal recorded, and -- since R1-004 -- the display name
    /// and class the approval would use. Never a path.
    #[test]
    fn recovery_entry_dto_json_shape() {
        let usable = super::RecoveryEntryDto {
            sha256: "ab".repeat(32),
            size: Some(4096),
            recovered_from: "cd".repeat(32),
            recovered_at: 1_725_782_400_000,
            display_name: "quarterly report.pdf".to_string(),
            class: Some("generated-heavy".to_string()),
            usable: true,
        };
        assert_eq!(
            json(&usable),
            serde_json::json!({
                "sha256": "ab".repeat(32),
                "size": 4096,
                "recoveredFrom": "cd".repeat(32),
                "recoveredAt": 1_725_782_400_000u64,
                "displayName": "quarterly report.pdf",
                "class": "generated-heavy",
                "usable": true,
            })
        );
        // An entry whose probe yielded nothing: no size and no class, and
        // the two are the same fact said twice (R1-004). The name is not
        // among them -- it comes from the journal, which answered.
        let unusable = super::RecoveryEntryDto {
            size: None,
            class: None,
            usable: false,
            ..usable
        };
        assert_eq!(json(&unusable)["size"], serde_json::Value::Null);
        assert_eq!(json(&unusable)["class"], serde_json::Value::Null);
        assert_eq!(json(&unusable)["usable"], serde_json::json!(false));
        assert_eq!(
            json(&unusable)["displayName"],
            serde_json::json!("quarterly report.pdf")
        );
    }

    /// The four slice-5e error codes each render as their documented
    /// kebab-case token. `catalog-corrupt` is distinct from the existing
    /// `catalog-unavailable`: a corrupt catalog has a repair to offer and
    /// an unreadable one has not.
    #[test]
    fn slice_5e_error_codes_serialize_as_kebab_case() {
        let cases = [
            (ShellErrorCode::CatalogCorrupt, "catalog-corrupt"),
            (ShellErrorCode::CatalogChanged, "catalog-changed"),
            (ShellErrorCode::RepairRefused, "repair-refused"),
            (ShellErrorCode::RecoveryUnknown, "recovery-unknown"),
            (ShellErrorCode::PlanStale, "plan-stale"),
        ];
        for (code, token) in cases {
            let error = ShellError::new(code, "message");
            assert_eq!(json(&error)["code"], serde_json::json!(token));
            assert!(
                !error.message.contains('/') && !error.message.contains('\\'),
                "a catalogue message never carries a path separator"
            );
        }
        assert_ne!(
            json(&ShellError::new(ShellErrorCode::CatalogCorrupt, "m"))["code"],
            json(&ShellError::new(ShellErrorCode::CatalogUnavailable, "m"))["code"],
        );
    }

    /// The three slice-5d error codes each render as their documented
    /// kebab-case token.
    #[test]
    fn slice_5d_error_codes_serialize_as_kebab_case() {
        let cases = [
            (ShellErrorCode::MisplacedUnknown, "misplaced-unknown"),
            (
                ShellErrorCode::QuarantineUnavailable,
                "quarantine-unavailable",
            ),
            (ShellErrorCode::ScanFailed, "scan-failed"),
        ];
        for (code, token) in cases {
            let error = ShellError::new(code, "message");
            assert_eq!(json(&error)["code"], serde_json::json!(token));
            assert!(
                !error.message.contains('/') && !error.message.contains('\\'),
                "a catalogue message never carries a path separator"
            );
        }
    }

    // -- ADR-0005 sub-slice 1h: agent-definition scan and verify --

    #[test]
    fn root_state_tag_serializes_as_kebab_case() {
        use omnifrons_domain::definition::RootState;
        let cases = [
            (RootState::Canonical, "canonical"),
            (RootState::ClaudeOnly, "claude-only"),
            (RootState::AgentsOnly, "agents-only"),
            (RootState::IdenticalCopies, "identical-copies"),
            (RootState::NearWrapper, "near-wrapper"),
            (RootState::HostExtras, "host-extras"),
            (RootState::Conflict, "conflict"),
            (RootState::Unsafe, "unsafe"),
            (RootState::None, "none"),
        ];
        for (state, token) in cases {
            let tag: super::RootStateTag = state.into();
            assert_eq!(json(&tag), serde_json::json!(token), "{token}");
        }
    }

    /// The domain's own tokens, spelled with hyphens instead of
    /// underscores.
    #[test]
    fn warning_code_tag_serializes_with_hyphens_not_underscores() {
        use omnifrons_domain::warnings::WarningCode;
        let cases = [
            (WarningCode::AncestorExposure, "ancestor-exposure"),
            (WarningCode::AncestorShadowing, "ancestor-shadowing"),
            (WarningCode::ChildNotMentioned, "child-not-mentioned"),
            (WarningCode::HostImports, "host-imports"),
            (WarningCode::HostImportsBoundary, "host-imports-boundary"),
            (WarningCode::ExtraHostFile, "extra-host-file"),
            (WarningCode::SizeCodex, "size-codex"),
            (WarningCode::SizeAntigravity, "size-antigravity"),
            (WarningCode::GeneratedStateDir, "generated-state-dir"),
        ];
        for (code, token) in cases {
            assert_eq!(code.as_str().replace('_', "-"), token, "{token}");
            let tag: super::WarningCodeTag = code.into();
            assert_eq!(json(&tag), serde_json::json!(token), "{token}");
        }
    }

    /// ADR-0005 sub-slice 1h's one new error code.
    #[test]
    fn definition_invalid_error_code_serializes_as_kebab_case() {
        let error = ShellError::new(ShellErrorCode::DefinitionInvalid, "message");
        assert_eq!(
            json(&error)["code"],
            serde_json::json!("definition-invalid")
        );
    }

    #[test]
    fn definition_reason_detail_json_shape() {
        let error = ShellError {
            code: ShellErrorCode::DefinitionInvalid,
            message: "message".to_string(),
            detail: Some(ShellErrorDetail::DefinitionReason {
                reason: "duplicate-identity-kind".to_string(),
            }),
        };
        assert_eq!(
            json(&error)["detail"],
            serde_json::json!({"reason": "duplicate-identity-kind"})
        );
    }

    #[test]
    fn identity_file_dto_json_shape_for_a_regular_file() {
        use omnifrons_domain::definition::{FileShape, IdentityKind};
        let report = omnifrons_app::definition::IdentityFileReport {
            kind: IdentityKind::Agents,
            bytes: 42,
            sha256: Some("ab".repeat(32)),
            shape: FileShape::Regular,
        };
        let dto: super::IdentityFileDto = (&report).into();
        let value = json(&dto);
        assert_eq!(
            value,
            serde_json::json!({
                "kind": "AGENTS.md",
                "sha256": "ab".repeat(32),
                "bytes": 42,
                "symlink": null,
            })
        );
        let keys: std::collections::BTreeSet<&str> = value
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys.into_iter().collect::<Vec<_>>(),
            vec!["bytes", "kind", "sha256", "symlink"]
        );
    }

    /// A symlink reads `sha256: null` -- only a regular file's content is
    /// ever hashed -- and carries its link target in `symlink`. See
    /// `identity_file_dto_json_shape_for_an_irregular_file` below for the
    /// other shape that also reads `sha256: null`, whose `symlink` reads
    /// `null` instead, like a regular file's.
    #[test]
    fn identity_file_dto_json_shape_for_a_symlink_has_no_digest() {
        use omnifrons_domain::definition::{FileShape, IdentityKind};
        let report = omnifrons_app::definition::IdentityFileReport {
            kind: IdentityKind::Claude,
            bytes: 0,
            sha256: None,
            shape: FileShape::Symlink {
                target: "AGENTS.md".to_string(),
            },
        };
        let dto: super::IdentityFileDto = (&report).into();
        assert_eq!(
            json(&dto),
            serde_json::json!({
                "kind": "CLAUDE.md",
                "sha256": null,
                "bytes": 0,
                "symlink": "AGENTS.md",
            })
        );
    }

    /// An irregular file reads `sha256: null` and `symlink: null`, like
    /// `identity_file_dto_json_shape_for_a_symlink_has_no_digest` above for
    /// the digest but the regular-file test for the symlink target: this is
    /// the wire shape of a regular file with no content and no digest,
    /// never a symlink's -- see `IdentityFileDto`'s own doc comment for why.
    #[test]
    fn identity_file_dto_json_shape_for_an_irregular_file() {
        use omnifrons_domain::definition::{FileShape, IdentityKind};
        let report = omnifrons_app::definition::IdentityFileReport {
            kind: IdentityKind::Gemini,
            bytes: 0,
            sha256: None,
            shape: FileShape::Irregular,
        };
        let dto: super::IdentityFileDto = (&report).into();
        assert_eq!(
            json(&dto),
            serde_json::json!({
                "kind": "GEMINI.md",
                "sha256": null,
                "bytes": 0,
                "symlink": null,
            })
        );
    }

    #[test]
    fn skills_dto_json_shape() {
        let report = omnifrons_app::definition::SkillsReport {
            discovered: vec!["skills/x/SKILL.md".to_string()],
            indexed: vec![],
            missing: vec!["skills/x/SKILL.md".to_string()],
            dangling: vec![],
            precedence: false,
        };
        let dto: super::SkillsDto = (&report).into();
        let value = json(&dto);
        assert_eq!(
            value,
            serde_json::json!({
                "discovered": ["skills/x/SKILL.md"],
                "indexed": [],
                "missing": ["skills/x/SKILL.md"],
                "dangling": [],
                "precedence": false,
            })
        );
        let keys: std::collections::BTreeSet<&str> = value
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys.into_iter().collect::<Vec<_>>(),
            vec!["dangling", "discovered", "indexed", "missing", "precedence"]
        );
    }

    #[test]
    fn parent_dto_json_shape_for_root_and_outside() {
        use omnifrons_domain::nesting::Parent;
        let root: super::ParentDto = (&Parent::Root(".".to_string())).into();
        assert_eq!(
            json(&root),
            serde_json::json!({"kind": "root", "path": "."})
        );
        let outside: super::ParentDto = (&Parent::Outside("/far".to_string())).into();
        assert_eq!(
            json(&outside),
            serde_json::json!({"kind": "outside", "path": "/far"})
        );
    }

    #[test]
    fn warning_dto_json_shape() {
        use omnifrons_domain::warnings::{Warning, WarningCode};
        let warning = Warning {
            code: WarningCode::ExtraHostFile,
            hosts: vec!["claude-code"],
            detail: "a host-specific file sits alongside the identity files".to_string(),
        };
        let dto: super::WarningDto = (&warning).into();
        let value = json(&dto);
        assert_eq!(
            value,
            serde_json::json!({
                "code": "extra-host-file",
                "hosts": ["claude-code"],
                "detail": "a host-specific file sits alongside the identity files",
            })
        );
        let keys: std::collections::BTreeSet<&str> = value
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys.into_iter().collect::<Vec<_>>(),
            vec!["code", "detail", "hosts"]
        );
    }

    #[test]
    fn agent_dto_json_shape_has_the_prototypes_nine_keys() {
        let report = omnifrons_app::definition::AgentReport {
            path: ".".to_string(),
            state: omnifrons_domain::definition::RootState::AgentsOnly,
            identity_files: vec![],
            title: Some("Fixture".to_string()),
            parent: None,
            nested: vec![],
            consent_required: false,
            skills: omnifrons_app::definition::SkillsReport {
                discovered: vec![],
                indexed: vec![],
                missing: vec![],
                dangling: vec![],
                precedence: false,
            },
            warnings: vec![],
            host_extras: vec![],
        };
        let dto: super::AgentDto = (&report).into();
        let value = json(&dto);
        assert_eq!(value["parent"], serde_json::json!(null));
        let keys: std::collections::BTreeSet<&str> = value
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys.into_iter().collect::<Vec<_>>(),
            vec![
                "consentRequired",
                "identityFiles",
                "nested",
                "parent",
                "path",
                "skills",
                "state",
                "title",
                "warnings",
            ]
        );
    }

    /// The port's own extension beyond the prototype's `ANCESTOR` key set
    /// (`path`, `identity_files`): `hostExtras`.
    #[test]
    fn ancestor_dto_json_shape_adds_host_extras_beyond_the_prototype() {
        let ancestor = omnifrons_domain::nesting::Ancestor {
            path: "/outside".to_string(),
            identity_files: vec!["AGENTS.md".to_string()],
            host_extras: vec!["CLAUDE.local.md".to_string()],
        };
        let dto: super::AncestorDto = (&ancestor).into();
        let value = json(&dto);
        assert_eq!(
            value,
            serde_json::json!({
                "path": "/outside",
                "identityFiles": ["AGENTS.md"],
                "hostExtras": ["CLAUDE.local.md"],
            })
        );
        let keys: std::collections::BTreeSet<&str> = value
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys.into_iter().collect::<Vec<_>>(),
            vec!["hostExtras", "identityFiles", "path"]
        );
    }

    #[test]
    fn definition_status_dto_json_shape_and_schema() {
        let workspace = omnifrons_app::WorkspaceRoot::new(std::env::temp_dir())
            .expect("the temp directory is a valid workspace root");
        let report = omnifrons_app::definition::ScanReport {
            ancestors: vec![],
            agents: vec![],
        };
        let dto = super::DefinitionStatusDto::from_report(&workspace, &report);
        let value = json(&dto);
        assert_eq!(
            value["schema"],
            serde_json::json!("omnifrons.definition-scan/1")
        );
        assert_eq!(
            value["root"],
            serde_json::json!(workspace.path().to_string_lossy())
        );
        let keys: std::collections::BTreeSet<&str> = value
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys.into_iter().collect::<Vec<_>>(),
            vec!["agents", "ancestors", "root", "schema"]
        );
    }

    /// Unlike the prototype's own `verify_agent` payload, this wire shape
    /// carries no `backups` key: this port keeps snapshots in its own
    /// store instead.
    #[test]
    fn definition_verify_dto_json_shape_has_no_backups_key() {
        let workspace = omnifrons_app::WorkspaceRoot::new(std::env::temp_dir())
            .expect("the temp directory is a valid workspace root");
        let report = omnifrons_app::definition::VerifyReport {
            state: omnifrons_domain::definition::RootState::None,
            canonical: false,
            problems: vec!["state is none".to_string()],
        };
        let dto = super::DefinitionVerifyDto::from_report(&workspace, ".", &report);
        let value = json(&dto);
        let nested = super::DefinitionVerifyDto::from_report(&workspace, "child", &report);
        assert_eq!(
            json(&nested)["agent"],
            serde_json::json!(workspace.path().join("child").to_string_lossy())
        );
        // A deeper target is built component by component, never by
        // joining the POSIX string, so separators are native everywhere.
        let deep = super::DefinitionVerifyDto::from_report(&workspace, "a/b", &report);
        let mut expected = workspace.path().to_path_buf();
        expected.push("a");
        expected.push("b");
        assert_eq!(
            json(&deep)["agent"],
            serde_json::json!(expected.to_string_lossy())
        );
        assert_eq!(
            json(&dto)["agent"],
            serde_json::json!(workspace.path().to_string_lossy())
        );
        assert_eq!(
            value["schema"],
            serde_json::json!("omnifrons.definition-verify/1")
        );
        let keys: std::collections::BTreeSet<&str> = value
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys.into_iter().collect::<Vec<_>>(),
            vec!["agent", "canonical", "problems", "schema", "state"]
        );
    }

    fn sha(byte: u8) -> Sha256Digest {
        Sha256Digest([byte; 32])
    }

    #[test]
    fn definition_preview_dto_serializes_a_planned_outcome_to_a_pinned_shape() {
        use omnifrons_app::definition_plan::PlanOutcome;
        use omnifrons_domain::definition::IdentityKind;
        use omnifrons_domain::definition_plan::{
            BlockDiff, BlockMode, InputFingerprint, Notice, Operation, Plan, PlanId,
        };
        use omnifrons_domain::guidance::ManagedFileKind;

        let workspace = omnifrons_app::WorkspaceRoot::new(std::env::temp_dir())
            .expect("the temp directory is a valid workspace root");
        let plan = Plan {
            workspace: "/ws".to_string(),
            agent: ".".to_string(),
            inputs: std::collections::BTreeMap::new(),
            operations: vec![
                Operation::WriteAgents {
                    source: IdentityKind::Claude,
                    after: sha(1),
                    before: InputFingerprint::Absent,
                },
                Operation::WriteWrapper {
                    kind: IdentityKind::Claude,
                    after: sha(2),
                    before: InputFingerprint::Sha256(sha(3)),
                },
                Operation::WriteBlock {
                    kind: ManagedFileKind::Skills,
                    mode: BlockMode::Append,
                    body: sha(4),
                    after: sha(5),
                    before: InputFingerprint::Symlink("elsewhere".to_string()),
                },
            ],
            block_diff: Some(BlockDiff {
                path: "AGENTS.md",
                before: vec![],
                after: vec!["<!-- begin -->".to_string()],
            }),
            notices: vec![Notice::PortableAgentFolder {
                path: ".backup".to_string(),
            }],
            id: PlanId([7; 32]),
        };
        let dto =
            super::DefinitionPreviewDto::from_outcome(&workspace, ".", &PlanOutcome::Planned(plan));
        let h = |b: u8| format!("{b:02x}").repeat(32);
        assert_eq!(
            json(&dto),
            serde_json::json!({
                "schema": "omnifrons.definition-preview/1",
                "agent": workspace.path().to_string_lossy(),
                "outcome": {
                    "kind": "planned",
                    "planId": h(7),
                    "workspace": "/ws",
                    "operations": [
                        {"op": "write-agents", "path": "AGENTS.md", "source": "CLAUDE.md",
                         "before": {"kind": "absent"}, "after": h(1)},
                        {"op": "write-wrapper", "path": "CLAUDE.md",
                         "before": {"kind": "sha256", "hex": h(3)}, "after": h(2)},
                        {"op": "write-block", "path": "AGENTS.md", "mode": "append",
                         "body": h(4), "before": {"kind": "symlink", "target": "elsewhere"},
                         "after": h(5)},
                    ],
                    "blockDiff": {"path": "AGENTS.md", "before": [], "after": ["<!-- begin -->"]},
                    "notices": [{"kind": "portable-agent-folder", "path": ".backup"}],
                },
            })
        );
    }

    #[test]
    fn block_mode_dto_serializes_to_the_domain_token_for_every_mode() {
        use omnifrons_domain::definition_plan::BlockMode;

        for mode in BlockMode::ALL {
            assert_eq!(
                json(&super::BlockModeDto::from(mode)),
                serde_json::json!(mode.as_str())
            );
        }
    }

    #[test]
    fn definition_preview_dto_serializes_a_refusal_and_the_other_fingerprints() {
        use omnifrons_app::definition_plan::PlanOutcome;
        use omnifrons_domain::definition_plan::{InputFingerprint, PlanRefusal};

        let workspace = omnifrons_app::WorkspaceRoot::new(std::env::temp_dir())
            .expect("the temp directory is a valid workspace root");
        let dto = super::DefinitionPreviewDto::from_outcome(
            &workspace,
            "child",
            &PlanOutcome::Refused(PlanRefusal::Conflict("the files differ".to_string())),
        );
        assert_eq!(
            json(&dto)["outcome"],
            serde_json::json!({
                "kind": "refused", "code": "conflict", "message": "the files differ"
            })
        );
        assert_eq!(
            json(&super::FingerprintDto::from(&InputFingerprint::Irregular)),
            serde_json::json!({"kind": "irregular"})
        );
    }

    #[test]
    fn definition_apply_dto_serializes_each_outcome_to_a_pinned_shape() {
        use omnifrons_app::apply_record::{AppliedFile, ApplyRecordId};
        use omnifrons_app::definition_apply::ApplyOutcome;
        use omnifrons_app::snapshot_store::SnapshotId;
        use omnifrons_domain::definition_plan::{InputFingerprint, PlanId, PlanRefusal};

        let workspace = omnifrons_app::WorkspaceRoot::new(std::env::temp_dir())
            .expect("the temp directory is a valid workspace root");
        let h = |b: u8| format!("{b:02x}").repeat(32);
        let applied = super::DefinitionApplyDto::from_outcome(
            &workspace,
            ".",
            &ApplyOutcome::Applied {
                plan_id: PlanId([7; 32]),
                record: ApplyRecordId("rec-1.json".to_string()),
                files: vec![
                    AppliedFile {
                        path: "AGENTS.md".to_string(),
                        before: InputFingerprint::Absent,
                        after: Some(sha(1)),
                        snapshot: None,
                    },
                    AppliedFile {
                        path: "CLAUDE.md".to_string(),
                        before: InputFingerprint::Sha256(sha(3)),
                        after: Some(sha(2)),
                        snapshot: Some(SnapshotId(255)),
                    },
                ],
            },
        );
        assert_eq!(
            json(&applied),
            serde_json::json!({
                "schema": "omnifrons.definition-apply/1",
                "agent": workspace.path().to_string_lossy(),
                "outcome": {
                    "kind": "applied",
                    "planId": h(7),
                    "record": "rec-1.json",
                    "files": [
                        {"path": "AGENTS.md", "before": {"kind": "absent"},
                         "after": h(1), "snapshot": null},
                        {"path": "CLAUDE.md", "before": {"kind": "sha256", "hex": h(3)},
                         "after": h(2), "snapshot": "00000000000000ff"},
                    ],
                },
            })
        );
        let noop = super::DefinitionApplyDto::from_outcome(
            &workspace,
            ".",
            &ApplyOutcome::NoOp {
                plan_id: PlanId([7; 32]),
            },
        );
        assert_eq!(
            json(&noop)["outcome"],
            serde_json::json!({"kind": "noop", "planId": h(7)})
        );
        let refused = super::DefinitionApplyDto::from_outcome(
            &workspace,
            ".",
            &ApplyOutcome::Refused(PlanRefusal::Unsafe("a link".to_string())),
        );
        assert_eq!(
            json(&refused)["outcome"],
            serde_json::json!({"kind": "refused", "code": "unsafe", "message": "a link"})
        );
    }

    #[test]
    fn definition_create_preview_dto_serializes_each_outcome_to_a_pinned_shape() {
        use omnifrons_app::definition_plan::PlanOutcome;
        use omnifrons_domain::definition_create::{AnswerError, AnswerProblem, ProvenanceEntry};
        use omnifrons_domain::definition_plan::{
            InputFingerprint, Notice, Operation, Plan, PlanId, PlanRefusal,
        };

        let workspace = omnifrons_app::WorkspaceRoot::new(std::env::temp_dir())
            .expect("the temp directory is a valid workspace root");
        let h = |b: u8| format!("{b:02x}").repeat(32);
        let plan = Plan {
            workspace: "/ws".to_string(),
            agent: ".".to_string(),
            inputs: std::collections::BTreeMap::new(),
            operations: vec![Operation::WriteGenerated {
                template_version: "adr-0005-create-v1".to_string(),
                answers_digest: sha(8),
                after: sha(1),
                before: InputFingerprint::Absent,
            }],
            block_diff: None,
            notices: vec![Notice::PortableAgentFolder {
                path: ".backup".to_string(),
            }],
            id: PlanId([7; 32]),
        };
        let provenance = vec![ProvenanceEntry {
            line: "- Your name is Harbor.".to_string(),
            said: vec!["call it Harbor".to_string()],
        }];
        let planned = super::DefinitionCreatePreviewDto::from_outcome(
            &workspace,
            ".",
            &PlanOutcome::Planned(plan),
            &provenance,
        );
        assert_eq!(
            json(&planned),
            serde_json::json!({
                "schema": "omnifrons.definition-create-preview/1",
                "agent": workspace.path().to_string_lossy(),
                "outcome": {
                    "kind": "planned",
                    "planId": h(7),
                    "workspace": "/ws",
                    "operations": [
                        {"op": "write-generated", "path": "AGENTS.md",
                         "templateVersion": "adr-0005-create-v1", "answersDigest": h(8),
                         "before": {"kind": "absent"}, "after": h(1)},
                    ],
                    "notices": [{"kind": "portable-agent-folder", "path": ".backup"}],
                    "provenance": [
                        {"line": "- Your name is Harbor.", "said": ["call it Harbor"]},
                    ],
                },
            })
        );
        let refused = super::DefinitionCreatePreviewDto::from_outcome(
            &workspace,
            ".",
            &PlanOutcome::Refused(PlanRefusal::IdentityExists("it exists".to_string())),
            &[],
        );
        assert_eq!(
            json(&refused)["outcome"],
            serde_json::json!({
                "kind": "refused", "code": "identity_exists", "message": "it exists"
            })
        );
        let invalid = super::DefinitionCreatePreviewDto::invalid(
            &workspace,
            ".",
            &[
                AnswerError {
                    field: "deliverables".to_string(),
                    index: Some(1),
                    part: Some("text".to_string()),
                    problem: AnswerProblem::Blank,
                },
                AnswerError {
                    field: "mystery".to_string(),
                    index: None,
                    part: None,
                    problem: AnswerProblem::UnknownField,
                },
            ],
        );
        assert_eq!(
            json(&invalid)["outcome"],
            serde_json::json!({
                "kind": "invalid",
                "problems": [
                    {"field": "deliverables", "index": 1, "part": "text",
                     "reason": "blank", "message": "must not be blank"},
                    {"field": "mystery", "index": null, "part": null,
                     "reason": "unknown_field", "message": "unknown field"},
                ],
            })
        );
    }

    #[test]
    fn definition_create_apply_dto_serializes_each_outcome_to_a_pinned_shape() {
        use omnifrons_app::apply_record::{AppliedFile, ApplyRecordId};
        use omnifrons_app::definition_apply::ApplyOutcome;
        use omnifrons_domain::definition_create::{AnswerError, AnswerProblem};
        use omnifrons_domain::definition_plan::{InputFingerprint, PlanId, PlanRefusal};

        let workspace = omnifrons_app::WorkspaceRoot::new(std::env::temp_dir())
            .expect("the temp directory is a valid workspace root");
        let h = |b: u8| format!("{b:02x}").repeat(32);
        let applied = super::DefinitionCreateApplyDto::from_outcome(
            &workspace,
            ".",
            &ApplyOutcome::Applied {
                plan_id: PlanId([7; 32]),
                record: ApplyRecordId("rec-1.json".to_string()),
                files: vec![AppliedFile {
                    path: "AGENTS.md".to_string(),
                    before: InputFingerprint::Absent,
                    after: Some(sha(1)),
                    snapshot: None,
                }],
            },
        );
        assert_eq!(
            json(&applied),
            serde_json::json!({
                "schema": "omnifrons.definition-create-apply/1",
                "agent": workspace.path().to_string_lossy(),
                "outcome": {
                    "kind": "applied",
                    "planId": h(7),
                    "record": "rec-1.json",
                    "files": [
                        {"path": "AGENTS.md", "before": {"kind": "absent"},
                         "after": h(1), "snapshot": null},
                    ],
                },
            })
        );
        let noop = super::DefinitionCreateApplyDto::from_outcome(
            &workspace,
            ".",
            &ApplyOutcome::NoOp {
                plan_id: PlanId([7; 32]),
            },
        );
        assert_eq!(
            json(&noop)["outcome"],
            serde_json::json!({"kind": "noop", "planId": h(7)})
        );
        let refused = super::DefinitionCreateApplyDto::from_outcome(
            &workspace,
            ".",
            &ApplyOutcome::Refused(PlanRefusal::NestedAgent("under another".to_string())),
        );
        assert_eq!(
            json(&refused)["outcome"],
            serde_json::json!({
                "kind": "refused", "code": "nested_agent", "message": "under another"
            })
        );
        let invalid = super::DefinitionCreateApplyDto::invalid(
            &workspace,
            ".",
            &[AnswerError {
                field: "answers".to_string(),
                index: None,
                part: None,
                problem: AnswerProblem::NotAnObjectDocument,
            }],
        );
        assert_eq!(
            json(&invalid)["outcome"],
            serde_json::json!({
                "kind": "invalid",
                "problems": [
                    {"field": "answers", "index": null, "part": null,
                     "reason": "not_an_object_document", "message": "must be a JSON object"},
                ],
            })
        );
    }

    #[test]
    fn definition_field_dto_serializes_the_catalogue_row_shape() {
        let catalogue = super::DefinitionFieldDto::catalogue();
        assert_eq!(catalogue.len(), 11);
        assert_eq!(
            json(&catalogue[2]),
            serde_json::json!({
                "key": "deliverables",
                "required": true,
                "list": true,
                "prompt": "What are the main deliverables the agent produces?",
            })
        );
    }

    #[test]
    fn definition_host_dto_lists_the_ten_table_rows_in_order() {
        let hosts = super::DefinitionHostDto::catalogue();
        assert_eq!(hosts.len(), 10);
        assert_eq!(
            hosts.last().map(|host| host.name.as_str()),
            Some("Hermes Agent")
        );
        assert_eq!(
            json(&hosts[0]),
            serde_json::json!({
                "name": "Claude Code",
                "files": ["CLAUDE.md", ".claude/CLAUDE.md", "CLAUDE.local.md"],
                "fallbackFiles": ["AGENTS.md", ".claude/AGENTS.md"],
                "accessed": "2026-09-25",
                "status": "Verified",
                "source": "https://code.claude.com/docs/en/memory",
            })
        );
    }

    /// One switch check as the shell serializes it, for the pinned shapes
    /// below.
    fn switch_check_json(
        adapter: &str,
        host: Option<&str>,
        verdict: omnifrons_domain::switch_check::SwitchVerdict,
        reference: Option<omnifrons_domain::switch_check::DefinitionReference>,
    ) -> serde_json::Value {
        let adapter = omnifrons_domain::adapter::AdapterId::parse(adapter).expect("a built-in");
        let check = omnifrons_app::switch_check::SwitchCheck {
            host: host.map(str::to_string),
            verdict,
            reference,
        };
        json(&super::DefinitionSwitchCheckDto::from_check(
            &adapter, &check,
        ))
    }

    fn switch_site(
        root: &[&str],
        ancestors: &[(&str, &[&str])],
    ) -> omnifrons_domain::switch_check::SwitchSite {
        omnifrons_domain::switch_check::SwitchSite {
            root_files: root.iter().map(|name| (*name).to_string()).collect(),
            ancestors: ancestors
                .iter()
                .map(
                    |(path, files)| omnifrons_domain::switch_check::AncestorSite {
                        path: (*path).to_string(),
                        files: files.iter().map(|name| (*name).to_string()).collect(),
                    },
                )
                .collect(),
        }
    }

    #[test]
    fn definition_switch_check_reaches_json_literal() {
        let verdict = omnifrons_domain::switch_check::switch_check(
            "Claude Code",
            &switch_site(&["CLAUDE.md"], &[]),
        );
        let reference =
            omnifrons_domain::switch_check::DefinitionReference::new("AGENTS.md", "ab".repeat(32))
                .expect("a valid reference");
        assert_eq!(
            switch_check_json("claude-code", Some("Claude Code"), verdict, Some(reference)),
            serde_json::json!({
                "schema": "omnifrons.definition-switch-check/1",
                "adapter": "claude-code",
                "host": "Claude Code",
                "verdict": {
                    "kind": "reaches",
                    "file": "CLAUDE.md",
                    "line": "Claude Code reaches the definition through CLAUDE.md (row accessed 2026-09-25, verified)",
                    "claim": {
                        "host": "Claude Code",
                        "source": "https://code.claude.com/docs/en/memory",
                        "accessed": "2026-09-25",
                        "status": "Verified"
                    }
                },
                "reference": { "path": "AGENTS.md", "digest": "ab".repeat(32) }
            })
        );
    }

    #[test]
    fn definition_switch_check_unreached_json_literal() {
        let verdict = omnifrons_domain::switch_check::switch_check(
            "Claude Code",
            &switch_site(&["AGENTS.md"], &[("/outer", &["CLAUDE.md"])]),
        );
        assert_eq!(
            switch_check_json("claude-code", Some("Claude Code"), verdict, None),
            serde_json::json!({
                "schema": "omnifrons.definition-switch-check/1",
                "adapter": "claude-code",
                "host": "Claude Code",
                "verdict": {
                    "kind": "unreached",
                    "expected": ["CLAUDE.md", ".claude/CLAUDE.md", "CLAUDE.local.md"],
                    "shadowedBy": { "path": "/outer", "file": "CLAUDE.md" },
                    "fallback": "AGENTS.md",
                    "line": "Claude Code does not reach the definition: AGENTS.md is shadowed by CLAUDE.md in /outer",
                    "claim": {
                        "host": "Claude Code",
                        "source": "https://code.claude.com/docs/en/memory",
                        "accessed": "2026-09-25",
                        "status": "Verified"
                    }
                },
                "reference": null
            })
        );
    }

    #[test]
    fn definition_switch_check_uncertain_json_literals() {
        let adapter = omnifrons_domain::adapter::AdapterId::pty_cli();
        let no_host = omnifrons_domain::switch_check::switch_check_for_adapter(
            &adapter,
            None,
            &switch_site(&[], &[]),
        );
        assert_eq!(
            switch_check_json("pty-cli", None, no_host, None),
            serde_json::json!({
                "schema": "omnifrons.definition-switch-check/1",
                "adapter": "pty-cli",
                "host": null,
                "verdict": {
                    "kind": "uncertain",
                    "reason": "no-host-chosen",
                    "name": null,
                    "line": "No host is chosen for adapter pty-cli: the check is uncertain"
                },
                "reference": null
            })
        );
        let unknown = omnifrons_domain::switch_check::switch_check("Nope", &switch_site(&[], &[]));
        assert_eq!(
            switch_check_json("pty-cli", Some("Nope"), unknown, None)["verdict"],
            serde_json::json!({
                "kind": "uncertain",
                "reason": "unknown-host",
                "name": "Nope",
                "line": "No loader row for host Nope: the check is uncertain"
            })
        );
    }

    #[test]
    fn definition_switch_check_line_escapes_a_newline_in_the_name() {
        let unknown =
            omnifrons_domain::switch_check::switch_check("No\npe", &switch_site(&[], &[]));
        assert_eq!(
            switch_check_json("pty-cli", Some("No\npe"), unknown, None)["verdict"],
            serde_json::json!({
                "kind": "uncertain",
                "reason": "unknown-host",
                "name": "No\npe",
                "line": "No loader row for host No\\npe: the check is uncertain"
            })
        );
    }

    /// The switch error codes each render as their documented kebab-case
    /// token (checkpoint-and-restart switching).
    #[test]
    fn switch_error_codes_serialize_as_kebab_case() {
        let cases = [
            (ShellErrorCode::NoRunToSwitch, "no-run-to-switch"),
            (ShellErrorCode::CheckpointUnknown, "checkpoint-unknown"),
            (
                ShellErrorCode::CheckpointStoreUnavailable,
                "checkpoint-store-unavailable",
            ),
            (
                ShellErrorCode::CheckpointUnverified,
                "checkpoint-unverified",
            ),
            (ShellErrorCode::CheckpointMalformed, "checkpoint-malformed"),
            (ShellErrorCode::ProjectMismatch, "project-mismatch"),
            (
                ShellErrorCode::InventoryUnavailable,
                "inventory-unavailable",
            ),
            (ShellErrorCode::CheckpointConcluded, "checkpoint-concluded"),
        ];
        for (code, token) in cases {
            let error = ShellError::new(code, "message");
            assert_eq!(json(&error)["code"], serde_json::json!(token));
        }
    }

    /// A pending switch row, for the pinned shapes below.
    fn pending_switch(
        state: omnifrons_app::switch::SwitchState,
        started: bool,
    ) -> omnifrons_app::switch::PendingSwitch {
        omnifrons_app::switch::PendingSwitch {
            id: omnifrons_app::switch::CheckpointId::new("checkpoint-1795770799-0")
                .expect("valid id"),
            created_unix_seconds: 1_795_770_799,
            outgoing: omnifrons_domain::adapter::AdapterId::claude_code(),
            target: omnifrons_domain::adapter::AdapterId::stream_json_cli(),
            state,
            started,
        }
    }

    /// `switch_list_pending`'s payload: the exact camelCase wire shape of a
    /// prepared row, an interrupted one and an unreadable one. No path, no
    /// goal text and no inventory cross the wire.
    #[test]
    fn switch_pending_json_literal() {
        use super::{SwitchPendingDto, SwitchPendingRowDto};
        use omnifrons_app::switch::{SwitchReason, SwitchState};

        let dto = SwitchPendingDto::new(vec![
            SwitchPendingRowDto::readable(&pending_switch(SwitchState::Ready, false)),
            SwitchPendingRowDto::readable(&pending_switch(
                SwitchState::Uncertain(vec![SwitchReason::PreviouslyStarted]),
                true,
            )),
            SwitchPendingRowDto::unreadable(
                "checkpoint-5-1",
                ShellErrorCode::CheckpointUnverified,
                true,
            ),
            SwitchPendingRowDto::unreadable(
                "checkpoint-6-0",
                ShellErrorCode::CheckpointStoreUnavailable,
                false,
            ),
        ]);

        assert_eq!(
            json(&dto),
            serde_json::json!({
                "schema": "omnifrons.switch-pending/1",
                "switches": [
                    {
                        "kind": "readable",
                        "checkpointId": "checkpoint-1795770799-0",
                        "createdUnixSeconds": 1_795_770_799_u64,
                        "outgoingAdapter": "claude-code",
                        "targetAdapter": "stream-json-cli",
                        "state": "prepared",
                        "reasons": [],
                        "started": false
                    },
                    {
                        "kind": "readable",
                        "checkpointId": "checkpoint-1795770799-0",
                        "createdUnixSeconds": 1_795_770_799_u64,
                        "outgoingAdapter": "claude-code",
                        "targetAdapter": "stream-json-cli",
                        "state": "uncertain",
                        "reasons": ["previously-started"],
                        "started": true
                    },
                    {
                        "kind": "unreadable",
                        "checkpointId": "checkpoint-5-1",
                        "code": "checkpoint-unverified",
                        "cancellable": true
                    },
                    {
                        "kind": "unreadable",
                        "checkpointId": "checkpoint-6-0",
                        "code": "checkpoint-store-unavailable",
                        "cancellable": false
                    }
                ]
            })
        );
    }

    /// No row, no switch: the empty list is `[]`, never omitted.
    #[test]
    fn switch_pending_with_no_row_serializes_an_empty_list() {
        assert_eq!(
            json(&super::SwitchPendingDto::new(Vec::new())),
            serde_json::json!({"schema": "omnifrons.switch-pending/1", "switches": []})
        );
    }

    /// `checkpoint-concluded` carries the outcome the switch already came
    /// to, as its HTP-001-R1 token.
    #[test]
    fn checkpoint_concluded_json_literal() {
        use super::{ShellErrorDetail, SwitchOutcomeTag};

        let error = ShellError::with_detail(
            ShellErrorCode::CheckpointConcluded,
            "the switch has already concluded",
            ShellErrorDetail::CheckpointConcluded {
                outcome: SwitchOutcomeTag::Claimed,
            },
        );
        assert_eq!(
            json(&error),
            serde_json::json!({
                "code": "checkpoint-concluded",
                "message": "the switch has already concluded",
                "detail": { "outcome": "claimed" },
            })
        );
    }

    /// The switch's closed sets reach the wire as kebab-case tokens.
    #[test]
    fn switch_tags_serialize_as_kebab_case() {
        use super::{SwitchCheckpointStateTag, SwitchOutcomeTag, SwitchReasonTag};
        assert_eq!(
            json(&[
                SwitchReasonTag::RunNotTerminal,
                SwitchReasonTag::DescendantsUnproven,
                SwitchReasonTag::InventoryIncomplete,
                SwitchReasonTag::WorkspaceChanged,
                SwitchReasonTag::PreviouslyStarted,
            ]),
            serde_json::json!([
                "run-not-terminal",
                "descendants-unproven",
                "inventory-incomplete",
                "workspace-changed",
                "previously-started"
            ])
        );
        assert_eq!(
            json(&[
                SwitchCheckpointStateTag::Prepared,
                SwitchCheckpointStateTag::Uncertain
            ]),
            serde_json::json!(["prepared", "uncertain"])
        );
        assert_eq!(
            json(&[
                SwitchOutcomeTag::Claimed,
                SwitchOutcomeTag::Uncertain,
                SwitchOutcomeTag::Aborted
            ]),
            serde_json::json!(["claimed", "uncertain", "aborted"])
        );
    }

    /// Each domain reason maps to the token of the same name, and the
    /// shell's `workspace-changed` to its own.
    #[test]
    fn switch_reasons_map_from_the_domain_tokens() {
        use super::SwitchReasonTag;
        use omnifrons_app::switch::SwitchReason;
        use omnifrons_domain::switch_checkpoint::Unproven;
        for reason in [
            Unproven::RunNotTerminal,
            Unproven::DescendantsUnproven,
            Unproven::InventoryIncomplete,
        ] {
            assert_eq!(
                json(&SwitchReasonTag::from(reason)),
                serde_json::json!(reason.as_str())
            );
        }
        assert_eq!(
            json(&SwitchReasonTag::from(SwitchReason::WorkspaceChanged)),
            serde_json::json!(omnifrons_app::switch::WORKSPACE_CHANGED)
        );
        assert_eq!(
            json(&SwitchReasonTag::from(SwitchReason::PreviouslyStarted)),
            serde_json::json!(omnifrons_app::switch::PREVIOUSLY_STARTED)
        );
    }

    /// A restart's result and consistency are tagged by `kind`, fields in
    /// camelCase; consistency carries counts and never a name.
    #[test]
    fn switch_restart_results_and_consistency_are_tagged_by_kind() {
        use super::{SwitchConsistencyDto, SwitchOutcomeTag, SwitchRestartResultDto};
        assert_eq!(
            json(&SwitchRestartResultDto::NeedsReview),
            serde_json::json!({"kind": "needs-review"})
        );
        assert_eq!(
            json(&SwitchRestartResultDto::Started {
                outcome: SwitchOutcomeTag::Claimed,
                process: ProcessIdDto(7),
            }),
            serde_json::json!({"kind": "started", "outcome": "claimed", "process": 7})
        );
        assert_eq!(
            json(&SwitchRestartResultDto::SpawnFailed {
                outcome: SwitchOutcomeTag::Uncertain,
                error: ShellError::new(ShellErrorCode::Unapproved, "m"),
            }),
            serde_json::json!({
                "kind": "spawn-failed",
                "outcome": "uncertain",
                "error": {"code": "unapproved", "message": "m"}
            })
        );
        assert_eq!(
            json(&SwitchConsistencyDto::Changed {
                added: 1,
                removed: 2,
                modified: 3,
            }),
            serde_json::json!({"kind": "changed", "added": 1, "removed": 2, "modified": 3})
        );
        assert_eq!(
            json(&SwitchConsistencyDto::Consistent),
            serde_json::json!({"kind": "consistent"})
        );
        assert_eq!(
            json(&SwitchConsistencyDto::Unproven),
            serde_json::json!({"kind": "unproven"})
        );
    }

    /// The vault's error codes cross as kebab-case tokens the renderer's
    /// catalogue names.
    #[test]
    fn vault_error_codes_serialize_as_kebab_case() {
        for (code, token) in [
            (ShellErrorCode::VaultBlocked, "vault-blocked"),
            (
                ShellErrorCode::VaultInsideWorkspace,
                "vault-inside-workspace",
            ),
            (
                ShellErrorCode::VaultInsideWorkArea,
                "vault-inside-work-area",
            ),
            (
                ShellErrorCode::VaultContainsWorkspace,
                "vault-contains-workspace",
            ),
            (
                ShellErrorCode::VaultContainsWorkArea,
                "vault-contains-work-area",
            ),
            (ShellErrorCode::VaultUnusable, "vault-unusable"),
            (ShellErrorCode::NoVaultSelected, "no-vault-selected"),
            (
                ShellErrorCode::VaultConfigUnavailable,
                "vault-config-unavailable",
            ),
            (
                ShellErrorCode::VaultPickerUnavailable,
                "vault-picker-unavailable",
            ),
        ] {
            assert_eq!(
                json(&ShellError::new(code, "m")),
                serde_json::json!({"code": token, "message": "m"})
            );
        }
    }

    /// Every vault state has its own wire shape: no vault shows no path and
    /// nothing else; a blocked vault lists its notes (vault-relative) with
    /// their reasons, the incomplete notice and the total.
    #[test]
    fn the_vault_dto_has_one_shape_per_state() {
        use super::VaultDto;
        use crate::vault_state::{Unavailable, VaultStatus};
        use omnifrons_domain::handoff::manifest::RepoPath;
        use omnifrons_domain::vault::{BlockReason, BlockingEntry, Incomplete};

        assert_eq!(
            json(&VaultDto::new(None, &VaultStatus::NotConfigured)),
            serde_json::json!({
                "schema": "omnifrons.vault/1", "displayPath": null, "state": "not-configured",
                "notes": [], "totalNotes": 0, "incomplete": null, "unavailable": null
            })
        );
        let path = std::path::Path::new("/home/someone/vault");
        for (status, state) in [
            (VaultStatus::Checking, "checking"),
            (VaultStatus::Clear, "clear"),
        ] {
            assert_eq!(
                json(&VaultDto::new(Some(path), &status)),
                serde_json::json!({
                    "schema": "omnifrons.vault/1", "displayPath": "/home/someone/vault",
                    "state": state, "notes": [], "totalNotes": 0,
                    "incomplete": null, "unavailable": null
                })
            );
        }
        let blocked = VaultStatus::Blocked {
            entries: vec![
                BlockingEntry {
                    path: RepoPath::new("a/one.md").expect("path"),
                    reason: BlockReason::CloudOnly,
                },
                BlockingEntry {
                    path: RepoPath::new("two.md").expect("path"),
                    reason: BlockReason::Unreadable,
                },
            ],
            incomplete: Some(Incomplete::EntryCapReached),
        };
        assert_eq!(
            json(&VaultDto::new(Some(path), &blocked)),
            serde_json::json!({
                "schema": "omnifrons.vault/1", "displayPath": "/home/someone/vault",
                "state": "blocked",
                "notes": [
                    {"path": "a/one.md", "reason": "cloud-only"},
                    {"path": "two.md", "reason": "unreadable"}
                ],
                "totalNotes": 2, "incomplete": "entry-cap-reached", "unavailable": null
            })
        );
        for (reason, token) in [
            (Unavailable::ConfigUnreadable, "config-unreadable"),
            (Unavailable::NotUsable, "not-usable"),
            (Unavailable::InsideWorkspace, "inside-workspace"),
            (Unavailable::InsideWorkArea, "inside-work-area"),
            (Unavailable::ContainsWorkspace, "contains-workspace"),
            (Unavailable::ContainsWorkArea, "contains-work-area"),
            (Unavailable::WorkAreaUnusable, "work-area-unusable"),
            (Unavailable::RootUnreadable, "root-unreadable"),
            (
                Unavailable::IgnoreRulesUnavailable,
                "ignore-rules-unavailable",
            ),
            (Unavailable::CheckFailed, "check-failed"),
            (Unavailable::CheckTimedOut, "check-timed-out"),
        ] {
            let value = json(&VaultDto::new(None, &VaultStatus::Unavailable(reason)));
            assert_eq!(value["state"], "unavailable");
            assert_eq!(value["unavailable"], token);
            assert_eq!(value["displayPath"], serde_json::Value::Null);
        }
    }

    /// The blocked list is bounded: the first notes cross, the total says
    /// how many there are.
    #[test]
    fn a_long_blocked_list_is_bounded_with_its_total() {
        use super::{VAULT_NOTES_MAX, VaultDto};
        use crate::vault_state::VaultStatus;
        use omnifrons_domain::handoff::manifest::RepoPath;
        use omnifrons_domain::vault::{BlockReason, BlockingEntry};

        let entries: Vec<BlockingEntry> = (0..VAULT_NOTES_MAX + 25)
            .map(|index| BlockingEntry {
                path: RepoPath::new(format!("note-{index:04}.md")).expect("path"),
                reason: BlockReason::CloudOnly,
            })
            .collect();
        let value = json(&VaultDto::new(
            None,
            &VaultStatus::Blocked {
                entries,
                incomplete: None,
            },
        ));
        assert_eq!(
            value["notes"].as_array().expect("notes").len(),
            VAULT_NOTES_MAX
        );
        assert_eq!(value["notes"][0]["path"], "note-0000.md");
        assert_eq!(value["totalNotes"], VAULT_NOTES_MAX + 25);
    }

    /// Issue #269: the provider and hydration codes, each its own kebab
    /// token on the wire, and each message path-free (no `/`).
    #[test]
    fn the_provider_codes_have_their_own_wire_tokens_and_path_free_messages() {
        for (code, token) in [
            (
                ShellErrorCode::ProviderNotConfigured,
                "provider-not-configured",
            ),
            (
                ShellErrorCode::ProviderApprovalStale,
                "provider-approval-stale",
            ),
            (
                ShellErrorCode::ProviderConfigUnavailable,
                "provider-config-unavailable",
            ),
            (
                ShellErrorCode::ProviderUnprovisioned,
                "provider-unprovisioned",
            ),
            (ShellErrorCode::ProviderUnapproved, "provider-unapproved"),
            (ShellErrorCode::ProviderUnavailable, "provider-unavailable"),
            (ShellErrorCode::ProviderRefused, "provider-refused"),
            (
                ShellErrorCode::ProviderObjectMissing,
                "provider-object-missing",
            ),
            (ShellErrorCode::OverLimit, "over-limit"),
            (
                ShellErrorCode::ObservationUnavailable,
                "observation-unavailable",
            ),
            (ShellErrorCode::TransferInFlight, "transfer-in-flight"),
        ] {
            assert_eq!(
                json(&ShellError::new(code, "m")),
                serde_json::json!({"code": token, "message": "m"})
            );
        }
    }

    /// Each code of the Engram Git Sync profile has its own kebab-case
    /// token on the wire.
    #[test]
    fn the_memory_codes_have_their_own_wire_tokens() {
        for (code, token) in [
            (
                ShellErrorCode::MemoryRepositoryInvalid,
                "memory-repository-invalid",
            ),
            (
                ShellErrorCode::MemoryProjectInvalid,
                "memory-project-invalid",
            ),
            (
                ShellErrorCode::MemoryConfigUnavailable,
                "memory-config-unavailable",
            ),
            (ShellErrorCode::MemoryNotEngram, "memory-not-engram"),
            (ShellErrorCode::MemoryImportPending, "memory-import-pending"),
            (ShellErrorCode::MemoryConflicted, "memory-conflicted"),
            (ShellErrorCode::AuthorityConflict, "authority-conflict"),
            (ShellErrorCode::MemoryExportFailed, "memory-export-failed"),
            (
                ShellErrorCode::MemoryExportConcurrent,
                "memory-export-concurrent",
            ),
            (
                ShellErrorCode::MemoryOperationInProgress,
                "memory-operation-in-progress",
            ),
            (ShellErrorCode::MemoryDiverged, "memory-diverged"),
            (ShellErrorCode::MemoryLocalChanges, "memory-local-changes"),
            (ShellErrorCode::MemoryImportFailed, "memory-import-failed"),
            (
                ShellErrorCode::MemoryImportIncomplete,
                "memory-import-incomplete",
            ),
            (
                ShellErrorCode::MemoryPullInterrupted,
                "memory-pull-interrupted",
            ),
            (ShellErrorCode::MemoryPullFailed, "memory-pull-failed"),
            (ShellErrorCode::MemoryReceiveFirst, "memory-receive-first"),
            (ShellErrorCode::MemoryNoUpstream, "memory-no-upstream"),
            (ShellErrorCode::MemoryOffline, "memory-offline"),
            (ShellErrorCode::MemoryAuthFailed, "memory-auth-failed"),
            (ShellErrorCode::MemoryPushRejected, "memory-push-rejected"),
            (ShellErrorCode::MemoryNoIdentity, "memory-no-identity"),
            (ShellErrorCode::MemoryEngramIgnored, "memory-engram-ignored"),
            (ShellErrorCode::MemoryRepoBusy, "memory-repo-busy"),
            (ShellErrorCode::MemoryRepoUnusable, "memory-repo-unusable"),
            (
                ShellErrorCode::MemoryLedgerUnavailable,
                "memory-ledger-unavailable",
            ),
            (
                ShellErrorCode::MemoryEngramUnsupported,
                "memory-engram-unsupported",
            ),
            (
                ShellErrorCode::MemoryPublishInterrupted,
                "memory-publish-interrupted",
            ),
            (
                ShellErrorCode::MemoryReceiveInterrupted,
                "memory-receive-interrupted",
            ),
            (
                ShellErrorCode::MemoryReceiveFirstUnrecorded,
                "memory-receive-first-unrecorded",
            ),
        ] {
            assert_eq!(
                json(&ShellError::new(code, "m")),
                serde_json::json!({"code": token, "message": "m"})
            );
        }
    }

    /// R27: every availability token the shell can put on the wire,
    /// including `remote-only`, is the domain's own token.
    #[test]
    fn availability_tags_serialize_as_the_domain_tokens() {
        use omnifrons_domain::publication::Availability;
        for availability in Availability::ALL {
            assert_eq!(
                json(&super::AvailabilityTag::from(availability)),
                serde_json::json!(availability.as_str())
            );
        }
    }

    /// The adapter's reason tokens read into the closed set; one this
    /// version does not know is `other`, never the free text.
    #[test]
    fn provider_reason_tokens_read_into_a_closed_set() {
        for (reason, token) in [
            ("no remote", "no-remote"),
            ("unprovisioned-secret", "unprovisioned-secret"),
            ("provider-unavailable", "provider-unavailable"),
            ("provider-failed", "provider-failed"),
            ("provider-unapproved", "provider-unapproved"),
            ("locator-broken", "locator-broken"),
            ("anything else at /home/user", "other"),
        ] {
            assert_eq!(
                json(&super::ProviderReasonTag::from_reason(reason)),
                serde_json::json!(token)
            );
        }
    }

    /// A publication after step 9: the provider state and reason are the
    /// outcome's, a confirmation is `provider-synced`, nothing else moves
    /// the state, and the shape stays path-free.
    #[test]
    fn a_publication_after_step_nine_carries_the_outcomes_state_and_reason() {
        use omnifrons_app::publication::ProviderOutcome;
        let base = super::PublicationDto {
            publication_id: "ab".repeat(32),
            state: super::ArtifactStateTag::Registered,
            reference: None,
            provider_state: Some(super::ProviderStateTag::Pending),
            provider_reason: Some(super::ProviderReasonTag::NoRemote),
            catalog_id: None,
            names: vec![],
            availability: super::AvailabilityTag::Local,
        };
        let synced = base
            .clone()
            .with_provider_outcome(&ProviderOutcome::Synced {
                kind: "list-with-size".to_string(),
            });
        assert_eq!(json(&synced)["providerState"], "synced");
        assert_eq!(json(&synced)["providerReason"], serde_json::Value::Null);
        assert_eq!(json(&synced)["state"], "provider-synced");
        let unprovisioned = base
            .clone()
            .with_provider_outcome(&ProviderOutcome::Unprovisioned);
        assert_eq!(json(&unprovisioned)["providerState"], "pending");
        assert_eq!(
            json(&unprovisioned)["providerReason"],
            "unprovisioned-secret"
        );
        assert_eq!(json(&unprovisioned)["state"], "registered");
        let failed = base.clone().with_provider_outcome(&ProviderOutcome::Failed);
        assert_eq!(json(&failed)["providerState"], "failed");
        assert_eq!(json(&failed)["providerReason"], "provider-failed");
        let broken = base
            .clone()
            .with_provider_outcome(&ProviderOutcome::LocatorBroken);
        assert_eq!(json(&broken)["providerState"], "failed");
        assert_eq!(json(&broken)["providerReason"], "locator-broken");
        let unavailable = base.with_provider_outcome(&ProviderOutcome::Unavailable);
        assert_eq!(json(&unavailable)["providerState"], "unavailable");
        assert_eq!(json(&unavailable)["providerReason"], "provider-unavailable");
    }

    /// The provider status carries its state and no path.
    #[test]
    fn the_provider_status_and_probe_have_no_path() {
        use crate::provider_state::ProviderStatus;
        for (status, token) in [
            (ProviderStatus::NotConfigured, "not-configured"),
            (ProviderStatus::Configured, "configured"),
            (ProviderStatus::ApprovalStale, "approval-stale"),
        ] {
            assert_eq!(
                json(&super::ProviderStatusDto::new(status)),
                serde_json::json!({
                    "schema": "omnifrons.provider/1",
                    "provider": "proton-drive",
                    "state": token,
                })
            );
        }
        assert_eq!(
            json(&super::ProviderProbeDto {
                candidate_id: super::CandidateIdDto(4),
                sha256_short: "abcd1234".to_string(),
                size: 10,
            }),
            serde_json::json!({"candidateId": 4, "sha256Short": "abcd1234", "size": 10})
        );
    }
}

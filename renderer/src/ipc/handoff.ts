/**
 * The portable-work handoff's IPC wrappers (S2-S9 of
 * `odd/tasks/portable-work-handoff.md`; HTP-001), over the fifteen commands
 * in `src-tauri/src/ipc/handoff.rs`. The types mirror
 * `src-tauri/src/ipc/dto.rs` field for field.
 *
 * Unlike the older wrappers in `./harness.ts`, which return the shell's
 * answer as typed, every wrapper here reads its answer strictly before it
 * returns: the schema string, every field's type, every closed token set,
 * and the hex and id forms of the values the renderer sends back
 * (handoff ids, managed refs, commits, the consent digest). An answer that
 * fails any check rejects with {@link HandoffPayloadError}, so nothing a
 * newer or broken shell sent is shown as if this version understood it.
 * Fields the shell sends and this version does not know are dropped.
 *
 * A rejected call passes the shell's error through untouched, as the other
 * wrappers do; {@link handoffFailure} reads it for display: a handoff code
 * with its detail checked, another shell code with its own message, a
 * malformed answer, or an unexpected rejection.
 */
import { Channel, invoke } from '@tauri-apps/api/core'

import {
  isShellError,
  type ApprovalId,
  type HarnessFrame,
  type ProcessId,
  type ShellError,
  type SwitchOutcome,
  type Workspace,
} from './harness'
import { MEMORY_REASONS, MEMORY_STATES, type MemoryReason, type MemoryState } from './memory'
import { requestVaultRefresh } from './vault'

/** HTP-001-R1's handoff states. */
export const HANDOFF_STATES = [
  'prepared',
  'publication-pending',
  'published-unverified',
  'claimable',
  'claimed',
  'aborted',
  'uncertain',
] as const
export type HandoffState = (typeof HANDOFF_STATES)[number]

/** A manifest entry's origin: `untracked` once the user selected it (S3). */
export const HANDOFF_ORIGINS = ['tracked', 'untracked'] as const
export type HandoffOrigin = (typeof HANDOFF_ORIGINS)[number]

export const HANDOFF_CHANGES = ['added', 'modified', 'deleted', 'type-change'] as const
export type HandoffChange = (typeof HANDOFF_CHANGES)[number]

/** The Git modes a manifest entry carries. */
export const HANDOFF_MODES = ['100644', '100755', '120000', '160000'] as const
export type HandoffMode = (typeof HANDOFF_MODES)[number]

/** Why a path is left out of the candidate. The last-but-one two are the opt-in classes (S3). */
export const HANDOFF_EXCLUSION_CLASSES = [
  'ignored',
  'outbox',
  'product-directory',
  'untracked-not-selected',
  'binary-not-selected',
  'special-file',
] as const
export type HandoffExclusionClass = (typeof HANDOFF_EXCLUSION_CLASSES)[number]

/** The exclusion classes the user may opt in, one file at a time (S3). */
export const HANDOFF_OPT_IN_CLASSES: readonly HandoffExclusionClass[] = ['untracked-not-selected', 'binary-not-selected']

/** Why a path blocks approval (S4). */
export const HANDOFF_PATH_BLOCK_REASONS = [
  'nested-repository',
  'dirty-submodule',
  'unreachable-submodule-pointer',
  'symlink-escapes-root',
  'symlink-target-not-included',
  'lfs',
  'filter',
  'oversized',
  'suspected-secret',
  'content-not-scanned',
] as const
export type HandoffPathBlockReason = (typeof HANDOFF_PATH_BLOCK_REASONS)[number]

/** The rule a suspected secret matched: a credential path rule, or secret-shaped content (S4). */
export const HANDOFF_SECRET_RULES = [
  'dot-env',
  'ssh-private-key',
  'key-material',
  'credential-store',
  'secret-shaped-content',
] as const
export type HandoffSecretRule = (typeof HANDOFF_SECRET_RULES)[number]

/** A block on the whole repository (S2, S4, S5). */
export const HANDOFF_REPOSITORY_BLOCKS = ['no-head', 'no-upstream', 'divergent-state', 'unrepresentable-paths'] as const
export type HandoffRepositoryBlockKind = (typeof HANDOFF_REPOSITORY_BLOCKS)[number]

/** The Git operation in progress behind `divergent-state`. */
export const HANDOFF_DIVERGENT_STATES = ['merge', 'rebase', 'cherry-pick', 'revert', 'bisect', 'conflicted-index'] as const
export type HandoffDivergentState = (typeof HANDOFF_DIVERGENT_STATES)[number]

/** A consent finding's class (S6). */
export const HANDOFF_FINDING_CLASSES = ['execution-capable', 'security-relevant'] as const
export type HandoffFindingClass = (typeof HANDOFF_FINDING_CLASSES)[number]

/** What a cancel did with one ref. */
export const HANDOFF_REF_CLEANUPS = ['deleted', 'absent', 'not-at-expected'] as const
export type HandoffRefCleanup = (typeof HANDOFF_REF_CLEANUPS)[number]

/** What a stale cleanup did (S8). */
export const HANDOFF_CLEANUP_RESULTS = ['deleted', 'not-at-expected'] as const
export type HandoffCleanupResult = (typeof HANDOFF_CLEANUP_RESULTS)[number]

/** Why a sent handoff is `uncertain` (HTP-001-R15). */
export const HANDOFF_UNCERTAIN_REASONS = [
  'local-ref-elsewhere',
  'remote-ref-elsewhere',
  'commit-mismatch',
  'claim-raced',
] as const
export type HandoffUncertainReason = (typeof HANDOFF_UNCERTAIN_REASONS)[number]

/** One manifest entry; a deletion carries no content. */
export interface HandoffEntry {
  path: string
  origin: HandoffOrigin
  change: HandoffChange
  mode?: HandoffMode
  /** The blob, or a submodule pointer's commit. */
  object?: string
  size?: number
  binary?: boolean
}

/** A manifest's entries as the preview groups them (S2). */
export interface HandoffChanges {
  trackedChanges: HandoffEntry[]
  deletions: HandoffEntry[]
  selectedUntracked: HandoffEntry[]
}

export interface HandoffExclusion {
  path: string
  class: HandoffExclusionClass
}

/** One reason a path blocks: `oversized` carries `size` and `limit`, `suspected-secret` its `rule`. */
export interface HandoffBlockReason {
  reason: HandoffPathBlockReason
  rule?: HandoffSecretRule
  size?: number
  limit?: number
}

export interface HandoffPathBlock {
  path: string
  /** Never empty. */
  reasons: HandoffBlockReason[]
}

/** `divergent-state` carries its `state`; `unrepresentable-paths` its `count`. */
export interface HandoffRepositoryBlock {
  block: HandoffRepositoryBlockKind
  state?: HandoffDivergentState
  count?: number
}

/** The preview the user approves (S2): `base`, `tree` and `manifestDigest` are absent when no candidate was built. */
export interface HandoffPreview extends HandoffChanges {
  handoffId: string
  base?: string
  tree?: string
  manifestDigest?: string
  exclusions: HandoffExclusion[]
  pathBlocks: HandoffPathBlock[]
  repositoryBlocks: HandoffRepositoryBlock[]
  /** Whether any block remains: approval is refused while it does. */
  blocked: boolean
}

/** {@link handoffPrepare}'s payload, schema `"omnifrons.handoff-prepare/1"`. */
export interface HandoffPrepare {
  schema: 'omnifrons.handoff-prepare/1'
  /** The branch's upstream remote it would publish to (S5); absent without one. */
  remote?: string
  /** Whether a record was stored: only a built candidate is, and approval needs one. */
  recorded: boolean
  /**
   * The task the panel prefills (S4): the outgoing run's prompt, unchecked,
   * or `null` when there was no run or no prompt. An answer without the
   * field is malformed.
   */
  task: string | null
  preview: HandoffPreview
  /**
   * RSP-001-R9, sender side: this device's memory is `publication-pending`,
   * so the panel proposes publishing it first. A proposal, never a block;
   * absent when there is nothing to propose.
   */
  publishMemoryFirst?: boolean
}

/** {@link handoffApprove}'s payload: what the approval binds (S2). */
export interface HandoffApprove {
  schema: 'omnifrons.handoff-approve/1'
  handoffId: string
  base: string
  tree: string
  manifestDigest: string
}

/** One consent-requiring Git configuration entry, display-safe (S6). */
export interface HandoffConfigFinding {
  scope: string
  key: string
  value?: string
  class: HandoffFindingClass
}

/** What the user consents to before Git reaches a remote (S6); `digest` goes back with the grant. */
export interface HandoffConsent {
  remote: string
  /** The remote's URL with any credential redacted. */
  url: string
  findings: HandoffConfigFinding[]
  digest: string
}

/** {@link handoffConsentCheck}'s payload: `consent` is present exactly when `granted` is false. */
export interface HandoffConsentCheck {
  schema: 'omnifrons.handoff-consent-check/1'
  remote: string
  granted: boolean
  consent?: HandoffConsent
}

export interface HandoffConsentGrant {
  schema: 'omnifrons.handoff-consent-grant/1'
  remote: string
}

export interface HandoffConfirm {
  schema: 'omnifrons.handoff-confirm-public-remote/1'
  handoffId: string
}

export interface HandoffPublish {
  schema: 'omnifrons.handoff-publish/1'
  handoffId: string
  managedRef: string
  commit: string
  state: HandoffState
}

export interface HandoffCancel {
  schema: 'omnifrons.handoff-cancel/1'
  handoffId: string
  localRef: HandoffRefCleanup
  remoteRef: HandoffRefCleanup
  state: HandoffState
}

/** {@link handoffDiscardUnreadable}'s payload: the unreadable claimed handoff whose record was set aside. */
export interface HandoffDiscard {
  schema: 'omnifrons.handoff-discard/1'
  handoffId: string
}

/** One handoff this device prepared. */
export interface HandoffSent {
  kind: 'sent'
  handoffId: string
  agent: string
  managedRef: string
  state: HandoffState
  /** Why it is `uncertain`. */
  reason?: HandoffUncertainReason
  commit?: string
  createdUnixSeconds: number
}

/** Why a sent or received record cannot be used: it is not valid, or the store could not read it right now. */
export const HANDOFF_SENT_UNREADABLE_REASONS = ['record-unreadable', 'store-unavailable'] as const

/** A sent record this version cannot use: it is shown with its id and reason, and offers no action. */
export interface HandoffSentUnreadable {
  kind: 'unreadable'
  handoffId: string
  reason: (typeof HANDOFF_SENT_UNREADABLE_REASONS)[number]
}

export interface HandoffSentList {
  schema: 'omnifrons.handoff-sent/1'
  handoffs: (HandoffSent | HandoffSentUnreadable)[]
}

/**
 * What a claimed handoff's resume has come to: `starting` is an unfinished start, read as `uncertain`;
 * `released` is a resume the user released, open again and not yet started.
 */
export const HANDOFF_RESUME_MARKS = ['starting', 'claimed', 'uncertain', 'aborted', 'released'] as const
export type HandoffResumeMark = (typeof HANDOFF_RESUME_MARKS)[number]

/** The marks a release can clear. */
export const HANDOFF_RELEASED_MARKS = ['starting', 'uncertain'] as const
export type HandoffReleasedMark = (typeof HANDOFF_RELEASED_MARKS)[number]

/**
 * Why a claimed record cannot be used. `store-unavailable` is a read that failed right now: the record may be
 * sound, so it is never offered for discard.
 */
export const HANDOFF_UNREADABLE_REASONS = ['record-unreadable', 'worktree-not-recorded', 'store-unavailable'] as const
export type HandoffUnreadableReason = (typeof HANDOFF_UNREADABLE_REASONS)[number]

/** One handoff this device claimed; `resume` is `null` while it was never resumed. */
export interface HandoffClaimedEntry {
  kind: 'claimed'
  handoffId: string
  agent: string
  managedRef: string
  /** The worktree the claim created, for display only. */
  worktreeDisplayPath: string
  /** The worktree is still there: a resume is only offered then. */
  worktreePresent: boolean
  resume: HandoffResumeMark | null
  /** How many times an `uncertain` resume was released. */
  releases: number
  /** What the last release cleared; `null` before any. */
  previousResume: HandoffReleasedMark | null
  /** The claimed commit carries a resume vector; `false` for a 1.0 handoff (no resume), `null` when it could not be read. */
  carriesVector: boolean | null
  /** When the handoff was prepared (the record keeps no claim time). */
  createdUnixSeconds: number
}

/** A claimed record this version cannot use: it is shown with its reason and can be discarded. */
export interface HandoffUnreadableEntry {
  kind: 'unreadable'
  handoffId: string
  reason: HandoffUnreadableReason
}

/**
 * A claim that began on this device and did not finish (#353): never a claimed handoff. It is always `uncertain`
 * with its `reason`; `recordedState` is what the record says (`published-unverified` for a claim stopped before it
 * was journaled further, or `uncertain`). Nothing in the panel completes or discards it.
 */
export interface HandoffInterruptedEntry {
  kind: 'interrupted'
  handoffId: string
  agent: string
  managedRef: string
  /** The worktree the claim created, for display only. */
  worktreeDisplayPath: string
  /** The worktree is still there. */
  worktreePresent: boolean
  state: 'uncertain'
  reason: HandoffUncertainReason
  recordedState: 'published-unverified' | 'uncertain'
  /** When the handoff was prepared. */
  createdUnixSeconds: number
}

export interface HandoffClaimedList {
  schema: 'omnifrons.handoff-claimed/1'
  handoffs: (HandoffClaimedEntry | HandoffInterruptedEntry | HandoffUnreadableEntry)[]
}

/** One handoff ref the upstream remote advertises; `stale` past the 7-day cleanup age (S8). */
export interface HandoffRemote {
  managedRef: string
  agent: string
  handoffId: string
  commit: string
  createdUnixSeconds: number
  stale: boolean
  /** This device's state for it, once previewed. */
  received?: HandoffState
  /** Why this device's record of it cannot be used; it has no `received` then, and the only action on it is a discard. */
  unreadable?: (typeof HANDOFF_SENT_UNREADABLE_REASONS)[number]
}

export interface HandoffRemoteList {
  schema: 'omnifrons.handoff-remote/1'
  remote: string
  handoffs: HandoffRemote[]
  /** Refs under the namespace that are not managed refs. */
  unrecognized: number
}

/** A validated handoff before any change to the checkout (S7); `project` is the root commits, comma-separated (S9). */
export interface HandoffReceivePreview extends HandoffChanges {
  schema: 'omnifrons.handoff-receive-preview/1'
  handoffId: string
  agent: string
  managedRef: string
  predecessor?: string
  project: string
  remote: string
  remoteUrl: string
  base: string
  commit: string
  manifestDigest: string
  /** The state vector of an envelope 1.1 handoff; `null` for a 1.0 one, which carries no task and cannot be resumed. */
  vector: HandoffVector | null
  state: HandoffState
}

/**
 * A received handoff's state vector (S4, S5): the task the sender
 * approved, checked again by the shell; the source adapter and how its last
 * run ended (`none`, `exited`, `exited:<code>` or `killed`); and the memory
 * plane, always `uncertain` with `no-sync-profile` in this slice, so the
 * memory does not travel.
 */
export interface HandoffVector {
  task: string | null
  adapter: string
  run: string
  /** The legacy memory records, frozen: they never say more than `uncertain`. */
  memoryState: 'uncertain'
  memoryReason: 'no-sync-profile'
  /** What the source device observed of its memory (envelope 1.2); absent when it observed none (1.0, 1.1, or no memory sync configured). */
  memoryObserved?: HandoffMemoryObserved
}

/**
 * The source device's own reading of its memory continuity (RSP-001), as
 * the envelope carried it: shown as the source reported it, `uncertain`
 * included. `watermark` is present only for `current`, which it proves.
 */
export interface HandoffMemoryObserved {
  state: MemoryState
  reason: MemoryReason
  watermark?: string
}

/** What a resume's worktree shows (`dto.rs` `resume_condition`). */
export const HANDOFF_WORKTREE_CONDITIONS = ['unchanged', 'moved', 'changed'] as const
export type HandoffWorktreeCondition = (typeof HANDOFF_WORKTREE_CONDITIONS)[number]

/** Why a resume is uncertain: the worktree moved off the handoff commit, or changed since the claim. */
export const HANDOFF_RESUME_REASONS = ['worktree-moved', 'workspace-changed'] as const
export type HandoffResumeReason = (typeof HANDOFF_RESUME_REASONS)[number]

/** What a switch or a resume came to: the switch's own vocabulary (`dto.rs` `SwitchOutcomeTag`). */
const SWITCH_OUTCOMES = ['claimed', 'uncertain', 'aborted'] as const

/** The target check's verdict, as the shell's `DefinitionSwitchCheckDto` carries it. */
const SWITCH_VERDICT_KINDS = ['reaches', 'unreached', 'uncertain'] as const

/** The target check the preview shows: the adapter, its host, and the verdict's one-line text. */
export interface HandoffResumeCheck {
  adapter: string
  host: string | null
  verdictKind: (typeof SWITCH_VERDICT_KINDS)[number]
  line: string
}

/**
 * {@link handoffResumePrepare}'s payload (S3): what the user approves
 * before the claimed worktree becomes the active workspace and the target
 * starts there. `vector.memoryState` is `uncertain`: the memory did not
 * travel (S2). `brief` is the startup brief the target receives ahead of
 * the prompt.
 */
export interface HandoffResumePrepare {
  schema: 'omnifrons.handoff-resume-prepare/1'
  handoffId: string
  /** The claimed worktree, for display only. */
  worktreeDisplayPath: string
  /** Always `true`: approving makes the worktree the active workspace and the current one stops being active. */
  changesActiveWorkspace: true
  targetAdapter: string
  vector: HandoffVector
  condition: HandoffWorktreeCondition
  /** Why the resume would be uncertain; empty when it is ready. */
  reasons: HandoffResumeReason[]
  switchCheck: HandoffResumeCheck
  brief: string
}

/** What {@link handoffResumeStart} did, as a switch restart's result. */
export type HandoffResumeResult =
  /** The plan is uncertain and `startAnyway` was false: nothing changed, nothing spawned, nothing recorded. */
  | { kind: 'needs-review' }
  /** The target was spawned in the claimed worktree: follow `process` like any run. */
  | { kind: 'started'; outcome: SwitchOutcome; process: ProcessId }
  /** The spawn failed with `error`; the resume is recorded `uncertain`. */
  | { kind: 'spawn-failed'; outcome: SwitchOutcome; error: ShellError }
  /**
   * The spawn failed before any process existed (a stale approval, an
   * unavailable adapter): nothing was recorded and the resume is still
   * open. The claimed worktree stays the active workspace; try again.
   */
  | { kind: 'not-started'; error: ShellError }

/**
 * {@link handoffResumeStart}'s payload. `workspace` is the active
 * workspace after the step: the claimed worktree once it was activated,
 * `null` while the plan was held for review.
 */
export interface HandoffResumeStart {
  schema: 'omnifrons.handoff-resume-start/1'
  handoffId: string
  /** The startup brief exactly as the target received it. */
  brief: string
  reasons: HandoffResumeReason[]
  condition: HandoffWorktreeCondition
  workspace: Workspace | null
  result: HandoffResumeResult
}

/** {@link handoffResumeCancel}'s payload: the outcome recorded, always `aborted`. */
export interface HandoffResumeCancel {
  schema: 'omnifrons.handoff-resume-cancel/1'
  handoffId: string
  outcome: 'aborted'
}

/** {@link handoffResumeReleasePreview}'s payload: the worktree as it is now and what a release would clear. */
export interface HandoffResumeReleasePreview {
  schema: 'omnifrons.handoff-resume-release-preview/1'
  handoffId: string
  /** The claimed worktree, for display only. */
  worktreeDisplayPath: string
  /** The commit the worktree is at; goes back with the release. */
  head: string
  /** The worktree holds changes, for display. */
  changed: boolean
  /** A digest of the worktree's commit and status entries; goes back with the release. */
  worktreeDigest: string
  previous: HandoffReleasedMark
  /** Releases that already happened. */
  releases: number
}

/** {@link handoffResumeRelease}'s payload: the release was recorded. */
export interface HandoffResumeRelease {
  schema: 'omnifrons.handoff-resume-release/1'
  handoffId: string
  /** The mark the release cleared; the record keeps it. */
  previous: HandoffReleasedMark
  /** Releases the handoff has had, this one included. */
  releases: number
}

/** {@link handoffClaim}'s payload: the new worktree's path, for display only. */
export interface HandoffClaim {
  schema: 'omnifrons.handoff-claim/1'
  handoffId: string
  worktreeDisplayPath: string
  state: HandoffState
}

export interface HandoffCleanup {
  schema: 'omnifrons.handoff-cleanup/1'
  managedRef: string
  result: HandoffCleanupResult
}

/**
 * The handoff's own error codes: `dto.rs` `ShellErrorCode` from
 * `git-unavailable` on. `./harness.ts`'s `ShellErrorCode` union takes them
 * from here, so the shell's whole code set is declared once.
 */
export const HANDOFF_SHELL_CODES = [
  'git-unavailable',
  'harness-not-stopped',
  'not-repository-root',
  'shallow-repository',
  'no-upstream',
  'remote-refused',
  'consent-needed',
  'consent-changed',
  'handoff-unknown',
  'handoff-concluded',
  'handoff-wrong-state',
  'handoff-not-approvable',
  'handoff-task-too-long',
  'handoff-task-control-character',
  'handoff-task-secret-shaped',
  'handoff-task-absolute-path',
  'handoff-received-task-refused',
  'handoff-drift',
  'handoff-not-approved',
  'public-remote-unconfirmed',
  'push-rejected',
  'handoff-uncertain',
  'worktree-changed',
  'handoff-not-on-remote',
  'handoff-invalid',
  'worktree-path-refused',
  'worktree-path-taken',
  'handoff-not-previewed',
  'handoff-not-stale',
  'handoff-not-claimed',
  'handoff-not-resumable',
  'handoff-worktree-missing',
  'handoff-resume-concluded',
  'handoff-not-discardable',
  'handoff-not-releasable',
  'handoff-release-unconfirmed',
  'handoff-release-drifted',
  'handoff-release-too-large',
  'handoff-record-corrupt',
  'handoff-store-unavailable',
  'git-failed',
  'filter-driver-unsupported',
  // `handoff_claim` while this device's own memory is `stale` (RSP-001 R9,
  // receiver side): nothing was claimed or changed; import the memory first.
  // dto.rs declares it beside the memory codes, after `memory-not-engram`.
  'memory-import-pending',
] as const
export type HandoffShellCode = (typeof HANDOFF_SHELL_CODES)[number]

/**
 * Every error code the fifteen handoff commands answer: the handoff's own
 * ({@link HANDOFF_SHELL_CODES}) and the existing codes they reuse
 * (`run-active`, `workspace-unavailable`, `unknown-adapter`,
 * `invalid-request`, `project-mismatch`, and `outbox-invalid` from the
 * outbox policy `handoff_prepare` loads), and `vault-blocked`, which the
 * Markdown vault's gate answers first on the six commands that create,
 * apply or resume a handoff (`./vault.ts`).
 */
export const HANDOFF_ERROR_CODES = [
  'run-active',
  'workspace-unavailable',
  'unknown-adapter',
  'invalid-request',
  'project-mismatch',
  'outbox-invalid',
  'vault-blocked',
  ...HANDOFF_SHELL_CODES,
] as const
export type HandoffErrorCode = (typeof HANDOFF_ERROR_CODES)[number]

/** Why a received task fails the check the sender runs at approval (HTP-001-R18). */
export const HANDOFF_TASK_REASONS = ['empty', 'too-long', 'control-character', 'secret-shaped', 'absolute-path'] as const
export type HandoffTaskReason = (typeof HANDOFF_TASK_REASONS)[number]

/**
 * The reason tokens each `HandoffReason`-carrying code may carry: a token
 * outside its code's set drops the detail rather than showing a reason
 * this version cannot describe.
 */
export const HANDOFF_REASON_TOKENS = {
  'git-unavailable': ['not-found', 'unsupported-version', 'failed'],
  'harness-not-stopped': ['run-not-terminal', 'descendants-unproven', 'inventory-incomplete'],
  'remote-refused': [
    'empty',
    'control-or-whitespace',
    'disallowed-scheme',
    'remote-helper',
    'local-path',
    'credential-in-url',
    'missing-host',
    'invalid-host',
    'missing-path',
  ],
  'handoff-uncertain': HANDOFF_UNCERTAIN_REASONS,
  'handoff-invalid': [
    'malformed-message',
    'invalid-envelope',
    'invalid-manifest',
    'ref-mismatch',
    'parent-mismatch',
    'tree-mismatch',
    'project-claim-mismatch',
    'manifest-mismatch',
    'ref-moved',
  ],
  'handoff-received-task-refused': HANDOFF_TASK_REASONS,
} as const satisfies Record<string, readonly string[]>
export type HandoffReasonCode = keyof typeof HANDOFF_REASON_TOKENS

/** The binding parts a drift names, in order (S2). */
export const HANDOFF_BINDING_PARTS = ['handoff', 'base', 'tree', 'manifest'] as const
export type HandoffBindingPart = (typeof HANDOFF_BINDING_PARTS)[number]

export const HANDOFF_PUSH_REJECTIONS = ['non-fast-forward', 'stale-lease', 'refused'] as const
export type HandoffPushRejection = (typeof HANDOFF_PUSH_REJECTIONS)[number]

/** A failed Git port call's kind. */
export const HANDOFF_GIT_FAILURES = [
  'authentication-failed',
  'remote-unavailable',
  'timed-out',
  'path-refused',
  'unsupported-filter-driver',
  'failed',
] as const
export type HandoffGitFailure = (typeof HANDOFF_GIT_FAILURES)[number]

type StateCode = 'handoff-concluded' | 'handoff-wrong-state'
type ResumeConcludedCode = 'handoff-resume-concluded'
type ConsentCode = 'consent-needed' | 'consent-changed'
type GitCode = 'git-failed' | 'filter-driver-unsupported'
/** The handoff codes whose catalogue entry carries a detail. */
export type HandoffDetailCode =
  | HandoffReasonCode
  | StateCode
  | ResumeConcludedCode
  | ConsentCode
  | GitCode
  | 'handoff-not-approvable'
  | 'handoff-drift'
  | 'push-rejected'

/**
 * A handoff command's error, its detail checked against the catalogue:
 * discriminated on `code`, so a banner that narrows on it sees the matching
 * detail. A detail that does not check out is dropped, never guessed at.
 */
export type HandoffShellError =
  | { code: Exclude<HandoffErrorCode, HandoffDetailCode>; message: string; detail?: undefined }
  | { code: HandoffReasonCode; message: string; detail?: { reason: string } }
  | { code: StateCode; message: string; detail?: { state: HandoffState } }
  | { code: ResumeConcludedCode; message: string; detail?: { outcome: SwitchOutcome } }
  | { code: ConsentCode; message: string; detail?: { consent: HandoffConsent } }
  | {
      code: 'handoff-not-approvable'
      message: string
      detail?: { reason: 'blocked' | 'no-candidate'; pathBlocks: number; repositoryBlocks: number }
    }
  | { code: 'handoff-drift'; message: string; detail?: { changed: HandoffBindingPart[] } }
  | { code: 'push-rejected'; message: string; detail?: { reason: HandoffPushRejection; remoteMessage?: string } }
  | { code: GitCode; message: string; detail?: { kind: HandoffGitFailure; gitMessage: string } }

/** The {@link HandoffShellError} arms that carry a detail: `./harness.ts`'s `ShellError` takes them as they are. */
export type HandoffDetailShellError = Extract<HandoffShellError, { code: HandoffDetailCode }>

/** A handoff answer that failed its strict read: nothing of it is shown. */
export class HandoffPayloadError extends Error {
  readonly command: string
  readonly field: string

  constructor(command: string, field: string) {
    super(`the shell's ${command} answer is malformed at ${field}`)
    this.name = 'HandoffPayloadError'
    this.command = command
    this.field = field
  }
}

/** A rejected handoff call, as {@link handoffFailure} reads it for display. */
export type HandoffFailure =
  | { kind: 'handoff'; error: HandoffShellError }
  /** A shell error whose code is not a handoff code: shown with the shell's own message. */
  | { kind: 'shell'; code: string; message: string }
  | { kind: 'malformed'; command: string; field: string }
  | { kind: 'unexpected' }


// -- The strict reader --

const OBJECT_ID = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/
const DIGEST = /^[0-9a-f]{64}$/
const HANDOFF_ID = /^[0-9]{8}T[0-9]{6}Z-[0-9a-f]{16}$/
const AGENT = /^[a-z0-9][a-z0-9_-]{0,63}$/
const MANAGED_REF_PREFIX = 'refs/omnifrons/handoffs/'

/** A Git object id: 40 or 64 lowercase hex, never all zeros (`GitObjectId::parse`). */
function isObjectId(text: string): boolean {
  return OBJECT_ID.test(text) && !/^0+$/.test(text)
}

/** `refs/omnifrons/handoffs/<agent>/<handoff id>` (`ManagedRef::parse`). */
function isManagedRef(text: string): boolean {
  if (!text.startsWith(MANAGED_REF_PREFIX)) return false
  const parts = text.slice(MANAGED_REF_PREFIX.length).split('/')
  return parts.length === 2 && AGENT.test(parts[0] ?? '') && HANDOFF_ID.test(parts[1] ?? '')
}

/** The project identity: root commits, comma-separated and ascending (`ProjectIdentity::parse`). */
function isProject(text: string): boolean {
  const roots = text.split(',')
  return roots.every(isObjectId) && roots.every((root, index) => index === 0 || (roots[index - 1] ?? '') < root)
}

type Json = Record<string, unknown>

/** `value` without its `undefined` fields: an absent optional stays absent. */
function compact<T extends object>(value: T): T {
  return Object.fromEntries(Object.entries(value).filter(([, field]) => field !== undefined)) as T
}

/**
 * The checks one answer is read with: each throws
 * {@link HandoffPayloadError} naming `command` and the field's path.
 * Optional fields must be absent or valid: `null` is not absent.
 */
function reader(command: string) {
  const fail = (field: string): never => {
    throw new HandoffPayloadError(command, field)
  }
  const object = (value: unknown, field: string): Json =>
    typeof value === 'object' && value !== null && !Array.isArray(value) ? (value as Json) : fail(field)
  const text = (value: unknown, field: string, check?: (text: string) => boolean): string =>
    typeof value === 'string' && value !== '' && (check === undefined || check(value)) ? value : fail(field)
  const optional = <T>(value: unknown, read: () => T): T | undefined => (value === undefined ? undefined : read())
  return {
    fail,
    object,
    text,
    /** Any string, the empty one included. */
    anyText: (value: unknown, field: string): string => (typeof value === 'string' ? value : fail(field)),
    optionalText: (value: unknown, field: string, check?: (text: string) => boolean) =>
      optional(value, () => text(value, field, check)),
    flag: (value: unknown, field: string): boolean => (typeof value === 'boolean' ? value : fail(field)),
    count: (value: unknown, field: string): number =>
      typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : fail(field),
    optional,
    token: <T extends string>(value: unknown, field: string, tokens: readonly T[]): T =>
      typeof value === 'string' && (tokens as readonly string[]).includes(value) ? (value as T) : fail(field),
    list: <T>(value: unknown, field: string, item: (value: unknown, field: string) => T): T[] =>
      Array.isArray(value) ? value.map((entry, index) => item(entry, `${field}[${index}]`)) : fail(field),
    schema: (body: Json, expected: string) => {
      if (body.schema !== expected) fail('schema')
    },
  }
}

type Reader = ReturnType<typeof reader>

/** The field path under `parent`; the top level has none. */
function at(parent: string, field: string): string {
  return parent === '' ? field : `${parent}.${field}`
}

function readEntry(r: Reader, value: unknown, field: string): HandoffEntry {
  const body = r.object(value, field)
  return compact({
    path: r.text(body.path, at(field, 'path')),
    origin: r.token(body.origin, at(field, 'origin'), HANDOFF_ORIGINS),
    change: r.token(body.change, at(field, 'change'), HANDOFF_CHANGES),
    mode: r.optional(body.mode, () => r.token(body.mode, at(field, 'mode'), HANDOFF_MODES)),
    object: r.optionalText(body.object, at(field, 'object'), isObjectId),
    size: r.optional(body.size, () => r.count(body.size, at(field, 'size'))),
    binary: r.optional(body.binary, () => r.flag(body.binary, at(field, 'binary'))),
  })
}

/** The three change lists a preview carries at its own level (`#[serde(flatten)]`). */
function readChanges(r: Reader, body: Json, parent: string): HandoffChanges {
  const entries = (key: keyof HandoffChanges) =>
    r.list(body[key], at(parent, key), (value, field) => readEntry(r, value, field))
  return {
    trackedChanges: entries('trackedChanges'),
    deletions: entries('deletions'),
    selectedUntracked: entries('selectedUntracked'),
  }
}

function readBlockReason(r: Reader, value: unknown, field: string): HandoffBlockReason {
  const body = r.object(value, field)
  return compact({
    reason: r.token(body.reason, at(field, 'reason'), HANDOFF_PATH_BLOCK_REASONS),
    rule: r.optional(body.rule, () => r.token(body.rule, at(field, 'rule'), HANDOFF_SECRET_RULES)),
    size: r.optional(body.size, () => r.count(body.size, at(field, 'size'))),
    limit: r.optional(body.limit, () => r.count(body.limit, at(field, 'limit'))),
  })
}

function readPreview(r: Reader, value: unknown, field: string): HandoffPreview {
  const body = r.object(value, field)
  return compact({
    handoffId: r.text(body.handoffId, at(field, 'handoffId'), (id) => HANDOFF_ID.test(id)),
    base: r.optionalText(body.base, at(field, 'base'), isObjectId),
    tree: r.optionalText(body.tree, at(field, 'tree'), isObjectId),
    manifestDigest: r.optionalText(body.manifestDigest, at(field, 'manifestDigest'), (hex) => DIGEST.test(hex)),
    ...readChanges(r, body, field),
    exclusions: r.list(body.exclusions, at(field, 'exclusions'), (entry, path) => {
      const exclusion = r.object(entry, path)
      return {
        path: r.text(exclusion.path, at(path, 'path')),
        class: r.token(exclusion.class, at(path, 'class'), HANDOFF_EXCLUSION_CLASSES),
      }
    }),
    pathBlocks: r.list(body.pathBlocks, at(field, 'pathBlocks'), (entry, path) => {
      const block = r.object(entry, path)
      const reasons = r.list(block.reasons, at(path, 'reasons'), (reason, reasonPath) =>
        readBlockReason(r, reason, reasonPath),
      )
      return { path: r.text(block.path, at(path, 'path')), reasons: reasons.length > 0 ? reasons : r.fail(at(path, 'reasons')) }
    }),
    repositoryBlocks: r.list(body.repositoryBlocks, at(field, 'repositoryBlocks'), (entry, path) => {
      const block = r.object(entry, path)
      return compact({
        block: r.token(block.block, at(path, 'block'), HANDOFF_REPOSITORY_BLOCKS),
        state: r.optional(block.state, () => r.token(block.state, at(path, 'state'), HANDOFF_DIVERGENT_STATES)),
        count: r.optional(block.count, () => r.count(block.count, at(path, 'count'))),
      })
    }),
    blocked: r.flag(body.blocked, at(field, 'blocked')),
  })
}

function readConsent(r: Reader, value: unknown, field: string): HandoffConsent {
  const body = r.object(value, field)
  return {
    remote: r.text(body.remote, at(field, 'remote')),
    url: r.text(body.url, at(field, 'url')),
    findings: r.list(body.findings, at(field, 'findings'), (entry, path) => {
      const finding = r.object(entry, path)
      return compact({
        scope: r.text(finding.scope, at(path, 'scope')),
        key: r.text(finding.key, at(path, 'key')),
        value: r.optional(finding.value, () => r.anyText(finding.value, at(path, 'value'))),
        class: r.token(finding.class, at(path, 'class'), HANDOFF_FINDING_CLASSES),
      })
    }),
    digest: r.text(body.digest, at(field, 'digest'), (hex) => DIGEST.test(hex)),
  }
}

const isHandoffId = (id: string) => HANDOFF_ID.test(id)
const isAgent = (agent: string) => AGENT.test(agent)

/**
 * Invokes `command` and reads its answer with `read`; a rejection passes
 * through untouched. A `vault-blocked` rejection (the vault's gate, on the
 * six commands that create, apply or resume a handoff) is also reported to
 * `./vault.ts`, so the vault state is read again and the banner shows why.
 */
async function call<T>(
  command: string,
  args: Record<string, unknown> | undefined,
  read: (r: Reader, body: Json) => T,
): Promise<T> {
  let answer: unknown
  try {
    answer = await invoke(command, args)
  } catch (error) {
    if (isShellError(error) && error.code === 'vault-blocked') requestVaultRefresh()
    throw error
  }
  const r = reader(command)
  return read(r, r.object(answer, 'payload'))
}

const RUN_OUTCOME = /^(?:none|exited|killed|exited:(?:0|-?[1-9][0-9]{0,9}))$/

const CHUNK_ID = /^[0-9a-f]{8}$/

/**
 * The observed memory plane of a vector, read strictly as the domain parses
 * it: absent as a whole (all three fields absent), else a known state and
 * reason together, and a watermark exactly for `current` (which then has
 * the reason `watermark-published`). `null` is not absent.
 */
function readMemoryObserved(r: Reader, body: Json, field: string): HandoffMemoryObserved | undefined {
  if (
    body.memoryObservedState === undefined &&
    body.memoryObservedReason === undefined &&
    body.memoryWatermark === undefined
  ) {
    return undefined
  }
  const state = r.token(body.memoryObservedState, `${field}.memoryObservedState`, MEMORY_STATES)
  const reason = r.token(body.memoryObservedReason, `${field}.memoryObservedReason`, MEMORY_REASONS)
  if (state !== 'current') {
    if (body.memoryWatermark !== undefined) r.fail(`${field}.memoryWatermark`)
    return { state, reason }
  }
  if (reason !== 'watermark-published') r.fail(`${field}.memoryObservedReason`)
  return { state, reason, watermark: r.text(body.memoryWatermark, `${field}.memoryWatermark`, (id) => CHUNK_ID.test(id)) }
}

/** A received state vector, read strictly: the run outcome in the checkpoint's spelling, the legacy memory records as they are frozen, and the observed plane when the envelope carried one. */
function readVector(r: Reader, value: unknown, field: string): HandoffVector {
  const body = r.object(value, field)
  return compact({
    task: body.task === null ? null : r.text(body.task, `${field}.task`),
    adapter: r.text(body.adapter, `${field}.adapter`, (token) => AGENT.test(token)),
    run: r.text(body.run, `${field}.run`, (token) => RUN_OUTCOME.test(token)),
    memoryState: r.token(body.memoryState, `${field}.memoryState`, ['uncertain'] as const),
    memoryReason: r.token(body.memoryReason, `${field}.memoryReason`, ['no-sync-profile'] as const),
    memoryObserved: readMemoryObserved(r, body, field),
  })
}

/**
 * Prepare a handoff of the active workspace (S2): the shell stops nothing
 * (a live run is refused `harness-not-stopped` or `run-active`), builds the
 * candidate in a temporary index and previews it. `adapterId` is the
 * adapter picked on the panel, the handoff's logical agent; `selected` the
 * untracked and binary paths the user opted in (S3), none by default.
 * Each call mints a new handoff id. Invokes `handoff_prepare` with
 * `{ adapterId, selected }`.
 *
 * # Errors
 * `unknown-adapter`, `invalid-request`, `run-active`,
 * `workspace-unavailable`, `outbox-invalid`, `git-unavailable`,
 * `harness-not-stopped`, `not-repository-root`, `shallow-repository`,
 * `worktree-changed`, `git-failed`, `filter-driver-unsupported`,
 * `handoff-store-unavailable`. Blocks are not errors: the preview lists them.
 */
export async function handoffPrepare(adapterId: string, selected: readonly string[]): Promise<HandoffPrepare> {
  return call('handoff_prepare', { adapterId, selected: [...selected] }, (r, body) => {
    r.schema(body, 'omnifrons.handoff-prepare/1')
    return compact({
      schema: 'omnifrons.handoff-prepare/1' as const,
      remote: r.optionalText(body.remote, 'remote'),
      recorded: r.flag(body.recorded, 'recorded'),
      task: body.task === null ? null : r.anyText(body.task, 'task'),
      preview: readPreview(r, body.preview, 'preview'),
      publishMemoryFirst: r.optional(body.publishMemoryFirst, () => r.flag(body.publishMemoryFirst, 'publishMemoryFirst')),
    })
  })
}

/**
 * Approve the prepared handoff: the shell rebuilds the candidate and
 * refuses `handoff-not-approvable` while a block remains, or
 * `handoff-drift` (naming the changed parts) when it differs from the
 * preview. `task` is the edited task that travels (S4): `null`, or an empty
 * one, means no task; one holding a secret-shaped value, an absolute path,
 * a control character or over 2048 bytes is refused with its own code
 * (`handoff-task-secret-shaped`, `handoff-task-absolute-path`,
 * `handoff-task-control-character`, `handoff-task-too-long`) and nothing is
 * recorded. Invokes `handoff_approve` with `{ handoffId, task }`.
 */
export async function handoffApprove(handoffId: string, task: string | null = null): Promise<HandoffApprove> {
  return call('handoff_approve', { handoffId, task }, (r, body) => {
    r.schema(body, 'omnifrons.handoff-approve/1')
    return {
      schema: 'omnifrons.handoff-approve/1' as const,
      handoffId: r.text(body.handoffId, 'handoffId', isHandoffId),
      base: r.text(body.base, 'base', isObjectId),
      tree: r.text(body.tree, 'tree', isObjectId),
      manifestDigest: r.text(body.manifestDigest, 'manifestDigest', (hex) => DIGEST.test(hex)),
    }
  })
}

/**
 * Whether consent holds for the upstream remote's Git configuration (S6),
 * and what to show when it does not. Invokes `handoff_consent_check` with
 * no arguments. Errors: `no-upstream`, `remote-refused`,
 * `workspace-unavailable`, `git-unavailable`, `handoff-store-unavailable`.
 */
export async function handoffConsentCheck(): Promise<HandoffConsentCheck> {
  return call('handoff_consent_check', undefined, (r, body) => {
    r.schema(body, 'omnifrons.handoff-consent-check/1')
    const granted = r.flag(body.granted, 'granted')
    const consent = r.optional(body.consent, () => readConsent(r, body.consent, 'consent'))
    if ((consent === undefined) !== granted) r.fail('consent')
    return compact({
      schema: 'omnifrons.handoff-consent-check/1' as const,
      remote: r.text(body.remote, 'remote'),
      granted,
      consent,
    })
  })
}

/**
 * Grant consent for `remote`'s configuration as it was shown: `digest` is
 * the one the shown consent carried, so a configuration changed since is
 * refused `consent-changed` with the configuration as it is now. Invokes
 * `handoff_consent_grant` with `{ remote, digest }`.
 */
export async function handoffConsentGrant(remote: string, digest: string): Promise<HandoffConsentGrant> {
  return call('handoff_consent_grant', { remote, digest }, (r, body) => {
    r.schema(body, 'omnifrons.handoff-consent-grant/1')
    return { schema: 'omnifrons.handoff-consent-grant/1' as const, remote: r.text(body.remote, 'remote') }
  })
}

/**
 * Confirm publishing this handoff to a remote that may be public
 * (HTP-001-R17): asked for every handoff. Invokes
 * `handoff_confirm_public_remote` with `{ handoffId }`.
 */
export async function handoffConfirmPublicRemote(handoffId: string): Promise<HandoffConfirm> {
  return call('handoff_confirm_public_remote', { handoffId }, (r, body) => {
    r.schema(body, 'omnifrons.handoff-confirm-public-remote/1')
    return {
      schema: 'omnifrons.handoff-confirm-public-remote/1' as const,
      handoffId: r.text(body.handoffId, 'handoffId', isHandoffId),
    }
  })
}

/**
 * Publish (or resume publishing) the approved handoff (S5): the commit,
 * the create-only local ref, the exact non-forced push, then
 * `published-unverified`. Invokes `handoff_publish` with `{ handoffId }`.
 *
 * # Errors
 * `handoff-not-approved`, `consent-needed` (with the consent to show),
 * `public-remote-unconfirmed`, `push-rejected` (kept for a retry),
 * `handoff-uncertain`, `git-failed`, and the store's and Git's codes.
 */
export async function handoffPublish(handoffId: string): Promise<HandoffPublish> {
  return call('handoff_publish', { handoffId }, (r, body) => {
    r.schema(body, 'omnifrons.handoff-publish/1')
    return {
      schema: 'omnifrons.handoff-publish/1' as const,
      handoffId: r.text(body.handoffId, 'handoffId', isHandoffId),
      managedRef: r.text(body.managedRef, 'managedRef', isManagedRef),
      commit: r.text(body.commit, 'commit', isObjectId),
      state: r.token(body.state, 'state', HANDOFF_STATES),
    }
  })
}

/**
 * Cancel a handoff before it is claimed: the remote ref deleted under a
 * lease, then the local ref, then `aborted` (S8). Invokes
 * `handoff_cancel` with `{ handoffId }`.
 */
export async function handoffCancel(handoffId: string): Promise<HandoffCancel> {
  return call('handoff_cancel', { handoffId }, (r, body) => {
    r.schema(body, 'omnifrons.handoff-cancel/1')
    return {
      schema: 'omnifrons.handoff-cancel/1' as const,
      handoffId: r.text(body.handoffId, 'handoffId', isHandoffId),
      localRef: r.token(body.localRef, 'localRef', HANDOFF_REF_CLEANUPS),
      remoteRef: r.token(body.remoteRef, 'remoteRef', HANDOFF_REF_CLEANUPS),
      state: r.token(body.state, 'state', HANDOFF_STATES),
    }
  })
}

/** The handoffs this device prepared in the workspace's project, ascending. Invokes `handoff_list_sent`. */
export async function handoffListSent(): Promise<HandoffSentList> {
  return call('handoff_list_sent', undefined, (r, body) => {
    r.schema(body, 'omnifrons.handoff-sent/1')
    return {
      schema: 'omnifrons.handoff-sent/1' as const,
      handoffs: r.list(body.handoffs, 'handoffs', (value, field) => {
        const sent = r.object(value, field)
        const kind = r.token(sent.kind, at(field, 'kind'), ['sent', 'unreadable'] as const)
        if (kind === 'unreadable') {
          return {
            kind,
            handoffId: r.text(sent.handoffId, at(field, 'handoffId'), isHandoffId),
            reason: r.token(sent.reason, at(field, 'reason'), HANDOFF_SENT_UNREADABLE_REASONS),
          }
        }
        return compact({
          kind,
          handoffId: r.text(sent.handoffId, at(field, 'handoffId'), isHandoffId),
          agent: r.text(sent.agent, at(field, 'agent'), isAgent),
          managedRef: r.text(sent.managedRef, at(field, 'managedRef'), isManagedRef),
          state: r.token(sent.state, at(field, 'state'), HANDOFF_STATES),
          reason: r.optional(sent.reason, () => r.token(sent.reason, at(field, 'reason'), HANDOFF_UNCERTAIN_REASONS)),
          commit: r.optionalText(sent.commit, at(field, 'commit'), isObjectId),
          createdUnixSeconds: r.count(sent.createdUnixSeconds, at(field, 'createdUnixSeconds')),
        })
      }),
    }
  })
}

/**
 * The handoffs this device claimed in the workspace's project, ascending,
 * each with its resume state and whether its worktree is still there, so a
 * resume is offered after a restart too. Invokes `handoff_list_claimed`.
 */
export async function handoffListClaimed(): Promise<HandoffClaimedList> {
  return call('handoff_list_claimed', undefined, (r, body) => {
    r.schema(body, 'omnifrons.handoff-claimed/1')
    return {
      schema: 'omnifrons.handoff-claimed/1' as const,
      handoffs: r.list(body.handoffs, 'handoffs', (value, field) => {
        const claimed = r.object(value, field)
        const kind = r.token(claimed.kind, at(field, 'kind'), ['claimed', 'interrupted', 'unreadable'] as const)
        if (kind === 'interrupted') {
          return {
            kind,
            handoffId: r.text(claimed.handoffId, at(field, 'handoffId'), isHandoffId),
            agent: r.text(claimed.agent, at(field, 'agent'), isAgent),
            managedRef: r.text(claimed.managedRef, at(field, 'managedRef'), isManagedRef),
            worktreeDisplayPath: r.text(claimed.worktreeDisplayPath, at(field, 'worktreeDisplayPath')),
            worktreePresent: r.flag(claimed.worktreePresent, at(field, 'worktreePresent')),
            state: r.token(claimed.state, at(field, 'state'), ['uncertain'] as const),
            reason: r.token(claimed.reason, at(field, 'reason'), HANDOFF_UNCERTAIN_REASONS),
            recordedState: r.token(claimed.recordedState, at(field, 'recordedState'), ['published-unverified', 'uncertain'] as const),
            createdUnixSeconds: r.count(claimed.createdUnixSeconds, at(field, 'createdUnixSeconds')),
          }
        }
        if (kind === 'unreadable') {
          return {
            kind,
            handoffId: r.text(claimed.handoffId, at(field, 'handoffId'), isHandoffId),
            reason: r.token(claimed.reason, at(field, 'reason'), HANDOFF_UNREADABLE_REASONS),
          }
        }
        return {
          kind,
          handoffId: r.text(claimed.handoffId, at(field, 'handoffId'), isHandoffId),
          agent: r.text(claimed.agent, at(field, 'agent'), isAgent),
          managedRef: r.text(claimed.managedRef, at(field, 'managedRef'), isManagedRef),
          worktreeDisplayPath: r.text(claimed.worktreeDisplayPath, at(field, 'worktreeDisplayPath')),
          worktreePresent: r.flag(claimed.worktreePresent, at(field, 'worktreePresent')),
          resume: claimed.resume === null ? null : r.token(claimed.resume, at(field, 'resume'), HANDOFF_RESUME_MARKS),
          releases: r.count(claimed.releases, at(field, 'releases')),
          previousResume:
            claimed.previousResume === null ? null : r.token(claimed.previousResume, at(field, 'previousResume'), HANDOFF_RELEASED_MARKS),
          carriesVector: claimed.carriesVector === null ? null : r.flag(claimed.carriesVector, at(field, 'carriesVector')),
          createdUnixSeconds: r.count(claimed.createdUnixSeconds, at(field, 'createdUnixSeconds')),
        }
      }),
    }
  })
}

/**
 * The upstream remote's handoff refs, the stale ones marked (S8). Reaches
 * the remote, so it may answer `consent-needed`. Invokes
 * `handoff_list_remote` with no arguments.
 */
export async function handoffListRemote(): Promise<HandoffRemoteList> {
  return call('handoff_list_remote', undefined, (r, body) => {
    r.schema(body, 'omnifrons.handoff-remote/1')
    return {
      schema: 'omnifrons.handoff-remote/1' as const,
      remote: r.text(body.remote, 'remote'),
      handoffs: r.list(body.handoffs, 'handoffs', (value, field) => {
        const remote = r.object(value, field)
        return compact({
          managedRef: r.text(remote.managedRef, at(field, 'managedRef'), isManagedRef),
          agent: r.text(remote.agent, at(field, 'agent'), isAgent),
          handoffId: r.text(remote.handoffId, at(field, 'handoffId'), isHandoffId),
          commit: r.text(remote.commit, at(field, 'commit'), isObjectId),
          createdUnixSeconds: r.count(remote.createdUnixSeconds, at(field, 'createdUnixSeconds')),
          stale: r.flag(remote.stale, at(field, 'stale')),
          received: r.optional(remote.received, () => r.token(remote.received, at(field, 'received'), HANDOFF_STATES)),
          unreadable: r.optional(remote.unreadable, () => r.token(remote.unreadable, at(field, 'unreadable'), HANDOFF_SENT_UNREADABLE_REASONS)),
        })
      }),
      unrecognized: r.count(body.unrecognized, 'unrecognized'),
    }
  })
}

/**
 * Fetch, validate and preview a remote handoff (S7; HTP-001-R4) before any
 * change to the checkout: the project's root commits and the remote tell
 * forks apart (S9). Invokes `handoff_receive_preview` with `{ managedRef }`.
 *
 * # Errors
 * `handoff-invalid` (its check's token), `project-mismatch`,
 * `handoff-not-on-remote`, `consent-needed`, and the store's and Git's codes.
 */
export async function handoffReceivePreview(managedRef: string): Promise<HandoffReceivePreview> {
  return call('handoff_receive_preview', { managedRef }, (r, body) => {
    r.schema(body, 'omnifrons.handoff-receive-preview/1')
    return compact({
      schema: 'omnifrons.handoff-receive-preview/1' as const,
      handoffId: r.text(body.handoffId, 'handoffId', isHandoffId),
      agent: r.text(body.agent, 'agent', isAgent),
      managedRef: r.text(body.managedRef, 'managedRef', isManagedRef),
      predecessor: r.optionalText(body.predecessor, 'predecessor', isHandoffId),
      project: r.text(body.project, 'project', isProject),
      remote: r.text(body.remote, 'remote'),
      remoteUrl: r.text(body.remoteUrl, 'remoteUrl'),
      base: r.text(body.base, 'base', isObjectId),
      commit: r.text(body.commit, 'commit', isObjectId),
      manifestDigest: r.text(body.manifestDigest, 'manifestDigest', (hex) => DIGEST.test(hex)),
      ...readChanges(r, body, ''),
      vector: body.vector === null ? null : readVector(r, body.vector, 'vector'),
      state: r.token(body.state, 'state', HANDOFF_STATES),
    })
  })
}

/**
 * Claim the previewed handoff into a new worktree detached at its commit
 * (S7), then delete the remote ref (S8). `worktree` is an absolute path;
 * without one the shell uses `<repo>-handoffs/<handoff-id>` next to the
 * repository, and `worktree` is sent as `null`. Invokes `handoff_claim`
 * with `{ managedRef, worktree }`.
 *
 * # Errors
 * `handoff-not-previewed`, `worktree-path-refused`, `worktree-path-taken`,
 * `invalid-request`, `handoff-uncertain`, and the store's and Git's codes.
 */
export async function handoffClaim(managedRef: string, worktree?: string): Promise<HandoffClaim> {
  return call('handoff_claim', { managedRef, worktree: worktree ?? null }, (r, body) => {
    r.schema(body, 'omnifrons.handoff-claim/1')
    return {
      schema: 'omnifrons.handoff-claim/1' as const,
      handoffId: r.text(body.handoffId, 'handoffId', isHandoffId),
      worktreeDisplayPath: r.text(body.worktreeDisplayPath, 'worktreeDisplayPath'),
      state: r.token(body.state, 'state', HANDOFF_STATES),
    }
  })
}

function readCondition(r: Reader, value: unknown, field: string): HandoffWorktreeCondition {
  return r.token(value, field, HANDOFF_WORKTREE_CONDITIONS)
}

function readReasons(r: Reader, value: unknown, field: string): HandoffResumeReason[] {
  return r.list(value, field, (reason, path) => r.token(reason, path, HANDOFF_RESUME_REASONS))
}

function readCheck(r: Reader, value: unknown, field: string): HandoffResumeCheck {
  const body = r.object(value, field)
  const verdict = r.object(body.verdict, at(field, 'verdict'))
  return {
    adapter: r.text(body.adapter, at(field, 'adapter')),
    host: body.host === null ? null : r.text(body.host, at(field, 'host')),
    verdictKind: r.token(verdict.kind, at(field, 'verdict.kind'), SWITCH_VERDICT_KINDS),
    line: r.text(verdict.line, at(field, 'verdict.line')),
  }
}

/** The workspace the step left active, read like `workspacePick`'s answer but strictly. */
function readWorkspace(r: Reader, value: unknown, field: string): Workspace {
  const body = r.object(value, field)
  return {
    displayPath: r.text(body.displayPath, at(field, 'displayPath')),
    workArea: r.token(body.workArea, at(field, 'workArea'), ['valid', 'work-area-invalid'] as const),
  }
}

function readResult(r: Reader, value: unknown, field: string): HandoffResumeResult {
  const body = r.object(value, field)
  const kind = r.token(body.kind, at(field, 'kind'), ['needs-review', 'started', 'spawn-failed', 'not-started'] as const)
  switch (kind) {
    case 'needs-review':
      return { kind }
    case 'started':
      return {
        kind,
        outcome: r.token(body.outcome, at(field, 'outcome'), SWITCH_OUTCOMES),
        process: r.count(body.process, at(field, 'process')),
      }
    case 'spawn-failed': {
      const error = body.error
      if (!isShellError(error)) r.fail(at(field, 'error'))
      return { kind, outcome: r.token(body.outcome, at(field, 'outcome'), SWITCH_OUTCOMES), error: error as ShellError }
    }
    case 'not-started': {
      const error = body.error
      if (!isShellError(error)) r.fail(at(field, 'error'))
      return { kind, error: error as ShellError }
    }
  }
}

/**
 * Preview resuming the claimed handoff with `targetAdapter` (S3): the
 * shell validates the handoff again from its received ref, checks the
 * target over the claimed worktree and renders the startup brief, which
 * says the memory did not travel (S2). Approving a resume makes the
 * worktree the active workspace (`changesActiveWorkspace`). `chosenHost`
 * is the loader-table host for a target bound to none, sent as `null`
 * when omitted. Nothing is started, recorded or changed. Invokes
 * `handoff_resume_prepare` with `{ managedRef, targetAdapter, chosenHost }`.
 *
 * # Errors
 * `handoff-not-claimed`, `handoff-not-resumable` (a 1.0 handoff),
 * `handoff-worktree-missing`, `handoff-resume-concluded` (with the
 * outcome), `handoff-invalid` (`ref-moved` when the received ref is gone or
 * elsewhere), `unknown-adapter`, `workspace-unavailable`, and the store's
 * and Git's codes.
 */
export async function handoffResumePrepare(
  managedRef: string,
  targetAdapter: string,
  chosenHost?: string,
): Promise<HandoffResumePrepare> {
  return call('handoff_resume_prepare', { managedRef, targetAdapter, chosenHost: chosenHost ?? null }, (r, body) => {
    r.schema(body, 'omnifrons.handoff-resume-prepare/1')
    if (body.changesActiveWorkspace !== true) r.fail('changesActiveWorkspace')
    return {
      schema: 'omnifrons.handoff-resume-prepare/1' as const,
      handoffId: r.text(body.handoffId, 'handoffId', isHandoffId),
      worktreeDisplayPath: r.text(body.worktreeDisplayPath, 'worktreeDisplayPath'),
      changesActiveWorkspace: true as const,
      targetAdapter: r.text(body.targetAdapter, 'targetAdapter'),
      vector: body.vector === null ? r.fail('vector') : readVector(r, body.vector, 'vector'),
      condition: readCondition(r, body.condition, 'condition'),
      reasons: readReasons(r, body.reasons, 'reasons'),
      switchCheck: readCheck(r, body.switchCheck, 'switchCheck'),
      brief: r.text(body.brief, 'brief'),
    }
  })
}

/**
 * Resume the claimed handoff with `prompt`, after the user approved it. An
 * `uncertain` plan (the worktree moved or changed since the claim) spawns
 * nothing and changes nothing unless `startAnyway` is true. Otherwise the
 * shell makes the claimed worktree the active workspace through the
 * existing workspace change, spawns the target there through
 * `harness_spawn`'s own launch path under `approval`, streams its output
 * to `onFrame` like any run and records the outcome. Invokes
 * `handoff_resume_start` with `{ managedRef, targetAdapter, prompt,
 * approval, startAnyway, onFrame }`.
 *
 * # Errors
 * `run-active` while a run, launch or switch step holds the slot or any
 * process runs (nothing activated or spawned); the launch gate's refusals
 * (`unapproved`, `changed-since-approval`...) before anything changes;
 * `handoff-resume-concluded` for a resume that already ended or whose start
 * could not be proven not to have made a process; the codes of
 * {@link handoffResumePrepare}, `prompt-too-large`, and the spawn's gate
 * denials. A spawn that fails is not an error: the payload carries it.
 */
export async function handoffResumeStart(
  managedRef: string,
  targetAdapter: string,
  prompt: string,
  approval: ApprovalId,
  startAnyway: boolean,
  onFrame: (frame: HarnessFrame) => void,
): Promise<HandoffResumeStart> {
  const channel = new Channel<HarnessFrame>()
  channel.onmessage = onFrame
  return call(
    'handoff_resume_start',
    { managedRef, targetAdapter, prompt, approval, startAnyway, onFrame: channel },
    (r, body) => {
      r.schema(body, 'omnifrons.handoff-resume-start/1')
      return {
        schema: 'omnifrons.handoff-resume-start/1' as const,
        handoffId: r.text(body.handoffId, 'handoffId', isHandoffId),
        brief: r.text(body.brief, 'brief'),
        reasons: readReasons(r, body.reasons, 'reasons'),
        condition: readCondition(r, body.condition, 'condition'),
        workspace: body.workspace === null ? null : readWorkspace(r, body.workspace, 'workspace'),
        result: readResult(r, body.result, 'result'),
      }
    },
  )
}

/**
 * Cancel a resume before any spawn: the shell records `aborted`. Nothing
 * is activated or started. Invokes `handoff_resume_cancel` with
 * `{ managedRef }`.
 *
 * # Errors
 * `handoff-not-claimed`, `handoff-resume-concluded` (the existing outcome
 * stays), `run-active` while the slot is taken.
 */
export async function handoffResumeCancel(managedRef: string): Promise<HandoffResumeCancel> {
  return call('handoff_resume_cancel', { managedRef }, (r, body) => {
    r.schema(body, 'omnifrons.handoff-resume-cancel/1')
    return {
      schema: 'omnifrons.handoff-resume-cancel/1' as const,
      handoffId: r.text(body.handoffId, 'handoffId', isHandoffId),
      outcome: r.token(body.outcome, 'outcome', ['aborted'] as const),
    }
  })
}

/**
 * What releasing an `uncertain` (or unfinished) resume would clear, and the
 * claimed worktree's current commit and changes. Records nothing. Invokes
 * `handoff_resume_release_preview` with `{ managedRef }`.
 *
 * # Errors
 * `handoff-not-releasable`, `handoff-not-claimed`, `handoff-worktree-missing`,
 * `run-active` while the slot is taken or a process runs.
 */
export async function handoffResumeReleasePreview(managedRef: string): Promise<HandoffResumeReleasePreview> {
  return call('handoff_resume_release_preview', { managedRef }, (r, body) => {
    r.schema(body, 'omnifrons.handoff-resume-release-preview/1')
    return {
      schema: 'omnifrons.handoff-resume-release-preview/1' as const,
      handoffId: r.text(body.handoffId, 'handoffId', isHandoffId),
      worktreeDisplayPath: r.text(body.worktreeDisplayPath, 'worktreeDisplayPath'),
      head: r.text(body.head, 'head', isObjectId),
      changed: r.flag(body.changed, 'changed'),
      worktreeDigest: r.text(body.worktreeDigest, 'worktreeDigest', (hex) => DIGEST.test(hex)),
      previous: r.token(body.previous, 'previous', HANDOFF_RELEASED_MARKS),
      releases: r.count(body.releases, 'releases'),
    }
  })
}

/**
 * Release the resume after the user confirmed it: it can be resumed again
 * with its normal approval, and the release is recorded with the mark it
 * cleared. `worktreeDigest` is the preview's: a worktree whose commit or
 * changes differ is refused. Invokes `handoff_resume_release` with
 * `{ managedRef, worktreeDigest, confirmed }`.
 *
 * # Errors
 * `handoff-release-unconfirmed`, `handoff-release-drifted`,
 * `handoff-not-releasable`, `run-active`.
 */
export async function handoffResumeRelease(
  managedRef: string,
  worktreeDigest: string,
  confirmed: boolean,
): Promise<HandoffResumeRelease> {
  return call('handoff_resume_release', { managedRef, worktreeDigest, confirmed }, (r, body) => {
    r.schema(body, 'omnifrons.handoff-resume-release/1')
    return {
      schema: 'omnifrons.handoff-resume-release/1' as const,
      handoffId: r.text(body.handoffId, 'handoffId', isHandoffId),
      previous: r.token(body.previous, 'previous', HANDOFF_RELEASED_MARKS),
      releases: r.count(body.releases, 'releases'),
    }
  })
}

/**
 * Set an unreadable claimed handoff aside, after the user confirmed it: its
 * record and terminal marker move to the app data's `discarded/` folder,
 * where they can be recovered by hand. The shell judges the row again under
 * its locks and never touches the worktree or the received Git ref. Invokes
 * `handoff_discard_unreadable` with `{ handoffId }`.
 *
 * # Errors
 * `handoff-not-discardable` when the row is not an unreadable claimed one
 * any more, `run-active` while the launch slot is taken,
 * `handoff-store-unavailable`.
 */
export async function handoffDiscardUnreadable(handoffId: string): Promise<HandoffDiscard> {
  return call('handoff_discard_unreadable', { handoffId }, (r, body) => {
    r.schema(body, 'omnifrons.handoff-discard/1')
    return {
      schema: 'omnifrons.handoff-discard/1' as const,
      handoffId: r.text(body.handoffId, 'handoffId', isHandoffId),
    }
  })
}

/**
 * Delete a stale handoff ref (older than 7 days, S8) from the remote under
 * a lease on `commit`, the one the listing showed. Invokes
 * `handoff_cleanup_stale` with `{ managedRef, commit }`.
 */
export async function handoffCleanupStale(managedRef: string, commit: string): Promise<HandoffCleanup> {
  return call('handoff_cleanup_stale', { managedRef, commit }, (r, body) => {
    r.schema(body, 'omnifrons.handoff-cleanup/1')
    return {
      schema: 'omnifrons.handoff-cleanup/1' as const,
      managedRef: r.text(body.managedRef, 'managedRef', isManagedRef),
      result: r.token(body.result, 'result', HANDOFF_CLEANUP_RESULTS),
    }
  })
}

// -- Reading a rejection --

/** `code`'s detail, checked against the catalogue, or `undefined` when it is absent or does not check out. */
function readDetail(code: HandoffErrorCode, value: unknown): HandoffShellError['detail'] {
  if (value === undefined) return undefined
  const r = reader(code)
  try {
    const body = r.object(value, 'detail')
    if (Object.hasOwn(HANDOFF_REASON_TOKENS, code)) {
      return { reason: r.token(body.reason, 'reason', HANDOFF_REASON_TOKENS[code as HandoffReasonCode]) }
    }
    switch (code) {
      case 'handoff-concluded':
      case 'handoff-wrong-state':
        return { state: r.token(body.state, 'state', HANDOFF_STATES) }
      case 'handoff-resume-concluded':
        return { outcome: r.token(body.outcome, 'outcome', SWITCH_OUTCOMES) }
      case 'consent-needed':
      case 'consent-changed':
        return { consent: readConsent(r, body.consent, 'consent') }
      case 'handoff-not-approvable':
        return {
          reason: r.token(body.reason, 'reason', ['blocked', 'no-candidate'] as const),
          pathBlocks: r.count(body.pathBlocks, 'pathBlocks'),
          repositoryBlocks: r.count(body.repositoryBlocks, 'repositoryBlocks'),
        }
      case 'handoff-drift':
        return { changed: r.list(body.changed, 'changed', (part, field) => r.token(part, field, HANDOFF_BINDING_PARTS)) }
      case 'push-rejected':
        return compact({
          reason: r.token(body.reason, 'reason', HANDOFF_PUSH_REJECTIONS),
          remoteMessage: r.optional(body.remoteMessage, () => r.anyText(body.remoteMessage, 'remoteMessage')),
        })
      case 'git-failed':
      case 'filter-driver-unsupported':
        return {
          kind: r.token(body.kind, 'kind', HANDOFF_GIT_FAILURES),
          gitMessage: r.anyText(body.gitMessage, 'gitMessage'),
        }
      default:
        // A code the catalogue gives no detail: whatever came is not shown.
        return undefined
    }
  } catch (error: unknown) {
    if (error instanceof HandoffPayloadError) return undefined
    throw error
  }
}

/**
 * A rejected handoff call, read for display: a handoff code with its
 * detail checked (a detail that does not check out is dropped), another
 * shell code with the shell's own message, a malformed answer naming the
 * command and field, or `unexpected` for anything else.
 */
export function handoffFailure(error: unknown): HandoffFailure {
  if (error instanceof HandoffPayloadError) return { kind: 'malformed', command: error.command, field: error.field }
  if (!isShellError(error)) return { kind: 'unexpected' }
  const { code, message } = error
  if (!(HANDOFF_ERROR_CODES as readonly string[]).includes(code)) return { kind: 'shell', code, message }
  const detail = readDetail(code as HandoffErrorCode, (error as { detail?: unknown }).detail)
  return { kind: 'handoff', error: compact({ code, message, detail }) as HandoffShellError }
}

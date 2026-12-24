/**
 * The Engram Git Sync profile's IPC wrappers (RSP-001 Profile A, delivery
 * 1), over the commands in `src-tauri/src/ipc/memory.rs`: the status read
 * (`memoryStatus`), the repository and project (`memoryConfigure`) and the
 * binary's approval (`memoryPickAndProbe`, `memoryApprove`).
 *
 * The `engram` binary's path never crosses IPC: the answers carry the
 * state, its reason and posture, the chunk counts, the Engram version, the
 * repository and project the user chose, and for the picked file its short
 * digest and size. Like `./provider.ts`, every answer is read strictly
 * before it returns, so nothing a newer or broken shell sent is shown as if
 * this version understood it. The closed token sets equal the domain's own
 * `as_str` tokens (`crates/omnifrons-domain/src/memory_sync.rs`); a test
 * reads both sources.
 *
 * There is deliberately no aggregate "all synced" value (RSP-001-R11): the
 * state is the shell's own, and `uncertain` stays `uncertain`.
 */
import { invoke } from '@tauri-apps/api/core'

import { isShellError, type CandidateId } from './harness'

/** The memory profile's own error codes: `memory_configure`'s, `memory_approve`'s and `memory_publish`'s. Declared once here; `./harness.ts` folds them into its `ShellErrorCode`. */
export const MEMORY_SHELL_CODES = [
  'memory-repository-invalid',
  'memory-project-invalid',
  'memory-config-unavailable',
  'memory-not-engram',
  // `memory_publish`'s refusals and failures.
  'memory-conflicted',
  'authority-conflict',
  'memory-export-failed',
  'memory-export-concurrent',
  'memory-operation-in-progress',
  'memory-diverged',
  'memory-local-changes',
  // `memory_receive`'s import failed, or left chunks pending import.
  'memory-import-failed',
  'memory-import-incomplete',
  // `memory_receive`'s pull was cut off at its deadline, or failed and could not be taken back completely.
  'memory-pull-interrupted',
  // `memory_receive`'s pull could not write its files; everything it wrote was taken back.
  'memory-pull-failed',
  'memory-receive-first',
  'memory-no-upstream',
  'memory-offline',
  'memory-auth-failed',
  'memory-push-rejected',
  'memory-no-identity',
  'memory-engram-ignored',
  'memory-repo-busy',
  'memory-repo-unusable',
  'memory-ledger-unavailable',
  'memory-engram-unsupported',
  // `memory_publish`'s own task stopped (it panicked): what it did is not known.
  'memory-publish-interrupted',
  // `memory_receive`'s own task stopped (it panicked): what it did is not known.
  'memory-receive-interrupted',
  // `memory-receive-first`, when this device also could not record its export.
  'memory-receive-first-unrecorded',
] as const
export type MemoryShellCode = (typeof MEMORY_SHELL_CODES)[number]

/** The seven continuity states of RSP-001 (delivery 1 derives only some). */
export const MEMORY_STATES = [
  'current',
  'stale',
  'publication-pending',
  'offline',
  'conflicted',
  'authority-conflict',
  'uncertain',
] as const
export type MemoryState = (typeof MEMORY_STATES)[number]

/** Why a state was derived. */
export const MEMORY_REASONS = [
  'not-configured',
  'binary-unapproved',
  'engram-version-unsupported',
  'status-unreadable',
  'manifest-conflict',
  'pending-import',
  'export-unproven',
  'remote-unreachable',
  'export-not-published',
  'watermark-published',
  'public-remote',
] as const
export type MemoryReason = (typeof MEMORY_REASONS)[number]

/** The automation posture: Git Sync is always `manual`. */
export const MEMORY_POSTURES = ['manual'] as const
export type MemoryPosture = (typeof MEMORY_POSTURES)[number]

/** Where this device's `engram` binary stands. */
export const MEMORY_BINARY_STATES = ['not-configured', 'approved', 'approval-stale'] as const
export type MemoryBinaryState = (typeof MEMORY_BINARY_STATES)[number]

/** The counts `engram sync --status` reported. */
export interface MemoryCounts {
  localChunks: number
  remoteChunks: number
  pendingImport: number
}

/** The Engram version read, and whether Omnifrons supports reading continuity through it. */
export interface MemoryEngram {
  version: string
  supported: boolean
}

/** `memory_status`'s, `memory_configure`'s and `memory_approve`'s answer. Never the binary's path. */
export interface MemoryStatus {
  schema: 'omnifrons.memory/1'
  state: MemoryState
  reason: MemoryReason
  posture: MemoryPosture
  watermark: string | null
  counts: MemoryCounts | null
  engram: MemoryEngram | null
  binary: MemoryBinaryState
  repository: string | null
  project: string | null
  readAt: number
  /** When the last recorded publish ended (UTC unix seconds); null when none is recorded or the reading gathered no publication evidence. */
  lastPublishedAt: number | null
  /** RSP-001-R10: the memory repository has a remote nobody proved private. A warning, not a refusal. */
  visibilityUnverified: boolean
}

/** `memory_pick_and_probe`'s answer: the candidate to approve, and two facts about the file. */
export interface MemoryProbe {
  candidateId: CandidateId
  sha256Short: string
  size: number
}

/** A memory answer that failed its strict read: nothing of it is shown. */
export class MemoryPayloadError extends Error {
  readonly command: string
  readonly field: string

  constructor(command: string, field: string) {
    super(`the shell's ${command} answer is malformed at ${field}`)
    this.name = 'MemoryPayloadError'
    this.command = command
    this.field = field
  }
}

type Json = Record<string, unknown>

function isRecord(value: unknown): value is Json {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isCount(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0
}

function hasExactKeys(value: Json, keys: readonly string[]): boolean {
  const own = Object.keys(value)
  return own.length === keys.length && keys.every((key) => key in value)
}

function member<T extends string>(list: readonly T[], value: unknown): value is T {
  return typeof value === 'string' && (list as readonly string[]).includes(value)
}

function readCounts(command: string, value: unknown): MemoryCounts | null {
  if (value === null) return null
  if (!isRecord(value) || !hasExactKeys(value, ['localChunks', 'remoteChunks', 'pendingImport'])) {
    throw new MemoryPayloadError(command, 'counts')
  }
  const { localChunks, remoteChunks, pendingImport } = value
  if (!isCount(localChunks) || !isCount(remoteChunks) || !isCount(pendingImport)) {
    throw new MemoryPayloadError(command, 'counts')
  }
  return { localChunks, remoteChunks, pendingImport }
}

function readEngram(command: string, value: unknown): MemoryEngram | null {
  if (value === null) return null
  if (!isRecord(value) || !hasExactKeys(value, ['version', 'supported'])) {
    throw new MemoryPayloadError(command, 'engram')
  }
  const { version, supported } = value
  if (typeof version !== 'string' || !/^\d{1,9}\.\d{1,9}\.\d{1,9}$/.test(version) || typeof supported !== 'boolean') {
    throw new MemoryPayloadError(command, 'engram')
  }
  return { version, supported }
}

function readText(command: string, field: string, value: unknown): string | null {
  if (value === null) return null
  if (typeof value !== 'string' || value.length === 0) throw new MemoryPayloadError(command, field)
  return value
}

const STATUS_KEYS = [
  'schema',
  'state',
  'reason',
  'posture',
  'watermark',
  'counts',
  'engram',
  'binary',
  'repository',
  'project',
  'readAt',
  'lastPublishedAt',
  'visibilityUnverified',
] as const

function readStatus(command: string, answer: unknown): MemoryStatus {
  if (!isRecord(answer)) throw new MemoryPayloadError(command, 'payload')
  if (!hasExactKeys(answer, STATUS_KEYS)) throw new MemoryPayloadError(command, 'keys')
  if (answer.schema !== 'omnifrons.memory/1') throw new MemoryPayloadError(command, 'schema')
  const { state, reason, posture, watermark, binary, readAt } = answer
  if (!member(MEMORY_STATES, state)) throw new MemoryPayloadError(command, 'state')
  if (!member(MEMORY_REASONS, reason)) throw new MemoryPayloadError(command, 'reason')
  if (!member(MEMORY_POSTURES, posture)) throw new MemoryPayloadError(command, 'posture')
  if (!member(MEMORY_BINARY_STATES, binary)) throw new MemoryPayloadError(command, 'binary')
  // `current` carries the watermark that proves it, and no other state carries one.
  const watermarkOk =
    state === 'current' ? typeof watermark === 'string' && /^[0-9a-f]{8}$/.test(watermark) : watermark === null
  if (!watermarkOk) throw new MemoryPayloadError(command, 'watermark')
  if (!isCount(readAt)) throw new MemoryPayloadError(command, 'readAt')
  const { lastPublishedAt, visibilityUnverified } = answer
  if (lastPublishedAt !== null && !isCount(lastPublishedAt)) throw new MemoryPayloadError(command, 'lastPublishedAt')
  if (typeof visibilityUnverified !== 'boolean') throw new MemoryPayloadError(command, 'visibilityUnverified')
  return {
    schema: 'omnifrons.memory/1',
    state,
    reason,
    posture,
    watermark: watermark as string | null,
    counts: readCounts(command, answer.counts),
    engram: readEngram(command, answer.engram),
    binary,
    repository: readText(command, 'repository', answer.repository),
    project: readText(command, 'project', answer.project),
    readAt,
    lastPublishedAt,
    visibilityUnverified,
  }
}

function readProbe(command: string, answer: unknown): MemoryProbe {
  if (!isRecord(answer)) throw new MemoryPayloadError(command, 'payload')
  const { candidateId, sha256Short, size } = answer
  if (!isCount(candidateId)) throw new MemoryPayloadError(command, 'candidateId')
  if (typeof sha256Short !== 'string' || !/^[0-9a-f]{8}$/.test(sha256Short)) {
    throw new MemoryPayloadError(command, 'sha256Short')
  }
  if (!isCount(size)) throw new MemoryPayloadError(command, 'size')
  return { candidateId, sha256Short, size }
}

/**
 * Read the memory state now. The shell reads fresh every time: it runs the
 * approved `engram` and derives the state. Invokes `memory_status`.
 *
 * It fetches the memory repository's remote, except while a publish runs
 * (then it reads without a fetch and never answers `current`). With
 * `reuseRecent` (the read after an agent run ends) a fetch made in the last
 * 30 seconds is reused; the section's open and Refresh always fetch. With
 * no option it invokes `memory_status` with no arguments.
 *
 * # Errors
 * Rejects with `memory-config-unavailable` when the configuration cannot be
 * read.
 */
export async function memoryStatus(options?: { reuseRecent?: boolean }): Promise<MemoryStatus> {
  if (options?.reuseRecent === true) {
    return readStatus('memory_status', await invoke('memory_status', { reuseRecent: true }))
  }
  return readStatus('memory_status', await invoke('memory_status'))
}

/**
 * Set the memory repository (an absolute path to an existing folder) and the
 * Engram project, then read the status. Invokes `memory_configure` with
 * exactly `{ repository, project }`.
 *
 * # Errors
 * Rejects with `memory-repository-invalid`, `memory-project-invalid` or
 * `memory-config-unavailable`.
 */
export async function memoryConfigure(repository: string, project: string): Promise<MemoryStatus> {
  return readStatus('memory_configure', await invoke('memory_configure', { repository, project }))
}

/**
 * Open the native file picker and probe the `engram` binary the user
 * selected: the candidate to approve, its short digest and size, never its
 * path. Invokes `memory_pick_and_probe`.
 *
 * # Errors
 * Rejects with `no-candidate` (the dialog returned nothing), `probe-failed`,
 * `not-executable` or `too-large`.
 */
export async function memoryPickAndProbe(): Promise<MemoryProbe> {
  return readProbe('memory_pick_and_probe', await invoke('memory_pick_and_probe'))
}

/**
 * Approve the probed binary as this device's Engram and pin its SHA-256:
 * only that file is ever run, and a changed file needs approving again. The
 * shell first checks that the file answers `engram version`. Invokes
 * `memory_approve` with exactly `{ candidateId }` and reads the status.
 *
 * # Errors
 * Rejects with `no-candidate`, `memory-not-engram`,
 * `approval-store-unavailable` or `memory-config-unavailable`.
 */
export async function memoryApprove(candidateId: CandidateId): Promise<MemoryStatus> {
  return readStatus('memory_approve', await invoke('memory_approve', { candidateId }))
}

/**
 * Publishes and receives this window has started that have not settled, from
 * any entry point (the Memory section, the run-end proposal, the handoff).
 * Both hold the shell's one Publish slot, so a status read meanwhile does
 * not fetch.
 */
let publishesInFlight = 0
const publishSettledListeners = new Set<() => void>()

/**
 * Publish the memory now. Only the user's click may call this: Omnifrons
 * never publishes on its own (RSP-001 D2). The shell runs `engram sync`,
 * records the export on this device, commits and pushes the memory
 * repository, and answers a fresh status. Invokes `memory_publish` with no
 * arguments.
 *
 * # Errors
 * Rejects with `memory-repository-invalid` (not configured),
 * `memory-not-engram` (the binary is not approved), `memory-conflicted`,
 * `authority-conflict`, `memory-export-failed`, `memory-export-concurrent`
 * (the manifest changed meanwhile, most likely through another export),
 * `memory-operation-in-progress` (a merge or rebase in the memory repository),
 * `memory-receive-first`,
 * `memory-no-upstream`, `memory-offline`, `memory-auth-failed`,
 * `memory-push-rejected`, `memory-no-identity`, `memory-engram-ignored`,
 * `memory-repo-busy`, `memory-repo-unusable`, `memory-ledger-unavailable`,
 * `memory-engram-unsupported` (the approved Engram is outside the supported
 * range, or its version cannot be read), `memory-publish-interrupted` (its
 * task stopped unexpectedly), `memory-receive-first-unrecorded` or
 * `memory-config-unavailable`.
 */
export async function memoryPublish(): Promise<MemoryStatus> {
  return holdingTheSlot(async () => readStatus('memory_publish', await invoke('memory_publish')))
}

/**
 * Receive the memory now (RSP-001 Receive). Only the user's click may call
 * this: Omnifrons never receives on its own. The shell fetches the memory
 * repository, fast-forwards it (never a merge), imports it with the approved
 * Engram, records the import on this device, and answers a fresh status.
 * Invokes `memory_receive` with no arguments. It holds the shell's one
 * Publish slot, so it counts as in flight ({@link memoryPublishInFlight}).
 *
 * # Errors
 * Rejects with `memory-repository-invalid` (not configured),
 * `memory-not-engram` (the binary is not approved), `memory-config-unavailable`,
 * `memory-engram-unsupported`, `memory-conflicted`, `authority-conflict`,
 * `memory-ledger-unavailable`, `memory-import-failed`,
 * `memory-import-incomplete` (chunks still pending import after it),
 * `memory-diverged`, `memory-local-changes`, `memory-operation-in-progress`,
 * `memory-no-upstream`, `memory-offline`, `memory-auth-failed`,
 * `memory-repo-busy`, `memory-repo-unusable` or `memory-receive-interrupted`
 * (its task stopped unexpectedly).
 */
export async function memoryReceive(): Promise<MemoryStatus> {
  return holdingTheSlot(async () => readStatus('memory_receive', await invoke('memory_receive')))
}

/** Run `work` counted as in flight; the listeners run when the last one settles. */
async function holdingTheSlot(work: () => Promise<MemoryStatus>): Promise<MemoryStatus> {
  publishesInFlight += 1
  try {
    return await work()
  } finally {
    publishesInFlight -= 1
    if (publishesInFlight === 0) {
      for (const listener of [...publishSettledListeners]) listener()
    }
  }
}

/** Whether a publish or a receive started by this window is still running. The shell answers a status read during one without a fetch, so such a read proves nothing. */
export function memoryPublishInFlight(): boolean {
  return publishesInFlight > 0
}

/**
 * Call `listener` each time the last running publish or receive settles,
 * whether it succeeded or failed. It runs before the settled publish's own caller
 * continues. Returns the unsubscribe function.
 */
export function onMemoryPublishSettled(listener: () => void): () => void {
  publishSettledListeners.add(listener)
  return () => {
    publishSettledListeners.delete(listener)
  }
}

/**
 * One plain sentence per reason: the app's own words. `uncertain` is never
 * softened, and none of them claims the memory is synced.
 */
export const MEMORY_REASON_SENTENCES: Record<MemoryReason, string> = {
  'not-configured': 'No memory repository is set up on this device, so nothing can be said about your memory.',
  'binary-unapproved':
    'The Engram program is not approved, or it changed since you approved it, so it was not run. Nothing can be said about your memory.',
  'engram-version-unsupported':
    'This Engram version has not been validated by Omnifrons yet, so nothing can be said about your memory.',
  'status-unreadable': 'Engram’s status could not be read, so nothing can be said about your memory.',
  'manifest-conflict':
    'The memory repository’s manifest has an unresolved merge conflict. Resolve it yourself in Git; nothing should be imported until then.',
  'pending-import':
    'Memory in the repository has not been imported on this device yet. Import it with Engram yourself before you rely on it.',
  'export-unproven': 'Nothing shows that this device’s memory reached the repository, so it is not confirmed.',
  'remote-unreachable': 'The memory repository’s remote could not be reached, so its state is not known.',
  'export-not-published': 'This device’s memory export has not been published to the repository yet.',
  'watermark-published': 'A published watermark proves the memory this device exported reached the repository.',
  'public-remote':
    'The memory repository’s remote is also a workspace remote, so the memory could end up public. Use a separate private repository.',
}

/** One sentence per memory code: the app's own words, never Engram or file text. */
export const MEMORY_FAILURE_SENTENCES: Record<MemoryShellCode, string> = {
  'memory-repository-invalid': 'The memory repository must be an absolute path to a folder that exists.',
  'memory-project-invalid': 'That project name is not one Engram accepts.',
  'memory-config-unavailable': 'The memory setting could not be read or saved on this device.',
  'memory-not-engram': 'That file did not answer as Engram does, so it was not approved.',
  'memory-conflicted': 'The memory manifest has an unresolved merge conflict. Resolve it in Git first; nothing was published.',
  'authority-conflict':
    'The memory repository is the workspace’s own repository, so publishing would put your memory in the product. Nothing was published; use a separate private repository.',
  'memory-export-failed':
    'Engram’s export failed or could not be confirmed, so nothing was committed or pushed. Check the memory, then publish again.',
  'memory-export-concurrent':
    'The memory manifest changed while this export ran, most likely through another Engram export, so nothing was committed or pushed. Publish again once it has finished.',
  'memory-operation-in-progress':
    'A merge, rebase, cherry-pick or revert is in progress in the memory repository. Finish or abort it in Git, then publish again; nothing was committed or pushed.',
  'memory-diverged':
    'The memory repository and its remote each have changes the other lacks. Reconcile them in Git, then receive again; nothing was changed.',
  'memory-local-changes':
    'The memory repository has local changes the remote’s would overwrite. Publish them or set them aside, then receive again; nothing was changed.',
  'memory-import-failed':
    'Engram could not import the memory, or the memory manifest could not be read. Anything imported before the failure stays imported. Check the memory repository, then receive again.',
  'memory-import-incomplete':
    'Engram finished, but some memory is still waiting to be imported, so the receive is not complete. A chunk may be missing from the memory repository: receive again after the sender publishes.',
  'memory-pull-interrupted':
    'The pull of the memory repository did not finish: it ran out of time, or it failed and what it had written could not be taken back completely. What it had written was taken back where it could be. Check the memory repository in Git before you receive again.',
  'memory-pull-failed':
    'The pull could not finish writing the memory repository’s files (for example a read-only folder, a full disk or a file another program holds open), so everything it wrote was taken back and nothing was changed. Check the memory repository, then receive again.',
  'memory-receive-first':
    'The remote has memory this device has not received. Receive the memory first, then publish again. Your export is recorded on this device.',
  'memory-no-upstream': 'The memory repository needs a branch with an upstream before it can be published.',
  'memory-offline': 'The memory repository’s remote could not be reached. Nothing was pushed.',
  'memory-auth-failed': 'The memory repository’s remote refused the credentials Git holds. Nothing was pushed.',
  'memory-push-rejected': 'The memory repository’s remote refused the push.',
  'memory-no-identity': 'The memory repository has no Git identity. Set user.name and user.email there.',
  'memory-engram-ignored':
    'The memory repository’s ignore rules ignore the .engram manifest or a chunk file under .engram, so it cannot be published whole. Nothing was committed or pushed.',
  'memory-repo-busy': 'Another Git process is using the memory repository. Try again in a moment.',
  'memory-repo-unusable':
    'Git is unavailable, or the memory folder is not the top level of a Git repository that can be read.',
  'memory-ledger-unavailable': 'This device’s publish record could not be written or read.',
  'memory-engram-unsupported':
    'This Engram version has not been validated by Omnifrons, or its version could not be read, so nothing was exported or published.',
  'memory-publish-interrupted':
    'The publish stopped unexpectedly, so what it did is not known. Check the Memory status before you publish again.',
  'memory-receive-interrupted':
    'The receive stopped unexpectedly, so what it did is not known. Check the Memory status before you receive again.',
  'memory-receive-first-unrecorded':
    'The remote has memory this device has not received. Receive the memory first, then publish again. This device could not record your export, so check the Memory status before you do.',
}

/** Receive's own words where the publish sentence would say something a receive did not do. */
const MEMORY_RECEIVE_SENTENCES: Partial<Record<MemoryShellCode, string>> = {
  'memory-conflicted': 'The memory manifest has an unresolved merge conflict. Resolve it in Git first; nothing was imported.',
  'authority-conflict':
    'The memory repository is the workspace’s own repository, so it cannot hold your memory. Nothing was received; use a separate private repository.',
  'memory-operation-in-progress':
    'A merge, rebase, cherry-pick or revert is in progress in the memory repository. Finish or abort it in Git, then receive again; nothing was changed.',
  'memory-no-upstream': 'The memory repository needs a branch with an upstream before memory can be received from it.',
  'memory-offline': 'The memory repository’s remote could not be reached. Nothing was received.',
  'memory-auth-failed': 'The memory repository’s remote refused the credentials Git holds. Nothing was received.',
  'memory-repo-busy':
    'Another Git process is using the memory repository, or it changed while this receive ran. Receive again in a moment; nothing was changed. If no Git program is running, one that stopped left a lock file in the repository’s .git folder: remove it first.',
  'memory-ledger-unavailable':
    'This device’s record of memory syncs could not be written or read. Check the Memory status to see what was done.',
  'memory-engram-unsupported':
    'This Engram version has not been validated by Omnifrons, or its version could not be read, so nothing was received or imported.',
}

/** A rejected receive, as one fixed sentence: Receive's own where the publish one would mislead, else {@link memoryFailureSentence}. */
export function memoryReceiveFailureSentence(error: unknown): string {
  if (isShellError(error)) {
    const own = (MEMORY_RECEIVE_SENTENCES as Record<string, string | undefined>)[error.code]
    if (own !== undefined) return own
  }
  return memoryFailureSentence(error)
}

/** The warning of RSP-001-R10: shown whenever the memory repository has a remote nobody proved private. */
export const MEMORY_VISIBILITY_WARNING =
  'Omnifrons cannot verify that this memory repository’s remote is private. Make sure only you can read it before you publish.'

/** The sentences the picker and the approval add (`no-candidate` is a quiet cancel). */
const SETUP_FAILURE_SENTENCES: Record<string, string> = {
  'no-candidate': 'No file was chosen.',
  'probe-failed': 'That file could not be read.',
  'not-executable': 'That file is not a program this device can run.',
  'too-large': 'That file is too large to be the Engram program.',
  'approval-store-unavailable': 'The approval could not be recorded.',
}

/**
 * A rejected memory call, as one fixed sentence: the memory sentence for its
 * codes, the setup's for the picker and approval codes, the shell's own
 * fixed message for any other shell code, and a generic sentence for
 * anything else (including a malformed answer).
 */
export function memoryFailureSentence(error: unknown): string {
  if (error instanceof MemoryPayloadError) return 'The app could not understand the answer of this version.'
  if (!isShellError(error)) return 'Something unexpected went wrong.'
  const sentence =
    (MEMORY_FAILURE_SENTENCES as Record<string, string | undefined>)[error.code] ?? SETUP_FAILURE_SENTENCES[error.code]
  return sentence ?? error.message
}

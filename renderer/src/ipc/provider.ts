/**
 * The heavy-asset provider's IPC wrappers (issue #269; HAP-001-R27, R30,
 * R37), over the commands in `src-tauri/src/ipc/provider.rs`: the Proton
 * Drive CLI's setup (`providerStatus`, `providerPickAndProbe`,
 * `providerApprove`), the explicit upload retry (`artifactRetryUpload`) and
 * the explicit hydration (`artifactHydrate`).
 *
 * The `proton-drive` binary's path never crosses IPC: the setup answers
 * carry the provider's state, and the picked file's short digest and size.
 * Like `./vault.ts`, the setup wrappers read their answer strictly before
 * it returns, so nothing a newer or broken shell sent is shown as if this
 * version understood it; the two publication wrappers return the shell's
 * `Publication` as `publicationsList` does.
 *
 * Every failure has a fixed sentence ({@link providerFailureSentence}); the
 * sentences are the app's own words, never provider or file text.
 */
import { invoke } from '@tauri-apps/api/core'

import { isShellError, type CandidateId, type Publication } from './harness'

/**
 * The provider's own error codes: the setup's, `artifact_retry_upload` and
 * `artifact_hydrate`'s, and `over-limit` (a publish refused before any byte
 * was copied). Two are not provider-prefixed: `observation-unavailable`
 * (a hydrate that could not remember the verified copy on this device,
 * checked before the download and again after it) and `transfer-in-flight`
 * (a second retry or hydrate of a publication whose transfer is already
 * running). Declared once here; `./harness.ts` folds them into its
 * `ShellErrorCode`.
 */
export const PROVIDER_SHELL_CODES = [
  'provider-not-configured',
  'provider-approval-stale',
  'provider-config-unavailable',
  'provider-unprovisioned',
  'provider-unapproved',
  'provider-unavailable',
  'provider-refused',
  'provider-object-missing',
  'over-limit',
  'observation-unavailable',
  'transfer-in-flight',
] as const
export type ProviderShellCode = (typeof PROVIDER_SHELL_CODES)[number]

/**
 * Where this device's provider stands: `not-configured` until a
 * `proton-drive` binary is picked and approved, `configured` while the
 * approval still covers it, `approval-stale` once the file changed, moved
 * or its approval was revoked (the provider is then refused).
 */
export const PROVIDER_SETUP_STATES = ['not-configured', 'configured', 'approval-stale'] as const
export type ProviderSetupState = (typeof PROVIDER_SETUP_STATES)[number]

/** `provider_status`'s and `provider_approve`'s answer. Never the binary's path. */
export interface ProviderStatus {
  schema: 'omnifrons.provider/1'
  provider: 'proton-drive'
  state: ProviderSetupState
}

/** `provider_pick_and_probe`'s answer: the candidate to approve, and two facts about the file. */
export interface ProviderProbe {
  candidateId: CandidateId
  sha256Short: string
  size: number
}

/** A provider answer that failed its strict read: nothing of it is shown. */
export class ProviderPayloadError extends Error {
  readonly command: string
  readonly field: string

  constructor(command: string, field: string) {
    super(`the shell's ${command} answer is malformed at ${field}`)
    this.name = 'ProviderPayloadError'
    this.command = command
    this.field = field
  }
}

type Json = Record<string, unknown>

function isRecord(value: unknown): value is Json {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function readStatus(command: string, answer: unknown): ProviderStatus {
  if (!isRecord(answer)) throw new ProviderPayloadError(command, 'payload')
  if (answer.schema !== 'omnifrons.provider/1') throw new ProviderPayloadError(command, 'schema')
  if (answer.provider !== 'proton-drive') throw new ProviderPayloadError(command, 'provider')
  const state = answer.state
  if (typeof state !== 'string' || !(PROVIDER_SETUP_STATES as readonly string[]).includes(state)) {
    throw new ProviderPayloadError(command, 'state')
  }
  return { schema: 'omnifrons.provider/1', provider: 'proton-drive', state: state as ProviderSetupState }
}

function readProbe(command: string, answer: unknown): ProviderProbe {
  if (!isRecord(answer)) throw new ProviderPayloadError(command, 'payload')
  const { candidateId, sha256Short, size } = answer
  if (typeof candidateId !== 'number' || !Number.isSafeInteger(candidateId) || candidateId < 0) {
    throw new ProviderPayloadError(command, 'candidateId')
  }
  if (typeof sha256Short !== 'string' || !/^[0-9a-f]{8}$/.test(sha256Short)) {
    throw new ProviderPayloadError(command, 'sha256Short')
  }
  if (typeof size !== 'number' || !Number.isSafeInteger(size) || size < 0) {
    throw new ProviderPayloadError(command, 'size')
  }
  return { candidateId, sha256Short, size }
}

/**
 * Where this device's provider stands now. Invokes `provider_status`.
 *
 * # Errors
 * Rejects with `provider-config-unavailable` when the configuration cannot
 * be read.
 */
export async function providerStatus(): Promise<ProviderStatus> {
  return readStatus('provider_status', await invoke('provider_status'))
}

/**
 * Open the native file picker and probe the `proton-drive` binary the user
 * selected: the answer is the candidate to approve, its short digest and its
 * size -- never its path. Invokes `provider_pick_and_probe`.
 *
 * # Errors
 * Rejects with `no-candidate` (the dialog returned nothing), `probe-failed`,
 * `not-executable` or `too-large`.
 */
export async function providerPickAndProbe(): Promise<ProviderProbe> {
  return readProbe('provider_pick_and_probe', await invoke('provider_pick_and_probe'))
}

/**
 * Approve the probed binary as this device's `proton-drive` provider,
 * through the shell's executable approval (an absolute path, never a `PATH`
 * lookup; a changed file needs approving again). Invokes `provider_approve`
 * with exactly `{ candidateId }`.
 *
 * # Errors
 * Rejects with `no-candidate` (an id this shell never probed),
 * `approval-store-unavailable` or `provider-config-unavailable`.
 */
export async function providerApprove(candidateId: CandidateId): Promise<ProviderStatus> {
  return readStatus('provider_approve', await invoke('provider_approve', { candidateId }))
}

/**
 * Re-run the provider upload for one registered publication that is
 * `pending` or `unavailable` (HAP-001-R30): an explicit action, never
 * automatic. Resolves with the publication as the retry left it. Invokes
 * `artifact_retry_upload` with exactly `{ publicationId }`.
 *
 * # Errors
 * Rejects with `provider-not-configured`, `provider-approval-stale`,
 * `refused` (the record is `synced` or `failed`), `invalid-request`,
 * `run-active`, `transfer-in-flight`, `work-area-invalid`,
 * `destination-invalid` or `catalog-unavailable`.
 */
export async function artifactRetryUpload(publicationId: string): Promise<Publication> {
  return invoke('artifact_retry_upload', { publicationId })
}

/**
 * Bring a `synced` publication's bytes to this device (HAP-001-R27): an
 * explicit action. The bytes become visible only after they verify against
 * the record's digest and size. Resolves with the publication, now `local`.
 * Invokes `artifact_hydrate` with exactly `{ publicationId }`.
 *
 * # Errors
 * Rejects with `provider-not-configured`, `provider-approval-stale`,
 * `refused` (the record is not `synced`), `provider-unprovisioned`,
 * `provider-unapproved` (the program changed since its approval),
 * `provider-unavailable`, `provider-refused`, `provider-object-missing`,
 * `integrity-mismatch` (nothing kept), `destination-invalid`,
 * `observation-unavailable`, `transfer-in-flight`, `invalid-request`,
 * `work-area-invalid` or `catalog-unavailable`.
 */
export async function artifactHydrate(publicationId: string): Promise<Publication> {
  return invoke('artifact_hydrate', { publicationId })
}

/** The one sentence for a provider code: the app's own words, one per code. */
export const PROVIDER_FAILURE_SENTENCES: Record<ProviderShellCode | 'integrity-mismatch', string> = {
  'provider-not-configured': 'No Proton Drive program is set up on this device. Choose the proton-drive program first.',
  'provider-approval-stale':
    'The approved proton-drive program changed or its approval was revoked. Choose and approve it again.',
  'provider-config-unavailable': 'The Proton Drive setting could not be read or saved on this device.',
  'provider-unprovisioned':
    'Proton Drive is not signed in. Run "proton-drive auth login" yourself in a terminal, then try again.',
  'provider-unapproved':
    'The proton-drive program changed since you approved it, so it was not run. Choose and approve it again in the provider settings, then try again.',
  'provider-unavailable': 'Proton Drive could not be reached. Try again later.',
  'provider-refused': 'Proton Drive refused this file. Trying again will not help until that changes.',
  'provider-object-missing': 'Proton Drive no longer holds this file.',
  'over-limit': 'This file is larger than Proton Drive accepts, so nothing was copied.',
  'observation-unavailable': 'This device could not record the download. Try again.',
  'transfer-in-flight': 'This file is already being transferred. Wait for that to finish.',
  'integrity-mismatch': 'The bytes did not match the recorded digest, so nothing was uploaded or kept.',
}

/** The sentences the picker and the approval add (`no-candidate` is a quiet cancel). */
const SETUP_FAILURE_SENTENCES: Record<string, string> = {
  'no-candidate': 'No file was chosen.',
  'probe-failed': 'That file could not be read.',
  'not-executable': 'That file is not a program this device can run.',
  'too-large': 'That file is too large to be the proton-drive program.',
  'approval-store-unavailable': 'The approval could not be recorded.',
}

/**
 * A rejected provider call, as one fixed sentence: the provider's own
 * sentence for its codes and `integrity-mismatch`, the setup's for the
 * picker and approval codes, the shell's own fixed message for any other
 * shell code, and a generic sentence for anything else (including a
 * malformed answer). Never provider output or a path.
 */
export function providerFailureSentence(error: unknown): string {
  if (error instanceof ProviderPayloadError) return 'The app could not understand the answer of this version.'
  if (!isShellError(error)) return 'Something unexpected went wrong.'
  const sentence =
    (PROVIDER_FAILURE_SENTENCES as Record<string, string | undefined>)[error.code] ??
    SETUP_FAILURE_SENTENCES[error.code]
  return sentence ?? error.message
}

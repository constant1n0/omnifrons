/**
 * The Markdown vault's IPC wrappers (T2 of `odd/tasks/vault-diagnostics.md`;
 * ADR-0003), over the three commands in `src-tauri/src/ipc/vault.rs`. The
 * types mirror `src-tauri/src/ipc/dto.rs`'s `VaultDto` field for field.
 *
 * Like `./handoff.ts`, every wrapper reads its answer strictly before it
 * returns: the schema string, every field's type, every closed token set,
 * and the shape of the note paths. An answer that fails a check rejects
 * with {@link VaultPayloadError}, so nothing a newer or broken shell sent
 * is shown as if this version understood it. Fields the shell sends and
 * this version does not know are dropped. A rejected call passes the shell's
 * error through untouched; {@link vaultFailure} reads it for display.
 *
 * The vault's note names are the user's own file names: untrusted text, to
 * be shown only through the plain-text components.
 */
import { invoke } from '@tauri-apps/api/core'

import { isShellError } from './harness'

/** The vault's state: `not-configured` blocks nothing; the rest but `clear` block. */
export const VAULT_STATES = ['not-configured', 'checking', 'clear', 'blocked', 'unavailable'] as const
export type VaultState = (typeof VAULT_STATES)[number]

/** Why one note blocks the vault. */
export const VAULT_BLOCK_REASONS = ['cloud-only', 'unreadable'] as const
export type VaultBlockReason = (typeof VAULT_BLOCK_REASONS)[number]

/** Why the listing may be missing notes. */
export const VAULT_INCOMPLETE_REASONS = ['entry-cap-reached', 'directory-unreadable', 'unrepresentable-name'] as const
export type VaultIncomplete = (typeof VAULT_INCOMPLETE_REASONS)[number]

/** Why the vault cannot be checked. */
export const VAULT_UNAVAILABLE_REASONS = [
  'config-unreadable',
  'not-usable',
  'inside-workspace',
  'inside-work-area',
  'contains-workspace',
  'contains-work-area',
  'work-area-unusable',
  'root-unreadable',
  'ignore-rules-unavailable',
  'check-failed',
  'check-timed-out',
] as const
export type VaultUnavailable = (typeof VAULT_UNAVAILABLE_REASONS)[number]

/** The most blocking notes one answer lists (`VAULT_NOTES_MAX` in `dto.rs`). */
export const VAULT_NOTES_MAX = 200

/**
 * The vault's own error codes: `vault_pick`'s refusals, the gate's
 * `vault-blocked` (which a handoff command also answers, so
 * `./handoff.ts` knows it too), and the ones that say the folder, the
 * configuration or the picker could not be used.
 */
export const VAULT_SHELL_CODES = [
  'vault-blocked',
  'vault-inside-workspace',
  'vault-inside-work-area',
  'vault-contains-workspace',
  'vault-contains-work-area',
  'vault-unusable',
  'no-vault-selected',
  'vault-config-unavailable',
  'vault-picker-unavailable',
] as const
export type VaultShellCode = (typeof VAULT_SHELL_CODES)[number]

/**
 * Who wants the vault state read again. The shell's state can change
 * without a vault call: its gate refuses a command while the renderer still
 * holds `clear` (it re-validates a clear vault on every gated call, so the
 * handoff wrappers request a refresh on each `vault-blocked` answer), and a
 * workspace picked over a clear vault turns it `unavailable` (the workspace
 * pick requests one). A plain listener set: the shell emits no events.
 */
const vaultRefreshListeners = new Set<() => void>()

/** Listen for refresh requests; returns the function that stops listening. */
export function onVaultRefresh(listener: () => void): () => void {
  vaultRefreshListeners.add(listener)
  return () => {
    vaultRefreshListeners.delete(listener)
  }
}

/** Ask every listener to read the vault state again. */
export function requestVaultRefresh(): void {
  for (const listener of [...vaultRefreshListeners]) listener()
}

/** One blocking note: its vault-relative path (untrusted text) and why it blocks. */
export interface VaultNote {
  path: string
  reason: VaultBlockReason
}

/** The vault and its state, as `vault_pick`, `vault_status` and `vault_check` answer. */
export interface Vault {
  schema: 'omnifrons.vault/1'
  /** The vault's canonical path, for display only; `null` when none is configured or its configuration is unreadable. */
  displayPath: string | null
  state: VaultState
  /** The first blocking notes, in path order; empty unless the state is `blocked`. */
  notes: VaultNote[]
  /** How many notes block, which may exceed `notes`. */
  totalNotes: number
  incomplete: VaultIncomplete | null
  unavailable: VaultUnavailable | null
}

/** A vault answer that failed its strict read: nothing of it is shown. */
export class VaultPayloadError extends Error {
  readonly command: string
  readonly field: string

  constructor(command: string, field: string) {
    super(`the shell's ${command} answer is malformed at ${field}`)
    this.name = 'VaultPayloadError'
    this.command = command
    this.field = field
  }
}

/** A rejected vault call, as {@link vaultFailure} reads it for display. */
export type VaultFailure =
  | { kind: 'vault'; code: VaultShellCode }
  /** A shell error whose code is not a vault code: shown with the shell's own message. */
  | { kind: 'shell'; code: string; message: string }
  | { kind: 'malformed'; command: string; field: string }
  | { kind: 'unexpected' }

type Json = Record<string, unknown>

function isRecord(value: unknown): value is Json {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function token<T extends string>(command: string, value: unknown, field: string, allowed: readonly T[]): T {
  if (typeof value === 'string' && (allowed as readonly string[]).includes(value)) return value as T
  throw new VaultPayloadError(command, field)
}

function nullableToken<T extends string>(command: string, value: unknown, field: string, allowed: readonly T[]): T | null {
  return value === null ? null : token(command, value, field, allowed)
}

function count(command: string, value: unknown, field: string): number {
  if (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0) return value
  throw new VaultPayloadError(command, field)
}

/** The longest note path the shell emits, in bytes (`RepoPath::MAX_BYTES`). */
const NOTE_PATH_MAX_BYTES = 4096

/** Control characters (`Cc`), bidirectional controls and the line and paragraph separators. */
function isForbiddenInNotePath(code: number): boolean {
  return (
    code <= 0x1f ||
    (code >= 0x7f && code <= 0x9f) ||
    (code >= 0x202a && code <= 0x202e) ||
    (code >= 0x2066 && code <= 0x2069) ||
    code === 0x2028 ||
    code === 0x2029
  )
}

/**
 * A note path, by the grammar of the shell's `RepoPath` (the type `VaultDto`
 * emits the notes' paths from), so the two agree on what a note may be
 * called: at most {@link NOTE_PATH_MAX_BYTES} bytes; relative, with no drive
 * prefix (`C:x`), no backslash, and no empty, `.` or `..` segment; no control
 * character (Unicode `Cc`), bidirectional control (U+202A-202E,
 * U+2066-2069) or line/paragraph separator (U+2028, U+2029); and no
 * `.git` segment in any ASCII letter case. A stricter rule would drop a
 * diagnostic the shell sent; a looser one would show a name it never emits.
 */
function isRelativePath(path: string): boolean {
  if (path.length === 0 || new TextEncoder().encode(path).length > NOTE_PATH_MAX_BYTES) return false
  if (path.startsWith('/') || path.includes('\\') || /^[A-Za-z]:/.test(path)) return false
  for (const character of path) {
    if (isForbiddenInNotePath(character.codePointAt(0) ?? 0)) return false
  }
  return path
    .split('/')
    .every((segment) => segment !== '' && segment !== '.' && segment !== '..' && segment.replace(/[A-Z]/g, (letter) => letter.toLowerCase()) !== '.git')
}

function readNote(command: string, value: unknown, index: number): VaultNote {
  const field = `notes[${index}]`
  if (!isRecord(value)) throw new VaultPayloadError(command, field)
  if (typeof value.path !== 'string' || !isRelativePath(value.path)) {
    throw new VaultPayloadError(command, `${field}.path`)
  }
  return {
    path: value.path,
    reason: token(command, value.reason, `${field}.reason`, VAULT_BLOCK_REASONS),
  }
}

function readVault(command: string, answer: unknown): Vault {
  if (!isRecord(answer)) throw new VaultPayloadError(command, 'payload')
  if (answer.schema !== 'omnifrons.vault/1') throw new VaultPayloadError(command, 'schema')
  const state = token(command, answer.state, 'state', VAULT_STATES)
  if (answer.displayPath !== null && typeof answer.displayPath !== 'string') {
    throw new VaultPayloadError(command, 'displayPath')
  }
  if (!Array.isArray(answer.notes) || answer.notes.length > VAULT_NOTES_MAX) {
    throw new VaultPayloadError(command, 'notes')
  }
  const notes = answer.notes.map((note: unknown, index: number) => readNote(command, note, index))
  const totalNotes = count(command, answer.totalNotes, 'totalNotes')
  if (totalNotes < notes.length) throw new VaultPayloadError(command, 'totalNotes')
  if (state !== 'blocked' && (notes.length > 0 || totalNotes > 0)) throw new VaultPayloadError(command, 'notes')
  const incomplete = nullableToken(command, answer.incomplete, 'incomplete', VAULT_INCOMPLETE_REASONS)
  if (state !== 'blocked' && incomplete !== null) throw new VaultPayloadError(command, 'incomplete')
  const unavailable = nullableToken(command, answer.unavailable, 'unavailable', VAULT_UNAVAILABLE_REASONS)
  if ((state === 'unavailable') !== (unavailable !== null)) throw new VaultPayloadError(command, 'unavailable')
  return {
    schema: 'omnifrons.vault/1',
    displayPath: answer.displayPath,
    state,
    notes,
    totalNotes,
    incomplete,
    unavailable,
  }
}

async function call(command: string): Promise<Vault> {
  const answer: unknown = await invoke(command)
  return readVault(command, answer)
}

/**
 * The vault and its state, without running a diagnostic. Invokes
 * `vault_status`. Never rejects with a shell error.
 */
export async function vaultStatus(): Promise<Vault> {
  return call('vault_status')
}

/**
 * Open the native folder picker and make the folder chosen the user's
 * vault, then start its check and answer at once with the state it is in
 * (`checking`, as for {@link vaultCheck}). Invokes `vault_pick`.
 *
 * # Errors
 * `no-vault-selected` when the dialog returned nothing,
 * `vault-inside-workspace`, `vault-inside-work-area`,
 * `vault-contains-workspace`, `vault-contains-work-area`, `vault-unusable`,
 * `work-area-invalid`, `vault-config-unavailable`,
 * `vault-picker-unavailable`. The earlier vault stands.
 */
export async function vaultPick(): Promise<Vault> {
  return call('vault_pick')
}

/**
 * Start a check of the vault and answer at once with the state it is in:
 * `checking` when a walk was started, else the state as it is (a walk is
 * still inside its deadline, or none can start). The walk's result is read
 * with {@link vaultStatus}. Invokes `vault_check`. Never rejects with a
 * shell error.
 */
export async function vaultCheck(): Promise<Vault> {
  return call('vault_check')
}

/**
 * A rejected vault call, read for display: a vault code, another shell
 * code with the shell's own message, a malformed answer naming the command
 * and field, or `unexpected` for anything else.
 */
export function vaultFailure(error: unknown): VaultFailure {
  if (error instanceof VaultPayloadError) return { kind: 'malformed', command: error.command, field: error.field }
  if (!isShellError(error)) return { kind: 'unexpected' }
  if ((VAULT_SHELL_CODES as readonly string[]).includes(error.code)) {
    return { kind: 'vault', code: error.code as VaultShellCode }
  }
  return { kind: 'shell', code: error.code, message: error.message }
}

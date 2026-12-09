// The Markdown vault's IPC wrappers (T2 of `odd/tasks/vault-diagnostics.md`):
// each command's call shape, the strict read of its answer, and how a
// rejection reads for display. Mocked at the Tauri IPC boundary with
// `mockIPC`, like `handoff.test.ts`.

import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { afterEach, describe, expect, it } from 'vitest'

import {
  VAULT_SHELL_CODES,
  onVaultRefresh,
  requestVaultRefresh,
  VaultPayloadError,
  vaultCheck,
  vaultFailure,
  vaultPick,
  vaultStatus,
  type Vault,
} from './vault'

afterEach(() => {
  clearMocks()
})

const CLEAR_WIRE = {
  schema: 'omnifrons.vault/1',
  displayPath: '/home/someone/vault',
  state: 'clear',
  notes: [],
  totalNotes: 0,
  incomplete: null,
  unavailable: null,
}

const BLOCKED_WIRE = {
  ...CLEAR_WIRE,
  state: 'blocked',
  notes: [
    { path: 'a/cloud.md', reason: 'cloud-only' },
    { path: 'broken.md', reason: 'unreadable' },
  ],
  totalNotes: 3,
  incomplete: 'entry-cap-reached',
}

function answering(answer: unknown): string[] {
  const commands: string[] = []
  mockIPC((cmd) => {
    commands.push(cmd)
    return answer
  })
  return commands
}

describe('the vault wrappers', () => {
  it('reads a clear vault from vault_status', async () => {
    const commands = answering(CLEAR_WIRE)
    const vault: Vault = await vaultStatus()
    expect(commands).toEqual(['vault_status'])
    expect(vault).toEqual(CLEAR_WIRE)
  })

  it('reads the blocking notes, the notice and the total from vault_check', async () => {
    const commands = answering(BLOCKED_WIRE)
    const vault = await vaultCheck()
    expect(commands).toEqual(['vault_check'])
    expect(vault.state).toBe('blocked')
    expect(vault.notes).toEqual([
      { path: 'a/cloud.md', reason: 'cloud-only' },
      { path: 'broken.md', reason: 'unreadable' },
    ])
    expect(vault.totalNotes).toBe(3)
    expect(vault.incomplete).toBe('entry-cap-reached')
  })

  it('reads vault_pick like the others and sends no argument (an empty object)', async () => {
    let received: unknown = 'unset'
    mockIPC((cmd, args) => {
      received = [cmd, args]
      return { ...CLEAR_WIRE, state: 'checking' }
    })
    const vault = await vaultPick()
    expect(received).toEqual(['vault_pick', {}])
    expect(vault.state).toBe('checking')
  })

  it('reads every unavailable reason and no vault at all', async () => {
    for (const reason of [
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
    ]) {
      answering({ ...CLEAR_WIRE, displayPath: null, state: 'unavailable', unavailable: reason })
      const vault = await vaultStatus()
      expect(vault.unavailable).toBe(reason)
      expect(vault.displayPath).toBeNull()
    }
    answering({ ...CLEAR_WIRE, displayPath: null, state: 'not-configured' })
    expect((await vaultStatus()).state).toBe('not-configured')
  })

  it.each([
    ['a path with spaces and non-ASCII letters', 'Diario/2026 ñandú.md'],
    ['a path whose segment only looks like a drive', 'ab:c/x.md'],
    ['a path that merely contains .git in a name', 'notes/.github/x.md'],
    ['a path of exactly 4096 bytes', `${'a'.repeat(4093)}.md`],
  ])('reads %s, as the shell\'s RepoPath admits it', async (_label, path) => {
    answering({ ...BLOCKED_WIRE, notes: [{ path, reason: 'cloud-only' }], totalNotes: 1 })
    expect((await vaultStatus()).notes).toEqual([{ path, reason: 'cloud-only' }])
  })

  it('drops fields it does not know', async () => {
    answering({ ...CLEAR_WIRE, somethingNew: true })
    expect(await vaultStatus()).toEqual(CLEAR_WIRE)
  })

  it.each([
    ['a payload that is not an object', 'clear', 'payload'],
    ['another schema', { ...CLEAR_WIRE, schema: 'omnifrons.vault/2' }, 'schema'],
    ['an unknown state', { ...CLEAR_WIRE, state: 'fine' }, 'state'],
    ['a display path that is not text', { ...CLEAR_WIRE, displayPath: 3 }, 'displayPath'],
    ['an unknown reason', { ...BLOCKED_WIRE, notes: [{ path: 'a.md', reason: 'odd' }] }, 'notes[0].reason'],
    ['a note without a path', { ...BLOCKED_WIRE, notes: [{ reason: 'cloud-only' }] }, 'notes[0].path'],
    ['an absolute note path', { ...BLOCKED_WIRE, notes: [{ path: '/etc/x.md', reason: 'cloud-only' }] }, 'notes[0].path'],
    ['a note path with a parent segment', { ...BLOCKED_WIRE, notes: [{ path: '../x.md', reason: 'cloud-only' }] }, 'notes[0].path'],
    ['a note path with a control character', { ...BLOCKED_WIRE, notes: [{ path: 'a\u0007b.md', reason: 'cloud-only' }] }, 'notes[0].path'],
    ['a note path with a drive prefix', { ...BLOCKED_WIRE, notes: [{ path: 'C:x.md', reason: 'cloud-only' }] }, 'notes[0].path'],
    ['a note path with a bidirectional control', { ...BLOCKED_WIRE, notes: [{ path: 'a\u202Eb.md', reason: 'cloud-only' }] }, 'notes[0].path'],
    ['a note path with a line separator', { ...BLOCKED_WIRE, notes: [{ path: 'a\u2028b.md', reason: 'cloud-only' }] }, 'notes[0].path'],
    ['a note path with a .git component', { ...BLOCKED_WIRE, notes: [{ path: 'x/.GIT/y.md', reason: 'cloud-only' }] }, 'notes[0].path'],
    ['a note path longer than 4096 bytes', { ...BLOCKED_WIRE, notes: [{ path: `${'a'.repeat(4094)}.md`, reason: 'cloud-only' }] }, 'notes[0].path'],
    ['a total below the listed notes', { ...BLOCKED_WIRE, totalNotes: 1 }, 'totalNotes'],
    ['a negative total', { ...BLOCKED_WIRE, totalNotes: -1 }, 'totalNotes'],
    ['an unknown notice', { ...BLOCKED_WIRE, incomplete: 'odd' }, 'incomplete'],
    ['notes on a clear vault', { ...CLEAR_WIRE, notes: BLOCKED_WIRE.notes, totalNotes: 3 }, 'notes'],
    ['an unavailable vault with no reason', { ...CLEAR_WIRE, state: 'unavailable' }, 'unavailable'],
    ['a reason on a clear vault', { ...CLEAR_WIRE, unavailable: 'not-usable' }, 'unavailable'],
    ['an unknown reason', { ...CLEAR_WIRE, state: 'unavailable', unavailable: 'odd' }, 'unavailable'],
    ['more notes than the shell lists', {
      ...BLOCKED_WIRE,
      notes: Array.from({ length: 201 }, (_, index) => ({ path: `n${index}.md`, reason: 'cloud-only' })),
      totalNotes: 201,
    }, 'notes'],
  ])('rejects %s without showing any of it', async (_label, answer, field) => {
    answering(answer)
    const failure = await vaultStatus().then(
      () => null,
      (error: unknown) => error,
    )
    expect(failure).toBeInstanceOf(VaultPayloadError)
    expect((failure as VaultPayloadError).field).toBe(field)
    expect((failure as VaultPayloadError).command).toBe('vault_status')
  })

  it('passes a rejection through untouched', async () => {
    const refusal = { code: 'vault-inside-workspace', message: 'm' }
    mockIPC(() => Promise.reject(refusal))
    await expect(vaultPick()).rejects.toBe(refusal)
  })
})

describe('vaultFailure', () => {
  it('knows every vault code, and each reads with its own code', () => {
    expect([...VAULT_SHELL_CODES].sort()).toEqual(
      [
        'no-vault-selected',
        'vault-blocked',
        'vault-config-unavailable',
        'vault-contains-work-area',
        'vault-contains-workspace',
        'vault-inside-work-area',
        'vault-inside-workspace',
        'vault-picker-unavailable',
        'vault-unusable',
      ].sort(),
    )
    for (const code of VAULT_SHELL_CODES) {
      expect(vaultFailure({ code, message: 'M' })).toEqual({ kind: 'vault', code })
    }
  })

  it('reads another shell code with the shell message, a malformed answer and anything else', () => {
    expect(vaultFailure({ code: 'work-area-invalid', message: 'M' })).toEqual({
      kind: 'shell',
      code: 'work-area-invalid',
      message: 'M',
    })
    expect(vaultFailure(new VaultPayloadError('vault_pick', 'state'))).toEqual({
      kind: 'malformed',
      command: 'vault_pick',
      field: 'state',
    })
    expect(vaultFailure('boom')).toEqual({ kind: 'unexpected' })
  })
})

describe('VAULT_SHELL_CODES, read against the shell', () => {
  it('lists every vault code dto.rs declares, and no other', async () => {
    const { default: source } = await import('../../../src-tauri/src/ipc/dto.rs?raw')
    const start = source.indexOf('pub enum ShellErrorCode {')
    const body = source.slice(start, source.indexOf('\n}', start))
    // The vault's codes are the variants from `VaultBlocked` to
    // `VaultPickerUnavailable`, inclusive, in that contiguous run: bounded on
    // both ends so a code a later feature appends after them is not read as a
    // vault code (the same bound `handoff.test.ts` puts on the handoff's).
    const vault = body.slice(
      body.indexOf('    VaultBlocked,'),
      body.indexOf('    VaultPickerUnavailable,') + '    VaultPickerUnavailable,'.length,
    )
    const codes = [...vault.matchAll(/^\s{4}([A-Z]\w*),$/gm)].map((match) =>
      (match[1] ?? '').replace(/(?<!^)([A-Z])/g, '-$1').toLowerCase(),
    )

    expect(codes.sort()).toEqual([...VAULT_SHELL_CODES].sort())
  })
})

describe('the vault-blocked notice', () => {
  it('reaches every listener until it is removed', () => {
    const heard: string[] = []
    const offA = onVaultRefresh(() => heard.push('a'))
    const offB = onVaultRefresh(() => heard.push('b'))
    requestVaultRefresh()
    offA()
    requestVaultRefresh()
    offB()
    requestVaultRefresh()
    expect(heard).toEqual(['a', 'b', 'b'])
  })
})

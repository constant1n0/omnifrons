// The Engram Git Sync profile's IPC wrappers (RSP-001 Profile A, delivery
// 1): each command's call shape, the strict read of its answer, the closed
// token sets read against the Rust sources that emit them, and one fixed
// sentence per code. Mocked at the Tauri IPC boundary with `mockIPC`.

import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { afterEach, describe, expect, it } from 'vitest'

import DOMAIN_SOURCE from '../../../crates/omnifrons-domain/src/memory_sync.rs?raw'
import DTO_SOURCE from '../../../src-tauri/src/ipc/dto.rs?raw'
import MEMORY_RS from '../../../src-tauri/src/ipc/memory.rs?raw'
import {
  MEMORY_BINARY_STATES,
  MEMORY_POSTURES,
  MEMORY_REASONS,
  MEMORY_REASON_SENTENCES,
  MEMORY_SHELL_CODES,
  MEMORY_STATES,
  MemoryPayloadError,
  memoryApprove,
  memoryConfigure,
  memoryFailureSentence,
  memoryPickAndProbe,
  memoryPublish,
  memoryPublishInFlight,
  memoryReceive,
  memoryReceiveFailureSentence,
  memoryStatus,
  onMemoryPublishSettled,
} from './memory'

afterEach(() => {
  clearMocks()
})

const STATUS_WIRE = {
  schema: 'omnifrons.memory/1',
  state: 'stale',
  reason: 'pending-import',
  posture: 'manual',
  watermark: null,
  counts: { localChunks: 4, remoteChunks: 6, pendingImport: 2 },
  engram: { version: '3.7.2', supported: true },
  binary: 'approved',
  repository: '/home/me/memory',
  project: 'omnifrons',
  readAt: 1_800_000_000,
  lastPublishedAt: null,
  visibilityUnverified: false,
}

/** Answer every command with `answer`, recording each call. */
function answering(answer: unknown): { cmd: string; args: unknown }[] {
  const calls: { cmd: string; args: unknown }[] = []
  mockIPC((cmd, args) => {
    calls.push({ cmd, args })
    return answer
  })
  return calls
}

/** The wire tokens of the `as_str` impls of `memory_sync.rs`, in source order: state, reason, posture. */
function domainTokens(): string[][] {
  const source = DOMAIN_SOURCE.replace(/\r\n/g, '\n')
  const blocks: string[][] = []
  let from = 0
  for (;;) {
    const start = source.indexOf("pub const fn as_str(self) -> &'static str {", from)
    if (start === -1) break
    const end = source.indexOf('\n    }\n', start)
    blocks.push([...source.slice(start, end).matchAll(/=> "([a-z-]+)",/g)].map((m) => m[1] ?? ''))
    from = end
  }
  return blocks
}

/** The kebab-case tokens of the variants `enumName` closes in `dto.rs`. */
function rustVariants(enumName: string): string[] {
  const source = DTO_SOURCE.replace(/\r\n/g, '\n')
  const start = source.indexOf(`pub enum ${enumName} {`)
  if (start === -1) throw new Error(`${enumName} was not found in dto.rs`)
  const body = source.slice(start, source.indexOf('\n}', start))
  return [...body.matchAll(/^\s{4}([A-Z]\w*),$/gm)].map((match) =>
    (match[1] ?? '').replace(/(?<!^)([A-Z])/g, '-$1').toLowerCase(),
  )
}

describe('the status read', () => {
  it('invokes memory_status with no arguments and returns the parsed answer', async () => {
    const calls = answering(STATUS_WIRE)
    expect(await memoryStatus()).toEqual(STATUS_WIRE)
    expect(calls).toEqual([{ cmd: 'memory_status', args: {} }])
  })

  it('passes reuseRecent only for the run-end read, and nothing otherwise', async () => {
    const calls = answering(STATUS_WIRE)
    await memoryStatus({ reuseRecent: true })
    await memoryStatus({ reuseRecent: false })
    await memoryStatus({})
    expect(calls).toEqual([
      { cmd: 'memory_status', args: { reuseRecent: true } },
      { cmd: 'memory_status', args: {} },
      { cmd: 'memory_status', args: {} },
    ])
  })

  it('reads an unconfigured device: every optional part is null', async () => {
    const wire = {
      ...STATUS_WIRE,
      state: 'uncertain',
      reason: 'not-configured',
      counts: null,
      engram: null,
      binary: 'not-configured',
      repository: null,
      project: null,
    }
    answering(wire)
    expect(await memoryStatus()).toEqual(wire)
  })

  it('reads current only with its watermark, and a watermark only with current', async () => {
    const current = {
      ...STATUS_WIRE,
      state: 'current',
      reason: 'watermark-published',
      watermark: 'abcd1234',
    }
    answering(current)
    expect((await memoryStatus()).watermark).toBe('abcd1234')
    answering({ ...current, watermark: null })
    await expect(memoryStatus()).rejects.toBeInstanceOf(MemoryPayloadError)
    answering({ ...STATUS_WIRE, watermark: 'abcd1234' })
    await expect(memoryStatus()).rejects.toBeInstanceOf(MemoryPayloadError)
    answering({ ...current, watermark: 'ABCD1234' })
    await expect(memoryStatus()).rejects.toBeInstanceOf(MemoryPayloadError)
  })

  it.each([
    ['a non-object', 'nope'],
    ['another schema', { ...STATUS_WIRE, schema: 'omnifrons.memory/2' }],
    ['a state of a newer version', { ...STATUS_WIRE, state: 'synced' }],
    ['a reason this version does not know', { ...STATUS_WIRE, reason: 'because' }],
    ['a posture this version does not know', { ...STATUS_WIRE, posture: 'continuous' }],
    ['a binary state it does not know', { ...STATUS_WIRE, binary: 'missing' }],
    ['a count that is negative', { ...STATUS_WIRE, counts: { ...STATUS_WIRE.counts, pendingImport: -1 } }],
    ['a count that is not an integer', { ...STATUS_WIRE, counts: { ...STATUS_WIRE.counts, localChunks: 1.5 } }],
    ['counts with an extra key', { ...STATUS_WIRE, counts: { ...STATUS_WIRE.counts, extra: 1 } }],
    ['a version that is not x.y.z', { ...STATUS_WIRE, engram: { version: '3.7', supported: true } }],
    ['a supported flag that is not a boolean', { ...STATUS_WIRE, engram: { version: '3.7.2', supported: 'yes' } }],
    ['an empty repository', { ...STATUS_WIRE, repository: '' }],
    ['a missing readAt', { ...STATUS_WIRE, readAt: undefined }],
    ['an extra key', { ...STATUS_WIRE, allSynced: true }],
    ['a last publish time that is negative', { ...STATUS_WIRE, lastPublishedAt: -1 }],
    ['a last publish time that is text', { ...STATUS_WIRE, lastPublishedAt: 'yesterday' }],
    ['a missing last publish time', { ...STATUS_WIRE, lastPublishedAt: undefined }],
    ['a visibility flag that is not a boolean', { ...STATUS_WIRE, visibilityUnverified: 'yes' }],
  ])('refuses %s', async (_name, wire) => {
    answering(wire)
    await expect(memoryStatus()).rejects.toBeInstanceOf(MemoryPayloadError)
  })

  it('passes a shell rejection through untouched', async () => {
    const error = { code: 'memory-config-unavailable', message: 'M' }
    mockIPC(() => Promise.reject(error))
    await expect(memoryStatus()).rejects.toEqual(error)
  })
})

describe('publishing', () => {
  it('invokes memory_publish with no arguments and reads the fresh status', async () => {
    const answer = {
      ...STATUS_WIRE,
      state: 'current',
      reason: 'watermark-published',
      watermark: 'abcd1234',
      counts: { localChunks: 1, remoteChunks: 1, pendingImport: 0 },
      lastPublishedAt: 1_800_000_100,
      visibilityUnverified: true,
    }
    const calls = answering(answer)
    expect(await memoryPublish()).toEqual(answer)
    expect(calls).toEqual([{ cmd: 'memory_publish', args: {} }])
  })

  it('reads the answer as strictly as the status, and passes a rejection through', async () => {
    answering({ ...STATUS_WIRE, visibilityUnverified: null })
    await expect(memoryPublish()).rejects.toBeInstanceOf(MemoryPayloadError)
    const error = { code: 'memory-receive-first', message: 'M' }
    mockIPC(() => Promise.reject(error))
    await expect(memoryPublish()).rejects.toEqual(error)
  })

  it('does not claim what a stopped publish did, and says when the export could not be recorded', () => {
    const stopped = memoryFailureSentence({ code: 'memory-publish-interrupted', message: 'M' })
    expect(stopped).toMatch(/stopped unexpectedly/i)
    expect(stopped).not.toMatch(/nothing was|not committed|not pushed/i)
    const unrecorded = memoryFailureSentence({ code: 'memory-receive-first-unrecorded', message: 'M' })
    expect(unrecorded).toMatch(/receive the memory first/i)
    expect(unrecorded).toMatch(/could not record/i)
    expect(memoryFailureSentence({ code: 'memory-receive-first', message: 'M' })).toMatch(/export is recorded/i)
  })

  it('says, in plain words, to receive the memory first and that an upstream is needed', () => {
    expect(memoryFailureSentence({ code: 'memory-receive-first', message: 'M' })).toMatch(/receive the memory first/i)
    expect(memoryFailureSentence({ code: 'memory-no-upstream', message: 'M' })).toMatch(/upstream/)
    expect(memoryFailureSentence({ code: 'authority-conflict', message: 'M' })).toMatch(/workspace’s own repository/)
  })
})

describe('receiving', () => {
  it('invokes memory_receive with no arguments and reads the fresh status', async () => {
    const answer = {
      ...STATUS_WIRE,
      state: 'uncertain',
      reason: 'export-unproven',
      counts: { localChunks: 2, remoteChunks: 2, pendingImport: 0 },
    }
    const calls = answering(answer)
    expect(await memoryReceive()).toEqual(answer)
    expect(calls).toEqual([{ cmd: 'memory_receive', args: {} }])
  })

  it('reads the answer as strictly as the status, and passes a rejection through', async () => {
    answering({ ...STATUS_WIRE, visibilityUnverified: null })
    await expect(memoryReceive()).rejects.toBeInstanceOf(MemoryPayloadError)
    const error = { code: 'memory-diverged', message: 'M' }
    mockIPC(() => Promise.reject(error))
    await expect(memoryReceive()).rejects.toEqual(error)
  })

  it('counts as in flight like a publish (the shell holds one slot for both) and settles the listeners', async () => {
    let finish: (value: unknown) => void = () => {}
    mockIPC(
      () =>
        new Promise((resolve) => {
          finish = resolve
        }),
    )
    let settled = 0
    const stop = onMemoryPublishSettled(() => {
      settled += 1
    })
    const receiving = memoryReceive()
    expect(memoryPublishInFlight()).toBe(true)
    finish(STATUS_WIRE)
    await receiving
    expect(memoryPublishInFlight()).toBe(false)
    expect(settled).toBe(1)
    stop()
  })

  it('says what a refused receive did in its own words, never that something was published or pushed', () => {
    for (const code of [
      'memory-conflicted',
      'authority-conflict',
      'memory-operation-in-progress',
      'memory-no-upstream',
      'memory-offline',
      'memory-auth-failed',
      'memory-repo-busy',
      'memory-ledger-unavailable',
      'memory-engram-unsupported',
    ]) {
      const sentence = memoryReceiveFailureSentence({ code, message: 'SHELL TEXT' })
      expect(sentence, code).not.toMatch(/publish|pushed|SHELL TEXT/i)
      expect(sentence, code).not.toBe(memoryFailureSentence({ code, message: 'M' }))
    }
    for (const code of ['memory-diverged', 'memory-local-changes', 'memory-import-failed', 'memory-import-incomplete']) {
      expect(memoryReceiveFailureSentence({ code, message: 'M' }), code).toBe(
        memoryFailureSentence({ code, message: 'M' }),
      )
    }
    const stopped = memoryReceiveFailureSentence({ code: 'memory-receive-interrupted', message: 'M' })
    expect(stopped).toMatch(/stopped unexpectedly/i)
    expect(stopped).not.toMatch(/nothing was/i)
    expect(memoryReceiveFailureSentence({ code: 'memory-import-incomplete', message: 'M' })).toMatch(/not complete/i)
    expect(memoryReceiveFailureSentence('boom')).toBe('Something unexpected went wrong.')
  })
})

describe('configure, pick and approve', () => {
  it('configures with exactly { repository, project } and reads the answer', async () => {
    const calls = answering(STATUS_WIRE)
    expect(await memoryConfigure('/home/me/memory', 'omnifrons')).toEqual(STATUS_WIRE)
    expect(calls).toEqual([
      {
        cmd: 'memory_configure',
        args: { repository: '/home/me/memory', project: 'omnifrons' },
      },
    ])
  })

  it('picks and probes: the candidate, its short digest and size, strictly', async () => {
    const probe = { candidateId: 7, sha256Short: 'abcd1234', size: 4096 }
    const calls = answering(probe)
    expect(await memoryPickAndProbe()).toEqual(probe)
    expect(calls[0]?.cmd).toBe('memory_pick_and_probe')
    answering({ ...probe, sha256Short: 'ABCD1234' })
    await expect(memoryPickAndProbe()).rejects.toBeInstanceOf(MemoryPayloadError)
    answering({ ...probe, size: -1 })
    await expect(memoryPickAndProbe()).rejects.toBeInstanceOf(MemoryPayloadError)
  })

  it('approves with exactly { candidateId } and reads the status it answers', async () => {
    const calls = answering(STATUS_WIRE)
    expect(await memoryApprove(7)).toEqual(STATUS_WIRE)
    expect(calls).toEqual([{ cmd: 'memory_approve', args: { candidateId: 7 } }])
    answering({ ...STATUS_WIRE, state: 'bogus' })
    await expect(memoryApprove(7)).rejects.toBeInstanceOf(MemoryPayloadError)
  })
})

describe('the closed token sets, read against the Rust that emits them', () => {
  it('states, reasons and postures are exactly the domain as_str tokens', () => {
    const [states, reasons, postures] = domainTokens()
    expect([...MEMORY_STATES]).toEqual(states)
    expect([...MEMORY_REASONS]).toEqual(reasons)
    expect([...MEMORY_POSTURES]).toEqual(postures)
  })

  it('binary states are exactly the BinaryTag the shell emits', () => {
    const source = readEnumFromMemoryRs('BinaryTag')
    expect([...MEMORY_BINARY_STATES].sort()).toEqual(source.sort())
  })

  it('lists every code dto.rs declares for the memory profile (setup, then publish), and no other', () => {
    const codes = rustVariants('ShellErrorCode')
    const from = codes.indexOf('memory-repository-invalid')
    const to = codes.indexOf('memory-not-engram')
    // `memory-import-pending` is the handoff's: it sits between the two groups.
    const publish = codes.indexOf('memory-import-pending') + 1
    expect(from).toBeGreaterThan(-1)
    expect(publish).toBeGreaterThan(to)
    expect([...codes.slice(from, to + 1), ...codes.slice(publish)].sort()).toEqual([...MEMORY_SHELL_CODES].sort())
  })
})

describe('the sentences', () => {
  it('has its own sentence for every reason and none of them says everything is synced', () => {
    const sentences = new Set<string>()
    for (const reason of MEMORY_REASONS) {
      const sentence = MEMORY_REASON_SENTENCES[reason]
      expect(sentence.length).toBeGreaterThan(20)
      expect(sentence).not.toMatch(/all synced|fully synced|up to date/i)
      sentences.add(sentence)
    }
    expect(sentences.size).toBe(MEMORY_REASONS.length)
  })

  it('has its own fixed sentence for every memory code, never the shell text', () => {
    const sentences = new Set<string>()
    for (const code of MEMORY_SHELL_CODES) {
      const sentence = memoryFailureSentence({ code, message: 'SHELL TEXT' })
      expect(sentence).not.toContain('SHELL TEXT')
      sentences.add(sentence)
    }
    expect(sentences.size).toBe(MEMORY_SHELL_CODES.length)
  })

  it('reads the picker and approval codes, another shell code with its message, and anything else generically', () => {
    expect(memoryFailureSentence({ code: 'no-candidate', message: 'M' })).toBe('No file was chosen.')
    expect(memoryFailureSentence({ code: 'refused', message: 'the shell says' })).toBe('the shell says')
    expect(memoryFailureSentence(new MemoryPayloadError('memory_status', 'state'))).toContain('could not understand')
    expect(memoryFailureSentence('boom')).toBe('Something unexpected went wrong.')
  })
})

/** The kebab-case variants of the `memory.rs` enum `name` (the shell's own wire tokens). */
function readEnumFromMemoryRs(name: string): string[] {
  const source = MEMORY_RS.replace(/\r\n/g, '\n')
  const start = source.indexOf(`pub enum ${name} {`)
  if (start === -1) throw new Error(`${name} was not found in memory.rs`)
  const body = source.slice(start, source.indexOf('\n}', start))
  return [...body.matchAll(/^\s{4}([A-Z]\w*),$/gm)].map((match) =>
    (match[1] ?? '').replace(/(?<!^)([A-Z])/g, '-$1').toLowerCase(),
  )
}

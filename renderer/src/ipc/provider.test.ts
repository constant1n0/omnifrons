// The heavy-asset provider's IPC wrappers (issue #269): each command's call
// shape, the strict read of its answer, the closed code and state sets read
// against the shell, and one fixed sentence for every provider code. Mocked
// at the Tauri IPC boundary with `mockIPC`, like `vault.test.ts`.

import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { afterEach, describe, expect, it } from 'vitest'

import DTO_SOURCE from '../../../src-tauri/src/ipc/dto.rs?raw'
import type { Publication } from './harness'
import {
  PROVIDER_FAILURE_SENTENCES,
  PROVIDER_SETUP_STATES,
  PROVIDER_SHELL_CODES,
  ProviderPayloadError,
  artifactHydrate,
  artifactRetryUpload,
  providerApprove,
  providerFailureSentence,
  providerPickAndProbe,
  providerStatus,
} from './provider'

afterEach(() => {
  clearMocks()
})

const STATUS_WIRE = { schema: 'omnifrons.provider/1', provider: 'proton-drive', state: 'configured' }
const PUBLICATION_ID = 'a'.repeat(64)
const PUBLICATION: Publication = {
  publicationId: PUBLICATION_ID,
  state: 'provider-synced',
  reference: { kind: 'artifact', id: PUBLICATION_ID, locator: `main/${PUBLICATION_ID}` },
  providerState: 'synced',
  providerReason: null,
  catalogId: `main/${PUBLICATION_ID}`,
  names: ['report.pdf'],
  availability: 'local',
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

/** The kebab-case tokens of the variants `enumName` closes in `dto.rs`. */
function rustVariants(enumName: string): string[] {
  const start = DTO_SOURCE.replace(/\r\n/g, '\n').indexOf(`pub enum ${enumName} {`)
  if (start === -1) throw new Error(`${enumName} was not found in dto.rs`)
  const source = DTO_SOURCE.replace(/\r\n/g, '\n')
  const body = source.slice(start, source.indexOf('\n}', start))
  return [...body.matchAll(/^\s{4}([A-Z]\w*),$/gm)].map((match) =>
    (match[1] ?? '').replace(/(?<!^)([A-Z])/g, '-$1').toLowerCase(),
  )
}

describe('the provider setup wrappers', () => {
  it('reads the provider status from provider_status with no arguments', async () => {
    const calls = answering(STATUS_WIRE)
    expect(await providerStatus()).toEqual(STATUS_WIRE)
    expect(calls).toEqual([{ cmd: 'provider_status', args: {} }])
  })

  it('reads the picked file as a candidate, a short digest and a size -- no path-shaped key', async () => {
    const wire = { candidateId: 4, sha256Short: 'abcd1234', size: 4096 }
    const calls = answering(wire)
    const probe = await providerPickAndProbe()
    expect(probe).toEqual(wire)
    expect(calls.map((call) => call.cmd)).toEqual(['provider_pick_and_probe'])
    for (const key of Object.keys(probe)) expect(key.toLowerCase()).not.toContain('path')
  })

  it('approves with exactly { candidateId } and reads the status it answers', async () => {
    const calls = answering(STATUS_WIRE)
    expect(await providerApprove(4)).toEqual(STATUS_WIRE)
    expect(calls).toEqual([{ cmd: 'provider_approve', args: { candidateId: 4 } }])
  })

  it.each([
    ['a payload that is not an object', 'configured'],
    ['another schema', { ...STATUS_WIRE, schema: 'omnifrons.provider/2' }],
    ['another provider', { ...STATUS_WIRE, provider: 'other' }],
    ['a state this version does not know', { ...STATUS_WIRE, state: 'revoked' }],
  ])('rejects %s with a ProviderPayloadError and shows nothing of it', async (_label, wire) => {
    answering(wire)
    await expect(providerStatus()).rejects.toBeInstanceOf(ProviderPayloadError)
  })

  it.each([
    ['a candidate id that is not a number', { candidateId: '4', sha256Short: 'abcd1234', size: 1 }],
    ['a digest that is not eight hex characters', { candidateId: 4, sha256Short: 'ABCD', size: 1 }],
    ['a negative size', { candidateId: 4, sha256Short: 'abcd1234', size: -1 }],
  ])('rejects a picked file with %s', async (_label, wire) => {
    answering(wire)
    await expect(providerPickAndProbe()).rejects.toBeInstanceOf(ProviderPayloadError)
  })
})

describe('the explicit upload retry and hydration', () => {
  it('retries with exactly { publicationId } and returns the publication verbatim', async () => {
    const calls = answering(PUBLICATION)
    expect(await artifactRetryUpload(PUBLICATION_ID)).toEqual(PUBLICATION)
    expect(calls).toEqual([{ cmd: 'artifact_retry_upload', args: { publicationId: PUBLICATION_ID } }])
  })

  it('hydrates with exactly { publicationId } and returns the publication verbatim', async () => {
    const calls = answering(PUBLICATION)
    expect(await artifactHydrate(PUBLICATION_ID)).toEqual(PUBLICATION)
    expect(calls).toEqual([{ cmd: 'artifact_hydrate', args: { publicationId: PUBLICATION_ID } }])
  })

  it('passes a rejection through untouched', async () => {
    const error = { code: 'provider-unprovisioned', message: 'M' }
    mockIPC(() => Promise.reject(error))
    await expect(artifactHydrate(PUBLICATION_ID)).rejects.toEqual(error)
  })
})

describe('the provider codes and states, read against the shell', () => {
  it('lists every code dto.rs declares from ProviderNotConfigured to ObservationUnavailable, and no other', () => {
    const codes = rustVariants('ShellErrorCode')
    const from = codes.indexOf('provider-not-configured')
    const to = codes.indexOf('observation-unavailable')
    expect(from).toBeGreaterThan(-1)
    expect(codes.slice(from, to + 1).sort()).toEqual([...PROVIDER_SHELL_CODES].sort())
  })

  it('lists exactly the setup states ProviderStatusTag declares', () => {
    expect([...PROVIDER_SETUP_STATES].sort()).toEqual(rustVariants('ProviderStatusTag').sort())
  })
})

describe('providerFailureSentence', () => {
  it('has its own fixed sentence for every provider code and for integrity-mismatch', () => {
    const sentences = new Set<string>()
    for (const code of [...PROVIDER_SHELL_CODES, 'integrity-mismatch'] as const) {
      const sentence = providerFailureSentence({ code, message: 'SHELL TEXT' })
      expect(sentence).toBe(PROVIDER_FAILURE_SENTENCES[code])
      expect(sentence).not.toContain('SHELL TEXT')
      sentences.add(sentence)
    }
    expect(sentences.size).toBe(PROVIDER_SHELL_CODES.length + 1)
  })

  it('tells the user to sign in with proton-drive auth login themselves, for an unprovisioned session', () => {
    expect(providerFailureSentence({ code: 'provider-unprovisioned', message: 'M' })).toContain(
      'proton-drive auth login',
    )
  })

  it('reads the picker and approval codes, another shell code with its own message, and anything else generically', () => {
    expect(providerFailureSentence({ code: 'no-candidate', message: 'M' })).toBe('No file was chosen.')
    expect(providerFailureSentence({ code: 'refused', message: 'the shell says' })).toBe('the shell says')
    expect(providerFailureSentence(new ProviderPayloadError('provider_status', 'state'))).toContain('could not understand')
    expect(providerFailureSentence('boom')).toBe('Something unexpected went wrong.')
  })
})

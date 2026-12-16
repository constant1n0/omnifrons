// The publications that call for a word or an action (issue #269): each
// provider failure its own fixed sentence, "Retry upload" for pending and
// unavailable records, "Download" for a synced asset this device has not
// verified, and the shell's answer replacing the row.

import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import type { Publication } from './ipc/harness'
import { PublicationActions } from './PublicationActions'
import { publicationAdvice } from './publicationAdvice'

afterEach(() => {
  clearMocks()
})

const ID = 'a'.repeat(64)

function publication(overrides: Partial<Publication>): Publication {
  return {
    publicationId: ID,
    state: 'registered',
    reference: { kind: 'artifact', id: ID, locator: `main/${ID}` },
    providerState: 'pending',
    providerReason: 'no-remote',
    catalogId: `main/${ID}`,
    names: ['report.pdf'],
    availability: 'local',
    ...overrides,
  }
}

const SYNCED_REMOTE = publication({ providerState: 'synced', providerReason: null, availability: 'remote-only' })
const SYNCED_LOCAL = publication({ providerState: 'synced', providerReason: null, availability: 'local' })

describe('publicationAdvice', () => {
  it('says each provider state in its own fixed sentence', () => {
    const sentences = [
      publicationAdvice(publication({ providerReason: 'unprovisioned-secret' })).sentence,
      publicationAdvice(publication({ providerReason: 'provider-unapproved' })).sentence,
      publicationAdvice(publication({ providerReason: 'no-remote' })).sentence,
      publicationAdvice(publication({ providerReason: 'other' })).sentence,
      publicationAdvice(publication({ providerState: 'unavailable', providerReason: 'provider-unavailable' })).sentence,
      publicationAdvice(publication({ providerState: 'failed', providerReason: 'provider-failed' })).sentence,
      publicationAdvice(publication({ providerState: 'failed', providerReason: 'locator-broken' })).sentence,
      publicationAdvice(SYNCED_REMOTE).sentence,
    ]
    expect(new Set(sentences).size).toBe(8)
    for (const sentence of sentences) expect(sentence).toEqual(expect.any(String))
  })

  it('tells the user to run proton-drive auth login themselves for an absent session', () => {
    expect(publicationAdvice(publication({ providerReason: 'unprovisioned-secret' })).sentence).toContain(
      'proton-drive auth login',
    )
  })

  it('tells the user to approve the changed program again in the provider settings, and offers the retry for after it', () => {
    const advice = publicationAdvice(publication({ providerReason: 'provider-unapproved' }))
    expect(advice.sentence).toContain('approve it again in the provider settings')
    expect(advice.retry).toBe(true)
    expect(advice.download).toBe(false)
  })

  it('offers a retry for pending and unavailable records only, and a download for a synced remote-only one only', () => {
    const offers = (p: Publication) => {
      const { retry, download } = publicationAdvice(p)
      return { retry, download }
    }
    expect(offers(publication({}))).toEqual({ retry: true, download: false })
    expect(offers(publication({ providerState: 'unavailable', providerReason: 'provider-unavailable' }))).toEqual({
      retry: true,
      download: false,
    })
    expect(offers(publication({ providerState: 'failed', providerReason: 'provider-failed' }))).toEqual({
      retry: false,
      download: false,
    })
    expect(offers(SYNCED_REMOTE)).toEqual({ retry: false, download: true })
    expect(offers(SYNCED_LOCAL)).toEqual({ retry: false, download: false })
    expect(offers(publication({ providerState: 'pending', availability: 'remote-only' })).download).toBe(false)
    expect(publicationAdvice(publication({ providerState: null, providerReason: null }))).toEqual({
      sentence: null,
      retry: false,
      download: false,
    })
  })
})

describe('PublicationActions', () => {
  it('renders nothing for a synced local asset', () => {
    render(<PublicationActions publications={[SYNCED_LOCAL]} onUpdated={vi.fn()} />)
    expect(screen.queryByRole('region', { name: 'Publication actions' })).toBeNull()
  })

  it('offers Retry upload for a pending record, calls artifact_retry_upload with exactly its id, and hands the answer on', async () => {
    const answered = publication({ providerState: 'synced', providerReason: null, state: 'provider-synced' })
    const calls: { cmd: string; args: unknown }[] = []
    mockIPC((cmd, args) => {
      calls.push({ cmd, args })
      return answered
    })
    const onUpdated = vi.fn()
    render(<PublicationActions publications={[publication({})]} onUpdated={onUpdated} />)

    expect(screen.queryByRole('button', { name: 'Download' })).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Retry upload' }))

    await waitFor(() => expect(onUpdated).toHaveBeenCalledWith(answered))
    expect(calls).toEqual([{ cmd: 'artifact_retry_upload', args: { publicationId: ID } }])
  })

  it('offers Download for a remote-only asset, calls artifact_hydrate with exactly its id, and hands the answer on', async () => {
    const answered = publication({ providerState: 'synced', providerReason: null, availability: 'local' })
    const calls: { cmd: string; args: unknown }[] = []
    mockIPC((cmd, args) => {
      calls.push({ cmd, args })
      return answered
    })
    const onUpdated = vi.fn()
    render(<PublicationActions publications={[SYNCED_REMOTE]} onUpdated={onUpdated} />)

    expect(screen.queryByRole('button', { name: 'Retry upload' })).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Download' }))

    await waitFor(() => expect(onUpdated).toHaveBeenCalledWith(answered))
    expect(calls).toEqual([{ cmd: 'artifact_hydrate', args: { publicationId: ID } }])
  })

  it.each([
    ['provider-unprovisioned', 'Proton Drive is not signed in. Run "proton-drive auth login" yourself in a terminal, then try again.'],
    [
      'provider-unapproved',
      'The proton-drive program changed since you approved it, so it was not run. Choose and approve it again in the provider settings, then try again.',
    ],
    ['provider-unavailable', 'Proton Drive could not be reached. Try again later.'],
    ['provider-refused', 'Proton Drive refused this file. Trying again will not help until that changes.'],
    ['provider-object-missing', 'Proton Drive no longer holds this file.'],
    ['integrity-mismatch', 'The bytes did not match the recorded digest, so nothing was uploaded or kept.'],
    ['observation-unavailable', 'This device could not record the download. Try again.'],
    ['transfer-in-flight', 'This file is already being transferred. Wait for that to finish.'],
    ['provider-approval-stale', 'The approved proton-drive program changed or its approval was revoked. Choose and approve it again.'],
    ['provider-not-configured', 'No Proton Drive program is set up on this device. Choose the proton-drive program first.'],
  ])('a Download that fails with %s shows its own sentence, and keeps the button', async (code, sentence) => {
    mockIPC(() => Promise.reject({ code, message: 'SHELL TEXT' }))
    const onUpdated = vi.fn()
    render(<PublicationActions publications={[SYNCED_REMOTE]} onUpdated={onUpdated} />)

    fireEvent.click(screen.getByRole('button', { name: 'Download' }))

    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toBe(sentence)
    expect(onUpdated).not.toHaveBeenCalled()
    expect((screen.getByRole('button', { name: 'Download' }) as HTMLButtonElement).disabled).toBe(false)
  })

  it.each(['pending', 'unavailable', 'failed'] as const)(
    'never offers Download for a remote-only record whose provider state is %s',
    (providerState) => {
      const remoteOnly = publication({ providerState, providerReason: 'provider-unavailable', availability: 'remote-only' })
      render(<PublicationActions publications={[remoteOnly]} onUpdated={vi.fn()} />)

      expect(screen.queryByRole('button', { name: 'Download' })).toBeNull()
      expect(publicationAdvice(remoteOnly).download).toBe(false)
    },
  )

  it('names the publication as plain text, never as markup', () => {
    const hostile = publication({ names: ['<b>report</b>.pdf', 'x\u001b[31m.pdf'] })
    render(<PublicationActions publications={[hostile]} onUpdated={vi.fn()} />)

    const entry = screen.getByRole('listitem')
    expect(entry.querySelector('b')).toBeNull()
    expect(within(entry).getByText(/<b>report<\/b>\.pdf/)).toBeTruthy()
    expect(entry.textContent).not.toContain('\u001b')
  })

  it('disables every button while one action runs', async () => {
    let settle: (value: Publication) => void = () => {}
    mockIPC(() => new Promise<Publication>((resolve) => (settle = resolve)))
    const other = publication({ publicationId: 'b'.repeat(64), names: ['other.pdf'] })
    render(<PublicationActions publications={[publication({}), other]} onUpdated={vi.fn()} />)

    fireEvent.click(screen.getAllByRole('button', { name: 'Retry upload' })[0] as HTMLElement)

    await waitFor(() => {
      for (const button of screen.getAllByRole('button', { name: 'Retry upload' })) {
        expect((button as HTMLButtonElement).disabled).toBe(true)
      }
    })
    settle(publication({}))
  })
})

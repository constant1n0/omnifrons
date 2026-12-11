// The Proton Drive provider section (issue #269, S3, S4): the state line,
// the picker, the approval, and the stale approval that must be approved
// again. Mocked at the Tauri IPC boundary.

import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'

import { ProviderSection } from './ProviderSection'

afterEach(() => {
  clearMocks()
})

function status(state: string) {
  return { schema: 'omnifrons.provider/1', provider: 'proton-drive', state }
}

const PROBE = { candidateId: 7, sha256Short: 'abcd1234', size: 4096 }

function stateLine(): string {
  return screen.getByLabelText('Provider state').textContent ?? ''
}

describe('ProviderSection', () => {
  it.each([
    ['not-configured', 'Not set up: heavy assets stay in this device’s asset folder.'],
    ['configured', 'Set up: heavy assets are uploaded to Proton Drive.'],
    [
      'approval-stale',
      'The approved program changed or its approval was revoked. Uploads and downloads are refused until you choose and approve it again.',
    ],
  ])('says the %s state in its own sentence', async (state, sentence) => {
    mockIPC(() => status(state))
    render(<ProviderSection />)
    await waitFor(() => expect(stateLine()).toBe(sentence))
  })

  it('says the state could not be read when the shell cannot answer, and still offers the picker', async () => {
    mockIPC(() => Promise.reject({ code: 'provider-config-unavailable', message: 'M' }))
    render(<ProviderSection />)
    await waitFor(() => expect(stateLine()).toBe('The provider state could not be read.'))
    expect(screen.getByRole('button', { name: 'Choose proton-drive program' })).toBeTruthy()
  })

  it('tells the user to run proton-drive auth login themselves and never asks for credentials', async () => {
    mockIPC(() => status('not-configured'))
    render(<ProviderSection />)
    await screen.findByText(/Omnifrons never handles your Proton credentials/)
    expect(screen.getByText(/proton-drive auth login/)).toBeTruthy()
    expect(document.querySelector('input')).toBeNull()
  })

  it('picks a file, shows only its short digest and size, approves it, and then reads configured', async () => {
    const calls: { cmd: string; args: unknown }[] = []
    mockIPC((cmd, args) => {
      calls.push({ cmd, args })
      if (cmd === 'provider_status') return status('not-configured')
      if (cmd === 'provider_pick_and_probe') return PROBE
      if (cmd === 'provider_approve') return status('configured')
      throw new Error(`unexpected command: ${cmd}`)
    })
    render(<ProviderSection />)
    await waitFor(() => expect(stateLine()).toContain('Not set up'))

    expect(screen.queryByRole('button', { name: 'Approve this program' })).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Choose proton-drive program' }))
    const chosen = await screen.findByLabelText('Chosen program')
    expect(chosen.textContent).toContain('abcd1234')
    expect(chosen.textContent).toContain('4096 bytes')
    expect(chosen.textContent).toContain('approve it again')

    fireEvent.click(screen.getByRole('button', { name: 'Approve this program' }))
    await waitFor(() => expect(stateLine()).toBe('Set up: heavy assets are uploaded to Proton Drive.'))
    expect(screen.queryByLabelText('Chosen program')).toBeNull()
    expect(calls.map((call) => call.cmd)).toEqual(['provider_status', 'provider_pick_and_probe', 'provider_approve'])
    expect(calls[2]?.args).toEqual({ candidateId: 7 })
    expect(screen.getByRole('button', { name: 'Choose another proton-drive program' })).toBeTruthy()
  })

  it('reads a stale approval and offers to choose again', async () => {
    mockIPC(() => status('approval-stale'))
    render(<ProviderSection />)
    await waitFor(() => expect(stateLine()).toContain('changed or its approval was revoked'))
    expect(screen.getByRole('button', { name: 'Choose another proton-drive program' })).toBeTruthy()
  })

  it('treats a closed picker as a quiet note, and a refused file as its own sentence', async () => {
    let answer = () => Promise.reject({ code: 'no-candidate', message: 'M' })
    mockIPC((cmd) => {
      if (cmd === 'provider_status') return status('not-configured')
      return answer()
    })
    render(<ProviderSection />)
    await waitFor(() => expect(stateLine()).toContain('Not set up'))

    fireEvent.click(screen.getByRole('button', { name: 'Choose proton-drive program' }))
    expect((await screen.findByRole('status')).textContent).toBe('No file was chosen.')
    expect(screen.queryByRole('alert')).toBeNull()

    answer = () => Promise.reject({ code: 'not-executable', message: 'M' })
    fireEvent.click(screen.getByRole('button', { name: 'Choose proton-drive program' }))
    expect((await screen.findByRole('alert')).textContent).toBe('That file is not a program this device can run.')
    expect(screen.queryByLabelText('Chosen program')).toBeNull()
  })

  it('clears an earlier pick, and its Approve button, when a later pick is refused or closed', async () => {
    let answer: () => unknown = () => PROBE
    mockIPC((cmd) => {
      if (cmd === 'provider_status') return status('not-configured')
      return answer()
    })
    render(<ProviderSection />)
    await waitFor(() => expect(stateLine()).toContain('Not set up'))

    fireEvent.click(screen.getByRole('button', { name: 'Choose proton-drive program' }))
    await screen.findByRole('button', { name: 'Approve this program' })

    answer = () => Promise.reject({ code: 'not-executable', message: 'M' })
    fireEvent.click(screen.getByRole('button', { name: 'Choose proton-drive program' }))
    expect((await screen.findByRole('alert')).textContent).toBe('That file is not a program this device can run.')
    expect(screen.queryByLabelText('Chosen program')).toBeNull()
    expect(screen.queryByRole('button', { name: 'Approve this program' })).toBeNull()

    answer = () => PROBE
    fireEvent.click(screen.getByRole('button', { name: 'Choose proton-drive program' }))
    await screen.findByRole('button', { name: 'Approve this program' })
    answer = () => Promise.reject({ code: 'no-candidate', message: 'M' })
    fireEvent.click(screen.getByRole('button', { name: 'Choose proton-drive program' }))
    expect((await screen.findByRole('status')).textContent).toBe('No file was chosen.')
    expect(screen.queryByRole('button', { name: 'Approve this program' })).toBeNull()
  })

  it('says an approval of an unknown file in its own sentence, as an alert, and drops the dead pick', async () => {
    mockIPC((cmd) => {
      if (cmd === 'provider_status') return status('not-configured')
      if (cmd === 'provider_pick_and_probe') return PROBE
      return Promise.reject({ code: 'no-candidate', message: 'M' })
    })
    render(<ProviderSection />)
    await waitFor(() => expect(stateLine()).toContain('Not set up'))
    fireEvent.click(screen.getByRole('button', { name: 'Choose proton-drive program' }))
    fireEvent.click(await screen.findByRole('button', { name: 'Approve this program' }))

    expect((await screen.findByRole('alert')).textContent).toBe('The chosen file is no longer known; choose it again.')
    expect(screen.queryByRole('status')).toBeNull()
    expect(screen.queryByRole('button', { name: 'Approve this program' })).toBeNull()
  })

  it('keeps the pick when an approval fails for another reason, so it can be tried again', async () => {
    mockIPC((cmd) => {
      if (cmd === 'provider_status') return status('not-configured')
      if (cmd === 'provider_pick_and_probe') return PROBE
      return Promise.reject({ code: 'approval-store-unavailable', message: 'M' })
    })
    render(<ProviderSection />)
    await waitFor(() => expect(stateLine()).toContain('Not set up'))
    fireEvent.click(screen.getByRole('button', { name: 'Choose proton-drive program' }))
    fireEvent.click(await screen.findByRole('button', { name: 'Approve this program' }))

    expect((await screen.findByRole('alert')).textContent).toBe('The approval could not be recorded.')
    expect(screen.getByRole('button', { name: 'Approve this program' })).toBeTruthy()
  })
})

// The Memory section (RSP-001 Profile A, delivery 1): the state with a plain
// sentence per reason, the posture, the counts, the Engram version, the
// repository and project, and the configure, approve and refresh actions.
// Mocked at the Tauri IPC boundary.

import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { StrictMode } from 'react'
import { afterEach, describe, expect, it } from 'vitest'

import {
  MEMORY_REASONS,
  MEMORY_REASON_SENTENCES,
  MEMORY_STATES,
  type MemoryReason,
  type MemoryState,
} from './ipc/memory'
import { MemorySection } from './MemorySection'

afterEach(() => {
  clearMocks()
})

function status(overrides: Record<string, unknown> = {}) {
  return {
    schema: 'omnifrons.memory/1',
    state: 'uncertain',
    reason: 'not-configured',
    posture: 'manual',
    watermark: null,
    counts: null,
    engram: null,
    binary: 'not-configured',
    repository: null,
    project: null,
    readAt: 1_800_000_000,
    lastPublishedAt: null,
    visibilityUnverified: false,
    ...overrides,
  }
}

const PROBE = { candidateId: 7, sha256Short: 'abcd1234', size: 4096 }

function stateLine(): string {
  return screen.getByLabelText('Memory state').textContent ?? ''
}

describe('MemorySection', () => {
  it('is an app-level section labelled Memory', async () => {
    mockIPC(() => status())
    render(<MemorySection />)
    expect(screen.getByRole('region', { name: 'Memory' })).toBeTruthy()
    await waitFor(() => expect(stateLine()).toContain('uncertain'))
  })

  it.each(MEMORY_REASONS.map((reason) => [reason] as const))(
    'says the %s reason in its own sentence',
    async (reason: MemoryReason) => {
      mockIPC(() =>
        status({
          reason,
          state: reason === 'manifest-conflict' ? 'conflicted' : 'uncertain',
        }),
      )
      render(<MemorySection />)
      await waitFor(() => expect(stateLine()).toContain(MEMORY_REASON_SENTENCES[reason]))
    },
  )

  it.each(MEMORY_STATES.map((state) => [state] as const))(
    'shows the %s state token verbatim, with no verdict colour or glyph',
    async (state: MemoryState) => {
      const wire =
        state === 'current'
          ? status({
              state,
              reason: 'watermark-published',
              watermark: 'abcd1234',
            })
          : status({ state, reason: 'export-unproven' })
      mockIPC(() => wire)
      render(<MemorySection />)
      await waitFor(() => expect(stateLine()).toContain(state))
      const token = screen.getByLabelText('Memory state').querySelector('strong')
      expect(token?.textContent).toBe(state)
      expect(token?.getAttribute('style')).toBeNull()
      expect(token?.getAttribute('class')).toBeNull()
    },
  )

  it('shows uncertain without softening it, and never an aggregate synced indicator', async () => {
    mockIPC(() =>
      status({
        reason: 'export-unproven',
        binary: 'approved',
        repository: '/m',
        project: 'p',
      }),
    )
    render(<MemorySection />)
    await waitFor(() => expect(stateLine()).toContain('uncertain'))
    expect(document.body.textContent).not.toMatch(/all synced|fully synced|in sync|up to date/i)
    expect(screen.queryByRole('img')).toBeNull()
  })

  it('shows the posture, the counts, the version, the repository and the project', async () => {
    mockIPC(() =>
      status({
        state: 'stale',
        reason: 'pending-import',
        counts: { localChunks: 4, remoteChunks: 6, pendingImport: 2 },
        engram: { version: '3.7.2', supported: true },
        binary: 'approved',
        repository: '/home/me/memory',
        project: 'omnifrons',
      }),
    )
    render(<MemorySection />)
    await waitFor(() => expect(stateLine()).toContain('stale'))
    expect(screen.getByLabelText('Memory posture').textContent).toContain('manual')
    const details = screen.getByLabelText('Memory details').textContent ?? ''
    expect(details).toContain('Local chunks: 4')
    expect(details).toContain('Remote chunks: 6')
    expect(details).toContain('Pending import: 2')
    expect(details).toContain('Engram 3.7.2')
    expect(details).toContain('/home/me/memory')
    expect(details).toContain('omnifrons')
  })

  it('says a detected but unsupported Engram version is not validated', async () => {
    mockIPC(() =>
      status({
        reason: 'engram-version-unsupported',
        engram: { version: '3.8.0', supported: false },
        binary: 'approved',
        repository: '/m',
        project: 'p',
      }),
    )
    render(<MemorySection />)
    await waitFor(() => expect(screen.getByLabelText('Memory details').textContent).toContain('Engram 3.8.0'))
    expect(screen.getByLabelText('Memory details').textContent).toContain('not validated')
  })

  it('says the state could not be read when the shell cannot answer, and still offers the settings', async () => {
    mockIPC(() => Promise.reject({ code: 'memory-config-unavailable', message: 'M' }))
    render(<MemorySection />)
    await waitFor(() => expect(stateLine()).toBe('The memory state could not be read.'))
    expect(screen.getByRole('button', { name: 'Save memory settings' })).toBeTruthy()
  })

  it('keeps its actions disabled while the first status read is in flight', async () => {
    let answer: (value: unknown) => void = () => {}
    mockIPC(() => new Promise((resolve) => (answer = resolve)))
    render(<MemorySection />)
    for (const name of ['Save memory settings', 'Choose Engram program', 'Refresh']) {
      expect((screen.getByRole('button', { name }) as HTMLButtonElement).disabled).toBe(true)
    }
    answer(status())
    await waitFor(() => expect(stateLine()).toContain('uncertain'))
    expect((screen.getByRole('button', { name: 'Refresh' }) as HTMLButtonElement).disabled).toBe(false)
  })

  it('shows only the latest request, whatever order the answers arrive in', async () => {
    const answers: ((value: unknown) => void)[] = []
    mockIPC(() => new Promise((resolve) => answers.push(resolve)))
    // Strict mode runs the mount read twice: two reads overlap.
    render(
      <StrictMode>
        <MemorySection />
      </StrictMode>,
    )
    expect(answers.length).toBe(2)
    answers[1](status({ state: 'stale', reason: 'pending-import' }))
    await waitFor(() => expect(stateLine()).toContain('stale'))
    answers[0](status())
    await new Promise((resolve) => setTimeout(resolve, 20))
    expect(stateLine()).toContain('stale')
    expect((screen.getByRole('button', { name: 'Refresh' }) as HTMLButtonElement).disabled).toBe(false)
  })

  it('does not show a read failure when the older mount read is rejected after the newer answer', async () => {
    const reads: { resolve: (value: unknown) => void; reject: (error: unknown) => void }[] = []
    mockIPC(() => new Promise((resolve, reject) => reads.push({ resolve, reject })))
    render(
      <StrictMode>
        <MemorySection />
      </StrictMode>,
    )
    expect(reads.length).toBe(2)
    reads[1].resolve(status({ state: 'stale', reason: 'pending-import' }))
    await waitFor(() => expect(stateLine()).toContain('stale'))
    reads[0].reject({ code: 'memory-config-unavailable', message: 'M' })
    await new Promise((resolve) => setTimeout(resolve, 30))
    expect(stateLine()).toContain('stale')
    expect(document.body.textContent).not.toContain('could not be read')
  })

  it('keeps its actions disabled while a refresh is in flight and shows that answer', async () => {
    const refreshes: ((value: unknown) => void)[] = []
    let first = true
    mockIPC(() => {
      if (first) {
        first = false
        return status()
      }
      return new Promise((resolve) => refreshes.push(resolve))
    })
    render(<MemorySection />)
    const refresh = screen.getByRole('button', { name: 'Refresh' }) as HTMLButtonElement
    await waitFor(() => expect(refresh.disabled).toBe(false))
    fireEvent.click(refresh)
    for (const name of ['Refresh', 'Save memory settings']) {
      expect((screen.getByRole('button', { name }) as HTMLButtonElement).disabled).toBe(true)
    }
    refreshes[0](status({ state: 'stale', reason: 'pending-import' }))
    await waitFor(() => expect(stateLine()).toContain('stale'))
    expect(refresh.disabled).toBe(false)
  })

  it('refreshes by reading the status again', async () => {
    let reads = 0
    mockIPC((cmd) => {
      if (cmd !== 'memory_status') throw new Error(`unexpected command: ${cmd}`)
      reads += 1
      return reads === 1 ? status() : status({ state: 'stale', reason: 'pending-import' })
    })
    render(<MemorySection />)
    await waitFor(() => expect(stateLine()).toContain('uncertain'))
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }))
    await waitFor(() => expect(stateLine()).toContain('stale'))
    expect(reads).toBe(2)
  })

  it('saves the repository and project exactly as typed and shows the answer', async () => {
    const calls: { cmd: string; args: unknown }[] = []
    mockIPC((cmd, args) => {
      calls.push({ cmd, args })
      if (cmd === 'memory_status') return status()
      if (cmd === 'memory_configure')
        return status({
          reason: 'binary-unapproved',
          repository: '/home/me/memory',
          project: 'omnifrons',
        })
      throw new Error(`unexpected command: ${cmd}`)
    })
    render(<MemorySection />)
    await waitFor(() => expect(stateLine()).toContain('uncertain'))
    fireEvent.change(screen.getByLabelText('Memory repository (absolute path)'), {
      target: { value: '/home/me/memory' },
    })
    fireEvent.change(screen.getByLabelText('Engram project'), {
      target: { value: 'omnifrons' },
    })
    fireEvent.click(screen.getByRole('button', { name: 'Save memory settings' }))
    await waitFor(() => expect(stateLine()).toContain(MEMORY_REASON_SENTENCES['binary-unapproved']))
    expect(calls[1]).toEqual({
      cmd: 'memory_configure',
      args: { repository: '/home/me/memory', project: 'omnifrons' },
    })
  })

  it('says a refused configuration in its own sentence', async () => {
    mockIPC((cmd) => {
      if (cmd === 'memory_status') return status()
      return Promise.reject({
        code: 'memory-repository-invalid',
        message: 'SHELL TEXT',
      })
    })
    render(<MemorySection />)
    await waitFor(() => expect(stateLine()).toContain('uncertain'))
    fireEvent.change(screen.getByLabelText('Memory repository (absolute path)'), { target: { value: 'relative' } })
    fireEvent.change(screen.getByLabelText('Engram project'), {
      target: { value: 'p' },
    })
    fireEvent.click(screen.getByRole('button', { name: 'Save memory settings' }))
    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toBe('The memory repository must be an absolute path to a folder that exists.')
  })

  it('picks a file, shows only its short digest and size, approves and pins it, and then reads the state', async () => {
    const calls: { cmd: string; args: unknown }[] = []
    mockIPC((cmd, args) => {
      calls.push({ cmd, args })
      if (cmd === 'memory_status')
        return status({
          reason: 'binary-unapproved',
          repository: '/m',
          project: 'p',
        })
      if (cmd === 'memory_pick_and_probe') return PROBE
      if (cmd === 'memory_approve')
        return status({
          state: 'stale',
          reason: 'pending-import',
          binary: 'approved',
          repository: '/m',
          project: 'p',
        })
      throw new Error(`unexpected command: ${cmd}`)
    })
    render(<MemorySection />)
    await waitFor(() => expect(stateLine()).toContain('uncertain'))
    expect(screen.queryByRole('button', { name: 'Approve and pin this program' })).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Choose Engram program' }))
    const chosen = await screen.findByLabelText('Chosen program')
    expect(chosen.textContent).toContain('abcd1234')
    expect(chosen.textContent).toContain('4096 bytes')
    expect(chosen.textContent).toContain('approve it again')
    fireEvent.click(screen.getByRole('button', { name: 'Approve and pin this program' }))
    await waitFor(() => expect(stateLine()).toContain('stale'))
    expect(screen.queryByLabelText('Chosen program')).toBeNull()
    expect(calls.map((call) => call.cmd)).toEqual(['memory_status', 'memory_pick_and_probe', 'memory_approve'])
    expect(calls[2]?.args).toEqual({ candidateId: 7 })
    expect(screen.getByRole('button', { name: 'Choose another Engram program' })).toBeTruthy()
  })

  it('offers to choose again when the approval is stale', async () => {
    mockIPC(() =>
      status({
        reason: 'binary-unapproved',
        binary: 'approval-stale',
        repository: '/m',
        project: 'p',
      }),
    )
    render(<MemorySection />)
    await waitFor(() => expect(screen.getByLabelText('Memory details').textContent).toContain('changed'))
    expect(screen.getByRole('button', { name: 'Choose another Engram program' })).toBeTruthy()
  })

  it('treats a closed picker as a quiet note, and a refused file as its own sentence', async () => {
    let answer = () => Promise.reject({ code: 'no-candidate', message: 'M' })
    mockIPC((cmd) => {
      if (cmd === 'memory_status') return status()
      if (cmd === 'memory_pick_and_probe') return PROBE
      return answer()
    })
    render(<MemorySection />)
    await waitFor(() => expect(stateLine()).toContain('uncertain'))
    // The picker answers; the approval is refused as not Engram.
    answer = () => Promise.reject({ code: 'memory-not-engram', message: 'M' })
    fireEvent.click(screen.getByRole('button', { name: 'Choose Engram program' }))
    await screen.findByLabelText('Chosen program')
    fireEvent.click(screen.getByRole('button', { name: 'Approve and pin this program' }))
    expect((await screen.findByRole('alert')).textContent).toBe(
      'That file did not answer as Engram does, so it was not approved.',
    )
  })

  it('treats a dismissed picker as a quiet note', async () => {
    mockIPC((cmd) => {
      if (cmd === 'memory_status') return status()
      return Promise.reject({ code: 'no-candidate', message: 'M' })
    })
    render(<MemorySection />)
    await waitFor(() => expect(stateLine()).toContain('uncertain'))
    fireEvent.click(screen.getByRole('button', { name: 'Choose Engram program' }))
    expect((await screen.findByRole('status')).textContent).toBe('No file was chosen.')
    expect(screen.queryByRole('alert')).toBeNull()
  })

  describe('publishing', () => {
    const READY = {
      state: 'publication-pending',
      reason: 'export-not-published',
      binary: 'approved',
      repository: '/home/me/memory',
      project: 'omnifrons',
    }

    function publishButton() {
      return screen.getByRole('button', { name: /^Publish/ }) as HTMLButtonElement
    }

    it('keeps the button off until a repository is configured and the binary approved', async () => {
      mockIPC(() => status())
      render(<MemorySection />)
      await waitFor(() => expect(stateLine()).toContain('uncertain'))
      expect(publishButton().disabled).toBe(true)
      clearMocks()
      mockIPC(() => status({ ...READY, binary: 'approval-stale' }))
      render(<MemorySection />)
      await waitFor(() => expect(screen.getAllByLabelText('Memory state').length).toBe(2))
      expect((screen.getAllByRole('button', { name: /^Publish/ })[1] as HTMLButtonElement).disabled).toBe(true)
    })

    it('publishes on the click only, busy meanwhile, then shows the fresh status and the last publish time', async () => {
      const calls: string[] = []
      let finish: (value: unknown) => void = () => {}
      mockIPC((cmd) => {
        calls.push(cmd)
        if (cmd === 'memory_publish') {
          return new Promise((resolve) => {
            finish = resolve
          })
        }
        return status(READY)
      })
      render(<MemorySection />)
      await waitFor(() => expect(publishButton().disabled).toBe(false))
      expect(calls).toEqual(['memory_status'])
      fireEvent.click(publishButton())
      await waitFor(() => expect(publishButton().textContent).toBe('Publishing memory…'))
      expect(publishButton().disabled).toBe(true)
      finish(
        status({
          ...READY,
          state: 'current',
          reason: 'watermark-published',
          watermark: 'abcd1234',
          lastPublishedAt: 1_800_000_100,
        }),
      )
      await waitFor(() => expect(stateLine()).toContain('current'))
      expect(screen.getByRole('status').textContent).toBe('Memory published.')
      expect(screen.getByLabelText('Memory details').textContent).toContain('Last published: 2027-01-15 08:01 UTC.')
      expect(publishButton().disabled).toBe(false)
    })

    it('warns when the memory repository’s visibility cannot be verified, and only then', async () => {
      mockIPC(() => status({ ...READY, visibilityUnverified: true }))
      render(<MemorySection />)
      const warning = await screen.findByLabelText('Memory visibility warning')
      expect(warning.textContent).toContain('cannot verify')
      clearMocks()
      mockIPC(() => status({ ...READY }))
      render(<MemorySection />)
      await waitFor(() => expect(screen.getAllByLabelText('Memory state').length).toBe(2))
      expect(screen.getAllByLabelText('Memory visibility warning').length).toBe(1)
    })

    it('receives on the click only, busy meanwhile, then shows the fresh status', async () => {
      const calls: string[] = []
      let finish: (value: unknown) => void = () => {}
      mockIPC((cmd) => {
        calls.push(cmd)
        if (cmd === 'memory_receive') {
          return new Promise((resolve) => {
            finish = resolve
          })
        }
        return status(READY)
      })
      render(<MemorySection />)
      const receive = () => screen.getByRole('button', { name: /^Receiv/ }) as HTMLButtonElement
      await waitFor(() => expect(receive().disabled).toBe(false))
      expect(calls).toEqual(['memory_status'])
      fireEvent.click(receive())
      await waitFor(() => expect(receive().textContent).toBe('Receiving memory…'))
      expect(receive().disabled).toBe(true)
      expect(publishButton().disabled).toBe(true)
      finish(status({ ...READY, counts: { localChunks: 3, remoteChunks: 3, pendingImport: 0 } }))
      await waitFor(() => expect(screen.getByRole('status').textContent).toBe('Memory received.'))
      expect(calls).toEqual(['memory_status', 'memory_receive'])
      expect(receive().textContent).toBe('Receive memory')
      expect(receive().disabled).toBe(false)
    })

    it('keeps Receive off until a repository is configured and the binary approved', async () => {
      mockIPC(() => status())
      render(<MemorySection />)
      await waitFor(() => expect(stateLine()).toContain('uncertain'))
      expect((screen.getByRole('button', { name: /^Receiv/ }) as HTMLButtonElement).disabled).toBe(true)
    })

    it.each([
      ['memory-diverged', /each have changes the other lacks/],
      ['memory-import-incomplete', /not complete/],
      ['memory-engram-unsupported', /nothing was received/i],
    ])('says a refused receive (%s) in plain words and reads the state again', async (code, sentence) => {
      let reads = 0
      mockIPC((cmd) => {
        if (cmd === 'memory_receive') return Promise.reject({ code, message: 'SHELL TEXT' })
        reads += 1
        return status(READY)
      })
      render(<MemorySection />)
      const receive = () => screen.getByRole('button', { name: /^Receiv/ }) as HTMLButtonElement
      await waitFor(() => expect(receive().disabled).toBe(false))
      fireEvent.click(receive())
      const alert = await screen.findByRole('alert')
      expect(alert.textContent).toMatch(sentence)
      expect(alert.textContent).not.toContain('SHELL TEXT')
      await waitFor(() => expect(reads).toBe(2))
      await waitFor(() => expect(receive().disabled).toBe(false))
    })

    it.each([
      ['memory-receive-first', /receive the memory first/i],
      ['memory-no-upstream', /upstream/],
      ['memory-conflicted', /merge conflict/],
      ['authority-conflict', /workspace’s own repository/],
      ['memory-offline', /could not be reached/],
      ['memory-engram-unsupported', /not been validated/],
    ])('says %s in plain words and reads the state again', async (code, sentence) => {
      let reads = 0
      mockIPC((cmd) => {
        if (cmd === 'memory_publish') return Promise.reject({ code, message: 'SHELL TEXT' })
        reads += 1
        return status(READY)
      })
      render(<MemorySection />)
      await waitFor(() => expect(publishButton().disabled).toBe(false))
      fireEvent.click(publishButton())
      const alert = await screen.findByRole('alert')
      expect(alert.textContent).toMatch(sentence)
      expect(alert.textContent).not.toContain('SHELL TEXT')
      await waitFor(() => expect(reads).toBe(2))
      await waitFor(() => expect(publishButton().disabled).toBe(false))
    })
  })
})

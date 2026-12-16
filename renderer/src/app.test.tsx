import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import App, { DEFAULT_UNTRUSTED_CONTENT } from './App'
import type { AdapterDescriptor } from './ipc/harness'
import { requestVaultRefresh, type Vault } from './ipc/vault'

/**
 * The three built-in adapter descriptors `adapters_list` returns as of
 * spike slice 4 -- the two slice 3 line agents and the pseudo-terminal
 * fallback (`docs/spike-log.md` § Slice 4, IPC shapes) -- so `App`'s mount
 * exercises the real list shape, `pty-typed` channel included, rather than
 * an empty list. Metadata only, exactly as the wire carries it: no argv,
 * no env.
 */
const BUILT_IN_ADAPTERS: AdapterDescriptor[] = [
  {
    id: 'stream-json-cli',
    displayName: 'Stream-JSON CLI',
    transportClass: 'structured-streaming-cli',
    promptChannel: 'stdin-then-close',
    scopeMode: 'advisory',
    notes: 'generic stream-json CLI harness',
  },
  {
    id: 'claude-code',
    displayName: 'Claude Code',
    transportClass: 'structured-streaming-cli',
    promptChannel: 'stdin-then-close',
    scopeMode: 'advisory',
    notes: 'credentials are harness-owned; not exercised in CI',
  },
  {
    id: 'pty-cli',
    displayName: 'PTY CLI',
    transportClass: 'pty',
    promptChannel: 'pty-typed',
    scopeMode: 'advisory',
    notes: 'degraded fallback with no structured events',
  },
]

/** A vault answer, with the fields a test does not care about filled in. */
function vaultAnswer(overrides: Partial<Vault>): Vault {
  return {
    schema: 'omnifrons.vault/1',
    displayPath: '/home/someone/vault',
    state: 'clear',
    notes: [],
    totalNotes: 0,
    incomplete: null,
    unavailable: null,
    ...overrides,
  }
}

/** No vault is configured: nothing is blocked, and no banner shows. */
const NO_VAULT = vaultAnswer({ displayPath: null, state: 'not-configured' })

// `App` itself reads the vault with `vault_status` on mount (T2 of
// `odd/tasks/vault-diagnostics.md`), and every mock below answers it.
//
// `ApprovalSurface` and `AgentPanel` (both mounted by `App`) each call
// `approvals_list` on mount, and `AgentPanel` also calls `workspace_current`,
// `adapters_list`, `outbox_status`, `publications_list`, -- since slice
// 5c -- `guidance_status` and `guidance_snapshots` for both managed kinds,
// -- since slice 5d -- `wrongroot_status` and `misplaced_list`, and -- since
// slice 5e -- `recovery_list`
// -- mock all of them here, for every test, so this module's IPC surface is
// deterministic rather than leaving `invoke` unmocked, which throws a bare
// `TypeError` (no `__TAURI_INTERNALS__` in this jsdom environment) instead
// of a proper `ShellError` rejection (R3-003). Any other command is a real
// error in this file's tests, so it rejects with a fixed, catalogue
// `ShellError` rather than throwing.
beforeEach(() => {
  mockIPC((cmd) => {
    if (cmd === 'approvals_list') return []
    if (cmd === 'vault_status') return NO_VAULT
    if (cmd === 'workspace_current') return null
    if (cmd === 'adapters_list') return BUILT_IN_ADAPTERS
    // No workspace is active in this mock, so the four project-scoped
    // fetches answer the way the shell does (`docs/spike-log.md` § Slice 5,
    // § Slice 5b and § Slice 5c, IPC shapes): the same `workspace-unavailable`
    // rejection an adapter launch gets, which `AgentPanel` meets with no
    // status line, no publications table, no guidance status line, and no
    // alert.
    if (
      cmd === 'outbox_status' ||
      cmd === 'publications_list' ||
      cmd === 'guidance_status' ||
      cmd === 'guidance_snapshots' ||
      // `recovery_list` is the fifth project-scoped mount-time fetch
      // (slice 5e): the work area's publication journal is read against the
      // active workspace, so with none the shell answers the same way.
      cmd === 'recovery_list'
    ) {
      return Promise.reject({
        code: 'workspace-unavailable',
        message: 'no workspace has been picked yet',
      })
    }
    // The two slice-5d fetches answer with no workspace active, unlike the
    // four above (`docs/spike-log.md` § Slice 5d, IPC shapes): the
    // output-discipline report is derived from the adapter catalog and the
    // findings live in shell state, so neither needs a project. The report
    // is the advisory one every built-in adapter's scope mode produces, and
    // its two disclosures are never collapsed to none.
    if (cmd === 'wrongroot_status') {
      return {
        outputDiscipline: 'advisory',
        scopeMode: 'advisory',
        disclosures: [
          'a write inside the project but outside the outbox is detected after the run, never prevented',
          'a write outside the project is possible and is detected after the run, not prevented',
        ],
        scanned: false,
        findings: 0,
      }
    }
    if (cmd === 'misplaced_list') return []
    return Promise.reject({ code: 'invalid-request', message: 'unexpected command in test' })
  })
})

afterEach(() => {
  clearMocks()
})

describe('App', () => {
  it('renders no alert on mount, with the wrong-root section showing the advisory report the shell answers with no workspace', async () => {
    render(<App />)

    // Flush every pending microtask in the mount-time approvalsList() ->
    // .then/.catch chain (each async-function hop schedules its own
    // microtask) before asserting nothing rendered an alert.
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

    expect(screen.queryByRole('alert')).toBeNull()
    // Unlike the four project-scoped fetches, `wrongroot_status` and
    // `misplaced_list` answer with no workspace active (slice 5d): the
    // report is the adapter catalog's, and the findings are shell state.
    expect(screen.getByRole('status', { name: 'Output discipline' }).textContent).toBe(
      'output discipline: advisory (scope advisory) — a write outside the project root is not prevented; not scanned yet',
    )
    expect(
      screen.getByRole('list', { name: 'Output discipline disclosures' }).querySelectorAll('li'),
    ).toHaveLength(2)
    // Slice 5e's two regions stand at mount too. The Catalog says it has
    // not been previewed rather than nothing at all -- previewing is a user
    // act, so no `catalog_repair_preview` is sent here -- and `recovery_list`
    // rejects `workspace-unavailable` with no project, which the panel meets
    // with the fault line and never an alert.
    expect(screen.getByRole('status', { name: 'Catalog plan' }).textContent).toBe(
      'catalog: not previewed — nothing here has read it yet; previewing reads the whole catalog and writes nothing',
    )
    // The recovery listing did answer -- with the rejection -- so the count
    // line is not rendered at all: `recovery entries: 0` is a claim about
    // this device that a read which was never made must not make.
    expect(screen.queryByRole('status', { name: 'Recovery count' })).toBeNull()
    // And it says *why* it was not made. `workspace-unavailable` at mount
    // is idle, not a failure: this test used to assert the panel claimed
    // the entries "could not be read" before a workspace had ever been
    // picked, which left a genuine read failure saying exactly what idle
    // says (R1-007).
    expect(screen.queryByRole('status', { name: 'Recovery entries unavailable' })).toBeNull()
    expect(screen.getByRole('status', { name: 'Recovery entries not read' }).textContent).toBe(
      'no workspace is active, so the recovery entries were not read; this is not a report that there are none',
    )
  })

  it('renders untrusted content as plain text by default', () => {
    const untrustedContent = 'Reported note: <b>bold</b> should stay literal.'

    const { container } = render(<App untrustedContent={untrustedContent} />)

    expect(container.textContent).toContain(untrustedContent)
    expect(container.querySelector('b')).toBeNull()
  })

  it('shows the default placeholder when no content was received', () => {
    const { container } = render(<App />)

    expect(container.textContent).toContain(DEFAULT_UNTRUSTED_CONTENT)
  })

  it('never interprets untrusted content as markup', () => {
    const payloads = [
      '<script>alert(1)</script>',
      '"><img src=x onerror=alert(1)>',
      '<a href="javascript:alert(1)">x</a>',
    ]

    for (const payload of payloads) {
      const { container, unmount } = render(<App untrustedContent={payload} />)

      expect(container.querySelector('script')).toBeNull()
      expect(container.querySelector('img')).toBeNull()
      expect(container.querySelector('a')).toBeNull()
      expect(container.textContent).toContain(payload)

      unmount()
    }
  })

  it('renders an explicit empty string as empty content, not the default placeholder', () => {
    const { container } = render(<App untrustedContent="" />)

    expect(container.textContent).not.toContain(DEFAULT_UNTRUSTED_CONTENT)
    expect(container.querySelector('p')?.textContent).toBe('')
  })

  it('keeps the approval surface standing when another panel throws during render: the three panels are bare siblings, and React unmounts the whole tree on an uncaught render throw', async () => {
    // The coupling this proves is gone: a value the agent panel could not
    // format used to throw mid-render, and with no boundary above these
    // siblings that throw took the page with it -- the approval surface,
    // the product's consent gate, disappearing because a table cell
    // somewhere else received a token it did not recognize.
    //
    // `adapters_list` answering a non-array is the cheapest way to make one
    // panel throw from outside it; React logs the caught error itself,
    // which is the boundary working.
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    clearMocks()
    mockIPC((cmd) => {
      if (cmd === 'approvals_list') return []
      if (cmd === 'vault_status') return NO_VAULT
      if (cmd === 'workspace_current') return null
      if (cmd === 'adapters_list') return 'not a list at all'
      if (cmd === 'misplaced_list') return []
      return Promise.reject({ code: 'workspace-unavailable', message: 'no workspace' })
    })

    render(<App />)
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

    // The agent panel is closed and says so, by name -- and the region
    // keeps that name, so the landmark it occupied is still there to
    // navigate to (R3-040).
    expect(screen.getByRole('region', { name: 'Agent' })).toBeTruthy()
    const fallback = screen.getByRole('alert').textContent ?? ''
    expect(fallback).toContain('the Agent panel could not be displayed')
    // It also says what the closure costs beyond the pixels, and what the
    // user can do about it (R3-038, R3-039).
    expect(fallback).toContain('Anything it had already started keeps running')
    expect(fallback).toContain('Reload the page')
    // The approval surface and the harness panel are untouched, and the
    // names in play are the ones the page shows: `Demo harness` and
    // `Executable approval`, never `Harness` and `Approvals`.
    expect(screen.getByRole('heading', { name: 'Executable approval' })).toBeTruthy()
    expect(screen.getByRole('heading', { name: 'Demo harness' })).toBeTruthy()
    expect(screen.queryByText(/^the Approvals panel/)).toBeNull()
    expect(screen.queryByText(/^the Harness panel/)).toBeNull()
    expect(screen.getAllByRole('alert')).toHaveLength(1)
    consoleErrorSpy.mockRestore()
  })

  it("names each closed panel by the name that panel carries on the page -- `Demo harness`, `Executable approval`, `Agent` -- and leaves each region under its own name, so the landmark a user navigates by does not move when a panel closes", async () => {
    // The fallback's whole job is to say which surface is gone, and it was
    // saying `Harness` and `Approvals` while the page said `Demo harness`
    // and `Executable approval`: right for one of three (R3-040). One bad
    // `approvals_list` closes all three at once, which is what makes the
    // three names assertable together.
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    clearMocks()
    mockIPC((cmd) => {
      if (cmd === 'approvals_list') return 'not a list at all'
      if (cmd === 'vault_status') return NO_VAULT
      if (cmd === 'workspace_current') return null
      if (cmd === 'adapters_list') return BUILT_IN_ADAPTERS
      if (cmd === 'misplaced_list') return []
      return Promise.reject({ code: 'workspace-unavailable', message: 'no workspace' })
    })

    render(<App />)
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })
    // The harness panel fetches the approvals lazily, only once the
    // `approved` kind is selected, so it is closed by the same bad payload
    // one interaction later rather than at mount.
    fireEvent.change(screen.getByLabelText('Kind'), { target: { value: 'approved' } })
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

    const named = screen
      .getAllByRole('alert')
      .map((alert) => (alert.textContent ?? '').replace(/ panel could not be displayed.*$/, ''))
    expect(named.sort()).toEqual([
      'the Agent',
      'the Demo harness',
      'the Executable approval',
    ])
    // Each region keeps the panel's own accessible name rather than
    // becoming `<name> unavailable`, so the landmark list is unchanged.
    expect(screen.getByRole('region', { name: 'Demo harness' })).toBeTruthy()
    expect(screen.getByRole('region', { name: 'Executable approval' })).toBeTruthy()
    expect(screen.getByRole('region', { name: 'Agent' })).toBeTruthy()
    consoleErrorSpy.mockRestore()
  })
})

describe('App vault banner', () => {
  const BLOCKED = vaultAnswer({
    state: 'blocked',
    notes: [
      { path: 'journal/2026-12-01.md', reason: 'cloud-only' },
      { path: 'broken.md', reason: 'unreadable' },
    ],
    totalNotes: 2,
  })

  /** Answers the vault commands from `answers`, in order per command, the last one repeating. */
  function mockVault(answers: Partial<Record<'vault_status' | 'vault_check' | 'vault_pick', unknown[]>>): string[] {
    const calls: string[] = []
    const seen: Record<string, number> = {}
    mockIPC((cmd) => {
      if (cmd.startsWith('vault_')) {
        calls.push(cmd)
        const queue = answers[cmd as 'vault_status'] ?? [NO_VAULT]
        const answer = queue[Math.min(seen[cmd] ?? 0, queue.length - 1)]
        seen[cmd] = (seen[cmd] ?? 0) + 1
        return answer instanceof Error ? Promise.reject(answer) : answer
      }
      if (cmd === 'approvals_list' || cmd === 'misplaced_list') return []
      if (cmd === 'workspace_current') return null
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/project', workArea: 'valid' }
      if (cmd === 'adapters_list') return BUILT_IN_ADAPTERS
      if (cmd === 'wrongroot_status') {
        return { outputDiscipline: 'advisory', scopeMode: 'advisory', disclosures: [], scanned: false, findings: 0 }
      }
      return Promise.reject({ code: 'workspace-unavailable', message: 'no workspace' })
    })
    return calls
  }

  it('shows nothing and sends one vault_status when no vault is configured', async () => {
    const calls = mockVault({})

    render(<App />)

    await waitFor(() =>
      expect(screen.getByLabelText('Vault state').textContent).toBe('Not configured: nothing is blocked.'),
    )
    expect(calls).toEqual(['vault_status'])
    expect(screen.queryByRole('button', { name: 'Check again' })).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('shows the blocking list at startup without any user action, once the check that was running ends', async () => {
    // S3 "Al arrancar muestra un aviso bloqueante con la lista de
    // archivos": the vault is `checking` when the app opens, and the
    // renderer reads it again until the shell has an answer.
    const calls = mockVault({
      vault_status: [vaultAnswer({ state: 'checking' }), vaultAnswer({ state: 'checking' }), BLOCKED],
    })

    render(<App />)

    const banner = await screen.findByRole('alert', {}, { timeout: 4000 })
    expect(banner.textContent).toContain('Vault blocked')
    expect(banner.textContent).toContain('journal/2026-12-01.md: cloud-only, not downloaded')
    expect(banner.textContent).toContain('broken.md: unreadable')
    expect(calls).toEqual(['vault_status', 'vault_status', 'vault_status'])
    expect(screen.getByLabelText('Vault state').textContent).toBe('Blocked: 2 notes are not local and readable.')
  })

  it('stops reading once the vault has an answer', async () => {
    const calls = mockVault({ vault_status: [BLOCKED] })

    render(<App />)
    await screen.findByRole('alert')
    await new Promise((resolve) => {
      setTimeout(resolve, 1200)
    })

    expect(calls).toEqual(['vault_status'])
  })

  it('keeps the banner until Check again finds the vault clear, then lifts it', async () => {
    const calls = mockVault({
      vault_status: [BLOCKED],
      vault_check: [BLOCKED, vaultAnswer({ state: 'clear' })],
    })

    render(<App />)
    await screen.findByRole('alert')

    fireEvent.click(screen.getByRole('button', { name: 'Check again' }))
    await waitFor(() => expect(calls).toContain('vault_check'))
    // Still blocked: nothing was fixed.
    await waitFor(() => expect((screen.getByRole('button', { name: 'Check again' }) as HTMLButtonElement).disabled).toBe(false))
    expect(screen.getByRole('alert').textContent).toContain('broken.md: unreadable')

    fireEvent.click(screen.getByRole('button', { name: 'Check again' }))
    await waitFor(() => expect(screen.queryByRole('alert')).toBeNull())
    expect(calls.filter((cmd) => cmd === 'vault_check')).toHaveLength(2)
    expect(screen.getByLabelText('Vault state').textContent).toBe('Clear: every note is local and readable.')
  })

  it('moves a blocked vault to checking when a check starts, and polls until the walk answers', async () => {
    // The shell starts the walk and answers `checking` at once; the result
    // is read with `vault_status` under the existing polling.
    const timeout = { timeout: 4000 }
    const calls = mockVault({
      vault_status: [BLOCKED, vaultAnswer({ state: 'checking' }), vaultAnswer({ state: 'clear' })],
      vault_check: [vaultAnswer({ state: 'checking' })],
    })
    render(<App />)
    await screen.findByRole('alert')

    fireEvent.click(screen.getByRole('button', { name: 'Check again' }))

    await screen.findByRole('heading', { name: 'Checking the vault…' })
    expect(screen.queryByRole('alert')).toBeNull()
    await waitFor(() => expect(screen.getByLabelText('Vault state').textContent).toBe('Clear: every note is local and readable.'), timeout)
    expect(calls).toEqual(['vault_status', 'vault_check', 'vault_status', 'vault_status'])
  })

  it('lets Check again be pressed again while a walk is still pending (the request, not the walk, disables it)', async () => {
    const timedOut = vaultAnswer({ state: 'unavailable', unavailable: 'check-timed-out' })
    const calls = mockVault({ vault_status: [timedOut], vault_check: [timedOut] })
    render(<App />)
    await screen.findByRole('alert')
    const button = () => screen.getByRole('button', { name: 'Check again' }) as HTMLButtonElement

    fireEvent.click(button())
    await waitFor(() => expect(calls.filter((cmd) => cmd === 'vault_check')).toHaveLength(1))
    await waitFor(() => expect(button().disabled).toBe(false))
    fireEvent.click(button())

    await waitFor(() => expect(calls.filter((cmd) => cmd === 'vault_check')).toHaveLength(2))
    await waitFor(() => expect(button().disabled).toBe(false))
  })

  it('disables Check again only while its own request is in flight', async () => {
    let settle: (vault: Vault) => void = () => {}
    mockIPC((cmd) => {
      if (cmd === 'vault_status') return BLOCKED
      if (cmd === 'vault_check') return new Promise<Vault>((resolve) => (settle = resolve))
      if (cmd === 'approvals_list' || cmd === 'misplaced_list') return []
      if (cmd === 'workspace_current') return null
      if (cmd === 'adapters_list') return BUILT_IN_ADAPTERS
      return Promise.reject({ code: 'workspace-unavailable', message: 'no workspace' })
    })
    render(<App />)
    await screen.findByRole('alert')
    const button = () => screen.getByRole('button', { name: 'Check again' }) as HTMLButtonElement

    fireEvent.click(button())
    await waitFor(() => expect(button().disabled).toBe(true))
    await act(async () => {
      settle(BLOCKED)
      await Promise.resolve()
    })

    await waitFor(() => expect(button().disabled).toBe(false))
  })

  it('reads the vault again after a workspace pick, so a vault inside it shows as unavailable', async () => {
    // A clear vault stops being read, and the shell turns it `unavailable`
    // when a workspace is picked over it; the pick asks for a new read.
    const calls = mockVault({
      vault_status: [vaultAnswer({ state: 'clear' }), vaultAnswer({ state: 'unavailable', unavailable: 'inside-workspace' })],
    })
    render(<App />)
    await waitFor(() => expect(screen.getByLabelText('Vault state').textContent).toBe('Clear: every note is local and readable.'))
    expect(screen.queryByRole('alert')).toBeNull()

    fireEvent.click(await screen.findByRole('button', { name: 'Pick workspace' }))

    expect((await screen.findByRole('alert')).textContent).toContain('The vault folder is now inside a workspace.')
    expect(calls).toEqual(['vault_status', 'vault_status'])
  })

  it('shows an unavailable vault and a read failure as blocks, never as clear', async () => {
    mockVault({ vault_status: [vaultAnswer({ state: 'unavailable', unavailable: 'not-usable' })] })
    const first = render(<App />)
    expect((await screen.findByRole('alert')).textContent).toContain('The vault folder is missing')
    first.unmount()

    mockVault({ vault_status: [new Error('boom')] })
    render(<App />)
    expect((await screen.findByRole('alert')).textContent).toContain('The vault state could not be read')
  })

  it('adopts the answer of a picked folder, so a blocked pick shows its banner', async () => {
    mockVault({ vault_status: [NO_VAULT], vault_pick: [BLOCKED] })

    render(<App />)
    await screen.findByRole('button', { name: 'Choose vault folder' })
    expect(screen.queryByRole('alert')).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: 'Choose vault folder' }))

    expect((await screen.findByRole('alert')).textContent).toContain('journal/2026-12-01.md')
  })

  it('drives a vault pick from checking to clear: the pick answers checking at once and polling finds the walk clear', async () => {
    // `vault_pick` answers `checking` without waiting for the walk; the
    // final answer is read with `vault_status` under the existing polling.
    const timeout = { timeout: 4000 }
    const calls = mockVault({
      vault_status: [NO_VAULT, vaultAnswer({ state: 'checking' }), vaultAnswer({ state: 'clear' })],
      vault_pick: [vaultAnswer({ state: 'checking' })],
    })
    render(<App />)
    await screen.findByRole('button', { name: 'Choose vault folder' })

    fireEvent.click(screen.getByRole('button', { name: 'Choose vault folder' }))

    await screen.findByRole('heading', { name: 'Checking the vault…' })
    expect(screen.getByLabelText('Vault state').textContent).toBe('Checking the vault…')
    expect(screen.queryByRole('alert')).toBeNull()
    await waitFor(() => expect(screen.getByLabelText('Vault state').textContent).toBe('Clear: every note is local and readable.'), timeout)
    expect(screen.queryByRole('heading', { name: 'Checking the vault…' })).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
    expect(calls).toEqual(['vault_status', 'vault_pick', 'vault_status', 'vault_status'])
  })

  it('drives a vault pick from checking to blocked: the banner lists the notes once the walk answers', async () => {
    const timeout = { timeout: 4000 }
    const calls = mockVault({
      vault_status: [NO_VAULT, vaultAnswer({ state: 'checking' }), BLOCKED],
      vault_pick: [vaultAnswer({ state: 'checking' })],
    })
    render(<App />)
    await screen.findByRole('button', { name: 'Choose vault folder' })

    fireEvent.click(screen.getByRole('button', { name: 'Choose vault folder' }))

    await screen.findByRole('heading', { name: 'Checking the vault…' })
    expect(screen.queryByRole('alert')).toBeNull()
    const banner = await screen.findByRole('alert', undefined, timeout)
    expect(banner.textContent).toContain('journal/2026-12-01.md')
    expect(banner.textContent).toContain('broken.md')
    expect(screen.getByLabelText('Vault state').textContent).toBe('Blocked: 2 notes are not local and readable.')
    expect(screen.queryByRole('heading', { name: 'Checking the vault…' })).toBeNull()
    expect(calls).toEqual(['vault_status', 'vault_pick', 'vault_status', 'vault_status'])
  })

  it('leaves the agent panels in place while the vault is blocked (S3: the agents keep working)', async () => {
    mockVault({ vault_status: [BLOCKED] })

    render(<App />)
    await screen.findByRole('alert')

    expect(screen.getByRole('region', { name: 'Agent' })).toBeTruthy()
    expect(screen.getByRole('heading', { name: 'Executable approval' })).toBeTruthy()
    expect(screen.getByRole('heading', { name: 'Demo harness' })).toBeTruthy()
  })

  it('shows the checking notice, which waits for the check and has nothing to click, while the shell checks', async () => {
    mockVault({ vault_status: [vaultAnswer({ state: 'checking' })] })

    render(<App />)

    const heading = await screen.findByRole('heading', { name: 'Checking the vault…' })
    const notice = heading.closest('[role="status"]')
    expect(notice).not.toBeNull()
    expect(notice?.textContent).toContain('Handoffs wait until the check ends')
    expect(screen.queryByRole('alert')).toBeNull()
    expect(screen.queryByRole('button', { name: 'Check again' })).toBeNull()
  })

  it('keeps polling after a failed read and lifts the block once the answer is clear', async () => {
    // R3 (T2 review): one failed read while `checking` must not stop the
    // polling; the failure shows as a block, and the next good answer ends it.
    const calls = mockVault({
      vault_status: [vaultAnswer({ state: 'checking' }), new Error('boom'), vaultAnswer({ state: 'clear' })],
    })

    render(<App />)

    await waitFor(() => expect(screen.getByLabelText('Vault state').textContent).toBe('Clear: every note is local and readable.'), {
      timeout: 4000,
    })
    expect(screen.queryByRole('alert')).toBeNull()
    expect(calls).toEqual(['vault_status', 'vault_status', 'vault_status'])
  })

  it('reads the vault again when a handoff command answers vault-blocked, so the banner shows why', async () => {
    // R4 (T2 review): the shell re-validates a clear vault on every gated
    // call, so it can refuse while the renderer still holds `clear`.
    const calls = mockVault({ vault_status: [vaultAnswer({ state: 'clear' }), BLOCKED] })
    render(<App />)
    await waitFor(() => expect(screen.getByLabelText('Vault state').textContent).toBe('Clear: every note is local and readable.'))
    expect(screen.queryByRole('alert')).toBeNull()

    act(() => {
      requestVaultRefresh()
    })

    expect((await screen.findByRole('alert')).textContent).toContain('broken.md: unreadable')
    expect(calls).toEqual(['vault_status', 'vault_status'])
  })

  it('reads the vault again when the window regains focus', async () => {
    const calls = mockVault({
      vault_status: [vaultAnswer({ state: 'clear' }), vaultAnswer({ state: 'unavailable', unavailable: 'not-usable' })],
    })
    render(<App />)
    await waitFor(() => expect(screen.getByLabelText('Vault state').textContent).toBe('Clear: every note is local and readable.'))

    act(() => {
      window.dispatchEvent(new Event('focus'))
    })

    expect((await screen.findByRole('alert')).textContent).toContain('The vault folder is missing')
    expect(calls).toEqual(['vault_status', 'vault_status'])
  })

  it('drops an older read that answers after a newer one', async () => {
    const answers: ((vault: Vault) => void)[] = []
    mockIPC((cmd) => {
      if (cmd === 'vault_status') return new Promise<Vault>((resolve) => answers.push(resolve))
      if (cmd === 'approvals_list' || cmd === 'misplaced_list') return []
      if (cmd === 'workspace_current') return null
      if (cmd === 'adapters_list') return BUILT_IN_ADAPTERS
      return Promise.reject({ code: 'workspace-unavailable', message: 'no workspace' })
    })
    render(<App />)
    await waitFor(() => expect(answers).toHaveLength(1))
    act(() => {
      window.dispatchEvent(new Event('focus'))
    })
    await waitFor(() => expect(answers).toHaveLength(2))

    await act(async () => {
      answers[1]?.(BLOCKED)
      await Promise.resolve()
    })
    await screen.findByRole('alert')
    await act(async () => {
      answers[0]?.(vaultAnswer({ state: 'clear' }))
      await Promise.resolve()
    })

    expect(screen.getByRole('alert').textContent).toContain('broken.md: unreadable')
  })

  describe('with fake timers', () => {
    beforeEach(() => {
      vi.useFakeTimers()
    })
    afterEach(() => {
      vi.useRealTimers()
    })

    /** Let the timers and the promises they start settle for `ms` of fake time. */
    async function elapse(ms: number): Promise<void> {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(ms)
      })
    }

    const TIMED_OUT = vaultAnswer({ state: 'unavailable', unavailable: 'check-timed-out' })
    const READ_FAILED = 'The vault state could not be read'

    it('keeps polling while the vault is timed out, and drops the banner once the late walk answered', async () => {
      // R4 (T2b review): the shell records the late walk's answer, but a
      // renderer that stops at `unavailable` never reads it.
      const calls = mockVault({ vault_status: [TIMED_OUT, TIMED_OUT, vaultAnswer({ state: 'clear' })] })

      render(<App />)
      await elapse(0)
      expect(screen.getByRole('alert').textContent).toContain('The check was still running after a minute')
      expect(calls).toEqual(['vault_status'])

      await elapse(499)
      expect(calls).toHaveLength(1)
      await elapse(1)
      expect(calls).toHaveLength(2)
      expect(screen.getByRole('alert').textContent).toContain('The check was still running after a minute')

      // The second consecutive timed-out answer doubles the wait to 1 s.
      await elapse(999)
      expect(calls).toHaveLength(2)
      await elapse(1)
      expect(calls).toHaveLength(3)
      expect(screen.queryByRole('alert')).toBeNull()
      expect(screen.getByLabelText('Vault state').textContent).toBe('Clear: every note is local and readable.')

      await elapse(5000)
      expect(calls).toHaveLength(3)
    })

    it('backs the timed-out poll off from 500 ms, doubling to a 10 s cap, and resets when the state leaves it', async () => {
      // R3 (T2c review): a mount that hangs for good was polled at 2 Hz forever.
      const calls = mockVault({
        vault_status: [
          ...Array.from({ length: 8 }, () => TIMED_OUT),
          vaultAnswer({ state: 'checking' }),
          TIMED_OUT,
          vaultAnswer({ state: 'clear' }),
        ],
      })
      render(<App />)
      await elapse(0)
      expect(calls).toHaveLength(1)

      // The gaps between the reads: 500, 1000, 2000, 4000, 8000, then 10000 twice.
      let reads = 1
      for (const gap of [500, 1000, 2000, 4000, 8000, 10000, 10000]) {
        await elapse(gap - 1)
        expect(calls).toHaveLength(reads)
        await elapse(1)
        reads += 1
        expect(calls).toHaveLength(reads)
      }
      // The eighth timed-out answer is still capped at 10 s; the read after
      // it answers `checking`.
      await elapse(9999)
      expect(calls).toHaveLength(reads)
      await elapse(1)
      reads += 1
      expect(calls).toHaveLength(reads)

      // `checking` left the timed-out state: its own poll is 500 ms, and the
      // next timed-out answer starts the backoff again from 500 ms.
      for (const gap of [500, 500]) {
        await elapse(gap - 1)
        expect(calls).toHaveLength(reads)
        await elapse(1)
        reads += 1
        expect(calls).toHaveLength(reads)
      }
      expect(screen.queryByRole('alert')).toBeNull()
    })

    it('retries a failed focus read of a clear vault, showing the read-failed block until a read succeeds', async () => {
      // R3 and R4 (T2b review): the retry loop used to run only while the
      // held state was null or checking, so a failed refresh latched.
      const calls = mockVault({
        vault_status: [vaultAnswer({ state: 'clear' }), new Error('boom'), vaultAnswer({ state: 'clear' })],
      })
      render(<App />)
      await elapse(0)
      expect(screen.queryByRole('alert')).toBeNull()
      await elapse(5000)
      expect(calls).toHaveLength(1)

      act(() => {
        window.dispatchEvent(new Event('focus'))
      })
      await elapse(0)
      expect(calls).toHaveLength(2)
      expect(screen.getByRole('alert').textContent).toContain(READ_FAILED)

      await elapse(499)
      expect(calls).toHaveLength(2)
      expect(screen.getByRole('alert').textContent).toContain(READ_FAILED)
      await elapse(1)
      expect(calls).toHaveLength(3)
      expect(screen.queryByRole('alert')).toBeNull()
      await elapse(20000)
      expect(calls).toHaveLength(3)
    })

    it('backs a failing read off from 500 ms, doubling to a 10 s cap, and resets after a success', async () => {
      // R4 (T2b review): a read that fails for good was retried every 500 ms.
      const failures = Array.from({ length: 7 }, () => new Error('boom'))
      const calls = mockVault({
        vault_status: [...failures, vaultAnswer({ state: 'clear' }), new Error('again'), vaultAnswer({ state: 'clear' })],
      })
      render(<App />)
      await elapse(0)
      expect(calls).toHaveLength(1)

      // The gaps between the reads: 500, 1000, 2000, 4000, 8000, then 10000 twice.
      let reads = 1
      for (const gap of [500, 1000, 2000, 4000, 8000, 10000, 10000]) {
        await elapse(gap - 1)
        expect(calls).toHaveLength(reads)
        await elapse(1)
        reads += 1
        expect(calls).toHaveLength(reads)
      }
      expect(screen.queryByRole('alert')).toBeNull()
      expect(screen.getByLabelText('Vault state').textContent).toBe('Clear: every note is local and readable.')

      // A success reset the interval: the next failure retries after 500 ms again.
      act(() => {
        window.dispatchEvent(new Event('focus'))
      })
      await elapse(0)
      expect(calls).toHaveLength(reads + 1)
      expect(screen.getByRole('alert').textContent).toContain(READ_FAILED)
      await elapse(499)
      expect(calls).toHaveLength(reads + 1)
      await elapse(1)
      expect(calls).toHaveLength(reads + 2)
      expect(screen.queryByRole('alert')).toBeNull()
    })

    it('keeps the checking poll at 500 ms', async () => {
      const calls = mockVault({
        vault_status: [vaultAnswer({ state: 'checking' }), vaultAnswer({ state: 'checking' }), vaultAnswer({ state: 'checking' })],
      })
      render(<App />)
      await elapse(0)
      expect(calls).toHaveLength(1)
      await elapse(499)
      expect(calls).toHaveLength(1)
      await elapse(1)
      expect(calls).toHaveLength(2)
      await elapse(499)
      expect(calls).toHaveLength(2)
      await elapse(1)
      expect(calls).toHaveLength(3)
    })
  })

  it('puts the banner before everything else on the page', async () => {
    mockVault({ vault_status: [BLOCKED] })

    const { container } = render(<App />)
    await screen.findByRole('alert')

    expect(container.firstElementChild?.getAttribute('role')).toBe('alert')
  })
})

describe('App provider section (issue #269)', () => {
  it('mounts the Proton Drive provider section beside the vault and reads its state without raising an alert', async () => {
    render(<App />)

    expect(await screen.findByRole('region', { name: 'Proton Drive provider' })).toBeTruthy()
    // This file's mock rejects commands it does not know, so the read fails
    // quietly: a sentence, never an alert.
    await waitFor(() =>
      expect(screen.getByLabelText('Provider state').textContent).toBe('The provider state could not be read.'),
    )
    expect(screen.queryByRole('alert')).toBeNull()
  })
})

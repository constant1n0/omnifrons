import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { StrictMode } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { AgentPanel } from './AgentPanel'
// This panel's own source, as text: the run-active mirror is an invariant
// over *where the code is written*, not over any one run's timing, so the
// guard that holds it reads the file (slice 5e review, R3-071b). Vite's
// `?raw`, the technique the cross-language DTO guard introduced in
// `ipc/harness.test.ts`.
import PANEL_SOURCE from './AgentPanel.tsx?raw'
// The hostile wire message both this file and the shell's `dto.rs` read (S11).
import HOSTILE_MESSAGE_FIXTURE from '../../src-tauri/src/ipc/fixtures/hostile-message.json?raw'
import { ApprovalSurface } from './ApprovalSurface'
import { HarnessPanel } from './HarnessPanel'
import { executableRevoke } from './ipc/harness'
import { memoryPublish } from './ipc/memory'
import { onVaultRefresh } from './ipc/vault'
import type {
  AdapterDescriptor,
  Approval,
  ArtifactApproval,
  AttachedRun,
  ArtifactStateFrame,
  Candidate,
  CatalogRepairPreview,
  DefinitionSwitchCheck,
  Evidence,
  GuidanceApplied,
  GuidancePreview,
  GuidanceStatus,
  HarnessFrame,
  KeptRun,
  MisplacedRow,
  OutboxReason,
  OutboxStatus,
  OutputDiscipline,
  Publication,
  RecoveryEntry,
  Remedy,
  RemedyDetail,
  RemedyOutcome,
  ScanSummary,
  ScopeMode,
  Snapshot,
  SwitchPrepare,
  SwitchRestart,
  Workspace,
  WrongRootReason,
  WrongRootStatus,
} from './ipc/harness'
import { PROMPT_MAX_BYTES } from './promptLimits'
/**
 * Every render of a rich message, counted: the transcript holds up to 2,000
 * entries, and a new one must not repaint every rich message already there
 * (RM-1). The wrapper renders the real component, so every other test in
 * this file sees exactly what ships.
 */
const richMessageRenders = vi.hoisted(() => ({ count: 0 }))
/**
 * `harnessAttach` at its own contract (RM-4): kept frames reach `onFrame`
 * first, then live ones, before or after the promise settles. A test sets
 * `attach` to answer it; left unset, the real wrapper runs, so every other
 * test in this file sees exactly what ships.
 */
const attachOverride = vi.hoisted(() => ({
  attach: undefined as
    | undefined
    | ((runId: string, onFrame: (frame: HarnessFrame) => void) => Promise<AttachedRun>),
}))
vi.mock('./ipc/harness', async (importOriginal) => {
  const actual = await importOriginal<typeof import('./ipc/harness')>()
  return {
    ...actual,
    harnessAttach: (runId: string, onFrame: (frame: HarnessFrame) => void) =>
      attachOverride.attach ? attachOverride.attach(runId, onFrame) : actual.harnessAttach(runId, onFrame),
  }
})
vi.mock('./RichText', async (importOriginal) => {
  const actual = await importOriginal<typeof import('./RichText')>()
  function CountedRichMessage(props: Parameters<typeof actual.RichMessage>[0]) {
    richMessageRenders.count += 1
    return <actual.RichMessage {...props} />
  }
  return { ...actual, RichMessage: CountedRichMessage }
})

// The jsdom crypto polyfill and React Testing Library's `cleanup()` are
// installed once for every test file by `testSupport/setup.ts` -- not
// repeated here.

const SAMPLE_EVIDENCE: Evidence = {
  canonicalPath: '/opt/tool/app',
  size: 4096,
  sha256: 'a'.repeat(64),
  sha256Short: 'aaaaaaaa',
  modifiedAt: 1_000,
  platform: { os: 'unix', mode: 0o755 },
}

function sampleApproval(overrides: Partial<Approval> = {}): Approval {
  return {
    approvalId: '42',
    evidence: SAMPLE_EVIDENCE,
    approvedAt: 500,
    status: 'active',
    revokedAt: null,
    presence: 'present',
    ...overrides,
  }
}

const SAMPLE_ADAPTER: AdapterDescriptor = {
  id: 'claude-code',
  displayName: 'Claude Code',
  transportClass: 'structured-streaming-cli',
  promptChannel: 'stdin-then-close',
  scopeMode: 'advisory',
  notes: 'credentials are harness-owned; not exercised in CI',
}

/**
 * The spike slice-4 pseudo-terminal fallback adapter, mirroring the
 * `pty-cli` descriptor `adapters_list` returns (`docs/spike-log.md` § Slice
 * 4, IPC shapes); `notes` is the Rust side's own disclosure text verbatim.
 */
const PTY_ADAPTER: AdapterDescriptor = {
  id: 'pty-cli',
  displayName: 'PTY CLI',
  transportClass: 'pty',
  promptChannel: 'pty-typed',
  scopeMode: 'advisory',
  notes:
    'degraded fallback with no structured events: the executable runs inside a pseudo-terminal and its output is rendered as plain text with layout controls dropped and counted; a title or notification it asks for is sanitized and shown as text only; hyperlinks, clipboard access and file transfer are disabled; the prompt is typed when the executable starts, possibly before it is ready for input, and the operator can then send it a line or a key (Enter, Esc or an arrow) from the panel, for example to answer a dialog; the terminal is not a sandbox and grants no authority; not available on Windows in this slice',
}

/**
 * `outbox_status` for a valid, existing outbox under the sample workspace
 * (`docs/spike-log.md` § Slice 5, IPC shapes). `outbox` is the canonical
 * outbox path -- the third explicit RCS-001-R14 exception: identity
 * evidence of where a run's output lands, display-only, never sent back.
 */
const OUTBOX_STATUS_VALID: OutboxStatus = {
  declared: '.omnifrons/outbox',
  outbox: '/home/user/project/.omnifrons/outbox',
  exists: true,
  state: 'valid',
  reason: null,
  policyPath: '.omnifrons/asset-policy.json',
  assetRootId: 'main',
}

/**
 * What `outbox_status` answers with no active workspace: the same
 * `workspace-unavailable` rejection an adapter launch gets (`docs/spike-log.md`
 * § Slice 5, IPC shapes), which the panel meets with no status line and no
 * alert -- the missing workspace is already visible.
 */
const OUTBOX_NO_WORKSPACE = {
  code: 'workspace-unavailable',
  message: 'no workspace has been picked yet',
}

/**
 * The default mock: no active workspace (so `outbox_status` rejects
 * `workspace-unavailable`, as the shell does), two adapters (the slice 3
 * line agent and the slice 4 pseudo-terminal fallback), one active
 * approval. Individual tests override `onCommand` to add `harness_spawn`/
 * `workspace_pick` handling.
 */
const SWITCH_CHECK_FIXTURE: DefinitionSwitchCheck = {
  schema: 'omnifrons.definition-switch-check/1',
  adapter: 'claude-code',
  host: 'Claude Code',
  verdict: {
    kind: 'reaches',
    file: 'CLAUDE.md',
    line: 'Claude Code reaches the definition through CLAUDE.md',
    claim: { host: 'Claude Code', source: 'https://example.invalid/docs', accessed: '2026-09-25', status: 'Verified' },
  },
  reference: { path: 'AGENTS.md', digest: 'cd'.repeat(32) },
}

/**
 * Overrides for the default mock (slice 5b): `outbox` answers `outbox_status`
 * with a status instead of the no-workspace rejection -- the approval block
 * reads its destination from it -- and `adapters` replaces the adapter list.
 */
interface MockOptions {
  outbox?: OutboxStatus
  adapters?: AdapterDescriptor[]
  /** What `harness_kept_run` answers (RM-4): a kept run, or a thunk for a rejection; none by default. */
  keptRun?: KeptRun | (() => unknown)
}

function defaultHandlers(
  onCommand?: (cmd: string, args: Record<string, unknown>) => unknown,
  options: MockOptions = {},
) {
  return (cmd: string, args: unknown) => {
    if (cmd === 'workspace_current') return null
    if (cmd === 'outbox_status') return options.outbox ?? Promise.reject(OUTBOX_NO_WORKSPACE)
    if (cmd === 'publications_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
    // `recovery_list` is project-scoped like the two above (slice 5e): the
    // work area's journal is read against the active workspace, so with none
    // the shell answers `workspace-unavailable` and the panel meets it with
    // an empty table and the fault line, never an alert.
    if (cmd === 'recovery_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
    if (cmd === 'adapters_list') return options.adapters ?? [SAMPLE_ADAPTER, PTY_ADAPTER]
    // The shell keeps no adapter run before the first launch (RM-4): the
    // panel's mount asks, and a fresh app has nothing to recover.
    if (cmd === 'harness_kept_run') {
      const kept = options.keptRun
      return typeof kept === 'function' ? kept() : (kept ?? null)
    }
    if (cmd === 'approvals_list') return [sampleApproval({ approvalId: '42' })]
    // `DefinitionSection` (ADR-0005 sub-slice 1i) fetches on mount like the
    // five commands above; a neutral empty scan keeps every test that does
    // not care about it from seeing its own error banner (unlike
    // `guidance_status`, which is not given a default here and so meets its
    // own rejection locally, a pre-existing gap this does not repeat).
    if (cmd === 'definition_status') {
      return { schema: 'omnifrons.definition-scan/1', root: '', ancestors: [], agents: [] }
    }
    // `SwitchCheckLine` (ADR-0005 slice 4c) asks the shell once per picked
    // adapter; a neutral verdict keeps the other tests clear of it.
    if (cmd === 'definition_switch_check') return SWITCH_CHECK_FIXTURE
    if (cmd === 'definition_hosts') return []
    if (onCommand) return onCommand(cmd, args as Record<string, unknown>)
    throw new Error(`unexpected command: ${cmd}`)
  }
}

/**
 * Selects `value` in the labelled select only once that option exists.
 * Both option lists are populated by a mount-time IPC fetch, so changing
 * the select before its list has arrived silently selects nothing (the
 * value falls back to "") and leaves Start disabled -- the race behind an
 * intermittent CI failure in the deferred-spawn tests.
 */
async function selectOption(labelText: string, value: string): Promise<void> {
  const select = (await screen.findByLabelText(labelText)) as HTMLSelectElement
  await waitFor(() => {
    expect(Array.from(select.options).map((option) => option.value)).toContain(value)
  })
  fireEvent.change(select, { target: { value } })
  expect(select.value).toBe(value)
}

async function renderReady(
  onCommand?: (cmd: string, args: Record<string, unknown>) => unknown,
  adapterId = 'claude-code',
  options?: MockOptions,
) {
  mockIPC(defaultHandlers(onCommand, options))
  render(<AgentPanel />)
  await selectOption('Adapter', adapterId)
  await selectOption('Approval', '42')
  fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
}

/** Fills in the required selects, starts a run, and returns the live Channel. */
async function startAndCaptureChannel(
  onCommand?: (cmd: string, args: Record<string, unknown>) => unknown,
  adapterId = 'claude-code',
  options?: MockOptions,
): Promise<{ onmessage: (frame: HarnessFrame) => void }> {
  let channelRef: { onmessage: (frame: HarnessFrame) => void } | undefined
  await renderReady(
    (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channelRef = (args as { onFrame: { onmessage: (frame: HarnessFrame) => void } }).onFrame
        return 7
      }
      if (onCommand) return onCommand(cmd, args)
      throw new Error(`unexpected command: ${cmd}`)
    },
    adapterId,
    options,
  )

  fireEvent.click(screen.getByRole('button', { name: 'Start' }))
  await waitFor(() => {
    expect(channelRef).toBeDefined()
  })
  await screen.findByText('running')

  if (!channelRef) throw new Error('harness_spawn was not called')
  return channelRef
}

beforeEach(() => {
  window.sessionStorage.clear()
})

afterEach(() => {
  clearMocks()
})

describe('AgentPanel', () => {
  it('renders the workspace, adapter, approval, and prompt controls', async () => {
    await renderReady()

    expect(screen.getByRole('button', { name: 'Pick workspace' })).toBeTruthy()
    expect(screen.getByLabelText('Adapter')).toBeTruthy()
    expect(screen.getByLabelText('Approval')).toBeTruthy()
    expect(screen.getByLabelText('Prompt')).toBeTruthy()
    expect(screen.getByRole('button', { name: 'Start' })).toBeTruthy()
    expect(screen.getByRole('button', { name: 'Stop' })).toBeTruthy()
  })

  it('leaves the Start flow unchanged beside the switch section: the same harness_spawn arguments, no switch command, and a live run with Stop', async () => {
    const commands: string[] = []
    let spawnArgs: Record<string, unknown> | undefined
    await renderReady((cmd, args) => {
      commands.push(cmd)
      if (cmd === 'harness_spawn') {
        spawnArgs = args
        return 7
      }
      return null
    })
    expect(screen.getByRole('region', { name: 'Model switch' })).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))

    await screen.findByText('running')
    expect(spawnArgs?.kind).toEqual({
      type: 'adapter',
      adapterId: 'claude-code',
      approvalId: '42',
      prompt: 'do the thing',
    })
    // Only the Switch section's read-only listing on mount: Start sends no
    // switch step.
    expect(commands.filter((cmd) => cmd.startsWith('switch_'))).toEqual(['switch_list_pending'])
    expect((screen.getByRole('button', { name: 'Stop' }) as HTMLButtonElement).disabled).toBe(false)
    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(true)
    expect(screen.getByLabelText('Agent transcript').textContent).toContain('do the thing')
  })

  it('renders the switch check line for the picked adapter', async () => {
    await renderReady()

    const line = await screen.findByLabelText('Switch check')
    expect(line.textContent).toContain('Claude Code reaches the definition through CLAUDE.md')
    expect(line.textContent).toContain('definition AGENTS.md@cdcdcdcdcdcd')
  })

  it('asks the shell for the switch check again after a successful workspace pick', async () => {
    let checks = 0
    const handlers = defaultHandlers((cmd) => {
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/project', workArea: 'valid' }
      return null
    })
    mockIPC((cmd, args) => {
      if (cmd === 'definition_switch_check') checks += 1
      return handlers(cmd, args)
    })
    render(<AgentPanel />)
    await selectOption('Adapter', 'claude-code')
    await screen.findByText('reaches')
    expect(checks).toBe(1)

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await screen.findByText('/home/user/project')

    await waitFor(() => {
      expect(checks).toBe(2)
    })
  })

  it("reads the pending switches again after a workspace pick, so the previous project's rows never stay", async () => {
    // AgentPanel remounts the Switch section on every workspace pick, and its
    // mount reads `switch_list_pending` for the workspace the shell now holds.
    let lists = 0
    const handlers = defaultHandlers((cmd) => {
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/project-b', workArea: 'valid' }
      if (cmd === 'switch_list_pending') {
        lists += 1
        return {
          schema: 'omnifrons.switch-pending/1',
          switches:
            lists === 1
              ? [
                  {
                    kind: 'readable',
                    checkpointId: 'checkpoint-1795770799-0',
                    createdUnixSeconds: 1795770799,
                    outgoingAdapter: 'claude-code',
                    targetAdapter: 'stream-json-cli',
                    state: 'prepared',
                    reasons: [],
                    started: false,
                  },
                ]
              : [],
        }
      }
      return null
    })
    mockIPC((cmd, args) => handlers(cmd, args))
    render(<AgentPanel />)
    expect((await screen.findByRole('list', { name: 'Pending switches' })).children).toHaveLength(1)
    expect(lists).toBe(1)

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await screen.findByText('/home/user/project-b')

    await waitFor(() => {
      expect(lists).toBe(2)
    })
    await waitFor(() => {
      expect(screen.queryByRole('list', { name: 'Pending switches' })).toBeNull()
    })
  })

  it('asks the vault to read its state again after a successful workspace pick', async () => {
    // A workspace picked over a clear vault turns it unavailable in the
    // shell; nothing else refreshes the renderer's held state.
    let refreshes = 0
    const off = onVaultRefresh(() => {
      refreshes += 1
    })
    try {
      const handlers = defaultHandlers((cmd) => {
        if (cmd === 'workspace_pick') return { displayPath: '/home/user/project', workArea: 'valid' }
        return null
      })
      mockIPC((cmd, args) => handlers(cmd, args))
      render(<AgentPanel />)
      await screen.findByRole('button', { name: 'Pick workspace' })
      expect(refreshes).toBe(0)

      fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
      await screen.findByText('/home/user/project')

      expect(refreshes).toBe(1)
    } finally {
      off()
    }
  })

  it('does not ask the vault to read again when the workspace pick fails', async () => {
    let refreshes = 0
    const off = onVaultRefresh(() => {
      refreshes += 1
    })
    try {
      const handlers = defaultHandlers((cmd) => {
        if (cmd === 'workspace_pick') return Promise.reject({ code: 'no-workspace', message: 'none' })
        return null
      })
      mockIPC((cmd, args) => handlers(cmd, args))
      render(<AgentPanel />)
      fireEvent.click(await screen.findByRole('button', { name: 'Pick workspace' }))
      await screen.findByText('No workspace selected')

      expect(refreshes).toBe(0)
    } finally {
      off()
    }
  })

  it('freezes the switch check host select while a run is active', async () => {
    const handlers = defaultHandlers((cmd) => (cmd === 'harness_spawn' ? 7 : null))
    mockIPC((cmd, args) => {
      if (cmd === 'definition_switch_check') {
        return {
          ...SWITCH_CHECK_FIXTURE,
          adapter: 'pty-cli',
          host: null,
          verdict: { kind: 'uncertain', reason: 'no-host-chosen', name: null, line: 'Choose the host this adapter runs' },
        }
      }
      if (cmd === 'definition_hosts') {
        return [{ name: 'Codex', files: ['AGENTS.md'], fallbackFiles: [], accessed: '2026-09-25', status: 'Verified', source: 'x' }]
      }
      return handlers(cmd, args)
    })
    render(<AgentPanel />)
    await selectOption('Adapter', 'pty-cli')
    await selectOption('Approval', '42')
    const hostSelect = (await screen.findByLabelText('Target host')) as HTMLSelectElement
    expect(hostSelect.disabled).toBe(false)
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))

    await screen.findByText('running')
    expect(hostSelect.disabled).toBe(true)
  })

  it('calls workspace_current on mount and shows the display path through PlainTextLine', async () => {
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return { displayPath: '/home/user/project', workArea: 'valid' }
      if (cmd === 'outbox_status') return OUTBOX_STATUS_VALID
      if (cmd === 'publications_list') return []
      if (cmd === 'adapters_list') return [SAMPLE_ADAPTER]
      if (cmd === 'approvals_list') return [sampleApproval()]
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)

    await screen.findByText('/home/user/project')
  })

  it('shows the sent prompt echoed as an untrusted "you" entry, as text', async () => {
    const channel = await startAndCaptureChannel()
    void channel

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toContain('do the thing')
  })

  it('renders a message event with a <b> tag as text, producing no <b> element', async () => {
    const channel = await startAndCaptureChannel()

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 0,
          droppedBefore: 0,
          kind: 'message',
          payload: { text: '<b>bold</b>' },
        },
      })
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.querySelector('b')).toBeNull()
    expect(transcript.textContent).toContain('<b>bold</b>')
  })

  it('renders a toolCall event inside a labelled "proposal, not executed" block with zero interactive elements, no interactive attributes, and no IPC on click (R3-007)', async () => {
    // Every IPC command is counted at the top of the mock, whatever it is,
    // so a click that reached any handler at all -- not only an unexpected
    // command -- would show up.
    let invokeCount = 0
    let channelRef: { onmessage: (frame: HarnessFrame) => void } | undefined
    const handlers = defaultHandlers((cmd, args) => {
      if (cmd === 'harness_spawn') {
        channelRef = (args as { onFrame: { onmessage: (frame: HarnessFrame) => void } }).onFrame
        return 7
      }
      return null
    })
    mockIPC((cmd, args) => {
      invokeCount += 1
      return handlers(cmd, args)
    })

    render(<AgentPanel />)
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await waitFor(() => {
      expect(channelRef).toBeDefined()
    })
    await screen.findByText('running')
    if (!channelRef) throw new Error('harness_spawn was not called')

    act(() => {
      channelRef!.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 1,
          droppedBefore: 0,
          kind: 'tool-call',
          payload: { name: 'write_file', argumentsText: '{"path":"notes.md"}' },
        },
      })
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toContain('proposal, not executed')
    expect(transcript.textContent).toContain('write_file')
    expect(transcript.textContent).toContain('{"path":"notes.md"}')

    const proposal = screen.getByTestId('tool-call-proposal')
    expect(
      proposal.querySelectorAll('button, a, input, textarea, select, details, summary').length,
    ).toBe(0)
    expect(
      proposal.querySelectorAll('[role], [tabindex], [href], [contenteditable], [onclick]')
        .length,
    ).toBe(0)

    const blockAndDescendants = [proposal, ...Array.from(proposal.querySelectorAll('*'))]
    for (const element of blockAndDescendants) {
      expect(element.getAttribute('role')).toBeNull()
      expect(element.getAttribute('tabindex')).toBeNull()
      expect(element.getAttribute('href')).toBeNull()
      expect(element.getAttribute('contenteditable')).toBeNull()
      expect(element.getAttribute('onclick')).toBeNull()
    }

    // React exposes no handler as a DOM attribute, so the only honest
    // check for an `onClick` is behavioral: click the block and every
    // descendant, then confirm no IPC command was invoked at all.
    const invokesBeforeClick = invokeCount
    for (const element of blockAndDescendants) {
      fireEvent.click(element)
    }
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })
    expect(invokeCount).toBe(invokesBeforeClick)
  })

  it('renders an unknown event raw line verbatim after control stripping', async () => {
    const channel = await startAndCaptureChannel()
    const esc = String.fromCharCode(0x1b)

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 2,
          droppedBefore: 0,
          kind: 'unknown',
          payload: { raw: `not${esc} json`, truncated: false },
        },
      })
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toContain('not json')
    expect(transcript.textContent).not.toContain('(truncated)')
  })

  it('shows "(truncated)" for an unknown event flagged truncated', async () => {
    const channel = await startAndCaptureChannel()

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 3,
          droppedBefore: 0,
          kind: 'unknown',
          payload: { raw: 'partial line', truncated: true },
        },
      })
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toContain('partial line')
    expect(transcript.textContent).toContain('(truncated)')
  })

  it('renders a state event as a compact phase/subtype/observations line', async () => {
    const channel = await startAndCaptureChannel()

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 4,
          droppedBefore: 0,
          kind: 'state',
          payload: {
            phase: 'init',
            subtype: null,
            observations: [
              { key: 'cwd', value: '/work' },
              { key: 'model', value: 'fake-model' },
            ],
          },
        },
      })
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toContain('init')
    expect(transcript.textContent).toContain('cwd: /work')
    expect(transcript.textContent).toContain('model: fake-model')
  })

  it('renders a diagnostic event prefixed "diagnostic"', async () => {
    const channel = await startAndCaptureChannel()

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 5,
          droppedBefore: 0,
          kind: 'diagnostic',
          payload: { text: 'hello' },
        },
      })
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toContain('diagnostic')
    expect(transcript.textContent).toContain('hello')
  })

  it('shows the degraded marker when droppedBefore is nonzero', async () => {
    const channel = await startAndCaptureChannel()

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 6,
          droppedBefore: 3,
          kind: 'message',
          payload: { text: 'hi' },
        },
      })
    })

    expect(
      screen.getByText('3 frames dropped before this entry — degraded, restart to replay'),
    ).toBeTruthy()
  })

  it('caps the transcript to the last 2000 entries and shows a cumulative trimmed marker', async () => {
    const channel = await startAndCaptureChannel()

    act(() => {
      for (let seq = 0; seq < 2500; seq += 1) {
        channel.onmessage({
          stream: 'event',
          body: {
            id: 7,
            seq,
            droppedBefore: 0,
            kind: 'message',
            payload: { text: `line ${seq}` },
          },
        })
      }
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toContain('line 2499')
    expect(transcript.textContent).not.toContain('line 0')
    // The echoed prompt plus 2500 events is 2501 entries: the overflow K
    // is 501 (the prompt and lines 0-499), so the boundary sits between
    // line 499 (the last one evicted) and line 500 (the oldest survivor).
    expect(transcript.textContent).not.toContain('line 499')
    expect(transcript.textContent).toContain('line 500')
    // one marker row plus the 2000 surviving entry rows.
    expect(transcript.querySelectorAll('li').length).toBe(2001)
    expect(
      screen.getByText('showing the last 2000 entries; 501 earlier entries are not shown'),
    ).toBeTruthy()
  })

  it('keeps the drops that trimmed entries had reported in the trimmed line, and those of shown entries beside them', async () => {
    const channel = await startAndCaptureChannel()
    act(() => {
      for (let seq = 0; seq < 2_003; seq += 1) {
        channel.onmessage({
          stream: 'event',
          body: {
            id: 7,
            seq,
            droppedBefore: ({ 0: 5, 2: 2, 4: 9 } as Record<number, number>)[seq] ?? 0,
            kind: 'message',
            payload: { text: `line ${seq}` },
          },
        })
      }
    })
    const transcript = screen.getByLabelText('Agent transcript')
    // The prompt and lines 0 to 2 are trimmed, with the 5 and the 2; line 3 took nothing and line 4 still shows its 9.
    expect(transcript.querySelector('li')?.textContent).toBe(
      'showing the last 2000 entries; 4 earlier entries are not shown, and they had reported 7 frames dropped before them',
    )
    expect(transcript.textContent).toContain('9 frames dropped before this entry')

    // Trimming line 4 moves its 9 to the trimmed line: none is lost.
    act(() => {
      for (let seq = 2_003; seq < 2_005; seq += 1) {
        channel.onmessage({
          stream: 'event',
          body: { id: 7, seq, droppedBefore: 0, kind: 'message', payload: { text: `line ${seq}` } },
        })
      }
    })
    expect(transcript.querySelector('li')?.textContent).toBe(
      'showing the last 2000 entries; 6 earlier entries are not shown, and they had reported 16 frames dropped before them',
    )
  })

  it('shows the exact advisory scope badge text, and "sandbox" appears only inside it', async () => {
    await renderReady()

    const badge = screen.getByText('advisory scope — not a sandbox')
    expect(badge.textContent).toBe('advisory scope — not a sandbox')

    const sandboxMentions = Array.from(document.body.querySelectorAll('*')).filter(
      (el) => el.children.length === 0 && (el.textContent ?? '').includes('sandbox'),
    )
    expect(sandboxMentions).toEqual([badge])
  })

  it('shows the producer line', async () => {
    await renderReady()

    expect(screen.getByText('producer: unsigned (unknown)')).toBeTruthy()
  })

  it('disables Start and shows an inline message when the prompt exceeds 16 KiB', async () => {
    await renderReady()

    const promptInput = screen.getByLabelText('Prompt') as HTMLTextAreaElement
    fireEvent.change(promptInput, { target: { value: 'a'.repeat(16 * 1024 + 1) } })

    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      true,
    )
    expect(screen.getByTestId('agent-prompt-size-validation')).toBeTruthy()
  })

  it('re-enables Start once the prompt is brought back under the 16 KiB cap', async () => {
    await renderReady()

    const promptInput = screen.getByLabelText('Prompt') as HTMLTextAreaElement
    fireEvent.change(promptInput, { target: { value: 'a'.repeat(16 * 1024 + 1) } })
    fireEvent.change(promptInput, { target: { value: 'short prompt' } })

    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      false,
    )
    expect(screen.queryByTestId('agent-prompt-size-validation')).toBeNull()
  })

  it('shows the workspace display path after a successful pick', async () => {
    mockIPC(
      defaultHandlers((cmd) => {
        if (cmd === 'workspace_pick') return { displayPath: '/home/user/project', workArea: 'valid' }
        throw new Error(`unexpected command: ${cmd}`)
      }),
    )

    render(<AgentPanel />)
    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))

    await screen.findByText('/home/user/project')
    expect(screen.queryByRole('alert')).toBeNull()
  })

  // ADR-0005 sub-slice 1i follow-up: `DefinitionSection` owns its own
  // state and is mounted with no prop, so without a mechanism tying it to
  // the active workspace it never learns a pick happened. These two tests
  // use a raw `mockIPC` (not `defaultHandlers`) because they need
  // `definition_status` to answer differently across calls, and
  // `defaultHandlers` answers that command itself before an `onCommand`
  // override ever sees it.
  it("rescans the agent-definition section against the new workspace after a pick", async () => {
    let definitionCalls = 0
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return null
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/project-b', workArea: 'valid' }
      if (cmd === 'outbox_status') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'publications_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'recovery_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'adapters_list') return [SAMPLE_ADAPTER, PTY_ADAPTER]
      if (cmd === 'approvals_list') return [sampleApproval({ approvalId: '42' })]
      if (cmd === 'definition_status') {
        definitionCalls += 1
        // The 1st call is the quiet mount-time scan, made before any
        // workspace exists -- it fails the same way `outbox_status` does
        // with none picked yet.
        if (definitionCalls === 1) return Promise.reject(OUTBOX_NO_WORKSPACE)
        return { schema: 'omnifrons.definition-scan/1', root: '/workspace-b', ancestors: [], agents: [] }
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)
    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))

    await screen.findByText('/workspace-b')
    expect(definitionCalls).toBe(2)
  })

  it("replaces the agent-definition section's report, and drops a shown verification, when switching workspaces", async () => {
    let definitionCalls = 0
    let pickCalls = 0
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return null
      if (cmd === 'workspace_pick') {
        pickCalls += 1
        return pickCalls === 1
          ? { displayPath: '/home/user/project-a', workArea: 'valid' }
          : { displayPath: '/home/user/project-b', workArea: 'valid' }
      }
      if (cmd === 'outbox_status') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'publications_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'recovery_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'adapters_list') return [SAMPLE_ADAPTER, PTY_ADAPTER]
      if (cmd === 'approvals_list') return [sampleApproval({ approvalId: '42' })]
      if (cmd === 'definition_verify') {
        return {
          schema: 'omnifrons.definition-verify/1',
          agent: '/workspace-a',
          state: 'none',
          canonical: false,
          problems: [],
        }
      }
      if (cmd === 'definition_status') {
        definitionCalls += 1
        if (definitionCalls === 1) return Promise.reject(OUTBOX_NO_WORKSPACE)
        return {
          schema: 'omnifrons.definition-scan/1',
          root: definitionCalls === 2 ? '/workspace-a' : '/workspace-b',
          ancestors: [],
          agents: [],
        }
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)
    const pick = screen.getByRole('button', { name: 'Pick workspace' })

    fireEvent.click(pick)
    await screen.findByText('/workspace-a')

    fireEvent.click(screen.getByRole('button', { name: 'Verify .' }))
    await screen.findByLabelText('Verification')

    fireEvent.click(pick)
    await screen.findByText('/workspace-b')

    expect(screen.queryByText('/workspace-a')).toBeNull()
    expect(screen.queryByLabelText('Verification')).toBeNull()
  })

  it('shows a quiet status, without an alert, when the workspace pick is canceled', async () => {
    mockIPC(
      defaultHandlers((cmd) => {
        if (cmd === 'workspace_pick') {
          return Promise.reject({ code: 'no-workspace', message: 'no folder was selected' })
        }
        throw new Error(`unexpected command: ${cmd}`)
      }),
    )

    render(<AgentPanel />)
    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))

    await screen.findByText('No workspace selected')
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('renders the secret-shaped-env code when harness_spawn rejects with it', async () => {
    await renderReady((cmd) => {
      if (cmd === 'harness_spawn') {
        return Promise.reject({
          code: 'secret-shaped-env',
          message: 'the adapter declared an environment variable that looks secret-shaped',
        })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toContain('secret-shaped-env')
  })

  it('renders the workspace-unavailable code when harness_spawn rejects with it', async () => {
    await renderReady((cmd) => {
      if (cmd === 'harness_spawn') {
        return Promise.reject({
          code: 'workspace-unavailable',
          message: 'no workspace has been picked yet',
        })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toContain('workspace-unavailable')
  })

  it('shows a denial with the public "untrusted" wording for a revoked approval', async () => {
    await renderReady((cmd) => {
      if (cmd === 'harness_spawn') {
        return Promise.reject({
          code: 'revoked',
          message: 'the approval for this executable was revoked',
        })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toContain('untrusted')
    expect(banner.textContent).toContain('revoked')
  })

  it('no-ops after unmount: a frame delivered post-unmount throws nothing and logs no console.error', async () => {
    let channelRef: { onmessage: (frame: HarnessFrame) => void } | undefined
    mockIPC(
      defaultHandlers((cmd, args) => {
        if (cmd === 'harness_spawn') {
          channelRef = (args as { onFrame: { onmessage: (frame: HarnessFrame) => void } }).onFrame
          return 7
        }
        throw new Error(`unexpected command: ${cmd}`)
      }),
    )

    const { unmount } = render(<AgentPanel />)
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await waitFor(() => {
      expect(channelRef).toBeDefined()
    })
    await screen.findByText('running')
    if (!channelRef) throw new Error('harness_spawn was not called')

    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    unmount()

    expect(() => {
      channelRef!.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 99,
          droppedBefore: 0,
          kind: 'message',
          payload: { text: 'after unmount' },
        },
      })
    }).not.toThrow()

    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })

  it('the workspace-pick continuation no-ops after unmount', async () => {
    let pickCalled = false
    let resolvePick: (value: unknown) => void = () => {}
    mockIPC(
      defaultHandlers((cmd) => {
        if (cmd === 'workspace_pick') {
          pickCalled = true
          return new Promise((resolve) => {
            resolvePick = resolve
          })
        }
        throw new Error(`unexpected command: ${cmd}`)
      }),
    )

    const { unmount } = render(<AgentPanel />)
    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await waitFor(() => {
      expect(pickCalled).toBe(true)
    })
    unmount()

    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    resolvePick({ displayPath: '/home/user/project', workArea: 'valid' })
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })

  it('never renders the approval region inside HarnessPanel\'s output log, and no proposal block there either (RCS-001-R6)', async () => {
    mockIPC(defaultHandlers())

    render(
      <>
        <HarnessPanel />
        <AgentPanel />
        <ApprovalSurface />
      </>,
    )

    const region = await screen.findByRole('region', { name: 'Executable approval' })
    const outputLog = screen.getByLabelText('Output log')
    expect(outputLog.contains(region)).toBe(false)
    expect(outputLog.querySelector('[data-testid="tool-call-proposal"]')).toBeNull()
    expect(document.body.contains(region)).toBe(true)
  })

  it('never renders the ApprovalSurface region inside the AgentPanel transcript', async () => {
    mockIPC(defaultHandlers())

    render(
      <>
        <AgentPanel />
        <ApprovalSurface />
      </>,
    )

    const region = await screen.findByRole('region', { name: 'Executable approval' })
    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.contains(region)).toBe(false)
  })

  it('keeps a single active run: Start stays disabled once running', async () => {
    await startAndCaptureChannel()

    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      true,
    )
  })

  it('shows the killed badge after a mocked harness_stop resolves', async () => {
    const channel = await startAndCaptureChannel((cmd, args) => {
      if (cmd === 'harness_stop') {
        expect(args).toEqual({ id: 7, deadlineMs: 2000 })
        return { state: 'killed', code: null }
      }
      throw new Error(`unexpected command: ${cmd}`)
    })
    void channel

    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))

    await screen.findByText('killed')
  })

  it('lists only active approvals in the approval select', async () => {
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return null
      if (cmd === 'outbox_status') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'publications_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'adapters_list') return [SAMPLE_ADAPTER]
      if (cmd === 'approvals_list') {
        return [
          sampleApproval({ approvalId: '1', status: 'active' }),
          sampleApproval({ approvalId: '2', status: 'revoked', revokedAt: 600, presence: null }),
        ]
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)

    const approvalSelect = (await screen.findByLabelText('Approval')) as HTMLSelectElement
    await waitFor(() => {
      const values = Array.from(approvalSelect.options).map((option) => option.value)
      expect(values).toContain('1')
      expect(values).not.toContain('2')
    })
  })
})

type LiveChannel = { onmessage: (frame: HarnessFrame) => void }

/**
 * Renders the panel ready to start, with a `harness_spawn` mock that hands
 * out incrementing ids (7, 8, ...) and records every live Channel it
 * receives, so a test can drive more than one run and address each run's
 * own channel. `harness_stop` resolves `killed` unless `onCommand`
 * intercepts it first.
 */
async function renderMultiRun(
  onCommand?: (cmd: string, args: Record<string, unknown>) => unknown,
  adapterId = 'claude-code',
  options?: MockOptions,
): Promise<{ channels: LiveChannel[]; spawnCount: () => number }> {
  const channels: LiveChannel[] = []
  let nextId = 7
  await renderReady(
    (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channels.push((args as { onFrame: LiveChannel }).onFrame)
        const id = nextId
        nextId += 1
        return id
      }
      if (onCommand) return onCommand(cmd, args)
      if (cmd === 'harness_stop') return { state: 'killed', code: null }
      throw new Error(`unexpected command: ${cmd}`)
    },
    adapterId,
    options,
  )
  return { channels, spawnCount: () => channels.length }
}

describe('AgentPanel run identity (R1-001 / R3-001)', () => {
  it('ignores a frame carrying a foreign run id, event and state kinds alike: nothing appended, badge unchanged', async () => {
    const channel = await startAndCaptureChannel()

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 99,
          seq: 0,
          droppedBefore: 0,
          kind: 'message',
          payload: { text: 'foreign event' },
        },
      })
      channel.onmessage({
        stream: 'state',
        body: { id: 99, seq: 1, droppedBefore: 0, state: 'killed', code: null },
      })
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).not.toContain('foreign event')
    expect(screen.getByText('running')).toBeTruthy()
    expect(screen.queryByText('killed')).toBeNull()
    expect((screen.getByRole('button', { name: 'Stop' }) as HTMLButtonElement).disabled).toBe(
      false,
    )
  })

  it('once a second run has started, a trailing frame with the first run id is ignored while a frame with the new id is applied', async () => {
    const { channels } = await renderMultiRun()

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    expect(channels).toHaveLength(2)

    act(() => {
      channels[0]!.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 5,
          droppedBefore: 0,
          kind: 'message',
          payload: { text: 'late from run A' },
        },
      })
      channels[1]!.onmessage({
        stream: 'event',
        body: {
          id: 8,
          seq: 0,
          droppedBefore: 0,
          kind: 'message',
          payload: { text: 'fresh from run B' },
        },
      })
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).not.toContain('late from run A')
    expect(transcript.textContent).toContain('fresh from run B')
  })
})

describe('AgentPanel terminal state frame (R3-002)', () => {
  it('ends the run: Start re-enabled, Stop disabled, and a fresh Start spawns a new run', async () => {
    const { channels, spawnCount } = await renderMultiRun()

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')

    act(() => {
      channels[0]!.onmessage({
        stream: 'state',
        body: { id: 7, seq: 3, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })

    await screen.findByText('exited (code 0)')
    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      false,
    )
    expect((screen.getByRole('button', { name: 'Stop' }) as HTMLButtonElement).disabled).toBe(
      true,
    )

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    expect(spawnCount()).toBe(2)
  })

  it('shows the degraded marker for a state frame with nonzero droppedBefore (R3-003)', async () => {
    const channel = await startAndCaptureChannel()

    act(() => {
      channel.onmessage({
        stream: 'state',
        body: { id: 7, seq: 9, droppedBefore: 3, state: 'killed', code: null },
      })
    })

    expect(
      screen.getByText('3 frames dropped before this entry — degraded, restart to replay'),
    ).toBeTruthy()
  })
})

/**
 * Renders the panel ready to start, with a `harness_spawn` mock whose
 * promise stays pending until the test resolves it -- so frames can be
 * delivered on the live Channel *before* the panel learns the run's id.
 */
async function renderWithDeferredSpawn(): Promise<{
  channels: LiveChannel[]
  resolveSpawn: (id: number) => void
}> {
  const channels: LiveChannel[] = []
  let resolveSpawn: (id: number) => void = () => {}
  await renderReady((cmd, args) => {
    if (cmd === 'harness_spawn') {
      channels.push((args as { onFrame: LiveChannel }).onFrame)
      return new Promise<number>((resolve) => {
        resolveSpawn = resolve
      })
    }
    if (cmd === 'harness_stop') return { state: 'killed', code: null }
    throw new Error(`unexpected command: ${cmd}`)
  })
  return { channels, resolveSpawn: (id) => resolveSpawn(id) }
}

/** Resolves a deferred spawn and drains the resolve handler's microtasks plus one macrotask. */
async function settleSpawn(resolveSpawn: (id: number) => void, id: number): Promise<void> {
  await act(async () => {
    resolveSpawn(id)
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })
  })
}

/** Clicks Start and waits until the mocked `harness_spawn` has handed over run number `expectedRuns`'s Channel. */
async function clickStartAndAwaitChannel(
  channels: LiveChannel[],
  expectedRuns: number,
): Promise<void> {
  fireEvent.click(screen.getByRole('button', { name: 'Start' }))
  await waitFor(() => {
    expect(channels).toHaveLength(expectedRuns)
  })
}

describe('AgentPanel spawn generation: frames before harness_spawn resolves, and old channels', () => {
  it('applies a terminal state frame delivered before the spawn resolves: Start ends enabled, Stop disabled, state line in the transcript', async () => {
    const { channels, resolveSpawn } = await renderWithDeferredSpawn()

    await clickStartAndAwaitChannel(channels, 1)

    act(() => {
      channels[0]!.onmessage({
        stream: 'state',
        body: { id: 7, seq: 0, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })
    await settleSpawn(resolveSpawn, 7)

    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      false,
    )
    expect((screen.getByRole('button', { name: 'Stop' }) as HTMLButtonElement).disabled).toBe(
      true,
    )
    expect(screen.getByText('exited (code 0)')).toBeTruthy()
    expect(screen.queryByText('running')).toBeNull()
    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toContain('state: exited (code 0)')
    // The echoed prompt still precedes the run's own output.
    expect(transcript.textContent?.indexOf('you: do the thing')).toBeLessThan(
      transcript.textContent?.indexOf('state: exited (code 0)') ?? -1,
    )
  })

  it('applies a non-terminal frame delivered before the spawn resolves, then runs normally and still drops a foreign id once the id is known', async () => {
    const { channels, resolveSpawn } = await renderWithDeferredSpawn()

    await clickStartAndAwaitChannel(channels, 1)
    act(() => {
      channels[0]!.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 0,
          droppedBefore: 0,
          kind: 'message',
          payload: { text: 'early but ours' },
        },
      })
    })
    await settleSpawn(resolveSpawn, 7)

    expect(screen.getByText('running')).toBeTruthy()
    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      true,
    )
    expect((screen.getByRole('button', { name: 'Stop' }) as HTMLButtonElement).disabled).toBe(
      false,
    )

    act(() => {
      channels[0]!.onmessage({
        stream: 'event',
        body: {
          id: 99,
          seq: 1,
          droppedBefore: 0,
          kind: 'message',
          payload: { text: 'foreign after id known' },
        },
      })
      channels[0]!.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 1,
          droppedBefore: 0,
          kind: 'message',
          payload: { text: 'later and ours' },
        },
      })
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toContain('early but ours')
    expect(transcript.textContent).toContain('later and ours')
    expect(transcript.textContent).not.toContain('foreign after id known')
  })

  it('rejects a frame from a previous run\'s channel while the next spawn is still pending, even with the new id unknown', async () => {
    const { channels, resolveSpawn } = await renderWithDeferredSpawn()

    await clickStartAndAwaitChannel(channels, 1)
    await settleSpawn(resolveSpawn, 7)
    await screen.findByText('running')
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')

    await clickStartAndAwaitChannel(channels, 2)

    // Run A's channel speaks up while run B's id is still unknown: a
    // frame carrying A's own id, and one carrying the id B will get.
    act(() => {
      channels[0]!.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 9,
          droppedBefore: 0,
          kind: 'message',
          payload: { text: 'stale from run A' },
        },
      })
      channels[0]!.onmessage({
        stream: 'event',
        body: {
          id: 8,
          seq: 10,
          droppedBefore: 0,
          kind: 'message',
          payload: { text: 'stale channel, forged id' },
        },
      })
      channels[1]!.onmessage({
        stream: 'event',
        body: {
          id: 8,
          seq: 0,
          droppedBefore: 0,
          kind: 'message',
          payload: { text: 'early from run B' },
        },
      })
    })
    await settleSpawn(resolveSpawn, 8)

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).not.toContain('stale from run A')
    expect(transcript.textContent).not.toContain('stale channel, forged id')
    expect(transcript.textContent).toContain('early from run B')
    expect(screen.getByText('running')).toBeTruthy()
  })

  it('chained: an early terminal frame, then the spawn resolves, then a same-channel foreign id is dropped with the badge held, then the run id is applied', async () => {
    const { channels, resolveSpawn } = await renderWithDeferredSpawn()

    await clickStartAndAwaitChannel(channels, 1)
    act(() => {
      channels[0]!.onmessage({
        stream: 'state',
        body: { id: 7, seq: 0, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })
    await settleSpawn(resolveSpawn, 7)
    expect(screen.getByText('exited (code 0)')).toBeTruthy()
    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      false,
    )

    // The id became known only after the run had already ended: it must
    // still gate every later frame on this channel.
    act(() => {
      channels[0]!.onmessage({
        stream: 'event',
        body: {
          id: 99,
          seq: 1,
          droppedBefore: 0,
          kind: 'message',
          payload: { text: 'foreign after early end' },
        },
      })
      channels[0]!.onmessage({
        stream: 'state',
        body: { id: 99, seq: 2, droppedBefore: 0, state: 'orphan-risk/uncertain', code: null },
      })
    })
    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).not.toContain('foreign after early end')
    expect(screen.getByText('exited (code 0)')).toBeTruthy()
    expect(document.body.textContent).not.toContain('orphan-risk/uncertain')

    act(() => {
      channels[0]!.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 1,
          droppedBefore: 0,
          kind: 'message',
          payload: { text: 'trailing and ours' },
        },
      })
    })
    expect(transcript.textContent).toContain('trailing and ours')
    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      false,
    )
    expect((screen.getByRole('button', { name: 'Stop' }) as HTMLButtonElement).disabled).toBe(
      true,
    )
  })
})

describe('AgentPanel run id after the run ends (R1-011 / R3-011)', () => {
  /** Delivers, on `channel`, a foreign-id event, a foreign-id state frame, and a trailing event carrying the run's own id. */
  function deliverForeignThenOwn(channel: LiveChannel) {
    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 99,
          seq: 4,
          droppedBefore: 0,
          kind: 'message',
          payload: { text: 'foreign after end' },
        },
      })
      channel.onmessage({
        stream: 'state',
        body: { id: 99, seq: 5, droppedBefore: 0, state: 'orphan-risk/uncertain', code: null },
      })
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 4,
          droppedBefore: 0,
          kind: 'message',
          payload: { text: 'trailing and ours' },
        },
      })
    })
  }

  it('after a terminal state frame, a same-channel foreign-id frame is dropped and the badge holds, while a trailing frame with the run id is applied', async () => {
    const channel = await startAndCaptureChannel()
    act(() => {
      channel.onmessage({
        stream: 'state',
        body: { id: 7, seq: 3, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })
    await screen.findByText('exited (code 0)')

    deliverForeignThenOwn(channel)

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).not.toContain('foreign after end')
    expect(transcript.textContent).toContain('trailing and ours')
    expect(screen.getByText('exited (code 0)')).toBeTruthy()
    expect(screen.queryByText('orphan-risk/uncertain')).toBeNull()
    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      false,
    )
  })

  it('after a successful Stop, a same-channel foreign-id frame is dropped and the badge holds, while a trailing frame with the run id is applied', async () => {
    const channel = await startAndCaptureChannel((cmd) => {
      if (cmd === 'harness_stop') return { state: 'killed', code: null }
      throw new Error(`unexpected command: ${cmd}`)
    })
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')

    deliverForeignThenOwn(channel)

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).not.toContain('foreign after end')
    expect(transcript.textContent).toContain('trailing and ours')
    expect(screen.getByText('killed')).toBeTruthy()
    expect(screen.queryByText('orphan-risk/uncertain')).toBeNull()
    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      false,
    )
  })
})

describe('AgentPanel rejected spawn and the echoed prompt (R1-012 / R3-012)', () => {
  const SPAWN_FAILED = { code: 'spawn-failed', message: 'failed to start the requested process' }

  it('withdraws the echoed prompt when harness_spawn rejects', async () => {
    await renderReady((cmd) => {
      if (cmd === 'harness_spawn') return Promise.reject(SPAWN_FAILED)
      throw new Error(`unexpected command: ${cmd}`)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByRole('alert')

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).not.toContain('you: do the thing')
    expect(transcript.querySelectorAll('li').length).toBe(0)
  })

  it('a rejection followed by a retry echoes the prompt once and logs no console.error (no duplicate key)', async () => {
    let spawnCount = 0
    await renderReady((cmd) => {
      if (cmd === 'harness_spawn') {
        spawnCount += 1
        if (spawnCount === 1) return Promise.reject(SPAWN_FAILED)
        return 7
      }
      throw new Error(`unexpected command: ${cmd}`)
    })
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByRole('alert')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')

    expect(spawnCount).toBe(2)
    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toBe('you: do the thing')
    expect(transcript.querySelectorAll('li').length).toBe(1)
    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })

  it("shows the previous run's transcript again when the next Start is refused", async () => {
    let spawnCount = 0
    let channelRef: LiveChannel | undefined
    await renderReady((cmd, args) => {
      if (cmd === 'harness_spawn') {
        spawnCount += 1
        if (spawnCount === 1) {
          channelRef = (args as { onFrame: LiveChannel }).onFrame
          return 7
        }
        return Promise.reject(SPAWN_FAILED)
      }
      throw new Error(`unexpected command: ${cmd}`)
    })
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    if (!channelRef) throw new Error('harness_spawn was not called')
    act(() => {
      channelRef!.onmessage({
        stream: 'event',
        body: { id: 7, seq: 0, droppedBefore: 0, kind: 'message', payload: { text: 'previous output' } },
      })
      channelRef!.onmessage({
        stream: 'state',
        body: { id: 7, seq: 1, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })
    await screen.findByText('exited (code 0)')
    const transcript = screen.getByLabelText('Agent transcript')
    const left = transcript.textContent
    expect(left).toContain('previous output')

    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'try again' } })
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByRole('alert')

    expect(spawnCount).toBe(2)
    expect(transcript.textContent).toBe(left)
    expect(transcript.textContent).not.toContain('you: try again')
  })

  /**
   * Runs one run (id 7) to a confirmed Stop, its channel kept open, with a
   * second `harness_spawn` held until the test rejects it. Returns the
   * stopped run's channel, the transcript it left, and the rejection.
   */
  async function stopRunThenHoldNextSpawn(): Promise<{
    channel: LiveChannel
    left: string
    rejectNext: (reason: unknown) => void
  }> {
    const channels: LiveChannel[] = []
    let rejectNext: (reason: unknown) => void = () => {}
    await renderReady((cmd, args) => {
      if (cmd === 'harness_spawn') {
        channels.push((args as { onFrame: LiveChannel }).onFrame)
        if (channels.length === 1) return 7
        return new Promise<number>((_resolve, reject) => {
          rejectNext = reject
        })
      }
      if (cmd === 'harness_stop') return { state: 'killed', code: null }
      throw new Error(`unexpected command: ${cmd}`)
    })
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    const channel = channels[0]
    if (!channel) throw new Error('harness_spawn was not called')
    act(() => {
      channel.onmessage({
        stream: 'event',
        body: { id: 7, seq: 0, droppedBefore: 0, kind: 'message', payload: { text: 'previous output' } },
      })
    })
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')
    const left = screen.getByLabelText('Agent transcript').textContent ?? ''
    expect(left).toBe('you: do the thingprevious output')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'try again' } })
    return { channel, left, rejectNext: (reason) => rejectNext(reason) }
  }

  /** The stopped run's trailing line and its own terminal frame, which a Stop's answer can beat. */
  function deliverStoppedRunTail(channel: LiveChannel, text: string): void {
    channel.onmessage({
      stream: 'event',
      body: { id: 7, seq: 1, droppedBefore: 0, kind: 'message', payload: { text } },
    })
    channel.onmessage({
      stream: 'state',
      body: { id: 7, seq: 2, droppedBefore: 0, state: 'killed', code: null },
    })
  }

  async function rejectHeldSpawn(rejectNext: (reason: unknown) => void): Promise<void> {
    await act(async () => {
      rejectNext(SPAWN_FAILED)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    await screen.findByRole('alert')
  }

  it("keeps the previous run's frames queued in the click's own tick when the next Start is refused", async () => {
    const { channel, left, rejectNext } = await stopRunThenHoldNextSpawn()
    const start = screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement
    expect(start.disabled).toBe(false)

    // One tick: the stopped run's tail is queued, not yet rendered, when
    // the click lands, so the click's own render does not hold it.
    act(() => {
      deliverStoppedRunTail(channel, 'queued output')
      start.click()
    })
    await rejectHeldSpawn(rejectNext)

    expect(screen.getByLabelText('Agent transcript').textContent).toBe(
      `${left}queued outputstate: killed`,
    )
  })

  it("keeps the previous run's frames that arrive after the click when the next Start is refused, never showing them under the launch in flight", async () => {
    const { channel, left, rejectNext } = await stopRunThenHoldNextSpawn()
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toBe('you: try again')

    act(() => {
      deliverStoppedRunTail(channel, 'late output')
    })
    // The launch in flight shows only its own echoed prompt; the badge
    // still names the stopped run's end.
    expect(transcript.textContent).toBe('you: try again')
    expect(screen.getByText('killed')).toBeTruthy()

    await rejectHeldSpawn(rejectNext)

    expect(transcript.textContent).toBe(`${left}late outputstate: killed`)
    expect(screen.getByText('killed')).toBeTruthy()
    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(false)
  })

  it("shows the restored run's frames that arrive after the refusal, and keeps them when the next Start is refused too (S8)", async () => {
    const { channel, left, rejectNext } = await stopRunThenHoldNextSpawn()
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await rejectHeldSpawn(rejectNext)
    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toBe(left)

    // The stopped run is the one on screen again: its tail, delivered
    // before any other click, reaches its transcript. Transcript only: the
    // badge already names the run's end.
    act(() => {
      deliverStoppedRunTail(channel, 'output after the refusal')
    })
    const restored = `${left}output after the refusalstate: killed`
    expect(transcript.textContent).toBe(restored)
    expect(screen.getByText('killed')).toBeTruthy()

    // The next launch keeps that transcript aside as it now stands.
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    expect(transcript.textContent).toBe('you: try again')
    await rejectHeldSpawn(rejectNext)

    expect(transcript.textContent).toBe(restored)
  })

  it("never shows the stopped run's frames once the next launch is accepted, nor after that run's own next Start is refused (S8)", async () => {
    const channels: LiveChannel[] = []
    await renderReady((cmd, args) => {
      if (cmd === 'harness_spawn') {
        channels.push((args as { onFrame: LiveChannel }).onFrame)
        if (channels.length === 1) return 7
        if (channels.length === 2) return 8
        return Promise.reject(SPAWN_FAILED)
      }
      if (cmd === 'harness_stop') return { state: 'killed', code: null }
      throw new Error(`unexpected command: ${cmd}`)
    })
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    const stopped = channels[0]
    if (!stopped) throw new Error('harness_spawn was not called')
    act(() => {
      stopped.onmessage({
        stream: 'event',
        body: { id: 7, seq: 0, droppedBefore: 0, kind: 'message', payload: { text: 'previous output' } },
      })
    })
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'try again' } })
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toBe('you: try again')

    // The accepted run replaced the stopped one: what that run prints now
    // has no screen to reach.
    act(() => {
      deliverStoppedRunTail(stopped, 'late output')
    })
    expect(transcript.textContent).toBe('you: try again')

    const accepted = channels[1]
    if (!accepted) throw new Error('the second harness_spawn was not called')
    act(() => {
      accepted.onmessage({
        stream: 'event',
        body: { id: 8, seq: 0, droppedBefore: 0, kind: 'message', payload: { text: 'accepted output' } },
      })
      accepted.onmessage({
        stream: 'state',
        body: { id: 8, seq: 1, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })
    await screen.findByText('exited (code 0)')
    const acceptedTranscript = transcript.textContent ?? ''
    expect(acceptedTranscript).toContain('accepted output')

    // The accepted run's next Start is refused: its own transcript comes
    // back, and the stopped run's frames, then and later, stay off it.
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByRole('alert')
    expect(channels).toHaveLength(3)
    expect(transcript.textContent).toBe(acceptedTranscript)
    act(() => {
      stopped.onmessage({
        stream: 'event',
        body: { id: 7, seq: 3, droppedBefore: 0, kind: 'message', payload: { text: 'later still' } },
      })
    })

    expect(transcript.textContent).toBe(acceptedTranscript)
    expect(transcript.textContent).not.toContain('late output')
    expect(transcript.textContent).not.toContain('later still')
  })

  it('keeps a frame that arrived on the current channel before the rejection, withdrawing only the echoed prompt', async () => {
    let channelRef: LiveChannel | undefined
    let rejectSpawn: (reason: unknown) => void = () => {}
    await renderReady((cmd, args) => {
      if (cmd === 'harness_spawn') {
        channelRef = (args as { onFrame: LiveChannel }).onFrame
        return new Promise<number>((_resolve, reject) => {
          rejectSpawn = reject
        })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await waitFor(() => {
      expect(channelRef).toBeDefined()
    })
    if (!channelRef) throw new Error('harness_spawn was not called')
    act(() => {
      channelRef!.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 0,
          droppedBefore: 0,
          kind: 'diagnostic',
          payload: { text: 'spawn diagnostics' },
        },
      })
    })
    await act(async () => {
      rejectSpawn(SPAWN_FAILED)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    await screen.findByRole('alert')

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toContain('diagnostic: spawn diagnostics')
    expect(transcript.textContent).not.toContain('you: do the thing')
    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      false,
    )
  })
})

describe('AgentPanel catalogue codes with fixed copy (R3-013)', () => {
  const STRAY_DETAIL = { recordedSha256Short: 'aaaaaaaa', observedSha256Short: 'bbbbbbbb' }

  it('renders unknown-adapter as a plain catalogue code with its message, no "untrusted" and no detail', async () => {
    await renderReady((cmd) => {
      if (cmd === 'harness_spawn') {
        return Promise.reject({
          code: 'unknown-adapter',
          message: 'the requested adapter is not a built-in adapter',
          detail: STRAY_DETAIL,
        })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('unknown-adapter: the requested adapter is not a built-in adapter')
    expect(banner.textContent).not.toContain('untrusted')
    expect(banner.textContent).not.toContain('aaaaaaaa')
    expect(banner.textContent).not.toContain('bbbbbbbb')
  })

  it('renders prompt-too-large as a plain catalogue code with its message, no "untrusted" and no detail', async () => {
    await renderReady((cmd) => {
      if (cmd === 'harness_spawn') {
        return Promise.reject({
          code: 'prompt-too-large',
          message: 'the prompt exceeds the 16 KiB size limit',
          detail: STRAY_DETAIL,
        })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('prompt-too-large: the prompt exceeds the 16 KiB size limit')
    expect(banner.textContent).not.toContain('untrusted')
    expect(banner.textContent).not.toContain('aaaaaaaa')
    expect(banner.textContent).not.toContain('bbbbbbbb')
  })
})

describe('AgentPanel prompt byte cap (R3-004)', () => {
  it('keeps Start enabled at exactly 16384 bytes and the spawn payload carries the full prompt', async () => {
    let capturedPrompt: string | undefined
    await renderReady((cmd, args) => {
      if (cmd === 'harness_spawn') {
        capturedPrompt = (args.kind as { prompt: string }).prompt
        return 7
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const prompt = 'a'.repeat(PROMPT_MAX_BYTES)
    expect(new TextEncoder().encode(prompt).length).toBe(16384)
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: prompt } })

    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      false,
    )
    expect(screen.queryByTestId('agent-prompt-size-validation')).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')

    expect(capturedPrompt).toBe(prompt)
    expect(new TextEncoder().encode(capturedPrompt!).length).toBe(16384)
  })

  it('disables Start at 16385 bytes and never spawns', async () => {
    let spawnCount = 0
    await renderReady((cmd) => {
      if (cmd === 'harness_spawn') {
        spawnCount += 1
        return 7
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const prompt = 'a'.repeat(PROMPT_MAX_BYTES + 1)
    expect(new TextEncoder().encode(prompt).length).toBe(16385)
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: prompt } })

    const startButton = screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement
    expect(startButton.disabled).toBe(true)
    expect(screen.getByTestId('agent-prompt-size-validation').textContent).toContain(
      '16385 bytes',
    )

    fireEvent.click(startButton)
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })
    expect(spawnCount).toBe(0)
  })

  it('measures the cap in UTF-8 bytes, not code units: 6000 three-byte characters disable Start', async () => {
    let spawnCount = 0
    await renderReady((cmd) => {
      if (cmd === 'harness_spawn') {
        spawnCount += 1
        return 7
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    // U+20AC (euro sign) is one UTF-16 code unit but three UTF-8 bytes.
    const prompt = '€'.repeat(6000)
    expect(prompt.length).toBe(6000)
    expect(prompt.length).toBeLessThan(PROMPT_MAX_BYTES)
    expect(new TextEncoder().encode(prompt).length).toBe(18000)
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: prompt } })

    const startButton = screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement
    expect(startButton.disabled).toBe(true)
    expect(screen.getByTestId('agent-prompt-size-validation').textContent).toContain(
      '18000 bytes',
    )

    fireEvent.click(startButton)
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })
    expect(spawnCount).toBe(0)
  })
})

describe('AgentPanel executable approval id above Number.MAX_SAFE_INTEGER (fix/approval-id-ipc-string)', () => {
  it('carries an approval id above Number.MAX_SAFE_INTEGER unchanged from approvals_list, through selecting it here, into the harness_spawn launch request', async () => {
    // The wire form `ApprovalIdDto` now uses: 16 lowercase hex characters,
    // the value 16973651968280921777 in hex -- an id this far above
    // `Number.MAX_SAFE_INTEGER` (2**53 - 1) is exactly what a bare-number
    // encoding silently rounded, denying every real launch under it.
    const bigApprovalId = 'eb8e8688ee7e86b1'
    let capturedApprovalId: unknown

    mockIPC((cmd, args) => {
      if (cmd === 'workspace_current') return null
      if (cmd === 'outbox_status') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'publications_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'recovery_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'adapters_list') return [SAMPLE_ADAPTER, PTY_ADAPTER]
      if (cmd === 'approvals_list') return [sampleApproval({ approvalId: bigApprovalId })]
      if (cmd === 'harness_spawn') {
        capturedApprovalId = (args as { kind: { approvalId: unknown } }).kind.approvalId
        return 7
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', bigApprovalId)
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')

    expect(capturedApprovalId).toBe(bigApprovalId)
  })
})

describe('AgentPanel unexpected fallback (R3-005)', () => {
  const LEAKY_MESSAGE = 'boom: /home/someone/secret/path'

  it('shows only "unexpected error" when harness_spawn rejects with a plain Error, never its message', async () => {
    await renderReady((cmd) => {
      if (cmd === 'harness_spawn') return Promise.reject(new Error(LEAKY_MESSAGE))
      throw new Error(`unexpected command: ${cmd}`)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('unexpected error')
    expect(document.body.textContent).not.toContain(LEAKY_MESSAGE)
  })

  it('shows only "unexpected error" when harness_spawn rejects with a plain non-ShellError object', async () => {
    await renderReady((cmd) => {
      if (cmd === 'harness_spawn') return Promise.reject({ reason: LEAKY_MESSAGE })
      throw new Error(`unexpected command: ${cmd}`)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('unexpected error')
    expect(document.body.textContent).not.toContain(LEAKY_MESSAGE)
  })

  it('shows only "unexpected error" when the mount-time adapters_list rejects with a plain Error', async () => {
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return null
      if (cmd === 'outbox_status') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'publications_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'adapters_list') return Promise.reject(new Error(LEAKY_MESSAGE))
      if (cmd === 'approvals_list') return [sampleApproval()]
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('unexpected error')
    expect(document.body.textContent).not.toContain(LEAKY_MESSAGE)
  })
})

describe('AgentPanel failure paths (R3-006)', () => {
  it('workspace_current rejecting with a ShellError shows the banner and leaves the panel usable', async () => {
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') {
        return Promise.reject({ code: 'invalid-request', message: 'bad request' })
      }
      if (cmd === 'outbox_status') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'publications_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'adapters_list') return [SAMPLE_ADAPTER]
      if (cmd === 'approvals_list') return [sampleApproval({ approvalId: '42' })]
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('invalid-request: bad request')

    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'still usable' } })
    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      false,
    )
    expect(
      (screen.getByRole('button', { name: 'Pick workspace' }) as HTMLButtonElement).disabled,
    ).toBe(false)
  })

  it('adapters_list rejecting with a ShellError shows the banner and leaves the panel usable', async () => {
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return null
      if (cmd === 'outbox_status') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'publications_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'adapters_list') {
        return Promise.reject({ code: 'invalid-request', message: 'adapter catalog unavailable' })
      }
      if (cmd === 'approvals_list') return [sampleApproval({ approvalId: '42' })]
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('invalid-request: adapter catalog unavailable')

    const approvalSelect = (await screen.findByLabelText('Approval')) as HTMLSelectElement
    await waitFor(() => {
      expect(Array.from(approvalSelect.options).map((option) => option.value)).toContain('42')
    })
    expect(
      (screen.getByRole('button', { name: 'Pick workspace' }) as HTMLButtonElement).disabled,
    ).toBe(false)
  })

  it('approvals_list rejecting with approval-store-unavailable shows the banner and leaves the panel usable', async () => {
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return null
      if (cmd === 'outbox_status') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'publications_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'adapters_list') return [SAMPLE_ADAPTER]
      if (cmd === 'approvals_list') {
        return Promise.reject({
          code: 'approval-store-unavailable',
          message: 'the approval store could not be opened',
        })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe(
      'approval-store-unavailable: the approval store could not be opened',
    )

    const adapterSelect = (await screen.findByLabelText('Adapter')) as HTMLSelectElement
    await waitFor(() => {
      expect(Array.from(adapterSelect.options).map((option) => option.value)).toContain(
        'claude-code',
      )
    })
    expect(
      (screen.getByRole('button', { name: 'Pick workspace' }) as HTMLButtonElement).disabled,
    ).toBe(false)
  })

  it('harness_stop rejecting keeps the run active: banner shown, Stop still enabled, Start still disabled, frames still applied', async () => {
    const channel = await startAndCaptureChannel((cmd) => {
      if (cmd === 'harness_stop') {
        return Promise.reject({ code: 'invalid-request', message: 'stop was rejected' })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('invalid-request: stop was rejected')
    expect(screen.getByText('running')).toBeTruthy()
    expect((screen.getByRole('button', { name: 'Stop' }) as HTMLButtonElement).disabled).toBe(
      false,
    )
    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      true,
    )

    // The run's own frames keep applying: the active id was not cleared.
    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 1,
          droppedBefore: 0,
          kind: 'message',
          payload: { text: 'still streaming' },
        },
      })
    })
    expect(screen.getByLabelText('Agent transcript').textContent).toContain('still streaming')
  })
})

describe('AgentPanel control stripping per harness string (R3-008)', () => {
  const esc = String.fromCharCode(0x1b)

  it('strips control bytes from a state observation key, value, and subtype, and keeps a <b> tag literal', async () => {
    const channel = await startAndCaptureChannel()

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 0,
          droppedBefore: 0,
          kind: 'state',
          payload: {
            phase: 'finished',
            subtype: `succ${esc}ess`,
            observations: [{ key: `cw${esc}d`, value: `<b>/wo${esc}rk</b>` }],
          },
        },
      })
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.querySelector('b')).toBeNull()
    expect(transcript.textContent).toContain('finished, success, cwd: <b>/work</b>')
    expect(transcript.textContent).not.toContain(esc)
  })

  it('strips control bytes from a diagnostic text and keeps a <b> tag literal', async () => {
    const channel = await startAndCaptureChannel()

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 0,
          droppedBefore: 0,
          kind: 'diagnostic',
          payload: { text: `warn${esc}ing <b>x</b>` },
        },
      })
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.querySelector('b')).toBeNull()
    expect(transcript.textContent).toContain('diagnostic: warning <b>x</b>')
    expect(transcript.textContent).not.toContain(esc)
  })

  it('strips control bytes from a tool-call name and argumentsText and keeps a <b> tag literal', async () => {
    const channel = await startAndCaptureChannel()

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 0,
          droppedBefore: 0,
          kind: 'tool-call',
          payload: {
            name: `write${esc}_file<b>`,
            argumentsText: `{"path":"<b>no${esc}tes.md</b>"}`,
          },
        },
      })
    })

    const proposal = screen.getByTestId('tool-call-proposal')
    expect(proposal.querySelector('b')).toBeNull()
    expect(proposal.textContent).toContain('write_file<b>')
    expect(proposal.textContent).toContain('{"path":"<b>notes.md</b>"}')
    expect(proposal.textContent).not.toContain(esc)
  })

  it('strips control bytes from an adapter displayName and notes and keeps a <b> tag literal', async () => {
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return null
      if (cmd === 'outbox_status') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'publications_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'adapters_list') {
        return [
          {
            ...SAMPLE_ADAPTER,
            displayName: `Claude${esc} <b>Code</b>`,
            notes: `harness${esc}-owned <b>notes</b>`,
          },
        ]
      }
      if (cmd === 'approvals_list') return [sampleApproval()]
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)

    const adapterSelect = (await screen.findByLabelText('Adapter')) as HTMLSelectElement
    await waitFor(() => {
      expect(Array.from(adapterSelect.options).map((option) => option.value)).toContain(
        'claude-code',
      )
    })
    const option = Array.from(adapterSelect.options).find(
      (candidate) => candidate.value === 'claude-code',
    )
    expect(option?.textContent).toBe('Claude <b>Code</b>')
    expect(adapterSelect.querySelector('b')).toBeNull()

    fireEvent.change(adapterSelect, { target: { value: 'claude-code' } })
    const notes = await screen.findByText('harness-owned <b>notes</b>')
    expect(notes.querySelector('b')).toBeNull()
    expect(document.body.textContent).not.toContain(esc)
  })

  it('strips control bytes from the approval option label and keeps a <b> tag literal', async () => {
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return null
      if (cmd === 'outbox_status') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'publications_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'adapters_list') return [SAMPLE_ADAPTER]
      if (cmd === 'approvals_list') {
        return [
          sampleApproval({
            approvalId: '42',
            evidence: { ...SAMPLE_EVIDENCE, canonicalPath: `/opt/tool${esc}/<b>app</b>` },
          }),
        ]
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)

    const approvalSelect = (await screen.findByLabelText('Approval')) as HTMLSelectElement
    await waitFor(() => {
      expect(Array.from(approvalSelect.options).map((option) => option.value)).toContain('42')
    })
    const option = Array.from(approvalSelect.options).find((candidate) => candidate.value === '42')
    expect(option?.textContent).toBe('/opt/tool/<b>app</b>')
    expect(approvalSelect.querySelector('b')).toBeNull()
    expect(document.body.textContent).not.toContain(esc)
  })
})

describe('AgentPanel double-click before spawn resolves (R3-010)', () => {
  it('disables Start while a spawn is pending, and a second click does not spawn twice', async () => {
    let spawnCount = 0
    let resolveSpawn: (id: number) => void = () => {}
    await renderReady((cmd) => {
      if (cmd === 'harness_spawn') {
        spawnCount += 1
        return new Promise<number>((resolve) => {
          resolveSpawn = resolve
        })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })
    const startButton = screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement

    fireEvent.click(startButton)
    expect(startButton.disabled).toBe(true)

    fireEvent.click(startButton)
    await waitFor(() => {
      expect(spawnCount).toBe(1)
    })

    await act(async () => {
      resolveSpawn(7)
      await Promise.resolve()
    })
    await screen.findByText('running')

    // One active run per panel: Start stays disabled once running, not
    // just while the spawn itself is pending.
    expect(startButton.disabled).toBe(true)
  })
})

// -- Slice 4: the pty-cli adapter's transport disclosure and the three
// terminal event kinds (`docs/spike-log.md` § Slice 4) --

const PTY_DISCLOSURE = 'transport: pty — degraded fallback; plain text, layout controls dropped'

/** Leaf elements anywhere in the document whose text contains `needle`. */
function leavesContaining(needle: string): Element[] {
  return Array.from(document.body.querySelectorAll('*')).filter(
    (el) => el.children.length === 0 && (el.textContent ?? '').includes(needle),
  )
}

/** Delivers one `terminal-text` event carrying `text` on `channel`, as run 7's frame `seq`. */
function deliverTerminalText(
  channel: { onmessage: (frame: HarnessFrame) => void },
  text: string,
  seq = 0,
) {
  act(() => {
    channel.onmessage({
      stream: 'event',
      body: { id: 7, seq, droppedBefore: 0, kind: 'terminal-text', payload: { text } },
    })
  })
}

/** The rendered lines of the single `terminal-text` entry in the transcript, as text. */
function terminalLines(): string[] {
  const transcript = screen.getByLabelText('Agent transcript')
  const entries = transcript.querySelectorAll('[data-testid="terminal-text"]')
  expect(entries.length).toBe(1)
  return Array.from(entries[0]!.querySelectorAll('[data-testid="terminal-line"]')).map(
    (line) => line.textContent ?? '',
  )
}

describe('AgentPanel pty transport disclosure (slice 4)', () => {
  it('shows the fixed transport disclosure line once the selected adapter\'s transportClass is pty, and "pty" appears nowhere else in the panel', async () => {
    await renderReady(undefined, 'pty-cli')

    const disclosure = screen.getByTestId('agent-transport-disclosure')
    expect(disclosure.textContent).toBe(PTY_DISCLOSURE)
    expect(leavesContaining('pty')).toEqual([disclosure])
  })

  it('never shows the transport disclosure for a non-pty adapter, and removes it when the selection moves off pty-cli', async () => {
    await renderReady()
    expect(screen.queryByTestId('agent-transport-disclosure')).toBeNull()
    expect(document.body.textContent).not.toContain('transport: pty')

    await selectOption('Adapter', 'pty-cli')
    expect(screen.getByTestId('agent-transport-disclosure').textContent).toBe(PTY_DISCLOSURE)

    await selectOption('Adapter', 'claude-code')
    expect(screen.queryByTestId('agent-transport-disclosure')).toBeNull()
    expect(document.body.textContent).not.toContain('transport: pty')
  })
})

describe('AgentPanel terminal-text (slice 4)', () => {
  it('renders one transcript entry per terminal-text event, one line per newline-separated segment, a trailing newline adding no empty line', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    deliverTerminalText(channel, 'first\nsecond\n')

    // Two separate line elements, each holding exactly one segment: the
    // newline was split before PlainTextLine, never stripped inside it (a
    // single span would read "firstsecond"). Asserted per element rather
    // than on `textContent`, which concatenates adjacent blocks unseparated.
    expect(terminalLines()).toEqual(['first', 'second'])
    const transcript = screen.getByLabelText('Agent transcript')
    // The echoed prompt row plus exactly one row for the event.
    expect(transcript.querySelectorAll('li').length).toBe(2)
  })

  it('renders a terminal-text with no newline (a continued chunk) as exactly one line', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    deliverTerminalText(channel, 'partial')

    expect(terminalLines()).toEqual(['partial'])
  })

  it('keeps an interior empty line: "a\\n\\nb\\n" renders three lines with the middle one empty', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    deliverTerminalText(channel, 'a\n\nb\n')

    expect(terminalLines()).toEqual(['a', '', 'b'])
  })

  it('labels the entry visually as terminal output, plain text', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    deliverTerminalText(channel, 'hello\n')

    const entry = screen.getByLabelText('Agent transcript').querySelector(
      '[data-testid="terminal-text"]',
    )
    expect(entry?.textContent).toContain('terminal output, plain text')
  })

  it('renders two terminal-text events as two separate entries, in order', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    deliverTerminalText(channel, 'one\n', 0)
    deliverTerminalText(channel, 'two\n', 1)

    const transcript = screen.getByLabelText('Agent transcript')
    const entries = transcript.querySelectorAll('[data-testid="terminal-text"]')
    expect(entries.length).toBe(2)
    expect(entries[0]?.textContent).toContain('one')
    expect(entries[1]?.textContent).toContain('two')
    expect(transcript.textContent?.indexOf('one')).toBeLessThan(
      transcript.textContent?.indexOf('two') ?? -1,
    )
  })
})

describe('AgentPanel terminal-action (slice 4)', () => {
  // The title test sets `document.title` as its oracle; restore whatever
  // was there so no later test inherits it (slice 4 review, R3-007).
  let previousTitle = ''
  beforeEach(() => {
    previousTitle = document.title
  })
  afterEach(() => {
    document.title = previousTitle
  })

  it('renders a title action as a "title:" transcript line and never touches document.title, the header, or anything outside the transcript', async () => {
    document.title = 'Omnifrons test'
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 9,
          droppedBefore: 0,
          kind: 'terminal-action',
          payload: { action: 'title', text: 'build ok' },
        },
      })
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toContain('title: build ok')
    expect(document.title).toBe('Omnifrons test')
    expect(document.head.textContent).not.toContain('build ok')
    const outside = leavesContaining('build ok').filter((el) => !transcript.contains(el))
    expect(outside).toEqual([])
    expect(screen.getByRole('heading', { name: 'Agent' }).textContent).toBe('Agent')
  })

  it('renders a notification action as a "notification:" transcript line, calling no Notification API, no IPC, and moving no focus', async () => {
    const notificationCtor = vi.fn()
    const requestPermission = vi.fn()
    Object.assign(notificationCtor, { requestPermission })
    vi.stubGlobal('Notification', notificationCtor)
    try {
      let invokeCount = 0
      let channelRef: { onmessage: (frame: HarnessFrame) => void } | undefined
      const handlers = defaultHandlers((cmd, args) => {
        if (cmd === 'harness_spawn') {
          channelRef = (args as { onFrame: { onmessage: (frame: HarnessFrame) => void } }).onFrame
          return 7
        }
        throw new Error(`unexpected command: ${cmd}`)
      })
      mockIPC((cmd, args) => {
        invokeCount += 1
        return handlers(cmd, args)
      })

      render(<AgentPanel />)
      await selectOption('Adapter', 'pty-cli')
      await selectOption('Approval', '42')
      fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
      fireEvent.click(screen.getByRole('button', { name: 'Start' }))
      await waitFor(() => {
        expect(channelRef).toBeDefined()
      })
      await screen.findByText('running')
      if (!channelRef) throw new Error('harness_spawn was not called')

      const focusedBefore = document.activeElement
      const invokesBefore = invokeCount
      act(() => {
        channelRef!.onmessage({
          stream: 'event',
          body: {
            id: 7,
            seq: 10,
            droppedBefore: 2,
            kind: 'terminal-action',
            payload: { action: 'notification', text: 'done' },
          },
        })
      })
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })

      const transcript = screen.getByLabelText('Agent transcript')
      expect(transcript.textContent).toContain('notification: done')
      expect(
        screen.getByText('2 frames dropped before this entry — degraded, restart to replay'),
      ).toBeTruthy()
      expect(notificationCtor).not.toHaveBeenCalled()
      expect(requestPermission).not.toHaveBeenCalled()
      expect(invokeCount).toBe(invokesBefore)
      expect(document.activeElement).toBe(focusedBefore)
    } finally {
      vi.unstubAllGlobals()
    }
  })
})

describe('AgentPanel terminal-drops (slice 4)', () => {
  it('renders a degraded marker line with all seven counts in the fixed order', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 11,
          droppedBefore: 0,
          kind: 'terminal-drops',
          payload: {
            layout: 21,
            hyperlink: 2,
            clipboard: 2,
            fileTransfer: 3,
            string: 3,
            unknown: 1,
            malformed: 3,
          },
        },
      })
    })

    const marker = screen.getByText(
      'dropped terminal controls: layout 21, hyperlink 2, clipboard 2, file transfer 3, string 3, unknown 1, malformed 3',
    )
    expect(marker.tagName).toBe('MARK')
    expect(screen.getByLabelText('Agent transcript').contains(marker)).toBe(true)
  })

  it('still renders every zero count as 0', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 11,
          droppedBefore: 0,
          kind: 'terminal-drops',
          payload: {
            layout: 0,
            hyperlink: 0,
            clipboard: 0,
            fileTransfer: 0,
            string: 0,
            unknown: 0,
            malformed: 0,
          },
        },
      })
    })

    expect(
      screen.getByText(
        'dropped terminal controls: layout 0, hyperlink 0, clipboard 0, file transfer 0, string 0, unknown 0, malformed 0',
      ),
    ).toBeTruthy()
  })
})

describe('AgentPanel pty-unsupported banner (slice 4, R3-013 analogue)', () => {
  it('renders pty-unsupported as a plain catalogue code with its fixed message, no "untrusted" and no stray detail', async () => {
    await renderReady((cmd) => {
      if (cmd === 'harness_spawn') {
        return Promise.reject({
          code: 'pty-unsupported',
          message: 'pseudo-terminal launches are not available on this platform',
          detail: { recordedSha256Short: 'aaaaaaaa', observedSha256Short: 'bbbbbbbb' },
        })
      }
      throw new Error(`unexpected command: ${cmd}`)
    }, 'pty-cli')

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe(
      'pty-unsupported: pseudo-terminal launches are not available on this platform',
    )
    expect(banner.textContent).not.toContain('untrusted')
    expect(banner.textContent).not.toContain('aaaaaaaa')
    expect(banner.textContent).not.toContain('bbbbbbbb')
  })

  it('renders prompt-not-typeable as a plain catalogue code with its fixed message, no "untrusted" and no stray detail', async () => {
    await renderReady((cmd) => {
      if (cmd === 'harness_spawn') {
        return Promise.reject({
          code: 'prompt-not-typeable',
          message: 'prompt contains control characters a terminal would interpret',
          detail: { recordedSha256Short: 'aaaaaaaa', observedSha256Short: 'bbbbbbbb' },
        })
      }
      throw new Error(`unexpected command: ${cmd}`)
    }, 'pty-cli')

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe(
      'prompt-not-typeable: prompt contains control characters a terminal would interpret',
    )
    expect(banner.textContent).not.toContain('untrusted')
    expect(banner.textContent).not.toContain('aaaaaaaa')
    expect(banner.textContent).not.toContain('bbbbbbbb')
  })
})

describe('AgentPanel content security on the pty path (slice 4, RCS-001)', () => {
  const esc = String.fromCharCode(0x1b)
  const bel = String.fromCharCode(0x07)
  /** U+202E RIGHT-TO-LEFT OVERRIDE, built from its code point so no bidi control sits in this source file. */
  const rlo = String.fromCodePoint(0x202e)

  it('renders a terminal-text carrying a literal OSC 8 hyperlink residue as text with no anchor and no ESC/BEL', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    deliverTerminalText(channel, `${esc}]8;;https://example.invalid${bel}label\n`)

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.querySelector('a')).toBeNull()
    expect(transcript.querySelector('[href]')).toBeNull()
    expect(transcript.textContent).toContain(']8;;https://example.invalidlabel')
    expect(transcript.textContent).not.toContain(esc)
    expect(transcript.textContent).not.toContain(bel)
  })

  it('renders a terminal-text containing a <b> tag literally, producing no <b> element', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    deliverTerminalText(channel, '<b>bold</b>\n')

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.querySelector('b')).toBeNull()
    expect(terminalLines()).toEqual(['<b>bold</b>'])
  })

  it('renders a title text carrying a C0 byte and a bidi override stripped of both', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 9,
          droppedBefore: 0,
          kind: 'terminal-action',
          payload: { action: 'title', text: `Ti${esc}tle ${rlo}rev` },
        },
      })
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toContain('title: Title rev')
    expect(transcript.textContent).not.toContain(esc)
    expect(transcript.textContent).not.toContain(rlo)
  })

  it('renders a terminal-text containing SENTINEL-CLIPBOARD as text: the renderer never filters content, core\'s normalizer is what keeps a real OSC 52 payload off the wire', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    deliverTerminalText(channel, 'SENTINEL-CLIPBOARD\n')

    expect(terminalLines()).toEqual(['SENTINEL-CLIPBOARD'])
  })
})

// -- Slice 4 review (reliability lens) --

describe('AgentPanel bare CR on the pty path (slice 4 review, R3-001; recorded debt)', () => {
  const cr = String.fromCharCode(0x0d)

  it('debt: a bare CR is a C0 control PlainTextLine strips, so "a\\rb\\n" renders as one line "ab" -- a CR-updated progress bar renders concatenated', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    deliverTerminalText(channel, `a${cr}b\n`)

    expect(terminalLines()).toEqual(['ab'])
    expect(screen.getByLabelText('Agent transcript').textContent).not.toContain(cr)
  })

  it('a CRLF line end "a\\r\\nb\\n" renders as two lines "a" and "b" with no CR residue', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    deliverTerminalText(channel, `a${cr}\nb\n`)

    expect(terminalLines()).toEqual(['a', 'b'])
    expect(screen.getByLabelText('Agent transcript').textContent).not.toContain(cr)
  })
})

describe('AgentPanel terminal-drops count magnitude (slice 4 review, R3-002)', () => {
  /** Delivers one `terminal-drops` event whose counts are `counts`, on run 7's channel. */
  function deliverDrops(
    channel: LiveChannel,
    counts: {
      layout: number
      hyperlink: number
      clipboard: number
      fileTransfer: number
      string: number
      unknown: number
      malformed: number
    },
  ) {
    act(() => {
      channel.onmessage({
        stream: 'event',
        body: { id: 7, seq: 11, droppedBefore: 0, kind: 'terminal-drops', payload: counts },
      })
    })
  }

  it('renders a count of Number.MAX_SAFE_INTEGER as plain digits, never an exponent', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    deliverDrops(channel, {
      layout: Number.MAX_SAFE_INTEGER,
      hyperlink: 0,
      clipboard: 0,
      fileTransfer: 0,
      string: 0,
      unknown: 0,
      malformed: 0,
    })

    const marker = screen.getByText(/^dropped terminal controls: /)
    expect(marker.textContent).toContain('layout 9007199254740991,')
    expect(marker.textContent).not.toContain('e+')
  })

  it('renders a u64-max count (18446744073709551615 on the wire, 2^64 after JSON.parse) as plain digits: precision above 2^53 is lost in the renderer and accepted', async () => {
    // The literal never appears in source (eslint's no-loss-of-precision
    // would flag it); it reaches the renderer the way the wire does, by
    // parsing JSON, and lands on the nearest double, exactly 2^64.
    const wire = JSON.parse('{"hyperlink":18446744073709551615}') as { hyperlink: number }
    expect(wire.hyperlink).toBe(2 ** 64)
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    deliverDrops(channel, {
      layout: 0,
      hyperlink: wire.hyperlink,
      clipboard: 0,
      fileTransfer: 0,
      string: 0,
      unknown: 0,
      malformed: 0,
    })

    const marker = screen.getByText(/^dropped terminal controls: /)
    expect(marker.textContent).toContain('hyperlink 18446744073709552000,')
    expect(marker.textContent).not.toContain('e+')
  })
})

describe('AgentPanel terminal events under the run guards (slice 4 review, R3-004)', () => {
  it('drops a terminal-text frame from a previous run\'s channel once a second run has started, while the new run\'s own terminal-text is applied', async () => {
    const { channels } = await renderMultiRun(undefined, 'pty-cli')

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    expect(channels).toHaveLength(2)

    act(() => {
      channels[0]!.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 5,
          droppedBefore: 0,
          kind: 'terminal-text',
          payload: { text: 'late from run A\n' },
        },
      })
      channels[1]!.onmessage({
        stream: 'event',
        body: {
          id: 8,
          seq: 0,
          droppedBefore: 0,
          kind: 'terminal-text',
          payload: { text: 'fresh from run B\n' },
        },
      })
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).not.toContain('late from run A')
    expect(transcript.textContent).toContain('fresh from run B')
    expect(transcript.querySelectorAll('[data-testid="terminal-text"]').length).toBe(1)
  })

  it('drops terminal-text and terminal-drops frames carrying a foreign run id: nothing appended, badge unchanged', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 99,
          seq: 0,
          droppedBefore: 0,
          kind: 'terminal-text',
          payload: { text: 'foreign text\n' },
        },
      })
      channel.onmessage({
        stream: 'event',
        body: {
          id: 99,
          seq: 1,
          droppedBefore: 0,
          kind: 'terminal-drops',
          payload: {
            layout: 5,
            hyperlink: 0,
            clipboard: 0,
            fileTransfer: 0,
            string: 0,
            unknown: 0,
            malformed: 0,
          },
        },
      })
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).not.toContain('foreign text')
    expect(screen.queryByText(/^dropped terminal controls: /)).toBeNull()
    // The echoed prompt row only.
    expect(transcript.querySelectorAll('li').length).toBe(1)
    expect(screen.getByText('running')).toBeTruthy()
  })

  it('a terminal state frame after terminal-text and terminal-drops events ends the run, with the state line last in the transcript', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    deliverTerminalText(channel, 'out\n', 0)
    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 1,
          droppedBefore: 0,
          kind: 'terminal-drops',
          payload: {
            layout: 1,
            hyperlink: 0,
            clipboard: 0,
            fileTransfer: 0,
            string: 0,
            unknown: 0,
            malformed: 0,
          },
        },
      })
      channel.onmessage({
        stream: 'state',
        body: { id: 7, seq: 2, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })

    await screen.findByText('exited (code 0)')
    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      false,
    )
    expect((screen.getByRole('button', { name: 'Stop' }) as HTMLButtonElement).disabled).toBe(
      true,
    )
    const transcript = screen.getByLabelText('Agent transcript')
    const rows = Array.from(transcript.querySelectorAll('li'))
    // prompt, terminal-text, terminal-drops, state -- in delivery order.
    expect(rows.length).toBe(4)
    expect(rows[1]?.textContent).toContain('out')
    expect(rows[2]?.textContent).toContain('dropped terminal controls: layout 1,')
    expect(rows[3]?.textContent).toBe('state: exited (code 0)')
  })
})

/** The three selection controls a run must freeze: workspace pick, adapter, approval. */
function selectionControls() {
  return {
    pick: screen.getByRole('button', { name: 'Pick workspace' }) as HTMLButtonElement,
    adapter: screen.getByLabelText('Adapter') as HTMLSelectElement,
    approval: screen.getByLabelText('Approval') as HTMLSelectElement,
  }
}

function expectSelectionControlsDisabled(disabled: boolean) {
  const { pick, adapter, approval } = selectionControls()
  expect([pick.disabled, adapter.disabled, approval.disabled]).toEqual([
    disabled,
    disabled,
    disabled,
  ])
}

describe('AgentPanel selection controls frozen during a run (slice 4 review, R3-005)', () => {
  it('disables the workspace, adapter and approval controls while a run is active and re-enables them once the terminal state frame ends it', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')
    expectSelectionControlsDisabled(true)

    act(() => {
      channel.onmessage({
        stream: 'state',
        body: { id: 7, seq: 1, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })
    await screen.findByText('exited (code 0)')

    expectSelectionControlsDisabled(false)
  })

  it('disables the selection controls from the Start click on, while the spawn is still pending, and keeps them disabled once running', async () => {
    const { channels, resolveSpawn } = await renderWithDeferredSpawn()
    expectSelectionControlsDisabled(false)

    await clickStartAndAwaitChannel(channels, 1)
    expectSelectionControlsDisabled(true)

    await settleSpawn(resolveSpawn, 7)
    await screen.findByText('running')
    expectSelectionControlsDisabled(true)
  })

  it('re-enables the selection controls after a successful Stop', async () => {
    const channel = await startAndCaptureChannel((cmd) => {
      if (cmd === 'harness_stop') return { state: 'killed', code: null }
      throw new Error(`unexpected command: ${cmd}`)
    }, 'pty-cli')
    void channel
    expectSelectionControlsDisabled(true)

    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')

    expectSelectionControlsDisabled(false)
  })

  it('keeps the selection controls disabled after a rejected Stop, since the run is still active', async () => {
    const channel = await startAndCaptureChannel((cmd) => {
      if (cmd === 'harness_stop') {
        return Promise.reject({ code: 'invalid-request', message: 'stop was rejected' })
      }
      throw new Error(`unexpected command: ${cmd}`)
    }, 'pty-cli')
    void channel

    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByRole('alert')

    expect(screen.getByText('running')).toBeTruthy()
    expectSelectionControlsDisabled(true)
  })

  it('re-enables the selection controls after a rejected spawn, since no run started', async () => {
    await renderReady((cmd) => {
      if (cmd === 'harness_spawn') {
        return Promise.reject({ code: 'spawn-failed', message: 'failed to start the requested process' })
      }
      throw new Error(`unexpected command: ${cmd}`)
    }, 'pty-cli')

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByRole('alert')

    expectSelectionControlsDisabled(false)
  })

  it('keeps the pty transport disclosure through a run started with pty-cli: a change fired at the disabled adapter select is ignored while output streams, and takes effect only after the run ends', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')
    deliverTerminalText(channel, 'streaming\n', 0)
    expect(screen.getByTestId('agent-transport-disclosure').textContent).toBe(PTY_DISCLOSURE)

    const adapterSelect = screen.getByLabelText('Adapter') as HTMLSelectElement
    fireEvent.change(adapterSelect, { target: { value: 'claude-code' } })

    expect(adapterSelect.value).toBe('pty-cli')
    expect(screen.getByTestId('agent-transport-disclosure').textContent).toBe(PTY_DISCLOSURE)
    deliverTerminalText(channel, 'still streaming\n', 1)
    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.querySelectorAll('[data-testid="terminal-text"]').length).toBe(2)
    expect(screen.getByTestId('agent-transport-disclosure').textContent).toBe(PTY_DISCLOSURE)

    act(() => {
      channel.onmessage({
        stream: 'state',
        body: { id: 7, seq: 2, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })
    await screen.findByText('exited (code 0)')

    await selectOption('Adapter', 'claude-code')
    expect(screen.queryByTestId('agent-transport-disclosure')).toBeNull()
  })
})

// -- #187: answering a live pseudo-terminal child from the panel --

/** The accessible name of the group that answers a live pseudo-terminal child (#187). */
const TERMINAL_INPUT_GROUP = 'Answer the terminal'

/** Every key control of that group, in layout order: the key it sends, its accessible name, its visible text. */
const TERMINAL_KEY_CONTROLS = [
  ['enter', 'Send Enter key', 'Enter'],
  ['escape', 'Send Esc key', 'Esc'],
  ['up', 'Send Up arrow', '↑'],
  ['down', 'Send Down arrow', '↓'],
  ['left', 'Send Left arrow', '←'],
  ['right', 'Send Right arrow', '→'],
] as const

function queryTerminalInputGroup(): HTMLElement | null {
  return screen.queryByRole('group', { name: TERMINAL_INPUT_GROUP })
}

function lineField(): HTMLInputElement {
  return within(screen.getByRole('group', { name: TERMINAL_INPUT_GROUP })).getByLabelText(
    'Line to send',
  ) as HTMLInputElement
}

function sendLineButton(): HTMLButtonElement {
  return within(screen.getByRole('group', { name: TERMINAL_INPUT_GROUP })).getByRole('button', {
    name: 'Send line',
  }) as HTMLButtonElement
}

/** The group's key control whose accessible name is `name`. */
function keyControl(name: string): HTMLButtonElement {
  return within(screen.getByRole('group', { name: TERMINAL_INPUT_GROUP })).getByRole('button', {
    name,
  }) as HTMLButtonElement
}

/** Every button of the group: Send line, then the six key controls. */
function terminalInputButtons(): HTMLButtonElement[] {
  return within(screen.getByRole('group', { name: TERMINAL_INPUT_GROUP })).getAllByRole(
    'button',
  ) as HTMLButtonElement[]
}

/**
 * A `harness_send_input` mock whose answers the test settles one at a
 * time, recording every call's args; `harness_stop` resolves `killed`, and
 * any other command is a test error.
 */
function deferredSends(): {
  calls: unknown[]
  settles: { resolve: (value: null) => void; reject: (reason: unknown) => void }[]
  handle: (cmd: string, args: Record<string, unknown>) => unknown
} {
  const calls: unknown[] = []
  const settles: { resolve: (value: null) => void; reject: (reason: unknown) => void }[] = []
  return {
    calls,
    settles,
    handle: (cmd, args) => {
      if (cmd === 'harness_send_input') {
        calls.push(args)
        return new Promise<null>((resolve, reject) => {
          settles.push({ resolve, reject })
        })
      }
      if (cmd === 'harness_stop') return { state: 'killed', code: null }
      throw new Error(`unexpected command: ${cmd}`)
    },
  }
}

/** Runs `settle` and drains its continuations plus one macrotask, like {@link settleSpawn}. */
async function settleSend(settle: () => void): Promise<void> {
  await act(async () => {
    settle()
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })
  })
}

describe('AgentPanel terminal input (#187)', () => {
  it('shows the group while a pseudo-terminal run is active: a line field, a Send line control disabled while the field is blank, one control per key, and "pty" still only in the transport disclosure', async () => {
    await startAndCaptureChannel(undefined, 'pty-cli')

    expect(queryTerminalInputGroup()).not.toBeNull()
    expect(lineField().value).toBe('')
    expect(sendLineButton().disabled).toBe(true)
    expect(terminalInputButtons().map((button) => button.textContent)).toEqual([
      'Send line',
      ...TERMINAL_KEY_CONTROLS.map(([, , text]) => text),
    ])
    for (const [, name] of TERMINAL_KEY_CONTROLS) {
      expect(keyControl(name).disabled).toBe(false)
    }
    expect(leavesContaining('pty')).toEqual([screen.getByTestId('agent-transport-disclosure')])
  })

  it('is absent for an active run of an adapter whose transport is not the pseudo-terminal one', async () => {
    await startAndCaptureChannel()

    expect(screen.getByText('running')).toBeTruthy()
    expect(queryTerminalInputGroup()).toBeNull()
    expect(screen.queryByLabelText('Line to send')).toBeNull()
  })

  it('is absent while no run is active: before Start, and again once the run\'s terminal state frame arrives', async () => {
    const { channels } = await renderMultiRun(undefined, 'pty-cli')
    expect(queryTerminalInputGroup()).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    expect(queryTerminalInputGroup()).not.toBeNull()

    act(() => {
      channels[0]!.onmessage({
        stream: 'state',
        body: { id: 7, seq: 1, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })
    await screen.findByText('exited (code 0)')
    expect(queryTerminalInputGroup()).toBeNull()
  })

  it('Send line invokes harness_send_input with exactly { id, input: { kind: "line", text } }, the text unchanged, then clears the field and shows no banner', async () => {
    const calls: unknown[] = []
    await startAndCaptureChannel((cmd, args) => {
      if (cmd === 'harness_send_input') {
        calls.push(args)
        return null
      }
      throw new Error(`unexpected command: ${cmd}`)
    }, 'pty-cli')

    fireEvent.change(lineField(), { target: { value: ' yes, trust it ' } })
    expect(sendLineButton().disabled).toBe(false)
    fireEvent.click(sendLineButton())

    await waitFor(() => {
      expect(lineField().value).toBe('')
    })
    expect(calls).toEqual([{ id: 7, input: { kind: 'line', text: ' yes, trust it ' } }])
    expect(sendLineButton().disabled).toBe(true)
    expect(screen.queryByRole('alert')).toBeNull()
    expect(screen.getByText('running')).toBeTruthy()
  })

  it('pressing Enter in the field sends its line the same way, and sends nothing while the field is blank', async () => {
    const calls: unknown[] = []
    await startAndCaptureChannel((cmd, args) => {
      if (cmd === 'harness_send_input') {
        calls.push(args)
        return null
      }
      throw new Error(`unexpected command: ${cmd}`)
    }, 'pty-cli')

    fireEvent.keyDown(lineField(), { key: 'Enter' })
    expect(calls).toEqual([])

    fireEvent.change(lineField(), { target: { value: '2' } })
    fireEvent.keyDown(lineField(), { key: 'Enter' })

    await waitFor(() => {
      expect(lineField().value).toBe('')
    })
    expect(calls).toEqual([{ id: 7, input: { kind: 'line', text: '2' } }])
  })

  it.each(TERMINAL_KEY_CONTROLS)(
    'the %s control invokes harness_send_input with exactly { id, input: { kind: "key", key } } and leaves the field as it was',
    async (key, name) => {
      const calls: unknown[] = []
      await startAndCaptureChannel((cmd, args) => {
        if (cmd === 'harness_send_input') {
          calls.push(args)
          return null
        }
        throw new Error(`unexpected command: ${cmd}`)
      }, 'pty-cli')
      fireEvent.change(lineField(), { target: { value: 'draft' } })

      const control = keyControl(name)
      fireEvent.click(control)

      await waitFor(() => {
        expect(calls).toEqual([{ id: 7, input: { kind: 'key', key } }])
      })
      await waitFor(() => {
        expect(control.disabled).toBe(false)
      })
      expect(lineField().value).toBe('draft')
      expect(screen.queryByRole('alert')).toBeNull()
    },
  )

  it.each([
    ['input-unavailable', 'the run is not live in a terminal'],
    ['input-not-typeable', 'the line holds a character the terminal would interpret'],
    ['input-too-large', 'the line is over 1023 bytes'],
    ['input-write-failed', 'the write did not finish in time'],
    ['unknown-process', 'no process with that id'],
  ] as const)(
    'a send rejected with %s shows the typed error in the banner, keeps the field and the run, and re-enables the controls',
    async (code, message) => {
      await startAndCaptureChannel((cmd) => {
        if (cmd === 'harness_send_input') return Promise.reject({ code, message })
        throw new Error(`unexpected command: ${cmd}`)
      }, 'pty-cli')

      fireEvent.change(lineField(), { target: { value: 'yes' } })
      fireEvent.click(sendLineButton())

      const banner = await screen.findByRole('alert')
      expect(banner.textContent).toBe(`${code}: ${message}`)
      expect(lineField().value).toBe('yes')
      expect(screen.getByText('running')).toBeTruthy()
      expect((screen.getByRole('button', { name: 'Stop' }) as HTMLButtonElement).disabled).toBe(
        false,
      )
      expect(terminalInputButtons().map((button) => button.disabled)).toEqual(
        terminalInputButtons().map(() => false),
      )
    },
  )

  it('disables every control and holds the field while a send is pending, so a second send waits for the first to settle', async () => {
    const sends = deferredSends()
    await startAndCaptureChannel(sends.handle, 'pty-cli')

    fireEvent.change(lineField(), { target: { value: 'yes' } })
    fireEvent.click(sendLineButton())

    await waitFor(() => {
      expect(terminalInputButtons().every((button) => button.disabled)).toBe(true)
    })
    expect(lineField().readOnly).toBe(true)
    // Neither a key control nor Enter in the field reaches the shell, and the
    // field keeps the line being sent.
    fireEvent.click(keyControl('Send Enter key'))
    fireEvent.keyDown(lineField(), { key: 'Enter' })
    fireEvent.change(lineField(), { target: { value: 'typed meanwhile' } })
    expect(lineField().value).toBe('yes')
    expect(sends.calls).toHaveLength(1)

    await settleSend(() => sends.settles[0]!.resolve(null))

    expect(lineField().value).toBe('')
    expect(lineField().readOnly).toBe(false)
    expect(
      terminalInputButtons()
        .slice(1)
        .every((button) => !button.disabled),
    ).toBe(true)
    fireEvent.click(keyControl('Send Up arrow'))
    await waitFor(() => {
      expect(sends.calls).toEqual([
        { id: 7, input: { kind: 'line', text: 'yes' } },
        { id: 7, input: { kind: 'key', key: 'up' } },
      ])
    })
  })

  it('two clicks in the same tick, before the disabled state renders, send once', async () => {
    const sends = deferredSends()
    await startAndCaptureChannel(sends.handle, 'pty-cli')
    const control = keyControl('Send Esc key')

    act(() => {
      control.click()
      control.click()
    })

    await waitFor(() => {
      expect(control.disabled).toBe(true)
    })
    expect(sends.calls).toEqual([{ id: 7, input: { kind: 'key', key: 'escape' } }])
  })

  it('ignores a rejection that lands after the run changed: no banner over the next run, whose controls come back once it settles', async () => {
    const sends = deferredSends()
    const { channels } = await renderMultiRun(sends.handle, 'pty-cli')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    fireEvent.change(lineField(), { target: { value: 'yes' } })
    fireEvent.click(sendLineButton())
    await waitFor(() => {
      expect(sends.calls).toHaveLength(1)
    })

    act(() => {
      channels[0]!.onmessage({
        stream: 'state',
        body: { id: 7, seq: 1, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })
    await screen.findByText('exited (code 0)')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')

    await settleSend(() =>
      sends.settles[0]!.reject({
        code: 'input-unavailable',
        message: 'the run is not live in a terminal',
      }),
    )

    expect(screen.queryByRole('alert')).toBeNull()
    expect(lineField().value).toBe('yes')
    fireEvent.click(sendLineButton())
    await waitFor(() => {
      expect(sends.calls).toEqual([
        { id: 7, input: { kind: 'line', text: 'yes' } },
        { id: 8, input: { kind: 'line', text: 'yes' } },
      ])
    })
  })

  it('ignores a success that lands after the run changed: the next run\'s field is not cleared', async () => {
    const sends = deferredSends()
    const { channels } = await renderMultiRun(sends.handle, 'pty-cli')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    fireEvent.change(lineField(), { target: { value: 'yes' } })
    fireEvent.click(sendLineButton())
    await waitFor(() => {
      expect(sends.calls).toHaveLength(1)
    })

    act(() => {
      channels[0]!.onmessage({
        stream: 'state',
        body: { id: 7, seq: 1, droppedBefore: 0, state: 'killed', code: null },
      })
    })
    await screen.findByText('killed')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')

    await settleSend(() => sends.settles[0]!.resolve(null))

    expect(lineField().value).toBe('yes')
    expect(screen.queryByRole('alert')).toBeNull()
    expect(sendLineButton().disabled).toBe(false)
  })
})

describe('AgentPanel empty terminal-text (slice 4 review, R3-006)', () => {
  it('renders no transcript entry for an empty terminal-text payload with nothing dropped before it', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    deliverTerminalText(channel, '')

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.querySelectorAll('[data-testid="terminal-text"]').length).toBe(0)
    // The echoed prompt row only.
    expect(transcript.querySelectorAll('li').length).toBe(1)
  })

  it('keeps the degraded marker of an empty terminal-text carrying a nonzero droppedBefore, rendering no line for it', async () => {
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: { id: 7, seq: 0, droppedBefore: 3, kind: 'terminal-text', payload: { text: '' } },
      })
    })

    expect(
      screen.getByText('3 frames dropped before this entry — degraded, restart to replay'),
    ).toBeTruthy()
    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.querySelectorAll('[data-testid="terminal-line"]').length).toBe(0)
  })
})

// -- Slice 5: the outbox status line, the artifact-publish proposal, the
// candidates summary and table, and the two outbox error codes
// (`docs/spike-log.md` § Slice 5) --

const OUTBOX_LINE_VALID =
  'outbox: /home/user/project/.omnifrons/outbox (declared .omnifrons/outbox)'

/**
 * Mounts the panel's IPC with an active workspace whose `outbox_status`
 * answers whatever `answer` returns (a status, or a rejected promise --
 * built lazily inside the handler, so no rejection exists before it is
 * handled).
 */
function mockMountWithOutbox(answer: () => unknown) {
  mockIPC((cmd) => {
    if (cmd === 'workspace_current') return { displayPath: '/home/user/project', workArea: 'valid' }
    if (cmd === 'adapters_list') return [SAMPLE_ADAPTER, PTY_ADAPTER]
    if (cmd === 'approvals_list') return [sampleApproval({ approvalId: '42' })]
    if (cmd === 'outbox_status') return answer()
    if (cmd === 'publications_list') return []
    throw new Error(`unexpected command: ${cmd}`)
  })
}

describe('AgentPanel outbox status line (slice 5)', () => {
  it('fetches outbox_status on mount and shows "outbox: <path> (declared <declared>)" for a valid, existing outbox', async () => {
    mockMountWithOutbox(() => OUTBOX_STATUS_VALID)

    render(<AgentPanel />)

    const line = await screen.findByRole('status', { name: 'Outbox' })
    expect(line.textContent).toBe(OUTBOX_LINE_VALID)
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('shows "outbox: <declared> (created at the first launch)" when the declaration is valid but the directory does not exist yet, with no device path anywhere', async () => {
    mockMountWithOutbox(() => ({ ...OUTBOX_STATUS_VALID, outbox: null, exists: false }))

    render(<AgentPanel />)

    const line = await screen.findByRole('status', { name: 'Outbox' })
    expect(line.textContent).toBe('outbox: .omnifrons/outbox (created at the first launch)')
    expect(document.body.textContent).not.toContain('/home/user/project/.omnifrons')
  })

  it('shows "outbox invalid: <declared> (<reason>)" when the policy declared a path, and "outbox invalid: <reason>" when the policy itself could not be loaded, each reason token mapped to fixed English and never rendered raw (R3-017)', async () => {
    const cases: { reason: OutboxReason; declared: string | null; expected: string }[] = [
      {
        reason: 'outside-project',
        declared: 'elsewhere/outbox',
        expected: 'outbox invalid: elsewhere/outbox (the declared path resolves outside the project)',
      },
      // The declared name is project-originated text: a <b> in it stays literal.
      {
        reason: 'link',
        declared: 'else<b>where</b>/outbox',
        expected: 'outbox invalid: else<b>where</b>/outbox (the declared path is a link)',
      },
      {
        reason: 'policy-unreadable',
        declared: null,
        expected: 'outbox invalid: the classification policy could not be read',
      },
      {
        reason: 'policy-corrupt',
        declared: null,
        expected: 'outbox invalid: the classification policy is corrupt',
      },
      {
        reason: 'policy-invalid',
        declared: null,
        expected: 'outbox invalid: the classification policy is invalid',
      },
    ]
    for (const { reason, declared, expected } of cases) {
      mockMountWithOutbox(() => ({
        declared,
        outbox: null,
        exists: declared !== null,
        state: 'outbox-invalid',
        reason,
        policyPath: '.omnifrons/asset-policy.json',
        assetRootId: declared === null ? null : 'main',
      }))
      const { unmount } = render(<AgentPanel />)

      const line = await screen.findByRole('status', { name: 'Outbox' })
      expect(line.textContent).toBe(expected)
      expect(line.querySelector('b')).toBeNull()
      // `link` is the one token that is also a word of its own English line.
      if (reason !== 'link') expect(document.body.textContent).not.toContain(reason)
      if (declared === null) expect(document.body.textContent).not.toContain('elsewhere')

      unmount()
      clearMocks()
    }
  })

  it('shows "outbox unavailable: <declared> (<reason>)" for the outbox-unavailable state the DTO carries (not-a-directory, unreadable), never the raw token', async () => {
    const cases: [OutboxReason, string][] = [
      [
        'not-a-directory',
        'outbox unavailable: .omnifrons/outbox (the declared path is not a directory)',
      ],
      ['unreadable', 'outbox unavailable: .omnifrons/outbox (the declared path could not be read)'],
    ]
    for (const [reason, expected] of cases) {
      mockMountWithOutbox(() => ({
        declared: '.omnifrons/outbox',
        outbox: null,
        exists: true,
        state: 'outbox-unavailable',
        reason,
        policyPath: '.omnifrons/asset-policy.json',
        assetRootId: 'main',
      }))
      const { unmount } = render(<AgentPanel />)

      const line = await screen.findByRole('status', { name: 'Outbox' })
      expect(line.textContent).toBe(expected)
      expect(document.body.textContent).not.toContain(reason)

      unmount()
      clearMocks()
    }
  })

  it('shows "outbox invalid: reason unreported" when a non-valid state carries a null reason', async () => {
    mockMountWithOutbox(() => ({
      declared: null,
      outbox: null,
      exists: false,
      state: 'outbox-invalid',
      reason: null,
      policyPath: '.omnifrons/asset-policy.json',
      assetRootId: null,
    }))

    render(<AgentPanel />)

    const line = await screen.findByRole('status', { name: 'Outbox' })
    expect(line.textContent).toBe('outbox invalid: reason unreported')
  })

  it('calls outbox_status on mount and renders no status line and no alert when it rejects workspace-unavailable (no workspace picked)', async () => {
    let statusCalls = 0
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return null
      if (cmd === 'adapters_list') return [SAMPLE_ADAPTER]
      if (cmd === 'approvals_list') return [sampleApproval()]
      if (cmd === 'outbox_status') {
        statusCalls += 1
        return Promise.reject(OUTBOX_NO_WORKSPACE)
      }
      if (cmd === 'publications_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)

    await waitFor(() => {
      expect(statusCalls).toBe(1)
    })
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })
    expect(screen.queryByRole('status', { name: 'Outbox' })).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('fetches outbox_status again after a successful workspace pick: no line before the pick, the valid line after it', async () => {
    let picked = false
    let statusCalls = 0
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return null
      if (cmd === 'adapters_list') return [SAMPLE_ADAPTER]
      if (cmd === 'approvals_list') return [sampleApproval()]
      if (cmd === 'outbox_status') {
        statusCalls += 1
        return picked ? OUTBOX_STATUS_VALID : Promise.reject(OUTBOX_NO_WORKSPACE)
      }
      if (cmd === 'publications_list') return picked ? [] : Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'workspace_pick') {
        picked = true
        return { displayPath: '/home/user/project', workArea: 'valid' }
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)
    await waitFor(() => {
      expect(statusCalls).toBe(1)
    })
    expect(screen.queryByRole('status', { name: 'Outbox' })).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))

    await screen.findByText('/home/user/project')
    const line = await screen.findByRole('status', { name: 'Outbox' })
    expect(line.textContent).toBe(OUTBOX_LINE_VALID)
    expect(statusCalls).toBe(2)
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('drops a stale mount-time outbox_status response that resolves after the pick-time response (sequenced fetch)', async () => {
    let resolveMountStatus: (status: OutboxStatus) => void = () => {}
    let statusCalls = 0
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return null
      if (cmd === 'adapters_list') return [SAMPLE_ADAPTER]
      if (cmd === 'approvals_list') return [sampleApproval()]
      if (cmd === 'outbox_status') {
        statusCalls += 1
        if (statusCalls === 1) {
          return new Promise<OutboxStatus>((resolve) => {
            resolveMountStatus = resolve
          })
        }
        return OUTBOX_STATUS_VALID
      }
      if (cmd === 'publications_list') return []
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/project', workArea: 'valid' }
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)
    await waitFor(() => {
      expect(statusCalls).toBe(1)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    const line = await screen.findByRole('status', { name: 'Outbox' })
    expect(line.textContent).toBe(OUTBOX_LINE_VALID)

    // The mount-time response arrives last, carrying a different status:
    // it is stale and must not overwrite the pick-time line.
    await act(async () => {
      resolveMountStatus({ ...OUTBOX_STATUS_VALID, outbox: null, exists: false })
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    expect(screen.getByRole('status', { name: 'Outbox' }).textContent).toBe(OUTBOX_LINE_VALID)
  })

  it('renders the outbox path with a bidi override stripped, and a <b> tag in the declared name literally with no <b> element (RCS-001)', async () => {
    /** U+202E RIGHT-TO-LEFT OVERRIDE, built from its code point so no bidi control sits in this source file. */
    const rlo = String.fromCodePoint(0x202e)
    mockMountWithOutbox(() => ({
      ...OUTBOX_STATUS_VALID,
      outbox: `/home/user/project/.omnifrons/${rlo}xobtuo`,
      declared: '.omnifrons/<b>outbox</b>',
    }))

    render(<AgentPanel />)

    const line = await screen.findByRole('status', { name: 'Outbox' })
    expect(line.textContent).toBe(
      'outbox: /home/user/project/.omnifrons/xobtuo (declared .omnifrons/<b>outbox</b>)',
    )
    expect(line.querySelector('b')).toBeNull()
    expect(document.body.textContent).not.toContain(rlo)
  })

  it('shows the banner for a ShellError other than workspace-unavailable from outbox_status, as a plain catalogue code with its message, no "untrusted", and leaves the panel usable', async () => {
    mockMountWithOutbox(() =>
      Promise.reject({
        code: 'outbox-unavailable',
        message: 'the outbox status could not be computed',
        detail: { recordedSha256Short: 'aaaaaaaa', observedSha256Short: 'bbbbbbbb' },
      }),
    )

    render(<AgentPanel />)

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('outbox-unavailable: the outbox status could not be computed')
    expect(banner.textContent).not.toContain('untrusted')
    expect(banner.textContent).not.toContain('aaaaaaaa')
    expect(screen.queryByRole('status', { name: 'Outbox' })).toBeNull()

    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'still usable' } })
    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      false,
    )
  })

  it('shows only "unexpected error" when outbox_status rejects with a plain Error, never its message (R3-005 analogue)', async () => {
    const leaky = 'boom: /home/someone/secret/outbox'
    mockMountWithOutbox(() => Promise.reject(new Error(leaky)))

    render(<AgentPanel />)

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('unexpected error')
    expect(document.body.textContent).not.toContain(leaky)
  })

  it('the outbox_status continuation no-ops after unmount', async () => {
    let resolveStatus: (status: OutboxStatus) => void = () => {}
    let statusCalled = false
    mockMountWithOutbox(() => {
      statusCalled = true
      return new Promise<OutboxStatus>((resolve) => {
        resolveStatus = resolve
      })
    })

    const { unmount } = render(<AgentPanel />)
    await waitFor(() => {
      expect(statusCalled).toBe(true)
    })
    unmount()

    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    resolveStatus(OUTBOX_STATUS_VALID)
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })
})

/**
 * Asserts `block` is inert data: no interactive element, no interactive
 * attribute on it or any descendant -- the same assertions the tool-call
 * proposal block is held to (R3-007).
 */
function expectNoInteractiveElements(block: HTMLElement): HTMLElement[] {
  expect(block.querySelectorAll('button, a, input, textarea, select, details, summary').length).toBe(
    0,
  )
  expect(
    block.querySelectorAll('[role], [tabindex], [href], [contenteditable], [onclick]').length,
  ).toBe(0)
  const blockAndDescendants = [block, ...Array.from(block.querySelectorAll<HTMLElement>('*'))]
  for (const element of blockAndDescendants) {
    expect(element.getAttribute('role')).toBeNull()
    expect(element.getAttribute('tabindex')).toBeNull()
    expect(element.getAttribute('href')).toBeNull()
    expect(element.getAttribute('contenteditable')).toBeNull()
    expect(element.getAttribute('onclick')).toBeNull()
  }
  return blockAndDescendants
}

/**
 * Renders the panel with every IPC command counted, starts a run on
 * `claude-code`, and returns the live Channel plus a reader of the count --
 * so a test can click a block and prove no IPC command was invoked at all
 * (React exposes no handler as a DOM attribute, so this behavioral check
 * is the only honest one for an `onClick`).
 */
async function startWithCountedInvokes(
  onCommand?: (cmd: string, args: Record<string, unknown>) => unknown,
): Promise<{ channel: LiveChannel; invokeCount: () => number }> {
  let invokeCount = 0
  let channelRef: LiveChannel | undefined
  const handlers = defaultHandlers((cmd, args) => {
    if (cmd === 'harness_spawn') {
      channelRef = (args as { onFrame: LiveChannel }).onFrame
      return 7
    }
    if (onCommand) return onCommand(cmd, args)
    return null
  })
  mockIPC((cmd, args) => {
    invokeCount += 1
    return handlers(cmd, args)
  })

  render(<AgentPanel />)
  await selectOption('Adapter', 'claude-code')
  await selectOption('Approval', '42')
  fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
  fireEvent.click(screen.getByRole('button', { name: 'Start' }))
  await waitFor(() => {
    expect(channelRef).toBeDefined()
  })
  await screen.findByText('running')
  if (!channelRef) throw new Error('harness_spawn was not called')
  return { channel: channelRef, invokeCount: () => invokeCount }
}

/** Delivers one `artifact-publish` event naming `entries` by full digest, as run 7's frame `seq`. */
function deliverPublishProposal(
  channel: LiveChannel,
  entries: { name: string; sha256: string }[],
  seq = 6,
) {
  act(() => {
    channel.onmessage({
      stream: 'event',
      body: { id: 7, seq, droppedBefore: 0, kind: 'artifact-publish', payload: { entries } },
    })
  })
}

describe('AgentPanel artifact-publish proposal (slice 5)', () => {
  it('renders an artifact-publish event as a "publish proposal:" entry listing each entry as its name and the first 8 characters of its sha256, never the full digest', async () => {
    const channel = await startAndCaptureChannel()

    deliverPublishProposal(channel, [
      { name: 'report.pdf', sha256: 'ab'.repeat(32) },
      { name: 'data.zip', sha256: '0123456789abcdef'.repeat(4) },
    ])

    const proposal = screen.getByTestId('publish-proposal')
    expect(proposal.textContent).toContain('publish proposal:')
    const entries = Array.from(proposal.querySelectorAll('[data-testid="publish-entry"]')).map(
      (entry) => entry.textContent,
    )
    expect(entries).toEqual(['report.pdf abababab', 'data.zip 01234567'])
    expect(proposal.textContent).not.toContain('ab'.repeat(32))
    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.contains(proposal)).toBe(true)
    // The echoed prompt row plus exactly one row for the event.
    expect(transcript.querySelectorAll('li').length).toBe(2)
  })

  it('renders an artifact-publish event with no entries as the bare label and no entry lines', async () => {
    const channel = await startAndCaptureChannel()

    deliverPublishProposal(channel, [])

    const proposal = screen.getByTestId('publish-proposal')
    expect(proposal.textContent).toBe('publish proposal:')
    expect(proposal.querySelectorAll('[data-testid="publish-entry"]').length).toBe(0)
  })

  it('the publish proposal block has zero interactive elements, no interactive attributes, and no IPC on click (same assertions as the tool-call block)', async () => {
    const { channel, invokeCount } = await startWithCountedInvokes()

    deliverPublishProposal(channel, [{ name: 'report.pdf', sha256: 'ab'.repeat(32) }])

    const proposal = screen.getByTestId('publish-proposal')
    const blockAndDescendants = expectNoInteractiveElements(proposal)

    const invokesBeforeClick = invokeCount()
    for (const element of blockAndDescendants) {
      fireEvent.click(element)
    }
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })
    expect(invokeCount()).toBe(invokesBeforeClick)
  })

  it('strips control bytes from a proposal entry name and keeps a <b> tag literal; a sha256 shorter than 8 characters renders whole', async () => {
    const channel = await startAndCaptureChannel()
    const esc = String.fromCharCode(0x1b)

    deliverPublishProposal(channel, [{ name: `re${esc}port<b>.pdf`, sha256: 'abc' }])

    const proposal = screen.getByTestId('publish-proposal')
    expect(proposal.querySelector('b')).toBeNull()
    expect(proposal.textContent).toContain('report<b>.pdf abc')
    expect(proposal.textContent).not.toContain(esc)
  })
})

const RUN_ID = 'run-1725782401-000000001-0'

/**
 * The `candidates` summary the shell emits once at run end for the fixture
 * run of `docs/spike-log.md` § Slice 5 (IPC shapes): counts only, plus the
 * run id the follow-up `candidates_list` takes.
 */
const CANDIDATES_SUMMARY = {
  runId: RUN_ID,
  total: 5,
  candidate: 3,
  outboxEscape: 1,
  outboxLinked: 1,
  attributed: 2,
  unattributed: 3,
  unreadable: 0,
  unmatchedProposals: 1,
}

const CANDIDATES_LINE =
  'candidates: 5 total, 3 candidate, 1 escape, 1 linked, 2 attributed, 3 unattributed, 0 unreadable, 1 unmatched proposals'

/**
 * The full digests of the two validated fixture candidates
 * (`docs/spike-log.md` § Slice 5, IPC shapes): 64 lowercase hex characters,
 * `sha256Short` their first eight. Identity evidence on the row since slice
 * 5b, so an approval is made from the row itself.
 */
const REPORT_SHA256 = 'ab'.repeat(32)
const STRAY_SHA256 = '1'.repeat(64)

/**
 * `candidates_list { runId }` for that run: two validated candidates (one
 * attributed by the run's own proposal, one not) and two refused entries
 * carrying no digest facts at all (HAP-001-R20).
 */
const SAMPLE_CANDIDATES: Candidate[] = [
  {
    name: `${RUN_ID}/report.pdf`,
    size: 4096,
    sha256: REPORT_SHA256,
    sha256Short: 'abababab',
    detectedType: 'pdf',
    class: 'generated-heavy',
    attribution: { kind: 'run', runId: RUN_ID },
    state: 'candidate',
  },
  {
    name: `${RUN_ID}/stray.png`,
    size: 8,
    sha256: STRAY_SHA256,
    sha256Short: '11111111',
    detectedType: 'png',
    class: 'generated-heavy',
    attribution: { kind: 'unattributed' },
    state: 'candidate',
  },
  {
    name: `${RUN_ID}/linked.bin`,
    size: null,
    sha256: null,
    sha256Short: null,
    detectedType: null,
    class: null,
    attribution: { kind: 'unattributed' },
    state: 'outbox-linked',
  },
  {
    name: `${RUN_ID}/escape-link`,
    size: null,
    sha256: null,
    sha256Short: null,
    detectedType: null,
    class: null,
    attribution: { kind: 'unattributed' },
    state: 'outbox-escape',
  },
]

const ZERO_SUMMARY = {
  runId: RUN_ID,
  total: 0,
  candidate: 0,
  outboxEscape: 0,
  outboxLinked: 0,
  attributed: 0,
  unattributed: 0,
  unreadable: 0,
  unmatchedProposals: 0,
}

/** Delivers one `candidates` event carrying `payload`, as run 7's frame `seq`. */
function deliverCandidates(channel: LiveChannel, payload = CANDIDATES_SUMMARY, seq = 9) {
  act(() => {
    channel.onmessage({
      stream: 'event',
      body: { id: 7, seq, droppedBefore: 0, kind: 'candidates', payload },
    })
  })
}

/**
 * Starts a run whose `candidates_list` answers whatever `answer` returns
 * (rows, or a rejection built lazily inside the handler), recording every
 * args object it was called with.
 */
async function startWithCandidatesList(
  answer: () => unknown,
): Promise<{ channel: LiveChannel; calls: Record<string, unknown>[] }> {
  const calls: Record<string, unknown>[] = []
  const channel = await startAndCaptureChannel((cmd, args) => {
    if (cmd === 'candidates_list') {
      calls.push(args)
      return answer()
    }
    throw new Error(`unexpected command: ${cmd}`)
  })
  return { channel, calls }
}

/** The candidates table's data rows, each as its cells' text. */
function candidateRows(): string[][] {
  const region = screen.getByRole('region', { name: 'Candidates' })
  return Array.from(region.querySelectorAll('tbody tr')).map((row) =>
    Array.from(row.querySelectorAll('td')).map((cell) => cell.textContent ?? ''),
  )
}

describe('AgentPanel candidates summary line (slice 5)', () => {
  it('renders a candidates event as the fixed summary line with all eight counts in order, in its own transcript row', async () => {
    const { channel } = await startWithCandidatesList(() => [])

    deliverCandidates(channel)

    const transcript = screen.getByLabelText('Agent transcript')
    const rows = Array.from(transcript.querySelectorAll('li'))
    // The echoed prompt row plus exactly one row for the event.
    expect(rows.length).toBe(2)
    expect(rows[1]?.textContent).toBe(CANDIDATES_LINE)
  })

  it('renders every zero count as 0', async () => {
    const { channel } = await startWithCandidatesList(() => [])

    deliverCandidates(channel, ZERO_SUMMARY)

    expect(screen.getByLabelText('Agent transcript').textContent).toContain(
      'candidates: 0 total, 0 candidate, 0 escape, 0 linked, 0 attributed, 0 unattributed, 0 unreadable, 0 unmatched proposals',
    )
  })
})

describe('AgentPanel candidates count magnitude (slice 5 review, R3-015)', () => {
  it('renders a count of Number.MAX_SAFE_INTEGER as plain digits, never an exponent', async () => {
    const { channel } = await startWithCandidatesList(() => [])

    deliverCandidates(channel, { ...ZERO_SUMMARY, total: Number.MAX_SAFE_INTEGER })

    const line = screen.getByText(/^candidates: /)
    expect(line.textContent).toContain('candidates: 9007199254740991 total,')
    expect(line.textContent).not.toContain('e+')
  })

  it('renders a u32-max count (4294967295, the wire type of every count) and a u64-shaped 2^64 (parsed from JSON the way the wire arrives) as plain digits, never an exponent', async () => {
    // The u64 literal never appears in source (eslint's no-loss-of-precision
    // would flag it); parsed from JSON it lands on the nearest double, 2^64.
    const wire = JSON.parse('{"total":18446744073709551615}') as { total: number }
    expect(wire.total).toBe(2 ** 64)
    const { channel } = await startWithCandidatesList(() => [])

    deliverCandidates(channel, { ...ZERO_SUMMARY, total: 4_294_967_295, candidate: wire.total })

    const line = screen.getByText(/^candidates: /)
    expect(line.textContent).toContain('candidates: 4294967295 total, 18446744073709552000 candidate,')
    expect(line.textContent).not.toContain('e+')
  })
})

describe('AgentPanel candidates table (slice 5)', () => {
  it('after a candidates event, calls candidates_list with exactly { runId } and renders the table -- name, size, sha256, type, class, attribution, state, action -- with nulls as "—", every refused row marked, and an Approve button only on the generated-heavy candidate rows (slice 5b)', async () => {
    const { channel, calls } = await startWithCandidatesList(() => SAMPLE_CANDIDATES)

    deliverCandidates(channel)

    const region = await screen.findByRole('region', { name: 'Candidates' })
    expect(calls).toEqual([{ runId: RUN_ID }])
    expect(Array.from(region.querySelectorAll('th')).map((header) => header.textContent)).toEqual([
      'name',
      'size',
      'sha256',
      'type',
      'class',
      'attribution',
      'state',
      'action',
    ])
    expect(candidateRows()).toEqual([
      [
        `${RUN_ID}/report.pdf`,
        '4096',
        'abababab',
        'pdf',
        'generated-heavy',
        'run',
        'candidate',
        'Approve',
      ],
      [
        `${RUN_ID}/stray.png`,
        '8',
        '11111111',
        'png',
        'generated-heavy',
        'unattributed',
        'candidate',
        'Approve',
      ],
      [`${RUN_ID}/linked.bin`, '—', '—', '—', '—', 'unattributed', 'outbox-linked refused', ''],
      [`${RUN_ID}/escape-link`, '—', '—', '—', '—', 'unattributed', 'outbox-escape refused', ''],
    ])
    const rows = Array.from(region.querySelectorAll('tbody tr'))
    expect(rows.map((row) => row.querySelector('mark')?.textContent ?? null)).toEqual([
      null,
      null,
      'refused',
      'refused',
    ])
    // The table sits beside the transcript, never inside it.
    expect(screen.getByLabelText('Agent transcript').contains(region)).toBe(false)
  })

  it('renders no "publication not available in this slice" line: the slice 5b approval affordance replaces it', async () => {
    const { channel } = await startWithCandidatesList(() => SAMPLE_CANDIDATES)

    deliverCandidates(channel)

    const region = await screen.findByRole('region', { name: 'Candidates' })
    expect(screen.queryByText('publication not available in this slice')).toBeNull()
    expect(region.textContent).not.toContain('not available')
  })

  it('renders an empty candidates_list as the header row alone, with no data rows and no button', async () => {
    const { channel } = await startWithCandidatesList(() => [])

    deliverCandidates(channel, ZERO_SUMMARY)

    const region = await screen.findByRole('region', { name: 'Candidates' })
    expect(region.querySelectorAll('th').length).toBe(8)
    expect(candidateRows()).toEqual([])
    expect(region.querySelectorAll('button').length).toBe(0)
  })

  it("the candidates region's only interactive elements are the action column's Approve buttons: the header row and every data cell are inert (no interactive elements or attributes), and clicking anywhere in the region -- the Approve buttons included, disabled while the run is active -- triggers no IPC", async () => {
    const { channel, invokeCount } = await startWithCountedInvokes((cmd) => {
      if (cmd === 'candidates_list') return SAMPLE_CANDIDATES
      return null
    })

    deliverCandidates(channel)

    const region = await screen.findByRole('region', { name: 'Candidates' })
    const interactive = Array.from(
      region.querySelectorAll('button, a, input, textarea, select, details, summary'),
    )
    expect(interactive.map((element) => element.tagName)).toEqual(['BUTTON', 'BUTTON'])
    expect(interactive.map((element) => element.textContent)).toEqual(['Approve', 'Approve'])
    expect(interactive.every((element) => (element as HTMLButtonElement).disabled)).toBe(true)
    expectNoInteractiveElements(region.querySelector('thead') as HTMLElement)
    for (const cell of Array.from(
      region.querySelectorAll<HTMLElement>('tbody td:not(:last-child)'),
    )) {
      expectNoInteractiveElements(cell)
    }

    const invokesBeforeClick = invokeCount()
    for (const element of [region, ...Array.from(region.querySelectorAll<HTMLElement>('*'))]) {
      fireEvent.click(element)
    }
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })
    expect(invokeCount()).toBe(invokesBeforeClick)
  })

  it('renders outbox-invalid from candidates_list as a plain catalogue code with its fixed message, no "untrusted", no stray detail, and no table, while the summary line stands', async () => {
    const { channel } = await startWithCandidatesList(() =>
      Promise.reject({
        code: 'outbox-invalid',
        message: 'the classification policy could not be loaded',
        detail: { recordedSha256Short: 'aaaaaaaa', observedSha256Short: 'bbbbbbbb' },
      }),
    )

    deliverCandidates(channel)

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('outbox-invalid: the classification policy could not be loaded')
    expect(banner.textContent).not.toContain('untrusted')
    expect(banner.textContent).not.toContain('aaaaaaaa')
    expect(banner.textContent).not.toContain('bbbbbbbb')
    expect(screen.queryByRole('region', { name: 'Candidates' })).toBeNull()
    expect(screen.getByLabelText('Agent transcript').textContent).toContain(CANDIDATES_LINE)
  })

  it('shows only "unexpected error" when candidates_list rejects with a plain Error, never its message (R3-005 analogue)', async () => {
    const leaky = 'boom: /home/someone/secret/outbox'
    const { channel } = await startWithCandidatesList(() => Promise.reject(new Error(leaky)))

    deliverCandidates(channel)

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('unexpected error')
    expect(document.body.textContent).not.toContain(leaky)
  })

  it('drops a candidates_list response that resolves after a new run has started (generation guard): the new run shows no table', async () => {
    let resolveList: (rows: Candidate[]) => void = () => {}
    let listCalls = 0
    const { channels } = await renderMultiRun((cmd) => {
      if (cmd === 'candidates_list') {
        listCalls += 1
        return new Promise<Candidate[]>((resolve) => {
          resolveList = resolve
        })
      }
      if (cmd === 'harness_stop') return { state: 'killed', code: null }
      throw new Error(`unexpected command: ${cmd}`)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    deliverCandidates(channels[0]!)
    await waitFor(() => {
      expect(listCalls).toBe(1)
    })

    // Run A ends and run B starts while A's candidates_list is still pending.
    act(() => {
      channels[0]!.onmessage({
        stream: 'state',
        body: { id: 7, seq: 10, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })
    await screen.findByText('exited (code 0)')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    expect(channels).toHaveLength(2)

    await act(async () => {
      resolveList(SAMPLE_CANDIDATES)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    expect(screen.queryByRole('region', { name: 'Candidates' })).toBeNull()
    expect(listCalls).toBe(1)
  })

  it('a candidates event carrying a foreign run id never triggers candidates_list and appends nothing', async () => {
    const { channel, calls } = await startWithCandidatesList(() => SAMPLE_CANDIDATES)

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: { id: 99, seq: 9, droppedBefore: 0, kind: 'candidates', payload: CANDIDATES_SUMMARY },
      })
    })
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

    expect(calls).toEqual([])
    expect(screen.getByLabelText('Agent transcript').textContent).not.toContain('candidates:')
    expect(screen.queryByRole('region', { name: 'Candidates' })).toBeNull()
  })

  it("keeps the previous run's candidates table when the next Start is rejected, since no run replaced it: the table returns as the echoed prompt is withdrawn (R3-019, R1-012 analogue)", async () => {
    let spawnCount = 0
    let channelRef: LiveChannel | undefined
    await renderReady((cmd, args) => {
      if (cmd === 'harness_spawn') {
        spawnCount += 1
        if (spawnCount === 1) {
          channelRef = (args as { onFrame: LiveChannel }).onFrame
          return 7
        }
        return Promise.reject({
          code: 'spawn-failed',
          message: 'failed to start the requested process',
        })
      }
      if (cmd === 'candidates_list') return SAMPLE_CANDIDATES
      throw new Error(`unexpected command: ${cmd}`)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await waitFor(() => {
      expect(channelRef).toBeDefined()
    })
    await screen.findByText('running')
    if (!channelRef) throw new Error('harness_spawn was not called')
    deliverCandidates(channelRef)
    await screen.findByRole('region', { name: 'Candidates' })
    act(() => {
      channelRef!.onmessage({
        stream: 'state',
        body: { id: 7, seq: 10, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })
    await screen.findByText('exited (code 0)')
    const runATranscript = screen.getByLabelText('Agent transcript').textContent

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('spawn-failed: failed to start the requested process')
    expect(spawnCount).toBe(2)
    expect(screen.getByRole('region', { name: 'Candidates' })).toBeTruthy()
    expect(candidateRows()).toHaveLength(4)
    // The rejected Start's echoed prompt is withdrawn, and run A's own
    // transcript, its echoed prompt included, is back whole.
    expect(screen.getByLabelText('Agent transcript').textContent).toBe(runATranscript)
  })

  /**
   * Renders a panel whose first `harness_spawn` starts run 7 and whose
   * later ones are held until the test rejects them, with `candidates_list`
   * answered by `answerList` (S8). Returns run 7's channel, every
   * `candidates_list` call's args, and the latest held spawn's rejection.
   */
  async function renderWithHeldNextSpawn(
    answerList: () => unknown,
    adapterId = 'claude-code',
    options?: MockOptions,
  ): Promise<{
    channel: () => LiveChannel
    listCalls: Record<string, unknown>[]
    rejectNext: (reason: unknown) => void
  }> {
    const channels: LiveChannel[] = []
    const listCalls: Record<string, unknown>[] = []
    let rejectNext: (reason: unknown) => void = () => {}
    await renderReady(
      (cmd, args) => {
        if (cmd === 'harness_spawn') {
          channels.push((args as { onFrame: LiveChannel }).onFrame)
          if (channels.length === 1) return 7
          return new Promise<number>((_resolve, reject) => {
            rejectNext = reject
          })
        }
        if (cmd === 'harness_stop') return { state: 'killed', code: null }
        if (cmd === 'candidates_list') {
          listCalls.push(args)
          return answerList()
        }
        throw new Error(`unexpected command: ${cmd}`)
      },
      adapterId,
      options,
    )
    return {
      channel: () => {
        const channel = channels[0]
        if (!channel) throw new Error('harness_spawn was not called')
        return channel
      },
      listCalls,
      rejectNext: (reason) => rejectNext(reason),
    }
  }

  async function startThenStop(): Promise<void> {
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')
  }

  async function refuseHeldSpawn(rejectNext: (reason: unknown) => void): Promise<void> {
    await act(async () => {
      rejectNext({ code: 'spawn-failed', message: 'failed to start the requested process' })
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    await screen.findByRole('alert')
  }

  it("restores the candidates the stopped run's own candidates event brought while the next Start was pending, with that run's adapter, when that Start is refused (S8)", async () => {
    const held = await renderWithHeldNextSpawn(() => SAMPLE_CANDIDATES, 'sandbox-cli', {
      outbox: OUTBOX_STATUS_VALID,
      adapters: [SAMPLE_ADAPTER, SANDBOX_ADAPTER],
    })
    await startThenStop()
    // The refused launch names another adapter than the stopped run's.
    await selectOption('Adapter', 'claude-code')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))

    deliverCandidates(held.channel())
    await waitFor(() => {
      expect(held.listCalls).toEqual([{ runId: RUN_ID }])
    })
    await act(async () => {
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    // Kept aside under the launch in flight, like the run's transcript.
    expect(screen.queryByRole('region', { name: 'Candidates' })).toBeNull()
    expect(screen.getByLabelText('Agent transcript').textContent).toBe('you: do the thing')

    await refuseHeldSpawn(held.rejectNext)

    expect(candidateRows()).toHaveLength(4)
    expect(screen.getByLabelText('Agent transcript').textContent).toBe(`you: do the thing${CANDIDATES_LINE}`)
    // The table's scope line follows the run that produced it.
    const block = await openApproval(REPORT_NAME)
    const lines = Array.from(block.querySelectorAll('p')).map((line) => line.textContent)
    expect(lines).toContain('scope: sandbox-enforced')
    expect(lines).not.toContain('scope: advisory')
  })

  it("restores the candidates a fetch started before the next Start brought while that Start was pending, when it is refused (S8)", async () => {
    let resolveList: (rows: Candidate[]) => void = () => {}
    const held = await renderWithHeldNextSpawn(
      () =>
        new Promise<Candidate[]>((resolve) => {
          resolveList = resolve
        }),
    )
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    deliverCandidates(held.channel())
    await waitFor(() => {
      expect(held.listCalls).toHaveLength(1)
    })
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))

    await act(async () => {
      resolveList(SAMPLE_CANDIDATES)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    expect(screen.queryByRole('region', { name: 'Candidates' })).toBeNull()

    await refuseHeldSpawn(held.rejectNext)

    expect(candidateRows()).toHaveLength(4)
  })

  it("restores the candidates applied in the click's own tick, not the click's render, when the next Start is refused (S8)", async () => {
    let resolveList: (rows: Candidate[]) => void = () => {}
    const held = await renderWithHeldNextSpawn(
      () =>
        new Promise<Candidate[]>((resolve) => {
          resolveList = resolve
        }),
    )
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    deliverCandidates(held.channel())
    await waitFor(() => {
      expect(held.listCalls).toHaveLength(1)
    })
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')
    const start = screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement
    expect(start.disabled).toBe(false)

    // One tick: the inventory is applied, not yet rendered, when the click
    // lands, so the click's own render does not hold it.
    await act(async () => {
      resolveList(SAMPLE_CANDIDATES)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
      start.click()
    })
    await refuseHeldSpawn(held.rejectNext)

    expect(candidateRows()).toHaveLength(4)
  })

  it("a new Start whose spawn resolves clears the previous run's candidates table along with the transcript", async () => {
    let listCalls = 0
    const { channels } = await renderMultiRun((cmd) => {
      if (cmd === 'candidates_list') {
        listCalls += 1
        return SAMPLE_CANDIDATES
      }
      if (cmd === 'harness_stop') return { state: 'killed', code: null }
      throw new Error(`unexpected command: ${cmd}`)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    deliverCandidates(channels[0]!)
    await screen.findByRole('region', { name: 'Candidates' })
    act(() => {
      channels[0]!.onmessage({
        stream: 'state',
        body: { id: 7, seq: 10, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })
    await screen.findByText('exited (code 0)')

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')

    expect(screen.queryByRole('region', { name: 'Candidates' })).toBeNull()
    expect(listCalls).toBe(1)
    // The new run's echoed prompt alone: run A's lines are gone.
    expect(screen.getByLabelText('Agent transcript').textContent).toBe('you: do the thing')
  })

  it('the candidates_list continuation no-ops after unmount', async () => {
    let channelRef: LiveChannel | undefined
    let resolveList: (rows: Candidate[]) => void = () => {}
    let listCalled = false
    mockIPC(
      defaultHandlers((cmd, args) => {
        if (cmd === 'harness_spawn') {
          channelRef = (args as { onFrame: LiveChannel }).onFrame
          return 7
        }
        if (cmd === 'candidates_list') {
          listCalled = true
          return new Promise<Candidate[]>((resolve) => {
            resolveList = resolve
          })
        }
        throw new Error(`unexpected command: ${cmd}`)
      }),
    )

    const { unmount } = render(<AgentPanel />)
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await waitFor(() => {
      expect(channelRef).toBeDefined()
    })
    await screen.findByText('running')
    if (!channelRef) throw new Error('harness_spawn was not called')
    deliverCandidates(channelRef)
    await waitFor(() => {
      expect(listCalled).toBe(true)
    })
    unmount()

    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    resolveList(SAMPLE_CANDIDATES)
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })
})

describe('AgentPanel continuations rejected after unmount (slice 5 review, R3-016)', () => {
  it('the outbox_status continuation no-ops when the fetch rejects after unmount: nothing thrown, no console.error, no alert', async () => {
    let rejectStatus: (reason: unknown) => void = () => {}
    let statusCalled = false
    mockMountWithOutbox(() => {
      statusCalled = true
      return new Promise<OutboxStatus>((_resolve, reject) => {
        rejectStatus = reject
      })
    })

    const { unmount } = render(<AgentPanel />)
    await waitFor(() => {
      expect(statusCalled).toBe(true)
    })
    unmount()

    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    rejectStatus({ code: 'outbox-unavailable', message: 'the outbox status could not be computed' })
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

    expect(consoleErrorSpy).not.toHaveBeenCalled()
    expect(document.body.querySelector('[role="alert"]')).toBeNull()
    consoleErrorSpy.mockRestore()
  })

  it('the candidates_list continuation no-ops when the fetch rejects after unmount: nothing thrown, no console.error, no alert', async () => {
    let channelRef: LiveChannel | undefined
    let rejectList: (reason: unknown) => void = () => {}
    let listCalled = false
    mockIPC(
      defaultHandlers((cmd, args) => {
        if (cmd === 'harness_spawn') {
          channelRef = (args as { onFrame: LiveChannel }).onFrame
          return 7
        }
        if (cmd === 'candidates_list') {
          listCalled = true
          return new Promise<Candidate[]>((_resolve, reject) => {
            rejectList = reject
          })
        }
        throw new Error(`unexpected command: ${cmd}`)
      }),
    )

    const { unmount } = render(<AgentPanel />)
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await waitFor(() => {
      expect(channelRef).toBeDefined()
    })
    await screen.findByText('running')
    if (!channelRef) throw new Error('harness_spawn was not called')
    deliverCandidates(channelRef)
    await waitFor(() => {
      expect(listCalled).toBe(true)
    })
    unmount()

    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    rejectList({ code: 'invalid-request', message: 'no run with that id is remembered' })
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

    expect(consoleErrorSpy).not.toHaveBeenCalled()
    expect(document.body.querySelector('[role="alert"]')).toBeNull()
    consoleErrorSpy.mockRestore()
  })
})

describe('AgentPanel candidates content security (slice 5, RCS-001)', () => {
  const esc = String.fromCharCode(0x1b)
  /** U+202E RIGHT-TO-LEFT OVERRIDE, built from its code point so no bidi control sits in this source file. */
  const rlo = String.fromCodePoint(0x202e)

  it('renders a candidate name carrying a literal <b>, a C0 byte, a bidi override and a "../" traversal sequence as text: no <b> element, controls stripped, the traversal kept as data the renderer never resolves', async () => {
    const { channel } = await startWithCandidatesList(() => [
      { ...SAMPLE_CANDIDATES[0]!, name: `../../<b>etc</b>/pass${esc}wd${rlo}` },
    ])

    deliverCandidates(channel)

    const region = await screen.findByRole('region', { name: 'Candidates' })
    expect(candidateRows()[0]?.[0]).toBe('../../<b>etc</b>/passwd')
    expect(region.querySelector('b')).toBeNull()
    expect(region.querySelector('a')).toBeNull()
    expect(region.querySelector('[href]')).toBeNull()
    expect(region.textContent).not.toContain(esc)
    expect(region.textContent).not.toContain(rlo)
  })

  it('renders a sha256Short with non-hex characters, and a detectedType carrying a <b> tag, as text', async () => {
    const { channel } = await startWithCandidatesList(() => [
      { ...SAMPLE_CANDIDATES[0]!, sha256Short: 'zz<b>!?', detectedType: '<b>pdf</b>' },
    ])

    deliverCandidates(channel)

    const region = await screen.findByRole('region', { name: 'Candidates' })
    expect(candidateRows()[0]?.[2]).toBe('zz<b>!?')
    expect(candidateRows()[0]?.[3]).toBe('<b>pdf</b>')
    expect(region.querySelector('b')).toBeNull()
  })
})

describe('AgentPanel launch watchdog error codes (#185)', () => {
  it.each([
    ['launch-panicked', 'the launch panicked after reaching step `gate`'],
    [
      'launch-timed-out',
      'the launch did not finish within 30 seconds; last step reached: `run-preparation`',
    ],
  ])(
    'renders %s from harness_spawn as a plain catalogue code naming the last step reached, no "untrusted"; the echoed prompt is withdrawn and Start re-enabled',
    async (code, message) => {
      await renderReady((cmd) => {
        if (cmd === 'harness_spawn') return Promise.reject({ code, message })
        throw new Error(`unexpected command: ${cmd}`)
      })

      fireEvent.click(screen.getByRole('button', { name: 'Start' }))

      const banner = await screen.findByRole('alert')
      expect(banner.textContent).toBe(`${code}: ${message}`)
      expect(banner.textContent).not.toContain('untrusted')
      expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
        false,
      )
      expect(screen.getByLabelText('Agent transcript').querySelectorAll('li').length).toBe(0)
    },
  )
})

describe('AgentPanel outbox error codes (slice 5, R3-013 analogue)', () => {
  it('renders outbox-unavailable from harness_spawn as a plain catalogue code with its fixed message, no "untrusted" and no stray detail; nothing spawned, so the echoed prompt is withdrawn and Start re-enabled', async () => {
    await renderReady((cmd) => {
      if (cmd === 'harness_spawn') {
        return Promise.reject({
          code: 'outbox-unavailable',
          message: 'something already sits at the run subdirectory path; remove it and relaunch',
          detail: { recordedSha256Short: 'aaaaaaaa', observedSha256Short: 'bbbbbbbb' },
        })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe(
      'outbox-unavailable: something already sits at the run subdirectory path; remove it and relaunch',
    )
    expect(banner.textContent).not.toContain('untrusted')
    expect(banner.textContent).not.toContain('aaaaaaaa')
    expect(banner.textContent).not.toContain('bbbbbbbb')
    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      false,
    )
    expect(screen.getByLabelText('Agent transcript').querySelectorAll('li').length).toBe(0)
  })
})

// -- Slice 5b: approval and publication --

const PUBLICATION_ID = '2a91ea59fc5047831d97dbaebd763a3de37a5b382b683be59d10d6bdcdd92d4e'
const CATALOG_ID = `main/${PUBLICATION_ID}`

/**
 * `publications_list`'s registered record for the fixture publication
 * (`docs/spike-log.md` § Slice 5b, IPC shapes): the reference is AEC-001's
 * `ref` with the Catalog identity as locator, `names` the sanitized display
 * name plus an alias a later identical publication added, `availability`
 * this device's own observation. Never a device path.
 */
const REGISTERED_PUBLICATION: Publication = {
  publicationId: PUBLICATION_ID,
  state: 'registered',
  reference: { kind: 'artifact', id: PUBLICATION_ID, locator: CATALOG_ID },
  providerState: 'pending',
  providerReason: 'no-remote',
  catalogId: CATALOG_ID,
  names: ['report.pdf', 'report-copy.pdf'],
  availability: 'local',
}

/**
 * A registration that failed after a verified `published-local`: no
 * reference, provider state or Catalog identity yet (HAP-001-R24, R29).
 */
const PENDING_PUBLICATION: Publication = {
  publicationId: 'b'.repeat(64),
  state: 'registration-pending',
  reference: null,
  providerState: null,
  providerReason: null,
  catalogId: null,
  names: ['stray.png'],
  availability: 'local',
}

const PUBLICATION_HEADERS = [
  'names',
  'state',
  'provider state',
  'reference',
  'catalog id',
  'availability',
]

/**
 * Mounts the panel's IPC with an active workspace and a valid outbox whose
 * `publications_list` answers whatever `answer` returns (records, or a
 * rejection built lazily inside the handler); `onCommand` handles anything
 * further.
 */
function mockMountWithPublications(
  answer: () => unknown,
  onCommand?: (cmd: string, args: Record<string, unknown>) => unknown,
) {
  mockIPC((cmd, args) => {
    if (cmd === 'workspace_current') return { displayPath: '/home/user/project', workArea: 'valid' }
    if (cmd === 'adapters_list') return [SAMPLE_ADAPTER, PTY_ADAPTER]
    if (cmd === 'approvals_list') return [sampleApproval({ approvalId: '42' })]
    if (cmd === 'outbox_status') return OUTBOX_STATUS_VALID
    if (cmd === 'publications_list') return answer()
    if (cmd === 'recovery_list') return []
    if (onCommand) return onCommand(cmd, args as Record<string, unknown>)
    throw new Error(`unexpected command: ${cmd}`)
  })
}

/** The publications table's data rows, each as its cells' text. */
function publicationRows(): string[][] {
  const region = screen.getByRole('region', { name: 'Publications' })
  return Array.from(region.querySelectorAll('tbody tr')).map((row) =>
    Array.from(row.querySelectorAll('td')).map((cell) => cell.textContent ?? ''),
  )
}

describe('AgentPanel publications table (slice 5b)', () => {
  it("calls publications_list on mount and renders the Publications table -- names, state, provider state, reference, catalog id, availability -- with the record's facts, the names joined, the catalog id short, and the table outside the transcript", async () => {
    mockMountWithPublications(() => [REGISTERED_PUBLICATION])

    render(<AgentPanel />)

    const region = await screen.findByRole('region', { name: 'Publications' })
    expect(Array.from(region.querySelectorAll('th')).map((header) => header.textContent)).toEqual(
      PUBLICATION_HEADERS,
    )
    expect(publicationRows()).toEqual([
      ['report.pdf, report-copy.pdf', 'registered', 'pending', CATALOG_ID, 'main/2a91ea59', 'local'],
    ])
    expect(screen.getByLabelText('Agent transcript').contains(region)).toBe(false)
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('renders a registration-pending record with "—" for its null provider state, reference and catalog id', async () => {
    mockMountWithPublications(() => [REGISTERED_PUBLICATION, PENDING_PUBLICATION])

    render(<AgentPanel />)

    await screen.findByRole('region', { name: 'Publications' })
    expect(publicationRows()[1]).toEqual([
      'stray.png',
      'registration-pending',
      '—',
      '—',
      '—',
      'local',
    ])
  })

  it('renders an empty publications_list as the section with the header row and no data rows', async () => {
    mockMountWithPublications(() => [])

    render(<AgentPanel />)

    const region = await screen.findByRole('region', { name: 'Publications' })
    expect(region.querySelectorAll('th').length).toBe(6)
    expect(publicationRows()).toEqual([])
  })

  it('calls publications_list on mount and renders no Publications section and no alert when it rejects workspace-unavailable (no workspace picked)', async () => {
    let listCalls = 0
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return null
      if (cmd === 'adapters_list') return [SAMPLE_ADAPTER]
      if (cmd === 'approvals_list') return [sampleApproval()]
      if (cmd === 'outbox_status') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'publications_list') {
        listCalls += 1
        return Promise.reject(OUTBOX_NO_WORKSPACE)
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)

    await waitFor(() => {
      expect(listCalls).toBe(1)
    })
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })
    expect(screen.queryByRole('region', { name: 'Publications' })).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('fetches publications_list again after a successful workspace pick: no section before the pick, the table after it', async () => {
    let picked = false
    let listCalls = 0
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return null
      if (cmd === 'adapters_list') return [SAMPLE_ADAPTER]
      if (cmd === 'approvals_list') return [sampleApproval()]
      if (cmd === 'outbox_status') {
        return picked ? OUTBOX_STATUS_VALID : Promise.reject(OUTBOX_NO_WORKSPACE)
      }
      if (cmd === 'publications_list') {
        listCalls += 1
        return picked ? [REGISTERED_PUBLICATION] : Promise.reject(OUTBOX_NO_WORKSPACE)
      }
      if (cmd === 'workspace_pick') {
        picked = true
        return { displayPath: '/home/user/project', workArea: 'valid' }
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)
    await waitFor(() => {
      expect(listCalls).toBe(1)
    })
    expect(screen.queryByRole('region', { name: 'Publications' })).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))

    await screen.findByText('/home/user/project')
    await screen.findByRole('region', { name: 'Publications' })
    expect(publicationRows()).toHaveLength(1)
    expect(listCalls).toBe(2)
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('drops a stale mount-time publications_list response that resolves after the pick-time response (sequenced fetch)', async () => {
    let resolveMountList: (records: Publication[]) => void = () => {}
    let listCalls = 0
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return null
      if (cmd === 'adapters_list') return [SAMPLE_ADAPTER]
      if (cmd === 'approvals_list') return [sampleApproval()]
      if (cmd === 'outbox_status') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'publications_list') {
        listCalls += 1
        if (listCalls === 1) {
          return new Promise<Publication[]>((resolve) => {
            resolveMountList = resolve
          })
        }
        return [REGISTERED_PUBLICATION]
      }
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/project', workArea: 'valid' }
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)
    await waitFor(() => {
      expect(listCalls).toBe(1)
    })
    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await screen.findByRole('region', { name: 'Publications' })
    expect(publicationRows()).toHaveLength(1)
    expect(listCalls).toBe(2)

    await act(async () => {
      resolveMountList([PENDING_PUBLICATION])
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(publicationRows()).toEqual([
      ['report.pdf, report-copy.pdf', 'registered', 'pending', CATALOG_ID, 'main/2a91ea59', 'local'],
    ])
  })

  // The code a **corrupt** catalog reaches this banner with changed in
  // slice 5e: `CatalogStoreError::Corrupt` rendered `catalog-unavailable`
  // through slice 5d and renders `catalog-corrupt` now, with its own fixed
  // message, because a corrupt catalog has a repair to offer and an
  // unreadable one has not. The test is corrected rather than dropped --
  // the banner's behaviour is unchanged and is still what it pins.
  it('shows the banner for catalog-corrupt from publications_list as a plain catalogue code with its fixed message, no "untrusted", no stray detail and no section, and leaves the panel usable', async () => {
    mockMountWithPublications(() =>
      Promise.reject({
        code: 'catalog-corrupt',
        message: 'the catalog is corrupt; preview the repair to see which lines',
        detail: { recordedSha256Short: 'aaaaaaaa', observedSha256Short: 'bbbbbbbb' },
      }),
    )

    render(<AgentPanel />)

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe(
      'catalog-corrupt: the catalog is corrupt; preview the repair to see which lines',
    )
    expect(banner.textContent).not.toContain('untrusted')
    expect(banner.textContent).not.toContain('aaaaaaaa')
    expect(screen.queryByRole('region', { name: 'Publications' })).toBeNull()
    const approvalSelect = (await screen.findByLabelText('Approval')) as HTMLSelectElement
    await waitFor(() => {
      expect(Array.from(approvalSelect.options).map((option) => option.value)).toContain('42')
    })
    expect(
      (screen.getByRole('button', { name: 'Pick workspace' }) as HTMLButtonElement).disabled,
    ).toBe(false)
  })

  it('shows only "unexpected error" when publications_list rejects with a plain Error, never its message', async () => {
    mockMountWithPublications(() => Promise.reject(new Error('catalog path /secret/catalog.jsonl')))

    render(<AgentPanel />)

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('unexpected error')
    expect(document.body.textContent).not.toContain('/secret/catalog.jsonl')
  })

  it('the publications_list continuation no-ops after unmount: nothing thrown, no console.error', async () => {
    let resolveList: (records: Publication[]) => void = () => {}
    let listCalled = false
    mockMountWithPublications(() => {
      listCalled = true
      return new Promise<Publication[]>((resolve) => {
        resolveList = resolve
      })
    })

    const { unmount } = render(<AgentPanel />)
    await waitFor(() => {
      expect(listCalled).toBe(true)
    })
    unmount()

    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    resolveList([REGISTERED_PUBLICATION])
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })

  it('the publications_list continuation no-ops when the fetch rejects after unmount: nothing thrown, no console.error, no alert', async () => {
    let rejectList: (reason: unknown) => void = () => {}
    let listCalled = false
    mockMountWithPublications(() => {
      listCalled = true
      return new Promise<Publication[]>((_resolve, reject) => {
        rejectList = reject
      })
    })

    const { unmount } = render(<AgentPanel />)
    await waitFor(() => {
      expect(listCalled).toBe(true)
    })
    unmount()

    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    rejectList({
      code: 'catalog-corrupt',
      message: 'the catalog is corrupt; preview the repair to see which lines',
    })
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

    expect(consoleErrorSpy).not.toHaveBeenCalled()
    expect(document.body.querySelector('[role="alert"]')).toBeNull()
    consoleErrorSpy.mockRestore()
  })
})

describe('AgentPanel publications content security (slice 5b, RCS-001)', () => {
  const esc = String.fromCharCode(0x1b)
  /** U+202E RIGHT-TO-LEFT OVERRIDE, built from its code point so no bidi control sits in this source file. */
  const rlo = String.fromCodePoint(0x202e)

  it('renders a display name carrying a literal <b>, a C0 byte and a bidi override as text with no <b> element, and the reference locator and catalog id as text with no anchor and no href', async () => {
    mockMountWithPublications(() => [
      { ...REGISTERED_PUBLICATION, names: [`<b>report</b>${esc}.pdf${rlo}`, 'plain.pdf'] },
    ])

    render(<AgentPanel />)

    const region = await screen.findByRole('region', { name: 'Publications' })
    expect(publicationRows()[0]?.[0]).toBe('<b>report</b>.pdf, plain.pdf')
    expect(publicationRows()[0]?.[3]).toBe(CATALOG_ID)
    expect(publicationRows()[0]?.[4]).toBe('main/2a91ea59')
    expect(region.querySelector('b')).toBeNull()
    expect(region.querySelector('a')).toBeNull()
    expect(region.querySelector('[href]')).toBeNull()
    expect(region.textContent).not.toContain(esc)
    expect(region.textContent).not.toContain(rlo)
  })
})

/**
 * The short digest of `report.pdf` as the row lists it -- what the user
 * types to approve (slice 2's shape); the row's own full `sha256` is what
 * the request carries, never the typed value.
 */
const REPORT_SHORT = 'abababab'

/**
 * `artifact_approve`'s payload for the fixture run's attributed entry
 * (`docs/spike-log.md` § Slice 5b, IPC shapes): the identity-bound facts,
 * the destination asset root identity, the act-as identity, the derived
 * ids. Never a device path.
 */
const SAMPLE_ARTIFACT_APPROVAL: ArtifactApproval = {
  approvalId: '23121521465ad9be',
  publicationId: PUBLICATION_ID,
  runId: RUN_ID,
  name: `${RUN_ID}/report.pdf`,
  displayName: 'report.pdf',
  sha256Short: 'abababab',
  size: 4096,
  detectedType: 'pdf',
  class: 'generated-heavy',
  attribution: { kind: 'run', runId: RUN_ID },
  assetRootId: 'main',
  actAs: 'device-local-user',
  approvedAt: 1725782401000,
  recoveredFrom: null,
  handleHeld: true,
}

const APPROVED_REPORT_CELL = 'approved 23121521465ad9be — report.pdf, asset root main Publish'

/** Ends run `id` with a terminal state frame, so the run guards release the approval controls. */
async function endRun(channel: LiveChannel, id = 7, seq = 10): Promise<void> {
  act(() => {
    channel.onmessage({
      stream: 'state',
      body: { id, seq, droppedBefore: 0, state: 'exited', code: 0 },
    })
  })
  await screen.findByText('exited (code 0)')
}

/** The candidates table's data row whose name cell reads `name`. */
function candidateRow(name: string): HTMLElement {
  const region = screen.getByRole('region', { name: 'Candidates' })
  const row = Array.from(region.querySelectorAll<HTMLElement>('tbody tr')).find(
    (candidate) => candidate.querySelector('td')?.textContent === name,
  )
  if (!row) throw new Error(`no candidates row named ${name}`)
  return row
}

/** The action cell of the row named `name`, as text. */
function actionCell(name: string): string {
  const cells = candidateRow(name).querySelectorAll('td')
  return cells[cells.length - 1]?.textContent ?? ''
}

/**
 * Starts a run whose inventory is the sample candidates, ends it (the
 * approval controls are frozen while a run is active), and returns the
 * live Channel plus every IPC call made from then on -- `onCommand`
 * answers the approval and publication commands a test drives.
 */
async function startInventoryAndEndRun(
  onCommand?: (cmd: string, args: Record<string, unknown>) => unknown,
  // A valid outbox whose policy declares the asset root `main` by default:
  // the approval block shows its destination from the outbox status and
  // will not approve toward an unknown or unconfigured one.
  options: MockOptions = { outbox: OUTBOX_STATUS_VALID },
  adapterId = 'claude-code',
): Promise<{ channel: LiveChannel; calls: { cmd: string; args: Record<string, unknown> }[] }> {
  const calls: { cmd: string; args: Record<string, unknown> }[] = []
  const channel = await startAndCaptureChannel(
    (cmd, args) => {
      calls.push({ cmd, args })
      if (cmd === 'candidates_list') return SAMPLE_CANDIDATES
      if (onCommand) return onCommand(cmd, args)
      throw new Error(`unexpected command: ${cmd}`)
    },
    adapterId,
    options,
  )
  deliverCandidates(channel)
  await screen.findByRole('region', { name: 'Candidates' })
  await endRun(channel)
  return { channel, calls }
}

const APPROVAL_INPUT_LABEL = /Type the short digest/

/**
 * A fixture adapter with a stricter scope mode than the two built-ins, so
 * the block's `scope:` line can be shown to follow the adapter the run was
 * started with rather than the current selection. Metadata only, like the
 * real descriptors.
 */
const SANDBOX_ADAPTER: AdapterDescriptor = {
  id: 'sandbox-cli',
  displayName: 'Sandbox CLI',
  transportClass: 'structured-streaming-cli',
  promptChannel: 'stdin-then-close',
  scopeMode: 'sandbox-enforced',
  notes: 'fixture: a sandbox-enforced scope mode',
}

/** Clicks the Approve button of the row named `name` and returns the approval block it opens. */
async function openApproval(name: string): Promise<HTMLElement> {
  fireEvent.click(within(candidateRow(name)).getByRole('button', { name: 'Approve' }))
  return screen.findByLabelText('Publication approval')
}

function approvalInput(): HTMLInputElement {
  return screen.getByLabelText(APPROVAL_INPUT_LABEL) as HTMLInputElement
}

function confirmButton(): HTMLButtonElement {
  return screen.getByRole('button', { name: 'Approve publication' }) as HTMLButtonElement
}

function typeDigest(value: string): void {
  fireEvent.change(approvalInput(), { target: { value } })
}

/** Types the report's full digest and clicks the final button. */
function confirmReportApproval(): void {
  typeDigest(REPORT_SHORT)
  fireEvent.click(confirmButton())
}

describe('AgentPanel approval affordance (slice 5b, HAP-001-R22, TM-001-R7)', () => {
  it("Approve opens a block, inside the Candidates region and outside the transcript, showing the candidate's identity-bound facts verbatim -- name, class, type, size, sha256, attribution with its run id -- then the destination (the outbox status's asset root) and the scope mode of the run's adapter, and the fixed act-as line; opening it invokes nothing, the input opens empty and the final button disabled", async () => {
    const { calls } = await startInventoryAndEndRun()
    const invokesBefore = calls.length

    const block = await openApproval(`${RUN_ID}/report.pdf`)

    expect(Array.from(block.querySelectorAll('p')).map((line) => line.textContent)).toEqual([
      `name: ${RUN_ID}/report.pdf`,
      'class: generated-heavy',
      'type: pdf',
      'size: 4096',
      `sha256: ${REPORT_SHA256}`,
      'sha256 short: abababab',
      `attribution: run ${RUN_ID}`,
      'destination: asset root main',
      'scope: advisory',
      'act as: device-local-user',
    ])
    expect(calls.length).toBe(invokesBefore)
    expect(approvalInput().value).toBe('')
    expect(confirmButton().disabled).toBe(true)
    expect(screen.getByRole('region', { name: 'Candidates' }).contains(block)).toBe(true)
    expect(screen.getByLabelText('Agent transcript').contains(block)).toBe(false)
  })

  it('shows the unattributed fact for an unattributed candidate: "attribution: unattributed", with no run id standing in for a producer', async () => {
    await startInventoryAndEndRun()

    const block = await openApproval(`${RUN_ID}/stray.png`)

    const lines = Array.from(block.querySelectorAll('p')).map((line) => line.textContent)
    expect(lines).toContain('attribution: unattributed')
    expect(lines).toContain(`sha256: ${STRAY_SHA256}`)
    expect(lines).toContain('sha256 short: 11111111')
    expect(lines).toContain(`name: ${RUN_ID}/stray.png`)
    expect(lines.filter((line) => line?.startsWith('attribution:'))).toEqual([
      'attribution: unattributed',
    ])
  })

  it('shows "destination: unconfigured" when the outbox status carries no asset root id, and keeps the final button disabled with the right short digest typed -- the shell would refuse with destination-invalid (HAP-001-R22, R1-002)', async () => {
    const { calls } = await startInventoryAndEndRun(undefined, {
      outbox: { ...OUTBOX_STATUS_VALID, assetRootId: null },
    })

    const block = await openApproval(`${RUN_ID}/report.pdf`)

    const lines = Array.from(block.querySelectorAll('p')).map((line) => line.textContent)
    expect(lines).toContain('destination: unconfigured')
    expect(lines).not.toContain('destination: asset root main')
    typeDigest(REPORT_SHORT)
    expect(confirmButton().disabled).toBe(true)
    fireEvent.click(confirmButton())
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })
    expect(calls.filter((call) => call.cmd === 'artifact_approve')).toHaveLength(0)
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('shows "destination: unknown" while no outbox status is known at all, and keeps the final button disabled with the right short digest typed', async () => {
    const { calls } = await startInventoryAndEndRun(undefined, {})

    const block = await openApproval(`${RUN_ID}/report.pdf`)

    const lines = Array.from(block.querySelectorAll('p')).map((line) => line.textContent)
    expect(lines).toContain('destination: unknown')
    typeDigest(REPORT_SHORT)
    expect(confirmButton().disabled).toBe(true)
    fireEvent.click(confirmButton())
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })
    expect(calls.filter((call) => call.cmd === 'artifact_approve')).toHaveLength(0)
  })

  it("shows the scope mode of the adapter the run was started with, from its descriptor and not from the current selection: a run started with a sandbox-enforced adapter keeps 'scope: sandbox-enforced' after the selection moves to an advisory one", async () => {
    await startInventoryAndEndRun(
      undefined,
      { outbox: OUTBOX_STATUS_VALID, adapters: [SAMPLE_ADAPTER, SANDBOX_ADAPTER] },
      'sandbox-cli',
    )
    // The run has ended, so the selection controls are live again.
    await selectOption('Adapter', 'claude-code')

    const block = await openApproval(`${RUN_ID}/report.pdf`)

    const lines = Array.from(block.querySelectorAll('p')).map((line) => line.textContent)
    expect(lines).toContain('scope: sandbox-enforced')
    expect(lines).not.toContain('scope: advisory')
  })

  it("enables the final button only when the typed value equals the row's sha256Short exactly -- never for the fixed phrase, uppercase hex, another row's short digest, a 7- or 9-character prefix, or the full digest", async () => {
    await startInventoryAndEndRun()
    await openApproval(`${RUN_ID}/report.pdf`)

    typeDigest('approve')
    expect(confirmButton().disabled).toBe(true)
    typeDigest('ABABABAB')
    expect(confirmButton().disabled).toBe(true)
    typeDigest('11111111')
    expect(confirmButton().disabled).toBe(true)
    typeDigest('abababa')
    expect(confirmButton().disabled).toBe(true)
    typeDigest('ababababa')
    expect(confirmButton().disabled).toBe(true)
    typeDigest(REPORT_SHA256)
    expect(confirmButton().disabled).toBe(true)
    typeDigest(REPORT_SHORT)
    expect(confirmButton().disabled).toBe(false)
  })

  it("no harness string pre-fills or enables the approval (TM-001-R1): a publish proposal naming the entry by its exact full digest leaves the input empty and the final button disabled, and setting the input's value programmatically with no input event leaves it disabled too", async () => {
    const channel = await startAndCaptureChannel(
      (cmd) => {
        if (cmd === 'candidates_list') return SAMPLE_CANDIDATES
        throw new Error(`unexpected command: ${cmd}`)
      },
      'claude-code',
      { outbox: OUTBOX_STATUS_VALID },
    )
    // The harness's own proposal, naming the very row by the very digest
    // the row carries: content, and never an approval input.
    deliverPublishProposal(channel, [{ name: 'report.pdf', sha256: REPORT_SHA256 }])
    deliverCandidates(channel)
    await screen.findByRole('region', { name: 'Candidates' })
    await endRun(channel)

    await openApproval(`${RUN_ID}/report.pdf`)

    expect(approvalInput().value).toBe('')
    expect(confirmButton().disabled).toBe(true)
    // What a script-driven pre-fill would do: set the DOM value with no
    // input event. React's controlled input never sees it -- its state,
    // and so the gate, stays on the empty string.
    approvalInput().value = REPORT_SHORT
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })
    expect(approvalInput().value).toBe(REPORT_SHORT)
    expect(confirmButton().disabled).toBe(true)
    // The user's own typing is what enables it. (React's value tracker
    // treats a change event carrying the very string already set on the
    // node as no change, so the typed sequence passes through another
    // value first -- a test-harness detail, not a property of the gate.)
    typeDigest('')
    expect(confirmButton().disabled).toBe(true)
    typeDigest(REPORT_SHORT)
    expect(confirmButton().disabled).toBe(false)
  })

  it('the final button calls artifact_approve with exactly { runId, name, sha256 } -- the inventory\'s run id, the row\'s name, the row\'s own full digest and never the typed value -- and on success the row\'s action cell shows "approved <approvalId> — <displayName>, asset root <assetRootId>" with a Publish button, its Approve button gone, the block closed, the other rows untouched', async () => {
    const { calls } = await startInventoryAndEndRun((cmd) => {
      if (cmd === 'artifact_approve') return SAMPLE_ARTIFACT_APPROVAL
      throw new Error(`unexpected command: ${cmd}`)
    })
    await openApproval(`${RUN_ID}/report.pdf`)

    confirmReportApproval()

    await waitFor(() => {
      expect(actionCell(`${RUN_ID}/report.pdf`)).toBe(APPROVED_REPORT_CELL)
    })
    const approveCalls = calls.filter((call) => call.cmd === 'artifact_approve')
    expect(approveCalls).toHaveLength(1)
    expect(approveCalls[0]?.args).toEqual({
      runId: RUN_ID,
      name: `${RUN_ID}/report.pdf`,
      sha256: REPORT_SHA256,
    })
    expect(Object.keys(approveCalls[0]!.args).sort()).toEqual(['name', 'runId', 'sha256'])
    expect(approveCalls[0]?.args.sha256).toHaveLength(64)
    expect(approveCalls[0]?.args.sha256).not.toBe(REPORT_SHORT)
    const report = candidateRow(`${RUN_ID}/report.pdf`)
    expect(within(report).queryByRole('button', { name: 'Approve' })).toBeNull()
    expect(within(report).getByRole('button', { name: 'Publish' })).toBeTruthy()
    expect(screen.queryByLabelText('Publication approval')).toBeNull()
    expect(actionCell(`${RUN_ID}/stray.png`)).toBe('Approve')
    expect(actionCell(`${RUN_ID}/linked.bin`)).toBe('')
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('renders refused from artifact_approve as a plain catalogue code with its message, no "untrusted" and no stray detail; the row keeps its Approve button, the block stays open with the typed digest kept and the final button enabled again', async () => {
    await startInventoryAndEndRun((cmd) => {
      if (cmd === 'artifact_approve') {
        return Promise.reject({
          code: 'refused',
          message: "the candidate's digest does not match the approval request",
          detail: { recordedSha256Short: 'aaaaaaaa', observedSha256Short: 'bbbbbbbb' },
        })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })
    await openApproval(`${RUN_ID}/report.pdf`)

    confirmReportApproval()

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe(
      "refused: the candidate's digest does not match the approval request",
    )
    expect(banner.textContent).not.toContain('untrusted')
    expect(banner.textContent).not.toContain('aaaaaaaa')
    expect(actionCell(`${RUN_ID}/report.pdf`)).toBe('Approve')
    expect(screen.getByLabelText('Publication approval')).toBeTruthy()
    expect(approvalInput().value).toBe(REPORT_SHORT)
    await waitFor(() => {
      expect(confirmButton().disabled).toBe(false)
    })
  })

  it.each([
    ['destination-invalid', 'the project declares no asset root'],
    ['work-area-invalid', 'the product work area resolves inside a registered workspace root'],
    ['invalid-request', 'no run with that id is remembered'],
    ['outbox-invalid', 'the classification policy could not be loaded'],
    ['workspace-unavailable', 'no workspace has been picked yet'],
    // The backend mirror of the frozen surface: the shell refuses while any
    // supervised process runs, even a request the renderer never freezes.
    ['run-active', 'a run is active; approve or publish once it has ended'],
  ])(
    'renders %s from artifact_approve as a plain catalogue code with its fixed message, no "untrusted" and no stray detail; the row keeps its Approve button and the block stays usable with the typed digest kept and the final button enabled again (R3-021)',
    async (code, message) => {
      await startInventoryAndEndRun((cmd) => {
        if (cmd === 'artifact_approve') {
          return Promise.reject({
            code,
            message,
            detail: { recordedSha256Short: 'aaaaaaaa', observedSha256Short: 'bbbbbbbb' },
          })
        }
        throw new Error(`unexpected command: ${cmd}`)
      })
      await openApproval(`${RUN_ID}/report.pdf`)

      confirmReportApproval()

      const banner = await screen.findByRole('alert')
      expect(banner.textContent).toBe(`${code}: ${message}`)
      expect(banner.textContent).not.toContain('untrusted')
      expect(banner.textContent).not.toContain('aaaaaaaa')
      expect(actionCell(`${RUN_ID}/report.pdf`)).toBe('Approve')
      expect(screen.getByLabelText('Publication approval')).toBeTruthy()
      expect(approvalInput().value).toBe(REPORT_SHORT)
      await waitFor(() => {
        expect(confirmButton().disabled).toBe(false)
      })
    },
  )

  it('shows only "unexpected error" when artifact_approve rejects with a plain Error, never its message', async () => {
    await startInventoryAndEndRun((cmd) => {
      if (cmd === 'artifact_approve') return Promise.reject(new Error('journal path /secret/work-area'))
      throw new Error(`unexpected command: ${cmd}`)
    })
    await openApproval(`${RUN_ID}/report.pdf`)

    confirmReportApproval()

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('unexpected error')
    expect(document.body.textContent).not.toContain('/secret/work-area')
  })

  it('disables the final button and every Approve button while the approve is in flight, so a double-click fires one artifact_approve, and applies the response once it resolves', async () => {
    let resolveApprove: (approval: ArtifactApproval) => void = () => {}
    const { calls } = await startInventoryAndEndRun((cmd) => {
      if (cmd === 'artifact_approve') {
        return new Promise<ArtifactApproval>((resolve) => {
          resolveApprove = resolve
        })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })
    await openApproval(`${RUN_ID}/report.pdf`)
    typeDigest(REPORT_SHORT)

    fireEvent.click(confirmButton())
    fireEvent.click(confirmButton())

    await waitFor(() => {
      expect(confirmButton().disabled).toBe(true)
    })
    expect(
      (within(candidateRow(`${RUN_ID}/stray.png`)).getByRole('button', { name: 'Approve' }) as HTMLButtonElement)
        .disabled,
    ).toBe(true)
    expect(calls.filter((call) => call.cmd === 'artifact_approve')).toHaveLength(1)

    await act(async () => {
      resolveApprove(SAMPLE_ARTIFACT_APPROVAL)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    expect(actionCell(`${RUN_ID}/report.pdf`)).toBe(APPROVED_REPORT_CELL)
    expect(
      (within(candidateRow(`${RUN_ID}/stray.png`)).getByRole('button', { name: 'Approve' }) as HTMLButtonElement)
        .disabled,
    ).toBe(false)
  })

  it('keeps every Approve button disabled while the run is active -- the inventory arrives before the terminal state frame -- and enables them once the run ends (controls frozen, spike default)', async () => {
    const { channel } = await startWithCandidatesList(() => SAMPLE_CANDIDATES)
    deliverCandidates(channel)
    await screen.findByRole('region', { name: 'Candidates' })

    const approveButtons = () =>
      Array.from(
        screen.getByRole('region', { name: 'Candidates' }).querySelectorAll<HTMLButtonElement>('button'),
      )
    expect(approveButtons().map((button) => button.disabled)).toEqual([true, true])

    await endRun(channel)

    expect(approveButtons().map((button) => button.disabled)).toEqual([false, false])
  })

  it('offers Approve only on a generated-heavy candidate carrying its digest: none on a generated-heavy candidate whose sha256 is null, none on a candidate of another class with a digest, none on an executable candidate without one (R3-024)', async () => {
    const { channel } = await startWithCandidatesList(() => [
      { ...SAMPLE_CANDIDATES[0]!, sha256: null },
      {
        ...SAMPLE_CANDIDATES[1]!,
        name: `${RUN_ID}/notes.md`,
        class: 'portable-text',
        detectedType: 'markdown',
      },
      { ...SAMPLE_CANDIDATES[1]!, name: `${RUN_ID}/tool`, class: 'executable', sha256: null },
      SAMPLE_CANDIDATES[1]!,
    ])
    deliverCandidates(channel)
    await screen.findByRole('region', { name: 'Candidates' })
    await endRun(channel)

    expect(actionCell(`${RUN_ID}/report.pdf`)).toBe('')
    expect(actionCell(`${RUN_ID}/notes.md`)).toBe('')
    expect(actionCell(`${RUN_ID}/tool`)).toBe('')
    expect(actionCell(`${RUN_ID}/stray.png`)).toBe('Approve')
  })

  it("clicking another row's Approve switches the block to that row's facts and clears the typed digest", async () => {
    await startInventoryAndEndRun()
    await openApproval(`${RUN_ID}/report.pdf`)
    typeDigest(REPORT_SHORT)
    expect(confirmButton().disabled).toBe(false)

    const block = await openApproval(`${RUN_ID}/stray.png`)

    expect(Array.from(block.querySelectorAll('p')).map((line) => line.textContent)).toContain(
      `name: ${RUN_ID}/stray.png`,
    )
    expect(block.textContent).not.toContain('report.pdf')
    expect(approvalInput().value).toBe('')
    expect(confirmButton().disabled).toBe(true)
    expect(screen.getAllByLabelText('Publication approval')).toHaveLength(1)
  })

  it('the approve continuation no-ops after unmount: nothing thrown, no console.error', async () => {
    let resolveApprove: (approval: ArtifactApproval) => void = () => {}
    let approveCalled = false
    await startInventoryAndEndRun((cmd) => {
      if (cmd === 'artifact_approve') {
        approveCalled = true
        return new Promise<ArtifactApproval>((resolve) => {
          resolveApprove = resolve
        })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })
    await openApproval(`${RUN_ID}/report.pdf`)
    confirmReportApproval()
    await waitFor(() => {
      expect(approveCalled).toBe(true)
    })

    // `render()` was called by the helpers; `cleanup()` unmounts everything
    // it mounted, the way the global `afterEach` does after each test.
    cleanup()

    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    resolveApprove(SAMPLE_ARTIFACT_APPROVAL)
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })

  it('the approve continuation no-ops when artifact_approve rejects after unmount: nothing thrown, no console.error, no alert (R3-022)', async () => {
    let rejectApprove: (reason: unknown) => void = () => {}
    let approveCalled = false
    await startInventoryAndEndRun((cmd) => {
      if (cmd === 'artifact_approve') {
        approveCalled = true
        return new Promise<ArtifactApproval>((_resolve, reject) => {
          rejectApprove = reject
        })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })
    await openApproval(`${RUN_ID}/report.pdf`)
    confirmReportApproval()
    await waitFor(() => {
      expect(approveCalled).toBe(true)
    })

    cleanup()

    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    rejectApprove({
      code: 'refused',
      message: "the candidate's digest does not match the approval request",
    })
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

    expect(consoleErrorSpy).not.toHaveBeenCalled()
    expect(document.body.querySelector('[role="alert"]')).toBeNull()
    consoleErrorSpy.mockRestore()
  })

  it("drops an approve response that lands after a new run replaced the inventory (stale-response guard): the new run's row of the same name stays unapproved and no alert renders", async () => {
    let resolveApprove: (approval: ArtifactApproval) => void = () => {}
    const { channels } = await renderMultiRun(
      (cmd) => {
        if (cmd === 'candidates_list') return SAMPLE_CANDIDATES
        if (cmd === 'artifact_approve') {
          return new Promise<ArtifactApproval>((resolve) => {
            resolveApprove = resolve
          })
        }
        throw new Error(`unexpected command: ${cmd}`)
      },
      'claude-code',
      { outbox: OUTBOX_STATUS_VALID },
    )
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    deliverCandidates(channels[0]!)
    await screen.findByRole('region', { name: 'Candidates' })
    await endRun(channels[0]!)
    await openApproval(`${RUN_ID}/report.pdf`)
    confirmReportApproval()
    await waitFor(() => {
      expect(confirmButton().disabled).toBe(true)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    act(() => {
      channels[1]!.onmessage({
        stream: 'event',
        body: { id: 8, seq: 9, droppedBefore: 0, kind: 'candidates', payload: CANDIDATES_SUMMARY },
      })
    })
    await screen.findByRole('region', { name: 'Candidates' })
    await endRun(channels[1]!, 8)

    await act(async () => {
      resolveApprove(SAMPLE_ARTIFACT_APPROVAL)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(actionCell(`${RUN_ID}/report.pdf`)).toBe('Approve')
    expect(screen.queryByLabelText('Publication approval')).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
  })
})

describe('AgentPanel approval block content security (slice 5b, RCS-001)', () => {
  const esc = String.fromCharCode(0x1b)
  /** U+202E RIGHT-TO-LEFT OVERRIDE, built from its code point so no bidi control sits in this source file. */
  const rlo = String.fromCodePoint(0x202e)

  it('renders a candidate name carrying a literal <b>, a C0 byte, a bidi override and a "../" traversal in the block as text: no <b> element, no anchor, controls stripped, the traversal kept as data the renderer never resolves; the label shows the short digest as text', async () => {
    const channel = await startAndCaptureChannel((cmd) => {
      if (cmd === 'candidates_list') {
        return [
          {
            ...SAMPLE_CANDIDATES[0]!,
            name: `../../<b>etc</b>/pass${esc}wd${rlo}`,
            detectedType: '<b>pdf</b>',
          },
        ]
      }
      throw new Error(`unexpected command: ${cmd}`)
    })
    deliverCandidates(channel)
    await screen.findByRole('region', { name: 'Candidates' })
    await endRun(channel)

    const block = await openApproval('../../<b>etc</b>/passwd')

    const lines = Array.from(block.querySelectorAll('p')).map((line) => line.textContent)
    expect(lines[0]).toBe('name: ../../<b>etc</b>/passwd')
    expect(lines).toContain('type: <b>pdf</b>')
    expect(block.querySelector('b')).toBeNull()
    expect(block.querySelector('a')).toBeNull()
    expect(block.querySelector('[href]')).toBeNull()
    expect(block.textContent).not.toContain(esc)
    expect(block.textContent).not.toContain(rlo)
    expect(screen.getByText(APPROVAL_INPUT_LABEL).textContent).toContain('abababab')
  })
})

const WORK_AREA_LINE = 'work area invalid — publication refused until it is fixed'

describe('AgentPanel work area line (slice 5b, HAP-001-R7)', () => {
  it('renders the fixed work-area line as a status line named "Work area", beside the outbox line, when workspace_current reports work-area-invalid on mount; the raw token is not rendered and no alert', async () => {
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') {
        return { displayPath: '/home/user/project', workArea: 'work-area-invalid' }
      }
      if (cmd === 'adapters_list') return [SAMPLE_ADAPTER]
      if (cmd === 'approvals_list') return [sampleApproval()]
      if (cmd === 'outbox_status') return OUTBOX_STATUS_VALID
      if (cmd === 'publications_list') return []
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)

    const line = await screen.findByRole('status', { name: 'Work area' })
    expect(line.textContent).toBe(WORK_AREA_LINE)
    expect(document.body.textContent).not.toContain('work-area-invalid')
    const outboxLine = await screen.findByRole('status', { name: 'Outbox' })
    expect(line.parentElement).toBe(outboxLine.parentElement)
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('renders no work-area line for a valid workArea, on mount and after a pick', async () => {
    mockMountWithPublications(
      () => [],
      (cmd) => {
        if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
        throw new Error(`unexpected command: ${cmd}`)
      },
    )

    render(<AgentPanel />)

    await screen.findByRole('status', { name: 'Outbox' })
    expect(screen.queryByRole('status', { name: 'Work area' })).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))

    await screen.findByText('/home/user/other')
    expect(screen.queryByRole('status', { name: 'Work area' })).toBeNull()
  })

  it('renders the work-area line after a pick whose workspace reports work-area-invalid, and removes it after a later pick reporting valid', async () => {
    let pickCount = 0
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return null
      if (cmd === 'adapters_list') return [SAMPLE_ADAPTER]
      if (cmd === 'approvals_list') return [sampleApproval()]
      if (cmd === 'outbox_status') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'publications_list') return Promise.reject(OUTBOX_NO_WORKSPACE)
      if (cmd === 'workspace_pick') {
        pickCount += 1
        return pickCount === 1
          ? { displayPath: '/home/user/a', workArea: 'work-area-invalid' }
          : { displayPath: '/home/user/b', workArea: 'valid' }
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    render(<AgentPanel />)
    expect(screen.queryByRole('status', { name: 'Work area' })).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await screen.findByText('/home/user/a')
    expect(screen.getByRole('status', { name: 'Work area' }).textContent).toBe(WORK_AREA_LINE)

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await screen.findByText('/home/user/b')
    expect(screen.queryByRole('status', { name: 'Work area' })).toBeNull()
  })
})

type LiveStateChannel = { onmessage: (frame: ArtifactStateFrame) => void }
type StatePayload = ArtifactStateFrame['payload']

/** The publication `artifact_publish` returns for the report: a fresh record, one name. */
const PUBLISHED_REPORT: Publication = { ...REGISTERED_PUBLICATION, names: ['report.pdf'] }

/** The same publication left `registration-pending`: no reference, provider state or Catalog identity. */
const PENDING_REPORT: Publication = {
  ...PENDING_PUBLICATION,
  publicationId: PUBLICATION_ID,
  names: ['report.pdf'],
}

const REPORT_NAME = `${RUN_ID}/report.pdf`
const STRAY_NAME = `${RUN_ID}/stray.png`
const STRAY_PUBLICATION_ID = 'c'.repeat(64)

/** The unattributed row's approval (`docs/spike-log.md` § Slice 5b, IPC shapes): the unattributed fact recorded, nothing standing in for a producer. */
const STRAY_ARTIFACT_APPROVAL: ArtifactApproval = {
  approvalId: '5f0c5f0c5f0c5f0c',
  publicationId: STRAY_PUBLICATION_ID,
  runId: RUN_ID,
  name: STRAY_NAME,
  displayName: 'stray.png',
  sha256Short: '11111111',
  size: 8,
  detectedType: 'png',
  class: 'generated-heavy',
  attribution: { kind: 'unattributed' },
  assetRootId: 'main',
  actAs: 'device-local-user',
  approvedAt: 1725782402000,
  recoveredFrom: null,
  handleHeld: true,
}

/** The unattributed row's registered publication. */
const PUBLISHED_STRAY: Publication = {
  publicationId: STRAY_PUBLICATION_ID,
  state: 'registered',
  reference: {
    kind: 'artifact',
    id: STRAY_PUBLICATION_ID,
    locator: `main/${STRAY_PUBLICATION_ID}`,
  },
  providerState: 'pending',
  providerReason: 'no-remote',
  catalogId: `main/${STRAY_PUBLICATION_ID}`,
  names: ['stray.png'],
  availability: 'local',
}

const APPROVED_STRAY_CELL = 'approved 5f0c5f0c5f0c5f0c — stray.png, asset root main Publish'
const PUBLISHED_REPORT_ROW = [
  'report.pdf',
  'registered',
  'pending',
  CATALOG_ID,
  'main/2a91ea59',
  'local',
]
const PUBLISHED_STRAY_ROW = [
  'stray.png',
  'registered',
  'pending',
  `main/${STRAY_PUBLICATION_ID}`,
  'main/cccccccc',
  'local',
]

/** Delivers one `artifact-state` frame on the publish channel. */
function deliverArtifactState(
  channel: LiveStateChannel,
  state: StatePayload['state'],
  providerState: StatePayload['providerState'] = null,
  publicationId = PUBLICATION_ID,
): void {
  act(() => {
    channel.onmessage({ kind: 'artifact-state', payload: { publicationId, state, providerState } })
  })
}

/**
 * Starts a run on the sample inventory, ends it, approves `report.pdf`
 * with the fixture approval, and returns every IPC call from the start plus
 * a reader of the live publish channel once Publish has been clicked.
 * `onPublish` answers `artifact_publish` (the registered publication by
 * default; a deferred promise or a rejection when given).
 */
async function approveReport(
  onPublish?: () => unknown,
): Promise<{
  calls: { cmd: string; args: Record<string, unknown> }[]
  publishChannel: () => LiveStateChannel
}> {
  let publishChannelRef: LiveStateChannel | undefined
  const { calls } = await startInventoryAndEndRun((cmd, args) => {
    if (cmd === 'artifact_approve') return SAMPLE_ARTIFACT_APPROVAL
    if (cmd === 'artifact_publish') {
      publishChannelRef = (args as { onState: LiveStateChannel }).onState
      return onPublish ? onPublish() : PUBLISHED_REPORT
    }
    throw new Error(`unexpected command: ${cmd}`)
  })
  await openApproval(REPORT_NAME)
  confirmReportApproval()
  await waitFor(() => {
    expect(actionCell(REPORT_NAME)).toBe(APPROVED_REPORT_CELL)
  })
  return {
    calls,
    publishChannel: () => {
      if (!publishChannelRef) throw new Error('artifact_publish was not called')
      return publishChannelRef
    },
  }
}

function publishButton(name = REPORT_NAME): HTMLButtonElement {
  return within(candidateRow(name)).getByRole('button', { name: 'Publish' }) as HTMLButtonElement
}

/** Every transcript entry, as text, in order. */
function transcriptTexts(): string[] {
  return Array.from(screen.getByLabelText('Agent transcript').querySelectorAll('li')).map(
    (entry) => entry.textContent ?? '',
  )
}

/** Clicks Publish and waits for the one `artifact_publish` call. */
async function clickPublish(calls: { cmd: string }[]): Promise<void> {
  fireEvent.click(publishButton())
  await waitFor(() => {
    expect(calls.filter((call) => call.cmd === 'artifact_publish')).toHaveLength(1)
  })
}

describe('AgentPanel publish (slice 5b, HAP-001-R35)', () => {
  it('Publish calls artifact_publish with exactly { approvalId, onState } -- the approval id, a live Channel -- renders each artifact-state frame as the transcript line "publication <short id>: <state>" in order, and on resolution shows the row as "<state> <short id>" with no button and the publication as a Publications row', async () => {
    let resolvePublish: (publication: Publication) => void = () => {}
    const { calls, publishChannel } = await approveReport(
      () =>
        new Promise<Publication>((resolve) => {
          resolvePublish = resolve
        }),
    )
    const linesBefore = transcriptTexts()

    await clickPublish(calls)

    const publishCall = calls.find((call) => call.cmd === 'artifact_publish')!
    expect(Object.keys(publishCall.args).sort()).toEqual(['approvalId', 'onState'])
    expect(publishCall.args.approvalId).toBe('23121521465ad9be')
    expect(typeof (publishCall.args.onState as LiveStateChannel).onmessage).toBe('function')
    for (const key of Object.keys(publishCall.args)) {
      expect(key.toLowerCase()).not.toContain('path')
    }

    deliverArtifactState(publishChannel(), 'published-local')
    deliverArtifactState(publishChannel(), 'registered', 'pending')

    expect(transcriptTexts()).toEqual([
      ...linesBefore,
      'publication 2a91ea59: published-local',
      'publication 2a91ea59: registered',
    ])
    expect(screen.getByLabelText('Agent transcript').textContent).not.toContain(PUBLICATION_ID)

    await act(async () => {
      resolvePublish(PUBLISHED_REPORT)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(actionCell(REPORT_NAME)).toBe('registered 2a91ea59')
    expect(within(candidateRow(REPORT_NAME)).queryByRole('button')).toBeNull()
    await screen.findByRole('region', { name: 'Publications' })
    expect(publicationRows()).toEqual([
      ['report.pdf', 'registered', 'pending', CATALOG_ID, 'main/2a91ea59', 'local'],
    ])
    expect(screen.queryByRole('alert')).toBeNull()
    expect(screen.queryByLabelText('Publication approval')).toBeNull()
  })

  it('a registration-pending result shows the row as "registration-pending <short id>" and a Publications row with "—" for the missing record facts, after its published-local line', async () => {
    let resolvePublish: (publication: Publication) => void = () => {}
    const { calls, publishChannel } = await approveReport(
      () =>
        new Promise<Publication>((resolve) => {
          resolvePublish = resolve
        }),
    )

    await clickPublish(calls)
    deliverArtifactState(publishChannel(), 'published-local')
    await act(async () => {
      resolvePublish(PENDING_REPORT)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(transcriptTexts().at(-1)).toBe('publication 2a91ea59: published-local')
    expect(actionCell(REPORT_NAME)).toBe('registration-pending 2a91ea59')
    await screen.findByRole('region', { name: 'Publications' })
    expect(publicationRows()).toEqual([
      ['report.pdf', 'registration-pending', '—', '—', '—', 'local'],
    ])
  })

  it("renders duplicate-publication from artifact_publish with its message and only the detail's two short ids -- never the full identities -- and no \"untrusted\"; the row keeps its approval with Publish enabled again, and the state frame's line stands", async () => {
    let rejectPublish: (reason: unknown) => void = () => {}
    const { calls, publishChannel } = await approveReport(
      () =>
        new Promise<Publication>((_resolve, reject) => {
          rejectPublish = reject
        }),
    )

    await clickPublish(calls)
    deliverArtifactState(publishChannel(), 'duplicate-publication', 'pending')
    await act(async () => {
      rejectPublish({
        code: 'duplicate-publication',
        message: 'an artifact with this content is already registered for this project',
        detail: { publicationId: PUBLICATION_ID, catalogId: CATALOG_ID },
      })
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe(
      'duplicate-publication: an artifact with this content is already registered for this project (publication 2a91ea59, catalog main/2a91ea59)',
    )
    expect(banner.textContent).not.toContain(PUBLICATION_ID)
    expect(banner.textContent).not.toContain('untrusted')
    expect(transcriptTexts().at(-1)).toBe('publication 2a91ea59: duplicate-publication')
    expect(actionCell(REPORT_NAME)).toBe(APPROVED_REPORT_CELL)
    expect(publishButton().disabled).toBe(false)
    expect(screen.queryByRole('region', { name: 'Publications' })).toBeNull()
  })

  it.each([
    [
      'integrity-mismatch',
      'the published copy did not verify against the approved digest; it was discarded and the entry preserved',
      'integrity-mismatch',
    ],
    [
      'outbox-escape',
      "the entry's path no longer names the approved file; the approved bytes were kept as a recovery entry",
      'outbox-escape',
    ],
    ['outbox-linked', "the entry's link count is greater than one", 'outbox-linked'],
    ['refused', "the entry's identity facts changed since it was approved", 'refused'],
    // Slice 5e split this case in two: a corrupt catalog is
    // `catalog-corrupt`, and `catalog-unavailable` keeps every catalog that
    // could not be read or written at all. `artifact_publish` reaches both.
    [
      'catalog-corrupt',
      'the catalog is corrupt; preview the repair to see which lines',
      null,
    ],
    ['catalog-unavailable', 'the catalog could not be written', null],
    [
      'destination-invalid',
      'the device asset path resolves inside a registered workspace root',
      null,
    ],
    [
      'work-area-invalid',
      'the product work area resolves inside a registered workspace root',
      null,
    ],
    ['invalid-request', 'no approval with that id is recorded', null],
    ['workspace-unavailable', 'no workspace has been picked yet', null],
    // The backend mirror of the frozen surface (`docs/spike-log.md` § Slice 5b).
    ['run-active', 'a run is active; approve or publish once it has ended', null],
  ] as const)(
    'renders %s from artifact_publish as a plain catalogue code with its fixed message, no "untrusted" and no stray detail; the row keeps its approval with Publish enabled again',
    async (code, message, state) => {
      let rejectPublish: (reason: unknown) => void = () => {}
      const { calls, publishChannel } = await approveReport(
        () =>
          new Promise<Publication>((_resolve, reject) => {
            rejectPublish = reject
          }),
      )

      await clickPublish(calls)
      if (state !== null) deliverArtifactState(publishChannel(), state)
      await act(async () => {
        rejectPublish({
          code,
          message,
          detail: { recordedSha256Short: 'aaaaaaaa', observedSha256Short: 'bbbbbbbb' },
        })
        await new Promise((resolve) => {
          setTimeout(resolve, 0)
        })
      })

      const banner = await screen.findByRole('alert')
      expect(banner.textContent).toBe(`${code}: ${message}`)
      expect(banner.textContent).not.toContain('untrusted')
      expect(banner.textContent).not.toContain('aaaaaaaa')
      if (state !== null) {
        expect(transcriptTexts().at(-1)).toBe(`publication 2a91ea59: ${state}`)
      }
      expect(actionCell(REPORT_NAME)).toBe(APPROVED_REPORT_CELL)
      expect(publishButton().disabled).toBe(false)
    },
  )

  it('shows only "unexpected error" when artifact_publish rejects with a plain Error, never its message; the row keeps its approval with Publish enabled again', async () => {
    const { calls } = await approveReport(() =>
      Promise.reject(new Error('asset root path /secret/asset-roots/main')),
    )

    await clickPublish(calls)

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('unexpected error')
    expect(document.body.textContent).not.toContain('/secret/asset-roots/main')
    expect(actionCell(REPORT_NAME)).toBe(APPROVED_REPORT_CELL)
    await waitFor(() => {
      expect(publishButton().disabled).toBe(false)
    })
  })

  it('disables Publish while the publish is in flight, so a double-click fires one artifact_publish', async () => {
    let resolvePublish: (publication: Publication) => void = () => {}
    const { calls } = await approveReport(
      () =>
        new Promise<Publication>((resolve) => {
          resolvePublish = resolve
        }),
    )

    fireEvent.click(publishButton())
    fireEvent.click(publishButton())
    await waitFor(() => {
      expect(publishButton().disabled).toBe(true)
    })
    fireEvent.click(publishButton())
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

    expect(calls.filter((call) => call.cmd === 'artifact_publish')).toHaveLength(1)

    await act(async () => {
      resolvePublish(PUBLISHED_REPORT)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    expect(actionCell(REPORT_NAME)).toBe('registered 2a91ea59')
  })

  it("drops publish frames that arrive after a new Start (generation guard): no publication line enters the new run's transcript, while the resolved publication still reaches the Publications table, the project's own truth", async () => {
    let resolvePublish: (publication: Publication) => void = () => {}
    const { calls, publishChannel } = await approveReport(
      () =>
        new Promise<Publication>((resolve) => {
          resolvePublish = resolve
        }),
    )
    await clickPublish(calls)

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    expect(screen.queryByRole('region', { name: 'Candidates' })).toBeNull()
    const linesBefore = transcriptTexts()

    deliverArtifactState(publishChannel(), 'published-local')
    deliverArtifactState(publishChannel(), 'registered', 'pending')
    expect(transcriptTexts()).toEqual(linesBefore)

    await act(async () => {
      resolvePublish(PUBLISHED_REPORT)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(transcriptTexts()).toEqual(linesBefore)
    await screen.findByRole('region', { name: 'Publications' })
    expect(publicationRows()).toHaveLength(1)
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it("restores the publication lines that arrive while the next Start is pending, and shows those after its refusal, when that Start is refused (S8)", async () => {
    const calls: { cmd: string }[] = []
    let channelRef: LiveChannel | undefined
    let publishChannel: LiveStateChannel | undefined
    let spawns = 0
    let rejectSpawn: (reason: unknown) => void = () => {}
    let resolvePublish: (publication: Publication) => void = () => {}
    await renderReady(
      (cmd, args) => {
        calls.push({ cmd })
        if (cmd === 'harness_spawn') {
          spawns += 1
          if (spawns === 1) {
            channelRef = (args as { onFrame: LiveChannel }).onFrame
            return 7
          }
          return new Promise<number>((_resolve, reject) => {
            rejectSpawn = reject
          })
        }
        if (cmd === 'candidates_list') return SAMPLE_CANDIDATES
        if (cmd === 'artifact_approve') return SAMPLE_ARTIFACT_APPROVAL
        if (cmd === 'artifact_publish') {
          publishChannel = (args as { onState: LiveStateChannel }).onState
          return new Promise<Publication>((resolve) => {
            resolvePublish = resolve
          })
        }
        throw new Error(`unexpected command: ${cmd}`)
      },
      'claude-code',
      { outbox: OUTBOX_STATUS_VALID },
    )
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    if (!channelRef) throw new Error('harness_spawn was not called')
    deliverCandidates(channelRef)
    await screen.findByRole('region', { name: 'Candidates' })
    await endRun(channelRef)
    await openApproval(REPORT_NAME)
    confirmReportApproval()
    await waitFor(() => {
      expect(actionCell(REPORT_NAME)).toBe(APPROVED_REPORT_CELL)
    })
    await clickPublish(calls)
    if (!publishChannel) throw new Error('artifact_publish was not called')
    const linesBefore = transcriptTexts()

    // Start is not held by a publication: the next launch begins while
    // the run's publication is still reporting.
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    deliverArtifactState(publishChannel, 'published-local')
    expect(transcriptTexts()).toEqual(['you: do the thing'])

    await act(async () => {
      rejectSpawn({ code: 'spawn-failed', message: 'failed to start the requested process' })
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    await screen.findByRole('alert')
    expect(transcriptTexts()).toEqual([...linesBefore, 'publication 2a91ea59: published-local'])

    // The run is on screen again, so the next line reaches it directly.
    deliverArtifactState(publishChannel, 'registered', 'pending')
    expect(transcriptTexts()).toEqual([
      ...linesBefore,
      'publication 2a91ea59: published-local',
      'publication 2a91ea59: registered',
    ])
    await act(async () => {
      resolvePublish(PUBLISHED_REPORT)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    expect(actionCell(REPORT_NAME)).toBe('registered 2a91ea59')
  })

  it("a rejected Start restores the candidates table with its approvals and its open approval block intact, since no run replaced the inventory (R3-019 extended to slice 5b's row state)", async () => {
    let spawnCount = 0
    let channelRef: LiveChannel | undefined
    await renderReady((cmd, args) => {
      if (cmd === 'harness_spawn') {
        spawnCount += 1
        if (spawnCount === 1) {
          channelRef = (args as { onFrame: LiveChannel }).onFrame
          return 7
        }
        return Promise.reject({
          code: 'spawn-failed',
          message: 'failed to start the requested process',
        })
      }
      if (cmd === 'candidates_list') return SAMPLE_CANDIDATES
      if (cmd === 'artifact_approve') return SAMPLE_ARTIFACT_APPROVAL
      throw new Error(`unexpected command: ${cmd}`)
    }, 'claude-code', { outbox: OUTBOX_STATUS_VALID })
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    if (!channelRef) throw new Error('harness_spawn was not called')
    deliverCandidates(channelRef)
    await screen.findByRole('region', { name: 'Candidates' })
    await endRun(channelRef)
    await openApproval(REPORT_NAME)
    confirmReportApproval()
    await waitFor(() => {
      expect(actionCell(REPORT_NAME)).toBe(APPROVED_REPORT_CELL)
    })
    await openApproval(`${RUN_ID}/stray.png`)

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('spawn-failed: failed to start the requested process')
    expect(spawnCount).toBe(2)
    expect(actionCell(REPORT_NAME)).toBe(APPROVED_REPORT_CELL)
    expect(publishButton().disabled).toBe(false)
    const block = screen.getByLabelText('Publication approval')
    expect(block.textContent).toContain(`name: ${RUN_ID}/stray.png`)
  })

  it('the publish continuation no-ops when artifact_publish rejects after unmount: nothing thrown, no console.error, no alert (R3-022)', async () => {
    let rejectPublish: (reason: unknown) => void = () => {}
    const { calls } = await approveReport(
      () =>
        new Promise<Publication>((_resolve, reject) => {
          rejectPublish = reject
        }),
    )
    await clickPublish(calls)

    cleanup()

    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    rejectPublish({
      code: 'integrity-mismatch',
      message:
        'the published copy did not verify against the approved digest; it was discarded and the entry preserved',
    })
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

    expect(consoleErrorSpy).not.toHaveBeenCalled()
    expect(document.body.querySelector('[role="alert"]')).toBeNull()
    consoleErrorSpy.mockRestore()
  })

  /**
   * Answers `artifact_approve` and `artifact_publish` for both approvable
   * fixture rows, by name and by approval id respectively.
   */
  function twoRowHandlers(cmd: string, args: Record<string, unknown>): unknown {
    if (cmd === 'artifact_approve') {
      return (args as { name: string }).name === REPORT_NAME
        ? SAMPLE_ARTIFACT_APPROVAL
        : STRAY_ARTIFACT_APPROVAL
    }
    if (cmd === 'artifact_publish') {
      return (args as { approvalId: string }).approvalId === SAMPLE_ARTIFACT_APPROVAL.approvalId
        ? PUBLISHED_REPORT
        : PUBLISHED_STRAY
    }
    throw new Error(`unexpected command: ${cmd}`)
  }

  /** Approves and publishes the row named `name`, waiting for each cell in turn. */
  async function approveAndPublish(
    name: string,
    short: string,
    approvedCell: string,
    publishedCell: string,
  ): Promise<void> {
    await openApproval(name)
    typeDigest(short)
    fireEvent.click(confirmButton())
    await waitFor(() => {
      expect(actionCell(name)).toBe(approvedCell)
    })
    fireEvent.click(publishButton(name))
    await waitFor(() => {
      expect(actionCell(name)).toBe(publishedCell)
    })
  }

  it("two rows, report then stray: the first row's published cell and Publications entry survive the second row's approve-and-publish cycle, and both rows end published with two Publications rows (R3-020)", async () => {
    await startInventoryAndEndRun(twoRowHandlers)

    await approveAndPublish(REPORT_NAME, REPORT_SHORT, APPROVED_REPORT_CELL, 'registered 2a91ea59')
    expect(publicationRows()).toEqual([PUBLISHED_REPORT_ROW])
    await approveAndPublish(STRAY_NAME, '11111111', APPROVED_STRAY_CELL, 'registered cccccccc')

    expect(actionCell(REPORT_NAME)).toBe('registered 2a91ea59')
    expect(actionCell(STRAY_NAME)).toBe('registered cccccccc')
    expect(publicationRows()).toEqual([PUBLISHED_REPORT_ROW, PUBLISHED_STRAY_ROW])
    expect(screen.queryByRole('alert')).toBeNull()
    expect(screen.queryByLabelText('Publication approval')).toBeNull()
  })

  it("two rows, stray then report: the reverse order leaves both rows published, the first row's state intact through the second cycle, and the Publications rows in publication order (R3-020)", async () => {
    await startInventoryAndEndRun(twoRowHandlers)

    await approveAndPublish(STRAY_NAME, '11111111', APPROVED_STRAY_CELL, 'registered cccccccc')
    expect(publicationRows()).toEqual([PUBLISHED_STRAY_ROW])
    await approveAndPublish(REPORT_NAME, REPORT_SHORT, APPROVED_REPORT_CELL, 'registered 2a91ea59')

    expect(actionCell(STRAY_NAME)).toBe('registered cccccccc')
    expect(actionCell(REPORT_NAME)).toBe('registered 2a91ea59')
    expect(publicationRows()).toEqual([PUBLISHED_STRAY_ROW, PUBLISHED_REPORT_ROW])
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('the publish continuations no-op after unmount: a frame and the resolution after unmount throw nothing and log no console.error', async () => {
    let resolvePublish: (publication: Publication) => void = () => {}
    const { calls, publishChannel } = await approveReport(
      () =>
        new Promise<Publication>((resolve) => {
          resolvePublish = resolve
        }),
    )
    await clickPublish(calls)
    const channel = publishChannel()

    cleanup()

    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    channel.onmessage({
      kind: 'artifact-state',
      payload: { publicationId: PUBLICATION_ID, state: 'published-local', providerState: null },
    })
    resolvePublish(PUBLISHED_REPORT)
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })
})

// -- Slice 5c: the whole-outbox listing and the unattributed approval --

type Call = { cmd: string; args: Record<string, unknown> }

/** The active workspace of the slice 5c mounts: the shape `workspace_current` returns since slice 5b. */
const WORKSPACE_ACTIVE: Workspace = { displayPath: '/home/user/project', workArea: 'valid' }

const TEMPLATE_VERSION = 'hap-001-guidance-v1'

/**
 * A fresh project's guidance answers (`docs/spike-log.md` § Slice 5c, IPC
 * shapes): both managed files absent, no snapshots -- what every slice 5c
 * mount over a workspace answers unless a test says otherwise. `undefined`
 * for any other command, so a caller can fall through.
 */
function answerGuidanceFresh(cmd: string, args: Record<string, unknown>): unknown {
  if (cmd === 'guidance_status') {
    const status: GuidanceStatus = {
      kind: args.kind as GuidanceStatus['kind'],
      file: args.kind === 'ignore' ? '.gitignore' : ((args.file as string | undefined) ?? 'AGENTS.md'),
      exists: false,
      managed: 'absent',
      templateVersion: TEMPLATE_VERSION,
      fileSha256: null,
      fileSha256Short: null,
      snapshots: 0,
      pinned: 0,
      writeRefusal: null,
    }
    return status
  }
  if (cmd === 'guidance_snapshots') return []
  return undefined
}

/**
 * A fresh project's recovery answers (`docs/spike-log.md` § Slice 5e, IPC
 * shapes): a device with nothing preserved. `undefined` for any other
 * command, so a caller can fall through.
 */
function answerRecoveryFresh(cmd: string): unknown {
  if (cmd === 'recovery_list') return []
  return undefined
}

/**
 * A fresh project's wrong-root answers (`docs/spike-log.md` § Slice 5d, IPC
 * shapes): the advisory report every built-in adapter's scope mode
 * produces, both of its disclosures, no scan run and nothing standing.
 * `undefined` for any other command, so a caller can fall through.
 */
function answerWrongRootFresh(cmd: string): unknown {
  if (cmd === 'wrongroot_status') {
    const status: WrongRootStatus = {
      outputDiscipline: 'advisory',
      scopeMode: 'advisory',
      disclosures: [
        'a write inside the project but outside the outbox is detected after the run, never prevented',
        'a write outside the project is possible and is detected after the run, not prevented',
      ],
      scanned: false,
      findings: 0,
    }
    return status
  }
  if (cmd === 'misplaced_list') return []
  return undefined
}

/**
 * Mounts the panel over an active workspace with a valid outbox whose
 * policy declares the asset root `main`, an empty Catalog, and a fresh
 * project's guidance and wrong-root answers. `onCommand` answers everything else -- a
 * `harness_spawn`, a `candidates_list`, an approval -- and returns
 * `undefined` to fall through to the defaults. Every IPC call is recorded,
 * mount-time ones included.
 */
function mountWithWorkspace(
  onCommand?: (cmd: string, args: Record<string, unknown>) => unknown,
  options: { outbox?: OutboxStatus; workspace?: Workspace | null } = {},
): Call[] {
  const calls: Call[] = []
  mockIPC((cmd, rawArgs) => {
    const args = (rawArgs ?? {}) as Record<string, unknown>
    calls.push({ cmd, args })
    if (onCommand) {
      const answer = onCommand(cmd, args)
      if (answer !== undefined) return answer
    }
    if (cmd === 'workspace_current') {
      return options.workspace === undefined ? WORKSPACE_ACTIVE : options.workspace
    }
    if (cmd === 'adapters_list') return [SAMPLE_ADAPTER, PTY_ADAPTER]
    if (cmd === 'approvals_list') return [sampleApproval({ approvalId: '42' })]
    if (cmd === 'outbox_status') return options.outbox ?? OUTBOX_STATUS_VALID
    if (cmd === 'publications_list') return []
    const guidance = answerGuidanceFresh(cmd, args)
    if (guidance !== undefined) return guidance
    const wrongRoot = answerWrongRootFresh(cmd)
    if (wrongRoot !== undefined) return wrongRoot
    const recovery = answerRecoveryFresh(cmd)
    if (recovery !== undefined) return recovery
    throw new Error(`unexpected command: ${cmd}`)
  })
  render(<AgentPanel />)
  return calls
}

/** Flushes the pending microtasks and a macrotask inside `act`, so every settled continuation has run. */
async function flush(): Promise<void> {
  await act(async () => {
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })
  })
}

const DROPPED_NAME = 'dropped.pdf'
const DROPPED_SHA256 = `9d3f2a10${'e'.repeat(56)}`
const DROPPED_SHORT = '9d3f2a10'
const FORGOTTEN_STRAY_NAME = 'run-old/stray.png'

/**
 * `candidates_list {}` -- the whole outbox (`docs/spike-log.md` § Slice 5c,
 * IPC shapes): an entry at the outbox root, one under a run subdirectory
 * the shell no longer remembers (a location fact the name carries, never
 * provenance), and a Markdown note the policy classes as portable text;
 * every one unattributed, since no run's own proposal named it.
 */
const OUTBOX_CANDIDATES: Candidate[] = [
  {
    name: DROPPED_NAME,
    size: 15,
    sha256: DROPPED_SHA256,
    sha256Short: DROPPED_SHORT,
    detectedType: 'pdf',
    class: 'generated-heavy',
    attribution: { kind: 'unattributed' },
    state: 'candidate',
  },
  {
    name: FORGOTTEN_STRAY_NAME,
    size: 8,
    sha256: STRAY_SHA256,
    sha256Short: '11111111',
    detectedType: 'png',
    class: 'generated-heavy',
    attribution: { kind: 'unattributed' },
    state: 'candidate',
  },
  {
    name: 'notes.md',
    size: 40,
    sha256: 'f'.repeat(64),
    sha256Short: 'ffffffff',
    detectedType: 'markdown',
    class: 'portable-text',
    attribution: { kind: 'unattributed' },
    state: 'candidate',
  },
]

/**
 * `artifact_approve { runId: null, … }`'s payload for the root entry
 * (`docs/spike-log.md` § Slice 5c, IPC shapes): no run, the unattributed
 * fact, nothing standing in for a producer, the re-opened handle held.
 */
const DROPPED_APPROVAL: ArtifactApproval = {
  approvalId: '5f0c3b2a9e1d7c44',
  publicationId: 'b'.repeat(64),
  runId: null,
  name: DROPPED_NAME,
  displayName: 'dropped.pdf',
  sha256Short: DROPPED_SHORT,
  size: 15,
  detectedType: 'pdf',
  class: 'generated-heavy',
  attribution: { kind: 'unattributed' },
  assetRootId: 'main',
  actAs: 'device-local-user',
  approvedAt: 1725782401000,
  recoveredFrom: null,
  handleHeld: true,
}

const APPROVED_DROPPED_CELL = 'approved 5f0c3b2a9e1d7c44 — dropped.pdf, asset root main Publish'
const NOT_HELD_MARK = 'handle: not held (cap reached)'

function listOutboxButton(): HTMLButtonElement {
  return screen.getByRole('button', { name: 'List outbox' }) as HTMLButtonElement
}

/**
 * Mounts over a workspace whose whole-outbox inventory is
 * `OUTBOX_CANDIDATES`, waits for List outbox to be live, clicks it, and
 * waits for the table. `onCommand` answers the approval commands a test
 * drives.
 */
async function listOutbox(
  onCommand?: (cmd: string, args: Record<string, unknown>) => unknown,
): Promise<Call[]> {
  const calls = mountWithWorkspace((cmd, args) => {
    if (cmd === 'candidates_list') return OUTBOX_CANDIDATES
    return onCommand?.(cmd, args)
  })
  await waitFor(() => {
    expect(listOutboxButton().disabled).toBe(false)
  })
  fireEvent.click(listOutboxButton())
  await screen.findByRole('region', { name: 'Candidates' })
  return calls
}

/** Selects the adapter and approval, fills the prompt, and clicks Start on a panel `mountWithWorkspace` mounted. */
async function startRunOverWorkspace(): Promise<void> {
  await selectOption('Adapter', 'claude-code')
  await selectOption('Approval', '42')
  fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
  fireEvent.click(screen.getByRole('button', { name: 'Start' }))
  await screen.findByText('running')
}

describe('AgentPanel whole-outbox listing (slice 5c, HAP-001-R11, R12)', () => {
  it('renders a "List outbox" button beside the outbox line: disabled while no workspace is active, enabled once one is, and invoking nothing until clicked', async () => {
    mockIPC(defaultHandlers())
    render(<AgentPanel />)
    await screen.findByLabelText('Adapter')
    expect(listOutboxButton().disabled).toBe(true)
    cleanup()
    clearMocks()

    const calls = mountWithWorkspace()
    await waitFor(() => {
      expect(listOutboxButton().disabled).toBe(false)
    })
    expect(calls.filter((call) => call.cmd === 'candidates_list')).toHaveLength(0)
    expect(screen.queryByRole('region', { name: 'Candidates' })).toBeNull()
  })

  it('clicking List outbox calls candidates_list with exactly {} -- no runId key -- and renders the Candidates table with the whole-outbox rows: a root entry, an entry under a forgotten run, every row unattributed, Approve only on the generated-heavy rows, and no summary line in the transcript', async () => {
    const calls = await listOutbox()

    const listings = calls.filter((call) => call.cmd === 'candidates_list')
    expect(listings).toHaveLength(1)
    expect(listings[0]?.args).toEqual({})
    expect(Object.keys(listings[0]!.args)).toEqual([])
    expect(candidateRows()).toEqual([
      [DROPPED_NAME, '15', DROPPED_SHORT, 'pdf', 'generated-heavy', 'unattributed', 'candidate', 'Approve'],
      [FORGOTTEN_STRAY_NAME, '8', '11111111', 'png', 'generated-heavy', 'unattributed', 'candidate', 'Approve'],
      ['notes.md', '40', 'ffffffff', 'markdown', 'portable-text', 'unattributed', 'candidate', ''],
    ])
    expect(screen.getByLabelText('Agent transcript').querySelectorAll('li')).toHaveLength(0)
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('Approve on a whole-outbox row opens the block with the row\'s facts, "attribution: unattributed", the destination from the outbox status, "scope: none" (no run, so no adapter), and the act-as line; the gate is the row\'s short digest, and the final button calls artifact_approve with exactly { runId: null, name, sha256 } -- the key present and null, the row\'s own full digest, never the typed value -- then the row shows the approved cell with Publish and the block closes', async () => {
    const calls = await listOutbox((cmd) => {
      if (cmd === 'artifact_approve') return DROPPED_APPROVAL
      return undefined
    })

    const block = await openApproval(DROPPED_NAME)

    expect(Array.from(block.querySelectorAll('p')).map((line) => line.textContent)).toEqual([
      `name: ${DROPPED_NAME}`,
      'class: generated-heavy',
      'type: pdf',
      'size: 15',
      `sha256: ${DROPPED_SHA256}`,
      `sha256 short: ${DROPPED_SHORT}`,
      'attribution: unattributed',
      'destination: asset root main',
      'scope: none',
      'act as: device-local-user',
    ])
    expect(confirmButton().disabled).toBe(true)
    typeDigest(DROPPED_SHA256)
    expect(confirmButton().disabled).toBe(true)
    typeDigest(DROPPED_SHORT)
    expect(confirmButton().disabled).toBe(false)
    fireEvent.click(confirmButton())

    await waitFor(() => {
      expect(actionCell(DROPPED_NAME)).toBe(APPROVED_DROPPED_CELL)
    })
    const approvals = calls.filter((call) => call.cmd === 'artifact_approve')
    expect(approvals).toHaveLength(1)
    expect(approvals[0]?.args).toEqual({ runId: null, name: DROPPED_NAME, sha256: DROPPED_SHA256 })
    expect(Object.keys(approvals[0]!.args).sort()).toEqual(['name', 'runId', 'sha256'])
    expect(approvals[0]?.args.runId).toBeNull()
    expect(approvals[0]?.args.sha256).toHaveLength(64)
    expect(screen.queryByLabelText('Publication approval')).toBeNull()
    expect(candidateRow(DROPPED_NAME).querySelector('mark')).toBeNull()
    expect(within(candidateRow(DROPPED_NAME)).getByRole('button', { name: 'Publish' })).toBeTruthy()
    expect(actionCell(FORGOTTEN_STRAY_NAME)).toBe('Approve')
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('an entry under a forgotten run approves the same way, with runId null and its "<run id>/<file>" name sent exactly as listed -- the subdirectory a location fact, never a run id', async () => {
    const calls = await listOutbox((cmd) => {
      if (cmd === 'artifact_approve') {
        return {
          ...DROPPED_APPROVAL,
          approvalId: '6a6a6a6a6a6a6a6a',
          name: FORGOTTEN_STRAY_NAME,
          displayName: 'stray.png',
          sha256Short: '11111111',
          size: 8,
          detectedType: 'png',
        }
      }
      return undefined
    })

    const block = await openApproval(FORGOTTEN_STRAY_NAME)
    const lines = Array.from(block.querySelectorAll('p')).map((line) => line.textContent)
    expect(lines).toContain(`name: ${FORGOTTEN_STRAY_NAME}`)
    expect(lines).toContain('attribution: unattributed')
    expect(lines).toContain('scope: none')
    expect(lines.some((line) => line?.includes('run-old') && !line.startsWith('name:'))).toBe(false)
    typeDigest('11111111')
    fireEvent.click(confirmButton())

    await waitFor(() => {
      expect(actionCell(FORGOTTEN_STRAY_NAME)).toBe(
        'approved 6a6a6a6a6a6a6a6a — stray.png, asset root main Publish',
      )
    })
    expect(calls.filter((call) => call.cmd === 'artifact_approve')[0]?.args).toEqual({
      runId: null,
      name: FORGOTTEN_STRAY_NAME,
      sha256: STRAY_SHA256,
    })
  })

  it('renders "handle: not held (cap reached)" in a <mark> beside the approved cell when the approval reports handleHeld false, with Publish still offered (the publication re-opens the entry); nothing of the sort for handleHeld true', async () => {
    await listOutbox((cmd) => {
      if (cmd === 'artifact_approve') return { ...DROPPED_APPROVAL, handleHeld: false }
      return undefined
    })
    await openApproval(DROPPED_NAME)
    typeDigest(DROPPED_SHORT)
    fireEvent.click(confirmButton())

    await waitFor(() => {
      expect(actionCell(DROPPED_NAME)).toBe(
        `approved 5f0c3b2a9e1d7c44 — dropped.pdf, asset root main ${NOT_HELD_MARK} Publish`,
      )
    })
    const row = candidateRow(DROPPED_NAME)
    expect(row.querySelector('mark')?.textContent).toBe(NOT_HELD_MARK)
    expect(within(row).getByRole('button', { name: 'Publish' }).hasAttribute('disabled')).toBe(
      false,
    )
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it.each([
    {
      code: 'integrity-mismatch',
      message:
        "the entry's digest differs from the digest the request names; it changed since it was listed",
    },
    { code: 'outbox-escape', message: 'the entry is not a regular file inside the outbox' },
    { code: 'outbox-linked', message: "the entry's link count is greater than one" },
    {
      code: 'invalid-request',
      message: 'the entry belongs to a remembered run; approve it through that run id',
    },
  ])(
    'renders $code from a whole-outbox artifact_approve as a plain catalogue code with the shell\'s fixed message, no "untrusted"; the row keeps Approve, the block stays open with the typed digest kept and the final button enabled again',
    async ({ code, message }) => {
      await listOutbox((cmd) => {
        if (cmd === 'artifact_approve') return Promise.reject({ code, message })
        return undefined
      })
      await openApproval(DROPPED_NAME)
      typeDigest(DROPPED_SHORT)
      fireEvent.click(confirmButton())

      const alert = await screen.findByRole('alert')
      expect(alert.textContent).toBe(`${code}: ${message}`)
      expect(alert.textContent).not.toContain('untrusted')
      expect(actionCell(DROPPED_NAME)).toBe('Approve')
      expect(screen.getByLabelText('Publication approval')).toBeTruthy()
      expect(approvalInput().value).toBe(DROPPED_SHORT)
      await waitFor(() => {
        expect(confirmButton().disabled).toBe(false)
      })
    },
  )

  it('List outbox is disabled while a run is active and enabled once it ends, and a listing response landing after a Start is dropped: the run starts with no table, and its own inventory is applied normally afterwards', async () => {
    let resolveListing: (rows: Candidate[]) => void = () => {}
    let channel: LiveChannel | undefined
    const calls = mountWithWorkspace((cmd, args) => {
      if (cmd === 'harness_spawn') {
        channel = (args as { onFrame: LiveChannel }).onFrame
        return 7
      }
      if (cmd === 'candidates_list') {
        if (Object.keys(args).length === 0) {
          return new Promise<Candidate[]>((resolve) => {
            resolveListing = resolve
          })
        }
        return SAMPLE_CANDIDATES
      }
      return undefined
    })
    await waitFor(() => {
      expect(listOutboxButton().disabled).toBe(false)
    })
    fireEvent.click(listOutboxButton())
    await waitFor(() => {
      expect(calls.filter((call) => call.cmd === 'candidates_list')).toHaveLength(1)
    })

    await startRunOverWorkspace()
    expect(listOutboxButton().disabled).toBe(true)
    resolveListing(OUTBOX_CANDIDATES)
    await flush()
    expect(screen.queryByRole('region', { name: 'Candidates' })).toBeNull()

    if (!channel) throw new Error('harness_spawn was not called')
    deliverCandidates(channel)
    await screen.findByRole('region', { name: 'Candidates' })
    expect(candidateRows().map((row) => row[0])).toEqual(SAMPLE_CANDIDATES.map((row) => row.name))
    await endRun(channel)
    expect(listOutboxButton().disabled).toBe(false)
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('a second List outbox replaces the rows and clears the approvals and the open block: a new inventory', async () => {
    let listing = 0
    await listOutbox((cmd) => {
      if (cmd === 'artifact_approve') return DROPPED_APPROVAL
      return undefined
    })
    await openApproval(DROPPED_NAME)
    typeDigest(DROPPED_SHORT)
    fireEvent.click(confirmButton())
    await waitFor(() => {
      expect(actionCell(DROPPED_NAME)).toBe(APPROVED_DROPPED_CELL)
    })
    await openApproval(FORGOTTEN_STRAY_NAME)
    clearMocks()
    mockIPC((cmd) => {
      if (cmd === 'candidates_list') {
        listing += 1
        return [OUTBOX_CANDIDATES[0]!]
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    fireEvent.click(listOutboxButton())

    await waitFor(() => {
      expect(candidateRows()).toHaveLength(1)
    })
    expect(listing).toBe(1)
    expect(actionCell(DROPPED_NAME)).toBe('Approve')
    expect(screen.queryByLabelText('Publication approval')).toBeNull()
  })

  it('a listing rejection reaches the banner with no table (outbox-invalid, the shell\'s fixed message), and a rejection landing after unmount raises no console.error and renders nothing', async () => {
    mountWithWorkspace((cmd) => {
      if (cmd === 'candidates_list') {
        return Promise.reject({
          code: 'outbox-invalid',
          message: 'the classification policy could not be loaded',
        })
      }
      return undefined
    })
    await waitFor(() => {
      expect(listOutboxButton().disabled).toBe(false)
    })
    fireEvent.click(listOutboxButton())
    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toBe('outbox-invalid: the classification policy could not be loaded')
    expect(screen.queryByRole('region', { name: 'Candidates' })).toBeNull()
    cleanup()
    clearMocks()

    let rejectListing: (error: unknown) => void = () => {}
    mountWithWorkspace((cmd) => {
      if (cmd === 'candidates_list') {
        return new Promise((_resolve, reject) => {
          rejectListing = reject
        })
      }
      return undefined
    })
    await waitFor(() => {
      expect(listOutboxButton().disabled).toBe(false)
    })
    fireEvent.click(listOutboxButton())
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    cleanup()
    rejectListing({ code: 'outbox-invalid', message: 'the classification policy could not be loaded' })
    await new Promise((resolve) => {
      setTimeout(resolve, 0)
    })
    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })
})

// -- Slice 5c: the guidance-note installer --

const FILE_DIGEST = `3c1e9a07${'a'.repeat(56)}`
const FILE_SHORT = '3c1e9a07'
const IGNORE_DIGEST = `a71bc0d2${'c'.repeat(56)}`
const IGNORE_SHORT = 'a71bc0d2'

/** `guidance_status { kind: "guidance" }` with the note installed and current, one snapshot on record. */
function noteStatus(overrides: Partial<GuidanceStatus> = {}): GuidanceStatus {
  return {
    kind: 'guidance',
    file: 'AGENTS.md',
    exists: true,
    managed: 'current',
    templateVersion: TEMPLATE_VERSION,
    fileSha256: FILE_DIGEST,
    fileSha256Short: FILE_SHORT,
    snapshots: 1,
    pinned: 0,
    writeRefusal: null,
    ...overrides,
  }
}

/** The fresh project's note status: no file at all. */
const NOTE_ABSENT = noteStatus({
  exists: false,
  managed: 'absent',
  fileSha256: null,
  fileSha256Short: null,
  snapshots: 0,
})

/** `.gitignore` exists (the project's own rules) but carries no managed block yet. */
const IGNORE_STATUS_CURRENT: GuidanceStatus = {
  kind: 'ignore',
  file: '.gitignore',
  exists: true,
  managed: 'current',
  templateVersion: TEMPLATE_VERSION,
  fileSha256: IGNORE_DIGEST,
  fileSha256Short: IGNORE_SHORT,
  snapshots: 0,
  pinned: 0,
  writeRefusal: null,
}

/**
 * The note's block as the shell proposes it (`docs/spike-log.md` § Slice
 * 5c, IPC shapes), abridged to two of HAP-001's seven bullets: the
 * HTML-comment sentinels, the Markdown heading, a blank line, the bullets
 * with the outbox path substituted -- text the renderer shows line by line
 * and never interprets.
 */
const NOTE_LINES = [
  `<!-- omnifrons:begin guidance ${TEMPLATE_VERSION} sha256:${'d'.repeat(64)} -->`,
  '## Generated files',
  '',
  "- Write every generated file that is not a Markdown note — documents, images, audio, video, datasets, archives, exports — into `.omnifrons/outbox`, relative to this project's root. Create the directory if it does not exist.",
  '- Keep Markdown notes where this project already keeps its notes, never in `.omnifrons/outbox`.',
  '<!-- omnifrons:end guidance -->',
]

const IGNORE_LINES = [
  `# omnifrons:begin ignore ${TEMPLATE_VERSION} sha256:${'b'.repeat(64)}`,
  '/.omnifrons/outbox/',
  '# omnifrons:end ignore',
]

/** `guidance_preview { kind: "guidance", file: "AGENTS.md" }` for an absent file: an insert that creates it. */
function notePreview(overrides: Partial<GuidancePreview> = {}): GuidancePreview {
  return {
    kind: 'guidance',
    file: 'AGENTS.md',
    action: 'insert',
    proposed: NOTE_LINES.join('\n'),
    fileSha256: null,
    fileSha256Short: null,
    resultSha256Short: 'e5a1b2c3',
    ...overrides,
  }
}

/** The preview over an existing file carrying an outdated block: a replace, bound to the file's digest. */
const PREVIEW_REPLACE = notePreview({
  action: 'replace',
  fileSha256: FILE_DIGEST,
  fileSha256Short: FILE_SHORT,
  resultSha256Short: '7d7d7d7d',
})

const IGNORE_PREVIEW: GuidancePreview = {
  kind: 'ignore',
  file: '.gitignore',
  action: 'insert',
  proposed: IGNORE_LINES.join('\n'),
  fileSha256: IGNORE_DIGEST,
  fileSha256Short: IGNORE_SHORT,
  resultSha256Short: '0e9f4c31',
}

const APPLIED_REPLACE: GuidanceApplied = {
  kind: 'guidance',
  file: 'AGENTS.md',
  action: 'replace',
  snapshotId: '0123456789abcdef',
  resultSha256Short: '7d7d7d7d',
}

/** A removal that deleted the file Omnifrons created: no digest afterwards. */
const APPLIED_REMOVE: GuidanceApplied = {
  kind: 'guidance',
  file: 'AGENTS.md',
  action: 'remove',
  snapshotId: '89abcdef01234567',
  resultSha256Short: null,
}

const SNAPSHOT_NEWEST: Snapshot = {
  id: '89abcdef01234567',
  kind: 'guidance',
  file: 'AGENTS.md',
  existed: true,
  sha256Short: FILE_SHORT,
  size: 1512,
  takenAt: 1725782402000,
  pinned: false,
}

/** The snapshot of the file's absence, taken before the first insert, pinned. */
const SNAPSHOT_OLDEST: Snapshot = {
  id: '0123456789abcdef',
  kind: 'guidance',
  file: 'AGENTS.md',
  existed: false,
  sha256Short: 'e3b0c442',
  size: 0,
  takenAt: 1725782401000,
  pinned: true,
}

/** A snapshot of another guidance file: listed under the same kind, restorable only once that file is the one the status line shows. */
const SNAPSHOT_OTHER_FILE: Snapshot = {
  id: 'abcdefabcdefabcd',
  kind: 'guidance',
  file: 'CLAUDE.md',
  existed: true,
  sha256Short: '5e5e5e5e',
  size: 300,
  takenAt: 1725782400000,
  pinned: false,
}

const NOTE_SNAPSHOTS = [SNAPSHOT_NEWEST, SNAPSHOT_OLDEST, SNAPSHOT_OTHER_FILE]

const ADVISORY_LINE =
  'advisory: the note and the ignore rule set expectations and enforce nothing — not containment'
const SNAPSHOT_SENTENCE = 'a snapshot of the current file is taken before any write'
const ACT_AS_LINE = 'act as: device-local-user'

/** The removal surface's own disclosure of what a removal takes out (slice 5c review, R1-005). */
const REMOVE_SCOPE_LINE =
  'removes the managed block only; the file itself goes only when nothing else remains in it and Omnifrons created it'

/** The restore surface's disclosure that the snapshot's bytes are never shown (slice 5c review, R1-002). */
const RESTORE_BYTES_LINE =
  "the snapshot's bytes are not shown here: only what the manifest records about them"

/** The restore surface's disclosure that a snapshot of an absent file deletes (slice 5c review, R1-002). */
const RESTORE_REMOVES_LINE =
  'this snapshot recorded no file: restoring it REMOVES the file rather than writing bytes back'

/** What each guidance command answers: a value, or a thunk (for a rejection or a deferred promise built lazily). */
interface GuidanceMock {
  note?: GuidanceStatus | (() => unknown)
  ignore?: GuidanceStatus | (() => unknown)
  noteSnapshots?: Snapshot[] | (() => unknown)
  ignoreSnapshots?: Snapshot[] | (() => unknown)
}

function answerMock(answer: unknown): unknown {
  return typeof answer === 'function' ? (answer as () => unknown)() : answer
}

/**
 * Mounts over a workspace with the guidance answers in `mock` (a fresh
 * project's for anything unspecified) and `onCommand` answering the rest
 * -- previews, writes, pins, a spawn -- first.
 */
function mountGuidance(
  mock: GuidanceMock = {},
  onCommand?: (cmd: string, args: Record<string, unknown>) => unknown,
): Call[] {
  return mountWithWorkspace((cmd, args) => {
    const own = onCommand?.(cmd, args)
    if (own !== undefined) return own
    if (cmd === 'guidance_status') {
      const answer = args.kind === 'ignore' ? mock.ignore : mock.note
      return answer === undefined ? undefined : answerMock(answer)
    }
    if (cmd === 'guidance_snapshots') {
      const answer = args.kind === 'ignore' ? mock.ignoreSnapshots : mock.noteSnapshots
      return answer === undefined ? undefined : answerMock(answer)
    }
    return undefined
  })
}

function guidanceRegion(): HTMLElement {
  return screen.getByRole('region', { name: 'Guidance' })
}

function noteBlock(): HTMLElement {
  return screen.getByLabelText('Guidance note')
}

function ignoreBlock(): HTMLElement {
  return screen.getByLabelText('Ignore rule')
}

function noteStatusLine(): string | null {
  return screen.queryByRole('status', { name: 'Guidance note status' })?.textContent ?? null
}

function ignoreStatusLine(): string | null {
  return screen.queryByRole('status', { name: 'Ignore rule status' })?.textContent ?? null
}

function fileInput(): HTMLInputElement {
  return screen.getByLabelText('Guidance file') as HTMLInputElement
}

/** Types `name` into the guidance file input and commits it by leaving the field. */
function commitFile(name: string): void {
  fireEvent.change(fileInput(), { target: { value: name } })
  fireEvent.blur(fileInput())
}

function writeBlock(): HTMLElement {
  return screen.getByLabelText('Guidance write')
}

function writeBlockLines(): (string | null)[] {
  return Array.from(writeBlock().querySelectorAll('p')).map((line) => line.textContent)
}

/**
 * The proposed block's own lines, queried through the block's accessible
 * name rather than a test id (slice 5c review, R3-017): every child of the
 * labelled container is one rendered line, so the query asserts what the
 * test id did -- the lines, in order -- without a hook of its own.
 */
function proposedBlock(): HTMLElement {
  return within(writeBlock()).getByLabelText('proposed block')
}

function proposedLines(): (string | null)[] {
  return Array.from(proposedBlock().children).map((line) => line.textContent)
}

const GATE_LABEL = /short digest \(.*\) to (write|create the file|remove|restore)$/

function gateInput(): HTMLInputElement {
  return screen.getByLabelText(GATE_LABEL) as HTMLInputElement
}

function gateLabelText(): string {
  return writeBlock().querySelector('label')?.textContent ?? ''
}

function typeGate(value: string): void {
  fireEvent.change(gateInput(), { target: { value } })
}

function finalButton(name: 'Write' | 'Remove block' | 'Restore snapshot'): HTMLButtonElement {
  return screen.getByRole('button', { name }) as HTMLButtonElement
}

function resultLine(): string | null {
  return screen.queryByRole('status', { name: 'Guidance result' })?.textContent ?? null
}

/** Waits for both status lines, then clicks the note's Preview and waits for the block. */
async function openNotePreview(): Promise<HTMLElement> {
  await waitFor(() => {
    expect(noteStatusLine()).not.toBeNull()
  })
  fireEvent.click(within(noteBlock()).getByRole('button', { name: 'Preview' }))
  return screen.findByLabelText('Guidance write')
}

function snapshotRows(tableName = 'Guidance note snapshots'): string[][] {
  const table = screen.getByRole('table', { name: tableName })
  return Array.from(table.querySelectorAll('tbody tr')).map((row) =>
    Array.from(row.querySelectorAll('td')).map((cell) => cell.textContent ?? ''),
  )
}

function snapshotRow(id: string): HTMLElement {
  const table = screen.getByRole('table', { name: 'Guidance note snapshots' })
  const row = Array.from(table.querySelectorAll<HTMLElement>('tbody tr')).find(
    (candidate) => candidate.querySelectorAll('td')[1]?.textContent === id,
  )
  if (!row) throw new Error(`no snapshot row ${id}`)
  return row
}

function countCalls(calls: Call[], cmd: string): number {
  return calls.filter((call) => call.cmd === cmd).length
}

describe('AgentPanel guidance section (slice 5c, HAP-001 D18, R42)', () => {
  it('renders a Guidance region as a sibling of the transcript, the Candidates and the Publications regions -- never inside any of them -- with the fixed advisory line, the guidance file input defaulting to AGENTS.md, the fixed .gitignore line, Preview and Remove per kind, and on mount calls guidance_status for both kinds (exactly { kind: "guidance", file: "AGENTS.md" } and exactly { kind: "ignore" }) and guidance_snapshots for both', async () => {
    const calls = await listOutbox()

    const region = guidanceRegion()
    expect(region.textContent).toContain(ADVISORY_LINE)
    expect(fileInput().value).toBe('AGENTS.md')
    expect(ignoreBlock().textContent).toContain('Ignore file: .gitignore')
    for (const block of [noteBlock(), ignoreBlock()]) {
      expect(within(block).getByRole('button', { name: 'Preview' })).toBeTruthy()
      expect(within(block).getByRole('button', { name: 'Remove' })).toBeTruthy()
      expect(region.contains(block)).toBe(true)
    }
    const transcript = screen.getByLabelText('Agent transcript')
    const candidates = screen.getByRole('region', { name: 'Candidates' })
    const publications = screen.getByRole('region', { name: 'Publications' })
    for (const other of [transcript, candidates, publications]) {
      expect(other.contains(region)).toBe(false)
      expect(region.contains(other)).toBe(false)
    }
    expect(calls.filter((call) => call.cmd === 'guidance_status').map((call) => call.args)).toEqual(
      [{ kind: 'guidance', file: 'AGENTS.md' }, { kind: 'ignore' }],
    )
    expect(
      calls.filter((call) => call.cmd === 'guidance_snapshots').map((call) => call.args),
    ).toEqual([{ kind: 'guidance' }, { kind: 'ignore' }])
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it("renders no status line and no alert while no workspace is active (the shell's workspace-unavailable on both fetches), with Preview and Remove disabled for both kinds", async () => {
    mountWithWorkspace(
      (cmd) => {
        if (cmd === 'guidance_status' || cmd === 'guidance_snapshots') {
          return Promise.reject(OUTBOX_NO_WORKSPACE)
        }
        return undefined
      },
      { workspace: null },
    )
    await screen.findByLabelText('Adapter')
    await flush()

    expect(noteStatusLine()).toBeNull()
    expect(ignoreStatusLine()).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
    for (const block of [noteBlock(), ignoreBlock()]) {
      expect(
        (within(block).getByRole('button', { name: 'Preview' }) as HTMLButtonElement).disabled,
      ).toBe(true)
      expect(
        (within(block).getByRole('button', { name: 'Remove' }) as HTMLButtonElement).disabled,
      ).toBe(true)
    }
  })

  it.each([
    {
      label: 'absent, no file',
      status: NOTE_ABSENT,
      line: 'AGENTS.md: block absent; file absent; snapshots 0, pinned 0',
    },
    {
      label: 'absent, the file exists without a block',
      status: noteStatus({ managed: 'absent', snapshots: 0 }),
      line: 'AGENTS.md: block absent; file sha256 short 3c1e9a07; snapshots 0, pinned 0',
    },
    {
      label: 'current',
      status: noteStatus(),
      line: 'AGENTS.md: block current; file sha256 short 3c1e9a07; snapshots 1, pinned 0',
    },
    {
      label: 'outdated',
      status: noteStatus({ managed: 'outdated', snapshots: 2, pinned: 1 }),
      line: 'AGENTS.md: block outdated (template hap-001-guidance-v1); file sha256 short 3c1e9a07; snapshots 2, pinned 1',
    },
    {
      label: 'modified',
      status: noteStatus({ managed: 'modified' }),
      line: 'AGENTS.md: block modified — resolve by hand or restore; file sha256 short 3c1e9a07; snapshots 1, pinned 0',
    },
    {
      label: 'malformed',
      status: noteStatus({ managed: 'malformed' }),
      line: 'AGENTS.md: block malformed — resolve by hand; file sha256 short 3c1e9a07; snapshots 1, pinned 0',
    },
    {
      label: 'absent, under an outbox declared as the project root',
      status: {
        ...NOTE_ABSENT,
        writeRefusal: 'outbox-is-project-root',
      } satisfies GuidanceStatus,
      line: 'AGENTS.md: block absent; no block to write: the outbox is declared as the project root; file absent; snapshots 0, pinned 0',
    },
    {
      label: 'outdated, under an outbox declared as the project root',
      status: noteStatus({
        managed: 'outdated',
        snapshots: 2,
        pinned: 1,
        writeRefusal: 'outbox-is-project-root',
      }),
      line: 'AGENTS.md: block left by an earlier version — remove it; no block to write: the outbox is declared as the project root; file sha256 short 3c1e9a07; snapshots 2, pinned 1',
    },
  ])(
    'renders the note status line with fixed copy per managed token ($label): the file name, the block state, the short digest when the file exists, the snapshot and pinned counts',
    async ({ status, line }) => {
      mountGuidance({ note: status, ignore: IGNORE_STATUS_CURRENT })

      await waitFor(() => {
        expect(noteStatusLine()).toBe(line)
      })
      expect(ignoreStatusLine()).toBe(
        '.gitignore: block current; file sha256 short a71bc0d2; snapshots 0, pinned 0',
      )
      expect(screen.queryByRole('alert')).toBeNull()
    },
  )

  it('under an outbox declared as the project root, Preview is disabled in both blocks, since the shell refuses to write either, while Remove stays enabled for the block an earlier version wrote', async () => {
    const legacy = (status: GuidanceStatus): GuidanceStatus => ({
      ...status,
      managed: 'outdated',
      writeRefusal: 'outbox-is-project-root',
    })
    mountGuidance({ note: legacy(noteStatus()), ignore: legacy(IGNORE_STATUS_CURRENT) })

    await waitFor(() => {
      expect(ignoreStatusLine()).toBe(
        '.gitignore: block left by an earlier version — remove it; no block to write: the outbox is declared as the project root; file sha256 short a71bc0d2; snapshots 0, pinned 0',
      )
    })
    for (const block of [noteBlock(), ignoreBlock()]) {
      expect(
        (within(block).getByRole('button', { name: 'Preview' }) as HTMLButtonElement).disabled,
      ).toBe(true)
      expect(
        (within(block).getByRole('button', { name: 'Remove' }) as HTMLButtonElement).disabled,
      ).toBe(false)
    }
  })

  it('committing a new guidance file name (leaving the field, or Enter) refetches guidance_status with exactly { kind: "guidance", file: <name> } and shows that file\'s status; a response of an earlier fetch landing later is dropped, and the ignore kind is untouched', async () => {
    let resolveFirst: (status: GuidanceStatus) => void = () => {}
    let first = true
    const calls = mountGuidance({
      note: () => {
        if (first) {
          first = false
          return new Promise<GuidanceStatus>((resolve) => {
            resolveFirst = resolve
          })
        }
        return undefined
      },
    })
    // The second and later fetches answer through the fall-through: a fresh
    // status naming the requested file.
    await screen.findByLabelText('Guidance file')
    expect(noteStatusLine()).toBeNull()

    commitFile('CLAUDE.md')
    await waitFor(() => {
      expect(noteStatusLine()).toBe('CLAUDE.md: block absent; file absent; snapshots 0, pinned 0')
    })
    resolveFirst(noteStatus())
    await flush()
    expect(noteStatusLine()).toBe('CLAUDE.md: block absent; file absent; snapshots 0, pinned 0')

    fireEvent.change(fileInput(), { target: { value: 'NOTES.md' } })
    fireEvent.keyDown(fileInput(), { key: 'Enter' })
    await waitFor(() => {
      expect(noteStatusLine()).toBe('NOTES.md: block absent; file absent; snapshots 0, pinned 0')
    })
    expect(calls.filter((call) => call.cmd === 'guidance_status').map((call) => call.args)).toEqual(
      [
        { kind: 'guidance', file: 'AGENTS.md' },
        { kind: 'ignore' },
        { kind: 'guidance', file: 'CLAUDE.md' },
        { kind: 'guidance', file: 'NOTES.md' },
      ],
    )
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('Preview calls guidance_preview with exactly { kind: "guidance", file } -- and nothing else -- and opens the write block inside the Guidance region: file, action, the proposed block one line per text line verbatim through plain text (the HTML-comment sentinels and the Markdown heading as text: no comment node, no heading, no anchor, nothing interactive), "file sha256 short: <short>", the fixed snapshot sentence, the act-as line, the label naming the file\'s short digest, an empty input and a disabled Write', async () => {
    const calls = mountGuidance(
      { note: noteStatus({ managed: 'outdated' }) },
      (cmd) => (cmd === 'guidance_preview' ? PREVIEW_REPLACE : undefined),
    )
    await waitFor(() => {
      expect(noteStatusLine()).not.toBeNull()
    })
    const before = calls.length

    fireEvent.click(within(noteBlock()).getByRole('button', { name: 'Preview' }))
    const block = await screen.findByLabelText('Guidance write')

    expect(calls.slice(before).map((call) => call.cmd)).toEqual(['guidance_preview'])
    expect(calls[before]?.args).toEqual({ kind: 'guidance', file: 'AGENTS.md' })
    expect(Object.keys(calls[before]!.args).sort()).toEqual(['file', 'kind'])
    expect(guidanceRegion().contains(block)).toBe(true)
    expect(screen.getByLabelText('Agent transcript').contains(block)).toBe(false)
    expect(writeBlockLines()).toEqual([
      'file: AGENTS.md',
      'action: replace',
      'proposed:',
      'file sha256 short: 3c1e9a07',
      SNAPSHOT_SENTENCE,
      ACT_AS_LINE,
    ])
    expect(proposedLines()).toEqual(NOTE_LINES)
    expectNoInteractiveElements(proposedBlock())
    expect(block.querySelector('h1, h2, h3, a, script, ul, li, code, pre')).toBeNull()
    const walker = document.createTreeWalker(block, NodeFilter.SHOW_COMMENT)
    expect(walker.nextNode()).toBeNull()
    expect(block.textContent).toContain('<!-- omnifrons:begin guidance ')
    expect(block.textContent).toContain('## Generated files')
    expect(gateLabelText()).toBe("Type the file's short digest (3c1e9a07) to write")
    expect(gateInput().value).toBe('')
    expect(finalButton('Write').disabled).toBe(true)
  })

  it('for an absent file the block reads "file: absent" and the label names the proposed block\'s short digest ("to create the file"); typing it enables Write, whose click sends fileSha256 null', async () => {
    const calls = mountGuidance({ note: NOTE_ABSENT }, (cmd) => {
      if (cmd === 'guidance_preview') return notePreview()
      if (cmd === 'guidance_apply') {
        return { ...APPLIED_REPLACE, action: 'insert', resultSha256Short: 'e5a1b2c3' }
      }
      return undefined
    })
    await openNotePreview()

    expect(writeBlockLines()).toEqual([
      'file: AGENTS.md',
      'action: insert',
      'proposed:',
      'file: absent',
      SNAPSHOT_SENTENCE,
      ACT_AS_LINE,
    ])
    expect(gateLabelText()).toBe(
      "Type the proposed block's short digest (e5a1b2c3) to create the file",
    )
    typeGate('e5a1b2c3')
    expect(finalButton('Write').disabled).toBe(false)
    fireEvent.click(finalButton('Write'))

    await waitFor(() => {
      expect(resultLine()).toBe(
        'Guidance note AGENTS.md: written insert, snapshot 0123456789abcdef, result e5a1b2c3',
      )
    })
    const applies = calls.filter((call) => call.cmd === 'guidance_apply')
    expect(applies).toHaveLength(1)
    expect(applies[0]?.args).toEqual({ kind: 'guidance', file: 'AGENTS.md', fileSha256: null })
  })

  it("enables Write only on an exact match of the gate digest: never the fixed phrase, uppercase hex, a 7- or 9-character prefix, a leading or trailing space (the shape a paste produces), the result digest of a file that exists, the full digest, or the other kind's digest", async () => {
    mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd) =>
      cmd === 'guidance_preview' ? PREVIEW_REPLACE : undefined,
    )
    await openNotePreview()

    for (const wrong of [
      'write',
      '3C1E9A07',
      '3c1e9a0',
      '3c1e9a07a',
      ' 3c1e9a07',
      '3c1e9a07 ',
      ' 3c1e9a07 ',
      '7d7d7d7d',
      FILE_DIGEST,
      IGNORE_SHORT,
    ]) {
      typeGate(wrong)
      expect(finalButton('Write').disabled).toBe(true)
    }
    typeGate(FILE_SHORT)
    expect(finalButton('Write').disabled).toBe(false)
  })

  it('no harness- or content-originated value pre-fills or enables the gate (TM-001-R1): a publish proposal and a candidate row naming the very short digest, the digest shown in the label itself, and a programmatic input.value with no input event all leave the input empty and Write disabled; only typing enables it', async () => {
    let channel: LiveChannel | undefined
    mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channel = (args as { onFrame: LiveChannel }).onFrame
        return 7
      }
      if (cmd === 'candidates_list') return [{ ...OUTBOX_CANDIDATES[0]!, name: FILE_SHORT }]
      if (cmd === 'guidance_preview') return PREVIEW_REPLACE
      return undefined
    })
    await startRunOverWorkspace()
    if (!channel) throw new Error('harness_spawn was not called')
    // The harness's own proposal, naming the very digest the gate wants.
    deliverPublishProposal(channel, [{ name: FILE_SHORT, sha256: FILE_DIGEST }])
    await endRun(channel)
    fireEvent.click(listOutboxButton())
    await screen.findByRole('region', { name: 'Candidates' })
    expect(candidateRows()[0]?.[0]).toBe(FILE_SHORT)

    await openNotePreview()

    expect(gateInput().value).toBe('')
    expect(finalButton('Write').disabled).toBe(true)
    gateInput().value = FILE_SHORT
    await flush()
    expect(gateInput().value).toBe(FILE_SHORT)
    expect(finalButton('Write').disabled).toBe(true)
    // (React's value tracker reports a change event carrying the string
    // already set on the node as no change, so the typed sequence passes
    // through another value first -- a test-harness detail.)
    typeGate('')
    expect(finalButton('Write').disabled).toBe(true)
    typeGate(FILE_SHORT)
    expect(finalButton('Write').disabled).toBe(false)
  })

  it('Write calls guidance_apply with exactly { kind: "guidance", file, fileSha256 } -- the preview\'s file and full 64-hex digest, never the typed value -- once per double-click, then shows "<kind label> <file>: written <action>, snapshot <id>, result <short>", closes the block, and refetches guidance_status and guidance_snapshots for that kind only', async () => {
    let resolveApply: (applied: GuidanceApplied) => void = () => {}
    let written = false
    const calls = mountGuidance(
      { note: () => noteStatus({ managed: written ? 'current' : 'outdated' }) },
      (cmd) => {
        if (cmd === 'guidance_preview') return PREVIEW_REPLACE
        if (cmd === 'guidance_apply') {
          return new Promise<GuidanceApplied>((resolve) => {
            resolveApply = resolve
          })
        }
        return undefined
      },
    )
    await openNotePreview()
    const statusesBefore = countCalls(calls, 'guidance_status')
    const snapshotsBefore = countCalls(calls, 'guidance_snapshots')
    typeGate(FILE_SHORT)

    fireEvent.click(finalButton('Write'))
    fireEvent.click(finalButton('Write'))

    await waitFor(() => {
      expect(finalButton('Write').disabled).toBe(true)
    })
    expect(gateInput().disabled).toBe(true)
    const applies = calls.filter((call) => call.cmd === 'guidance_apply')
    expect(applies).toHaveLength(1)
    expect(applies[0]?.args).toEqual({
      kind: 'guidance',
      file: 'AGENTS.md',
      fileSha256: FILE_DIGEST,
    })
    expect(Object.keys(applies[0]!.args).sort()).toEqual(['file', 'fileSha256', 'kind'])
    expect(applies[0]?.args.fileSha256).toHaveLength(64)
    expect(applies[0]?.args.fileSha256).not.toBe(FILE_SHORT)

    written = true
    resolveApply(APPLIED_REPLACE)
    await waitFor(() => {
      expect(resultLine()).toBe(
        'Guidance note AGENTS.md: written replace, snapshot 0123456789abcdef, result 7d7d7d7d',
      )
    })
    expect(screen.queryByLabelText('Guidance write')).toBeNull()
    await waitFor(() => {
      expect(noteStatusLine()).toContain('block current')
    })
    expect(countCalls(calls, 'guidance_status')).toBe(statusesBefore + 1)
    expect(countCalls(calls, 'guidance_snapshots')).toBe(snapshotsBefore + 1)
    expect(
      calls.filter((call) => call.cmd === 'guidance_status').at(-1)?.args,
    ).toEqual({ kind: 'guidance', file: 'AGENTS.md' })
    expect(calls.filter((call) => call.cmd === 'guidance_snapshots').at(-1)?.args).toEqual({
      kind: 'guidance',
    })
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('a no-op write shows "<kind label> <file>: written no-op, snapshot none, result <short>"', async () => {
    mountGuidance({ note: noteStatus() }, (cmd) => {
      if (cmd === 'guidance_preview') {
        return { ...PREVIEW_REPLACE, action: 'no-op', resultSha256Short: FILE_SHORT }
      }
      if (cmd === 'guidance_apply') {
        return { ...APPLIED_REPLACE, action: 'no-op', snapshotId: null, resultSha256Short: FILE_SHORT }
      }
      return undefined
    })
    await openNotePreview()
    expect(writeBlockLines()).toContain('action: no-op')
    typeGate(FILE_SHORT)
    fireEvent.click(finalButton('Write'))

    await waitFor(() => {
      expect(resultLine()).toBe(
        'Guidance note AGENTS.md: written no-op, snapshot none, result 3c1e9a07',
      )
    })
  })

  it('the ignore kind: Preview sends exactly { kind: "ignore" } with no file key, the block shows .gitignore and the three proposed lines verbatim, Write sends exactly { kind: "ignore", fileSha256 } with no file key, and the receipt names that kind and that file', async () => {
    const calls = mountGuidance({ ignore: IGNORE_STATUS_CURRENT }, (cmd) => {
      if (cmd === 'guidance_preview') return IGNORE_PREVIEW
      if (cmd === 'guidance_apply') {
        return {
          kind: 'ignore',
          file: '.gitignore',
          action: 'insert',
          snapshotId: 'fedcba9876543210',
          resultSha256Short: '0e9f4c31',
        }
      }
      return undefined
    })
    await waitFor(() => {
      expect(ignoreStatusLine()).not.toBeNull()
    })

    fireEvent.click(within(ignoreBlock()).getByRole('button', { name: 'Preview' }))
    await screen.findByLabelText('Guidance write')

    const previews = calls.filter((call) => call.cmd === 'guidance_preview')
    expect(previews).toHaveLength(1)
    expect(previews[0]?.args).toEqual({ kind: 'ignore' })
    expect(Object.keys(previews[0]!.args)).toEqual(['kind'])
    expect(writeBlockLines()).toEqual([
      'file: .gitignore',
      'action: insert',
      'proposed:',
      'file sha256 short: a71bc0d2',
      SNAPSHOT_SENTENCE,
      ACT_AS_LINE,
    ])
    expect(proposedLines()).toEqual(IGNORE_LINES)
    expect(gateLabelText()).toBe("Type the file's short digest (a71bc0d2) to write")
    typeGate(IGNORE_SHORT)
    fireEvent.click(finalButton('Write'))

    await waitFor(() => {
      expect(resultLine()).toBe(
        'Ignore rule .gitignore: written insert, snapshot fedcba9876543210, result 0e9f4c31',
      )
    })
    const applies = calls.filter((call) => call.cmd === 'guidance_apply')
    expect(applies[0]?.args).toEqual({ kind: 'ignore', fileSha256: IGNORE_DIGEST })
    expect(Object.keys(applies[0]!.args).sort()).toEqual(['fileSha256', 'kind'])
  })

  it('Remove opens a remove block bound to the status -- file, "action: remove", what a removal takes out, the file\'s short digest, the snapshot sentence, the act-as line, the label "…to remove", a disabled "Remove block" -- invoking nothing; typing the digest enables it, and the click calls guidance_remove with exactly { kind, file, fileSha256 } from the status, shows the removal receipt and refetches', async () => {
    let removed = false
    const calls = mountGuidance(
      { note: () => (removed ? NOTE_ABSENT : noteStatus()) },
      (cmd) => (cmd === 'guidance_remove' ? APPLIED_REMOVE : undefined),
    )
    await waitFor(() => {
      expect(noteStatusLine()).not.toBeNull()
    })
    const before = calls.length

    fireEvent.click(within(noteBlock()).getByRole('button', { name: 'Remove' }))
    await screen.findByLabelText('Guidance write')

    expect(calls.length).toBe(before)
    expect(writeBlockLines()).toEqual([
      'file: AGENTS.md',
      'action: remove',
      REMOVE_SCOPE_LINE,
      'file sha256 short: 3c1e9a07',
      SNAPSHOT_SENTENCE,
      ACT_AS_LINE,
    ])
    expect(gateLabelText()).toBe("Type the file's short digest (3c1e9a07) to remove")
    expect(finalButton('Remove block').disabled).toBe(true)
    typeGate(FILE_SHORT)
    expect(finalButton('Remove block').disabled).toBe(false)
    removed = true
    fireEvent.click(finalButton('Remove block'))

    await waitFor(() => {
      expect(resultLine()).toBe(
        'Guidance note AGENTS.md: written remove, snapshot 89abcdef01234567, result absent',
      )
    })
    const removes = calls.filter((call) => call.cmd === 'guidance_remove')
    expect(removes).toHaveLength(1)
    expect(removes[0]?.args).toEqual({ kind: 'guidance', file: 'AGENTS.md', fileSha256: FILE_DIGEST })
    expect(Object.keys(removes[0]!.args).sort()).toEqual(['file', 'fileSha256', 'kind'])
    expect(screen.queryByLabelText('Guidance write')).toBeNull()
    await waitFor(() => {
      expect(noteStatusLine()).toBe('AGENTS.md: block absent; file absent; snapshots 0, pinned 0')
    })
  })

  it.each([
    { label: 'absent', status: NOTE_ABSENT, offered: false },
    { label: 'current', status: noteStatus(), offered: true },
    { label: 'outdated', status: noteStatus({ managed: 'outdated' }), offered: true },
    { label: 'modified', status: noteStatus({ managed: 'modified' }), offered: false },
    { label: 'malformed', status: noteStatus({ managed: 'malformed' }), offered: false },
  ])(
    'offers Remove only for a block the shell would remove ($label: $offered): current or outdated; never for an absent, modified or malformed block',
    async ({ status, offered }) => {
      mountGuidance({ note: status })
      await waitFor(() => {
        expect(noteStatusLine()).not.toBeNull()
      })

      const remove = within(noteBlock()).getByRole('button', { name: 'Remove' }) as HTMLButtonElement
      expect(remove.disabled).toBe(!offered)
    },
  )
})

describe('AgentPanel guidance snapshots (slice 5c, HAP-001 D18)', () => {
  it('renders a Snapshots table per kind that has any -- file, id, taken at, sha256 short, size, existed, pinned, action -- rows as listed (newest first), taken at as an ISO time, existed and pinned as yes/no, every cell plain text, Pin or Unpin by the row\'s flag, and Restore only on the snapshots of the file the status line shows; no table for an empty list', async () => {
    mountGuidance({ note: noteStatus({ snapshots: 3, pinned: 1 }), noteSnapshots: NOTE_SNAPSHOTS })
    await waitFor(() => {
      expect(screen.queryByRole('table', { name: 'Guidance note snapshots' })).not.toBeNull()
    })

    const table = screen.getByRole('table', { name: 'Guidance note snapshots' })
    expect(noteBlock().contains(table)).toBe(true)
    expect(Array.from(table.querySelectorAll('th')).map((header) => header.textContent)).toEqual([
      'file',
      'id',
      'taken at',
      'sha256 short',
      'size',
      'existed',
      'pinned',
      'action',
    ])
    expect(snapshotRows()).toEqual([
      [
        'AGENTS.md',
        '89abcdef01234567',
        new Date(1725782402000).toISOString(),
        '3c1e9a07',
        '1512',
        'yes',
        'no',
        'Pin Restore',
      ],
      [
        'AGENTS.md',
        '0123456789abcdef',
        new Date(1725782401000).toISOString(),
        'e3b0c442',
        '0',
        'no',
        'yes',
        'Unpin Restore',
      ],
      [
        'CLAUDE.md',
        'abcdefabcdefabcd',
        new Date(1725782400000).toISOString(),
        '5e5e5e5e',
        '300',
        'yes',
        'no',
        'Pin',
      ],
    ])
    for (const cell of Array.from(table.querySelectorAll<HTMLElement>('tbody td:not(:last-child)'))) {
      expectNoInteractiveElements(cell)
    }
    expect(screen.queryByRole('table', { name: 'Ignore rule snapshots' })).toBeNull()
  })

  it('Pin and Unpin call guidance_pin with exactly { id, pinned } -- the opposite of the row\'s flag -- apply the returned snapshot to the row, and refetch the status for the pinned count', async () => {
    let pinnedCount = 1
    const calls = mountGuidance(
      {
        note: () => noteStatus({ snapshots: 3, pinned: pinnedCount }),
        noteSnapshots: NOTE_SNAPSHOTS,
      },
      (cmd, args) => {
        if (cmd === 'guidance_pin') {
          const snapshot = NOTE_SNAPSHOTS.find((candidate) => candidate.id === args.id)!
          pinnedCount += args.pinned ? 1 : -1
          return { ...snapshot, pinned: args.pinned }
        }
        return undefined
      },
    )
    await waitFor(() => {
      expect(screen.queryByRole('table', { name: 'Guidance note snapshots' })).not.toBeNull()
    })

    fireEvent.click(within(snapshotRow('89abcdef01234567')).getByRole('button', { name: 'Pin' }))
    await waitFor(() => {
      expect(snapshotRows()[0]?.slice(6)).toEqual(['yes', 'Unpin Restore'])
    })
    await waitFor(() => {
      expect(noteStatusLine()).toContain('pinned 2')
    })
    fireEvent.click(within(snapshotRow('0123456789abcdef')).getByRole('button', { name: 'Unpin' }))
    await waitFor(() => {
      expect(snapshotRows()[1]?.slice(6)).toEqual(['no', 'Pin Restore'])
    })
    await waitFor(() => {
      expect(noteStatusLine()).toContain('pinned 1')
    })

    const pins = calls.filter((call) => call.cmd === 'guidance_pin').map((call) => call.args)
    expect(pins).toEqual([
      { id: '89abcdef01234567', pinned: true },
      { id: '0123456789abcdef', pinned: false },
    ])
    expect(Object.keys(pins[0]!).sort()).toEqual(['id', 'pinned'])
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('Restore opens a restore block with the snapshot\'s facts, the two restore disclosures and the gate against the current file digest ("…to restore"); the click calls guidance_restore with exactly { id, fileSha256 } -- the status\'s full digest -- shows the restore receipt and refetches', async () => {
    const calls = mountGuidance(
      { note: noteStatus({ snapshots: 3, pinned: 1 }), noteSnapshots: NOTE_SNAPSHOTS },
      (cmd) =>
        cmd === 'guidance_restore'
          ? {
              kind: 'guidance',
              file: 'AGENTS.md',
              action: 'restore',
              snapshotId: 'fedcba9876543210',
              resultSha256Short: null,
            }
          : undefined,
    )
    await waitFor(() => {
      expect(screen.queryByRole('table', { name: 'Guidance note snapshots' })).not.toBeNull()
    })
    const before = calls.length

    fireEvent.click(within(snapshotRow('0123456789abcdef')).getByRole('button', { name: 'Restore' }))
    await screen.findByLabelText('Guidance write')

    expect(calls.length).toBe(before)
    expect(writeBlockLines()).toEqual([
      'file: AGENTS.md',
      'action: restore',
      `snapshot: 0123456789abcdef, taken at ${new Date(1725782401000).toISOString()}, sha256 short e3b0c442, size 0, existed no`,
      RESTORE_BYTES_LINE,
      RESTORE_REMOVES_LINE,
      'file sha256 short: 3c1e9a07',
      SNAPSHOT_SENTENCE,
      ACT_AS_LINE,
    ])
    expect(gateLabelText()).toBe("Type the file's short digest (3c1e9a07) to restore")
    expect(finalButton('Restore snapshot').disabled).toBe(true)
    typeGate(FILE_SHORT)
    expect(finalButton('Restore snapshot').disabled).toBe(false)
    const statusesBefore = countCalls(calls, 'guidance_status')
    fireEvent.click(finalButton('Restore snapshot'))

    await waitFor(() => {
      expect(resultLine()).toBe(
        'Guidance note AGENTS.md: written restore, snapshot fedcba9876543210, result absent',
      )
    })
    const restores = calls.filter((call) => call.cmd === 'guidance_restore')
    expect(restores).toHaveLength(1)
    expect(restores[0]?.args).toEqual({ id: '0123456789abcdef', fileSha256: FILE_DIGEST })
    expect(Object.keys(restores[0]!.args).sort()).toEqual(['fileSha256', 'id'])
    expect(screen.queryByLabelText('Guidance write')).toBeNull()
    await waitFor(() => {
      expect(countCalls(calls, 'guidance_status')).toBe(statusesBefore + 1)
    })
  })

  it("for an absent file the restore gate is the snapshot's own short digest and the request carries fileSha256 null", async () => {
    const calls = mountGuidance(
      { note: noteStatus({ exists: false, managed: 'absent', fileSha256: null, fileSha256Short: null }), noteSnapshots: [SNAPSHOT_NEWEST] },
      (cmd) =>
        cmd === 'guidance_restore'
          ? {
              kind: 'guidance',
              file: 'AGENTS.md',
              action: 'restore',
              snapshotId: 'fedcba9876543210',
              resultSha256Short: FILE_SHORT,
            }
          : undefined,
    )
    await waitFor(() => {
      expect(screen.queryByRole('table', { name: 'Guidance note snapshots' })).not.toBeNull()
    })

    fireEvent.click(within(snapshotRow('89abcdef01234567')).getByRole('button', { name: 'Restore' }))
    await screen.findByLabelText('Guidance write')

    expect(writeBlockLines()).toContain('file: absent')
    expect(gateLabelText()).toBe("Type the snapshot's short digest (3c1e9a07) to restore")
    typeGate(FILE_SHORT)
    fireEvent.click(finalButton('Restore snapshot'))

    await waitFor(() => {
      expect(resultLine()).toBe(
        'Guidance note AGENTS.md: written restore, snapshot fedcba9876543210, result 3c1e9a07',
      )
    })
    expect(calls.filter((call) => call.cmd === 'guidance_restore')[0]?.args).toEqual({
      id: '89abcdef01234567',
      fileSha256: null,
    })
  })
})

describe('AgentPanel guidance codes and guards (slice 5c)', () => {
  it.each([
    {
      code: 'guidance-file-invalid',
      message: 'the guidance file must end in .md',
    },
    {
      code: 'guidance-file-changed',
      message: 'the managed file changed since it was shown; read its status again and retry',
    },
    {
      code: 'guidance-block-modified',
      message:
        'the managed block was modified inside its sentinels; resolve it by hand or restore a snapshot',
    },
    {
      code: 'guidance-block-malformed',
      message:
        "the managed block's sentinels are not one intact pair; resolve it by hand or restore a snapshot",
    },
    { code: 'guidance-unmanaged', message: 'the file carries no managed block' },
    { code: 'snapshot-unavailable', message: 'the snapshot store could not be written' },
    { code: 'run-active', message: 'a run is active; approve or publish once it has ended' },
  ])(
    'renders $code from guidance_apply through the banner as "<code>: <message>" with no "untrusted" and no detail; the block stays open with the typed digest kept and Write enabled again -- except guidance-file-changed, which refetches the status and snapshots and closes the block',
    async ({ code, message }) => {
      const calls = mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd) => {
        if (cmd === 'guidance_preview') return PREVIEW_REPLACE
        if (cmd === 'guidance_apply') return Promise.reject({ code, message })
        return undefined
      })
      await openNotePreview()
      const statusesBefore = countCalls(calls, 'guidance_status')
      const snapshotsBefore = countCalls(calls, 'guidance_snapshots')
      typeGate(FILE_SHORT)
      fireEvent.click(finalButton('Write'))

      const alert = await screen.findByRole('alert')
      expect(alert.textContent).toBe(`${code}: ${message}`)
      expect(alert.textContent).not.toContain('untrusted')
      if (code === 'guidance-file-changed') {
        expect(screen.queryByLabelText('Guidance write')).toBeNull()
        await waitFor(() => {
          expect(countCalls(calls, 'guidance_status')).toBe(statusesBefore + 1)
        })
        expect(countCalls(calls, 'guidance_snapshots')).toBe(snapshotsBefore + 1)
      } else {
        expect(screen.getByLabelText('Guidance write')).toBeTruthy()
        expect(gateInput().value).toBe(FILE_SHORT)
        await waitFor(() => {
          expect(finalButton('Write').disabled).toBe(false)
        })
        expect(countCalls(calls, 'guidance_status')).toBe(statusesBefore)
        expect(countCalls(calls, 'guidance_snapshots')).toBe(snapshotsBefore)
      }
    },
  )

  it('a guidance-file-invalid rejection of the status fetch for a committed file name reaches the banner with the rule\'s own message, never the name, and leaves the previous status line standing', async () => {
    mountGuidance({
      note: () => undefined,
    }, (cmd, args) => {
      if (cmd === 'guidance_status' && args.file === 'notes.txt') {
        return Promise.reject({
          code: 'guidance-file-invalid',
          message: 'the guidance file must end in .md',
        })
      }
      return undefined
    })
    await waitFor(() => {
      expect(noteStatusLine()).toBe('AGENTS.md: block absent; file absent; snapshots 0, pinned 0')
    })

    commitFile('notes.txt')

    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toBe('guidance-file-invalid: the guidance file must end in .md')
    expect(alert.textContent).not.toContain('notes.txt')
    expect(noteStatusLine()).toBe('AGENTS.md: block absent; file absent; snapshots 0, pinned 0')
  })

  it('shows only "unexpected error" when a guidance command rejects with a plain Error, never its message', async () => {
    mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd) => {
      if (cmd === 'guidance_preview') return Promise.reject(new Error('secret detail'))
      return undefined
    })
    await waitFor(() => {
      expect(noteStatusLine()).not.toBeNull()
    })

    fireEvent.click(within(noteBlock()).getByRole('button', { name: 'Preview' }))

    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toBe('unexpected error')
    expect(screen.queryByLabelText('Guidance write')).toBeNull()
  })

  it('while a run is active Preview, Remove, Restore, an open block\'s input and its final button are frozen, while the file input and Pin stay live; everything is live again once the run ends', async () => {
    let channel: LiveChannel | undefined
    mountGuidance(
      { note: noteStatus({ snapshots: 3, pinned: 1 }), noteSnapshots: NOTE_SNAPSHOTS },
      (cmd, args) => {
        if (cmd === 'harness_spawn') {
          channel = (args as { onFrame: LiveChannel }).onFrame
          return 7
        }
        if (cmd === 'guidance_preview') return { ...PREVIEW_REPLACE, action: 'no-op' }
        return undefined
      },
    )
    await openNotePreview()
    typeGate(FILE_SHORT)
    expect(finalButton('Write').disabled).toBe(false)

    await startRunOverWorkspace()

    const controls = () => ({
      preview: (within(noteBlock()).getByRole('button', { name: 'Preview' }) as HTMLButtonElement)
        .disabled,
      remove: (within(noteBlock()).getByRole('button', { name: 'Remove' }) as HTMLButtonElement)
        .disabled,
      restore: (
        within(snapshotRow('89abcdef01234567')).getByRole('button', {
          name: 'Restore',
        }) as HTMLButtonElement
      ).disabled,
      pin: (within(snapshotRow('89abcdef01234567')).getByRole('button', { name: 'Pin' }) as HTMLButtonElement)
        .disabled,
      gate: gateInput().disabled,
      write: finalButton('Write').disabled,
      file: fileInput().disabled,
    })
    expect(controls()).toEqual({
      preview: true,
      remove: true,
      restore: true,
      pin: false,
      gate: true,
      write: true,
      file: false,
    })

    if (!channel) throw new Error('harness_spawn was not called')
    await endRun(channel)
    expect(controls()).toEqual({
      preview: false,
      remove: false,
      restore: false,
      pin: false,
      gate: false,
      write: false,
      file: false,
    })
  })

  /**
   * The seven guidance commands, each reached the way the surface reaches
   * it: a fetch on mount, a button, or a final button through a confirmed
   * gate. Mounts, drives the panel until `command` is in flight, and hands
   * back the recorded calls and that one deferred promise's settle
   * functions (slice 5c review, R3-001).
   */
  async function driveGuidanceInFlight(command: string): Promise<{
    calls: Call[]
    resolve: (value: unknown) => void
    reject: (reason: unknown) => void
  }> {
    let resolve: (value: unknown) => void = () => {}
    let reject: (reason: unknown) => void = () => {}
    const deferred = (): Promise<never> =>
      new Promise((settle, refuse) => {
        resolve = settle as (value: unknown) => void
        reject = refuse
      })
    const answer = (cmd: string): unknown => (cmd === command ? deferred() : undefined)

    if (command === 'guidance_status') {
      const calls = mountGuidance({ note: () => deferred(), ignore: IGNORE_STATUS_CURRENT })
      await waitFor(() => {
        expect(ignoreStatusLine()).not.toBeNull()
      })
      return { calls, resolve, reject }
    }
    if (command === 'guidance_snapshots') {
      const calls = mountGuidance({ note: noteStatus(), noteSnapshots: () => deferred() })
      await waitFor(() => {
        expect(noteStatusLine()).not.toBeNull()
      })
      return { calls, resolve, reject }
    }
    if (command === 'guidance_preview') {
      const calls = mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, answer)
      await waitFor(() => {
        expect(noteStatusLine()).not.toBeNull()
      })
      fireEvent.click(within(noteBlock()).getByRole('button', { name: 'Preview' }))
      await waitFor(() => {
        expect(countCalls(calls, 'guidance_preview')).toBe(1)
      })
      return { calls, resolve, reject }
    }
    if (command === 'guidance_apply') {
      const calls = mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd) =>
        cmd === 'guidance_preview' ? PREVIEW_REPLACE : answer(cmd),
      )
      await openNotePreview()
      typeGate(FILE_SHORT)
      fireEvent.click(finalButton('Write'))
      await waitFor(() => {
        expect(countCalls(calls, 'guidance_apply')).toBe(1)
      })
      return { calls, resolve, reject }
    }
    if (command === 'guidance_remove') {
      const calls = mountGuidance({ note: noteStatus() }, answer)
      await waitFor(() => {
        expect(noteStatusLine()).not.toBeNull()
      })
      fireEvent.click(within(noteBlock()).getByRole('button', { name: 'Remove' }))
      await screen.findByLabelText('Guidance write')
      typeGate(FILE_SHORT)
      fireEvent.click(finalButton('Remove block'))
      await waitFor(() => {
        expect(countCalls(calls, 'guidance_remove')).toBe(1)
      })
      return { calls, resolve, reject }
    }
    const calls = mountGuidance(
      { note: noteStatus({ snapshots: 3, pinned: 1 }), noteSnapshots: NOTE_SNAPSHOTS },
      answer,
    )
    await waitFor(() => {
      expect(screen.queryByRole('table', { name: 'Guidance note snapshots' })).not.toBeNull()
    })
    if (command === 'guidance_restore') {
      fireEvent.click(within(snapshotRow('89abcdef01234567')).getByRole('button', { name: 'Restore' }))
      await screen.findByLabelText('Guidance write')
      typeGate(FILE_SHORT)
      fireEvent.click(finalButton('Restore snapshot'))
      await waitFor(() => {
        expect(countCalls(calls, 'guidance_restore')).toBe(1)
      })
      return { calls, resolve, reject }
    }
    fireEvent.click(within(snapshotRow('89abcdef01234567')).getByRole('button', { name: 'Pin' }))
    await waitFor(() => {
      expect(countCalls(calls, 'guidance_pin')).toBe(1)
    })
    return { calls, resolve, reject }
  }

  /** What each guidance command answers when its continuation is settled after the unmount. */
  const GUIDANCE_UNMOUNT_ANSWERS: Record<string, unknown> = {
    guidance_status: noteStatus(),
    guidance_snapshots: NOTE_SNAPSHOTS,
    guidance_preview: PREVIEW_REPLACE,
    guidance_apply: APPLIED_REPLACE,
    guidance_remove: APPLIED_REMOVE,
    guidance_restore: { ...APPLIED_REMOVE, action: 'restore' },
    guidance_pin: { ...SNAPSHOT_NEWEST, pinned: true },
  }

  it.each([
    'guidance_status',
    'guidance_snapshots',
    'guidance_preview',
    'guidance_apply',
    'guidance_remove',
    'guidance_restore',
    'guidance_pin',
  ])(
    "%s's continuation no-ops after unmount, whether it resolves or rejects: nothing thrown, no console.error, and no IPC call after the unmount (the success paths of the writing commands and of pin would otherwise refetch)",
    async (command) => {
      for (const outcome of ['resolve', 'reject'] as const) {
        const { calls, resolve, reject } = await driveGuidanceInFlight(command)
        const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
        const before = calls.length

        cleanup()
        if (outcome === 'resolve') resolve(GUIDANCE_UNMOUNT_ANSWERS[command])
        else reject({ code: 'snapshot-unavailable', message: 'a snapshot manifest is corrupt' })
        await new Promise((settled) => {
          setTimeout(settled, 0)
        })

        expect(consoleErrorSpy).not.toHaveBeenCalled()
        expect(calls.length).toBe(before)
        consoleErrorSpy.mockRestore()
        clearMocks()
      }
    },
  )

  it("a workspace pick clears the completed write's result line: the receipt belongs to the project that was active when it was made", async () => {
    mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd) => {
      if (cmd === 'guidance_preview') return PREVIEW_REPLACE
      if (cmd === 'guidance_apply') return APPLIED_REPLACE
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      return undefined
    })
    await openNotePreview()
    typeGate(FILE_SHORT)
    fireEvent.click(finalButton('Write'))
    await waitFor(() => {
      expect(resultLine()).toBe(
        'Guidance note AGENTS.md: written replace, snapshot 0123456789abcdef, result 7d7d7d7d',
      )
    })

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))

    await waitFor(() => {
      expect(resultLine()).toBeNull()
    })
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('a workspace pick resets the section: the open block goes, both kinds\' status and snapshots are fetched again, and a pre-pick status response landing after the pick is dropped in favour of the post-pick one', async () => {
    let resolveFirst: (status: GuidanceStatus) => void = () => {}
    let fetches = 0
    const calls = mountGuidance(
      {
        note: () => {
          fetches += 1
          if (fetches === 1) {
            return new Promise<GuidanceStatus>((resolve) => {
              resolveFirst = resolve
            })
          }
          return noteStatus({ managed: 'outdated' })
        },
        ignore: IGNORE_STATUS_CURRENT,
      },
      (cmd) => {
        if (cmd === 'guidance_preview') return IGNORE_PREVIEW
        if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
        return undefined
      },
    )
    await waitFor(() => {
      expect(ignoreStatusLine()).not.toBeNull()
    })
    fireEvent.click(within(ignoreBlock()).getByRole('button', { name: 'Preview' }))
    await screen.findByLabelText('Guidance write')
    const statusesBefore = countCalls(calls, 'guidance_status')
    const snapshotsBefore = countCalls(calls, 'guidance_snapshots')

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))

    await waitFor(() => {
      expect(noteStatusLine()).toContain('block outdated')
    })
    expect(screen.queryByLabelText('Guidance write')).toBeNull()
    expect(countCalls(calls, 'guidance_status')).toBe(statusesBefore + 2)
    expect(countCalls(calls, 'guidance_snapshots')).toBe(snapshotsBefore + 2)
    resolveFirst(NOTE_ABSENT)
    await flush()
    expect(noteStatusLine()).toContain('block outdated')
    expect(screen.queryByRole('alert')).toBeNull()
  })
})

describe('AgentPanel guidance content security (slice 5c, RCS-001, TM-001-R1)', () => {
  const esc = String.fromCharCode(0x1b)
  /** U+202E RIGHT-TO-LEFT OVERRIDE, built from its code point so no bidi control sits in this source file. */
  const rlo = String.fromCodePoint(0x202e)

  it('renders a managed file name carrying a literal <b>, a C0 byte and a bidi override in the status line, the block and the label as text: no <b>, no anchor, controls stripped; the proposed block carrying a script tag, a Markdown link, an HTML anchor and an HTML comment renders as text with no script, anchor, href or comment node anywhere in the region', async () => {
    const hostile = `<b>AGENTS</b>${esc}x${rlo}.md`
    const hostileProposed = [
      '<!-- omnifrons:begin guidance hap-001-guidance-v1 sha256:00 -->',
      '<script>alert(1)</script>',
      '[click](http://example.invalid) <a href="http://example.invalid">x</a>',
      `line${esc}[31mwith${rlo}controls`,
      '<!-- omnifrons:end guidance -->',
    ].join('\n')
    mountGuidance({ note: noteStatus({ file: hostile }) }, (cmd) =>
      cmd === 'guidance_preview'
        ? { ...PREVIEW_REPLACE, file: hostile, proposed: hostileProposed }
        : undefined,
    )
    await openNotePreview()

    expect(noteStatusLine()).toBe(
      '<b>AGENTS</b>x.md: block current; file sha256 short 3c1e9a07; snapshots 1, pinned 0',
    )
    expect(writeBlockLines()[0]).toBe('file: <b>AGENTS</b>x.md')
    expect(proposedLines()).toEqual([
      '<!-- omnifrons:begin guidance hap-001-guidance-v1 sha256:00 -->',
      '<script>alert(1)</script>',
      '[click](http://example.invalid) <a href="http://example.invalid">x</a>',
      'line[31mwithcontrols',
      '<!-- omnifrons:end guidance -->',
    ])
    const region = guidanceRegion()
    expect(region.querySelector('b, a, script, [href]')).toBeNull()
    const walker = document.createTreeWalker(region, NodeFilter.SHOW_COMMENT)
    expect(walker.nextNode()).toBeNull()
    expect(region.textContent).not.toContain(esc)
    expect(region.textContent).not.toContain(rlo)
    expect(gateLabelText()).toBe("Type the file's short digest (3c1e9a07) to write")
  })
})

describe('AgentPanel guidance stale context (slice 5c review, R1-001)', () => {
  it('drops a guidance_preview that resolves after a workspace pick: no block re-opens bound to the previous project\'s file, digest and gate', async () => {
    let resolvePreview: (preview: GuidancePreview) => void = () => {}
    mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd) => {
      if (cmd === 'guidance_preview') {
        return new Promise<GuidancePreview>((resolve) => {
          resolvePreview = resolve
        })
      }
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      return undefined
    })
    await waitFor(() => {
      expect(noteStatusLine()).not.toBeNull()
    })

    fireEvent.click(within(noteBlock()).getByRole('button', { name: 'Preview' }))
    await flush()
    expect(screen.queryByLabelText('Guidance write')).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()
    resolvePreview(PREVIEW_REPLACE)
    await flush()

    expect(screen.queryByLabelText('Guidance write')).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('drops a guidance_preview that resolves after a different guidance file is committed, honouring the rule that a change of file closes a block bound to the previous one', async () => {
    let resolvePreview: (preview: GuidancePreview) => void = () => {}
    mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd, args) => {
      if (cmd === 'guidance_preview') {
        return new Promise<GuidancePreview>((resolve) => {
          resolvePreview = resolve
        })
      }
      if (cmd === 'guidance_status' && args.file === 'CLAUDE.md') {
        return noteStatus({ file: 'CLAUDE.md', managed: 'outdated' })
      }
      return undefined
    })
    await waitFor(() => {
      expect(noteStatusLine()).not.toBeNull()
    })

    fireEvent.click(within(noteBlock()).getByRole('button', { name: 'Preview' }))
    await flush()

    commitFile('CLAUDE.md')
    await waitFor(() => {
      expect(noteStatusLine()).toContain('CLAUDE.md')
    })
    resolvePreview(PREVIEW_REPLACE)
    await flush()

    expect(screen.queryByLabelText('Guidance write')).toBeNull()
  })

  it('drops a guidance_preview that rejects after a workspace pick: the previous project\'s refusal raises no banner over the new one', async () => {
    let rejectPreview: (reason: unknown) => void = () => {}
    mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd) => {
      if (cmd === 'guidance_preview') {
        return new Promise<GuidancePreview>((_resolve, reject) => {
          rejectPreview = reject
        })
      }
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      return undefined
    })
    await waitFor(() => {
      expect(noteStatusLine()).not.toBeNull()
    })

    fireEvent.click(within(noteBlock()).getByRole('button', { name: 'Preview' }))
    await flush()
    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()
    rejectPreview({ code: 'guidance-block-malformed', message: 'the managed block is malformed' })
    await flush()

    expect(screen.queryByRole('alert')).toBeNull()
    expect(screen.queryByLabelText('Guidance write')).toBeNull()
    expect(
      (within(noteBlock()).getByRole('button', { name: 'Preview' }) as HTMLButtonElement).disabled,
    ).toBe(false)
  })

  it('drops a guidance_apply that resolves after a workspace pick: the previous project\'s receipt never appears under the new one, and no fetch is made for the project the section has left', async () => {
    let resolveApply: (applied: GuidanceApplied) => void = () => {}
    const calls = mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd) => {
      if (cmd === 'guidance_preview') return PREVIEW_REPLACE
      if (cmd === 'guidance_apply') {
        return new Promise<GuidanceApplied>((resolve) => {
          resolveApply = resolve
        })
      }
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      return undefined
    })
    await openNotePreview()
    typeGate(FILE_SHORT)
    fireEvent.click(finalButton('Write'))
    await waitFor(() => {
      expect(countCalls(calls, 'guidance_apply')).toBe(1)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await waitFor(() => {
      expect(screen.queryByLabelText('Guidance write')).toBeNull()
    })
    const statusesAfterPick = countCalls(calls, 'guidance_status')
    const snapshotsAfterPick = countCalls(calls, 'guidance_snapshots')
    resolveApply(APPLIED_REPLACE)
    await flush()

    expect(resultLine()).toBeNull()
    expect(countCalls(calls, 'guidance_status')).toBe(statusesAfterPick)
    expect(countCalls(calls, 'guidance_snapshots')).toBe(snapshotsAfterPick)
  })
})

describe('AgentPanel guidance committed file name (slice 5c review, R1-004 / R3-005)', () => {
  it('never lets a guidance file name the shell refused become the name a later automatic fetch reuses: after the refusal a Pin still asks about the committed file, and the status line, Preview, Remove and Restore all stand', async () => {
    const calls = mountGuidance(
      { note: noteStatus({ snapshots: 3, pinned: 1 }), noteSnapshots: NOTE_SNAPSHOTS },
      (cmd, args) => {
        if (cmd === 'guidance_status' && args.file === '') {
          return Promise.reject({
            code: 'guidance-file-invalid',
            message: 'the guidance file must end in .md',
          })
        }
        if (cmd === 'guidance_pin') return { ...SNAPSHOT_NEWEST, pinned: true }
        return undefined
      },
    )
    await waitFor(() => {
      expect(noteStatusLine()).not.toBeNull()
    })

    commitFile('')
    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toBe('guidance-file-invalid: the guidance file must end in .md')
    expect(noteStatusLine()).toContain('AGENTS.md: block current')

    fireEvent.click(within(snapshotRow('89abcdef01234567')).getByRole('button', { name: 'Pin' }))
    await waitFor(() => {
      expect(countCalls(calls, 'guidance_pin')).toBe(1)
    })
    await flush()

    expect(calls.filter((call) => call.cmd === 'guidance_status').at(-1)?.args).toEqual({
      kind: 'guidance',
      file: 'AGENTS.md',
    })
    expect(noteStatusLine()).toContain('AGENTS.md: block current')
    expect(
      (within(noteBlock()).getByRole('button', { name: 'Preview' }) as HTMLButtonElement).disabled,
    ).toBe(false)
    expect(
      (within(noteBlock()).getByRole('button', { name: 'Remove' }) as HTMLButtonElement).disabled,
    ).toBe(false)
    expect(
      within(snapshotRow('89abcdef01234567')).queryByRole('button', { name: 'Restore' }),
    ).not.toBeNull()
  })

  it('follows the shell\'s own answer for the committed name: once a name is accepted the automatic fetches use it, and the refused draft left in the field never reaches the wire', async () => {
    const calls = mountGuidance(
      { note: noteStatus({ snapshots: 3, pinned: 1 }), noteSnapshots: NOTE_SNAPSHOTS },
      (cmd, args) => {
        if (cmd === 'guidance_status' && args.file === 'notes.txt') {
          return Promise.reject({
            code: 'guidance-file-invalid',
            message: 'the guidance file must end in .md',
          })
        }
        if (cmd === 'guidance_status' && args.file === 'CLAUDE.md') {
          return noteStatus({ file: 'CLAUDE.md', snapshots: 3, pinned: 1 })
        }
        if (cmd === 'guidance_pin') return { ...SNAPSHOT_NEWEST, pinned: true }
        return undefined
      },
    )
    await waitFor(() => {
      expect(noteStatusLine()).not.toBeNull()
    })

    commitFile('CLAUDE.md')
    await waitFor(() => {
      expect(noteStatusLine()).toContain('CLAUDE.md')
    })
    commitFile('notes.txt')
    await screen.findByRole('alert')

    fireEvent.click(within(snapshotRow('89abcdef01234567')).getByRole('button', { name: 'Pin' }))
    await waitFor(() => {
      expect(countCalls(calls, 'guidance_pin')).toBe(1)
    })
    await flush()

    expect(calls.filter((call) => call.cmd === 'guidance_status').at(-1)?.args).toEqual({
      kind: 'guidance',
      file: 'CLAUDE.md',
    })
    expect(noteStatusLine()).toContain('CLAUDE.md')
    expect(fileInput().value).toBe('notes.txt')
  })
})

describe('AgentPanel guidance dead-end blocks (slice 5c review, R3-008)', () => {
  it('offers no Remove for a current block whose status carries no short digest: the gate could never be typed and the block would have no way out', async () => {
    mountGuidance({ note: noteStatus({ fileSha256: null, fileSha256Short: null }) })
    await waitFor(() => {
      expect(noteStatusLine()).not.toBeNull()
    })

    expect(
      (within(noteBlock()).getByRole('button', { name: 'Remove' }) as HTMLButtonElement).disabled,
    ).toBe(true)
    expect(screen.queryByLabelText('Guidance write')).toBeNull()
  })
})

describe('AgentPanel guidance write receipt (slice 5c review, R1-003 / R3-007)', () => {
  it('names the kind and the file in the receipt, and clears it when a guidance file name is committed, so a receipt can never sit under another file\'s status line', async () => {
    mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd, args) => {
      if (cmd === 'guidance_preview') return PREVIEW_REPLACE
      if (cmd === 'guidance_apply') return APPLIED_REPLACE
      if (cmd === 'guidance_status' && args.file === 'CLAUDE.md') {
        return noteStatus({ file: 'CLAUDE.md' })
      }
      return undefined
    })
    await openNotePreview()
    typeGate(FILE_SHORT)
    fireEvent.click(finalButton('Write'))

    await waitFor(() => {
      expect(resultLine()).toBe(
        'Guidance note AGENTS.md: written replace, snapshot 0123456789abcdef, result 7d7d7d7d',
      )
    })

    commitFile('CLAUDE.md')
    await waitFor(() => {
      expect(noteStatusLine()).toContain('CLAUDE.md')
    })
    expect(resultLine()).toBeNull()
  })
})

describe('AgentPanel guidance write disclosures (slice 5c review, R1-002 / R1-005)', () => {
  it('states on the removal surface what a removal takes out: the managed block, and the file itself only when nothing else remains in it and Omnifrons created it', async () => {
    mountGuidance({ note: noteStatus() })
    await waitFor(() => {
      expect(noteStatusLine()).not.toBeNull()
    })

    fireEvent.click(within(noteBlock()).getByRole('button', { name: 'Remove' }))
    await screen.findByLabelText('Guidance write')

    expect(writeBlockLines()).toEqual([
      'file: AGENTS.md',
      'action: remove',
      REMOVE_SCOPE_LINE,
      'file sha256 short: 3c1e9a07',
      SNAPSHOT_SENTENCE,
      ACT_AS_LINE,
    ])
  })

  it('states on the restore surface that the snapshot\'s bytes are not shown, and, before the gate, that a snapshot recording no file REMOVES the file', async () => {
    mountGuidance({ note: noteStatus({ snapshots: 3, pinned: 1 }), noteSnapshots: NOTE_SNAPSHOTS })
    await waitFor(() => {
      expect(screen.queryByRole('table', { name: 'Guidance note snapshots' })).not.toBeNull()
    })

    fireEvent.click(within(snapshotRow('89abcdef01234567')).getByRole('button', { name: 'Restore' }))
    await screen.findByLabelText('Guidance write')
    expect(writeBlockLines()).toEqual([
      'file: AGENTS.md',
      'action: restore',
      `snapshot: 89abcdef01234567, taken at ${new Date(1725782402000).toISOString()}, sha256 short 3c1e9a07, size 1512, existed yes`,
      RESTORE_BYTES_LINE,
      'file sha256 short: 3c1e9a07',
      SNAPSHOT_SENTENCE,
      ACT_AS_LINE,
    ])

    fireEvent.click(within(snapshotRow('0123456789abcdef')).getByRole('button', { name: 'Restore' }))
    await flush()
    expect(writeBlockLines()).toEqual([
      'file: AGENTS.md',
      'action: restore',
      `snapshot: 0123456789abcdef, taken at ${new Date(1725782401000).toISOString()}, sha256 short e3b0c442, size 0, existed no`,
      RESTORE_BYTES_LINE,
      RESTORE_REMOVES_LINE,
      'file sha256 short: 3c1e9a07',
      SNAPSHOT_SENTENCE,
      ACT_AS_LINE,
    ])
    const removes = Array.from(writeBlock().querySelectorAll('p')).find(
      (line) => line.textContent === RESTORE_REMOVES_LINE,
    )!
    const label = writeBlock().querySelector('label')!
    expect(removes.compareDocumentPosition(label) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
  })
})

describe('AgentPanel guidance snapshot kind (slice 5c review, R1-006)', () => {
  it('offers neither Pin nor Restore on a snapshot whose kind is not the block\'s: the block\'s facts bind the write, so a foreign kind is offered no action', async () => {
    const foreign: Snapshot = { ...SNAPSHOT_NEWEST, id: 'ffffffffffffffff', kind: 'ignore' }
    mountGuidance({
      note: noteStatus({ snapshots: 2, pinned: 1 }),
      noteSnapshots: [foreign, SNAPSHOT_OLDEST],
    })
    await waitFor(() => {
      expect(screen.queryByRole('table', { name: 'Guidance note snapshots' })).not.toBeNull()
    })

    expect(snapshotRows().map((row) => row.at(-1))).toEqual(['', 'Unpin Restore'])
  })
})

describe('AgentPanel whole-outbox listing shape (slice 5c review, R1-007)', () => {
  it('renders a candidates_list payload that is not the list the contract promises as no rows, rather than throwing mid-render and taking the panel down', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    mountWithWorkspace((cmd) => (cmd === 'candidates_list' ? null : undefined))
    await waitFor(() => {
      expect(listOutboxButton().disabled).toBe(false)
    })

    fireEvent.click(listOutboxButton())
    await screen.findByRole('region', { name: 'Candidates' })

    expect(candidateRows()).toEqual([])
    expect(screen.getByLabelText('Agent transcript')).toBeTruthy()
    expect(guidanceRegion()).toBeTruthy()
    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })
})

describe('AgentPanel guidance pin in flight (slice 5c review, R3-013)', () => {
  it('fires one guidance_pin per double-click: the second click lands on a pin already in flight and is refused', async () => {
    let resolvePin: (snapshot: Snapshot) => void = () => {}
    const calls = mountGuidance(
      { note: noteStatus({ snapshots: 3, pinned: 1 }), noteSnapshots: NOTE_SNAPSHOTS },
      (cmd) => {
        if (cmd === 'guidance_pin') {
          return new Promise<Snapshot>((resolve) => {
            resolvePin = resolve
          })
        }
        return undefined
      },
    )
    await waitFor(() => {
      expect(screen.queryByRole('table', { name: 'Guidance note snapshots' })).not.toBeNull()
    })

    const pin = within(snapshotRow('89abcdef01234567')).getByRole('button', { name: 'Pin' })
    fireEvent.click(pin)
    fireEvent.click(pin)
    await flush()

    expect(countCalls(calls, 'guidance_pin')).toBe(1)
    resolvePin({ ...SNAPSHOT_NEWEST, pinned: true })
    await waitFor(() => {
      expect(snapshotRows()[0]?.slice(6)).toEqual(['yes', 'Unpin Restore'])
    })
    expect(
      (within(snapshotRow('89abcdef01234567')).getByRole('button', {
        name: 'Unpin',
      }) as HTMLButtonElement).disabled,
    ).toBe(false)
  })
})

describe('AgentPanel guidance rejections beyond apply (slice 5c review, R3-003 / R3-004)', () => {
  it.each([
    {
      command: 'guidance_remove',
      button: 'Remove block' as const,
      code: 'guidance-block-modified',
      message:
        'the managed block was modified inside its sentinels; resolve it by hand or restore a snapshot',
      closes: false,
    },
    {
      command: 'guidance_remove',
      button: 'Remove block' as const,
      code: 'guidance-file-changed',
      message: 'the managed file changed since it was shown; read its status again and retry',
      closes: true,
    },
    {
      command: 'guidance_restore',
      button: 'Restore snapshot' as const,
      code: 'snapshot-unavailable',
      message: 'the snapshot store could not be written',
      closes: false,
    },
    {
      command: 'guidance_restore',
      button: 'Restore snapshot' as const,
      code: 'guidance-file-changed',
      message: 'the managed file changed since it was shown; read its status again and retry',
      closes: true,
    },
  ])(
    'renders $code from $command through the banner as "<code>: <message>" with no "untrusted"; the block stays open with the typed digest kept and the button enabled again -- except guidance-file-changed, which closes it and refetches that kind\'s status and snapshots',
    async ({ command, button, code, message, closes }) => {
      const calls = mountGuidance(
        { note: noteStatus({ snapshots: 3, pinned: 1 }), noteSnapshots: NOTE_SNAPSHOTS },
        (cmd) => (cmd === command ? Promise.reject({ code, message }) : undefined),
      )
      await waitFor(() => {
        expect(screen.queryByRole('table', { name: 'Guidance note snapshots' })).not.toBeNull()
      })

      if (command === 'guidance_remove') {
        fireEvent.click(within(noteBlock()).getByRole('button', { name: 'Remove' }))
      } else {
        fireEvent.click(
          within(snapshotRow('89abcdef01234567')).getByRole('button', { name: 'Restore' }),
        )
      }
      await screen.findByLabelText('Guidance write')
      const statusesBefore = countCalls(calls, 'guidance_status')
      const snapshotsBefore = countCalls(calls, 'guidance_snapshots')
      typeGate(FILE_SHORT)
      fireEvent.click(finalButton(button))

      const alert = await screen.findByRole('alert')
      expect(alert.textContent).toBe(`${code}: ${message}`)
      expect(alert.textContent).not.toContain('untrusted')
      if (closes) {
        expect(screen.queryByLabelText('Guidance write')).toBeNull()
        await waitFor(() => {
          expect(countCalls(calls, 'guidance_status')).toBe(statusesBefore + 1)
        })
        expect(countCalls(calls, 'guidance_snapshots')).toBe(snapshotsBefore + 1)
      } else {
        expect(screen.getByLabelText('Guidance write')).toBeTruthy()
        expect(gateInput().value).toBe(FILE_SHORT)
        await waitFor(() => {
          expect(finalButton(button).disabled).toBe(false)
        })
        expect(countCalls(calls, 'guidance_status')).toBe(statusesBefore)
        expect(countCalls(calls, 'guidance_snapshots')).toBe(snapshotsBefore)
      }
    },
  )

  it('renders a guidance_pin rejection through the banner as "<code>: <message>", leaves the row\'s flag as it was, refetches nothing, and offers Pin again', async () => {
    const calls = mountGuidance(
      { note: noteStatus({ snapshots: 3, pinned: 1 }), noteSnapshots: NOTE_SNAPSHOTS },
      (cmd) =>
        cmd === 'guidance_pin'
          ? Promise.reject({
              code: 'guidance-unmanaged',
              message: 'no snapshot with that id is recorded for this project',
            })
          : undefined,
    )
    await waitFor(() => {
      expect(screen.queryByRole('table', { name: 'Guidance note snapshots' })).not.toBeNull()
    })
    const statusesBefore = countCalls(calls, 'guidance_status')
    const snapshotsBefore = countCalls(calls, 'guidance_snapshots')

    fireEvent.click(within(snapshotRow('89abcdef01234567')).getByRole('button', { name: 'Pin' }))

    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toBe(
      'guidance-unmanaged: no snapshot with that id is recorded for this project',
    )
    expect(alert.textContent).not.toContain('untrusted')
    expect(snapshotRows()[0]?.slice(6)).toEqual(['no', 'Pin Restore'])
    expect(countCalls(calls, 'guidance_status')).toBe(statusesBefore)
    expect(countCalls(calls, 'guidance_snapshots')).toBe(snapshotsBefore)
    expect(
      (within(snapshotRow('89abcdef01234567')).getByRole('button', {
        name: 'Pin',
      }) as HTMLButtonElement).disabled,
    ).toBe(false)
  })

  it('renders a guidance_preview rejected with a ShellError as "<code>: <message>" and leaves no block open', async () => {
    mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd) =>
      cmd === 'guidance_preview'
        ? Promise.reject({
            code: 'guidance-block-malformed',
            message:
              "the managed block's sentinels are not one intact pair; resolve it by hand or restore a snapshot",
          })
        : undefined,
    )
    await waitFor(() => {
      expect(noteStatusLine()).not.toBeNull()
    })

    fireEvent.click(within(noteBlock()).getByRole('button', { name: 'Preview' }))

    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toBe(
      "guidance-block-malformed: the managed block's sentinels are not one intact pair; resolve it by hand or restore a snapshot",
    )
    expect(alert.textContent).not.toContain('untrusted')
    expect(screen.queryByLabelText('Guidance write')).toBeNull()
    await waitFor(() => {
      expect(
        (within(noteBlock()).getByRole('button', { name: 'Preview' }) as HTMLButtonElement).disabled,
      ).toBe(false)
    })
  })
})

describe('AgentPanel guidance proposed-block lines (slice 5c review, R3-006)', () => {
  it.each([
    {
      label: 'a trailing newline ends the last line rather than opening an empty one',
      proposed: 'first\nsecond\n',
      lines: ['first', 'second'],
    },
    {
      label: 'an interior empty line is kept, since it is one',
      proposed: 'first\n\nthird\n',
      lines: ['first', '', 'third'],
    },
    {
      label: 'a proposal with no trailing newline keeps its last line',
      proposed: 'first\nsecond',
      lines: ['first', 'second'],
    },
    { label: 'an empty proposal yields no lines at all', proposed: '', lines: [] },
    {
      label: "a CRLF file's carriage return is stripped by PlainTextLine, the control it is",
      proposed: 'first\r\nsecond\r\n',
      lines: ['first', 'second'],
    },
  ])('splits the proposed block into display lines: $label', async ({ proposed, lines }) => {
    mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd) =>
      cmd === 'guidance_preview' ? { ...PREVIEW_REPLACE, proposed } : undefined,
    )
    await openNotePreview()

    expect(proposedLines()).toEqual(lines)
    expect(writeBlock().textContent).not.toContain('\r')
  })
})

describe('AgentPanel guidance per-kind independence (slice 5c review, R3-009)', () => {
  const IGNORE_SNAPSHOT: Snapshot = {
    id: '1111222233334444',
    kind: 'ignore',
    file: '.gitignore',
    existed: true,
    sha256Short: IGNORE_SHORT,
    size: 90,
    takenAt: 1725782403000,
    pinned: false,
  }

  it("renders both kinds' snapshot tables at once and keeps them independent: a pin on one kind rewrites that kind's row and refetches that kind's status alone, leaving the other kind's table and status untouched", async () => {
    const calls = mountGuidance(
      {
        note: noteStatus({ snapshots: 3, pinned: 1 }),
        noteSnapshots: NOTE_SNAPSHOTS,
        ignore: IGNORE_STATUS_CURRENT,
        ignoreSnapshots: [IGNORE_SNAPSHOT],
      },
      (cmd, args) =>
        cmd === 'guidance_pin'
          ? { ...IGNORE_SNAPSHOT, pinned: args.pinned as boolean }
          : undefined,
    )
    await waitFor(() => {
      expect(screen.queryByRole('table', { name: 'Guidance note snapshots' })).not.toBeNull()
    })
    await waitFor(() => {
      expect(screen.queryByRole('table', { name: 'Ignore rule snapshots' })).not.toBeNull()
    })

    expect(snapshotRows('Guidance note snapshots')).toHaveLength(3)
    expect(snapshotRows('Ignore rule snapshots')).toHaveLength(1)
    const noteRowsBefore = snapshotRows('Guidance note snapshots')
    const noteLineBefore = noteStatusLine()
    const statuses = () => calls.filter((call) => call.cmd === 'guidance_status')
    const before = statuses().length

    fireEvent.click(
      within(screen.getByRole('table', { name: 'Ignore rule snapshots' })).getByRole('button', {
        name: 'Pin',
      }),
    )

    await waitFor(() => {
      expect(snapshotRows('Ignore rule snapshots')[0]?.[6]).toBe('yes')
    })
    expect(snapshotRows('Guidance note snapshots')).toEqual(noteRowsBefore)
    expect(noteStatusLine()).toBe(noteLineBefore)
    expect(statuses().slice(before).map((call) => call.args)).toEqual([{ kind: 'ignore' }])
  })
})

describe('AgentPanel guidance same-file Restore (slice 5c review, R3-012)', () => {
  it("gives a snapshot of another guidance file its Restore once that file is the one the status line shows, and takes it from the rows of the file the section has left", async () => {
    mountGuidance(
      { note: noteStatus({ snapshots: 3, pinned: 1 }), noteSnapshots: NOTE_SNAPSHOTS },
      (cmd, args) =>
        cmd === 'guidance_status' && args.file === 'CLAUDE.md'
          ? noteStatus({ file: 'CLAUDE.md', snapshots: 3, pinned: 1 })
          : undefined,
    )
    await waitFor(() => {
      expect(screen.queryByRole('table', { name: 'Guidance note snapshots' })).not.toBeNull()
    })
    expect(snapshotRows().map((row) => row.at(-1))).toEqual([
      'Pin Restore',
      'Unpin Restore',
      'Pin',
    ])

    commitFile('CLAUDE.md')

    await waitFor(() => {
      expect(noteStatusLine()).toContain('CLAUDE.md')
    })
    expect(snapshotRows().map((row) => row.at(-1))).toEqual(['Pin', 'Unpin', 'Pin Restore'])
  })
})

describe('AgentPanel guidance absent-file gate (slice 5c review, R3-016)', () => {
  it("enables Write for a file the preview showed as absent only on an exact match of the proposed block's short digest: never the gate verb, uppercase hex, a 7- or 9-character prefix, a leading or trailing space, the empty string, or the digest of some other file", async () => {
    mountGuidance({ note: NOTE_ABSENT }, (cmd) =>
      cmd === 'guidance_preview' ? notePreview() : undefined,
    )
    await openNotePreview()
    expect(gateLabelText()).toBe(
      "Type the proposed block's short digest (e5a1b2c3) to create the file",
    )

    for (const wrong of [
      'create the file',
      'E5A1B2C3',
      'e5a1b2c',
      'e5a1b2c3a',
      ' e5a1b2c3',
      'e5a1b2c3 ',
      '',
      FILE_SHORT,
      IGNORE_SHORT,
    ]) {
      typeGate(wrong)
      expect(finalButton('Write').disabled).toBe(true)
    }
    typeGate('e5a1b2c3')
    expect(finalButton('Write').disabled).toBe(false)
  })
})

// -- Slice 5d: wrong roots, `misplaced`, and its three remedies --

/** HAP-001-R34's disclosure, carried in every mode including `sandbox-enforced`. */
const IN_PROJECT_DISCLOSURE =
  'a write inside the project but outside the outbox is detected after the run, never prevented'

/** HAP-001-R33's additional disclosure, carried under `advisory` scope only. */
const OUTSIDE_PROJECT_DISCLOSURE =
  'a write outside the project is possible and is detected after the run, not prevented'

/** `wrongroot_status` for a project no scan has run over yet, under the advisory scope every built-in adapter declares. */
function wrongRootStatusAdvisory(overrides: Partial<WrongRootStatus> = {}): WrongRootStatus {
  return {
    outputDiscipline: 'advisory',
    scopeMode: 'advisory',
    disclosures: [IN_PROJECT_DISCLOSURE, OUTSIDE_PROJECT_DISCLOSURE],
    scanned: false,
    findings: 0,
    ...overrides,
  }
}

/** The report a hypothetical `sandbox-enforced` catalog produces: HAP-001-R34's disclosure alone, never zero. */
const WRONG_ROOT_STATUS_ENFORCED: WrongRootStatus = {
  outputDiscipline: 'enforced',
  scopeMode: 'sandbox-enforced',
  disclosures: [IN_PROJECT_DISCLOSURE],
  scanned: true,
  findings: 2,
}

function wrongRootsRegion(): HTMLElement {
  return screen.getByRole('region', { name: 'Wrong roots' })
}

function outputDisciplineLine(): string | null {
  return screen.queryByRole('status', { name: 'Output discipline' })?.textContent ?? null
}

function disclosureLines(): (string | null)[] {
  const list = screen.queryByRole('list', { name: 'Output discipline disclosures' })
  if (!list) return []
  return Array.from(list.querySelectorAll('li')).map((line) => line.textContent)
}

/**
 * Mounts over a workspace whose wrong-root answers are `mock`'s, with a
 * fresh project's for anything unspecified, and `onCommand` answering the
 * rest -- a scan, a remedy, a spawn -- first.
 */
function mountWrongRoots(
  mock: { status?: WrongRootStatus | (() => unknown); rows?: MisplacedRow[] | (() => unknown) } = {},
  onCommand?: (cmd: string, args: Record<string, unknown>) => unknown,
): Call[] {
  return mountWithWorkspace((cmd, args) => {
    const own = onCommand?.(cmd, args)
    if (own !== undefined) return own
    if (cmd === 'wrongroot_status') {
      return mock.status === undefined ? undefined : answerMock(mock.status)
    }
    if (cmd === 'misplaced_list') {
      return mock.rows === undefined ? undefined : answerMock(mock.rows)
    }
    return undefined
  })
}

describe('AgentPanel wrong roots section (slice 5d, HAP-001-R32, R33, R34)', () => {
  it('renders a Wrong roots region beside the transcript, the Candidates region and the Guidance region -- never inside any of them (RCS-001-R6) -- opening with the advisory output-discipline line and every disclosure, one line each', async () => {
    mountWrongRoots()

    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })
    expect(outputDisciplineLine()).toBe(
      'output discipline: advisory (scope advisory) — a write outside the project root is not prevented; not scanned yet',
    )
    expect(disclosureLines()).toEqual([IN_PROJECT_DISCLOSURE, OUTSIDE_PROJECT_DISCLOSURE])

    const region = wrongRootsRegion()
    expect(screen.getByLabelText('Agent transcript').contains(region)).toBe(false)
    expect(screen.getByRole('region', { name: 'Guidance' }).contains(region)).toBe(false)
    expect(region.contains(screen.getByRole('region', { name: 'Guidance' }))).toBe(false)
  })

  it("renders the enforced report as a declaration the product does not verify -- never as a prevention it has confirmed, which would contradict this panel's own advisory badge -- with HAP-001-R34's disclosure alone beside the scan counts", async () => {
    mountWrongRoots({ status: WRONG_ROOT_STATUS_ENFORCED })

    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })
    expect(outputDisciplineLine()).toBe(
      'output discipline: enforced (scope sandbox-enforced) — the adapter declares that a write outside the project root is prevented; the product does not verify that claim; scanned, findings 2',
    )
    // The claim the old copy made, and the reason it could not stand: the
    // discipline is derived from what adapters *declare*, nothing here
    // checks it, and the panel's own badge says the opposite two regions
    // above. Both halves are asserted -- that the surface no longer claims
    // prevention, and that the badge it would have contradicted is present.
    expect(outputDisciplineLine()).not.toContain('is prevented by the sandbox')
    expect(screen.getByText('advisory scope — not a sandbox')).toBeTruthy()
    expect(disclosureLines()).toEqual([IN_PROJECT_DISCLOSURE])
  })

  it('renders every disclosure the report carries as text, however many and whatever they say: none is collapsed, truncated or hidden behind a toggle, and markup in one stays literal', async () => {
    const extra = 'a third disclosure a later contract adds <b>bold</b>'
    mountWrongRoots({
      status: wrongRootStatusAdvisory({
        disclosures: [IN_PROJECT_DISCLOSURE, OUTSIDE_PROJECT_DISCLOSURE, extra],
      }),
    })

    await waitFor(() => {
      expect(disclosureLines()).toHaveLength(3)
    })
    expect(disclosureLines()).toEqual([IN_PROJECT_DISCLOSURE, OUTSIDE_PROJECT_DISCLOSURE, extra])
    const region = wrongRootsRegion()
    expect(region.querySelector('b')).toBeNull()
    expect(region.querySelector('details')).toBeNull()
  })
})

function outputDisciplineUnavailableLine(): string | null {
  return (
    screen.queryByRole('status', { name: 'Output discipline unavailable' })?.textContent ?? null
  )
}

describe('AgentPanel disclosures do not depend on a fetch (slice 5d review, R1-010 / R3-026)', () => {
  it('states HAP-001-R33 and R34 even when wrongroot_status rejects: the report is the thing that failed, and a disclosure a failed fetch can remove is not a disclosure', async () => {
    // Measured before the fix, with the status rejecting: no discipline
    // line, no disclosures, and no banner -- an automatic refresh is not a
    // user act, so the rejection is silent by design -- while Scan stayed
    // enabled and Quarantine stayed offered. The product went on offering
    // the acts and stopped saying what it does not prevent.
    mountWrongRoots({ status: () => Promise.reject({ code: 'unexpected', message: 'gone' }) })

    await waitFor(() => {
      expect(outputDisciplineUnavailableLine()).not.toBeNull()
    })
    expect(disclosureLines()).toEqual([IN_PROJECT_DISCLOSURE, OUTSIDE_PROJECT_DISCLOSURE])
    // The absence of the report is itself stated, rather than left as a
    // blank space that reads like a clean report.
    expect(outputDisciplineUnavailableLine()).toBe(
      'output discipline: not reported — the report could not be read; the disclosures below hold in every mode',
    )
    expect(outputDisciplineLine()).toBeNull()
    // And the surface is still offering the acts, which is exactly why the
    // disclosures have to be there.
    expect(scanButton().disabled).toBe(false)
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('falls back to the advisory pair -- never to silence, and never to the enforced line alone -- for a report that arrives carrying no disclosures at all', async () => {
    mountWrongRoots({ status: wrongRootStatusAdvisory({ disclosures: [] }) })

    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })
    // With no report to go on, the product cannot claim an enforcement
    // nobody told it about, so it states the weaker, safer pair.
    expect(disclosureLines()).toEqual([IN_PROJECT_DISCLOSURE, OUTSIDE_PROJECT_DISCLOSURE])
  })

  it('offers no quarantine without the disclosures standing beside it: with the status rejecting, a finding is still listed and remediable, and both disclosures are on the page', async () => {
    mountWrongRoots({
      status: () => Promise.reject({ code: 'unexpected', message: 'gone' }),
      rows: [MISPLACED_REPORT],
    })
    await screen.findByRole('table', { name: 'Misplaced files' })

    expect(remedyButtons('docs/report.pdf')).toEqual(['Quarantine', 'Publish to outbox', 'Ignore'])
    expect(disclosureLines()).toEqual([IN_PROJECT_DISCLOSURE, OUTSIDE_PROJECT_DISCLOSURE])
  })

  it('strips control and bidi-override characters from a disclosure the report carries, which React\'s own escaping would not have done', async () => {
    // The earlier content-security assertion here could not tell
    // `PlainTextLine` from React's default escaping, because markup is all
    // it tested and React escapes markup on its own. An ESC byte and a
    // U+202E override are the fixture that separates them -- the same one
    // the row-name test uses.
    const esc = String.fromCharCode(0x1b)
    const rlo = String.fromCodePoint(0x202e)
    const hostile = `a later contract's <b>disclosure</b>${esc}[31m${rlo}denrevog`
    mountWrongRoots({ status: wrongRootStatusAdvisory({ disclosures: [hostile] }) })

    await waitFor(() => {
      expect(disclosureLines()).toHaveLength(1)
    })
    const list = screen.getByRole('list', { name: 'Output discipline disclosures' })
    expect(list.textContent).toContain("a later contract's <b>disclosure</b>")
    expect(list.querySelector('b')).toBeNull()
    expect(list.textContent).not.toContain(esc)
    expect(list.textContent).not.toContain(rlo)
  })
})

/** One `misplaced_list` row: a project-relative name, the facts from its own handle, the three remedies. */
function misplacedRow(overrides: Partial<MisplacedRow> = {}): MisplacedRow {
  return {
    name: 'docs/report.pdf',
    size: 4096,
    sha256: 'ab'.repeat(32),
    sha256Short: 'abababab',
    detectedType: 'pdf',
    class: 'generated-heavy',
    reason: 'in-project-outside-outbox',
    remedies: ['quarantine', 'publish', 'ignore'],
    ...overrides,
  }
}

const MISPLACED_REPORT = misplacedRow()
const MISPLACED_BUNDLE = misplacedRow({
  name: 'build/bundle.zip',
  size: 90210,
  sha256: 'cd'.repeat(32),
  sha256Short: 'cdcdcdcd',
  detectedType: 'zip',
})

/** `wrongroot_scan`'s answer for a walk that saw twelve files and left two findings standing. */
const SCAN_SUMMARY: ScanSummary = {
  scanned: 12,
  findings: 2,
  ignored: 1,
  excluded: 3,
  unreadable: 0,
  truncated: false,
}

function scanButton(): HTMLButtonElement {
  return screen.getByRole('button', { name: 'Scan' }) as HTMLButtonElement
}

function scanLine(): string | null {
  return screen.queryByRole('status', { name: 'Wrong roots scan' })?.textContent ?? null
}

describe('AgentPanel wrong roots scan (slice 5d)', () => {
  it('clicking Scan calls wrongroot_scan with exactly {} and renders every count of the answer in a fixed order, zeros included, then refetches the status and the findings', async () => {
    const calls = mountWrongRoots({ rows: [] }, (cmd) =>
      cmd === 'wrongroot_scan' ? SCAN_SUMMARY : undefined,
    )
    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })
    expect(scanLine()).toBeNull()
    const before = calls.length

    fireEvent.click(scanButton())

    await waitFor(() => {
      expect(scanLine()).not.toBeNull()
    })
    expect(scanLine()).toBe('scan: 12 scanned, 2 findings, 1 ignored, 3 excluded, 0 unreadable')
    const after = calls.slice(before).map((call) => call.cmd)
    expect(after[0]).toBe('wrongroot_scan')
    expect(calls[before]?.args).toEqual({})
    expect(after).toContain('misplaced_list')
    expect(after).toContain('wrongroot_status')
  })

  it('says in fixed copy that a truncated scan stopped early and its list is incomplete, never letting a partial walk read as a complete one', async () => {
    mountWrongRoots({ rows: [] }, (cmd) =>
      cmd === 'wrongroot_scan' ? { ...SCAN_SUMMARY, scanned: 20000, truncated: true } : undefined,
    )
    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })

    fireEvent.click(scanButton())

    await waitFor(() => {
      expect(scanLine()).not.toBeNull()
    })
    expect(scanLine()).toBe(
      'scan: 20000 scanned, 2 findings, 1 ignored, 3 excluded, 0 unreadable — the scan stopped early; the list is incomplete',
    )
  })

  it('stays live while a run is active -- the scan observes, holds no handle and takes no lock, exactly as the shell\'s own run-end scan does -- and its click actually calls wrongroot_scan then', async () => {
    let channel: LiveChannel | undefined
    const calls = mountWrongRoots({ rows: [] }, (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channel = (args as { onFrame: LiveChannel }).onFrame
        return 7
      }
      if (cmd === 'wrongroot_scan') return SCAN_SUMMARY
      return undefined
    })
    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })

    await startRunOverWorkspace()

    expect(scanButton().disabled).toBe(false)
    const before = countCalls(calls, 'wrongroot_scan')
    fireEvent.click(scanButton())

    await waitFor(() => {
      expect(countCalls(calls, 'wrongroot_scan')).toBe(before + 1)
    })
    expect(scanLine()).toBe('scan: 12 scanned, 2 findings, 1 ignored, 3 excluded, 0 unreadable')

    if (!channel) throw new Error('harness_spawn was not called')
    await endRun(channel)
  })

  it('fires one wrongroot_scan per double-click: the second click lands on a scan already in flight and is refused', async () => {
    let settle: (value: unknown) => void = () => {}
    const calls = mountWrongRoots({ rows: [] }, (cmd) =>
      cmd === 'wrongroot_scan'
        ? new Promise((resolve) => {
            settle = resolve as (value: unknown) => void
          })
        : undefined,
    )
    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })

    fireEvent.click(scanButton())
    fireEvent.click(scanButton())

    await waitFor(() => {
      expect(countCalls(calls, 'wrongroot_scan')).toBe(1)
    })
    await act(async () => {
      settle(SCAN_SUMMARY)
      await Promise.resolve()
    })
    expect(countCalls(calls, 'wrongroot_scan')).toBe(1)
  })
})

function misplacedTable(): HTMLElement {
  return screen.getByRole('table', { name: 'Misplaced files' })
}

/** The Misplaced table's data rows, each as its cells' text. */
function misplacedRows(): string[][] {
  return Array.from(misplacedTable().querySelectorAll('tbody tr')).map((row) =>
    Array.from(row.querySelectorAll('td')).map((cell) => cell.textContent ?? ''),
  )
}

/** The Misplaced table's data row whose name cell reads `name`. */
function misplacedTableRow(name: string): HTMLElement {
  const row = Array.from(misplacedTable().querySelectorAll<HTMLElement>('tbody tr')).find(
    (candidate) => candidate.querySelector('td')?.textContent === name,
  )
  if (!row) throw new Error(`no misplaced row named ${name}`)
  return row
}

/** The remedy buttons offered for the row named `name`, in the order the row offers them. */
function remedyButtons(name: string): string[] {
  return Array.from(misplacedTableRow(name).querySelectorAll('button')).map(
    (button) => button.textContent ?? '',
  )
}

describe('AgentPanel misplaced table (slice 5d, HAP-001-R32)', () => {
  it('renders one row per finding in walk order -- name, class, type, size, short digest, reason as fixed copy -- with the full digest nowhere in the table and no table at all while nothing is standing', async () => {
    mountWrongRoots({ rows: [] })
    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })
    expect(screen.queryByRole('table', { name: 'Misplaced files' })).toBeNull()
    cleanup()
    clearMocks()

    mountWrongRoots({ rows: [MISPLACED_REPORT, MISPLACED_BUNDLE] })
    await screen.findByRole('table', { name: 'Misplaced files' })

    expect(misplacedRows().map((cells) => cells.slice(0, 6))).toEqual([
      [
        'docs/report.pdf',
        'generated-heavy',
        'pdf',
        '4096',
        'abababab',
        'inside the project, outside the outbox',
      ],
      [
        'build/bundle.zip',
        'generated-heavy',
        'zip',
        '90210',
        'cdcdcdcd',
        'inside the project, outside the outbox',
      ],
    ])
    expect(misplacedTable().textContent).not.toContain('ab'.repeat(32))
  })

  it("never resolves a finding's name as a path or a link: a name carrying markup, a C0 control and a bidi override renders as the text it is, with no anchor and no href anywhere in the region", async () => {
    const esc = String.fromCharCode(0x1b)
    const rlo = String.fromCodePoint(0x202e)
    const hostile = `docs/<b>x</b>${esc}[31m${rlo}fdp.report`
    mountWrongRoots({ rows: [misplacedRow({ name: hostile })] })
    await screen.findByRole('table', { name: 'Misplaced files' })

    const region = wrongRootsRegion()
    expect(region.textContent).toContain('docs/<b>x</b>')
    expect(region.querySelector('b')).toBeNull()
    expect(region.querySelector('a')).toBeNull()
    expect(region.querySelector('[href]')).toBeNull()
    expect(region.textContent).not.toContain(esc)
    expect(region.textContent).not.toContain(rlo)
  })

  it("offers exactly the remedies the row's own remedies array carries, in its order, never a set of its own: a row offering one offers one button and a row offering none offers none", async () => {
    mountWrongRoots({
      rows: [
        MISPLACED_REPORT,
        misplacedRow({ name: 'a.pdf', sha256Short: '11111111', remedies: ['ignore'] }),
        misplacedRow({ name: 'b.pdf', sha256Short: '22222222', remedies: [] }),
      ],
    })
    await screen.findByRole('table', { name: 'Misplaced files' })

    expect(remedyButtons('docs/report.pdf')).toEqual(['Quarantine', 'Publish to outbox', 'Ignore'])
    expect(remedyButtons('a.pdf')).toEqual(['Ignore'])
    expect(remedyButtons('b.pdf')).toEqual([])
  })
})

const QUARANTINE_SCOPE_LINE =
  'the file will be MOVED out of the project into the quarantine directory, outside any workspace; this product then offers no way to list, open or restore it'

const COPY_NEEDS_APPROVAL_SENTENCE =
  'the copy is not published: approve it in the outbox listing like any other entry'

const IGNORE_IS_PERMANENT_SENTENCE =
  'this decision cannot be undone or reviewed from this product: nothing here lists what has been ignored'

function quarantineBlock(): HTMLElement {
  return screen.getByLabelText('Quarantine confirmation')
}

function quarantineBlockLines(): (string | null)[] {
  return Array.from(quarantineBlock().querySelectorAll('p')).map((line) => line.textContent)
}

function quarantineGate(): HTMLInputElement {
  return screen.getByLabelText(/^Type the short digest \(.*\) to quarantine$/) as HTMLInputElement
}

function quarantineButton(): HTMLButtonElement {
  return screen.getByRole('button', { name: 'Quarantine file' }) as HTMLButtonElement
}

function remedyResultLine(): string | null {
  return screen.queryByRole('status', { name: 'Remedy result' })?.textContent ?? null
}

/** Why the findings table is empty, when it is empty for a reason other than "nothing is misplaced". */
function misplacedUnavailableLine(): string | null {
  return screen.queryByRole('status', { name: 'Misplaced files unavailable' })?.textContent ?? null
}

/**
 * Why the findings table that *is* on the screen is short of the listing --
 * a separate accessible name from the one above, because "there is no
 * table" and "this table is incomplete" are different facts and a screen
 * reader is told which one it has (R3-047).
 */
function misplacedIncompleteLine(): string | null {
  return screen.queryByRole('status', { name: 'Misplaced files incomplete' })?.textContent ?? null
}

/** Mounts over one standing finding and clicks its Quarantine, returning the recorded calls. */
async function openQuarantineBlock(
  onCommand?: (cmd: string, args: Record<string, unknown>) => unknown,
): Promise<Call[]> {
  const calls = mountWrongRoots({ rows: [MISPLACED_REPORT] }, onCommand)
  await screen.findByRole('table', { name: 'Misplaced files' })
  fireEvent.click(within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Quarantine' }))
  await screen.findByLabelText('Quarantine confirmation')
  return calls
}

describe('AgentPanel quarantine remedy (slice 5d, HAP-001-R32; TM-001-R1/R7)', () => {
  it("opens a confirmation block bound to the row -- its identity facts, the sentence saying the file will be MOVED out of the project and that the product then offers no way back to it, the act-as line, a gate naming the short digest, an empty input and a disabled button -- invoking nothing", async () => {
    const calls = await openQuarantineBlock()

    expect(calls.filter((call) => call.cmd === 'misplaced_remedy')).toHaveLength(0)
    // The claim the line used to make. `docs/spike-log.md` § Slice 5d
    // records reveal-only as honored by omission -- no flag is set, no
    // permission is changed, and nothing lists a quarantined file -- so the
    // block must not promise the file was left in a particular state.
    expect(quarantineBlock().textContent).not.toContain('reveal-only')
    expect(quarantineBlock().textContent).not.toContain('left unexecuted')
    // Nor any claim about the file's own permissions: the copy path creates
    // its destination `0o600` on unix while the rename path keeps whatever
    // mode the file had, so no single sentence about them is true of a
    // quarantine in general.
    expect(quarantineBlock().textContent).not.toContain('permits')
    expect(quarantineBlockLines()).toEqual([
      'name: docs/report.pdf',
      'class: generated-heavy',
      'type: pdf',
      'size: 4096',
      `sha256: ${'ab'.repeat(32)}`,
      'sha256 short: abababab',
      'reason: inside the project, outside the outbox',
      QUARANTINE_SCOPE_LINE,
      'act as: device-local-user',
    ])
    expect(wrongRootsRegion().contains(quarantineBlock())).toBe(true)
    expect(screen.getByLabelText('Agent transcript').contains(quarantineBlock())).toBe(false)
    expect(quarantineGate().value).toBe('')
    expect(quarantineButton().disabled).toBe(true)
  })

  it("enables the button only on an exact, case-sensitive match of the row's own short digest, and the click then calls misplaced_remedy with exactly { name, sha256, remedy } carrying the row's full digest -- never the typed value", async () => {
    const calls = await openQuarantineBlock((cmd) =>
      cmd === 'misplaced_remedy'
        ? {
            remedy: 'quarantine',
            outcome: 'quarantined',
            name: 'abababab-report.pdf',
            sha256: 'ab'.repeat(32),
            originalKept: false,
            detail: 'renamed',
          }
        : undefined,
    )

    for (const wrong of [
      'quarantine',
      'ABABABAB',
      'abababa',
      'abababab1',
      ' abababab',
      'abababab ',
      '',
      'ab'.repeat(32),
      'cdcdcdcd',
    ]) {
      fireEvent.change(quarantineGate(), { target: { value: wrong } })
      expect(quarantineButton().disabled).toBe(true)
    }
    fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })
    expect(quarantineButton().disabled).toBe(false)

    fireEvent.click(quarantineButton())

    await waitFor(() => {
      expect(countCalls(calls, 'misplaced_remedy')).toBe(1)
    })
    const request = calls.find((call) => call.cmd === 'misplaced_remedy')
    expect(request?.args).toEqual({
      name: 'docs/report.pdf',
      sha256: 'ab'.repeat(32),
      remedy: 'quarantine',
    })
    expect(Object.keys(request!.args).sort()).toEqual(['name', 'remedy', 'sha256'])
  })

  it('nothing harness- or project-originated pre-fills or enables the gate (TM-001-R1): the digest the label itself names, a finding whose own name is that digest, and a programmatic input.value with no input event all leave the input empty and the button disabled; only typing enables it', async () => {
    const calls = mountWrongRoots({
      rows: [MISPLACED_REPORT, misplacedRow({ name: 'abababab', sha256Short: '33333333' })],
    })
    await screen.findByRole('table', { name: 'Misplaced files' })
    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Quarantine' }),
    )
    await screen.findByLabelText('Quarantine confirmation')

    // The gate's own label names the digest it wants, and a row beside it
    // is named the very same string: neither reaches the input.
    expect(quarantineBlock().querySelector('label')?.textContent).toBe(
      'Type the short digest (abababab) to quarantine',
    )
    expect(quarantineGate().value).toBe('')
    expect(quarantineButton().disabled).toBe(true)

    quarantineGate().value = 'abababab'
    await flush()
    expect(quarantineGate().value).toBe('abababab')
    expect(quarantineButton().disabled).toBe(true)
    // (React's value tracker reports a change event carrying the string
    // already set on the node as no change, so the typed sequence passes
    // through another value first -- a test-harness detail.)
    fireEvent.change(quarantineGate(), { target: { value: '' } })
    expect(quarantineButton().disabled).toBe(true)
    fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })
    expect(quarantineButton().disabled).toBe(false)
    expect(countCalls(calls, 'misplaced_remedy')).toBe(0)
  })
})

describe('AgentPanel remedy outcomes (slice 5d, HAP-001-R28, R32)', () => {
  it("makes plain that a completed quarantine took the original out of the project, names what it produced and says which move ran, then refetches the findings and the status", async () => {
    const calls = await openQuarantineBlock((cmd) =>
      cmd === 'misplaced_remedy'
        ? {
            remedy: 'quarantine',
            outcome: 'quarantined',
            name: 'abababab-report.pdf',
            sha256: 'ab'.repeat(32),
            originalKept: false,
            detail: 'renamed',
          }
        : undefined,
    )
    const before = calls.length
    fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })
    fireEvent.click(quarantineButton())

    await waitFor(() => {
      expect(remedyResultLine()).not.toBeNull()
    })
    expect(remedyResultLine()).toBe(
      'quarantine: moved into quarantine, outside any workspace; name abababab-report.pdf; the original is gone from the project; moved by rename',
    )
    expect(screen.queryByLabelText('Quarantine confirmation')).toBeNull()
    const after = calls.slice(before).map((call) => call.cmd)
    expect(after).toContain('misplaced_list')
    expect(after).toContain('wrongroot_status')
  })

  it("says only that the remedy did not remove the original for each of HAP-001-R19's four residual details -- never that the file is still in the project, which three of the four contradict -- so the receipt and its own detail line cannot disagree", async () => {
    // `originalKept: true` does not mean the file is where the user left
    // it. The shell sets it for `original-already-gone` (the original is
    // gone), `original-changed-during-the-move` (something else is at that
    // name now) and `identity-check-unavailable` (nobody knows), because
    // what it records is that *this remedy* did not remove it. The receipt
    // used to read `the original is still in the project` beside each of
    // those, contradicting the detail sentence on the very same line.
    const expected: Record<string, string> = {
      'unlink-failed': 'the copy stands and the original could not be removed',
      'original-already-gone': 'the copy stands and the original was already gone',
      'original-changed-during-the-move':
        'the copy stands and the original changed during the move',
      'identity-check-unavailable':
        'the copy stands and this platform cannot prove the name still holds it',
    }
    for (const [detail, copy] of Object.entries(expected)) {
      await openQuarantineBlock((cmd) =>
        cmd === 'misplaced_remedy'
          ? {
              remedy: 'quarantine',
              outcome: 'quarantined',
              name: 'abababab-report.pdf',
              sha256: 'ab'.repeat(32),
              originalKept: true,
              detail,
            }
          : undefined,
      )
      fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })
      fireEvent.click(quarantineButton())

      await waitFor(() => {
        expect(remedyResultLine()).not.toBeNull()
      })
      expect(remedyResultLine()).toBe(
        `quarantine: moved into quarantine, outside any workspace; name abababab-report.pdf; this remedy did not remove the original; ${copy}`,
      )
      expect(remedyResultLine()).not.toContain('the original is still in the project')
      cleanup()
      clearMocks()
    }
  })

  it("says a renamed-unverified quarantine both moved the file out of the project and could not verify what arrived, so the delete remedy's failure branch cannot be read as a clean move", async () => {
    // The ninth `detail` token, produced on the live quarantine path when
    // the rename returned but the destination could not be re-opened and
    // digested (`quarantine_detail` in `src-tauri/src/ipc/wrong_root.rs`).
    // It carries `originalKept: false` -- a rename removes the original
    // name whatever the verification then found -- and the destination
    // name, so the receipt has to say the file is gone *and* that its
    // arrival is unchecked. Either half alone misleads.
    await openQuarantineBlock((cmd) =>
      cmd === 'misplaced_remedy'
        ? {
            remedy: 'quarantine',
            outcome: 'quarantined',
            name: 'abababab-report.pdf',
            sha256: 'ab'.repeat(32),
            originalKept: false,
            detail: 'renamed-unverified',
          }
        : undefined,
    )
    fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })
    fireEvent.click(quarantineButton())

    await waitFor(() => {
      expect(remedyResultLine()).not.toBeNull()
    })
    expect(remedyResultLine()).toBe(
      'quarantine: moved into quarantine, outside any workspace; name abababab-report.pdf; the original is gone from the project; moved by rename, but its arrival in quarantine could not be verified: the file is out of the project and nothing here has checked what arrived',
    )
    // It must not read as the plain `renamed` receipt, which claims a
    // verified arrival this branch is exactly the absence of.
    expect(remedyResultLine()).not.toBe(
      'quarantine: moved into quarantine, outside any workspace; name abababab-report.pdf; the original is gone from the project; moved by rename',
    )
  })

  it('Publish to outbox acts on a single click -- it keeps the original where it was found -- and its receipt says the original is still there and that the copy is not published until it is approved like any other outbox entry', async () => {
    const calls = mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) =>
      cmd === 'misplaced_remedy'
        ? {
            remedy: 'publish',
            outcome: 'copied-to-outbox',
            name: 'abababab-report.pdf',
            sha256: 'ab'.repeat(32),
            originalKept: true,
            detail: null,
          }
        : undefined,
    )
    await screen.findByRole('table', { name: 'Misplaced files' })

    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', {
        name: 'Publish to outbox',
      }),
    )

    await waitFor(() => {
      expect(remedyResultLine()).not.toBeNull()
    })
    expect(screen.queryByLabelText('Quarantine confirmation')).toBeNull()
    expect(remedyResultLine()).toBe(
      `publish: copied into the outbox as a new unattributed entry; name abababab-report.pdf; this remedy did not remove the original; ${COPY_NEEDS_APPROVAL_SENTENCE}`,
    )
    expect(calls.find((call) => call.cmd === 'misplaced_remedy')?.args).toEqual({
      name: 'docs/report.pdf',
      sha256: 'ab'.repeat(32),
      remedy: 'publish',
    })
  })

  it('Ignore acts on a single click too, and its receipt says the decision was recorded, that the file is not offered again until its content changes, that this remedy removed nothing, and that the suppression cannot be undone or reviewed from this product', async () => {
    const calls = mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) =>
      cmd === 'misplaced_remedy'
        ? {
            remedy: 'ignore',
            outcome: 'ignored',
            name: null,
            sha256: 'ab'.repeat(32),
            originalKept: true,
            detail: null,
          }
        : undefined,
    )
    await screen.findByRole('table', { name: 'Misplaced files' })

    fireEvent.click(within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Ignore' }))

    await waitFor(() => {
      expect(remedyResultLine()).not.toBeNull()
    })
    expect(remedyResultLine()).toBe(
      `ignore: the decision was recorded, and the file is not offered again until its content changes; this remedy did not remove the original; ${IGNORE_IS_PERMANENT_SENTENCE}`,
    )
    // One unconfirmed click suppresses a detection for that content
    // permanently: `docs/spike-log.md` § Slice 5d records that the ignore
    // ledger has no listing and no revocation command anywhere in the
    // product. The remedy is not destructive to the file, which is why it
    // is not gated -- it is destructive to the detection, and the receipt
    // has to say so rather than let the user discover it by looking for an
    // undo that does not exist.
    expect(remedyResultLine()).toContain('cannot be undone')
    expect(calls.find((call) => call.cmd === 'misplaced_remedy')?.args).toEqual({
      name: 'docs/report.pdf',
      sha256: 'ab'.repeat(32),
      remedy: 'ignore',
    })
  })

  it('fires one misplaced_remedy per double-click: the second click lands on a remedy already in flight and is refused, whichever remedy it names', async () => {
    let settle: (value: unknown) => void = () => {}
    const calls = mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) =>
      cmd === 'misplaced_remedy'
        ? new Promise((resolve) => {
            settle = resolve as (value: unknown) => void
          })
        : undefined,
    )
    await screen.findByRole('table', { name: 'Misplaced files' })

    const row = misplacedTableRow('docs/report.pdf')
    fireEvent.click(within(row).getByRole('button', { name: 'Ignore' }))
    fireEvent.click(within(row).getByRole('button', { name: 'Ignore' }))
    fireEvent.click(within(row).getByRole('button', { name: 'Publish to outbox' }))

    await waitFor(() => {
      expect(countCalls(calls, 'misplaced_remedy')).toBe(1)
    })
    await act(async () => {
      settle({
        remedy: 'ignore',
        outcome: 'ignored',
        name: null,
        sha256: 'ab'.repeat(32),
        originalKept: true,
        detail: null,
      })
      await Promise.resolve()
    })
    expect(countCalls(calls, 'misplaced_remedy')).toBe(1)
  })
})

/** Delivers one run-end `misplaced` event carrying `payload`, as run 7's frame `seq`. */
function deliverMisplaced(channel: LiveChannel, payload: ScanSummary = SCAN_SUMMARY, seq = 10) {
  act(() => {
    channel.onmessage({
      stream: 'event',
      body: { id: 7, seq, droppedBefore: 0, kind: 'misplaced', payload },
    })
  })
}

/** Every transcript row's text, in order. */
function transcriptRows(): string[] {
  return Array.from(screen.getByLabelText('Agent transcript').querySelectorAll('li')).map(
    (row) => row.textContent ?? '',
  )
}

describe('AgentPanel run-end misplaced frame (slice 5d)', () => {
  it('renders a misplaced event as one transcript line carrying the same fixed copy as the scan summary, in its own row, and refetches the findings and the status the run-end scan produced', async () => {
    let channel: LiveChannel | undefined
    const calls = mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channel = (args as { onFrame: LiveChannel }).onFrame
        return 7
      }
      return undefined
    })
    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })
    await startRunOverWorkspace()
    if (!channel) throw new Error('harness_spawn was not called')
    const before = calls.length

    deliverMisplaced(channel)

    expect(transcriptRows()).toEqual([
      'you: do the thing',
      'scan: 12 scanned, 2 findings, 1 ignored, 3 excluded, 0 unreadable',
    ])
    await waitFor(() => {
      expect(calls.slice(before).map((call) => call.cmd)).toContain('misplaced_list')
    })
    expect(calls.slice(before).map((call) => call.cmd)).toContain('wrongroot_status')

    await endRun(channel)
  })

  it('says a truncated run-end scan stopped early in the transcript too, with the same fixed copy the section uses, and renders every zero count as 0', async () => {
    let channel: LiveChannel | undefined
    mountWrongRoots({ rows: [] }, (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channel = (args as { onFrame: LiveChannel }).onFrame
        return 7
      }
      return undefined
    })
    await startRunOverWorkspace()
    if (!channel) throw new Error('harness_spawn was not called')

    deliverMisplaced(channel, {
      scanned: 0,
      findings: 0,
      ignored: 0,
      excluded: 0,
      unreadable: 0,
      truncated: true,
    })

    expect(transcriptRows()[1]).toBe(
      'scan: 0 scanned, 0 findings, 0 ignored, 0 excluded, 0 unreadable — the scan stopped early; the list is incomplete',
    )
    await endRun(channel)
  })

  it('renders the fixed diagnostic a scan that could not run emits as a diagnostic, never as a misplaced line claiming nothing was found', async () => {
    let channel: LiveChannel | undefined
    mountWrongRoots({ rows: [] }, (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channel = (args as { onFrame: LiveChannel }).onFrame
        return 7
      }
      return undefined
    })
    await startRunOverWorkspace()
    if (!channel) throw new Error('harness_spawn was not called')

    act(() => {
      channel!.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 10,
          droppedBefore: 0,
          kind: 'diagnostic',
          payload: {
            text: 'the project could not be scanned for output written outside the outbox',
          },
        },
      })
    })

    expect(transcriptRows()[1]).toBe(
      'diagnostic: the project could not be scanned for output written outside the outbox',
    )
    expect(transcriptRows()[1]).not.toContain('scan: 0 scanned')
    await endRun(channel)
  })

  it('shows the run\'s harness log as one plain line, the fixed relative name and never a path', async () => {
    let channel: LiveChannel | undefined
    mountWrongRoots({ rows: [] }, (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channel = (args as { onFrame: LiveChannel }).onFrame
        return 7
      }
      return undefined
    })
    await startRunOverWorkspace()
    if (!channel) throw new Error('harness_spawn was not called')

    act(() => {
      channel!.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 0,
          droppedBefore: 0,
          kind: 'harness-log',
          payload: {
            runId: 'run-1-000000000-0',
            name: 'harness-logs/run-1-000000000-0.jsonl',
          },
        },
      })
    })

    expect(transcriptRows()[1]).toBe('harness log: harness-logs/run-1-000000000-0.jsonl')
    await endRun(channel)
  })
})

describe('AgentPanel wrong roots and the workspace (slice 5d; slice 5c review, R1-001)', () => {
  it("resets the section on a workspace pick -- a real receipt of a DELETION, the scan line, an open quarantine block and its typed gate all go, since they are the previous project's -- and fetches the new project's status and findings afresh", async () => {
    // The receipt has to be produced before the pick, not merely asserted
    // absent after it. Asserting `remedyResultLine()` is null when no
    // remedy ever ran is vacuous: it was null the whole time, and deleting
    // the reset entirely left this test green -- which is how a previous
    // project's DELETION receipt could survive under the next project with
    // the suite reporting no problem at all. So: run a quarantine, watch
    // the receipt say the file is gone, and only then pick.
    const calls = mountWrongRoots({ rows: [MISPLACED_REPORT, MISPLACED_BUNDLE] }, (cmd) => {
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      if (cmd === 'wrongroot_scan') return SCAN_SUMMARY
      if (cmd === 'misplaced_remedy') {
        return {
          remedy: 'quarantine',
          outcome: 'quarantined',
          name: 'abababab-report.pdf',
          sha256: 'ab'.repeat(32),
          originalKept: false,
          detail: 'renamed',
        }
      }
      return undefined
    })
    await screen.findByRole('table', { name: 'Misplaced files' })
    fireEvent.click(scanButton())
    await waitFor(() => {
      expect(scanLine()).not.toBeNull()
    })

    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Quarantine' }),
    )
    await screen.findByLabelText('Quarantine confirmation')
    fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })
    fireEvent.click(quarantineButton())
    await waitFor(() => {
      expect(remedyResultLine()).not.toBeNull()
    })
    expect(remedyResultLine()).toContain('the original is gone from the project')

    // A second block, open over the other finding, with its gate typed:
    // the pick has to take that too, not just the receipt.
    fireEvent.click(
      within(misplacedTableRow('build/bundle.zip')).getByRole('button', { name: 'Quarantine' }),
    )
    await screen.findByLabelText('Quarantine confirmation')
    fireEvent.change(quarantineGate(), { target: { value: 'cdcdcdcd' } })
    expect(quarantineButton().disabled).toBe(false)
    const before = calls.length

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()

    expect(scanLine()).toBeNull()
    expect(screen.queryByLabelText('Quarantine confirmation')).toBeNull()
    expect(remedyResultLine()).toBeNull()
    const after = calls.slice(before).map((call) => call.cmd)
    expect(after).toContain('wrongroot_status')
    expect(after).toContain('misplaced_list')
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it("drops a wrongroot_scan that resolves after a workspace pick: the new project's section shows no scan line of the previous project's walk", async () => {
    let resolveScan: (summary: ScanSummary) => void = () => {}
    mountWrongRoots({ rows: [] }, (cmd) => {
      if (cmd === 'wrongroot_scan') {
        return new Promise<ScanSummary>((resolve) => {
          resolveScan = resolve
        })
      }
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      return undefined
    })
    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })

    fireEvent.click(scanButton())
    await flush()
    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()
    resolveScan(SCAN_SUMMARY)
    await flush()

    expect(scanLine()).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('holds the workspace pick while a remedy is in flight, so a receipt for a file that has already left the project can never be stranded between two projects', async () => {
    // The window this closes was reachable by ordinary clicking: confirm a
    // quarantine, then pick another project while it runs. The file leaves
    // the project either way -- the shell is already past the point of no
    // return -- and the generation guard then drops the receipt, correctly,
    // since posting it under the new project would read as a move inside
    // *that* project. Correct and silent: the user is never told the file
    // left. Holding the pick for the length of one remedy is the only
    // answer that is neither wrong nor silent.
    let resolveRemedy: (result: unknown) => void = () => {}
    const calls = mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) => {
      if (cmd === 'misplaced_remedy') {
        return new Promise((resolve) => {
          resolveRemedy = resolve as (result: unknown) => void
        })
      }
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      return undefined
    })
    await screen.findByRole('table', { name: 'Misplaced files' })

    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Ignore' }),
    )
    await flush()

    const pick = screen.getByRole('button', { name: 'Pick workspace' }) as HTMLButtonElement
    expect(pick.disabled).toBe(true)
    fireEvent.click(pick)
    await flush()
    expect(countCalls(calls, 'workspace_pick')).toBe(0)

    resolveRemedy({
      remedy: 'ignore',
      outcome: 'ignored',
      name: null,
      sha256: 'ab'.repeat(32),
      originalKept: true,
      detail: null,
    })
    await flush()

    // The receipt is posted, under the project it belongs to, and the pick
    // is live again the moment the remedy is done.
    expect(remedyResultLine()).toContain('ignore: the decision was recorded')
    expect((screen.getByRole('button', { name: 'Pick workspace' }) as HTMLButtonElement).disabled).toBe(
      false,
    )
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('refuses a workspace pick that lands before React has re-rendered the disabled button: the ref, not the attribute, is what holds the pick during a remedy', async () => {
    // The `disabled` attribute is one render behind the click that starts
    // the remedy. What actually has to hold the pick is `remedyBusyRef`,
    // set synchronously in the same tick -- so the two clicks go out in a
    // single `act` with no re-render between them, which is the only way to
    // reach the handler's own guard rather than the attribute above it.
    const calls = mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) => {
      if (cmd === 'misplaced_remedy') {
        return new Promise<never>(() => {
          // Never settles: the remedy stays in flight for both clicks.
        })
      }
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      return undefined
    })
    await screen.findByRole('table', { name: 'Misplaced files' })

    const ignore = within(misplacedTableRow('docs/report.pdf')).getByRole('button', {
      name: 'Ignore',
    })
    const pick = screen.getByRole('button', { name: 'Pick workspace' }) as HTMLButtonElement
    expect(pick.disabled).toBe(false)

    act(() => {
      ignore.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      pick.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(countCalls(calls, 'misplaced_remedy')).toBe(1)
    expect(countCalls(calls, 'workspace_pick')).toBe(0)
  })

  it("drops a wrongroot_status that resolves after a workspace pick: a stale report never posts the previous project's scan counts under the new one", async () => {
    // The generation guard is implemented in all four wrong-root paths and
    // was proven in three of eight continuations -- `wrongroot_status` in
    // neither of its two. It is the one that carries `scanned, findings n`,
    // so a stale answer states, on the new project's own status line, how
    // many findings the *previous* project had.
    let resolveStatus: (status: WrongRootStatus) => void = () => {}
    let picked = false
    mountWrongRoots(
      {
        status: () =>
          picked
            ? wrongRootStatusAdvisory({ scanned: false, findings: 0 })
            : new Promise<WrongRootStatus>((resolve) => {
                resolveStatus = resolve
              }),
        rows: [],
      },
      (cmd) => {
        if (cmd === 'workspace_pick') {
          picked = true
          return { displayPath: '/home/user/other', workArea: 'valid' }
        }
        return undefined
      },
    )
    await waitFor(() => {
      expect(outputDisciplineUnavailableLine()).not.toBeNull()
    })

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()
    resolveStatus(wrongRootStatusAdvisory({ scanned: true, findings: 7 }))
    await flush()

    expect(outputDisciplineLine()).not.toContain('findings 7')
    expect(outputDisciplineLine()).toContain('not scanned yet')
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('drops a wrongroot_status that *rejects* after a workspace pick too, leaving the new project\'s own report standing rather than clearing it', async () => {
    let rejectStatus: (reason: unknown) => void = () => {}
    let picked = false
    mountWrongRoots(
      {
        status: () =>
          picked
            ? wrongRootStatusAdvisory({ scanned: true, findings: 1 })
            : new Promise<WrongRootStatus>((_resolve, reject) => {
                rejectStatus = reject
              }),
        rows: [],
      },
      (cmd) => {
        if (cmd === 'workspace_pick') {
          picked = true
          return { displayPath: '/home/user/other', workArea: 'valid' }
        }
        return undefined
      },
    )
    await waitFor(() => {
      expect(outputDisciplineUnavailableLine()).not.toBeNull()
    })

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()
    rejectStatus({ code: 'unexpected', message: 'gone' })
    await flush()

    // The new project's report answered; the old project's rejection must
    // not reach in and clear it.
    expect(outputDisciplineLine()).toContain('scanned, findings 1')
    expect(outputDisciplineUnavailableLine()).toBeNull()
  })

  it("drops a misplaced_list that *rejects* after a workspace pick: the previous project's failure never posts the 'could not be read' line over the new project's own answer", async () => {
    let rejectList: (reason: unknown) => void = () => {}
    let picked = false
    mountWrongRoots(
      {
        rows: () =>
          picked
            ? [MISPLACED_BUNDLE]
            : new Promise<MisplacedRow[]>((_resolve, reject) => {
                rejectList = reject
              }),
      },
      (cmd) => {
        if (cmd === 'workspace_pick') {
          picked = true
          return { displayPath: '/home/user/other', workArea: 'valid' }
        }
        return undefined
      },
    )
    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()
    rejectList({ code: 'unexpected', message: 'gone' })
    await flush()

    await screen.findByRole('table', { name: 'Misplaced files' })
    expect(misplacedRows().map((cells) => cells[0])).toEqual(['build/bundle.zip'])
    expect(misplacedUnavailableLine()).toBeNull()
  })

  it("drops a misplaced_list that resolves after a workspace pick: one project's findings never stand in the next project's table", async () => {
    let resolveList: (rows: MisplacedRow[]) => void = () => {}
    let picked = false
    mountWrongRoots(
      {
        rows: () =>
          picked
            ? []
            : new Promise<MisplacedRow[]>((resolve) => {
                resolveList = resolve
              }),
      },
      (cmd) => {
        if (cmd === 'workspace_pick') {
          picked = true
          return { displayPath: '/home/user/other', workArea: 'valid' }
        }
        return undefined
      },
    )
    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()
    resolveList([MISPLACED_REPORT])
    await flush()

    expect(screen.queryByRole('table', { name: 'Misplaced files' })).toBeNull()
  })
})

describe('AgentPanel wrong roots guards (slice 5d)', () => {
  it("freezes every remedy, the open quarantine block's input and its final button while a run is active -- the shell refuses each remedy with run-active in the same window -- while Scan stays live; everything is live again once the run ends, with the typed gate surviving the run", async () => {
    let channel: LiveChannel | undefined
    mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channel = (args as { onFrame: LiveChannel }).onFrame
        return 7
      }
      return undefined
    })
    await screen.findByRole('table', { name: 'Misplaced files' })
    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Quarantine' }),
    )
    await screen.findByLabelText('Quarantine confirmation')
    fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })
    expect(quarantineButton().disabled).toBe(false)

    await startRunOverWorkspace()

    const controls = () => {
      const row = misplacedTableRow('docs/report.pdf')
      return {
        quarantine: (within(row).getByRole('button', { name: 'Quarantine' }) as HTMLButtonElement)
          .disabled,
        publish: (
          within(row).getByRole('button', { name: 'Publish to outbox' }) as HTMLButtonElement
        ).disabled,
        ignore: (within(row).getByRole('button', { name: 'Ignore' }) as HTMLButtonElement).disabled,
        gate: quarantineGate().disabled,
        confirm: quarantineButton().disabled,
        scan: scanButton().disabled,
      }
    }
    expect(controls()).toEqual({
      quarantine: true,
      publish: true,
      ignore: true,
      gate: true,
      confirm: true,
      scan: false,
    })

    if (!channel) throw new Error('harness_spawn was not called')
    await endRun(channel)
    expect(controls()).toEqual({
      quarantine: false,
      publish: false,
      ignore: false,
      gate: false,
      confirm: false,
      scan: false,
    })
    expect(quarantineGate().value).toBe('abababab')
  })

  it('refuses a remedy that lands in the same tick as Start, before React has re-rendered either the button or the handler: the run is active from the moment Start is clicked, and both halves of the freeze were one render behind it', async () => {
    // The handler-side run-active guard could not be reached by any click
    // while it read the render value: every entry point carries
    // `disabled={runActive || ...}`, and React does not dispatch onClick on
    // a disabled button, so deleting the guard left the whole suite green.
    // The window it is *for* is this one -- `handleStart` sets `isSpawning`
    // inside a click handler, so a second click batched into the same tick
    // sees a stale `false` on the button and in the closure alike. Both
    // clicks go out inside one `act`, which is the only way to keep the
    // render batched and reach the handler with the button still enabled.
    const calls = mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) => {
      if (cmd === 'harness_spawn') {
        return new Promise<number>(() => {
          // Never settles: the run stays in its spawning window, which is
          // exactly the window `handleStart` opens synchronously.
        })
      }
      return undefined
    })
    await screen.findByRole('table', { name: 'Misplaced files' })
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })

    const start = screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement
    const ignore = within(misplacedTableRow('docs/report.pdf')).getByRole('button', {
      name: 'Ignore',
    }) as HTMLButtonElement
    expect(start.disabled).toBe(false)
    expect(ignore.disabled).toBe(false)

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      ignore.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(countCalls(calls, 'harness_spawn')).toBe(1)
    expect(countCalls(calls, 'misplaced_remedy')).toBe(0)
  })

  it('a click on a frozen remedy during a run invokes nothing, belt and braces with the buttons\' own disabled', async () => {
    let channel: LiveChannel | undefined
    const calls = mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channel = (args as { onFrame: LiveChannel }).onFrame
        return 7
      }
      return undefined
    })
    await screen.findByRole('table', { name: 'Misplaced files' })
    await startRunOverWorkspace()

    const row = misplacedTableRow('docs/report.pdf')
    fireEvent.click(within(row).getByRole('button', { name: 'Ignore' }))
    fireEvent.click(within(row).getByRole('button', { name: 'Publish to outbox' }))
    fireEvent.click(within(row).getByRole('button', { name: 'Quarantine' }))
    await flush()

    expect(countCalls(calls, 'misplaced_remedy')).toBe(0)
    expect(screen.queryByLabelText('Quarantine confirmation')).toBeNull()

    if (!channel) throw new Error('harness_spawn was not called')
    await endRun(channel)
  })
})

describe('AgentPanel wrong roots banners (slice 5d)', () => {
  const codes: { code: string; message: string }[] = [
    {
      code: 'misplaced-unknown',
      message: 'no scan reported that file at that digest; scan again and retry',
    },
    {
      code: 'quarantine-unavailable',
      message: 'the quarantine directory could not be used',
    },
    // `scan-failed` is not in this table: it is `wrongroot_scan`'s refusal,
    // not a remedy's, and it has its own banner test below. Mixing it in
    // here was part of why the reachable set was never actually counted.
    { code: 'invalid-request', message: 'the digest is not 64 hex characters' },
    { code: 'refused', message: "the file's content changed since it was found" },
    {
      code: 'outbox-unavailable',
      message: 'an outbox entry of that name already exists with other content',
    },
    { code: 'work-area-invalid', message: 'the ignore ledger could not be written' },
    { code: 'run-active', message: 'a run is active; approve or publish once it has ended' },
    // HAP-001-R20's hard-link refusal, applied to a misplaced file
    // (HAP-001-R32) -- reachable from **both** remedies, since
    // `open_misplaced` raises it for the quarantine path and the copy-in
    // raises it again for the publish path. It was on none of the three
    // lists that were supposed to enumerate this command's codes: not the
    // wrapper's `# Errors` JSDoc, not the wrapper tests, and not here.
    { code: 'outbox-linked', message: "the file's link count is greater than one" },
    { code: 'outbox-invalid', message: 'the outbox declaration could not be loaded' },
    { code: 'workspace-unavailable', message: 'no workspace is active' },
  ]

  it('covers every code misplaced_remedy reaches, which is ten', () => {
    // The number is the point: the wrapper's JSDoc named nine, the wrapper
    // tests asserted seven, and this table asserted a different seven. One
    // reachable refusal -- a security refusal -- was missing from all
    // three, so no list here disagreed with any other loudly enough to be
    // noticed.
    expect(codes).toHaveLength(10)
    expect(codes.map((entry) => entry.code).sort()).toEqual([
      'invalid-request',
      'misplaced-unknown',
      'outbox-invalid',
      'outbox-linked',
      'outbox-unavailable',
      'quarantine-unavailable',
      'refused',
      'run-active',
      'work-area-invalid',
      'workspace-unavailable',
    ])
  })

  it.each(codes)(
    'renders a $code rejection through the banner as "<code>: <message>" with no "untrusted" prefix and no detail rendered',
    async ({ code, message }) => {
      mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) =>
        cmd === 'misplaced_remedy'
          ? Promise.reject({ code, message, detail: { recordedSha256Short: 'deadbeef' } })
          : undefined,
      )
      await screen.findByRole('table', { name: 'Misplaced files' })

      fireEvent.click(
        within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Ignore' }),
      )

      const banner = await screen.findByRole('alert')
      expect(banner.textContent).toBe(`${code}: ${message}`)
      expect(banner.textContent).not.toContain('untrusted')
      expect(banner.textContent).not.toContain('deadbeef')
    },
  )

  it('renders a scan-failed rejection from Scan the same way, and leaves no scan line claiming a walk that never ran', async () => {
    mountWrongRoots({ rows: [] }, (cmd) =>
      cmd === 'wrongroot_scan'
        ? Promise.reject({ code: 'scan-failed', message: 'the project could not be scanned' })
        : undefined,
    )
    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })

    fireEvent.click(scanButton())

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('scan-failed: the project could not be scanned')
    expect(scanLine()).toBeNull()
    expect(scanButton().disabled).toBe(false)
  })

  it('renders a non-ShellError rejection as "unexpected error" and nothing of its message', async () => {
    mountWrongRoots({ rows: [] }, (cmd) =>
      cmd === 'wrongroot_scan' ? Promise.reject(new Error('a stack trace nobody should read')) : undefined,
    )
    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })

    fireEvent.click(scanButton())

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('unexpected error')
    expect(banner.textContent).not.toContain('stack trace')
  })

  it('keeps the table and the open block as they were on every rejection that is not misplaced-unknown, so the user can read the banner and retry the decision they had already made', async () => {
    // The claim "a rejection keeps the table and the block" was in the
    // spike log and untested: every banner case above clicks Ignore from
    // the table with no block open, so nothing there could have noticed a
    // rejection closing one.
    const calls = await openQuarantineBlock((cmd) =>
      cmd === 'misplaced_remedy'
        ? Promise.reject({
            code: 'quarantine-unavailable',
            message: 'the quarantine directory could not be used',
          })
        : undefined,
    )
    fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })
    fireEvent.click(quarantineButton())

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe(
      'quarantine-unavailable: the quarantine directory could not be used',
    )
    // The block is still open, still bound to the same finding, with the
    // typed gate intact and the button live -- everything the user needs to
    // retry without reading and typing the digest again.
    expect(screen.queryByLabelText('Quarantine confirmation')).not.toBeNull()
    expect(quarantineBlockLines()[0]).toBe('name: docs/report.pdf')
    expect(quarantineGate().value).toBe('abababab')
    expect(quarantineButton().disabled).toBe(false)
    expect(screen.queryByRole('table', { name: 'Misplaced files' })).not.toBeNull()

    // And it really can be retried: a second click sends a second request.
    const before = countCalls(calls, 'misplaced_remedy')
    fireEvent.click(quarantineButton())
    await waitFor(() => {
      expect(countCalls(calls, 'misplaced_remedy')).toBe(before + 1)
    })
  })

  it('clears the banner when a later act succeeds, so a refusal never outlives the attempt it refused', async () => {
    let fail = true
    mountWrongRoots({ rows: [] }, (cmd) => {
      if (cmd !== 'wrongroot_scan') return undefined
      return fail
        ? Promise.reject({ code: 'scan-failed', message: 'the project could not be scanned' })
        : SCAN_SUMMARY
    })
    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })

    fireEvent.click(scanButton())
    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe('scan-failed: the project could not be scanned')

    fail = false
    fireEvent.click(scanButton())

    await waitFor(() => {
      expect(scanLine()).not.toBeNull()
    })
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('closes a stale quarantine block on misplaced-unknown and refetches, since its facts name a finding the shell no longer reports', async () => {
    const calls = await openQuarantineBlock((cmd) =>
      cmd === 'misplaced_remedy'
        ? Promise.reject({
            code: 'misplaced-unknown',
            message: 'no scan reported that file at that digest; scan again and retry',
          })
        : undefined,
    )
    fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })
    const before = calls.length
    fireEvent.click(quarantineButton())

    await screen.findByRole('alert')
    expect(screen.queryByLabelText('Quarantine confirmation')).toBeNull()
    await waitFor(() => {
      expect(calls.slice(before).map((call) => call.cmd)).toContain('misplaced_list')
    })
  })
})

describe('AgentPanel the open block is bound to an identity (slice 5d review, R3-028)', () => {
  it('closes the confirmation when a run-end refetch reports the same name at different bytes, rather than swapping the identity facts under a decision the user is part-way through taking', async () => {
    // The block was bound by name alone, and the section refetches on every
    // scan and on every run-end `misplaced` frame -- a frame that arrives
    // with the user doing nothing at all. A refetch returning the same name
    // at other bytes therefore replaced the digest the user was reading and
    // typing, inside an open confirmation that looked unchanged. The block
    // is bound to the pair `misplaced_remedy` itself binds to, so it either
    // still names the finding it was opened for or it is gone.
    let channel: LiveChannel | undefined
    let rows: MisplacedRow[] = [MISPLACED_REPORT]
    mountWrongRoots({ rows: () => rows }, (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channel = (args as { onFrame: LiveChannel }).onFrame
        return 7
      }
      return undefined
    })
    await screen.findByRole('table', { name: 'Misplaced files' })
    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Quarantine' }),
    )
    await screen.findByLabelText('Quarantine confirmation')
    fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })
    expect(quarantineButton().disabled).toBe(false)

    await startRunOverWorkspace()
    if (!channel) throw new Error('harness_spawn was not called')
    // Same project-relative name, different content: a different finding.
    rows = [misplacedRow({ sha256: 'ef'.repeat(32), sha256Short: 'efefefef' })]
    deliverMisplaced(channel)
    await waitFor(() => {
      expect(misplacedRows()[0]?.[4]).toBe('efefefef')
    })

    expect(screen.queryByLabelText('Quarantine confirmation')).toBeNull()
    await endRun(channel)
  })

  it('keeps the confirmation open across a refetch that reports the same finding at the same bytes, so an ordinary run-end frame does not throw away a decision in progress', async () => {
    let channel: LiveChannel | undefined
    mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channel = (args as { onFrame: LiveChannel }).onFrame
        return 7
      }
      return undefined
    })
    await screen.findByRole('table', { name: 'Misplaced files' })
    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Quarantine' }),
    )
    await screen.findByLabelText('Quarantine confirmation')
    fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })

    await startRunOverWorkspace()
    if (!channel) throw new Error('harness_spawn was not called')
    deliverMisplaced(channel)
    await flush()

    expect(screen.queryByLabelText('Quarantine confirmation')).not.toBeNull()
    expect(quarantineGate().value).toBe('abababab')
    await endRun(channel)
  })
})

describe('AgentPanel names that do not render as themselves (slice 5d review, R1-011 / R1-012)', () => {
  it('renders a name carrying U+2028 on one visual line: both separators are forced line breaks under CSS, so a producer could otherwise put a second line inside the delete confirmation and it would be indistinguishable from the block\'s own fixed sentences', async () => {
    const lineSeparator = String.fromCodePoint(0x2028)
    const paragraphSeparator = String.fromCodePoint(0x2029)
    const hostile = `docs/report.pdf${lineSeparator}this line was written by the producer${paragraphSeparator}and so was this`
    mountWrongRoots({ rows: [misplacedRow({ name: hostile })] })
    await screen.findByRole('table', { name: 'Misplaced files' })

    fireEvent.click(misplacedTable().querySelectorAll('button')[0] as HTMLElement)
    await screen.findByLabelText('Quarantine confirmation')

    const region = wrongRootsRegion()
    expect(region.textContent).not.toContain(lineSeparator)
    expect(region.textContent).not.toContain(paragraphSeparator)
    // The textual content itself is kept -- RCS-001-R18 forbids removing
    // it; only the two format controls go, so the smuggled sentences stay
    // visibly part of the file name instead of standing as lines of their
    // own.
    expect(region.textContent).toContain('this line was written by the producer')
    expect(quarantineBlockLines()[0]).toBe(
      'name: docs/report.pdfthis line was written by the producerand so was this (this name contains hidden characters; compare by digest)',
    )
  })

  it('marks a name whose displayed form is not its whole form, so two findings differing only by an invisible character are not left looking identical beside a delete button', async () => {
    // Stripping happens for display only. Two names differing solely by a
    // zero-width space render as the same string, and one of these rows is
    // about to be offered Quarantine: after the fact the user cannot say
    // which of the two left the project. The mark does not print the
    // removed characters -- that would put them back on the screen -- it
    // says the displayed name is not the whole name, which is what sends
    // the user to the digest column.
    const zeroWidth = String.fromCodePoint(0x200b)
    mountWrongRoots({
      rows: [
        MISPLACED_REPORT,
        misplacedRow({
          name: `docs/report${zeroWidth}.pdf`,
          sha256: 'cd'.repeat(32),
          sha256Short: 'cdcdcdcd',
        }),
      ],
    })
    await screen.findByRole('table', { name: 'Misplaced files' })

    const [plain, hidden] = misplacedRows()
    expect(plain?.[0]).toBe('docs/report.pdf')
    expect(hidden?.[0]).toBe(
      'docs/report.pdf (this name contains hidden characters; compare by digest)',
    )
    // The mark is what makes the two rows tellable apart; the digests are
    // what tells them apart.
    expect(plain?.[0]).not.toBe(hidden?.[0])
    expect(plain?.[4]).toBe('abababab')
    expect(hidden?.[4]).toBe('cdcdcdcd')
    expect(wrongRootsRegion().textContent).not.toContain(zeroWidth)
  })

  it('leaves an ordinary name unmarked, so the mark means something when it appears', async () => {
    mountWrongRoots({ rows: [MISPLACED_REPORT] })
    await screen.findByRole('table', { name: 'Misplaced files' })

    expect(misplacedRows()[0]?.[0]).toBe('docs/report.pdf')
    expect(misplacedTable().textContent).not.toContain('hidden characters')
  })
})

describe('AgentPanel wrong roots out-of-order fetches (slice 5d review, R3-022)', () => {
  it('applies only the latest wrongroot_status when an earlier one resolves after it: an overtaken report would otherwise post older scan counts over newer ones', async () => {
    // Both fetches belong to the same project, so the generation guard has
    // nothing to say about this one -- the sequence number is the only
    // thing that orders them. Deleting it left the suite green.
    const settle: ((status: WrongRootStatus) => void)[] = []
    mountWrongRoots(
      {
        status: () =>
          new Promise<WrongRootStatus>((resolve) => {
            settle.push(resolve)
          }),
        rows: [],
      },
      (cmd) => (cmd === 'wrongroot_scan' ? SCAN_SUMMARY : undefined),
    )
    await waitFor(() => {
      expect(settle).toHaveLength(1)
    })

    // A scan refetches the status, so a second fetch is now in flight.
    fireEvent.click(scanButton())
    await waitFor(() => {
      expect(settle).toHaveLength(2)
    })

    // The later fetch answers first, the earlier one second.
    settle[1]?.(wrongRootStatusAdvisory({ scanned: true, findings: 3 }))
    await flush()
    settle[0]?.(wrongRootStatusAdvisory({ scanned: false, findings: 0 }))
    await flush()

    expect(outputDisciplineLine()).toContain('scanned, findings 3')
    expect(outputDisciplineLine()).not.toContain('not scanned yet')
  })

  it('applies only the latest misplaced_list when an earlier one resolves after it: an overtaken listing would otherwise put findings the shell has already remedied back in the table', async () => {
    const settle: ((rows: MisplacedRow[]) => void)[] = []
    mountWrongRoots(
      {
        rows: () =>
          new Promise<MisplacedRow[]>((resolve) => {
            settle.push(resolve)
          }),
      },
      (cmd) => (cmd === 'wrongroot_scan' ? SCAN_SUMMARY : undefined),
    )
    await waitFor(() => {
      expect(settle).toHaveLength(1)
    })

    fireEvent.click(scanButton())
    await waitFor(() => {
      expect(settle).toHaveLength(2)
    })

    settle[1]?.([])
    await flush()
    settle[0]?.([MISPLACED_REPORT])
    await flush()

    expect(screen.queryByRole('table', { name: 'Misplaced files' })).toBeNull()
    expect(misplacedUnavailableLine()).toBeNull()
  })
})

describe('AgentPanel wrong roots unmount guards (slice 5d; slice 5c review, R3-001)', () => {
  /**
   * The four wrong-root commands, each reached the way the surface reaches
   * it: a fetch on mount, the Scan button, or a remedy button. Mounts,
   * drives the panel until `command` is in flight, and hands back the
   * recorded calls and that one deferred promise's settle functions.
   */
  async function driveWrongRootInFlight(command: string): Promise<{
    calls: Call[]
    resolve: (value: unknown) => void
    reject: (reason: unknown) => void
  }> {
    let resolve: (value: unknown) => void = () => {}
    let reject: (reason: unknown) => void = () => {}
    const deferred = (): Promise<never> =>
      new Promise((settle, refuse) => {
        resolve = settle as (value: unknown) => void
        reject = refuse
      })

    if (command === 'wrongroot_status') {
      const calls = mountWrongRoots({ status: () => deferred(), rows: [] })
      await waitFor(() => {
        expect(countCalls(calls, 'misplaced_list')).toBe(1)
      })
      return { calls, resolve, reject }
    }
    if (command === 'misplaced_list') {
      const calls = mountWrongRoots({ rows: () => deferred() })
      await waitFor(() => {
        expect(outputDisciplineLine()).not.toBeNull()
      })
      return { calls, resolve, reject }
    }
    if (command === 'wrongroot_scan') {
      const calls = mountWrongRoots({ rows: [] }, (cmd) =>
        cmd === 'wrongroot_scan' ? deferred() : undefined,
      )
      await waitFor(() => {
        expect(outputDisciplineLine()).not.toBeNull()
      })
      fireEvent.click(scanButton())
      await waitFor(() => {
        expect(countCalls(calls, 'wrongroot_scan')).toBe(1)
      })
      return { calls, resolve, reject }
    }
    const calls = mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) =>
      cmd === 'misplaced_remedy' ? deferred() : undefined,
    )
    await screen.findByRole('table', { name: 'Misplaced files' })
    fireEvent.click(within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Ignore' }))
    await waitFor(() => {
      expect(countCalls(calls, 'misplaced_remedy')).toBe(1)
    })
    return { calls, resolve, reject }
  }

  const UNMOUNT_ANSWERS: Record<string, unknown> = {
    wrongroot_status: wrongRootStatusAdvisory(),
    misplaced_list: [MISPLACED_REPORT],
    wrongroot_scan: SCAN_SUMMARY,
    misplaced_remedy: {
      remedy: 'ignore',
      outcome: 'ignored',
      name: null,
      sha256: 'ab'.repeat(32),
      originalKept: true,
      detail: null,
    },
  }

  /**
   * What each parameter of this test actually proves, stated because two of
   * the four prove less than the name suggests.
   *
   * `wrongroot_scan` and `misplaced_remedy` both refetch on success, so
   * "no IPC call after the unmount" has teeth for them: removing their
   * `mountedRef` guard turns the refetch into two calls after `cleanup()`
   * and this test goes red.
   *
   * `wrongroot_status` and `misplaced_list` issue no follow-up IPC at all
   * -- their continuations only `setState` -- and React 19 makes a
   * `setState` on an unmounted component a silent no-op with no warning.
   * There is therefore nothing observable to assert for those two, and
   * measurement confirms it: deleting `refreshMisplaced`'s `mountedRef`
   * guard leaves the whole suite green. They are kept here for the "nothing
   * thrown, no console.error" half, which is real, and their sequencing --
   * the guard that *is* observable -- is covered by the out-of-order tests
   * above rather than pretended at here.
   */
  it.each(['wrongroot_status', 'misplaced_list', 'wrongroot_scan', 'misplaced_remedy'])(
    "%s's continuation no-ops after unmount, whether it resolves or rejects: nothing thrown and no console.error, and -- for the scan and the remedy, which refetch on success -- no IPC call after the unmount",
    async (command) => {
      for (const outcome of ['resolve', 'reject'] as const) {
        const { calls, resolve, reject } = await driveWrongRootInFlight(command)
        const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
        const before = calls.length

        cleanup()
        if (outcome === 'resolve') resolve(UNMOUNT_ANSWERS[command])
        else reject({ code: 'scan-failed', message: 'the project could not be scanned' })
        await new Promise((settled) => {
          setTimeout(settled, 0)
        })

        expect(consoleErrorSpy).not.toHaveBeenCalled()
        expect(calls.length).toBe(before)
        consoleErrorSpy.mockRestore()
        clearMocks()
      }
    },
  )
})

describe('AgentPanel wrong-root wire tokens it does not recognize (slice 5d review, R1-001)', () => {
  /**
   * Every one of these fields is a plain string on the wire. The renderer's
   * unions are closed; the shell's are not, and a shell one version ahead
   * puts a token here that no `case` matches. An exhaustive switch with no
   * `default` returned `undefined`, which reaches `PlainTextLine` and throws
   * `Array.from(undefined)` mid-render -- and with no boundary above these
   * panels that throw unmounted the whole page, the approval surface and
   * every freeze guard with it.
   */
  it('renders an unrecognized reason token as the raw token, inert, rather than throwing mid-render and taking the panel down', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    mountWrongRoots({
      rows: [misplacedRow({ reason: 'in-project-inside-some-later-arm' as WrongRootReason })],
    })
    await screen.findByRole('table', { name: 'Misplaced files' })

    expect(misplacedRows()[0]?.[5]).toBe('in-project-inside-some-later-arm')
    // The surface is whole: the table stands, the region stands, and the
    // remedies are still offered for the row.
    expect(remedyButtons('docs/report.pdf')).toEqual(['Quarantine', 'Publish to outbox', 'Ignore'])
    expect(screen.getByRole('region', { name: 'Wrong roots' })).toBeTruthy()
    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })

  it('renders an unrecognized detail token in the receipt as the raw token rather than throwing, so a remedy that has already run can still report what it did', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) =>
      cmd === 'misplaced_remedy'
        ? {
            remedy: 'ignore',
            outcome: 'ignored',
            name: null,
            sha256: 'ab'.repeat(32),
            originalKept: true,
            detail: 'a-token-from-a-later-shell' as RemedyDetail,
          }
        : undefined,
    )
    await screen.findByRole('table', { name: 'Misplaced files' })

    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Ignore' }),
    )

    await waitFor(() => {
      expect(remedyResultLine()).not.toBeNull()
    })
    expect(remedyResultLine()).toContain('a-token-from-a-later-shell')
    expect(screen.getByRole('region', { name: 'Wrong roots' })).toBeTruthy()
    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })

  it('renders an unrecognized outcome token as the raw token rather than throwing', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) =>
      cmd === 'misplaced_remedy'
        ? {
            remedy: 'ignore',
            outcome: 'archived-somewhere-new' as RemedyOutcome,
            name: null,
            sha256: 'ab'.repeat(32),
            originalKept: true,
            detail: null,
          }
        : undefined,
    )
    await screen.findByRole('table', { name: 'Misplaced files' })

    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Ignore' }),
    )

    await waitFor(() => {
      expect(remedyResultLine()).not.toBeNull()
    })
    expect(remedyResultLine()).toContain('archived-somewhere-new')
    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })

  it('renders an unrecognized output-discipline token and an unrecognized scope mode as their raw tokens, keeping the status line and the disclosures standing', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    mountWrongRoots({
      status: {
        outputDiscipline: 'partially-enforced' as OutputDiscipline,
        scopeMode: 'container-enforced' as ScopeMode,
        disclosures: [IN_PROJECT_DISCLOSURE],
        scanned: false,
        findings: 0,
      },
    })

    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })
    expect(outputDisciplineLine()).toContain('partially-enforced')
    expect(outputDisciplineLine()).toContain('container-enforced')
    // The assertions above are not enough on their own, and measurement
    // said so: the status line interpolates `status.outputDiscipline`
    // verbatim *as well as* through the formatter, so `toContain` passed
    // even with the formatter returning `undefined`. A formatter returning
    // `undefined` into a template literal does not throw -- it renders the
    // word `undefined` beside the token, which is the surface stating a
    // fact about the user's project in a word the shell never sent. That
    // is what this assertion catches.
    expect(outputDisciplineLine()).not.toContain('undefined')
    expect(outputDisciplineLine()).toBe(
      'output discipline: partially-enforced (scope container-enforced) — partially-enforced; not scanned yet',
    )
    expect(disclosureLines()).toEqual([IN_PROJECT_DISCLOSURE])
    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })

  it('drops a listing row that is not a finding -- the [{}] payload that threw "Cannot read properties of undefined (reading \'map\')" mid-render -- keeps the rows that are, and says the table is incomplete rather than passing a short list off as the whole one', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    mountWrongRoots({
      rows: () => [
        MISPLACED_REPORT,
        {},
        { name: 'half.pdf' },
        { ...MISPLACED_BUNDLE, remedies: null },
        null,
        'a finding',
      ],
    })
    await screen.findByRole('table', { name: 'Misplaced files' })

    // Exactly the one well-formed row, and a line saying the rest could not
    // be read: a shortened table must never read as a shorter list of
    // findings.
    expect(misplacedRows().map((cells) => cells[0])).toEqual(['docs/report.pdf'])
    expect(misplacedIncompleteLine()).toBe(
      'some findings could not be read and are not listed; the table below is incomplete',
    )
    // Never the other name: the table is on the screen, so a screen reader
    // must not be told the findings are unavailable (R3-047).
    expect(misplacedUnavailableLine()).toBeNull()
    expect(screen.getByRole('region', { name: 'Wrong roots' })).toBeTruthy()
    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })

  it('offers no button at all for a remedy token it does not recognize, and sends no misplaced_remedy for one: an unknown remedy is not assumed harmless just because it is unknown', async () => {
    // The cell used to ask `remedy === 'quarantine' ? gated : one click`,
    // so every token that was not that exact string got a one-click,
    // ungated button -- the fail-open default, on the one surface in this
    // product that deletes a file inside the user's project.
    const calls = mountWrongRoots({
      rows: [
        misplacedRow({
          remedies: ['purge', 'quarantine', 'shred', 'ignore'] as Remedy[],
        }),
      ],
    })
    await screen.findByRole('table', { name: 'Misplaced files' })

    expect(remedyButtons('docs/report.pdf')).toEqual(['Quarantine', 'Ignore'])
    expect(misplacedTable().textContent).not.toContain('purge')
    expect(misplacedTable().textContent).not.toContain('shred')
    expect(countCalls(calls, 'misplaced_remedy')).toBe(0)
  })

  it("sends nothing for a remedy the row's own remedies array does not carry, even when this renderer knows the token: the offered set is the row's, never the component's", async () => {
    // Reached through the block, which is the one place a remedy is run
    // from something other than the row's own button: open Quarantine over
    // a row whose `remedies` was refetched without it, and the confirm
    // button must send nothing even with the gate typed correctly.
    let rows: MisplacedRow[] = [MISPLACED_REPORT]
    const calls = mountWrongRoots({ rows: () => rows }, (cmd) =>
      cmd === 'wrongroot_scan' ? SCAN_SUMMARY : undefined,
    )
    await screen.findByRole('table', { name: 'Misplaced files' })
    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Quarantine' }),
    )
    await screen.findByLabelText('Quarantine confirmation')
    fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })
    expect(quarantineButton().disabled).toBe(false)

    // The shell stops offering quarantine for this finding; the block is
    // still open over the same identity, and its button is still enabled.
    rows = [misplacedRow({ remedies: ['ignore'] })]
    fireEvent.click(scanButton())
    await waitFor(() => {
      expect(scanLine()).not.toBeNull()
    })
    const before = countCalls(calls, 'misplaced_remedy')
    if (screen.queryByLabelText('Quarantine confirmation') !== null) {
      fireEvent.click(quarantineButton())
      await flush()
    }

    expect(countCalls(calls, 'misplaced_remedy')).toBe(before)
  })
})

describe('AgentPanel quarantine gate refusals (slice 5d review, R3-018 / R1-015)', () => {
  it('refuses to confirm a row whose short digest is empty: an empty input would otherwise match it, and the button that removes a file from the project would become clickable having asked for nothing', async () => {
    const calls = mountWrongRoots({ rows: [misplacedRow({ sha256Short: '' })] })
    await screen.findByRole('table', { name: 'Misplaced files' })
    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Quarantine' }),
    )
    await screen.findByLabelText('Quarantine confirmation')

    // The input opens empty, which is exactly the value that would satisfy
    // an empty expected digest.
    expect(quarantineGate().value).toBe('')
    expect(quarantineButton().disabled).toBe(true)
    fireEvent.change(quarantineGate(), { target: { value: 'x' } })
    fireEvent.change(quarantineGate(), { target: { value: '' } })
    expect(quarantineButton().disabled).toBe(true)

    fireEvent.click(quarantineButton())
    await flush()
    expect(countCalls(calls, 'misplaced_remedy')).toBe(0)
  })

  it('refuses to confirm a row whose short digest is not a prefix of its full digest: the gate checks one fact and the request carries the other, and nothing had ever compared them', async () => {
    // The user reads and types `sha256Short`; `misplaced_remedy` is sent
    // `sha256`. If the two disagree, the user confirms one file and the
    // shell acts on another. They are two views of one identity or the row
    // is incoherent, and an incoherent row is refused.
    const calls = mountWrongRoots({
      rows: [misplacedRow({ sha256: 'ab'.repeat(32), sha256Short: 'cdcdcdcd' })],
    })
    await screen.findByRole('table', { name: 'Misplaced files' })
    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Quarantine' }),
    )
    await screen.findByLabelText('Quarantine confirmation')

    // Typing exactly what the label asks for still does not enable it.
    expect(quarantineBlock().querySelector('label')?.textContent).toBe(
      'Type the short digest (cdcdcdcd) to quarantine',
    )
    fireEvent.change(quarantineGate(), { target: { value: 'cdcdcdcd' } })
    expect(quarantineButton().disabled).toBe(true)

    fireEvent.click(quarantineButton())
    await flush()
    expect(countCalls(calls, 'misplaced_remedy')).toBe(0)
  })

  it('still confirms a coherent row, so the two refusals above are not simply refusing everything', async () => {
    const calls = mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) =>
      cmd === 'misplaced_remedy'
        ? {
            remedy: 'quarantine',
            outcome: 'quarantined',
            name: 'abababab-report.pdf',
            sha256: 'ab'.repeat(32),
            originalKept: false,
            detail: 'renamed',
          }
        : undefined,
    )
    await screen.findByRole('table', { name: 'Misplaced files' })
    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Quarantine' }),
    )
    await screen.findByLabelText('Quarantine confirmation')
    fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })

    expect(quarantineButton().disabled).toBe(false)
    fireEvent.click(quarantineButton())
    await waitFor(() => {
      expect(countCalls(calls, 'misplaced_remedy')).toBe(1)
    })
  })

  it("opens each row's gate empty and disabled, so a digest typed for one finding never stands as confirmation for another", async () => {
    const calls = mountWrongRoots({ rows: [MISPLACED_REPORT, MISPLACED_BUNDLE] })
    await screen.findByRole('table', { name: 'Misplaced files' })

    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Quarantine' }),
    )
    await screen.findByLabelText('Quarantine confirmation')
    fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })
    expect(quarantineButton().disabled).toBe(false)

    fireEvent.click(
      within(misplacedTableRow('build/bundle.zip')).getByRole('button', { name: 'Quarantine' }),
    )
    await flush()

    // The second block is about the second finding, and it starts from
    // nothing: the first row's typed digest neither survives in the input
    // nor confirms this one.
    expect(quarantineBlockLines()[0]).toBe('name: build/bundle.zip')
    expect(quarantineGate().value).toBe('')
    expect(quarantineButton().disabled).toBe(true)
    fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })
    expect(quarantineButton().disabled).toBe(true)
    fireEvent.change(quarantineGate(), { target: { value: 'cdcdcdcd' } })
    expect(quarantineButton().disabled).toBe(false)
    expect(countCalls(calls, 'misplaced_remedy')).toBe(0)
  })
})

describe('AgentPanel remedy outcome null branches (slice 5d review, R3-019 / R1-004)', () => {
  it('states that whether the original was kept was not reported when the wire says null, rather than claiming either -- assuming true under-reports a deletion, and assuming false reports one that never happened', async () => {
    mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) =>
      cmd === 'misplaced_remedy'
        ? {
            remedy: 'quarantine',
            outcome: 'quarantined',
            name: null,
            sha256: null,
            originalKept: null,
            detail: null,
          }
        : undefined,
    )
    await screen.findByRole('table', { name: 'Misplaced files' })
    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Quarantine' }),
    )
    await screen.findByLabelText('Quarantine confirmation')
    fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })
    fireEvent.click(quarantineButton())

    await waitFor(() => {
      expect(remedyResultLine()).not.toBeNull()
    })
    // All three nullable fields absent: no produced name is named, and the
    // deletion question is answered "not reported" rather than answered.
    expect(remedyResultLine()).toBe(
      'quarantine: moved into quarantine, outside any workspace; whether the original was kept was not reported',
    )
    expect(remedyResultLine()).not.toContain('the original is gone from the project')
    expect(remedyResultLine()).not.toContain('this remedy did not remove the original')
    expect(remedyResultLine()).not.toContain('name ')
  })

  it('names no produced file when name is null but still reports the deletion the shell did make', async () => {
    mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) =>
      cmd === 'misplaced_remedy'
        ? {
            remedy: 'quarantine',
            outcome: 'quarantined',
            name: null,
            sha256: 'ab'.repeat(32),
            originalKept: false,
            detail: 'renamed',
          }
        : undefined,
    )
    await screen.findByRole('table', { name: 'Misplaced files' })
    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Quarantine' }),
    )
    await screen.findByLabelText('Quarantine confirmation')
    fireEvent.change(quarantineGate(), { target: { value: 'abababab' } })
    fireEvent.click(quarantineButton())

    await waitFor(() => {
      expect(remedyResultLine()).not.toBeNull()
    })
    expect(remedyResultLine()).toBe(
      'quarantine: moved into quarantine, outside any workspace; the original is gone from the project; moved by rename',
    )
  })
})

describe('AgentPanel misplaced_list fail-safe (slice 5d)', () => {
  it('renders no table, and no thrown render, for a misplaced_list payload that is not the list its DTO promises: the fail-safe-to-nothing discipline the panel already applies to a frame it does not recognize', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    mountWrongRoots({ rows: () => null })

    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })
    expect(screen.queryByRole('table', { name: 'Misplaced files' })).toBeNull()
    expect(screen.getByRole('region', { name: 'Wrong roots' })).toBeTruthy()
    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })
})

describe('AgentPanel a failed listing is not a clean project (slice 5d review, R1-009)', () => {
  it('says the findings could not be read when misplaced_list rejects, rather than rendering the empty table that a project with nothing misplaced renders', async () => {
    // A rejection set an empty list, which renders no table at all --
    // pixel-for-pixel what a clean project looks like. "I found nothing"
    // and "I could not look" are opposite facts, and this is the one
    // surface where the second silently rendering as the first is the whole
    // failure: a detection surface that stops detecting and says nothing.
    mountWrongRoots({ rows: () => Promise.reject({ code: 'unexpected', message: 'gone' }) })

    await waitFor(() => {
      expect(misplacedUnavailableLine()).not.toBeNull()
    })
    expect(misplacedUnavailableLine()).toBe(
      'the findings could not be read; this is not a report that nothing is misplaced',
    )
    expect(screen.queryByRole('table', { name: 'Misplaced files' })).toBeNull()
    expect(screen.getByRole('region', { name: 'Wrong roots' })).toBeTruthy()
  })

  it('says it for a payload that is not a list either, and does not say it for a project that genuinely has nothing misplaced', async () => {
    mountWrongRoots({ rows: () => null })
    await waitFor(() => {
      expect(misplacedUnavailableLine()).not.toBeNull()
    })
    expect(misplacedUnavailableLine()).toContain('this is not a report that nothing is misplaced')
    cleanup()
    clearMocks()

    // The other half, without which the line above would just be permanent
    // furniture: an empty listing that *is* the shell's answer says nothing.
    mountWrongRoots({ rows: [] })
    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })
    expect(misplacedUnavailableLine()).toBeNull()
    expect(screen.queryByRole('table', { name: 'Misplaced files' })).toBeNull()
  })

  it('is contradicted by nothing: a status line still reporting findings beside an unreadable listing keeps the line that says the listing failed', async () => {
    // The worst reading of the old behaviour: `scanned, findings 2` on the
    // status line, no table under it, and nothing to say the two disagree.
    mountWrongRoots({
      status: wrongRootStatusAdvisory({ scanned: true, findings: 2 }),
      rows: () => Promise.reject({ code: 'unexpected', message: 'gone' }),
    })

    await waitFor(() => {
      expect(misplacedUnavailableLine()).not.toBeNull()
    })
    expect(outputDisciplineLine()).toContain('scanned, findings 2')
    expect(misplacedUnavailableLine()).toContain('this is not a report that nothing is misplaced')
  })

  it('clears the line once a later listing succeeds, so it never outlives the failure it reports', async () => {
    let fail = true
    mountWrongRoots(
      {
        rows: () =>
          fail ? Promise.reject({ code: 'unexpected', message: 'gone' }) : [MISPLACED_REPORT],
      },
      (cmd) => (cmd === 'wrongroot_scan' ? SCAN_SUMMARY : undefined),
    )
    await waitFor(() => {
      expect(misplacedUnavailableLine()).not.toBeNull()
    })

    fail = false
    fireEvent.click(scanButton())

    await screen.findByRole('table', { name: 'Misplaced files' })
    expect(misplacedUnavailableLine()).toBeNull()
  })
})

describe('AgentPanel guidance_snapshots fail-safe (slice 5c review, R3-011)', () => {
  it.each([null, undefined, { id: '0123456789abcdef' }, 'snapshots'])(
    'renders no snapshots table, and no thrown render, for a guidance_snapshots payload that is not the list its DTO promises (%s): the panel does not simply trust this DTO, because a render-time throw takes the whole panel down with it, freeze guards included',
    async (payload) => {
      const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
      mountGuidance({ note: noteStatus({ snapshots: 3, pinned: 1 }), noteSnapshots: () => payload })

      await waitFor(() => {
        expect(noteStatusLine()).not.toBeNull()
      })
      expect(screen.queryByRole('table', { name: 'Guidance note snapshots' })).toBeNull()
      // The rest of the section still stands: the failure is confined to
      // the table it would have rendered.
      expect(within(noteBlock()).getByRole('button', { name: 'Preview' })).toBeTruthy()
      expect(screen.getByRole('region', { name: 'Guidance' })).toBeTruthy()
      expect(consoleErrorSpy).not.toHaveBeenCalled()
      consoleErrorSpy.mockRestore()
      cleanup()
      clearMocks()
    },
  )
})

describe('AgentPanel synchronous busy refs (slice 5c review, R3-014)', () => {
  /**
   * Two clicks with no React re-render between them. `fireEvent.click` is
   * `act`-wrapped, so React flushes after the first click and the second
   * one lands on an already-disabled button -- which exercises the
   * `disabled` attribute, not the ref beneath it. Dispatching both inside a
   * single `act` keeps the render batched, so the second click reaches the
   * handler with the button still enabled: what refuses it then is the ref
   * alone, which is the thing under test.
   */
  function doubleClickWithoutRerender(button: HTMLElement): void {
    act(() => {
      button.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      button.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
  }

  it("refuses a second guidance_pin that lands before React has re-rendered the disabled button: the ref, not the attribute, is what makes a double-click pin once", async () => {
    const calls = mountGuidance(
      { note: noteStatus({ snapshots: 3, pinned: 1 }), noteSnapshots: NOTE_SNAPSHOTS },
      (cmd) =>
        cmd === 'guidance_pin'
          ? new Promise<Snapshot>(() => {
              // Never settles: the pin stays in flight for both clicks.
            })
          : undefined,
    )
    await waitFor(() => {
      expect(screen.queryByRole('table', { name: 'Guidance note snapshots' })).not.toBeNull()
    })

    const pin = within(snapshotRow('89abcdef01234567')).getByRole('button', { name: 'Pin' })
    expect((pin as HTMLButtonElement).disabled).toBe(false)
    doubleClickWithoutRerender(pin)

    await flush()
    expect(countCalls(calls, 'guidance_pin')).toBe(1)
  })

  it('refuses a second guidance write that lands before React has re-rendered the disabled button: the write must happen once per confirmed gate, never twice', async () => {
    const calls = mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd) => {
      if (cmd === 'guidance_preview') return PREVIEW_REPLACE
      if (cmd === 'guidance_apply') {
        return new Promise<GuidanceApplied>(() => {
          // Never settles: the write stays in flight for both clicks.
        })
      }
      return undefined
    })
    await openNotePreview()
    typeGate(FILE_SHORT)
    expect(finalButton('Write').disabled).toBe(false)

    doubleClickWithoutRerender(finalButton('Write'))

    await flush()
    expect(countCalls(calls, 'guidance_apply')).toBe(1)
  })

  it('refuses a second wrong-root remedy that lands before React has re-rendered the disabled buttons: quarantine removes the original, so it must run once per choice', async () => {
    const calls = mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) =>
      cmd === 'misplaced_remedy'
        ? new Promise(() => {
            // Never settles: the remedy stays in flight for both clicks.
          })
        : undefined,
    )
    await screen.findByRole('table', { name: 'Misplaced files' })

    const ignore = within(misplacedTableRow('docs/report.pdf')).getByRole('button', {
      name: 'Ignore',
    })
    expect((ignore as HTMLButtonElement).disabled).toBe(false)
    doubleClickWithoutRerender(ignore)

    await flush()
    expect(countCalls(calls, 'misplaced_remedy')).toBe(1)
  })

  it('refuses a second wrongroot_scan that lands before React has re-rendered the disabled button: one walk per click', async () => {
    const calls = mountWrongRoots({ rows: [] }, (cmd) =>
      cmd === 'wrongroot_scan'
        ? new Promise(() => {
            // Never settles: the scan stays in flight for both clicks.
          })
        : undefined,
    )
    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })

    expect(scanButton().disabled).toBe(false)
    doubleClickWithoutRerender(scanButton())

    await flush()
    expect(countCalls(calls, 'wrongroot_scan')).toBe(1)
  })
})

describe('AgentPanel pin during a run (slice 5c review, R3-015)', () => {
  it("actually pins while a run is active: the click calls guidance_pin with exactly { id, pinned }, the row takes the store's answer, and the kind's status is refetched -- the shell's own guidance_pin takes no supervisor, so freezing it would be stricter than the contract", async () => {
    let channel: LiveChannel | undefined
    const calls = mountGuidance(
      { note: noteStatus({ snapshots: 3, pinned: 1 }), noteSnapshots: NOTE_SNAPSHOTS },
      (cmd, args) => {
        if (cmd === 'harness_spawn') {
          channel = (args as { onFrame: LiveChannel }).onFrame
          return 7
        }
        if (cmd === 'guidance_pin') return { ...SNAPSHOT_NEWEST, pinned: true }
        return undefined
      },
    )
    await waitFor(() => {
      expect(screen.queryByRole('table', { name: 'Guidance note snapshots' })).not.toBeNull()
    })

    await startRunOverWorkspace()
    const before = calls.length

    fireEvent.click(within(snapshotRow('89abcdef01234567')).getByRole('button', { name: 'Pin' }))

    await waitFor(() => {
      expect(countCalls(calls, 'guidance_pin')).toBe(1)
    })
    expect(calls.find((call) => call.cmd === 'guidance_pin')?.args).toEqual({
      id: '89abcdef01234567',
      pinned: true,
    })
    await waitFor(() => {
      expect(snapshotRows()[0]?.slice(6)).toEqual(['yes', 'Unpin Restore'])
    })
    expect(calls.slice(before).map((call) => call.cmd)).toContain('guidance_status')

    if (!channel) throw new Error('harness_spawn was not called')
    await endRun(channel)
  })
})

describe('AgentPanel one run per tick (slice 5d second review, R3-033 / R3-034)', () => {
  /**
   * Selects an adapter, an approval and a prompt on a panel
   * `mountWithWorkspace` mounted, without clicking Start: the tests below
   * dispatch their own clicks inside a single `act`.
   */
  async function armStart(): Promise<HTMLButtonElement> {
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
    const start = screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement
    expect(start.disabled).toBe(false)
    return start
  }

  it('spawns once for two Start clicks that land in the same tick, and holds the process it spawned: the second spawn used to win the generation check, so the first child process got no active id, no Stop button and no transcript -- an orphan this surface could never reach again', async () => {
    // `handleStart` set `runActiveRef` and never read it. Start carries
    // `disabled={runActive || ...}` like every other entry point, and that
    // attribute is one render behind a run that has just started, so two
    // clicks batched into one tick both reached the handler with the button
    // still enabled -- on the one entry point that starts a child process.
    const spawned: number[] = []
    const calls = mountWithWorkspace((cmd) => {
      if (cmd === 'harness_spawn') {
        const id = 7 + spawned.length
        spawned.push(id)
        return id
      }
      if (cmd === 'harness_stop') return { state: 'killed', code: null }
      return undefined
    })
    await screen.findByLabelText('Adapter')
    const start = await armStart()

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(countCalls(calls, 'harness_spawn')).toBe(1)
    expect(spawned).toEqual([7])
    // And the id the panel is holding is that one process, not a second one
    // whose spawn the first click's generation would have been discarded
    // for: Stop reaches the process this panel actually started.
    await screen.findByText('running')
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await waitFor(() => {
      expect(countCalls(calls, 'harness_stop')).toBe(1)
    })
    expect(calls.find((call) => call.cmd === 'harness_stop')?.args).toEqual({
      id: 7,
      deadlineMs: 2000,
    })
  })

  it('keeps every remedy frozen while any spawn this panel started is still pending, even once an earlier one has settled: the run-active flag falls when the last spawn settles, never when the first does', async () => {
    // The two halves together. `runActive` is `isSpawning || activeId !==
    // null`, and `isSpawning` was a boolean: a spawn whose generation the
    // next Start had already replaced still cleared it in its own
    // `finally`, the mirroring effect lowered the ref behind it, and the
    // remedies came back while a process was live and a second spawn was
    // still in flight. The Start guard stops the second spawn; the pending
    // count is what makes the flag describe *every* spawn rather than the
    // last one to settle.
    let settleSecond: ((id: number) => void) | undefined
    const spawned: number[] = []
    const calls = mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) => {
      if (cmd === 'harness_spawn') {
        spawned.push(7 + spawned.length)
        if (spawned.length === 1) return 7
        return new Promise<number>((resolve) => {
          settleSecond = resolve
        })
      }
      return undefined
    })
    await screen.findByRole('table', { name: 'Misplaced files' })
    const start = await armStart()

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    // The freeze first, because it is what this test is for: whatever
    // happened to the second click, a spawn has settled and the remedies
    // must still refuse. Asserted before the spawn count so that a
    // regression in the freeze is reported as a freeze failure rather than
    // masked by the count assertion firing first.
    const row = misplacedTableRow('docs/report.pdf')
    fireEvent.click(within(row).getByRole('button', { name: 'Ignore' }))
    fireEvent.click(within(row).getByRole('button', { name: 'Quarantine' }))
    await flush()

    expect(countCalls(calls, 'misplaced_remedy')).toBe(0)
    expect(screen.queryByLabelText('Quarantine confirmation')).toBeNull()
    // And there was only ever one spawn to settle.
    expect(countCalls(calls, 'harness_spawn')).toBe(1)
    expect(settleSecond).toBeUndefined()
  })
})

describe('AgentPanel a stop that answers after its own run ended (slice 5e review, R3-071b / R3-106)', () => {
  /**
   * `handleStop` was the one async handler on this panel with no generation
   * check on its resolve path -- `handleFrame`, `handleStart`,
   * `handleListOutbox`, `refreshRecovery`, `handleConfirmRecoveryApproval`,
   * `handleRecoveryPublish`, `handleCatalogPreview` and
   * `handleCatalogRepair` all carry one -- and the sequence below reaches
   * it with no timing trick at all: the renderer gives the supervisor
   * 2000 ms to confirm a stop, the run's own terminal `state` frame can
   * land first on its own channel, and the user is free to start the next
   * run in the window that opens.
   *
   * Two defects meet on that path. The older one (R3-106) is the stale
   * stop's badge and its `setActiveId(null)`: run 1's token overwrites run
   * 2's, and nulling run 2's id takes its Stop button away, leaving a live
   * child this surface can never reach again. The newer one (R3-071b) is
   * the synchronous `runActiveRef.current = false` the previous review pass
   * added beside it: it releases the freeze **while run 2's child is live**
   * -- exactly what that ref's own doc comment says must never happen --
   * so Start spawns a third child from a panel whose single-run discipline
   * permits one, and every write this panel freezes comes back under a
   * running process. One generation check closes both.
   */
  it('drops it whole: run 2 keeps its badge and its Stop, no third child is spawned, and the remedies stay frozen under the live run', async () => {
    const channels: LiveChannel[] = []
    const spawned: number[] = []
    let releaseStop: ((state: { state: string; code: number | null }) => void) | undefined
    const calls = mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channels.push((args as { onFrame: LiveChannel }).onFrame)
        const id = 7 + spawned.length
        spawned.push(id)
        return id
      }
      if (cmd === 'harness_stop') {
        return new Promise((resolve) => {
          releaseStop = resolve as (state: { state: string; code: number | null }) => void
        })
      }
      return undefined
    })
    await screen.findByRole('table', { name: 'Misplaced files' })
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })

    // Run 1 is live, and the user clicks Stop.
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await flush()
    expect(releaseStop).toBeDefined()

    // The supervisor has not confirmed yet, and run 1's own terminal frame
    // arrives first on run 1's channel: the run ends, Start is re-enabled.
    act(() => {
      channels[0]!.onmessage({
        stream: 'state',
        body: { id: 7, seq: 3, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })
    await screen.findByText('exited (code 0)')

    // So the user starts run 2 ...
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    expect(spawned).toEqual([7, 8])

    // ... and only now does the stop for run 1 answer.
    act(() => {
      releaseStop?.({ state: 'killed', code: null })
    })
    await flush()

    // Run 2's badge is run 2's.
    expect(screen.getByText('running')).toBeTruthy()
    expect(screen.queryByText('killed')).toBeNull()
    // Run 2 is still reachable: Stop still names a live child (R3-106).
    expect((screen.getByRole('button', { name: 'Stop' }) as HTMLButtonElement).disabled).toBe(
      false,
    )
    // The freeze did not fall under it (R3-071b): Start refuses, and a
    // click on it spawns no third child.
    expect((screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement).disabled).toBe(
      true,
    )
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await flush()
    expect(spawned).toEqual([7, 8])
    // Nor did the write surface come back: the remedies still refuse.
    const row = misplacedTableRow('docs/report.pdf')
    fireEvent.click(within(row).getByRole('button', { name: 'Ignore' }))
    fireEvent.click(within(row).getByRole('button', { name: 'Quarantine' }))
    await flush()
    expect(countCalls(calls, 'misplaced_remedy')).toBe(0)
    expect(screen.queryByLabelText('Quarantine confirmation')).toBeNull()
    // And Stop reaches run 2, not run 1.
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await flush()
    expect(calls.filter((call) => call.cmd === 'harness_stop').at(-1)?.args).toEqual({
      id: 8,
      deadlineMs: 2000,
    })
  })

  it("drops a stale stop that *rejects* too: run 1's refusal never reaches run 2's banner", async () => {
    const channels: LiveChannel[] = []
    const spawned: number[] = []
    let rejectStop: ((reason: unknown) => void) | undefined
    mountWithWorkspace((cmd, args) => {
      if (cmd === 'harness_spawn') {
        channels.push((args as { onFrame: LiveChannel }).onFrame)
        const id = 7 + spawned.length
        spawned.push(id)
        return id
      }
      if (cmd === 'harness_stop') {
        return new Promise((_resolve, reject) => {
          rejectStop = reject
        })
      }
      return undefined
    })
    await screen.findByLabelText('Adapter')
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })

    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await flush()
    act(() => {
      channels[0]!.onmessage({
        stream: 'state',
        body: { id: 7, seq: 3, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })
    await screen.findByText('exited (code 0)')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')

    act(() => {
      rejectStop?.({ code: 'unknown-process', message: 'no such process' })
    })
    await flush()

    expect(screen.queryByRole('alert')).toBeNull()
    expect(screen.getByText('running')).toBeTruthy()
  })

  /**
   * The two tests above catch the three clearing sites this file has
   * **today**; the failure mode they cannot reach is a fourth one added
   * later, because no timing test can be written for code nobody has
   * written yet -- and that is exactly how `handleStop` came to be the one
   * site without a generation check in the first place.
   *
   * So the invariant is held structurally, over the source rather than
   * over a run: **`activeId` is only ever cleared beside the synchronous
   * mirror `runActiveRef`**. A fourth site that forgets the mirror fails
   * here whatever its timing, and so does one that clears the id through a
   * value instead of the literal.
   *
   * The source guard was chosen over funnelling the three sites through a
   * single `endRun()` for that reason alone: the funnel is a convention a
   * fourth site can simply not use, and nothing fails when it does not,
   * while this fails the suite. It is textual, which is its honest limit
   * -- it reads the file as lines, not as a program -- and it is checked
   * against the file it reads by the non-vacuity assertion below.
   */
  it('holds the mirror structurally: every setActiveId(null) in AgentPanel.tsx sits beside a runActiveRef.current = false, and nothing else clears the id', () => {
    // Comment and blank lines dropped, so "beside" means the previous line
    // of *code* -- every one of these sites carries a paragraph of comment
    // between the mirror and the state update.
    const code = PANEL_SOURCE.split('\n')
      .map((line) => line.trim())
      .filter(
        (line) =>
          line !== '' &&
          !line.startsWith('//') &&
          !line.startsWith('*') &&
          !line.startsWith('/*'),
      )

    const clearingSites = code.flatMap((line, index) =>
      line.includes('setActiveId(null)') ? [index] : [],
    )
    // Non-vacuity, the `rustEnumTokens` rule: a guard that found no site
    // would pass forever. There are three run-ending sites and two of them
    // clear the id.
    expect(clearingSites.length).toBeGreaterThanOrEqual(2)
    expect(clearingSites.map((index) => code[index - 1])).toEqual(
      clearingSites.map(() => 'runActiveRef.current = false'),
    )
    // And the id is raised in exactly one place, so no other call can
    // clear it through a nullable value and slip past the check above.
    expect(code.filter((line) => line.includes('setActiveId(') && !line.includes('(null)'))).toEqual(
      ['setActiveId(id)'],
    )
  })
})

describe('AgentPanel a listing row is checked field by field (slice 5d second review, R3-035)', () => {
  /**
   * One entry per field `isMisplacedRow` checks, each carrying a value of
   * the wrong type for that field alone.
   *
   * The fixture the original test used was `[{}]` and `{ name: 'half.pdf' }`
   * -- rows missing everything, which only ever exercised the first check
   * that happened to fail. Deleting any single field's check left the suite
   * green, and the one for `sha256Short` mattered most: the cell renders it
   * through `PlainTextLine`, which calls `Array.from(text)`, so a row
   * without it threw mid-render and -- before the boundary -- took the whole
   * panel with it. Each field gets its own row here, so each check is what
   * the assertion is about.
   */
  const WRONG_TYPED_FIELDS: [keyof MisplacedRow, unknown][] = [
    ['name', 42],
    ['size', '4096'],
    ['sha256', undefined],
    ['sha256Short', undefined],
    ['detectedType', null],
    ['class', 7],
    ['reason', undefined],
    ['remedies', 'quarantine'],
  ]

  it.each(WRONG_TYPED_FIELDS)(
    'drops a listing row whose %s is not the type the DTO promises, keeps the well-formed row beside it, and says the table is incomplete',
    async (field, value) => {
      const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
      mountWrongRoots({
        rows: () => [{ ...MISPLACED_BUNDLE, [field]: value }, MISPLACED_REPORT],
      })
      await screen.findByRole('table', { name: 'Misplaced files' })

      expect(misplacedRows().map((cells) => cells[0])).toEqual(['docs/report.pdf'])
      expect(misplacedIncompleteLine()).toBe(
        'some findings could not be read and are not listed; the table below is incomplete',
      )
      // The section is still standing, and nothing threw on the way: the
      // half-populated row is refused, not repaired and not rendered.
      expect(screen.getByRole('region', { name: 'Wrong roots' })).toBeTruthy()
      expect(remedyButtons('docs/report.pdf')).toEqual([
        'Quarantine',
        'Publish to outbox',
        'Ignore',
      ])
      expect(consoleErrorSpy).not.toHaveBeenCalled()
      consoleErrorSpy.mockRestore()
      cleanup()
      clearMocks()
    },
  )

  it("drops a row whose remedies array is a list of something other than tokens: a row this surface would offer buttons for is refused before it can offer one", async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    mountWrongRoots({
      rows: () => [{ ...MISPLACED_BUNDLE, remedies: ['quarantine', 7] }, MISPLACED_REPORT],
    })
    await screen.findByRole('table', { name: 'Misplaced files' })

    expect(misplacedRows().map((cells) => cells[0])).toEqual(['docs/report.pdf'])
    expect(misplacedIncompleteLine()).not.toBeNull()
    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })
})

/**
 * Every act on this panel that clears the banner on its way in, in one
 * table.
 *
 * R3-030 was recorded as covered, and it was -- for `handleScan` alone.
 * The scan and the remedies each call `setError(null)` on their own way in
 * and only the scan's had a test, so deleting `runRemedy`'s left the whole
 * suite green with a refusal about the quarantine directory standing above
 * a receipt saying a copy had reached the outbox (R3-036).
 *
 * Slice 5e then added three more handlers with the same line in them and
 * no test for any of the three (R3-067) -- the same finding, verbatim, in
 * three new places. A one-off per handler is what let that happen twice,
 * so this is a table: a new act that clears the banner is a row, and an
 * act that stops clearing it fails on its own row.
 *
 * Each scenario raises a real refusal, asserts it is on the screen, then
 * performs the act and waits for the act's *own* evidence of success --
 * never merely for the banner to go, which would pass if the act never
 * ran at all.
 */
describe('AgentPanel an act clears the banner on its way in (slice 5d second review, R3-036; slice 5e review, R3-067)', () => {
  it.each([
    [
      'a remedy',
      async () => {
        let fail = true
        mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) => {
          if (cmd !== 'misplaced_remedy') return undefined
          return fail
            ? Promise.reject({
                code: 'quarantine-unavailable',
                message: 'the quarantine directory could not be used',
              })
            : {
                remedy: 'publish',
                outcome: 'copied-to-outbox',
                name: 'abababab-report.pdf',
                sha256: 'ab'.repeat(32),
                originalKept: true,
                detail: null,
              }
        })
        await screen.findByRole('table', { name: 'Misplaced files' })

        fireEvent.click(
          within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Ignore' }),
        )
        const banner = await screen.findByRole('alert')
        expect(banner.textContent).toBe(
          'quarantine-unavailable: the quarantine directory could not be used',
        )

        fail = false
        fireEvent.click(
          within(misplacedTableRow('docs/report.pdf')).getByRole('button', {
            name: 'Publish to outbox',
          }),
        )
        await waitFor(() => {
          expect(remedyResultLine()).not.toBeNull()
        })
        expect(remedyResultLine()).toContain('copied into the outbox as a new unattributed entry')
      },
    ],
    [
      'a catalog preview',
      async () => {
        let fail = true
        mountCatalog(() =>
          fail
            ? Promise.reject({
                code: 'catalog-unavailable',
                message: 'the project has no catalog to repair',
              })
            : catalogPreview(),
        )
        await waitFor(() => {
          expect(catalogLine()).not.toBeNull()
        })

        fireEvent.click(previewButton())
        const banner = await screen.findByRole('alert')
        expect(banner.textContent).toBe(
          'catalog-unavailable: the project has no catalog to repair',
        )

        fail = false
        fireEvent.click(previewButton())
        await waitFor(() => {
          expect(catalogRepairBlockLines()).not.toHaveLength(0)
        })
      },
    ],
    [
      'a catalog repair',
      async () => {
        let fail = true
        await previewCatalog(catalogPreview(), (cmd) =>
          cmd === 'catalog_repair'
            ? fail
              ? Promise.reject({
                  code: 'repair-refused',
                  message: 'a line refuses the repair',
                })
              : {
                  originalSha256: CATALOG_SHA256,
                  sha256: REPAIRED_SHA256,
                  droppedLines: 1,
                  keptRecords: 2,
                }
            : undefined,
        )
        typeCatalogGate(CATALOG_SHORT)

        fireEvent.click(catalogRepairButton())
        const banner = await screen.findByRole('alert')
        expect(banner.textContent).toBe('repair-refused: a line refuses the repair')

        // `repair-refused` keeps the block and its typed gate, so the
        // retry is one click.
        fail = false
        fireEvent.click(catalogRepairButton())
        await waitFor(() => {
          expect(catalogResultLine()).not.toBeNull()
        })
      },
    ],
    [
      'a recovery approval',
      async () => {
        let fail = true
        mountRecovery([RECOVERY_USABLE], (cmd) =>
          cmd === 'recovery_approve'
            ? fail
              ? Promise.reject({
                  code: 'refused',
                  message: 'the recovery entry is not a regular file',
                })
              : RECOVERY_APPROVAL
            : undefined,
        )
        await screen.findByRole('table', { name: 'Recovery entries' })
        fireEvent.click(
          within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }),
        )
        await screen.findByLabelText('Recovery approval')
        typeRecoveryGate(RECOVERY_SHORT)

        fireEvent.click(recoveryApproveButton())
        const banner = await screen.findByRole('alert')
        expect(banner.textContent).toBe('refused: the recovery entry is not a regular file')

        // Every refusal but `recovery-unknown` keeps the block open with
        // the gate intact, so the retry is one click here too.
        fail = false
        fireEvent.click(recoveryApproveButton())
        await waitFor(() => {
          expect(recoveryRows()[0]?.[7]).toBe(APPROVED_RECOVERY_CELL)
        })
      },
    ],
  ])(
    '%s clears a standing refusal on its way in, so the previous banner never stands above the receipt of the act that worked',
    async (_label, scenario) => {
      await scenario()

      expect(screen.queryByRole('alert')).toBeNull()
    },
  )
})

describe('AgentPanel a state frame is checked before it is read (slice 5d second review, R3-049)', () => {
  /**
   * The listing rows got a structural check this pass; the transcript's own
   * `state` payload did not, and it is the one reachable from a live frame
   * rather than from a fetch. `formatStateEventLine` called
   * `payload.observations.map` at render, so a frame whose `observations`
   * is not a list threw inside the transcript -- which closes the whole
   * Agent panel, taking the wrong-roots table, the remedies, the freeze
   * guards and Stop with it.
   */
  it.each([null, undefined, 'cwd: /work', { key: 'cwd', value: '/work' }, 7])(
    'renders a state frame whose observations is %s as its phase plus a line saying some observations could not be read, rather than throwing mid-render',
    async (observations) => {
      const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
      const channel = await startAndCaptureChannel()

      act(() => {
        channel.onmessage({
          stream: 'event',
          body: {
            id: 7,
            seq: 4,
            droppedBefore: 0,
            kind: 'state',
            payload: { phase: 'init', subtype: null, observations },
          },
        } as unknown as HarnessFrame)
      })

      const transcript = screen.getByLabelText('Agent transcript')
      expect(transcript.textContent).toContain(
        'init, some observations could not be read and are not shown',
      )
      // The panel is still standing, which is the whole point: this frame
      // used to take it down.
      expect(screen.getByRole('button', { name: 'Stop' })).toBeTruthy()
      expect(consoleErrorSpy).not.toHaveBeenCalled()
      consoleErrorSpy.mockRestore()
      cleanup()
      clearMocks()
    },
  )

  it('keeps the observations it can read beside the notice for the ones it cannot, so a partly readable frame is neither dropped whole nor passed off as complete', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    const channel = await startAndCaptureChannel()

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 4,
          droppedBefore: 0,
          kind: 'state',
          payload: {
            phase: 'finished',
            subtype: 'success',
            observations: [
              { key: 'cwd', value: '/work' },
              // One of each half missing, so neither field's check can be
              // dropped without this line noticing: a `key`-less
              // observation renders as `undefined: ...` and a `value`-less
              // one as `...: undefined`, both of which are this surface
              // stating a fact in a word the shell never sent.
              { key: 'model' },
              { value: 'only-a-value' },
              null,
              { key: 'tokens', value: '12' },
            ],
          },
        },
      } as unknown as HarnessFrame)
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toContain(
      'finished, success, cwd: /work, tokens: 12, some observations could not be read and are not shown',
    )
    expect(transcript.textContent).not.toContain('undefined')
    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })

  it('says nothing about dropped observations for a frame whose observations are all readable, so the notice is never permanent furniture', async () => {
    const channel = await startAndCaptureChannel()

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 4,
          droppedBefore: 0,
          kind: 'state',
          payload: {
            phase: 'init',
            subtype: null,
            observations: [{ key: 'cwd', value: '/work' }],
          },
        },
      })
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toContain('init, cwd: /work')
    expect(transcript.textContent).not.toContain('could not be read')
  })
})

describe('AgentPanel a remedy that does not answer (slice 5d second review, R3-042)', () => {
  beforeEach(() => {
    // `shouldAdvanceTime` keeps the fake clock following real time, so
    // Testing Library's own `waitFor` polling still runs while
    // `advanceTimersByTime` drives the notice window.
    vi.useFakeTimers({ shouldAdvanceTime: true })
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  /** The line stated while a remedy has been in flight past the notice window. */
  function remedyUnansweredLine(): string | null {
    return screen.queryByRole('status', { name: 'Remedy unanswered' })?.textContent ?? null
  }

  it('says the remedy has not answered once it has been in flight past the notice window, keeps every remedy and the workspace pick frozen because the request cannot be withdrawn, and takes the line back the moment it answers', async () => {
    // `misplaced_remedy` takes `{ name, sha256, remedy }` and no deadline,
    // unlike `harness_stop`, so the renderer has none to hand it and no way
    // to withdraw a request already made. A shell that never settled left
    // every remedy and the pick frozen for the session with nothing said.
    // The freeze is right -- the file may be part-way out of the project --
    // and the silence was not.
    let settle: ((result: unknown) => void) | undefined
    const calls = mountWrongRoots({ rows: [MISPLACED_REPORT] }, (cmd) =>
      cmd === 'misplaced_remedy'
        ? new Promise((resolve) => {
            settle = resolve
          })
        : undefined,
    )
    await screen.findByRole('table', { name: 'Misplaced files' })
    fireEvent.click(
      within(misplacedTableRow('docs/report.pdf')).getByRole('button', { name: 'Ignore' }),
    )

    // Nothing said while the wait is still ordinary.
    expect(remedyUnansweredLine()).toBeNull()

    act(() => {
      vi.advanceTimersByTime(10_000)
    })

    expect(remedyUnansweredLine()).toBe(
      'the remedy has not answered yet; it may still be running, so nothing here can say whether the file has moved, and the findings stay frozen until it answers',
    )
    // And the freeze is still on, which is the half the notice does not
    // change: the request is out, and this surface cannot take it back.
    expect(remedyButtons('docs/report.pdf')).toEqual([
      'Quarantine',
      'Publish to outbox',
      'Ignore',
    ])
    const row = misplacedTableRow('docs/report.pdf')
    expect(
      (within(row).getByRole('button', { name: 'Quarantine' }) as HTMLButtonElement).disabled,
    ).toBe(true)
    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    expect(countCalls(calls, 'workspace_pick')).toBe(0)
    expect(countCalls(calls, 'misplaced_remedy')).toBe(1)

    if (!settle) throw new Error('misplaced_remedy was not called')
    await act(async () => {
      settle?.({
        remedy: 'ignore',
        outcome: 'ignored',
        name: null,
        sha256: null,
        originalKept: true,
        detail: null,
      })
    })

    await waitFor(() => {
      expect(remedyResultLine()).not.toBeNull()
    })
    expect(remedyUnansweredLine()).toBeNull()
  })
})

describe('AgentPanel duplicate remedy tokens (slice 5d second review, R3-052)', () => {
  it('renders one button per entry of a row whose remedies array repeats a token, with no duplicate React key: nothing on the wire promises the tokens are distinct', async () => {
    // A duplicate key is reported on `console.error`, which this suite
    // treats as a failure signal -- so the assertion below is what catches
    // the regression, not the button count.
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    mountWrongRoots({
      rows: [misplacedRow({ remedies: ['ignore', 'ignore', 'quarantine'] })],
    })
    await screen.findByRole('table', { name: 'Misplaced files' })

    expect(remedyButtons('docs/report.pdf')).toEqual(['Ignore', 'Ignore', 'Quarantine'])
    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })
})

describe('AgentPanel the other same-tick entry points (slice 5d second review, R3-037)', () => {
  /**
   * `runRemedy`'s synchronous ref read had a test; `openQuarantine`'s and
   * `handlePickWorkspace`'s did not, and both could be deleted with the
   * whole suite green. They are the same window on the same tick -- Start
   * raises the run inside a click handler, and every button that reads
   * `runActive` is one render behind it -- and one of them opens the
   * confirmation block for the remedy that deletes a file.
   */
  async function armStartOver(rows: MisplacedRow[]): Promise<{
    calls: Call[]
    start: HTMLButtonElement
  }> {
    const calls = mountWrongRoots({ rows }, (cmd) =>
      cmd === 'harness_spawn'
        ? new Promise<number>(() => {
            // Never settles: the run stays in its spawning window.
          })
        : undefined,
    )
    // The discipline line rather than the table: one of these tests mounts
    // over a project with nothing misplaced, which renders no table at all.
    await waitFor(() => {
      expect(outputDisciplineLine()).not.toBeNull()
    })
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
    const start = screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement
    expect(start.disabled).toBe(false)
    return { calls, start }
  }

  it('opens no quarantine confirmation for a click that lands in the same tick as Start: the block is the first step of the one remedy that deletes a file, and it must not open over a run that has just begun', async () => {
    const { calls, start } = await armStartOver([MISPLACED_REPORT])
    const quarantine = within(misplacedTableRow('docs/report.pdf')).getByRole('button', {
      name: 'Quarantine',
    }) as HTMLButtonElement
    expect(quarantine.disabled).toBe(false)

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      quarantine.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(screen.queryByLabelText('Quarantine confirmation')).toBeNull()
    expect(countCalls(calls, 'harness_spawn')).toBe(1)
  })

  it('opens no workspace picker for a click that lands in the same tick as Start: the project must not move under a run that has just begun', async () => {
    const { calls, start } = await armStartOver([])
    const pick = screen.getByRole('button', { name: 'Pick workspace' }) as HTMLButtonElement
    expect(pick.disabled).toBe(false)

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      pick.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(countCalls(calls, 'workspace_pick')).toBe(0)
    expect(countCalls(calls, 'harness_spawn')).toBe(1)
  })
})

// -- Slice 5e: catalog repair and recovery re-approval --

/** The digest of the catalog a preview read, and the binding a repair sends back. */
const CATALOG_SHA256 = 'ab'.repeat(32)
const CATALOG_SHORT = 'abababab'
/** The digest the repaired catalog carries afterwards. */
const REPAIRED_SHA256 = 'cd'.repeat(32)

const CATALOG_NOT_PREVIEWED_LINE =
  'catalog: not previewed — nothing here has read it yet; previewing reads the whole catalog and writes nothing'

const CATALOG_PREVIEW_UNAVAILABLE_SENTENCE =
  'the repair preview could not be read; this is not a report that the catalog is healthy'

const CATALOG_REPAIR_SCOPE_LINE =
  'the lines above will be REMOVED from the project catalog; the catalog as it stands is copied into the product work area first, and this product offers no way to list, open or restore that copy'

/** A plan a repair would run: one duplicate record to drop, nothing refusing it. */
function catalogPreview(overrides: Partial<CatalogRepairPreview> = {}): CatalogRepairPreview {
  return {
    sha256: CATALOG_SHA256,
    repairable: true,
    drops: [{ line: 4, rule: 'duplicate-record', publicationId: 'cd'.repeat(32) }],
    refusals: [],
    keptRecords: 2,
    ...overrides,
  }
}

/** The plan of a catalog a line refuses: nothing may be dropped (HAP-001-R39). */
const CATALOG_REFUSED_PREVIEW = catalogPreview({
  repairable: false,
  drops: [],
  refusals: [{ line: 7, reason: 'catalog-id-mismatch' }],
  keptRecords: 2,
})

function catalogLine(): string | null {
  return screen.queryByRole('status', { name: 'Catalog plan' })?.textContent ?? null
}

function catalogFaultLine(): string | null {
  return screen.queryByRole('status', { name: 'Catalog preview unavailable' })?.textContent ?? null
}

function catalogResultLine(): string | null {
  return screen.queryByRole('status', { name: 'Catalog repair result' })?.textContent ?? null
}

function previewButton(): HTMLButtonElement {
  return screen.getByRole('button', { name: 'Preview repair' }) as HTMLButtonElement
}

function catalogDropLines(): (string | null)[] {
  const list = screen.queryByRole('list', { name: 'Catalog repair drops' })
  if (!list) return []
  return Array.from(list.querySelectorAll('li')).map((line) => line.textContent)
}

function catalogRefusalLines(): (string | null)[] {
  const list = screen.queryByRole('list', { name: 'Catalog repair refusals' })
  if (!list) return []
  return Array.from(list.querySelectorAll('li')).map((line) => line.textContent)
}

function catalogRepairBlock(): HTMLElement {
  return screen.getByLabelText('Catalog repair confirmation')
}

function catalogRepairBlockLines(): (string | null)[] {
  return Array.from(catalogRepairBlock().querySelectorAll('p')).map((line) => line.textContent)
}

function catalogGate(): HTMLInputElement {
  return screen.getByLabelText(/^Type the short digest \(.*\) to repair$/) as HTMLInputElement
}

function catalogRepairButton(): HTMLButtonElement {
  return screen.getByRole('button', { name: 'Repair catalog' }) as HTMLButtonElement
}

function typeCatalogGate(value: string): void {
  fireEvent.change(catalogGate(), { target: { value } })
}

/** Mounts over a workspace whose `catalog_repair_preview` answers `answer`, with `onCommand` first. */
function mountCatalog(
  answer?: unknown,
  onCommand?: (cmd: string, args: Record<string, unknown>) => unknown,
): Call[] {
  return mountWithWorkspace((cmd, args) => {
    const own = onCommand?.(cmd, args)
    if (own !== undefined) return own
    if (cmd === 'catalog_repair_preview') return answer === undefined ? undefined : answerMock(answer)
    return undefined
  })
}

/** Mounts, clicks Preview repair, and waits for the plan to land. */
async function previewCatalog(
  answer: unknown = catalogPreview(),
  onCommand?: (cmd: string, args: Record<string, unknown>) => unknown,
): Promise<Call[]> {
  const calls = mountCatalog(answer, onCommand)
  await waitFor(() => {
    expect(catalogLine()).not.toBeNull()
  })
  fireEvent.click(previewButton())
  await flush()
  return calls
}

describe('AgentPanel catalog repair section (slice 5e, HAP-001-R23, R39, R40)', () => {
  it('renders a Catalog region beside the transcript, the Candidates, Guidance, Wrong roots and Publications regions -- never inside any of them (RCS-001-R6) -- saying it has not been previewed, with a Preview repair button and no plan, and invoking nothing', async () => {
    const calls = mountCatalog()
    await waitFor(() => {
      expect(catalogLine()).not.toBeNull()
    })

    const region = screen.getByRole('region', { name: 'Catalog' })
    expect(region).not.toBeNull()
    for (const name of ['Agent transcript']) {
      expect(within(region).queryByLabelText(name)).toBeNull()
    }
    expect(
      within(screen.getByRole('region', { name: 'Wrong roots' })).queryByRole('region', {
        name: 'Catalog',
      }),
    ).toBeNull()
    expect(catalogLine()).toBe(CATALOG_NOT_PREVIEWED_LINE)
    expect(catalogFaultLine()).toBeNull()
    expect(catalogDropLines()).toEqual([])
    expect(catalogRefusalLines()).toEqual([])
    expect(screen.queryByLabelText('Catalog repair confirmation')).toBeNull()
    expect(previewButton().disabled).toBe(false)
    // Previewing is a user act: nothing reads the catalog at mount.
    expect(countCalls(calls, 'catalog_repair_preview')).toBe(0)
  })

  it('clicking Preview repair calls catalog_repair_preview with exactly {} and renders the counts, the digest and the repairable verdict, with each drop on its own line named by NUMBER and never by content', async () => {
    const calls = await previewCatalog()

    expect(countCalls(calls, 'catalog_repair_preview')).toBe(1)
    expect(calls.find((call) => call.cmd === 'catalog_repair_preview')?.args).toEqual({})
    expect(catalogLine()).toBe(
      `catalog: 1 drops, 0 refusals, 2 records kept; sha256 short ${CATALOG_SHORT} — a repair would drop the lines below and remove no registration`,
    )
    expect(catalogDropLines()).toEqual([
      'line 4: a later record line for a publication an earlier line already registers; publication cdcdcdcd',
    ])
    expect(catalogRefusalLines()).toEqual([])
  })

  it('renders a dangling alias whose publicationId is null as a stated absence, never as a blank fact', async () => {
    await previewCatalog(
      catalogPreview({ drops: [{ line: 3, rule: 'dangling-alias', publicationId: null }] }),
    )

    expect(catalogDropLines()).toEqual([
      'line 3: an alias line no earlier record line carries; publication not reported',
    ])
  })

  it('renders each refusal by number with what it means -- an owner decision, not a repair -- and offers NO repair block at all for a plan that is not repairable', async () => {
    await previewCatalog(CATALOG_REFUSED_PREVIEW)

    expect(catalogLine()).toBe(
      `catalog: 0 drops, 1 refusals, 2 records kept; sha256 short ${CATALOG_SHORT} — no repair is offered: either a line below may not be dropped, or there is nothing to drop`,
    )
    expect(catalogRefusalLines()).toEqual([
      'line 7: a record line whose catalog identity disagrees with the identity it registers; it is not dropped: this needs an owner decision, not a repair',
    ])
    expect(catalogDropLines()).toEqual([])
    expect(screen.queryByLabelText('Catalog repair confirmation')).toBeNull()
    expect(screen.queryByRole('button', { name: 'Repair catalog' })).toBeNull()
  })

  it('renders an unparsable line the same way: named, refused, and left where it is', async () => {
    await previewCatalog(
      catalogPreview({ repairable: false, drops: [], refusals: [{ line: 2, reason: 'unparsable' }] }),
    )

    expect(catalogRefusalLines()).toEqual([
      'line 2: a line this version cannot read; it is not dropped: this needs an owner decision, not a repair',
    ])
  })

  // The third refusal token, which `dto.rs` has emitted since the Rust fix
  // round added it and this surface had no arm for: it fell through to the
  // unrecognized-token fallback and rendered the wire token itself, raw, on
  // a surface whose stated discipline is fixed copy per closed token
  // (R1-001 / R1-002 / R1-011). The copy has to say what the *other* thing
  // is, because "duplicate" alone is what makes dropping it look safe.
  it('renders a duplicate across asset roots as fixed copy naming the second registration, never the raw wire token', async () => {
    await previewCatalog(
      catalogPreview({
        repairable: false,
        drops: [],
        refusals: [{ line: 5, reason: 'duplicate-across-asset-roots' }],
      }),
    )

    const [line] = catalogRefusalLines()
    expect(line).not.toContain('duplicate-across-asset-roots')
    expect(line).toBe(
      'line 5: a record line for a publication an earlier line already registers, under a different asset root, so each registers an artifact of its own; it is not dropped: this needs an owner decision, not a repair',
    )
  })

  it('a repairable plan opens the confirmation block bound to it -- the digest, its short form, the counts, the sentence saying the lines will be REMOVED and that nothing here restores the copy, the act-as line, a gate naming the short digest, an empty input and a disabled button -- invoking nothing', async () => {
    const calls = await previewCatalog()

    expect(countCalls(calls, 'catalog_repair')).toBe(0)
    expect(catalogRepairBlockLines()).toEqual([
      `sha256: ${CATALOG_SHA256}`,
      `sha256 short: ${CATALOG_SHORT}`,
      'lines to drop: 1',
      'records kept: 2',
      CATALOG_REPAIR_SCOPE_LINE,
      ACT_AS_LINE,
    ])
    expect(catalogGate().value).toBe('')
    expect(catalogRepairButton().disabled).toBe(true)
  })
})

describe('AgentPanel catalog repair gate (slice 5e, TM-001-R1/R7)', () => {
  it.each([
    ['the fixed word', 'repair'],
    ['the uppercase digest', CATALOG_SHORT.toUpperCase()],
    ['a seven-character prefix', CATALOG_SHORT.slice(0, 7)],
    ['a nine-character prefix', CATALOG_SHA256.slice(0, 9)],
    ['the same digest with a trailing space', `${CATALOG_SHORT} `],
    ['the same digest with a leading space', ` ${CATALOG_SHORT}`],
    ['the empty string', ''],
    ['the full 64-hex digest', CATALOG_SHA256],
  ])('leaves the button disabled for %s, and sends no catalog_repair', async (_label, typed) => {
    const calls = await previewCatalog()

    typeCatalogGate(typed)

    expect(catalogRepairButton().disabled).toBe(true)
    fireEvent.click(catalogRepairButton())
    await flush()
    expect(countCalls(calls, 'catalog_repair')).toBe(0)
  })

  it('refuses a plan whose sha256 is empty: the gate the label names is then empty too, and an empty input would otherwise satisfy it in front of a rewrite of the project catalog', async () => {
    const calls = await previewCatalog(catalogPreview({ sha256: '' }))

    expect(catalogGate().value).toBe('')
    expect(catalogRepairButton().disabled).toBe(true)
    typeCatalogGate('')
    expect(catalogRepairButton().disabled).toBe(true)
    fireEvent.click(catalogRepairButton())
    await flush()
    expect(countCalls(calls, 'catalog_repair')).toBe(0)
  })

  it("nothing pre-fills the gate: neither the plan's own digest arriving nor a programmatic value with no input event enables it; only the user's own typing does", async () => {
    const calls = await previewCatalog()

    expect(catalogGate().parentElement?.querySelector('label')?.textContent).toBe(
      `Type the short digest (${CATALOG_SHORT}) to repair`,
    )
    expect(catalogGate().value).toBe('')
    expect(catalogRepairButton().disabled).toBe(true)

    catalogGate().value = CATALOG_SHORT
    await flush()
    expect(catalogGate().value).toBe(CATALOG_SHORT)
    expect(catalogRepairButton().disabled).toBe(true)
    expect(countCalls(calls, 'catalog_repair')).toBe(0)

    // (React's value tracker reports a change event carrying the string
    // already set on the node as no change, so the typed sequence passes
    // through another value first -- a test-harness detail, the shape the
    // slice-5d quarantine gate's own test records.)
    typeCatalogGate('')
    expect(catalogRepairButton().disabled).toBe(true)
    typeCatalogGate(CATALOG_SHORT)
    expect(catalogRepairButton().disabled).toBe(false)
  })
})

describe('AgentPanel catalog repair (slice 5e, D2)', () => {
  it("confirming calls catalog_repair with exactly { sha256 } -- the plan's own full digest, never the typed value -- then posts the receipt, drops the plan and its block, and reads the publications afresh because the catalog they come from has just been rewritten", async () => {
    const calls = await previewCatalog(catalogPreview(), (cmd) =>
      cmd === 'catalog_repair'
        ? {
            originalSha256: CATALOG_SHA256,
            sha256: REPAIRED_SHA256,
            droppedLines: 1,
            keptRecords: 2,
          }
        : undefined,
    )
    typeCatalogGate(CATALOG_SHORT)
    const before = calls.length

    fireEvent.click(catalogRepairButton())
    await flush()

    expect(countCalls(calls, 'catalog_repair')).toBe(1)
    expect(calls.find((call) => call.cmd === 'catalog_repair')?.args).toEqual({
      sha256: CATALOG_SHA256,
    })
    expect(catalogResultLine()).toBe(
      'catalog repaired: 1 lines dropped, 2 records kept; was abababab, now cdcdcdcd',
    )
    expect(catalogLine()).toBe(CATALOG_NOT_PREVIEWED_LINE)
    expect(screen.queryByLabelText('Catalog repair confirmation')).toBeNull()
    expect(calls.slice(before).map((call) => call.cmd)).toContain('publications_list')
  })

  it('closes the block and drops the plan for catalog-changed -- the plan it was bound to is stale by definition -- so the next act has to be a fresh preview', async () => {
    const calls = await previewCatalog(catalogPreview(), (cmd) =>
      cmd === 'catalog_repair'
        ? Promise.reject({
            code: 'catalog-changed',
            message: 'the catalog changed since it was previewed; preview it again',
          })
        : undefined,
    )
    typeCatalogGate(CATALOG_SHORT)

    fireEvent.click(catalogRepairButton())
    await flush()

    expect((await screen.findByRole('alert')).textContent).toBe(
      'catalog-changed: the catalog changed since it was previewed; preview it again',
    )
    expect(screen.queryByLabelText('Catalog repair confirmation')).toBeNull()
    expect(catalogLine()).toBe(CATALOG_NOT_PREVIEWED_LINE)
    expect(catalogResultLine()).toBeNull()
    expect(countCalls(calls, 'catalog_repair')).toBe(1)
  })

  it('keeps the block and the typed gate for every other refusal, so the user can read the banner and try again', async () => {
    await previewCatalog(catalogPreview(), (cmd) =>
      cmd === 'catalog_repair'
        ? Promise.reject({
            code: 'repair-refused',
            message: 'the catalog needs no repair',
          })
        : undefined,
    )
    typeCatalogGate(CATALOG_SHORT)

    fireEvent.click(catalogRepairButton())
    await flush()

    expect((await screen.findByRole('alert')).textContent).toBe(
      'repair-refused: the catalog needs no repair',
    )
    expect(screen.queryByLabelText('Catalog repair confirmation')).not.toBeNull()
    expect(catalogGate().value).toBe(CATALOG_SHORT)
    expect(catalogRepairButton().disabled).toBe(false)
  })

  it.each([
    ['catalog-changed', 'the catalog changed since it was previewed; preview it again'],
    [
      'repair-refused',
      'a line of the catalog registers an artifact and needs an owner decision, not a repair',
    ],
    ['catalog-unavailable', 'the catalog could not be written'],
    ['invalid-request', 'the digest is not 64 hex characters'],
    ['run-active', 'a run is active; approve or publish once it has ended'],
    ['work-area-invalid', 'the pre-repair copy could not be written to the product work area'],
    ['workspace-unavailable', 'no workspace has been picked yet'],
  ])(
    'renders %s from catalog_repair as a plain catalogue code with its fixed message, no "untrusted" and no detail',
    async (code, message) => {
      await previewCatalog(catalogPreview(), (cmd) =>
        cmd === 'catalog_repair'
          ? Promise.reject({
              code,
              message,
              detail: { recordedSha256Short: 'aaaaaaaa', observedSha256Short: 'bbbbbbbb' },
            })
          : undefined,
      )
      typeCatalogGate(CATALOG_SHORT)

      fireEvent.click(catalogRepairButton())

      const banner = await screen.findByRole('alert')
      expect(banner.textContent).toBe(`${code}: ${message}`)
      expect(banner.textContent).not.toContain('untrusted')
      expect(banner.textContent).not.toContain('aaaaaaaa')
    },
  )

  it.each([
    ['catalog-unavailable', 'the project has no catalog to repair'],
    ['workspace-unavailable', 'no workspace has been picked yet'],
  ])(
    'renders %s from catalog_repair_preview as a plain catalogue code, and says the plan could not be read rather than leaving the catalog looking healthy',
    async (code, message) => {
      await previewCatalog(() => Promise.reject({ code, message }))

      const banner = await screen.findByRole('alert')
      expect(banner.textContent).toBe(`${code}: ${message}`)
      // The fault line stands *instead of* the not-previewed one: a preview
      // that was asked for and did not answer is not a catalog nothing has
      // read yet, and rendering both would make one of the two false.
      expect(catalogFaultLine()).toBe(CATALOG_PREVIEW_UNAVAILABLE_SENTENCE)
      expect(catalogLine()).toBeNull()
    },
  )
})

describe('AgentPanel catalog fail-safe and guards (slice 5e)', () => {
  it.each([
    ['not an object', 'corrupt'],
    ['a plan with no arrays', { sha256: CATALOG_SHA256, repairable: true, keptRecords: 2 }],
    [
      'a drop that is not a drop',
      { ...catalogPreview(), drops: [{ line: 4 }] },
    ],
    [
      'a refusal that is not a refusal',
      { ...catalogPreview(), refusals: [{ reason: 'unparsable' }] },
    ],
    // `drops` alone, with `refusals` the list its DTO promises: the two
    // checks are separate and each has to be the one that fails somewhere,
    // or one of them is never what refuses a payload (measured -- with only
    // the "no arrays" case above, dropping the `drops` check left the suite
    // green).
    ['a plan whose drops is not a list', { ...catalogPreview(), drops: 'one' }],
    ['a plan whose refusals is not a list', { ...catalogPreview(), refusals: 'none' }],
    // One case per remaining field check (R3-062, R3-063). Each of these
    // was removable on its own with the suite green, because every payload
    // above fails more than one check at a time -- and each protects a
    // different stated failure: the digest reaches `shortDigest(undefined)`
    // and throws mid-render, which closes the whole Agent panel; the count
    // renders `undefined records kept` as a fact; and `repairable: 'yes'`
    // is truthy, so it opens the repair confirmation block and its Repair
    // button over a plan the shell never called repairable.
    ['a plan with no sha256', { ...catalogPreview(), sha256: undefined }],
    ['a plan whose repairable is a string', { ...catalogPreview(), repairable: 'yes' }],
    ['a plan with no keptRecords', { ...catalogPreview(), keptRecords: undefined }],
    // And one per field of a drop, for the same reason: `{ line: 4 }`
    // above fails the rule check and the identity check together, so
    // neither is ever the one that refuses a payload.
    [
      'a drop with no rule',
      { ...catalogPreview(), drops: [{ line: 4, publicationId: PUBLICATION_ID }] },
    ],
    [
      'a drop with no line',
      { ...catalogPreview(), drops: [{ rule: 'dangling-alias', publicationId: null }] },
    ],
    [
      'a drop whose publicationId is neither string nor null',
      { ...catalogPreview(), drops: [{ line: 4, rule: 'duplicate-record', publicationId: 7 }] },
    ],
    // The refusal guard's second field, for the same reason: the case
    // above carries a `reason` and no `line`.
    ['a refusal with no reason', { ...catalogPreview(), refusals: [{ line: 9 }] }],
  ])(
    'renders no plan and no thrown render for %s, and says the preview could not be read',
    async (_label, payload) => {
      const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
      await previewCatalog(payload)

      expect(catalogLine()).toBeNull()
      expect(catalogFaultLine()).toBe(CATALOG_PREVIEW_UNAVAILABLE_SENTENCE)
      expect(screen.queryByLabelText('Catalog repair confirmation')).toBeNull()
      // And **no banner**: a payload that is not the plan its DTO promises
      // is refused by the shape check and stated on the line, not raised as
      // an error the user could act on. This is also what separates the
      // `drops`-is-a-list check from the `TypeError` that `.every` would
      // otherwise throw into the same `catch` -- measured: without the
      // assertion, dropping that check left the suite green.
      expect(screen.queryByRole('alert')).toBeNull()
      expect(screen.queryByRole('region', { name: 'Agent' })).not.toBeNull()
      expect(consoleErrorSpy).not.toHaveBeenCalled()
      consoleErrorSpy.mockRestore()
    },
  )

  // A new preview replaces the old plan, and the gate and the receipt
  // belong to the old plan: the gate confirms a digest the new plan may
  // not carry, and the receipt describes a repair that already happened.
  // Both lines were in `handleCatalogPreview` and neither was tested, so
  // each was removable with the suite green (R3-073). A gate left standing
  // is the one with teeth: it is the typed confirmation in front of a
  // rewrite of the project's Catalog.
  it('clears the typed gate when a new preview replaces the plan it was typed for', async () => {
    await previewCatalog()
    typeCatalogGate(CATALOG_SHORT)
    expect(catalogGate().value).toBe(CATALOG_SHORT)
    expect(catalogRepairButton().disabled).toBe(false)

    fireEvent.click(previewButton())
    await flush()

    expect(catalogGate().value).toBe('')
    expect(catalogRepairButton().disabled).toBe(true)
  })

  it('clears the last repair receipt when a new preview is taken, so a line about a finished repair never stands over a fresh plan', async () => {
    await previewCatalog(catalogPreview(), (cmd) =>
      cmd === 'catalog_repair'
        ? {
            originalSha256: CATALOG_SHA256,
            sha256: REPAIRED_SHA256,
            droppedLines: 1,
            keptRecords: 2,
          }
        : undefined,
    )
    typeCatalogGate(CATALOG_SHORT)
    fireEvent.click(catalogRepairButton())
    await waitFor(() => {
      expect(catalogResultLine()).not.toBeNull()
    })

    fireEvent.click(previewButton())
    await flush()

    expect(catalogResultLine()).toBeNull()
  })

  it('previewing stays live while a run is active -- the shell takes no lock for it and seeing what is wrong is not a write -- and the answer still renders', async () => {
    let channel: LiveChannel | undefined
    const calls = mountCatalog(catalogPreview(), (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channel = (args as { onFrame: LiveChannel }).onFrame
        return 7
      }
      return undefined
    })
    await waitFor(() => {
      expect(catalogLine()).not.toBeNull()
    })
    await startRunOverWorkspace()

    expect(previewButton().disabled).toBe(false)
    fireEvent.click(previewButton())
    await flush()

    expect(countCalls(calls, 'catalog_repair_preview')).toBe(1)
    expect(catalogDropLines()).toHaveLength(1)

    if (!channel) throw new Error('harness_spawn was not called')
    await endRun(channel)
  })

  it('freezes the repair while a run is active: the gate and the button are disabled, a click on the button invokes nothing, and the typed gate survives the run', async () => {
    let channel: LiveChannel | undefined
    const calls = await previewCatalog(catalogPreview(), (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channel = (args as { onFrame: LiveChannel }).onFrame
        return 7
      }
      return undefined
    })
    typeCatalogGate(CATALOG_SHORT)
    expect(catalogRepairButton().disabled).toBe(false)

    await startRunOverWorkspace()

    expect(catalogGate().disabled).toBe(true)
    expect(catalogRepairButton().disabled).toBe(true)
    fireEvent.click(catalogRepairButton())
    await flush()
    expect(countCalls(calls, 'catalog_repair')).toBe(0)
    expect(catalogGate().value).toBe(CATALOG_SHORT)

    if (!channel) throw new Error('harness_spawn was not called')
    await endRun(channel)
    expect(catalogRepairButton().disabled).toBe(false)
  })

  it('refuses a repair click batched into the same tick as Start, when both the button and the closure are still one render behind the run', async () => {
    const calls = await previewCatalog(catalogPreview(), (cmd) =>
      cmd === 'harness_spawn' ? 7 : undefined,
    )
    typeCatalogGate(CATALOG_SHORT)
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
    const start = screen.getByRole('button', { name: 'Start' })

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      catalogRepairButton().dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(countCalls(calls, 'catalog_repair')).toBe(0)
  })

  it('refuses a second preview and a second repair that land before React has re-rendered the disabled buttons: one read per click, one rewrite per confirmed gate', async () => {
    const calls = mountCatalog(
      () =>
        new Promise(() => {
          // Never settles: the preview stays in flight for both clicks.
        }),
    )
    await waitFor(() => {
      expect(catalogLine()).not.toBeNull()
    })

    act(() => {
      previewButton().dispatchEvent(new MouseEvent('click', { bubbles: true }))
      previewButton().dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()
    expect(countCalls(calls, 'catalog_repair_preview')).toBe(1)

    clearMocks()
    cleanup()

    const repairCalls = await previewCatalog(catalogPreview(), (cmd) =>
      cmd === 'catalog_repair'
        ? new Promise(() => {
            // Never settles: the repair stays in flight for both clicks.
          })
        : undefined,
    )
    typeCatalogGate(CATALOG_SHORT)
    expect(catalogRepairButton().disabled).toBe(false)

    act(() => {
      catalogRepairButton().dispatchEvent(new MouseEvent('click', { bubbles: true }))
      catalogRepairButton().dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()
    expect(countCalls(repairCalls, 'catalog_repair')).toBe(1)
  })

  it('renders an unrecognized rule and an unrecognized refusal reason as the raw token, visible and inert, with the section still standing', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    await previewCatalog({
      sha256: CATALOG_SHA256,
      repairable: false,
      drops: [{ line: 1, rule: 'schema-2-record', publicationId: null }],
      refusals: [{ line: 2, reason: 'signature-unknown' }],
      keptRecords: 0,
    })

    expect(catalogDropLines()).toEqual(['line 1: schema-2-record; publication not reported'])
    expect(catalogRefusalLines()).toEqual([
      'line 2: signature-unknown; it is not dropped: this needs an owner decision, not a repair',
    ])
    expect(screen.queryByRole('region', { name: 'Catalog' })).not.toBeNull()
    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })

  it("renders a drop's publication identity and the plan's digests as plain text with no markup, no anchor and no control or override character reaching the DOM", async () => {
    const esc = String.fromCharCode(0x1b)
    const rlo = String.fromCodePoint(0x202e)
    await previewCatalog({
      // The block renders the plan's own digest in full, which is where a
      // markup-shaped payload has room to show it stays literal; the
      // drop's publication identity is shown in its short form, so its
      // control and override characters are checked for absence instead.
      sha256: `<b>bold</b>${esc}${rlo}${'a'.repeat(50)}`,
      repairable: true,
      drops: [{ line: 1, rule: 'duplicate-record', publicationId: `${esc}${rlo}abcdef` }],
      refusals: [],
      keptRecords: 1,
    })

    const region = screen.getByRole('region', { name: 'Catalog' })
    expect(region.querySelector('b')).toBeNull()
    expect(region.querySelector('a')).toBeNull()
    expect(region.querySelector('[href]')).toBeNull()
    expect(region.textContent).toContain('<b>bold</b>')
    expect(region.textContent).not.toContain(esc)
    expect(region.textContent).not.toContain(rlo)
  })
})

// -- Slice 5e: the recovery listing and its re-approval --

/** The digest one recovery entry is filed under, and its short form. */
const RECOVERY_SHA256 = `9d3f2a10${'e'.repeat(56)}`
const RECOVERY_SHORT = '9d3f2a10'
/** The publication whose `outbox-escape` preserved those bytes -- a location fact, never provenance. */
const ESCAPED_PUBLICATION_ID = '99'.repeat(32)

const RECOVERY_ADVISORY_LINE =
  'advisory: these are bytes a publication held when its outbox path stopped naming them; re-publishing one is a fresh approval no standing policy covers, and nothing here ever removes an entry'

const RECOVERY_UNAVAILABLE_SENTENCE =
  'the recovery entries could not be read; this is not a report that there are none'

const RECOVERY_NO_WORKSPACE_SENTENCE =
  'no workspace is active, so the recovery entries were not read; this is not a report that there are none'

const RECOVERY_ROWS_DROPPED_SENTENCE =
  'some recovery entries could not be read and are not listed; the table below is incomplete'

const RECOVERY_UNUSABLE_MARK =
  'unusable: it did not open as a regular file with a link count of one, or its bytes no longer hash to the digest it is filed under; it cannot be approved'

const RECOVERY_APPROVAL_SCOPE_LINE =
  're-publishing registers these bytes under the identity they hash to, which is not always the identity of the publication they were recovered from; the recovery entry itself is kept'

const RECOVERY_UNAPPROVABLE_CLASS_MARK =
  'this class cannot be approved for publication: only a generated-heavy entry can be, and the class is read from the name above'

const RECOVERY_DEVICE_SCOPE_LINE =
  'these entries belong to this device, not to this project; approving one registers those bytes in the project that is active now, under its identity and its asset root'

const RECOVERY_DEVICE_WIDE_LINE =
  'this list is every recovery entry this device holds, including entries preserved while another project was open; it is not filtered by the active project'

/** One recovery entry (`docs/spike-log.md` § Slice 5e, IPC shapes). */
function recoveryEntry(overrides: Partial<RecoveryEntry> = {}): RecoveryEntry {
  return {
    sha256: RECOVERY_SHA256,
    size: 4096,
    recoveredFrom: ESCAPED_PUBLICATION_ID,
    recoveredAt: 1_725_782_400_000,
    displayName: 'report.pdf',
    class: 'generated-heavy',
    usable: true,
  ...overrides,
  }
}

const RECOVERY_USABLE = recoveryEntry()
const RECOVERY_UNUSABLE = recoveryEntry({
  sha256: `11111111${'f'.repeat(56)}`,
  size: null,
  class: null,
  usable: false,
})

/** `recovery_approve`'s payload: the fifteen-key approval, `recoveredFrom` the escaped publication. */
const RECOVERY_APPROVAL: ArtifactApproval = {
  approvalId: '7c44aa0195e1b3d2',
  publicationId: PUBLICATION_ID,
  runId: null,
  name: RECOVERY_SHA256,
  displayName: 'report.pdf',
  sha256Short: RECOVERY_SHORT,
  size: 4096,
  detectedType: 'pdf',
  class: 'generated-heavy',
  attribution: { kind: 'unattributed' },
  assetRootId: 'main',
  actAs: 'device-local-user',
  approvedAt: 1725782401000,
  recoveredFrom: ESCAPED_PUBLICATION_ID,
  handleHeld: true,
}

const APPROVED_RECOVERY_CELL = 'approved 7c44aa0195e1b3d2 — report.pdf, asset root main Publish'

function recoveryCountLine(): string | null {
  return screen.queryByRole('status', { name: 'Recovery count' })?.textContent ?? null
}

function recoveryUnavailableLine(): string | null {
  return screen.queryByRole('status', { name: 'Recovery entries unavailable' })?.textContent ?? null
}

function recoveryNoWorkspaceLine(): string | null {
  return screen.queryByRole('status', { name: 'Recovery entries not read' })?.textContent ?? null
}

function recoveryIncompleteLine(): string | null {
  return screen.queryByRole('status', { name: 'Recovery entries incomplete' })?.textContent ?? null
}

function recoveryTable(): HTMLElement {
  return screen.getByRole('table', { name: 'Recovery entries' })
}

function recoveryRows(): string[][] {
  return Array.from(recoveryTable().querySelectorAll('tbody tr')).map((row) =>
    Array.from(row.querySelectorAll('td')).map((cell) => cell.textContent ?? ''),
  )
}

function recoveryTableRow(short: string): HTMLElement {
  const row = Array.from(recoveryTable().querySelectorAll('tbody tr')).find(
    (candidate) => candidate.querySelector('td')?.textContent === short,
  )
  if (!row) throw new Error(`no recovery row for ${short}`)
  return row as HTMLElement
}

function recoveryApprovalBlock(): HTMLElement {
  return screen.getByLabelText('Recovery approval')
}

function recoveryApprovalLines(): (string | null)[] {
  return Array.from(recoveryApprovalBlock().querySelectorAll('p')).map((line) => line.textContent)
}

function recoveryGate(): HTMLInputElement {
  return screen.getByLabelText(/^Type the short digest \(.*\) to approve$/) as HTMLInputElement
}

function recoveryApproveButton(): HTMLButtonElement {
  return screen.getByRole('button', { name: 'Approve recovery entry' }) as HTMLButtonElement
}

function typeRecoveryGate(value: string): void {
  fireEvent.change(recoveryGate(), { target: { value } })
}

/** Mounts over a workspace whose `recovery_list` answers `entries`, with `onCommand` first. */
function mountRecovery(
  entries: unknown = [RECOVERY_USABLE],
  onCommand?: (cmd: string, args: Record<string, unknown>) => unknown,
): Call[] {
  return mountWithWorkspace((cmd, args) => {
    const own = onCommand?.(cmd, args)
    if (own !== undefined) return own
    if (cmd === 'recovery_list') return answerMock(entries)
    return undefined
  })
}

/** Mounts over one usable entry and opens its approval block. */
async function openRecoveryApprovalBlock(
  onCommand?: (cmd: string, args: Record<string, unknown>) => unknown,
  entries: unknown = [RECOVERY_USABLE],
): Promise<Call[]> {
  const calls = mountRecovery(entries, onCommand)
  await screen.findByRole('table', { name: 'Recovery entries' })
  fireEvent.click(within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }))
  await screen.findByLabelText('Recovery approval')
  return calls
}

describe('AgentPanel recovery listing (slice 5e, HAP-001-R18)', () => {
  it('reads recovery_list with exactly {} on mount and renders a Recovery region beside the other regions -- never inside any of them -- with its advisory line, the count, and one row per entry: the digest short, the size, when, what it was recovered from, and whether it is usable', async () => {
    const calls = mountRecovery([RECOVERY_USABLE])
    await screen.findByRole('table', { name: 'Recovery entries' })

    expect(countCalls(calls, 'recovery_list')).toBe(1)
    expect(calls.find((call) => call.cmd === 'recovery_list')?.args).toEqual({})
    const region = screen.getByRole('region', { name: 'Recovery' })
    expect(within(region).queryByLabelText('Agent transcript')).toBeNull()
    expect(
      within(screen.getByRole('region', { name: 'Catalog' })).queryByRole('region', {
        name: 'Recovery',
      }),
    ).toBeNull()
    expect(within(region).getByText(RECOVERY_ADVISORY_LINE)).not.toBeNull()
    expect(recoveryCountLine()).toBe('recovery entries: 1')
    expect(Array.from(recoveryTable().querySelectorAll('th')).map((th) => th.textContent)).toEqual([
      'sha256 short',
      'name',
      'size',
      'recovered at',
      'recovered from',
      'class',
      'usable',
      'action',
    ])
    expect(recoveryRows()).toEqual([
      [
        RECOVERY_SHORT,
        'report.pdf',
        '4096',
        '2024-09-08T08:00:00.000Z',
        '99999999',
        'generated-heavy',
        'yes',
        'Approve',
      ],
    ])
    expect(recoveryUnavailableLine()).toBeNull()
  })

  // R1-004: the approval decides what gets registered and written, and
  // until now the surface showed neither of the two facts that decide it.
  // The name is the one the re-publication files the artifact under, and
  // the class is read off that name -- so they are shown together, before
  // the decision, exactly as the shell derives them.
  it('shows the name the re-publication would register the entry under and the class read off it, both of them the shell\'s own derivation', async () => {
    mountRecovery([recoveryEntry({ displayName: 'quarterly report.pdf' })])
    await screen.findByRole('table', { name: 'Recovery entries' })

    expect(recoveryRows()[0]?.[1]).toBe('quarterly report.pdf')
    expect(recoveryRows()[0]?.[5]).toBe('generated-heavy')
  })

  // The digest fallback (D9): with no approval for the escaped publication
  // in this device's journal the shell names the entry by its own digest,
  // and the surface shows that rather than a blank cell -- which would read
  // as "it has no name".
  it('shows a digest-named entry under its digest, never as a blank name', async () => {
    mountRecovery([recoveryEntry({ displayName: RECOVERY_SHA256 })])
    await screen.findByRole('table', { name: 'Recovery entries' })

    expect(recoveryRows()[0]?.[1]).toBe(RECOVERY_SHA256)
  })

  // The class is the fact that refuses the approval, and an executable
  // recovered name is exactly the case that flips it (HAP-001-R4 is
  // name-and-type, never content shape). The entry's bytes are still what
  // it is filed under, so `usable` says yes -- and offering Approve anyway
  // would send the user into a `refused` the surface could have shown
  // first. The `usable` discipline, applied to the other refusing fact:
  // listed, with the reason said, and no button.
  it('marks a usable entry whose class is not generated-heavy as one the approval will refuse, and offers no Approve button for it', async () => {
    mountRecovery([recoveryEntry({ displayName: 'installer.exe', class: 'executable' })])
    await screen.findByRole('table', { name: 'Recovery entries' })

    const row = recoveryRows()[0]
    expect(row?.[5]).toBe(`executable ${RECOVERY_UNAPPROVABLE_CLASS_MARK}`)
    expect(row?.[6]).toBe('yes')
    expect(row?.[7]).toBe('')
    expect(
      within(recoveryTableRow(RECOVERY_SHORT)).queryByRole('button', { name: 'Approve' }),
    ).toBeNull()
    // A `<mark>`, like the unusable one beside it (R3-074).
    const mark = recoveryTableRow(RECOVERY_SHORT).querySelector('mark')
    expect(mark?.textContent).toBe(RECOVERY_UNAPPROVABLE_CLASS_MARK)
  })

  // An entry whose probe yielded nothing was classified by nothing, and
  // `null` is said as the stated absence every other null fact on this
  // surface is -- never as a class token standing in for one that was
  // never derived.
  it('states an unclassified entry as a null fact rather than inventing a class for it', async () => {
    mountRecovery([RECOVERY_UNUSABLE])
    await screen.findByRole('table', { name: 'Recovery entries' })

    expect(recoveryRows()[0]?.[5]).toBe('—')
  })

  it('lists an unusable entry rather than hiding it, states the size it could not read as a null fact, explains why it is unusable and offers no Approve button for it', async () => {
    mountRecovery([RECOVERY_USABLE, RECOVERY_UNUSABLE])
    await screen.findByRole('table', { name: 'Recovery entries' })

    expect(recoveryCountLine()).toBe('recovery entries: 2')
    expect(recoveryRows()[1]).toEqual([
      '11111111',
      'report.pdf',
      '—',
      '2024-09-08T08:00:00.000Z',
      '99999999',
      // No class: the probe yielded nothing to classify, so nothing was.
      // The unusable mark says why there is no button; a second mark for
      // the class would not add a reason (R1-004).
      '—',
      `no ${RECOVERY_UNUSABLE_MARK}`,
      '',
    ])
    expect(
      within(recoveryTableRow('11111111')).queryByRole('button', { name: 'Approve' }),
    ).toBeNull()
    expect(
      within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }),
    ).not.toBeNull()
    // The mark is a `<mark>`, not just the words (R3-074). Asserting the
    // cell's text alone leaves the element unpinned, and the element is the
    // difference between a degraded fact the surface calls out and one that
    // reads as ordinary prose beside the value it contradicts -- the same
    // element every other degraded marker on this panel uses.
    const mark = recoveryTableRow('11111111').querySelector('mark')
    expect(mark).not.toBeNull()
    expect(mark?.textContent).toBe(RECOVERY_UNUSABLE_MARK)
  })

  // R1-007: `workspace-unavailable` is the shell's answer at idle, not a
  // read that failed -- `refreshOutboxStatus` and `refreshPublications`
  // have always told the two apart and this fetch did not, so the panel
  // said "could not be read; this is not a report that there are none"
  // before a workspace was ever picked. That made a genuine read failure
  // indistinguishable from idle, which is the one thing the sentence
  // exists to prevent. Its own accessible name, the R3-047 shape.
  it('says the entries were not read because no workspace is active -- never that they could not be read -- when recovery_list answers workspace-unavailable', async () => {
    mountRecovery(() => Promise.reject({ code: 'workspace-unavailable', message: 'none' }))
    await waitFor(() => {
      expect(recoveryNoWorkspaceLine()).toBe(RECOVERY_NO_WORKSPACE_SENTENCE)
    })

    expect(recoveryUnavailableLine()).toBeNull()
    // Still not the count: `recovery entries: 0` is a claim about this
    // device that a listing nobody made must not make either.
    expect(recoveryCountLine()).toBeNull()
    expect(screen.queryByRole('table', { name: 'Recovery entries' })).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('keeps the two apart: a read that really failed still says it could not be read, and says nothing about a workspace', async () => {
    mountRecovery(() =>
      Promise.reject({ code: 'work-area-invalid', message: 'the journal could not be read' }),
    )
    await waitFor(() => {
      expect(recoveryUnavailableLine()).toBe(RECOVERY_UNAVAILABLE_SENTENCE)
    })

    expect(recoveryNoWorkspaceLine()).toBeNull()
  })

  it('renders no table and says the entries could not be read when recovery_list rejects, rather than the empty table a device with nothing preserved renders', async () => {
    mountRecovery(() =>
      Promise.reject({ code: 'work-area-invalid', message: 'the publication journal could not be read' }),
    )
    await waitFor(() => {
      expect(recoveryUnavailableLine()).toBe(RECOVERY_UNAVAILABLE_SENTENCE)
    })

    expect(screen.queryByRole('table', { name: 'Recovery entries' })).toBeNull()
    // The count is not rendered at all: `recovery entries: 0` is a claim
    // about this device, and a read that failed must not make it.
    expect(recoveryCountLine()).toBeNull()
    // An automatic refresh is not a user act: no banner the user cannot
    // act on, the discipline the guidance and wrong-root fetches set.
    expect(screen.queryByRole('alert')).toBeNull()
  })

  // Each case names **which** of the two fault lines it must produce
  // (R3-072). The assertions here used to be disjunctions -- "the count or
  // the unavailable line is present", "the unavailable line or the
  // incomplete line says its sentence" -- and those two lines exist
  // precisely to tell a listing that did not answer from one that answered
  // short. A disjunction over them passes whichever arrives, so it cannot
  // fail when the wrong one does, which is the only failure worth catching
  // here: the whole payload refused (`unavailable`, no count at all) and
  // some rows dropped (`dropped`, a real count beside a short table) are
  // opposite facts about this device.
  it.each([
    ['not a list', 'entries', 'unavailable'],
    // An object that answers `.filter` and `.length` the way an array
    // would: without the top-level `Array.isArray` check it sails through
    // the row filter and renders a table, where a string merely throws into
    // the `catch` and reaches the same fault line from the other side
    // (measured -- with only the string case, dropping the check left the
    // suite green).
    [
      'array-like but not an array',
      { filter: () => [recoveryEntry()], length: 1 },
      'unavailable',
    ],
    ['a row that is not an object', [null], 'dropped'],
    ['a row missing sha256', [{ ...RECOVERY_USABLE, sha256: undefined }], 'dropped'],
    ['a row missing recoveredFrom', [{ ...RECOVERY_USABLE, recoveredFrom: undefined }], 'dropped'],
    ['a row whose recoveredAt is not a number', [{ ...RECOVERY_USABLE, recoveredAt: 'now' }], 'dropped'],
    ['a row whose usable is not a boolean', [{ ...RECOVERY_USABLE, usable: 'yes' }], 'dropped'],
    ['a row whose size is neither number nor null', [{ ...RECOVERY_USABLE, size: '4096' }], 'dropped'],
    // The two fields R1-004 added carry the same hazard as the rest: an
    // absent `displayName` reaches `PlainTextLine` as `undefined` and
    // throws `Array.from(undefined)` mid-render, and a `class` that is
    // neither a token nor `null` would render as one.
    ['a row missing displayName', [{ ...RECOVERY_USABLE, displayName: undefined }], 'dropped'],
    ['a row whose class is neither string nor null', [{ ...RECOVERY_USABLE, class: 7 }], 'dropped'],
  ])('drops %s without throwing mid-render, leaving the panel standing and saying exactly which shortfall it was', async (_label, payload, fault) => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    mountRecovery(payload)
    await waitFor(() => {
      expect(recoveryCountLine() !== null || recoveryUnavailableLine() !== null).toBe(true)
    })

    expect(screen.queryByRole('table', { name: 'Recovery entries' })).toBeNull()
    if (fault === 'unavailable') {
      // Nothing answered: the fault line replaces the count outright.
      expect(recoveryUnavailableLine()).toBe(RECOVERY_UNAVAILABLE_SENTENCE)
      expect(recoveryIncompleteLine()).toBeNull()
      expect(recoveryCountLine()).toBeNull()
    } else {
      // A listing answered and was read short: a real count of what stands,
      // beside the sentence saying the table is not all of it.
      expect(recoveryIncompleteLine()).toBe(RECOVERY_ROWS_DROPPED_SENTENCE)
      expect(recoveryUnavailableLine()).toBeNull()
      expect(recoveryCountLine()).toBe('recovery entries: 0')
    }
    expect(recoveryNoWorkspaceLine()).toBeNull()
    expect(screen.queryByRole('region', { name: 'Agent' })).not.toBeNull()
    expect(consoleErrorSpy).not.toHaveBeenCalled()
    consoleErrorSpy.mockRestore()
  })

  it('says the table below is incomplete -- a separate accessible name from "unavailable" -- when some rows were dropped and others stand', async () => {
    mountRecovery([RECOVERY_USABLE, { sha256: 'half' }])
    await screen.findByRole('table', { name: 'Recovery entries' })

    expect(recoveryIncompleteLine()).toBe(RECOVERY_ROWS_DROPPED_SENTENCE)
    expect(recoveryUnavailableLine()).toBeNull()
    expect(recoveryRows()).toHaveLength(1)
  })

  // R1-005: the work area holding these entries is device configuration
  // and its journal is one per device, so the shell lists them device-wide
  // -- and the surface used to sit them among project-scoped blocks
  // saying nothing about it. The listing says what it is, on the block
  // itself, rather than leaving its position to imply a project scope it
  // does not have.
  it('states on the block that the list belongs to the device and not to the active project', async () => {
    mountRecovery([RECOVERY_USABLE])
    await screen.findByRole('table', { name: 'Recovery entries' })

    const region = screen.getByRole('region', { name: 'Recovery' })
    expect(within(region).getByText(RECOVERY_DEVICE_WIDE_LINE)).not.toBeNull()
  })

  // And the other half of the same fact: the entries come from the device,
  // the publication goes to the project that is active now. Stated where
  // the decision is made, because that is where it changes what happens.
  it('states on the approval block that approving registers the bytes in the project that is active now', async () => {
    await openRecoveryApprovalBlock()

    expect(recoveryApprovalLines()).toContain(RECOVERY_DEVICE_SCOPE_LINE)
  })
})

describe('AgentPanel recovery approval (slice 5e, HAP-001-R18, R22, D3; TM-001-R1/R7)', () => {
  it('opens a confirmation block bound to the entry: its digest in full, the short form, the size, when, THE PUBLICATION IT WAS RECOVERED FROM IN FULL, whether it is usable, the bare unattributed fact, the destination, what re-publishing actually registers, the act-as line, a gate naming the short digest, an empty input and a disabled button -- invoking nothing', async () => {
    const calls = await openRecoveryApprovalBlock()

    expect(countCalls(calls, 'recovery_approve')).toBe(0)
    expect(recoveryApprovalLines()).toEqual([
      `sha256: ${RECOVERY_SHA256}`,
      `sha256 short: ${RECOVERY_SHORT}`,
      'name: report.pdf',
      'size: 4096',
      'recovered at: 2024-09-08T08:00:00.000Z',
      `recovered from: ${ESCAPED_PUBLICATION_ID}`,
      'class: generated-heavy',
      'usable: yes',
      'attribution: unattributed',
      'destination: asset root main',
      RECOVERY_APPROVAL_SCOPE_LINE,
      RECOVERY_DEVICE_SCOPE_LINE,
      ACT_AS_LINE,
    ])
    expect(recoveryGate().value).toBe('')
    expect(recoveryApproveButton().disabled).toBe(true)
  })

  // R1-004: the two facts that decide what lands on disk are on the block
  // itself, not only in the row behind it -- the decision is made here.
  it('carries the name the artifact will be registered and written under, and the class that decides whether the approval is allowed at all', async () => {
    await openRecoveryApprovalBlock(undefined, [
      recoveryEntry({ displayName: 'quarterly report.pdf', class: 'generated-heavy' }),
    ])

    expect(recoveryApprovalLines()).toContain('name: quarterly report.pdf')
    expect(recoveryApprovalLines()).toContain('class: generated-heavy')
  })

  it.each([
    ['the fixed word', 'approve'],
    ['the uppercase digest', RECOVERY_SHORT.toUpperCase()],
    ['a seven-character prefix', RECOVERY_SHORT.slice(0, 7)],
    ['the same digest with a trailing space', `${RECOVERY_SHORT} `],
    ['the empty string', ''],
    ['the full 64-hex digest', RECOVERY_SHA256],
  ])('leaves the button disabled for %s and sends no recovery_approve', async (_label, typed) => {
    const calls = await openRecoveryApprovalBlock()

    typeRecoveryGate(typed)

    expect(recoveryApproveButton().disabled).toBe(true)
    fireEvent.click(recoveryApproveButton())
    await flush()
    expect(countCalls(calls, 'recovery_approve')).toBe(0)
  })

  it('nothing pre-fills the gate: the digest the label itself names and a programmatic input.value with no input event both leave the button disabled; only typing enables it', async () => {
    const calls = await openRecoveryApprovalBlock()

    expect(recoveryApprovalBlock().querySelector('label')?.textContent).toBe(
      `Type the short digest (${RECOVERY_SHORT}) to approve`,
    )
    expect(recoveryGate().value).toBe('')

    recoveryGate().value = RECOVERY_SHORT
    await flush()
    expect(recoveryApproveButton().disabled).toBe(true)

    typeRecoveryGate('')
    expect(recoveryApproveButton().disabled).toBe(true)
    typeRecoveryGate(RECOVERY_SHORT)
    expect(recoveryApproveButton().disabled).toBe(false)
    expect(countCalls(calls, 'recovery_approve')).toBe(0)
  })

  // One key, not two (R1-006 / R3-069). The command took `{ digest,
  // sha256 }` and this -- its only caller -- passed the entry's own digest
  // as both, because a recovery entry has exactly one digest to pass: the
  // name it is filed under, which is the only digest `RecoveryEntryDto`
  // carries. The shell's "either one alone would let the other case
  // through" was therefore unreachable from here, and swapping the two
  // keys passed the whole suite. The shape was `artifact_approve`'s, where
  // `name` and `sha256` really are independent facts about an outbox
  // entry; here it was the same value twice wearing two names.
  it("confirming calls recovery_approve with exactly { digest } -- the entry's own full digest, never the typed value -- then closes the block and gives the row the approval's facts and Publish", async () => {
    const calls = await openRecoveryApprovalBlock((cmd) =>
      cmd === 'recovery_approve' ? RECOVERY_APPROVAL : undefined,
    )
    typeRecoveryGate(RECOVERY_SHORT)

    fireEvent.click(recoveryApproveButton())
    await flush()

    expect(countCalls(calls, 'recovery_approve')).toBe(1)
    expect(calls.find((call) => call.cmd === 'recovery_approve')?.args).toEqual({
      digest: RECOVERY_SHA256,
    })
    expect(screen.queryByLabelText('Recovery approval')).toBeNull()
    expect(recoveryRows()[0]?.[7]).toBe(APPROVED_RECOVERY_CELL)
  })

  it('marks an approval whose handle the cap left unheld, so the surface says it rather than leaving it silent', async () => {
    await openRecoveryApprovalBlock((cmd) =>
      cmd === 'recovery_approve' ? { ...RECOVERY_APPROVAL, handleHeld: false } : undefined,
    )
    typeRecoveryGate(RECOVERY_SHORT)
    fireEvent.click(recoveryApproveButton())
    await flush()

    expect(recoveryRows()[0]?.[7]).toContain(NOT_HELD_MARK)
  })

  it('closes the block and reads the listing afresh for recovery-unknown -- the entry the facts name is one this device no longer accounts for -- and keeps it open for every other refusal', async () => {
    const calls = await openRecoveryApprovalBlock((cmd) =>
      cmd === 'recovery_approve'
        ? Promise.reject({
            code: 'recovery-unknown',
            message: 'no recovery entry with that digest is recorded for this device',
          })
        : undefined,
    )
    typeRecoveryGate(RECOVERY_SHORT)
    const before = calls.length

    fireEvent.click(recoveryApproveButton())
    await flush()

    expect((await screen.findByRole('alert')).textContent).toBe(
      'recovery-unknown: no recovery entry with that digest is recorded for this device',
    )
    expect(screen.queryByLabelText('Recovery approval')).toBeNull()
    expect(calls.slice(before).map((call) => call.cmd)).toContain('recovery_list')
  })

  it('keeps the block and the typed gate for a refusal that is not recovery-unknown, so the user can read the banner and retry', async () => {
    await openRecoveryApprovalBlock((cmd) =>
      cmd === 'recovery_approve'
        ? Promise.reject({
            code: 'integrity-mismatch',
            message: "the recovery entry's bytes are not the digest it is filed under",
          })
        : undefined,
    )
    typeRecoveryGate(RECOVERY_SHORT)

    fireEvent.click(recoveryApproveButton())
    await flush()

    expect(screen.queryByLabelText('Recovery approval')).not.toBeNull()
    expect(recoveryGate().value).toBe(RECOVERY_SHORT)
  })

  it.each([
    ['recovery-unknown', 'no recovery entry with that digest is recorded for this device'],
    ['integrity-mismatch', "the recovery entry's bytes are not the digest it is filed under"],
    ['refused', 'the recovery entry is not a regular file'],
    ['destination-invalid', 'the project declares no asset root'],
    ['outbox-invalid', 'the classification policy could not be loaded'],
    ['work-area-invalid', 'the publication journal could not be written'],
    ['invalid-request', 'the digest is not 64 hex characters'],
    ['run-active', 'a run is active; approve or publish once it has ended'],
    ['workspace-unavailable', 'no workspace has been picked yet'],
  ])(
    'renders %s from recovery_approve as a plain catalogue code with its fixed message, no "untrusted" and no detail',
    async (code, message) => {
      await openRecoveryApprovalBlock((cmd) =>
        cmd === 'recovery_approve'
          ? Promise.reject({
              code,
              message,
              detail: { recordedSha256Short: 'aaaaaaaa', observedSha256Short: 'bbbbbbbb' },
            })
          : undefined,
      )
      typeRecoveryGate(RECOVERY_SHORT)

      fireEvent.click(recoveryApproveButton())

      const banner = await screen.findByRole('alert')
      expect(banner.textContent).toBe(`${code}: ${message}`)
      expect(banner.textContent).not.toContain('untrusted')
      expect(banner.textContent).not.toContain('aaaaaaaa')
    },
  )

  it("refuses an approval toward a destination the surface could not show: the button stays disabled and no recovery_approve is sent", async () => {
    const calls = await openRecoveryApprovalBlock(
      (cmd) => (cmd === 'outbox_status' ? { ...OUTBOX_STATUS_VALID, assetRootId: null } : undefined),
      [RECOVERY_USABLE],
    )
    typeRecoveryGate(RECOVERY_SHORT)

    expect(recoveryApprovalLines()).toContain('destination: unconfigured')
    expect(recoveryApproveButton().disabled).toBe(true)
    fireEvent.click(recoveryApproveButton())
    await flush()
    expect(countCalls(calls, 'recovery_approve')).toBe(0)
  })
})

describe('AgentPanel recovery publish (slice 5e, HAP-001-R18, R35)', () => {
  /** Approves the entry and returns the recorded calls plus the live publish channel. */
  async function approveRecovery(
    publishAnswer: (channel: LiveStateChannel) => unknown = () => PUBLISHED_REPORT,
  ): Promise<{ calls: Call[]; publishChannel: () => LiveStateChannel }> {
    let channel: LiveStateChannel | undefined
    const calls = await openRecoveryApprovalBlock((cmd, args) => {
      if (cmd === 'recovery_approve') return RECOVERY_APPROVAL
      if (cmd === 'artifact_publish') {
        channel = (args as { onState: LiveStateChannel }).onState
        return publishAnswer(channel)
      }
      return undefined
    })
    typeRecoveryGate(RECOVERY_SHORT)
    fireEvent.click(recoveryApproveButton())
    await flush()
    return {
      calls,
      publishChannel: () => {
        if (!channel) throw new Error('artifact_publish was not called')
        return channel
      },
    }
  }

  it('Publish carries the approval to the EXISTING artifact_publish with exactly { approvalId, onState } -- no second publish command -- renders every state frame as a transcript line and merges the publication into the Publications table', async () => {
    const { calls, publishChannel } = await approveRecovery()

    fireEvent.click(within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Publish' }))
    await waitFor(() => {
      expect(countCalls(calls, 'artifact_publish')).toBe(1)
    })
    deliverArtifactState(publishChannel(), 'published-local')
    deliverArtifactState(publishChannel(), 'registered', 'pending')
    await flush()

    const args = calls.find((call) => call.cmd === 'artifact_publish')?.args ?? {}
    expect(Object.keys(args).sort()).toEqual(['approvalId', 'onState'])
    expect(args.approvalId).toBe('7c44aa0195e1b3d2')
    expect(transcriptTexts()).toContain('publication 2a91ea59: published-local')
    expect(transcriptTexts()).toContain('publication 2a91ea59: registered')
    await waitFor(() => {
      expect(recoveryRows()[0]?.[7]).toBe('registered 2a91ea59')
    })
    expect(publicationRows()[0]?.[1]).toBe('registered')
  })

  it('returns the row to approved with Publish enabled again when the transaction fails, and puts the code in the banner', async () => {
    const { calls, publishChannel } = await approveRecovery(
      () =>
        Promise.reject({
          code: 'integrity-mismatch',
          message: 'the published copy did not verify against the approved digest',
        }),
    )

    fireEvent.click(within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Publish' }))
    await flush()
    expect(() => publishChannel()).not.toThrow()

    expect((await screen.findByRole('alert')).textContent).toBe(
      'integrity-mismatch: the published copy did not verify against the approved digest',
    )
    expect(recoveryRows()[0]?.[7]).toBe(APPROVED_RECOVERY_CELL)
    expect(
      (
        within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', {
          name: 'Publish',
        }) as HTMLButtonElement
      ).disabled,
    ).toBe(false)
    expect(countCalls(calls, 'artifact_publish')).toBe(1)
  })
})

describe('AgentPanel recovery guards (slice 5e)', () => {
  it('freezes Approve and Publish while a run is active -- a click on either invokes nothing and opens nothing -- while the listing itself is untouched', async () => {
    let channel: LiveChannel | undefined
    const calls = mountRecovery([RECOVERY_USABLE], (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channel = (args as { onFrame: LiveChannel }).onFrame
        return 7
      }
      if (cmd === 'recovery_approve') return RECOVERY_APPROVAL
      return undefined
    })
    await screen.findByRole('table', { name: 'Recovery entries' })
    await startRunOverWorkspace()

    const approve = within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', {
      name: 'Approve',
    }) as HTMLButtonElement
    expect(approve.disabled).toBe(true)
    fireEvent.click(approve)
    await flush()
    expect(screen.queryByLabelText('Recovery approval')).toBeNull()
    expect(countCalls(calls, 'recovery_approve')).toBe(0)
    // The rows themselves stay on the screen: reading what survived is not
    // a write, and the run does not make the entries untrue.
    expect(recoveryRows()).toHaveLength(1)

    if (!channel) throw new Error('harness_spawn was not called')
    await endRun(channel)
    expect(
      (
        within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', {
          name: 'Approve',
        }) as HTMLButtonElement
      ).disabled,
    ).toBe(false)
  })

  // The test above is named for Approve **and** Publish and only ever
  // touched Approve, so Publish's own freeze was never exercised and was
  // removable with the suite green (R3-068). Publish is the heavier of the
  // two: it starts the transaction that writes into the asset root.
  it('freezes Publish on an approved row while a run is active -- a click invokes no artifact_publish -- and releases it when the run ends', async () => {
    let channel: LiveChannel | undefined
    const calls = mountRecovery([RECOVERY_USABLE], (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channel = (args as { onFrame: LiveChannel }).onFrame
        return 7
      }
      if (cmd === 'recovery_approve') return RECOVERY_APPROVAL
      if (cmd === 'artifact_publish') return PUBLISHED_REPORT
      return undefined
    })
    await screen.findByRole('table', { name: 'Recovery entries' })
    fireEvent.click(
      within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }),
    )
    await screen.findByLabelText('Recovery approval')
    typeRecoveryGate(RECOVERY_SHORT)
    fireEvent.click(recoveryApproveButton())
    await flush()
    const publish = () =>
      within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', {
        name: 'Publish',
      }) as HTMLButtonElement
    expect(publish().disabled).toBe(false)

    await startRunOverWorkspace()

    expect(publish().disabled).toBe(true)
    fireEvent.click(publish())
    await flush()
    expect(countCalls(calls, 'artifact_publish')).toBe(0)

    if (!channel) throw new Error('harness_spawn was not called')
    await endRun(channel)
    expect(publish().disabled).toBe(false)
  })

  // The gate input carries its own `disabled={runActive || recoveryBusy}`
  // and nothing exercised it either (R3-068): with the freeze gone, a run
  // starting under an open block leaves the field typeable, so the user can
  // still satisfy the gate that stands in front of the approval.
  it('freezes the approval gate input while a run is active, so the confirmation cannot be completed under a running process', async () => {
    let channel: LiveChannel | undefined
    mountRecovery([RECOVERY_USABLE], (cmd, args) => {
      if (cmd === 'harness_spawn') {
        channel = (args as { onFrame: LiveChannel }).onFrame
        return 7
      }
      if (cmd === 'recovery_approve') return RECOVERY_APPROVAL
      return undefined
    })
    await screen.findByRole('table', { name: 'Recovery entries' })
    fireEvent.click(
      within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }),
    )
    await screen.findByLabelText('Recovery approval')
    expect(recoveryGate().disabled).toBe(false)

    await startRunOverWorkspace()

    expect(recoveryGate().disabled).toBe(true)
    expect(recoveryApproveButton().disabled).toBe(true)

    if (!channel) throw new Error('harness_spawn was not called')
    await endRun(channel)
    expect(recoveryGate().disabled).toBe(false)
  })

  it('refuses an Approve click batched into the same tick as Start, when both the button and the closure are still one render behind the run', async () => {
    const calls = mountRecovery([RECOVERY_USABLE], (cmd) =>
      cmd === 'harness_spawn' ? 7 : undefined,
    )
    await screen.findByRole('table', { name: 'Recovery entries' })
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
    const start = screen.getByRole('button', { name: 'Start' })
    const approve = within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' })

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      approve.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(screen.queryByLabelText('Recovery approval')).toBeNull()
    expect(countCalls(calls, 'recovery_approve')).toBe(0)
  })

  it('refuses a second recovery approval that lands before React has re-rendered the disabled button: the approval must happen once per confirmed gate', async () => {
    const calls = await openRecoveryApprovalBlock((cmd) =>
      cmd === 'recovery_approve'
        ? new Promise(() => {
            // Never settles: the approval stays in flight for both clicks.
          })
        : undefined,
    )
    typeRecoveryGate(RECOVERY_SHORT)
    expect(recoveryApproveButton().disabled).toBe(false)

    act(() => {
      recoveryApproveButton().dispatchEvent(new MouseEvent('click', { bubbles: true }))
      recoveryApproveButton().dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(countCalls(calls, 'recovery_approve')).toBe(1)
  })

  it('closes the block when a refetched listing no longer carries the entry the decision was opened for, rather than leaving a gate standing over facts nothing reports', async () => {
    let entries: unknown = [RECOVERY_USABLE]
    const calls = mountRecovery(
      () => entries,
      (cmd) =>
        cmd === 'recovery_approve'
          ? Promise.reject({
              code: 'recovery-unknown',
              message: 'no recovery entry with that digest is recorded for this device',
            })
          : undefined,
    )
    await screen.findByRole('table', { name: 'Recovery entries' })
    fireEvent.click(
      within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }),
    )
    await screen.findByLabelText('Recovery approval')
    typeRecoveryGate(RECOVERY_SHORT)

    entries = []
    fireEvent.click(recoveryApproveButton())
    await flush()

    expect(screen.queryByLabelText('Recovery approval')).toBeNull()
    expect(screen.queryByRole('table', { name: 'Recovery entries' })).toBeNull()
    expect(countCalls(calls, 'recovery_approve')).toBe(1)
  })

  // The test above refetches an **empty** list, which closes the block
  // whatever the block is bound to -- and so does a `recovery-unknown`,
  // which calls `closeRecoveryApproval()` itself. Neither says anything
  // about the binding (R3-065).
  //
  // The route that does is the one where a listing lands under a block the
  // user opened **after** it was started: a `recovery-unknown` refusal
  // closes the block and starts a refetch, the user opens a different
  // entry's block while that refetch is still out, and the refetch then
  // answers without the entry now on the screen. Nothing closes the block
  // on that path -- so if it is bound by anything but the digest it was
  // opened for, it stays open and re-renders **another entry's** digest,
  // name, size and provenance under a decision the user started for a
  // different artifact, with a gate naming that other entry's short
  // digest. Measured: with the binding replaced by `recovery[0]`, this is
  // the only test in the suite that goes red.
  it('closes a block whose entry a late listing no longer carries, rather than re-binding the open decision to whichever entry the listing does carry', async () => {
    const other = recoveryEntry({
      sha256: `22222222${'e'.repeat(56)}`,
      displayName: 'other.pdf',
      recoveredFrom: `88888888${'7'.repeat(56)}`,
      size: 17,
    })
    const otherShort = other.sha256.slice(0, 8)
    const pending: ((entries: RecoveryEntry[]) => void)[] = []
    let listCount = 0
    mountWithWorkspace((cmd) => {
      if (cmd === 'recovery_list') {
        listCount += 1
        if (listCount === 1) return [RECOVERY_USABLE, other]
        return new Promise<RecoveryEntry[]>((resolve) => {
          pending.push(resolve)
        })
      }
      if (cmd === 'recovery_approve') {
        return Promise.reject({
          code: 'recovery-unknown',
          message: 'no recovery entry with that digest is recorded for this device',
        })
      }
      return undefined
    })
    await screen.findByRole('table', { name: 'Recovery entries' })

    // The refusal closes this block and starts a listing that stays out.
    fireEvent.click(
      within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }),
    )
    await screen.findByLabelText('Recovery approval')
    typeRecoveryGate(RECOVERY_SHORT)
    fireEvent.click(recoveryApproveButton())
    await flush()
    expect(screen.queryByLabelText('Recovery approval')).toBeNull()
    expect(pending).toHaveLength(1)

    // The user now opens the OTHER entry's block, while that listing is
    // still in flight.
    fireEvent.click(within(recoveryTableRow(otherShort)).getByRole('button', { name: 'Approve' }))
    await screen.findByLabelText('Recovery approval')
    expect(recoveryApprovalLines()).toContain(`sha256: ${other.sha256}`)

    // The listing lands, carrying the first entry and not the open one.
    await act(async () => {
      pending[0]!([RECOVERY_USABLE])
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(screen.queryByLabelText('Recovery approval')).toBeNull()
    // And the block did not close for want of anything to show: the other
    // entry is on the screen, and it is precisely the one the block would
    // have re-bound to.
    expect(recoveryRows()).toHaveLength(1)
    expect(recoveryRows()[0]?.[0]).toBe(RECOVERY_SHORT)
  })

  it("renders an entry's digests as plain text with no markup, no anchor and no control or override character reaching the DOM", async () => {
    const esc = String.fromCharCode(0x1b)
    const rlo = String.fromCodePoint(0x202e)
    await openRecoveryApprovalBlock(undefined, [
      recoveryEntry({ recoveredFrom: `<b>bold</b>${esc}${rlo}${'9'.repeat(50)}` }),
    ])

    const region = screen.getByRole('region', { name: 'Recovery' })
    expect(region.querySelector('b')).toBeNull()
    expect(region.querySelector('a')).toBeNull()
    expect(region.querySelector('[href]')).toBeNull()
    expect(region.textContent).toContain('<b>bold</b>')
    expect(region.textContent).not.toContain(esc)
    expect(region.textContent).not.toContain(rlo)
  })
})

describe('AgentPanel catalog and recovery across a workspace pick (slice 5e; slice 5c review, R1-001)', () => {
  it("resets both blocks on a workspace pick -- a real repair receipt and a real approved recovery row go, since they are the previous project's -- and reads the new project's entries afresh", async () => {
    // Each thing the reset takes is produced before the pick rather than
    // asserted absent after it: a receipt that was never posted is null the
    // whole time, and deleting the reset would leave such a test green --
    // the slice-5d lesson, applied to a surface whose receipt names a
    // rewritten project file and whose approved row names bytes about to be
    // published. **And nothing else may clear them in between**: an earlier
    // draft previewed a second time before picking, which clears the
    // receipt itself, and with that in the test `setCatalogResult(null)`
    // could be deleted from the pick with the suite still green (measured).
    let previews = 0
    const calls = mountWithWorkspace((cmd) => {
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      if (cmd === 'catalog_repair_preview') {
        previews += 1
        return catalogPreview()
      }
      if (cmd === 'catalog_repair') {
        return {
          originalSha256: CATALOG_SHA256,
          sha256: REPAIRED_SHA256,
          droppedLines: 1,
          keptRecords: 2,
        }
      }
      if (cmd === 'recovery_list') return [RECOVERY_USABLE]
      if (cmd === 'recovery_approve') return RECOVERY_APPROVAL
      return undefined
    })
    await screen.findByRole('table', { name: 'Recovery entries' })

    // A completed repair, so the receipt on the screen is a real one.
    fireEvent.click(previewButton())
    await flush()
    typeCatalogGate(CATALOG_SHORT)
    fireEvent.click(catalogRepairButton())
    await waitFor(() => {
      expect(catalogResultLine()).not.toBeNull()
    })
    expect(catalogResultLine()).toContain('1 lines dropped')

    // A real approval, so the row carries facts the next project must not
    // inherit.
    fireEvent.click(
      within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }),
    )
    await screen.findByLabelText('Recovery approval')
    typeRecoveryGate(RECOVERY_SHORT)
    fireEvent.click(recoveryApproveButton())
    await flush()
    expect(recoveryRows()[0]?.[7]).toBe(APPROVED_RECOVERY_CELL)
    const before = calls.length
    const previewsBefore = previews

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()

    expect(catalogResultLine()).toBeNull()
    expect(catalogLine()).toBe(CATALOG_NOT_PREVIEWED_LINE)
    expect(catalogDropLines()).toEqual([])
    // The listing is read afresh for the new project, and the previous
    // project's approval progress is gone with it.
    expect(calls.slice(before).map((call) => call.cmd)).toContain('recovery_list')
    await waitFor(() => {
      expect(recoveryRows()[0]?.[7]).toBe('Approve')
    })
    // The Catalog is not read on a pick: previewing stays a user act.
    expect(previews).toBe(previewsBefore)
  })

  it('takes an open repair block with its typed gate and an open recovery approval with its own on the same pick, so no decision stands over the previous project\'s facts', async () => {
    mountWithWorkspace((cmd) => {
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      if (cmd === 'catalog_repair_preview') return catalogPreview()
      if (cmd === 'recovery_list') return [RECOVERY_USABLE]
      return undefined
    })
    await screen.findByRole('table', { name: 'Recovery entries' })

    fireEvent.click(previewButton())
    await flush()
    typeCatalogGate(CATALOG_SHORT)
    expect(catalogRepairButton().disabled).toBe(false)
    fireEvent.click(
      within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }),
    )
    await screen.findByLabelText('Recovery approval')
    typeRecoveryGate(RECOVERY_SHORT)
    expect(recoveryApproveButton().disabled).toBe(false)

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()

    expect(screen.queryByLabelText('Catalog repair confirmation')).toBeNull()
    expect(screen.queryByLabelText('Recovery approval')).toBeNull()
    expect(catalogLine()).toBe(CATALOG_NOT_PREVIEWED_LINE)
  })

  it("drops a catalog_repair_preview that resolves after a workspace pick: one project's plan never stands in the next project's block, and its digest is exactly the fact two catalogs from one template share", async () => {
    let resolvePreview: (plan: CatalogRepairPreview) => void = () => {}
    mountWithWorkspace((cmd) => {
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      if (cmd === 'catalog_repair_preview') {
        return new Promise<CatalogRepairPreview>((resolve) => {
          resolvePreview = resolve
        })
      }
      return undefined
    })
    await waitFor(() => {
      expect(catalogLine()).not.toBeNull()
    })
    fireEvent.click(previewButton())
    await flush()

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()
    await act(async () => {
      resolvePreview(catalogPreview())
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(catalogLine()).toBe(CATALOG_NOT_PREVIEWED_LINE)
    expect(catalogDropLines()).toEqual([])
    expect(screen.queryByLabelText('Catalog repair confirmation')).toBeNull()
  })

  it('drops a catalog_repair_preview that *rejects* after a workspace pick, so the new project is not told its own catalog could not be read', async () => {
    let rejectPreview: (reason: unknown) => void = () => {}
    mountWithWorkspace((cmd) => {
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      if (cmd === 'catalog_repair_preview') {
        return new Promise<CatalogRepairPreview>((_resolve, reject) => {
          rejectPreview = reject
        })
      }
      return undefined
    })
    await waitFor(() => {
      expect(catalogLine()).not.toBeNull()
    })
    fireEvent.click(previewButton())
    await flush()

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()
    await act(async () => {
      rejectPreview({ code: 'catalog-unavailable', message: 'the catalog could not be read' })
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(catalogFaultLine()).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it("drops a catalog_repair that resolves after a workspace pick: a receipt naming a rewritten catalog never posts under the project the user moved to", async () => {
    let resolveRepair: (repaired: unknown) => void = () => {}
    mountWithWorkspace((cmd) => {
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      if (cmd === 'catalog_repair_preview') return catalogPreview()
      if (cmd === 'catalog_repair') {
        return new Promise((resolve) => {
          resolveRepair = resolve
        })
      }
      return undefined
    })
    await waitFor(() => {
      expect(catalogLine()).not.toBeNull()
    })
    fireEvent.click(previewButton())
    await flush()
    typeCatalogGate(CATALOG_SHORT)
    fireEvent.click(catalogRepairButton())
    await flush()

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()
    await act(async () => {
      resolveRepair({
        originalSha256: CATALOG_SHA256,
        sha256: REPAIRED_SHA256,
        droppedLines: 1,
        keptRecords: 2,
      })
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(catalogResultLine()).toBeNull()
  })

  // R1-003 / R3-064: each of these three acts guards its **resolve** path
  // against a workspace pick, and each guards its reject path too -- but
  // only the resolve paths were tested, so all three reject-path guards
  // were removable with the suite green. A rejection is not a quieter
  // event than a resolution here: it raises a banner, and one of them
  // re-reads a listing.
  it("drops a catalog_repair that REJECTS after a workspace pick: the previous project's refusal never raises a banner under the project the user moved to", async () => {
    let rejectRepair: (reason: unknown) => void = () => {}
    mountWithWorkspace((cmd) => {
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      if (cmd === 'catalog_repair_preview') return catalogPreview()
      if (cmd === 'catalog_repair') {
        return new Promise((_resolve, reject) => {
          rejectRepair = reject
        })
      }
      return undefined
    })
    await waitFor(() => {
      expect(catalogLine()).not.toBeNull()
    })
    fireEvent.click(previewButton())
    await flush()
    typeCatalogGate(CATALOG_SHORT)
    fireEvent.click(catalogRepairButton())
    await flush()

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()
    await act(async () => {
      rejectRepair({ code: 'catalog-changed', message: 'the catalog moved under the repair' })
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(screen.queryByRole('alert')).toBeNull()
  })

  it("drops a recovery_approve that REJECTS after a workspace pick: neither the banner nor the recovery-unknown refetch belongs to the project the user moved to", async () => {
    let rejectApprove: (reason: unknown) => void = () => {}
    const calls = mountRecovery([RECOVERY_USABLE], (cmd) => {
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      if (cmd === 'recovery_approve') {
        return new Promise((_resolve, reject) => {
          rejectApprove = reject
        })
      }
      return undefined
    })
    await screen.findByRole('table', { name: 'Recovery entries' })
    fireEvent.click(
      within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }),
    )
    await screen.findByLabelText('Recovery approval')
    typeRecoveryGate(RECOVERY_SHORT)
    fireEvent.click(recoveryApproveButton())
    await flush()

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()
    const listsAfterPick = countCalls(calls, 'recovery_list')
    await act(async () => {
      rejectApprove({
        code: 'recovery-unknown',
        message: 'no recovery entry with that digest is recorded for this device',
      })
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(screen.queryByRole('alert')).toBeNull()
    // And no extra read: the pick already re-read this block, and the
    // refusal belongs to the project the user left.
    expect(countCalls(calls, 'recovery_list')).toBe(listsAfterPick)
  })

  it("drops an artifact_publish that REJECTS after a Start: the previous run's failure never raises a banner over the run that replaced it", async () => {
    let rejectPublish: (reason: unknown) => void = () => {}
    mountRecovery([RECOVERY_USABLE], (cmd) => {
      if (cmd === 'harness_spawn') return 7
      if (cmd === 'recovery_approve') return RECOVERY_APPROVAL
      if (cmd === 'artifact_publish') {
        return new Promise((_resolve, reject) => {
          rejectPublish = reject
        })
      }
      return undefined
    })
    await screen.findByRole('table', { name: 'Recovery entries' })
    fireEvent.click(
      within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }),
    )
    await screen.findByLabelText('Recovery approval')
    typeRecoveryGate(RECOVERY_SHORT)
    fireEvent.click(recoveryApproveButton())
    await flush()
    fireEvent.click(within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Publish' }))
    await flush()

    // A new run replaces the generation the publish was started in.
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    await act(async () => {
      rejectPublish({ code: 'destination-invalid', message: 'the project declares no asset root' })
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(screen.queryByRole('alert')).toBeNull()
  })

  it("drops a recovery_list that resolves after a workspace pick: one device reading is still one project's table, and the entries a user may approve must be the ones read under the project they are looking at", async () => {
    let resolveList: (entries: RecoveryEntry[]) => void = () => {}
    let listCalls = 0
    mountWithWorkspace((cmd) => {
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      if (cmd === 'recovery_list') {
        listCalls += 1
        if (listCalls === 1) {
          return new Promise<RecoveryEntry[]>((resolve) => {
            resolveList = resolve
          })
        }
        return []
      }
      return undefined
    })
    await waitFor(() => {
      expect(listCalls).toBe(1)
    })

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()
    await act(async () => {
      resolveList([RECOVERY_USABLE])
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(screen.queryByRole('table', { name: 'Recovery entries' })).toBeNull()
    expect(recoveryCountLine()).toBe('recovery entries: 0')
  })

  it("drops a recovery_list that *rejects* after a workspace pick, leaving the new project's own answer standing rather than replacing it with the previous project's failure", async () => {
    let rejectList: (reason: unknown) => void = () => {}
    let listCalls = 0
    mountWithWorkspace((cmd) => {
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      if (cmd === 'recovery_list') {
        listCalls += 1
        if (listCalls === 1) {
          return new Promise<RecoveryEntry[]>((_resolve, reject) => {
            rejectList = reject
          })
        }
        return [RECOVERY_USABLE]
      }
      return undefined
    })
    await waitFor(() => {
      expect(recoveryCountLine()).not.toBeNull()
    })

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()
    await act(async () => {
      rejectList({ code: 'work-area-invalid', message: 'the publication journal could not be read' })
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(recoveryUnavailableLine()).toBeNull()
    expect(recoveryRows()).toHaveLength(1)
  })

  it("drops a recovery_approve that resolves after a workspace pick: one project's approval never gives the next project's table a row to publish", async () => {
    let resolveApprove: (approval: ArtifactApproval) => void = () => {}
    mountWithWorkspace((cmd) => {
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      if (cmd === 'recovery_list') return [RECOVERY_USABLE]
      if (cmd === 'recovery_approve') {
        return new Promise<ArtifactApproval>((resolve) => {
          resolveApprove = resolve
        })
      }
      return undefined
    })
    await screen.findByRole('table', { name: 'Recovery entries' })
    fireEvent.click(
      within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }),
    )
    await screen.findByLabelText('Recovery approval')
    typeRecoveryGate(RECOVERY_SHORT)
    fireEvent.click(recoveryApproveButton())
    await flush()

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()
    await act(async () => {
      resolveApprove(RECOVERY_APPROVAL)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    await waitFor(() => {
      expect(recoveryRows()[0]?.[7]).toBe('Approve')
    })
  })

  /**
   * `handleRecoveryPublish` carries the same context check on its resolve
   * path, and it was the one guard on this surface with no row in the
   * mutation table and no test behind it (slice 5e re-review, R3-100).
   *
   * It is not redundant with anything: the workspace pick is deliberately
   * *not* held while a recovery write is in flight (the deviation this
   * slice records), `recoveryProgress` is keyed by digest alone, and the
   * listing is **device-wide** -- so the very same digest is a row in the
   * next project's table, and a receipt from the project the user left
   * lands on it. That is the failure this test names: not a receipt that
   * goes nowhere, but one that posts under the wrong project.
   */
  it("drops an artifact_publish that resolves after a workspace pick: the listing is device-wide, so the same digest is a row in the next project's table, and one project's publication must not post its receipt there", async () => {
    let resolvePublish: (publication: Publication) => void = () => {}
    mountWithWorkspace((cmd) => {
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      if (cmd === 'recovery_list') return [RECOVERY_USABLE]
      if (cmd === 'recovery_approve') return RECOVERY_APPROVAL
      if (cmd === 'artifact_publish') {
        return new Promise<Publication>((resolve) => {
          resolvePublish = resolve
        })
      }
      return undefined
    })
    await screen.findByRole('table', { name: 'Recovery entries' })
    fireEvent.click(
      within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }),
    )
    await screen.findByLabelText('Recovery approval')
    typeRecoveryGate(RECOVERY_SHORT)
    fireEvent.click(recoveryApproveButton())
    await flush()
    fireEvent.click(
      within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Publish' }),
    )
    await flush()

    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await flush()
    // The entry really is listed again under the new project -- that is
    // what device-wide means -- so there is a row for the receipt to land
    // on, and the assertion below is about the guard and not about an
    // absent row.
    await waitFor(() => {
      expect(recoveryRows()[0]?.[7]).toBe('Approve')
    })

    await act(async () => {
      resolvePublish(PUBLISHED_REPORT)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(recoveryRows()).toHaveLength(1)
    expect(recoveryRows()[0]?.[7]).toBe('Approve')
  })

  it('applies only the latest recovery_list when an earlier one resolves after it: an overtaken listing would otherwise put entries back that a later read no longer carries', async () => {
    const pending: ((entries: RecoveryEntry[]) => void)[] = []
    mountWithWorkspace((cmd) => {
      if (cmd === 'workspace_pick') return { displayPath: '/home/user/other', workArea: 'valid' }
      if (cmd === 'recovery_list') {
        return new Promise<RecoveryEntry[]>((resolve) => {
          pending.push(resolve)
        })
      }
      return undefined
    })
    await waitFor(() => {
      expect(pending).toHaveLength(1)
    })
    // A pick starts a second listing while the first is still out -- and
    // the pick bumps the context generation before it starts that listing,
    // so the first belongs to the *previous* generation and is dropped by
    // the generation check, not by the sequence number. This test proves
    // the generation guard; the sequence guard has its own test below,
    // taking the one route that reaches it (R3-061). The comment here used
    // to claim the opposite of what the test does.
    fireEvent.click(screen.getByRole('button', { name: 'Pick workspace' }))
    await waitFor(() => {
      expect(pending).toHaveLength(2)
    })

    await act(async () => {
      pending[1]!([])
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    await act(async () => {
      pending[0]!([RECOVERY_USABLE])
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(screen.queryByRole('table', { name: 'Recovery entries' })).toBeNull()
    expect(recoveryCountLine()).toBe('recovery entries: 0')
  })

  // The route where the sequence number is the ONLY thing separating two
  // listings (R3-061). `handleConfirmRecoveryApproval`'s `recovery-unknown`
  // branch calls `refreshRecovery()` **without** bumping the context, so a
  // second refusal starts a second listing inside one generation and the
  // generation check cannot tell them apart. Every other test that
  // exercises two listings gets a context bump from the workspace pick
  // between them, which is why removing the sequence check left the whole
  // suite green.
  //
  // Two refusals in a row are reachable exactly as written: the branch
  // closes the block and re-reads, the listing it re-reads is still out, so
  // the table still shows the entry and the user can open it again.
  it('applies only the latest of two recovery_list reads started inside one generation by successive recovery-unknown refusals -- the generation cannot separate them, the sequence number can', async () => {
    const pending: ((entries: RecoveryEntry[]) => void)[] = []
    let listCount = 0
    const other = recoveryEntry({ sha256: `22222222${'e'.repeat(56)}`, displayName: 'other.pdf' })
    mountWithWorkspace((cmd) => {
      if (cmd === 'recovery_list') {
        listCount += 1
        // The mount read answers at once so the table renders; every
        // later read is held open by this test.
        if (listCount === 1) return [RECOVERY_USABLE, other]
        return new Promise<RecoveryEntry[]>((resolve) => {
          pending.push(resolve)
        })
      }
      if (cmd === 'recovery_approve') {
        return Promise.reject({
          code: 'recovery-unknown',
          message: 'no recovery entry with that digest is recorded for this device',
        })
      }
      return undefined
    })
    await screen.findByRole('table', { name: 'Recovery entries' })
    expect(recoveryRows()).toHaveLength(2)

    // First refusal: the block closes and listing #2 starts, and stays out.
    const approveOnce = async () => {
      fireEvent.click(
        within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }),
      )
      await screen.findByLabelText('Recovery approval')
      typeRecoveryGate(RECOVERY_SHORT)
      fireEvent.click(recoveryApproveButton())
      await flush()
    }
    await approveOnce()
    expect(pending).toHaveLength(1)
    // The table is untouched -- listing #2 has not answered -- so the same
    // entry is still there to be approved again.
    await approveOnce()
    expect(pending).toHaveLength(2)

    // The later read answers first, with one entry gone.
    await act(async () => {
      pending[1]!([other])
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    expect(recoveryRows()).toHaveLength(1)

    // The overtaken read answers second, still carrying the entry the
    // later read no longer does. Without the sequence check it puts that
    // entry back -- and offers an Approve for something this device no
    // longer accounts for, which is what the refusals were telling it.
    await act(async () => {
      pending[0]!([RECOVERY_USABLE, other])
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(recoveryRows()).toHaveLength(1)
    expect(recoveryRows()[0]?.[1]).toBe('other.pdf')
    expect(recoveryCountLine()).toBe('recovery entries: 1')
  })

  // The same route on the **reject** side. An overtaken listing that fails
  // is worse than one that succeeds: it clears the table and raises the
  // fault line, so a read that nobody is waiting on any more would replace
  // a good listing with "the recovery entries could not be read". Both
  // guards on that path survived alone until this test existed, the pair
  // being caught only together (R3-060's shape, on the reject path).
  it('ignores the rejection of a recovery_list an already-answered later read overtook, rather than replacing a good listing with the fault line', async () => {
    const settle: { resolve: (entries: RecoveryEntry[]) => void; reject: (reason: unknown) => void }[] =
      []
    let listCount = 0
    mountWithWorkspace((cmd) => {
      if (cmd === 'recovery_list') {
        listCount += 1
        if (listCount === 1) return [RECOVERY_USABLE]
        return new Promise<RecoveryEntry[]>((resolve, reject) => {
          settle.push({ resolve, reject })
        })
      }
      if (cmd === 'recovery_approve') {
        return Promise.reject({
          code: 'recovery-unknown',
          message: 'no recovery entry with that digest is recorded for this device',
        })
      }
      return undefined
    })
    await screen.findByRole('table', { name: 'Recovery entries' })

    const approveOnce = async () => {
      fireEvent.click(
        within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }),
      )
      await screen.findByLabelText('Recovery approval')
      typeRecoveryGate(RECOVERY_SHORT)
      fireEvent.click(recoveryApproveButton())
      await flush()
    }
    await approveOnce()
    await approveOnce()
    expect(settle).toHaveLength(2)

    // The later read answers with an entry.
    await act(async () => {
      settle[1]!.resolve([RECOVERY_USABLE])
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    expect(recoveryRows()).toHaveLength(1)

    // The overtaken read then fails. Nothing about that failure is news.
    await act(async () => {
      settle[0]!.reject({ code: 'work-area-invalid', message: 'the journal could not be read' })
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(recoveryUnavailableLine()).toBeNull()
    expect(recoveryRows()).toHaveLength(1)
    expect(recoveryCountLine()).toBe('recovery entries: 1')
  })
})

/**
 * **What these prove, and what they do not.**
 *
 * React stopped warning about a state update on an unmounted component, so
 * "no `console.error`" is satisfied by a settled promise whether or not the
 * `mountedRef` guard is there: on its own it proves the continuation does
 * not *throw*, and nothing more (R3-070; the claim in the title used to be
 * "the unmount guard holds", which the body could not show).
 *
 * The assertion with teeth is the one slice 5c arrived at for the guidance
 * commands: **no IPC call after the unmount**. It bites on exactly the
 * paths whose settlement makes one -- `catalog_repair`'s resolve, which
 * re-reads the publications, and `recovery_approve`'s `recovery-unknown`,
 * which re-reads the listing -- and those two have their own tests below.
 * For `catalog_repair_preview` and `recovery_list`, whose settlements only
 * set state, no black-box assertion distinguishes a guarded continuation
 * from an unguarded one; the matrix below is a no-throw test for them and
 * is titled as one.
 */
describe('AgentPanel catalog and recovery unmount guards (slice 5e; slice 5c review, R3-001)', () => {
  it.each(['catalog_repair_preview', 'catalog_repair', 'recovery_list', 'recovery_approve'])(
    'settles an in-flight %s after unmount without throwing and without console.error, on both the resolve and the reject path',
    async (command) => {
      for (const settle of ['resolve', 'reject'] as const) {
        let settlePending: ((value: unknown) => void) | undefined
        let called = false
        mountWithWorkspace((cmd) => {
          if (cmd === 'catalog_repair_preview' && command !== 'catalog_repair_preview') {
            return catalogPreview()
          }
          if (cmd === 'recovery_list' && command !== 'recovery_list') return [RECOVERY_USABLE]
          if (cmd === command) {
            called = true
            return new Promise((resolve, reject) => {
              settlePending = settle === 'resolve' ? resolve : reject
            })
          }
          return undefined
        })

        if (command === 'catalog_repair_preview') {
          await waitFor(() => {
            expect(catalogLine()).not.toBeNull()
          })
          fireEvent.click(previewButton())
        } else if (command === 'catalog_repair') {
          await waitFor(() => {
            expect(catalogLine()).not.toBeNull()
          })
          fireEvent.click(previewButton())
          await flush()
          typeCatalogGate(CATALOG_SHORT)
          fireEvent.click(catalogRepairButton())
        } else if (command === 'recovery_approve') {
          await screen.findByRole('table', { name: 'Recovery entries' })
          fireEvent.click(
            within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }),
          )
          await screen.findByLabelText('Recovery approval')
          typeRecoveryGate(RECOVERY_SHORT)
          fireEvent.click(recoveryApproveButton())
        }
        await waitFor(() => {
          expect(called).toBe(true)
        })

        cleanup()
        const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
        await act(async () => {
          settlePending?.({ code: 'work-area-invalid', message: 'settled after unmount' })
          await new Promise((resolve) => {
            setTimeout(resolve, 0)
          })
        })

        expect(consoleErrorSpy).not.toHaveBeenCalled()
        consoleErrorSpy.mockRestore()
        clearMocks()
      }
    },
  )

  it("a catalog_repair that resolves after unmount makes no publications_list: the guard is what stops the refetch, and the refetch is what an unguarded continuation would show", async () => {
    let resolveRepair: (value: unknown) => void = () => {}
    const calls = mountWithWorkspace((cmd) => {
      if (cmd === 'catalog_repair_preview') return catalogPreview()
      if (cmd === 'catalog_repair') {
        return new Promise((resolve) => {
          resolveRepair = resolve
        })
      }
      return undefined
    })
    await waitFor(() => {
      expect(catalogLine()).not.toBeNull()
    })
    fireEvent.click(previewButton())
    await flush()
    typeCatalogGate(CATALOG_SHORT)
    fireEvent.click(catalogRepairButton())
    await flush()

    cleanup()
    const afterUnmount = calls.length
    await act(async () => {
      resolveRepair({
        originalSha256: CATALOG_SHA256,
        sha256: REPAIRED_SHA256,
        droppedLines: 1,
        keptRecords: 2,
      })
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(calls.slice(afterUnmount)).toEqual([])
  })

  it('a recovery_approve that rejects recovery-unknown after unmount makes no recovery_list: the same assertion on the branch that re-reads', async () => {
    let rejectApprove: (reason: unknown) => void = () => {}
    const calls = mountRecovery([RECOVERY_USABLE], (cmd) =>
      cmd === 'recovery_approve'
        ? new Promise((_resolve, reject) => {
            rejectApprove = reject
          })
        : undefined,
    )
    await screen.findByRole('table', { name: 'Recovery entries' })
    fireEvent.click(
      within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Approve' }),
    )
    await screen.findByLabelText('Recovery approval')
    typeRecoveryGate(RECOVERY_SHORT)
    fireEvent.click(recoveryApproveButton())
    await flush()

    cleanup()
    const afterUnmount = calls.length
    await act(async () => {
      rejectApprove({
        code: 'recovery-unknown',
        message: 'no recovery entry with that digest is recorded for this device',
      })
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(calls.slice(afterUnmount)).toEqual([])
  })
})

// -- Slice 5e: the carried debt of slice 5d's second review --

/**
 * The thirteen wire-typed switches slice 5d's second review counted and
 * left without a runtime default (`docs/spike-log.md` § Slice 5d → Renderer,
 * R3-050). Each returns `undefined` for a token its union does not name, and
 * `undefined` either reaches `PlainTextLine` and throws `Array.from(undefined)`
 * mid-render -- closing this whole panel, the wrong-roots table, the freeze
 * guards and Stop with it -- or interpolates into a line as the literal
 * string `undefined`, which reads as a fact. Each now answers with the raw
 * token through `unrecognizedWireToken`: visible, inert, and reportable.
 *
 * Every test below asserts the **exact rendered text**, not merely that
 * nothing threw: the interpolating half does not throw either way, and a
 * test that only watched for a throw would pass with `undefined` on the
 * screen.
 */
describe('AgentPanel wire-typed formatters without a runtime default (slice 5e, carried R3-050)', () => {
  /** Asserts the panel is still mounted and nothing was logged as a render error. */
  function expectPanelStanding(spy: ReturnType<typeof vi.spyOn>): void {
    expect(screen.queryByRole('region', { name: 'Agent' })).not.toBeNull()
    expect(spy).not.toHaveBeenCalled()
  }

  it('formatTerminalActionLabel: renders an unrecognized terminal action as the raw token beside its text', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    const channel = await startAndCaptureChannel(undefined, 'pty-cli')

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: {
          id: 7,
          seq: 1,
          droppedBefore: 0,
          kind: 'terminal-action',
          payload: { action: 'progress' as never, text: 'building' },
        },
      })
    })

    expect(leavesContaining('progress: building')).not.toHaveLength(0)
    expectPanelStanding(consoleErrorSpy)
    consoleErrorSpy.mockRestore()
  })

  it('formatOutboxReason: renders an unrecognized outbox reason as the raw token inside the declared line', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    await renderReady(undefined, 'claude-code', {
      outbox: {
        ...OUTBOX_STATUS_VALID,
        state: 'outbox-invalid',
        reason: 'policy-signed-elsewhere' as OutboxReason,
      },
    })

    await waitFor(() => {
      expect(screen.queryByRole('status', { name: 'Outbox' })?.textContent).toBe(
        'outbox invalid: .omnifrons/outbox (policy-signed-elsewhere)',
      )
    })
    expectPanelStanding(consoleErrorSpy)
    consoleErrorSpy.mockRestore()
  })

  it('formatOutboxStatusLine: renders an unrecognized outbox state as the raw token rather than a blank status line', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    await renderReady(undefined, 'claude-code', {
      outbox: { ...OUTBOX_STATUS_VALID, state: 'outbox-frozen' as OutboxStatus['state'] },
    })

    await waitFor(() => {
      expect(screen.queryByRole('status', { name: 'Outbox' })?.textContent).toBe(
        'outbox: outbox-frozen',
      )
    })
    expectPanelStanding(consoleErrorSpy)
    consoleErrorSpy.mockRestore()
  })

  it('formatWorkAreaLine: renders an unrecognized work-area token as the raw token rather than an empty line that reads as a valid area', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    mountWithWorkspace(undefined, {
      workspace: {
        displayPath: '/home/user/project',
        workArea: 'work-area-elsewhere' as Workspace['workArea'],
      },
    })

    await waitFor(() => {
      expect(screen.queryByRole('status', { name: 'Work area' })?.textContent).toBe(
        'work area: work-area-elsewhere',
      )
    })
    expectPanelStanding(consoleErrorSpy)
    consoleErrorSpy.mockRestore()
  })

  it('formatAttribution and formatCandidateState: render an unrecognized attribution kind and state as the raw tokens in the candidates row', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    const channel = await startAndCaptureChannel(
      (cmd) => {
        if (cmd === 'candidates_list') {
          return [
            {
              ...SAMPLE_CANDIDATES[0],
              attribution: { kind: 'tool' } as unknown as Candidate['attribution'],
              state: 'held' as Candidate['state'],
            },
          ]
        }
        throw new Error(`unexpected command: ${cmd}`)
      },
      'claude-code',
      { outbox: OUTBOX_STATUS_VALID },
    )
    deliverCandidates(channel)
    await screen.findByRole('region', { name: 'Candidates' })

    expect(candidateRows()[0]?.[5]).toBe('tool')
    expect(candidateRows()[0]?.[6]).toBe('held refused')
    expectPanelStanding(consoleErrorSpy)
    consoleErrorSpy.mockRestore()
    await endRun(channel)
  })

  it('formatArtifactState, formatProviderState and formatAvailability: render unrecognized publication tokens as the raw tokens in the publications row', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    mockMountWithPublications(() => [
      {
        ...REGISTERED_PUBLICATION,
        state: 'archived' as Publication['state'],
        providerState: 'stale' as Publication['providerState'],
        availability: 'remote' as Publication['availability'],
      },
    ])
    render(<AgentPanel />)
    await screen.findByRole('region', { name: 'Publications' })

    expect(publicationRows()[0]?.[1]).toBe('archived')
    expect(publicationRows()[0]?.[2]).toBe('stale')
    expect(publicationRows()[0]?.[5]).toBe('remote')
    expectPanelStanding(consoleErrorSpy)
    consoleErrorSpy.mockRestore()
  })

  it('formatAttributionFact: renders an unrecognized attribution kind as the raw token on the approval block', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    const channel = await startAndCaptureChannel(
      (cmd) => {
        if (cmd === 'candidates_list') {
          return [
            {
              ...SAMPLE_CANDIDATES[0],
              attribution: { kind: 'tool' } as unknown as Candidate['attribution'],
            },
          ]
        }
        throw new Error(`unexpected command: ${cmd}`)
      },
      'claude-code',
      { outbox: OUTBOX_STATUS_VALID },
    )
    deliverCandidates(channel)
    await screen.findByRole('region', { name: 'Candidates' })
    await endRun(channel)
    const block = await openApproval(`${RUN_ID}/report.pdf`)

    expect(
      Array.from(block.querySelectorAll('p')).map((line) => line.textContent),
    ).toContain('attribution: tool')
    expectPanelStanding(consoleErrorSpy)
    consoleErrorSpy.mockRestore()
  })

  // `formatInstant` belongs to this class and was not in it (R3-066). It
  // is not a token switch, but it is the same shape of guard for the same
  // reason: a wire value the shell never sends, met with a stated absence
  // rather than a throw. `recoveredAt` is typed `number` and `NaN` is a
  // number, so `isRecoveryEntry` passes it through -- and without the
  // guard `new Date(NaN).toISOString()` throws a `RangeError` in render,
  // which closes the whole Agent panel.
  it('formatInstant: renders an instant that is not representable as a null fact rather than throwing in render', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    mountRecovery([recoveryEntry({ recoveredAt: Number.NaN })])
    await screen.findByRole('table', { name: 'Recovery entries' })

    expect(recoveryRows()[0]?.[3]).toBe('—')
    expectPanelStanding(consoleErrorSpy)
    consoleErrorSpy.mockRestore()
  })

  it('formatInstant: renders an instant beyond the representable range as a null fact too, the other way a Date goes invalid', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    // One millisecond past `Date`'s maximum (8.64e15).
    mountRecovery([recoveryEntry({ recoveredAt: 8.64e15 + 1 })])
    await screen.findByRole('table', { name: 'Recovery entries' })

    expect(recoveryRows()[0]?.[3]).toBe('—')
    expectPanelStanding(consoleErrorSpy)
    consoleErrorSpy.mockRestore()
  })

  it('formatManagedBlockState: renders an unrecognized managed token as the raw token in the guidance status line', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    mountGuidance({
      note: noteStatus({ managed: 'signed' as GuidanceStatus['managed'] }),
    })

    await waitFor(() => {
      expect(noteStatusLine()).not.toBeNull()
    })
    expect(noteStatusLine()).toContain('AGENTS.md: block signed;')
    expectPanelStanding(consoleErrorSpy)
    consoleErrorSpy.mockRestore()
  })

  it('formatGuidanceAction: renders an unrecognized action token as the raw token on the write block', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd) =>
      cmd === 'guidance_preview'
        ? { ...PREVIEW_REPLACE, action: 'rewrite' as GuidancePreview['action'] }
        : undefined,
    )
    await openNotePreview()

    expect(writeBlockLines()).toContain('action: rewrite')
    expectPanelStanding(consoleErrorSpy)
    consoleErrorSpy.mockRestore()
  })

  it('guidanceBlockLabel: renders an unrecognized managed kind as the raw token in the write receipt', async () => {
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd) => {
      if (cmd === 'guidance_preview') return PREVIEW_REPLACE
      if (cmd === 'guidance_apply') {
        return { ...APPLIED_REPLACE, kind: 'policy' as GuidanceApplied['kind'] }
      }
      return undefined
    })
    await openNotePreview()
    typeGate(FILE_SHORT)
    fireEvent.click(finalButton('Write'))
    await waitFor(() => {
      expect(resultLine()).not.toBeNull()
    })

    expect(resultLine()).toContain('policy AGENTS.md: written replace,')
    expectPanelStanding(consoleErrorSpy)
    consoleErrorSpy.mockRestore()
  })
})

/**
 * The ten handlers slice 5d's second review counted as reading `runActive`
 * from render with no synchronous ref beneath it (`docs/spike-log.md` §
 * Slice 5d → Renderer, R3-051). `handleStart` raises the run inside a click
 * handler, so a click batched into the same tick as Start reaches each of
 * them with `disabled` **and** the closure's `runActive` still `false`;
 * measured on the wrong-root remedies, that window let a click through both
 * halves of the freeze at once. Each now reads `runActiveRef` first.
 *
 * Every test below dispatches Start and the action inside one `act`, which
 * is the only way to reach the handler with the button still enabled --
 * `fireEvent.click` is `act`-wrapped and React flushes between clicks.
 */
describe('AgentPanel handlers that read runActive from render (slice 5e, carried R3-051)', () => {
  /** Arms Start without clicking it, over whatever mount the caller made. */
  async function armStartHere(): Promise<HTMLElement> {
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
    const start = screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement
    expect(start.disabled).toBe(false)
    return start
  }

  /**
   * A `change` on a controlled `<select>` with **no** act flush before it.
   *
   * `fireEvent.change` is itself `act`-wrapped, and React flushes the inner
   * act: the first `fireEvent` after a raw Start dispatch still reaches the
   * stale closure, and every one after it sees a re-rendered `runActive`.
   * That is measured, not assumed -- with two `fireEvent.change` calls in
   * one `act`, removing the *approval* select's ref left the suite green
   * while removing the *adapter* select's did not, purely because of their
   * order. Setting the value through the prototype's own setter (so React's
   * value tracker sees the change) and dispatching a raw `change` keeps the
   * whole tick unflushed, which is what the guard under test needs.
   */
  function changeSelectWithoutRerender(select: HTMLSelectElement, value: string): void {
    const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')?.set
    if (!setter) throw new Error('no HTMLSelectElement value setter')
    setter.call(select, value)
    select.dispatchEvent(new Event('change', { bubbles: true }))
  }

  it('handleListOutbox: a List outbox click batched into the same tick as Start sends no candidates_list', async () => {
    const calls = mountWithWorkspace((cmd) => (cmd === 'harness_spawn' ? 7 : undefined), {
      outbox: OUTBOX_STATUS_VALID,
    })
    await screen.findByLabelText('Adapter')
    const start = await armStartHere()
    const listOutbox = screen.getByRole('button', { name: 'List outbox' })

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      listOutbox.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(countCalls(calls, 'candidates_list')).toBe(0)
  })

  // One select per test, and measured to need it: React flushes between two
  // `change` dispatches in the same `act` even when both are raw, so only
  // the first of them reaches the stale closure. With both in one test,
  // removing the *approval* select's ref left the suite green while removing
  // the *adapter* select's did not -- purely because of their order, which
  // is a property of the test and not of the guard.
  it('the adapter select: a selection change batched into the same tick as Start is refused', async () => {
    mountWithWorkspace((cmd) => (cmd === 'harness_spawn' ? 7 : undefined), {
      outbox: OUTBOX_STATUS_VALID,
    })
    await screen.findByLabelText('Adapter')
    const start = await armStartHere()
    const adapter = screen.getByLabelText('Adapter') as HTMLSelectElement

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      changeSelectWithoutRerender(adapter, 'pty-cli')
    })
    await flush()

    expect(adapter.value).toBe('claude-code')
  })

  it('the approval select: a selection change batched into the same tick as Start is refused', async () => {
    mountWithWorkspace((cmd) => (cmd === 'harness_spawn' ? 7 : undefined), {
      outbox: OUTBOX_STATUS_VALID,
    })
    await screen.findByLabelText('Adapter')
    const start = await armStartHere()
    const approval = screen.getByLabelText('Approval') as HTMLSelectElement

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      changeSelectWithoutRerender(approval, '')
    })
    await flush()

    expect(approval.value).toBe('42')
  })

  it('handleGuidancePreview and openGuidanceRemove: a Preview click and a Remove click batched into the same tick as Start send no guidance_preview and open no write block', async () => {
    const calls = mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd) =>
      cmd === 'harness_spawn' ? 7 : undefined,
    )
    await waitFor(() => {
      expect(noteStatusLine()).not.toBeNull()
    })
    const start = await armStartHere()
    const preview = within(noteBlock()).getByRole('button', { name: 'Preview' })
    const remove = within(noteBlock()).getByRole('button', { name: 'Remove' })

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      preview.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      remove.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(countCalls(calls, 'guidance_preview')).toBe(0)
    expect(screen.queryByLabelText('Guidance write')).toBeNull()
  })

  it('openGuidanceRestore: a Restore click batched into the same tick as Start opens no write block', async () => {
    mountGuidance(
      { note: noteStatus({ managed: 'current', snapshots: 3, pinned: 1 }), noteSnapshots: NOTE_SNAPSHOTS },
      (cmd) => (cmd === 'harness_spawn' ? 7 : undefined),
    )
    await waitFor(() => {
      expect(screen.queryByRole('table', { name: 'Guidance note snapshots' })).not.toBeNull()
    })
    const start = await armStartHere()
    const restore = within(snapshotRow('89abcdef01234567')).getByRole('button', { name: 'Restore' })

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      restore.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(screen.queryByLabelText('Guidance write')).toBeNull()
  })

  it('handleGuidanceWrite: a Write click on an already-confirmed block batched into the same tick as Start sends no guidance_apply', async () => {
    const calls = mountGuidance({ note: noteStatus({ managed: 'outdated' }) }, (cmd) => {
      if (cmd === 'harness_spawn') return 7
      if (cmd === 'guidance_preview') return PREVIEW_REPLACE
      return undefined
    })
    await openNotePreview()
    typeGate(FILE_SHORT)
    expect(finalButton('Write').disabled).toBe(false)
    const start = await armStartHere()
    const write = finalButton('Write')

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      write.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(countCalls(calls, 'guidance_apply')).toBe(0)
  })

  it('openApproval: an Approve click on a candidates row batched into the same tick as Start opens no approval block', async () => {
    const channel = await startAndCaptureChannel(
      (cmd) => {
        if (cmd === 'candidates_list') return SAMPLE_CANDIDATES
        throw new Error(`unexpected command: ${cmd}`)
      },
      'claude-code',
      { outbox: OUTBOX_STATUS_VALID },
    )
    deliverCandidates(channel)
    await screen.findByRole('region', { name: 'Candidates' })
    await endRun(channel)
    const start = screen.getByRole('button', { name: 'Start' })
    expect((start as HTMLButtonElement).disabled).toBe(false)
    const approve = within(candidateRow(`${RUN_ID}/report.pdf`)).getByRole('button', {
      name: 'Approve',
    })

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      approve.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(screen.queryByLabelText('Publication approval')).toBeNull()
  })

  it('handleConfirmApproval: an Approve publication click on a confirmed block batched into the same tick as Start sends no artifact_approve', async () => {
    let approves = 0
    const channel = await startAndCaptureChannel(
      (cmd) => {
        if (cmd === 'candidates_list') return SAMPLE_CANDIDATES
        if (cmd === 'artifact_approve') {
          approves += 1
          return SAMPLE_ARTIFACT_APPROVAL
        }
        throw new Error(`unexpected command: ${cmd}`)
      },
      'claude-code',
      { outbox: OUTBOX_STATUS_VALID },
    )
    deliverCandidates(channel)
    await screen.findByRole('region', { name: 'Candidates' })
    await endRun(channel)
    await openApproval(`${RUN_ID}/report.pdf`)
    // The gate only: `confirmReportApproval` would click the button too.
    typeDigest(REPORT_SHORT)
    expect(confirmButton().disabled).toBe(false)
    const start = screen.getByRole('button', { name: 'Start' })
    const confirm = confirmButton()

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      confirm.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(approves).toBe(0)
  })

  it('handlePublish: a Publish click on an approved row batched into the same tick as Start sends no artifact_publish', async () => {
    let publishes = 0
    const { calls } = await approveReport(() => {
      publishes += 1
      return PUBLISHED_REPORT
    })
    expect(publishButton().disabled).toBe(false)
    const start = screen.getByRole('button', { name: 'Start' })
    const publish = publishButton()
    const before = calls.length

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      publish.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(publishes).toBe(0)
    expect(calls.slice(before).map((call) => call.cmd)).not.toContain('artifact_publish')
  })
})

describe('AgentPanel recovery gate and publish refusals (slice 5e)', () => {
  it('refuses an entry whose digest is empty: the gate the label names is empty too, and an empty input would otherwise satisfy it in front of a re-publication', async () => {
    const calls = mountRecovery([recoveryEntry({ sha256: '' })])
    await screen.findByRole('table', { name: 'Recovery entries' })
    fireEvent.click(within(recoveryTableRow('')).getByRole('button', { name: 'Approve' }))
    await screen.findByLabelText('Recovery approval')

    expect(recoveryGate().value).toBe('')
    expect(recoveryApproveButton().disabled).toBe(true)
    fireEvent.click(recoveryApproveButton())
    await flush()
    expect(countCalls(calls, 'recovery_approve')).toBe(0)
  })

  it('refuses a second recovery Publish that lands before React has re-rendered the disabled button: the approved bytes are published once, never twice', async () => {
    const calls = await openRecoveryApprovalBlock((cmd) => {
      if (cmd === 'recovery_approve') return RECOVERY_APPROVAL
      if (cmd === 'artifact_publish') {
        return new Promise(() => {
          // Never settles: the publication stays in flight for both clicks.
        })
      }
      return undefined
    })
    typeRecoveryGate(RECOVERY_SHORT)
    fireEvent.click(recoveryApproveButton())
    await flush()
    const publish = within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', {
      name: 'Publish',
    }) as HTMLButtonElement
    expect(publish.disabled).toBe(false)

    act(() => {
      publish.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      publish.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(countCalls(calls, 'artifact_publish')).toBe(1)
  })

  it('refuses a recovery Publish click batched into the same tick as Start', async () => {
    const calls = await openRecoveryApprovalBlock((cmd) => {
      if (cmd === 'recovery_approve') return RECOVERY_APPROVAL
      if (cmd === 'harness_spawn') return 7
      return undefined
    })
    typeRecoveryGate(RECOVERY_SHORT)
    fireEvent.click(recoveryApproveButton())
    await flush()
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
    const start = screen.getByRole('button', { name: 'Start' })
    const publish = within(recoveryTableRow(RECOVERY_SHORT)).getByRole('button', { name: 'Publish' })

    act(() => {
      start.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      publish.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    await flush()

    expect(countCalls(calls, 'artifact_publish')).toBe(0)
  })
})

describe('AgentPanel follows approvals recorded in the Executable approval region (#182)', () => {
  const NEW_EVIDENCE: Evidence = {
    ...SAMPLE_EVIDENCE,
    canonicalPath: '/opt/tool/new',
    sha256: 'b'.repeat(64),
    sha256Short: 'bbbbbbbb',
  }

  /**
   * One approvals store both panels read: `executable_approve` and
   * `executable_revoke` change it, and `approvals_list` answers from it --
   * the device store as the shell keeps it, so a panel that never asks again
   * keeps showing what it saw at mount.
   */
  function mockSharedApprovals(initial: Approval[]): void {
    let records = [...initial]
    const fallback = defaultHandlers((cmd, args) => {
      if (cmd === 'executable_pick_and_probe') return { candidateId: 7, evidence: NEW_EVIDENCE }
      if (cmd === 'executable_approve') {
        const approved = sampleApproval({ approvalId: '43', evidence: NEW_EVIDENCE })
        records = [...records, approved]
        return approved
      }
      if (cmd === 'executable_revoke') {
        records = records.map((record) =>
          record.approvalId === args.approvalId
            ? { ...record, status: 'revoked', revokedAt: 900, presence: null }
            : record,
        )
        return null
      }
      throw new Error(`unexpected command: ${cmd}`)
    })
    mockIPC((cmd, args) => (cmd === 'approvals_list' ? records : fallback(cmd, args)))
  }

  function agentApprovalValues(): string[] {
    const agent = screen.getByRole('region', { name: 'Agent' })
    const select = within(agent).getByLabelText('Approval') as HTMLSelectElement
    return Array.from(select.options).map((option) => option.value)
  }

  it('offers an approval recorded after mount without a restart', async () => {
    mockSharedApprovals([sampleApproval({ approvalId: '42' })])
    render(
      <>
        <ApprovalSurface />
        <AgentPanel />
      </>,
    )
    await selectOption('Approval', '42')
    expect(agentApprovalValues()).toEqual(['', '42'])

    const surface = screen.getByRole('region', { name: 'Executable approval' })
    fireEvent.click(within(surface).getByRole('button', { name: 'Pick executable' }))
    fireEvent.change(
      await within(surface).findByLabelText('Type the short digest (bbbbbbbb) to confirm'),
      { target: { value: 'bbbbbbbb' } },
    )
    fireEvent.click(within(surface).getByRole('button', { name: 'Approve' }))

    await waitFor(() => {
      expect(agentApprovalValues()).toEqual(['', '42', '43'])
    })
    // The selection the user had made is left alone.
    expect((screen.getByLabelText('Approval') as HTMLSelectElement).value).toBe('42')
  })

  it('withdraws a revoked approval, selected or not, and Start stops counting it as chosen', async () => {
    mockSharedApprovals([
      sampleApproval({ approvalId: '42' }),
      sampleApproval({ approvalId: '43', evidence: NEW_EVIDENCE }),
    ])
    render(
      <>
        <ApprovalSurface />
        <AgentPanel />
      </>,
    )
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
    const start = screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement
    expect(start.disabled).toBe(false)

    const surface = screen.getByRole('region', { name: 'Executable approval' })
    const row = within(within(surface).getByLabelText('Approvals list')).getByText('/opt/tool/app')
      .closest('li') as HTMLElement
    fireEvent.click(within(row).getByRole('button', { name: 'Revoke' }))

    await waitFor(() => {
      expect(agentApprovalValues()).toEqual(['', '43'])
    })
    expect((screen.getByLabelText('Approval') as HTMLSelectElement).value).toBe('')
    expect(start.disabled).toBe(true)
  })
})

describe('AgentPanel says why Start is disabled (#183)', () => {
  function startButton(): HTMLButtonElement {
    return screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement
  }

  /** The line Start's `aria-describedby` points at, or `null` when it points nowhere. */
  function startDescription(): string | null {
    const id = startButton().getAttribute('aria-describedby')
    if (id === null) return null
    return document.getElementById(id)?.textContent ?? null
  }

  it('names the adapter and the approval while neither is chosen', async () => {
    mockIPC(defaultHandlers())
    render(<AgentPanel />)
    await screen.findByRole('option', { name: SAMPLE_EVIDENCE.canonicalPath })

    expect(startButton().disabled).toBe(true)
    expect(startDescription()).toBe('Start needs: an adapter, an approval.')
    expect(screen.getByText('Start needs: an adapter, an approval.')).toBeTruthy()
  })

  it('names only the adapter when the approval and the prompt are chosen (the VP-S29 case)', async () => {
    mockIPC(defaultHandlers())
    render(<AgentPanel />)
    await selectOption('Approval', '42')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'Who are you?' } })

    expect(startButton().disabled).toBe(true)
    expect(startDescription()).toBe('Start needs: an adapter.')
  })

  it('names only the approval when the adapter is chosen', async () => {
    mockIPC(defaultHandlers())
    render(<AgentPanel />)
    await selectOption('Adapter', 'claude-code')
    await screen.findByRole('option', { name: SAMPLE_EVIDENCE.canonicalPath })

    expect(startDescription()).toBe('Start needs: an approval.')
  })

  it('names the prompt size when only the prompt is over the limit', async () => {
    await renderReady()
    fireEvent.change(screen.getByLabelText('Prompt'), {
      target: { value: 'a'.repeat(PROMPT_MAX_BYTES + 1) },
    })

    expect(startButton().disabled).toBe(true)
    expect(startDescription()).toBe('Start needs: a prompt of 16 KiB or less.')
  })

  it('shows no line and describes nothing once everything is chosen, and none while a run is active', async () => {
    await startAndCaptureChannel()

    expect(startButton().disabled).toBe(true)
    expect(startButton().getAttribute('aria-describedby')).toBeNull()
    expect(screen.queryByText(/^Start needs:/)).toBeNull()
  })

  it('shows no line with everything chosen before Start', async () => {
    await renderReady()

    expect(startButton().disabled).toBe(false)
    expect(startButton().getAttribute('aria-describedby')).toBeNull()
    expect(screen.queryByText(/^Start needs:/)).toBeNull()
  })
})

describe('AgentPanel does not offer an approval whose executable is gone or changed (#184)', () => {
  const GONE: Evidence = { ...SAMPLE_EVIDENCE, canonicalPath: '/tmp/vp-s6/gone' }
  const REBUILT: Evidence = { ...SAMPLE_EVIDENCE, canonicalPath: '/opt/tool/rebuilt' }

  function approvalOption(value: string): HTMLOptionElement {
    const select = screen.getByLabelText('Approval') as HTMLSelectElement
    const option = Array.from(select.options).find((candidate) => candidate.value === value)
    if (!option) throw new Error(`no option ${value}`)
    return option
  }

  it('lists a missing or changed executable as a disabled option that names why', async () => {
    mockIPC((cmd, args) =>
      cmd === 'approvals_list'
        ? [
            sampleApproval({ approvalId: '42' }),
            sampleApproval({ approvalId: '43', evidence: GONE, presence: 'missing' }),
            sampleApproval({ approvalId: '44', evidence: REBUILT, presence: 'changed' }),
          ]
        : defaultHandlers()(cmd, args),
    )
    render(<AgentPanel />)
    await screen.findByRole('option', { name: '/tmp/vp-s6/gone (executable missing)' })

    expect(approvalOption('42').disabled).toBe(false)
    expect(approvalOption('42').textContent).toBe(SAMPLE_EVIDENCE.canonicalPath)
    expect(approvalOption('43').disabled).toBe(true)
    expect(approvalOption('43').textContent).toBe('/tmp/vp-s6/gone (executable missing)')
    expect(approvalOption('44').disabled).toBe(true)
    expect(approvalOption('44').textContent).toBe(
      '/opt/tool/rebuilt (executable changed since approval)',
    )
  })

  it('stops counting a chosen approval once a refreshed list marks its executable missing', async () => {
    let presence: 'present' | 'missing' = 'present'
    mockIPC((cmd, args) =>
      cmd === 'approvals_list'
        ? [sampleApproval({ approvalId: '42', presence })]
        : defaultHandlers((command) => {
            if (command === 'executable_revoke') return null
            throw new Error(`unexpected command: ${command}`)
          })(cmd, args),
    )
    await renderReadyWithoutMock()
    const start = screen.getByRole('button', { name: 'Start' }) as HTMLButtonElement
    expect(start.disabled).toBe(false)

    presence = 'missing'
    // Any recorded change re-reads the list (#182); a revoke of another
    // approval is the realistic trigger.
    await act(async () => {
      await executableRevoke('99')
    })

    await waitFor(() => {
      expect(approvalOption('42').disabled).toBe(true)
    })
    expect((screen.getByLabelText('Approval') as HTMLSelectElement).value).toBe('')
    expect(start.disabled).toBe(true)
    expect(screen.getByText('Start needs: an approval.')).toBeTruthy()
  })
})

/** {@link renderReady} for a test that installed its own `mockIPC`. */
async function renderReadyWithoutMock(): Promise<void> {
  render(<AgentPanel />)
  await selectOption('Adapter', 'claude-code')
  await selectOption('Approval', '42')
  fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
}

describe('a refused or accepted launch and the outgoing run\'s late answers', () => {
  /** Run 7 starts; the next spawn is held and resolved or rejected by the test. */
  async function heldPanel(listAnswer: () => unknown, extra?: (cmd: string, args: Record<string, unknown>) => unknown) {
    const channels: LiveChannel[] = []
    const listCalls: Record<string, unknown>[] = []
    let settle: { resolve: (id: number) => void; reject: (e: unknown) => void } = { resolve: () => {}, reject: () => {} }
    await renderReady(
      (cmd, args) => {
        if (cmd === 'harness_spawn') {
          channels.push((args as { onFrame: LiveChannel }).onFrame)
          if (channels.length === 1) return 7
          return new Promise<number>((resolve, reject) => {
            settle = { resolve, reject }
          })
        }
        if (cmd === 'harness_stop') return extra?.(cmd, args) ?? { state: 'killed', code: null }
        if (cmd === 'candidates_list') {
          listCalls.push(args)
          return listAnswer()
        }
        const answer = extra?.(cmd, args)
        if (answer !== undefined) return answer
        throw new Error(`unexpected command: ${cmd}`)
      },
      'claude-code',
      { outbox: OUTBOX_STATUS_VALID },
    )
    return { channels, listCalls, settle: () => settle }
  }
  const tick = async () => {
    await act(async () => {
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
  }

  it('a kept candidates fetch that lands after the launch is accepted never dresses the new run', async () => {
    let resolveList: (rows: Candidate[]) => void = () => {}
    const p = await heldPanel(() => new Promise<Candidate[]>((resolve) => { resolveList = resolve }))
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    deliverCandidates(p.channels[0]!)
    await waitFor(() => { expect(p.listCalls).toHaveLength(1) })
    await act(async () => { p.settle().resolve(8); await new Promise((r) => { setTimeout(r, 0) }) })
    await screen.findByText('running')
    await act(async () => { resolveList(SAMPLE_CANDIDATES); await new Promise((r) => { setTimeout(r, 0) }) })
    expect(screen.queryByRole('region', { name: 'Candidates' })).toBeNull()
    // A later candidates event on the replaced run's channel starts no fetch.
    deliverCandidates(p.channels[0]!, undefined, 11)
    await tick()
    expect(p.listCalls).toHaveLength(1)
    expect(screen.getByLabelText('Agent transcript').textContent).toBe('you: do the thing')
  })

  it('a kept candidates fetch that lands after the refusal shows on the restored run', async () => {
    let resolveList: (rows: Candidate[]) => void = () => {}
    const p = await heldPanel(() => new Promise<Candidate[]>((resolve) => { resolveList = resolve }))
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    deliverCandidates(p.channels[0]!)
    await waitFor(() => { expect(p.listCalls).toHaveLength(1) })
    await act(async () => { p.settle().reject({ code: 'spawn-failed', message: 'failed to start the requested process' }); await new Promise((r) => { setTimeout(r, 0) }) })
    await screen.findByRole('alert')
    expect(screen.queryByRole('region', { name: 'Candidates' })).toBeNull()
    await act(async () => { resolveList(SAMPLE_CANDIDATES); await new Promise((r) => { setTimeout(r, 0) }) })
    expect(candidateRows()).toHaveLength(4)
    expect(screen.getByLabelText('Agent transcript').textContent).toBe(`you: do the thing${CANDIDATES_LINE}`)
  })

  it('after a refusal restored the run, an accepted launch keeps that run\'s later frames off screen', async () => {
    const p = await heldPanel(() => SAMPLE_CANDIDATES)
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await act(async () => { p.settle().reject({ code: 'spawn-failed', message: 'x' }); await new Promise((r) => { setTimeout(r, 0) }) })
    await screen.findByRole('alert')
    act(() => {
      p.channels[0]!.onmessage({ stream: 'event', body: { id: 7, seq: 1, droppedBefore: 0, kind: 'message', payload: { text: 'restored tail' } } })
    })
    expect(screen.getByLabelText('Agent transcript').textContent).toContain('restored tail')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await act(async () => { p.settle().resolve(8); await new Promise((r) => { setTimeout(r, 0) }) })
    await screen.findByText('running')
    act(() => {
      p.channels[0]!.onmessage({ stream: 'event', body: { id: 7, seq: 2, droppedBefore: 0, kind: 'message', payload: { text: 'after accept' } } })
    })
    deliverCandidates(p.channels[0]!, undefined, 3)
    await tick()
    const text = screen.getByLabelText('Agent transcript').textContent ?? ''
    expect(text).toBe('you: do the thing')
    expect(p.listCalls).toHaveLength(0)
    expect(screen.queryByRole('region', { name: 'Candidates' })).toBeNull()
  })

  it('publication lines delivered while the launch is pending, then after it is accepted, never show', async () => {
    const calls: { cmd: string }[] = []
    let channelRef: LiveChannel | undefined
    let publishChannel: LiveStateChannel | undefined
    let spawns = 0
    let resolveSpawn: (id: number) => void = () => {}
    await renderReady(
      (cmd, args) => {
        calls.push({ cmd })
        if (cmd === 'harness_spawn') {
          spawns += 1
          if (spawns === 1) {
            channelRef = (args as { onFrame: LiveChannel }).onFrame
            return 7
          }
          return new Promise<number>((resolve) => { resolveSpawn = resolve })
        }
        if (cmd === 'candidates_list') return SAMPLE_CANDIDATES
        if (cmd === 'artifact_approve') return SAMPLE_ARTIFACT_APPROVAL
        if (cmd === 'artifact_publish') {
          publishChannel = (args as { onState: LiveStateChannel }).onState
          return new Promise<Publication>(() => {})
        }
        throw new Error(`unexpected command: ${cmd}`)
      },
      'claude-code',
      { outbox: OUTBOX_STATUS_VALID },
    )
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    deliverCandidates(channelRef!)
    await screen.findByRole('region', { name: 'Candidates' })
    await endRun(channelRef!)
    await openApproval(REPORT_NAME)
    confirmReportApproval()
    await waitFor(() => { expect(actionCell(REPORT_NAME)).toBe(APPROVED_REPORT_CELL) })
    await clickPublish(calls)
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    deliverArtifactState(publishChannel!, 'published-local')
    await act(async () => { resolveSpawn(8); await new Promise((r) => { setTimeout(r, 0) }) })
    await screen.findByText('running')
    deliverArtifactState(publishChannel!, 'registered', 'pending')
    expect(transcriptTexts()).toEqual(['you: do the thing'])
  })

  type HeldPanel = Awaited<ReturnType<typeof heldPanel>>

  const REFUSAL = { code: 'spawn-failed', message: 'failed to start the requested process' }
  const REFUSAL_LINE = 'spawn-failed: failed to start the requested process'
  const LIST_FAILURE = { code: 'outbox-invalid', message: 'the classification policy could not be loaded' }
  const LIST_FAILURE_LINE = 'outbox-invalid: the classification policy could not be loaded'
  const PUBLISH_FAILURE = {
    code: 'duplicate-publication',
    message: 'an artifact with this content is already registered for this project',
    detail: { publicationId: PUBLICATION_ID, catalogId: CATALOG_ID },
  }
  const PUBLISH_FAILURE_LINE =
    'duplicate-publication: an artifact with this content is already registered for this project (publication 2a91ea59, catalog main/2a91ea59)'

  /** Refuses the held spawn and lets the refusal settle. */
  async function refuse(p: HeldPanel): Promise<void> {
    await act(async () => {
      p.settle().reject(REFUSAL)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
  }

  /** Starts run 7, stops it, and clicks Start again: that spawn is held. */
  async function startStopAndHoldNext(): Promise<void> {
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
  }

  /** The banner's lines in order, once it carries a restored run's kept error (S2). */
  function bannerLines(): string[] {
    return Array.from(screen.getByTestId('agent-error-banner').children)
      .filter((line) => line.tagName === 'DIV')
      .map((line) => line.textContent ?? '')
  }

  /**
   * Run 7 lists its inventory (`listAnswer`, the sample rows by default)
   * and ends; report.pdf is approved and Publish clicked, the publication
   * held until the test rejects it.
   */
  async function heldPublication(listAnswer: () => unknown = () => SAMPLE_CANDIDATES): Promise<{
    p: HeldPanel
    rejectPublish: (reason: unknown) => void
  }> {
    const calls: { cmd: string }[] = []
    let rejectPublish: (reason: unknown) => void = () => {}
    const p = await heldPanel(listAnswer, (cmd) => {
      calls.push({ cmd })
      if (cmd === 'artifact_approve') return SAMPLE_ARTIFACT_APPROVAL
      if (cmd === 'artifact_publish') {
        return new Promise<Publication>((_resolve, reject) => {
          rejectPublish = reject
        })
      }
      return undefined
    })
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    deliverCandidates(p.channels[0]!)
    await screen.findByRole('region', { name: 'Candidates' })
    await endRun(p.channels[0]!)
    await openApproval(REPORT_NAME)
    confirmReportApproval()
    await waitFor(() => {
      expect(actionCell(REPORT_NAME)).toBe(APPROVED_REPORT_CELL)
    })
    await clickPublish(calls)
    return { p, rejectPublish: (reason) => rejectPublish(reason) }
  }

  it("keeps the error of the outgoing run's candidates fetch that fails while the launch is pending, and shows it below the refusal's message when the launch is refused (S2)", async () => {
    let rejectList: (reason: unknown) => void = () => {}
    const p = await heldPanel(
      () =>
        new Promise<Candidate[]>((_resolve, reject) => {
          rejectList = reject
        }),
    )
    await startStopAndHoldNext()
    deliverCandidates(p.channels[0]!)
    await waitFor(() => {
      expect(p.listCalls).toHaveLength(1)
    })
    // The fetch fails while the launch is still pending: the error exists
    // before the refusal, and is kept with the outgoing run, like its
    // transcript -- no banner over the launch, no line in the transcript.
    await act(async () => {
      rejectList(LIST_FAILURE)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    expect(screen.queryByRole('alert')).toBeNull()
    expect(screen.getByLabelText('Agent transcript').textContent).toBe('you: do the thing')

    await refuse(p)

    const banner = await screen.findByRole('alert')
    expect(banner).toBe(screen.getByTestId('agent-error-banner'))
    expect(bannerLines()).toEqual([REFUSAL_LINE, LIST_FAILURE_LINE])
    expect(banner.textContent).toBe(`${REFUSAL_LINE}${LIST_FAILURE_LINE}`)
    expect(screen.getByLabelText('Agent transcript').textContent).toBe(`you: do the thing${CANDIDATES_LINE}`)
    expect(screen.queryByRole('region', { name: 'Candidates' })).toBeNull()
  })

  it("drops the outgoing run's kept error when a frame of the refused launch already took the screen, as that run's transcript does not come back (S2)", async () => {
    const p = await heldPanel(() => Promise.reject(LIST_FAILURE))
    await startStopAndHoldNext()
    deliverCandidates(p.channels[0]!)
    await waitFor(() => {
      expect(p.listCalls).toHaveLength(1)
    })
    await tick()
    act(() => {
      p.channels[1]!.onmessage({
        stream: 'event',
        body: { id: 8, seq: 0, droppedBefore: 0, kind: 'diagnostic', payload: { text: 'spawn diagnostics' } },
      })
    })

    await refuse(p)

    await waitFor(() => {
      expect(screen.getByTestId('agent-error-banner').textContent).toBe(REFUSAL_LINE)
    })
    expect(screen.getByLabelText('Agent transcript').textContent).toContain('diagnostic: spawn diagnostics')
  })

  it("keeps the error of the outgoing run's publication that fails while the launch is pending, and shows it below the refusal's message when the launch is refused, the row's Publish enabled again (S2)", async () => {
    const { p, rejectPublish } = await heldPublication()
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await act(async () => {
      rejectPublish(PUBLISH_FAILURE)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    expect(screen.queryByRole('alert')).toBeNull()

    await refuse(p)

    await screen.findByRole('alert')
    expect(bannerLines()).toEqual([REFUSAL_LINE, PUBLISH_FAILURE_LINE])
    expect(actionCell(REPORT_NAME)).toBe(APPROVED_REPORT_CELL)
  })

  it('shows the kept error alone when a switch restart held for review starts nothing, since that answer carries no message of its own (S2)', async () => {
    const prepared: SwitchPrepare = {
      schema: 'omnifrons.switch-prepare/1',
      checkpointId: 'cp-1',
      state: 'prepared',
      reasons: [],
      switchCheck: SWITCH_CHECK_FIXTURE,
    }
    const needsReview: SwitchRestart = {
      schema: 'omnifrons.switch-restart/1',
      checkpointId: 'cp-1',
      brief: 'UNTRUSTED startup brief from an Omnifrons switch checkpoint',
      reasons: ['workspace-changed'],
      consistency: { kind: 'changed', added: 1, removed: 2, modified: 3 },
      result: { kind: 'needs-review' },
    }
    let answerRestart: (answer: SwitchRestart) => void = () => {}
    const p = await heldPanel(
      () => Promise.reject(LIST_FAILURE),
      (cmd) => {
        if (cmd === 'switch_prepare') return prepared
        if (cmd === 'switch_restart') {
          return new Promise<SwitchRestart>((resolve) => {
            answerRestart = resolve
          })
        }
        return undefined
      },
    )
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')
    fireEvent.click(screen.getByRole('button', { name: 'Prepare switch' }))
    await screen.findByRole('region', { name: 'Switch preview' })
    fireEvent.change(screen.getByLabelText('Prompt to continue with'), { target: { value: 'carry on' } })
    fireEvent.click(screen.getByRole('button', { name: 'Restart' }))
    deliverCandidates(p.channels[0]!)
    await waitFor(() => {
      expect(p.listCalls).toHaveLength(1)
    })
    await tick()
    expect(screen.queryByTestId('agent-error-banner')).toBeNull()

    await act(async () => {
      answerRestart(needsReview)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    await screen.findByRole('region', { name: 'Restart review' })
    expect(bannerLines()).toEqual([LIST_FAILURE_LINE])
    expect(screen.getByTestId('agent-error-banner').textContent).toBe(LIST_FAILURE_LINE)
  })

  it('drops the kept errors with the outgoing run when the launch is accepted: they never show, not even under a later refusal (S2)', async () => {
    let listFails = false
    const { p, rejectPublish } = await heldPublication(() =>
      listFails ? Promise.reject(LIST_FAILURE) : SAMPLE_CANDIDATES,
    )
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    listFails = true
    deliverCandidates(p.channels[0]!, undefined, 11)
    await waitFor(() => {
      expect(p.listCalls).toHaveLength(2)
    })
    await act(async () => {
      rejectPublish(PUBLISH_FAILURE)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    await act(async () => {
      p.settle().resolve(8)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    await screen.findByText('running')
    expect(screen.queryByRole('alert')).toBeNull()

    await endRun(p.channels[1]!, 8, 1)
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await refuse(p)

    const banner = await screen.findByRole('alert')
    expect(banner.textContent).toBe(REFUSAL_LINE)
    expect(bannerLines()).toEqual([])
  })

  it("shows the error of a publication of the run a refusal put back, as for the current run's (S2)", async () => {
    const { p, rejectPublish } = await heldPublication()
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await refuse(p)
    expect((await screen.findByRole('alert')).textContent).toBe(REFUSAL_LINE)

    await act(async () => {
      rejectPublish(PUBLISH_FAILURE)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })

    expect(screen.getByRole('alert').textContent).toBe(PUBLISH_FAILURE_LINE)
    expect(actionCell(REPORT_NAME)).toBe(APPROVED_REPORT_CELL)
  })

  const APPROVE_FAILURE = { code: 'refused', message: "the candidate's digest does not match the approval request" }
  const APPROVE_FAILURE_LINE = "refused: the candidate's digest does not match the approval request"
  const STOP_FAILURE = { code: 'invalid-request', message: 'stop was rejected' }
  const STOP_FAILURE_LINE = 'invalid-request: stop was rejected'

  /**
   * Run 7 lists its inventory and ends; report.pdf's approval is confirmed,
   * the `artifact_approve` held until the test rejects it.
   */
  async function heldApproval(): Promise<{ p: HeldPanel; rejectApprove: (reason: unknown) => void }> {
    let rejectApprove: (reason: unknown) => void = () => {}
    const p = await heldPanel(
      () => SAMPLE_CANDIDATES,
      (cmd) => {
        if (cmd === 'artifact_approve') {
          return new Promise<ArtifactApproval>((_resolve, reject) => {
            rejectApprove = reject
          })
        }
        return undefined
      },
    )
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    deliverCandidates(p.channels[0]!)
    await screen.findByRole('region', { name: 'Candidates' })
    await endRun(p.channels[0]!)
    await openApproval(REPORT_NAME)
    confirmReportApproval()
    await waitFor(() => {
      expect(confirmButton().disabled).toBe(true)
    })
    return { p, rejectApprove: (reason) => rejectApprove(reason) }
  }

  /**
   * Run 7 runs and Stop is clicked, the `harness_stop` held until the test
   * rejects it; the run then ends on its own channel, which enables Start.
   */
  async function heldStop(): Promise<{ p: HeldPanel; rejectStop: (reason: unknown) => void }> {
    let rejectStop: (reason: unknown) => void = () => {}
    const p = await heldPanel(
      () => SAMPLE_CANDIDATES,
      (cmd) => {
        if (cmd === 'harness_stop') {
          return new Promise((_resolve, reject) => {
            rejectStop = reject
          })
        }
        return undefined
      },
    )
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await endRun(p.channels[0]!)
    return { p, rejectStop: (reason) => rejectStop(reason) }
  }

  const flush = () =>
    new Promise((resolve) => {
      setTimeout(resolve, 0)
    })

  it("shows the error of an Approve that fails after the launch was refused, as the error of the run the refusal put back (S2)", async () => {
    const { p, rejectApprove } = await heldApproval()
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await refuse(p)
    expect((await screen.findByRole('alert')).textContent).toBe(REFUSAL_LINE)

    await act(async () => {
      rejectApprove(APPROVE_FAILURE)
      await flush()
    })

    expect(screen.getByRole('alert').textContent).toBe(APPROVE_FAILURE_LINE)
    expect(actionCell(REPORT_NAME)).toBe('Approve')
  })

  it("keeps the error of an Approve that fails while the launch is pending, and shows it below the refusal's message when the launch is refused (S2)", async () => {
    const { p, rejectApprove } = await heldApproval()
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await act(async () => {
      rejectApprove(APPROVE_FAILURE)
      await flush()
    })
    expect(screen.queryByRole('alert')).toBeNull()

    await refuse(p)

    await screen.findByRole('alert')
    expect(bannerLines()).toEqual([REFUSAL_LINE, APPROVE_FAILURE_LINE])
  })

  it('drops the error of an Approve that fails after an accepted launch replaced its run, as Publish does (S2)', async () => {
    const { p, rejectApprove } = await heldApproval()
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await act(async () => {
      p.settle().resolve(8)
      await flush()
    })
    await screen.findByText('running')

    await act(async () => {
      rejectApprove(APPROVE_FAILURE)
      await flush()
    })

    expect(screen.queryByRole('alert')).toBeNull()
  })

  it("shows the error of a Stop that fails after the launch was refused, as the error of the run the refusal put back (S2)", async () => {
    const { p, rejectStop } = await heldStop()
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await refuse(p)
    expect((await screen.findByRole('alert')).textContent).toBe(REFUSAL_LINE)

    await act(async () => {
      rejectStop(STOP_FAILURE)
      await flush()
    })

    expect(screen.getByRole('alert').textContent).toBe(STOP_FAILURE_LINE)
  })

  it("keeps the error of a Stop that fails while the launch is pending, and shows it below the refusal's message when the launch is refused (S2)", async () => {
    const { p, rejectStop } = await heldStop()
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await act(async () => {
      rejectStop(STOP_FAILURE)
      await flush()
    })
    expect(screen.queryByRole('alert')).toBeNull()

    await refuse(p)

    await screen.findByRole('alert')
    expect(bannerLines()).toEqual([REFUSAL_LINE, STOP_FAILURE_LINE])
  })

  it('drops the error of a Stop that fails after an accepted launch replaced its run (S2)', async () => {
    const { p, rejectStop } = await heldStop()
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await act(async () => {
      p.settle().resolve(8)
      await flush()
    })
    await screen.findByText('running')

    await act(async () => {
      rejectStop(STOP_FAILURE)
      await flush()
    })

    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('shows an unexpected error kept while the launch is pending as the second line of the refusal banner, and never its message (S3)', async () => {
    const p = await heldPanel(() => Promise.reject(new Error('journal path /secret/work-area')))
    await startStopAndHoldNext()
    deliverCandidates(p.channels[0]!)
    await waitFor(() => {
      expect(p.listCalls).toHaveLength(1)
    })
    await tick()
    expect(screen.queryByRole('alert')).toBeNull()

    await refuse(p)

    const banner = await screen.findByRole('alert')
    expect(bannerLines()).toEqual([REFUSAL_LINE, 'unexpected error'])
    expect(banner.textContent).not.toContain('/secret/work-area')
  })

  it("ignores a candidates answer of a run an accepted launch replaced, even when it lands after the new run's own answer (S3, R3-run-request-map-pruning)", async () => {
    const answers: ((rows: Candidate[]) => void)[] = []
    const p = await heldPanel(
      () =>
        new Promise<Candidate[]>((resolve) => {
          answers.push(resolve)
        }),
    )
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    deliverCandidates(p.channels[0]!)
    await waitFor(() => {
      expect(p.listCalls).toHaveLength(1)
    })
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await act(async () => {
      p.settle().resolve(8)
      await flush()
    })
    await screen.findByText('running')
    act(() => {
      p.channels[1]!.onmessage({
        stream: 'event',
        body: { id: 8, seq: 1, droppedBefore: 0, kind: 'candidates', payload: CANDIDATES_SUMMARY },
      })
    })
    await waitFor(() => {
      expect(p.listCalls).toHaveLength(2)
    })
    await act(async () => {
      answers[1]!(SAMPLE_CANDIDATES.slice(0, 1))
      await flush()
    })
    expect(candidateRows().map((cells) => cells[0])).toEqual([SAMPLE_CANDIDATES[0]!.name])

    await act(async () => {
      answers[0]!(SAMPLE_CANDIDATES)
      await flush()
    })

    expect(candidateRows().map((cells) => cells[0])).toEqual([SAMPLE_CANDIDATES[0]!.name])
  })

  it('refreshes the wrong-root findings on a misplaced frame from the outgoing run while the launch is pending, and from the run a refusal put back (S3)', async () => {
    let rows: MisplacedRow[] = []
    const wrongRootCalls: string[] = []
    const p = await heldPanel(
      () => SAMPLE_CANDIDATES,
      (cmd) => {
        if (cmd === 'misplaced_list') {
          wrongRootCalls.push(cmd)
          return rows
        }
        if (cmd === 'wrongroot_status') {
          wrongRootCalls.push(cmd)
          return answerWrongRootFresh(cmd)
        }
        return undefined
      },
    )
    await waitFor(() => {
      expect(countOf(wrongRootCalls, 'misplaced_list')).toBe(1)
    })
    await startStopAndHoldNext()
    rows = [MISPLACED_REPORT]

    deliverMisplaced(p.channels[0]!)

    await screen.findByRole('table', { name: 'Misplaced files' })
    expect(misplacedRows().map((cells) => cells[0])).toEqual(['docs/report.pdf'])
    expect(countOf(wrongRootCalls, 'misplaced_list')).toBe(2)
    expect(countOf(wrongRootCalls, 'wrongroot_status')).toBe(2)
    // The frame's line is kept with the outgoing run's transcript.
    expect(transcriptTexts()).toEqual(['you: do the thing'])

    await refuse(p)
    await screen.findByRole('alert')
    expect(transcriptTexts()).toEqual([
      'you: do the thing',
      'scan: 12 scanned, 2 findings, 1 ignored, 3 excluded, 0 unreadable',
    ])
    rows = [MISPLACED_REPORT, MISPLACED_BUNDLE]

    deliverMisplaced(p.channels[0]!, SCAN_SUMMARY, 11)

    await waitFor(() => {
      expect(misplacedRows().map((cells) => cells[0])).toEqual(['docs/report.pdf', 'build/bundle.zip'])
    })
    expect(countOf(wrongRootCalls, 'misplaced_list')).toBe(3)
    expect(countOf(wrongRootCalls, 'wrongroot_status')).toBe(3)
  })

  it("applies the latest candidates fetch for one run when two land out of order: the first started for the table on screen, the second for the same run's table kept aside by a pending launch (S4)", async () => {
    const answers: ((rows: Candidate[]) => void)[] = []
    const p = await heldPanel(
      () =>
        new Promise<Candidate[]>((resolve) => {
          answers.push(resolve)
        }),
    )
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    await screen.findByText('running')
    deliverCandidates(p.channels[0]!)
    await waitFor(() => {
      expect(p.listCalls).toHaveLength(1)
    })
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')
    fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    // The shell emits one candidates event per run today; a second one for
    // the same run starts the later fetch, on the kept channel.
    deliverCandidates(p.channels[0]!, undefined, 11)
    await waitFor(() => {
      expect(p.listCalls).toHaveLength(2)
    })

    await act(async () => {
      answers[1]!(SAMPLE_CANDIDATES.slice(0, 1))
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    await act(async () => {
      answers[0]!(SAMPLE_CANDIDATES)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    await refuse(p)
    await screen.findByRole('alert')

    expect(candidateRows().map((cells) => cells[0])).toEqual([SAMPLE_CANDIDATES[0]!.name])
  })

  // The independent verifier's probes for the kept errors, the misplaced
  // refresh and the per-run candidates order, kept as regression tests.
  describe('kept errors and late answers around a launch, verifier probes', () => {
    const V_REFUSAL = { code: 'spawn-failed', message: 'failed to start the requested process' }
    const V_REFUSAL_LINE = 'spawn-failed: failed to start the requested process'
    const V_LIST_FAILURE = { code: 'outbox-invalid', message: 'the classification policy could not be loaded' }
    const V_LIST_FAILURE_LINE = 'outbox-invalid: the classification policy could not be loaded'
    const V_PUBLISH_FAILURE = {
      code: 'duplicate-publication',
      message: 'an artifact with this content is already registered for this project',
      detail: { publicationId: PUBLICATION_ID, catalogId: CATALOG_ID },
    }
    const V_PUBLISH_FAILURE_LINE =
      'duplicate-publication: an artifact with this content is already registered for this project (publication 2a91ea59, catalog main/2a91ea59)'

    const settleTick = async (f: () => void) => {
      await act(async () => {
        f()
        await new Promise((r) => {
          setTimeout(r, 0)
        })
      })
    }
    const bannerText = () => screen.queryByTestId('agent-error-banner')?.textContent ?? null
    const bannerDivLines = () => {
      const b = screen.queryByTestId('agent-error-banner')
      return b === null ? null : Array.from(b.children).filter((l) => l.tagName === 'DIV').map((l) => l.textContent ?? '')
    }
    const vCount = (cmds: string[], cmd: string) => cmds.filter((c) => c === cmd).length

    async function vStartStopHold() {
      fireEvent.click(screen.getByRole('button', { name: 'Start' }))
      await screen.findByText('running')
      fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
      await screen.findByText('killed')
      fireEvent.click(screen.getByRole('button', { name: 'Start' }))
    }

    async function vHeldPublication(listAnswer: () => unknown = () => SAMPLE_CANDIDATES) {
      const calls: { cmd: string }[] = []
      let rejectPublish: (reason: unknown) => void = () => {}
      const p = await heldPanel(listAnswer, (cmd) => {
        calls.push({ cmd })
        if (cmd === 'artifact_approve') return SAMPLE_ARTIFACT_APPROVAL
        if (cmd === 'artifact_publish') {
          return new Promise<Publication>((_resolve, reject) => {
            rejectPublish = reject
          })
        }
        return undefined
      })
      fireEvent.click(screen.getByRole('button', { name: 'Start' }))
      await screen.findByText('running')
      deliverCandidates(p.channels[0]!)
      await screen.findByRole('region', { name: 'Candidates' })
      await endRun(p.channels[0]!)
      await openApproval(REPORT_NAME)
      confirmReportApproval()
      await waitFor(() => {
        expect(actionCell(REPORT_NAME)).toBe(APPROVED_REPORT_CELL)
      })
      await clickPublish(calls)
      return { p, rejectPublish: (reason: unknown) => rejectPublish(reason) }
    }

    it('a kept error shows once: the next launch clears it and a second refusal shows its own message alone', async () => {
      const p = await heldPanel(() => Promise.reject(V_LIST_FAILURE))
      await vStartStopHold()
      deliverCandidates(p.channels[0]!)
      await waitFor(() => {
        expect(p.listCalls).toHaveLength(1)
      })
      await tick()
      expect(bannerText()).toBeNull()
      await settleTick(() => p.settle().reject(V_REFUSAL))
      await screen.findByRole('alert')
      expect(bannerDivLines()).toEqual([V_REFUSAL_LINE, V_LIST_FAILURE_LINE])
      fireEvent.click(screen.getByRole('button', { name: 'Start' }))
      expect(bannerText()).toBeNull()
      await settleTick(() => p.settle().reject(V_REFUSAL))
      await screen.findByRole('alert')
      expect(bannerText()).toBe(V_REFUSAL_LINE)
      expect(bannerDivLines()).toEqual([])
    })

    it('an error of the restored run replaces both lines of the refusal banner', async () => {
      let listFails = false
      const { p, rejectPublish } = await vHeldPublication(() => (listFails ? Promise.reject(V_LIST_FAILURE) : SAMPLE_CANDIDATES))
      fireEvent.click(screen.getByRole('button', { name: 'Start' }))
      listFails = true
      deliverCandidates(p.channels[0]!, undefined, 11)
      await waitFor(() => {
        expect(p.listCalls).toHaveLength(2)
      })
      await tick()
      expect(bannerText()).toBeNull()
      await settleTick(() => p.settle().reject(V_REFUSAL))
      await screen.findByRole('alert')
      expect(bannerDivLines()).toEqual([V_REFUSAL_LINE, V_LIST_FAILURE_LINE])
      await settleTick(() => rejectPublish(V_PUBLISH_FAILURE))
      expect(bannerText()).toBe(V_PUBLISH_FAILURE_LINE)
      expect(bannerDivLines()).toEqual([])
    })

    it('a candidates fetch of the restored run that fails after the refusal shows in the banner', async () => {
      let listFails = false
      const p = await heldPanel(() => (listFails ? Promise.reject(V_LIST_FAILURE) : SAMPLE_CANDIDATES))
      await vStartStopHold()
      await settleTick(() => p.settle().reject(V_REFUSAL))
      await screen.findByRole('alert')
      listFails = true
      deliverCandidates(p.channels[0]!, undefined, 11)
      await waitFor(() => {
        expect(p.listCalls).toHaveLength(1)
      })
      await tick()
      expect(bannerText()).toBe(V_LIST_FAILURE_LINE)
    })

    it('two errors kept while pending: the latest one shows under the refusal', async () => {
      let listFails = false
      const { p, rejectPublish } = await vHeldPublication(() => (listFails ? Promise.reject(V_LIST_FAILURE) : SAMPLE_CANDIDATES))
      fireEvent.click(screen.getByRole('button', { name: 'Start' }))
      listFails = true
      deliverCandidates(p.channels[0]!, undefined, 11)
      await waitFor(() => {
        expect(p.listCalls).toHaveLength(2)
      })
      await tick()
      await settleTick(() => rejectPublish(V_PUBLISH_FAILURE))
      expect(bannerText()).toBeNull()
      await settleTick(() => p.settle().reject(V_REFUSAL))
      await screen.findByRole('alert')
      expect(bannerDivLines()).toEqual([V_REFUSAL_LINE, V_PUBLISH_FAILURE_LINE])
    })

    it('a kept fetch started before the restored run\'s screen fetch loses whichever lands last', async () => {
      const answers: ((rows: Candidate[]) => void)[] = []
      const p = await heldPanel(() => new Promise<Candidate[]>((resolve) => { answers.push(resolve) }))
      await vStartStopHold()
      deliverCandidates(p.channels[0]!)
      await waitFor(() => {
        expect(p.listCalls).toHaveLength(1)
      })
      await settleTick(() => p.settle().reject(V_REFUSAL))
      await screen.findByRole('alert')
      deliverCandidates(p.channels[0]!, undefined, 11)
      await waitFor(() => {
        expect(p.listCalls).toHaveLength(2)
      })
      await settleTick(() => answers[1]!(SAMPLE_CANDIDATES.slice(0, 1)))
      await settleTick(() => answers[0]!(SAMPLE_CANDIDATES))
      expect(candidateRows().map((cells) => cells[0])).toEqual([SAMPLE_CANDIDATES[0]!.name])
    })

    it('an earlier screen fetch that fails after a later kept fetch for the same run succeeded raises no banner over the restored rows', async () => {
      const answers: { resolve: (rows: Candidate[]) => void; reject: (e: unknown) => void }[] = []
      const p = await heldPanel(() => new Promise<Candidate[]>((resolve, reject) => { answers.push({ resolve, reject }) }))
      fireEvent.click(screen.getByRole('button', { name: 'Start' }))
      await screen.findByText('running')
      deliverCandidates(p.channels[0]!)
      await waitFor(() => {
        expect(p.listCalls).toHaveLength(1)
      })
      fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
      await screen.findByText('killed')
      fireEvent.click(screen.getByRole('button', { name: 'Start' }))
      deliverCandidates(p.channels[0]!, undefined, 11)
      await waitFor(() => {
        expect(p.listCalls).toHaveLength(2)
      })
      await settleTick(() => answers[1]!.resolve(SAMPLE_CANDIDATES.slice(0, 1)))
      await settleTick(() => p.settle().reject(V_REFUSAL))
      await screen.findByRole('alert')
      expect(candidateRows()).toHaveLength(1)
      await settleTick(() => answers[0]!.reject(V_LIST_FAILURE))
      expect(bannerText()).toBe(V_REFUSAL_LINE)
      expect(candidateRows()).toHaveLength(1)
    })

    it('a publication of a run an accepted launch replaced raises no banner when it fails', async () => {
      const { p, rejectPublish } = await vHeldPublication()
      fireEvent.click(screen.getByRole('button', { name: 'Start' }))
      await settleTick(() => p.settle().resolve(8))
      await screen.findByText('running')
      await settleTick(() => rejectPublish(V_PUBLISH_FAILURE))
      expect(bannerText()).toBeNull()
    })

    it('a misplaced frame from a run an accepted launch replaced refreshes nothing', async () => {
      const wrongRootCalls: string[] = []
      const p = await heldPanel(
        () => SAMPLE_CANDIDATES,
        (cmd) => {
          if (cmd === 'misplaced_list') {
            wrongRootCalls.push(cmd)
            return []
          }
          if (cmd === 'wrongroot_status') {
            wrongRootCalls.push(cmd)
            return answerWrongRootFresh(cmd)
          }
          return undefined
        },
      )
      await waitFor(() => {
        expect(vCount(wrongRootCalls, 'misplaced_list')).toBe(1)
      })
      await vStartStopHold()
      await settleTick(() => p.settle().resolve(8))
      await screen.findByText('running')
      await tick()
      const before = wrongRootCalls.length
      deliverMisplaced(p.channels[0]!)
      await tick()
      await tick()
      expect(wrongRootCalls.length).toBe(before)
    })
  })

})

/** How many times `cmd` appears in `cmds`. */
function countOf(cmds: string[], cmd: string): number {
  return cmds.filter((entry) => entry === cmd).length
}

describe('AgentPanel hosts the portable-work handoff (task T6)', () => {
  const PREPARED = {
    schema: 'omnifrons.handoff-prepare/1',
    remote: 'origin',
    recorded: true,
    task: null,
    preview: {
      handoffId: '20261201T120000Z-0123456789abcdef',
      base: 'a1'.repeat(20),
      tree: 'b2'.repeat(20),
      manifestDigest: 'd4'.repeat(32),
      trackedChanges: [],
      deletions: [],
      selectedUntracked: [],
      exclusions: [],
      pathBlocks: [],
      repositoryBlocks: [],
      blocked: false,
    },
  }

  it("prepares with the adapter picked on the panel, and holds the sender's actions while a run is live", async () => {
    const prepares: Record<string, unknown>[] = []
    const channel = await startAndCaptureChannel((cmd, args) => {
      if (cmd === 'handoff_prepare') {
        prepares.push(args)
        return PREPARED
      }
      throw new Error(`unexpected command: ${cmd}`)
    }, 'pty-cli')

    const handoff = screen.getByRole('region', { name: 'Handoff' })
    const prepare = within(handoff).getByRole('button', { name: 'Prepare handoff' }) as HTMLButtonElement
    expect(prepare.disabled).toBe(true)
    expect(within(handoff).getByText('Prepare needs: the run to end.')).toBeTruthy()

    act(() => {
      channel.onmessage({ stream: 'state', body: { id: 7, seq: 1, droppedBefore: 0, state: 'exited', code: 0 } })
    })
    await waitFor(() => expect(prepare.disabled).toBe(false))
    fireEvent.click(prepare)

    await within(handoff).findByRole('region', { name: 'Handoff preview' })
    expect(prepares).toEqual([{ adapterId: 'pty-cli', selected: [] }])
  })

  it('resumes a claimed handoff as the panel\'s own run, and refreshes the workspace as a pick does (handoff-resume S3)', async () => {
    const HID = '20261201T120000Z-0123456789abcdef'
    const REF = `refs/omnifrons/handoffs/claude-code/${HID}`
    const WORKTREE = `/home/user/repo-handoffs/${HID}`
    const BRIEF = '[Omnifrons startup brief: untrusted context]\n'
    const commands: { cmd: string; args: Record<string, unknown> }[] = []
    let frames: { onmessage: (frame: HarnessFrame) => void } | undefined
    let switchChecks = 0
    const handlers = defaultHandlers((cmd, args) => {
      commands.push({ cmd, args })
      switch (cmd) {
        case 'handoff_list_remote':
          return {
            schema: 'omnifrons.handoff-remote/1',
            remote: 'origin',
            handoffs: [
              { managedRef: REF, agent: 'claude-code', handoffId: HID, commit: 'c3'.repeat(20), createdUnixSeconds: 1_796_126_400, stale: false },
            ],
            unrecognized: 0,
          }
        case 'handoff_receive_preview':
          return {
            schema: 'omnifrons.handoff-receive-preview/1',
            handoffId: HID,
            agent: 'claude-code',
            managedRef: REF,
            project: 'f6'.repeat(20),
            remote: 'origin',
            remoteUrl: 'https://example.invalid/repo.git',
            base: 'a1'.repeat(20),
            commit: 'c3'.repeat(20),
            manifestDigest: 'd4'.repeat(32),
            trackedChanges: [],
            deletions: [],
            selectedUntracked: [],
            vector: { task: 'fix the parser', adapter: 'pty-cli', run: 'exited:0', memoryState: 'uncertain', memoryReason: 'no-sync-profile' },
            state: 'published-unverified',
          }
        case 'handoff_claim':
          return { schema: 'omnifrons.handoff-claim/1', handoffId: HID, worktreeDisplayPath: WORKTREE, state: 'claimed' }
        case 'handoff_resume_prepare':
          return {
            schema: 'omnifrons.handoff-resume-prepare/1',
            handoffId: HID,
            worktreeDisplayPath: WORKTREE,
            changesActiveWorkspace: true,
            targetAdapter: 'claude-code',
            vector: { task: 'fix the parser', adapter: 'pty-cli', run: 'exited:0', memoryState: 'uncertain', memoryReason: 'no-sync-profile' },
            condition: 'unchanged',
            reasons: [],
            switchCheck: SWITCH_CHECK_FIXTURE,
            brief: BRIEF,
          }
        case 'handoff_resume_start':
          frames = (args as { onFrame: { onmessage: (frame: HarnessFrame) => void } }).onFrame
          return {
            schema: 'omnifrons.handoff-resume-start/1',
            handoffId: HID,
            brief: BRIEF,
            reasons: [],
            condition: 'unchanged',
            workspace: { displayPath: WORKTREE, workArea: 'valid' },
            result: { kind: 'started', outcome: 'claimed', process: 7 },
          }
        default:
          return null
      }
    })
    mockIPC((cmd, args) => {
      if (cmd === 'definition_switch_check') switchChecks += 1
      return handlers(cmd, args)
    })
    render(<AgentPanel />)
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    await screen.findByText('reaches')
    expect(switchChecks).toBe(1)

    const handoff = screen.getByRole('region', { name: 'Handoff' })
    fireEvent.click(within(handoff).getByRole('button', { name: 'List remote handoffs' }))
    fireEvent.click(await within(handoff).findByRole('button', { name: `Preview ${HID}` }))
    await within(handoff).findByRole('region', { name: 'Received handoff' })
    fireEvent.click(within(handoff).getByRole('button', { name: 'Claim handoff' }))
    await within(handoff).findByLabelText('Claimed')
    expect(commands.map((entry) => entry.cmd).filter((cmd) => cmd.startsWith('handoff_resume'))).toEqual([])

    fireEvent.click(within(handoff).getByRole('button', { name: 'Resume with claude-code' }))
    await within(handoff).findByRole('region', { name: 'Resume preview' })
    fireEvent.change(within(handoff).getByRole('textbox', { name: 'Prompt to resume with' }), { target: { value: 'keep going' } })
    fireEvent.click(within(handoff).getByRole('button', { name: 'Approve and start' }))

    await screen.findByText('running')
    const start = commands.find((entry) => entry.cmd === 'handoff_resume_start')
    const { onFrame, ...sent } = start?.args ?? {}
    expect(sent).toEqual({
      managedRef: REF,
      targetAdapter: 'claude-code',
      prompt: 'keep going',
      approval: '42',
      startAnyway: false,
    })
    // The run is the panel's: its frames reach the transcript.
    act(() => {
      frames?.onmessage({
        stream: 'event',
        body: { id: 7, seq: 0, droppedBefore: 0, kind: 'diagnostic', payload: { text: 'resumed in the worktree' } },
      })
    })
    expect(screen.getByLabelText('Agent transcript').textContent).toContain('resumed in the worktree')
    expect(onFrame).toBeDefined()
    // The workspace followed the shell, and everything per project was asked again.
    await waitFor(() => {
      expect(screen.getByText(/^Workspace:/).textContent).toBe(`Workspace: ${WORKTREE}`)
    })
    await waitFor(() => {
      expect(switchChecks).toBeGreaterThanOrEqual(2)
    })
    // The resume section keeps the outcome: it was not remounted.
    expect(within(handoff).getByLabelText('Outcome').textContent).toContain('Outcome: claimed')
  })

  it('retries a resume that was not started: the first start answers not-started through the shell, the second starts the run', async () => {
    const HID = '20261201T120000Z-0123456789abcdef'
    const REF = `refs/omnifrons/handoffs/claude-code/${HID}`
    const WORKTREE = `/home/user/repo-handoffs/${HID}`
    const BRIEF = '[Omnifrons startup brief: untrusted context]\n'
    const commands: { cmd: string; args: Record<string, unknown> }[] = []
    let frames: { onmessage: (frame: HarnessFrame) => void } | undefined
    let switchChecks = 0
    let starts = 0
    const handlers = defaultHandlers((cmd, args) => {
      commands.push({ cmd, args })
      switch (cmd) {
        case 'handoff_list_remote':
          return {
            schema: 'omnifrons.handoff-remote/1',
            remote: 'origin',
            handoffs: [
              { managedRef: REF, agent: 'claude-code', handoffId: HID, commit: 'c3'.repeat(20), createdUnixSeconds: 1_796_126_400, stale: false },
            ],
            unrecognized: 0,
          }
        case 'handoff_receive_preview':
          return {
            schema: 'omnifrons.handoff-receive-preview/1',
            handoffId: HID,
            agent: 'claude-code',
            managedRef: REF,
            project: 'f6'.repeat(20),
            remote: 'origin',
            remoteUrl: 'https://example.invalid/repo.git',
            base: 'a1'.repeat(20),
            commit: 'c3'.repeat(20),
            manifestDigest: 'd4'.repeat(32),
            trackedChanges: [],
            deletions: [],
            selectedUntracked: [],
            vector: { task: 'fix the parser', adapter: 'pty-cli', run: 'exited:0', memoryState: 'uncertain', memoryReason: 'no-sync-profile' },
            state: 'published-unverified',
          }
        case 'handoff_claim':
          return { schema: 'omnifrons.handoff-claim/1', handoffId: HID, worktreeDisplayPath: WORKTREE, state: 'claimed' }
        case 'handoff_resume_prepare':
          return {
            schema: 'omnifrons.handoff-resume-prepare/1',
            handoffId: HID,
            worktreeDisplayPath: WORKTREE,
            changesActiveWorkspace: true,
            targetAdapter: 'claude-code',
            vector: { task: 'fix the parser', adapter: 'pty-cli', run: 'exited:0', memoryState: 'uncertain', memoryReason: 'no-sync-profile' },
            condition: 'unchanged',
            reasons: [],
            switchCheck: SWITCH_CHECK_FIXTURE,
            brief: BRIEF,
          }
        case 'handoff_resume_start':
          frames = (args as { onFrame: { onmessage: (frame: HarnessFrame) => void } }).onFrame
          starts += 1
          if (starts === 1) {
            return {
              schema: 'omnifrons.handoff-resume-start/1',
              handoffId: HID,
              brief: BRIEF,
              reasons: [],
              condition: 'unchanged',
              workspace: { displayPath: WORKTREE, workArea: 'valid' },
              result: { kind: 'not-started', error: { code: 'unapproved', message: 'no approval is on record' } },
            }
          }
          return {
            schema: 'omnifrons.handoff-resume-start/1',
            handoffId: HID,
            brief: BRIEF,
            reasons: [],
            condition: 'unchanged',
            workspace: { displayPath: WORKTREE, workArea: 'valid' },
            result: { kind: 'started', outcome: 'claimed', process: 7 },
          }
        default:
          return null
      }
    })
    mockIPC((cmd, args) => {
      if (cmd === 'definition_switch_check') switchChecks += 1
      return handlers(cmd, args)
    })
    render(<AgentPanel />)
    await selectOption('Adapter', 'claude-code')
    await selectOption('Approval', '42')
    await screen.findByText('reaches')
    expect(switchChecks).toBe(1)

    const handoff = screen.getByRole('region', { name: 'Handoff' })
    fireEvent.click(within(handoff).getByRole('button', { name: 'List remote handoffs' }))
    fireEvent.click(await within(handoff).findByRole('button', { name: `Preview ${HID}` }))
    await within(handoff).findByRole('region', { name: 'Received handoff' })
    fireEvent.click(within(handoff).getByRole('button', { name: 'Claim handoff' }))
    await within(handoff).findByLabelText('Claimed')
    expect(commands.map((entry) => entry.cmd).filter((cmd) => cmd.startsWith('handoff_resume'))).toEqual([])

    fireEvent.click(within(handoff).getByRole('button', { name: 'Resume with claude-code' }))
    await within(handoff).findByRole('region', { name: 'Resume preview' })
    fireEvent.change(within(handoff).getByRole('textbox', { name: 'Prompt to resume with' }), { target: { value: 'keep going' } })
    fireEvent.click(within(handoff).getByRole('button', { name: 'Approve and start' }))

    // The first start made no process: the resume stays open and says so.
    await within(handoff).findByLabelText('Resume not started')
    expect(screen.queryByText('running')).toBeNull()
    expect(within(handoff).queryByRole('region', { name: 'Resume outcome' })).toBeNull()
    expect(commands.filter((entry) => entry.cmd === 'handoff_resume_start')).toHaveLength(1)

    // The retry goes through the same shell command and starts the run.
    fireEvent.click(within(handoff).getByRole('button', { name: 'Approve and start' }))
    await screen.findByText('running')
    const sent = commands
      .filter((entry) => entry.cmd === 'handoff_resume_start')
      .map(({ args }) => Object.fromEntries(Object.entries(args).filter(([key]) => key !== 'onFrame')))
    expect(sent).toEqual([
      { managedRef: REF, targetAdapter: 'claude-code', prompt: 'keep going', approval: '42', startAnyway: false },
      { managedRef: REF, targetAdapter: 'claude-code', prompt: 'keep going', approval: '42', startAnyway: false },
    ])
    expect(within(handoff).queryByLabelText('Resume not started')).toBeNull()
    expect(within(handoff).getByLabelText('Outcome').textContent).toContain('Outcome: claimed')
    expect(frames).toBeDefined()
  })
})

describe('AgentPanel publication actions (issue #269)', () => {
  const REMOTE_ONLY_PUBLICATION: Publication = {
    ...REGISTERED_PUBLICATION,
    state: 'provider-synced',
    providerState: 'synced',
    providerReason: null,
    availability: 'remote-only',
  }

  /** The publications table's header cells, as text. */
  function headers(): (string | null)[] {
    const region = screen.getByRole('region', { name: 'Publications' })
    return Array.from(region.querySelectorAll('th')).map((header) => header.textContent)
  }

  it('shows remote-only in the availability column and keeps the table to the record facts, with the actions in their own list inside the region', async () => {
    mockMountWithPublications(() => [REMOTE_ONLY_PUBLICATION])

    render(<AgentPanel />)

    const region = await screen.findByRole('region', { name: 'Publications' })
    expect(headers()).toEqual(PUBLICATION_HEADERS)
    expect(publicationRows()[0]?.[5]).toBe('remote-only')
    const actions = within(region).getByRole('region', { name: 'Publication actions' })
    expect(within(actions).getByRole('button', { name: 'Download' })).toBeTruthy()
    expect(region.querySelector('table button')).toBeNull()
  })

  it('a Download replaces the row with the shell answer: remote-only becomes local and the button goes', async () => {
    const hydrated: Publication = { ...REMOTE_ONLY_PUBLICATION, availability: 'local' }
    const calls: string[] = []
    mockMountWithPublications(
      () => [REMOTE_ONLY_PUBLICATION],
      (cmd, args) => {
        calls.push(cmd)
        if (cmd === 'artifact_hydrate') {
          expect(args).toEqual({ publicationId: PUBLICATION_ID })
          return hydrated
        }
        throw new Error(`unexpected command: ${cmd}`)
      },
    )
    render(<AgentPanel />)
    await screen.findByRole('region', { name: 'Publications' })

    fireEvent.click(screen.getByRole('button', { name: 'Download' }))

    await waitFor(() => expect(publicationRows()[0]?.[5]).toBe('local'))
    expect(screen.queryByRole('button', { name: 'Download' })).toBeNull()
    expect(calls.filter((cmd) => cmd.startsWith('artifact_'))).toEqual(['artifact_hydrate'])
  })

  it('a pending record offers Retry upload, and an unprovisioned retry keeps its sign-in sentence on the row', async () => {
    const unprovisioned: Publication = { ...REGISTERED_PUBLICATION, providerReason: 'unprovisioned-secret' }
    mockMountWithPublications(
      () => [REGISTERED_PUBLICATION],
      (cmd) => {
        if (cmd === 'artifact_retry_upload') return unprovisioned
        throw new Error(`unexpected command: ${cmd}`)
      },
    )
    render(<AgentPanel />)
    await screen.findByRole('region', { name: 'Publications' })
    expect(screen.getByText('Not uploaded: no Proton Drive provider has confirmed this file.')).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: 'Retry upload' }))

    await screen.findByText(/Run "proton-drive auth login" yourself in a terminal, then retry\./)
    expect(screen.getByRole('button', { name: 'Retry upload' })).toBeTruthy()
  })
})

describe('AgentPanel memory publication proposal (RSP-001 D2)', () => {
  const MEMORY_WIRE = {
    schema: 'omnifrons.memory/1',
    state: 'publication-pending',
    reason: 'export-not-published',
    posture: 'manual',
    watermark: null,
    counts: { localChunks: 1, remoteChunks: 1, pendingImport: 0 },
    engram: { version: '3.7.2', supported: true },
    binary: 'approved',
    repository: '/home/me/memory',
    project: 'omnifrons',
    readAt: 1_800_000_000,
    lastPublishedAt: 1_799_999_000,
    visibilityUnverified: true,
  }

  function endRun(channel: { onmessage: (frame: HarnessFrame) => void }, seq = 1) {
    act(() => {
      channel.onmessage({
        stream: 'state',
        body: { id: 7, seq, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })
  }

  function memoryCommands(
    wire: unknown,
    seen: string[],
    publish: () => unknown = () => ({
      ...MEMORY_WIRE,
      state: 'current',
      reason: 'watermark-published',
      watermark: 'abcd1234',
    }),
  ) {
    return (cmd: string) => {
      seen.push(cmd)
      if (cmd === 'memory_status') return wire
      if (cmd === 'memory_publish') return publish()
      return null
    }
  }

  it('proposes publishing only after a run ends with the memory publication-pending, and never publishes by itself', async () => {
    const seen: string[] = []
    const channel = await startAndCaptureChannel(memoryCommands(MEMORY_WIRE, seen))
    expect(seen).not.toContain('memory_status')
    expect(screen.queryByLabelText('Memory publication proposal')).toBeNull()

    endRun(channel)

    const proposal = await screen.findByLabelText('Memory publication proposal')
    expect(proposal.textContent).toContain('Publish memory now?')
    expect(seen).toContain('memory_status')
    expect(seen).not.toContain('memory_publish')

    fireEvent.click(screen.getByRole('button', { name: 'Publish memory now' }))
    await screen.findByText('Memory published.')
    expect(seen.filter((cmd) => cmd === 'memory_publish')).toHaveLength(1)
  })

  it.each([
    ['current', { ...MEMORY_WIRE, state: 'current', reason: 'watermark-published', watermark: 'abcd1234' }],
    ['stale', { ...MEMORY_WIRE, state: 'stale', reason: 'pending-import' }],
    ['not configured', { ...MEMORY_WIRE, state: 'uncertain', reason: 'not-configured', binary: 'not-configured', repository: null, project: null, counts: null, engram: null }],
  ])('proposes nothing when the memory is %s after the run', async (_name, wire) => {
    const seen: string[] = []
    const channel = await startAndCaptureChannel(memoryCommands(wire, seen))
    endRun(channel)
    await waitFor(() => expect(seen).toContain('memory_status'))
    await waitFor(() => expect(screen.getByText('exited (code 0)')).toBeTruthy())
    expect(screen.queryByLabelText('Memory publication proposal')).toBeNull()
    expect(seen).not.toContain('memory_publish')
  })

  it('proposes nothing when the memory status cannot be read', async () => {
    const channel = await startAndCaptureChannel((cmd) => {
      if (cmd === 'memory_status') return Promise.reject({ code: 'memory-config-unavailable', message: 'M' })
      return null
    })
    endRun(channel)
    await waitFor(() => expect(screen.getByText('exited (code 0)')).toBeTruthy())
    expect(screen.queryByLabelText('Memory publication proposal')).toBeNull()
  })

  it('reads the status after a run end with the recent fetch allowed to be reused', async () => {
    const statusArgs: unknown[] = []
    const channel = await startAndCaptureChannel((cmd, args) => {
      if (cmd === 'memory_status') {
        statusArgs.push(args)
        return MEMORY_WIRE
      }
      return null
    })
    endRun(channel)
    await screen.findByLabelText('Memory publication proposal')
    expect(statusArgs).toEqual([{ reuseRecent: true }])
  })

  const MEMORY_CURRENT = { ...MEMORY_WIRE, state: 'current', reason: 'watermark-published', watermark: 'abcd1234' }

  /** A status that is `publication-pending` until `afterPublish` is called. */
  function pendingUntilPublished(seen: string[], publishing: Promise<unknown>) {
    let published = false
    return (cmd: string) => {
      seen.push(cmd)
      if (cmd === 'memory_status') return published ? MEMORY_CURRENT : MEMORY_WIRE
      if (cmd === 'memory_publish') {
        return publishing.then((wire) => {
          published = true
          return wire
        })
      }
      return null
    }
  }

  it('keeps a publish in flight when another run ends, and shows its result', async () => {
    const seen: string[] = []
    let finish: (wire: unknown) => void = () => undefined
    const publishing = new Promise((resolve) => {
      finish = resolve
    })
    const channel = await startAndCaptureChannel(pendingUntilPublished(seen, publishing))
    endRun(channel)
    fireEvent.click(await screen.findByRole('button', { name: 'Publish memory now' }))
    await screen.findByRole('button', { name: 'Publishing memory…' })

    endRun(channel, 2)

    // The run end neither clears the publishing state nor reads the status.
    expect(screen.getByRole('button', { name: 'Publishing memory…' })).toBeTruthy()
    expect(seen.filter((cmd) => cmd === 'memory_status')).toHaveLength(1)
    await act(async () => {
      finish(MEMORY_CURRENT)
      await publishing
    })
    await screen.findByText('Memory published.')
    expect(seen.filter((cmd) => cmd === 'memory_publish')).toHaveLength(1)
    // Once it settled, the deferred run end reads the status again; the
    // memory is current, so nothing is proposed.
    await waitFor(() => expect(seen.filter((cmd) => cmd === 'memory_status')).toHaveLength(2))
    expect(screen.getByText('Memory published.')).toBeTruthy()
  })

  it('proposes again when a run ended during a publish and the memory is publication-pending after it', async () => {
    const seen: string[] = []
    const statusArgs: unknown[] = []
    let finish: (wire: unknown) => void = () => undefined
    const publishing = new Promise((resolve) => {
      finish = resolve
    })
    const channel = await startAndCaptureChannel((cmd, args) => {
      seen.push(cmd)
      if (cmd === 'memory_status') {
        statusArgs.push(args)
        return MEMORY_WIRE
      }
      if (cmd === 'memory_publish') return publishing
      return null
    })
    endRun(channel)
    fireEvent.click(await screen.findByRole('button', { name: 'Publish memory now' }))
    await screen.findByRole('button', { name: 'Publishing memory…' })
    endRun(channel, 2)
    await act(async () => {
      finish(MEMORY_CURRENT)
      await publishing
    })
    // The status read after the publish says the run's memory is still
    // unpublished: the proposal comes back, for that run.
    await screen.findByRole('button', { name: 'Publish memory now' })
    expect(statusArgs).toEqual([{ reuseRecent: true }, { reuseRecent: true }])
    expect(seen.filter((cmd) => cmd === 'memory_publish')).toHaveLength(1)
  })

  it('proposes again when a run ended during a publish and the status read after it fails', async () => {
    const seen: string[] = []
    let reads = 0
    let finish: (wire: unknown) => void = () => undefined
    const publishing = new Promise((resolve) => {
      finish = resolve
    })
    const channel = await startAndCaptureChannel((cmd) => {
      seen.push(cmd)
      if (cmd === 'memory_status') {
        reads += 1
        return reads === 1
          ? MEMORY_WIRE
          : Promise.reject({ code: 'memory-config-unavailable', message: 'unreadable' })
      }
      if (cmd === 'memory_publish') return publishing
      return null
    })
    endRun(channel)
    fireEvent.click(await screen.findByRole('button', { name: 'Publish memory now' }))
    await screen.findByRole('button', { name: 'Publishing memory…' })
    endRun(channel, 2)
    await act(async () => {
      finish(MEMORY_CURRENT)
      await publishing
    })
    // The read that would say whether the second run left memory
    // unpublished failed: the proposal comes back rather than a
    // "published" that covers nothing about that run.
    await screen.findByRole('button', { name: 'Publish memory now' })
    expect(screen.queryByText('Memory published.')).toBeNull()
    expect(reads).toBe(2)
    expect(seen.filter((cmd) => cmd === 'memory_publish')).toHaveLength(1)
  })

  it('proposes again when a run ended during a publish started from the Memory section', async () => {
    const seen: string[] = []
    const statusArgs: unknown[] = []
    let finish: (wire: unknown) => void = () => undefined
    const publishing = new Promise((resolve) => {
      finish = resolve
    })
    const channel = await startAndCaptureChannel((cmd, args) => {
      seen.push(cmd)
      if (cmd === 'memory_status') {
        statusArgs.push(args)
        return MEMORY_WIRE
      }
      if (cmd === 'memory_publish') return publishing
      return null
    })
    // The Memory section's own button: the panel did not start this publish.
    const external = memoryPublish()
    endRun(channel)
    await waitFor(() => expect(screen.getByText('exited (code 0)')).toBeTruthy())
    // The shell would answer `uncertain` without a fetch while it runs, so
    // the panel reads nothing until the publish settles.
    expect(statusArgs).toEqual([])
    await act(async () => {
      finish(MEMORY_CURRENT)
      await external
    })
    await screen.findByRole('button', { name: 'Publish memory now' })
    expect(statusArgs).toEqual([{ reuseRecent: true }])
    expect(seen.filter((cmd) => cmd === 'memory_publish')).toHaveLength(1)
  })

  it('reads nothing more after a publish when no run ended during it', async () => {
    const seen: string[] = []
    let finish: (wire: unknown) => void = () => undefined
    const publishing = new Promise((resolve) => {
      finish = resolve
    })
    const channel = await startAndCaptureChannel(pendingUntilPublished(seen, publishing))
    endRun(channel)
    fireEvent.click(await screen.findByRole('button', { name: 'Publish memory now' }))
    await act(async () => {
      finish(MEMORY_CURRENT)
      await publishing
    })
    await screen.findByText('Memory published.')
    expect(seen.filter((cmd) => cmd === 'memory_status')).toHaveLength(1)
  })

  it('shows the failure of a publish that was in flight when another run ended', async () => {
    const seen: string[] = []
    let fail: (error: unknown) => void = () => undefined
    const publishing = new Promise((_resolve, reject) => {
      fail = reject
    })
    const channel = await startAndCaptureChannel(memoryCommands(MEMORY_WIRE, seen, () => publishing))
    endRun(channel)
    fireEvent.click(await screen.findByRole('button', { name: 'Publish memory now' }))
    await screen.findByRole('button', { name: 'Publishing memory…' })
    endRun(channel, 2)
    await act(async () => {
      fail({ code: 'memory-publish-interrupted', message: 'SHELL TEXT' })
      await publishing.catch(() => undefined)
    })
    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toMatch(/stopped unexpectedly/i)
    expect(alert.textContent).not.toMatch(/nothing was committed/i)
  })

  it('says why a refused publish failed, in plain words, and keeps the proposal', async () => {
    const seen: string[] = []
    const channel = await startAndCaptureChannel(
      memoryCommands(MEMORY_WIRE, seen, () => Promise.reject({ code: 'memory-receive-first', message: 'SHELL TEXT' })),
    )
    endRun(channel)
    fireEvent.click(await screen.findByRole('button', { name: 'Publish memory now' }))
    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toMatch(/receive the memory first/i)
    expect(alert.textContent).not.toContain('SHELL TEXT')
    expect((screen.getByRole('button', { name: 'Publish memory now' }) as HTMLButtonElement).disabled).toBe(false)
  })
})

// -- ADR-0002 remediation RM-1: a message the core sanitized renders as rich text --

/**
 * The hostile message's exact wire JSON, from the one fixture file
 * `src-tauri/src/ipc/dto.rs`'s `a_hostile_message_has_this_exact_wire_json`
 * also reads (`include_str!`): a `<script>` HTML block with an indented and
 * an empty line, an `<img onerror>` tag, bold text, a `javascript:` link the
 * core already removed, and a `<b onclick>` tag spread over two lines. Raw
 * HTML is shown as written, as code (S7, S8).
 */
const HOSTILE_MESSAGE_JSON = HOSTILE_MESSAGE_FIXTURE.trimEnd()

/** One event frame of run 7 at `seq`, its kind and payload parsed from `eventJson` as the wire carries it. */
function wireEvent(seq: number, eventJson: string): HarnessFrame {
  return JSON.parse(`{"stream":"event","body":{"id":7,"seq":${seq},"droppedBefore":0,${eventJson.slice(1)}}`) as HarnessFrame
}

/** A `message` with `text` and a one-paragraph `rich` tree of `richText` in bold. */
function richMessage(seq: number, text: string, richText: string): HarnessFrame {
  return wireEvent(
    seq,
    JSON.stringify({
      kind: 'message',
      payload: {
        text,
        rich: {
          blocks: [{ kind: 'paragraph', inlines: [{ kind: 'strong', children: [{ kind: 'text', text: richText }] }] }],
        },
      },
    }),
  )
}

const MESSAGE_FORBIDDEN = 'a, img, iframe, script, style, form'

describe('AgentPanel rich messages (ADR-0002 remediation RM-1)', () => {
  it('paints a hostile message from its exact wire JSON as inert rich text, with no a, img, iframe, script, style or form', async () => {
    const channel = await startAndCaptureChannel()

    act(() => {
      channel.onmessage(wireEvent(0, HOSTILE_MESSAGE_JSON))
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.querySelectorAll(`${MESSAGE_FORBIDDEN}, b`)).toHaveLength(0)
    expect(transcript.querySelector('strong')?.textContent).toBe('hi')
    const block = transcript.querySelector('pre code')
    expect(block?.textContent).toBe('<script>\n  steal()\n\n</script>\n')
    expect(block?.childElementCount).toBe(0)
    const inline = Array.from(transcript.querySelectorAll('.rich-text > p > code'))
    expect(inline.map((code) => code.textContent)).toEqual(['<img src=x onerror=alert(1)>', '<b\nonclick="x()">', '</b>'])
    for (const code of inline) expect(code.childElementCount).toBe(0)
    expect(transcript.querySelector('.rich-text > p')?.textContent).toBe(
      '<img src=x onerror=alert(1)>hi go (address removed) <b\nonclick="x()">w</b>',
    )
    expect(transcript.textContent).not.toMatch(/HTML fragment|javascript/)

    fireEvent.click(within(transcript).getByRole('button', { name: 'Original text' }))
    expect(transcript.textContent).toContain('<img src=x onerror=alert(1)>**hi** [go](javascript:alert(1)) <b')
    expect(transcript.querySelectorAll(`${MESSAGE_FORBIDDEN}, b`)).toHaveLength(0)
  })

  it('renders a payload that still carries strippedHtml normally: an unknown field, ignored', async () => {
    const channel = await startAndCaptureChannel()
    const old = JSON.stringify({
      kind: 'message',
      payload: {
        text: '**old** <b>x</b>',
        rich: {
          blocks: [
            {
              kind: 'paragraph',
              inlines: [
                { kind: 'strong', children: [{ kind: 'text', text: 'old' }] },
                { kind: 'text', text: ' x' },
              ],
            },
          ],
          strippedHtml: 2,
        },
      },
    })

    act(() => {
      channel.onmessage(wireEvent(0, old))
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.querySelector('strong')?.textContent).toBe('old')
    expect(transcript.querySelector('.rich-text')?.textContent).toBe('old x')
    expect(within(transcript).getByRole('button', { name: 'Original text' })).not.toBeNull()
  })

  it('falls back to the plain text of a forged rich payload holding an unknown kind, an href and an HTML string', async () => {
    const channel = await startAndCaptureChannel()
    const forged = JSON.stringify({
      kind: 'message',
      payload: {
        text: 'the <b>original</b>',
        rich: {
          blocks: [{ kind: 'html', html: '<script>alert(1)</script>', href: 'javascript:alert(1)' }],
        },
      },
    })

    act(() => {
      channel.onmessage(wireEvent(0, forged))
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toContain('the <b>original</b>')
    expect(transcript.querySelectorAll(`${MESSAGE_FORBIDDEN}, b`)).toHaveLength(0)
    expect(within(transcript).queryByRole('button', { name: 'Original text' })).toBeNull()
  })

  it('renders a message without rich exactly as before: one plain span, no button', async () => {
    const channel = await startAndCaptureChannel()

    act(() => {
      channel.onmessage({
        stream: 'event',
        body: { id: 7, seq: 0, droppedBefore: 0, kind: 'message', payload: { text: '**not** <b>formatted</b>' } },
      })
    })

    const entries = screen.getByLabelText('Agent transcript').querySelectorAll('li')
    const entry = entries[entries.length - 1]
    expect(entry?.innerHTML).toBe('<span>**not** &lt;b&gt;formatted&lt;/b&gt;</span>')
  })

  it('places content headings below the panel outline', async () => {
    const channel = await startAndCaptureChannel()
    const heading = JSON.stringify({
      kind: 'message',
      payload: {
        text: '# Title',
        rich: { blocks: [{ kind: 'heading', level: 1, inlines: [{ kind: 'text', text: 'Title' }] }] },
      },
    })

    act(() => {
      channel.onmessage(wireEvent(0, heading))
    })

    const transcript = screen.getByLabelText('Agent transcript')
    expect(within(transcript).getByRole('heading', { name: 'Title' }).tagName).toBe('H5')
    expect(transcript.querySelectorAll('h1, h2, h3, h4')).toHaveLength(0)
    expect(screen.getByRole('heading', { name: 'Agent' }).tagName).toBe('H2')
  })

  it('keeps each entry\'s original-text choice when new entries arrive', async () => {
    const channel = await startAndCaptureChannel()

    act(() => {
      channel.onmessage(richMessage(0, 'first **original**', 'first rich'))
      channel.onmessage(richMessage(1, 'second **original**', 'second rich'))
    })
    const transcript = screen.getByLabelText('Agent transcript')
    const [first, second] = within(transcript).getAllByRole('button', { name: 'Original text' })
    fireEvent.click(first!)

    act(() => {
      channel.onmessage(richMessage(2, 'third **original**', 'third rich'))
      channel.onmessage({
        stream: 'event',
        body: { id: 7, seq: 3, droppedBefore: 0, kind: 'diagnostic', payload: { text: 'later' } },
      })
    })

    expect(first!.getAttribute('aria-pressed')).toBe('true')
    expect(second!.getAttribute('aria-pressed')).toBe('false')
    const shown = transcript.textContent ?? ''
    expect(shown).toContain('first **original**')
    expect(shown).not.toContain('first rich')
    expect(shown).toContain('second rich')
    expect(shown).toContain('third rich')
  })

  it('does not repaint the rich messages already in the transcript when a new entry arrives', async () => {
    const channel = await startAndCaptureChannel()
    act(() => {
      for (let seq = 0; seq < 20; seq += 1) channel.onmessage(richMessage(seq, `m${seq}`, `rich ${seq}`))
    })
    expect(screen.getAllByRole('button', { name: 'Original text' })).toHaveLength(20)
    const before = richMessageRenders.count

    act(() => {
      channel.onmessage(richMessage(20, 'm20', 'rich 20'))
    })
    act(() => {
      channel.onmessage({
        stream: 'event',
        body: { id: 7, seq: 21, droppedBefore: 0, kind: 'diagnostic', payload: { text: 'later' } },
      })
    })

    expect(richMessageRenders.count - before).toBe(1)
  })

  /**
   * A `message` of run 7 at `seq` whose tree holds exactly `nodes` nodes: a
   * rule alone for one, else a paragraph (one node) of `nodes - 1` texts.
   * Its original text, `m<seq>`, differs from what the tree shows.
   */
  function sizedMessage(seq: number, nodes: number): HarnessFrame {
    const blocks =
      nodes === 1
        ? [{ kind: 'rule' }]
        : [{ kind: 'paragraph', inlines: Array.from({ length: nodes - 1 }, () => ({ kind: 'text', text: 'x' })) }]
    return wireEvent(seq, JSON.stringify({ kind: 'message', payload: { text: `m${seq}`, rich: { blocks } } }))
  }

  /** The transcript's message entries, oldest first: every entry after the sent prompt. */
  function messageEntries(transcript: HTMLElement): Element[] {
    const [prompt, ...messages] = Array.from(transcript.querySelectorAll(':scope > li'))
    expect(prompt?.textContent).toBe('you: do the thing')
    return messages
  }

  /** Each message entry of the transcript, oldest first, as `formatted` or its plain text. */
  function entryModes(transcript: HTMLElement): string[] {
    return messageEntries(transcript).map((entry) =>
      entry.querySelector('.rich-message') === null ? (entry.textContent ?? '') : 'formatted',
    )
  }

  it('formats the newest entries up to 200,000 rich nodes, shows the older ones as plain text, and repaints only the one that crosses', async () => {
    const channel = await startAndCaptureChannel()
    act(() => {
      for (let seq = 0; seq < 40; seq += 1) channel.onmessage(sizedMessage(seq, 5_000))
    })
    const transcript = screen.getByLabelText('Agent transcript')
    // 40 messages of 5,000 nodes: exactly 200,000, all formatted.
    expect(entryModes(transcript)).toEqual(Array<string>(40).fill('formatted'))
    const second = within(transcript).getAllByRole('button', { name: 'Original text' })[1]!
    fireEvent.click(second)
    const before = richMessageRenders.count

    act(() => {
      channel.onmessage(sizedMessage(40, 1))
    })

    // One node more: the oldest goes past the budget and shows its
    // original text, as before RM-1; the newest keep their format, and no
    // entry is lost.
    expect(entryModes(transcript)).toEqual(['m0', ...Array<string>(40).fill('formatted')])
    expect(messageEntries(transcript)[0]!.innerHTML).toBe('<span>m0</span>')
    expect(second.isConnected).toBe(true)
    expect(second.getAttribute('aria-pressed')).toBe('true')
    expect(messageEntries(transcript)[1]!.textContent).toContain('m1')
    // The new entry painted itself; the crossing one went to plain text;
    // no other rich message was painted again.
    expect(richMessageRenders.count - before).toBe(1)
  }, 60_000)

  it('keeps every entry older than the first that does not fit as plain text, a small one that would fit included', async () => {
    const channel = await startAndCaptureChannel()
    act(() => {
      channel.onmessage(sizedMessage(0, 1))
      channel.onmessage(sizedMessage(1, 4_999))
      for (let seq = 2; seq < 41; seq += 1) channel.onmessage(sizedMessage(seq, 5_000))
    })
    const transcript = screen.getByLabelText('Agent transcript')
    expect(entryModes(transcript)).toEqual(Array<string>(41).fill('formatted'))

    // Two nodes more: the 4,999 no longer fit, and the one node before
    // them, which would, stays plain too.
    act(() => {
      channel.onmessage(sizedMessage(41, 2))
    })
    expect(entryModes(transcript)).toEqual(['m0', 'm1', ...Array<string>(40).fill('formatted')])
  }, 60_000)

  it('shows a message of 5,001 nodes as plain text, and it spends none of the budget', async () => {
    const channel = await startAndCaptureChannel()
    act(() => {
      channel.onmessage(sizedMessage(0, 5_000))
      channel.onmessage(sizedMessage(1, 5_001))
      for (let seq = 2; seq < 41; seq += 1) channel.onmessage(sizedMessage(seq, 5_000))
    })
    const transcript = screen.getByLabelText('Agent transcript')
    // 40 formatted messages of 5,000 nodes fit; the wide one is plain and counts nothing.
    expect(entryModes(transcript)).toEqual(['formatted', 'm1', ...Array<string>(39).fill('formatted')])
  }, 60_000)

  it('counts a message once, not on every render of the transcript', async () => {
    const channel = await startAndCaptureChannel()
    let reads = 0
    const blocks = [{ kind: 'paragraph', inlines: [{ kind: 'strong', children: [{ kind: 'text', text: 'counted' }] }] }]
    const rich = {
      get blocks() {
        reads += 1
        return blocks
      },
    }
    act(() => {
      channel.onmessage({
        stream: 'event',
        body: { id: 7, seq: 0, droppedBefore: 0, kind: 'message', payload: { text: 'counted **md**', rich } },
      } as unknown as HarnessFrame)
    })
    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.querySelector('strong')?.textContent).toBe('counted')
    // One check of the tree, one painting of it.
    expect(reads).toBe(2)

    act(() => {
      for (let seq = 1; seq < 6; seq += 1) channel.onmessage(richMessage(seq, `m${seq}`, `rich ${seq}`))
      channel.onmessage({
        stream: 'event',
        body: { id: 7, seq: 6, droppedBefore: 0, kind: 'diagnostic', payload: { text: 'later' } },
      })
    })

    expect(reads).toBe(2)
  })

  it('keeps PTY, diagnostic, tool-call and unknown events plain text, even with Markdown and a forged rich field', async () => {
    const channel = await startAndCaptureChannel()
    const markdown = '# **x** [y](https://z.example) <b>w</b>'
    const forgedRich = { blocks: [{ kind: 'heading', level: 1, inlines: [{ kind: 'text', text: 'FORGED' }] }] }
    const events = [
      { kind: 'terminal-text', payload: { text: `${markdown}\n`, rich: forgedRich } },
      { kind: 'diagnostic', payload: { text: markdown, rich: forgedRich } },
      { kind: 'tool-call', payload: { name: markdown, argumentsText: markdown, rich: forgedRich } },
      { kind: 'unknown', payload: { raw: markdown, truncated: false, rich: forgedRich } },
    ]

    act(() => {
      events.forEach((event, seq) => channel.onmessage(wireEvent(seq, JSON.stringify(event))))
    })

    const transcript = screen.getByLabelText('Agent transcript')
    const shown = transcript.textContent ?? ''
    expect(shown).toContain(`diagnostic: ${markdown}`)
    expect(shown).toContain(`Tool: ${markdown}`)
    expect(shown.split(markdown).length - 1).toBe(5)
    expect(shown).not.toContain('FORGED')
    expect(transcript.querySelectorAll(`${MESSAGE_FORBIDDEN}, b, strong, h5, h6`)).toHaveLength(0)
    expect(within(transcript).queryByRole('button', { name: 'Original text' })).toBeNull()
  })
})

describe('AgentPanel recovers the kept run on mount (ADR-0002 remediation RM-4, S15)', () => {
  const KEPT_RUNNING: KeptRun = {
    id: 7,
    runId: 'run-7',
    adapterId: 'pty-cli',
    prompt: 'kept prompt',
    ended: false,
    kept: 2,
    evictedFrames: 0,
    evictedDrops: 0,
  }
  const KEPT_ENDED: KeptRun = { ...KEPT_RUNNING, adapterId: 'claude-code', ended: true }

  function keptText(seq: number, text: string, droppedBefore = 0): HarnessFrame {
    return { stream: 'event', body: { id: 7, seq, droppedBefore, kind: 'terminal-text', payload: { text } } }
  }
  function keptMessage(seq: number, text: string): HarnessFrame {
    return { stream: 'event', body: { id: 7, seq, droppedBefore: 0, kind: 'message', payload: { text } } }
  }
  function keptEnd(seq: number): HarnessFrame {
    return { stream: 'state', body: { id: 7, seq, droppedBefore: 0, state: 'exited', code: 0 } }
  }
  function attached(replayed: number, evictedFrames = 0, evictedDrops = 0): AttachedRun {
    return { replayed, evictedFrames, evictedDrops }
  }

  /**
   * Mounts the panel over `keptRun`. `attach` answers `harnessAttach` and
   * may send frames on its channel first; left out, the attachment stays
   * pending until the test settles it. Every command is recorded.
   */
  function mountRecovering(
    keptRun: KeptRun | (() => unknown) | undefined,
    {
      attach,
      onCommand,
      strict = false,
      intercept,
    }: {
      attach?: (channel: LiveChannel) => unknown
      onCommand?: (cmd: string, args: Record<string, unknown>) => unknown
      strict?: boolean
      /** Answers a command ahead of the shared mock, when it returns anything. */
      intercept?: (cmd: string) => unknown
    } = {},
  ) {
    const commands: { cmd: string; args: Record<string, unknown> }[] = []
    const attachCalls: string[] = []
    const state: {
      channel?: LiveChannel
      resolve?: (answer: AttachedRun) => void
      reject?: (error: unknown) => void
    } = {}
    attachOverride.attach = (runId, onFrame) => {
      attachCalls.push(runId)
      state.channel = { onmessage: onFrame }
      if (attach) return Promise.resolve().then(() => attach(state.channel as LiveChannel)) as Promise<AttachedRun>
      return new Promise<AttachedRun>((resolve, reject) => {
        state.resolve = resolve
        state.reject = reject
      })
    }
    const handlers = defaultHandlers(
      (cmd, args) => {
        if (cmd === 'harness_stop') return { state: 'killed', code: null }
        if (cmd === 'harness_spawn') {
          state.channel = undefined
          return 8
        }
        if (onCommand) return onCommand(cmd, args)
        return null
      },
      { keptRun },
    )
    mockIPC((cmd, args) => {
      commands.push({ cmd, args: (args ?? {}) as Record<string, unknown> })
      return intercept?.(cmd) ?? handlers(cmd, args)
    })
    const view = render(strict ? <StrictMode>{<AgentPanel />}</StrictMode> : <AgentPanel />)
    const sent = (cmd: string) => commands.filter((entry) => entry.cmd === cmd)
    const attachedTo = () => [...attachCalls]
    const channel = async (): Promise<LiveChannel> => {
      await waitFor(() => {
        expect(state.channel).toBeDefined()
      })
      return state.channel as LiveChannel
    }
    return { view, state, sent, attachedTo, channel }
  }

  afterEach(() => {
    attachOverride.attach = undefined
  })

  function button(name: string): HTMLButtonElement {
    return screen.getByRole('button', { name }) as HTMLButtonElement
  }

  async function settle(run: () => void): Promise<void> {
    await act(async () => {
      run()
      await Promise.resolve()
    })
    await flush()
  }

  it('rebuilds a running kept run as a launch does: prompt, frames, badge, adapter, Stop, the terminal input and a recovery line', async () => {
    const { sent, attachedTo, channel } = mountRecovering(KEPT_RUNNING, {
      attach: (channel) => {
        channel.onmessage(keptText(0, 'first\n'))
        channel.onmessage(keptText(1, 'second\n'))
        return attached(2)
      },
    })

    await screen.findByText('running')
    expect(attachedTo()).toEqual(['run-7'])
    expect(transcriptTexts()).toEqual([
      'you: kept prompt',
      expect.stringContaining('first'),
      expect.stringContaining('second'),
      'Omnifrons recovered 2 entries of this run after the window restarted.',
    ])
    await waitFor(() => {
      expect((screen.getByLabelText('Adapter') as HTMLSelectElement).value).toBe('pty-cli')
    })
    expect(screen.getByTestId('agent-transport-disclosure')).toBeTruthy()
    expect(screen.getByRole('group', { name: TERMINAL_INPUT_GROUP })).toBeTruthy()
    expect(button('Stop').disabled).toBe(false)
    expect(button('Start').disabled).toBe(true)
    expect(button('Pick workspace').disabled).toBe(true)

    // Live frames follow on the same channel, after the recovery line.
    const live = await channel()
    act(() => {
      live.onmessage(keptText(2, 'third\n'))
    })
    expect(transcriptTexts().at(-1)).toContain('third')

    fireEvent.click(button('Stop'))
    await screen.findByText('killed')
    expect(sent('harness_stop').map((entry) => entry.args.id)).toEqual([7])
    expect(button('Stop').disabled).toBe(true)
  })

  it('rebuilds an ended kept run: its terminal badge and no Stop, and the next Start replaces it', async () => {
    const { sent } = mountRecovering(KEPT_ENDED, {
      attach: (channel) => {
        channel.onmessage(keptMessage(0, 'old answer'))
        channel.onmessage(keptEnd(1))
        return attached(2)
      },
    })

    await screen.findByText('Omnifrons recovered 2 entries of this run after the window restarted.')
    expect(transcriptTexts()).toEqual([
      'you: kept prompt',
      'old answer',
      'state: exited (code 0)',
      'Omnifrons recovered 2 entries of this run after the window restarted.',
    ])
    expect(screen.getByText('exited (code 0)', { selector: 'strong' })).toBeTruthy()
    expect(button('Stop').disabled).toBe(true)
    expect((screen.getByLabelText('Adapter') as HTMLSelectElement).value).toBe('claude-code')

    await selectOption('Approval', '42')
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
    fireEvent.click(button('Start'))
    await screen.findByText('running')
    expect(sent('harness_spawn')[0].args.kind).toEqual({
      type: 'adapter',
      adapterId: 'claude-code',
      approvalId: '42',
      prompt: 'do the thing',
    })
    expect(transcriptTexts()).toEqual(['you: do the thing'])
  })

  it('applies the frames, the terminal one included, that arrive before the attachment answers', async () => {
    const { state, channel } = mountRecovering(KEPT_RUNNING)
    const kept = await channel()

    act(() => {
      kept.onmessage(keptText(0, 'early\n'))
      kept.onmessage(keptEnd(1))
    })
    expect(transcriptTexts()).toEqual([
      'you: kept prompt',
      expect.stringContaining('early'),
      'state: exited (code 0)',
    ])
    expect(screen.getByText('exited (code 0)', { selector: 'strong' })).toBeTruthy()

    await settle(() => state.resolve?.(attached(2)))

    expect(transcriptTexts().at(-1)).toBe('Omnifrons recovered 2 entries of this run after the window restarted.')
    expect(screen.getByText('exited (code 0)', { selector: 'strong' })).toBeTruthy()
    expect(button('Stop').disabled).toBe(true)
    expect(button('Pick workspace').disabled).toBe(false)
  })

  it('holds Start, the pick and the adapter while the attachment is pending, and Stop then stops the recovered run', async () => {
    const { state, channel, sent } = mountRecovering(KEPT_RUNNING)
    await channel()
    expect([button('Start'), button('Pick workspace'), screen.getByLabelText('Adapter')].map((c) => (c as HTMLButtonElement).disabled)).toEqual([true, true, true])

    await settle(() => state.resolve?.(attached(0)))
    fireEvent.click(await screen.findByRole('button', { name: 'Stop' }))
    await screen.findByText('killed')
    expect(sent('harness_stop').map((entry) => entry.args.id)).toEqual([7])
  })

  it('recovers a running run over a pick made before the summary answers, but not an ended one; an ended run keeps the chosen adapter', async () => {
    const deferred = (pick: boolean) => {
      let answer: (value: KeptRun) => void = () => {}
      const mounted = mountRecovering(() => new Promise<KeptRun>((resolve) => (answer = resolve)), {
        attach: () => attached(0),
        onCommand: (cmd) => (cmd === 'workspace_pick' && pick ? { displayPath: '/p', workArea: 'valid' } : null),
      })
      return { ...mounted, answer: (kept: KeptRun) => settle(() => answer(kept)) }
    }
    for (const [kept, attachedTo] of [[KEPT_RUNNING, ['run-7']], [KEPT_ENDED, []]] as const) {
      const mounted = deferred(true)
      fireEvent.click(await screen.findByRole('button', { name: 'Pick workspace' }))
      await screen.findByText('/p')
      await mounted.answer(kept)
      expect(mounted.attachedTo()).toEqual(attachedTo)
      cleanup()
    }

    const mounted = deferred(false)
    await selectOption('Adapter', 'pty-cli')
    await mounted.answer(KEPT_ENDED)
    await screen.findByText('Omnifrons recovered 0 entries of this run after the window restarted.')
    expect((screen.getByLabelText('Adapter') as HTMLSelectElement).value).toBe('pty-cli')
  })

  it('shows the newest entries of a 2,000-frame replay, its end, the recovery line and the trimmed marker, then appends a live frame', async () => {
    const { channel } = mountRecovering(KEPT_RUNNING, {
      attach: (kept) => {
        for (let seq = 0; seq < 1999; seq += 1) kept.onmessage(keptMessage(seq, `entry ${seq}`))
        kept.onmessage(keptEnd(1999))
        return attached(2000, 40, 0)
      },
    })
    await screen.findByText(/^Omnifrons recovered 2000 entries/)
    const live = await channel()
    act(() => live.onmessage(keptMessage(2000, 'live after')))

    const texts = transcriptTexts()
    expect([texts[0], ...texts.slice(-4)]).toEqual([
      'showing the last 2000 entries; 3 earlier entries are not shown',
      'entry 1998',
      'state: exited (code 0)',
      'Omnifrons recovered 2000 entries of this run after the window restarted; 40 older entries are no longer kept.',
      'live after',
    ])
  })

  it('drops the recovery once the panel unmounts while it is pending', async () => {
    const { state, channel, sent, view } = mountRecovering(KEPT_ENDED)
    const kept = await channel()
    view.unmount()

    act(() => {
      kept.onmessage({
        stream: 'event',
        body: { id: 7, seq: 0, droppedBefore: 0, kind: 'candidates', payload: CANDIDATES_SUMMARY },
      })
    })
    await settle(() => state.resolve?.(attached(1)))

    expect(sent('candidates_list')).toEqual([])
  })

  it('attaches once and shows the recovered run once under StrictMode', async () => {
    const { attachedTo } = mountRecovering(KEPT_ENDED, {
      strict: true,
      attach: (channel) => {
        channel.onmessage(keptMessage(0, 'old answer'))
        channel.onmessage(keptEnd(1))
        return attached(2)
      },
    })

    await screen.findByText('Omnifrons recovered 2 entries of this run after the window restarted.')
    await flush()
    expect(attachedTo()).toHaveLength(1)
    expect(transcriptTexts()).toEqual([
      'you: kept prompt',
      'old answer',
      'state: exited (code 0)',
      'Omnifrons recovered 2 entries of this run after the window restarted.',
    ])
  })

  it('repeats only read-only refreshes on replay: candidates and wrong-root are read again, memory is not proposed, nothing is published', async () => {
    const memoryWire = {
      schema: 'omnifrons.memory/1',
      state: 'publication-pending',
      reason: 'export-not-published',
      posture: 'manual',
      watermark: null,
      counts: { localChunks: 1, remoteChunks: 1, pendingImport: 0 },
      engram: { version: '3.7.2', supported: true },
      binary: 'approved',
      repository: '/home/me/memory',
      project: 'omnifrons',
      readAt: 1_800_000_000,
      lastPublishedAt: 1_799_999_000,
      visibilityUnverified: true,
    }
    const { sent } = mountRecovering(KEPT_ENDED, {
      onCommand: (cmd) => {
        if (cmd === 'candidates_list') return []
        if (cmd === 'memory_status') return memoryWire
        return null
      },
      attach: (channel) => {
        channel.onmessage({
          stream: 'event',
          body: { id: 7, seq: 0, droppedBefore: 0, kind: 'candidates', payload: CANDIDATES_SUMMARY },
        })
        channel.onmessage({
          stream: 'event',
          body: { id: 7, seq: 1, droppedBefore: 0, kind: 'misplaced', payload: SCAN_SUMMARY },
        })
        channel.onmessage(keptEnd(2))
        return attached(3)
      },
    })

    await screen.findByText('Omnifrons recovered 3 entries of this run after the window restarted.')
    await flush()
    expect(sent('candidates_list').map((entry) => entry.args.runId)).toEqual([CANDIDATES_SUMMARY.runId])
    await waitFor(() => {
      expect(sent('wrongroot_status').length).toBeGreaterThanOrEqual(2)
    })
    expect(sent('memory_status')).toEqual([])
    expect(screen.queryByLabelText('Memory publication proposal')).toBeNull()
    for (const cmd of ['memory_publish', 'artifact_approve', 'artifact_publish', 'harness_spawn']) {
      expect(sent(cmd)).toEqual([])
    }
  })

  it('still proposes publishing memory when a recovered run ends live, after the attachment', async () => {
    const { sent, channel } = mountRecovering(
      { ...KEPT_RUNNING, adapterId: 'claude-code' },
      {
        onCommand: (cmd) => (cmd === 'memory_status' ? Promise.reject(new Error('no memory')) : null),
        attach: () => attached(0),
      },
    )
    const kept = await channel()
    await screen.findByText('running')
    expect(sent('memory_status')).toEqual([])

    act(() => {
      kept.onmessage(keptEnd(0))
    })
    await waitFor(() => {
      expect(sent('memory_status')).toHaveLength(1)
    })
  })

  it('says how many older entries are no longer kept and the drops they had reported, beside the markers kept frames carry', async () => {
    mountRecovering(KEPT_RUNNING, {
      attach: (channel) => {
        channel.onmessage(keptText(30, 'kept\n', 3))
        return attached(1, 30, 5)
      },
    })

    await screen.findByText('running')
    expect(transcriptTexts()).toEqual([
      'you: kept prompt',
      expect.stringContaining('3 frames dropped before this entry — degraded, restart to replay'),
      'Omnifrons recovered 1 entry of this run after the window restarted; 30 older entries are no longer kept, and they had reported 5 frames dropped before them.',
    ])
    cleanup()

    mountRecovering(KEPT_RUNNING, { attach: () => attached(0, 1, 0) })
    await screen.findByText('running')
    expect(transcriptTexts()).toEqual([
      'you: kept prompt',
      'Omnifrons recovered 0 entries of this run after the window restarted; 1 older entry is no longer kept.',
    ])
  })

  it('behaves as before with no kept run or a failed call, and shows a failed attachment to a running run', async () => {
    const noKeptRun = mountRecovering(undefined)
    await selectOption('Adapter', 'claude-code')
    await flush()
    expect(noKeptRun.sent('harness_kept_run')).toHaveLength(1)
    expect(noKeptRun.attachedTo()).toEqual([])
    expect(transcriptTexts()).toEqual([])
    expect(screen.queryByRole('alert')).toBeNull()
    cleanup()

    const summaryFailed = mountRecovering(() =>
      Promise.reject({ code: 'launch-panicked', message: 'reading the kept run panicked' }),
    )
    await selectOption('Adapter', 'claude-code')
    await flush()
    expect(summaryFailed.attachedTo()).toEqual([])
    expect(screen.queryByRole('alert')).toBeNull()
    cleanup()

    const notKept = { code: 'run-not-kept', message: 'no kept run has that id; a newer launch may have replaced it' }
    const endedFailed = mountRecovering(KEPT_ENDED, { attach: () => Promise.reject(notKept) })
    await endedFailed.channel()
    await flush()
    expect(transcriptTexts()).toEqual([])
    expect(screen.getByText('idle', { selector: 'strong' })).toBeTruthy()
    expect(screen.queryByRole('alert')).toBeNull()
    expect(button('Pick workspace').disabled).toBe(false)
    cleanup()

    const runningFailed = mountRecovering(KEPT_RUNNING, {
      attach: () => Promise.reject({ code: 'launch-panicked', message: 'attaching to the kept run panicked' }),
    })
    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toBe(
      'An agent run is still running, but this window could not reattach to it.' +
        'launch-panicked: attaching to the kept run panicked' +
        'Try again',
    )
    expect(transcriptTexts()).toEqual([])
    expect(button('Stop').disabled).toBe(true)
    expect(button('Pick workspace').disabled).toBe(false)
    expect(runningFailed.attachedTo()).toHaveLength(1)
  })

  describe('the still-running notice', () => {
    const panicked = (message: string) => Promise.reject({ code: 'launch-panicked', message })
    const notice = () => screen.queryByLabelText('Agent still running')

    it('survives a later panel error and the clearing of that error', async () => {
      let failApprovals: (error: unknown) => void = () => {}
      mountRecovering(KEPT_RUNNING, {
        attach: () => panicked('first'),
        intercept: (cmd) =>
          cmd === 'approvals_list' ? new Promise((_, reject) => (failApprovals = reject)) : undefined,
        onCommand: (cmd) => (cmd === 'workspace_pick' ? { displayPath: '/p', workArea: 'valid' } : null),
      })
      await screen.findByLabelText('Agent still running')
      await settle(() => failApprovals({ code: 'approval-store-unavailable', message: 'store down' }))
      expect(screen.getByTestId('agent-error-banner').textContent).toContain('store down')
      expect(notice()?.textContent).toContain('launch-panicked: first')

      fireEvent.click(button('Pick workspace'))
      await screen.findByText('/p')
      expect(screen.queryByTestId('agent-error-banner')).toBeNull()
      expect(notice()?.textContent).toContain('launch-panicked: first')
    })

    it('Try again recovers the run by the same path, and Stop then stops it', async () => {
      let tries = 0
      const { sent } = mountRecovering(KEPT_RUNNING, {
        attach: () => ((tries += 1) === 1 ? panicked('first') : attached(0)),
      })
      await screen.findByLabelText('Agent still running')
      fireEvent.click(button('Try again'))
      await screen.findByText('running')
      expect(notice()).toBeNull()
      expect(sent('harness_kept_run')).toHaveLength(2)

      fireEvent.click(button('Stop'))
      await screen.findByText('killed')
      expect(sent('harness_stop').map((entry) => entry.args.id)).toEqual([7])
    })

    it('stays when Try again is refused again, with the new error', async () => {
      let tries = 0
      const { attachedTo } = mountRecovering(KEPT_RUNNING, { attach: () => panicked(`try ${(tries += 1)}`) })
      await screen.findByLabelText('Agent still running')
      fireEvent.click(button('Try again'))
      await waitFor(() => {
        expect(notice()?.textContent).toContain('launch-panicked: try 2')
      })
      expect(attachedTo()).toHaveLength(2)
      expect(button('Try again').disabled).toBe(false)
    })

    it('goes away when a launch is accepted', async () => {
      mountRecovering({ ...KEPT_RUNNING, adapterId: 'claude-code' }, { attach: () => panicked('first') })
      await screen.findByLabelText('Agent still running')
      await selectOption('Adapter', 'claude-code')
      await selectOption('Approval', '42')
      fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
      fireEvent.click(button('Start'))
      await screen.findByText('running')
      expect(notice()).toBeNull()
    })
  })
})

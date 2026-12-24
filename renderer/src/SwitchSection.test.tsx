// Checkpoint-and-restart switching (same device), task T6: the switch
// section of the Agent panel. Mocked at the Tauri IPC boundary with
// `mockIPC`, like every panel test here, and driven through the whole
// `AgentPanel`: a run a switch starts must follow the panel's own run
// display, so the section is never tested apart from the panel it feeds.

import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { AgentPanel } from './AgentPanel'
import type {
  AdapterDescriptor,
  Approval,
  Candidate,
  DefinitionHost,
  DefinitionSwitchCheck,
  HarnessFrame,
  ShellError,
  SwitchCancel,
  SwitchInventoryGap,
  SwitchPending,
  SwitchPendingRow,
  SwitchPrepare,
  SwitchRestart,
} from './ipc/harness'
import { PROMPT_MAX_BYTES } from './promptLimits'

const CLAUDE_CODE: AdapterDescriptor = {
  id: 'claude-code',
  displayName: 'Claude Code',
  transportClass: 'structured-streaming-cli',
  promptChannel: 'stdin-then-close',
  scopeMode: 'advisory',
  notes: 'credentials are harness-owned; not exercised in CI',
}

const STREAM_JSON: AdapterDescriptor = {
  id: 'stream-json-cli',
  displayName: 'Stream JSON CLI',
  transportClass: 'structured-streaming-cli',
  promptChannel: 'stdin-then-close',
  scopeMode: 'advisory',
  notes: 'a generic stream-json agent',
}

const APPROVAL: Approval = {
  approvalId: '42',
  evidence: {
    canonicalPath: '/opt/tool/app',
    size: 4096,
    sha256: 'a'.repeat(64),
    sha256Short: 'aaaaaaaa',
    modifiedAt: 1_000,
    platform: { os: 'unix', mode: 0o755 },
  },
  approvedAt: 500,
  status: 'active',
  revokedAt: null,
  presence: 'present',
}

/** What `SwitchCheckLine` beside the adapter picker answers: neutral. */
const LIVE_CHECK: DefinitionSwitchCheck = {
  schema: 'omnifrons.definition-switch-check/1',
  adapter: 'stream-json-cli',
  host: null,
  verdict: { kind: 'uncertain', reason: 'no-host-chosen', name: null, line: 'Choose the host this adapter runs' },
  reference: { path: 'AGENTS.md', digest: 'cd'.repeat(32) },
}

/** The switch check the checkpoint sealed, as `switch_prepare` returns it. */
const SEALED_CHECK: DefinitionSwitchCheck = {
  schema: 'omnifrons.definition-switch-check/1',
  adapter: 'stream-json-cli',
  host: 'Codex',
  verdict: {
    kind: 'reaches',
    file: 'AGENTS.md',
    line: 'Codex reaches the definition through AGENTS.md',
    claim: { host: 'Codex', source: 'https://example.invalid/codex', accessed: '2026-09-25', status: 'Verified' },
  },
  reference: { path: 'AGENTS.md', digest: 'ab'.repeat(32) },
}

const PREPARED: SwitchPrepare = {
  schema: 'omnifrons.switch-prepare/1',
  checkpointId: 'cp-1',
  state: 'prepared',
  reasons: [],
  switchCheck: SEALED_CHECK,
}

const BRIEF = [
  'UNTRUSTED startup brief from an Omnifrons switch checkpoint',
  'goal: finish the parser',
  'approvals are not restored; side effects need fresh approval',
].join('\n')

function restartAnswer(result: SwitchRestart['result'], extra: Partial<SwitchRestart> = {}): SwitchRestart {
  return {
    schema: 'omnifrons.switch-restart/1',
    checkpointId: 'cp-1',
    brief: BRIEF,
    reasons: [],
    consistency: { kind: 'consistent' },
    result,
    ...extra,
  }
}

const NEEDS_REVIEW = restartAnswer(
  { kind: 'needs-review' },
  { reasons: ['workspace-changed'], consistency: { kind: 'changed', added: 1, removed: 2, modified: 3 } },
)

const CANCELLED: SwitchCancel = { schema: 'omnifrons.switch-cancel/1', checkpointId: 'cp-1', outcome: 'aborted' }

/** The run a switch leaves: its inventory summary, and the one row `candidates_list` lists for it. */
const OUTGOING_RUN_ID = 'run-1790000000-000000000-0'

const OUTGOING_SUMMARY = {
  runId: OUTGOING_RUN_ID,
  total: 1,
  candidate: 0,
  outboxEscape: 0,
  outboxLinked: 1,
  attributed: 0,
  unattributed: 1,
  unreadable: 0,
  unmatchedProposals: 0,
}

const OUTGOING_CANDIDATE: Candidate = {
  name: `${OUTGOING_RUN_ID}/linked.bin`,
  size: null,
  sha256: null,
  sha256Short: null,
  detectedType: null,
  class: null,
  attribution: { kind: 'unattributed' },
  state: 'outbox-linked',
}

const NO_WORKSPACE = { code: 'workspace-unavailable', message: 'no workspace has been picked yet' }

type Handler = (cmd: string, args: Record<string, unknown>) => unknown

interface Call {
  cmd: string
  args: Record<string, unknown>
}

/** A channel the shell would stream a run's frames over. */
interface CapturedChannel {
  onmessage: (frame: HarnessFrame) => void
}

/** The panel's mount-time commands answered neutrally; every other command goes to `onCommand`. */
function mount(onCommand: Handler, hosts: DefinitionHost[] = []): Call[] {
  const calls: Call[] = []
  mockIPC((cmd, rawArgs) => {
    const args = (rawArgs ?? {}) as Record<string, unknown>
    calls.push({ cmd, args })
    if (cmd === 'workspace_current') return null
    if (cmd === 'outbox_status' || cmd === 'publications_list' || cmd === 'recovery_list') {
      return Promise.reject(NO_WORKSPACE)
    }
    if (cmd === 'adapters_list') return [CLAUDE_CODE, STREAM_JSON]
    if (cmd === 'approvals_list') return [APPROVAL]
    if (cmd === 'definition_status') {
      return { schema: 'omnifrons.definition-scan/1', root: '', ancestors: [], agents: [] }
    }
    if (cmd === 'definition_switch_check') return LIVE_CHECK
    if (cmd === 'definition_hosts') return hosts
    return onCommand(cmd, args)
  })
  render(<AgentPanel />)
  return calls
}

/** Selects `value` once the mount-time fetch has listed it (see `AgentPanel.test.tsx`'s own helper). */
async function selectOption(labelText: string, value: string): Promise<void> {
  const select = (await screen.findByLabelText(labelText)) as HTMLSelectElement
  await waitFor(() => {
    expect(Array.from(select.options).map((option) => option.value)).toContain(value)
  })
  fireEvent.change(select, { target: { value } })
  expect(select.value).toBe(value)
}

/** Mounts the panel and picks the switch's target adapter and approval with the panel's own pickers. */
async function ready(onCommand: Handler, hosts: DefinitionHost[] = []): Promise<Call[]> {
  const calls = mount(onCommand, hosts)
  await selectOption('Adapter', 'stream-json-cli')
  await selectOption('Approval', '42')
  return calls
}

function button(name: string): HTMLButtonElement {
  return screen.getByRole('button', { name }) as HTMLButtonElement
}

function region(name: string): HTMLElement {
  return screen.getByRole('region', { name })
}

/** Clicks "Prepare switch" and waits for the preview. */
async function prepare(): Promise<HTMLElement> {
  fireEvent.click(button('Prepare switch'))
  return screen.findByRole('region', { name: 'Switch preview' })
}

/** Types the prompt to continue with and clicks `name` ("Restart" or "Start anyway (uncertain)"). */
function restartWith(name: string, text = 'carry on'): void {
  fireEvent.change(screen.getByLabelText('Prompt to continue with'), { target: { value: text } })
  fireEvent.click(button(name))
}

function switchCalls(calls: Call[], cmd: string): Record<string, unknown>[] {
  return calls.filter((call) => call.cmd === cmd).map((call) => call.args)
}

/** The panel's run badge: `State: <strong>token</strong>`. */
function badge(): string {
  const line = screen.getByText(
    (_, element) => element?.tagName === 'P' && (element.textContent ?? '').startsWith('State: '),
  )
  return line.querySelector('strong')?.textContent ?? ''
}

function transcriptText(): string {
  return screen.getByLabelText('Agent transcript').textContent ?? ''
}

/**
 * A handler for a panel whose Start runs the outgoing run (id 7, its
 * candidates listed as {@link OUTGOING_CANDIDATE}), whose prepare answers
 * {@link PREPARED}, and whose `switch_restart` answers `restartAnswer()`.
 */
function outgoingThen(restartAnswer: () => unknown): { handler: Handler; channel: () => CapturedChannel | undefined } {
  let runChannel: CapturedChannel | undefined
  return {
    handler: (cmd, args) => {
      if (cmd === 'harness_spawn') {
        runChannel = args.onFrame as CapturedChannel
        return 7
      }
      if (cmd === 'candidates_list') return [OUTGOING_CANDIDATE]
      if (cmd === 'switch_prepare') return PREPARED
      if (cmd === 'switch_restart') return restartAnswer()
      return null
    },
    channel: () => runChannel,
  }
}

/**
 * Runs the outgoing run with the panel's own Start, to its end: its echoed
 * prompt, one line of output, its candidates table and its terminal state.
 * Returns the transcript it left.
 */
async function runOutgoing(channel: () => CapturedChannel | undefined): Promise<string> {
  fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
  fireEvent.click(button('Start'))
  await screen.findByText('running')
  act(() => {
    channel()?.onmessage({
      stream: 'event',
      body: { id: 7, seq: 0, droppedBefore: 0, kind: 'message', payload: { text: 'outgoing output' } },
    })
    channel()?.onmessage({
      stream: 'event',
      body: { id: 7, seq: 1, droppedBefore: 0, kind: 'candidates', payload: OUTGOING_SUMMARY },
    })
  })
  await screen.findByRole('region', { name: 'Candidates' })
  act(() => {
    channel()?.onmessage({ stream: 'state', body: { id: 7, seq: 2, droppedBefore: 0, state: 'exited', code: 0 } })
  })
  await screen.findByText('exited (code 0)')
  const left = transcriptText()
  expect(left).toContain('outgoing output')
  return left
}

beforeEach(() => {
  window.sessionStorage.clear()
})

afterEach(() => {
  clearMocks()
})

describe('SwitchSection prepare', () => {
  it('prepares a switch to the picked adapter and previews a prepared checkpoint, its sealed switch check and its definition reference', async () => {
    const calls = await ready((cmd) => (cmd === 'switch_prepare' ? PREPARED : null))

    const preview = await prepare()

    expect(switchCalls(calls, 'switch_prepare')).toEqual([{ targetAdapter: 'stream-json-cli', chosenHost: null }])
    expect(preview.textContent).toContain('Target: stream-json-cli')
    expect(within(preview).getByLabelText('Checkpoint state').textContent).toBe(
      'Checkpoint: prepared — every condition was proven.',
    )
    const verdict = within(preview).getByLabelText('Checkpoint switch check')
    expect(verdict.querySelector('strong')?.textContent).toBe('reaches')
    expect(verdict.textContent).toContain('Codex reaches the definition through AGENTS.md')
    expect(within(preview).getByLabelText('Definition reference').textContent).toBe(
      `definition AGENTS.md, sha256 ${'ab'.repeat(32)}`,
    )
    // No run was live, so none was stopped.
    expect(preview.textContent).not.toContain('stopped first')
    expect(button('Restart').disabled).toBe(true)
    fireEvent.change(screen.getByLabelText('Prompt to continue with'), { target: { value: 'carry on' } })
    expect(button('Restart').disabled).toBe(false)
  })

  it('previews an uncertain checkpoint with each reason token and its sentence, holds Restart and offers start-anyway and cancel', async () => {
    const uncertain: SwitchPrepare = {
      ...PREPARED,
      state: 'uncertain',
      reasons: ['run-not-terminal', 'descendants-unproven', 'inventory-incomplete'],
    }
    await ready((cmd) => (cmd === 'switch_prepare' ? uncertain : null))

    const preview = await prepare()

    const state = within(preview).getByLabelText('Checkpoint state')
    expect(state.querySelector('strong')?.textContent).toBe('uncertain')
    expect(state.textContent).toBe('Checkpoint: uncertain — not every condition could be proven:')
    const reasons = within(preview).getByRole('list', { name: 'Uncertain reasons' })
    expect(within(reasons).getAllByRole('listitem').map((item) => item.textContent)).toEqual([
      "run-not-terminal: The outgoing run's end could not be confirmed.",
      'descendants-unproven: Processes the outgoing run started may still be running.',
      'inventory-incomplete: The workspace was too large to inventory in full, so changes cannot be ruled out.',
    ])
    fireEvent.change(screen.getByLabelText('Prompt to continue with'), { target: { value: 'carry on' } })
    expect(button('Restart').disabled).toBe(true)
    expect(screen.getByText('Restart needs: a checkpoint with every condition proven.')).toBeTruthy()
    expect(button('Start anyway (uncertain)').disabled).toBe(false)
    expect(button('Cancel switch').disabled).toBe(false)
  })

  it('prepares with the host picked in the switch-check line', async () => {
    const codex: DefinitionHost = {
      name: 'Codex',
      files: ['AGENTS.md'],
      fallbackFiles: [],
      accessed: '2026-09-25',
      status: 'Verified',
      source: 'https://example.invalid/codex',
    }
    const calls = await ready((cmd) => (cmd === 'switch_prepare' ? PREPARED : null), [codex])
    await selectOption('Target host', 'Codex')

    await prepare()

    expect(switchCalls(calls, 'switch_prepare')).toEqual([{ targetAdapter: 'stream-json-cli', chosenHost: 'Codex' }])
  })

  it('prepares with no host when none is picked, as before', async () => {
    const calls = await ready((cmd) => (cmd === 'switch_prepare' ? PREPARED : null))
    // The adapter has no host of its own, so the line offers the picker; nothing is picked in it.
    expect(((await screen.findByLabelText('Target host')) as HTMLSelectElement).value).toBe('')

    await prepare()

    expect(switchCalls(calls, 'switch_prepare')).toEqual([{ targetAdapter: 'stream-json-cli', chosenHost: null }])
  })

  it('says the outgoing run was stopped first when a run was live, and the run ends on the panel', async () => {
    let runChannel: CapturedChannel | undefined
    await ready((cmd, args) => {
      if (cmd === 'harness_spawn') {
        runChannel = args.onFrame as CapturedChannel
        return 7
      }
      if (cmd === 'switch_prepare') {
        // The shell stops the live run before it seals the checkpoint.
        runChannel?.onmessage({
          stream: 'state',
          body: { id: 7, seq: 1, droppedBefore: 0, state: 'killed', code: null },
        })
        return PREPARED
      }
      return null
    })
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
    fireEvent.click(button('Start'))
    await screen.findByText('running')

    const preview = await prepare()

    expect(preview.textContent).toContain('The outgoing run was live, so it was stopped first.')
    expect(badge()).toBe('killed')
    expect(button('Stop').disabled).toBe(true)
  })
})

describe('SwitchSection inventory gap', () => {
  const LEAD = 'inventory-incomplete: The workspace inventory is incomplete: '

  /** The prepare's reason items for an inventory reported incomplete with `gap`. */
  async function reasonsFor(gap: SwitchInventoryGap): Promise<string[]> {
    const capped: SwitchPrepare = {
      ...PREPARED,
      state: 'uncertain',
      reasons: ['run-not-terminal', 'inventory-incomplete'],
      inventoryGap: gap,
    }
    await ready((cmd) => (cmd === 'switch_prepare' ? capped : null))
    const preview = await prepare()
    const reasons = within(preview).getByRole('list', { name: 'Uncertain reasons' })
    return within(reasons)
      .getAllByRole('listitem')
      .map((item) => item.textContent ?? '')
  }

  it.each<[SwitchInventoryGap, string]>([
    [{ kind: 'directory-unreadable', path: 'src/x' }, 'the directory src/x could not be read.'],
    [{ kind: 'directory-unreadable' }, 'the top of the workspace could not be read in full.'],
    [{ kind: 'entry-unreadable', path: 'src/x/a.bin' }, 'src/x/a.bin could not be read.'],
    [
      { kind: 'name-not-utf8', path: 'src/x' },
      'a name in the directory src/x is not valid UTF-8, so it cannot be shown.',
    ],
    [{ kind: 'name-not-utf8' }, 'a name at the top of the workspace is not valid UTF-8, so it cannot be shown.'],
    [
      { kind: 'name-refused', path: 'docs' },
      'a name in the directory docs is not a valid workspace path, so it is not shown.',
    ],
    [{ kind: 'name-refused' }, 'a name at the top of the workspace is not a valid workspace path, so it is not shown.'],
    [{ kind: 'entry-cap-reached' }, 'the workspace holds more files than one inventory lists.'],
    [{ kind: 'byte-budget-reached' }, "the workspace's files hold more bytes than one inventory reads."],
    [{ kind: 'examined-bound-reached' }, 'the workspace holds more names than one inventory examines.'],
  ])('names the cause %o next to the uncertain verdict', async (gap, cause) => {
    const items = await reasonsFor(gap)

    expect(items).toEqual(["run-not-terminal: The outgoing run's end could not be confirmed.", `${LEAD}${cause}`])
  })

  it('shows the path as code, the opaque name of a secret-shaped one as it came', async () => {
    const opaque = `redacted/${'5a'.repeat(32)}`
    await reasonsFor({ kind: 'entry-unreadable', path: opaque })

    const code = screen.getByText(opaque)
    expect(code.closest('code')).not.toBeNull()
    expect(code.closest('li')?.textContent).toBe(`${LEAD}${opaque} could not be read.`)
  })

  it('keeps the inventory sentence for a gap kind this version does not know', async () => {
    const items = await reasonsFor({ kind: 'from-a-newer-shell', path: 'src' } as unknown as SwitchInventoryGap)

    expect(items[1]).toBe(
      'inventory-incomplete: The workspace was too large to inventory in full, so changes cannot be ruled out.',
    )
  })
})

describe('SwitchSection restart', () => {
  it('restarts a ready plan: the target starts as the panel run, and claimed reads as switched', async () => {
    let restartChannel: CapturedChannel | undefined
    const calls = await ready((cmd, args) => {
      if (cmd === 'switch_prepare') return PREPARED
      if (cmd === 'switch_restart') {
        restartChannel = args.onFrame as CapturedChannel
        return restartAnswer({ kind: 'started', outcome: 'claimed', process: 9 })
      }
      return null
    })
    await prepare()

    restartWith('Restart')

    const outcome = await screen.findByRole('region', { name: 'Switch outcome' })
    const sent = switchCalls(calls, 'switch_restart')
    expect(sent).toHaveLength(1)
    expect(sent[0]).toMatchObject({ checkpointId: 'cp-1', prompt: 'carry on', approval: '42', startAnyway: false })
    expect(within(outcome).getByLabelText('Outcome').textContent).toBe(
      'Outcome: claimed — switched. The new run continues from the checkpoint.',
    )
    expect(screen.queryByRole('region', { name: 'Switch preview' })).toBeNull()
    // The started run is the panel's run, the same as any Start's.
    expect(badge()).toBe('running')
    expect(button('Stop').disabled).toBe(false)
    const transcript = screen.getByLabelText('Agent transcript')
    expect(transcript.textContent).toContain('carry on')
    act(() => {
      restartChannel?.onmessage({
        stream: 'event',
        body: { id: 9, seq: 0, droppedBefore: 0, kind: 'message', payload: { text: 'resumed from the brief' } },
      })
    })
    expect(transcript.textContent).toContain('resumed from the brief')
    act(() => {
      restartChannel?.onmessage({
        stream: 'state',
        body: { id: 9, seq: 1, droppedBefore: 0, state: 'exited', code: 0 },
      })
    })
    expect(badge()).toBe('exited (code 0)')
    expect(button('Stop').disabled).toBe(true)
  })

  it('holds an uncertain plan without spawning: its reasons, consistency counts and brief, with start-anyway and cancel', async () => {
    const outgoing = outgoingThen(() => NEEDS_REVIEW)
    await ready(outgoing.handler)
    await runOutgoing(outgoing.channel)
    await prepare()

    restartWith('Restart')

    const review = await screen.findByRole('region', { name: 'Restart review' })
    // Nothing started, so the launch withdrew its echoed prompt and put the
    // outgoing run's candidates table back.
    expect(transcriptText()).not.toContain('you: carry on')
    expect(screen.getByRole('region', { name: 'Candidates' })).toBeTruthy()
    expect(review.textContent).toContain('Not started: the restart plan is uncertain.')
    const reasons = within(review).getByRole('list', { name: 'Uncertain reasons' })
    expect(reasons.textContent).toBe('workspace-changed: The workspace changed after the checkpoint was taken.')
    expect(within(review).getByLabelText('Workspace consistency').textContent).toBe(
      'Workspace: changed since the checkpoint (1 added, 2 removed, 3 modified).',
    )
    expect(within(review).getByText('Untrusted startup brief')).toBeTruthy()
    expect(screen.queryByRole('region', { name: 'Switch outcome' })).toBeNull()
    // No run started: the badge still shows the outgoing run's end.
    expect(badge()).toBe('exited (code 0)')
    expect(button('Stop').disabled).toBe(true)
    expect(button('Restart').disabled).toBe(true)
    expect(button('Start anyway (uncertain)').disabled).toBe(false)
    expect(button('Cancel switch').disabled).toBe(false)
  })

  it('starts an uncertain plan anyway: the outcome reads uncertain, never switched or complete, and the run follows the panel', async () => {
    const answers = [
      NEEDS_REVIEW,
      restartAnswer(
        { kind: 'started', outcome: 'uncertain', process: 9 },
        { reasons: NEEDS_REVIEW.reasons, consistency: NEEDS_REVIEW.consistency },
      ),
    ]
    const calls = await ready((cmd) =>
      cmd === 'switch_prepare' ? PREPARED : cmd === 'switch_restart' ? answers.shift() : null,
    )
    await prepare()
    restartWith('Restart')
    await screen.findByRole('region', { name: 'Restart review' })

    fireEvent.click(button('Start anyway (uncertain)'))

    const outcome = await screen.findByRole('region', { name: 'Switch outcome' })
    expect(switchCalls(calls, 'switch_restart').map((args) => args.startAnyway)).toEqual([false, true])
    const line = within(outcome).getByLabelText('Outcome')
    expect(line.querySelector('strong')?.textContent).toBe('uncertain')
    expect(line.textContent).toBe(
      'Outcome: uncertain — the new run started, but the handoff is not proven. Review the workspace before relying on it.',
    )
    expect(region('Model switch').textContent).not.toMatch(/switched/i)
    expect(region('Model switch').textContent).not.toMatch(/complete/i)
    expect(badge()).toBe('running')
  })

  it('starts anyway straight from an uncertain checkpoint', async () => {
    const uncertain: SwitchPrepare = { ...PREPARED, state: 'uncertain', reasons: ['run-not-terminal'] }
    const calls = await ready((cmd) =>
      cmd === 'switch_prepare'
        ? uncertain
        : cmd === 'switch_restart'
          ? restartAnswer({ kind: 'started', outcome: 'uncertain', process: 9 }, { reasons: ['run-not-terminal'] })
          : null,
    )
    await prepare()

    restartWith('Start anyway (uncertain)')

    const outcome = await screen.findByRole('region', { name: 'Switch outcome' })
    expect(switchCalls(calls, 'switch_restart').map((args) => args.startAnyway)).toEqual([true])
    expect(within(outcome).getByLabelText('Outcome').querySelector('strong')?.textContent).toBe('uncertain')
    expect(region('Model switch').textContent).not.toMatch(/switched/i)
  })

  it('cancels a prepared switch: the outcome reads aborted and nothing starts', async () => {
    const calls = await ready((cmd) => (cmd === 'switch_prepare' ? PREPARED : cmd === 'switch_cancel' ? CANCELLED : null))
    await prepare()

    fireEvent.click(button('Cancel switch'))

    const outcome = await screen.findByRole('region', { name: 'Switch outcome' })
    expect(switchCalls(calls, 'switch_cancel')).toEqual([{ checkpointId: 'cp-1' }])
    expect(within(outcome).getByLabelText('Outcome').textContent).toBe(
      'Outcome: aborted — the switch was cancelled; nothing was started.',
    )
    expect(screen.queryByRole('region', { name: 'Switch preview' })).toBeNull()
    expect(switchCalls(calls, 'switch_restart')).toEqual([])
    expect(badge()).toBe('idle')
  })

  it('shows a spawn failure with its error and the uncertain outcome, and starts no run', async () => {
    const failure: ShellError = { code: 'unapproved', message: 'no approval is on record' }
    const outgoing = outgoingThen(() => restartAnswer({ kind: 'spawn-failed', outcome: 'uncertain', error: failure }))
    await ready(outgoing.handler)
    await runOutgoing(outgoing.channel)
    await prepare()

    restartWith('Restart')

    const outcome = await screen.findByRole('region', { name: 'Switch outcome' })
    const line = within(outcome).getByLabelText('Outcome')
    expect(line.querySelector('strong')?.textContent).toBe('uncertain')
    expect(line.textContent).toBe('Outcome: uncertain — the new run could not start.')
    expect(within(outcome).getByRole('alert').textContent).toBe('unapproved: no approval is on record')
    expect(region('Model switch').textContent).not.toMatch(/switched/i)
    // No run started: the badge still shows the outgoing run's end.
    expect(badge()).toBe('exited (code 0)')
    expect(button('Stop').disabled).toBe(true)
    // The launch withdrew its echoed prompt and put the outgoing run's
    // candidates table back.
    expect(transcriptText()).not.toContain('you: carry on')
    expect(screen.getByRole('region', { name: 'Candidates' })).toBeTruthy()
  })

  it('shows the startup brief collapsed, labelled as the untrusted startup brief', async () => {
    await ready((cmd) =>
      cmd === 'switch_prepare'
        ? PREPARED
        : cmd === 'switch_restart'
          ? restartAnswer({ kind: 'started', outcome: 'claimed', process: 9 })
          : null,
    )
    await prepare()

    restartWith('Restart')

    const outcome = await screen.findByRole('region', { name: 'Switch outcome' })
    const details = within(outcome).getByText('Untrusted startup brief').closest('details') as HTMLDetailsElement
    expect(details).not.toBeNull()
    expect(details.open).toBe(false)
    const lines = within(details).getByLabelText('Startup brief').querySelectorAll('p')
    expect(Array.from(lines).map((line) => line.textContent)).toEqual(BRIEF.split('\n'))
  })

  it('holds Restart while the adapter picker no longer names the switch target', async () => {
    await ready((cmd) => (cmd === 'switch_prepare' ? PREPARED : null))
    await prepare()
    fireEvent.change(screen.getByLabelText('Prompt to continue with'), { target: { value: 'carry on' } })
    expect(button('Restart').disabled).toBe(false)

    await selectOption('Adapter', 'claude-code')

    expect(button('Restart').disabled).toBe(true)
    expect(screen.getByText('Restart needs: the adapter set to stream-json-cli.')).toBeTruthy()
  })
})

describe("SwitchSection and the outgoing run's transcript", () => {
  it("shows the outgoing run's transcript again when the restart is held for review", async () => {
    const outgoing = outgoingThen(() => NEEDS_REVIEW)
    await ready(outgoing.handler)
    const left = await runOutgoing(outgoing.channel)
    await prepare()

    restartWith('Restart')

    await screen.findByRole('region', { name: 'Restart review' })
    expect(transcriptText()).toBe(left)
  })

  it("shows the outgoing run's transcript again when the restart is refused", async () => {
    const outgoing = outgoingThen(() =>
      Promise.reject({ code: 'checkpoint-store-unavailable', message: 'the checkpoint store is unavailable' }),
    )
    await ready(outgoing.handler)
    const left = await runOutgoing(outgoing.channel)
    await prepare()

    restartWith('Restart')

    await within(region('Model switch')).findByRole('alert')
    expect(transcriptText()).toBe(left)
  })

  interface HeldRestart {
    resolve: (answer: SwitchRestart) => void
    reject: (reason: unknown) => void
  }

  /** Each answer a restart can give that starts nothing, and what the section shows for it. */
  const NOTHING_STARTED: { answer: string; settle: (held: HeldRestart) => void; shown: () => Promise<HTMLElement> }[] = [
    {
      answer: 'needs-review',
      settle: (held) => held.resolve(NEEDS_REVIEW),
      shown: () => screen.findByRole('region', { name: 'Restart review' }),
    },
    {
      answer: 'refused',
      settle: (held) => held.reject({ code: 'checkpoint-store-unavailable', message: 'the checkpoint store is unavailable' }),
      shown: () => within(region('Model switch')).findByRole('alert'),
    },
    {
      answer: 'spawn-failed',
      settle: (held) =>
        held.resolve(
          restartAnswer({
            kind: 'spawn-failed',
            outcome: 'uncertain',
            error: { code: 'unapproved', message: 'no approval is on record' },
          }),
        ),
      shown: () => screen.findByRole('region', { name: 'Switch outcome' }),
    },
  ]

  it.each(NOTHING_STARTED)(
    "keeps the outgoing run's frames queued in the click's tick and those arriving after it when the restart answers $answer",
    async ({ settle, shown }) => {
      let held: HeldRestart | undefined
      const outgoing = outgoingThen(
        () =>
          new Promise<SwitchRestart>((resolve, reject) => {
            held = { resolve, reject }
          }),
      )
      await ready(outgoing.handler)
      const left = await runOutgoing(outgoing.channel)
      await prepare()
      const channel = outgoing.channel()
      if (!channel) throw new Error('harness_spawn was not called')
      fireEvent.change(screen.getByLabelText('Prompt to continue with'), { target: { value: 'carry on' } })
      const restart = button('Restart')
      expect(restart.disabled).toBe(false)

      // One tick: a line of the outgoing run is queued, not yet rendered,
      // when the click lands.
      act(() => {
        channel.onmessage({
          stream: 'event',
          body: { id: 7, seq: 3, droppedBefore: 0, kind: 'message', payload: { text: 'queued outgoing output' } },
        })
        restart.click()
      })
      await screen.findByText('restarting')
      // Then, while the restart is in flight, another one.
      act(() => {
        channel.onmessage({
          stream: 'event',
          body: { id: 7, seq: 4, droppedBefore: 0, kind: 'message', payload: { text: 'late outgoing output' } },
        })
      })
      // Neither shows under the launch in flight.
      expect(transcriptText()).toBe('you: carry on')

      if (!held) throw new Error('switch_restart was not called')
      const answer = held
      await act(async () => {
        settle(answer)
        await new Promise((resolve) => {
          setTimeout(resolve, 0)
        })
      })
      await shown()

      expect(transcriptText()).toBe(`${left}queued outgoing outputlate outgoing output`)
      expect(badge()).toBe('exited (code 0)')
    },
  )

  it("keeps the outgoing run's frames that arrive after a Start anyway click following a review, when that start is refused too", async () => {
    let restarts = 0
    let refuse: (reason: unknown) => void = () => {}
    const outgoing = outgoingThen(() => {
      restarts += 1
      if (restarts === 1) return NEEDS_REVIEW
      return new Promise<SwitchRestart>((_resolve, reject) => {
        refuse = reject
      })
    })
    await ready(outgoing.handler)
    const left = await runOutgoing(outgoing.channel)
    await prepare()
    const channel = outgoing.channel()
    if (!channel) throw new Error('harness_spawn was not called')
    restartWith('Restart')
    await screen.findByRole('region', { name: 'Restart review' })
    expect(transcriptText()).toBe(left)

    // The transcript on screen is still the outgoing run's, so the second
    // launch from the same checkpoint keeps that run's frames aside too.
    restartWith('Start anyway (uncertain)')
    await screen.findByText('restarting')
    act(() => {
      channel.onmessage({
        stream: 'event',
        body: { id: 7, seq: 3, droppedBefore: 0, kind: 'message', payload: { text: 'late outgoing output' } },
      })
    })
    expect(transcriptText()).toBe('you: carry on')
    await act(async () => {
      refuse({ code: 'checkpoint-store-unavailable', message: 'the checkpoint store is unavailable' })
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    await within(region('Model switch')).findByRole('alert')

    expect(restarts).toBe(2)
    expect(transcriptText()).toBe(`${left}late outgoing output`)
  })
})

describe("SwitchSection beside the panel's own launches", () => {
  it('refuses a Restart clicked in the same tick as Start: no switch_restart call, and the run-active alert', async () => {
    const calls = await ready((cmd) => {
      if (cmd === 'harness_spawn') return 7
      if (cmd === 'switch_prepare') return PREPARED
      if (cmd === 'switch_restart') return restartAnswer({ kind: 'started', outcome: 'claimed', process: 9 })
      return null
    })
    await prepare()
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
    fireEvent.change(screen.getByLabelText('Prompt to continue with'), { target: { value: 'carry on' } })
    const start = button('Start')
    const restart = button('Restart')
    expect(start.disabled).toBe(false)
    expect(restart.disabled).toBe(false)

    // One tick: Restart is still enabled when its click lands, one render
    // behind the launch Start has just begun.
    act(() => {
      start.click()
      restart.click()
    })

    const alert = await within(region('Model switch')).findByRole('alert')
    expect(alert.textContent).toBe(
      'run-active: Another run or switch step is in progress. Wait for it to end, then try again.',
    )
    await screen.findByText('running')
    expect(switchCalls(calls, 'switch_restart')).toEqual([])
    expect(switchCalls(calls, 'harness_spawn')).toHaveLength(1)
  })

  it('holds Start and the workspace pick while a prepare runs, and frees both once it answers', async () => {
    let answerPrepare: (prepared: SwitchPrepare) => void = () => {}
    await ready((cmd) =>
      cmd === 'switch_prepare'
        ? new Promise<SwitchPrepare>((resolve) => {
            answerPrepare = resolve
          })
        : null,
    )
    fireEvent.change(screen.getByLabelText('Prompt'), { target: { value: 'do the thing' } })
    expect(button('Start').disabled).toBe(false)
    expect(button('Pick workspace').disabled).toBe(false)

    fireEvent.click(button('Prepare switch'))
    await screen.findByText('preparing the switch')

    expect(button('Start').disabled).toBe(true)
    expect(screen.getByText('Start needs: the switch preparation to finish.')).toBeTruthy()
    expect(button('Pick workspace').disabled).toBe(true)

    await act(async () => {
      answerPrepare(PREPARED)
      await new Promise((resolve) => {
        setTimeout(resolve, 0)
      })
    })
    await screen.findByRole('region', { name: 'Switch preview' })

    expect(button('Start').disabled).toBe(false)
    expect(screen.queryByText(/the switch preparation to finish/)).toBeNull()
    expect(button('Pick workspace').disabled).toBe(false)
  })
})

describe('SwitchSection prompt budget', () => {
  /** 100 bytes under the cap: a prompt that fits on its own. */
  const PROMPT = 'a'.repeat(PROMPT_MAX_BYTES - 100)

  function typePrompt(text: string): void {
    fireEvent.change(screen.getByLabelText('Prompt to continue with'), { target: { value: text } })
  }

  it('holds Restart for a prompt that fits alone but not beside the startup brief, and says how much the brief uses', async () => {
    await ready((cmd) => (cmd === 'switch_prepare' ? { ...PREPARED, briefBytes: 101 } : null))
    await prepare()

    typePrompt(PROMPT)

    expect(button('Restart').disabled).toBe(true)
    expect(screen.getByText('Restart needs: a prompt that fits in 16 KiB with the startup brief.')).toBeTruthy()
    expect(
      screen.getByText(
        'The prompt and the startup brief together must fit in 16 KiB: the brief uses 101 bytes, so the prompt may use 16283 (it uses 16284); shorten it.',
      ),
    ).toBeTruthy()
    expect((screen.getByLabelText('Prompt to continue with') as HTMLTextAreaElement).getAttribute('aria-invalid')).toBe(
      'true',
    )
  })

  it('allows Restart for the same prompt beside a smaller brief, the two filling the cap exactly', async () => {
    await ready((cmd) => (cmd === 'switch_prepare' ? { ...PREPARED, briefBytes: 100 } : null))
    await prepare()

    typePrompt(PROMPT)

    expect(button('Restart').disabled).toBe(false)
    expect(screen.queryByText(/must fit in 16 KiB/)).toBeNull()
  })

  it('holds Start anyway beside a brief that leaves the prompt no room, as Restart', async () => {
    const uncertain: SwitchPrepare = { ...PREPARED, state: 'uncertain', reasons: ['run-not-terminal'], briefBytes: 101 }
    await ready((cmd) => (cmd === 'switch_prepare' ? uncertain : null))
    await prepare()

    typePrompt(PROMPT)

    expect(button('Start anyway (uncertain)').disabled).toBe(true)
    expect(
      screen.getByText('Start anyway needs: a prompt that fits in 16 KiB with the startup brief.'),
    ).toBeTruthy()
  })

  it('without the brief size, checks the prompt alone against 16 KiB, as before', async () => {
    await ready((cmd) => (cmd === 'switch_prepare' ? PREPARED : null))
    await prepare()

    typePrompt(PROMPT)
    expect(button('Restart').disabled).toBe(false)

    typePrompt('a'.repeat(PROMPT_MAX_BYTES + 1))
    expect(button('Restart').disabled).toBe(true)
    expect(screen.getByText('Restart needs: a prompt of 16 KiB or less.')).toBeTruthy()
    expect(screen.getByText('Prompt exceeds the 16 KiB size limit (16385 bytes); shorten it.')).toBeTruthy()
    expect(screen.queryByText(/must fit in 16 KiB/)).toBeNull()
  })

  /** A start from a prepare that names no brief size, by the button that sends it. */
  const NO_BRIEF_SIZE_CASES: { name: string; needs: string; prepared: SwitchPrepare; startAnyway: boolean }[] = [
    { name: 'Restart', needs: 'Restart needs: a prompt of 16 KiB or less.', prepared: PREPARED, startAnyway: false },
    {
      name: 'Start anyway (uncertain)',
      needs: 'Start anyway needs: a prompt of 16 KiB or less.',
      prepared: { ...PREPARED, state: 'uncertain', reasons: ['run-not-terminal'] },
      startAnyway: true,
    },
  ]

  it.each(NO_BRIEF_SIZE_CASES)(
    "without the brief size, holds $name by the 16 KiB cap alone and leaves the brief to the shell's prompt-too-large",
    async ({ name, needs, prepared, startAnyway }) => {
      expect(prepared.briefBytes).toBeUndefined()
      const tooLarge = { code: 'prompt-too-large', message: 'the startup brief and the prompt exceed the cap' }
      const calls = await ready((cmd) => {
        if (cmd === 'switch_prepare') return prepared
        if (cmd === 'switch_restart') return Promise.reject(tooLarge)
        return null
      })
      await prepare()

      // One byte over the cap: held, and by the cap alone.
      typePrompt('a'.repeat(PROMPT_MAX_BYTES + 1))
      expect(button(name).disabled).toBe(true)
      expect(screen.getByText(needs)).toBeTruthy()
      expect(screen.queryByText(/fits in 16 KiB with the startup brief/)).toBeNull()

      // Exactly the cap: any brief at all would take the two past it, but
      // with no size to check against nothing on this side holds the start.
      const fullPrompt = 'a'.repeat(PROMPT_MAX_BYTES)
      typePrompt(fullPrompt)
      expect(button(name).disabled).toBe(false)
      expect(screen.queryByText(/needs: .*16 KiB/)).toBeNull()
      expect(screen.queryByText(/must fit in 16 KiB/)).toBeNull()

      fireEvent.click(button(name))

      // The shell's own check is the authority: the restart is sent, and
      // its refusal is what the section shows.
      const alert = await within(region('Model switch')).findByRole('alert')
      expect(alert.textContent).toBe(
        'prompt-too-large: The startup brief and your prompt together exceed 16 KiB. Write a shorter prompt.',
      )
      expect(switchCalls(calls, 'switch_restart')).toEqual([
        expect.objectContaining({ checkpointId: 'cp-1', prompt: fullPrompt, startAnyway }),
      ])
      expect(badge()).toBe('idle')
    },
  )
})

/** Every new switch error code, the step that can return it, and the message the section shows for it. */
const ERROR_CASES: { code: ShellError['code']; step: 'prepare' | 'restart'; sentence: string }[] = [
  { code: 'run-active', step: 'prepare', sentence: 'Another run or switch step is in progress. Wait for it to end, then try again.' },
  { code: 'no-run-to-switch', step: 'prepare', sentence: 'There is no run to switch from in this workspace. Start a run first.' },
  { code: 'checkpoint-unknown', step: 'restart', sentence: 'This checkpoint is no longer stored. Prepare the switch again.' },
  { code: 'checkpoint-store-unavailable', step: 'prepare', sentence: 'The checkpoint store could not be read or written. Try again.' },
  {
    code: 'checkpoint-unverified',
    step: 'restart',
    sentence: 'This checkpoint failed its integrity check. Do not start from it: it needs human review.',
  },
  { code: 'checkpoint-malformed', step: 'restart', sentence: 'This checkpoint cannot be read by this version. Prepare the switch again.' },
  { code: 'project-mismatch', step: 'restart', sentence: 'The active workspace is not the project this checkpoint was taken in.' },
  {
    code: 'inventory-unavailable',
    step: 'prepare',
    sentence: 'The workspace could not be inventoried. Check that the folder is readable, then try again.',
  },
  {
    code: 'prompt-too-large',
    step: 'restart',
    sentence: 'The startup brief and your prompt together exceed 16 KiB. Write a shorter prompt.',
  },
]

describe('SwitchSection errors', () => {
  it.each(ERROR_CASES)('maps $code from $step to its message', async ({ code, step, sentence }) => {
    const error = { code, message: `backend text for ${code}` } as ShellError
    await ready((cmd) => {
      if (cmd === 'switch_prepare') return step === 'prepare' ? Promise.reject(error) : PREPARED
      if (cmd === 'switch_restart') return Promise.reject(error)
      return null
    })
    fireEvent.click(button('Prepare switch'))
    if (step === 'restart') {
      await screen.findByRole('region', { name: 'Switch preview' })
      restartWith('Restart')
    }

    const alert = await within(region('Model switch')).findByRole('alert')

    expect(alert.textContent).toBe(`${code}: ${sentence}`)
    expect(badge()).toBe('idle')
  })

  it('holds every start from a checkpoint that failed its integrity check', async () => {
    await ready((cmd) => {
      if (cmd === 'switch_prepare') return PREPARED
      if (cmd === 'switch_restart') return Promise.reject({ code: 'checkpoint-unverified', message: 'digest mismatch' })
      return null
    })
    await prepare()
    restartWith('Restart')
    await within(region('Model switch')).findByRole('alert')

    expect(button('Restart').disabled).toBe(true)
    expect(screen.queryByRole('button', { name: 'Start anyway (uncertain)' })).toBeNull()
    expect(screen.getByText('Restart needs: a new checkpoint.')).toBeTruthy()
    expect(button('Prepare switch').disabled).toBe(false)
  })

  it('names the outcome a concluded switch already came to and offers no start from it', async () => {
    const uncertain: SwitchPrepare = { ...PREPARED, state: 'uncertain', reasons: ['run-not-terminal'] }
    const concluded = {
      code: 'checkpoint-concluded',
      message: 'the switch has already concluded',
      detail: { outcome: 'claimed' },
    }
    await ready((cmd) => {
      if (cmd === 'switch_prepare') return uncertain
      if (cmd === 'switch_restart') return Promise.reject(concluded)
      return null
    })
    await prepare()
    expect(button('Start anyway (uncertain)').disabled).toBe(true)

    restartWith('Start anyway (uncertain)')

    const alert = await within(region('Model switch')).findByRole('alert')
    expect(alert.textContent).toBe(
      'checkpoint-concluded: This switch already ended (claimed). Prepare a new switch to continue.',
    )
    expect(button('Restart').disabled).toBe(true)
    expect(screen.queryByRole('button', { name: 'Start anyway (uncertain)' })).toBeNull()
    expect(screen.getByText('Restart needs: a new checkpoint.')).toBeTruthy()
    expect(button('Prepare switch').disabled).toBe(false)
  })

  it('says a concluded switch ended without naming an outcome the shell did not send', async () => {
    await ready((cmd) => {
      if (cmd === 'switch_prepare') return PREPARED
      if (cmd === 'switch_cancel') {
        return Promise.reject({ code: 'checkpoint-concluded', message: 'the switch has already concluded' })
      }
      return null
    })
    await prepare()

    fireEvent.click(button('Cancel switch'))

    const alert = await within(region('Model switch')).findByRole('alert')
    expect(alert.textContent).toBe('checkpoint-concluded: This switch already ended. Prepare a new switch to continue.')
    expect(button('Restart').disabled).toBe(true)
    expect(screen.getByText('Restart needs: a new checkpoint.')).toBeTruthy()
  })

  it('shows a code without a message of its own as the shell sent it', async () => {
    await ready((cmd) =>
      cmd === 'switch_prepare' ? Promise.reject({ code: 'unknown-adapter', message: 'the requested adapter is not recognized' }) : null,
    )
    fireEvent.click(button('Prepare switch'))

    const alert = await within(region('Model switch')).findByRole('alert')

    expect(alert.textContent).toBe('unknown-adapter: the requested adapter is not recognized')
  })
})

describe('SwitchSection interrupted switches (VP-S17 switch row)', () => {
  /** What the outcome line says for a restart answered with `result`, after Restart on a prepared checkpoint. */
  async function outcomeLineFor(result: SwitchRestart['result']): Promise<string> {
    await ready((cmd) => (cmd === 'switch_prepare' ? PREPARED : cmd === 'switch_restart' ? restartAnswer(result) : null))
    await prepare()
    restartWith('Restart')
    const outcome = await screen.findByRole('region', { name: 'Switch outcome' })
    return within(outcome).getByLabelText('Outcome').textContent ?? ''
  }

  const FAILURE: ShellError = { code: 'unapproved', message: 'no approval is on record' }

  it.each([
    [{ kind: 'started', outcome: 'claimed', process: 9 } as const, true],
    [{ kind: 'started', outcome: 'uncertain', process: 9 } as const, false],
    [{ kind: 'started', outcome: 'aborted', process: 9 } as const, false],
    [{ kind: 'spawn-failed', outcome: 'uncertain', error: FAILURE } as const, false],
  ])('reads %j as switched only when the outcome is claimed', async (result, switched) => {
    const line = await outcomeLineFor(result)

    expect(/switched/i.test(line)).toBe(switched)
    expect(line.startsWith(`Outcome: ${result.outcome} — `)).toBe(true)
  })

  it('holds a restart of a checkpoint a restart may already have started: its reason, Restart held, start-anyway and cancel offered', async () => {
    const answer = restartAnswer({ kind: 'needs-review' }, { reasons: ['previously-started'] })
    const calls = await ready((cmd) => (cmd === 'switch_prepare' ? PREPARED : cmd === 'switch_restart' ? answer : null))
    await prepare()

    restartWith('Restart')

    const review = await screen.findByRole('region', { name: 'Restart review' })
    expect(review.textContent).toContain('Not started: the restart plan is uncertain.')
    expect(within(review).getByRole('list', { name: 'Uncertain reasons' }).textContent).toBe(
      'previously-started: A restart of this checkpoint may already have started its target, so another start could run it twice.',
    )
    expect(screen.queryByRole('region', { name: 'Switch outcome' })).toBeNull()
    expect(button('Restart').disabled).toBe(true)
    expect(button('Start anyway (uncertain)').disabled).toBe(false)
    expect(button('Cancel switch').disabled).toBe(false)
    expect(switchCalls(calls, 'switch_restart').map((args) => args.startAnyway)).toEqual([false])
  })

  it('reads a cancel the shell recorded uncertain as uncertain, never as nothing started or switched', async () => {
    const cancelled: SwitchCancel = { ...CANCELLED, outcome: 'uncertain' }
    await ready((cmd) => (cmd === 'switch_prepare' ? PREPARED : cmd === 'switch_cancel' ? cancelled : null))
    await prepare()

    fireEvent.click(button('Cancel switch'))

    const outcome = await screen.findByRole('region', { name: 'Switch outcome' })
    const line = within(outcome).getByLabelText('Outcome')
    expect(line.querySelector('strong')?.textContent).toBe('uncertain')
    expect(line.textContent).toBe(
      'Outcome: uncertain — the switch was cancelled, but an earlier restart may already have started its target. Review the workspace before relying on it.',
    )
    expect(line.textContent).not.toMatch(/nothing was started/i)
    expect(line.textContent).not.toMatch(/switched/i)
  })
})

describe('SwitchSection pending list', () => {
  const PENDING_PREPARED: SwitchPendingRow = {
    kind: 'readable',
    checkpointId: 'checkpoint-1795770799-0',
    createdUnixSeconds: 1795770799,
    outgoingAdapter: 'claude-code',
    targetAdapter: 'stream-json-cli',
    state: 'prepared',
    reasons: [],
    started: false,
  }
  const PENDING_STARTED: SwitchPendingRow = {
    ...PENDING_PREPARED,
    checkpointId: 'checkpoint-1795770700-1',
    createdUnixSeconds: 1795770700,
    state: 'uncertain',
    reasons: ['previously-started'],
    started: true,
  }
  const PENDING_UNREADABLE: SwitchPendingRow = {
    kind: 'unreadable',
    checkpointId: 'checkpoint-5-1',
    code: 'checkpoint-unverified',
    cancellable: true,
  }

  function pendingList(...switches: SwitchPendingRow[]): SwitchPending {
    return { schema: 'omnifrons.switch-pending/1', switches }
  }

  /** A deferred answer the test settles when it chooses. */
  function held<T>(): { promise: Promise<T>; resolve: (value: T) => void; reject: (error: unknown) => void } {
    let resolve!: (value: T) => void
    let reject!: (error: unknown) => void
    const promise = new Promise<T>((done, fail) => {
      resolve = done
      reject = fail
    })
    return { promise, resolve, reject }
  }

  /** The pending list's rows, once the list is shown. */
  async function rows(): Promise<HTMLElement[]> {
    const list = await screen.findByRole('list', { name: 'Pending switches' })
    return within(list).getAllByRole('listitem')
  }

  it('loads the list once on mount and shows a prepared row, a started row with its interrupted note, and an unreadable row', async () => {
    const calls = await ready((cmd) =>
      cmd === 'switch_list_pending' ? pendingList(PENDING_PREPARED, PENDING_STARTED, PENDING_UNREADABLE) : null,
    )

    const [prepared, started, unreadable] = await rows()

    expect(switchCalls(calls, 'switch_list_pending')).toEqual([{}])
    expect(prepared.textContent).toContain('2026-11-27 09:13 UTC')
    expect(prepared.textContent).toContain('claude-code')
    expect(prepared.textContent).toContain('stream-json-cli')
    expect(prepared.querySelector('strong')?.textContent).toBe('prepared')
    expect(prepared.textContent).not.toContain('interrupted')
    expect(started.querySelector('strong')?.textContent).toBe('uncertain')
    expect(started.textContent).toContain(
      'An earlier restart was interrupted: its target may already have started, so a restart can only be uncertain.',
    )
    expect(unreadable.textContent).toContain('checkpoint-5-1')
    expect(unreadable.textContent).toContain(
      'checkpoint-unverified: This checkpoint failed its integrity check. Do not start from it: it needs human review.',
    )
  })

  it('resumes a prepared row into the open switch: Restart sends its checkpoint id once the picker names its target adapter', async () => {
    const calls = await ready((cmd) => {
      if (cmd === 'switch_list_pending') return pendingList(PENDING_PREPARED)
      if (cmd === 'switch_restart') return restartAnswer({ kind: 'started', outcome: 'claimed', process: 9 })
      return null
    })
    await selectOption('Adapter', 'claude-code')
    await rows()

    fireEvent.click(button('Resume switch checkpoint-1795770799-0'))

    const preview = await screen.findByRole('region', { name: 'Switch preview' })
    expect(preview.textContent).toContain('Target: stream-json-cli')
    expect(within(preview).getByLabelText('Checkpoint state').textContent).toBe(
      'Checkpoint: prepared — every condition was proven.',
    )
    // The listing carries no sealed switch check: none is shown, and none is invented.
    expect(within(preview).queryByLabelText('Checkpoint switch check')).toBeNull()
    expect(within(preview).queryByLabelText('Definition reference')).toBeNull()
    fireEvent.change(screen.getByLabelText('Prompt to continue with'), { target: { value: 'carry on' } })
    expect(button('Restart').disabled).toBe(true)
    expect(screen.getByText('Restart needs: the adapter set to stream-json-cli.')).toBeTruthy()

    await selectOption('Adapter', 'stream-json-cli')
    fireEvent.click(button('Restart'))

    await screen.findByRole('region', { name: 'Switch outcome' })
    const sent = switchCalls(calls, 'switch_restart')
    expect(sent).toHaveLength(1)
    expect(sent[0]).toMatchObject({
      checkpointId: 'checkpoint-1795770799-0',
      prompt: 'carry on',
      approval: '42',
      startAnyway: false,
    })
  })

  it('resumes a started row as uncertain: Restart is held, its reason is shown and start-anyway sends startAnyway', async () => {
    const calls = await ready((cmd) => {
      if (cmd === 'switch_list_pending') return pendingList(PENDING_STARTED)
      if (cmd === 'switch_restart') return restartAnswer({ kind: 'started', outcome: 'uncertain', process: 9 })
      return null
    })
    await rows()

    fireEvent.click(button('Resume switch checkpoint-1795770700-1'))

    const preview = await screen.findByRole('region', { name: 'Switch preview' })
    expect(within(preview).getByLabelText('Checkpoint state').textContent).toBe(
      'Checkpoint: uncertain — not every condition could be proven:',
    )
    expect(within(preview).getByRole('list', { name: 'Uncertain reasons' }).textContent).toContain('previously-started')
    fireEvent.change(screen.getByLabelText('Prompt to continue with'), { target: { value: 'carry on' } })
    expect(button('Restart').disabled).toBe(true)
    fireEvent.click(button('Start anyway (uncertain)'))

    const outcome = await screen.findByRole('region', { name: 'Switch outcome' })
    expect(within(outcome).getByLabelText('Outcome').querySelector('strong')?.textContent).toBe('uncertain')
    const sent = switchCalls(calls, 'switch_restart')
    expect(sent).toHaveLength(1)
    expect(sent[0]).toMatchObject({ checkpointId: 'checkpoint-1795770700-1', startAnyway: true })
  })

  it('holds a resumed prepared row whose restart needs review, then starts it anyway', async () => {
    let restarts = 0
    const calls = await ready((cmd) => {
      if (cmd === 'switch_list_pending') return pendingList(PENDING_PREPARED)
      if (cmd === 'switch_restart') {
        restarts += 1
        return restarts === 1 ? NEEDS_REVIEW : restartAnswer({ kind: 'started', outcome: 'uncertain', process: 9 })
      }
      return null
    })
    await rows()
    fireEvent.click(button('Resume switch checkpoint-1795770799-0'))
    await screen.findByRole('region', { name: 'Switch preview' })

    restartWith('Restart')

    const review = await screen.findByRole('region', { name: 'Restart review' })
    expect(review.textContent).toContain('Not started: the restart plan is uncertain.')
    expect(button('Restart').disabled).toBe(true)
    fireEvent.click(button('Start anyway (uncertain)'))
    await screen.findByRole('region', { name: 'Switch outcome' })
    expect(switchCalls(calls, 'switch_restart').map((args) => args.startAnyway)).toEqual([false, true])
  })

  it('cancels a listed row directly with its id, shows the outcome and reloads the list', async () => {
    let lists = 0
    const calls = await ready((cmd) => {
      if (cmd === 'switch_list_pending') {
        lists += 1
        return lists === 1 ? pendingList(PENDING_PREPARED, PENDING_STARTED) : pendingList(PENDING_STARTED)
      }
      if (cmd === 'switch_cancel') {
        return { schema: 'omnifrons.switch-cancel/1', checkpointId: 'checkpoint-1795770799-0', outcome: 'aborted' }
      }
      return null
    })
    expect(await rows()).toHaveLength(2)

    fireEvent.click(button('Cancel pending switch checkpoint-1795770799-0'))

    const outcome = await screen.findByRole('region', { name: 'Switch outcome' })
    expect(within(outcome).getByLabelText('Outcome').textContent).toBe(
      'Outcome: aborted — the switch was cancelled; nothing was started.',
    )
    expect(switchCalls(calls, 'switch_cancel')).toEqual([{ checkpointId: 'checkpoint-1795770799-0' }])
    await waitFor(async () => {
      expect(await rows()).toHaveLength(1)
    })
    expect(switchCalls(calls, 'switch_list_pending')).toHaveLength(2)
    expect(screen.queryByRole('region', { name: 'Switch preview' })).toBeNull()
  })

  it('offers an unreadable row Cancel only, never Resume or Restart, and cancels it by id', async () => {
    const calls = await ready((cmd) => {
      if (cmd === 'switch_list_pending') return pendingList(PENDING_UNREADABLE)
      if (cmd === 'switch_cancel') {
        return { schema: 'omnifrons.switch-cancel/1', checkpointId: 'checkpoint-5-1', outcome: 'aborted' }
      }
      return null
    })
    const [row] = await rows()

    expect(within(row).queryByRole('button', { name: /resume/i })).toBeNull()
    expect(within(row).queryByRole('button', { name: /restart/i })).toBeNull()
    expect(within(row).getAllByRole('button').map((item) => item.textContent)).toEqual(['Cancel'])
    fireEvent.click(button('Cancel pending switch checkpoint-5-1'))

    await screen.findByRole('region', { name: 'Switch outcome' })
    expect(switchCalls(calls, 'switch_cancel')).toEqual([{ checkpointId: 'checkpoint-5-1' }])
    expect(switchCalls(calls, 'switch_restart')).toEqual([])
  })

  it('keeps Cancel on a malformed or unverified row: a cancel concludes either', async () => {
    const malformed: SwitchPendingRow = { ...PENDING_UNREADABLE, checkpointId: 'checkpoint-6-0', code: 'checkpoint-malformed' }
    await ready((cmd) => (cmd === 'switch_list_pending' ? pendingList(PENDING_UNREADABLE, malformed) : null))

    const [unverified, cannotRead] = await rows()

    expect(within(unverified).getByRole('button', { name: 'Cancel pending switch checkpoint-5-1' })).toBeTruthy()
    expect(within(cannotRead).getByRole('button', { name: 'Cancel pending switch checkpoint-6-0' })).toBeTruthy()
  })

  it('offers a store-unavailable row whose text could not be loaded both Cancel and Retry: a cancel never reads the text', async () => {
    const textUnavailable: SwitchPendingRow = {
      kind: 'unreadable',
      checkpointId: 'checkpoint-8-0',
      code: 'checkpoint-store-unavailable',
      cancellable: true,
    }
    const calls = await ready((cmd) => {
      if (cmd === 'switch_list_pending') return pendingList(textUnavailable)
      if (cmd === 'switch_cancel') {
        return { schema: 'omnifrons.switch-cancel/1', checkpointId: 'checkpoint-8-0', outcome: 'aborted' }
      }
      return null
    })
    const [row] = await rows()

    expect(within(row).getAllByRole('button').map((item) => item.textContent)).toEqual(['Cancel', 'Retry'])
    fireEvent.click(button('Cancel pending switch checkpoint-8-0'))

    await screen.findByRole('region', { name: 'Switch outcome' })
    expect(switchCalls(calls, 'switch_cancel')).toEqual([{ checkpointId: 'checkpoint-8-0' }])
  })

  it('offers a store-unavailable row whose outcome or mark could not be read no Cancel, since it cannot succeed, but a way to list again', async () => {
    const unavailable: SwitchPendingRow = {
      kind: 'unreadable',
      checkpointId: 'checkpoint-7-0',
      code: 'checkpoint-store-unavailable',
      cancellable: false,
    }
    let lists = 0
    const calls = await ready((cmd) => {
      if (cmd === 'switch_list_pending') {
        lists += 1
        return lists === 1 ? pendingList(unavailable) : pendingList(PENDING_PREPARED)
      }
      return null
    })
    const [row] = await rows()

    expect(row.textContent).toContain(
      'checkpoint-7-0: checkpoint-store-unavailable: The checkpoint store could not be read or written. Try again.',
    )
    expect(screen.queryByRole('button', { name: /^Cancel pending switch/ })).toBeNull()
    expect(within(row).queryByRole('button', { name: /resume/i })).toBeNull()
    expect(within(row).getAllByRole('button').map((item) => item.textContent)).toEqual(['Retry'])

    fireEvent.click(button('Retry listing pending switches for checkpoint-7-0'))

    await screen.findByRole('button', { name: 'Resume switch checkpoint-1795770799-0' })
    expect(switchCalls(calls, 'switch_list_pending')).toEqual([{}, {}])
    expect(switchCalls(calls, 'switch_cancel')).toEqual([])
  })

  it('closes on a concluded answer to a row cancel and reloads the list', async () => {
    let lists = 0
    await ready((cmd) => {
      if (cmd === 'switch_list_pending') {
        lists += 1
        return lists === 1 ? pendingList(PENDING_PREPARED) : pendingList()
      }
      if (cmd === 'switch_cancel') {
        return Promise.reject({
          code: 'checkpoint-concluded',
          message: 'this switch already ended',
          detail: { outcome: 'claimed' },
        })
      }
      return null
    })
    await rows()

    fireEvent.click(button('Cancel pending switch checkpoint-1795770799-0'))

    expect((await screen.findByRole('alert')).textContent).toBe(
      'checkpoint-concluded: This switch already ended (claimed). Prepare a new switch to continue.',
    )
    await waitFor(() => {
      expect(screen.queryByRole('list', { name: 'Pending switches' })).toBeNull()
    })
    expect(lists).toBe(2)
  })

  it.each([
    ['a restart', 'started'],
    ['a cancel', 'cancelled'],
  ])('reloads the list after %s concludes the open switch', async (_name, how) => {
    let lists = 0
    const calls = await ready((cmd) => {
      if (cmd === 'switch_list_pending') {
        lists += 1
        return pendingList()
      }
      if (cmd === 'switch_prepare') return PREPARED
      if (cmd === 'switch_restart') return restartAnswer({ kind: 'started', outcome: 'claimed', process: 9 })
      if (cmd === 'switch_cancel') return CANCELLED
      return null
    })
    await waitFor(() => expect(lists).toBe(1))
    await prepare()
    expect(lists).toBe(1)

    if (how === 'started') restartWith('Restart')
    else fireEvent.click(button('Cancel switch'))

    await screen.findByRole('region', { name: 'Switch outcome' })
    await waitFor(() => expect(lists).toBe(2))
    expect(switchCalls(calls, 'switch_list_pending')).toEqual([{}, {}])
  })

  it('marks a failed listing with its line and never blocks preparing a switch', async () => {
    await ready((cmd) => {
      if (cmd === 'switch_list_pending') {
        return Promise.reject({ code: 'checkpoint-store-unavailable', message: 'the store could not be read' })
      }
      if (cmd === 'switch_prepare') return PREPARED
      return null
    })

    const line = await screen.findByLabelText('Pending switches error')

    expect(line.textContent).toBe(
      'Could not list the pending switches. checkpoint-store-unavailable: The checkpoint store could not be read or written. Try again. Retry',
    )
    expect(screen.queryByRole('list', { name: 'Pending switches' })).toBeNull()
    expect(button('Prepare switch').disabled).toBe(false)
    const preview = await prepare()
    expect(preview.textContent).toContain('Target: stream-json-cli')
  })

  const LIST_FAILURE = { code: 'checkpoint-store-unavailable', message: 'the store could not be read' }

  function retryButton(): HTMLButtonElement {
    return button('Retry listing pending switches')
  }

  it('reads the list again on Retry after a failed listing, removes the error line and shows the rows', async () => {
    let lists = 0
    const calls = await ready((cmd) => {
      if (cmd === 'switch_list_pending') {
        lists += 1
        return lists === 1 ? Promise.reject(LIST_FAILURE) : pendingList(PENDING_PREPARED)
      }
      return null
    })
    await screen.findByLabelText('Pending switches error')
    expect(screen.queryByRole('list', { name: 'Pending switches' })).toBeNull()

    fireEvent.click(retryButton())

    expect(await rows()).toHaveLength(1)
    await waitFor(() => {
      expect(screen.queryByLabelText('Pending switches error')).toBeNull()
    })
    expect(screen.queryByRole('button', { name: 'Retry listing pending switches' })).toBeNull()
    expect(switchCalls(calls, 'switch_list_pending')).toEqual([{}, {}])
  })

  it('keeps the error line and Retry when the retry fails too', async () => {
    const calls = await ready((cmd) =>
      cmd === 'switch_list_pending' ? Promise.reject(LIST_FAILURE) : null,
    )
    await screen.findByLabelText('Pending switches error')

    fireEvent.click(retryButton())

    await waitFor(() => {
      expect(switchCalls(calls, 'switch_list_pending')).toHaveLength(2)
    })
    expect(await screen.findByLabelText('Pending switches error')).toBeTruthy()
    expect(retryButton().disabled).toBe(false)
  })

  it('disables Retry while a step runs and sends no second listing from it', async () => {
    const prepared = held<SwitchPrepare>()
    const calls = await ready((cmd) => {
      if (cmd === 'switch_list_pending') return Promise.reject(LIST_FAILURE)
      if (cmd === 'switch_prepare') return prepared.promise
      return null
    })
    await screen.findByLabelText('Pending switches error')

    fireEvent.click(button('Prepare switch'))
    await screen.findByText('preparing the switch')

    expect(retryButton().disabled).toBe(true)
    fireEvent.click(retryButton())
    expect(switchCalls(calls, 'switch_list_pending')).toHaveLength(1)
    await act(async () => {
      prepared.resolve(PREPARED)
      await prepared.promise
    })
    await screen.findByRole('region', { name: 'Switch preview' })
    expect(retryButton().disabled).toBe(false)
  })

  it('clears the earlier rows when the reload after a row cancel fails, leaving only the error line and Retry', async () => {
    let lists = 0
    await ready((cmd) => {
      if (cmd === 'switch_list_pending') {
        lists += 1
        return lists === 1 ? pendingList(PENDING_PREPARED, PENDING_STARTED) : Promise.reject(LIST_FAILURE)
      }
      if (cmd === 'switch_cancel') {
        return { schema: 'omnifrons.switch-cancel/1', checkpointId: 'checkpoint-1795770799-0', outcome: 'aborted' }
      }
      return null
    })
    expect(await rows()).toHaveLength(2)

    fireEvent.click(button('Cancel pending switch checkpoint-1795770799-0'))

    await screen.findByLabelText('Pending switches error')
    expect(screen.queryByRole('list', { name: 'Pending switches' })).toBeNull()
    expect(screen.queryByRole('button', { name: /^(Resume|Cancel pending) switch/ })).toBeNull()
    expect(retryButton().disabled).toBe(false)
  })

  it('treats an answer that is not a listing as a failed one: the rows are cleared and Retry is offered', async () => {
    let lists = 0
    await ready((cmd) => {
      if (cmd === 'switch_list_pending') {
        lists += 1
        return lists === 1 ? pendingList(PENDING_PREPARED) : { schema: 'omnifrons.switch-pending/1' }
      }
      if (cmd === 'switch_prepare') return PREPARED
      if (cmd === 'switch_cancel') return CANCELLED
      return null
    })
    await rows()
    await prepare()
    fireEvent.click(button('Cancel switch'))

    await screen.findByLabelText('Pending switches error')
    expect(screen.queryByRole('list', { name: 'Pending switches' })).toBeNull()
    expect(retryButton()).toBeTruthy()
  })

  it('never lets an older listing answer replace a newer one across a retry', async () => {
    const first = held<SwitchPending>()
    const second = held<SwitchPending>()
    let lists = 0
    await ready((cmd) => {
      if (cmd === 'switch_list_pending') {
        lists += 1
        if (lists === 1) return Promise.reject(LIST_FAILURE)
        return lists === 2 ? first.promise : second.promise
      }
      return null
    })
    await screen.findByLabelText('Pending switches error')
    fireEvent.click(retryButton())
    await waitFor(() => expect(lists).toBe(2))
    fireEvent.click(retryButton())
    await waitFor(() => expect(lists).toBe(3))

    await act(async () => {
      second.resolve(pendingList(PENDING_STARTED))
      await second.promise
    })
    expect(await rows()).toHaveLength(1)
    await act(async () => {
      first.resolve(pendingList(PENDING_PREPARED, PENDING_UNREADABLE))
      await first.promise
    })

    const [only] = await rows()
    expect(only.textContent).toContain('uncertain')
    expect(screen.getByRole('list', { name: 'Pending switches' }).children).toHaveLength(1)
  })

  it('labels a resumed row as resumed, and a fresh Prepare never, even when its answer carries no switch check', async () => {
    const withoutCheck: Partial<SwitchPrepare> = { ...PREPARED }
    delete withoutCheck.switchCheck
    await ready((cmd) => {
      if (cmd === 'switch_list_pending') return pendingList(PENDING_PREPARED)
      if (cmd === 'switch_prepare') return withoutCheck
      if (cmd === 'switch_cancel') return CANCELLED
      return null
    })
    await rows()

    fireEvent.click(button('Resume switch checkpoint-1795770799-0'))
    const resumed = await screen.findByRole('region', { name: 'Switch preview' })
    expect(resumed.textContent).toContain('Resumed from the pending list')
    fireEvent.click(button('Cancel switch'))
    await screen.findByRole('region', { name: 'Switch outcome' })

    const preview = await prepare()

    expect(preview.textContent).not.toContain('Resumed from the pending list')
    expect(within(preview).queryByLabelText('Checkpoint switch check')).toBeNull()
  })

  it('never lets an older listing answer replace a newer one', async () => {
    const first = held<SwitchPending>()
    let lists = 0
    await ready((cmd) => {
      if (cmd === 'switch_list_pending') {
        lists += 1
        return lists === 1 ? first.promise : pendingList(PENDING_STARTED)
      }
      if (cmd === 'switch_prepare') return PREPARED
      if (cmd === 'switch_cancel') return CANCELLED
      return null
    })
    await prepare()
    fireEvent.click(button('Cancel switch'))
    await screen.findByRole('region', { name: 'Switch outcome' })
    expect(await rows()).toHaveLength(1)

    await act(async () => {
      first.resolve(pendingList(PENDING_PREPARED, PENDING_UNREADABLE))
      await first.promise
    })

    const [only] = await rows()
    expect(only.textContent).toContain('uncertain')
    expect(screen.getByRole('list', { name: 'Pending switches' }).children).toHaveLength(1)
  })

  it('ignores a listing answer that arrives after the section unmounted', async () => {
    const late = held<SwitchPending>()
    const errors = vi.spyOn(console, 'error').mockImplementation(() => {})
    await ready((cmd) => (cmd === 'switch_list_pending' ? late.promise : null))

    cleanup()
    await act(async () => {
      late.resolve(pendingList(PENDING_PREPARED))
      await late.promise
    })

    expect(errors).not.toHaveBeenCalled()
    expect(screen.queryByRole('list', { name: 'Pending switches' })).toBeNull()
    errors.mockRestore()
  })

  it('disables every row action while a step runs, and a second click sends nothing', async () => {
    const cancel = held<SwitchCancel>()
    const calls = await ready((cmd) => {
      if (cmd === 'switch_list_pending') return pendingList(PENDING_PREPARED, PENDING_UNREADABLE)
      if (cmd === 'switch_cancel') return cancel.promise
      return null
    })
    await rows()

    fireEvent.click(button('Cancel pending switch checkpoint-1795770799-0'))
    await screen.findByText('cancelling')

    expect(button('Resume switch checkpoint-1795770799-0').disabled).toBe(true)
    expect(button('Cancel pending switch checkpoint-1795770799-0').disabled).toBe(true)
    expect(button('Cancel pending switch checkpoint-5-1').disabled).toBe(true)
    fireEvent.click(button('Cancel pending switch checkpoint-5-1'))
    await act(async () => {
      cancel.resolve({ ...CANCELLED, checkpointId: 'checkpoint-1795770799-0' })
      await cancel.promise
    })
    await screen.findByRole('region', { name: 'Switch outcome' })
    expect(switchCalls(calls, 'switch_cancel')).toEqual([{ checkpointId: 'checkpoint-1795770799-0' }])
  })

  it('does not list the open switch twice, and holds Resume while a switch is open', async () => {
    const own: SwitchPendingRow = { ...PENDING_PREPARED, checkpointId: 'cp-1' }
    await ready((cmd) => {
      if (cmd === 'switch_list_pending') return pendingList(own, PENDING_STARTED)
      if (cmd === 'switch_prepare') return PREPARED
      return null
    })
    expect(await rows()).toHaveLength(2)

    await prepare()

    const remaining = await rows()
    expect(remaining).toHaveLength(1)
    expect(remaining[0].textContent).toContain('uncertain')
    expect(button('Resume switch checkpoint-1795770700-1').disabled).toBe(true)
    expect(screen.getByText('Resume needs: the open switch to be restarted or cancelled.')).toBeTruthy()
    expect(button('Cancel pending switch checkpoint-1795770700-1').disabled).toBe(false)
  })

  it('names the listed checkpoint a row cancel concluded, and leaves the open switch open', async () => {
    await ready((cmd) => {
      if (cmd === 'switch_list_pending') return pendingList(PENDING_STARTED)
      if (cmd === 'switch_prepare') return PREPARED
      if (cmd === 'switch_cancel') {
        return { schema: 'omnifrons.switch-cancel/1', checkpointId: 'checkpoint-1795770700-1', outcome: 'uncertain' }
      }
      return null
    })
    expect(await rows()).toHaveLength(1)
    await prepare()

    fireEvent.click(button('Cancel pending switch checkpoint-1795770700-1'))

    const outcome = await screen.findByRole('region', { name: 'Switch outcome' })
    expect(within(outcome).getByLabelText('Cancelled checkpoint').textContent).toBe(
      'Cancelled from the pending list: checkpoint-1795770700-1',
    )
    expect(screen.getByRole('region', { name: 'Switch preview' })).toBeTruthy()
  })

  it('still opens a fresh Prepare with its sealed switch-check line while rows are listed', async () => {
    await ready((cmd) => {
      if (cmd === 'switch_list_pending') return pendingList(PENDING_PREPARED)
      if (cmd === 'switch_prepare') return PREPARED
      return null
    })
    await rows()

    const preview = await prepare()

    const verdict = within(preview).getByLabelText('Checkpoint switch check')
    expect(verdict.querySelector('strong')?.textContent).toBe('reaches')
    expect(within(preview).getByLabelText('Definition reference').textContent).toBe(
      `definition AGENTS.md, sha256 ${'ab'.repeat(32)}`,
    )
  })
})

import { Channel } from '@tauri-apps/api/core'
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { afterEach, describe, expect, it } from 'vitest'

// The shell's IPC DTOs, as text: the closed sets this file mirrors are
// closed there, so the guard at the end of this file reads them from there
// (R1-002 / R1-011).
import DTO_SOURCE from '../../../src-tauri/src/ipc/dto.rs?raw'
// The rich-text DTOs (ADR-0002 remediation RM-1) live in their own module
// beside it, read the same way.
import RICH_TEXT_SOURCE from '../../../src-tauri/src/ipc/rich_text.rs?raw'

import {
  adaptersList,
  approvalsList,
  artifactApprove,
  artifactPublish,
  candidatesList,
  catalogRepair,
  catalogRepairPreview,
  definitionApply,
  definitionCreateApply,
  definitionCreateFields,
  definitionCreatePreview,
  definitionHosts,
  definitionPreview,
  definitionStatus,
  definitionSwitchCheck,
  definitionVerify,
  executableApprove,
  executablePickAndProbe,
  executableRevoke,
  guidanceApply,
  guidancePin,
  guidancePreview,
  guidanceRemove,
  guidanceRestore,
  guidanceSnapshots,
  guidanceStatus,
  harnessAttach,
  harnessKeptRun,
  harnessObserve,
  harnessSendInput,
  harnessSpawn,
  harnessStop,
  isShellError,
  misplacedList,
  misplacedRemedy,
  onApprovalsChanged,
  outboxStatus,
  publicationsList,
  recoveryApprove,
  recoveryList,
  switchCancel,
  switchListPending,
  switchPrepare,
  switchRestart,
  workspaceCurrent,
  workspacePick,
  wrongRootScan,
  wrongRootStatus,
  type ActAs,
  type AdapterDescriptor,
  type AgentEvent,
  type AgentPhaseTag,
  type RichAlignment,
  type RichBlock,
  type RichInline,
  type RichTarget,
  type Approval,
  type ApprovalStatus,
  type ArtifactApproval,
  type ArtifactState,
  type ArtifactStateFrame,
  type Availability,
  type ProviderReason,
  type Candidate,
  type CandidateState,
  type CatalogRepairPreview,
  type Evidence,
  type ExecutablePresence,
  type GuidanceAction,
  type GuidanceWriteRefusal,
  type GuidanceApplied,
  type GuidanceKind,
  type GuidancePreview,
  type GuidanceStatus,
  type HarnessFrame,
  type ManagedStatus,
  type OutboxReason,
  type OutboxState,
  type OutboxStatus,
  type PortableReference,
  type ProcessTerminalStateTag,
  type PromptChannel,
  type ProviderState,
  type Publication,
  type RecoveryEntry,
  type RefusalReason,
  type RepairRule,
  type ScopeMode,
  type ShellError,
  type ShellErrorCode,
  type MisplacedRemedy,
  type MisplacedRow,
  type OutputDiscipline,
  type Remedy,
  type RemedyDetail,
  type RemedyOutcome,
  type ScanSummary,
  type Snapshot,
  type TerminalActionKind,
  type TerminalInput,
  type TerminalKey,
  type TransportClass,
  type WorkAreaState,
  type WrongRootReason,
  type WrongRootStatus,
  type DefinitionAgent,
  type DefinitionApply,
  type DefinitionApplyOutcomeKind,
  type DefinitionAnswers,
  type DefinitionBlockMode,
  type DefinitionCreateApply,
  type DefinitionCreateApplyOutcomeKind,
  type DefinitionCreatePreview,
  type DefinitionCreatePreviewOutcomeKind,
  type DefinitionCreateRequest,
  type DefinitionField,
  type DefinitionFingerprintKind,
  type DefinitionNoticeKind,
  type DefinitionOperationTag,
  type DefinitionPlanRequest,
  type DefinitionPreview,
  type DefinitionPreviewOutcomeKind,
  type DefinitionAncestor,
  type DefinitionIdentityFile,
  type DefinitionParent,
  type DefinitionSkills,
  type DefinitionStatus,
  type DefinitionSwitchCheck,
  type DefinitionSwitchUncertainReason,
  type DefinitionSwitchVerdictKind,
  type DefinitionVerify,
  type DefinitionWarning,
  type DefinitionWarningCode,
  type SwitchCheckpointState,
  type SwitchConsistencyKind,
  type SwitchOutcome,
  type SwitchPrepare,
  type SwitchReason,
  type SwitchRestart,
  type SwitchRestartResultKind,
  type RootState,
} from './harness'

// The jsdom crypto polyfill is installed once for every test file by
// `testSupport/setup.ts` (`vite.config.ts`'s `test.setupFiles`).

afterEach(() => {
  clearMocks()
})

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

describe('harnessSpawn', () => {
  it('invokes harness_spawn with exactly the keys kind and onFrame, kind carrying rateHz/lines for a demo kind', async () => {
    let capturedArgs: Record<string, unknown> | undefined
    mockIPC((cmd, args) => {
      if (cmd === 'harness_spawn') {
        capturedArgs = args as Record<string, unknown>
        return 42
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const id = await harnessSpawn({ type: 'demo-lines', rateHz: 10, lines: 5 }, () => {})

    expect(id).toBe(42)
    expect(capturedArgs).toBeDefined()
    expect(Object.keys(capturedArgs!).sort()).toEqual(['kind', 'onFrame'])
    expect(capturedArgs!.kind).toEqual({ type: 'demo-lines', rateHz: 10, lines: 5 })
    for (const key of Object.keys(capturedArgs!)) {
      expect(key.toLowerCase()).not.toContain('path')
    }
    for (const key of Object.keys(capturedArgs!.kind as Record<string, unknown>)) {
      expect(key.toLowerCase()).not.toContain('path')
    }
  })

  it('invokes harness_spawn for the approved kind with exactly { kind: { type: "approved", approvalId }, onFrame } and no path-shaped key', async () => {
    let capturedArgs: Record<string, unknown> | undefined
    mockIPC((cmd, args) => {
      if (cmd === 'harness_spawn') {
        capturedArgs = args as Record<string, unknown>
        return 99
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const id = await harnessSpawn({ type: 'approved', approvalId: '42' }, () => {})

    expect(id).toBe(99)
    expect(capturedArgs).toBeDefined()
    expect(Object.keys(capturedArgs!).sort()).toEqual(['kind', 'onFrame'])
    expect(capturedArgs!.kind).toEqual({ type: 'approved', approvalId: '42' })
    expect(Object.keys(capturedArgs!.kind as Record<string, unknown>).sort()).toEqual([
      'approvalId',
      'type',
    ])
    for (const key of Object.keys(capturedArgs!)) {
      expect(key.toLowerCase()).not.toContain('path')
    }
  })

  it('delivers frames sent on the live Channel instance to the onFrame callback', async () => {
    // The mock handler in @tauri-apps/api/mocks calls the real `invoke`'s
    // args straight through with no serialization -- `args.onFrame` here
    // is the exact live Channel instance harnessSpawn constructed, not a
    // serialized placeholder. See harness.ts's module doc for the write-up.
    let channelRef: { onmessage: (frame: HarnessFrame) => void } | undefined
    mockIPC((cmd, args) => {
      if (cmd === 'harness_spawn') {
        channelRef = (args as Record<string, unknown>).onFrame as {
          onmessage: (frame: HarnessFrame) => void
        }
        return 7
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const received: HarnessFrame[] = []
    await harnessSpawn({ type: 'demo-lines', rateHz: 1, lines: 1 }, (frame) => {
      received.push(frame)
    })

    expect(channelRef).toBeDefined()
    const frame: HarnessFrame = {
      stream: 'stdout',
      body: { id: 7, seq: 0, droppedBefore: 0, continued: false, text: 'hi' },
    }
    channelRef!.onmessage(frame)

    expect(received).toEqual([frame])
  })

  it('delivers a text frame flagged continued (more of the same line follows) verbatim', async () => {
    let channelRef: { onmessage: (frame: HarnessFrame) => void } | undefined
    mockIPC((cmd, args) => {
      if (cmd === 'harness_spawn') {
        channelRef = (args as Record<string, unknown>).onFrame as {
          onmessage: (frame: HarnessFrame) => void
        }
        return 7
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const received: HarnessFrame[] = []
    await harnessSpawn({ type: 'demo-lines', rateHz: 1, lines: 1 }, (frame) => {
      received.push(frame)
    })

    const head: HarnessFrame = {
      stream: 'stdout',
      body: { id: 7, seq: 0, droppedBefore: 0, continued: true, text: 'first half of a ' },
    }
    const tail: HarnessFrame = {
      stream: 'stdout',
      body: { id: 7, seq: 1, droppedBefore: 0, continued: false, text: 'long line' },
    }
    channelRef!.onmessage(head)
    channelRef!.onmessage(tail)

    expect(received).toEqual([head, tail])
    expect(received[0]?.stream === 'stdout' && received[0].body.continued).toBe(true)
  })

  it('rejects with the ShellError payload when the command rejects', async () => {
    mockIPC((cmd) => {
      if (cmd === 'harness_spawn') {
        return Promise.reject({
          code: 'spawn-failed',
          message: 'failed to start the requested process',
        })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    await expect(
      harnessSpawn({ type: 'demo-lines', rateHz: 1, lines: 1 }, () => {}),
    ).rejects.toMatchObject({
      code: 'spawn-failed',
      message: 'failed to start the requested process',
    })
  })

  it('invokes harness_spawn for the adapter kind with exactly { kind: { type: "adapter", adapterId, approvalId, prompt }, onFrame } and no path-shaped key', async () => {
    let capturedArgs: Record<string, unknown> | undefined
    mockIPC((cmd, args) => {
      if (cmd === 'harness_spawn') {
        capturedArgs = args as Record<string, unknown>
        return 123
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const id = await harnessSpawn(
      { type: 'adapter', adapterId: 'claude-code', approvalId: '42', prompt: 'do the thing' },
      () => {},
    )

    expect(id).toBe(123)
    expect(capturedArgs).toBeDefined()
    expect(Object.keys(capturedArgs!).sort()).toEqual(['kind', 'onFrame'])
    expect(capturedArgs!.kind).toEqual({
      type: 'adapter',
      adapterId: 'claude-code',
      approvalId: '42',
      prompt: 'do the thing',
    })
    expect(Object.keys(capturedArgs!.kind as Record<string, unknown>).sort()).toEqual([
      'adapterId',
      'approvalId',
      'prompt',
      'type',
    ])
    for (const key of Object.keys(capturedArgs!)) {
      expect(key.toLowerCase()).not.toContain('path')
    }
    for (const key of Object.keys(capturedArgs!.kind as Record<string, unknown>)) {
      expect(key.toLowerCase()).not.toContain('path')
    }
  })
})

describe('harnessStop', () => {
  it('invokes harness_stop with id and deadlineMs and returns the terminal state', async () => {
    mockIPC((cmd, args) => {
      if (cmd === 'harness_stop') {
        expect(args).toEqual({ id: 7, deadlineMs: 500 })
        return { state: 'killed', code: null }
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const result = await harnessStop(7, 500)

    expect(result).toEqual({ state: 'killed', code: null })
  })
})

/** Every token {@link TerminalKey} declares, in the order the panel lays its controls out (#187). */
const TERMINAL_KEYS = ['enter', 'escape', 'up', 'down', 'left', 'right'] as const

/**
 * Mocks `harness_send_input` with `answer`, recording the args object of
 * every call; any other command is a test error.
 */
function mockSendInput(answer: () => unknown): unknown[] {
  const calls: unknown[] = []
  mockIPC((cmd, args) => {
    if (cmd === 'harness_send_input') {
      calls.push(args)
      return answer()
    }
    throw new Error(`unexpected command: ${cmd}`)
  })
  return calls
}

describe('harnessSendInput (#187)', () => {
  it('invokes harness_send_input with exactly { id, input } for a line, the text unchanged, and resolves to undefined on the shell\'s null', async () => {
    const calls = mockSendInput(() => null)
    const input: TerminalInput = { kind: 'line', text: ' yes, trust this folder ' }

    await expect(harnessSendInput(7, input)).resolves.toBeUndefined()

    expect(calls).toEqual([{ id: 7, input: { kind: 'line', text: ' yes, trust this folder ' } }])
  })

  it.each(TERMINAL_KEYS)(
    'invokes harness_send_input with exactly { id, input: { kind: "key", key: "%s" } } and resolves to undefined',
    async (key) => {
      const calls = mockSendInput(() => null)

      await expect(harnessSendInput(7, { kind: 'key', key })).resolves.toBeUndefined()

      expect(calls).toEqual([{ id: 7, input: { kind: 'key', key } }])
    },
  )

  it('rejects with the existing unknown-process ShellError verbatim for an id the shell does not know', async () => {
    const error: ShellError = { code: 'unknown-process', message: 'no process with that id' }
    mockSendInput(() => Promise.reject(error))

    await expect(harnessSendInput(99, { kind: 'key', key: 'enter' })).rejects.toEqual(error)
  })
})

describe('ShellErrorCode terminal input codes (#187)', () => {
  it.each([
    ['input-unavailable', 'the run is not live in a terminal'],
    ['input-not-typeable', 'the line holds a character the terminal would interpret'],
    ['input-too-large', 'the line is over 1023 bytes'],
    ['input-write-failed', 'the write did not finish in time'],
  ] as const)(
    'harnessSendInput rejects with the typed %s ShellError verbatim, carrying no detail',
    async (code, message) => {
      const error: ShellError = { code, message }
      mockSendInput(() => Promise.reject(error))

      const rejected: unknown = await harnessSendInput(7, { kind: 'line', text: 'yes' }).catch(
        (reason: unknown) => reason,
      )

      expect(rejected).toEqual(error)
      expect(isShellError(rejected)).toBe(true)
      expect((rejected as ShellError).detail).toBeUndefined()
    },
  )
})

describe('harnessObserve', () => {
  it('invokes harness_observe with id and returns the status', async () => {
    mockIPC((cmd, args) => {
      if (cmd === 'harness_observe') {
        expect(args).toEqual({ id: 7 })
        return { status: 'running' }
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const result = await harnessObserve(7)

    expect(result).toEqual({ status: 'running' })
  })

  it('returns a terminal orphan-risk/uncertain status verbatim', async () => {
    mockIPC((cmd) => {
      if (cmd === 'harness_observe') {
        return { status: 'terminal', state: 'orphan-risk/uncertain', code: null }
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const result = await harnessObserve(7)

    expect(result).toEqual({ status: 'terminal', state: 'orphan-risk/uncertain', code: null })
  })
})

describe('the kept run (RM-4)', () => {
  const KEPT = {
    id: 7,
    runId: 'run-1-0-1',
    adapterId: 'claude-code',
    prompt: 'fix the bug',
    ended: false,
    kept: 2000,
    evictedFrames: 12,
    evictedDrops: 3,
  }

  it('harnessKeptRun invokes harness_kept_run with no arguments and returns the kept run, or null', async () => {
    const answers: unknown[] = [KEPT, null]
    const calls: unknown[] = []
    mockIPC((cmd, args) => {
      if (cmd === 'harness_kept_run') {
        calls.push(args)
        return answers.shift()
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    expect(await harnessKeptRun()).toEqual(KEPT)
    expect(await harnessKeptRun()).toBeNull()
    expect(calls).toEqual([{}, {}])
  })

  it('harnessAttach delivers the kept frames of the answer, then the live ones, and says what was replayed', async () => {
    const frame = (seq: number): HarnessFrame => ({
      stream: 'event',
      body: { id: 7, seq, droppedBefore: 0, kind: 'diagnostic', payload: { text: 'd' } },
    })
    let captured: Record<string, unknown> | undefined
    mockIPC((cmd, args) => {
      if (cmd === 'harness_attach') {
        captured = args as Record<string, unknown>
        // A live frame that beats the answer.
        ;(captured.onFrame as Channel<HarnessFrame>).onmessage(frame(14))
        return { frames: [frame(12), frame(13)], evictedFrames: 12, evictedDrops: 3 }
      }
      throw new Error(`unexpected command: ${cmd}`)
    })
    const seen: number[] = []

    const attached = await harnessAttach('run-1-0-1', (live) => seen.push(live.body.seq))

    expect(attached).toEqual({ replayed: 2, evictedFrames: 12, evictedDrops: 3 })
    expect(seen).toEqual([12, 13, 14])
    ;(captured!.onFrame as Channel<HarnessFrame>).onmessage(frame(15))
    expect(seen).toEqual([12, 13, 14, 15])
    expect(Object.keys(captured!).sort()).toEqual(['onFrame', 'runId'])
    expect(captured!.runId).toBe('run-1-0-1')
    expect(captured!.onFrame).toBeInstanceOf(Channel)
  })

  it('harnessAttach keeps a live terminal frame sent from inside the first delivery last', async () => {
    let live: Channel<HarnessFrame> | undefined
    mockIPC((_cmd, args) => {
      live = (args as { onFrame: Channel<HarnessFrame> }).onFrame
      const kept = (seq: number) => ({ stream: 'stdout', body: { id: 7, seq, droppedBefore: 0, text: 't' } })
      return { frames: [kept(0), kept(1)], evictedFrames: 0, evictedDrops: 0 }
    })
    const seen: string[] = []

    await harnessAttach('run-1-0-1', (frame) => {
      seen.push(`${frame.stream}-${frame.body.seq}`)
      if (seen.length === 1) {
        live!.onmessage({ stream: 'state', body: { id: 7, seq: 2, droppedBefore: 0, state: 'exited', code: 0 } })
      }
    })

    expect(seen).toEqual(['stdout-0', 'stdout-1', 'state-2'])
  })

  it('harnessAttach rejects with the typed run-not-kept ShellError verbatim', async () => {
    const error: ShellError = { code: 'run-not-kept', message: 'no kept run has that id' }
    mockIPC(() => Promise.reject(error))

    await expect(harnessAttach('run-9-9-9', () => {})).rejects.toEqual(error)
  })
})

describe('executablePickAndProbe', () => {
  it('invokes executable_pick_and_probe with no arguments and returns the probe result verbatim', async () => {
    mockIPC((cmd, args) => {
      if (cmd === 'executable_pick_and_probe') {
        expect(args).toEqual({})
        return { candidateId: 7, evidence: SAMPLE_EVIDENCE }
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const result = await executablePickAndProbe()

    expect(result).toEqual({ candidateId: 7, evidence: SAMPLE_EVIDENCE })
  })

  it('rejects with the ShellError payload when the command rejects', async () => {
    mockIPC((cmd) => {
      if (cmd === 'executable_pick_and_probe') {
        return Promise.reject({ code: 'no-candidate', message: 'no file was selected' })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    await expect(executablePickAndProbe()).rejects.toMatchObject({
      code: 'no-candidate',
      message: 'no file was selected',
    })
  })
})

describe('executableApprove', () => {
  it('invokes executable_approve with exactly { candidateId } and returns the approval', async () => {
    mockIPC((cmd, args) => {
      if (cmd === 'executable_approve') {
        expect(args).toEqual({ candidateId: 7 })
        return sampleApproval({ approvalId: '42' })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const result = await executableApprove(7)

    expect(result).toEqual(sampleApproval({ approvalId: '42' }))
  })
})

describe('executableRevoke', () => {
  it('invokes executable_revoke with exactly { approvalId } and resolves to undefined', async () => {
    let capturedArgs: Record<string, unknown> | undefined
    mockIPC((cmd, args) => {
      if (cmd === 'executable_revoke') {
        capturedArgs = args as Record<string, unknown>
        return null
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    await expect(executableRevoke('42')).resolves.toBeUndefined()
    expect(capturedArgs).toEqual({ approvalId: '42' })
  })
})

describe('onApprovalsChanged (#182)', () => {
  it('notifies after a successful approve and a successful revoke, never after a rejected one, and not after unsubscribing', async () => {
    let reject = false
    mockIPC((cmd) => {
      if (reject) return Promise.reject({ code: 'approval-store-unavailable', message: 'down' })
      if (cmd === 'executable_approve') return sampleApproval({ approvalId: '42' })
      if (cmd === 'executable_revoke') return null
      throw new Error(`unexpected command: ${cmd}`)
    })
    let notified = 0
    const unsubscribe = onApprovalsChanged(() => {
      notified += 1
    })

    await executableApprove(7)
    expect(notified).toBe(1)
    await executableRevoke('42')
    expect(notified).toBe(2)

    reject = true
    await expect(executableApprove(7)).rejects.toMatchObject({ code: 'approval-store-unavailable' })
    await expect(executableRevoke('42')).rejects.toMatchObject({
      code: 'approval-store-unavailable',
    })
    expect(notified).toBe(2)

    reject = false
    unsubscribe()
    await executableApprove(7)
    await executableRevoke('42')
    expect(notified).toBe(2)
  })

  it('notifies every subscriber, and listing approvals notifies no one', async () => {
    mockIPC((cmd) => {
      if (cmd === 'executable_approve') return sampleApproval({ approvalId: '42' })
      if (cmd === 'approvals_list') return [sampleApproval({ approvalId: '42' })]
      throw new Error(`unexpected command: ${cmd}`)
    })
    const seen: string[] = []
    const unsubscribeFirst = onApprovalsChanged(() => seen.push('first'))
    const unsubscribeSecond = onApprovalsChanged(() => seen.push('second'))

    await approvalsList()
    expect(seen).toEqual([])
    await executableApprove(7)
    expect(seen.sort()).toEqual(['first', 'second'])

    unsubscribeFirst()
    unsubscribeSecond()
  })
})

describe('approvalsList', () => {
  it('invokes approvals_list with no arguments and returns the list verbatim', async () => {
    const approvals = [sampleApproval({ approvalId: '1' }), sampleApproval({ approvalId: '2' })]
    mockIPC((cmd, args) => {
      if (cmd === 'approvals_list') {
        expect(args).toEqual({})
        return approvals
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const result = await approvalsList()

    expect(result).toEqual(approvals)
  })
})

describe('adaptersList', () => {
  it('invokes adapters_list with no arguments and returns the descriptors verbatim, with no argv or env keys', async () => {
    const descriptors = [
      {
        id: 'claude-code',
        displayName: 'Claude Code',
        transportClass: 'structured-streaming-cli' as const,
        promptChannel: 'stdin-then-close' as const,
        scopeMode: 'advisory' as const,
        notes: 'credentials are harness-owned; not exercised in CI',
      },
    ]
    mockIPC((cmd, args) => {
      if (cmd === 'adapters_list') {
        expect(args).toEqual({})
        return descriptors
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const result = await adaptersList()

    expect(result).toEqual(descriptors)
    for (const descriptor of result) {
      expect(Object.keys(descriptor)).not.toContain('argvTemplate')
      expect(Object.keys(descriptor)).not.toContain('declaredEnv')
    }
  })
})

describe('workspacePick', () => {
  it('invokes workspace_pick with no arguments and returns the workspace verbatim -- displayPath and, since slice 5b, its workArea check', async () => {
    mockIPC((cmd, args) => {
      if (cmd === 'workspace_pick') {
        expect(args).toEqual({})
        return { displayPath: '/home/user/project', workArea: 'valid' }
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const result = await workspacePick()

    expect(result).toEqual({ displayPath: '/home/user/project', workArea: 'valid' })
    expect(result.workArea).toBe('valid')
    expect(Object.keys(result).sort()).toEqual(['displayPath', 'workArea'])
  })

  it('returns a work-area-invalid workArea verbatim: the product work area re-checked against the picked workspace (slice 5b, HAP-001-R7)', async () => {
    mockIPC((cmd) => {
      if (cmd === 'workspace_pick') {
        return { displayPath: '/home/user/project', workArea: 'work-area-invalid' }
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const result = await workspacePick()

    expect(result.workArea).toBe('work-area-invalid')
  })

  it('rejects with no-workspace when the folder dialog was canceled', async () => {
    mockIPC((cmd) => {
      if (cmd === 'workspace_pick') {
        return Promise.reject({ code: 'no-workspace', message: 'no folder was selected' })
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    await expect(workspacePick()).rejects.toMatchObject({ code: 'no-workspace' })
  })
})

describe('workspaceCurrent', () => {
  it('invokes workspace_current with no arguments and returns the active workspace, its workArea included', async () => {
    mockIPC((cmd, args) => {
      if (cmd === 'workspace_current') {
        expect(args).toEqual({})
        return { displayPath: '/home/user/project', workArea: 'work-area-invalid' }
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const result = await workspaceCurrent()

    expect(result).toEqual({ displayPath: '/home/user/project', workArea: 'work-area-invalid' })
    expect(result?.workArea).toBe('work-area-invalid')
  })

  it('compile-time guard, enforced by tsc -b in pnpm -r build and not by vitest: a switch over the workArea tokens with a never default compiles, and at runtime maps both tokens to themselves (slice 5b)', () => {
    type WorkArea = NonNullable<Awaited<ReturnType<typeof workspaceCurrent>>>['workArea']
    function workAreaLabel(state: WorkArea): string {
      switch (state) {
        case 'valid':
        case 'work-area-invalid':
          return state
        default: {
          const unreachable: never = state
          return unreachable
        }
      }
    }

    const states: WorkArea[] = ['valid', 'work-area-invalid']
    expect(states.map(workAreaLabel)).toEqual(states)
  })

  it('returns null when no workspace is active', async () => {
    mockIPC((cmd) => {
      if (cmd === 'workspace_current') return null
      throw new Error(`unexpected command: ${cmd}`)
    })

    const result = await workspaceCurrent()

    expect(result).toBeNull()
  })
})

describe('HarnessFrame event stream', () => {
  it('delivers an adapter event frame to the onFrame callback verbatim', async () => {
    let channelRef: { onmessage: (frame: HarnessFrame) => void } | undefined
    mockIPC((cmd, args) => {
      if (cmd === 'harness_spawn') {
        channelRef = (args as Record<string, unknown>).onFrame as {
          onmessage: (frame: HarnessFrame) => void
        }
        return 7
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const received: HarnessFrame[] = []
    await harnessSpawn(
      { type: 'adapter', adapterId: 'claude-code', approvalId: '1', prompt: 'hi' },
      (frame) => {
        received.push(frame)
      },
    )

    expect(channelRef).toBeDefined()
    const frame: HarnessFrame = {
      stream: 'event',
      body: {
        id: 7,
        seq: 0,
        droppedBefore: 0,
        kind: 'message',
        payload: { text: 'hello' },
      },
    }
    channelRef!.onmessage(frame)

    expect(received).toEqual([frame])
  })
})

// -- Slice 4: the pty-cli descriptor, the three terminal event kinds, and
// the pty-unsupported error code (`docs/spike-log.md` § Slice 4) --

type LiveChannel = { onmessage: (frame: HarnessFrame) => void }

/**
 * Spawns the adapter kind named by `adapterId` through a mock that hands
 * back the live Channel, collecting every frame delivered to `onFrame`.
 */
async function spawnAdapterAndCapture(
  adapterId: 'claude-code' | 'pty-cli',
): Promise<{ channel: LiveChannel; received: HarnessFrame[] }> {
  let channelRef: LiveChannel | undefined
  mockIPC((cmd, args) => {
    if (cmd === 'harness_spawn') {
      channelRef = (args as Record<string, unknown>).onFrame as LiveChannel
      return 42
    }
    throw new Error(`unexpected command: ${cmd}`)
  })

  const received: HarnessFrame[] = []
  await harnessSpawn({ type: 'adapter', adapterId, approvalId: '1', prompt: 'hi' }, (frame) => {
    received.push(frame)
  })
  if (!channelRef) throw new Error('harness_spawn was not called')
  return { channel: channelRef, received }
}

/** Spawns the `pty-cli` adapter kind (slice 4) and captures its live Channel. */
function spawnPtyAndCapture(): Promise<{ channel: LiveChannel; received: HarnessFrame[] }> {
  return spawnAdapterAndCapture('pty-cli')
}

describe('HarnessFrame terminal event kinds (slice 4, pty-cli)', () => {
  it('delivers a terminal-text event frame verbatim, its newline kept', async () => {
    const { channel, received } = await spawnPtyAndCapture()

    const frame: HarnessFrame = {
      stream: 'event',
      body: {
        id: 42,
        seq: 8,
        droppedBefore: 0,
        kind: 'terminal-text',
        payload: { text: 'hello\n' },
      },
    }
    channel.onmessage(frame)

    expect(received).toEqual([frame])
    const delivered = received[0]
    expect(
      delivered?.stream === 'event' &&
        delivered.body.kind === 'terminal-text' &&
        delivered.body.payload.text,
    ).toBe('hello\n')
  })

  it('delivers terminal-action event frames for both closed actions, title and notification, verbatim', async () => {
    const { channel, received } = await spawnPtyAndCapture()

    const title: HarnessFrame = {
      stream: 'event',
      body: {
        id: 42,
        seq: 9,
        droppedBefore: 0,
        kind: 'terminal-action',
        payload: { action: 'title', text: 'build ok' },
      },
    }
    const notification: HarnessFrame = {
      stream: 'event',
      body: {
        id: 42,
        seq: 10,
        droppedBefore: 2,
        kind: 'terminal-action',
        payload: { action: 'notification', text: 'done' },
      },
    }
    channel.onmessage(title)
    channel.onmessage(notification)

    expect(received).toEqual([title, notification])
  })

  it('delivers a terminal-drops event frame with exactly the seven camelCase counts verbatim', async () => {
    const { channel, received } = await spawnPtyAndCapture()

    const frame: HarnessFrame = {
      stream: 'event',
      body: {
        id: 42,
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
    }
    channel.onmessage(frame)

    expect(received).toEqual([frame])
    const delivered = received[0]
    if (delivered?.stream !== 'event' || delivered.body.kind !== 'terminal-drops') {
      throw new Error('expected a terminal-drops event frame')
    }
    expect(Object.keys(delivered.body.payload).sort()).toEqual([
      'clipboard',
      'fileTransfer',
      'hyperlink',
      'layout',
      'malformed',
      'string',
      'unknown',
    ])
  })

  it('compile-time guard, enforced by tsc -b in pnpm -r build and not by vitest: a switch over AgentEvent kinds with a never default compiles, and at runtime maps each of the twelve kinds to itself', () => {
    function kindLabel(kind: AgentEvent['kind']): string {
      switch (kind) {
        case 'state':
        case 'message':
        case 'tool-call':
        case 'diagnostic':
        case 'unknown':
        case 'terminal-text':
        case 'terminal-action':
        case 'terminal-drops':
        case 'artifact-publish':
        case 'candidates':
        case 'misplaced':
        case 'harness-log':
          return kind
        default: {
          const unreachable: never = kind
          return unreachable
        }
      }
    }

    const kinds: AgentEvent['kind'][] = [
      'state',
      'message',
      'tool-call',
      'diagnostic',
      'unknown',
      'terminal-text',
      'terminal-action',
      'terminal-drops',
      'artifact-publish',
      'candidates',
      'misplaced',
      'harness-log',
    ]
    expect(kinds.map(kindLabel)).toEqual(kinds)
  })
})

describe('adaptersList pty-cli descriptor (slice 4)', () => {
  it('returns the pty-cli descriptor with transportClass pty and promptChannel pty-typed verbatim, with no argv or env keys', async () => {
    const ptyCli: AdapterDescriptor = {
      id: 'pty-cli',
      displayName: 'PTY CLI',
      transportClass: 'pty',
      promptChannel: 'pty-typed',
      scopeMode: 'advisory',
      notes: 'degraded fallback with no structured events',
    }
    mockIPC((cmd, args) => {
      if (cmd === 'adapters_list') {
        expect(args).toEqual({})
        return [ptyCli]
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const result = await adaptersList()

    expect(result).toEqual([ptyCli])
    expect(Object.keys(result[0]!)).not.toContain('argvTemplate')
    expect(Object.keys(result[0]!)).not.toContain('declaredEnv')
  })
})

describe('ShellErrorCode pty-unsupported (slice 4)', () => {
  it('harnessSpawn rejects with the typed pty-unsupported ShellError for a pty-cli launch on an unsupported platform', async () => {
    const error: ShellError = {
      code: 'pty-unsupported',
      message: 'pseudo-terminal launches are not available on this platform',
    }
    mockIPC((cmd) => {
      if (cmd === 'harness_spawn') return Promise.reject(error)
      throw new Error(`unexpected command: ${cmd}`)
    })

    await expect(
      harnessSpawn({ type: 'adapter', adapterId: 'pty-cli', approvalId: '1', prompt: 'hi' }, () => {}),
    ).rejects.toMatchObject(error)
    expect(isShellError(error)).toBe(true)
  })

  it('harnessSpawn rejects with the typed prompt-not-typeable ShellError for a pty-cli prompt carrying a C0 control a terminal would interpret', async () => {
    const error: ShellError = {
      code: 'prompt-not-typeable',
      message: 'prompt contains control characters a terminal would interpret',
    }
    mockIPC((cmd) => {
      if (cmd === 'harness_spawn') return Promise.reject(error)
      throw new Error(`unexpected command: ${cmd}`)
    })

    const esc = String.fromCharCode(0x1b)
    await expect(
      harnessSpawn(
        { type: 'adapter', adapterId: 'pty-cli', approvalId: '1', prompt: `hi${esc}[2J` },
        () => {},
      ),
    ).rejects.toMatchObject(error)
    expect(isShellError(error)).toBe(true)
  })
})

// -- Slice 5: the outbox status and candidates commands, the artifact-publish
// and candidates event kinds, and the two outbox error codes
// (`docs/spike-log.md` § Slice 5) --

/**
 * `outbox_status` for a valid, existing outbox. `outbox` is the canonical
 * outbox path -- the third explicit RCS-001-R14 exception: identity
 * evidence of where a run's output lands, display-only, never sent back
 * in any command.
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

const RUN_ID = 'run-1725782401-000000001-0'

/**
 * A validated, attributed candidate and a refused (`outbox-linked`) entry
 * carrying no digest facts at all (HAP-001-R20), as `candidates_list`
 * returns them.
 */
const SAMPLE_CANDIDATES: Candidate[] = [
  {
    name: `${RUN_ID}/report.pdf`,
    size: 4096,
    sha256: 'ab'.repeat(32),
    sha256Short: 'abababab',
    detectedType: 'pdf',
    class: 'generated-heavy',
    attribution: { kind: 'run', runId: RUN_ID },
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
]

describe('outboxStatus (slice 5)', () => {
  it('invokes outbox_status with no arguments and returns the status verbatim for a valid, existing outbox', async () => {
    mockIPC((cmd, args) => {
      if (cmd === 'outbox_status') {
        expect(args).toEqual({})
        return OUTBOX_STATUS_VALID
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const result = await outboxStatus()

    expect(result).toEqual(OUTBOX_STATUS_VALID)
    // Since slice 5b the status carries the policy's asset root identity
    // token -- the destination the approval surface shows before the
    // decision (HAP-001-R22) -- never a path.
    expect(result.assetRootId).toBe('main')
    expect(Object.keys(result).sort()).toEqual([
      'assetRootId',
      'declared',
      'exists',
      'outbox',
      'policyPath',
      'reason',
      'state',
    ])
  })

  it('returns a valid, not-yet-created status and an outbox-invalid status with its reason token verbatim', async () => {
    const notYetCreated: OutboxStatus = {
      ...OUTBOX_STATUS_VALID,
      outbox: null,
      exists: false,
      assetRootId: null,
    }
    const invalid: OutboxStatus = {
      declared: 'elsewhere/outbox',
      outbox: null,
      exists: true,
      state: 'outbox-invalid',
      reason: 'link',
      policyPath: '.omnifrons/asset-policy.json',
      assetRootId: 'main',
    }
    const responses: OutboxStatus[] = [notYetCreated, invalid]
    mockIPC((cmd) => {
      if (cmd === 'outbox_status') return responses.shift()
      throw new Error(`unexpected command: ${cmd}`)
    })

    expect(await outboxStatus()).toEqual(notYetCreated)
    expect(await outboxStatus()).toEqual(invalid)
  })
})

describe('candidatesList (slice 5)', () => {
  it('invokes candidates_list with exactly { runId } and returns the candidates verbatim, a refused entry carrying null facts', async () => {
    let capturedArgs: Record<string, unknown> | undefined
    mockIPC((cmd, args) => {
      if (cmd === 'candidates_list') {
        capturedArgs = args as Record<string, unknown>
        return SAMPLE_CANDIDATES
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const result = await candidatesList(RUN_ID)

    expect(capturedArgs).toEqual({ runId: RUN_ID })
    expect(Object.keys(capturedArgs!)).toEqual(['runId'])
    expect(result).toEqual(SAMPLE_CANDIDATES)
    // Since slice 5b the row carries its full digest beside the short one
    // (identity evidence, the `Evidence.sha256` precedent), `null` for a
    // refused entry like every other digested fact.
    expect(result[0]?.sha256).toBe('ab'.repeat(32))
    expect(result[0]?.sha256).toHaveLength(64)
    expect(Object.keys(result[0]!).sort()).toEqual([
      'attribution',
      'class',
      'detectedType',
      'name',
      'sha256',
      'sha256Short',
      'size',
      'state',
    ])
    expect(result[1]).toMatchObject({
      size: null,
      sha256: null,
      sha256Short: null,
      detectedType: null,
      class: null,
      state: 'outbox-linked',
    })
  })

  it('invokes candidates_list with exactly {} for the whole outbox when no runId is given, never a runId key', async () => {
    let capturedArgs: Record<string, unknown> | undefined
    mockIPC((cmd, args) => {
      if (cmd === 'candidates_list') {
        capturedArgs = args as Record<string, unknown>
        return []
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const result = await candidatesList()

    expect(capturedArgs).toEqual({})
    expect(Object.keys(capturedArgs!)).toEqual([])
    expect(result).toEqual([])
  })

  it('rejects with the typed outbox-invalid ShellError when the policy cannot be loaded', async () => {
    const error: ShellError = {
      code: 'outbox-invalid',
      message: 'the classification policy could not be loaded',
    }
    mockIPC((cmd) => {
      if (cmd === 'candidates_list') return Promise.reject(error)
      throw new Error(`unexpected command: ${cmd}`)
    })

    await expect(candidatesList()).rejects.toMatchObject(error)
    expect(isShellError(error)).toBe(true)
  })
})

describe('HarnessFrame outbox event kinds (slice 5)', () => {
  it('delivers an artifact-publish event frame verbatim, its entries named by full digest', async () => {
    const { channel, received } = await spawnAdapterAndCapture('claude-code')

    const frame: HarnessFrame = {
      stream: 'event',
      body: {
        id: 42,
        seq: 6,
        droppedBefore: 0,
        kind: 'artifact-publish',
        payload: { entries: [{ name: 'report.pdf', sha256: 'ab'.repeat(32) }] },
      },
    }
    channel.onmessage(frame)

    expect(received).toEqual([frame])
    const delivered = received[0]
    if (delivered?.stream !== 'event' || delivered.body.kind !== 'artifact-publish') {
      throw new Error('expected an artifact-publish event frame')
    }
    expect(delivered.body.payload.entries).toHaveLength(1)
    expect(delivered.body.payload.entries[0]?.sha256).toHaveLength(64)
  })

  it('delivers a candidates event frame with exactly the nine camelCase fields verbatim', async () => {
    const { channel, received } = await spawnAdapterAndCapture('claude-code')

    const frame: HarnessFrame = {
      stream: 'event',
      body: {
        id: 42,
        seq: 9,
        droppedBefore: 0,
        kind: 'candidates',
        payload: {
          runId: RUN_ID,
          total: 5,
          candidate: 3,
          outboxEscape: 1,
          outboxLinked: 1,
          attributed: 2,
          unattributed: 3,
          unreadable: 0,
          unmatchedProposals: 1,
        },
      },
    }
    channel.onmessage(frame)

    expect(received).toEqual([frame])
    const delivered = received[0]
    if (delivered?.stream !== 'event' || delivered.body.kind !== 'candidates') {
      throw new Error('expected a candidates event frame')
    }
    expect(Object.keys(delivered.body.payload).sort()).toEqual([
      'attributed',
      'candidate',
      'outboxEscape',
      'outboxLinked',
      'runId',
      'total',
      'unattributed',
      'unmatchedProposals',
      'unreadable',
    ])
  })
})

describe('ShellErrorCode launch watchdog codes (#185)', () => {
  it.each([
    ['launch-panicked', 'the launch panicked after reaching step `launch-plan`'],
    [
      'launch-timed-out',
      'the launch did not finish within 30 seconds; last step reached: `spawn`',
    ],
  ] as const)(
    'harnessSpawn rejects with the typed %s ShellError naming the last step reached, carrying no detail',
    async (code, message) => {
      const error: ShellError = { code, message }
      mockIPC((cmd) => {
        if (cmd === 'harness_spawn') return Promise.reject(error)
        throw new Error(`unexpected command: ${cmd}`)
      })

      await expect(
        harnessSpawn(
          { type: 'adapter', adapterId: 'pty-cli', approvalId: '1', prompt: 'hi' },
          () => {},
        ),
      ).rejects.toEqual(error)
    },
  )
})

describe('ShellErrorCode outbox codes (slice 5)', () => {
  it('harnessSpawn rejects with the typed outbox-unavailable ShellError for an adapter launch whose run subdirectory could not be prepared, nothing spawned', async () => {
    const error: ShellError = {
      code: 'outbox-unavailable',
      message: 'something already sits at the run subdirectory path; remove it and relaunch',
    }
    mockIPC((cmd) => {
      if (cmd === 'harness_spawn') return Promise.reject(error)
      throw new Error(`unexpected command: ${cmd}`)
    })

    await expect(
      harnessSpawn(
        { type: 'adapter', adapterId: 'claude-code', approvalId: '1', prompt: 'hi' },
        () => {},
      ),
    ).rejects.toMatchObject(error)
    expect(isShellError(error)).toBe(true)
  })
})

describe('isShellError', () => {
  it('identifies a ShellError-shaped value', () => {
    expect(isShellError({ code: 'spawn-failed', message: 'x' })).toBe(true)
  })

  it('identifies a ShellError-shaped value carrying a detail object', () => {
    expect(
      isShellError({
        code: 'changed-since-approval',
        message: 'x',
        detail: { recordedSha256Short: 'aaaaaaaa', observedSha256Short: 'bbbbbbbb' },
      }),
    ).toBe(true)
  })

  it('rejects values missing the shape', () => {
    expect(isShellError(null)).toBe(false)
    expect(isShellError(undefined)).toBe(false)
    expect(isShellError('error')).toBe(false)
    expect(isShellError({ message: 'x' })).toBe(false)
    expect(isShellError({ code: 1, message: 'x' })).toBe(false)
  })
})

describe('ShellErrorDetail DefinitionReason (ADR-0005 sub-slice 1h)', () => {
  it('parses a definition-invalid ShellError exactly as the shell serializes it, narrowing detail to DefinitionReasonDetail through the code discriminant', () => {
    const parsed: unknown = JSON.parse(
      '{"code":"definition-invalid","message":"a directory reported the same identity file more than once","detail":{"reason":"duplicate-identity-kind"}}',
    )

    expect(parsed).toEqual({
      code: 'definition-invalid',
      message: 'a directory reported the same identity file more than once',
      detail: { reason: 'duplicate-identity-kind' },
    })
    if (!isShellError(parsed)) throw new Error('expected a ShellError-shaped value')
    if (parsed.code !== 'definition-invalid') {
      throw new Error(`expected code 'definition-invalid', got ${parsed.code}`)
    }
    // Reaches `.reason` only because the `definition-invalid` arm types
    // `detail` as `DefinitionReasonDetail | undefined`, not `undefined`.
    expect(parsed.detail).toEqual({ reason: 'duplicate-identity-kind' })
  })

  it("parses a scan-failed ShellError carrying the same DefinitionReason detail a definition-tree read failure attaches -- unlike the wrong-root scanner's bare scan-failed, which carries none -- narrowing detail the same way", () => {
    const parsed: unknown = JSON.parse(
      '{"code":"scan-failed","message":"the workspace could not be scanned","detail":{"reason":"tree(root-unreadable)"}}',
    )

    expect(parsed).toEqual({
      code: 'scan-failed',
      message: 'the workspace could not be scanned',
      detail: { reason: 'tree(root-unreadable)' },
    })
    if (!isShellError(parsed)) throw new Error('expected a ShellError-shaped value')
    if (parsed.code !== 'scan-failed') {
      throw new Error(`expected code 'scan-failed', got ${parsed.code}`)
    }
    expect(parsed.detail).toEqual({ reason: 'tree(root-unreadable)' })
  })

  it('still types scan-failed with no detail at all, for the wrong-root scanner source that attaches none', () => {
    const bare: ShellError = { code: 'scan-failed', message: 'the project could not be scanned' }
    expect(isShellError(bare)).toBe(true)
    expect(bare.detail).toBeUndefined()
  })
})

describe('ShellErrorDetail CheckpointConcluded (checkpoint-and-restart switching)', () => {
  it('parses a checkpoint-concluded ShellError exactly as the shell serializes it (mirrors checkpoint_concluded_json_literal), narrowing detail to the outcome the switch already came to', () => {
    const parsed: unknown = JSON.parse(
      '{"code":"checkpoint-concluded","message":"the switch has already concluded","detail":{"outcome":"claimed"}}',
    )

    if (!isShellError(parsed)) throw new Error('expected a ShellError-shaped value')
    if (parsed.code !== 'checkpoint-concluded') {
      throw new Error(`expected code 'checkpoint-concluded', got ${parsed.code}`)
    }
    // Reaches `.outcome` only because the `checkpoint-concluded` arm types
    // `detail` as `CheckpointConcludedDetail | undefined`.
    const outcome: SwitchOutcome | undefined = parsed.detail?.outcome
    expect(outcome).toBe('claimed')
    expect(parsed.message).toBe('the switch has already concluded')
  })
})

// -- Slice 5b: approval, publication, and the Catalog listing --

const PUBLICATION_ID = '2a91ea59fc5047831d97dbaebd763a3de37a5b382b683be59d10d6bdcdd92d4e'

/** The full digest of the entry `candidates_list` lists as `061eb0a8`: 64 hex characters. */
const REPORT_DIGEST = `061eb0a8${'c'.repeat(56)}`

/**
 * `artifact_approve`'s payload for the fixture run's attributed entry
 * (`docs/spike-log.md` § Slice 5b, IPC shapes): every field a logical
 * value, the approval id 16 hex, the publication identity 64, the act-as
 * identity the device-local user. Never a device path.
 */
const SAMPLE_ARTIFACT_APPROVAL: ArtifactApproval = {
  approvalId: '23121521465ad9be',
  publicationId: PUBLICATION_ID,
  runId: RUN_ID,
  name: `${RUN_ID}/report.pdf`,
  displayName: 'report.pdf',
  sha256Short: '061eb0a8',
  size: 37,
  detectedType: 'pdf',
  class: 'generated-heavy',
  attribution: { kind: 'run', runId: RUN_ID },
  assetRootId: 'main',
  actAs: 'device-local-user',
  approvedAt: 1725782401000,
  recoveredFrom: null,
  handleHeld: true,
}

/** A `registered` publication: the reference is AEC-001's `ref`, the locator the Catalog identity. */
const REGISTERED_PUBLICATION: Publication = {
  publicationId: PUBLICATION_ID,
  state: 'registered',
  reference: { kind: 'artifact', id: PUBLICATION_ID, locator: `main/${PUBLICATION_ID}` },
  providerState: 'pending',
  providerReason: 'no-remote',
  catalogId: `main/${PUBLICATION_ID}`,
  names: ['report.pdf'],
  availability: 'local',
}

/** A registration that failed after a verified `published-local`: no reference before registration (HAP-001-R24). */
const PENDING_PUBLICATION: Publication = {
  publicationId: PUBLICATION_ID,
  state: 'registration-pending',
  reference: null,
  providerState: null,
  providerReason: null,
  catalogId: null,
  names: ['report.pdf'],
  availability: 'local',
}

type LiveStateChannel = { onmessage: (frame: ArtifactStateFrame) => void }

describe('artifactApprove (slice 5b)', () => {
  it('invokes artifact_approve with exactly { runId, name, sha256 } -- the full 64-hex digest -- and returns the approval verbatim, with no path-shaped key', async () => {
    let capturedArgs: Record<string, unknown> | undefined
    mockIPC((cmd, args) => {
      if (cmd === 'artifact_approve') {
        capturedArgs = args as Record<string, unknown>
        return SAMPLE_ARTIFACT_APPROVAL
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const approval = await artifactApprove(RUN_ID, `${RUN_ID}/report.pdf`, REPORT_DIGEST)

    expect(approval).toEqual(SAMPLE_ARTIFACT_APPROVAL)
    expect(capturedArgs).toEqual({
      runId: RUN_ID,
      name: `${RUN_ID}/report.pdf`,
      sha256: REPORT_DIGEST,
    })
    expect(Object.keys(capturedArgs!).sort()).toEqual(['name', 'runId', 'sha256'])
    expect(capturedArgs!.sha256).toHaveLength(64)
    for (const key of Object.keys(capturedArgs!)) {
      expect(key.toLowerCase()).not.toContain('path')
    }
    // Fifteen keys since slice 5e: `recoveredFrom` joined the fourteen of
    // slice 5c, which `handleHeld` had joined from slice 5b's thirteen
    // (`docs/spike-log.md` § Slice 5e, IPC shapes).
    expect(Object.keys(approval).sort()).toEqual([
      'actAs',
      'approvalId',
      'approvedAt',
      'assetRootId',
      'attribution',
      'class',
      'detectedType',
      'displayName',
      'handleHeld',
      'name',
      'publicationId',
      'recoveredFrom',
      'runId',
      'sha256Short',
      'size',
    ])
  })

  it('returns an unattributed approval verbatim: its attribution the bare unattributed kind, nothing standing in for a producer', async () => {
    const unattributed: ArtifactApproval = {
      ...SAMPLE_ARTIFACT_APPROVAL,
      approvalId: '5f0c5f0c5f0c5f0c',
      name: `${RUN_ID}/stray.png`,
      displayName: 'stray.png',
      sha256Short: '11111111',
      size: 11,
      detectedType: 'png',
      attribution: { kind: 'unattributed' },
    }
    mockIPC((cmd) => {
      if (cmd === 'artifact_approve') return unattributed
      throw new Error(`unexpected command: ${cmd}`)
    })

    const approval = await artifactApprove(RUN_ID, `${RUN_ID}/stray.png`, `11111111${'d'.repeat(56)}`)

    expect(approval).toEqual(unattributed)
    expect(approval.attribution).toEqual({ kind: 'unattributed' })
    expect(Object.keys(approval.attribution)).toEqual(['kind'])
  })

  it('rejects with the typed refused, destination-invalid and run-active ShellErrors', async () => {
    const refused: ShellError = {
      code: 'refused',
      message: 'only a generated-heavy candidate can be approved for publication',
    }
    const destination: ShellError = {
      code: 'destination-invalid',
      message: 'the project declares no asset root',
    }
    // The backend mirror of the renderer's frozen surface: refused while
    // any supervised process runs (`docs/spike-log.md` § Slice 5b).
    const runActive: ShellError = {
      code: 'run-active',
      message: 'a run is active; approve or publish once it has ended',
    }
    for (const error of [refused, destination, runActive]) {
      mockIPC((cmd) => {
        if (cmd === 'artifact_approve') return Promise.reject(error)
        throw new Error(`unexpected command: ${cmd}`)
      })

      await expect(
        artifactApprove(RUN_ID, `${RUN_ID}/notes.md`, REPORT_DIGEST),
      ).rejects.toMatchObject(error)
      expect(isShellError(error)).toBe(true)
      clearMocks()
    }
  })
})

describe('artifactPublish (slice 5b)', () => {
  it('invokes artifact_publish with exactly { approvalId, onState }, onState the live Channel, and returns the registered publication verbatim, its reference exactly { kind, id, locator }, no path-shaped key', async () => {
    let capturedArgs: Record<string, unknown> | undefined
    mockIPC((cmd, args) => {
      if (cmd === 'artifact_publish') {
        capturedArgs = args as Record<string, unknown>
        return REGISTERED_PUBLICATION
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const publication = await artifactPublish('23121521465ad9be', () => {})

    expect(publication).toEqual(REGISTERED_PUBLICATION)
    expect(Object.keys(capturedArgs!).sort()).toEqual(['approvalId', 'onState'])
    expect(capturedArgs!.approvalId).toBe('23121521465ad9be')
    expect(typeof (capturedArgs!.onState as LiveStateChannel).onmessage).toBe('function')
    for (const key of Object.keys(capturedArgs!)) {
      expect(key.toLowerCase()).not.toContain('path')
    }
    expect(Object.keys(publication).sort()).toEqual([
      'availability',
      'catalogId',
      'names',
      'providerReason',
      'providerState',
      'publicationId',
      'reference',
      'state',
    ])
    if (publication.reference === null) throw new Error('expected a reference')
    expect(Object.keys(publication.reference).sort()).toEqual(['id', 'kind', 'locator'])
    expect(publication.reference.kind).toBe('artifact')
  })

  it('delivers artifact-state frames sent on the live Channel to onState, in order, each payload exactly { publicationId, state, providerState, providerReason }', async () => {
    let channelRef: LiveStateChannel | undefined
    mockIPC((cmd, args) => {
      if (cmd === 'artifact_publish') {
        channelRef = (args as Record<string, unknown>).onState as LiveStateChannel
        return REGISTERED_PUBLICATION
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const received: ArtifactStateFrame[] = []
    await artifactPublish('23121521465ad9be', (frame) => {
      received.push(frame)
    })
    if (!channelRef) throw new Error('artifact_publish was not called')
    const frames: ArtifactStateFrame[] = [
      {
        kind: 'artifact-state',
        payload: {
          publicationId: PUBLICATION_ID,
          state: 'published-local',
          providerState: null,
          providerReason: null,
        },
      },
      {
        kind: 'artifact-state',
        payload: {
          publicationId: PUBLICATION_ID,
          state: 'registered',
          providerState: 'pending',
          providerReason: 'unprovisioned-secret',
        },
      },
    ]
    for (const frame of frames) channelRef.onmessage(frame)

    expect(received).toEqual(frames)
    expect(received.map((frame) => frame.payload.state)).toEqual(['published-local', 'registered'])
    expect(Object.keys(received[0]!.payload).sort()).toEqual([
      'providerReason',
      'providerState',
      'publicationId',
      'state',
    ])
  })

  it('returns a registration-pending publication verbatim: null reference, provider state and catalog id, its names and availability kept', async () => {
    mockIPC((cmd) => {
      if (cmd === 'artifact_publish') return PENDING_PUBLICATION
      throw new Error(`unexpected command: ${cmd}`)
    })

    const publication = await artifactPublish('23121521465ad9be', () => {})

    expect(publication).toEqual(PENDING_PUBLICATION)
    expect(publication.reference).toBeNull()
    expect(publication.providerState).toBeNull()
    expect(publication.catalogId).toBeNull()
  })

  it("rejects with the typed duplicate-publication ShellError carrying the existing record's publicationId and catalogId as detail, and with a typed integrity-mismatch carrying no detail", async () => {
    const duplicate: ShellError = {
      code: 'duplicate-publication',
      message: 'an artifact with this content is already registered for this project',
      detail: { publicationId: PUBLICATION_ID, catalogId: `main/${PUBLICATION_ID}` },
    }
    const mismatch: ShellError = {
      code: 'integrity-mismatch',
      message:
        'the published copy did not verify against the approved digest; it was discarded and the entry preserved',
    }
    const runActive: ShellError = {
      code: 'run-active',
      message: 'a run is active; approve or publish once it has ended',
    }
    for (const error of [duplicate, mismatch, runActive]) {
      mockIPC((cmd) => {
        if (cmd === 'artifact_publish') return Promise.reject(error)
        throw new Error(`unexpected command: ${cmd}`)
      })

      await expect(artifactPublish('23121521465ad9be', () => {})).rejects.toMatchObject(error)
      expect(isShellError(error)).toBe(true)
      clearMocks()
    }
    expect(Object.keys(duplicate.detail!).sort()).toEqual(['catalogId', 'publicationId'])
    expect(mismatch.detail).toBeUndefined()
  })
})

describe('publicationsList (slice 5b)', () => {
  it('invokes publications_list with no arguments and returns the records verbatim, a registered and a registration-pending one', async () => {
    const records = [
      { ...REGISTERED_PUBLICATION, names: ['report.pdf', 'report-copy.pdf'] },
      { ...PENDING_PUBLICATION, publicationId: 'b'.repeat(64) },
    ]
    mockIPC((cmd, args) => {
      if (cmd === 'publications_list') {
        expect(args).toEqual({})
        return records
      }
      throw new Error(`unexpected command: ${cmd}`)
    })

    const result = await publicationsList()

    expect(result).toEqual(records)
    expect(result[0]?.names).toEqual(['report.pdf', 'report-copy.pdf'])
    expect(result[1]?.reference).toBeNull()
  })

  it('rejects with the typed catalog-corrupt, catalog-unavailable and work-area-invalid ShellErrors -- a corrupt catalog is its own code since slice 5e, and no longer the unavailable one', async () => {
    const corrupt: ShellError = {
      code: 'catalog-corrupt',
      message: 'the catalog is corrupt; preview the repair to see which lines',
    }
    const catalog: ShellError = {
      code: 'catalog-unavailable',
      message: 'the catalog could not be read',
    }
    const workArea: ShellError = {
      code: 'work-area-invalid',
      message: 'the product work area resolves inside a registered workspace root',
    }
    for (const error of [corrupt, catalog, workArea]) {
      mockIPC((cmd) => {
        if (cmd === 'publications_list') return Promise.reject(error)
        throw new Error(`unexpected command: ${cmd}`)
      })

      await expect(publicationsList()).rejects.toMatchObject(error)
      expect(isShellError(error)).toBe(true)
      clearMocks()
    }
  })
})

describe('slice 5b closed sets', () => {
  it('compile-time guard, enforced by tsc -b in pnpm -r build and not by vitest: a switch over ArtifactState with a never default compiles, and at runtime maps each of the ten tokens to itself', () => {
    function stateLabel(state: ArtifactState): string {
      switch (state) {
        case 'candidate':
        case 'published-local':
        case 'registered':
        case 'provider-synced':
        case 'registration-pending':
        case 'refused':
        case 'integrity-mismatch':
        case 'duplicate-publication':
        case 'outbox-escape':
        case 'outbox-linked':
          return state
        default: {
          const unreachable: never = state
          return unreachable
        }
      }
    }

    const states: ArtifactState[] = [
      'candidate',
      'published-local',
      'registered',
      'provider-synced',
      'registration-pending',
      'refused',
      'integrity-mismatch',
      'duplicate-publication',
      'outbox-escape',
      'outbox-linked',
    ]
    expect(states.map(stateLabel)).toEqual(states)
  })

  it('compile-time guard, enforced by tsc -b in pnpm -r build and not by vitest: switches over ProviderState (four tokens) and Availability (two) with never defaults compile, and at runtime map each token to itself', () => {
    function providerLabel(state: ProviderState): string {
      switch (state) {
        case 'pending':
        case 'synced':
        case 'failed':
        case 'unavailable':
          return state
        default: {
          const unreachable: never = state
          return unreachable
        }
      }
    }
    function availabilityLabel(availability: Availability): string {
      switch (availability) {
        case 'local':
        case 'remote-only':
        case 'unknown':
          return availability
        default: {
          const unreachable: never = availability
          return unreachable
        }
      }
    }

    const providerStates: ProviderState[] = ['pending', 'synced', 'failed', 'unavailable']
    const availabilities: Availability[] = ['local', 'remote-only', 'unknown']
    expect(providerStates.map(providerLabel)).toEqual(providerStates)
    expect(availabilities.map(availabilityLabel)).toEqual(availabilities)
  })

  it('compile-time guard, enforced by tsc -b in pnpm -r build and not by vitest: a switch over the whole ShellErrorCode union with a never default compiles -- the nine slice 5b codes, the six slice 5c codes, the three slice 5d codes and the four slice 5e codes, the one ADR-0005 sub-slice 1h code and the four #187 terminal input codes among the fifty-three -- and at runtime maps each code to itself; artifact-state is the one closed frame kind of the publish channel', () => {
    function codeLabel(code: ShellErrorCode): string {
      switch (code) {
        case 'unknown-process':
        case 'spawn-failed':
        case 'already-subscribed':
        case 'invalid-request':
        case 'too-many-processes':
        case 'no-candidate':
        case 'not-executable':
        case 'probe-failed':
        case 'too-large':
        case 'unapproved':
        case 'changed-since-approval':
        case 'shadowed-path':
        case 'revoked':
        case 'approval-store-unavailable':
        case 'unknown-adapter':
        case 'prompt-too-large':
        case 'workspace-unavailable':
        case 'secret-shaped-env':
        case 'no-workspace':
        case 'pty-unsupported':
        case 'prompt-not-typeable':
        case 'outbox-invalid':
        case 'outbox-unavailable':
        case 'integrity-mismatch':
        case 'duplicate-publication':
        case 'work-area-invalid':
        case 'destination-invalid':
        case 'outbox-escape':
        case 'outbox-linked':
        case 'refused':
        case 'catalog-unavailable':
        case 'run-active':
        case 'guidance-file-invalid':
        case 'guidance-file-changed':
        case 'guidance-block-modified':
        case 'guidance-block-malformed':
        case 'guidance-unmanaged':
        case 'guidance-outbox-is-project-root':
        case 'snapshot-unavailable':
        case 'misplaced-unknown':
        case 'quarantine-unavailable':
        case 'scan-failed':
        case 'catalog-corrupt':
        case 'catalog-changed':
        case 'repair-refused':
        case 'recovery-unknown':
        case 'definition-invalid':
        case 'plan-stale':
        case 'launch-panicked':
        case 'launch-timed-out':
        case 'input-unavailable':
        case 'input-not-typeable':
        case 'input-too-large':
        case 'input-write-failed':
        case 'run-not-kept':
        case 'app-closing':
        case 'no-run-to-switch':
        case 'checkpoint-unknown':
        case 'checkpoint-store-unavailable':
        case 'checkpoint-unverified':
        case 'checkpoint-malformed':
        case 'project-mismatch':
        case 'inventory-unavailable':
        case 'checkpoint-concluded':
        case 'git-unavailable':
        case 'harness-not-stopped':
        case 'not-repository-root':
        case 'shallow-repository':
        case 'no-upstream':
        case 'remote-refused':
        case 'consent-needed':
        case 'consent-changed':
        case 'handoff-unknown':
        case 'handoff-concluded':
        case 'handoff-wrong-state':
        case 'handoff-not-approvable':
        case 'handoff-task-too-long':
        case 'handoff-task-control-character':
        case 'handoff-task-secret-shaped':
        case 'handoff-task-absolute-path':
        case 'handoff-received-task-refused':
        case 'handoff-drift':
        case 'handoff-not-approved':
        case 'public-remote-unconfirmed':
        case 'push-rejected':
        case 'handoff-uncertain':
        case 'worktree-changed':
        case 'handoff-not-on-remote':
        case 'handoff-invalid':
        case 'worktree-path-refused':
        case 'worktree-path-taken':
        case 'handoff-not-previewed':
        case 'handoff-not-stale':
        case 'handoff-not-claimed':
        case 'handoff-not-resumable':
        case 'handoff-worktree-missing':
        case 'handoff-resume-concluded':
        case 'handoff-not-discardable':
        case 'handoff-not-releasable':
        case 'handoff-release-unconfirmed':
        case 'handoff-release-drifted':
        case 'handoff-release-too-large':
        case 'handoff-record-corrupt':
        case 'handoff-store-unavailable':
        case 'git-failed':
        case 'filter-driver-unsupported':
        case 'vault-blocked':
        case 'vault-inside-workspace':
        case 'vault-inside-work-area':
        case 'vault-contains-workspace':
        case 'vault-contains-work-area':
        case 'vault-unusable':
        case 'no-vault-selected':
        case 'vault-config-unavailable':
        case 'vault-picker-unavailable':
        case 'provider-not-configured':
        case 'provider-approval-stale':
        case 'provider-config-unavailable':
        case 'provider-unprovisioned':
        case 'provider-unapproved':
        case 'provider-unavailable':
        case 'provider-refused':
        case 'provider-object-missing':
        case 'over-limit':
        case 'observation-unavailable':
        case 'transfer-in-flight':
        case 'memory-repository-invalid':
        case 'memory-project-invalid':
        case 'memory-config-unavailable':
        case 'memory-not-engram':
        case 'memory-import-pending':
        case 'memory-conflicted':
        case 'authority-conflict':
        case 'memory-export-failed':
        case 'memory-export-concurrent':
        case 'memory-operation-in-progress':
        case 'memory-diverged':
        case 'memory-local-changes':
        case 'memory-import-failed':
        case 'memory-import-incomplete':
        case 'memory-pull-interrupted':
        case 'memory-pull-failed':
        case 'memory-receive-interrupted':
        case 'memory-receive-first':
        case 'memory-no-upstream':
        case 'memory-offline':
        case 'memory-auth-failed':
        case 'memory-push-rejected':
        case 'memory-no-identity':
        case 'memory-engram-ignored':
        case 'memory-repo-busy':
        case 'memory-repo-unusable':
        case 'memory-ledger-unavailable':
        case 'memory-publish-interrupted':
        case 'memory-receive-first-unrecorded':
        case 'memory-engram-unsupported':
          return code
        default: {
          const unreachable: never = code
          return unreachable
        }
      }
    }

    const codes: ShellErrorCode[] = [
      'unknown-process',
      'spawn-failed',
      'already-subscribed',
      'invalid-request',
      'too-many-processes',
      'no-candidate',
      'not-executable',
      'probe-failed',
      'too-large',
      'unapproved',
      'changed-since-approval',
      'shadowed-path',
      'revoked',
      'approval-store-unavailable',
      'unknown-adapter',
      'prompt-too-large',
      'workspace-unavailable',
      'secret-shaped-env',
      'no-workspace',
      'pty-unsupported',
      'prompt-not-typeable',
      'outbox-invalid',
      'outbox-unavailable',
      'integrity-mismatch',
      'duplicate-publication',
      'work-area-invalid',
      'destination-invalid',
      'outbox-escape',
      'outbox-linked',
      'refused',
      'catalog-unavailable',
      'run-active',
      'guidance-file-invalid',
      'guidance-file-changed',
      'guidance-block-modified',
      'guidance-block-malformed',
      'guidance-unmanaged',
      'guidance-outbox-is-project-root',
      'snapshot-unavailable',
      'misplaced-unknown',
      'quarantine-unavailable',
      'scan-failed',
      'catalog-corrupt',
      'catalog-changed',
      'repair-refused',
      'recovery-unknown',
      'definition-invalid',
      'plan-stale',
      'launch-panicked',
      'launch-timed-out',
      'input-unavailable',
      'input-not-typeable',
      'input-too-large',
      'input-write-failed',
      'run-not-kept',
      'app-closing',
      'no-run-to-switch',
      'checkpoint-unknown',
      'checkpoint-store-unavailable',
      'checkpoint-unverified',
      'checkpoint-malformed',
      'project-mismatch',
      'inventory-unavailable',
      'checkpoint-concluded',
      'git-unavailable',
      'harness-not-stopped',
      'not-repository-root',
      'shallow-repository',
      'no-upstream',
      'remote-refused',
      'consent-needed',
      'consent-changed',
      'handoff-unknown',
      'handoff-concluded',
      'handoff-wrong-state',
      'handoff-not-approvable',
      'handoff-task-too-long',
      'handoff-task-control-character',
      'handoff-task-secret-shaped',
      'handoff-task-absolute-path',
      'handoff-received-task-refused',
      'handoff-drift',
      'handoff-not-approved',
      'public-remote-unconfirmed',
      'push-rejected',
      'handoff-uncertain',
      'worktree-changed',
      'handoff-not-on-remote',
      'handoff-invalid',
      'worktree-path-refused',
      'worktree-path-taken',
      'handoff-not-previewed',
      'handoff-not-stale',
      'handoff-not-claimed',
      'handoff-not-resumable',
      'handoff-worktree-missing',
      'handoff-resume-concluded',
      'handoff-not-discardable',
      'handoff-not-releasable',
      'handoff-release-unconfirmed',
      'handoff-release-drifted',
      'handoff-release-too-large',
      'handoff-record-corrupt',
      'handoff-store-unavailable',
      'git-failed',
      'filter-driver-unsupported',
      'vault-blocked',
      'vault-inside-workspace',
      'vault-inside-work-area',
      'vault-contains-workspace',
      'vault-contains-work-area',
      'vault-unusable',
      'no-vault-selected',
      'vault-config-unavailable',
      'vault-picker-unavailable',
      'provider-not-configured',
      'provider-approval-stale',
      'provider-config-unavailable',
      'provider-unprovisioned',
      'provider-unapproved',
      'provider-unavailable',
      'provider-refused',
      'provider-object-missing',
      'over-limit',
      'observation-unavailable',
      'transfer-in-flight',
      'memory-repository-invalid',
      'memory-project-invalid',
      'memory-config-unavailable',
      'memory-not-engram',
      'memory-import-pending',
      'memory-conflicted',
      'authority-conflict',
      'memory-export-failed',
      'memory-export-concurrent',
      'memory-operation-in-progress',
      'memory-diverged',
      'memory-local-changes',
      'memory-import-failed',
      'memory-import-incomplete',
      'memory-pull-interrupted',
      'memory-pull-failed',
      'memory-receive-interrupted',
      'memory-receive-first',
      'memory-no-upstream',
      'memory-offline',
      'memory-auth-failed',
      'memory-push-rejected',
      'memory-no-identity',
      'memory-engram-ignored',
      'memory-repo-busy',
      'memory-repo-unusable',
      'memory-ledger-unavailable',
      'memory-engram-unsupported',
      'memory-publish-interrupted',
      'memory-receive-first-unrecorded',
    ]
    expect(new Set(codes).size).toBe(156)
    expect(codes.map(codeLabel)).toEqual(codes)
    const kind: ArtifactStateFrame['kind'] = 'artifact-state'
    expect(kind).toBe('artifact-state')
  })
})

// -- Slice 5c: the unattributed approval and the guidance-note installer --

/**
 * Mocks one command, recording the args object it was invoked with, and
 * rejects every other command as a test error. `args()` is the captured
 * object -- the exact object `invoke` was handed, no serialization in
 * between (see `harness.ts`'s module comment).
 */
function mockCommand(
  command: string,
  answer: () => unknown,
): { args: () => Record<string, unknown> } {
  let captured: Record<string, unknown> | undefined
  mockIPC((cmd, args) => {
    if (cmd === command) {
      captured = args as Record<string, unknown>
      return answer()
    }
    throw new Error(`unexpected command: ${cmd}`)
  })
  return {
    args: () => {
      if (!captured) throw new Error(`${command} was not invoked`)
      return captured
    },
  }
}

/** No request or payload key of this surface may be path-shaped (HAP-001-R5): names at the workspace root, tokens, digests, ids only. */
function expectNoPathShapedKey(args: object): void {
  for (const key of Object.keys(args)) {
    expect(key.toLowerCase()).not.toContain('path')
  }
}

/** The digest of an entry the whole-outbox inventory listed at the outbox root. */
const DROPPED_DIGEST = `9d3f2a10${'e'.repeat(56)}`

/**
 * `artifact_approve { runId: null, … }`'s payload (`docs/spike-log.md` §
 * Slice 5c, IPC shapes): no run, the unattributed fact, nothing standing
 * in for a producer, and `handleHeld` saying the re-opened handle is held
 * for the publication.
 */
const UNATTRIBUTED_ARTIFACT_APPROVAL: ArtifactApproval = {
  approvalId: '5f0c3b2a9e1d7c44',
  publicationId: PUBLICATION_ID,
  runId: null,
  name: 'dropped.pdf',
  displayName: 'dropped.pdf',
  sha256Short: '9d3f2a10',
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

const TEMPLATE_VERSION = 'hap-001-guidance-v1'
const FILE_DIGEST = `3c1e9a07${'a'.repeat(56)}`

/** `guidance_status { kind: "guidance" }` for a fresh project: the file does not exist. */
const GUIDANCE_STATUS_ABSENT: GuidanceStatus = {
  kind: 'guidance',
  file: 'AGENTS.md',
  exists: false,
  managed: 'absent',
  templateVersion: TEMPLATE_VERSION,
  fileSha256: null,
  fileSha256Short: null,
  snapshots: 0,
  pinned: 0,
  writeRefusal: null,
}

/** The same status once the note is installed: the full digest an apply or a removal binds to, beside its short form. */
const GUIDANCE_STATUS_CURRENT: GuidanceStatus = {
  kind: 'guidance',
  file: 'AGENTS.md',
  exists: true,
  managed: 'current',
  templateVersion: TEMPLATE_VERSION,
  fileSha256: FILE_DIGEST,
  fileSha256Short: '3c1e9a07',
  snapshots: 1,
  pinned: 0,
  writeRefusal: null,
}

/** The ignore rule's block as the shell proposes it: the sentinels around the one rule (`docs/spike-log.md` § Slice 5c, IPC shapes). */
const IGNORE_PROPOSED = `# omnifrons:begin ignore ${TEMPLATE_VERSION} sha256:${'b'.repeat(64)}\n/.omnifrons/outbox/\n# omnifrons:end ignore`

const IGNORE_PREVIEW: GuidancePreview = {
  kind: 'ignore',
  file: '.gitignore',
  action: 'insert',
  proposed: IGNORE_PROPOSED,
  fileSha256: `a71bc0d2${'c'.repeat(56)}`,
  fileSha256Short: 'a71bc0d2',
  resultSha256Short: '0e9f4c31',
}

/** The note's block, abridged to its shape: the HTML-comment sentinels around the Markdown template. */
const GUIDANCE_PROPOSED = `<!-- omnifrons:begin guidance ${TEMPLATE_VERSION} sha256:${'d'.repeat(64)} -->\n## Generated files\n\n- Write every generated file that is not a Markdown note into \`.omnifrons/outbox\`, relative to this project's root.\n<!-- omnifrons:end guidance -->`

const GUIDANCE_PREVIEW: GuidancePreview = {
  kind: 'guidance',
  file: 'CLAUDE.md',
  action: 'insert',
  proposed: GUIDANCE_PROPOSED,
  fileSha256: null,
  fileSha256Short: null,
  resultSha256Short: '3c1e9a07',
}

const APPLIED_INSERT: GuidanceApplied = {
  kind: 'guidance',
  file: 'AGENTS.md',
  action: 'insert',
  snapshotId: '0123456789abcdef',
  resultSha256Short: '3c1e9a07',
}

/** A removal that deleted the file Omnifrons created: no digest afterwards. */
const APPLIED_REMOVE: GuidanceApplied = {
  kind: 'guidance',
  file: 'AGENTS.md',
  action: 'remove',
  snapshotId: '89abcdef01234567',
  resultSha256Short: null,
}

/** `guidance_snapshots { kind: "guidance" }`: newest first, the older one of an absent file and pinned. */
const SNAPSHOTS: Snapshot[] = [
  {
    id: '89abcdef01234567',
    kind: 'guidance',
    file: 'AGENTS.md',
    existed: true,
    sha256Short: '3c1e9a07',
    size: 1512,
    takenAt: 1725782402000,
    pinned: false,
  },
  {
    id: '0123456789abcdef',
    kind: 'guidance',
    file: 'AGENTS.md',
    existed: false,
    sha256Short: 'e3b0c442',
    size: 0,
    takenAt: 1725782401000,
    pinned: true,
  },
]

describe('artifactApprove with runId null (slice 5c)', () => {
  it('invokes artifact_approve with exactly { runId: null, name, sha256 } -- the key present and null, the full 64-hex digest -- and returns the unattributed approval verbatim: runId null, the bare unattributed kind, handleHeld, fifteen keys, no path-shaped key', async () => {
    const mock = mockCommand('artifact_approve', () => UNATTRIBUTED_ARTIFACT_APPROVAL)

    const approval = await artifactApprove(null, 'dropped.pdf', DROPPED_DIGEST)

    expect(mock.args()).toEqual({ runId: null, name: 'dropped.pdf', sha256: DROPPED_DIGEST })
    expect(Object.keys(mock.args()).sort()).toEqual(['name', 'runId', 'sha256'])
    expect(mock.args().runId).toBeNull()
    expect(mock.args().sha256).toHaveLength(64)
    expectNoPathShapedKey(mock.args())
    expect(approval).toEqual(UNATTRIBUTED_ARTIFACT_APPROVAL)
    expect(approval.runId).toBeNull()
    expect(approval.attribution).toEqual({ kind: 'unattributed' })
    expect(approval.handleHeld).toBe(true)
    expect(approval.recoveredFrom).toBeNull()
    expect(Object.keys(approval)).toHaveLength(15)
  })

  it('returns handleHeld false verbatim when the D22 cap left no room for the re-opened handle -- for a run entry too', async () => {
    const unheld: ArtifactApproval = { ...SAMPLE_ARTIFACT_APPROVAL, handleHeld: false }
    mockCommand('artifact_approve', () => unheld)

    const approval = await artifactApprove(RUN_ID, `${RUN_ID}/report.pdf`, REPORT_DIGEST)

    expect(approval.handleHeld).toBe(false)
    expect(approval.runId).toBe(RUN_ID)
  })

  it("rejects with the typed integrity-mismatch, outbox-escape and invalid-request ShellErrors of the whole-outbox path, each with the shell's fixed message", async () => {
    const errors: ShellError[] = [
      {
        code: 'integrity-mismatch',
        message:
          "the entry's digest differs from the digest the request names; it changed since it was listed",
      },
      { code: 'outbox-escape', message: 'the entry is not a regular file inside the outbox' },
      {
        code: 'invalid-request',
        message: 'the entry belongs to a remembered run; approve it through that run id',
      },
    ]
    for (const error of errors) {
      mockCommand('artifact_approve', () => Promise.reject(error))

      await expect(artifactApprove(null, 'dropped.pdf', DROPPED_DIGEST)).rejects.toMatchObject(
        error,
      )
      expect(isShellError(error)).toBe(true)
      clearMocks()
    }
  })
})

describe('guidanceStatus (slice 5c)', () => {
  it('invokes guidance_status with exactly { kind, file } for the guidance kind and returns the status verbatim: ten keys, the full digest beside its short form, no path-shaped key', async () => {
    const mock = mockCommand('guidance_status', () => GUIDANCE_STATUS_CURRENT)

    const status = await guidanceStatus('guidance', 'AGENTS.md')

    expect(mock.args()).toEqual({ kind: 'guidance', file: 'AGENTS.md' })
    expect(Object.keys(mock.args()).sort()).toEqual(['file', 'kind'])
    expectNoPathShapedKey(mock.args())
    expect(status).toEqual(GUIDANCE_STATUS_CURRENT)
    expect(Object.keys(status).sort()).toEqual([
      'exists',
      'file',
      'fileSha256',
      'fileSha256Short',
      'kind',
      'managed',
      'pinned',
      'snapshots',
      'templateVersion',
      'writeRefusal',
    ])
    expect(status.fileSha256).toHaveLength(64)
    expect(status.fileSha256Short).toBe(status.fileSha256?.slice(0, 8))
  })

  it('invokes guidance_status with exactly { kind: "ignore" } when no file is given -- the key absent, not undefined -- and returns an absent status with its null digests verbatim', async () => {
    const absent: GuidanceStatus = { ...GUIDANCE_STATUS_ABSENT, kind: 'ignore', file: '.gitignore' }
    const mock = mockCommand('guidance_status', () => absent)

    const status = await guidanceStatus('ignore')

    expect(mock.args()).toEqual({ kind: 'ignore' })
    expect(Object.keys(mock.args())).toEqual(['kind'])
    expect(status).toEqual(absent)
    expect(status.fileSha256).toBeNull()
    expect(status.fileSha256Short).toBeNull()
    expect(status.exists).toBe(false)
  })

  it('returns the write refusal of a status under an outbox declared as the project root verbatim, beside the outdated block an earlier version wrote', async () => {
    const legacy: GuidanceStatus = {
      ...GUIDANCE_STATUS_CURRENT,
      kind: 'ignore',
      file: '.gitignore',
      managed: 'outdated',
      writeRefusal: 'outbox-is-project-root',
    }
    mockCommand('guidance_status', () => legacy)

    const status = await guidanceStatus('ignore')

    expect(status).toEqual(legacy)
    expect(status.writeRefusal).toBe('outbox-is-project-root')
  })
})

describe('guidancePreview (slice 5c)', () => {
  it('invokes guidance_preview with exactly { kind, file } and returns the proposal verbatim: seven keys, proposed the block text with its sentinels untouched, fileSha256 null for an absent file', async () => {
    const mock = mockCommand('guidance_preview', () => GUIDANCE_PREVIEW)

    const preview = await guidancePreview('guidance', 'CLAUDE.md')

    expect(mock.args()).toEqual({ kind: 'guidance', file: 'CLAUDE.md' })
    expectNoPathShapedKey(mock.args())
    expect(preview).toEqual(GUIDANCE_PREVIEW)
    expect(Object.keys(preview).sort()).toEqual([
      'action',
      'file',
      'fileSha256',
      'fileSha256Short',
      'kind',
      'proposed',
      'resultSha256Short',
    ])
    expect(preview.proposed).toBe(GUIDANCE_PROPOSED)
    expect(preview.proposed.startsWith('<!-- omnifrons:begin guidance ')).toBe(true)
    expect(preview.proposed.endsWith('<!-- omnifrons:end guidance -->')).toBe(true)
    expect(preview.fileSha256).toBeNull()
  })

  it('invokes guidance_preview with exactly { kind: "ignore" } for the ignore kind and returns the ignore proposal verbatim, its three lines intact', async () => {
    const mock = mockCommand('guidance_preview', () => IGNORE_PREVIEW)

    const preview = await guidancePreview('ignore')

    expect(mock.args()).toEqual({ kind: 'ignore' })
    expect(Object.keys(mock.args())).toEqual(['kind'])
    expect(preview).toEqual(IGNORE_PREVIEW)
    expect(preview.proposed.split('\n')).toEqual([
      `# omnifrons:begin ignore ${TEMPLATE_VERSION} sha256:${'b'.repeat(64)}`,
      '/.omnifrons/outbox/',
      '# omnifrons:end ignore',
    ])
  })
})

describe('guidanceApply and guidanceRemove (slice 5c)', () => {
  it('invokes guidance_apply with exactly { kind, file, fileSha256: null } for a file the surface showed as absent and returns the applied payload verbatim: five keys, the snapshot id 16 hex', async () => {
    const mock = mockCommand('guidance_apply', () => APPLIED_INSERT)

    const applied = await guidanceApply('guidance', 'AGENTS.md', null)

    expect(mock.args()).toEqual({ kind: 'guidance', file: 'AGENTS.md', fileSha256: null })
    expect(Object.keys(mock.args()).sort()).toEqual(['file', 'fileSha256', 'kind'])
    expectNoPathShapedKey(mock.args())
    expect(applied).toEqual(APPLIED_INSERT)
    expect(Object.keys(applied).sort()).toEqual([
      'action',
      'file',
      'kind',
      'resultSha256Short',
      'snapshotId',
    ])
    expect(applied.snapshotId).toHaveLength(16)
  })

  it('invokes guidance_apply with the full 64-hex fileSha256 the surface showed, and for the ignore kind with exactly { kind: "ignore", fileSha256 } and no file key', async () => {
    const noOp: GuidanceApplied = {
      ...APPLIED_INSERT,
      action: 'no-op',
      snapshotId: null,
      resultSha256Short: '3c1e9a07',
    }
    let mock = mockCommand('guidance_apply', () => noOp)
    const applied = await guidanceApply('guidance', 'AGENTS.md', FILE_DIGEST)
    expect(mock.args()).toEqual({ kind: 'guidance', file: 'AGENTS.md', fileSha256: FILE_DIGEST })
    expect(mock.args().fileSha256).toHaveLength(64)
    expect(applied).toEqual(noOp)
    expect(applied.snapshotId).toBeNull()
    clearMocks()

    const ignoreApplied: GuidanceApplied = {
      kind: 'ignore',
      file: '.gitignore',
      action: 'insert',
      snapshotId: 'fedcba9876543210',
      resultSha256Short: '0e9f4c31',
    }
    mock = mockCommand('guidance_apply', () => ignoreApplied)
    const ignoreDigest = `a71bc0d2${'c'.repeat(56)}`
    await guidanceApply('ignore', undefined, ignoreDigest)
    expect(mock.args()).toEqual({ kind: 'ignore', fileSha256: ignoreDigest })
    expect(Object.keys(mock.args()).sort()).toEqual(['fileSha256', 'kind'])
  })

  it('invokes guidance_remove with exactly { kind, file, fileSha256 } and returns the removal verbatim, resultSha256Short null once the file is gone', async () => {
    const mock = mockCommand('guidance_remove', () => APPLIED_REMOVE)

    const removed = await guidanceRemove('guidance', 'AGENTS.md', FILE_DIGEST)

    expect(mock.args()).toEqual({ kind: 'guidance', file: 'AGENTS.md', fileSha256: FILE_DIGEST })
    expect(Object.keys(mock.args()).sort()).toEqual(['file', 'fileSha256', 'kind'])
    expectNoPathShapedKey(mock.args())
    expect(removed).toEqual(APPLIED_REMOVE)
    expect(removed.action).toBe('remove')
    expect(removed.resultSha256Short).toBeNull()
  })
})

describe('guidanceSnapshots, guidancePin and guidanceRestore (slice 5c)', () => {
  it('invokes guidance_snapshots with exactly { kind } and returns the list verbatim, newest first, eight keys per snapshot, no path-shaped key', async () => {
    const mock = mockCommand('guidance_snapshots', () => SNAPSHOTS)

    const snapshots = await guidanceSnapshots('guidance')

    expect(mock.args()).toEqual({ kind: 'guidance' })
    expect(Object.keys(mock.args())).toEqual(['kind'])
    expect(snapshots).toEqual(SNAPSHOTS)
    expect(snapshots.map((snapshot) => snapshot.takenAt)).toEqual([1725782402000, 1725782401000])
    expect(Object.keys(snapshots[0]!).sort()).toEqual([
      'existed',
      'file',
      'id',
      'kind',
      'pinned',
      'sha256Short',
      'size',
      'takenAt',
    ])
    for (const snapshot of snapshots) {
      expectNoPathShapedKey(snapshot)
      expect(snapshot.id).toMatch(/^[0-9a-f]{16}$/)
    }
  })

  it('invokes guidance_pin with exactly { id, pinned } and returns the updated snapshot verbatim', async () => {
    const pinned: Snapshot = { ...SNAPSHOTS[0]!, pinned: true }
    const mock = mockCommand('guidance_pin', () => pinned)

    const snapshot = await guidancePin('89abcdef01234567', true)

    expect(mock.args()).toEqual({ id: '89abcdef01234567', pinned: true })
    expect(Object.keys(mock.args()).sort()).toEqual(['id', 'pinned'])
    expect(snapshot).toEqual(pinned)
    expect(snapshot.pinned).toBe(true)
  })

  it('invokes guidance_restore with exactly { id, fileSha256 } -- null for an absent file, else the full 64-hex digest -- and returns the restore verbatim', async () => {
    const restored: GuidanceApplied = {
      kind: 'guidance',
      file: 'AGENTS.md',
      action: 'restore',
      snapshotId: 'fedcba9876543210',
      resultSha256Short: null,
    }
    let mock = mockCommand('guidance_restore', () => restored)
    const first = await guidanceRestore('0123456789abcdef', null)
    expect(mock.args()).toEqual({ id: '0123456789abcdef', fileSha256: null })
    expect(Object.keys(mock.args()).sort()).toEqual(['fileSha256', 'id'])
    expectNoPathShapedKey(mock.args())
    expect(first).toEqual(restored)
    expect(first.action).toBe('restore')
    clearMocks()

    mock = mockCommand('guidance_restore', () => ({ ...restored, resultSha256Short: '3c1e9a07' }))
    const second = await guidanceRestore('0123456789abcdef', FILE_DIGEST)
    expect(mock.args()).toEqual({ id: '0123456789abcdef', fileSha256: FILE_DIGEST })
    expect(mock.args().fileSha256).toHaveLength(64)
    expect(second.resultSha256Short).toBe('3c1e9a07')
  })
})

describe('ShellErrorCode guidance codes (slice 5c)', () => {
  it("rejects each guidance command with the typed ShellError of its own catalogue: the six new codes with the shell's fixed messages, plus run-active on the writing commands, none carrying detail", async () => {
    const cases: { command: string; call: () => Promise<unknown>; error: ShellError }[] = [
      {
        command: 'guidance_status',
        call: () => guidanceStatus('guidance', 'notes.txt'),
        error: {
          code: 'guidance-file-invalid',
          message: 'the guidance file must end in .md',
        },
      },
      {
        command: 'guidance_apply',
        call: () => guidanceApply('guidance', 'AGENTS.md', FILE_DIGEST),
        error: {
          code: 'guidance-file-changed',
          message: 'the managed file changed since it was shown; read its status again and retry',
        },
      },
      {
        command: 'guidance_apply',
        call: () => guidanceApply('guidance', 'AGENTS.md', FILE_DIGEST),
        error: {
          code: 'guidance-block-modified',
          message:
            'the managed block was modified inside its sentinels; resolve it by hand or restore a snapshot',
        },
      },
      {
        command: 'guidance_remove',
        call: () => guidanceRemove('guidance', 'AGENTS.md', FILE_DIGEST),
        error: {
          code: 'guidance-block-malformed',
          message:
            "the managed block's sentinels are not one intact pair; resolve it by hand or restore a snapshot",
        },
      },
      {
        command: 'guidance_remove',
        call: () => guidanceRemove('guidance', 'AGENTS.md', FILE_DIGEST),
        error: { code: 'guidance-unmanaged', message: 'the file carries no managed block' },
      },
      {
        command: 'guidance_pin',
        call: () => guidancePin('0000000000000000', true),
        error: {
          code: 'guidance-unmanaged',
          message: 'no snapshot with that id is recorded for this project',
        },
      },
      {
        command: 'guidance_snapshots',
        call: () => guidanceSnapshots('ignore'),
        error: { code: 'snapshot-unavailable', message: 'a snapshot manifest is corrupt' },
      },
      {
        command: 'guidance_restore',
        call: () => guidanceRestore('0123456789abcdef', null),
        error: {
          code: 'run-active',
          message: 'a run is active; approve or publish once it has ended',
        },
      },
    ]
    for (const { command, call, error } of cases) {
      mockCommand(command, () => Promise.reject(error))

      // The awaited rejection itself, not the fixture that produced it
      // (slice 5c review, R3-018): asserting against `error` would make
      // "none carrying detail" a property of this table rather than of what
      // the wrapper rejects with, and a partial match would not catch a
      // wrapper that added a key of its own.
      const rejected: unknown = await call().then(
        () => {
          throw new Error(`${command} resolved instead of rejecting`)
        },
        (reason: unknown) => reason,
      )

      expect(rejected).toEqual(error)
      expect(Object.keys(rejected as object).sort()).toEqual(['code', 'message'])
      expect(isShellError(rejected)).toBe(true)
      expect((rejected as ShellError).detail).toBeUndefined()
      clearMocks()
    }
  })
})

describe('slice 5c closed sets', () => {
  it('compile-time guard, enforced by tsc -b in pnpm -r build and not by vitest: switches over GuidanceKind (two tokens), ManagedStatus (five) and GuidanceAction (five) with never defaults compile, and at runtime map each token to itself', () => {
    function kindLabel(kind: GuidanceKind): string {
      switch (kind) {
        case 'guidance':
        case 'ignore':
          return kind
        default: {
          const unreachable: never = kind
          return unreachable
        }
      }
    }
    function managedLabel(status: ManagedStatus): string {
      switch (status) {
        case 'absent':
        case 'current':
        case 'outdated':
        case 'modified':
        case 'malformed':
          return status
        default: {
          const unreachable: never = status
          return unreachable
        }
      }
    }
    function actionLabel(action: GuidanceAction): string {
      switch (action) {
        case 'insert':
        case 'replace':
        case 'no-op':
        case 'remove':
        case 'restore':
          return action
        default: {
          const unreachable: never = action
          return unreachable
        }
      }
    }

    const kinds: GuidanceKind[] = ['guidance', 'ignore']
    const statuses: ManagedStatus[] = ['absent', 'current', 'outdated', 'modified', 'malformed']
    const actions: GuidanceAction[] = ['insert', 'replace', 'no-op', 'remove', 'restore']
    expect(kinds.map(kindLabel)).toEqual(kinds)
    expect(statuses.map(managedLabel)).toEqual(statuses)
    expect(actions.map(actionLabel)).toEqual(actions)
  })
})

// -- Slice 5d: wrong-root detection, `misplaced`, and its three remedies --

/** HAP-001-R34's disclosure, carried in every mode including `sandbox-enforced`. */
const IN_PROJECT_DISCLOSURE =
  'a write inside the project but outside the outbox is detected after the run, never prevented'

/** HAP-001-R33's additional disclosure, carried under `advisory` only. */
const OUTSIDE_PROJECT_DISCLOSURE =
  'a write outside the project is possible and is detected after the run, not prevented'

/** `wrongroot_status` for a project no scan has run over yet (`docs/spike-log.md` § Slice 5d, IPC shapes). */
const STATUS_ADVISORY: WrongRootStatus = {
  outputDiscipline: 'advisory',
  scopeMode: 'advisory',
  disclosures: [IN_PROJECT_DISCLOSURE, OUTSIDE_PROJECT_DISCLOSURE],
  scanned: false,
  findings: 0,
}

describe('wrongRootStatus (slice 5d)', () => {
  it('invokes wrongroot_status with no arguments and returns the report verbatim: five keys, both disclosures under advisory scope, no path-shaped key', async () => {
    const mocked = mockCommand('wrongroot_status', () => STATUS_ADVISORY)

    const status = await wrongRootStatus()

    expect(mocked.args()).toEqual({})
    expect(status).toEqual(STATUS_ADVISORY)
    expect(Object.keys(status).sort()).toEqual([
      'disclosures',
      'findings',
      'outputDiscipline',
      'scanned',
      'scopeMode',
    ])
    expectNoPathShapedKey(status)
  })

  it('returns an enforced report verbatim: HAP-001-R34\'s disclosure alone, one entry and never zero, with the scan counts it carries', async () => {
    mockCommand('wrongroot_status', () => ({
      outputDiscipline: 'enforced',
      scopeMode: 'sandbox-enforced',
      disclosures: [IN_PROJECT_DISCLOSURE],
      scanned: true,
      findings: 2,
    }))

    const status = await wrongRootStatus()

    expect(status.outputDiscipline).toBe('enforced')
    expect(status.scopeMode).toBe('sandbox-enforced')
    expect(status.disclosures).toEqual([IN_PROJECT_DISCLOSURE])
    expect(status.scanned).toBe(true)
    expect(status.findings).toBe(2)
  })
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

describe('wrongRootScan (slice 5d)', () => {
  it('invokes wrongroot_scan with no arguments and returns the counts verbatim: exactly six keys, no name and no path among them', async () => {
    const mocked = mockCommand('wrongroot_scan', () => SCAN_SUMMARY)

    const summary = await wrongRootScan()

    expect(mocked.args()).toEqual({})
    expect(summary).toEqual(SCAN_SUMMARY)
    expect(Object.keys(summary).sort()).toEqual([
      'excluded',
      'findings',
      'ignored',
      'scanned',
      'truncated',
      'unreadable',
    ])
    expectNoPathShapedKey(summary)
  })

  it('returns truncated true verbatim for a walk that stopped at its bound, with the partial counts it did reach', async () => {
    mockCommand('wrongroot_scan', () => ({ ...SCAN_SUMMARY, scanned: 20000, truncated: true }))

    const summary = await wrongRootScan()

    expect(summary.truncated).toBe(true)
    expect(summary.scanned).toBe(20000)
  })

  it('rejects with the typed scan-failed, outbox-invalid, work-area-invalid and workspace-unavailable ShellErrors, none carrying detail', async () => {
    const errors: ShellError[] = [
      { code: 'scan-failed', message: 'the project could not be scanned' },
      { code: 'outbox-invalid', message: 'the classification policy could not be loaded' },
      { code: 'work-area-invalid', message: 'the ignore ledger could not be read' },
      { code: 'workspace-unavailable', message: 'no workspace has been picked yet' },
    ]
    for (const error of errors) {
      mockCommand('wrongroot_scan', () => Promise.reject(error))

      const rejected: unknown = await wrongRootScan().then(
        () => {
          throw new Error('wrongroot_scan resolved instead of rejecting')
        },
        (reason: unknown) => reason,
      )

      expect(rejected).toEqual(error)
      expect(Object.keys(rejected as object).sort()).toEqual(['code', 'message'])
      expect(isShellError(rejected)).toBe(true)
      expect((rejected as ShellError).detail).toBeUndefined()
      clearMocks()
    }
  })
})

/** The full digest of the misplaced PDF the fixture scan found under `docs/`. */
const MISPLACED_DIGEST = 'ab'.repeat(32)

/** One `misplaced_list` row (`docs/spike-log.md` § Slice 5d, IPC shapes): a project-relative name, never a device path. */
const MISPLACED_ROW: MisplacedRow = {
  name: 'docs/report.pdf',
  size: 4096,
  sha256: MISPLACED_DIGEST,
  sha256Short: 'abababab',
  detectedType: 'pdf',
  class: 'generated-heavy',
  reason: 'in-project-outside-outbox',
  remedies: ['quarantine', 'publish', 'ignore'],
}

describe('misplacedList (slice 5d)', () => {
  it('invokes misplaced_list with no arguments and returns the rows verbatim, in walk order: eight keys per row, the full digest beside its short form, the three remedies, no path-shaped key', async () => {
    const second: MisplacedRow = {
      ...MISPLACED_ROW,
      name: 'build/bundle.zip',
      size: 90210,
      sha256: 'cd'.repeat(32),
      sha256Short: 'cdcdcdcd',
      detectedType: 'zip',
    }
    const mocked = mockCommand('misplaced_list', () => [MISPLACED_ROW, second])

    const rows = await misplacedList()

    expect(mocked.args()).toEqual({})
    expect(rows).toEqual([MISPLACED_ROW, second])
    expect(rows[0]?.sha256).toHaveLength(64)
    expect(Object.keys(rows[0]!).sort()).toEqual([
      'class',
      'detectedType',
      'name',
      'reason',
      'remedies',
      'sha256',
      'sha256Short',
      'size',
    ])
    expectNoPathShapedKey(rows[0]!)
  })

  it('returns an empty list verbatim when no scan has run, or when the last one left nothing standing', async () => {
    mockCommand('misplaced_list', () => [])

    expect(await misplacedList()).toEqual([])
  })
})

describe('misplacedRemedy (slice 5d)', () => {
  it('invokes misplaced_remedy with exactly { name, sha256, remedy } -- the row\'s own full 64-hex digest, never a path -- and returns the quarantine outcome verbatim: six keys, originalKept false, the detail token', async () => {
    const quarantined: MisplacedRemedy = {
      remedy: 'quarantine',
      outcome: 'quarantined',
      name: 'abababab-report.pdf',
      sha256: MISPLACED_DIGEST,
      originalKept: false,
      detail: 'renamed',
    }
    const mocked = mockCommand('misplaced_remedy', () => quarantined)

    const result = await misplacedRemedy('docs/report.pdf', MISPLACED_DIGEST, 'quarantine')

    expect(mocked.args()).toEqual({
      name: 'docs/report.pdf',
      sha256: MISPLACED_DIGEST,
      remedy: 'quarantine',
    })
    expect(Object.keys(mocked.args()).sort()).toEqual(['name', 'remedy', 'sha256'])
    expect(result).toEqual(quarantined)
    expect(Object.keys(result).sort()).toEqual([
      'detail',
      'name',
      'originalKept',
      'remedy',
      'sha256',
      'outcome',
    ].sort())
    expectNoPathShapedKey(mocked.args())
    expectNoPathShapedKey(result)
  })

  it('returns the publish outcome verbatim: copied-to-outbox, the new entry\'s name and digest, originalKept true and a null detail -- the original stays where it was found', async () => {
    mockCommand('misplaced_remedy', () => ({
      remedy: 'publish',
      outcome: 'copied-to-outbox',
      name: 'abababab-report.pdf',
      sha256: MISPLACED_DIGEST,
      originalKept: true,
      detail: null,
    }))

    const result = await misplacedRemedy('docs/report.pdf', MISPLACED_DIGEST, 'publish')

    expect(result.outcome).toBe('copied-to-outbox')
    expect(result.name).toBe('abababab-report.pdf')
    expect(result.originalKept).toBe(true)
    expect(result.detail).toBeNull()
  })

  it('returns the ignore outcome verbatim: ignored, a null name -- the remedy produced nothing -- the finding\'s own digest, originalKept true and a null detail', async () => {
    mockCommand('misplaced_remedy', () => ({
      remedy: 'ignore',
      outcome: 'ignored',
      name: null,
      sha256: MISPLACED_DIGEST,
      originalKept: true,
      detail: null,
    }))

    const result = await misplacedRemedy('docs/report.pdf', MISPLACED_DIGEST, 'ignore')

    expect(result.outcome).toBe('ignored')
    expect(result.name).toBeNull()
    expect(result.sha256).toBe(MISPLACED_DIGEST)
    expect(result.originalKept).toBe(true)
  })

  it('returns every one of the nine detail tokens verbatim, beside the originalKept the shell pairs with it: the five that removed the original (renamed-unverified among them, since the rename returned) and the four HAP-001-R19 residuals that kept it', async () => {
    // Each token beside the `originalKept` `quarantine_detail` in
    // `src-tauri/src/ipc/wrong_root.rs` produces for it, arm for arm --
    // `renamed-unverified` included, which is `false` because a rename
    // removes the original name whatever the verification afterwards found.
    const cases: { detail: RemedyDetail; originalKept: boolean }[] = [
      { detail: 'renamed', originalKept: false },
      { detail: 'renamed-unverified', originalKept: false },
      { detail: 'different-volume', originalKept: false },
      { detail: 'rename-unsupported', originalKept: false },
      { detail: 'rename-failed', originalKept: false },
      { detail: 'unlink-failed', originalKept: true },
      { detail: 'original-already-gone', originalKept: true },
      { detail: 'original-changed-during-the-move', originalKept: true },
      { detail: 'identity-check-unavailable', originalKept: true },
    ]
    expect(cases).toHaveLength(9)
    for (const { detail, originalKept } of cases) {
      mockCommand('misplaced_remedy', () => ({
        remedy: 'quarantine',
        outcome: 'quarantined',
        name: 'abababab-report.pdf',
        sha256: MISPLACED_DIGEST,
        originalKept,
        detail,
      }))

      const result = await misplacedRemedy('docs/report.pdf', MISPLACED_DIGEST, 'quarantine')

      expect(result.detail).toBe(detail)
      expect(result.originalKept).toBe(originalKept)
      clearMocks()
    }
  })

  it("rejects with each of the ten codes misplaced_remedy actually reaches -- outbox-linked, outbox-invalid and workspace-unavailable among them -- each with the shell's fixed message and none carrying detail", async () => {
    // The set is taken from `src-tauri/src/ipc/wrong_root.rs`, not from the
    // brief: every arm of the four `From<...> for ShellError` impls plus
    // the command body's own refusals. `outbox-linked` is the one that had
    // been missed on every list -- it is HAP-001-R20's hard-link refusal
    // applied to a misplaced file, and it is reachable from **both**
    // remedies, since `open_misplaced` raises it for the quarantine path
    // and the copy-in raises it again for the publish path.
    const errors: ShellError[] = [
      {
        code: 'misplaced-unknown',
        message: 'no scan reported that file at that digest; scan again and retry',
      },
      {
        code: 'quarantine-unavailable',
        message: 'the quarantine directory resolves inside a registered workspace root',
      },
      { code: 'refused', message: "the file's content changed since it was found" },
      {
        code: 'outbox-unavailable',
        message: 'an outbox entry of that name already exists with other content',
      },
      { code: 'outbox-linked', message: "the file's link count is greater than one" },
      { code: 'outbox-invalid', message: 'the outbox declaration could not be loaded' },
      { code: 'work-area-invalid', message: 'the ignore ledger could not be written' },
      { code: 'invalid-request', message: 'the digest is not 64 hex characters' },
      { code: 'run-active', message: 'a run is active; approve or publish once it has ended' },
      { code: 'workspace-unavailable', message: 'no workspace is active' },
    ]
    expect(errors).toHaveLength(10)
    for (const error of errors) {
      mockCommand('misplaced_remedy', () => Promise.reject(error))

      const rejected: unknown = await misplacedRemedy(
        'docs/report.pdf',
        MISPLACED_DIGEST,
        'quarantine',
      ).then(
        () => {
          throw new Error('misplaced_remedy resolved instead of rejecting')
        },
        (reason: unknown) => reason,
      )

      expect(rejected).toEqual(error)
      expect(Object.keys(rejected as object).sort()).toEqual(['code', 'message'])
      expect(isShellError(rejected)).toBe(true)
      expect((rejected as ShellError).detail).toBeUndefined()
      clearMocks()
    }
  })
})

describe('HarnessFrame harness-log event kind (task 5d)', () => {
  it('delivers the harness-log event with exactly runId and name verbatim -- the fixed relative name, no path', async () => {
    const { channel, received } = await spawnAdapterAndCapture('claude-code')

    const frame: HarnessFrame = {
      stream: 'event',
      body: {
        id: 42,
        seq: 0,
        droppedBefore: 0,
        kind: 'harness-log',
        payload: {
          runId: 'run-1-000000000-0',
          name: 'harness-logs/run-1-000000000-0.jsonl',
        },
      },
    }
    channel.onmessage(frame)

    expect(received).toEqual([frame])
    const delivered = received[0]
    if (delivered?.stream !== 'event' || delivered.body.kind !== 'harness-log') {
      throw new Error('expected a harness-log event frame')
    }
    expect(Object.keys(delivered.body.payload).sort()).toEqual(['name', 'runId'])
    expectNoPathShapedKey(delivered.body.payload)
    expect(delivered.body.payload.name).toBe(`harness-logs/${delivered.body.payload.runId}.jsonl`)
  })
})

describe('HarnessFrame misplaced event kind (slice 5d)', () => {
  it('delivers a misplaced event frame with exactly the six camelCase count fields verbatim -- no name and no path rides it', async () => {
    const { channel, received } = await spawnAdapterAndCapture('claude-code')

    const frame: HarnessFrame = {
      stream: 'event',
      body: {
        id: 42,
        seq: 10,
        droppedBefore: 0,
        kind: 'misplaced',
        payload: {
          scanned: 12,
          findings: 2,
          ignored: 1,
          excluded: 3,
          unreadable: 0,
          truncated: false,
        },
      },
    }
    channel.onmessage(frame)

    expect(received).toEqual([frame])
    const delivered = received[0]
    if (delivered?.stream !== 'event' || delivered.body.kind !== 'misplaced') {
      throw new Error('expected a misplaced event frame')
    }
    expect(Object.keys(delivered.body.payload).sort()).toEqual([
      'excluded',
      'findings',
      'ignored',
      'scanned',
      'truncated',
      'unreadable',
    ])
    expectNoPathShapedKey(delivered.body.payload)
  })

  it('delivers the fixed diagnostic a scan that could not run emits in its place, as a diagnostic and never as a misplaced frame claiming nothing was found', async () => {
    const { channel, received } = await spawnAdapterAndCapture('claude-code')

    const frame: HarnessFrame = {
      stream: 'event',
      body: {
        id: 42,
        seq: 10,
        droppedBefore: 0,
        kind: 'diagnostic',
        payload: {
          text: 'the project could not be scanned for output written outside the outbox',
        },
      },
    }
    channel.onmessage(frame)

    expect(received).toEqual([frame])
    const delivered = received[0]
    if (delivered?.stream !== 'event' || delivered.body.kind !== 'diagnostic') {
      throw new Error('expected a diagnostic event frame')
    }
    expect(delivered.body.payload.text).toBe(
      'the project could not be scanned for output written outside the outbox',
    )
  })
})

describe('slice 5d closed sets', () => {
  it('compile-time guard, enforced by tsc -b in pnpm -r build and not by vitest: switches over OutputDiscipline (two tokens), Remedy (three), RemedyOutcome (three), RemedyDetail (eight) and WrongRootReason (one) with never defaults compile, and at runtime map each token to itself; misplaced is the run-end scan\'s one frame kind', () => {
    function disciplineLabel(discipline: OutputDiscipline): string {
      switch (discipline) {
        case 'enforced':
        case 'advisory':
          return discipline
        default: {
          const unreachable: never = discipline
          return unreachable
        }
      }
    }
    function remedyLabel(remedy: Remedy): string {
      switch (remedy) {
        case 'quarantine':
        case 'publish':
        case 'ignore':
          return remedy
        default: {
          const unreachable: never = remedy
          return unreachable
        }
      }
    }
    function outcomeLabel(outcome: RemedyOutcome): string {
      switch (outcome) {
        case 'quarantined':
        case 'copied-to-outbox':
        case 'ignored':
          return outcome
        default: {
          const unreachable: never = outcome
          return unreachable
        }
      }
    }
    function detailLabel(detail: RemedyDetail): string {
      switch (detail) {
        case 'renamed':
        case 'renamed-unverified':
        case 'different-volume':
        case 'rename-unsupported':
        case 'rename-failed':
        case 'unlink-failed':
        case 'original-already-gone':
        case 'original-changed-during-the-move':
        case 'identity-check-unavailable':
          return detail
        default: {
          const unreachable: never = detail
          return unreachable
        }
      }
    }
    function reasonLabel(reason: WrongRootReason): string {
      switch (reason) {
        case 'in-project-outside-outbox':
          return reason
        default: {
          const unreachable: never = reason
          return unreachable
        }
      }
    }

    const disciplines: OutputDiscipline[] = ['enforced', 'advisory']
    const remedies: Remedy[] = ['quarantine', 'publish', 'ignore']
    const outcomes: RemedyOutcome[] = ['quarantined', 'copied-to-outbox', 'ignored']
    const details: RemedyDetail[] = [
      'renamed',
      'renamed-unverified',
      'different-volume',
      'rename-unsupported',
      'rename-failed',
      'unlink-failed',
      'original-already-gone',
      'original-changed-during-the-move',
      'identity-check-unavailable',
    ]
    const reasons: WrongRootReason[] = ['in-project-outside-outbox']
    expect(disciplines.map(disciplineLabel)).toEqual(disciplines)
    expect(remedies.map(remedyLabel)).toEqual(remedies)
    expect(outcomes.map(outcomeLabel)).toEqual(outcomes)
    expect(details.map(detailLabel)).toEqual(details)
    expect(reasons.map(reasonLabel)).toEqual(reasons)
    const kind: Extract<AgentEvent, { kind: 'misplaced' }>['kind'] = 'misplaced'
    expect(kind).toBe('misplaced')
  })
})

// -- Slice 5e: catalog repair and recovery re-approval --

/** The digest of the catalog `catalog_repair_preview` read, and the binding the apply has to send back. */
const CATALOG_DIGEST = 'ab'.repeat(32)

/** The digest the repaired catalog carries afterwards -- a different file, so a different digest. */
const REPAIRED_DIGEST = 'cd'.repeat(32)

/**
 * `catalog_repair_preview`'s answer (`docs/spike-log.md` § Slice 5e, IPC
 * shapes): what a repair would drop and what refuses it, each line named by
 * its one-based number and never by its content -- the Catalog is
 * synchronized, untrusted text (HAP-001-R40).
 */
const CATALOG_PREVIEW: CatalogRepairPreview = {
  sha256: CATALOG_DIGEST,
  repairable: false,
  drops: [{ line: 4, rule: 'duplicate-record', publicationId: 'cd'.repeat(32) }],
  refusals: [{ line: 7, reason: 'catalog-id-mismatch' }],
  keptRecords: 2,
}

/**
 * One recovery entry this device's journal knows about (HAP-001-R18),
 * carrying the name and class the approval would use (R1-004).
 */
const RECOVERY_ENTRY: RecoveryEntry = {
  sha256: CATALOG_DIGEST,
  size: 4096,
  recoveredFrom: 'cd'.repeat(32),
  recoveredAt: 1_725_782_400_000,
  displayName: 'report.pdf',
  class: 'generated-heavy',
  usable: true,
}

/**
 * `recovery_approve`'s payload: the existing `ArtifactApprovalDto` with the
 * one additive key `recoveredFrom` -- a location fact, never provenance:
 * the record this registers carries `producer: unattributed` (HAP-001-R11,
 * R36), which is what `attribution` says here.
 */
const RECOVERY_APPROVAL: ArtifactApproval = {
  approvalId: '7c44aa0195e1b3d2',
  publicationId: PUBLICATION_ID,
  runId: null,
  name: CATALOG_DIGEST,
  displayName: 'report.pdf',
  sha256Short: 'abababab',
  size: 4096,
  detectedType: 'pdf',
  class: 'generated-heavy',
  attribution: { kind: 'unattributed' },
  assetRootId: 'main',
  actAs: 'device-local-user',
  approvedAt: 1_725_782_401_000,
  recoveredFrom: '99'.repeat(32),
  handleHeld: true,
}

describe('catalogRepairPreview (slice 5e)', () => {
  it('invokes catalog_repair_preview with no arguments and returns the plan verbatim: five keys, each line named by number, no line content and no path-shaped key', async () => {
    const mocked = mockCommand('catalog_repair_preview', () => CATALOG_PREVIEW)

    const preview = await catalogRepairPreview()

    expect(mocked.args()).toEqual({})
    expect(preview).toEqual(CATALOG_PREVIEW)
    expect(Object.keys(preview).sort()).toEqual([
      'drops',
      'keptRecords',
      'refusals',
      'repairable',
      'sha256',
    ])
    expect(Object.keys(preview.drops[0]!).sort()).toEqual(['line', 'publicationId', 'rule'])
    expect(Object.keys(preview.refusals[0]!).sort()).toEqual(['line', 'reason'])
    expectNoPathShapedKey(preview)
    expectNoPathShapedKey(preview.drops[0]!)
    expectNoPathShapedKey(preview.refusals[0]!)
  })

  it("returns repairable true with a dangling-alias drop whose publicationId is null -- which is exactly why no record carries it -- and no refusal", async () => {
    mockCommand('catalog_repair_preview', () => ({
      sha256: CATALOG_DIGEST,
      repairable: true,
      drops: [{ line: 3, rule: 'dangling-alias', publicationId: null }],
      refusals: [],
      keptRecords: 1,
    }))

    const preview = await catalogRepairPreview()

    expect(preview.repairable).toBe(true)
    expect(preview.drops).toEqual([{ line: 3, rule: 'dangling-alias', publicationId: null }])
    expect(preview.refusals).toEqual([])
  })

  it('rejects with the typed catalog-unavailable and workspace-unavailable ShellErrors, neither carrying detail', async () => {
    const errors: ShellError[] = [
      { code: 'catalog-unavailable', message: 'the project has no catalog to repair' },
      { code: 'workspace-unavailable', message: 'no workspace has been picked yet' },
    ]
    for (const error of errors) {
      mockCommand('catalog_repair_preview', () => Promise.reject(error))

      const rejected: unknown = await catalogRepairPreview().then(
        () => {
          throw new Error('catalog_repair_preview resolved instead of rejecting')
        },
        (reason: unknown) => reason,
      )

      expect(rejected).toEqual(error)
      expect(isShellError(rejected)).toBe(true)
      expect((rejected as ShellError).detail).toBeUndefined()
      clearMocks()
    }
  })
})

describe('catalogRepair (slice 5e)', () => {
  it('invokes catalog_repair with exactly { sha256 } -- the preview\'s own 64-hex digest -- and returns the outcome verbatim: four keys, the binding it carried, the digest the file now has, two counts, no path', async () => {
    const mocked = mockCommand('catalog_repair', () => ({
      originalSha256: CATALOG_DIGEST,
      sha256: REPAIRED_DIGEST,
      droppedLines: 1,
      keptRecords: 2,
    }))

    const repaired = await catalogRepair(CATALOG_DIGEST)

    expect(mocked.args()).toEqual({ sha256: CATALOG_DIGEST })
    expect(Object.keys(mocked.args()).sort()).toEqual(['sha256'])
    expect(mocked.args().sha256).toHaveLength(64)
    expect(repaired).toEqual({
      originalSha256: CATALOG_DIGEST,
      sha256: REPAIRED_DIGEST,
      droppedLines: 1,
      keptRecords: 2,
    })
    expect(Object.keys(repaired).sort()).toEqual([
      'droppedLines',
      'keptRecords',
      'originalSha256',
      'sha256',
    ])
    expectNoPathShapedKey(mocked.args())
    expectNoPathShapedKey(repaired)
  })

  it('rejects with each of the seven typed ShellErrors its Rust body reaches -- catalog-changed and repair-refused among them -- none carrying detail', async () => {
    const errors: ShellError[] = [
      {
        code: 'catalog-changed',
        message: 'the catalog changed since it was previewed; preview it again',
      },
      {
        code: 'repair-refused',
        message:
          'a line of the catalog registers an artifact and needs an owner decision, not a repair',
      },
      { code: 'catalog-unavailable', message: 'the catalog could not be written' },
      { code: 'invalid-request', message: 'the digest is not 64 hex characters' },
      { code: 'run-active', message: 'a run is active; approve or publish once it has ended' },
      {
        code: 'work-area-invalid',
        message: 'the pre-repair copy could not be written to the product work area',
      },
      { code: 'workspace-unavailable', message: 'no workspace has been picked yet' },
    ]
    for (const error of errors) {
      mockCommand('catalog_repair', () => Promise.reject(error))

      const rejected: unknown = await catalogRepair(CATALOG_DIGEST).then(
        () => {
          throw new Error('catalog_repair resolved instead of rejecting')
        },
        (reason: unknown) => reason,
      )

      expect(rejected).toEqual(error)
      expect(isShellError(rejected)).toBe(true)
      expect((rejected as ShellError).detail).toBeUndefined()
      clearMocks()
    }
  })
})

describe('recoveryList (slice 5e)', () => {
  it('invokes recovery_list with no arguments and returns every entry verbatim: seven keys, the digest it is filed under, the name and class the approval would use, the publication it was recovered from, no path-shaped key', async () => {
    const mocked = mockCommand('recovery_list', () => [RECOVERY_ENTRY])

    const entries = await recoveryList()

    expect(mocked.args()).toEqual({})
    expect(entries).toEqual([RECOVERY_ENTRY])
    // Seven since R1-004: `displayName` and `class` joined the five, so
    // the surface can show what the approval would register and write
    // before the decision is made.
    expect(Object.keys(entries[0]!).sort()).toEqual([
      'class',
      'displayName',
      'recoveredAt',
      'recoveredFrom',
      'sha256',
      'size',
      'usable',
    ])
    expect(entries[0]!.sha256).toHaveLength(64)
    expect(entries[0]!.recoveredFrom).toHaveLength(64)
    expectNoPathShapedKey(entries[0]!)
  })

  it('returns size null and usable false verbatim for an entry that did not open as a regular file, and usable false for one whose bytes no longer hash to its name', async () => {
    mockCommand('recovery_list', () => [
      { ...RECOVERY_ENTRY, size: null, usable: false },
      { ...RECOVERY_ENTRY, sha256: 'ef'.repeat(32), size: 11, usable: false },
    ])

    const entries = await recoveryList()

    expect(entries[0]!.size).toBeNull()
    expect(entries[0]!.usable).toBe(false)
    expect(entries[1]!.size).toBe(11)
    expect(entries[1]!.usable).toBe(false)
  })

  it('rejects with the typed work-area-invalid and workspace-unavailable ShellErrors', async () => {
    const errors: ShellError[] = [
      { code: 'work-area-invalid', message: 'the publication journal could not be read' },
      { code: 'workspace-unavailable', message: 'no workspace has been picked yet' },
    ]
    for (const error of errors) {
      mockCommand('recovery_list', () => Promise.reject(error))

      const rejected: unknown = await recoveryList().then(
        () => {
          throw new Error('recovery_list resolved instead of rejecting')
        },
        (reason: unknown) => reason,
      )

      expect(rejected).toEqual(error)
      expect(isShellError(rejected)).toBe(true)
      clearMocks()
    }
  })
})

describe('recoveryApprove (slice 5e)', () => {
  // One key (R1-006 / R3-069): the second, `sha256`, was the same digest
  // under another name -- a `RecoveryEntry` carries one digest and it is
  // the name the entry is filed under, so no caller could ever make the
  // two differ, and swapping them passed the whole suite.
  it("invokes recovery_approve with exactly { digest } -- the entry's own digest -- and returns the approval verbatim: fifteen keys, recoveredFrom the escaped publication, runId null, attribution unattributed", async () => {
    const mocked = mockCommand('recovery_approve', () => RECOVERY_APPROVAL)

    const approval = await recoveryApprove(CATALOG_DIGEST)

    expect(mocked.args()).toEqual({ digest: CATALOG_DIGEST })
    expect(Object.keys(mocked.args())).toEqual(['digest'])
    expect(approval).toEqual(RECOVERY_APPROVAL)
    // Fifteen keys since slice 5e: `recoveredFrom` joined the fourteen of
    // slice 5c (`docs/spike-log.md` § Slice 5e, IPC shapes).
    expect(Object.keys(approval)).toHaveLength(15)
    expect(Object.keys(approval).sort()).toEqual([
      'actAs',
      'approvalId',
      'approvedAt',
      'assetRootId',
      'attribution',
      'class',
      'detectedType',
      'displayName',
      'handleHeld',
      'name',
      'publicationId',
      'recoveredFrom',
      'runId',
      'sha256Short',
      'size',
    ])
    expect(approval.recoveredFrom).toBe('99'.repeat(32))
    expect(approval.runId).toBeNull()
    expect(approval.attribution).toEqual({ kind: 'unattributed' })
    expectNoPathShapedKey(mocked.args())
    expectNoPathShapedKey(approval)
  })

  it('types recoveredFrom as null for an outbox approval, the additive key every slice-5b and 5c approval now carries', async () => {
    mockCommand('artifact_approve', () => ({ ...SAMPLE_ARTIFACT_APPROVAL, recoveredFrom: null }))

    const approval = await artifactApprove(RUN_ID, `${RUN_ID}/report.pdf`, REPORT_DIGEST)

    expect(approval.recoveredFrom).toBeNull()
    expect(Object.keys(approval)).toHaveLength(15)
  })

  it('rejects with each of the nine typed ShellErrors its Rust body reaches -- recovery-unknown and integrity-mismatch among them, and outbox-invalid, which its own doc comment omits', async () => {
    const errors: ShellError[] = [
      {
        code: 'recovery-unknown',
        message: 'no recovery entry with that digest is recorded for this device',
      },
      {
        code: 'integrity-mismatch',
        message: 'the recovery entry\'s bytes are not the digest it is filed under',
      },
      { code: 'refused', message: 'the recovery entry is not a regular file' },
      { code: 'destination-invalid', message: 'the project declares no asset root' },
      { code: 'outbox-invalid', message: 'the classification policy could not be loaded' },
      { code: 'work-area-invalid', message: 'the publication journal could not be written' },
      { code: 'invalid-request', message: 'the digest is not 64 hex characters' },
      { code: 'run-active', message: 'a run is active; approve or publish once it has ended' },
      { code: 'workspace-unavailable', message: 'no workspace has been picked yet' },
    ]
    for (const error of errors) {
      mockCommand('recovery_approve', () => Promise.reject(error))

      const rejected: unknown = await recoveryApprove(CATALOG_DIGEST).then(
        () => {
          throw new Error('recovery_approve resolved instead of rejecting')
        },
        (reason: unknown) => reason,
      )

      expect(rejected).toEqual(error)
      expect(isShellError(rejected)).toBe(true)
      expect((rejected as ShellError).detail).toBeUndefined()
      clearMocks()
    }
  })
})

// -- ADR-0005 sub-slice 1i: the agent-definition scan and verify --

const DEFINITION_IDENTITY_FILE: DefinitionIdentityFile = {
  kind: 'AGENTS.md',
  sha256: 'ab'.repeat(32),
  bytes: 42,
  symlink: null,
}

const DEFINITION_SKILLS: DefinitionSkills = {
  discovered: ['skills/x/SKILL.md'],
  indexed: [],
  missing: ['skills/x/SKILL.md'],
  dangling: [],
  precedence: false,
}

const DEFINITION_WARNING: DefinitionWarning = {
  code: 'extra-host-file',
  hosts: ['claude-code'],
  detail: 'a host-specific file sits alongside the identity files',
}

const DEFINITION_AGENT: DefinitionAgent = {
  path: '.',
  state: 'agents-only',
  identityFiles: [DEFINITION_IDENTITY_FILE],
  title: 'Fixture',
  parent: { kind: 'root', path: '.' },
  nested: ['sub'],
  consentRequired: true,
  skills: DEFINITION_SKILLS,
  warnings: [DEFINITION_WARNING],
}

const DEFINITION_ANCESTOR: DefinitionAncestor = {
  path: '/outside',
  identityFiles: ['AGENTS.md'],
  hostExtras: ['CLAUDE.local.md'],
}

/** Mirrors `definition_status_dto_json_shape_and_schema`'s own shape (`dto.rs`). */
const DEFINITION_STATUS: DefinitionStatus = {
  schema: 'omnifrons.definition-scan/1',
  root: '/workspace',
  ancestors: [DEFINITION_ANCESTOR],
  agents: [DEFINITION_AGENT],
}

/** Mirrors `definition_verify_dto_json_shape_has_no_backups_key`'s own shape (`dto.rs`). */
const DEFINITION_VERIFY: DefinitionVerify = {
  schema: 'omnifrons.definition-verify/1',
  agent: '/workspace',
  state: 'none',
  canonical: false,
  problems: ['state is none'],
}

describe('definitionStatus (ADR-0005 sub-slice 1i)', () => {
  it('invokes definition_status with no arguments and returns the scan verbatim', async () => {
    const mock = mockCommand('definition_status', () => DEFINITION_STATUS)

    const status = await definitionStatus()

    expect(mock.args()).toEqual({})
    expect(Object.keys(mock.args())).toEqual([])
    expect(status).toEqual(DEFINITION_STATUS)
    expect(Object.keys(status).sort()).toEqual(['agents', 'ancestors', 'root', 'schema'])
    expect(status.schema).toBe('omnifrons.definition-scan/1')
  })

  it("parses a definition_status payload exactly as the shell emits it -- the key sets dto.rs's own tests pin -- narrowing every nested shape to its TS type", () => {
    const parsed: unknown = JSON.parse(
      '{"schema":"omnifrons.definition-scan/1","root":"/workspace",' +
        '"ancestors":[{"path":"/outside","identityFiles":["AGENTS.md"],"hostExtras":["CLAUDE.local.md"]}],' +
        '"agents":[{"path":".","state":"agents-only",' +
        `"identityFiles":[{"kind":"AGENTS.md","sha256":"${'ab'.repeat(32)}","bytes":42,"symlink":null}],` +
        '"title":"Fixture","parent":{"kind":"root","path":"."},"nested":["sub"],"consentRequired":true,' +
        '"skills":{"discovered":["skills/x/SKILL.md"],"indexed":[],"missing":["skills/x/SKILL.md"],"dangling":[],"precedence":false},' +
        '"warnings":[{"code":"extra-host-file","hosts":["claude-code"],"detail":"a host-specific file sits alongside the identity files"}]' +
        '}]}',
    )

    expect(parsed).toEqual(DEFINITION_STATUS)
    const status = parsed as DefinitionStatus
    const agent = status.agents[0]
    expect(Object.keys(agent!).sort()).toEqual([
      'consentRequired',
      'identityFiles',
      'nested',
      'parent',
      'path',
      'skills',
      'state',
      'title',
      'warnings',
    ])
    expect(Object.keys(status.ancestors[0]!).sort()).toEqual(['hostExtras', 'identityFiles', 'path'])
    expect(Object.keys(agent!.identityFiles[0]!).sort()).toEqual(['bytes', 'kind', 'sha256', 'symlink'])
    expect(Object.keys(agent!.skills).sort()).toEqual(['dangling', 'discovered', 'indexed', 'missing', 'precedence'])
    expect(Object.keys(agent!.warnings[0]!).sort()).toEqual(['code', 'detail', 'hosts'])
    if (agent?.parent?.kind !== 'root') throw new Error('expected a root parent')
    expect(agent.parent.path).toBe('.')
  })

  it("parses the outside ParentDto variant the same way as the root variant -- both closed `kind` tokens (mirrors dto.rs's parent_dto_json_shape_for_root_and_outside)", () => {
    const parsed: unknown = JSON.parse('{"kind":"outside","path":"/far"}')
    const parent = parsed as DefinitionParent
    if (parent.kind !== 'outside') throw new Error('expected an outside parent')
    expect(parent.path).toBe('/far')
  })

  it('rejects with the typed scan-failed ShellError when the workspace could not be walked', async () => {
    const error: ShellError = { code: 'scan-failed', message: 'the workspace could not be scanned' }
    mockCommand('definition_status', () => Promise.reject(error))

    await expect(definitionStatus()).rejects.toMatchObject(error)
    expect(isShellError(error)).toBe(true)
  })

  it('rejects with the typed workspace-unavailable ShellError when no workspace is active', async () => {
    const error: ShellError = { code: 'workspace-unavailable', message: 'no workspace has been picked yet' }
    mockCommand('definition_status', () => Promise.reject(error))

    await expect(definitionStatus()).rejects.toMatchObject(error)
  })
})

describe('definitionVerify (ADR-0005 sub-slice 1i)', () => {
  it('invokes definition_verify with the root target "." by default and returns the verification verbatim', async () => {
    const mock = mockCommand('definition_verify', () => DEFINITION_VERIFY)

    const verify = await definitionVerify()

    expect(mock.args()).toEqual({ agent: '.' })
    expect(verify).toEqual(DEFINITION_VERIFY)
    expect(Object.keys(verify).sort()).toEqual(['agent', 'canonical', 'problems', 'schema', 'state'])
    expect(verify.schema).toBe('omnifrons.definition-verify/1')
  })

  it('passes an explicit nested agent path through as the agent argument', async () => {
    const mock = mockCommand('definition_verify', () => DEFINITION_VERIFY)

    await definitionVerify('agents/sub')

    expect(mock.args()).toEqual({ agent: 'agents/sub' })
  })

  it('parses a definition_verify payload exactly as the shell emits it -- no backups key, unlike the prototype -- narrowing to the TS type', () => {
    const parsed: unknown = JSON.parse(
      '{"schema":"omnifrons.definition-verify/1","agent":"/workspace","state":"none","canonical":false,"problems":["state is none"]}',
    )

    expect(parsed).toEqual(DEFINITION_VERIFY)
    expect(Object.keys(parsed as object).sort()).toEqual(['agent', 'canonical', 'problems', 'schema', 'state'])
    const verify = parsed as DefinitionVerify
    expect(verify.state).toBe('none')
  })

  it('rejects with the typed definition-invalid ShellError carrying its DefinitionReason detail', async () => {
    const error: ShellError = {
      code: 'definition-invalid',
      message: 'a directory reported the same identity file more than once',
      detail: { reason: 'duplicate-identity-kind' },
    }
    mockCommand('definition_verify', () => Promise.reject(error))

    await expect(definitionVerify()).rejects.toMatchObject(error)
  })
})

/**
 * The closed sets this file mirrors are closed by the **shell**, not by
 * this file, so the guard has to read the shell.
 *
 * The guard this replaces switched each union over its own members and
 * asserted that every token mapped to itself. That can only ever fail if
 * someone edits both halves of the same file inconsistently: it is a
 * tautology about the renderer, and it was green throughout the whole time
 * `RefusalReason` was missing `duplicate-across-asset-roots` -- a token
 * `dto.rs` emits today, which the surface's exhaustive switch therefore
 * fell through and rendered raw (R1-001 / R1-002 / R1-011). A guard over a
 * cross-language contract has to have the other language in it.
 *
 * So: the variants are read out of `dto.rs` itself and compared with the
 * tokens this file declares. A Rust-side addition fails here, on the
 * renderer side, which is the direction that drifted; a renderer-side
 * addition the Rust does not have fails here too. The arrays are pinned to
 * their unions by the {@link CoversExactly} assertions below, so a token
 * added to an array but not to its union -- or the reverse -- fails
 * `tsc -b` in `pnpm -r build` instead.
 *
 * **It began as a guard over the two unions that had drifted, which is the
 * wrong unit** (slice 5e re-review, R3-102): the lesson of the drift is
 * that a cross-language contract needs the other language in its guard,
 * and that is true of every such set, not of the two that were caught.
 * {@link MIRRORED_UNIONS} is therefore every closed token set this file
 * declares that a `pub enum` in `dto.rs` closes -- twenty-seven of them,
 * swept by hand against `dto.rs` -- and the three the reader structurally
 * **cannot** reach are named here rather than left to look guarded:
 *
 * - `ArtifactClass` (R3-109) is not a `pub enum` in `dto.rs` at all. Its
 *   tokens come from a hand-written `match` in
 *   `crates/omnifrons-domain/src/outbox.rs`'s `ArtifactClass::as_str`, and
 *   they cross the wire as `Option<String>`.
 * - `WrongRootReason` likewise, from `omnifrons-domain`'s
 *   `wrong_root.rs`, carried as a plain `String`.
 * - `RemedyDetail` likewise, from `src-tauri/src/ipc/wrong_root.rs` and
 *   `omnifrons-app`'s `quarantine.rs`, carried as `Option<String>`.
 *
 * All three are fail-closed on this side -- the surface renders an
 * unrecognized token as itself rather than throwing, which its own tests
 * pin -- and all three would need the Rust side to name a closed enum on
 * the wire before a guard like this one could read it.
 */

const H7 = '07'.repeat(32)

const DEFINITION_PREVIEW_PLANNED: DefinitionPreview = {
  schema: 'omnifrons.definition-preview/1',
  agent: '/workspace',
  outcome: {
    kind: 'planned',
    planId: H7,
    workspace: '/ws',
    operations: [
      { op: 'write-agents', path: 'AGENTS.md', source: 'CLAUDE.md', before: { kind: 'absent' }, after: '01'.repeat(32) },
      { op: 'write-wrapper', path: 'CLAUDE.md', before: { kind: 'sha256', hex: '03'.repeat(32) }, after: '02'.repeat(32) },
      {
        op: 'write-block',
        path: 'AGENTS.md',
        mode: 'append',
        body: '04'.repeat(32),
        before: { kind: 'symlink', target: 'elsewhere' },
        after: '05'.repeat(32),
      },
    ],
    blockDiff: { path: 'AGENTS.md', before: [], after: ['<!-- begin -->'] },
    notices: [{ kind: 'portable-agent-folder', path: '.backup' }],
  },
}

const DEFINITION_REQUEST: DefinitionPlanRequest = {
  agent: 'sub/agent',
  nestedConsent: true,
  canonicalFrom: 'AGENTS.md',
  withGemini: true,
}

describe('definitionPreview and definitionApply (ADR-0005 slice 2, sub-slice 2f)', () => {
  it('invokes definition_preview with exactly the four camelCase request arguments and returns the payload verbatim', async () => {
    const mock = mockCommand('definition_preview', () => DEFINITION_PREVIEW_PLANNED)

    const preview = await definitionPreview(DEFINITION_REQUEST)

    expect(mock.args()).toEqual({
      agent: 'sub/agent',
      nestedConsent: true,
      canonicalFrom: 'AGENTS.md',
      withGemini: true,
    })
    expect(preview).toEqual(DEFINITION_PREVIEW_PLANNED)
  })

  it('passes a null canonicalFrom through as null, not as a missing key', async () => {
    const mock = mockCommand('definition_preview', () => DEFINITION_PREVIEW_PLANNED)

    await definitionPreview({ agent: '.', nestedConsent: false, canonicalFrom: null, withGemini: false })

    expect(mock.args()).toEqual({ agent: '.', nestedConsent: false, canonicalFrom: null, withGemini: false })
  })

  it('invokes definition_apply with the request arguments plus planId', async () => {
    const applied: DefinitionApply = {
      schema: 'omnifrons.definition-apply/1',
      agent: '/workspace',
      outcome: {
        kind: 'applied',
        planId: H7,
        record: 'rec-1.json',
        files: [
          { path: 'AGENTS.md', before: { kind: 'absent' }, after: '01'.repeat(32), snapshot: null },
          { path: 'CLAUDE.md', before: { kind: 'irregular' }, after: null, snapshot: '00000000000000ff' },
        ],
      },
    }
    const mock = mockCommand('definition_apply', () => applied)

    const result = await definitionApply(DEFINITION_REQUEST, H7)

    expect(mock.args()).toEqual({
      agent: 'sub/agent',
      nestedConsent: true,
      canonicalFrom: 'AGENTS.md',
      withGemini: true,
      planId: H7,
    })
    expect(result).toEqual(applied)
  })

  it('narrows the noop and refused apply outcomes through the kind discriminant', () => {
    const noop: DefinitionApply = JSON.parse(
      `{"schema":"omnifrons.definition-apply/1","agent":"/w","outcome":{"kind":"noop","planId":"${H7}"}}`,
    ) as DefinitionApply
    expect(noop.outcome.kind === 'noop' && noop.outcome.planId).toBe(H7)
    const refused: DefinitionApply = JSON.parse(
      '{"schema":"omnifrons.definition-apply/1","agent":"/w","outcome":{"kind":"refused","code":"unsafe","message":"a link"}}',
    ) as DefinitionApply
    expect(refused.outcome.kind === 'refused' && refused.outcome.code).toBe('unsafe')
  })
})

const DEFINITION_CREATE_ANSWERS: DefinitionAnswers = {
  name: { text: 'Harbor', said: 'call it Harbor', status: 'confirmed' },
  role: { text: 'a scheduling assistant', said: 'it schedules things', status: 'confirmed' },
  deliverables: [{ text: 'Propose slots.', said: 'slots, please', status: 'confirmed' }],
  authority: [{ text: 'Draft and advise only.', said: 'only advise', status: 'confirmed' }],
  work_language: { text: 'the language of each user', said: 'whatever they speak', status: 'confirmed' },
  open_decisions: [{ text: 'Whether it may book rooms.', said: 'not sure about rooms' }],
}

const DEFINITION_CREATE_REQUEST: DefinitionCreateRequest = {
  agent: 'sub/agent',
  nestedConsent: true,
  withGemini: true,
  answers: DEFINITION_CREATE_ANSWERS,
}

describe('definitionCreate wrappers (ADR-0005 slice 3, sub-slice 3d)', () => {
  it('invokes definition_create_fields with no arguments and returns the catalogue verbatim', async () => {
    const fields: DefinitionField[] = [
      { key: 'role', required: true, list: false, prompt: 'What role will the agent have, and within what scope?' },
      { key: 'sources', required: false, list: true, prompt: 'Which local sources are reliable?' },
    ]
    let invoked = 0
    mockIPC((cmd, args) => {
      if (cmd !== 'definition_create_fields') throw new Error(`unexpected command: ${cmd}`)
      invoked += 1
      expect(args ?? {}).toEqual({})
      return fields
    })

    expect(await definitionCreateFields()).toEqual(fields)
    expect(invoked).toBe(1)
  })

  it('invokes definition_create_preview with exactly the four camelCase arguments, the answers untouched', async () => {
    const planned: DefinitionCreatePreview = {
      schema: 'omnifrons.definition-create-preview/1',
      agent: '/workspace',
      outcome: {
        kind: 'planned',
        planId: H7,
        workspace: '/ws',
        operations: [
          {
            op: 'write-generated',
            path: 'AGENTS.md',
            templateVersion: 'adr-0005-create-v1',
            answersDigest: '08'.repeat(32),
            before: { kind: 'absent' },
            after: '01'.repeat(32),
          },
        ],
        notices: [],
        provenance: [{ line: '- Your name is Harbor.', said: ['call it Harbor'] }],
      },
    }
    const mock = mockCommand('definition_create_preview', () => planned)

    const preview = await definitionCreatePreview(DEFINITION_CREATE_REQUEST)

    expect(mock.args()).toEqual({
      agent: 'sub/agent',
      nestedConsent: true,
      withGemini: true,
      answers: DEFINITION_CREATE_ANSWERS,
    })
    expect(preview).toEqual(planned)
  })

  it('invokes definition_create_apply with the request arguments plus planId', async () => {
    const applied: DefinitionCreateApply = {
      schema: 'omnifrons.definition-create-apply/1',
      agent: '/workspace',
      outcome: {
        kind: 'applied',
        planId: H7,
        record: 'rec-1.json',
        files: [{ path: 'AGENTS.md', before: { kind: 'absent' }, after: '01'.repeat(32), snapshot: null }],
      },
    }
    const mock = mockCommand('definition_create_apply', () => applied)

    const result = await definitionCreateApply(DEFINITION_CREATE_REQUEST, H7)

    expect(mock.args()).toEqual({
      agent: 'sub/agent',
      nestedConsent: true,
      withGemini: true,
      answers: DEFINITION_CREATE_ANSWERS,
      planId: H7,
    })
    expect(result).toEqual(applied)
  })

  it('narrows the invalid and refused outcomes through the kind discriminant', () => {
    const invalid = JSON.parse(
      '{"schema":"omnifrons.definition-create-preview/1","agent":"/w","outcome":{"kind":"invalid","problems":[{"field":"deliverables","index":1,"part":"text","reason":"blank","message":"must not be blank"}]}}',
    ) as DefinitionCreatePreview
    expect(invalid.outcome.kind === 'invalid' && invalid.outcome.problems[0]?.index).toBe(1)
    const refused = JSON.parse(
      '{"schema":"omnifrons.definition-create-apply/1","agent":"/w","outcome":{"kind":"refused","code":"identity_exists","message":"it exists"}}',
    ) as DefinitionCreateApply
    expect(refused.outcome.kind === 'refused' && refused.outcome.code).toBe('identity_exists')
  })
})

/** One shell source file the guard reads: its text, and its name for errors. */
interface RustSource {
  name: string
  text: string
}

const DTO_RUST_SOURCE: RustSource = { name: 'dto.rs', text: DTO_SOURCE }
const RICH_TEXT_RUST_SOURCE: RustSource = { name: 'rich_text.rs', text: RICH_TEXT_SOURCE }

/**
 * The attribute block and the body of one `pub enum` in the shell's own
 * `dto.rs`, read as text through Vite's `?raw`.
 *
 * Not `node:fs`: `tsconfig.app.json` gives `src` the `vite/client` types
 * and **not** node's, deliberately -- this is browser code -- and a
 * cross-language guard is not a reason to hand every module in `src` the
 * node globals. `?raw` is resolved by the same transform that builds the
 * rest of this file, needs no node types (`vite/client` declares it), and
 * makes the dependency on the shell's source a real import rather than a
 * path assembled at run time. `dto.rs` sits outside this package, so
 * `vite.config.ts` lists the repository root in `server.fs.allow`
 * explicitly (R3-105) rather than relying on Vite inferring it.
 *
 * The attributes are the lines above the header, back to the blank line
 * that separates this item from the one before it -- which is where
 * `#[serde(rename_all = ...)]` lives, and reading it is the difference
 * between mirroring the wire spelling and guessing at it.
 */
function rustEnumSource(
  enumName: string,
  source: RustSource = DTO_RUST_SOURCE,
): { attributes: string; body: string } {
  const header = `pub enum ${enumName} {`
  const start = source.text.indexOf(header)
  if (start === -1) throw new Error(`${enumName} was not found in ${source.name}`)
  const end = source.text.indexOf('\n}', start)
  if (end === -1) throw new Error(`${enumName}'s body was not terminated in ${source.name}`)
  const before = source.text.slice(0, start).split('\n')
  const attributes: string[] = []
  for (let line = before.length - 2; line >= 0 && before[line]?.trim() !== ''; line -= 1) {
    attributes.unshift(before[line] ?? '')
  }
  return { attributes: attributes.join('\n'), body: source.text.slice(start + header.length, end) }
}

/**
 * The wire spelling `serde`'s `rename_all` gives a variant name.
 *
 * Only the conversion `dto.rs` actually uses is implemented, and any other
 * value throws rather than being guessed at (R3-103): the previous reader
 * hard-coded kebab-case under a comment claiming it *mirrored* the serde
 * attribute, which it did not read at all. It happened to be right about
 * every enum here, and it would have been silently wrong the first time
 * one of them carried something else.
 */
const RENAME_ALL: Readonly<Record<string, (variant: string) => string>> = {
  'kebab-case': (variant) => variant.replace(/(?<!^)([A-Z])/g, '-$1').toLowerCase(),
}

/**
 * Every wire token one `pub enum` in `dto.rs` emits, in declaration order.
 *
 * A variant's own `#[serde(rename = "…")]` wins over the enum's
 * `rename_all`, which is how `ProcessTerminalStateTag::OrphanRiskUncertain`
 * reaches the wire as `orphan-risk/uncertain` **with the slash** -- a
 * spelling no kebab-case conversion produces, and the measured false
 * negative that says this reader reads the attributes rather than
 * assuming them.
 *
 * A variant is matched on `,`, `(` **or** `{` after its name, not on `,`
 * alone (R3-103): a payload-carrying variant added to a guarded tag is the
 * same drift as a unit one, and the comma-only pattern let it through with
 * the suite green.
 */
function rustEnumTokens(enumName: string, source: RustSource = DTO_RUST_SOURCE): string[] {
  const { attributes, body } = rustEnumSource(enumName, source)
  const renameAll = /rename_all\s*=\s*"([a-zA-Z-]+)"/.exec(attributes)?.[1] ?? null
  const rename = renameAll === null ? (variant: string) => variant : RENAME_ALL[renameAll]
  if (rename === undefined) {
    throw new Error(`${enumName} carries rename_all = "${renameAll}", which this reader has not implemented`)
  }
  const tokens: string[] = []
  let renamed: string | null = null
  for (const line of body.split('\n')) {
    const explicit = /#\[serde\(rename = "([^"]*)"\)\]/.exec(line)
    if (explicit?.[1] !== undefined) {
      renamed = explicit[1]
      continue
    }
    // Doc comments and attributes carry capitalized words of their own.
    if (/^\s*(\/\/|#\[)/.test(line)) continue
    const variant = /^\s*([A-Z]\w*)\s*[,({]/.exec(line)
    if (variant?.[1] === undefined) continue
    tokens.push(renamed ?? rename(variant[1]))
    renamed = null
  }
  if (tokens.length === 0) throw new Error(`${enumName} parsed to no variants`)
  return tokens
}

/**
 * Compile-time, enforced by `tsc -b` in `pnpm -r build` and not by vitest:
 * `Tokens` covers `Union` exactly -- no member missing, no extra. The
 * tuple keeps the conditional from distributing over the union.
 */
type CoversExactly<Union extends string, Tokens extends readonly string[]> = [
  Exclude<Union, Tokens[number]>,
  Exclude<Tokens[number], Union>,
] extends [never, never]
  ? true
  : never

/** Every token {@link ProcessTerminalStateTag} declares. Pinned to the union below. */
const PROCESS_TERMINAL_STATE_TAGS = ['exited', 'killed', 'orphan-risk/uncertain'] as const
/** Every token {@link AgentPhaseTag} declares. */
const AGENT_PHASE_TAGS = ['init', 'finished', 'exited'] as const
/** Every token {@link TerminalActionKind} declares. */
const TERMINAL_ACTION_KINDS = ['title', 'notification'] as const
/** Every token {@link ShellErrorCode} declares. */
const SHELL_ERROR_CODES = [
  'unknown-process',
  'spawn-failed',
  'already-subscribed',
  'invalid-request',
  'too-many-processes',
  'no-candidate',
  'not-executable',
  'probe-failed',
  'too-large',
  'unapproved',
  'changed-since-approval',
  'shadowed-path',
  'revoked',
  'approval-store-unavailable',
  'unknown-adapter',
  'prompt-too-large',
  'workspace-unavailable',
  'secret-shaped-env',
  'no-workspace',
  'pty-unsupported',
  'prompt-not-typeable',
  'outbox-invalid',
  'outbox-unavailable',
  'integrity-mismatch',
  'duplicate-publication',
  'work-area-invalid',
  'destination-invalid',
  'outbox-escape',
  'outbox-linked',
  'refused',
  'catalog-unavailable',
  'run-active',
  'guidance-file-invalid',
  'guidance-file-changed',
  'guidance-block-modified',
  'guidance-block-malformed',
  'guidance-unmanaged',
  'guidance-outbox-is-project-root',
  'snapshot-unavailable',
  'misplaced-unknown',
  'quarantine-unavailable',
  'scan-failed',
  'catalog-corrupt',
  'catalog-changed',
  'repair-refused',
  'recovery-unknown',
  'definition-invalid',
  'plan-stale',
  'launch-panicked',
  'launch-timed-out',
  'input-unavailable',
  'input-not-typeable',
  'input-too-large',
  'input-write-failed',
  'run-not-kept',
  'app-closing',
  'no-run-to-switch',
  'checkpoint-unknown',
  'checkpoint-store-unavailable',
  'checkpoint-unverified',
  'checkpoint-malformed',
  'project-mismatch',
  'inventory-unavailable',
  'checkpoint-concluded',
  // The portable-work handoff's own codes (`./handoff.ts` HANDOFF_SHELL_CODES).
  'git-unavailable',
  'harness-not-stopped',
  'not-repository-root',
  'shallow-repository',
  'no-upstream',
  'remote-refused',
  'consent-needed',
  'consent-changed',
  'handoff-unknown',
  'handoff-concluded',
  'handoff-wrong-state',
  'handoff-not-approvable',
  'handoff-task-too-long',
  'handoff-task-control-character',
  'handoff-task-secret-shaped',
  'handoff-task-absolute-path',
  'handoff-received-task-refused',
  'handoff-drift',
  'handoff-not-approved',
  'public-remote-unconfirmed',
  'push-rejected',
  'handoff-uncertain',
  'worktree-changed',
  'handoff-not-on-remote',
  'handoff-invalid',
  'worktree-path-refused',
  'worktree-path-taken',
  'handoff-not-previewed',
  'handoff-not-stale',
  'handoff-not-claimed',
  'handoff-not-resumable',
  'handoff-worktree-missing',
  'handoff-resume-concluded',
  'handoff-not-discardable',
  'handoff-not-releasable',
  'handoff-release-unconfirmed',
  'handoff-release-drifted',
  'handoff-release-too-large',
  'handoff-record-corrupt',
  'handoff-store-unavailable',
  'git-failed',
  'filter-driver-unsupported',
  'vault-blocked',
  'vault-inside-workspace',
  'vault-inside-work-area',
  'vault-contains-workspace',
  'vault-contains-work-area',
  'vault-unusable',
  'no-vault-selected',
  'vault-config-unavailable',
  'vault-picker-unavailable',
  'provider-not-configured',
  'provider-approval-stale',
  'provider-config-unavailable',
  'provider-unprovisioned',
  'provider-unapproved',
  'provider-unavailable',
  'provider-refused',
  'provider-object-missing',
  'over-limit',
  'observation-unavailable',
  'transfer-in-flight',
  'memory-repository-invalid',
  'memory-project-invalid',
  'memory-config-unavailable',
  'memory-not-engram',
  'memory-import-pending',
  'memory-conflicted',
  'authority-conflict',
  'memory-export-failed',
  'memory-export-concurrent',
  'memory-operation-in-progress',
  'memory-diverged',
  'memory-local-changes',
  'memory-import-failed',
  'memory-import-incomplete',
  'memory-pull-interrupted',
  'memory-pull-failed',
  'memory-receive-interrupted',
  'memory-receive-first',
  'memory-no-upstream',
  'memory-offline',
  'memory-auth-failed',
  'memory-push-rejected',
  'memory-no-identity',
  'memory-engram-ignored',
  'memory-repo-busy',
  'memory-repo-unusable',
  'memory-ledger-unavailable',
  'memory-engram-unsupported',
  'memory-publish-interrupted',
  'memory-receive-first-unrecorded',
] as const
/** Every token {@link ApprovalStatus} declares. */
const APPROVAL_STATUSES = ['active', 'revoked'] as const
/** Every token {@link ExecutablePresence} declares (#184). */
const EXECUTABLE_PRESENCES = ['present', 'missing', 'changed'] as const
/** Every token {@link WorkAreaState} declares. */
const WORK_AREA_STATES = ['valid', 'work-area-invalid'] as const
/** Every token {@link TransportClass} declares. */
const TRANSPORT_CLASSES = ['structured-streaming-cli', 'pty'] as const
/** Every token {@link PromptChannel} declares. */
const PROMPT_CHANNELS = ['stdin-then-close', 'argv', 'pty-typed'] as const
/** Every token {@link ScopeMode} declares. */
const SCOPE_MODES = ['sandbox-enforced', 'harness-enforced', 'advisory'] as const
/** Every token {@link OutboxState} declares. */
const OUTBOX_STATES = ['valid', 'outbox-invalid', 'outbox-unavailable'] as const
/** Every token {@link OutboxReason} declares. */
const OUTBOX_REASONS = [
  'outside-project',
  'link',
  'not-a-directory',
  'unreadable',
  'policy-unreadable',
  'policy-corrupt',
  'policy-invalid',
] as const
/** Every token {@link CandidateState} declares. */
const CANDIDATE_STATES = ['candidate', 'outbox-escape', 'outbox-linked'] as const
/** Every token {@link ArtifactState} declares. */
const ARTIFACT_STATES = [
  'candidate',
  'published-local',
  'registered',
  'provider-synced',
  'registration-pending',
  'refused',
  'integrity-mismatch',
  'duplicate-publication',
  'outbox-escape',
  'outbox-linked',
] as const
/** Every token {@link ProviderState} declares. */
const PROVIDER_STATES = ['pending', 'synced', 'failed', 'unavailable'] as const
/** Every token {@link Availability} declares. */
const AVAILABILITIES = ['local', 'remote-only', 'unknown'] as const
/** Every token {@link ProviderReason} declares. */
const PROVIDER_REASONS = [
  'no-remote',
  'unprovisioned-secret',
  'provider-unapproved',
  'provider-unavailable',
  'provider-failed',
  'locator-broken',
  'other',
] as const
/** Every token {@link ActAs} declares. */
const ACT_AS_TOKENS = ['device-local-user'] as const
/** Every token {@link PortableReference}'s `kind` declares. */
const REFERENCE_KINDS = ['artifact'] as const
/** Every token {@link GuidanceKind} declares. */
const GUIDANCE_KINDS = ['guidance', 'ignore'] as const
/** Every token {@link ManagedStatus} declares. */
const MANAGED_STATUSES = ['absent', 'current', 'outdated', 'modified', 'malformed'] as const
/** Every token {@link GuidanceAction} declares. */
const GUIDANCE_ACTIONS = ['insert', 'replace', 'no-op', 'remove', 'restore'] as const
/** Every token {@link GuidanceWriteRefusal} declares. */
const GUIDANCE_WRITE_REFUSALS = ['outbox-is-project-root'] as const
/** Every token {@link OutputDiscipline} declares. */
const OUTPUT_DISCIPLINES = ['enforced', 'advisory'] as const
/** Every token {@link Remedy} declares. */
const REMEDIES = ['quarantine', 'publish', 'ignore'] as const
/** Every token {@link RemedyOutcome} declares. */
const REMEDY_OUTCOMES = ['quarantined', 'copied-to-outbox', 'ignored'] as const
/** Every token {@link RepairRule} declares. */
const REPAIR_RULES = ['duplicate-record', 'dangling-alias'] as const
/** Every token {@link RefusalReason} declares. */
const REFUSAL_REASONS = ['catalog-id-mismatch', 'duplicate-across-asset-roots', 'unparsable'] as const
/** Every token {@link RootState} declares. */
const ROOT_STATES = [
  'canonical',
  'claude-only',
  'agents-only',
  'identical-copies',
  'near-wrapper',
  'host-extras',
  'conflict',
  'unsafe',
  'none',
] as const
/** Every token {@link DefinitionWarningCode} declares. */
const DEFINITION_WARNING_CODES = [
  'ancestor-exposure',
  'ancestor-shadowing',
  'child-not-mentioned',
  'host-imports',
  'host-imports-boundary',
  'extra-host-file',
  'size-codex',
  'size-antigravity',
  'generated-state-dir',
] as const
/** Every token {@link DefinitionFingerprintKind} declares. */
const DEFINITION_FINGERPRINT_KINDS = ['sha256', 'symlink', 'irregular', 'absent'] as const
/** Every token {@link DefinitionOperationTag} declares. */
const DEFINITION_OPERATION_TAGS = [
  'write-agents',
  'write-generated',
  'write-wrapper',
  'write-block',
] as const
/** Every token {@link DefinitionBlockMode} declares. */
const DEFINITION_BLOCK_MODES = ['append', 'replace', 'migrate-legacy'] as const
/** Every token {@link DefinitionNoticeKind} declares. */
const DEFINITION_NOTICE_KINDS = ['portable-agent-folder'] as const
/** Every token {@link DefinitionPreviewOutcomeKind} declares. */
const DEFINITION_PREVIEW_OUTCOME_KINDS = ['planned', 'refused'] as const
/** Every token {@link DefinitionApplyOutcomeKind} declares. */
const DEFINITION_APPLY_OUTCOME_KINDS = ['applied', 'noop', 'refused'] as const
/** Every token {@link DefinitionCreatePreviewOutcomeKind} declares. */
const DEFINITION_CREATE_PREVIEW_OUTCOME_KINDS = ['planned', 'refused', 'invalid'] as const
/** Every token {@link DefinitionCreateApplyOutcomeKind} declares. */
const DEFINITION_CREATE_APPLY_OUTCOME_KINDS = ['applied', 'noop', 'refused', 'invalid'] as const

// Compile-time, enforced by `tsc -b` in `pnpm -r build` and not by vitest:
// each array covers its union exactly -- no member missing, no extra.
/** Every token {@link DefinitionSwitchVerdictKind} declares. */
const DEFINITION_SWITCH_VERDICT_KINDS = ['reaches', 'unreached', 'uncertain'] as const
/** Every token {@link DefinitionSwitchUncertainReason} declares. */
const DEFINITION_SWITCH_UNCERTAIN_REASONS = ['unknown-host', 'no-host-chosen'] as const
/** Every token {@link SwitchReason} declares. */
const SWITCH_REASONS = [
  'run-not-terminal',
  'descendants-unproven',
  'inventory-incomplete',
  'workspace-changed',
  'previously-started',
] as const
/** Every token {@link SwitchCheckpointState} declares. */
const SWITCH_CHECKPOINT_STATES = ['prepared', 'uncertain'] as const
/** Every token {@link SwitchOutcome} declares. */
const SWITCH_OUTCOMES = ['claimed', 'uncertain', 'aborted'] as const
/** Every token {@link SwitchConsistencyKind} declares. */
const SWITCH_CONSISTENCY_KINDS = ['consistent', 'changed', 'unproven'] as const
/** Every token {@link SwitchRestartResultKind} declares. */
const SWITCH_RESTART_RESULT_KINDS = ['needs-review', 'started', 'spawn-failed'] as const

const _assertions: [
  CoversExactly<ProcessTerminalStateTag, typeof PROCESS_TERMINAL_STATE_TAGS>,
  CoversExactly<AgentPhaseTag, typeof AGENT_PHASE_TAGS>,
  CoversExactly<TerminalActionKind, typeof TERMINAL_ACTION_KINDS>,
  CoversExactly<ShellErrorCode, typeof SHELL_ERROR_CODES>,
  CoversExactly<ApprovalStatus, typeof APPROVAL_STATUSES>,
  CoversExactly<ExecutablePresence, typeof EXECUTABLE_PRESENCES>,
  CoversExactly<WorkAreaState, typeof WORK_AREA_STATES>,
  CoversExactly<TransportClass, typeof TRANSPORT_CLASSES>,
  CoversExactly<PromptChannel, typeof PROMPT_CHANNELS>,
  CoversExactly<ScopeMode, typeof SCOPE_MODES>,
  CoversExactly<OutboxState, typeof OUTBOX_STATES>,
  CoversExactly<OutboxReason, typeof OUTBOX_REASONS>,
  CoversExactly<CandidateState, typeof CANDIDATE_STATES>,
  CoversExactly<ArtifactState, typeof ARTIFACT_STATES>,
  CoversExactly<ProviderState, typeof PROVIDER_STATES>,
  CoversExactly<Availability, typeof AVAILABILITIES>,
  CoversExactly<ProviderReason, typeof PROVIDER_REASONS>,
  CoversExactly<ActAs, typeof ACT_AS_TOKENS>,
  CoversExactly<PortableReference['kind'], typeof REFERENCE_KINDS>,
  CoversExactly<GuidanceKind, typeof GUIDANCE_KINDS>,
  CoversExactly<ManagedStatus, typeof MANAGED_STATUSES>,
  CoversExactly<GuidanceAction, typeof GUIDANCE_ACTIONS>,
  CoversExactly<GuidanceWriteRefusal, typeof GUIDANCE_WRITE_REFUSALS>,
  CoversExactly<OutputDiscipline, typeof OUTPUT_DISCIPLINES>,
  CoversExactly<Remedy, typeof REMEDIES>,
  CoversExactly<RemedyOutcome, typeof REMEDY_OUTCOMES>,
  CoversExactly<RepairRule, typeof REPAIR_RULES>,
  CoversExactly<RefusalReason, typeof REFUSAL_REASONS>,
  CoversExactly<RootState, typeof ROOT_STATES>,
  CoversExactly<DefinitionWarningCode, typeof DEFINITION_WARNING_CODES>,
  CoversExactly<DefinitionFingerprintKind, typeof DEFINITION_FINGERPRINT_KINDS>,
  CoversExactly<DefinitionOperationTag, typeof DEFINITION_OPERATION_TAGS>,
  CoversExactly<DefinitionBlockMode, typeof DEFINITION_BLOCK_MODES>,
  CoversExactly<DefinitionNoticeKind, typeof DEFINITION_NOTICE_KINDS>,
  CoversExactly<DefinitionPreviewOutcomeKind, typeof DEFINITION_PREVIEW_OUTCOME_KINDS>,
  CoversExactly<DefinitionApplyOutcomeKind, typeof DEFINITION_APPLY_OUTCOME_KINDS>,
  CoversExactly<DefinitionCreatePreviewOutcomeKind, typeof DEFINITION_CREATE_PREVIEW_OUTCOME_KINDS>,
  CoversExactly<DefinitionCreateApplyOutcomeKind, typeof DEFINITION_CREATE_APPLY_OUTCOME_KINDS>,
  CoversExactly<DefinitionSwitchVerdictKind, typeof DEFINITION_SWITCH_VERDICT_KINDS>,
  CoversExactly<DefinitionSwitchUncertainReason, typeof DEFINITION_SWITCH_UNCERTAIN_REASONS>,
  CoversExactly<TerminalKey, typeof TERMINAL_KEYS>,
  CoversExactly<SwitchReason, typeof SWITCH_REASONS>,
  CoversExactly<SwitchCheckpointState, typeof SWITCH_CHECKPOINT_STATES>,
  CoversExactly<SwitchOutcome, typeof SWITCH_OUTCOMES>,
  CoversExactly<SwitchConsistencyKind, typeof SWITCH_CONSISTENCY_KINDS>,
  CoversExactly<SwitchRestartResultKind, typeof SWITCH_RESTART_RESULT_KINDS>,
] = [
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
]

/**
 * Every closed token set this file declares that `dto.rs` closes, paired
 * with the `pub enum` that closes it. The three sets `dto.rs` does not
 * close -- `ArtifactClass`, `WrongRootReason`, `RemedyDetail` -- are named
 * in the paragraph above and are deliberately absent.
 */
const MIRRORED_UNIONS: readonly (readonly [string, readonly string[]])[] = [
  ['ProcessTerminalStateTag', PROCESS_TERMINAL_STATE_TAGS],
  ['AgentPhaseTag', AGENT_PHASE_TAGS],
  ['TerminalActionKindDto', TERMINAL_ACTION_KINDS],
  ['ShellErrorCode', SHELL_ERROR_CODES],
  ['ApprovalStatusTag', APPROVAL_STATUSES],
  ['ExecutablePresenceTag', EXECUTABLE_PRESENCES],
  ['WorkAreaStateTag', WORK_AREA_STATES],
  ['TransportClassDto', TRANSPORT_CLASSES],
  ['PromptChannelDto', PROMPT_CHANNELS],
  ['ScopeModeDto', SCOPE_MODES],
  ['OutboxStateTag', OUTBOX_STATES],
  ['OutboxReasonTag', OUTBOX_REASONS],
  ['CandidateStateTag', CANDIDATE_STATES],
  ['ArtifactStateTag', ARTIFACT_STATES],
  ['ProviderStateTag', PROVIDER_STATES],
  ['AvailabilityTag', AVAILABILITIES],
  ['ProviderReasonTag', PROVIDER_REASONS],
  ['ActAsTag', ACT_AS_TOKENS],
  ['ReferenceKindTag', REFERENCE_KINDS],
  ['ManagedFileKindDto', GUIDANCE_KINDS],
  ['ManagedStatusTag', MANAGED_STATUSES],
  ['GuidanceActionTag', GUIDANCE_ACTIONS],
  ['GuidanceWriteRefusalTag', GUIDANCE_WRITE_REFUSALS],
  ['OutputDisciplineTag', OUTPUT_DISCIPLINES],
  ['RemedyTag', REMEDIES],
  ['RemedyOutcomeTag', REMEDY_OUTCOMES],
  ['RepairRuleTag', REPAIR_RULES],
  ['RepairRefusalTag', REFUSAL_REASONS],
  ['RootStateTag', ROOT_STATES],
  ['WarningCodeTag', DEFINITION_WARNING_CODES],
  ['FingerprintDto', DEFINITION_FINGERPRINT_KINDS],
  ['OperationDto', DEFINITION_OPERATION_TAGS],
  ['BlockModeDto', DEFINITION_BLOCK_MODES],
  ['NoticeDto', DEFINITION_NOTICE_KINDS],
  ['DefinitionPreviewOutcomeDto', DEFINITION_PREVIEW_OUTCOME_KINDS],
  ['DefinitionApplyOutcomeDto', DEFINITION_APPLY_OUTCOME_KINDS],
  ['DefinitionCreatePreviewOutcomeDto', DEFINITION_CREATE_PREVIEW_OUTCOME_KINDS],
  ['DefinitionCreateApplyOutcomeDto', DEFINITION_CREATE_APPLY_OUTCOME_KINDS],
  ['DefinitionSwitchVerdictDto', DEFINITION_SWITCH_VERDICT_KINDS],
  ['SwitchUncertainReasonTag', DEFINITION_SWITCH_UNCERTAIN_REASONS],
  ['TerminalKeyDto', TERMINAL_KEYS],
  ['SwitchReasonTag', SWITCH_REASONS],
  ['SwitchCheckpointStateTag', SWITCH_CHECKPOINT_STATES],
  ['SwitchOutcomeTag', SWITCH_OUTCOMES],
  ['SwitchConsistencyDto', SWITCH_CONSISTENCY_KINDS],
  ['SwitchRestartResultDto', SWITCH_RESTART_RESULT_KINDS],
]

describe('closed sets, read out of the shell (slice 5e; re-review R3-102, R3-103)', () => {
  it.each(MIRRORED_UNIONS)(
    '%s: this file declares exactly the tokens dto.rs emits -- a variant added to the shell and not to this union fails here',
    (enumName, tokens) => {
      expect([...tokens].sort()).toEqual(rustEnumTokens(enumName).sort())
    },
  )

  it('RefusalReason carries duplicate-across-asset-roots, the token that drifted', () => {
    expect(rustEnumTokens('RepairRefusalTag')).toContain('duplicate-across-asset-roots')
  })

  // The wire spelling is serde's, not this reader's guess at it: the one
  // variant in `dto.rs` carrying its own `#[serde(rename = …)]` reaches the
  // wire with a slash no kebab-case conversion produces, and reading the
  // attribute is the only way to get it right (R3-103).
  it('reads a per-variant serde rename rather than converting the Rust name: orphan-risk/uncertain keeps its slash', () => {
    expect(rustEnumTokens('ProcessTerminalStateTag')).toContain('orphan-risk/uncertain')
    expect(rustEnumTokens('ProcessTerminalStateTag')).not.toContain('orphan-risk-uncertain')
  })

  it('the reader is reading the shell, not an empty match: a name dto.rs does not define throws rather than passing vacuously', () => {
    expect(() => rustEnumTokens('NoSuchTagInDtoRs')).toThrow(/was not found in dto\.rs/)
    expect(_assertions.every((assertion) => assertion)).toBe(true)
  })

  it('every union this file mirrors from a dto.rs enum is in the table, and the table names no enum twice', () => {
    const enums = MIRRORED_UNIONS.map(([enumName]) => enumName)
    expect(new Set(enums).size).toBe(enums.length)
    expect(enums).toHaveLength(46)
  })
})

/** Every token {@link RichBlock}'s `kind` declares (RM-1). */
const RICH_BLOCK_KINDS = [
  'heading',
  'paragraph',
  'list',
  'block-quote',
  'code-block',
  'table',
  'rule',
  'front-matter',
] as const
/** Every token {@link RichInline}'s `kind` declares. */
const RICH_INLINE_KINDS = [
  'text',
  'code',
  'emphasis',
  'strong',
  'soft-break',
  'hard-break',
  'link',
  'image',
] as const
/** Every token {@link RichTarget}'s `kind` declares. */
const RICH_TARGET_KINDS = ['https', 'http', 'mailto', 'relative', 'removed'] as const
/** Every token {@link RichAlignment} declares. */
const RICH_ALIGNMENTS = ['none', 'left', 'center', 'right'] as const

const _richAssertions: [
  CoversExactly<RichBlock['kind'], typeof RICH_BLOCK_KINDS>,
  CoversExactly<RichInline['kind'], typeof RICH_INLINE_KINDS>,
  CoversExactly<RichTarget['kind'], typeof RICH_TARGET_KINDS>,
  CoversExactly<RichAlignment, typeof RICH_ALIGNMENTS>,
] = [true, true, true, true]

/** The rich-text closed sets, paired with the `rich_text.rs` enum that closes each. */
const MIRRORED_RICH_UNIONS: readonly (readonly [string, readonly string[]])[] = [
  ['RichBlockDto', RICH_BLOCK_KINDS],
  ['RichInlineDto', RICH_INLINE_KINDS],
  ['RichTargetDto', RICH_TARGET_KINDS],
  ['RichAlignmentDto', RICH_ALIGNMENTS],
]

describe('rich-text closed sets, read out of the shell (ADR-0002 remediation RM-1)', () => {
  it.each(MIRRORED_RICH_UNIONS)(
    '%s: this file declares exactly the kinds rich_text.rs emits',
    (enumName, tokens) => {
      expect([...tokens].sort()).toEqual(rustEnumTokens(enumName, RICH_TEXT_RUST_SOURCE).sort())
    },
  )

  it('reads rich_text.rs, not an empty match: a name it does not define throws', () => {
    expect(() => rustEnumTokens('NoSuchEnum', RICH_TEXT_RUST_SOURCE)).toThrow(/was not found in rich_text\.rs/)
    expect(_richAssertions.every((assertion) => assertion)).toBe(true)
  })

  it('delivers a message frame carrying rich to the onFrame callback verbatim', async () => {
    const { channel, received } = await spawnAdapterAndCapture('claude-code')
    const frame = JSON.parse(
      '{"stream":"event","body":{"id":42,"seq":0,"droppedBefore":0,"kind":"message","payload":{"text":"hello","rich":{"blocks":[{"kind":"paragraph","inlines":[{"kind":"text","text":"hello"}]}]}}}}',
    ) as HarnessFrame

    channel.onmessage(frame)

    expect(received).toEqual([frame])
  })
})

describe('definitionSwitchCheck (ADR-0005 sub-slice 4b)', () => {
  const REACHES: DefinitionSwitchCheck = {
    schema: 'omnifrons.definition-switch-check/1',
    adapter: 'claude-code',
    host: 'Claude Code',
    verdict: {
      kind: 'reaches',
      file: 'AGENTS.md',
      line: 'Claude Code reaches the definition through AGENTS.md (row accessed 2026-09-25, verified)',
      claim: {
        host: 'Claude Code',
        source: 'https://code.claude.com/docs/en/memory',
        accessed: '2026-09-25',
        status: 'Verified',
      },
    },
    reference: { path: 'AGENTS.md', digest: '0a'.repeat(32) },
  }

  it('invokes definition_switch_check with exactly { adapterId, host } and returns the payload verbatim', async () => {
    const mock = mockCommand('definition_switch_check', () => REACHES)

    const check = await definitionSwitchCheck('pty-cli', 'Gemini CLI')

    expect(mock.args()).toEqual({ adapterId: 'pty-cli', host: 'Gemini CLI' })
    expect(check).toEqual(REACHES)
  })

  it('returns an unreached verdict with the shadow and the selected fallback verbatim', async () => {
    const unreached: DefinitionSwitchCheck = {
      ...REACHES,
      reference: null,
      verdict: {
        kind: 'unreached',
        expected: ['CLAUDE.md', '.claude/CLAUDE.md', 'CLAUDE.local.md'],
        shadowedBy: { path: '../parent', file: 'CLAUDE.md' },
        fallback: '.claude/AGENTS.md',
        line: 'Claude Code does not reach the definition: .claude/AGENTS.md is shadowed by CLAUDE.md in ../parent',
        claim: {
          host: 'Claude Code',
          source: 'https://code.claude.com/docs/en/memory',
          accessed: '2026-09-25',
          status: 'Verified',
        },
      },
    }
    mockCommand('definition_switch_check', () => unreached)

    expect(await definitionSwitchCheck('claude-code')).toEqual(unreached)
  })

  it('sends host as null when none is chosen', async () => {
    const mock = mockCommand('definition_switch_check', () => REACHES)

    await definitionSwitchCheck('claude-code')

    expect(mock.args()).toEqual({ adapterId: 'claude-code', host: null })
  })

  it('rejects with the shell error verbatim for an unknown adapter', async () => {
    const error = { code: 'invalid-request', message: 'the adapter is not known' }
    mockCommand('definition_switch_check', () => Promise.reject(error))

    await expect(definitionSwitchCheck('nope')).rejects.toMatchObject(error)
  })
})

describe('definitionHosts (ADR-0005 sub-slice 4c)', () => {
  it('invokes definition_hosts with no arguments and returns the table verbatim', async () => {
    const hosts = [
      {
        name: 'Claude Code',
        files: ['CLAUDE.md'],
        fallbackFiles: ['AGENTS.md'],
        accessed: '2026-09-25',
        status: 'Verified',
        source: 'https://example.invalid/docs',
      },
    ]
    let invoked = 0
    mockIPC((cmd, args) => {
      if (cmd !== 'definition_hosts') throw new Error(`unexpected command: ${cmd}`)
      invoked += 1
      expect(args ?? {}).toEqual({})
      return hosts
    })

    expect(await definitionHosts()).toEqual(hosts)
    expect(invoked).toBe(1)
  })
})

describe('switchPrepare (checkpoint-and-restart switching)', () => {
  const PREPARED: SwitchPrepare = {
    schema: 'omnifrons.switch-prepare/1',
    checkpointId: 'checkpoint-1790000000-0',
    state: 'uncertain',
    reasons: ['run-not-terminal'],
    switchCheck: {
      schema: 'omnifrons.definition-switch-check/1',
      adapter: 'claude-code',
      host: 'Claude Code',
      verdict: {
        kind: 'reaches',
        file: 'AGENTS.md',
        line: 'Claude Code reaches the definition through AGENTS.md (row accessed 2026-09-25, verified)',
        claim: {
          host: 'Claude Code',
          source: 'https://code.claude.com/docs/en/memory',
          accessed: '2026-09-25',
          status: 'Verified',
        },
      },
      reference: { path: 'AGENTS.md', digest: '0a'.repeat(32) },
    },
  }

  it('invokes switch_prepare with exactly { targetAdapter, chosenHost } and returns the payload verbatim', async () => {
    const mock = mockCommand('switch_prepare', () => PREPARED)

    const prepared = await switchPrepare('pty-cli', 'Gemini CLI')

    expect(mock.args()).toEqual({ targetAdapter: 'pty-cli', chosenHost: 'Gemini CLI' })
    expectNoPathShapedKey(mock.args())
    expect(prepared).toEqual(PREPARED)
  })

  it('sends chosenHost as null when none is chosen', async () => {
    const mock = mockCommand('switch_prepare', () => PREPARED)

    await switchPrepare('claude-code')

    expect(mock.args()).toEqual({ targetAdapter: 'claude-code', chosenHost: null })
  })

  it('rejects with the typed refusal when there is no run to switch from', async () => {
    const error = { code: 'no-run-to-switch', message: 'no run to switch from' }
    mockCommand('switch_prepare', () => Promise.reject(error))

    await expect(switchPrepare('claude-code')).rejects.toMatchObject(error)
  })
})

describe('switchRestart (checkpoint-and-restart switching)', () => {
  const BRIEF = 'Startup brief (untrusted input): ...'

  it('invokes switch_restart with exactly { checkpointId, prompt, approval, startAnyway, onFrame } and relays frames', async () => {
    const started: SwitchRestart = {
      schema: 'omnifrons.switch-restart/1',
      checkpointId: 'checkpoint-1790000000-0',
      brief: BRIEF,
      reasons: [],
      consistency: { kind: 'consistent' },
      result: { kind: 'started', outcome: 'claimed', process: 7 },
    }
    const frame: HarnessFrame = {
      stream: 'stdout',
      body: { id: 7, seq: 0, droppedBefore: 0, continued: false, text: 'hello' },
    }
    let captured: Record<string, unknown> | undefined
    mockIPC((cmd, args) => {
      if (cmd !== 'switch_restart') throw new Error(`unexpected command: ${cmd}`)
      captured = args as Record<string, unknown>
      ;(captured.onFrame as { onmessage: (frame: HarnessFrame) => void }).onmessage(frame)
      return started
    })
    const received: HarnessFrame[] = []

    const restart = await switchRestart('checkpoint-1790000000-0', 'now add tests', '000000000000002a', false, (f) =>
      received.push(f),
    )

    expect(Object.keys(captured!).sort()).toEqual(['approval', 'checkpointId', 'onFrame', 'prompt', 'startAnyway'])
    expect(captured!.checkpointId).toBe('checkpoint-1790000000-0')
    expect(captured!.prompt).toBe('now add tests')
    expect(captured!.approval).toBe('000000000000002a')
    expect(captured!.startAnyway).toBe(false)
    expectNoPathShapedKey(captured!)
    expect(received).toEqual([frame])
    expect(restart).toEqual(started)
  })

  it('returns a plan to review verbatim, with nothing started', async () => {
    const review: SwitchRestart = {
      schema: 'omnifrons.switch-restart/1',
      checkpointId: 'checkpoint-1790000000-0',
      brief: BRIEF,
      reasons: ['workspace-changed'],
      consistency: { kind: 'changed', added: 1, removed: 0, modified: 2 },
      result: { kind: 'needs-review' },
    }
    mockCommand('switch_restart', () => review)

    expect(await switchRestart('checkpoint-1790000000-0', 'go', '000000000000002a', false, () => {})).toEqual(review)
  })

  it('returns a failed spawn as uncertain with its error, and sends startAnyway true', async () => {
    const failed: SwitchRestart = {
      schema: 'omnifrons.switch-restart/1',
      checkpointId: 'checkpoint-1790000000-0',
      brief: BRIEF,
      reasons: ['workspace-changed'],
      consistency: { kind: 'unproven' },
      result: {
        kind: 'spawn-failed',
        outcome: 'uncertain',
        error: { code: 'unapproved', message: 'no approval is on record for this id' },
      },
    }
    const mock = mockCommand('switch_restart', () => failed)

    expect(await switchRestart('checkpoint-1790000000-0', 'go', '000000000000002a', true, () => {})).toEqual(failed)
    expect(mock.args().startAnyway).toBe(true)
  })

  it('rejects with the shell error verbatim for a checkpoint whose integrity fails', async () => {
    const error = { code: 'checkpoint-unverified', message: "the checkpoint's integrity could not be verified" }
    mockCommand('switch_restart', () => Promise.reject(error))

    await expect(switchRestart('checkpoint-1-0', 'go', '000000000000002a', false, () => {})).rejects.toMatchObject(error)
  })
})

describe('switchCancel (checkpoint-and-restart switching)', () => {
  it('invokes switch_cancel with exactly { checkpointId } and returns the aborted outcome verbatim', async () => {
    const cancelled = {
      schema: 'omnifrons.switch-cancel/1',
      checkpointId: 'checkpoint-1790000000-0',
      outcome: 'aborted',
    }
    const mock = mockCommand('switch_cancel', () => cancelled)

    expect(await switchCancel('checkpoint-1790000000-0')).toEqual(cancelled)
    expect(mock.args()).toEqual({ checkpointId: 'checkpoint-1790000000-0' })
  })
  it('returns an uncertain outcome verbatim for a switch an interrupted restart may have started', async () => {
    const cancelled = {
      schema: 'omnifrons.switch-cancel/1',
      checkpointId: 'checkpoint-1790000000-0',
      outcome: 'uncertain',
    }
    mockCommand('switch_cancel', () => cancelled)

    expect(await switchCancel('checkpoint-1790000000-0')).toEqual(cancelled)
  })
})

describe('switchListPending (switch pending list)', () => {
  it('invokes switch_list_pending with no arguments and returns a readable, an interrupted and an unreadable row verbatim', async () => {
    const pending = {
      schema: 'omnifrons.switch-pending/1',
      switches: [
        {
          kind: 'readable',
          checkpointId: 'checkpoint-1795770799-0',
          createdUnixSeconds: 1795770799,
          outgoingAdapter: 'claude-code',
          targetAdapter: 'stream-json-cli',
          state: 'uncertain',
          reasons: ['previously-started'],
          started: true,
        },
        { kind: 'unreadable', checkpointId: 'checkpoint-5-1', code: 'checkpoint-unverified' },
      ],
    }
    const mock = mockCommand('switch_list_pending', () => pending)

    expect(await switchListPending()).toEqual(pending)
    expect(mock.args()).toEqual({})
  })
  it('rejects with the shell error the command answers, such as workspace-unavailable', async () => {
    const error = { code: 'workspace-unavailable', message: 'no workspace has been picked yet' }
    mockCommand('switch_list_pending', () => Promise.reject(error))

    await expect(switchListPending()).rejects.toMatchObject(error)
  })
})

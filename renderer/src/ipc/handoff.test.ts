// The portable-work handoff's IPC wrappers (task T6 of
// `odd/tasks/portable-work-handoff.md`): each command's argument shape,
// the strict read of its answer, and how a rejection reads for display.
// Mocked at the Tauri IPC boundary with `mockIPC`, like `harness.test.ts`.

import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { afterEach, describe, expect, it } from 'vitest'

import {
  HANDOFF_ERROR_CODES,
  HandoffPayloadError,
  handoffApprove,
  handoffCancel,
  handoffClaim,
  handoffCleanupStale,
  handoffConfirmPublicRemote,
  handoffConsentCheck,
  handoffConsentGrant,
  handoffDiscardUnreadable,
  handoffFailure,
  handoffListClaimed,
  handoffListRemote,
  handoffResumeRelease,
  handoffResumeReleasePreview,
  handoffListSent,
  handoffPrepare,
  handoffPublish,
  handoffReceivePreview,
  handoffResumeCancel,
  handoffResumePrepare,
  handoffResumeStart,
  type HandoffApprove,
  type HandoffCancel,
  type HandoffClaim,
  type HandoffCleanup,
  type HandoffConfirm,
  type HandoffConsent,
  type HandoffConsentCheck,
  type HandoffConsentGrant,
  type HandoffPrepare,
  type HandoffVector,
  type HandoffPublish,
  type HandoffReceivePreview,
  type HandoffClaimedList,
  type HandoffResumeRelease,
  type HandoffResumeReleasePreview,
  type HandoffRemoteList,
  type HandoffResumePrepare,
  type HandoffResumeStart,
  type HandoffSentList,
} from './handoff'
import { MEMORY_REASONS, MEMORY_STATES } from './memory'
import { onVaultRefresh } from './vault'

const HID = '20261201T120000Z-0123456789abcdef'
const OLD_HID = '20261120T090000Z-fedcba9876543210'
const REF = `refs/omnifrons/handoffs/claude-code/${HID}`
const OLD_REF = `refs/omnifrons/handoffs/claude-code/${OLD_HID}`
const BASE = 'a1'.repeat(20)
const TREE = 'b2'.repeat(20)
const COMMIT = 'c3'.repeat(20)
const DIGEST = 'd4'.repeat(32)
const BLOB = 'e5'.repeat(20)
const ROOT = 'f6'.repeat(20)

const PREPARED: HandoffPrepare = {
  schema: 'omnifrons.handoff-prepare/1',
  remote: 'origin',
  recorded: true,
  task: 'fix the parser in src/lib.rs',
  preview: {
    handoffId: HID,
    base: BASE,
    tree: TREE,
    manifestDigest: DIGEST,
    trackedChanges: [
      { path: 'src/lib.rs', origin: 'tracked', change: 'modified', mode: '100644', object: BLOB, size: 120, binary: false },
    ],
    deletions: [{ path: 'old.txt', origin: 'tracked', change: 'deleted' }],
    selectedUntracked: [
      { path: 'notes.md', origin: 'untracked', change: 'added', mode: '100644', object: BLOB, size: 8, binary: false },
    ],
    exclusions: [
      { path: 'target/out.o', class: 'ignored' },
      { path: 'scratch.txt', class: 'untracked-not-selected' },
    ],
    pathBlocks: [
      { path: '.env', reasons: [{ reason: 'suspected-secret', rule: 'dot-env' }] },
      { path: 'big.bin', reasons: [{ reason: 'oversized', size: 6_000_000, limit: 5_242_880 }] },
    ],
    repositoryBlocks: [
      { block: 'divergent-state', state: 'rebase' },
      { block: 'unrepresentable-paths', count: 2 },
    ],
    blocked: true,
  },
}

const APPROVED: HandoffApprove = {
  schema: 'omnifrons.handoff-approve/1',
  handoffId: HID,
  base: BASE,
  tree: TREE,
  manifestDigest: DIGEST,
}

const CONSENT: HandoffConsent = {
  remote: 'origin',
  url: 'https://example.invalid/repo.git',
  findings: [
    { scope: 'global', key: 'credential.helper', value: 'store', class: 'execution-capable' },
    { scope: 'local', key: 'http.sslVerify', class: 'security-relevant' },
  ],
  digest: DIGEST,
}

const CONSENT_NEEDED: HandoffConsentCheck = {
  schema: 'omnifrons.handoff-consent-check/1',
  remote: 'origin',
  granted: false,
  consent: CONSENT,
}

const GRANTED: HandoffConsentGrant = { schema: 'omnifrons.handoff-consent-grant/1', remote: 'origin' }
const CONFIRMED: HandoffConfirm = { schema: 'omnifrons.handoff-confirm-public-remote/1', handoffId: HID }

const PUBLISHED: HandoffPublish = {
  schema: 'omnifrons.handoff-publish/1',
  handoffId: HID,
  managedRef: REF,
  commit: COMMIT,
  state: 'published-unverified',
}

const CANCELLED: HandoffCancel = {
  schema: 'omnifrons.handoff-cancel/1',
  handoffId: HID,
  localRef: 'deleted',
  remoteRef: 'absent',
  state: 'aborted',
}

const SENT: HandoffSentList = {
  schema: 'omnifrons.handoff-sent/1',
  handoffs: [
    {
      kind: 'sent',
      handoffId: HID,
      agent: 'claude-code',
      managedRef: REF,
      state: 'uncertain',
      reason: 'remote-ref-elsewhere',
      commit: COMMIT,
      createdUnixSeconds: 1_796_126_400,
    },
    { kind: 'sent', handoffId: OLD_HID, agent: 'claude-code', managedRef: OLD_REF, state: 'prepared', createdUnixSeconds: 1_795_165_200 },
  ],
}

const CLAIMED_LIST: HandoffClaimedList = {
  schema: 'omnifrons.handoff-claimed/1',
  handoffs: [
    {
      kind: 'claimed',
      handoffId: HID,
      agent: 'claude-code',
      managedRef: REF,
      worktreeDisplayPath: '/home/u/repo-handoffs/claimed',
      worktreePresent: true,
      resume: null,
      releases: 0,
      previousResume: null,
      carriesVector: true,
      createdUnixSeconds: 1_796_126_400,
    },
    {
      kind: 'claimed',
      handoffId: OLD_HID,
      agent: 'claude-code',
      managedRef: OLD_REF,
      worktreeDisplayPath: '/home/u/repo-handoffs/old',
      worktreePresent: false,
      resume: 'uncertain',
      releases: 1,
      previousResume: 'starting',
      carriesVector: false,
      createdUnixSeconds: 1_795_165_200,
    },
    { kind: 'unreadable', handoffId: '20261201T130000Z-0000000000000001', reason: 'record-unreadable' },
    { kind: 'unreadable', handoffId: '20261201T130000Z-0000000000000002', reason: 'worktree-not-recorded' },
  ],
}

const REMOTE_LIST: HandoffRemoteList = {
  schema: 'omnifrons.handoff-remote/1',
  remote: 'origin',
  handoffs: [
    {
      managedRef: OLD_REF,
      agent: 'claude-code',
      handoffId: OLD_HID,
      commit: COMMIT,
      createdUnixSeconds: 1_795_165_200,
      stale: true,
    },
    {
      managedRef: REF,
      agent: 'claude-code',
      handoffId: HID,
      commit: COMMIT,
      createdUnixSeconds: 1_796_126_400,
      stale: false,
      received: 'published-unverified',
    },
  ],
  unrecognized: 1,
}

const RECEIVED: HandoffReceivePreview = {
  schema: 'omnifrons.handoff-receive-preview/1',
  handoffId: HID,
  agent: 'claude-code',
  managedRef: REF,
  predecessor: OLD_HID,
  // Ascending, as `ProjectIdentity` writes the roots.
  project: `${BASE},${ROOT}`,
  remote: 'origin',
  remoteUrl: 'https://example.invalid/repo.git',
  base: BASE,
  commit: COMMIT,
  manifestDigest: DIGEST,
  trackedChanges: [{ path: 'src/lib.rs', origin: 'tracked', change: 'modified', mode: '100644', object: BLOB, size: 120, binary: false }],
  deletions: [],
  selectedUntracked: [],
  vector: null,
  state: 'published-unverified',
}

const VECTOR: HandoffVector = {
  task: 'fix the parser in src/lib.rs',
  adapter: 'claude-code',
  run: 'exited:0',
  memoryState: 'uncertain',
  memoryReason: 'no-sync-profile',
}

const CLAIMED: HandoffClaim = {
  schema: 'omnifrons.handoff-claim/1',
  handoffId: HID,
  worktreeDisplayPath: `/home/user/repo-handoffs/${HID}`,
  state: 'claimed',
}

const CLEANED: HandoffCleanup = { schema: 'omnifrons.handoff-cleanup/1', managedRef: OLD_REF, result: 'deleted' }

interface Call {
  cmd: string
  args: Record<string, unknown>
}

/** Answers `cmd` with `answer` and records every call. */
function answer(cmd: string, value: unknown): Call[] {
  const calls: Call[] = []
  mockIPC((command, rawArgs) => {
    calls.push({ cmd: command, args: (rawArgs ?? {}) as Record<string, unknown> })
    if (command === cmd) return value
    throw new Error(`unexpected command: ${command}`)
  })
  return calls
}

/** A deep copy of `value` with `edit` applied, for one malformed answer. */
function broken<T>(value: T, edit: (copy: Record<string, unknown>) => void): unknown {
  const copy = structuredClone(value) as Record<string, unknown>
  edit(copy)
  return copy
}

async function malformedField(call: Promise<unknown>): Promise<string> {
  const rejected: unknown = await call.then(
    () => 'resolved',
    (reason: unknown) => reason,
  )
  expect(rejected).toBeInstanceOf(HandoffPayloadError)
  return (rejected as HandoffPayloadError).field
}

afterEach(() => {
  clearMocks()
})

describe('handoffPrepare', () => {
  it('invokes handoff_prepare with exactly { adapterId, selected } and returns the preview read in full', async () => {
    const calls = answer('handoff_prepare', PREPARED)

    await expect(handoffPrepare('claude-code', ['notes.md'])).resolves.toEqual(PREPARED)

    expect(calls).toEqual([{ cmd: 'handoff_prepare', args: { adapterId: 'claude-code', selected: ['notes.md'] } }])
  })

  it('reads the task prefill: a string, or null for no run or no prompt (S4)', async () => {
    answer('handoff_prepare', { ...PREPARED, task: null })
    await expect(handoffPrepare('claude-code', [])).resolves.toEqual({ ...PREPARED, task: null })
  })

  it('reads the publish-memory-first proposal when present and leaves it absent otherwise (R9)', async () => {
    answer('handoff_prepare', { ...PREPARED, publishMemoryFirst: true })
    await expect(handoffPrepare('claude-code', [])).resolves.toEqual({ ...PREPARED, publishMemoryFirst: true })
  })

  it('refuses a proposal that is not a flag', async () => {
    answer('handoff_prepare', { ...PREPARED, publishMemoryFirst: 'yes' })

    expect(await malformedField(handoffPrepare('claude-code', []))).toBe('publishMemoryFirst')
  })

  it('refuses an answer without the task field: the shell always sends it', async () => {
    const without: Record<string, unknown> = { ...PREPARED }
    delete without.task
    answer('handoff_prepare', without)

    expect(await malformedField(handoffPrepare('claude-code', []))).toBe('task')
  })

  it('refuses a task that is not a string or null', async () => {
    answer('handoff_prepare', { ...PREPARED, task: 7 })

    expect(await malformedField(handoffPrepare('claude-code', []))).toBe('task')
  })

  it('sends an empty selection as an empty list: nothing is opted in by default (S3)', async () => {
    const calls = answer('handoff_prepare', PREPARED)

    await handoffPrepare('claude-code', [])

    expect(calls[0]?.args).toEqual({ adapterId: 'claude-code', selected: [] })
  })

  it('reads a link blocked because its target is not included (F2)', async () => {
    const linked = broken(PREPARED, (copy) => {
      const preview = copy.preview as Record<string, unknown>
      preview.pathBlocks = [{ path: 'docs/latest', reasons: [{ reason: 'symlink-target-not-included' }] }]
    })
    answer('handoff_prepare', linked)

    const prepared = await handoffPrepare('claude-code', [])

    expect(prepared.preview.pathBlocks).toEqual([
      { path: 'docs/latest', reasons: [{ reason: 'symlink-target-not-included' }] },
    ])
  })

  it('reads a preview without a candidate: no base, tree or digest, and no remote', async () => {
    const bare = broken(PREPARED, (copy) => {
      delete copy.remote
      copy.recorded = false
      const preview = copy.preview as Record<string, unknown>
      delete preview.base
      delete preview.tree
      delete preview.manifestDigest
    })
    answer('handoff_prepare', bare)

    const prepared = await handoffPrepare('claude-code', [])

    expect(prepared.recorded).toBe(false)
    expect(prepared).not.toHaveProperty('remote')
    expect(prepared.preview).not.toHaveProperty('base')
    expect(prepared.preview).not.toHaveProperty('manifestDigest')
  })

  it('drops a field this version does not know rather than passing it through', async () => {
    answer(
      'handoff_prepare',
      broken(PREPARED, (copy) => {
        copy.extra = 'from a newer shell'
      }),
    )

    expect(await handoffPrepare('claude-code', [])).toEqual(PREPARED)
  })

  it.each([
    ['schema', (copy: Record<string, unknown>) => (copy.schema = 'omnifrons.handoff-prepare/2')],
    ['recorded', (copy: Record<string, unknown>) => delete copy.recorded],
    ['remote', (copy: Record<string, unknown>) => (copy.remote = null)],
    ['preview.handoffId', (copy: Record<string, unknown>) => ((copy.preview as Record<string, unknown>).handoffId = 'h-1')],
    ['preview.blocked', (copy: Record<string, unknown>) => ((copy.preview as Record<string, unknown>).blocked = 'yes')],
    [
      'preview.exclusions[1].class',
      (copy: Record<string, unknown>) =>
        (((copy.preview as Record<string, unknown>).exclusions as Record<string, unknown>[])[1]!.class = 'hidden'),
    ],
    [
      'preview.pathBlocks[0].reasons[0].rule',
      (copy: Record<string, unknown>) =>
        ((
          ((copy.preview as Record<string, unknown>).pathBlocks as Record<string, unknown>[])[0]!.reasons as Record<
            string,
            unknown
          >[]
        )[0]!.rule = 'aws-key'),
    ],
    [
      'preview.repositoryBlocks[0].state',
      (copy: Record<string, unknown>) =>
        (((copy.preview as Record<string, unknown>).repositoryBlocks as Record<string, unknown>[])[0]!.state = 'am'),
    ],
    [
      'preview.trackedChanges[0].size',
      (copy: Record<string, unknown>) =>
        (((copy.preview as Record<string, unknown>).trackedChanges as Record<string, unknown>[])[0]!.size = -1),
    ],
    ['preview.tree', (copy: Record<string, unknown>) => ((copy.preview as Record<string, unknown>).tree = 'B2'.repeat(20))],
  ])('refuses an answer malformed at %s', async (field, edit) => {
    answer('handoff_prepare', broken(PREPARED, edit))

    expect(await malformedField(handoffPrepare('claude-code', []))).toBe(field)
  })
})

describe('handoffApprove', () => {
  it('invokes handoff_approve with exactly { handoffId, task } and returns the binding', async () => {
    const calls = answer('handoff_approve', APPROVED)

    await expect(handoffApprove(HID, 'fix src/lib.rs')).resolves.toEqual(APPROVED)

    expect(calls).toEqual([{ cmd: 'handoff_approve', args: { handoffId: HID, task: 'fix src/lib.rs' } }])
  })

  it('sends no task as null, whether it is left out or null', async () => {
    const calls = answer('handoff_approve', APPROVED)

    await handoffApprove(HID)
    await handoffApprove(HID, null)

    expect(calls.map((call) => call.args)).toEqual([
      { handoffId: HID, task: null },
      { handoffId: HID, task: null },
    ])
  })

  it('refuses a binding whose manifest digest is not 64 hex characters', async () => {
    answer('handoff_approve', { ...APPROVED, manifestDigest: 'd4'.repeat(20) })

    expect(await malformedField(handoffApprove(HID))).toBe('manifestDigest')
  })
})

describe('handoffConsentCheck', () => {
  it('invokes handoff_consent_check with no arguments and returns the consent to show', async () => {
    const calls = answer('handoff_consent_check', CONSENT_NEEDED)

    await expect(handoffConsentCheck()).resolves.toEqual(CONSENT_NEEDED)

    expect(calls).toEqual([{ cmd: 'handoff_consent_check', args: {} }])
  })

  it('reads a granted remote without a consent to show', async () => {
    const granted = { schema: 'omnifrons.handoff-consent-check/1', remote: 'origin', granted: true }
    answer('handoff_consent_check', granted)

    await expect(handoffConsentCheck()).resolves.toEqual(granted)
  })

  it.each([
    ['consent', { ...CONSENT_NEEDED, consent: undefined }],
    ['consent', { ...CONSENT_NEEDED, granted: true }],
    ['consent.findings[0].class', { ...CONSENT_NEEDED, consent: { ...CONSENT, findings: [{ ...CONSENT.findings[0], class: 'harmless' }] } }],
    ['consent.digest', { ...CONSENT_NEEDED, consent: { ...CONSENT, digest: 'not hex' } }],
  ])('refuses an answer malformed at %s', async (field, value) => {
    answer('handoff_consent_check', value)

    expect(await malformedField(handoffConsentCheck())).toBe(field)
  })
})

describe('handoffConsentGrant', () => {
  it('invokes handoff_consent_grant with exactly { remote, digest }: the digest the user was shown', async () => {
    const calls = answer('handoff_consent_grant', GRANTED)

    await expect(handoffConsentGrant('origin', DIGEST)).resolves.toEqual(GRANTED)

    expect(calls).toEqual([{ cmd: 'handoff_consent_grant', args: { remote: 'origin', digest: DIGEST } }])
  })

  it('refuses an answer under another schema', async () => {
    answer('handoff_consent_grant', { ...GRANTED, schema: 'omnifrons.handoff-consent/1' })

    expect(await malformedField(handoffConsentGrant('origin', DIGEST))).toBe('schema')
  })
})

describe('handoffConfirmPublicRemote', () => {
  it('invokes handoff_confirm_public_remote with exactly { handoffId }', async () => {
    const calls = answer('handoff_confirm_public_remote', CONFIRMED)

    await expect(handoffConfirmPublicRemote(HID)).resolves.toEqual(CONFIRMED)

    expect(calls).toEqual([{ cmd: 'handoff_confirm_public_remote', args: { handoffId: HID } }])
  })

  it('refuses a confirmation without a handoff id', async () => {
    answer('handoff_confirm_public_remote', { schema: CONFIRMED.schema })

    expect(await malformedField(handoffConfirmPublicRemote(HID))).toBe('handoffId')
  })
})

describe('handoffPublish', () => {
  it('invokes handoff_publish with exactly { handoffId } and returns the managed ref, commit and state', async () => {
    const calls = answer('handoff_publish', PUBLISHED)

    await expect(handoffPublish(HID)).resolves.toEqual(PUBLISHED)

    expect(calls).toEqual([{ cmd: 'handoff_publish', args: { handoffId: HID } }])
  })

  it.each([
    ['managedRef', { ...PUBLISHED, managedRef: `refs/heads/${HID}` }],
    ['state', { ...PUBLISHED, state: 'published' }],
    ['commit', { ...PUBLISHED, commit: '0'.repeat(40) }],
  ])('refuses an answer malformed at %s', async (field, value) => {
    answer('handoff_publish', value)

    expect(await malformedField(handoffPublish(HID))).toBe(field)
  })
})

describe('handoffCancel', () => {
  it('invokes handoff_cancel with exactly { handoffId } and returns what became of each ref', async () => {
    const calls = answer('handoff_cancel', CANCELLED)

    await expect(handoffCancel(HID)).resolves.toEqual(CANCELLED)

    expect(calls).toEqual([{ cmd: 'handoff_cancel', args: { handoffId: HID } }])
  })

  it('refuses a ref outcome this version does not know', async () => {
    answer('handoff_cancel', { ...CANCELLED, remoteRef: 'kept' })

    expect(await malformedField(handoffCancel(HID))).toBe('remoteRef')
  })
})

describe('handoffDiscardUnreadable', () => {
  const DISCARDED = { schema: 'omnifrons.handoff-discard/1' as const, handoffId: HID }

  it('invokes handoff_discard_unreadable with exactly { handoffId } and reads the handoff set aside', async () => {
    const calls = answer('handoff_discard_unreadable', DISCARDED)

    await expect(handoffDiscardUnreadable(HID)).resolves.toEqual(DISCARDED)

    expect(calls).toEqual([{ cmd: 'handoff_discard_unreadable', args: { handoffId: HID } }])
  })

  it('refuses an answer for another schema or with a malformed handoff id', async () => {
    answer('handoff_discard_unreadable', { ...DISCARDED, handoffId: 'not-an-id' })
    expect(await malformedField(handoffDiscardUnreadable(HID))).toBe('handoffId')

    answer('handoff_discard_unreadable', { ...DISCARDED, schema: 'omnifrons.handoff-discard/2' })
    expect(await malformedField(handoffDiscardUnreadable(HID))).toBe('schema')
  })
})

describe('handoffListSent', () => {
  it('invokes handoff_list_sent with no arguments and returns every sent handoff', async () => {
    const calls = answer('handoff_list_sent', SENT)

    await expect(handoffListSent()).resolves.toEqual(SENT)

    expect(calls).toEqual([{ cmd: 'handoff_list_sent', args: {} }])
  })

  it('accepts an unreadable row next to a sent one', async () => {
    const mixed: HandoffSentList = {
      ...SENT,
      handoffs: [...SENT.handoffs, { kind: 'unreadable', handoffId: '20261201T130000Z-0000000000000001', reason: 'record-unreadable' }],
    }
    answer('handoff_list_sent', mixed)

    await expect(handoffListSent()).resolves.toEqual(mixed)
  })

  it('accepts a row the store could not read right now', async () => {
    const mixed: HandoffSentList = {
      ...SENT,
      handoffs: [...SENT.handoffs, { kind: 'unreadable', handoffId: '20261201T130000Z-0000000000000001', reason: 'store-unavailable' }],
    }
    answer('handoff_list_sent', mixed)

    await expect(handoffListSent()).resolves.toEqual(mixed)
  })

  it.each([
    ['handoffs[0].reason', broken(SENT, (copy) => ((copy.handoffs as Record<string, unknown>[])[0]!.reason = 'lost'))],
    ['handoffs[1].createdUnixSeconds', broken(SENT, (copy) => ((copy.handoffs as Record<string, unknown>[])[1]!.createdUnixSeconds = 1.5))],
    ['handoffs[0].kind', broken(SENT, (copy) => ((copy.handoffs as Record<string, unknown>[])[0]!.kind = 'lost'))],
    [
      'handoffs[2].reason',
      broken(SENT, (copy) => (copy.handoffs as unknown[]).push({ kind: 'unreadable', handoffId: HID, reason: 'worktree-not-recorded' })),
    ],
    [
      'handoffs[2].handoffId',
      broken(SENT, (copy) => (copy.handoffs as unknown[]).push({ kind: 'unreadable', handoffId: 'nope', reason: 'record-unreadable' })),
    ],
    ['handoffs', broken(SENT, (copy) => (copy.handoffs = {}))],
  ])('refuses an answer malformed at %s', async (field, value) => {
    answer('handoff_list_sent', value)

    expect(await malformedField(handoffListSent())).toBe(field)
  })
})

describe('handoffListClaimed', () => {
  it('accepts a row the store could not read right now', async () => {
    const listed: HandoffClaimedList = {
      ...CLAIMED_LIST,
      handoffs: [{ kind: 'unreadable', handoffId: '20261201T130000Z-0000000000000003', reason: 'store-unavailable' }],
    }
    answer('handoff_list_claimed', listed)

    await expect(handoffListClaimed()).resolves.toEqual(listed)
  })

  it('reads a claim that did not finish as an uncertain row with its reason', async () => {
    const row = {
      kind: 'interrupted',
      handoffId: HID,
      agent: 'claude-code',
      managedRef: REF,
      worktreeDisplayPath: '/home/u/repo-handoffs/half',
      worktreePresent: true,
      state: 'uncertain',
      reason: 'claim-raced',
      recordedState: 'published-unverified',
      createdUnixSeconds: 1_796_126_400,
    }
    const listed = { ...CLAIMED_LIST, handoffs: [row] }
    answer('handoff_list_claimed', listed)

    await expect(handoffListClaimed()).resolves.toEqual(listed)
  })

  it.each([
    ['state', 'claimed'],
    ['reason', 'nope'],
    ['recordedState', 'claimed'],
    ['worktreePresent', 'yes'],
  ])('refuses a claim that did not finish with a bad %s', async (field, value) => {
    const row = {
      kind: 'interrupted',
      handoffId: HID,
      agent: 'claude-code',
      managedRef: REF,
      worktreeDisplayPath: '/home/u/repo-handoffs/half',
      worktreePresent: true,
      state: 'uncertain',
      reason: 'claim-raced',
      recordedState: 'uncertain',
      createdUnixSeconds: 1_796_126_400,
      [field]: value,
    }
    answer('handoff_list_claimed', { ...CLAIMED_LIST, handoffs: [row] })

    expect(await malformedField(handoffListClaimed())).toBe(`handoffs[0].${field}`)
  })

  it('invokes handoff_list_claimed with no arguments and returns every claimed handoff', async () => {
    const calls = answer('handoff_list_claimed', CLAIMED_LIST)

    await expect(handoffListClaimed()).resolves.toEqual(CLAIMED_LIST)

    expect(calls).toEqual([{ cmd: 'handoff_list_claimed', args: {} }])
  })

  it.each(['starting', 'claimed', 'uncertain', 'aborted'])('reads the resume mark %s', async (mark) => {
    const list = broken(CLAIMED_LIST, (copy) => ((copy.handoffs as Record<string, unknown>[])[0]!.resume = mark))
    answer('handoff_list_claimed', list)

    await expect(handoffListClaimed()).resolves.toEqual(list)
  })

  it('reads an unknown vector flag as null', async () => {
    const list = broken(CLAIMED_LIST, (copy) => ((copy.handoffs as Record<string, unknown>[])[0]!.carriesVector = null))
    answer('handoff_list_claimed', list)

    await expect(handoffListClaimed()).resolves.toEqual(list)
  })

  it.each([
    ['handoffs[0].carriesVector', broken(CLAIMED_LIST, (copy) => delete (copy.handoffs as Record<string, unknown>[])[0]!.carriesVector)],
    ['handoffs[1].carriesVector', broken(CLAIMED_LIST, (copy) => ((copy.handoffs as Record<string, unknown>[])[1]!.carriesVector = 'yes'))],
    ['handoffs[0].resume', broken(CLAIMED_LIST, (copy) => ((copy.handoffs as Record<string, unknown>[])[0]!.resume = 'released-ish'))],
    ['handoffs[0].resume', broken(CLAIMED_LIST, (copy) => delete (copy.handoffs as Record<string, unknown>[])[0]!.resume)],
    ['handoffs[1].worktreePresent', broken(CLAIMED_LIST, (copy) => ((copy.handoffs as Record<string, unknown>[])[1]!.worktreePresent = 'no'))],
    ['handoffs[1].worktreeDisplayPath', broken(CLAIMED_LIST, (copy) => delete (copy.handoffs as Record<string, unknown>[])[1]!.worktreeDisplayPath)],
    ['handoffs[0].managedRef', broken(CLAIMED_LIST, (copy) => ((copy.handoffs as Record<string, unknown>[])[0]!.managedRef = 'refs/heads/main'))],
    ['handoffs[2].reason', broken(CLAIMED_LIST, (copy) => ((copy.handoffs as Record<string, unknown>[])[2]!.reason = 'bad'))],
    ['handoffs[3].handoffId', broken(CLAIMED_LIST, (copy) => ((copy.handoffs as Record<string, unknown>[])[3]!.handoffId = 'x'))],
    ['handoffs[0].kind', broken(CLAIMED_LIST, (copy) => ((copy.handoffs as Record<string, unknown>[])[0]!.kind = 'other'))],
    ['handoffs', broken(CLAIMED_LIST, (copy) => (copy.handoffs = {}))],
  ])('refuses an answer malformed at %s', async (field, value) => {
    answer('handoff_list_claimed', value)

    expect(await malformedField(handoffListClaimed())).toBe(field)
  })
})

describe('handoffListRemote', () => {
  it('invokes handoff_list_remote with no arguments and returns the remote, its handoffs and the unrecognized count', async () => {
    const calls = answer('handoff_list_remote', REMOTE_LIST)

    await expect(handoffListRemote()).resolves.toEqual(REMOTE_LIST)

    expect(calls).toEqual([{ cmd: 'handoff_list_remote', args: {} }])
  })

  it.each([
    ['handoffs[0].stale', broken(REMOTE_LIST, (copy) => ((copy.handoffs as Record<string, unknown>[])[0]!.stale = 1))],
    ['handoffs[1].received', broken(REMOTE_LIST, (copy) => ((copy.handoffs as Record<string, unknown>[])[1]!.received = 'seen'))],
    ['handoffs[1].agent', broken(REMOTE_LIST, (copy) => ((copy.handoffs as Record<string, unknown>[])[1]!.agent = 'Claude Code'))],
    ['unrecognized', broken(REMOTE_LIST, (copy) => delete copy.unrecognized)],
  ])('refuses an answer malformed at %s', async (field, value) => {
    answer('handoff_list_remote', value)

    expect(await malformedField(handoffListRemote())).toBe(field)
  })
})

describe('handoffListRemote with an unreadable received record', () => {
  const unreadable = (reason: unknown) => ({
    ...REMOTE_LIST,
    handoffs: [...REMOTE_LIST.handoffs, { ...REMOTE_LIST.handoffs[0]!, handoffId: HID, managedRef: REF, stale: false, unreadable: reason }],
  })

  it.each(['record-unreadable', 'store-unavailable'])('reads the %s reason of a row with no received state', async (reason) => {
    answer('handoff_list_remote', unreadable(reason))

    const list = await handoffListRemote()

    expect(list.handoffs[2]).toEqual({ ...REMOTE_LIST.handoffs[0], handoffId: HID, managedRef: REF, stale: false, unreadable: reason })
    expect(list.handoffs[2]!.received).toBeUndefined()
    expect(list.handoffs[1]!.unreadable).toBeUndefined()
  })

  it('refuses a reason that is not one of the two it knows', async () => {
    answer('handoff_list_remote', unreadable('worktree-not-recorded'))

    expect(await malformedField(handoffListRemote())).toBe('handoffs[2].unreadable')
  })
})

describe('handoffReceivePreview', () => {
  it('invokes handoff_receive_preview with exactly { managedRef } and returns the validated handoff', async () => {
    const calls = answer('handoff_receive_preview', RECEIVED)

    await expect(handoffReceivePreview(REF)).resolves.toEqual(RECEIVED)

    expect(calls).toEqual([{ cmd: 'handoff_receive_preview', args: { managedRef: REF } }])
  })

  it('reads the state vector of a 1.1 handoff: the task, the source adapter with its run outcome, the memory plane', async () => {
    for (const run of ['none', 'exited', 'exited:0', 'exited:-1', 'killed']) {
      const vector = { ...VECTOR, run }
      answer('handoff_receive_preview', { ...RECEIVED, vector })

      await expect(handoffReceivePreview(REF)).resolves.toEqual({ ...RECEIVED, vector })
    }
    answer('handoff_receive_preview', { ...RECEIVED, vector: { ...VECTOR, task: null } })

    await expect(handoffReceivePreview(REF)).resolves.toEqual({ ...RECEIVED, vector: { ...VECTOR, task: null } })
  })

  it('reads a 1.0 handoff as no vector: null', async () => {
    answer('handoff_receive_preview', { ...RECEIVED, vector: null })

    await expect(handoffReceivePreview(REF)).resolves.toEqual(RECEIVED)
  })

  it('refuses an answer without the vector field: the shell always sends it', async () => {
    const without: Record<string, unknown> = { ...RECEIVED }
    delete without.vector
    answer('handoff_receive_preview', without)

    expect(await malformedField(handoffReceivePreview(REF))).toBe('vector')
  })

  it.each([
    ['vector.task', { ...VECTOR, task: 3 }],
    ['vector.task', { ...VECTOR, task: undefined }],
    ['vector.adapter', { ...VECTOR, adapter: 'Not An Adapter' }],
    ['vector.run', { ...VECTOR, run: 'not-terminal' }],
    ['vector.run', { ...VECTOR, run: 'exited:01' }],
    ['vector.memoryState', { ...VECTOR, memoryState: 'in-sync' }],
    ['vector.memoryReason', { ...VECTOR, memoryReason: 'watermark-behind' }],
  ])('refuses a vector malformed at %s', async (field, vector) => {
    answer('handoff_receive_preview', { ...RECEIVED, vector })

    expect(await malformedField(handoffReceivePreview(REF))).toBe(field)
  })

  it('reads the observed memory plane of a 1.2 handoff beside the legacy records', async () => {
    const observed = { memoryObservedState: 'stale', memoryObservedReason: 'pending-import' }
    answer('handoff_receive_preview', { ...RECEIVED, vector: { ...VECTOR, ...observed } })

    const preview = await handoffReceivePreview(REF)

    expect(preview.vector).toEqual({
      ...VECTOR,
      memoryObserved: { state: 'stale', reason: 'pending-import' },
    })
    expect(preview.vector?.memoryState).toBe('uncertain')
    expect(preview.vector?.memoryReason).toBe('no-sync-profile')
  })

  it('reads a current plane with its watermark', async () => {
    const observed = {
      memoryObservedState: 'current',
      memoryObservedReason: 'watermark-published',
      memoryWatermark: '0a1b2c3d',
    }
    answer('handoff_receive_preview', { ...RECEIVED, vector: { ...VECTOR, ...observed } })

    expect((await handoffReceivePreview(REF)).vector?.memoryObserved).toEqual({
      state: 'current',
      reason: 'watermark-published',
      watermark: '0a1b2c3d',
    })
  })

  it('reads every state and reason of the shared vocabulary, and a plane not observed as absent', async () => {
    for (const state of MEMORY_STATES) {
      const reason = state === 'current' ? 'watermark-published' : 'export-unproven'
      const watermark = state === 'current' ? { memoryWatermark: '0a1b2c3d' } : {}
      const vector = { ...VECTOR, memoryObservedState: state, memoryObservedReason: reason, ...watermark }
      answer('handoff_receive_preview', { ...RECEIVED, vector })

      expect((await handoffReceivePreview(REF)).vector?.memoryObserved?.state).toBe(state)
    }
    answer('handoff_receive_preview', { ...RECEIVED, vector: VECTOR })

    expect((await handoffReceivePreview(REF)).vector).not.toHaveProperty('memoryObserved')
  })

  it.each([
    ['vector.memoryObservedState', { memoryObservedState: 'in-sync', memoryObservedReason: 'pending-import' }],
    ['vector.memoryObservedState', { memoryObservedState: null, memoryObservedReason: 'pending-import' }],
    ['vector.memoryObservedState', { memoryObservedReason: 'pending-import' }],
    ['vector.memoryObservedReason', { memoryObservedState: 'stale', memoryObservedReason: 'watermark-behind' }],
    ['vector.memoryObservedReason', { memoryObservedState: 'stale' }],
    ['vector.memoryObservedReason', { memoryObservedState: 'current', memoryObservedReason: 'pending-import', memoryWatermark: '0a1b2c3d' }],
    ['vector.memoryWatermark', { memoryObservedState: 'current', memoryObservedReason: 'watermark-published' }],
    ['vector.memoryWatermark', { memoryObservedState: 'current', memoryObservedReason: 'watermark-published', memoryWatermark: '0A1B2C3D' }],
    ['vector.memoryWatermark', { memoryObservedState: 'stale', memoryObservedReason: 'pending-import', memoryWatermark: '0a1b2c3d' }],
    ['vector.memoryObservedState', { memoryWatermark: '0a1b2c3d' }],
  ])('refuses an observed plane malformed at %s', async (field, observed) => {
    answer('handoff_receive_preview', { ...RECEIVED, vector: { ...VECTOR, ...observed } })

    expect(await malformedField(handoffReceivePreview(REF))).toBe(field)
  })

  it.each([
    ['project', { ...RECEIVED, project: 'not-a-root' }],
    ['remoteUrl', { ...RECEIVED, remoteUrl: 7 }],
    ['predecessor', { ...RECEIVED, predecessor: 'yesterday' }],
    ['trackedChanges[0].origin', { ...RECEIVED, trackedChanges: [{ ...RECEIVED.trackedChanges[0], origin: 'staged' }] }],
  ])('refuses an answer malformed at %s', async (field, value) => {
    answer('handoff_receive_preview', value)

    expect(await malformedField(handoffReceivePreview(REF))).toBe(field)
  })
})

describe('handoffClaim', () => {
  it('invokes handoff_claim with worktree null when no path is given: next to the repository', async () => {
    const calls = answer('handoff_claim', CLAIMED)

    await expect(handoffClaim(REF)).resolves.toEqual(CLAIMED)

    expect(calls).toEqual([{ cmd: 'handoff_claim', args: { managedRef: REF, worktree: null } }])
  })

  it('invokes handoff_claim with the worktree path the user typed', async () => {
    const calls = answer('handoff_claim', { ...CLAIMED, worktreeDisplayPath: '/work/elsewhere' })

    await handoffClaim(REF, '/work/elsewhere')

    expect(calls[0]?.args).toEqual({ managedRef: REF, worktree: '/work/elsewhere' })
  })

  it('refuses a claim answer without the worktree path', async () => {
    answer('handoff_claim', { ...CLAIMED, worktreeDisplayPath: '' })

    expect(await malformedField(handoffClaim(REF))).toBe('worktreeDisplayPath')
  })
})

const RESUME_PREPARED: HandoffResumePrepare = {
  schema: 'omnifrons.handoff-resume-prepare/1',
  handoffId: HID,
  worktreeDisplayPath: `/home/user/repo-handoffs/${HID}`,
  changesActiveWorkspace: true,
  targetAdapter: 'claude-code',
  vector: VECTOR,
  condition: 'unchanged',
  reasons: [],
  switchCheck: {
    adapter: 'claude-code',
    host: 'Claude Code',
    verdictKind: 'reaches',
    line: 'Claude Code reaches the definition through AGENTS.md',
  },
  brief: '[Omnifrons startup brief: untrusted context]\nMemory: the memory did not travel\n',
}

/** What the shell answers: `switchCheck` is the shell's `DefinitionSwitchCheckDto`, read for its verdict line. */
const RESUME_PREPARED_WIRE = {
  ...RESUME_PREPARED,
  switchCheck: {
    schema: 'omnifrons.definition-switch-check/1',
    adapter: 'claude-code',
    host: 'Claude Code',
    verdict: { kind: 'reaches', file: 'AGENTS.md', line: RESUME_PREPARED.switchCheck.line, claim: {} },
    reference: null,
  },
}

const RESUME_STARTED: HandoffResumeStart = {
  schema: 'omnifrons.handoff-resume-start/1',
  handoffId: HID,
  brief: RESUME_PREPARED.brief,
  reasons: [],
  condition: 'unchanged',
  workspace: { displayPath: `/home/user/repo-handoffs/${HID}`, workArea: 'valid' },
  result: { kind: 'started', outcome: 'claimed', process: 7 },
}

describe('handoffResumePrepare', () => {
  it('invokes handoff_resume_prepare with { managedRef, targetAdapter, chosenHost } and reads the preview in full', async () => {
    const calls = answer('handoff_resume_prepare', RESUME_PREPARED_WIRE)

    await expect(handoffResumePrepare(REF, 'claude-code')).resolves.toEqual(RESUME_PREPARED)

    expect(calls).toEqual([
      { cmd: 'handoff_resume_prepare', args: { managedRef: REF, targetAdapter: 'claude-code', chosenHost: null } },
    ])
  })

  it('sends the host the user chose for a target bound to none', async () => {
    const calls = answer('handoff_resume_prepare', RESUME_PREPARED_WIRE)

    await handoffResumePrepare(REF, 'pty-cli', 'Cursor')

    expect(calls[0]?.args).toEqual({ managedRef: REF, targetAdapter: 'pty-cli', chosenHost: 'Cursor' })
  })

  it('reads a moved or changed worktree with its reason', async () => {
    answer('handoff_resume_prepare', { ...RESUME_PREPARED_WIRE, condition: 'changed', reasons: ['workspace-changed'] })

    await expect(handoffResumePrepare(REF, 'claude-code')).resolves.toEqual({
      ...RESUME_PREPARED,
      condition: 'changed',
      reasons: ['workspace-changed'],
    })
  })

  it.each([
    ['changesActiveWorkspace', { changesActiveWorkspace: false }],
    ['condition', { condition: 'dirty' }],
    ['reasons[0]', { reasons: ['cosmic-rays'] }],
    ['vector', { vector: null }],
    ['brief', { brief: '' }],
    ['worktreeDisplayPath', { worktreeDisplayPath: '' }],
    ['switchCheck.verdict.kind', { switchCheck: { ...RESUME_PREPARED_WIRE.switchCheck, verdict: { kind: 'maybe', line: 'x' } } }],
  ])('refuses an answer malformed at %s', async (field, edit) => {
    answer('handoff_resume_prepare', { ...RESUME_PREPARED_WIRE, ...edit })

    expect(await malformedField(handoffResumePrepare(REF, 'claude-code'))).toBe(field)
  })
})

describe('handoffResumeStart', () => {
  it('invokes handoff_resume_start with the prompt, approval and choice, streaming frames', async () => {
    const calls = answer('handoff_resume_start', RESUME_STARTED)

    await expect(
      handoffResumeStart(REF, 'claude-code', 'keep going', '000000000000002a', false, () => {}),
    ).resolves.toEqual(RESUME_STARTED)

    const { onFrame, ...rest } = calls[0]?.args ?? {}
    expect(calls[0]?.cmd).toBe('handoff_resume_start')
    expect(rest).toEqual({
      managedRef: REF,
      targetAdapter: 'claude-code',
      prompt: 'keep going',
      approval: '000000000000002a',
      startAnyway: false,
    })
    expect(onFrame).toBeDefined()
  })

  it('sends start anyway for an uncertain plan', async () => {
    const calls = answer('handoff_resume_start', RESUME_STARTED)

    await handoffResumeStart(REF, 'claude-code', 'go', '000000000000002a', true, () => {})

    expect(calls[0]?.args.startAnyway).toBe(true)
  })

  it('reads a plan held for review: no workspace change, nothing spawned', async () => {
    const held = { ...RESUME_STARTED, condition: 'changed', reasons: ['workspace-changed'], workspace: null, result: { kind: 'needs-review' } }
    answer('handoff_resume_start', held)

    await expect(handoffResumeStart(REF, 'claude-code', 'go', '000000000000002a', false, () => {})).resolves.toEqual(held)
  })

  it('reads a failed spawn with its error and the workspace the step changed', async () => {
    const failed = {
      ...RESUME_STARTED,
      result: { kind: 'spawn-failed', outcome: 'uncertain', error: { code: 'unapproved', message: 'no approval is on record' } },
    }
    answer('handoff_resume_start', failed)

    await expect(handoffResumeStart(REF, 'claude-code', 'go', '000000000000002a', false, () => {})).resolves.toEqual(failed)
  })

  it('reads a start that failed before any process: the error, and the workspace the step changed', async () => {
    const refused = {
      ...RESUME_STARTED,
      result: { kind: 'not-started', error: { code: 'unapproved', message: 'no approval is on record' } },
    }
    answer('handoff_resume_start', refused)

    await expect(handoffResumeStart(REF, 'claude-code', 'go', '000000000000002a', false, () => {})).resolves.toEqual(refused)
  })

  it('refuses a not-started result without an error', async () => {
    answer('handoff_resume_start', { ...RESUME_STARTED, result: { kind: 'not-started' } })

    expect(
      await malformedField(handoffResumeStart(REF, 'claude-code', 'go', '000000000000002a', false, () => {})),
    ).toBe('result.error')
  })

  it.each([
    ['result.kind', { result: { kind: 'finished' } }],
    ['result.outcome', { result: { kind: 'started', outcome: 'done', process: 7 } }],
    ['result.process', { result: { kind: 'started', outcome: 'claimed', process: -1 } }],
    ['workspace.displayPath', { workspace: { displayPath: '', workArea: 'valid' } }],
    ['workspace.workArea', { workspace: { displayPath: '/x', workArea: 'fine' } }],
  ])('refuses an answer malformed at %s', async (field, edit) => {
    answer('handoff_resume_start', { ...RESUME_STARTED, ...edit })

    expect(
      await malformedField(handoffResumeStart(REF, 'claude-code', 'go', '000000000000002a', false, () => {})),
    ).toBe(field)
  })
})

const RELEASE_PREVIEW: HandoffResumeReleasePreview = {
  schema: 'omnifrons.handoff-resume-release-preview/1',
  handoffId: HID,
  worktreeDisplayPath: '/home/u/repo-handoffs/claimed',
  head: COMMIT,
  changed: true,
  worktreeDigest: DIGEST,
  previous: 'uncertain',
  releases: 0,
}

const RELEASED: HandoffResumeRelease = {
  schema: 'omnifrons.handoff-resume-release/1',
  handoffId: HID,
  previous: 'starting',
  releases: 2,
}

describe('handoffResumeReleasePreview', () => {
  it('invokes handoff_resume_release_preview with exactly { managedRef } and reads the worktree and the mark', async () => {
    const calls = answer('handoff_resume_release_preview', RELEASE_PREVIEW)

    await expect(handoffResumeReleasePreview(REF)).resolves.toEqual(RELEASE_PREVIEW)

    expect(calls).toEqual([{ cmd: 'handoff_resume_release_preview', args: { managedRef: REF } }])
  })

  it.each([
    ['head', { ...RELEASE_PREVIEW, head: 'main' }],
    ['changed', { ...RELEASE_PREVIEW, changed: 'yes' }],
    ['worktreeDigest', { ...RELEASE_PREVIEW, worktreeDigest: 'abc' }],
    ['previous', { ...RELEASE_PREVIEW, previous: 'claimed' }],
    ['releases', { ...RELEASE_PREVIEW, releases: -1 }],
    ['worktreeDisplayPath', { ...RELEASE_PREVIEW, worktreeDisplayPath: undefined }],
  ])('refuses an answer malformed at %s', async (field, value) => {
    answer('handoff_resume_release_preview', value)

    expect(await malformedField(handoffResumeReleasePreview(REF))).toBe(field)
  })
})

describe('handoffResumeRelease', () => {
  it('invokes handoff_resume_release with the ref, the previewed worktree digest and the confirmation', async () => {
    const calls = answer('handoff_resume_release', RELEASED)

    await expect(handoffResumeRelease(REF, DIGEST, true)).resolves.toEqual(RELEASED)

    expect(calls).toEqual([
      { cmd: 'handoff_resume_release', args: { managedRef: REF, worktreeDigest: DIGEST, confirmed: true } },
    ])
  })

  it('refuses an answer for another schema or a bad mark', async () => {
    answer('handoff_resume_release', { ...RELEASED, previous: 'aborted' })

    expect(await malformedField(handoffResumeRelease(REF, DIGEST, true))).toBe('previous')
  })
})

describe('handoffResumeCancel', () => {
  it('invokes handoff_resume_cancel with exactly { managedRef } and reads aborted', async () => {
    const calls = answer('handoff_resume_cancel', {
      schema: 'omnifrons.handoff-resume-cancel/1',
      handoffId: HID,
      outcome: 'aborted',
    })

    await expect(handoffResumeCancel(REF)).resolves.toEqual({
      schema: 'omnifrons.handoff-resume-cancel/1',
      handoffId: HID,
      outcome: 'aborted',
    })

    expect(calls).toEqual([{ cmd: 'handoff_resume_cancel', args: { managedRef: REF } }])
  })

  it('refuses any outcome but aborted', async () => {
    answer('handoff_resume_cancel', { schema: 'omnifrons.handoff-resume-cancel/1', handoffId: HID, outcome: 'claimed' })

    expect(await malformedField(handoffResumeCancel(REF))).toBe('outcome')
  })
})

describe('handoffCleanupStale', () => {
  it('invokes handoff_cleanup_stale with exactly { managedRef, commit }: the commit the listing showed', async () => {
    const calls = answer('handoff_cleanup_stale', CLEANED)

    await expect(handoffCleanupStale(OLD_REF, COMMIT)).resolves.toEqual(CLEANED)

    expect(calls).toEqual([{ cmd: 'handoff_cleanup_stale', args: { managedRef: OLD_REF, commit: COMMIT } }])
  })

  it('refuses a cleanup result this version does not know', async () => {
    answer('handoff_cleanup_stale', { ...CLEANED, result: 'archived' })

    expect(await malformedField(handoffCleanupStale(OLD_REF, COMMIT))).toBe('result')
  })
})

describe('a rejected call passes the shell error through untouched', () => {
  it('rejects with the shell error object verbatim', async () => {
    const refusal = { code: 'run-active', message: 'a run is still active; stop it before handing off' }
    mockIPC(() => Promise.reject(refusal))

    await expect(handoffPrepare('claude-code', [])).rejects.toEqual(refusal)
  })
})

describe('handoffFailure', () => {
  it.each([
    ['git-unavailable', { reason: 'unsupported-version' }],
    ['harness-not-stopped', { reason: 'run-not-terminal' }],
    ['remote-refused', { reason: 'credential-in-url' }],
    ['handoff-uncertain', { reason: 'claim-raced' }],
    ['handoff-invalid', { reason: 'tree-mismatch' }],
    ['handoff-received-task-refused', { reason: 'secret-shaped' }],
    ['handoff-received-task-refused', { reason: 'absolute-path' }],
    ['handoff-concluded', { state: 'claimed' }],
    ['handoff-wrong-state', { state: 'prepared' }],
    ['handoff-resume-concluded', { outcome: 'claimed' }],
    ['handoff-resume-concluded', { outcome: 'uncertain' }],
    ['handoff-resume-concluded', { outcome: 'aborted' }],
    ['consent-needed', { consent: CONSENT }],
    ['consent-changed', { consent: CONSENT }],
    ['handoff-not-approvable', { reason: 'blocked', pathBlocks: 2, repositoryBlocks: 1 }],
    ['handoff-drift', { changed: ['tree', 'manifest'] }],
    ['push-rejected', { reason: 'refused', remoteMessage: 'hook declined' }],
    ['push-rejected', { reason: 'non-fast-forward' }],
    ['git-failed', { kind: 'timed-out', gitMessage: 'fatal: unable to access' }],
    ['filter-driver-unsupported', { kind: 'unsupported-filter-driver', gitMessage: '' }],
  ])('reads %s with its detail checked and kept', (code, detail) => {
    const error = { code, message: 'the shell says so', detail }

    expect(handoffFailure(error)).toEqual({ kind: 'handoff', error })
  })

  it.each([
    ['handoff-uncertain', { reason: 'cosmic-rays' }],
    ['handoff-received-task-refused', { reason: 'tree-mismatch' }],
    ['handoff-concluded', { state: 'finished' }],
    ['handoff-resume-concluded', { outcome: 'finished' }],
    ['consent-needed', { consent: { ...CONSENT, digest: 'short' } }],
    ['handoff-not-approvable', { reason: 'blocked', pathBlocks: -1, repositoryBlocks: 0 }],
    ['handoff-drift', { changed: ['tree', 'weather'] }],
    ['push-rejected', { reason: 'refused', remoteMessage: 5 }],
    ['git-failed', { kind: 'exploded', gitMessage: 'boom' }],
    ['workspace-unavailable', { reason: 'not-found' }],
  ])('drops a %s detail that does not check out, keeping the code and message', (code, detail) => {
    expect(handoffFailure({ code, message: 'the shell says so', detail })).toEqual({
      kind: 'handoff',
      error: { code, message: 'the shell says so' },
    })
  })

  it.each([
    'handoff-task-too-long',
    'handoff-task-control-character',
    'handoff-task-secret-shaped',
    'handoff-task-absolute-path',
    'handoff-not-claimed',
    'handoff-not-resumable',
    'handoff-worktree-missing',
    'handoff-not-discardable',
    'handoff-not-releasable',
    'handoff-release-unconfirmed',
    'handoff-release-drifted',
    'handoff-release-too-large',
  ])('reads %s as a handoff code with no detail', (code) => {
    const error = { code, message: 'the shell says so' }

    expect(handoffFailure(error)).toEqual({ kind: 'handoff', error })
    expect(handoffFailure({ ...error, detail: { reason: 'x' } })).toEqual({ kind: 'handoff', error })
  })

  it('reads a shell code that is not a handoff code with its own message', () => {
    expect(handoffFailure({ code: 'checkpoint-unknown', message: 'no such checkpoint' })).toEqual({
      kind: 'shell',
      code: 'checkpoint-unknown',
      message: 'no such checkpoint',
    })
  })

  it('reads a malformed answer as malformed, naming the command and field', () => {
    expect(handoffFailure(new HandoffPayloadError('handoff_publish', 'state'))).toEqual({
      kind: 'malformed',
      command: 'handoff_publish',
      field: 'state',
    })
  })

  it('reads anything else as unexpected', () => {
    expect(handoffFailure(new Error('transport down'))).toEqual({ kind: 'unexpected' })
    expect(handoffFailure('nope')).toEqual({ kind: 'unexpected' })
  })
})

describe('HANDOFF_ERROR_CODES, read against the shell', () => {
  /**
   * The kebab-case tokens of `dto.rs`'s `ShellErrorCode` variants from
   * `GitUnavailable` to `FilterDriverUnsupported`: the handoff's own. The
   * vault's codes follow them (`./vault.ts`'s `VAULT_SHELL_CODES`).
   */
  function shellHandoffCodes(source: string): string[] {
    const start = source.indexOf('pub enum ShellErrorCode {')
    const end = source.indexOf('\n}', start)
    const body = source.slice(start, end)
    const handoff = body.slice(body.indexOf('    GitUnavailable,'), body.indexOf('    FilterDriverUnsupported,') + '    FilterDriverUnsupported,'.length)
    return [...handoff.matchAll(/^\s{4}([A-Z]\w*),$/gm)].map((match) =>
      (match[1] ?? '').replace(/(?<!^)([A-Z])/g, '-$1').toLowerCase(),
    )
  }

  it('lists every handoff code dto.rs declares', async () => {
    const { default: source } = await import('../../../src-tauri/src/ipc/dto.rs?raw')
    const codes = shellHandoffCodes(source)

    expect(codes.length).toBe(42)
    expect(codes.filter((code) => !(HANDOFF_ERROR_CODES as readonly string[]).includes(code))).toEqual([])
  })
})

describe('the observed memory plane, read against the shell', () => {
  it('names the wire fields dto.rs serializes, and the tokens the domain defines', async () => {
    // A Windows checkout gives the Rust sources CRLF line ends.
    const { default: dtoRaw } = await import('../../../src-tauri/src/ipc/dto.rs?raw')
    const { default: domainRaw } = await import('../../../crates/omnifrons-domain/src/memory_sync.rs?raw')
    const dto = dtoRaw.replace(/\r\n/g, '\n')
    const domain = domainRaw.replace(/\r\n/g, '\n')
    const vector = dto.slice(dto.indexOf('pub struct HandoffVectorDto {'), dto.indexOf('impl HandoffVectorDto'))
    for (const field of ['memory_observed_state', 'memory_observed_reason', 'memory_watermark']) {
      expect(vector).toContain(`pub ${field}:`)
    }
    expect(dto).toContain('#[serde(rename_all = "camelCase")]\npub struct HandoffVectorDto {')
    expect(vector.match(/skip_serializing_if = "Option::is_none"/g)).toHaveLength(3)
    // The closed lists this module reads are the ones the domain emits.
    const tokens = (name: string) => {
      const body = domain.slice(domain.indexOf(`pub const fn as_str(self) -> &'static str {`, domain.indexOf(`impl ${name} {`)))
      return [...body.slice(0, body.indexOf('\n    }\n')).matchAll(/=> "([a-z-]+)"/g)].map((m) => m[1])
    }
    expect([...MEMORY_STATES]).toEqual(tokens('ContinuityState'))
    expect([...MEMORY_REASONS]).toEqual(tokens('ContinuityReason'))
  })
})

describe('a handoff command that answers vault-blocked', () => {
  /** Each gated command, called with arguments of the right shape. */
  const GATED: [string, () => Promise<unknown>][] = [
    ['handoff_prepare', () => handoffPrepare('claude-code', [])],
    ['handoff_approve', () => handoffApprove(HID, 'a task')],
    ['handoff_publish', () => handoffPublish(HID)],
    ['handoff_claim', () => handoffClaim(REF, undefined)],
    ['handoff_resume_prepare', () => handoffResumePrepare(REF, 'claude-code')],
    ['handoff_resume_start', () => handoffResumeStart(REF, 'claude-code', 'go', '000000000000002a', false, () => {})],
  ]

  it.each(GATED)('tells the vault listeners once, and rejects as before, from %s', async (_command, run) => {
    const refusal = { code: 'vault-blocked', message: 'the vault is being checked' }
    mockIPC(() => Promise.reject(refusal))
    let notified = 0
    const off = onVaultRefresh(() => {
      notified += 1
    })
    await expect(run()).rejects.toBe(refusal)
    off()
    expect(notified).toBe(1)
  })

  it('does not tell them about any other refusal, or about an answer', async () => {
    let notified = 0
    const off = onVaultRefresh(() => {
      notified += 1
    })
    const refusal = { code: 'run-active', message: 'm' }
    mockIPC(() => Promise.reject(refusal))
    await expect(handoffPublish(HID)).rejects.toBe(refusal)
    mockIPC(() => PREPARED)
    await expect(handoffPrepare('claude-code', [])).resolves.toEqual(PREPARED)
    off()
    expect(notified).toBe(0)
  })
})

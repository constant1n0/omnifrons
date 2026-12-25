// The portable-work handoff section (task T6 of
// `odd/tasks/portable-work-handoff.md`, S2-S9): the sender's preview,
// opt-in, approval, consent, public-remote confirmation, publish and
// cancel; the receiver's listing, preview, claim and cleanup; and the
// error line. Rendered alone with a mocked `invoke`; `AgentPanel.test.tsx`
// covers how the panel hosts it.

import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'

import { HandoffSection, type HandoffResumeAnswer, type HandoffResumeRequest } from './HandoffSection'
import type {
  HandoffApprove,
  HandoffClaimedEntry,
  HandoffInterruptedEntry,
  HandoffClaimedList,
  HandoffConsent,
  HandoffPrepare,
  HandoffPreview,
  HandoffReceivePreview,
  HandoffRemoteList,
  HandoffResumePrepare,
  HandoffResumeStart,
  HandoffSent,
  HandoffSentList,
  HandoffVector,
} from './ipc/handoff'

const HID = '20261201T120000Z-0123456789abcdef'
const NEXT_HID = '20261201T120500Z-00112233445566ff'
const OLD_HID = '20261120T090000Z-fedcba9876543210'
const REF = `refs/omnifrons/handoffs/claude-code/${HID}`
const OLD_REF = `refs/omnifrons/handoffs/claude-code/${OLD_HID}`
const BASE = 'a1'.repeat(20)
const TREE = 'b2'.repeat(20)
const COMMIT = 'c3'.repeat(20)
const DIGEST = 'd4'.repeat(32)
const BLOB = 'e5'.repeat(20)
const ROOT = 'f6'.repeat(20)

/** A clean preview: nothing blocks, one untracked and one binary file left out until opted in. */
const CLEAN_PREVIEW: HandoffPreview = {
  handoffId: HID,
  base: BASE,
  tree: TREE,
  manifestDigest: DIGEST,
  trackedChanges: [
    { path: 'src/lib.rs', origin: 'tracked', change: 'modified', mode: '100644', object: BLOB, size: 120, binary: false },
    { path: 'run.sh', origin: 'tracked', change: 'added', mode: '100755', object: BLOB, size: 30, binary: false },
  ],
  deletions: [{ path: 'old.txt', origin: 'tracked', change: 'deleted' }],
  selectedUntracked: [],
  exclusions: [
    { path: 'target/out.o', class: 'ignored' },
    { path: '.omnifrons/outbox/a.pdf', class: 'outbox' },
    { path: '.omnifrons/state', class: 'product-directory' },
    { path: 'scratch.txt', class: 'untracked-not-selected' },
    { path: 'logo.png', class: 'binary-not-selected' },
    { path: 'fifo', class: 'special-file' },
  ],
  pathBlocks: [],
  repositoryBlocks: [],
  blocked: false,
}

const CLEAN: HandoffPrepare = {
  schema: 'omnifrons.handoff-prepare/1',
  remote: 'origin',
  recorded: true,
  task: null,
  preview: CLEAN_PREVIEW,
}

/** A preview with every path block reason and every repository block. */
const BLOCKED: HandoffPrepare = {
  ...CLEAN,
  preview: {
    ...CLEAN_PREVIEW,
    pathBlocks: [
      { path: '.env', reasons: [{ reason: 'suspected-secret', rule: 'dot-env' }] },
      { path: 'keys/id_ed25519', reasons: [{ reason: 'suspected-secret', rule: 'ssh-private-key' }] },
      { path: 'config.yml', reasons: [{ reason: 'suspected-secret', rule: 'secret-shaped-content' }, { reason: 'content-not-scanned' }] },
      { path: 'big.bin', reasons: [{ reason: 'oversized', size: 6_000_000, limit: 5_242_880 }] },
      { path: 'vendor/lib', reasons: [{ reason: 'nested-repository' }] },
      { path: 'deps/a', reasons: [{ reason: 'dirty-submodule' }] },
      { path: 'deps/b', reasons: [{ reason: 'unreachable-submodule-pointer' }] },
      { path: 'link', reasons: [{ reason: 'symlink-escapes-root' }] },
      { path: 'latest', reasons: [{ reason: 'symlink-target-not-included' }] },
      { path: 'art.psd', reasons: [{ reason: 'lfs' }, { reason: 'filter' }] },
    ],
    repositoryBlocks: [
      { block: 'divergent-state', state: 'rebase' },
      { block: 'unrepresentable-paths', count: 2 },
      { block: 'no-upstream' },
      { block: 'no-head' },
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

const CONSENT_NEEDED = { schema: 'omnifrons.handoff-consent-check/1', remote: 'origin', granted: false, consent: CONSENT }
const CONSENT_GRANTED = { schema: 'omnifrons.handoff-consent-check/1', remote: 'origin', granted: true }

const PUBLISHED = {
  schema: 'omnifrons.handoff-publish/1',
  handoffId: HID,
  managedRef: REF,
  commit: COMMIT,
  state: 'published-unverified',
}

const SENT: HandoffSentList = {
  schema: 'omnifrons.handoff-sent/1',
  handoffs: [
    { kind: 'sent', handoffId: OLD_HID, agent: 'claude-code', managedRef: OLD_REF, state: 'claimed', commit: COMMIT, createdUnixSeconds: 1_795_165_200 },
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
  ],
}

const REMOTE_LIST: HandoffRemoteList = {
  schema: 'omnifrons.handoff-remote/1',
  remote: 'origin',
  handoffs: [
    { managedRef: OLD_REF, agent: 'claude-code', handoffId: OLD_HID, commit: COMMIT, createdUnixSeconds: 1_795_165_200, stale: true },
    { managedRef: REF, agent: 'claude-code', handoffId: HID, commit: COMMIT, createdUnixSeconds: 1_796_126_400, stale: false },
  ],
  unrecognized: 1,
}

const RECEIVED: HandoffReceivePreview = {
  schema: 'omnifrons.handoff-receive-preview/1',
  handoffId: HID,
  agent: 'claude-code',
  managedRef: REF,
  project: `${BASE},${ROOT}`,
  remote: 'origin',
  remoteUrl: 'https://example.invalid/repo.git',
  base: BASE,
  commit: COMMIT,
  manifestDigest: DIGEST,
  trackedChanges: [{ path: 'src/lib.rs', origin: 'tracked', change: 'modified', mode: '100644', object: BLOB, size: 120, binary: false }],
  deletions: [{ path: 'old.txt', origin: 'tracked', change: 'deleted' }],
  selectedUntracked: [{ path: 'notes.md', origin: 'untracked', change: 'added', mode: '100644', object: BLOB, size: 8, binary: false }],
  vector: null,
  state: 'published-unverified',
}

/** The claimed list a fresh device answers: nothing claimed. */
const NO_CLAIMED: HandoffClaimedList = { schema: 'omnifrons.handoff-claimed/1', handoffs: [] }

interface Call {
  cmd: string
  args: Record<string, unknown>
}

type Handler = (cmd: string, args: Record<string, unknown>) => unknown

/** Renders the section with every command answered by `onCommand`; returns the calls it made. */
function mount(
  onCommand: Handler,
  props: {
    adapterId?: string | null
    runActive?: boolean
    approvalId?: string | null
    chosenHost?: string | null
    resume?: (request: HandoffResumeRequest) => Promise<HandoffResumeAnswer>
  } = {},
): Call[] {
  const calls: Call[] = []
  mockIPC((cmd, rawArgs) => {
    const args = (rawArgs ?? {}) as Record<string, unknown>
    calls.push({ cmd, args })
    return onCommand(cmd, args)
  })
  const adapterId = props.adapterId === undefined ? 'claude-code' : props.adapterId
  render(
    <HandoffSection
      adapterId={adapterId}
      runActive={props.runActive ?? false}
      approvalId={props.approvalId === undefined ? '000000000000002a' : props.approvalId}
      chosenHost={props.chosenHost ?? null}
      resume={props.resume ?? (() => Promise.reject(new Error('resume was not expected')))}
    />,
  )
  return calls
}

/** Answers each command from `answers`; any other command fails the test. */
function answers(table: Record<string, unknown | ((args: Record<string, unknown>) => unknown)>): Handler {
  const all: Record<string, unknown | ((args: Record<string, unknown>) => unknown)> = { handoff_list_claimed: NO_CLAIMED, ...table }
  return (cmd, args) => {
    if (!(cmd in all)) throw new Error(`unexpected command: ${cmd}`)
    const answer = all[cmd]
    return typeof answer === 'function' ? (answer as (args: Record<string, unknown>) => unknown)(args) : answer
  }
}

function argsOf(calls: Call[], cmd: string): Record<string, unknown>[] {
  return calls.filter((call) => call.cmd === cmd).map((call) => call.args)
}

function button(name: string): HTMLButtonElement {
  return screen.getByRole('button', { name }) as HTMLButtonElement
}

function items(label: string, scope: HTMLElement = document.body): string[] {
  return within(within(scope).getByRole('list', { name: label }))
    .getAllByRole('listitem')
    .map((item) => item.textContent ?? '')
}

/** Clicks "Prepare handoff" and waits for the preview. */
async function prepare(): Promise<HTMLElement> {
  fireEvent.click(button('Prepare handoff'))
  return screen.findByRole('region', { name: 'Handoff preview' })
}

/** The single error line's text. */
async function alertText(): Promise<string> {
  return (await screen.findByRole('alert')).textContent ?? ''
}

afterEach(() => {
  clearMocks()
})

describe('HandoffSection prepare and preview (S2, S4)', () => {
  it('prepares with the picked adapter and no selection, and previews every change and exclusion class', async () => {
    const calls = mount(answers({ handoff_prepare: CLEAN }))

    const preview = await prepare()

    expect(argsOf(calls, 'handoff_prepare')).toEqual([{ adapterId: 'claude-code', selected: [] }])
    expect(within(preview).getByLabelText('Publish remote').textContent).toBe('Remote: origin (the branch upstream)')
    expect(within(preview).getByLabelText('Candidate binding').textContent).toBe(
      `Handoff ${HID}, base ${BASE}, tree ${TREE}, manifest ${DIGEST}`,
    )
    expect(items('Tracked changes', preview)).toEqual(['src/lib.rs — modified, 120 bytes', 'run.sh — added, 30 bytes, executable'])
    expect(items('Deletions', preview)).toEqual(['old.txt — deleted'])
    expect(items('Selected untracked files', preview)).toEqual(['none'])
    expect(items('Excluded paths', preview)).toEqual([
      'target/out.o — ignored by Git; it cannot be opted in',
      '.omnifrons/outbox/a.pdf — the outbox; never handed off',
      '.omnifrons/state — an Omnifrons product directory; never handed off',
      'fifo — not a regular file, link or submodule; it cannot be handed off',
    ])
    expect(items('Blocked paths', preview)).toEqual(['none'])
    expect(items('Repository blocks', preview)).toEqual(['none'])
  })

  it('names every path block with each reason, and every repository block', async () => {
    mount(answers({ handoff_prepare: BLOCKED }))

    const preview = await prepare()

    expect(items('Blocked paths', preview)).toEqual([
      '.env: may hold a secret (a .env file)',
      'keys/id_ed25519: may hold a secret (an SSH private key name)',
      'config.yml: may hold a secret (secret-shaped content); its content could not be scanned for secrets',
      'big.bin: larger than the limit (6000000 bytes; the limit is 5242880 bytes)',
      'vendor/lib: a nested Git repository',
      'deps/a: a submodule with uncommitted changes',
      'deps/b: a submodule pointer the remote may not have',
      'link: a symbolic link that points outside the repository',
      'latest: a symbolic link whose target is not handed off with it',
      'art.psd: a Git LFS pointer; a file under a Git filter',
    ])
    expect(items('Repository blocks', preview)).toEqual([
      'a rebase is in progress',
      '2 paths cannot be represented in a handoff',
      'the current branch has no upstream remote',
      'the repository has no commit to hand off from',
    ])
  })

  it('says when no candidate was built and no remote is known', async () => {
    const bare: Partial<HandoffPreview> = { ...CLEAN_PREVIEW }
    delete bare.base
    delete bare.tree
    delete bare.manifestDigest
    mount(answers({ handoff_prepare: { schema: CLEAN.schema, recorded: false, task: null, preview: bare } }))

    const preview = await prepare()

    expect(within(preview).getByLabelText('Publish remote').textContent).toBe('Remote: none (the branch has no upstream)')
    expect(within(preview).getByLabelText('Candidate binding').textContent).toBe(`Handoff ${HID}: no candidate was built`)
    expect(button('Approve handoff').disabled).toBe(true)
    expect(screen.getByText('Approve needs: a built candidate.')).toBeTruthy()
  })
})

/** `CLEAN` prepared again with `scratch.txt` opted in, under a new handoff id. */
const WITH_SCRATCH: HandoffPrepare = {
  ...CLEAN,
  preview: {
    ...CLEAN_PREVIEW,
    handoffId: NEXT_HID,
    selectedUntracked: [{ path: 'scratch.txt', origin: 'untracked', change: 'added', mode: '100644', object: BLOB, size: 5, binary: false }],
    exclusions: CLEAN_PREVIEW.exclusions.filter((exclusion) => exclusion.path !== 'scratch.txt'),
  },
}

function checkbox(name: RegExp): HTMLInputElement {
  return screen.getByRole('checkbox', { name }) as HTMLInputElement
}

describe('HandoffSection opt-in (S3)', () => {
  it('offers each untracked and binary file left out as a checkbox, none checked, and nothing else', async () => {
    mount(answers({ handoff_prepare: CLEAN }))

    const preview = await prepare()

    const group = within(preview).getByRole('group', { name: 'Files to opt in' })
    const boxes = within(group).getAllByRole('checkbox') as HTMLInputElement[]
    expect(boxes.map((box) => box.checked)).toEqual([false, false])
    expect(checkbox(/^scratch\.txt/).labels?.[0]?.textContent).toBe('scratch.txt — untracked; not selected')
    expect(checkbox(/^logo\.png/).labels?.[0]?.textContent).toBe('logo.png — binary; not selected')
    expect(within(group).queryByRole('checkbox', { name: /target\/out\.o/ })).toBeNull()
  })

  it('prepares again with the selection when a file is checked, and again without it when unchecked', async () => {
    const calls = mount(
      answers({ handoff_prepare: (args: Record<string, unknown>) => ((args.selected as string[]).length === 0 ? CLEAN : WITH_SCRATCH) }),
    )
    await prepare()

    fireEvent.click(checkbox(/^scratch\.txt/))

    await waitFor(() => expect(checkbox(/^scratch\.txt/).checked).toBe(true))
    expect(screen.getByLabelText('Candidate binding').textContent).toContain(NEXT_HID)
    expect(checkbox(/^scratch\.txt/).labels?.[0]?.textContent).toBe('scratch.txt — selected')
    expect(items('Selected untracked files')).toEqual(['scratch.txt — added, 5 bytes'])

    fireEvent.click(checkbox(/^scratch\.txt/))

    await waitFor(() => expect(checkbox(/^scratch\.txt/).checked).toBe(false))
    expect(argsOf(calls, 'handoff_prepare').map((args) => args.selected)).toEqual([[], ['scratch.txt'], []])
  })

  it('keeps the shown selection when preparing again is refused', async () => {
    let first = true
    mount(
      answers({
        handoff_prepare: () => {
          if (first) {
            first = false
            return CLEAN
          }
          return Promise.reject({ code: 'worktree-changed', message: 'the worktree changed' })
        },
      }),
    )
    await prepare()

    fireEvent.click(checkbox(/^scratch\.txt/))

    expect(await alertText()).toBe('worktree-changed: The worktree changed while the candidate was built. Prepare again.')
    expect(checkbox(/^scratch\.txt/).checked).toBe(false)
    expect(screen.getByLabelText('Candidate binding').textContent).toContain(HID)
  })
})

describe('HandoffSection approval (S2, S4)', () => {
  it('holds Approve while anything blocks', async () => {
    const calls = mount(answers({ handoff_prepare: BLOCKED }))
    await prepare()

    expect(button('Approve handoff').disabled).toBe(true)
    expect(screen.getByText('Approve needs: every block resolved.')).toBeTruthy()
    fireEvent.click(button('Approve handoff'))
    expect(argsOf(calls, 'handoff_approve')).toEqual([])
  })

  it('approves the previewed handoff id, shows the binding, then checks the remote consent', async () => {
    const calls = mount(answers({ handoff_prepare: CLEAN, handoff_approve: APPROVED, handoff_consent_check: CONSENT_GRANTED }))
    await prepare()

    fireEvent.click(button('Approve handoff'))

    const approval = await screen.findByLabelText('Approval')
    expect(approval.textContent).toBe(`Approved: handoff ${HID}, base ${BASE}, tree ${TREE}, manifest ${DIGEST}`)
    await screen.findByText('Git may reach origin: consent granted.')
    expect(argsOf(calls, 'handoff_approve')).toEqual([{ handoffId: HID, task: null }])
    expect(argsOf(calls, 'handoff_consent_check')).toEqual([{}])
  })

  it('shows the drift fields when the candidate changed, and asks for a new preparation', async () => {
    mount(
      answers({
        handoff_prepare: CLEAN,
        handoff_approve: () =>
          Promise.reject({ code: 'handoff-drift', message: 'drifted', detail: { changed: ['tree', 'manifest'] } }),
      }),
    )
    await prepare()

    fireEvent.click(button('Approve handoff'))

    expect(await alertText()).toBe(
      'handoff-drift: The candidate changed after the preview. Prepare and approve it again. Changed: tree, manifest.',
    )
    expect(button('Approve handoff').disabled).toBe(true)
    expect(screen.getByText('Approve needs: a new preparation.')).toBeTruthy()
  })
})

/** Prepares and approves `CLEAN`; the consent check answers `check`. */
async function approve(table: Record<string, unknown | ((args: Record<string, unknown>) => unknown)>, check: unknown): Promise<Call[]> {
  const calls = mount(answers({ handoff_prepare: CLEAN, handoff_approve: APPROVED, handoff_consent_check: check, ...table }))
  await prepare()
  fireEvent.click(button('Approve handoff'))
  await screen.findByLabelText('Approval')
  return calls
}

describe('HandoffSection consent (S6)', () => {
  it('shows the remote, its URL and every finding, and grants with the digest it showed', async () => {
    const calls = await approve({ handoff_consent_grant: { schema: 'omnifrons.handoff-consent-grant/1', remote: 'origin' } }, CONSENT_NEEDED)

    const consent = await screen.findByRole('region', { name: 'Remote consent' })
    expect(within(consent).getByLabelText('Consent remote').textContent).toBe('Remote: origin (https://example.invalid/repo.git)')
    expect(items('Git configuration findings', consent)).toEqual([
      'global credential.helper = store (execution-capable)',
      'local http.sslVerify (security-relevant)',
    ])
    fireEvent.click(button('Allow Git to reach origin'))

    await screen.findByText('Git may reach origin: consent granted.')
    expect(argsOf(calls, 'handoff_consent_grant')).toEqual([{ remote: 'origin', digest: DIGEST }])
    expect(screen.queryByRole('region', { name: 'Remote consent' })).toBeNull()
  })

  it('shows the changed configuration when the grant is refused, and grants with the new digest', async () => {
    const changed = { ...CONSENT, digest: 'ab'.repeat(32), findings: [{ scope: 'local', key: 'core.sshCommand', value: 'ssh -i k', class: 'execution-capable' }] }
    let refused = false
    const calls = await approve(
      {
        handoff_consent_grant: () => {
          if (refused) return { schema: 'omnifrons.handoff-consent-grant/1', remote: 'origin' }
          refused = true
          return Promise.reject({ code: 'consent-changed', message: 'changed', detail: { consent: changed } })
        },
      },
      CONSENT_NEEDED,
    )
    await screen.findByRole('region', { name: 'Remote consent' })
    fireEvent.click(button('Allow Git to reach origin'))

    expect(await alertText()).toBe(
      "consent-changed: The remote's Git configuration changed since it was shown. Review it again below. (remote: origin)",
    )
    expect(items('Git configuration findings')).toEqual(['local core.sshCommand = ssh -i k (execution-capable)'])
    fireEvent.click(button('Allow Git to reach origin'))

    await screen.findByText('Git may reach origin: consent granted.')
    expect(argsOf(calls, 'handoff_consent_grant').map((args) => args.digest)).toEqual([DIGEST, 'ab'.repeat(32)])
  })
})

describe('HandoffSection publish (S5)', () => {
  it('holds Publish until this handoff is confirmed for a possibly public remote, then publishes it', async () => {
    const calls = await approve(
      {
        handoff_confirm_public_remote: { schema: 'omnifrons.handoff-confirm-public-remote/1', handoffId: HID },
        handoff_publish: PUBLISHED,
      },
      CONSENT_GRANTED,
    )
    await screen.findByText('Git may reach origin: consent granted.')

    const confirm = screen.getByRole('region', { name: 'Public remote confirmation' })
    expect(confirm.textContent).toContain('origin may be public: anyone who can read it can read these changes.')
    expect(button('Publish handoff').disabled).toBe(true)
    expect(screen.getByText('Publish needs: the public-remote confirmation.')).toBeTruthy()

    fireEvent.click(button('Confirm publishing to origin'))
    await waitFor(() => expect(button('Publish handoff').disabled).toBe(false))
    fireEvent.click(button('Publish handoff'))

    const published = await screen.findByLabelText('Published')
    expect(published.textContent).toBe(`Published: ${REF} at commit ${COMMIT}; state published-unverified.`)
    expect(argsOf(calls, 'handoff_confirm_public_remote')).toEqual([{ handoffId: HID }])
    expect(argsOf(calls, 'handoff_publish')).toEqual([{ handoffId: HID }])
  })

  it('holds Publish until consent is granted for the remote', async () => {
    await approve({}, CONSENT_NEEDED)
    await screen.findByRole('region', { name: 'Remote consent' })

    expect(button('Publish handoff').disabled).toBe(true)
    expect(screen.getByText('Publish needs: consent for origin, the public-remote confirmation.')).toBeTruthy()
  })

  it('opens the consent a refused publish carries', async () => {
    await approve(
      {
        handoff_confirm_public_remote: { schema: 'omnifrons.handoff-confirm-public-remote/1', handoffId: HID },
        handoff_publish: () => Promise.reject({ code: 'consent-needed', message: 'consent', detail: { consent: CONSENT } }),
      },
      CONSENT_GRANTED,
    )
    await screen.findByText('Git may reach origin: consent granted.')
    fireEvent.click(button('Confirm publishing to origin'))
    await waitFor(() => expect(button('Publish handoff').disabled).toBe(false))
    fireEvent.click(button('Publish handoff'))

    expect(await alertText()).toBe(
      'consent-needed: Git needs your consent before it reaches this remote. Review it below. (remote: origin)',
    )
    expect(screen.getByRole('region', { name: 'Remote consent' })).toBeTruthy()
    expect(button('Publish handoff').disabled).toBe(true)
  })
})

describe('HandoffSection with a blocked vault (S3)', () => {
  const VAULT_BLOCKED_LINE =
    'vault-blocked: The vault is being checked, has notes that are cloud-only or unreadable, or cannot be checked. Fix it and check the vault again, then try once more.'
  const refusal = () => Promise.reject({ code: 'vault-blocked', message: 'SHELL TEXT' })

  it('shows the refusal of an approve, and keeps the preview so the user can try again once the vault is fixed', async () => {
    mount(answers({ handoff_prepare: CLEAN, handoff_approve: refusal }))
    await prepare()

    fireEvent.click(button('Approve handoff'))

    expect(await alertText()).toBe(VAULT_BLOCKED_LINE)
    expect(button('Approve handoff').disabled).toBe(false)
    expect(screen.queryByText('Approve needs: a new preparation.')).toBeNull()
  })

  it('shows the refusal of a claim, and leaves the preview open', async () => {
    mount(answers({ handoff_list_remote: REMOTE_LIST, handoff_receive_preview: RECEIVED, handoff_claim: refusal }))
    await listRemote()
    fireEvent.click(button(`Preview ${HID}`))
    await screen.findByRole('region', { name: 'Received handoff' })

    fireEvent.click(button('Claim handoff'))

    expect(await alertText()).toBe(VAULT_BLOCKED_LINE)
    expect(screen.getByRole('region', { name: 'Received handoff' })).toBeTruthy()
  })

  it('still lists, so the read-only listings stay usable while the gated steps are refused', async () => {
    const calls = mount(answers({ handoff_list_remote: REMOTE_LIST, handoff_prepare: refusal }))

    fireEvent.click(button('Prepare handoff'))
    expect(await alertText()).toBe(VAULT_BLOCKED_LINE)
    await listRemote()

    expect(argsOf(calls, 'handoff_list_remote')).toEqual([{}])
  })
})

describe('HandoffSection cancel (S8)', () => {
  it('cancels the open handoff and says what became of each ref', async () => {
    const cancelled = { schema: 'omnifrons.handoff-cancel/1', handoffId: HID, localRef: 'deleted', remoteRef: 'absent', state: 'aborted' }
    const calls = mount(answers({ handoff_prepare: CLEAN, handoff_cancel: cancelled }))
    await prepare()

    fireEvent.click(button('Cancel handoff'))

    const result = await screen.findByLabelText('Cancelled')
    expect(result.textContent).toBe(`Cancelled ${HID}: local ref deleted, remote ref absent; state aborted.`)
    expect(argsOf(calls, 'handoff_cancel')).toEqual([{ handoffId: HID }])
    expect(screen.queryByRole('region', { name: 'Handoff preview' })).toBeNull()
  })
})

describe('HandoffSection sent handoffs', () => {
  it('lists each sent handoff with its HTP state and reason, and cancels one that has not ended', async () => {
    const cancelled = { schema: 'omnifrons.handoff-cancel/1', handoffId: HID, localRef: 'deleted', remoteRef: 'deleted', state: 'aborted' }
    const calls = mount(answers({ handoff_list_sent: SENT, handoff_cancel: cancelled }))

    fireEvent.click(button('Show sent handoffs'))

    const sent = await screen.findByRole('region', { name: 'Sent handoffs' })
    expect(items('Sent handoff list', sent)).toEqual([
      `${OLD_HID} (claude-code, 2026-11-20T09:00:00Z, commit ${COMMIT.slice(0, 12)}): claimed — claimed by a receiver`,
      `${HID} (claude-code, 2026-12-01T12:00:00Z, commit ${COMMIT.slice(0, 12)}): uncertain — needs review; the remote ref holds another commit (remote-ref-elsewhere)Cancel`,
    ])
    expect(within(sent).queryByRole('button', { name: `Cancel ${OLD_HID}` })).toBeNull()

    fireEvent.click(button(`Cancel ${HID}`))

    await waitFor(() => expect(items('Sent handoff list', sent)[1]).toContain(': aborted — cancelled'))
    expect(argsOf(calls, 'handoff_cancel')).toEqual([{ handoffId: HID }])
    expect(within(sent).getByLabelText('Cancelled').textContent).toBe(
      `Cancelled ${HID}: local ref deleted, remote ref deleted; state aborted.`,
    )
  })
})

describe('HandoffSection resuming an interrupted publication (#350)', () => {
  const PENDING_LIST: HandoffSentList = {
    ...SENT,
    handoffs: [{ ...(SENT.handoffs[1] as HandoffSent), state: 'publication-pending', reason: undefined }, SENT.handoffs[0] as HandoffSent],
  }

  async function listPending(table: Record<string, unknown | ((args: Record<string, unknown>) => unknown)>): Promise<{ calls: Call[]; sent: HTMLElement }> {
    const calls = mount(answers({ handoff_list_sent: PENDING_LIST, ...table }))
    fireEvent.click(button('Show sent handoffs'))
    const sent = await screen.findByRole('region', { name: 'Sent handoffs' })
    return { calls, sent }
  }

  it('offers Publish again on a publication-pending row only, and publishes that handoff', async () => {
    const { calls, sent } = await listPending({ handoff_publish: PUBLISHED })
    expect(items('Sent handoff list', sent)[0]).toContain('publishing started; publish again to resume it')
    expect(within(sent).queryByRole('button', { name: `Publish again ${OLD_HID}` })).toBeNull()

    fireEvent.click(button(`Publish again ${HID}`))

    await waitFor(() => expect(items('Sent handoff list', sent)[0]).toContain(': published-unverified — published; not verified'))
    expect(argsOf(calls, 'handoff_publish')).toEqual([{ handoffId: HID }])
    expect(within(sent).queryByRole('button', { name: `Publish again ${HID}` })).toBeNull()
    expect(within(sent).getByLabelText('Published').textContent).toBe(`Published: ${REF} at commit ${COMMIT}; state published-unverified.`)
  })

  it('offers no publish control on rows in any other state', async () => {
    mount(answers({ handoff_list_sent: SENT }))
    fireEvent.click(button('Show sent handoffs'))
    const sent = await screen.findByRole('region', { name: 'Sent handoffs' })
    expect(within(sent).queryAllByRole('button', { name: /^Publish again/ })).toHaveLength(0)
  })

  it('shows a public-remote refusal, offers the confirmation, and publishes once confirmed', async () => {
    let confirmed = false
    const { calls, sent } = await listPending({
      handoff_confirm_public_remote: () => {
        confirmed = true
        return { schema: 'omnifrons.handoff-confirm-public-remote/1', handoffId: HID }
      },
      handoff_publish: () =>
        confirmed ? PUBLISHED : Promise.reject({ code: 'public-remote-unconfirmed', message: 'SHELL TEXT' }),
    })

    fireEvent.click(button(`Publish again ${HID}`))
    expect(await alertText()).toBe('public-remote-unconfirmed: Confirm publishing this handoff to a possibly public remote first.')
    expect(items('Sent handoff list', sent)[0]).toContain('publication-pending')

    fireEvent.click(button(`Confirm publishing ${HID} to a possibly public remote`))
    await waitFor(() => expect(argsOf(calls, 'handoff_confirm_public_remote')).toEqual([{ handoffId: HID }]))
    await waitFor(() => expect(within(sent).queryByRole('button', { name: `Confirm publishing ${HID} to a possibly public remote` })).toBeNull())
    fireEvent.click(button(`Publish again ${HID}`))

    await waitFor(() => expect(items('Sent handoff list', sent)[0]).toContain('published-unverified'))
    expect(argsOf(calls, 'handoff_publish')).toEqual([{ handoffId: HID }, { handoffId: HID }])
  })

  it('opens the consent a refused resume carries and keeps the row pending', async () => {
    const { sent } = await listPending({
      handoff_publish: () => Promise.reject({ code: 'consent-needed', message: 'consent', detail: { consent: CONSENT } }),
    })

    fireEvent.click(button(`Publish again ${HID}`))

    expect(await alertText()).toBe(
      'consent-needed: Git needs your consent before it reaches this remote. Review it below. (remote: origin)',
    )
    expect(screen.getByRole('region', { name: 'Remote consent' })).toBeTruthy()
    expect(items('Sent handoff list', sent)[0]).toContain('publication-pending')
  })

  it('is held while a run is active', async () => {
    mount(answers({ handoff_list_sent: PENDING_LIST }), { runActive: true })
    fireEvent.click(button('Show sent handoffs'))
    await screen.findByRole('region', { name: 'Sent handoffs' })
    expect(button(`Publish again ${HID}`).disabled).toBe(true)
  })
})

describe('HandoffSection an unreadable sent record', () => {
  it('shows the unreadable row with its id and reason and offers no action on it, while the others work', async () => {
    const BAD = '20261201T130000Z-0000000000000001'
    mount(
      answers({
        handoff_list_sent: { ...SENT, handoffs: [{ kind: 'unreadable', handoffId: BAD, reason: 'record-unreadable' }, ...SENT.handoffs] },
      }),
    )

    fireEvent.click(button('Show sent handoffs'))

    const sent = await screen.findByRole('region', { name: 'Sent handoffs' })
    const rows = items('Sent handoff list', sent)
    expect(rows[0]).toBe(`${BAD}: this record cannot be read by this version.`)
    expect(rows).toHaveLength(3)
    expect(within(sent).queryByRole('button', { name: `Cancel ${BAD}` })).toBeNull()
    expect(within(sent).getByRole('button', { name: `Cancel ${HID}` })).toBeTruthy()
  })
})

describe('HandoffSection a record the store could not read right now', () => {
  const BAD = '20261201T130000Z-0000000000000001'

  it('says in the sent list that it can be tried again, with no action on it', async () => {
    mount(
      answers({
        handoff_list_sent: { ...SENT, handoffs: [{ kind: 'unreadable', handoffId: BAD, reason: 'store-unavailable' }, ...SENT.handoffs] },
      }),
    )

    fireEvent.click(button('Show sent handoffs'))

    const sent = await screen.findByRole('region', { name: 'Sent handoffs' })
    expect(items('Sent handoff list', sent)[0]).toBe(`${BAD}: this record could not be read right now; list the handoffs again to retry.`)
    expect(within(sent).queryByRole('button', { name: `Cancel ${BAD}` })).toBeNull()
  })
})

/** Lists the remote and waits for its region. */
async function listRemote(): Promise<HTMLElement> {
  fireEvent.click(button('List remote handoffs'))
  return screen.findByRole('region', { name: 'Remote handoffs' })
}

describe('an unreadable received record on the remote list', () => {
  const BAD = '20261201T130000Z-00000000000000aa'
  const BAD_REF = `refs/omnifrons/handoffs/claude-code/${BAD}`
  const BUSY = '20261201T140000Z-00000000000000bb'
  const BUSY_REF = `refs/omnifrons/handoffs/claude-code/${BUSY}`
  const row = (handoffId: string, managedRef: string, seconds: number, unreadable: 'record-unreadable' | 'store-unavailable') => ({
    managedRef,
    agent: 'claude-code',
    handoffId,
    commit: COMMIT,
    createdUnixSeconds: seconds,
    stale: false,
    unreadable,
  })
  const WITH_BAD: HandoffRemoteList = {
    ...REMOTE_LIST,
    handoffs: [...REMOTE_LIST.handoffs, row(BAD, BAD_REF, 1_796_130_000, 'record-unreadable'), row(BUSY, BUSY_REF, 1_796_133_600, 'store-unavailable')],
  }
  const DISCARDED = { schema: 'omnifrons.handoff-discard/1', handoffId: BAD }

  it('shows the row with its reason and only a Discard action, and the healthy rows keep theirs', async () => {
    mount(answers({ handoff_list_remote: WITH_BAD }))

    const remote = await listRemote()

    expect(items('Remote handoff list', remote)).toEqual([
      `${OLD_HID} (claude-code, 2026-11-20T09:00:00Z, commit ${COMMIT.slice(0, 12)}): older than 7 days, unclaimedPreviewClean up`,
      `${HID} (claude-code, 2026-12-01T12:00:00Z, commit ${COMMIT.slice(0, 12)})Preview`,
      `${BAD} (claude-code, 2026-12-01T13:00:00Z, commit ${COMMIT.slice(0, 12)}): this record cannot be read by this version.Discard`,
      `${BUSY} (claude-code, 2026-12-01T14:00:00Z, commit ${COMMIT.slice(0, 12)}): this record could not be read right now; list the handoffs again to retry.`,
    ])
    expect(within(remote).queryByRole('button', { name: `Preview ${BAD}` })).toBeNull()
    expect(within(remote).queryByRole('button', { name: `Discard ${BUSY}` })).toBeNull()
  })

  it('offers no Discard on the row any more once the discard is refused as out of date, and shows the refusal', async () => {
    const calls = mount(
      answers({
        handoff_list_remote: WITH_BAD,
        handoff_discard_unreadable: () => Promise.reject({ code: 'handoff-not-discardable', message: 'SHELL TEXT' }),
      }),
    )
    const remote = await listRemote()

    fireEvent.click(within(remote).getByRole('button', { name: `Discard ${BAD}` }))
    fireEvent.click(await screen.findByRole('button', { name: `Confirm discard of ${BAD}` }))

    expect(await alertText()).toBe('handoff-not-discardable: Only an unreadable handoff record of this project can be discarded; the list is out of date.')
    await waitFor(() => expect(within(remote).queryByRole('button', { name: `Discard ${BAD}` })).toBeNull())
    expect(argsOf(calls, 'handoff_discard_unreadable')).toEqual([{ handoffId: BAD }])
    expect(screen.queryByRole('region', { name: 'Discard unreadable handoff' })).toBeNull()
  })

  it('discards it through the existing command, after the confirmation, and the row comes back unseen', async () => {
    const calls = mount(answers({ handoff_list_remote: WITH_BAD, handoff_discard_unreadable: DISCARDED }))
    const remote = await listRemote()

    fireEvent.click(within(remote).getByRole('button', { name: `Discard ${BAD}` }))
    const confirmation = await screen.findByRole('region', { name: 'Discard unreadable handoff' })
    expect(argsOf(calls, 'handoff_discard_unreadable')).toEqual([])
    fireEvent.click(within(confirmation).getByRole('button', { name: `Confirm discard of ${BAD}` }))

    await waitFor(() => expect(argsOf(calls, 'handoff_discard_unreadable')).toEqual([{ handoffId: BAD }]))
    await waitFor(() => expect(screen.queryByRole('button', { name: `Discard ${BAD}` })).toBeNull())
    expect(items('Remote handoff list', remote)[2]).toBe(`${BAD} (claude-code, 2026-12-01T13:00:00Z, commit ${COMMIT.slice(0, 12)})Preview`)
    expect(screen.queryByRole('region', { name: 'Discard unreadable handoff' })).toBeNull()
  })
})

describe('HandoffSection receiving (S7, S8, S9)', () => {
  it('lists the remote handoffs, offers stale ones for cleanup, and counts what is not a handoff', async () => {
    mount(answers({ handoff_list_remote: REMOTE_LIST }))

    const remote = await listRemote()

    expect(within(remote).getByText('Remote: origin')).toBeTruthy()
    expect(items('Remote handoff list', remote)).toEqual([
      `${OLD_HID} (claude-code, 2026-11-20T09:00:00Z, commit ${COMMIT.slice(0, 12)}): older than 7 days, unclaimedPreviewClean up`,
      `${HID} (claude-code, 2026-12-01T12:00:00Z, commit ${COMMIT.slice(0, 12)})Preview`,
    ])
    expect(within(remote).getByText('1 ref under the handoff namespace is not a handoff and is not shown.')).toBeTruthy()
    expect(within(remote).queryByRole('button', { name: `Clean up ${HID}` })).toBeNull()
  })

  it('cleans up a stale handoff in one click, under the commit the listing showed', async () => {
    const calls = mount(
      answers({
        handoff_list_remote: REMOTE_LIST,
        handoff_cleanup_stale: { schema: 'omnifrons.handoff-cleanup/1', managedRef: OLD_REF, result: 'deleted' },
      }),
    )
    await listRemote()

    fireEvent.click(button(`Clean up ${OLD_HID}`))

    await waitFor(() => expect(items('Remote handoff list')[0]).toContain('deleted from the remote'))
    expect(argsOf(calls, 'handoff_cleanup_stale')).toEqual([{ managedRef: OLD_REF, commit: COMMIT }])
    expect(screen.queryByRole('button', { name: `Clean up ${OLD_HID}` })).toBeNull()
  })

  it('previews a handoff with the project roots and the remote, and every change', async () => {
    const calls = mount(answers({ handoff_list_remote: REMOTE_LIST, handoff_receive_preview: RECEIVED }))
    await listRemote()

    fireEvent.click(button(`Preview ${HID}`))

    const preview = await screen.findByRole('region', { name: 'Received handoff' })
    expect(argsOf(calls, 'handoff_receive_preview')).toEqual([{ managedRef: REF }])
    expect(within(preview).getByLabelText('Project').textContent).toBe(`Project root commits: ${BASE}, ${ROOT}`)
    expect(within(preview).getByLabelText('Received remote').textContent).toBe(
      'Remote: origin (https://example.invalid/repo.git). Forks of a project share its root commits: check the remote.',
    )
    expect(within(preview).getByLabelText('Received state').textContent).toBe(
      'State: published-unverified — published; not verified, so the claim is yours to make.',
    )
    expect(items('Tracked changes', preview)).toEqual(['src/lib.rs — modified, 120 bytes'])
    expect(items('Deletions', preview)).toEqual(['old.txt — deleted'])
    expect(items('Selected untracked files', preview)).toEqual(['notes.md — added, 8 bytes'])
  })

  it('claims next to the repository when no path is typed, and shows where the worktree is', async () => {
    const claimed = { schema: 'omnifrons.handoff-claim/1', handoffId: HID, worktreeDisplayPath: `/home/u/repo-handoffs/${HID}`, state: 'claimed' }
    const calls = mount(answers({ handoff_list_remote: REMOTE_LIST, handoff_receive_preview: RECEIVED, handoff_claim: claimed }))
    await listRemote()
    fireEvent.click(button(`Preview ${HID}`))
    await screen.findByRole('region', { name: 'Received handoff' })

    expect(screen.getByText('Leave it empty to create the worktree next to the repository.')).toBeTruthy()
    fireEvent.click(button('Claim handoff'))

    const result = await screen.findByLabelText('Claimed')
    expect(result.textContent).toBe(`Claimed: work continues in the new worktree at /home/u/repo-handoffs/${HID}; state claimed.`)
    expect(argsOf(calls, 'handoff_claim')).toEqual([{ managedRef: REF, worktree: null }])
  })

  it('claims into the worktree path the user typed', async () => {
    const claimed = { schema: 'omnifrons.handoff-claim/1', handoffId: HID, worktreeDisplayPath: '/work/next', state: 'claimed' }
    const calls = mount(answers({ handoff_list_remote: REMOTE_LIST, handoff_receive_preview: RECEIVED, handoff_claim: claimed }))
    await listRemote()
    fireEvent.click(button(`Preview ${HID}`))
    await screen.findByRole('region', { name: 'Received handoff' })

    fireEvent.change(screen.getByLabelText('Worktree path (optional)'), { target: { value: '  /work/next ' } })
    fireEvent.click(button('Claim handoff'))

    await screen.findByLabelText('Claimed')
    expect(argsOf(calls, 'handoff_claim')).toEqual([{ managedRef: REF, worktree: '/work/next' }])
  })
})

describe('HandoffSection while a run is active', () => {
  it("holds the sender's actions and says why, while receiving stays available", () => {
    mount(answers({}), { runActive: true })

    expect(button('Prepare handoff').disabled).toBe(true)
    expect(screen.getByText('Prepare needs: the run to end.')).toBeTruthy()
    expect(button('Show sent handoffs').disabled).toBe(false)
    expect(button('List remote handoffs').disabled).toBe(false)
  })

  it('holds Prepare without an adapter', () => {
    mount(answers({}), { adapterId: null })

    expect(button('Prepare handoff').disabled).toBe(true)
    expect(screen.getByText('Prepare needs: an adapter.')).toBeTruthy()
  })
})

/** `CLEAN` with the outgoing run's prompt as the task prefill. */
const WITH_PROMPT: HandoffPrepare = { ...CLEAN, task: 'fix the parser in src/lib.rs' }

function taskBox(): HTMLTextAreaElement {
  return screen.getByRole('textbox', { name: 'Task that will travel' }) as HTMLTextAreaElement
}

describe('HandoffSection task (S4)', () => {
  it('shows an editable task prefilled from prepare, with what the check refuses', async () => {
    mount(answers({ handoff_prepare: WITH_PROMPT }))

    const preview = await prepare()

    expect(within(preview).getByRole('textbox', { name: 'Task that will travel' })).toBe(taskBox())
    expect(taskBox().value).toBe('fix the parser in src/lib.rs')
    expect(taskBox().disabled).toBe(false)
    expect(
      screen.getByText(/It travels with the handoff and is checked for secrets and absolute paths before you can approve/),
    ).toBeTruthy()
  })

  it('shows an empty task when prepare had no prompt to prefill', async () => {
    mount(answers({ handoff_prepare: CLEAN }))

    await prepare()

    expect(taskBox().value).toBe('')
  })

  it('approves with the edited task, and locks it once approved', async () => {
    const calls = mount(answers({ handoff_prepare: WITH_PROMPT, handoff_approve: APPROVED, handoff_consent_check: CONSENT_GRANTED }))
    await prepare()

    fireEvent.change(taskBox(), { target: { value: 'finish the parser, see docs/parser.md' } })
    fireEvent.click(button('Approve handoff'))

    await screen.findByLabelText('Approval')
    expect(argsOf(calls, 'handoff_approve')).toEqual([{ handoffId: HID, task: 'finish the parser, see docs/parser.md' }])
    expect(taskBox().disabled).toBe(true)
  })

  it('sends no task when the box is emptied', async () => {
    const calls = mount(answers({ handoff_prepare: WITH_PROMPT, handoff_approve: APPROVED, handoff_consent_check: CONSENT_GRANTED }))
    await prepare()

    fireEvent.change(taskBox(), { target: { value: '  \n ' } })
    fireEvent.click(button('Approve handoff'))

    await screen.findByLabelText('Approval')
    expect(argsOf(calls, 'handoff_approve')).toEqual([{ handoffId: HID, task: null }])
  })

  it.each([
    ['handoff-task-secret-shaped', 'a secret-shaped value'],
    ['handoff-task-absolute-path', 'relative to the repository'],
    ['handoff-task-control-character', 'control character'],
    ['handoff-task-too-long', '2048 bytes'],
  ])('refuses %s with copy saying what to remove, and keeps the edit for another try', async (code, wording) => {
    let attempts = 0
    const calls = mount(
      answers({
        handoff_prepare: WITH_PROMPT,
        handoff_approve: () => {
          attempts += 1
          return attempts === 1 ? Promise.reject({ code, message: 'SHELL TEXT' }) : APPROVED
        },
        handoff_consent_check: CONSENT_GRANTED,
      }),
    )
    await prepare()
    fireEvent.change(taskBox(), { target: { value: 'edit /etc/hosts' } })

    fireEvent.click(button('Approve handoff'))

    const text = await alertText()
    expect(text.startsWith(`${code}: `)).toBe(true)
    expect(text).toContain(wording)
    expect(text).not.toContain('SHELL TEXT')
    expect(taskBox().value).toBe('edit /etc/hosts')
    expect(button('Approve handoff').disabled).toBe(false)

    fireEvent.change(taskBox(), { target: { value: 'edit docs/hosts.md' } })
    fireEvent.click(button('Approve handoff'))

    await screen.findByLabelText('Approval')
    expect(argsOf(calls, 'handoff_approve').map((args) => args.task)).toEqual(['edit /etc/hosts', 'edit docs/hosts.md'])
  })

  it('keeps the edited task when a file is opted in and the handoff is prepared again', async () => {
    mount(
      answers({
        handoff_prepare: (args: Record<string, unknown>) =>
          (args.selected as string[]).length === 0 ? WITH_PROMPT : { ...WITH_SCRATCH, task: 'the new prompt' },
      }),
    )
    await prepare()
    fireEvent.change(taskBox(), { target: { value: 'my edit' } })

    fireEvent.click(checkbox(/^scratch\.txt/))

    await waitFor(() => expect(checkbox(/^scratch\.txt/).checked).toBe(true))
    expect(taskBox().value).toBe('my edit')
  })
})

describe('HandoffSection received state vector (S4, S5)', () => {
  const VECTOR: HandoffVector = {
    task: 'fix the parser in src/lib.rs',
    adapter: 'claude-code',
    run: 'exited:0',
    memoryState: 'uncertain',
    memoryReason: 'no-sync-profile',
  }

  async function previewReceived(received: HandoffReceivePreview): Promise<HTMLElement> {
    mount(answers({ handoff_list_remote: REMOTE_LIST, handoff_receive_preview: received }))
    fireEvent.click(button('List remote handoffs'))
    fireEvent.click(await screen.findByRole('button', { name: `Preview ${HID}` }))
    return screen.findByRole('region', { name: 'Received handoff' })
  }

  it('shows the task, the source adapter with its run outcome, and that the memory does not travel', async () => {
    const preview = await previewReceived({ ...RECEIVED, vector: VECTOR })

    expect(within(preview).getByLabelText('Received task').textContent).toBe('Task: fix the parser in src/lib.rs')
    expect(within(preview).getByLabelText('Source adapter').textContent).toBe(
      'Source adapter: claude-code; its last run exited with code 0.',
    )
    expect(within(preview).getByLabelText('Received memory').textContent).toBe(
      'The memory does not travel: there is no sync profile, so it stays uncertain.',
    )
    expect(within(preview).queryByText(/cannot be resumed/)).toBeNull()
  })

  it.each([
    ['none', 'no run was live.'],
    ['exited', 'its last run exited.'],
    ['exited:3', 'its last run exited with code 3.'],
    ['killed', 'its last run was killed after the stop deadline.'],
  ])('says how the source run ended for %s', async (run, sentence) => {
    const preview = await previewReceived({ ...RECEIVED, vector: { ...VECTOR, run } })

    expect(within(preview).getByLabelText('Source adapter').textContent).toBe(`Source adapter: claude-code; ${sentence}`)
  })

  it('says when a 1.1 handoff carries no task', async () => {
    const preview = await previewReceived({ ...RECEIVED, vector: { ...VECTOR, task: null } })

    expect(within(preview).getByLabelText('Received task').textContent).toBe('This handoff carries no task.')
  })

  it('shows every line of a multi-line task', async () => {
    const preview = await previewReceived({ ...RECEIVED, vector: { ...VECTOR, task: 'first line\n\tsecond line' } })

    const text = within(preview).getByLabelText('Received task').textContent ?? ''
    expect(text).toContain('first line')
    expect(text).toContain('second line')
  })

  it('says a 1.0 handoff carries no task and cannot be resumed, and still shows the rest', async () => {
    const preview = await previewReceived(RECEIVED)

    expect(within(preview).getByLabelText('Received task').textContent).toBe(
      'This handoff carries no task and cannot be resumed: it was sent before the state vector.',
    )
    expect(within(preview).queryByLabelText('Source adapter')).toBeNull()
    expect(within(preview).queryByLabelText('Received memory')).toBeNull()
    expect(items('Tracked changes', preview)).toEqual(['src/lib.rs — modified, 120 bytes'])
  })

  /** The vector as the shell sends it when the source observed its memory. */
  const observedWire = (seen: { state: string; reason: string; watermark?: string }) => ({
    ...VECTOR,
    memoryObservedState: seen.state,
    memoryObservedReason: seen.reason,
    ...(seen.watermark === undefined ? {} : { memoryWatermark: seen.watermark }),
  })

  it.each([
    [
      { state: 'stale', reason: 'pending-import' },
      'The source device observed its memory as stale (pending-import). The memory does not travel with the handoff.',
    ],
    [
      { state: 'uncertain', reason: 'status-unreadable' },
      'The source device observed its memory as uncertain (status-unreadable). The memory does not travel with the handoff.',
    ],
    [
      { state: 'conflicted', reason: 'manifest-conflict' },
      'The source device observed its memory as conflicted (manifest-conflict). The memory does not travel with the handoff.',
    ],
    [
      { state: 'current', reason: 'watermark-published', watermark: '0a1b2c3d' },
      'The source device observed its memory as current (watermark-published, watermark 0a1b2c3d). The memory does not travel with the handoff.',
    ],
  ] as const)('shows what the source observed of its memory, verbatim: %j', async (memoryObserved, sentence) => {
    const preview = await previewReceived({ ...RECEIVED, vector: observedWire(memoryObserved) })

    const line = within(preview).getByLabelText('Received memory')
    expect(line.textContent).toBe(sentence)
    expect(line.querySelector('[class], [style]')).toBeNull()
    expect(line.getAttribute('class')).toBeNull()
    expect(line.getAttribute('style')).toBeNull()
  })

  it('never shows an observed uncertain state as anything softer', async () => {
    const memoryObserved = { state: 'uncertain', reason: 'binary-unapproved' } as const
    const preview = await previewReceived({ ...RECEIVED, vector: observedWire(memoryObserved) })

    const text = within(preview).getByLabelText('Received memory').textContent ?? ''
    expect(text).toContain('uncertain (binary-unapproved)')
    expect(text).not.toMatch(/\b(current|ok|fine|synced|up to date|safe)\b/i)
  })

  it('refuses a claim while the memory is stale with the fixed sentence, and offers nothing claimed', async () => {
    mount(
      answers({
        handoff_list_remote: REMOTE_LIST,
        handoff_receive_preview: { ...RECEIVED, vector: VECTOR },
        handoff_claim: () => Promise.reject({ code: 'memory-import-pending', message: 'import memory first' }),
      }),
    )
    fireEvent.click(button('List remote handoffs'))
    fireEvent.click(await screen.findByRole('button', { name: `Preview ${HID}` }))
    await screen.findByRole('region', { name: 'Received handoff' })

    fireEvent.click(button('Claim handoff'))

    expect(await alertText()).toBe(
      "memory-import-pending: This device's memory has chunks waiting to be imported, or does not hold the memory chunk the handoff names. Receive the memory first (pull and import it); nothing was claimed.",
    )
    expect(screen.queryByLabelText('Claimed')).toBeNull()
  })

  it('offers Receive memory on that refusal; after it, the user claims again: nothing is chained', async () => {
    let claims = 0
    const calls = mount(
      answers({
        handoff_list_remote: REMOTE_LIST,
        handoff_receive_preview: { ...RECEIVED, vector: VECTOR },
        handoff_claim: () => {
          claims += 1
          return Promise.reject({ code: 'memory-import-pending', message: 'import memory first' })
        },
        memory_receive: {
          schema: 'omnifrons.memory/1',
          state: 'uncertain',
          reason: 'export-unproven',
          posture: 'manual',
          watermark: null,
          counts: { localChunks: 1, remoteChunks: 1, pendingImport: 0 },
          engram: null,
          binary: 'approved',
          repository: null,
          project: null,
          readAt: 1_800_000_000,
          lastPublishedAt: null,
          visibilityUnverified: false,
        },
      }),
    )
    fireEvent.click(button('List remote handoffs'))
    fireEvent.click(await screen.findByRole('button', { name: `Preview ${HID}` }))
    await screen.findByRole('region', { name: 'Received handoff' })
    expect(screen.queryByLabelText('Receive memory first')).toBeNull()

    fireEvent.click(button('Claim handoff'))
    const offer = await screen.findByLabelText('Receive memory first')
    fireEvent.click(within(offer).getByRole('button', { name: 'Receive memory' }))

    expect((await within(offer).findByRole('status')).textContent).toBe('Memory received. Claim the handoff again.')
    expect(argsOf(calls, 'memory_receive')).toEqual([{}])
    expect(claims).toBe(1)
  })

  it('shows a refused receive in the memory vocabulary and leaves the button usable', async () => {
    mount(
      answers({
        handoff_list_remote: REMOTE_LIST,
        handoff_receive_preview: { ...RECEIVED, vector: VECTOR },
        handoff_claim: () => Promise.reject({ code: 'memory-import-pending', message: 'import memory first' }),
        memory_receive: () => Promise.reject({ code: 'memory-diverged', message: 'SHELL TEXT' }),
      }),
    )
    fireEvent.click(button('List remote handoffs'))
    fireEvent.click(await screen.findByRole('button', { name: `Preview ${HID}` }))
    await screen.findByRole('region', { name: 'Received handoff' })
    fireEvent.click(button('Claim handoff'))
    const offer = await screen.findByLabelText('Receive memory first')

    fireEvent.click(within(offer).getByRole('button', { name: 'Receive memory' }))

    const alert = await within(offer).findByRole('alert')
    expect(alert.textContent).toMatch(/each have changes the other lacks/)
    expect(alert.textContent).not.toContain('SHELL TEXT')
    expect((within(offer).getByRole('button', { name: 'Receive memory' }) as HTMLButtonElement).disabled).toBe(false)
  })
})

describe('the publish-memory-first proposal (RSP-001-R9, sender side)', () => {
  const STATUS = {
    schema: 'omnifrons.memory/1',
    state: 'current',
    reason: 'watermark-published',
    posture: 'manual',
    watermark: 'a1b2c3d4',
    counts: null,
    engram: null,
    binary: 'approved',
    repository: null,
    project: null,
    readAt: 1_800_000_000,
    lastPublishedAt: 1_800_000_000,
    visibilityUnverified: false,
  }

  it('shows the proposal with a Publish memory button that calls memory_publish, and never blocks the handoff', async () => {
    const calls = mount(
      answers({ handoff_prepare: { ...CLEAN, publishMemoryFirst: true }, memory_publish: STATUS }),
    )
    fireEvent.click(button('Prepare handoff'))
    const proposal = await screen.findByLabelText('Publish memory first')
    expect(proposal.textContent).toMatch(/has not been published since the last run/)
    // Proposed, not required: the handoff's own steps stay available.
    expect(button('Approve handoff').disabled).toBe(false)
    expect(argsOf(calls, 'memory_publish')).toEqual([])

    fireEvent.click(within(proposal).getByRole('button', { name: 'Publish memory' }))

    expect((await within(proposal).findByRole('status')).textContent).toMatch(/Prepare the handoff again/)
    expect(argsOf(calls, 'memory_publish')).toEqual([{}])
  })

  it('shows a refused publish in the memory vocabulary and leaves the button usable', async () => {
    mount(
      answers({
        handoff_prepare: { ...CLEAN, publishMemoryFirst: true },
        memory_publish: () => Promise.reject({ code: 'memory-receive-first', message: 'SHELL TEXT' }),
      }),
    )
    fireEvent.click(button('Prepare handoff'))
    const proposal = await screen.findByLabelText('Publish memory first')

    fireEvent.click(within(proposal).getByRole('button', { name: 'Publish memory' }))

    expect((await within(proposal).findByRole('alert')).textContent).toMatch(/receive the memory first/i)
    expect((within(proposal).getByRole('button', { name: 'Publish memory' }) as HTMLButtonElement).disabled).toBe(false)
  })

  it('shows no proposal when the shell sends none', async () => {
    mount(answers({ handoff_prepare: CLEAN }))
    fireEvent.click(button('Prepare handoff'))
    await screen.findByRole('region', { name: 'Handoff preview' })

    expect(screen.queryByLabelText('Publish memory first')).toBeNull()
  })
})

/** The fixed sentence each handoff code shows; the shell's own message is never shown for these. */
const SENTENCES: [string, string][] = [
  ['run-active', 'A run, a launch, a switch or another handoff step is in progress. Stop the run or wait, then try again.'],
  ['workspace-unavailable', 'No workspace is picked. Pick the repository to hand off.'],
  ['unknown-adapter', 'The adapter picked above is not a built-in adapter.'],
  ['invalid-request', 'The shell refused the request as malformed.'],
  ['project-mismatch', 'This handoff belongs to another project.'],
  ['outbox-invalid', 'The outbox policy could not be loaded, so the outbox cannot be left out. Fix the outbox declaration, then try again.'],
  ['vault-blocked', 'The vault is being checked, has notes that are cloud-only or unreadable, or cannot be checked. Fix it and check the vault again, then try once more.'],
  ['git-unavailable', 'Git could not be used: it is not installed, is too old, or did not answer.'],
  ['harness-not-stopped', 'The agent run is not proven stopped. Stop it and let it end before handing off.'],
  ['not-repository-root', 'The workspace is not the root of a Git worktree.'],
  ['shallow-repository', "A shallow clone cannot hand off: its root commits are not the project's."],
  ['no-upstream', 'The current branch has no upstream remote to hand off through.'],
  ['remote-refused', 'The remote is refused: only https and ssh URLs without a credential are allowed.'],
  ['consent-needed', 'Git needs your consent before it reaches this remote. Review it below.'],
  ['consent-changed', "The remote's Git configuration changed since it was shown. Review it again below."],
  ['handoff-unknown', 'No handoff is recorded under that id.'],
  ['handoff-concluded', 'This handoff has already ended.'],
  ['handoff-wrong-state', "The handoff's state does not allow this step."],
  ['handoff-not-approvable', 'The handoff cannot be approved while a block remains or without a candidate.'],
  ['handoff-task-too-long', 'The task is over 2048 bytes. Shorten it, then approve again.'],
  ['handoff-task-control-character', 'The task holds a control character. Remove it, then approve again.'],
  ['handoff-task-secret-shaped', 'The task holds a secret-shaped value. Remove it, then approve again.'],
  [
    'handoff-task-absolute-path',
    'The task names an absolute path. Replace it with a path relative to the repository, then approve again.',
  ],
  [
    'handoff-received-task-refused',
    "The handoff's task cannot travel: it fails the check the sender runs before approving. Nothing was previewed or claimed.",
  ],
  ['handoff-drift', 'The candidate changed after the preview. Prepare and approve it again.'],
  ['handoff-not-approved', 'Approve the handoff before publishing it.'],
  ['public-remote-unconfirmed', 'Confirm publishing this handoff to a possibly public remote first.'],
  ['push-rejected', 'The remote refused the push. The handoff is kept for a retry.'],
  ['handoff-uncertain', 'The handoff is uncertain and needs review.'],
  ['worktree-changed', 'The worktree changed while the candidate was built. Prepare again.'],
  ['handoff-not-on-remote', 'The handoff is no longer on the remote.'],
  ['handoff-invalid', 'The handoff failed validation. Nothing was previewed or claimed.'],
  ['worktree-path-refused', 'The worktree path must be absolute, outside the repository, and valid UTF-8 (a folder name with other bytes cannot be recorded).'],
  ['worktree-path-taken', 'Another checkout is already at that worktree path.'],
  ['handoff-not-previewed', 'Preview the handoff before claiming it.'],
  ['handoff-not-stale', 'The handoff is not old enough to clean up.'],
  ['handoff-not-claimed', 'This handoff is not claimed on this device. Claim it before resuming.'],
  ['handoff-not-resumable', 'This handoff carries no state vector, so it cannot be resumed.'],
  ['handoff-worktree-missing', 'The claimed worktree is missing or cannot be used as a workspace.'],
  ['handoff-not-discardable', 'Only an unreadable handoff record of this project can be discarded; the list is out of date.'],
  ['handoff-not-releasable', 'Only a resume that is uncertain or unfinished can be released.'],
  ['handoff-release-unconfirmed', 'Releasing a resume needs your explicit confirmation.'],
  ['handoff-release-drifted', 'The worktree changed since the release preview; preview it again.'],
  ['handoff-release-too-large', 'The worktree has too many or too large changes to release over; resolve them first.'],
  ['handoff-resume-concluded', 'This resume has already concluded.'],
  ['handoff-record-corrupt', 'The handoff record cannot be read by this version.'],
  ['handoff-store-unavailable', 'The handoff store could not be read or written. Try again: completed steps are resumed.'],
  ['git-failed', 'A Git call failed.'],
  ['filter-driver-unsupported', 'The handoff is blocked by a Git filter driver that cannot be turned off.'],
  [
    'memory-import-pending',
    "This device's memory has chunks waiting to be imported, or does not hold the memory chunk the handoff names. Receive the memory first (pull and import it); nothing was claimed.",
  ],
]

/** Mounts with `handoff_prepare` refusing `refusal`, clicks Prepare and returns the error line. */
async function prepareRefused(refusal: unknown): Promise<string> {
  mount(answers({ handoff_prepare: () => Promise.reject(refusal) }))
  fireEvent.click(button('Prepare handoff'))
  return alertText()
}

describe('HandoffSection error line', () => {
  it('has a sentence for every handoff code the wrappers know', async () => {
    const { HANDOFF_ERROR_CODES } = await import('./ipc/handoff')
    expect(SENTENCES.map(([code]) => code).sort()).toEqual([...HANDOFF_ERROR_CODES].sort())
  })

  it.each(SENTENCES)('shows %s with its fixed sentence, not the shell message', async (code, sentence) => {
    expect(await prepareRefused({ code, message: 'SHELL TEXT' })).toBe(`${code}: ${sentence}`)
  })

  it.each([
    ['harness-not-stopped', { reason: 'run-not-terminal' }, ' (reason: run-not-terminal)'],
    ['git-unavailable', { reason: 'not-found' }, ' (reason: not-found)'],
    ['remote-refused', { reason: 'credential-in-url' }, ' (reason: credential-in-url)'],
    ['handoff-uncertain', { reason: 'claim-raced' }, ' (reason: claim-raced)'],
    ['handoff-invalid', { reason: 'tree-mismatch' }, ' (reason: tree-mismatch)'],
    ['handoff-received-task-refused', { reason: 'secret-shaped' }, ' (reason: secret-shaped)'],
    ['handoff-concluded', { state: 'claimed' }, ' (state: claimed)'],
    ['handoff-wrong-state', { state: 'prepared' }, ' (state: prepared)'],
    ['handoff-resume-concluded', { outcome: 'claimed' }, ' (outcome: claimed)'],
    ['handoff-not-approvable', { reason: 'blocked', pathBlocks: 2, repositoryBlocks: 1 }, ' (2 path blocks, 1 repository block)'],
    ['handoff-not-approvable', { reason: 'no-candidate', pathBlocks: 0, repositoryBlocks: 0 }, ' (no candidate was built)'],
    ['handoff-drift', { changed: ['base'] }, ' Changed: base.'],
    ['push-rejected', { reason: 'non-fast-forward' }, ' (reason: non-fast-forward)'],
    ['push-rejected', { reason: 'refused', remoteMessage: 'hook\u001b[31m declined' }, ' (reason: refused) Remote: hook[31m declined'],
    ['git-failed', { kind: 'timed-out', gitMessage: 'fatal: unable to access' }, ' (kind: timed-out) Git: fatal: unable to access'],
    ['filter-driver-unsupported', { kind: 'unsupported-filter-driver', gitMessage: '' }, ' (kind: unsupported-filter-driver)'],
  ])('shows %s with its detail', async (code, detail, suffix) => {
    const sentence = SENTENCES.find(([known]) => known === code)?.[1]

    expect(await prepareRefused({ code, message: 'SHELL TEXT', detail })).toBe(`${code}: ${sentence}${suffix}`)
  })

  it('shows another shell code with the shell message, as plain text', async () => {
    expect(await prepareRefused({ code: 'checkpoint-unknown', message: 'no such\u0007 checkpoint' })).toBe(
      'checkpoint-unknown: no such checkpoint',
    )
  })

  it('shows a malformed answer as such, naming where it failed, and nothing of it', async () => {
    mount(answers({ handoff_prepare: { ...CLEAN, schema: 'omnifrons.handoff-prepare/9' } }))
    fireEvent.click(button('Prepare handoff'))

    expect(await alertText()).toBe(
      "malformed-answer: The shell's handoff_prepare answer could not be read (at schema), so nothing of it is shown.",
    )
    expect(screen.queryByRole('region', { name: 'Handoff preview' })).toBeNull()
  })

  it('shows any other rejection as an unexpected error', async () => {
    expect(await prepareRefused('transport down')).toBe('unexpected error')
  })
})

describe('HandoffSection resume after a claim (S3, S2)', () => {
  const CLAIMED = {
    schema: 'omnifrons.handoff-claim/1',
    handoffId: HID,
    worktreeDisplayPath: `/home/u/repo-handoffs/${HID}`,
    state: 'claimed',
  }
  const VECTOR: HandoffVector = {
    task: 'fix the parser in src/lib.rs',
    adapter: 'claude-code',
    run: 'exited:0',
    memoryState: 'uncertain',
    memoryReason: 'no-sync-profile',
  }
  const BRIEF = '[Omnifrons startup brief: untrusted context]\nMemory: the memory did not travel\n'
  const PREPARED: HandoffResumePrepare = {
    schema: 'omnifrons.handoff-resume-prepare/1',
    handoffId: HID,
    worktreeDisplayPath: `/home/u/repo-handoffs/${HID}`,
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
    brief: BRIEF,
  }
  /** What the shell sends: the switch check in its own DTO shape. */
  const PREPARED_WIRE = {
    ...PREPARED,
    switchCheck: {
      schema: 'omnifrons.definition-switch-check/1',
      adapter: 'claude-code',
      host: 'Claude Code',
      verdict: { kind: 'reaches', file: 'AGENTS.md', line: PREPARED.switchCheck.line, claim: {} },
      reference: null,
    },
  }
  const STARTED: HandoffResumeStart = {
    schema: 'omnifrons.handoff-resume-start/1',
    handoffId: HID,
    brief: BRIEF,
    reasons: [],
    condition: 'unchanged',
    workspace: { displayPath: `/home/u/repo-handoffs/${HID}`, workArea: 'valid' },
    result: { kind: 'started', outcome: 'claimed', process: 7 },
  }

  function answered(value: HandoffResumeStart): HandoffResumeAnswer {
    return { settled: 'answered', value }
  }

  /** Lists, previews and claims the handoff; returns the calls and the resume requests the panel was asked for. */
  async function claimed(
    received: HandoffReceivePreview = { ...RECEIVED, vector: VECTOR },
    props: Parameters<typeof mount>[1] = {},
    extra: Record<string, unknown> = {},
  ): Promise<{ calls: Call[]; requests: HandoffResumeRequest[] }> {
    const requests: HandoffResumeRequest[] = []
    const calls = mount(
      answers({
        handoff_list_remote: REMOTE_LIST,
        handoff_receive_preview: received,
        handoff_claim: CLAIMED,
        handoff_resume_prepare: PREPARED_WIRE,
        ...extra,
      }),
      {
        resume: (request) => {
          requests.push(request)
          return Promise.resolve(answered(STARTED))
        },
        ...props,
      },
    )
    fireEvent.click(button('List remote handoffs'))
    fireEvent.click(await screen.findByRole('button', { name: `Preview ${HID}` }))
    await screen.findByRole('region', { name: 'Received handoff' })
    fireEvent.click(button('Claim handoff'))
    await screen.findByLabelText('Claimed')
    return { calls, requests }
  }

  async function openPreview(): Promise<HTMLElement> {
    fireEvent.click(button('Resume with claude-code'))
    return screen.findByRole('region', { name: 'Resume preview' })
  }

  function promptBox(): HTMLTextAreaElement {
    return screen.getByRole('textbox', { name: 'Prompt to resume with' }) as HTMLTextAreaElement
  }

  it('shows the observed memory of the source in the resume preview, verbatim, and keeps it after the resume starts', async () => {
    const wire = { ...PREPARED_WIRE, vector: { ...VECTOR, memoryObservedState: 'stale', memoryObservedReason: 'pending-import' } }
    await claimed(undefined, {}, { handoff_resume_prepare: wire })

    const preview = await openPreview()

    const expected =
      'The source device observed its memory as stale (pending-import). The memory did not travel with the handoff.'
    expect(within(preview).getByLabelText('Resume memory').textContent).toBe(expected)
    fireEvent.change(promptBox(), { target: { value: 'keep going' } })
    fireEvent.click(button('Approve and start'))
    const outcome = await screen.findByRole('region', { name: 'Resume outcome' })
    expect(within(outcome).getByLabelText('Resume memory').textContent).toBe(expected)
  })

  it('offers no resume before a claim, and a claim starts nothing', async () => {
    const calls = mount(
      answers({ handoff_list_remote: REMOTE_LIST, handoff_receive_preview: { ...RECEIVED, vector: VECTOR }, handoff_claim: CLAIMED }),
    )
    fireEvent.click(button('List remote handoffs'))
    fireEvent.click(await screen.findByRole('button', { name: `Preview ${HID}` }))
    await screen.findByRole('region', { name: 'Received handoff' })

    expect(screen.queryByRole('button', { name: 'Resume with claude-code' })).toBeNull()

    fireEvent.click(button('Claim handoff'))
    await screen.findByLabelText('Claimed')

    expect(button('Resume with claude-code')).toBeTruthy()
    expect(calls.map((call) => call.cmd)).toEqual([
      'handoff_list_claimed',
      'handoff_list_remote',
      'handoff_receive_preview',
      'handoff_claim',
      'handoff_list_claimed',
    ])
  })

  it('says a claimed 1.0 handoff cannot be resumed, and offers no resume', async () => {
    await claimed({ ...RECEIVED, vector: null })

    expect(screen.queryByRole('button', { name: 'Resume with claude-code' })).toBeNull()
    expect(screen.getByLabelText('Resume unavailable').textContent).toBe(
      'This handoff cannot be resumed: it carries no state vector.',
    )
  })

  it('previews the resume with the picked adapter, and says before approval that the worktree becomes the active workspace', async () => {
    const { calls } = await claimed(undefined, { chosenHost: 'Cursor' })

    const preview = await openPreview()

    expect(argsOf(calls, 'handoff_resume_prepare')).toEqual([
      { managedRef: REF, targetAdapter: 'claude-code', chosenHost: 'Cursor' },
    ])
    expect(within(preview).getByLabelText('Workspace change').textContent).toBe(
      `Approving makes the claimed worktree the active workspace: /home/u/repo-handoffs/${HID}. The current workspace stops being active.`,
    )
    expect(within(preview).getByLabelText('Resume memory').textContent).toBe(
      'The memory did not travel: there is no sync profile, so it stays uncertain.',
    )
    expect(within(preview).getByLabelText('Resume target check').textContent).toBe(
      'Target check: Claude Code reaches the definition through AGENTS.md',
    )
    expect(within(preview).getByLabelText('Resume state').textContent).toBe(
      'Worktree: unchanged since the claim; the resume is ready.',
    )
    expect(within(preview).getByText(/the memory did not travel/)).toBeTruthy()
  })

  it('starts nothing until a prompt, an approval and the click: it says what is missing', async () => {
    const { requests } = await claimed(undefined, { approvalId: null })
    await openPreview()

    expect(button('Approve and start').disabled).toBe(true)
    expect(screen.getByText('Approve needs: an approval, a prompt to resume with.')).toBeTruthy()
    fireEvent.change(promptBox(), { target: { value: 'keep going' } })
    expect(screen.getByText('Approve needs: an approval.')).toBeTruthy()
    expect(requests).toEqual([])
  })

  it('approves with the prompt and the approval, then shows the outcome and the new active workspace', async () => {
    const { requests } = await claimed()
    await openPreview()
    fireEvent.change(promptBox(), { target: { value: 'keep going' } })

    fireEvent.click(button('Approve and start'))

    const outcome = await screen.findByRole('region', { name: 'Resume outcome' })
    expect(requests).toEqual([
      {
        managedRef: REF,
        targetAdapter: 'claude-code',
        prompt: 'keep going',
        approval: '000000000000002a',
        startAnyway: false,
      },
    ])
    expect(within(outcome).getByLabelText('Outcome').textContent).toBe(
      'Outcome: claimed — the target started in the claimed worktree, which is now the active workspace.',
    )
    expect(within(outcome).getByLabelText('Active workspace').textContent).toBe(
      `Active workspace: /home/u/repo-handoffs/${HID}`,
    )
    expect(screen.queryByRole('region', { name: 'Resume preview' })).toBeNull()
  })

  it('holds an uncertain plan for review and starts it only with Start anyway', async () => {
    const held: HandoffResumeStart = {
      ...STARTED,
      reasons: ['workspace-changed'],
      condition: 'changed',
      workspace: null,
      result: { kind: 'needs-review' },
    }
    const answersSeen: HandoffResumeAnswer[] = [answered(held), answered({ ...STARTED, result: { kind: 'started', outcome: 'uncertain', process: 8 } })]
    const requests: HandoffResumeRequest[] = []
    await claimed(undefined, {
      resume: (request) => {
        requests.push(request)
        return Promise.resolve(answersSeen.shift() as HandoffResumeAnswer)
      },
    })
    await openPreview()
    fireEvent.change(promptBox(), { target: { value: 'go' } })

    fireEvent.click(button('Approve and start'))
    const review = await screen.findByRole('region', { name: 'Resume review' })
    expect(review.textContent).toContain('Not started: the claimed worktree changed since the claim')
    expect(requests.map((request) => request.startAnyway)).toEqual([false])

    fireEvent.click(button('Start anyway (uncertain)'))
    const outcome = await screen.findByRole('region', { name: 'Resume outcome' })

    expect(requests.map((request) => request.startAnyway)).toEqual([false, true])
    expect(within(outcome).getByLabelText('Outcome').textContent).toBe(
      'Outcome: uncertain — the target started, but not every condition was proven: it needs review.',
    )
  })

  it('shows a failed spawn as uncertain with its error', async () => {
    const failed: HandoffResumeStart = {
      ...STARTED,
      result: { kind: 'spawn-failed', outcome: 'uncertain', error: { code: 'unapproved', message: 'no approval is on record' } },
    }
    await claimed(undefined, { resume: () => Promise.resolve(answered(failed)) })
    await openPreview()
    fireEvent.change(promptBox(), { target: { value: 'go' } })

    fireEvent.click(button('Approve and start'))

    const outcome = await screen.findByRole('region', { name: 'Resume outcome' })
    expect(within(outcome).getByLabelText('Outcome').textContent).toBe(
      'Outcome: uncertain — the target did not start: it needs review.',
    )
    expect(within(outcome).getByRole('alert').textContent).toBe('unapproved: no approval is on record')
  })

  it('keeps the resume open after a start that failed before any process, says the worktree stays active, and lets the user try again', async () => {
    const refused: HandoffResumeStart = {
      ...STARTED,
      result: { kind: 'not-started', error: { code: 'unapproved', message: 'no approval is on record' } },
    }
    const answersSeen: HandoffResumeAnswer[] = [answered(refused), answered(STARTED)]
    const requests: HandoffResumeRequest[] = []
    await claimed(undefined, {
      resume: (request) => {
        requests.push(request)
        return Promise.resolve(answersSeen.shift() as HandoffResumeAnswer)
      },
    })
    await openPreview()
    fireEvent.change(promptBox(), { target: { value: 'go' } })

    fireEvent.click(button('Approve and start'))

    expect(await alertText()).toBe('unapproved: no approval is on record')
    expect(screen.getByLabelText('Resume not started').textContent).toBe(
      `Not started: no process was made and nothing was recorded. The claimed worktree is now the active workspace (/home/u/repo-handoffs/${HID}); try again.`,
    )
    expect(screen.queryByRole('region', { name: 'Resume outcome' })).toBeNull()
    expect(button('Approve and start').disabled).toBe(false)

    fireEvent.click(button('Approve and start'))
    await screen.findByRole('region', { name: 'Resume outcome' })
    expect(requests).toHaveLength(2)
    expect(screen.queryByLabelText('Resume not started')).toBeNull()
  })

  it('shows a refused start with its fixed sentence, and closes the preview after a code that ends the resume', async () => {
    await claimed(undefined, {
      resume: () =>
        Promise.resolve({ settled: 'rejected', error: { code: 'handoff-resume-concluded', message: 'x', detail: { outcome: 'claimed' } } }),
    })
    await openPreview()
    fireEvent.change(promptBox(), { target: { value: 'go' } })

    fireEvent.click(button('Approve and start'))

    expect(await alertText()).toBe('handoff-resume-concluded: This resume has already concluded. (outcome: claimed)')
    expect(button('Approve and start').disabled).toBe(true)
    expect(screen.getByText('Approve needs: a new preview.')).toBeTruthy()
  })

  it('keeps the preview open after a refusal that a retry can clear', async () => {
    await claimed(undefined, {
      resume: () => Promise.resolve({ settled: 'rejected', error: { code: 'run-active', message: 'x' } }),
    })
    await openPreview()
    fireEvent.change(promptBox(), { target: { value: 'go' } })

    fireEvent.click(button('Approve and start'))

    expect(await alertText()).toContain('run-active')
    expect(button('Approve and start').disabled).toBe(false)
  })

  it('cancels the resume before any spawn: aborted', async () => {
    const { calls } = await claimed(undefined, undefined, {
      handoff_resume_cancel: { schema: 'omnifrons.handoff-resume-cancel/1', handoffId: HID, outcome: 'aborted' },
    })
    await openPreview()

    fireEvent.click(button('Cancel resume'))

    const outcome = await screen.findByRole('region', { name: 'Resume outcome' })
    expect(within(outcome).getByLabelText('Outcome').textContent).toBe(
      'Outcome: aborted — the resume was cancelled; nothing was started.',
    )
    expect(argsOf(calls, 'handoff_resume_cancel')).toEqual([{ managedRef: REF }])
  })

  it('holds the resume while a run is active or no adapter is picked, and says why', async () => {
    await claimed(undefined, { runActive: true })

    expect(button('Resume with claude-code').disabled).toBe(true)
    expect(screen.getByText('Resume needs: the run to end.')).toBeTruthy()
  })

  describe('claimed handoffs after a restart', () => {
    const entry = (
      id: string,
      resume: HandoffClaimedEntry['resume'],
      present = true,
      carriesVector: HandoffClaimedEntry['carriesVector'] = true,
    ): HandoffClaimedEntry => ({
      kind: 'claimed',
      handoffId: id,
      agent: 'claude-code',
      managedRef: `refs/omnifrons/handoffs/claude-code/${id}`,
      worktreeDisplayPath: `/home/u/repo-handoffs/${id}`,
      worktreePresent: present,
      resume,
      releases: 0,
      previousResume: null,
      carriesVector,
      createdUnixSeconds: 1_796_126_400,
    })
    const ID_STARTING = '20261201T130000Z-0000000000000001'
    const ID_CLAIMED = '20261201T130000Z-0000000000000002'
    const ID_UNCERTAIN = '20261201T130000Z-0000000000000003'
    const ID_ABORTED = '20261201T130000Z-0000000000000004'
    const ID_GONE = '20261201T130000Z-0000000000000005'
    const LISTED: HandoffClaimedList = {
      schema: 'omnifrons.handoff-claimed/1',
      handoffs: [
        entry(HID, null),
        entry(ID_STARTING, 'starting'),
        entry(ID_CLAIMED, 'claimed'),
        entry(ID_UNCERTAIN, 'uncertain'),
        entry(ID_ABORTED, 'aborted'),
        entry(ID_GONE, null, false),
      ],
    }

    it('lists the claimed handoffs from the store on a fresh mount, each with its resume state', async () => {
      const calls = mount(answers({ handoff_list_claimed: LISTED }))

      await screen.findByRole('region', { name: 'Claimed handoffs' })
      const rows = items('Claimed handoff list')
      expect(rows).toHaveLength(6)
      expect(rows[0]).toContain(`${HID} (claude-code, 2026-12-01T12:00:00Z, worktree /home/u/repo-handoffs/${HID}): not resumed`)
      expect(rows[1]).toContain('resume started, outcome unknown: it needs review')
      expect(rows[2]).toContain('resumed: the target started in the worktree')
      expect(rows[3]).toContain('resumed, but not every condition was proven: it needs review')
      expect(rows[4]).toContain('resume cancelled')
      expect(rows[5]).toContain('the worktree is gone (handoff-worktree-missing)')
      expect(calls.map((call) => call.cmd)).toEqual(['handoff_list_claimed'])
    })

    const interruptedClaim = (id: string): HandoffInterruptedEntry => ({
      kind: 'interrupted',
      handoffId: id,
      agent: 'claude-code',
      managedRef: `refs/omnifrons/handoffs/claude-code/${id}`,
      worktreeDisplayPath: `/home/u/repo-handoffs/${id}`,
      worktreePresent: true,
      state: 'uncertain',
      reason: 'claim-raced',
      recordedState: 'published-unverified',
      createdUnixSeconds: 1_795_165_200,
    })

    describe('a claim that did not finish (#353)', () => {
      const ID_HALF = '20261201T130000Z-00000000000000d1'
      const ID_RACED = '20261201T130000Z-00000000000000d2'
      const interrupted = (id: string, recordedState: HandoffInterruptedEntry['recordedState'], present = true): HandoffInterruptedEntry => ({
        kind: 'interrupted',
        handoffId: id,
        agent: 'claude-code',
        managedRef: `refs/omnifrons/handoffs/claude-code/${id}`,
        worktreeDisplayPath: `/home/u/repo-handoffs/${id}`,
        worktreePresent: present,
        state: 'uncertain',
        reason: 'claim-raced',
        recordedState,
        createdUnixSeconds: 1_796_126_400,
      })

      it('shows it as uncertain with its reason, where the work is and what can be done, never as claimed', async () => {
        mount(
          answers({
            handoff_list_claimed: {
              ...LISTED,
              handoffs: [entry(HID, null), interrupted(ID_HALF, 'published-unverified'), interrupted(ID_RACED, 'uncertain', false)],
            },
          }),
        )
        await screen.findByRole('region', { name: 'Claimed handoffs' })

        const rows = items('Claimed handoff list')
        expect(rows).toHaveLength(3)
        expect(rows[0]).toContain('not resumed')
        expect(rows[1]).toBe(
          `${ID_HALF} (claude-code, 2026-12-01T12:00:00Z): uncertain (reason: claim-raced). The claim did not finish and is not claimed: ` +
            'this device cannot tell whether it or another device deleted the remote copy. ' +
            `The worktree at /home/u/repo-handoffs/${ID_HALF} holds the handoff's files: keep working there, or leave it. ` +
            'Nothing here completes or discards this claim.',
        )
        expect(rows[2]).toContain('uncertain (reason: claim-raced). The claim did not finish and is not claimed')
        expect(rows[2]).toContain(`The worktree at /home/u/repo-handoffs/${ID_RACED} is gone.`)
        expect(screen.queryByRole('button', { name: new RegExp(ID_HALF) })).toBeNull()
        expect(screen.queryByRole('button', { name: new RegExp(ID_RACED) })).toBeNull()
        expect(screen.getAllByRole('button', { name: /with claude-code$/ })).toHaveLength(1)
      })

      it('leaves a claim whose remote copy is still advertised to the Remote list, which retries it', async () => {
        mount(
          answers({
            handoff_list_remote: REMOTE_LIST,
            handoff_list_claimed: {
              ...LISTED,
              handoffs: [interrupted(HID, 'published-unverified'), interrupted(ID_RACED, 'uncertain')],
            },
          }),
        )
        await screen.findByRole('region', { name: 'Claimed handoffs' })
        expect(items('Claimed handoff list')).toHaveLength(2)

        fireEvent.click(button('List remote handoffs'))
        await screen.findByRole('button', { name: `Preview ${HID}` })

        const rows = items('Claimed handoff list')
        expect(rows).toHaveLength(1)
        expect(rows[0]).toContain(ID_RACED)
      })
    })

    it('shows an interrupted claim again once a clean up deleted its remote ref', async () => {
      mount(
        answers({
          handoff_list_remote: REMOTE_LIST,
          handoff_list_claimed: { ...LISTED, handoffs: [interruptedClaim(OLD_HID)] },
          handoff_cleanup_stale: { schema: 'omnifrons.handoff-cleanup/1', managedRef: OLD_REF, result: 'deleted' },
        }),
      )
      await screen.findByRole('region', { name: 'Claimed handoffs' })
      expect(items('Claimed handoff list')).toHaveLength(1)

      fireEvent.click(button('List remote handoffs'))
      await screen.findByRole('button', { name: `Clean up ${OLD_HID}` })
      expect(within(screen.getByRole('list', { name: 'Claimed handoff list' })).queryAllByRole('listitem')).toHaveLength(0)

      fireEvent.click(button(`Clean up ${OLD_HID}`))

      await waitFor(() => expect(items('Remote handoff list')[0]).toContain('deleted from the remote'))
      const rows = items('Claimed handoff list')
      expect(rows).toHaveLength(1)
      expect(rows[0]).toContain('uncertain (reason: claim-raced)')
    })

    it('shows an unreadable claimed record as a row with its reason and a Discard button, and the other rows work', async () => {
      const BAD = '20261201T130000Z-00000000000000aa'
      const NO_TREE = '20261201T130000Z-00000000000000bb'
      mount(
        answers({
          handoff_list_claimed: {
            ...LISTED,
            handoffs: [
              { kind: 'unreadable', handoffId: BAD, reason: 'record-unreadable' },
              entry(HID, null),
              { kind: 'unreadable', handoffId: NO_TREE, reason: 'worktree-not-recorded' },
            ],
          },
        }),
      )
      await screen.findByRole('region', { name: 'Claimed handoffs' })

      const rows = items('Claimed handoff list')
      expect(rows).toHaveLength(3)
      expect(rows[0]).toBe(`${BAD}: this record cannot be read by this version.Discard`)
      expect(rows[2]).toBe(`${NO_TREE}: this record names no worktree.Discard`)
      expect(rows[1]).toContain('not resumed')
      expect(screen.getAllByRole('button', { name: /with claude-code$/ })).toHaveLength(1)
      expect(screen.getAllByRole('button', { name: /^Discard / }).map((each) => each.getAttribute('aria-label'))).toEqual([
        `Discard ${BAD}`,
        `Discard ${NO_TREE}`,
      ])
      expect(screen.queryByLabelText('Claimed handoffs unavailable')).toBeNull()
    })

    it('says in the claimed list that it can be tried again and offers no Discard, which would be refused', async () => {
      const BAD_CLAIMED = '20261201T130000Z-00000000000000cc'
      const BAD = '20261201T130000Z-00000000000000aa'
      mount(
        answers({
          handoff_list_claimed: {
            ...LISTED,
            handoffs: [
              { kind: 'unreadable', handoffId: BAD_CLAIMED, reason: 'store-unavailable' },
              { kind: 'unreadable', handoffId: BAD, reason: 'record-unreadable' },
            ],
          },
        }),
      )
      await screen.findByRole('region', { name: 'Claimed handoffs' })

      const rows = items('Claimed handoff list')
      expect(rows[0]).toBe(`${BAD_CLAIMED}: this record could not be read right now; list the handoffs again to retry.`)
      expect(rows[1]).toBe(`${BAD}: this record cannot be read by this version.Discard`)
      expect(screen.queryByRole('button', { name: `Discard ${BAD_CLAIMED}` })).toBeNull()
      expect(screen.getByRole('button', { name: `Discard ${BAD}` })).toBeTruthy()
    })

    describe('discarding an unreadable claimed record', () => {
      const BAD = '20261201T130000Z-00000000000000aa'
      const NO_TREE = '20261201T130000Z-00000000000000bb'
      const WITH_BAD = {
        ...LISTED,
        handoffs: [
          { kind: 'unreadable', handoffId: BAD, reason: 'record-unreadable' },
          { kind: 'unreadable', handoffId: NO_TREE, reason: 'worktree-not-recorded' },
          entry(ID_UNCERTAIN, 'uncertain', true),
        ],
      }
      const DISCARDED = { schema: 'omnifrons.handoff-discard/1', handoffId: BAD }
      const RELEASE_PREVIEW = {
        schema: 'omnifrons.handoff-resume-release-preview/1',
        handoffId: ID_UNCERTAIN,
        worktreeDisplayPath: `/home/u/repo-handoffs/${ID_UNCERTAIN}`,
        head: COMMIT,
        changed: true,
        worktreeDigest: DIGEST,
        previous: 'uncertain',
        releases: 0,
      }

      it('opens a confirmation that names the handoff and what is and is not touched, and calls nothing before it is confirmed', async () => {
        const calls = mount(answers({ handoff_list_claimed: WITH_BAD, handoff_discard_unreadable: DISCARDED }))
        await screen.findByRole('region', { name: 'Claimed handoffs' })

        fireEvent.click(button(`Discard ${BAD}`))

        const confirmation = await screen.findByRole('region', { name: 'Discard unreadable handoff' })
        expect(within(confirmation).getByLabelText('Discard warning').textContent).toBe(
          `Discard ${BAD}? Its record is moved aside to the discarded/ folder in the app data, where it can be recovered by hand. The worktree and the Git ref are not touched.`,
        )
        expect(within(confirmation).getByRole('button', { name: `Confirm discard of ${BAD}` })).toBeTruthy()
        expect(argsOf(calls, 'handoff_discard_unreadable')).toEqual([])
        expect(argsOf(calls, 'handoff_list_claimed')).toHaveLength(1)
      })

      it('closes the confirmation on cancel and calls nothing', async () => {
        const calls = mount(answers({ handoff_list_claimed: WITH_BAD, handoff_discard_unreadable: DISCARDED }))
        await screen.findByRole('region', { name: 'Claimed handoffs' })
        fireEvent.click(button(`Discard ${BAD}`))
        await screen.findByRole('region', { name: 'Discard unreadable handoff' })

        fireEvent.click(button('Keep it'))

        expect(screen.queryByRole('region', { name: 'Discard unreadable handoff' })).toBeNull()
        expect(argsOf(calls, 'handoff_discard_unreadable')).toEqual([])
        expect(argsOf(calls, 'handoff_list_claimed')).toHaveLength(1)
      })

      it('calls the command with the id on confirm, reads the list again and shows the row gone', async () => {
        let reads = 0
        const calls = mount(
          answers({
            handoff_list_claimed: () => {
              reads += 1
              return reads === 1 ? WITH_BAD : { ...WITH_BAD, handoffs: WITH_BAD.handoffs.slice(1) }
            },
            handoff_discard_unreadable: DISCARDED,
          }),
        )
        await screen.findByRole('region', { name: 'Claimed handoffs' })
        fireEvent.click(button(`Discard ${BAD}`))
        fireEvent.click(await screen.findByRole('button', { name: `Confirm discard of ${BAD}` }))

        await waitFor(() => expect(screen.queryByRole('button', { name: `Discard ${BAD}` })).toBeNull())
        expect(argsOf(calls, 'handoff_discard_unreadable')).toEqual([{ handoffId: BAD }])
        expect(argsOf(calls, 'handoff_list_claimed')).toHaveLength(2)
        expect(screen.queryByRole('region', { name: 'Discard unreadable handoff' })).toBeNull()
        expect(screen.getByRole('button', { name: `Discard ${NO_TREE}` })).toBeTruthy()
      })

      it('keeps one confirmation open at a time and closes an open release preview', async () => {
        mount(answers({ handoff_list_claimed: WITH_BAD, handoff_resume_release_preview: RELEASE_PREVIEW }))
        await screen.findByRole('region', { name: 'Claimed handoffs' })
        fireEvent.click(button(`Release resume ${ID_UNCERTAIN}`))
        await screen.findByRole('region', { name: 'Release resume preview' })

        fireEvent.click(button(`Discard ${BAD}`))
        const first = await screen.findByRole('region', { name: 'Discard unreadable handoff' })
        expect(screen.queryByRole('region', { name: 'Release resume preview' })).toBeNull()
        expect(within(first).getByRole('button', { name: `Confirm discard of ${BAD}` })).toBeTruthy()

        fireEvent.click(button(`Discard ${NO_TREE}`))
        const confirmations = await screen.findAllByRole('region', { name: 'Discard unreadable handoff' })
        expect(confirmations).toHaveLength(1)
        expect(within(confirmations[0]).getByRole('button', { name: `Confirm discard of ${NO_TREE}` })).toBeTruthy()

        fireEvent.click(button(`Release resume ${ID_UNCERTAIN}`))
        await screen.findByRole('region', { name: 'Release resume preview' })
        expect(screen.queryByRole('region', { name: 'Discard unreadable handoff' })).toBeNull()
      })

      it('says the row is out of date on handoff-not-discardable, closes the confirmation and reads the list again', async () => {
        const calls = mount(
          answers({
            handoff_list_claimed: WITH_BAD,
            handoff_discard_unreadable: () => Promise.reject({ code: 'handoff-not-discardable', message: 'SHELL TEXT' }),
          }),
        )
        await screen.findByRole('region', { name: 'Claimed handoffs' })
        fireEvent.click(button(`Discard ${BAD}`))
        fireEvent.click(await screen.findByRole('button', { name: `Confirm discard of ${BAD}` }))

        expect(await alertText()).toBe(
          'handoff-not-discardable: Only an unreadable handoff record of this project can be discarded; the list is out of date.',
        )
        await waitFor(() => expect(argsOf(calls, 'handoff_list_claimed')).toHaveLength(2))
        expect(screen.queryByRole('region', { name: 'Discard unreadable handoff' })).toBeNull()
      })
    })

    it('offers resume only on a handoff not resumed whose worktree is present', async () => {
      mount(answers({ handoff_list_claimed: LISTED }))
      await screen.findByRole('region', { name: 'Claimed handoffs' })

      const offered = screen.getAllByRole('button', { name: /^Resume 2026.* with claude-code$/ })
      expect(offered.map((each) => each.getAttribute('aria-label'))).toEqual([`Resume ${HID} with claude-code`])
    })

    it('says a claimed row whose handoff carries no vector cannot be resumed, and keeps resume for a vector or an unknown', async () => {
      const NO_VECTOR = '20261201T130000Z-00000000000000cc'
      const UNKNOWN = '20261201T130000Z-00000000000000dd'
      mount(
        answers({
          handoff_list_claimed: {
            ...LISTED,
            handoffs: [entry(NO_VECTOR, null, true, false), entry(HID, null, true, true), entry(UNKNOWN, null, true, null)],
          },
        }),
      )
      await screen.findByRole('region', { name: 'Claimed handoffs' })

      const rows = items('Claimed handoff list')
      expect(rows).toHaveLength(3)
      expect(rows[0]).toContain('This handoff cannot be resumed: it carries no state vector.')
      expect(screen.queryByRole('button', { name: `Resume ${NO_VECTOR} with claude-code` })).toBeNull()
      expect(screen.getAllByLabelText('Resume unavailable')).toHaveLength(1)
      expect(rows[1]).not.toContain('cannot be resumed')
      expect(rows[2]).not.toContain('cannot be resumed')
      const offered = screen.getAllByRole('button', { name: /^Resume 2026.* with claude-code$/ })
      expect(offered.map((each) => each.getAttribute('aria-label'))).toEqual([
        `Resume ${HID} with claude-code`,
        `Resume ${UNKNOWN} with claude-code`,
      ])
    })

    it('says an empty store claimed nothing', async () => {
      mount(answers({}))

      const region = await screen.findByRole('region', { name: 'Claimed handoffs' })
      expect(within(region).getByRole('list', { name: 'Claimed handoff list' }).textContent).toContain('none')
    })

    it('shows why the list could not be read, without an alert, and still works', async () => {
      mount(
        answers({
          handoff_list_claimed: () => {
            throw { code: 'handoff-store-unavailable', message: 'the handoff store is unavailable' }
          },
        }),
      )

      const note = await screen.findByLabelText('Claimed handoffs unavailable')
      expect(note.textContent).toContain('handoff-store-unavailable')
      expect(screen.queryByRole('alert')).toBeNull()
      expect(button('List remote handoffs').disabled).toBe(false)
    })

    it('resumes from a row through the existing flow, then refreshes the list', async () => {
      let listed = 0
      const requests: HandoffResumeRequest[] = []
      const calls = mount(
        answers({
          handoff_list_claimed: () => (listed++ === 0 ? LISTED : { ...LISTED, handoffs: [entry(HID, 'claimed')] }),
          handoff_resume_prepare: PREPARED_WIRE,
        }),
        {
          resume: (request) => {
            requests.push(request)
            return Promise.resolve(answered(STARTED))
          },
        },
      )
      await screen.findByRole('region', { name: 'Claimed handoffs' })

      fireEvent.click(screen.getByRole('button', { name: `Resume ${HID} with claude-code` }))
      await screen.findByRole('region', { name: 'Resume preview' })
      expect(argsOf(calls, 'handoff_resume_prepare')).toEqual([{ managedRef: REF, targetAdapter: 'claude-code', chosenHost: null }])
      fireEvent.change(promptBox(), { target: { value: 'keep going' } })
      fireEvent.click(button('Approve and start'))

      await screen.findByRole('region', { name: 'Resume outcome' })
      expect(requests).toEqual([
        { managedRef: REF, targetAdapter: 'claude-code', prompt: 'keep going', approval: '000000000000002a', startAnyway: false },
      ])
      await waitFor(() => expect(items('Claimed handoff list')).toHaveLength(1))
      expect(items('Claimed handoff list')[0]).toContain('resumed: the target started in the worktree')
      expect(screen.queryByRole('button', { name: /^Resume 2026/ })).toBeNull()
    })

    it('cancels a resume opened from a row and refreshes the list', async () => {
      const calls = mount(
        answers({
          handoff_list_claimed: LISTED,
          handoff_resume_prepare: PREPARED_WIRE,
          handoff_resume_cancel: { schema: 'omnifrons.handoff-resume-cancel/1', handoffId: HID, outcome: 'aborted' },
        }),
      )
      await screen.findByRole('region', { name: 'Claimed handoffs' })
      fireEvent.click(screen.getByRole('button', { name: `Resume ${HID} with claude-code` }))
      await screen.findByRole('region', { name: 'Resume preview' })

      fireEvent.click(button('Cancel resume'))

      await screen.findByRole('region', { name: 'Resume outcome' })
      expect(argsOf(calls, 'handoff_resume_cancel')).toEqual([{ managedRef: REF }])
      await waitFor(() => expect(argsOf(calls, 'handoff_list_claimed')).toHaveLength(2))
    })

    describe('releasing an uncertain resume', () => {
      const RELEASE_PREVIEW = {
        schema: 'omnifrons.handoff-resume-release-preview/1',
        handoffId: ID_UNCERTAIN,
        worktreeDisplayPath: `/home/u/repo-handoffs/${ID_UNCERTAIN}`,
        head: COMMIT,
        changed: true,
        worktreeDigest: DIGEST,
        previous: 'uncertain',
        releases: 0,
      }
      const RELEASED_WIRE = {
        schema: 'omnifrons.handoff-resume-release/1',
        handoffId: ID_UNCERTAIN,
        previous: 'uncertain',
        releases: 1,
      }
      const UNCERTAIN_REF = `refs/omnifrons/handoffs/claude-code/${ID_UNCERTAIN}`
      const AFTER_RELEASE: HandoffClaimedList = {
        ...LISTED,
        handoffs: [{ ...entry(ID_UNCERTAIN, 'released'), releases: 1, previousResume: 'uncertain' }],
      }

      it('offers the release only for an uncertain or starting resume whose worktree is present', async () => {
        mount(answers({ handoff_list_claimed: { ...LISTED, handoffs: [...LISTED.handoffs, entry(ID_GONE.replace('5', '6'), 'uncertain', false)] } }))
        await screen.findByRole('region', { name: 'Claimed handoffs' })

        const offered = screen.getAllByRole('button', { name: /^Release resume / })
        expect(offered.map((each) => each.getAttribute('aria-label'))).toEqual([
          `Release resume ${ID_STARTING}`,
          `Release resume ${ID_UNCERTAIN}`,
        ])
      })

      it('previews the worktree commit, its changes and the warning, and records nothing before the confirmation', async () => {
        const calls = mount(answers({ handoff_list_claimed: LISTED, handoff_resume_release_preview: RELEASE_PREVIEW }))
        await screen.findByRole('region', { name: 'Claimed handoffs' })

        fireEvent.click(screen.getByRole('button', { name: `Release resume ${ID_UNCERTAIN}` }))

        const preview = await screen.findByRole('region', { name: 'Release resume preview' })
        expect(argsOf(calls, 'handoff_resume_release_preview')).toEqual([{ managedRef: UNCERTAIN_REF }])
        expect(within(preview).getByLabelText('Release worktree').textContent).toBe(
          `Worktree: /home/u/repo-handoffs/${ID_UNCERTAIN}, at commit ${COMMIT.slice(0, 12)}, with changes.`,
        )
        expect(within(preview).getByLabelText('Release warning').textContent).toBe(
          'Omnifrons cannot prove that no agent from an earlier session is still running in this worktree. Releasing records the release, keeps the earlier uncertain result in the record, and allows a new resume with its normal approval.',
        )
        expect(argsOf(calls, 'handoff_resume_release')).toEqual([])
      })

      it('says a worktree without changes has none', async () => {
        mount(answers({ handoff_list_claimed: LISTED, handoff_resume_release_preview: { ...RELEASE_PREVIEW, changed: false } }))
        await screen.findByRole('region', { name: 'Claimed handoffs' })
        fireEvent.click(screen.getByRole('button', { name: `Release resume ${ID_UNCERTAIN}` }))

        const preview = await screen.findByRole('region', { name: 'Release resume preview' })
        expect(within(preview).getByLabelText('Release worktree').textContent).toContain(', with no changes.')
      })

      it('releases only after the explicit confirmation, with the previewed commit and changes, then offers the resume again', async () => {
        let listed = 0
        const calls = mount(
          answers({
            handoff_list_claimed: () => (listed++ === 0 ? LISTED : AFTER_RELEASE),
            handoff_resume_release_preview: RELEASE_PREVIEW,
            handoff_resume_release: RELEASED_WIRE,
          }),
        )
        await screen.findByRole('region', { name: 'Claimed handoffs' })
        fireEvent.click(screen.getByRole('button', { name: `Release resume ${ID_UNCERTAIN}` }))
        await screen.findByRole('region', { name: 'Release resume preview' })

        fireEvent.click(button(`Confirm release of ${ID_UNCERTAIN}`))

        expect((await screen.findByLabelText('Released')).textContent).toBe(
          `Released ${ID_UNCERTAIN}: the earlier uncertain result stays in the record, and the resume can be started again with its normal approval.`,
        )
        expect(argsOf(calls, 'handoff_resume_release')).toEqual([
          { managedRef: UNCERTAIN_REF, worktreeDigest: DIGEST, confirmed: true },
        ])
        expect(screen.queryByRole('region', { name: 'Release resume preview' })).toBeNull()
        await waitFor(() => expect(items('Claimed handoff list')).toHaveLength(1))
        expect(items('Claimed handoff list')[0]).toContain('released after an uncertain resume (1 release)')
        expect(screen.getByRole('button', { name: `Resume ${ID_UNCERTAIN} with claude-code` })).toBeTruthy()
        expect(screen.queryByRole('button', { name: /^Release resume / })).toBeNull()
      })

      it('closes the open release preview when another row previews, and a failed preview leaves none open', async () => {
        const calls = mount(
          answers({
            handoff_list_claimed: LISTED,
            handoff_resume_release_preview: (args: Record<string, unknown>) => {
              if (args.managedRef === UNCERTAIN_REF) return RELEASE_PREVIEW
              throw { code: 'handoff-worktree-missing', message: 'x' }
            },
            handoff_resume_release: RELEASED_WIRE,
          }),
        )
        await screen.findByRole('region', { name: 'Claimed handoffs' })
        fireEvent.click(screen.getByRole('button', { name: `Release resume ${ID_UNCERTAIN}` }))
        await screen.findByRole('region', { name: 'Release resume preview' })

        fireEvent.click(screen.getByRole('button', { name: `Release resume ${ID_STARTING}` }))

        expect(await alertText()).toContain('handoff-worktree-missing')
        expect(screen.queryByRole('region', { name: 'Release resume preview' })).toBeNull()
        expect(screen.queryByRole('button', { name: /^Confirm release/ })).toBeNull()
        expect(argsOf(calls, 'handoff_resume_release')).toEqual([])
      })

      it('names the handoff the confirm button releases', async () => {
        mount(answers({ handoff_list_claimed: LISTED, handoff_resume_release_preview: RELEASE_PREVIEW }))
        await screen.findByRole('region', { name: 'Claimed handoffs' })
        fireEvent.click(screen.getByRole('button', { name: `Release resume ${ID_UNCERTAIN}` }))
        await screen.findByRole('region', { name: 'Release resume preview' })

        expect(screen.getByRole('button', { name: `Confirm release of ${ID_UNCERTAIN}` })).toBeTruthy()
      })

      it('keeps the resume uncertain when the preview is dismissed', async () => {
        const calls = mount(answers({ handoff_list_claimed: LISTED, handoff_resume_release_preview: RELEASE_PREVIEW }))
        await screen.findByRole('region', { name: 'Claimed handoffs' })
        fireEvent.click(screen.getByRole('button', { name: `Release resume ${ID_UNCERTAIN}` }))
        await screen.findByRole('region', { name: 'Release resume preview' })

        fireEvent.click(button('Keep it uncertain'))

        expect(screen.queryByRole('region', { name: 'Release resume preview' })).toBeNull()
        expect(argsOf(calls, 'handoff_resume_release')).toEqual([])
      })

      it('holds the release while a run is active, and says why', async () => {
        mount(answers({ handoff_list_claimed: LISTED }), { runActive: true })
        await screen.findByRole('region', { name: 'Claimed handoffs' })

        expect((screen.getByRole('button', { name: `Release resume ${ID_UNCERTAIN}` }) as HTMLButtonElement).disabled).toBe(true)
        expect(screen.getByText('Release needs: the run to end.')).toBeTruthy()
      })

      it('shows a drifted worktree with its fixed sentence, closes the preview and reads the list again', async () => {
        const calls = mount(
          answers({
            handoff_list_claimed: LISTED,
            handoff_resume_release_preview: RELEASE_PREVIEW,
            handoff_resume_release: () => {
              throw { code: 'handoff-release-drifted', message: 'x' }
            },
          }),
        )
        await screen.findByRole('region', { name: 'Claimed handoffs' })
        fireEvent.click(screen.getByRole('button', { name: `Release resume ${ID_UNCERTAIN}` }))
        await screen.findByRole('region', { name: 'Release resume preview' })

        fireEvent.click(button(`Confirm release of ${ID_UNCERTAIN}`))

        expect(await alertText()).toBe('handoff-release-drifted: The worktree changed since the release preview; preview it again.')
        expect(screen.queryByRole('region', { name: 'Release resume preview' })).toBeNull()
        await waitFor(() => expect(argsOf(calls, 'handoff_list_claimed')).toHaveLength(2))
      })

      it('reads a released row as open again, and a row started again as its own mark with the history kept', async () => {
        mount(
          answers({
            handoff_list_claimed: {
              ...LISTED,
              handoffs: [
                { ...entry(HID, 'released'), releases: 2, previousResume: 'starting' },
                { ...entry(ID_STARTING, 'starting'), releases: 1, previousResume: 'uncertain' },
              ],
            },
          }),
        )
        await screen.findByRole('region', { name: 'Claimed handoffs' })

        const rows = items('Claimed handoff list')
        expect(rows[0]).toContain('released after a starting resume (2 releases)')
        expect(rows[1]).toContain('resume started, outcome unknown: it needs review; released 1 time before')
        expect(screen.getByRole('button', { name: `Resume ${HID} with claude-code` })).toBeTruthy()
        expect(screen.queryByRole('button', { name: `Resume ${ID_STARTING} with claude-code` })).toBeNull()
      })
    })

    it('holds a row resume while a run is active, and says why', async () => {
      mount(answers({ handoff_list_claimed: LISTED }), { runActive: true })
      await screen.findByRole('region', { name: 'Claimed handoffs' })

      expect((screen.getByRole('button', { name: `Resume ${HID} with claude-code` }) as HTMLButtonElement).disabled).toBe(true)
      expect(screen.getByText('Resume needs: the run to end.')).toBeTruthy()
    })
  })
})

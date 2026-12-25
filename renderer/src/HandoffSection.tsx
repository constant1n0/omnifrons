import { useEffect, useRef, useState, type ReactNode } from 'react'

import { stripControlCharacters } from './controlCharacters'
import { PlainTextLine } from './PlainTextLine'
import { PROMPT_MAX_BYTES, promptByteLength } from './promptLimits'
import { memoryFailureSentence, memoryPublish, memoryReceive, memoryReceiveFailureSentence } from './ipc/memory'
import {
  HANDOFF_OPT_IN_CLASSES,
  handoffApprove,
  handoffCancel,
  handoffClaim,
  handoffCleanupStale,
  handoffConfirmPublicRemote,
  handoffConsentCheck,
  handoffConsentGrant,
  handoffFailure,
  handoffListClaimed,
  handoffListRemote,
  handoffListSent,
  handoffPrepare,
  handoffPublish,
  handoffReceivePreview,
  handoffResumeCancel,
  handoffResumePrepare,
  handoffDiscardUnreadable,
  handoffResumeRelease,
  handoffResumeReleasePreview,
  type HandoffApprove,
  type HandoffBlockReason,
  type HandoffCancel,
  type HandoffChanges,
  type HandoffClaim,
  type HandoffClaimedEntry,
  type HandoffClaimedList,
  type HandoffInterruptedEntry,
  type HandoffCleanupResult,
  type HandoffConsent,
  type HandoffConsentCheck,
  type HandoffEntry,
  type HandoffErrorCode,
  type HandoffExclusionClass,
  type HandoffFailure,
  type HandoffPrepare,
  type HandoffPublish,
  type HandoffReceivePreview,
  type HandoffRemoteList,
  type HandoffRepositoryBlock,
  type HandoffResumeCancel,
  type HandoffResumeMark,
  type HandoffUnreadableReason,
  type HandoffResumePrepare,
  type HandoffResumeRelease,
  type HandoffResumeReleasePreview,
  type HandoffResumeStart,
  type HandoffSecretRule,
  type HandoffSentList,
  type HandoffShellError,
  type HandoffState,
  type HandoffUncertainReason,
  type HandoffVector,
} from './ipc/handoff'
import type { ApprovalId } from './ipc/harness'

/** The fixed sentence for each handoff code: the shell's own message is never shown for these. */
const ERROR_SENTENCES: Record<HandoffErrorCode, string> = {
  'run-active': 'A run, a launch, a switch or another handoff step is in progress. Stop the run or wait, then try again.',
  'workspace-unavailable': 'No workspace is picked. Pick the repository to hand off.',
  'unknown-adapter': 'The adapter picked above is not a built-in adapter.',
  'invalid-request': 'The shell refused the request as malformed.',
  'project-mismatch': 'This handoff belongs to another project.',
  'outbox-invalid':
    'The outbox policy could not be loaded, so the outbox cannot be left out. Fix the outbox declaration, then try again.',
  'vault-blocked':
    'The vault is being checked, has notes that are cloud-only or unreadable, or cannot be checked. Fix it and check the vault again, then try once more.',
  'git-unavailable': 'Git could not be used: it is not installed, is too old, or did not answer.',
  'harness-not-stopped': 'The agent run is not proven stopped. Stop it and let it end before handing off.',
  'not-repository-root': 'The workspace is not the root of a Git worktree.',
  'shallow-repository': "A shallow clone cannot hand off: its root commits are not the project's.",
  'no-upstream': 'The current branch has no upstream remote to hand off through.',
  'remote-refused': 'The remote is refused: only https and ssh URLs without a credential are allowed.',
  'consent-needed': 'Git needs your consent before it reaches this remote. Review it below.',
  'consent-changed': "The remote's Git configuration changed since it was shown. Review it again below.",
  'handoff-unknown': 'No handoff is recorded under that id.',
  'handoff-concluded': 'This handoff has already ended.',
  'handoff-wrong-state': "The handoff's state does not allow this step.",
  'handoff-not-approvable': 'The handoff cannot be approved while a block remains or without a candidate.',
  'handoff-task-too-long': 'The task is over 2048 bytes. Shorten it, then approve again.',
  'handoff-task-control-character': 'The task holds a control character. Remove it, then approve again.',
  'handoff-task-secret-shaped': 'The task holds a secret-shaped value. Remove it, then approve again.',
  'handoff-task-absolute-path':
    'The task names an absolute path. Replace it with a path relative to the repository, then approve again.',
  'handoff-received-task-refused':
    "The handoff's task cannot travel: it fails the check the sender runs before approving. Nothing was previewed or claimed.",
  'handoff-drift': 'The candidate changed after the preview. Prepare and approve it again.',
  'handoff-not-approved': 'Approve the handoff before publishing it.',
  'public-remote-unconfirmed': 'Confirm publishing this handoff to a possibly public remote first.',
  'push-rejected': 'The remote refused the push. The handoff is kept for a retry.',
  'handoff-uncertain': 'The handoff is uncertain and needs review.',
  'worktree-changed': 'The worktree changed while the candidate was built. Prepare again.',
  'handoff-not-on-remote': 'The handoff is no longer on the remote.',
  'handoff-invalid': 'The handoff failed validation. Nothing was previewed or claimed.',
  'worktree-path-refused': 'The worktree path must be absolute, outside the repository, and valid UTF-8 (a folder name with other bytes cannot be recorded).',
  'worktree-path-taken': 'Another checkout is already at that worktree path.',
  'handoff-not-previewed': 'Preview the handoff before claiming it.',
  'handoff-not-stale': 'The handoff is not old enough to clean up.',
  'handoff-not-claimed': 'This handoff is not claimed on this device. Claim it before resuming.',
  'handoff-not-resumable': 'This handoff carries no state vector, so it cannot be resumed.',
  'handoff-worktree-missing': 'The claimed worktree is missing or cannot be used as a workspace.',
  'handoff-not-discardable': 'Only an unreadable handoff record of this project can be discarded; the list is out of date.',
  'handoff-not-releasable': 'Only a resume that is uncertain or unfinished can be released.',
  'handoff-release-unconfirmed': 'Releasing a resume needs your explicit confirmation.',
  'handoff-release-drifted': 'The worktree changed since the release preview; preview it again.',
  'handoff-release-too-large': 'The worktree has too many or too large changes to release over; resolve them first.',
  'handoff-resume-concluded': 'This resume has already concluded.',
  'handoff-record-corrupt': 'The handoff record cannot be read by this version.',
  'handoff-store-unavailable': 'The handoff store could not be read or written. Try again: completed steps are resumed.',
  'git-failed': 'A Git call failed.',
  'filter-driver-unsupported': 'The handoff is blocked by a Git filter driver that cannot be turned off.',
  'memory-import-pending':
    "This device's memory has chunks waiting to be imported, or does not hold the memory chunk the handoff names. Receive the memory first (pull and import it); nothing was claimed.",
}

/** After these, the open preview no longer stands for the worktree: Approve needs a new preparation. */
const STALE_CODES: ReadonlySet<HandoffErrorCode> = new Set(['handoff-drift', 'worktree-changed', 'handoff-not-approvable'])

/** After these, the open resume preview can no longer be started from: the resume ended or cannot be validated. */
/** After these, the open release preview no longer stands: it is closed and the list read again. */
const RELEASE_CLOSING_CODES: ReadonlySet<HandoffErrorCode> = new Set([
  'handoff-not-releasable',
  'handoff-release-drifted',
  'handoff-release-too-large',
  'handoff-not-claimed',
  'handoff-worktree-missing',
  'handoff-record-corrupt',
  'handoff-unknown',
])

const RESUME_CLOSING_CODES: ReadonlySet<HandoffErrorCode> = new Set([
  'handoff-not-claimed',
  'handoff-not-resumable',
  'handoff-worktree-missing',
  'handoff-resume-concluded',
  'handoff-invalid',
  'handoff-record-corrupt',
  'handoff-unknown',
])

const EXCLUSION_SENTENCES: Record<HandoffExclusionClass, string> = {
  ignored: 'ignored by Git; it cannot be opted in',
  outbox: 'the outbox; never handed off',
  'product-directory': 'an Omnifrons product directory; never handed off',
  'untracked-not-selected': 'untracked; not selected',
  'binary-not-selected': 'binary; not selected',
  'special-file': 'not a regular file, link or submodule; it cannot be handed off',
}

const SECRET_RULE_SENTENCES: Record<HandoffSecretRule, string> = {
  'dot-env': 'a .env file',
  'ssh-private-key': 'an SSH private key name',
  'key-material': 'a key file name',
  'credential-store': 'a credential store name',
  'secret-shaped-content': 'secret-shaped content',
}

function blockReasonSentence({ reason, rule, size, limit }: HandoffBlockReason): string {
  switch (reason) {
    case 'nested-repository':
      return 'a nested Git repository'
    case 'dirty-submodule':
      return 'a submodule with uncommitted changes'
    case 'unreachable-submodule-pointer':
      return 'a submodule pointer the remote may not have'
    case 'symlink-escapes-root':
      return 'a symbolic link that points outside the repository'
    case 'symlink-target-not-included':
      return 'a symbolic link whose target is not handed off with it'
    case 'lfs':
      return 'a Git LFS pointer'
    case 'filter':
      return 'a file under a Git filter'
    case 'oversized':
      return `larger than the limit (${size ?? '?'} bytes; the limit is ${limit ?? '?'} bytes)`
    case 'suspected-secret':
      return `may hold a secret (${rule === undefined ? 'unnamed rule' : SECRET_RULE_SENTENCES[rule]})`
    case 'content-not-scanned':
      return 'its content could not be scanned for secrets'
  }
}

function repositoryBlockSentence({ block, state, count }: HandoffRepositoryBlock): string {
  switch (block) {
    case 'no-head':
      return 'the repository has no commit to hand off from'
    case 'no-upstream':
      return 'the current branch has no upstream remote'
    case 'divergent-state':
      return state === 'conflicted-index'
        ? 'the index has unresolved conflicts'
        : `a ${state ?? 'Git operation'} is in progress`
    case 'unrepresentable-paths':
      return `${count ?? 'some'} ${count === 1 ? 'path' : 'paths'} cannot be represented in a handoff`
  }
}

const STATE_SENTENCES: Record<HandoffState, string> = {
  prepared: 'prepared; not published',
  'publication-pending': 'publishing started; publish again to resume it',
  'published-unverified': 'published; not verified, so the claim is yours to make',
  claimable: 'ready to claim',
  claimed: 'claimed by a receiver',
  aborted: 'cancelled',
  uncertain: 'needs review',
}

const UNCERTAIN_SENTENCES: Record<HandoffUncertainReason, string> = {
  'local-ref-elsewhere': 'the local ref points at another commit',
  'remote-ref-elsewhere': 'the remote ref holds another commit',
  'commit-mismatch': 'the recorded commit is not the approved tree',
  'claim-raced': 'another claim or a cancel may have raced this one',
}

/** States a handoff has ended in: nothing can cancel it any more. */
const ENDED: ReadonlySet<HandoffState> = new Set(['claimed', 'aborted'])

/** What each resume mark of a claimed handoff means, in the claimed list. */
const RESUME_SENTENCES: Record<HandoffResumeMark, string> = {
  starting: 'resume started, outcome unknown: it needs review',
  claimed: 'resumed: the target started in the worktree',
  uncertain: 'resumed, but not every condition was proven: it needs review',
  aborted: 'resume cancelled',
  released: 'released: it can be resumed again',
}

/** One row of the claimed list: a claimed handoff, or a record that cannot be used. */
type ClaimedRow = HandoffClaimedList['handoffs'][number]

/** Why a claimed record cannot be used, in a sentence. */
const UNREADABLE_SENTENCES: Record<HandoffUnreadableReason, string> = {
  'record-unreadable': 'this record cannot be read by this version',
  'worktree-not-recorded': 'this record names no worktree',
  'store-unavailable': 'this record could not be read right now; list the handoffs again to retry',
}

/** The remote list once the unreadable record of `handoffId` is gone: the row is advertised again, unseen here. */
function withoutUnreadable(list: HandoffRemoteList, handoffId: string): HandoffRemoteList {
  return {
    ...list,
    handoffs: list.handoffs.map((handoff) => {
      if (handoff.handoffId !== handoffId || handoff.unreadable === undefined) return handoff
      return { ...handoff, unreadable: undefined }
    }),
  }
}

/** What a claimed handoff's row says about its resume. */
function claimedSentence(entry: HandoffClaimedEntry): string {
  if (entry.resume === 'released' && entry.previousResume !== null) {
    return `released after ${entry.previousResume === 'starting' ? 'a starting' : 'an uncertain'} resume (${entry.releases} ${entry.releases === 1 ? 'release' : 'releases'}): it can be resumed again`
  }
  if (entry.resume !== null) {
    const history = entry.releases > 0 ? `; released ${entry.releases} ${entry.releases === 1 ? 'time' : 'times'} before` : ''
    return `${RESUME_SENTENCES[entry.resume]}${history}`
  }
  return entry.worktreePresent ? 'not resumed' : 'not resumed; the worktree is gone (handoff-worktree-missing), so it cannot be resumed'
}

/** What an interrupted claim cannot tell, by the reason its row carries (HTP-001-R15). */
const INTERRUPTED_SENTENCES: Record<HandoffUncertainReason, string> = {
  ...UNCERTAIN_SENTENCES,
  'claim-raced': 'this device cannot tell whether it or another device deleted the remote copy',
}

/** The row of a claim that did not finish: uncertain with its reason, where the work is, and that nothing here settles it. */
function InterruptedRow({ entry }: { entry: HandoffInterruptedEntry }) {
  return (
    <li>
      {`${entry.handoffId} (${entry.agent}, ${formatInstant(entry.createdUnixSeconds)}): ${entry.state} (reason: ${entry.reason}). The claim did not finish and is not claimed: ${INTERRUPTED_SENTENCES[entry.reason]}. The worktree at `}
      <PlainTextLine text={entry.worktreeDisplayPath} />
      {entry.worktreePresent
        ? " holds the handoff's files: keep working there, or leave it. Nothing here completes or discards this claim."
        : ' is gone.'}
    </li>
  )
}

/** A claimed handoff is resumed from its row only while it was never resumed, its worktree is still there and it is not known to lack a resume vector. */
function canResumeClaimed(entry: ClaimedRow): boolean {
  return (
    entry.kind === 'claimed' &&
    (entry.resume === null || entry.resume === 'released') &&
    entry.worktreePresent &&
    entry.carriesVector !== false
  )
}

/** A claimed row's handoff is a 1.0 one: its claimed commit carries no resume vector, so it can never be resumed. */
function lacksVector(entry: ClaimedRow): boolean {
  return entry.kind === 'claimed' && entry.carriesVector === false
}

/** What a handoff without a resume vector says, in the claimed row and after a claim. */
function ResumeUnavailable() {
  return <p aria-label="Resume unavailable">This handoff cannot be resumed: it carries no state vector.</p>
}

/** A resume is released from its row only while it is `uncertain` or an unfinished start, and its worktree is still there. */
function canReleaseClaimed(entry: ClaimedRow): boolean {
  return entry.kind === 'claimed' && (entry.resume === 'uncertain' || entry.resume === 'starting') && entry.worktreePresent
}

/** `seconds` as a UTC timestamp to the second. */
function formatInstant(seconds: number): string {
  return new Date(seconds * 1000).toISOString().replace('.000Z', 'Z')
}

/** A commit's first 12 hex characters, for a list row. */
function shortCommit(commit: string): string {
  return commit.slice(0, 12)
}

/** What a manifest entry changes: its kind, size and anything unusual about its mode. */
function entryFacts(entry: HandoffEntry): string {
  const facts: string[] = [entry.change]
  if (entry.size !== undefined) facts.push(`${entry.size} bytes`)
  if (entry.binary === true) facts.push('binary')
  if (entry.mode === '100755') facts.push('executable')
  if (entry.mode === '120000') facts.push('symbolic link')
  if (entry.mode === '160000') facts.push('submodule')
  return facts.join(', ')
}

/** A labelled list, or one "none" item when it is empty. */
function FactList({ label, children }: { label: string; children: ReactNode[] }) {
  return <ul aria-label={label}>{children.length === 0 ? <li>none</li> : children}</ul>
}

/** The three change lists of a manifest (S2). */
function ChangeLists({ changes }: { changes: HandoffChanges }) {
  const list = (label: string, entries: HandoffEntry[]) => (
    <FactList label={label}>
      {entries.map((entry) => (
        <li key={entry.path}>
          <code>
            <PlainTextLine text={entry.path} />
          </code>
          {` — ${entryFacts(entry)}`}
        </li>
      ))}
    </FactList>
  )
  return (
    <>
      <h4>Tracked changes</h4>
      {list('Tracked changes', changes.trackedChanges)}
      <h4>Deletions</h4>
      {list('Deletions', changes.deletions)}
      <h4>Selected untracked files</h4>
      {list('Selected untracked files', changes.selectedUntracked)}
    </>
  )
}

/** The detail a handoff code carries, after its sentence. Every value from the shell is plain text. */
function ErrorDetail({ error }: { error: HandoffShellError }): ReactNode {
  if (error.detail === undefined) return null
  switch (error.code) {
    case 'git-unavailable':
    case 'harness-not-stopped':
    case 'remote-refused':
    case 'handoff-uncertain':
    case 'handoff-invalid':
    case 'handoff-received-task-refused':
      return ` (reason: ${error.detail.reason})`
    case 'handoff-concluded':
    case 'handoff-wrong-state':
      return ` (state: ${error.detail.state})`
    case 'handoff-resume-concluded':
      return ` (outcome: ${error.detail.outcome})`
    case 'consent-needed':
    case 'consent-changed':
      return (
        <>
          {' (remote: '}
          <PlainTextLine text={error.detail.consent.remote} />
          {')'}
        </>
      )
    case 'handoff-not-approvable': {
      const { reason, pathBlocks, repositoryBlocks } = error.detail
      if (reason === 'no-candidate') return ' (no candidate was built)'
      const paths = `${pathBlocks} path ${pathBlocks === 1 ? 'block' : 'blocks'}`
      const repository = `${repositoryBlocks} repository ${repositoryBlocks === 1 ? 'block' : 'blocks'}`
      return ` (${paths}, ${repository})`
    }
    case 'handoff-drift':
      return ` Changed: ${error.detail.changed.join(', ')}.`
    case 'push-rejected':
      return (
        <>
          {` (reason: ${error.detail.reason})`}
          {error.detail.remoteMessage !== undefined && error.detail.remoteMessage !== '' && (
            <>
              {' Remote: '}
              <PlainTextLine text={error.detail.remoteMessage} />
            </>
          )}
        </>
      )
    case 'git-failed':
    case 'filter-driver-unsupported':
      return (
        <>
          {` (kind: ${error.detail.kind})`}
          {error.detail.gitMessage !== '' && (
            <>
              {' Git: '}
              <PlainTextLine text={error.detail.gitMessage} />
            </>
          )}
        </>
      )
    default:
      return null
  }
}

/** One error line: the code in `<strong>`, then its fixed sentence and detail, or the shell's message for another code. */
function HandoffErrorLine({ failure }: { failure: HandoffFailure }) {
  switch (failure.kind) {
    case 'handoff':
      return (
        <>
          <strong>{failure.error.code}</strong>
          {`: ${ERROR_SENTENCES[failure.error.code]}`}
          <ErrorDetail error={failure.error} />
        </>
      )
    case 'shell':
      return (
        <>
          <strong>
            <PlainTextLine text={failure.code} />
          </strong>
          {': '}
          <PlainTextLine text={failure.message} />
        </>
      )
    case 'malformed':
      return (
        <>
          <strong>malformed-answer</strong>
          {`: The shell's ${failure.command} answer could not be read (at `}
          <PlainTextLine text={failure.field} />
          {'), so nothing of it is shown.'}
        </>
      )
    default:
      return <strong>unexpected error</strong>
  }
}

/** What Git will run or trust to reach the remote (S6), and the grant of exactly what is shown. */
function ConsentBlock({ consent, busy, onGrant }: { consent: HandoffConsent; busy: boolean; onGrant: () => void }) {
  return (
    <section aria-label="Remote consent">
      <p aria-label="Consent remote">
        {'Remote: '}
        <PlainTextLine text={consent.remote} />
        {' ('}
        <PlainTextLine text={consent.url} />
        {')'}
      </p>
      <p>Git reads this configuration to reach the remote. Allow it only if you trust each entry:</p>
      <FactList label="Git configuration findings">
        {consent.findings.map((finding, index) => (
          <li key={`${index}-${finding.scope}-${finding.key}`}>
            <PlainTextLine
              text={`${finding.scope} ${finding.key}${finding.value === undefined ? '' : ` = ${finding.value}`}`}
            />
            {` (${finding.class})`}
          </li>
        ))}
      </FactList>
      <p>If this configuration changes, you are asked again.</p>
      <button type="button" onClick={onGrant} disabled={busy}>
        {`Allow Git to reach ${consent.remote}`}
      </button>
    </section>
  )
}

interface PreviewBlockProps {
  prepared: HandoffPrepare
  /** The paths the user opted in, as this preview was prepared with them. */
  selection: string[]
  /** True while a step runs or a run is active: the opt-in checkboxes wait. */
  locked: boolean
  onToggle: (path: string) => void
}

/**
 * RSP-001-R9, sender side: this device's memory is `publication-pending`, so
 * publishing it first is proposed. Only the click publishes, and the
 * handoff never waits on it. A publish does not change the plane the
 * prepared handoff recorded, so the sentence after it says to prepare again.
 */
function MemoryProposal() {
  const [state, setState] = useState<{ kind: 'idle' | 'publishing' | 'published' } | { kind: 'refused'; text: string }>({
    kind: 'idle',
  })
  const mounted = useRef(true)
  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [])
  const publish = () => {
    setState({ kind: 'publishing' })
    memoryPublish().then(
      () => {
        if (mounted.current) setState({ kind: 'published' })
      },
      (error: unknown) => {
        if (mounted.current) setState({ kind: 'refused', text: memoryFailureSentence(error) })
      },
    )
  }
  return (
    <div aria-label="Publish memory first">
      <p>
        This device&apos;s memory has not been published since the last run. Publish it first so the receiving device can
        import it. The handoff does not wait for this; you can go on without publishing.
      </p>
      <button type="button" onClick={publish} disabled={state.kind === 'publishing'}>
        Publish memory
      </button>
      {state.kind === 'published' && (
        <p role="status">Memory published. Prepare the handoff again so it carries the published memory.</p>
      )}
      {state.kind === 'refused' && <p role="alert">{state.text}</p>}
    </div>
  )
}

/**
 * RSP-001-R9, receiver side: the claim was refused because this device has
 * not imported the sender's memory, so receiving it is offered. Only the
 * click receives, and the claim is never retried by itself: once the memory
 * is received, the user claims again (two explicit actions).
 */
function MemoryReceiveOffer() {
  const [state, setState] = useState<{ kind: 'idle' | 'receiving' | 'received' } | { kind: 'refused'; text: string }>({
    kind: 'idle',
  })
  const mounted = useRef(true)
  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [])
  const receive = () => {
    setState({ kind: 'receiving' })
    memoryReceive().then(
      () => {
        if (mounted.current) setState({ kind: 'received' })
      },
      (error: unknown) => {
        if (mounted.current) setState({ kind: 'refused', text: memoryReceiveFailureSentence(error) })
      },
    )
  }
  return (
    <div aria-label="Receive memory first">
      <button type="button" onClick={receive} disabled={state.kind === 'receiving'}>
        {state.kind === 'receiving' ? 'Receiving memory…' : 'Receive memory'}
      </button>
      {state.kind === 'received' && <p role="status">Memory received. Claim the handoff again.</p>}
      {state.kind === 'refused' && <p role="alert">{state.text}</p>}
    </div>
  )
}

/** The candidate the user approves (S2): its binding, every change, every exclusion with the opt-in ones (S3), and every block (S4). */
function PreviewBlock({ prepared, selection, locked, onToggle }: PreviewBlockProps) {
  const { preview } = prepared
  const optIn = preview.exclusions.filter((exclusion) => HANDOFF_OPT_IN_CLASSES.includes(exclusion.class))
  const excluded = preview.exclusions.filter((exclusion) => !HANDOFF_OPT_IN_CLASSES.includes(exclusion.class))
  const binding =
    preview.base === undefined || preview.tree === undefined || preview.manifestDigest === undefined
      ? `Handoff ${preview.handoffId}: no candidate was built`
      : `Handoff ${preview.handoffId}, base ${preview.base}, tree ${preview.tree}, manifest ${preview.manifestDigest}`
  return (
    <>
      <p aria-label="Publish remote">
        {'Remote: '}
        {prepared.remote === undefined ? (
          'none (the branch has no upstream)'
        ) : (
          <>
            <PlainTextLine text={prepared.remote} />
            {' (the branch upstream)'}
          </>
        )}
      </p>
      <p aria-label="Candidate binding">{binding}</p>
      <ChangeLists changes={preview} />
      <fieldset aria-label="Files to opt in">
        <legend>Untracked and binary files are left out unless you opt them in, one at a time</legend>
        {optIn.length === 0 && selection.length === 0 && <p>none</p>}
        {selection.map((path) => (
          <label key={`selected-${path}`}>
            <input type="checkbox" checked disabled={locked} onChange={() => onToggle(path)} />
            <code>
              <PlainTextLine text={path} />
            </code>
            {' — selected'}
          </label>
        ))}
        {optIn.map((exclusion) => (
          <label key={`opt-in-${exclusion.path}`}>
            <input type="checkbox" checked={false} disabled={locked} onChange={() => onToggle(exclusion.path)} />
            <code>
              <PlainTextLine text={exclusion.path} />
            </code>
            {` — ${EXCLUSION_SENTENCES[exclusion.class]}`}
          </label>
        ))}
      </fieldset>
      <h4>Excluded paths</h4>
      <FactList label="Excluded paths">
        {excluded.map((exclusion) => (
          <li key={exclusion.path}>
            <code>
              <PlainTextLine text={exclusion.path} />
            </code>
            {` — ${EXCLUSION_SENTENCES[exclusion.class]}`}
          </li>
        ))}
      </FactList>
      <h4>Blocked paths</h4>
      <FactList label="Blocked paths">
        {preview.pathBlocks.map((block) => (
          <li key={block.path}>
            <code>
              <PlainTextLine text={block.path} />
            </code>
            {`: ${block.reasons.map(blockReasonSentence).join('; ')}`}
          </li>
        ))}
      </FactList>
      <h4>Repository blocks</h4>
      <FactList label="Repository blocks">
        {preview.repositoryBlocks.map((block, index) => (
          <li key={`${index}-${block.block}`}>{repositoryBlockSentence(block)}</li>
        ))}
      </FactList>
    </>
  )
}

/** How the source adapter's last run ended, from the vector's run token (`none`, `exited`, `exited:<code>`, `killed`). */
function runOutcomeSentence(run: string): string {
  if (run === 'none') return 'no run was live.'
  if (run === 'killed') return 'its last run was killed after the stop deadline.'
  if (run === 'exited') return 'its last run exited.'
  return `its last run exited with code ${run.slice('exited:'.length)}.`
}

/** The task as plain text, one line at a time: a task is untrusted text from the remote, checked again by the shell. */
function TaskText({ text }: { text: string }) {
  return (
    <>
      {text.split('\n').flatMap((line, index) => [
        index === 0 ? null : <br key={`br-${index}`} />,
        <PlainTextLine key={index} text={line} />,
      ])}
    </>
  )
}

/**
 * The memory line of a vector (envelope 1.1 and 1.2): what the source
 * device observed of its memory, in the vocabulary it reported it, or, for a
 * plane that was not observed, that no sync profile covers it. The observed
 * state is shown as it was sent: `uncertain` is never softened and no state
 * is coloured as a success. The watermark shows for `current` only, which
 * it proves. The memory itself never travels with the handoff.
 */
function memorySentence(vector: HandoffVector, tense: 'does' | 'did'): string {
  const seen = vector.memoryObserved
  if (seen === undefined) {
    return `The memory ${tense} not travel: there is no sync profile, so it stays uncertain.`
  }
  const proof = seen.watermark === undefined ? '' : `, watermark ${seen.watermark}`
  return `The source device observed its memory as ${seen.state} (${seen.reason}${proof}). The memory ${tense} not travel with the handoff.`
}

/** What the handoff carries beyond the files (S4, S5): the task, the source runtime, and what the source observed of its memory. */
function ReceivedVector({ vector }: { vector: HandoffVector | null }) {
  if (vector === null) {
    return (
      <p aria-label="Received task">
        This handoff carries no task and cannot be resumed: it was sent before the state vector.
      </p>
    )
  }
  return (
    <>
      <p aria-label="Received task">
        {vector.task === null ? (
          'This handoff carries no task.'
        ) : (
          <>
            {'Task: '}
            <TaskText text={vector.task} />
          </>
        )}
      </p>
      <p aria-label="Source adapter">
        {'Source adapter: '}
        <PlainTextLine text={vector.adapter} />
        {`; ${runOutcomeSentence(vector.run)}`}
      </p>
      <p aria-label="Received memory">{memorySentence(vector, 'does')}</p>
    </>
  )
}

/** A remote handoff validated before any change to the checkout (S7): the project's root commits and the remote tell forks apart (S9). */
function ReceivedBlock({ received }: { received: HandoffReceivePreview }) {
  return (
    <>
      <p aria-label="Project">{`Project root commits: ${received.project.split(',').join(', ')}`}</p>
      <p aria-label="Received remote">
        {'Remote: '}
        <PlainTextLine text={received.remote} />
        {' ('}
        <PlainTextLine text={received.remoteUrl} />
        {'). Forks of a project share its root commits: check the remote.'}
      </p>
      <p aria-label="Received binding">
        {`Handoff ${received.handoffId} from ${received.agent}, base ${received.base}, commit ${received.commit}, manifest ${received.manifestDigest}`}
        {received.predecessor !== undefined && `, after ${received.predecessor}`}
      </p>
      <p aria-label="Received state">{`State: ${received.state} — ${STATE_SENTENCES[received.state]}.`}</p>
      <ReceivedVector vector={received.vector} />
      <ChangeLists changes={received} />
    </>
  )
}

/** The sender's handoff from Prepare on: what the preview showed and how far it got. */
interface OpenHandoff {
  prepared: HandoffPrepare
  /** The paths opted in when this preview was prepared. */
  selection: string[]
  /** The task that will travel, as the user edited it (S4); prefilled from prepare. */
  task: string
  /** The worktree no longer matches the preview: approve needs a new preparation. */
  stale: boolean
  approved: HandoffApprove | null
  /** Publishing to a possibly public remote is confirmed for this handoff (S5). */
  confirmed: boolean
  published: HandoffPublish | null
}

type Step =
  | 'idle'
  | 'preparing'
  | 'approving'
  | 'checking consent'
  | 'granting consent'
  | 'confirming'
  | 'publishing'
  | 'cancelling'
  | 'listing sent handoffs'
  | 'listing remote handoffs'
  | 'previewing'
  | 'claiming'
  | 'previewing resume'
  | 'resuming'
  | 'cancelling resume'
  | 'previewing release'
  | 'releasing'
  | 'discarding'
  | 'cleaning up'

/** One resume of a claimed handoff, as the panel's launch steps run it. */
export interface HandoffResumeRequest {
  managedRef: string
  /** The adapter picked on the panel: the run's adapter once it starts. */
  targetAdapter: string
  /** The prompt to resume with; the shell puts the startup brief ahead of it. */
  prompt: string
  approval: ApprovalId
  /** Start an `uncertain` plan anyway; the outcome is then never `claimed`. */
  startAnyway: boolean
}

/** What a resume settled to: the shell's answer, or the call's rejection. */
export type HandoffResumeAnswer =
  | { settled: 'answered'; value: HandoffResumeStart }
  | { settled: 'rejected'; error: unknown }

interface HandoffSectionProps {
  /** The adapter picked on the panel: the handoff's logical agent, and a resume's target. */
  adapterId: string | null
  /** A run is live or launching on the panel: the sender's actions wait for it to end (stop-first). */
  runActive: boolean
  /** The approval picker's launchable selection, the one Start would use; a resume needs it. */
  approvalId: ApprovalId | null
  /** The host picked in the switch-check line for a target bound to none, or `null`. */
  chosenHost: string | null
  /**
   * Runs `handoffResumeStart` through the panel's own launch steps, so the
   * target the shell starts is the panel's run like any Start's, and the
   * panel follows the workspace the step activated. It never rejects.
   */
  resume: (request: HandoffResumeRequest) => Promise<HandoffResumeAnswer>
}

/** The claimed handoff's resume preview, while it can still be started or cancelled. */
interface OpenResume {
  preview: HandoffResumePrepare
  target: string
  /** The last start answer that held an uncertain plan for review: nothing spawned. */
  review: HandoffResumeStart | null
  /** The resume ended or cannot be validated: nothing may start from this preview. */
  closed: boolean
}

/** The release of one claimed handoff's `uncertain` resume, while the user decides. */
interface OpenRelease {
  managedRef: string
  preview: HandoffResumeReleasePreview
}

/** How the last resume ended. */
type ResumeOutcome =
  | { kind: 'started'; start: HandoffResumeStart; vector: HandoffVector }
  | { kind: 'cancelled'; cancel: HandoffResumeCancel }

/**
 * The portable-work handoff (S2-S9): the sender prepares a candidate from
 * the worktree, opts untracked and binary files in one at a time, approves
 * the previewed binding, consents to the remote's Git configuration,
 * confirms the possibly public remote and publishes; the receiver lists
 * the remote's handoffs, previews one, claims it into a new worktree, and
 * cleans up stale ones. Every step is a click; the one read on mount is
 * the claimed list, so a handoff claimed before a restart can be resumed.
 */
export function HandoffSection({ adapterId, runActive, approvalId, chosenHost, resume: startResume }: HandoffSectionProps) {
  const [step, setStep] = useState<Step>('idle')
  const [failure, setFailure] = useState<HandoffFailure | null>(null)
  const [open, setOpen] = useState<OpenHandoff | null>(null)
  const [cancelled, setCancelled] = useState<HandoffCancel | null>(null)
  const [consent, setConsent] = useState<HandoffConsent | null>(null)
  const [grantedRemote, setGrantedRemote] = useState<string | null>(null)
  const [sent, setSent] = useState<HandoffSentList | null>(null)
  const [sentCancel, setSentCancel] = useState<HandoffCancel | null>(null)
  /** A resumed publication of a sent handoff that succeeded, shown under the list. */
  const [sentPublished, setSentPublished] = useState<HandoffPublish | null>(null)
  /** The sent handoff whose resume the backend refused for want of the public-remote confirmation (#350). */
  const [sentUnconfirmed, setSentUnconfirmed] = useState<string | null>(null)
  const [remoteList, setRemoteList] = useState<HandoffRemoteList | null>(null)
  /** Remote rows whose discard was refused as out of date: no Discard until the remote is listed again. */
  const [staleDiscards, setStaleDiscards] = useState<string[]>([])
  const [cleanups, setCleanups] = useState<Record<string, HandoffCleanupResult>>({})
  const [received, setReceived] = useState<HandoffReceivePreview | null>(null)
  const [worktree, setWorktree] = useState('')
  const [claimed, setClaimed] = useState<HandoffClaim | null>(null)
  const [resume, setResume] = useState<OpenResume | null>(null)
  const [resumePrompt, setResumePrompt] = useState('')
  const [resumeOutcome, setResumeOutcome] = useState<ResumeOutcome | null>(null)
  /** The workspace a start that made no process left active: the resume is still open, and a retry works from it. */
  const [notStarted, setNotStarted] = useState<string | null>(null)
  /** The handoffs this device claimed, read from the store: they outlive the panel, so a resume is offered after a restart. */
  const [claimedList, setClaimedList] = useState<HandoffClaimedList | null>(null)
  const [claimedFailure, setClaimedFailure] = useState<HandoffFailure | null>(null)
  /** The managed ref of the claimed-list row whose resume is open, or `null` when the open resume follows a claim in this panel. */
  const [resumeRow, setResumeRow] = useState<string | null>(null)
  /** The release the user is deciding on, and the last one recorded. */
  const [release, setRelease] = useState<OpenRelease | null>(null)
  const [released, setReleased] = useState<HandoffResumeRelease | null>(null)
  /** The unreadable claimed row whose discard the user is confirming, by handoff id. */
  const [discard, setDiscard] = useState<string | null>(null)

  /** One step at a time, readable in the tick a second click lands in. */
  const busyRef = useRef(false)
  const mountedRef = useRef(true)
  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
    }
  }, [])

  /** The last claimed-list read that was asked for: an older answer never replaces a newer one. */
  const claimedReadRef = useRef(0)

  /** Reads the claimed list again, quietly: it is not a step, so a failure only marks the list. */
  function refreshClaimed() {
    const read = ++claimedReadRef.current
    handoffListClaimed().then(
      (list) => {
        if (!mountedRef.current || read !== claimedReadRef.current) return
        setClaimedList(list)
        setClaimedFailure(null)
      },
      (error: unknown) => {
        if (!mountedRef.current || read !== claimedReadRef.current) return
        setClaimedFailure(handoffFailure(error))
      },
    )
  }

  useEffect(() => {
    refreshClaimed()
    // The list is read once when the section mounts; every later read follows an action.
  }, [])

  /**
   * Runs one step: `work` under the busy flag, `done` with its answer while
   * mounted, and its rejection read into the error line. A consent the
   * rejection carries opens the consent block (S6).
   */
  async function run<T>(next: Step, work: () => Promise<T>, done: (value: T) => void, refused?: (failure: HandoffFailure) => void) {
    if (busyRef.current) return
    busyRef.current = true
    setStep(next)
    setFailure(null)
    try {
      const value = await work()
      if (mountedRef.current) done(value)
    } catch (error: unknown) {
      if (!mountedRef.current) return
      const read = handoffFailure(error)
      setFailure(read)
      if (read.kind === 'handoff' && (read.error.code === 'consent-needed' || read.error.code === 'consent-changed')) {
        if (read.error.detail !== undefined) setConsent(read.error.detail.consent)
        setGrantedRemote(null)
      }
      refused?.(read)
    } finally {
      busyRef.current = false
      if (mountedRef.current) setStep('idle')
    }
  }

  function applyConsentCheck(check: HandoffConsentCheck) {
    setConsent(check.consent ?? null)
    setGrantedRemote(check.granted ? check.remote : null)
  }

  function prepareWith(selection: string[], fresh: boolean) {
    if (busyRef.current || adapterId === null || runActive) return
    const agent = adapterId
    if (fresh) {
      setOpen(null)
      setCancelled(null)
    }
    void run(
      'preparing',
      () => handoffPrepare(agent, selection),
      (prepared) =>
        setOpen((previous) => ({
          prepared,
          selection,
          // An opt-in prepares again under a new id: the user's edit stays; a fresh preparation prefills again.
          task: fresh || previous === null ? (prepared.task ?? '') : previous.task,
          stale: false,
          approved: null,
          confirmed: false,
          published: null,
        })),
    )
  }

  /** Opting a file in or out prepares again with the new selection (S3); a refusal keeps the shown preview. */
  function toggle(path: string) {
    if (open === null) return
    const selection = open.selection.includes(path)
      ? open.selection.filter((selected) => selected !== path)
      : [...open.selection, path]
    prepareWith(selection, false)
  }

  function handleApprove() {
    if (open === null) return
    const current = open
    let approved: HandoffApprove | null = null
    void run(
      'approving',
      async () => {
        approved = await handoffApprove(
          current.prepared.preview.handoffId,
          current.task.trim() === '' ? null : current.task,
        )
        if (mountedRef.current) {
          setOpen({ ...current, approved })
          setStep('checking consent')
        }
        return handoffConsentCheck()
      },
      applyConsentCheck,
      (read) => {
        if (approved === null && read.kind === 'handoff' && STALE_CODES.has(read.error.code)) {
          setOpen({ ...current, stale: true })
        }
      },
    )
  }

  function handleGrant() {
    if (consent === null) return
    const shown = consent
    void run(
      'granting consent',
      () => handoffConsentGrant(shown.remote, shown.digest),
      (grant) => {
        setGrantedRemote(grant.remote)
        setConsent(null)
      },
    )
  }

  /** Updates the open handoff only while it is still `handoffId`'s. */
  function updateOpen(handoffId: string, change: (current: OpenHandoff) => OpenHandoff) {
    setOpen((current) => (current !== null && current.prepared.preview.handoffId === handoffId ? change(current) : current))
  }

  function handleConfirm(handoffId: string) {
    void run(
      'confirming',
      () => handoffConfirmPublicRemote(handoffId),
      () => updateOpen(handoffId, (current) => ({ ...current, confirmed: true })),
    )
  }

  function handlePublish(handoffId: string) {
    void run(
      'publishing',
      () => handoffPublish(handoffId),
      (published) => updateOpen(handoffId, (current) => ({ ...current, published })),
      (read) => {
        if (read.kind === 'handoff' && read.error.code === 'public-remote-unconfirmed') {
          updateOpen(handoffId, (current) => ({ ...current, confirmed: false }))
        }
      },
    )
  }

  /**
   * Resumes the interrupted publication of a sent handoff (#350): the same
   * `handoff_publish` the open handoff uses, so the backend's consent and
   * public-remote gates answer; a refusal shows its reason and, for the
   * confirmation, offers it on the row.
   */
  function handleResume(handoffId: string) {
    void run(
      'publishing',
      () => handoffPublish(handoffId),
      (published) => {
        setSentUnconfirmed(null)
        setSentPublished(published)
        updateOpen(handoffId, (current) => ({ ...current, published }))
        setSent((list) =>
          list === null
            ? null
            : {
                ...list,
                handoffs: list.handoffs.map((row) =>
                  row.kind === 'sent' && row.handoffId === published.handoffId
                    ? { ...row, state: published.state, reason: undefined, commit: published.commit }
                    : row,
                ),
              },
        )
      },
      (read) => {
        if (read.kind === 'handoff' && read.error.code === 'public-remote-unconfirmed') setSentUnconfirmed(handoffId)
      },
    )
  }

  function handleConfirmSent(handoffId: string) {
    void run(
      'confirming',
      () => handoffConfirmPublicRemote(handoffId),
      () => setSentUnconfirmed(null),
    )
  }

  /** Cancels `handoffId` (S8); the open handoff closes when it is the one cancelled, and the sent list shows its new state. */
  function handleCancel(handoffId: string, fromList: boolean) {
    void run(
      'cancelling',
      () => handoffCancel(handoffId),
      (result) => {
        if (fromList) setSentCancel(result)
        else setCancelled(result)
        setOpen((current) => (current !== null && current.prepared.preview.handoffId === result.handoffId ? null : current))
        setSent((list) =>
          list === null
            ? null
            : {
                ...list,
                handoffs: list.handoffs.map((sentHandoff) =>
                  sentHandoff.kind === 'sent' && sentHandoff.handoffId === result.handoffId
                    ? { ...sentHandoff, state: result.state, reason: undefined }
                    : sentHandoff,
                ),
              },
        )
      },
    )
  }

  function handleListSent() {
    void run('listing sent handoffs', handoffListSent, (list) => {
      setSent(list)
      setSentCancel(null)
      setSentPublished(null)
      setSentUnconfirmed(null)
    })
  }

  function handleListRemote() {
    void run('listing remote handoffs', handoffListRemote, (list) => {
      setRemoteList(list)
      setCleanups({})
      setStaleDiscards([])
    })
  }

  function handleCleanup(managedRef: string, commit: string) {
    void run(
      'cleaning up',
      () => handoffCleanupStale(managedRef, commit),
      (result) => setCleanups((current) => ({ ...current, [result.managedRef]: result.result })),
    )
  }

  function handleReceivePreview(managedRef: string) {
    void run(
      'previewing',
      () => handoffReceivePreview(managedRef),
      (preview) => {
        setReceived(preview)
        setClaimed(null)
        setWorktree('')
        setResume(null)
        setResumeRow(null)
        setResumeOutcome(null)
        setNotStarted(null)
      },
      () => setReceived(null),
    )
  }

  function handleClaim() {
    if (received === null) return
    const managedRef = received.managedRef
    const path = worktree.trim()
    void run(
      'claiming',
      () => handoffClaim(managedRef, path === '' ? undefined : path),
      (claim) => {
        setClaimed(claim)
        refreshClaimed()
      },
      refreshClaimed,
    )
  }

  /** `row` is the claimed-list row the resume opens from; `null` for the handoff just claimed in this panel. */
  function handleResumePreview(managedRef: string, row: boolean) {
    if (adapterId === null) return
    const target = adapterId
    setResumeOutcome(null)
    setNotStarted(null)
    void run(
      'previewing resume',
      () => handoffResumePrepare(managedRef, target, chosenHost ?? undefined),
      (preview) => {
        setResumeRow(row ? managedRef : null)
        setResume({ preview, target, review: null, closed: false })
      },
    )
  }

  function handleResumeStart(managedRef: string, startAnyway: boolean) {
    if (resume === null || resume.closed || approvalId === null) return
    const current = resume
    setNotStarted(null)
    const request: HandoffResumeRequest = {
      managedRef,
      targetAdapter: current.target,
      prompt: resumePrompt,
      approval: approvalId,
      startAnyway,
    }
    void run(
      'resuming',
      () => startResume(request),
      (answer) => {
        if (answer.settled === 'rejected') {
          const read = handoffFailure(answer.error)
          setFailure(read)
          if (read.kind === 'handoff' && RESUME_CLOSING_CODES.has(read.error.code)) setResume({ ...current, closed: true })
          refreshClaimed()
          return
        }
        if (answer.value.result.kind === 'needs-review') {
          // Nothing changed, spawned or recorded: the user decides.
          setResume({ ...current, review: answer.value })
        } else if (answer.value.result.kind === 'not-started') {
          // No process was made and nothing was recorded: the resume stays open.
          setFailure(handoffFailure(answer.value.result.error))
          setNotStarted(answer.value.workspace?.displayPath ?? current.preview.worktreeDisplayPath)
        } else {
          setResume(null)
          setResumeOutcome({ kind: 'started', start: answer.value, vector: current.preview.vector })
          refreshClaimed()
        }
      },
    )
  }

  function handleResumeCancel(managedRef: string) {
    if (resume === null) return
    void run(
      'cancelling resume',
      () => handoffResumeCancel(managedRef),
      (cancel) => {
        setResume(null)
        setResumeOutcome({ kind: 'cancelled', cancel })
        refreshClaimed()
      },
      (read) => {
        if (read.kind === 'handoff' && RESUME_CLOSING_CODES.has(read.error.code)) setResume({ ...resume, closed: true })
        refreshClaimed()
      },
    )
  }

  function handleReleasePreview(managedRef: string) {
    // Any open preview closes first: a failed one leaves none, so a confirm can only name what was just shown.
    setRelease(null)
    setReleased(null)
    setDiscard(null)
    void run(
      'previewing release',
      () => handoffResumeReleasePreview(managedRef),
      (preview) => setRelease({ managedRef, preview }),
      (read) => {
        if (read.kind === 'handoff' && RELEASE_CLOSING_CODES.has(read.error.code)) refreshClaimed()
      },
    )
  }

  function handleRelease() {
    if (release === null) return
    const { managedRef, preview } = release
    void run(
      'releasing',
      () => handoffResumeRelease(managedRef, preview.worktreeDigest, true),
      (result) => {
        setRelease(null)
        setReleased(result)
        refreshClaimed()
      },
      (read) => {
        if (read.kind === 'handoff' && RELEASE_CLOSING_CODES.has(read.error.code)) {
          setRelease(null)
          refreshClaimed()
        }
      },
    )
  }

  /** Opens the one confirmation, closing any open release preview; nothing is called until it is confirmed. */
  function handleDiscardOpen(handoffId: string) {
    setRelease(null)
    setReleased(null)
    setDiscard(handoffId)
  }

  function handleDiscard() {
    if (discard === null) return
    const handoffId = discard
    void run(
      'discarding',
      () => handoffDiscardUnreadable(handoffId),
      () => {
        setDiscard(null)
        refreshClaimed()
        setRemoteList((list) => (list === null ? list : withoutUnreadable(list, handoffId)))
      },
      (read) => {
        if (read.kind === 'handoff' && read.error.code === 'handoff-not-discardable') {
          setDiscard(null)
          refreshClaimed()
          setStaleDiscards((current) => [...current, handoffId])
        }
      },
    )
  }

  const busy = step !== 'idle'
  const resumeOffered = received !== null && (claimed !== null || received.state === 'claimed')
  const resumePromptBytes = promptByteLength(resumePrompt)
  const resumeNeeds = [...(adapterId === null ? ['an adapter'] : []), ...(runActive ? ['the run to end'] : [])]
  const planUncertain = resume !== null && (resume.preview.condition !== 'unchanged' || resume.review !== null)
  /** What any start from the open preview needs, "Approve and start" and "Start anyway" alike. */
  const startNeeds =
    resume === null
      ? []
      : resume.closed
        ? ['a new preview']
        : [
            ...(approvalId === null ? ['an approval'] : []),
            ...(resumePrompt.trim() === '' ? ['a prompt to resume with'] : []),
            ...(resumePromptBytes > PROMPT_MAX_BYTES ? ['a prompt of 16 KiB or less'] : []),
            // The run takes the picker's adapter for its transport display, so the two must agree.
            ...(adapterId !== resume.target ? [`the adapter set to ${stripControlCharacters(resume.target)}`] : []),
            ...(runActive ? ['the run to end'] : []),
          ]
  const resumeApproveNeeds =
    resume === null || resume.closed ? startNeeds : [...(planUncertain ? ['a worktree with every condition proven'] : []), ...startNeeds]
  const prepareNeeds = [...(adapterId === null ? ['an adapter'] : []), ...(runActive ? ['the run to end'] : [])]
  const remote = open?.prepared.remote
  const shownRemote = remote === undefined ? 'the remote' : stripControlCharacters(remote)
  const approveNeeds =
    open === null || open.approved !== null
      ? []
      : [
          ...(open.prepared.recorded ? [] : ['a built candidate']),
          ...(open.prepared.preview.blocked ? ['every block resolved'] : []),
          ...(open.stale ? ['a new preparation'] : []),
          ...(runActive ? ['the run to end'] : []),
        ]
  const publishNeeds =
    open === null || open.published !== null
      ? []
      : [
          ...(remote === undefined ? ['an upstream remote'] : grantedRemote === remote ? [] : [`consent for ${shownRemote}`]),
          ...(open.confirmed ? [] : ['the public-remote confirmation']),
          ...(runActive ? ['the run to end'] : []),
        ]

  return (
    <section aria-label="Handoff">
      <h3>Hand off work</h3>
      <p>
        Hand this workspace&apos;s changes to another device through the branch&apos;s upstream remote, on a ref of
        their own: your branch, index and history are not touched.
      </p>
      {busy && <p role="status">{step}</p>}
      {failure !== null && (
        <p role="alert">
          <HandoffErrorLine failure={failure} />
        </p>
      )}
      {failure?.kind === 'handoff' && failure.error.code === 'memory-import-pending' && <MemoryReceiveOffer />}

      <button
        type="button"
        onClick={() => prepareWith([], true)}
        disabled={busy || prepareNeeds.length > 0}
        aria-describedby={prepareNeeds.length > 0 ? 'handoff-prepare-needs' : undefined}
      >
        Prepare handoff
      </button>
      {prepareNeeds.length > 0 && <p id="handoff-prepare-needs">{`Prepare needs: ${prepareNeeds.join(', ')}.`}</p>}

      {open !== null && (
        <section aria-label="Handoff preview">
          <PreviewBlock
            prepared={open.prepared}
            selection={open.selection}
            locked={busy || runActive || open.published !== null}
            onToggle={toggle}
          />
          {open.prepared.publishMemoryFirst === true && <MemoryProposal key={open.prepared.preview.handoffId} />}
          {open.prepared.recorded && (
            <>
              <label htmlFor="handoff-task">Task that will travel</label>
              <textarea
                id="handoff-task"
                value={open.task}
                disabled={busy || open.approved !== null || open.published !== null}
                onChange={(event) => {
                  const task = event.target.value
                  updateOpen(open.prepared.preview.handoffId, (current) => ({ ...current, task }))
                }}
              />
              <p>
                It travels with the handoff and is checked for secrets and absolute paths before you can approve. Use
                paths relative to the repository. The agent&apos;s memory does not travel.
              </p>
            </>
          )}
          <button
            type="button"
            onClick={handleApprove}
            disabled={busy || open.approved !== null || approveNeeds.length > 0}
            aria-describedby={approveNeeds.length > 0 ? 'handoff-approve-needs' : undefined}
          >
            Approve handoff
          </button>
          {approveNeeds.length > 0 && <p id="handoff-approve-needs">{`Approve needs: ${approveNeeds.join(', ')}.`}</p>}
          {open.approved !== null && (
            <>
              <p aria-label="Approval">
                {`Approved: handoff ${open.approved.handoffId}, base ${open.approved.base}, tree ${open.approved.tree}, manifest ${open.approved.manifestDigest}`}
              </p>
              {grantedRemote === null && consent === null && (
                <button type="button" onClick={() => void run('checking consent', handoffConsentCheck, applyConsentCheck)} disabled={busy || runActive}>
                  Check remote consent
                </button>
              )}
              <section aria-label="Public remote confirmation">
                <p>{`${shownRemote} may be public: anyone who can read it can read these changes.`}</p>
                {open.confirmed ? (
                  <p>Confirmed for this handoff.</p>
                ) : (
                  <button
                    type="button"
                    onClick={() => handleConfirm(open.prepared.preview.handoffId)}
                    disabled={busy || runActive || open.published !== null}
                  >
                    {`Confirm publishing to ${shownRemote}`}
                  </button>
                )}
              </section>
              <button
                type="button"
                onClick={() => handlePublish(open.prepared.preview.handoffId)}
                disabled={busy || open.published !== null || publishNeeds.length > 0}
                aria-describedby={publishNeeds.length > 0 ? 'handoff-publish-needs' : undefined}
              >
                Publish handoff
              </button>
              {publishNeeds.length > 0 && <p id="handoff-publish-needs">{`Publish needs: ${publishNeeds.join(', ')}.`}</p>}
            </>
          )}
          {open.published !== null && (
            <p aria-label="Published">
              {`Published: ${open.published.managedRef} at commit ${open.published.commit}; state ${open.published.state}.`}
            </p>
          )}
          <button type="button" onClick={() => handleCancel(open.prepared.preview.handoffId, false)} disabled={busy || runActive}>
            Cancel handoff
          </button>
        </section>
      )}
      {cancelled !== null && <CancelledLine cancelled={cancelled} />}

      {consent !== null && <ConsentBlock consent={consent} busy={busy} onGrant={handleGrant} />}
      {grantedRemote !== null && <p>{`Git may reach ${stripControlCharacters(grantedRemote)}: consent granted.`}</p>}

      <button type="button" onClick={handleListSent} disabled={busy}>
        Show sent handoffs
      </button>
      {sent !== null && (
        <section aria-label="Sent handoffs">
          <FactList label="Sent handoff list">
            {sent.handoffs.map((handoff) =>
              handoff.kind === 'unreadable' ? (
                <li key={handoff.handoffId}>{`${handoff.handoffId}: ${UNREADABLE_SENTENCES[handoff.reason]}.`}</li>
              ) : (
                <li key={handoff.handoffId}>
                  {`${handoff.handoffId} (${handoff.agent}, ${formatInstant(handoff.createdUnixSeconds)}${
                    handoff.commit === undefined ? '' : `, commit ${shortCommit(handoff.commit)}`
                  }): ${handoff.state} — ${STATE_SENTENCES[handoff.state]}${
                    handoff.reason === undefined ? '' : `; ${UNCERTAIN_SENTENCES[handoff.reason]} (${handoff.reason})`
                  }`}
                  {handoff.state === 'publication-pending' && (
                    <>
                      <button
                        type="button"
                        aria-label={`Publish again ${handoff.handoffId}`}
                        onClick={() => handleResume(handoff.handoffId)}
                        disabled={busy || runActive}
                      >
                        Publish again
                      </button>
                      {sentUnconfirmed === handoff.handoffId && (
                        <button
                          type="button"
                          aria-label={`Confirm publishing ${handoff.handoffId} to a possibly public remote`}
                          onClick={() => handleConfirmSent(handoff.handoffId)}
                          disabled={busy || runActive}
                        >
                          Confirm public remote
                        </button>
                      )}
                    </>
                  )}
                  {!ENDED.has(handoff.state) && (
                    <button
                      type="button"
                      aria-label={`Cancel ${handoff.handoffId}`}
                      onClick={() => handleCancel(handoff.handoffId, true)}
                      disabled={busy || runActive}
                    >
                      Cancel
                    </button>
                  )}
                </li>
              ),
            )}
          </FactList>
          {sentCancel !== null && <CancelledLine cancelled={sentCancel} />}
          {sentPublished !== null && (
            <p aria-label="Published">
              {`Published: ${sentPublished.managedRef} at commit ${sentPublished.commit}; state ${sentPublished.state}.`}
            </p>
          )}
        </section>
      )}

      <h4>Receive</h4>
      <button type="button" onClick={handleListRemote} disabled={busy}>
        List remote handoffs
      </button>
      {remoteList !== null && (
        <section aria-label="Remote handoffs">
          <p>{`Remote: ${stripControlCharacters(remoteList.remote)}`}</p>
          <FactList label="Remote handoff list">
            {remoteList.handoffs.map((handoff) => {
              const cleanup = cleanups[handoff.managedRef]
              if (handoff.unreadable !== undefined) {
                return (
                  <li key={handoff.managedRef}>
                    {`${handoff.handoffId} (${handoff.agent}, ${formatInstant(handoff.createdUnixSeconds)}, commit ${shortCommit(handoff.commit)}): ${UNREADABLE_SENTENCES[handoff.unreadable]}.`}
                    {/* A read that failed right now may pass later, so the store refuses to set the record aside. */}
                    {handoff.unreadable !== 'store-unavailable' && !staleDiscards.includes(handoff.handoffId) && (
                      <button
                        type="button"
                        aria-label={`Discard ${handoff.handoffId}`}
                        onClick={() => handleDiscardOpen(handoff.handoffId)}
                        disabled={busy}
                      >
                        Discard
                      </button>
                    )}
                  </li>
                )
              }
              return (
                <li key={handoff.managedRef}>
                  {`${handoff.handoffId} (${handoff.agent}, ${formatInstant(handoff.createdUnixSeconds)}, commit ${shortCommit(handoff.commit)})`}
                  {handoff.stale && ': older than 7 days, unclaimed'}
                  {handoff.received !== undefined && `; received here: ${handoff.received}`}
                  {cleanup === 'deleted' && ': deleted from the remote'}
                  {cleanup === 'not-at-expected' && ': not deleted; the ref was gone or had moved'}
                  {cleanup !== 'deleted' && (
                    <button
                      type="button"
                      aria-label={`Preview ${handoff.handoffId}`}
                      onClick={() => handleReceivePreview(handoff.managedRef)}
                      disabled={busy}
                    >
                      Preview
                    </button>
                  )}
                  {handoff.stale && cleanup === undefined && (
                    <button
                      type="button"
                      aria-label={`Clean up ${handoff.handoffId}`}
                      onClick={() => handleCleanup(handoff.managedRef, handoff.commit)}
                      disabled={busy}
                    >
                      Clean up
                    </button>
                  )}
                </li>
              )
            })}
          </FactList>
          {remoteList.unrecognized > 0 && (
            <p>
              {remoteList.unrecognized === 1
                ? '1 ref under the handoff namespace is not a handoff and is not shown.'
                : `${remoteList.unrecognized} refs under the handoff namespace are not handoffs and are not shown.`}
            </p>
          )}
        </section>
      )}

      <section aria-label="Claimed handoffs">
        <h4>Claimed handoffs</h4>
        {claimedFailure !== null && (
          <p aria-label="Claimed handoffs unavailable">
            {'The claimed handoffs could not be listed: '}
            <HandoffErrorLine failure={claimedFailure} />
          </p>
        )}
        {claimedList !== null && (
          <FactList label="Claimed handoff list">
            {claimedList.handoffs.map((entry) =>
              entry.kind === 'interrupted' ? (
                /* A claim stopped before its delete was journaled whose ref the remote still advertises (not deleted by a clean up since) is retried from the remote list. */
                entry.recordedState !== 'uncertain' && remoteList?.handoffs.some((remote) => remote.handoffId === entry.handoffId && cleanups[remote.managedRef] !== 'deleted') ? null : (
                  <InterruptedRow key={entry.handoffId} entry={entry} />
                )
              ) : entry.kind === 'unreadable' ? (
                <li key={entry.handoffId}>
                  {`${entry.handoffId}: ${UNREADABLE_SENTENCES[entry.reason]}.`}
                  {/* A read that failed right now may pass later, so the store refuses to set the record aside. */}
                  {entry.reason !== 'store-unavailable' && (
                    <button
                      type="button"
                      aria-label={`Discard ${entry.handoffId}`}
                      onClick={() => handleDiscardOpen(entry.handoffId)}
                      disabled={busy}
                    >
                      Discard
                    </button>
                  )}
                </li>
              ) : (
                <li key={entry.handoffId}>
                  {`${entry.handoffId} (${entry.agent}, ${formatInstant(entry.createdUnixSeconds)}, worktree `}
                  <PlainTextLine text={entry.worktreeDisplayPath} />
                  {`): ${claimedSentence(entry)}`}
                  {lacksVector(entry) && <ResumeUnavailable />}
                  {canResumeClaimed(entry) && (
                    <button
                      type="button"
                      aria-label={`Resume ${entry.handoffId} with ${adapterId === null ? 'an adapter' : stripControlCharacters(adapterId)}`}
                      onClick={() => handleResumePreview(entry.managedRef, true)}
                      disabled={busy || resumeNeeds.length > 0}
                    >
                      {adapterId === null ? 'Resume with an adapter' : `Resume with ${stripControlCharacters(adapterId)}`}
                    </button>
                  )}
                  {canReleaseClaimed(entry) && (
                    <button
                      type="button"
                      aria-label={`Release resume ${entry.handoffId}`}
                      onClick={() => handleReleasePreview(entry.managedRef)}
                      disabled={busy || runActive}
                    >
                      Release resume
                    </button>
                  )}
                </li>
              ),
            )}
          </FactList>
        )}
        {!busy && resumeNeeds.length > 0 && claimedList !== null && claimedList.handoffs.some(canResumeClaimed) && (
          <p>{`Resume needs: ${resumeNeeds.join(', ')}.`}</p>
        )}
        {!busy && runActive && claimedList !== null && claimedList.handoffs.some(canReleaseClaimed) && (
          <p>Release needs: the run to end.</p>
        )}
        {released !== null && (
          <p aria-label="Released">
            {`Released ${released.handoffId}: the earlier ${released.previous} result stays in the record, and the resume can be started again with its normal approval.`}
          </p>
        )}
        {discard !== null && (
          <section aria-label="Discard unreadable handoff">
            <p aria-label="Discard warning">
              {`Discard ${discard}? Its record is moved aside to the discarded/ folder in the app data, where it can be recovered by hand. The worktree and the Git ref are not touched.`}
            </p>
            <button type="button" onClick={handleDiscard} disabled={busy}>
              {`Confirm discard of ${discard}`}
            </button>
            <button type="button" onClick={() => setDiscard(null)} disabled={busy}>
              Keep it
            </button>
          </section>
        )}
        {release !== null && (
          <section aria-label="Release resume preview">
            <p aria-label="Release worktree">
              {'Worktree: '}
              <PlainTextLine text={release.preview.worktreeDisplayPath} />
              {`, at commit ${shortCommit(release.preview.head)}, ${release.preview.changed ? 'with changes' : 'with no changes'}.`}
            </p>
            <p aria-label="Release warning">
              Omnifrons cannot prove that no agent from an earlier session is still running in this worktree. Releasing
              records the release, keeps the earlier uncertain result in the record, and allows a new resume with its
              normal approval.
            </p>
            <button type="button" onClick={handleRelease} disabled={busy || runActive}>
              {`Confirm release of ${release.preview.handoffId}`}
            </button>
            <button type="button" onClick={() => setRelease(null)} disabled={busy}>
              Keep it uncertain
            </button>
          </section>
        )}
        {resumeRow !== null && resume !== null && (
          <ResumeBlock
            resumable
            showPreview={false}
            adapterId={adapterId}
            busy={busy}
            resumeNeeds={resumeNeeds}
            resume={resume}
            notStarted={notStarted}
            prompt={resumePrompt}
            promptBytes={resumePromptBytes}
            approveNeeds={resumeApproveNeeds}
            startNeeds={startNeeds}
            planUncertain={planUncertain}
            onPreview={() => handleResumePreview(resumeRow, true)}
            onPrompt={setResumePrompt}
            onStart={(startAnyway) => handleResumeStart(resumeRow, startAnyway)}
            onCancel={() => handleResumeCancel(resumeRow)}
          />
        )}
      </section>

      {received !== null && (
        <section aria-label="Received handoff">
          <ReceivedBlock received={received} />
          <label htmlFor="handoff-worktree">Worktree path (optional)</label>
          <input
            id="handoff-worktree"
            type="text"
            value={worktree}
            onChange={(event) => setWorktree(event.target.value)}
            aria-describedby="handoff-worktree-help"
          />
          <p id="handoff-worktree-help">Leave it empty to create the worktree next to the repository.</p>
          <button type="button" onClick={handleClaim} disabled={busy || ENDED.has(received.state) || claimed !== null}>
            Claim handoff
          </button>
          {claimed !== null && (
            <p aria-label="Claimed">
              {`Claimed: work continues in the new worktree at ${stripControlCharacters(claimed.worktreeDisplayPath)}; state ${claimed.state}.`}
            </p>
          )}
          {resumeOffered && (
            <ResumeBlock
              resumable={received.vector !== null}
              adapterId={adapterId}
              busy={busy}
              resumeNeeds={resumeNeeds}
              resume={resumeRow === null ? resume : null}
              notStarted={notStarted}
              prompt={resumePrompt}
              promptBytes={resumePromptBytes}
              approveNeeds={resumeApproveNeeds}
              startNeeds={startNeeds}
              planUncertain={planUncertain}
              onPreview={() => handleResumePreview(received.managedRef, false)}
              onPrompt={setResumePrompt}
              onStart={(startAnyway) => handleResumeStart(received.managedRef, startAnyway)}
              onCancel={() => handleResumeCancel(received.managedRef)}
            />
          )}
        </section>
      )}
      {resumeOutcome !== null && <ResumeOutcomeBlock outcome={resumeOutcome} />}
    </section>
  )
}

/** The startup brief the target receives, as plain text one line at a time: collapsed, never read as markup. */
function BriefLines({ brief }: { brief: string }) {
  return (
    <details>
      <summary>Startup brief</summary>
      {brief.split('\n').map((line, index) => (
        <p key={index}>
          <PlainTextLine text={line} />
        </p>
      ))}
    </details>
  )
}

const CONDITION_SENTENCES: Record<HandoffResumePrepare['condition'], string> = {
  unchanged: 'unchanged since the claim; the resume is ready.',
  moved: 'no longer at the handoff commit; the resume is uncertain.',
  changed: 'changed since the claim; the resume is uncertain.',
}

interface ResumeBlockProps {
  /** The received handoff carries a state vector (envelope 1.1). */
  resumable: boolean
  /** Show the "Resume with" button: a claimed-list row has its own. */
  showPreview?: boolean
  adapterId: string | null
  busy: boolean
  resumeNeeds: string[]
  resume: OpenResume | null
  notStarted: string | null
  prompt: string
  promptBytes: number
  approveNeeds: string[]
  startNeeds: string[]
  planUncertain: boolean
  onPreview: () => void
  onPrompt: (prompt: string) => void
  onStart: (startAnyway: boolean) => void
  onCancel: () => void
}

/**
 * Resuming a claimed handoff (S3): the user picks the adapter above, reads
 * the startup brief (which says the memory did not travel, S2) and the
 * warning that approving makes the claimed worktree the active workspace,
 * writes the prompt and approves. Nothing starts before that click; an
 * uncertain plan starts only with "Start anyway (uncertain)".
 */
function ResumeBlock({
  resumable,
  showPreview = true,
  adapterId,
  busy,
  resumeNeeds,
  resume,
  notStarted,
  prompt,
  promptBytes,
  approveNeeds,
  startNeeds,
  planUncertain,
  onPreview,
  onPrompt,
  onStart,
  onCancel,
}: ResumeBlockProps) {
  if (!resumable) {
    return <ResumeUnavailable />
  }
  const tooLarge = promptBytes > PROMPT_MAX_BYTES
  return (
    <>
      <h4>Resume</h4>
      {showPreview && (
        <>
          <button type="button" onClick={onPreview} disabled={busy || resumeNeeds.length > 0}>
            {adapterId === null ? 'Resume with an adapter' : `Resume with ${stripControlCharacters(adapterId)}`}
          </button>
          {!busy && resumeNeeds.length > 0 && <p>{`Resume needs: ${resumeNeeds.join(', ')}.`}</p>}
        </>
      )}
      {resume !== null && (
        <section aria-label="Resume preview">
          <p>
            {`Resume ${resume.preview.handoffId} with `}
            <PlainTextLine text={resume.target} />
            {': the target starts in the claimed worktree.'}
          </p>
          <p aria-label="Workspace change">
            {'Approving makes the claimed worktree the active workspace: '}
            <PlainTextLine text={resume.preview.worktreeDisplayPath} />
            {'. The current workspace stops being active.'}
          </p>
          <p aria-label="Resume memory">{memorySentence(resume.preview.vector, 'did')}</p>
          <p aria-label="Resume target check">
            {'Target check: '}
            <PlainTextLine text={resume.preview.switchCheck.line} />
          </p>
          <p aria-label="Resume state">{`Worktree: ${CONDITION_SENTENCES[resume.preview.condition]}`}</p>
          <BriefLines brief={resume.preview.brief} />
          {resume.review !== null && (
            <section aria-label="Resume review">
              <p>
                {`Not started: the claimed worktree ${resume.review.condition === 'moved' ? 'moved off the handoff commit' : 'changed since the claim'}, so the resume is uncertain.`}
              </p>
            </section>
          )}
          {notStarted !== null && (
            <p aria-label="Resume not started">
              {'Not started: no process was made and nothing was recorded. The claimed worktree is now the active workspace ('}
              <PlainTextLine text={notStarted} />
              {'); try again.'}
            </p>
          )}
          <label htmlFor="handoff-resume-prompt">Prompt to resume with</label>
          <textarea
            id="handoff-resume-prompt"
            value={prompt}
            onChange={(event) => onPrompt(event.target.value)}
            aria-invalid={tooLarge}
          />
          {tooLarge && <p>{`Prompt exceeds the 16 KiB size limit (${promptBytes} bytes); shorten it.`}</p>}
          <button type="button" onClick={() => onStart(false)} disabled={busy || approveNeeds.length > 0}>
            Approve and start
          </button>
          {planUncertain && !resume.closed && (
            <button type="button" onClick={() => onStart(true)} disabled={busy || startNeeds.length > 0}>
              Start anyway (uncertain)
            </button>
          )}
          <button type="button" onClick={onCancel} disabled={busy}>
            Cancel resume
          </button>
          {!busy && approveNeeds.length > 0 && <p>{`Approve needs: ${approveNeeds.join(', ')}.`}</p>}
          {planUncertain && !busy && startNeeds.length > 0 && !resume.closed && (
            <p>{`Start anyway needs: ${startNeeds.join(', ')}.`}</p>
          )}
        </section>
      )}
    </>
  )
}

/** How the last resume ended: its outcome token, never read as resumed unless it is `claimed` (S3). */
function ResumeOutcomeBlock({ outcome }: { outcome: ResumeOutcome }) {
  if (outcome.kind === 'cancelled') {
    return (
      <section aria-label="Resume outcome">
        <p aria-label="Outcome">
          Outcome: <strong>{outcome.cancel.outcome}</strong> — the resume was cancelled; nothing was started.
        </p>
      </section>
    )
  }
  const { start } = outcome
  const { result } = start
  if (result.kind === 'needs-review' || result.kind === 'not-started') return null
  const sentence =
    result.kind === 'spawn-failed'
      ? 'the target did not start: it needs review.'
      : result.outcome === 'claimed'
        ? 'the target started in the claimed worktree, which is now the active workspace.'
        : 'the target started, but not every condition was proven: it needs review.'
  return (
    <section aria-label="Resume outcome">
      <p aria-label="Outcome">
        Outcome: <strong>{result.outcome}</strong> — {sentence}
      </p>
      {result.kind === 'spawn-failed' && (
        <p role="alert">
          <HandoffErrorLine failure={handoffFailure(result.error)} />
        </p>
      )}
      {start.workspace !== null && (
        <p aria-label="Active workspace">
          {'Active workspace: '}
          <PlainTextLine text={start.workspace.displayPath} />
        </p>
      )}
      <p aria-label="Resume memory">{memorySentence(outcome.vector, 'did')}</p>
      <BriefLines brief={start.brief} />
    </section>
  )
}

/** What a cancel did with each ref (S8). */
function CancelledLine({ cancelled }: { cancelled: HandoffCancel }) {
  return (
    <p aria-label="Cancelled">
      {`Cancelled ${cancelled.handoffId}: local ref ${cancelled.localRef}, remote ref ${cancelled.remoteRef}; state ${cancelled.state}.`}
    </p>
  )
}

export default HandoffSection

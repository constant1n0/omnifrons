import { useEffect, useRef, useState, type ReactNode } from 'react'

import { stripControlCharacters } from './controlCharacters'
import { DefinitionErrorLine, type DefinitionSectionError } from './DefinitionErrorLine'
import { PlainTextLine } from './PlainTextLine'
import { PROMPT_MAX_BYTES, promptByteLength } from './promptLimits'
import {
  isShellError,
  switchCancel,
  switchListPending,
  switchPrepare,
  type ApprovalId,
  type DefinitionSwitchCheck,
  type ShellError,
  type ShellErrorCode,
  type SwitchCancel,
  type SwitchConsistency,
  type SwitchInventoryGap,
  type SwitchOutcome,
  type SwitchPendingRow,
  type SwitchPrepare,
  type SwitchReason,
  type SwitchRestart,
  type SwitchRestartResult,
} from './ipc/harness'

/** One restart of an open switch, as the panel's launch steps run it. */
export interface SwitchRestartRequest {
  checkpointId: string
  /** The adapter the checkpoint was prepared for: the run's adapter once it starts. */
  targetAdapter: string
  /** The prompt to continue with; the shell puts the startup brief ahead of it. */
  prompt: string
  approval: ApprovalId
  /** Start an `uncertain` plan anyway; the outcome is then never `claimed`. */
  startAnyway: boolean
}

/** What a restart settled to: the shell's answer, or the call's rejection. */
export type SwitchRestartAnswer =
  | { settled: 'answered'; value: SwitchRestart }
  | { settled: 'rejected'; error: unknown }

interface SwitchSectionProps {
  /** The adapter picker's selection: the switch's target. */
  targetAdapterId: string | null
  /** The host picked in the switch-check line for a target bound to none, or `null`. */
  chosenHost: string | null
  /** The approval picker's launchable selection, the one Start would use. */
  approvalId: ApprovalId | null
  /** A run is live on the panel: Prepare stops it first, and no restart may start beside it. */
  runLive: boolean
  /** A launch is in flight on the panel (a Start's or a restart's). */
  launching: boolean
  /** Told when a prepare starts and ends, so the panel holds Start and the workspace pick meanwhile. */
  onPreparingChange: (preparing: boolean) => void
  /**
   * Runs `switchRestart` through the panel's own launch steps, so a target
   * the shell starts is the panel's run like any Start's: its transcript,
   * badge, Stop and candidates. It never rejects.
   */
  restart: (request: SwitchRestartRequest) => Promise<SwitchRestartAnswer>
}

/**
 * What the open switch shows of its checkpoint. A prepare answers all of it;
 * a row resumed from the pending list carries only the id, the state and the
 * reasons, so the sealed switch check, the brief size and the inventory gap
 * are absent, and nothing renders or counts on them.
 */
type OpenCheckpoint = Pick<SwitchPrepare, 'checkpointId' | 'state' | 'reasons'> &
  Partial<Pick<SwitchPrepare, 'switchCheck' | 'briefBytes' | 'inventoryGap'>>

/** The checkpoint a switch step can still restart or cancel: one `switchPrepare` sealed, or a pending row resumed. */
interface OpenSwitch {
  checkpoint: OpenCheckpoint
  /** Where the checkpoint came from: a prepare of this panel, or a row of the pending list. */
  origin: 'prepared' | 'listed'
  target: string
  /** A run was live when Prepare was clicked, so the shell stopped it first. */
  stoppedRun: boolean
  /** The last restart answer that spawned nothing because the plan is uncertain. */
  review: SwitchRestart | null
  /** The checkpoint is gone, unreadable or failed its integrity check: nothing may start from it. */
  closed: boolean
}

/**
 * A restart that concluded the switch: the target was spawned, or its
 * spawn failed. A plan held for review (`needs-review`) never concludes
 * one: it stays open for the user to decide.
 */
interface ConcludedRestart extends SwitchRestart {
  result: Exclude<SwitchRestartResult, { kind: 'needs-review' }>
}

/** How the last switch ended. */
type Concluded =
  | { kind: 'restarted'; restart: ConcludedRestart }
  /** `listed` names a checkpoint cancelled from the pending list, which may not be the open switch. */
  | { kind: 'cancelled'; cancel: SwitchCancel; listed?: string }

type Step = 'idle' | 'preparing' | 'restarting' | 'cancelling'

/** A plain sentence for each code a switch step can return; any other code shows the shell's own message. */
const ERROR_SENTENCES: Partial<Record<ShellErrorCode, string>> = {
  'run-active': 'Another run or switch step is in progress. Wait for it to end, then try again.',
  'no-run-to-switch': 'There is no run to switch from in this workspace. Start a run first.',
  'checkpoint-unknown': 'This checkpoint is no longer stored. Prepare the switch again.',
  'checkpoint-store-unavailable': 'The checkpoint store could not be read or written. Try again.',
  'checkpoint-unverified': 'This checkpoint failed its integrity check. Do not start from it: it needs human review.',
  'checkpoint-malformed': 'This checkpoint cannot be read by this version. Prepare the switch again.',
  'project-mismatch': 'The active workspace is not the project this checkpoint was taken in.',
  'inventory-unavailable':
    'The workspace could not be inventoried. Check that the folder is readable, then try again.',
  'prompt-too-large': 'The startup brief and your prompt together exceed 16 KiB. Write a shorter prompt.',
}

/**
 * After these, the open checkpoint can no longer be started from: it is
 * gone, unreadable, unverified, or its switch already came to an outcome.
 */
const CLOSING_CODES: ReadonlySet<ShellErrorCode> = new Set([
  'checkpoint-unknown',
  'checkpoint-unverified',
  'checkpoint-malformed',
  'checkpoint-concluded',
])

const REASON_SENTENCES: Record<SwitchReason, string> = {
  'run-not-terminal': "The outgoing run's end could not be confirmed.",
  'descendants-unproven': 'Processes the outgoing run started may still be running.',
  'inventory-incomplete': 'The workspace was too large to inventory in full, so changes cannot be ruled out.',
  'workspace-changed': 'The workspace changed after the checkpoint was taken.',
  'previously-started':
    'A restart of this checkpoint may already have started its target, so another start could run it twice.',
}

/**
 * What follows "The workspace inventory is incomplete: " for `gap`, its
 * path as code, or `undefined` for a kind this version does not know,
 * which keeps the reason's own sentence. A name that cannot be shown
 * comes with its directory's path, or none for the top of the workspace.
 */
function gapCause(gap: SwitchInventoryGap): ReactNode {
  const path =
    gap.path === undefined ? undefined : (
      <code>
        <PlainTextLine text={gap.path} />
      </code>
    )
  switch (gap.kind) {
    case 'directory-unreadable':
      return path === undefined ? (
        'the top of the workspace could not be read in full.'
      ) : (
        <>the directory {path} could not be read.</>
      )
    case 'entry-unreadable':
      return path === undefined ? 'an entry could not be read.' : <>{path} could not be read.</>
    case 'name-not-utf8':
      return (
        <>
          a name {path === undefined ? 'at the top of the workspace' : <>in the directory {path}</>} is not valid
          UTF-8, so it cannot be shown.
        </>
      )
    case 'name-refused':
      return (
        <>
          a name {path === undefined ? 'at the top of the workspace' : <>in the directory {path}</>} is not a valid
          workspace path, so it is not shown.
        </>
      )
    case 'entry-cap-reached':
      return 'the workspace holds more files than one inventory lists.'
    case 'byte-budget-reached':
      return "the workspace's files hold more bytes than one inventory reads."
    case 'examined-bound-reached':
      return 'the workspace holds more names than one inventory examines.'
    default:
      return unknownGapKind(gap.kind)
  }
}

/** The default arm of {@link gapCause}: a new kind fails typecheck, and one from a newer shell keeps today's text. */
function unknownGapKind(kind: never): undefined {
  void kind
  return undefined
}

/** When a pending checkpoint was taken, in UTC to the minute, so the line reads the same everywhere. */
function formatTaken(unixSeconds: number): string {
  return `${new Date(unixSeconds * 1000).toISOString().slice(0, 16).replace('T', ' ')} UTC`
}

function toError(error: unknown): DefinitionSectionError {
  return isShellError(error) ? error : 'unexpected'
}

/**
 * The plain sentence for `error`, or `undefined` to show the shell's own
 * message. A concluded switch names the outcome it already came to, and
 * only when the shell sent one.
 */
function errorSentence(error: ShellError): string | undefined {
  if (error.code === 'checkpoint-concluded') {
    const outcome = error.detail === undefined ? '' : ` (${stripControlCharacters(error.detail.outcome)})`
    return `This switch already ended${outcome}. Prepare a new switch to continue.`
  }
  return ERROR_SENTENCES[error.code]
}

function formatConsistency(consistency: SwitchConsistency): string {
  switch (consistency.kind) {
    case 'consistent':
      return 'Workspace: unchanged since the checkpoint.'
    case 'changed':
      return `Workspace: changed since the checkpoint (${consistency.added} added, ${consistency.removed} removed, ${consistency.modified} modified).`
    default:
      return 'Workspace: consistency could not be proven.'
  }
}

/** What a restart result or outcome this version does not know reads as: never switched. */
const NOT_CARRIED_THROUGH = 'the switch was not carried through.'

/**
 * The default arm of an exhaustive switch over a wire union: `token` is
 * `never` there, so a new variant fails typecheck, while a token from a
 * newer shell still reads as not carried through rather than as a claim.
 */
function unknownToken(token: never): string {
  void token
  return NOT_CARRIED_THROUGH
}

/** The sentence after a restart's outcome token. `claimed` is the only one that reads as switched (S6). */
function outcomeSentence(result: ConcludedRestart['result']): string {
  switch (result.kind) {
    case 'spawn-failed':
      return 'the new run could not start.'
    case 'started':
      return startedSentence(result.outcome)
    default:
      return unknownToken(result)
  }
}

/**
 * The sentence after a cancel's outcome token. `aborted` says nothing was
 * started; `uncertain` is a cancel of a switch whose target an interrupted
 * restart may already have spawned, so it never says nothing started.
 */
function cancelSentence(outcome: SwitchOutcome): string {
  switch (outcome) {
    case 'aborted':
      return 'the switch was cancelled; nothing was started.'
    case 'uncertain':
      return 'the switch was cancelled, but an earlier restart may already have started its target. Review the workspace before relying on it.'
    case 'claimed':
      // The shell never records `claimed` for a cancel.
      return NOT_CARRIED_THROUGH
    default:
      return unknownToken(outcome)
  }
}

/** The sentence for a spawned target, by the outcome the shell recorded for it. */
function startedSentence(outcome: SwitchOutcome): string {
  switch (outcome) {
    case 'claimed':
      return 'switched. The new run continues from the checkpoint.'
    case 'uncertain':
      return 'the new run started, but the handoff is not proven. Review the workspace before relying on it.'
    case 'aborted':
      // The shell records `aborted` only for a cancel, never for a target
      // it spawned.
      return NOT_CARRIED_THROUGH
    default:
      return unknownToken(outcome)
  }
}

/** A switch step's error: the code, then its plain sentence, or the shell's own message for any other code. */
function SwitchErrorLine({ error }: { error: DefinitionSectionError }) {
  const sentence = error === 'unexpected' ? undefined : errorSentence(error)
  if (error === 'unexpected' || sentence === undefined) return <DefinitionErrorLine error={error} />
  return (
    <>
      <strong>{error.code}</strong>
      {': '}
      {sentence}
    </>
  )
}

/**
 * Each reason token in `<strong>`, as the panel shows every other state
 * token, with its sentence; `inventory-incomplete` names `inventoryGap`'s
 * cause instead when the shell sent one this version knows.
 */
function ReasonList({ reasons, inventoryGap }: { reasons: SwitchReason[]; inventoryGap?: SwitchInventoryGap }) {
  if (reasons.length === 0) return null
  const cause = inventoryGap === undefined ? undefined : gapCause(inventoryGap)
  return (
    <ul aria-label="Uncertain reasons">
      {reasons.map((reason, index) => (
        <li key={`${index}-${reason}`}>
          <strong>
            <PlainTextLine text={reason} />
          </strong>
          {': '}
          {reason === 'inventory-incomplete' && cause !== undefined ? (
            <>The workspace inventory is incomplete: {cause}</>
          ) : (
            (REASON_SENTENCES[reason] ?? 'no description for this reason')
          )}
        </li>
      ))}
    </ul>
  )
}

/**
 * The switch check the checkpoint sealed, in `SwitchCheckLine`'s own
 * format. Not `SwitchCheckLine` itself: that component asks the shell for
 * the live check, while the preview must show the verdict the checkpoint
 * carries. The reference is shown whole, since the resumed run must carry
 * the same digest (VP-S29).
 */
function SealedCheck({ check }: { check: DefinitionSwitchCheck }) {
  const { verdict, reference } = check
  return (
    <>
      <p aria-label="Checkpoint switch check">
        <strong>{verdict.kind}</strong>
        {': '}
        <PlainTextLine text={verdict.line} />
        {'claim' in verdict && (
          <>
            {' '}
            <PlainTextLine
              text={`claim: ${verdict.claim.source} (accessed ${verdict.claim.accessed}, ${verdict.claim.status})`}
            />
          </>
        )}
      </p>
      <p aria-label="Definition reference">
        {reference === null ? (
          'definition: none at the workspace root'
        ) : (
          <PlainTextLine text={`definition ${reference.path}, sha256 ${reference.digest}`} />
        )}
      </p>
    </>
  )
}

function ConsistencyLine({ consistency }: { consistency: SwitchConsistency }) {
  return <p aria-label="Workspace consistency">{formatConsistency(consistency)}</p>
}

/** The brief exactly as the target receives it, collapsed and labelled untrusted: the brief capture (VP-S29). */
function BriefBlock({ brief }: { brief: string }) {
  return (
    <details>
      <summary>Untrusted startup brief</summary>
      <div aria-label="Startup brief">
        {brief.split(/\r?\n/).map((line, index) => (
          // An index key is sound: the lines are replaced whole and never reordered.
          <p key={index}>
            <PlainTextLine text={line} />
          </p>
        ))}
      </div>
    </details>
  )
}

/**
 * The pending switches (checkpoints with no outcome yet), each with its
 * actions. A readable row can be resumed, which makes it the open switch,
 * or cancelled; an unreadable one can only be cancelled, because nothing may
 * start from a checkpoint that cannot be verified. A row is cancellable
 * only when the shell says so: one whose outcome or started mark could not
 * be read is not, since a cancel reads those first and fails the same way,
 * so it offers only to read the list again. A store-unavailable row always
 * offers that Retry; one whose text alone could not be loaded also keeps
 * Cancel, which never reads the text. No path is shown.
 */
function PendingList({
  rows,
  actionsDisabled,
  resumeNeeds,
  onResume,
  onCancel,
  onRetry,
}: {
  rows: SwitchPendingRow[]
  actionsDisabled: boolean
  /** Why no row can be resumed right now; empty when one can. */
  resumeNeeds: string[]
  onResume: (row: Extract<SwitchPendingRow, { kind: 'readable' }>) => void
  onCancel: (checkpointId: string) => void
  /** Reads the list again. */
  onRetry: () => void
}) {
  return (
    <>
      <p>Pending switches: these checkpoints have no outcome yet.</p>
      <ul aria-label="Pending switches">
        {rows.map((row) => {
          const id = stripControlCharacters(row.checkpointId)
          return (
            <li key={row.checkpointId}>
              {row.kind === 'readable' ? (
                <>
                  Taken {formatTaken(row.createdUnixSeconds)}: <PlainTextLine text={row.outgoingAdapter} /> to{' '}
                  <PlainTextLine text={row.targetAdapter} />, <strong>{row.state}</strong>
                  {row.reasons.length > 0 && (
                    <>
                      {' ('}
                      <PlainTextLine text={row.reasons.join(', ')} />
                      {')'}
                    </>
                  )}
                  .
                  {row.started &&
                    ' An earlier restart was interrupted: its target may already have started, so a restart can only be uncertain.'}{' '}
                  <button
                    type="button"
                    aria-label={`Resume switch ${id}`}
                    aria-describedby={!actionsDisabled && resumeNeeds.length > 0 ? 'agent-switch-resume-needs' : undefined}
                    disabled={actionsDisabled || resumeNeeds.length > 0}
                    onClick={() => onResume(row)}
                  >
                    Resume
                  </button>
                </>
              ) : (
                <>
                  <code>
                    <PlainTextLine text={row.checkpointId} />
                  </code>
                  {': '}
                  <strong>
                    <PlainTextLine text={row.code} />
                  </strong>
                  {': '}
                  {ERROR_SENTENCES[row.code] ?? 'this checkpoint could not be read.'}{' '}
                </>
              )}
              {row.kind === 'readable' || row.cancellable ? (
                <button
                  type="button"
                  aria-label={`Cancel pending switch ${id}`}
                  disabled={actionsDisabled}
                  onClick={() => onCancel(row.checkpointId)}
                >
                  Cancel
                </button>
              ) : null}
              {row.kind === 'unreadable' && row.code === 'checkpoint-store-unavailable' && (
                <>
                  {' '}
                  <button
                    type="button"
                    aria-label={`Retry listing pending switches for ${id}`}
                    disabled={actionsDisabled}
                    onClick={onRetry}
                  >
                    Retry
                  </button>
                </>
              )}
            </li>
          )
        })}
      </ul>
      {!actionsDisabled && resumeNeeds.length > 0 && (
        <p id="agent-switch-resume-needs">{`Resume needs: ${resumeNeeds.join(', ')}.`}</p>
      )}
    </>
  )
}

/** How the last switch ended: its outcome token, never read as switched unless it is `claimed` (S6). */
function OutcomeView({ concluded }: { concluded: Concluded }) {
  if (concluded.kind === 'cancelled') {
    return (
      <section aria-label="Switch outcome">
        {concluded.listed !== undefined && (
          <p aria-label="Cancelled checkpoint">{`Cancelled from the pending list: ${concluded.listed}`}</p>
        )}
        <p aria-label="Outcome">
          Outcome: <strong>{concluded.cancel.outcome}</strong> — {cancelSentence(concluded.cancel.outcome)}
        </p>
      </section>
    )
  }
  const { restart } = concluded
  return (
    <section aria-label="Switch outcome">
      <p aria-label="Outcome">
        Outcome: <strong>{restart.result.outcome}</strong> — {outcomeSentence(restart.result)}
      </p>
      {restart.result.kind === 'spawn-failed' && (
        <p role="alert">
          <DefinitionErrorLine error={restart.result.error} />
        </p>
      )}
      <ReasonList reasons={restart.reasons} />
      <ConsistencyLine consistency={restart.consistency} />
      <BriefBlock brief={restart.brief} />
    </section>
  )
}

/**
 * The same-device model switch (checkpoint-and-restart switching, S2 and
 * S6): "Prepare switch" asks the shell to stop a live run, inventory the
 * workspace and seal a checkpoint for the adapter picked above; the
 * preview states the checkpoint, the sealed switch check and the
 * definition reference; "Restart" continues with the user's prompt under
 * the approval picked above. An uncertain plan never starts unless the
 * user chooses "Start anyway (uncertain)", and an `uncertain` outcome is
 * never shown as switched.
 */
export function SwitchSection({
  targetAdapterId,
  chosenHost,
  approvalId,
  runLive,
  launching,
  onPreparingChange,
  restart,
}: SwitchSectionProps) {
  const [step, setStep] = useState<Step>('idle')
  const [open, setOpen] = useState<OpenSwitch | null>(null)
  const [concluded, setConcluded] = useState<Concluded | null>(null)
  const [error, setError] = useState<DefinitionSectionError | null>(null)
  const [continuePrompt, setContinuePrompt] = useState('')
  /** The switches with no outcome yet, read from the store: they outlive the panel, so a resume is offered after a restart. */
  const [pending, setPending] = useState<SwitchPendingRow[]>([])
  /** The last listing's failure, or `null`: it only marks the list and never blocks a prepare. */
  const [pendingFailure, setPendingFailure] = useState<DefinitionSectionError | null>(null)

  /** One switch step at a time, readable in the tick a second click lands in. */
  const busyRef = useRef(false)
  const mountedRef = useRef(true)
  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
    }
  }, [])

  /** The last pending-list read that was asked for: an older answer never replaces a newer one. */
  const pendingReadRef = useRef(0)

  /** Reads the pending list again, quietly: it is not a step, so a failure only marks the list. */
  function refreshPending() {
    const read = ++pendingReadRef.current
    /** A failed listing leaves no rows: the ones read before it may be concluded, so none stays actionable. */
    const failPending = (failure: DefinitionSectionError) => {
      setPending([])
      setPendingFailure(failure)
    }
    switchListPending().then(
      (list) => {
        if (!mountedRef.current || read !== pendingReadRef.current) return
        // An answer that is not a listing is a failed listing, not an empty one.
        const rows: unknown = (list as { switches?: unknown } | null)?.switches
        if (!Array.isArray(rows)) {
          failPending('unexpected')
          return
        }
        setPending(rows as SwitchPendingRow[])
        setPendingFailure(null)
      },
      (listError: unknown) => {
        if (!mountedRef.current || read !== pendingReadRef.current) return
        failPending(toError(listError))
      },
    )
  }

  useEffect(() => {
    refreshPending()
    // The list is read when the section mounts; every later read follows a conclusion or a Retry.
  }, [])

  /**
   * After a refused step: a closing code means the checkpoint is gone or
   * concluded, so the list must stop offering it. Returns whether it did.
   */
  function refreshOnClosing(failure: DefinitionSectionError): boolean {
    if (failure === 'unexpected' || !CLOSING_CODES.has(failure.code)) return false
    refreshPending()
    return true
  }

  /** The error a refused step returned; a closing code also closes the open checkpoint for starting. */
  function refuse(failure: DefinitionSectionError, current: OpenSwitch | null) {
    setError(failure)
    if (current !== null && refreshOnClosing(failure)) setOpen({ ...current, closed: true })
  }

  async function handlePrepare() {
    if (busyRef.current || targetAdapterId === null) return
    busyRef.current = true
    const target = targetAdapterId
    const host = chosenHost
    const stoppedRun = runLive
    setStep('preparing')
    setError(null)
    setConcluded(null)
    setOpen(null)
    onPreparingChange(true)
    try {
      const prepared = await switchPrepare(target, host ?? undefined)
      if (!mountedRef.current) return
      setOpen({ checkpoint: prepared, origin: 'prepared', target, stoppedRun, review: null, closed: false })
    } catch (prepareError: unknown) {
      if (!mountedRef.current) return
      setError(toError(prepareError))
    } finally {
      busyRef.current = false
      // Whatever became of this instance: the panel must not stay held.
      onPreparingChange(false)
      if (mountedRef.current) setStep('idle')
    }
  }

  async function handleRestart(startAnyway: boolean) {
    if (busyRef.current || open === null || open.closed || approvalId === null) return
    busyRef.current = true
    const current = open
    setStep('restarting')
    setError(null)
    try {
      const answer = await restart({
        checkpointId: current.checkpoint.checkpointId,
        targetAdapter: current.target,
        prompt: continuePrompt,
        approval: approvalId,
        startAnyway,
      })
      if (!mountedRef.current) return
      if (answer.settled === 'rejected') {
        refuse(toError(answer.error), current)
      } else {
        const { result } = answer.value
        if (result.kind === 'needs-review') {
          // Nothing was spawned and no outcome recorded: the user decides.
          setOpen({ ...current, review: answer.value })
        } else {
          setOpen(null)
          setConcluded({ kind: 'restarted', restart: { ...answer.value, result } })
          refreshPending()
        }
      }
    } finally {
      busyRef.current = false
      if (mountedRef.current) setStep('idle')
    }
  }

  async function handleCancel() {
    if (busyRef.current || open === null) return
    busyRef.current = true
    const current = open
    setStep('cancelling')
    setError(null)
    try {
      const cancel = await switchCancel(current.checkpoint.checkpointId)
      if (!mountedRef.current) return
      setOpen(null)
      setConcluded({ kind: 'cancelled', cancel })
      refreshPending()
    } catch (cancelError: unknown) {
      if (!mountedRef.current) return
      refuse(toError(cancelError), current)
    } finally {
      busyRef.current = false
      if (mountedRef.current) setStep('idle')
    }
  }

  /** Makes a listed row the open switch: Restart and Cancel then go through the same steps as a prepared one's. */
  function handleResume(row: Extract<SwitchPendingRow, { kind: 'readable' }>) {
    if (busyRef.current || (open !== null && !open.closed)) return
    setError(null)
    setConcluded(null)
    setOpen({
      checkpoint: { checkpointId: row.checkpointId, state: row.state, reasons: row.reasons },
      origin: 'listed',
      target: row.targetAdapter,
      stoppedRun: false,
      review: null,
      closed: false,
    })
  }

  /** Cancels a listed row directly, without opening it. */
  async function handleCancelListed(checkpointId: string) {
    if (busyRef.current) return
    busyRef.current = true
    setStep('cancelling')
    setError(null)
    try {
      const cancel = await switchCancel(checkpointId)
      if (!mountedRef.current) return
      setConcluded({ kind: 'cancelled', cancel, listed: checkpointId })
      refreshPending()
    } catch (cancelError: unknown) {
      if (!mountedRef.current) return
      const failure = toError(cancelError)
      setError(failure)
      refreshOnClosing(failure)
    } finally {
      busyRef.current = false
      if (mountedRef.current) setStep('idle')
    }
  }

  const busy = step !== 'idle'
  const promptBytes = promptByteLength(continuePrompt)
  const promptTooLarge = promptBytes > PROMPT_MAX_BYTES
  const briefBytes = open?.checkpoint.briefBytes
  /**
   * The bytes the startup brief uses when, beside it, a prompt within the
   * cap alone no longer fits; `null` otherwise. A shell that does not say
   * leaves only the cap on the prompt.
   */
  const crowdingBrief =
    !promptTooLarge && briefBytes !== undefined && briefBytes + promptBytes > PROMPT_MAX_BYTES ? briefBytes : null
  const planUncertain = open !== null && (open.checkpoint.state === 'uncertain' || open.review !== null)
  const prepareNeeds = [
    ...(targetAdapterId === null ? ['an adapter'] : []),
    ...(open !== null && !open.closed ? ['the open switch to be restarted or cancelled'] : []),
    ...(launching ? ['the launch in progress to finish'] : []),
  ]
  /** What any start from the open checkpoint needs, "Restart" and "Start anyway" alike. */
  const startNeeds =
    open === null
      ? []
      : [
          // The run takes the picker's adapter for its transport display, so the two must agree.
          ...(targetAdapterId !== open.target ? [`the adapter set to ${stripControlCharacters(open.target)}`] : []),
          ...(approvalId === null ? ['an approval'] : []),
          ...(continuePrompt.trim() === '' ? ['a prompt to continue with'] : []),
          ...(promptTooLarge ? ['a prompt of 16 KiB or less'] : []),
          ...(crowdingBrief !== null ? ['a prompt that fits in 16 KiB with the startup brief'] : []),
          ...(runLive || launching ? ['the current run to end'] : []),
        ]
  const restartNeeds =
    open === null
      ? []
      : open.closed
        ? ['a new checkpoint']
        : [...(planUncertain ? ['a checkpoint with every condition proven'] : []), ...startNeeds]
  /** The listed rows without the open switch's own: it is shown in the preview, never twice. */
  const listed = open === null ? pending : pending.filter((row) => row.checkpointId !== open.checkpoint.checkpointId)
  const resumeNeeds = open !== null && !open.closed ? ['the open switch to be restarted or cancelled'] : []
  const offerStartAnyway = open !== null && planUncertain && !open.closed

  return (
    <section aria-label="Model switch">
      <p>Switch the run to the adapter picked above: a live run is stopped first, then a checkpoint is saved.</p>
      <button
        type="button"
        onClick={() => void handlePrepare()}
        disabled={busy || prepareNeeds.length > 0}
        aria-describedby={!busy && prepareNeeds.length > 0 ? 'agent-switch-prepare-needs' : undefined}
      >
        Prepare switch
      </button>
      {!busy && prepareNeeds.length > 0 && (
        <p id="agent-switch-prepare-needs">{`Prepare needs: ${prepareNeeds.join(', ')}.`}</p>
      )}
      {step === 'preparing' && <p role="status">preparing the switch</p>}
      {step === 'restarting' && <p role="status">restarting</p>}
      {step === 'cancelling' && <p role="status">cancelling</p>}
      {error !== null && (
        <p role="alert">
          <SwitchErrorLine error={error} />
        </p>
      )}

      {pendingFailure !== null && (
        <p aria-label="Pending switches error">
          {'Could not list the pending switches. '}
          <SwitchErrorLine error={pendingFailure} />{' '}
          <button
            type="button"
            aria-label="Retry listing pending switches"
            disabled={busy}
            onClick={() => {
              if (!busyRef.current) refreshPending()
            }}
          >
            Retry
          </button>
        </p>
      )}
      {listed.length > 0 && (
        <PendingList
          rows={listed}
          actionsDisabled={busy}
          resumeNeeds={resumeNeeds}
          onResume={handleResume}
          onCancel={(checkpointId) => void handleCancelListed(checkpointId)}
          onRetry={() => {
            if (!busyRef.current) refreshPending()
          }}
        />
      )}

      {open !== null && (
        <section aria-label="Switch preview">
          <p>
            Target: <PlainTextLine text={open.target} />
          </p>
          {open.stoppedRun && <p>The outgoing run was live, so it was stopped first.</p>}
          <p aria-label="Checkpoint state">
            Checkpoint: <strong>{open.checkpoint.state}</strong> —{' '}
            {open.checkpoint.state === 'prepared'
              ? 'every condition was proven.'
              : 'not every condition could be proven:'}
          </p>
          <ReasonList reasons={open.checkpoint.reasons} inventoryGap={open.checkpoint.inventoryGap} />
          {open.origin === 'listed' ? (
            <p>Resumed from the pending list: its switch check is not shown here.</p>
          ) : (
            open.checkpoint.switchCheck !== undefined && <SealedCheck check={open.checkpoint.switchCheck} />
          )}

          {open.review !== null && (
            <section aria-label="Restart review">
              <p>Not started: the restart plan is uncertain.</p>
              <ReasonList reasons={open.review.reasons} />
              <ConsistencyLine consistency={open.review.consistency} />
              <BriefBlock brief={open.review.brief} />
            </section>
          )}

          <label htmlFor="agent-switch-prompt">Prompt to continue with</label>
          <textarea
            id="agent-switch-prompt"
            value={continuePrompt}
            onChange={(event) => setContinuePrompt(event.target.value)}
            aria-invalid={promptTooLarge || crowdingBrief !== null}
          />
          {promptTooLarge && <p>{`Prompt exceeds the 16 KiB size limit (${promptBytes} bytes); shorten it.`}</p>}
          {crowdingBrief !== null && (
            <p>
              {`The prompt and the startup brief together must fit in 16 KiB: the brief uses ${crowdingBrief} bytes, so the prompt may use ${Math.max(PROMPT_MAX_BYTES - crowdingBrief, 0)} (it uses ${promptBytes}); shorten it.`}
            </p>
          )}

          <button
            type="button"
            onClick={() => void handleRestart(false)}
            disabled={busy || restartNeeds.length > 0}
            aria-describedby={!busy && restartNeeds.length > 0 ? 'agent-switch-restart-needs' : undefined}
          >
            Restart
          </button>
          {offerStartAnyway && (
            <button
              type="button"
              onClick={() => void handleRestart(true)}
              disabled={busy || startNeeds.length > 0}
              aria-describedby={!busy && startNeeds.length > 0 ? 'agent-switch-anyway-needs' : undefined}
            >
              Start anyway (uncertain)
            </button>
          )}
          <button type="button" onClick={() => void handleCancel()} disabled={busy}>
            Cancel switch
          </button>
          {!busy && restartNeeds.length > 0 && (
            <p id="agent-switch-restart-needs">{`Restart needs: ${restartNeeds.join(', ')}.`}</p>
          )}
          {offerStartAnyway && !busy && startNeeds.length > 0 && (
            <p id="agent-switch-anyway-needs">{`Start anyway needs: ${startNeeds.join(', ')}.`}</p>
          )}
        </section>
      )}

      {concluded !== null && <OutcomeView concluded={concluded} />}
    </section>
  )
}

export default SwitchSection

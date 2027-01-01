import { memo, useCallback, useEffect, useEffectEvent, useMemo, useRef, useState, type ReactNode } from 'react'

import { executablePresenceNote, isLaunchableApproval } from './approvalText'
import { stripControlCharacters } from './controlCharacters'
import {
  adaptersList,
  approvalsList,
  artifactApprove,
  artifactPublish,
  candidatesList,
  catalogRepair,
  catalogRepairPreview,
  guidanceApply,
  guidancePin,
  guidancePreview,
  guidanceRemove,
  guidanceRestore,
  guidanceSnapshots,
  guidanceStatus,
  harnessSendInput,
  harnessAttach,
  harnessKeptRun,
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
  switchRestart,
  workspaceCurrent,
  workspacePick,
  wrongRootScan,
  wrongRootStatus,
  type AdapterDescriptor,
  type AgentEvent,
  type AgentPhaseTag,
  type Approval,
  type ApprovalId,
  type ArtifactApproval,
  type ArtifactState,
  type ArtifactStateFrame,
  type Attribution,
  type Availability,
  type Candidate,
  type CandidateState,
  type CandidatesSummary,
  type CatalogRepaired,
  type CatalogRepairPreview,
  type GuidanceAction,
  type GuidanceApplied,
  type GuidanceKind,
  type GuidanceStatus,
  type GuidanceWriteRefusal,
  type HarnessFrame,
  type MisplacedRemedy,
  type MisplacedRow,
  type Observation,
  type OutboxReason,
  type OutboxStatus,
  type OutputDiscipline,
  type ProcessId,
  type AttachedRun,
  type KeptRun,
  type ProcessTerminalState,
  type ProviderState,
  type Publication,
  type RecoveryEntry,
  type RefusalReason,
  type Remedy,
  type RemedyDetail,
  type RemedyOutcome,
  type RepairDrop,
  type RepairRefusal,
  type RepairRule,
  type ScanSummary,
  type ScopeMode,
  type ShellError,
  type ShellErrorCode,
  type Snapshot,
  type TerminalActionKind,
  type TerminalDropCounts,
  type TerminalInput,
  type TerminalKey,
  type WorkAreaState,
  type Workspace,
  type WrongRootReason,
  type WrongRootStatus,
} from './ipc/harness'
import { DefinitionSection } from './DefinitionSection'
import { HandoffSection, type HandoffResumeAnswer, type HandoffResumeRequest } from './HandoffSection'
import { handoffResumeStart } from './ipc/handoff'
import { memoryFailureSentence, memoryPublish, memoryPublishInFlight, memoryStatus, onMemoryPublishSettled } from './ipc/memory'
import { requestVaultRefresh } from './ipc/vault'
import { PlainTextLine } from './PlainTextLine'
import { PublicationActions } from './PublicationActions'
import { PROMPT_MAX_BYTES, promptByteLength } from './promptLimits'
import { RichMessage } from './RichText'
import { richNodeCount } from './richTextTree'
import { SwitchCheckLine } from './SwitchCheckLine'
import { SwitchSection, type SwitchRestartAnswer, type SwitchRestartRequest } from './SwitchSection'

/**
 * What one {@link AgentPanel}'s `launchRun` settled to: the launch call's
 * answer or its rejection, and whether the launch was still the panel's
 * own when it settled -- the panel still mounted and no later launch
 * having replaced its generation. Only a current launch touched the
 * panel's state after the call settled.
 */
type LaunchOutcome<T> =
  | { settled: 'answered'; value: T; current: boolean }
  | { settled: 'rejected'; error: unknown; current: boolean }

/**
 * The same four `LaunchGate` denial codes {@link HarnessPanel} renders with
 * the shared public wording "untrusted" -- an adapter launch goes through
 * the identical gate decision for its own `approvalId`
 * (`docs/threat-model.md` HAR-3/HAR-4). Kept as its own copy here rather
 * than an import: `HarnessPanel` does not export this set, and each panel
 * owning its own copy of this small, fixed list matches how `PanelError`
 * is already duplicated across `HarnessPanel`/`ApprovalSurface`.
 */
const DENIAL_CODES: ReadonlySet<ShellErrorCode> = new Set([
  'unapproved',
  'changed-since-approval',
  'shadowed-path',
  'revoked',
])

/** Deadline this panel asks `harness_stop` to honor, mirroring `HarnessPanel`'s own fixed default. */
const STOP_DEADLINE_MS = 2000

/**
 * Formats a terminal state as the exact badge token the panel shows,
 * mirroring `HarnessPanel`'s own `formatTerminalToken` verbatim (see that
 * function's doc comment for why every token here is one of the closed set
 * the wire contract defines, transcribed verbatim, per
 * `docs/target-architecture.md` invariant 8).
 */
function formatTerminalToken(state: ProcessTerminalState): string {
  if (state.state === 'exited') {
    return state.code === null ? 'exited (code unreported)' : `exited (code ${state.code})`
  }
  return state.state
}

function formatObservation(observation: Observation): string {
  return `${observation.key}: ${observation.value}`
}

/**
 * Whether `value` has the shape `Observation` promises, checked before it
 * is read.
 *
 * The same decision `isMisplacedRow` makes about a listing row, made about
 * a live frame's payload: `observations` is typed as an array of a
 * two-string record, and the wire types it as whatever arrives. Reading
 * `.map` off it unchecked threw at render, and a render-time throw inside
 * the transcript closes the whole Agent panel -- the wrong-roots table,
 * the remedies, the freeze guards and Stop with it (R3-049).
 */
function isObservation(value: unknown): value is Observation {
  if (typeof value !== 'object' || value === null) return false
  const candidate = value as Record<string, unknown>
  return typeof candidate.key === 'string' && typeof candidate.value === 'string'
}

/**
 * Stated at the end of a `state` line when the frame's `observations` was
 * not a list of observations, so a line short of what the frame carried is
 * never read as a frame that carried less. Fixed copy, the
 * {@link MISPLACED_ROWS_DROPPED_SENTENCE} discipline applied to a frame.
 */
const OBSERVATIONS_DROPPED_SEGMENT = 'some observations could not be read and are not shown'

/** A `state` event as one compact line: phase, subtype (if any), then each observation as `key: value`. */
function formatStateEventLine(payload: {
  phase: AgentPhaseTag
  subtype: string | null
  observations: Observation[]
}): string {
  const segments: string[] = [payload.phase]
  if (payload.subtype !== null) segments.push(payload.subtype)
  const observations: unknown[] = Array.isArray(payload.observations) ? payload.observations : []
  const readable = observations.filter(isObservation)
  segments.push(...readable.map(formatObservation))
  if (readable.length !== observations.length || !Array.isArray(payload.observations)) {
    segments.push(OBSERVATIONS_DROPPED_SEGMENT)
  }
  return segments.join(', ')
}

/**
 * The fixed disclosure shown while the selected adapter's `transportClass`
 * is `pty` (`docs/spike-log.md` § Slice 4): a pseudo-terminal launch is an
 * explicit degraded fallback (`docs/target-architecture.md` invariant 6),
 * rendered here as plain text with every layout control already dropped by
 * core's normalizer -- the strictest RCS-001 mode, not a terminal pane.
 * Fixed copy, never wire text.
 */
const PTY_TRANSPORT_DISCLOSURE =
  'transport: pty — degraded fallback; plain text, layout controls dropped'

/** One key control of the terminal input group: the key it sends, its accessible name, its visible text. */
interface TerminalKeyControl {
  key: TerminalKey
  name: string
  text: string
}

/**
 * The key controls shown while a pseudo-terminal run is active (#187), in
 * layout order: the closed set {@link TerminalKey} names, each sent as a
 * key and never as text. Fixed copy; none of it may contain the lowercase
 * transport token, which the panel shows only in its transport disclosure.
 */
const TERMINAL_KEY_CONTROLS: readonly TerminalKeyControl[] = [
  { key: 'enter', name: 'Send Enter key', text: 'Enter' },
  { key: 'escape', name: 'Send Esc key', text: 'Esc' },
  { key: 'up', name: 'Send Up arrow', text: '↑' },
  { key: 'down', name: 'Send Down arrow', text: '↓' },
  { key: 'left', name: 'Send Left arrow', text: '←' },
  { key: 'right', name: 'Send Right arrow', text: '→' },
]

/** The visible label on every `terminal-text` transcript entry. */
const TERMINAL_TEXT_LABEL = 'terminal output, plain text'

/**
 * Splits one `terminal-text` payload into the lines it carries, *before*
 * any of it reaches {@link PlainTextLine}: core keeps a `\n` per framed
 * line end, and `PlainTextLine` strips every C0 control including `\n`, so
 * a newline passed through it would silently join two lines into one. A
 * trailing `\n` ends the last line rather than opening an empty one; a
 * text with no `\n` (a continued chunk) is one line; an interior empty
 * line is kept, since it is one; an empty text is no line at all (slice 4
 * review, R3-006).
 */
function splitTerminalLines(text: string): string[] {
  if (text === '') return []
  const lines = text.split('\n')
  if (lines[lines.length - 1] === '') lines.pop()
  return lines
}

/**
 * The label of a `terminal-action` line: fixed copy chosen per closed
 * action token, never the wire token echoed -- the switch is exhaustive, so
 * a new action kind cannot render unlabelled.
 */
function formatTerminalActionLabel(action: TerminalActionKind): string {
  switch (action) {
    case 'title':
      return 'title'
    case 'notification':
      return 'notification'
    default:
      return unrecognizedWireToken(action)
  }
}

/**
 * The degraded marker for a `terminal-drops` event: the seven per-family
 * counts core's normalizer dropped since the previous marker, in RCS-001's
 * table order, zero counts included -- every family is always accounted
 * for, so a reader never has to guess whether an absent family meant zero
 * or unreported.
 */
function formatTerminalDrops(counts: TerminalDropCounts): string {
  const families = [
    `layout ${counts.layout}`,
    `hyperlink ${counts.hyperlink}`,
    `clipboard ${counts.clipboard}`,
    `file transfer ${counts.fileTransfer}`,
    `string ${counts.string}`,
    `unknown ${counts.unknown}`,
    `malformed ${counts.malformed}`,
  ]
  return `dropped terminal controls: ${families.join(', ')}`
}

/**
 * The fixed English for an `outbox_status` reason token (`docs/spike-log.md`
 * § Slice 5): chosen by an exhaustive switch over the closed token set,
 * never the raw payload echoed. `null` -- a non-`valid` state with no
 * reason, which the shell never produces -- reads as unreported rather
 * than as an empty line.
 */
function formatOutboxReason(reason: OutboxReason | null): string {
  switch (reason) {
    case 'outside-project':
      return 'the declared path resolves outside the project'
    case 'link':
      return 'the declared path is a link'
    case 'not-a-directory':
      return 'the declared path is not a directory'
    case 'unreadable':
      return 'the declared path could not be read'
    case 'policy-unreadable':
      return 'the classification policy could not be read'
    case 'policy-corrupt':
      return 'the classification policy is corrupt'
    case 'policy-invalid':
      return 'the classification policy is invalid'
    case null:
      return 'reason unreported'
    default:
      return unrecognizedWireToken(reason)
  }
}

/** The cell text for a fact the wire carries as `null` (a refused entry was never digested). */
const NULL_FACT = '—'

/**
 * The tail of a non-`valid` status line: the declared project-relative
 * name shown as the thing that is invalid, with the reason in parentheses
 * (HAP-001's visible state for `outbox-invalid` is "the declared path shown
 * as invalid"; slice 5 review, R3-017), or the reason alone when the policy
 * itself could not be loaded and nothing was declared.
 */
function formatDeclaredReason(status: OutboxStatus): string {
  const reason = formatOutboxReason(status.reason)
  return status.declared === null ? reason : `${status.declared} (${reason})`
}

/**
 * The outbox status line's text, fixed copy per closed state token
 * (`docs/spike-log.md` § Slice 5): a valid, existing outbox shows its
 * canonical path (the third explicit RCS-001-R14 exception -- identity
 * evidence of where a run's output lands, display-only) beside the
 * declared project-relative name; a valid declaration whose directory does
 * not exist yet shows only the declared name, since the first adapter
 * launch creates it; an invalid or unavailable declaration shows the
 * declared name (when the policy declared one) and its reason in fixed
 * English, never a device path. The whole line renders through
 * {@link PlainTextLine}: the path and the declared name are
 * project-originated text.
 */
function formatOutboxStatusLine(status: OutboxStatus): string {
  // Read into a local first, so the `default` arm narrows to `never` for
  // {@link unrecognizedWireToken} whatever TypeScript does with a property
  // access -- the same shape every switch-on-a-field here takes.
  const state = status.state
  switch (state) {
    case 'valid':
      return status.exists && status.outbox !== null
        ? `outbox: ${status.outbox} (declared ${status.declared ?? NULL_FACT})`
        : `outbox: ${status.declared ?? NULL_FACT} (created at the first launch)`
    case 'outbox-invalid':
      return `outbox invalid: ${formatDeclaredReason(status)}`
    case 'outbox-unavailable':
      return `outbox unavailable: ${formatDeclaredReason(status)}`
    default:
      return `outbox: ${unrecognizedWireToken(state)}`
  }
}

/**
 * The status line for the product work area's re-check against the active
 * workspace (`docs/spike-log.md` § Slice 5b, HAP-001-R7): fixed copy per
 * closed token through an exhaustive switch, never the raw token echoed --
 * `null` for `valid`, since a valid work area renders nothing. Every
 * publication command refuses with `work-area-invalid` until the area is
 * reconfigured, which is what the line says.
 */
function formatWorkAreaLine(state: WorkAreaState): string | null {
  switch (state) {
    case 'valid':
      return null
    case 'work-area-invalid':
      return 'work area invalid — publication refused until it is fixed'
    default:
      return `work area: ${unrecognizedWireToken(state)}`
  }
}

/** The visible label on every `artifact-publish` transcript entry. */
const PUBLISH_PROPOSAL_LABEL = 'publish proposal:'

/**
 * The first eight characters of a proposal's full digest -- the same short
 * form `sha256Short` carries elsewhere on the wire -- taken by code point,
 * so a digest that is not the 64 hex characters the contract promises is
 * still cut cleanly and rendered as the text it is.
 */
function shortDigest(sha256: string): string {
  return Array.from(sha256).slice(0, 8).join('')
}

/**
 * The `candidates` summary line: the eight counts of the shell's run-end
 * inventory in a fixed order, zero counts included -- every count is always
 * accounted for, like {@link formatTerminalDrops}' families. The run id the
 * payload carries is the key of the follow-up `candidatesList` fetch, not
 * part of the line.
 */
function formatCandidatesSummary(summary: CandidatesSummary): string {
  const counts = [
    `${summary.total} total`,
    `${summary.candidate} candidate`,
    `${summary.outboxEscape} escape`,
    `${summary.outboxLinked} linked`,
    `${summary.attributed} attributed`,
    `${summary.unattributed} unattributed`,
    `${summary.unreadable} unreadable`,
    `${summary.unmatchedProposals} unmatched proposals`,
  ]
  return `candidates: ${counts.join(', ')}`
}

/**
 * The attribution cell: fixed copy chosen per closed kind, never the wire
 * token echoed -- the switch is exhaustive, so a new kind cannot render
 * unlabelled. The run id of an attributed entry is not repeated per row:
 * the table is one run's inventory, and location alone never attributes
 * (HAP-001-R11), so `run` here means the run's own proposal named the entry.
 */
function formatAttribution(attribution: Attribution): string {
  const kind = attribution.kind
  switch (kind) {
    case 'run':
      return 'run'
    case 'unattributed':
      return 'unattributed'
    default:
      return unrecognizedWireToken(kind)
  }
}

/**
 * The state cell: each closed wire token transcribed verbatim
 * (`docs/target-architecture.md` invariant 8, as `formatTerminalToken`
 * does), through an exhaustive switch so a new state cannot render
 * unlabelled.
 */
function formatCandidateState(state: CandidateState): string {
  switch (state) {
    case 'candidate':
      return 'candidate'
    case 'outbox-escape':
      return 'outbox-escape'
    case 'outbox-linked':
      return 'outbox-linked'
    default:
      return unrecognizedWireToken(state)
  }
}

/**
 * An artifact state (`docs/spike-log.md` § Slice 5b): each of HAP-001's ten
 * closed tokens transcribed verbatim (`docs/target-architecture.md`
 * invariant 8), through an exhaustive switch so a new state cannot render
 * unlabelled -- the same discipline as {@link formatCandidateState}.
 */
function formatArtifactState(state: ArtifactState): string {
  switch (state) {
    case 'candidate':
      return 'candidate'
    case 'published-local':
      return 'published-local'
    case 'registered':
      return 'registered'
    case 'provider-synced':
      return 'provider-synced'
    case 'registration-pending':
      return 'registration-pending'
    case 'refused':
      return 'refused'
    case 'integrity-mismatch':
      return 'integrity-mismatch'
    case 'duplicate-publication':
      return 'duplicate-publication'
    case 'outbox-escape':
      return 'outbox-escape'
    case 'outbox-linked':
      return 'outbox-linked'
    default:
      return unrecognizedWireToken(state)
  }
}

/** A record's provider state, transcribed verbatim through an exhaustive switch; `null` (no record yet) is a null fact. */
function formatProviderState(state: ProviderState | null): string {
  switch (state) {
    case 'pending':
      return 'pending'
    case 'synced':
      return 'synced'
    case 'failed':
      return 'failed'
    case 'unavailable':
      return 'unavailable'
    case null:
      return NULL_FACT
    default:
      return unrecognizedWireToken(state)
  }
}

/** This device's own availability observation (HAP-001-R27), transcribed verbatim through an exhaustive switch. */
function formatAvailability(availability: Availability): string {
  switch (availability) {
    case 'local':
      return 'local'
    case 'remote-only':
      return 'remote-only'
    case 'unknown':
      return 'unknown'
    default:
      return unrecognizedWireToken(availability)
  }
}

/**
 * The short form of a Catalog identity `<asset root id>/<publication hex>`:
 * the asset root id kept whole, the publication hex cut to its first eight
 * characters by code point like {@link shortDigest} -- `main/2a91ea59` for
 * the fixture record. Display-only, like the identity it abbreviates: never
 * resolved as a path, a link, or an address. A value with no `/` (not the
 * shape the shell issues) is cut whole, as the text it is.
 */
function shortCatalogId(catalogId: string): string {
  const slash = catalogId.indexOf('/')
  if (slash === -1) return shortDigest(catalogId)
  return `${catalogId.slice(0, slash + 1)}${shortDigest(catalogId.slice(slash + 1))}`
}

/**
 * One row of the publications table (`docs/spike-log.md` § Slice 5b), every
 * cell through {@link PlainTextLine}: the sanitized display names joined
 * (producer-supplied text re-sanitized by the shell on read, HAP-001-R24,
 * and portable content, HAP-001-R40 -- plain text here regardless), the
 * state token, the record's provider state, the reference's locator, the
 * Catalog identity's short form, and this device's availability. A `null`
 * fact -- no record before registration -- renders as `—`. The locator is
 * display-only: nothing here builds a link, a path, or an address from it.
 * Nothing in a row is interactive.
 */
function PublicationRow({ publication }: { publication: Publication }) {
  return (
    <tr>
      <td>
        <PlainTextLine text={publication.names.join(', ')} />
      </td>
      <td>
        <PlainTextLine text={formatArtifactState(publication.state)} />
      </td>
      <td>
        <PlainTextLine text={formatProviderState(publication.providerState)} />
      </td>
      <td>
        <PlainTextLine text={publication.reference?.locator ?? NULL_FACT} />
      </td>
      <td>
        <PlainTextLine
          text={publication.catalogId === null ? NULL_FACT : shortCatalogId(publication.catalogId)}
        />
      </td>
      <td>
        <PlainTextLine text={formatAvailability(publication.availability)} />
      </td>
    </tr>
  )
}

/**
 * The attribution fact of the publication approval block (HAP-001-R22: "the
 * producing run or the unattributed fact"): the run named by its id -- the
 * shell's own minted token, never a path -- or the bare unattributed fact,
 * with nothing standing in for a producer. Exhaustive over the closed kinds.
 */
function formatAttributionFact(attribution: Attribution): string {
  const kind = attribution.kind
  switch (kind) {
    case 'run':
      return `run ${attribution.runId}`
    case 'unattributed':
      return 'unattributed'
    default:
      return unrecognizedWireToken(kind)
  }
}

/**
 * The destination fact of the approval block (HAP-001-R22: "destination by
 * display name and asset root identity"): the policy's asset root identity
 * token from the current outbox status -- `asset root <id>`; `unconfigured`
 * when the policy declares none, in which case the shell would refuse the
 * approval with `destination-invalid`; `unknown` while no status is known at
 * all. The two latter cases keep the final button disabled: no approval
 * toward a destination the surface cannot show. One token, never a path.
 */
function formatDestinationFact(outbox: OutboxStatus | null): string {
  if (outbox === null) return 'unknown'
  return outbox.assetRootId === null ? 'unconfigured' : `asset root ${outbox.assetRootId}`
}

/**
 * The scope fact of the approval block: the scope mode of the adapter the
 * run was started with, from its descriptor -- no publication DTO carries a
 * scope, so this is renderer-side, and it follows the producing launch rather
 * than the selection at approval time. Fixed copy per closed token through an
 * exhaustive switch; `null` (no descriptor found) reads as unreported.
 */
function formatScopeMode(mode: ScopeMode | null): string {
  switch (mode) {
    case 'sandbox-enforced':
      return 'sandbox-enforced'
    case 'harness-enforced':
      return 'harness-enforced'
    case 'advisory':
      return 'advisory'
    case null:
      return 'unreported'
    default:
      return unrecognizedWireToken(mode)
  }
}

/**
 * The scope fact of the approval block for `inventory`: `none` for the
 * whole-outbox listing (slice 5c) -- no run produced it, so there is no
 * adapter whose scope mode could apply, and nothing enforces anything over
 * an unmediated producer (HAP-001 § Unmediated producers) -- else the scope
 * mode of the adapter the run was started with, through
 * {@link formatScopeMode}.
 */
function formatScopeFact(inventory: CandidatesInventory, adapter: AdapterDescriptor | null): string {
  if (inventory.runId === null) return 'none'
  return formatScopeMode(adapter?.scopeMode ?? null)
}

/**
 * The marker beside an approved row whose handle is not held (slice 5c;
 * HAP-001-R17, D22): the cap left no room for it, the approval stands on
 * the facts verified from the re-opened handle, and the publication re-opens
 * the entry under the single-handle discipline when its turn comes -- a
 * degraded fact said on the surface rather than left silent, like the
 * `refused` and dropped-frames markers. Fixed copy, never wire text.
 */
const HANDLE_NOT_HELD_MARK = 'handle: not held (cap reached)'

/**
 * Whether a candidates row offers approval (spike default): a validated
 * `candidate` of the `generated-heavy` class carrying its full digest --
 * attributed or unattributed alike, HAP-001 admitting an unattributed entry
 * to explicit human approval -- and the shell refuses every other state or
 * class as `refused`, so the panel offers no button it knows the shell
 * would refuse. A refused row (`outbox-escape`, `outbox-linked`) carries no
 * digest at all, and a row with no `sha256` has nothing to name an approval
 * by.
 */
function isApprovable(candidate: Candidate): boolean {
  return (
    candidate.state === 'candidate' &&
    candidate.class === 'generated-heavy' &&
    candidate.sha256 !== null
  )
}

/**
 * Whether `input` confirms `candidate`: an exact, case-sensitive match
 * against the row's own short digest, the fact the block shows -- slice 2's
 * shape and its R1-001 discipline (no fixed phrase accepted in its place, so
 * the act cannot be completed without having read the evidence it stands
 * in for). The typed value is a gate only: the request carries the row's
 * full `sha256`, never anything typed.
 */
function isApprovalConfirmed(candidate: Candidate, input: string): boolean {
  return candidate.sha256Short !== null && input === candidate.sha256Short
}

/**
 * TM-001-R7's act-as identity, stated on the approval surface before the
 * decision: fixed copy -- `device-local-user` is the one `ActAs` token the
 * shell can bind (`ActAsTag` has one variant), so this is the renderer's
 * own constant, never wire text, like `ApprovalSurface`'s "Approving as"
 * line.
 */
const APPROVAL_ACT_AS_LINE = 'act as: device-local-user'

/**
 * A row's publication progress, tracked by the panel per candidate name
 * from the approval on: approved (Publish offered), publishing (Publish in
 * flight), or published (the transaction's own result). Reset whenever a
 * new inventory replaces the rows.
 */
type RowPublication =
  | { phase: 'approved'; approval: ArtifactApproval }
  | { phase: 'publishing'; approval: ArtifactApproval }
  | { phase: 'published'; publication: Publication }

const EMPTY_ROW_PUBLICATIONS: ReadonlyMap<string, RowPublication> = new Map()

/**
 * The action cell once approved: the approval id, the sanitized display
 * name (HAP-001-R24), and the destination asset root identity --
 * HAP-001-R22's destination, which this wire contract discloses only in
 * the approval's response, so it is shown here, once known.
 */
function formatApprovedCell(approval: ArtifactApproval): string {
  return `approved ${approval.approvalId} — ${approval.displayName}, asset root ${approval.assetRootId}`
}

/**
 * One inventory as the panel keeps it: the run id the shell minted (the key
 * of an approval request, never a path) and the rows -- or, for the
 * whole-outbox listing (slice 5c), no run id at all: `candidates_list {}`
 * lists without a run, every row unattributed, and an approval made from
 * it names no run (`artifact_approve` with `runId` null).
 */
interface CandidatesInventory {
  runId: string | null
  rows: Candidate[]
  /**
   * The adapter the run was started with, for the approval block's scope
   * line; `null` only if the launch's adapter is unknown.
   */
  adapterId: string | null
}

/**
 * One row of the candidates table, every cell through {@link PlainTextLine}:
 * the name is producer-supplied text -- HAP-001-R24's display-name
 * sanitization happens in the shell at approval, so a traversal sequence
 * in it is data here and never resolved -- the facts come from the entry's
 * handle and are `null` for a refused entry, where nothing was digested
 * (rendered as `—`), and a refused row (`outbox-escape`, `outbox-linked`)
 * is marked `refused` beside its state token. The data cells hold nothing
 * interactive; `action` is the panel's own affordance for the row (slice
 * 5b: Approve, the approval's progress and Publish, or nothing).
 */
function CandidateRow({ candidate, action }: { candidate: Candidate; action: ReactNode }) {
  return (
    <tr>
      <td>
        <PlainTextLine text={candidate.name} />
      </td>
      <td>
        <PlainTextLine text={candidate.size === null ? NULL_FACT : String(candidate.size)} />
      </td>
      <td>
        <PlainTextLine text={candidate.sha256Short ?? NULL_FACT} />
      </td>
      <td>
        <PlainTextLine text={candidate.detectedType ?? NULL_FACT} />
      </td>
      <td>
        <PlainTextLine text={candidate.class ?? NULL_FACT} />
      </td>
      <td>
        <PlainTextLine text={formatAttribution(candidate.attribution)} />
      </td>
      <td>
        <PlainTextLine text={formatCandidateState(candidate.state)} />
        {candidate.state !== 'candidate' && (
          <>
            {' '}
            <mark>refused</mark>
          </>
        )}
      </td>
      <td>{action}</td>
    </tr>
  )
}

/**
 * The transcript line for one `artifact-state` frame of a publication
 * (`docs/spike-log.md` § Slice 5b, HAP-001-R35): `publication <first eight
 * characters of the publication identity>: <state token>`, the token
 * transcribed verbatim through {@link formatArtifactState}. The provider
 * state the frame also carries is the Publications table's column, not
 * this line's. Fixed copy around shell-minted values; never a path.
 */
function formatPublicationStateLine(payload: ArtifactStateFrame['payload']): string {
  return `publication ${shortDigest(payload.publicationId)}: ${formatArtifactState(payload.state)}`
}

type TranscriptItem =
  | { type: 'prompt'; key: string; text: string }
  | { type: 'agent-event'; key: string; droppedBefore: number; event: AgentEvent }
  /** The run's own terminal `state` frame, recorded in the transcript like `HarnessPanel` logs it. */
  | { type: 'terminal-state'; key: string; droppedBefore: number; token: string }
  /**
   * One transition of a publication this panel started (slice 5b): the
   * shell's own state frame, rendered as a fixed line -- not agent output,
   * and not an approval (RCS-001-R6 keeps those out of any terminal pane;
   * the transcript is a plain-text list, and the approval block lives
   * beside the candidates table, never here).
   */
  | { type: 'publication-state'; key: string; text: string }
  /**
   * The product's own line after a recovered run's attachment (RM-4, S15):
   * how many of the run's entries the shell still kept, and what it no
   * longer keeps. Never agent output.
   */
  | { type: 'recovery'; key: string; text: string }

/**
 * Caps the rendered transcript to the most recent entries, mirroring
 * `HarnessPanel`'s own `MAX_LOG_ENTRIES`/`appendLogEntry` -- an unbounded
 * DOM list would eventually make this panel itself unusable on a
 * long-running agent (R3-007 analogue).
 */
const MAX_TRANSCRIPT_ENTRIES = 2000

/**
 * The most rich nodes the transcript paints in all (S11), counted from the
 * newest entry back: every message older than the first that would take
 * the total past it is shown as plain text, as before RM-1. With a message
 * capped at `MAX_MESSAGE_NODES` (5,000), at least the newest 40 rich
 * messages always keep their format.
 */
const MAX_TRANSCRIPT_RICH_NODES = 200_000

/**
 * The keys of the `message` entries the transcript shows as plain text
 * because they lie past {@link MAX_TRANSCRIPT_RICH_NODES} (S11). Walks from
 * the newest entry back, adding each rich message's node count -- computed
 * once per message by `richNodeCount`, so this walk only adds
 * numbers. A message shown as plain text for its own reasons counts
 * nothing. Once one message does not fit, it and every older one are
 * plain, so the newest always keep their format.
 */
function entriesPastRichBudget(entries: TranscriptItem[]): ReadonlySet<string> {
  const past = new Set<string>()
  let total = 0
  let full = false
  for (let index = entries.length - 1; index >= 0; index -= 1) {
    const item = entries[index]
    if (item.type !== 'agent-event' || item.event.kind !== 'message' || item.event.payload.rich === undefined) continue
    const nodes = richNodeCount(item.event.payload.text, item.event.payload.rich)
    if (nodes === 0) continue
    if (!full && total + nodes <= MAX_TRANSCRIPT_RICH_NODES) {
      total += nodes
      continue
    }
    full = true
    past.add(item.key)
  }
  return past
}

interface TranscriptState {
  entries: TranscriptItem[]
  /** Cumulative count of entries ever trimmed from the front of the transcript. */
  trimmedCount: number
}

const EMPTY_TRANSCRIPT: TranscriptState = { entries: [], trimmedCount: 0 }

/** Appends `entry`, trimming from the front once the cap is exceeded. */
function appendTranscriptEntry(previous: TranscriptState, entry: TranscriptItem): TranscriptState {
  const entries = [...previous.entries, entry]
  if (entries.length <= MAX_TRANSCRIPT_ENTRIES) {
    return { entries, trimmedCount: previous.trimmedCount }
  }
  const overflow = entries.length - MAX_TRANSCRIPT_ENTRIES
  return { entries: entries.slice(overflow), trimmedCount: previous.trimmedCount + overflow }
}

/**
 * The recovery line (RM-4, S15): the entries the attachment replayed, the
 * older ones the shell evicted, and the drops those evicted frames had
 * announced, which no replayed entry can show any more.
 */
function formatRecoveryLine({ replayed, evictedFrames, evictedDrops }: AttachedRun): string {
  let line = `Omnifrons recovered ${replayed} ${replayed === 1 ? 'entry' : 'entries'} of this run after the window restarted`
  if (evictedFrames > 0) {
    line += `; ${evictedFrames} older ${evictedFrames === 1 ? 'entry is' : 'entries are'} no longer kept`
    if (evictedDrops > 0) {
      line += `, and they had reported ${evictedDrops} ${evictedDrops === 1 ? 'frame' : 'frames'} dropped before them`
    }
  }
  return `${line}.`
}

/** The banner's first line when attaching to a kept run that is still running failed (RM-4). */
const ATTACH_FAILED_LINE = 'An agent run is still running, but this window could not reattach to it.'

/**
 * The transcript entry one frame of a run adds, or `null` for a frame that
 * adds none. The one reducer every run's frames go through: the current
 * run's on screen, and the outgoing run's while a launch that would
 * replace its transcript is pending ({@link OutgoingRun}).
 */
function frameTranscriptEntry(frame: HarnessFrame): TranscriptItem | null {
  if (frame.stream === 'state') {
    return {
      type: 'terminal-state',
      key: `${frame.body.id}-${frame.body.seq}`,
      droppedBefore: frame.body.droppedBefore,
      token: formatTerminalToken(frame.body),
    }
  }
  if (frame.stream === 'event') {
    // An empty `terminal-text` with nothing dropped before it carries
    // nothing to show: no entry, so it neither occupies a transcript row
    // nor a slot under the cap (slice 4 review, R3-006). One riding a
    // nonzero `droppedBefore` is kept for its degraded marker alone.
    if (
      frame.body.kind === 'terminal-text' &&
      frame.body.payload.text === '' &&
      frame.body.droppedBefore === 0
    ) {
      return null
    }
    return {
      type: 'agent-event',
      key: `${frame.body.id}-${frame.body.seq}`,
      droppedBefore: frame.body.droppedBefore,
      event: frame.body,
    }
  }
  // stdout/stderr raw frames are never emitted for an adapter launch
  // (`docs/spike-log.md` § Slice 3) -- ignored defensively rather than
  // asserted unreachable, so a future protocol change fails safe (no
  // rendering) instead of throwing.
  return null
}

/**
 * The run a transcript belongs to: the launch generation whose channel
 * feeds it, the run's id once known (`null` while it is not), and the
 * adapter it was started with, which its candidates table carries for the
 * approval block's scope line.
 */
interface TranscriptRun {
  generation: number
  runId: ProcessId | null
  adapterId: string | null
}

/**
 * The outgoing run's transcript and candidates table, kept aside while a
 * launch that replaced them on screen is pending (S13, S8): taken from the
 * latest writes when the launch began, not from the click's render, which
 * can be a frame behind, and still written by that run's own frames, its
 * candidates fetch and its publication lines, which the stale-channel
 * guard keeps off the screen. A launch that starts nothing puts back both
 * as they stand at the refusal, and the banner shows the error that run
 * met meanwhile (S2).
 */
interface OutgoingRun {
  run: TranscriptRun
  transcript: TranscriptState
  candidates: CandidatesInventory | null
  /**
   * The latest error that run's candidates fetch or publication met while
   * the launch is pending (S2), kept with it like its transcript: the
   * banner shows it, below the refusal's own message, when the launch
   * starts nothing, and it is dropped with the run when the launch starts
   * one.
   */
  error: PanelError | null
}

/**
 * The banner's error state: a typed `ShellError`, or the sentinel
 * `'unexpected'` for any rejection that isn't `ShellError`-shaped --
 * mirrors `HarnessPanel`/`ApprovalSurface`'s own `PanelError` (R3-012).
 */
type PanelError = ShellError | 'unexpected'

/**
 * The banner after a launch that started nothing put back a run that met an
 * error while the launch was pending (S2): the banner's own error -- the
 * refusal's, or `null` for a refusal that carries no message -- with the
 * run's kept error on the line below it.
 */
interface RestoredRunError {
  error: PanelError | null
  restored: PanelError
}

/**
 * What the banner shows: one error, or a {@link RestoredRunError}. Every
 * other write replaces it whole, so the restored run's line goes with the
 * banner's own error the next time an act clears or sets it.
 */
type BannerError = PanelError | RestoredRunError | AttachFailedError

/**
 * The banner after the attachment to a kept run that is still running
 * failed (RM-4): the panel shows no run, so without it the user would not
 * know an agent is at work.
 */
interface AttachFailedError {
  attachFailed: PanelError
}

function isAttachFailedError(banner: BannerError): banner is AttachFailedError {
  return typeof banner === 'object' && 'attachFailed' in banner
}

function isRestoredRunError(banner: BannerError): banner is RestoredRunError {
  return typeof banner === 'object' && 'restored' in banner
}

/**
 * The banner update that shows `next` as the banner's own error and keeps
 * the restored run's kept error below it, when the banner carries one (S2).
 */
function keepRestoredError(next: PanelError): (current: BannerError | null) => BannerError {
  return (current) =>
    current !== null && isRestoredRunError(current) ? { error: next, restored: current.restored } : next
}

/** One error as the banner renders it: its code and message, as text. */
function PanelErrorLine({ error }: { error: PanelError }) {
  if (error === 'unexpected') return <strong>unexpected error</strong>
  return (
    <>
      {DENIAL_CODES.has(error.code) && (
        <>
          <strong>untrusted</strong>{' '}
        </>
      )}
      <strong>
        <PlainTextLine text={error.code} />
      </strong>
      : <PlainTextLine text={error.message} />
      {error.code === 'changed-since-approval' && error.detail && (
        <span>
          {' '}
          (recorded <PlainTextLine text={error.detail.recordedSha256Short} />, observed{' '}
          <PlainTextLine text={error.detail.observedSha256Short} />)
        </span>
      )}
      {error.code === 'duplicate-publication' && error.detail && (
        // HAP-001-R23's acknowledgement of the existing record: its
        // two identities in short form, and nothing else of the
        // detail (slice 5b).
        <span>
          {' '}
          (publication <PlainTextLine text={shortDigest(error.detail.publicationId)} />,
          catalog <PlainTextLine text={shortCatalogId(error.detail.catalogId)} />)
        </span>
      )}
    </>
  )
}

/**
 * The degraded marker every transcript entry carrying a nonzero
 * `droppedBefore` is prefixed with -- used within this panel by adapter
 * events and the run's own terminal `state` frame alike (R3-003), so a
 * drop right before the process's exit is surfaced the same way as one
 * mid-stream. Local to `AgentPanel`: `HarnessPanel` keeps its own inline
 * marker with slice 1's wording ("N frames dropped before this line").
 */
function DroppedFramesMarker({ droppedBefore }: { droppedBefore: number }) {
  if (droppedBefore <= 0) return null
  return (
    <mark>
      {`${droppedBefore} frames dropped before this entry — degraded, restart to replay`}
    </mark>
  )
}

/**
 * Renders one transcript entry: the sent prompt as an untrusted "you"
 * entry, the run's terminal state as a `state: <token>` line, or one
 * adapter event by its `kind` -- `message`/`state`/`diagnostic`/`unknown`
 * as plain text through {@link PlainTextLine} (RCS-001-R1: no markup sink,
 * ever), except a `message` carrying `rich` (ADR-0002 remediation RM-1),
 * which {@link RichMessage} paints as React elements with a toggle back to
 * its original text -- and `tool-call` inside a labelled "proposal, not executed" block
 * containing zero interactive elements -- nothing this slice ships ever
 * executes a proposed tool call (`docs/spike-log.md` § Slice 3, VP-S18
 * notes).
 *
 * The three `terminal-*` kinds a `pty-cli` launch emits (`docs/spike-log.md`
 * § Slice 4) render as text too, and only text: `terminal-text` as one
 * labelled entry with a {@link PlainTextLine} per newline-split line,
 * `terminal-action` as a `title:`/`notification:` line that touches nothing
 * outside the transcript (never `document.title`, never a Notification
 * API, never focus), and `terminal-drops` as a `<mark>` marker line of the
 * seven drop counts. No terminal pane exists in this slice: plain text is
 * the strictest RCS-001 mode, and every layout control was dropped by core
 * before any of this reached the wire.
 *
 * The two outbox kinds (`docs/spike-log.md` § Slice 5) render as inert data
 * too: `artifact-publish` as a labelled `publish proposal:` block listing
 * each entry as its name and the first eight characters of its digest --
 * a proposal the harness made and nothing here executes, held to the same
 * zero-interactive-elements bar as the tool-call block -- and `candidates`
 * as one fixed summary line of the eight counts (the table it announces is
 * rendered beside the transcript by the panel, not inside it).
 *
 * The wrong-root kind (`docs/spike-log.md` § Slice 5d) renders the same
 * way: `misplaced` as one fixed summary line of the run-end scan's five
 * counts -- the very line {@link formatScanSummary} gives the section's own
 * on-demand scan, so one shape has one wording -- with the truncation
 * sentence when the walk stopped early. A scan that could not run emits no
 * `misplaced` frame at all: the shell sends its fixed `diagnostic` text in
 * its place, which renders as the diagnostic it is.
 *
 * `harness-log` (task 5d) renders as the one line `harness log: <name>`, the
 * fixed relative name of the run's retained log and never a path.
 *
 * Memoized: an entry is immutable once appended, and the transcript keeps
 * each entry's object as it grows, so a new entry renders itself alone
 * rather than repainting up to 2,000 entries, rich messages included.
 * `pastBudget` marks a rich message that lies past the transcript's rich
 * node budget ({@link entriesPastRichBudget}), shown as plain text; it
 * changes only for the entry that crosses the budget, so only that one
 * renders again.
 */
const TranscriptEntryView = memo(function TranscriptEntryView({
  item,
  pastBudget,
}: {
  item: TranscriptItem
  pastBudget: boolean
}) {
  if (item.type === 'prompt') {
    return (
      <li key={item.key}>
        you: <PlainTextLine text={item.text} />
      </li>
    )
  }

  if (item.type === 'terminal-state') {
    return (
      <li key={item.key}>
        <DroppedFramesMarker droppedBefore={item.droppedBefore} />
        <PlainTextLine text={`state: ${item.token}`} />
      </li>
    )
  }

  if (item.type === 'publication-state') {
    return (
      <li key={item.key}>
        <PlainTextLine text={item.text} />
      </li>
    )
  }

  if (item.type === 'recovery') {
    return (
      <li key={item.key}>
        <mark>{item.text}</mark>
      </li>
    )
  }

  const { event, droppedBefore } = item
  return (
    <li key={item.key}>
      <DroppedFramesMarker droppedBefore={droppedBefore} />
      {event.kind === 'message' &&
        (event.payload.rich === undefined || pastBudget ? (
          <PlainTextLine text={event.payload.text} />
        ) : (
          <RichMessage text={event.payload.text} rich={event.payload.rich} />
        ))}
      {event.kind === 'state' && <PlainTextLine text={formatStateEventLine(event.payload)} />}
      {event.kind === 'diagnostic' && (
        <PlainTextLine text={`diagnostic: ${event.payload.text}`} />
      )}
      {event.kind === 'unknown' && (
        <>
          <PlainTextLine text={event.payload.raw} />
          {event.payload.truncated && <span> (truncated)</span>}
        </>
      )}
      {event.kind === 'tool-call' && (
        <div data-testid="tool-call-proposal" aria-label="proposal, not executed">
          <p>proposal, not executed</p>
          <p>
            Tool: <PlainTextLine text={event.payload.name} />
          </p>
          <p>
            Arguments: <PlainTextLine text={event.payload.argumentsText} />
          </p>
        </div>
      )}
      {event.kind === 'terminal-text' && (
        <div data-testid="terminal-text">
          <span>{TERMINAL_TEXT_LABEL}</span>
          {splitTerminalLines(event.payload.text).map((line, index) => (
            // An index key is sound here: the list is derived once from an
            // immutable payload and is never reordered or edited.
            <div key={index} data-testid="terminal-line">
              <PlainTextLine text={line} />
            </div>
          ))}
        </div>
      )}
      {event.kind === 'terminal-action' && (
        <PlainTextLine
          text={`${formatTerminalActionLabel(event.payload.action)}: ${event.payload.text}`}
        />
      )}
      {event.kind === 'terminal-drops' && <mark>{formatTerminalDrops(event.payload)}</mark>}
      {event.kind === 'candidates' && (
        <PlainTextLine text={formatCandidatesSummary(event.payload)} />
      )}
      {event.kind === 'misplaced' && <PlainTextLine text={formatScanSummary(event.payload)} />}
      {event.kind === 'harness-log' && (
        <PlainTextLine text={`harness log: ${event.payload.name}`} />
      )}
      {event.kind === 'artifact-publish' && (
        <div data-testid="publish-proposal">
          <p>{PUBLISH_PROPOSAL_LABEL}</p>
          {event.payload.entries.map((entry, index) => (
            // An index key is sound here: the list is derived once from an
            // immutable payload and is never reordered or edited.
            <p key={index} data-testid="publish-entry">
              <PlainTextLine text={`${entry.name} ${shortDigest(entry.sha256)}`} />
            </p>
          ))}
        </div>
      )}
    </li>
  )
})

// -- Slice 5c: the guidance-note installer (HAP-001 D18, R42) --

/**
 * The guidance file the installer proposes by default, mirroring the
 * shell's own `DEFAULT_GUIDANCE_FILE`. The user may name another Markdown
 * file at the workspace root; the shell alone decides what it accepts, and
 * refuses anything else with `guidance-file-invalid`.
 */
const DEFAULT_GUIDANCE_FILE = 'AGENTS.md'

/** The one file the `ignore` kind manages, fixed by the shell -- shown, never typed. */
const IGNORE_FILE = '.gitignore'

/**
 * The section's standing disclaimer (HAP-001 § Agent guidance note): the
 * note asks a producer to write its heavy output into the outbox and the
 * ignore rule keeps that outbox out of the project's history -- neither
 * confines anything. Containment, if it ever exists, is the sandbox's job,
 * never a sentence in a Markdown file. Fixed copy, never wire text.
 */
const GUIDANCE_ADVISORY_LINE =
  'advisory: the note and the ignore rule set expectations and enforce nothing — not containment'

/**
 * Stated on the write surface before the decision: every guidance write is
 * preceded by a snapshot of the file as it stands, so the act is
 * reversible from the Snapshots table beside it. Fixed copy.
 */
const GUIDANCE_SNAPSHOT_SENTENCE = 'a snapshot of the current file is taken before any write'

/**
 * Stated on the removal surface before the decision (slice 5c review,
 * R1-005): unlike an apply, opening a Remove previews nothing, so the
 * surface says in words what `guidance_remove` takes out -- exactly the
 * lines between the sentinels, and the file itself only when nothing else
 * is left in it and Omnifrons is the one that created it (the shell's own
 * `plan_remove`). Nothing outside the block is ever removed, so no
 * user-authored bytes are lost, and {@link GUIDANCE_SNAPSHOT_SENTENCE}
 * beside it says a snapshot precedes the act either way. Fixed copy.
 */
const GUIDANCE_REMOVE_SCOPE_LINE =
  'removes the managed block only; the file itself goes only when nothing else remains in it and Omnifrons created it'

/**
 * Stated on the restore surface before the decision (slice 5c review,
 * R1-002): a restore is the one write here into user-owned, version-tracked
 * content whose bytes the surface never shows. The block reports what the
 * manifest records about the snapshot -- its digest, its size, whether the
 * file existed -- and there is no command on the wire that returns a
 * snapshot's content, so the surface says so rather than implying the facts
 * beside it are the bytes. Fixed copy.
 */
const GUIDANCE_RESTORE_BYTES_LINE =
  "the snapshot's bytes are not shown here: only what the manifest records about them"

/**
 * Stated on the restore surface, before the gate, whenever the snapshot
 * records that the file did not exist (slice 5c review, R1-002): restoring
 * it writes no bytes back at all -- it removes the file, whatever the file
 * now holds. Neither the `restore` action token nor the `Restore snapshot`
 * button says that, so this line does. Fixed copy.
 */
const GUIDANCE_RESTORE_REMOVES_LINE =
  'this snapshot recorded no file: restoring it REMOVES the file rather than writing bytes back'

/** The visible label of a managed kind's block, chosen by an exhaustive switch over the closed set. */
function guidanceBlockLabel(kind: GuidanceKind): string {
  switch (kind) {
    case 'guidance':
      return 'Guidance note'
    case 'ignore':
      return 'Ignore rule'
    default:
      return unrecognizedWireToken(kind)
  }
}

/**
 * The managed block's state, fixed copy per closed `managed` token through
 * an exhaustive switch -- never the raw token echoed, except where the
 * token itself is the fact (`absent`, `current`, `outdated`). `outdated`
 * also names the template version an apply would write, which is the only
 * wire value in this line besides the file name and the digest.
 * `modified` and `malformed` say what the user must do, since Omnifrons
 * refuses to overwrite either. Under a write refusal an `outdated` block
 * is one an earlier version wrote, not one an apply would update, so it
 * says so and names Remove instead of a template.
 */
function formatManagedBlockState(status: GuidanceStatus): string {
  const managed = status.managed
  switch (managed) {
    case 'absent':
      return 'block absent'
    case 'current':
      return 'block current'
    case 'outdated':
      if (status.writeRefusal !== null) {
        return 'block left by an earlier version — remove it'
      }
      return `block outdated (template ${status.templateVersion})`
    case 'modified':
      return 'block modified — resolve by hand or restore'
    case 'malformed':
      return 'block malformed — resolve by hand'
    default:
      return `block ${unrecognizedWireToken(managed)}`
  }
}

/**
 * Why nothing can be written to a managed file, fixed copy per closed
 * `writeRefusal` token through an exhaustive switch.
 */
function formatGuidanceWriteRefusal(refusal: GuidanceWriteRefusal): string {
  switch (refusal) {
    case 'outbox-is-project-root':
      return 'no block to write: the outbox is declared as the project root'
    default:
      return `no block to write: ${unrecognizedWireToken(refusal)}`
  }
}

/**
 * One managed file's status line: the file the shell named, the block's
 * state, why nothing can be written there when nothing can, the file's
 * short digest -- the fact the typed gate stands in for -- or its absence,
 * and the snapshot counts. The whole line renders through
 * {@link PlainTextLine}: the file name is project-originated text.
 */
function formatGuidanceStatusLine(status: GuidanceStatus): string {
  const refusal =
    status.writeRefusal === null ? '' : `; ${formatGuidanceWriteRefusal(status.writeRefusal)}`
  const digest =
    status.fileSha256Short === null
      ? 'file absent'
      : `file sha256 short ${status.fileSha256Short}`
  return `${status.file}: ${formatManagedBlockState(status)}${refusal}; ${digest}; snapshots ${status.snapshots}, pinned ${status.pinned}`
}

/**
 * A guidance action token, transcribed verbatim through an exhaustive
 * switch (`docs/target-architecture.md` invariant 8, as
 * {@link formatCandidateState} does), so a new action cannot render
 * unlabelled.
 */
function formatGuidanceAction(action: GuidanceAction): string {
  switch (action) {
    case 'insert':
      return 'insert'
    case 'replace':
      return 'replace'
    case 'no-op':
      return 'no-op'
    case 'remove':
      return 'remove'
    case 'restore':
      return 'restore'
    default:
      return unrecognizedWireToken(action)
  }
}

/** A boolean wire fact as the one-word cell the snapshots table shows. */
function formatYesNo(value: boolean): string {
  return value ? 'yes' : 'no'
}

/**
 * A wire instant -- milliseconds since the epoch -- as an ISO 8601 time:
 * a snapshot's `takenAt` (slice 5c) and a recovery entry's `recoveredAt`
 * (slice 5e) alike. A value that is not a representable instant -- which
 * the shell never sends -- reads as a null fact rather than throwing during
 * render.
 */
function formatInstant(millis: number): string {
  const instant = new Date(millis)
  return Number.isNaN(instant.getTime()) ? NULL_FACT : instant.toISOString()
}

/** The restore block's snapshot fact: everything the manifest records about the bytes it would write back. */
function formatSnapshotFact(snapshot: Snapshot): string {
  return `snapshot: ${snapshot.id}, taken at ${formatInstant(snapshot.takenAt)}, sha256 short ${snapshot.sha256Short}, size ${snapshot.size}, existed ${formatYesNo(snapshot.existed)}`
}

/**
 * The result of a completed guidance write: the kind and the file it was
 * written to -- both carried by `GuidanceApplied`, and both named here
 * because the section has one result line shared by the two kinds (slice 5c
 * review, R1-003/R3-007) -- then what was done, the snapshot taken before it
 * (`none` for a no-op, which snapshots nothing), and the file's short digest
 * afterwards (`absent` once the file is gone). The whole line renders
 * through {@link PlainTextLine}: the file name is project-originated text.
 */
function formatGuidanceResultLine(applied: GuidanceApplied): string {
  const snapshot = applied.snapshotId ?? 'none'
  const result = applied.resultSha256Short ?? 'absent'
  return `${guidanceBlockLabel(applied.kind)} ${applied.file}: written ${formatGuidanceAction(applied.action)}, snapshot ${snapshot}, result ${result}`
}

/**
 * Whether Remove may be offered for this status: only an intact block the
 * shell wrote -- `current` or `outdated` -- and only when the file has a
 * short digest for the gate to name. There is nothing of Omnifrons' to
 * remove from an `absent` file, and a `modified` or `malformed` block is the
 * user's to resolve (or to restore from a snapshot), never Omnifrons' to
 * delete. The digest condition is the surface's own (slice 5c review,
 * R3-008): a `current` status with no short digest is a state the shell does
 * not produce, but were one to arrive, opening a block on it would show a
 * gate with nothing to type, no button that could ever be enabled and no
 * Cancel -- a dead end. It is refused at the offer instead.
 */
function isGuidanceBlockRemovable(status: GuidanceStatus): boolean {
  if (status.fileSha256Short === null) return false
  return status.managed === 'current' || status.managed === 'outdated'
}

/**
 * The proposed block's own lines, split *before* any of it reaches
 * {@link PlainTextLine} -- which strips every C0 control including `\n`, so
 * a newline passed through it would silently join two lines into one (the
 * same rule {@link splitTerminalLines} follows for framed terminal text). A
 * trailing newline ends the last line rather than opening an empty one; an
 * interior empty line is kept, since it is one; a `\r` of a CRLF file is
 * stripped as the control character it is.
 */
function splitProposedLines(proposed: string): string[] {
  if (proposed === '') return []
  const lines = proposed.split('\n')
  if (lines[lines.length - 1] === '') lines.pop()
  return lines
}

/** Whose short digest the write block's typed gate names. */
type GuidanceGateSubject = "file's" | "proposed block's" | "snapshot's"

/** The act the write block's typed gate stands in for. */
type GuidanceGateVerb = 'write' | 'create the file' | 'remove' | 'restore'

/**
 * The facts a pending guidance write is bound to, captured when the block
 * opens and never re-derived afterwards: the managed file as the shell
 * named it, the action, the full digest the request binds to (`null` for a
 * file the surface showed as absent) beside its short form, and the exact
 * value that must be typed before the final button does anything. The
 * request never carries the typed value -- it is a gate, standing in for
 * having read the evidence (TM-001-R1), exactly as the slice 2 approval
 * gate does.
 */
interface GuidanceWriteBase {
  kind: GuidanceKind
  file: string
  action: GuidanceAction
  fileSha256: string | null
  fileSha256Short: string | null
  gate: string
  gateSubject: GuidanceGateSubject
  gateVerb: GuidanceGateVerb
}

/**
 * One pending write, by the command its final button invokes: an apply
 * carries the proposed block it would write (display-only text, never
 * markup and never an instruction -- HAP-001-R22: no content path may
 * approve or trigger anything), a removal carries nothing extra, and a
 * restore carries the snapshot whose bytes it would write back.
 */
type GuidanceWrite =
  | (GuidanceWriteBase & { command: 'apply'; proposed: string })
  | (GuidanceWriteBase & { command: 'remove' })
  | (GuidanceWriteBase & { command: 'restore'; snapshot: Snapshot })

/** The final button's name, one per command through an exhaustive switch. */
function guidanceWriteButtonName(write: GuidanceWrite): string {
  switch (write.command) {
    case 'apply':
      return 'Write'
    case 'remove':
      return 'Remove block'
    case 'restore':
      return 'Restore snapshot'
  }
}

/**
 * Invokes the command this write stands for, with exactly the target the
 * block showed: the `file` key only for the `guidance` kind (the `ignore`
 * kind always manages `.gitignore` and takes no file), and the full digest
 * the surface bound to -- never anything the user typed.
 */
function invokeGuidanceWrite(write: GuidanceWrite): Promise<GuidanceApplied> {
  const file = write.kind === 'guidance' ? write.file : undefined
  switch (write.command) {
    case 'apply':
      return guidanceApply(write.kind, file, write.fileSha256)
    case 'remove':
      return guidanceRemove(write.kind, file, write.fileSha256)
    case 'restore':
      return guidanceRestore(write.snapshot.id, write.fileSha256)
  }
}

/**
 * Whether `input` confirms `write`: an exact, case-sensitive match against
 * the short digest the block shows, and nothing else -- not the fixed
 * phrase, not the full digest, not another kind's, and not the same digest
 * with the space a paste leaves on it. An empty gate confirms nothing; it
 * is kept as a last line, not as the defence -- a block with no digest to
 * type is refused at the offer instead ({@link isGuidanceBlockRemovable},
 * slice 5c review, R3-008), so it never opens.
 */
function isGuidanceConfirmed(write: GuidanceWrite, input: string): boolean {
  return write.gate !== '' && input === write.gate
}

/** One managed kind's fetched state: its status, and every snapshot recorded for it. */
interface ManagedFileState {
  status: GuidanceStatus | null
  snapshots: Snapshot[]
}

const EMPTY_MANAGED_FILE: ManagedFileState = { status: null, snapshots: [] }

const EMPTY_GUIDANCE: Record<GuidanceKind, ManagedFileState> = {
  guidance: EMPTY_MANAGED_FILE,
  ignore: EMPTY_MANAGED_FILE,
}

/**
 * Replaces one kind's state, written out per kind rather than with a
 * computed key so the record's type is preserved exactly.
 */
function withManagedFile(
  previous: Record<GuidanceKind, ManagedFileState>,
  kind: GuidanceKind,
  update: (state: ManagedFileState) => ManagedFileState,
): Record<GuidanceKind, ManagedFileState> {
  return kind === 'guidance'
    ? { ...previous, guidance: update(previous.guidance) }
    : { ...previous, ignore: update(previous.ignore) }
}

// -- Slice 5d: wrong roots, `misplaced`, and its three remedies (HAP-001 D16) --

/**
 * The output-discipline line's fixed copy per closed token (HAP-001-R33),
 * through an exhaustive switch so a new discipline cannot render
 * unlabelled. Neither arm claims a write inside the project but outside
 * the outbox is prevented -- it never is, in any mode; that is
 * HAP-001-R34's disclosure, carried separately and rendered verbatim.
 *
 * The `enforced` arm reports a **declaration**, not a verified fact, and
 * says so. It used to read "a write outside the project root is prevented
 * by the sandbox", which asserted more than anything here knows: the
 * discipline is derived from the weakest `scope_mode` the registered
 * adapters *declare* (`reported_scope_mode`), nothing in the product
 * confirms that a sandbox exists or holds, HAP-001 records the enforcement
 * as unproven on every platform, and this panel's own badge says `advisory
 * scope -- not a sandbox` two regions above. A user reading a prevention
 * claim beside that badge has to decide which of the product's two
 * sentences to believe. Now there is one sentence: the adapter declares it,
 * and the product does not check.
 */
function formatOutputDiscipline(discipline: OutputDiscipline): string {
  switch (discipline) {
    case 'enforced':
      return 'the adapter declares that a write outside the project root is prevented; the product does not verify that claim'
    case 'advisory':
      return 'a write outside the project root is not prevented'
    default:
      return unrecognizedWireToken(discipline)
  }
}

/**
 * The wrong-root status line: the discipline token with its own fixed
 * copy, the scope mode it was derived from -- the weakest any registered
 * adapter declares -- and whether a scan has run in this session with how
 * many findings it left standing. The disclosures are not part of this
 * line: each is rendered verbatim on a line of its own, since they are the
 * contract's honesty about what is not prevented.
 */
function formatWrongRootStatusLine(status: WrongRootStatus): string {
  const scan = status.scanned ? `scanned, findings ${status.findings}` : 'not scanned yet'
  return `output discipline: ${status.outputDiscipline} (scope ${formatScopeMode(status.scopeMode)}) — ${formatOutputDiscipline(status.outputDiscipline)}; ${scan}`
}

/**
 * Stated whenever a scan reports `truncated` (`docs/spike-log.md` § Slice
 * 5d, D3): the walk stopped at its own bound rather than reaching the end
 * of the project, so the counts are a partial view and the list beside
 * them is incomplete. Fixed copy, never wire text -- a truncated scan must
 * never read as a complete one.
 */
const SCAN_TRUNCATED_SENTENCE = 'the scan stopped early; the list is incomplete'

/**
 * The scan summary line: the five counts of the walk in a fixed order,
 * zero counts included -- every count always accounted for, like
 * {@link formatCandidatesSummary}'s -- and the truncation sentence when
 * the walk stopped early. The same line renders in the section for an
 * on-demand scan and in the transcript for a run-end `misplaced` frame:
 * one shape, one wording.
 */
function formatScanSummary(summary: ScanSummary): string {
  const counts = [
    `${summary.scanned} scanned`,
    `${summary.findings} findings`,
    `${summary.ignored} ignored`,
    `${summary.excluded} excluded`,
    `${summary.unreadable} unreadable`,
  ]
  const line = `scan: ${counts.join(', ')}`
  return summary.truncated ? `${line} — ${SCAN_TRUNCATED_SENTENCE}` : line
}

/**
 * The answer every formatter over a wire-typed union gives for a token its
 * union does not name.
 *
 * These unions are closed in TypeScript and **open on the wire**: the DTO
 * types each of these fields as a plain string, so a shell one version
 * ahead of this renderer -- or any payload that is not the one the contract
 * promises -- puts a value here that no `case` matches. An exhaustive
 * switch with no `default` then returns `undefined`, which reaches
 * {@link PlainTextLine} and throws `Array.from(undefined)` during render.
 * There is no error boundary between these panels and the root, so that
 * throw takes the whole renderer down -- the approval surface and every
 * freeze guard with it. A surface that can delete a file inside the user's
 * project must not be able to disappear because a token it did not
 * recognize arrived.
 *
 * The raw token is rendered as text rather than swallowed: an unrecognized
 * value is then visible and inert, which is what lets a user report it,
 * instead of a blank cell that reads as a fact. It reaches the DOM through
 * `PlainTextLine` like every other wire string, so it is stripped and
 * escaped on the way. `String(...)` covers the values that are not strings
 * at all (`undefined` for an absent field, `null` for a null one).
 */
function unrecognizedWireToken(token: never): string {
  return String(token)
}

/**
 * A finding's reason cell: fixed copy per closed token through an
 * exhaustive switch, never the wire token echoed, so a new reason cannot
 * render unlabelled -- the discipline {@link formatCandidateState} sets --
 * with {@link unrecognizedWireToken} answering for a token the union does
 * not name.
 */
function formatWrongRootReason(reason: WrongRootReason): string {
  switch (reason) {
    case 'in-project-outside-outbox':
      return 'inside the project, outside the outbox'
    default:
      return unrecognizedWireToken(reason)
  }
}

/**
 * Whether `row` has the shape `MisplacedDto` promises, checked field by
 * field before it is allowed to reach render.
 *
 * The top-level `Array.isArray` guard on the listing already refuses a
 * payload that is not a list, but it says nothing about what is *in* the
 * list: a `misplaced_list` answering `[{}]` passed that guard and then
 * threw `Cannot read properties of undefined (reading 'map')` inside the
 * remedy cell, mid-render, with no error boundary above it. Trusting a
 * row's shape structurally is the same decision as trusting the list's, and
 * it is made in the same place.
 *
 * A row that fails this is dropped rather than repaired: a half-populated
 * finding names a file this surface would otherwise offer to delete, and
 * there is no honest way to render one whose name or digest is missing.
 * The drop is not silent -- {@link MISPLACED_ROWS_DROPPED_SENTENCE} says
 * some findings could not be read, so a shortened table is never mistaken
 * for a shorter list of findings.
 */
function isMisplacedRow(row: unknown): row is MisplacedRow {
  if (typeof row !== 'object' || row === null) return false
  const candidate = row as Record<string, unknown>
  return (
    typeof candidate.name === 'string' &&
    typeof candidate.size === 'number' &&
    typeof candidate.sha256 === 'string' &&
    typeof candidate.sha256Short === 'string' &&
    typeof candidate.detectedType === 'string' &&
    typeof candidate.class === 'string' &&
    typeof candidate.reason === 'string' &&
    Array.isArray(candidate.remedies) &&
    candidate.remedies.every((remedy) => typeof remedy === 'string')
  )
}

/**
 * A remedy's button name, one per closed token through an exhaustive
 * switch. The set offered for a row is the row's own `remedies` array,
 * never this function's cases: a row that carries fewer offers fewer.
 *
 * **The `default` arm is dead, and is named as dead rather than counted as
 * covered** (R3-044). Every other wire-typed formatter's runtime default is
 * reachable, because the token reaches the formatter straight off the wire;
 * this one is not, because `renderRemedies` filters the row's array through
 * {@link isKnownRemedy} before a button exists to be named. Deleting the
 * arm leaves the suite green -- measured, not assumed. It is kept for the
 * same reason `runRemedy`'s own `isKnownRemedy` check is: it is what would
 * still hold if a later caller named a remedy without going through the
 * cell, and on this surface the cost of being wrong about that is a button
 * whose behaviour the user would have to guess.
 */
function remedyButtonName(remedy: Remedy): string {
  switch (remedy) {
    case 'quarantine':
      return 'Quarantine'
    case 'publish':
      return 'Publish to outbox'
    case 'ignore':
      return 'Ignore'
    default:
      return unrecognizedWireToken(remedy)
  }
}

/**
 * The remedies this renderer knows how to run, and the subset of them that
 * removes the original -- both stated as explicit lists rather than
 * inferred.
 *
 * The surface used to decide a remedy's kind by exclusion
 * (`remedy === 'quarantine' ? gated : one click`), which fails **open**:
 * every token that is not literally `quarantine` -- a remedy a later
 * contract adds, a typo in a payload, anything at all -- was treated as
 * non-destructive and given a one-click button. The direction of that
 * default is wrong for this surface. A remedy is offered only if it is in
 * {@link KNOWN_REMEDIES}, and it is gated if it is in
 * {@link DESTRUCTIVE_REMEDIES}; an unknown token gets no button, so a
 * remedy this renderer cannot describe cannot be run from it.
 */
const KNOWN_REMEDIES: readonly Remedy[] = ['quarantine', 'publish', 'ignore']

/**
 * The remedies that remove the original from the project, named explicitly
 * (HAP-001-R32). Quarantine is the only one today; publish leaves the file
 * where it was found (HAP-001-R28) and ignore touches no file at all.
 */
const DESTRUCTIVE_REMEDIES: readonly Remedy[] = ['quarantine']

/** Whether `remedy` is a remedy this renderer knows how to offer and run. */
function isKnownRemedy(remedy: Remedy): boolean {
  return KNOWN_REMEDIES.includes(remedy)
}

/** Whether running `remedy` removes the original from the project. */
function isDestructiveRemedy(remedy: Remedy): boolean {
  return DESTRUCTIVE_REMEDIES.includes(remedy)
}

/**
 * What a remedy did, fixed copy per closed outcome token through an
 * exhaustive switch.
 */
function formatRemedyOutcome(outcome: RemedyOutcome): string {
  switch (outcome) {
    case 'quarantined':
      return 'moved into quarantine, outside any workspace'
    case 'copied-to-outbox':
      return 'copied into the outbox as a new unattributed entry'
    case 'ignored':
      return 'the decision was recorded, and the file is not offered again until its content changes'
    default:
      return unrecognizedWireToken(outcome)
  }
}

/**
 * What `originalKept` actually means, said in words rather than left to a
 * boolean.
 *
 * `true` is **not** "the file is still where you left it", and the copy
 * used to say exactly that. The shell sets `originalKept: true` for
 * `original-already-gone`, `original-changed-during-the-move` and
 * `identity-check-unavailable` as well -- outcomes where the original is
 * respectively gone, replaced, and unknown -- because what the flag records
 * is that **this remedy** did not remove it, not that it is there. The
 * receipt said one thing and its own `detail` line said another, and only
 * the detail was right. So `true` now claims no more than the flag carries;
 * where the file actually ended up is the `detail` token's sentence, on the
 * same line.
 *
 * `false` is the unambiguous half: the remedy removed the original, and
 * that includes `renamed-unverified`, where the rename returned and only
 * its verification did not. `null` -- the wire admits it on every one of
 * these fields -- states the absence rather than assuming either, since
 * assuming `true` would under-report a deletion and assuming `false` would
 * report one that never happened.
 */
function formatOriginalKept(originalKept: boolean | null): string {
  if (originalKept === null) return 'whether the original was kept was not reported'
  return originalKept
    ? 'this remedy did not remove the original'
    : 'the original is gone from the project'
}

/**
 * A remedy's `detail` token, fixed copy per closed token through an
 * exhaustive switch. The first five name which move ran; the last four are
 * HAP-001-R19's residual -- the copy stands and the original was kept --
 * stated rather than left as a bare token.
 *
 * `renamed-unverified` is the delete remedy's failure branch and is worded
 * so it cannot be read as a clean move: the rename returned, so the file is
 * out of the project and the original name is gone (`originalKept: false`),
 * but the destination could not then be re-opened and digested, so nothing
 * here has checked that what arrived is what left. Both halves are said,
 * because either one alone misleads -- "moved" alone hides an unverified
 * arrival, and "could not verify" alone reads as a refusal that left the
 * file in place.
 */
function formatRemedyDetail(detail: RemedyDetail): string {
  switch (detail) {
    case 'renamed':
      return 'moved by rename'
    case 'renamed-unverified':
      return 'moved by rename, but its arrival in quarantine could not be verified: the file is out of the project and nothing here has checked what arrived'
    case 'different-volume':
      return 'copied and removed: the quarantine is on another volume'
    case 'rename-unsupported':
      return 'copied and removed: this platform has no handle-anchored rename'
    case 'rename-failed':
      return 'copied and removed: the rename failed'
    case 'unlink-failed':
      return 'the copy stands and the original could not be removed'
    case 'original-already-gone':
      return 'the copy stands and the original was already gone'
    case 'original-changed-during-the-move':
      return 'the copy stands and the original changed during the move'
    case 'identity-check-unavailable':
      return 'the copy stands and this platform cannot prove the name still holds it'
    default:
      return unrecognizedWireToken(detail)
  }
}

/**
 * Stated on every `copied-to-outbox` result (HAP-001-R22, D3, and the Rust
 * half's deliberate refusal to auto-approve): the remedy prepared an
 * ordinary outbox entry and published nothing. The user still approves it
 * explicitly, from the whole-outbox listing, like any other entry. Fixed
 * copy.
 */
const COPY_NEEDS_APPROVAL_SENTENCE =
  'the copy is not published: approve it in the outbox listing like any other entry'

/**
 * Stated on every `ignored` result: an ignore is one unconfirmed click and
 * it is permanent.
 *
 * `docs/spike-log.md` § Slice 5d records that the ignore ledger "grows
 * without bound and has no listing or revocation command" -- so a single
 * click on a button beside two others suppresses a detection for that
 * file's content forever, and there is nowhere in the product to see what
 * has been suppressed or to undo it. The remedy is not destructive to the
 * *file*, which is why it is not gated; it is destructive to the
 * *detection*, and this slice can at least stop that from being a surprise.
 * Fixed copy.
 */
const IGNORE_IS_PERMANENT_SENTENCE =
  'this decision cannot be undone or reviewed from this product: nothing here lists what has been ignored'

/**
 * The result of a completed remedy: which remedy ran, what it did, what it
 * produced (for the two that produce something), whether the original is
 * still in the project, and the detail token's own fixed copy. The remedy
 * token is transcribed verbatim (`docs/target-architecture.md` invariant
 * 8); everything else is fixed copy chosen by an exhaustive switch. The
 * whole line renders through {@link PlainTextLine}: the produced name is
 * derived from project-originated text.
 */
function formatRemedyResultLine(result: MisplacedRemedy): string {
  const segments = [`${result.remedy}: ${formatRemedyOutcome(result.outcome)}`]
  if (result.name !== null) segments.push(`name ${result.name}`)
  segments.push(formatOriginalKept(result.originalKept))
  if (result.outcome === 'copied-to-outbox') segments.push(COPY_NEEDS_APPROVAL_SENTENCE)
  if (result.outcome === 'ignored') segments.push(IGNORE_IS_PERMANENT_SENTENCE)
  if (result.detail !== null) segments.push(formatRemedyDetail(result.detail))
  return segments.join('; ')
}

/**
 * Stated on the quarantine confirmation block before the decision
 * (HAP-001-R32, RCS-001-R10, R11): quarantine is the one remedy that
 * removes the original, and neither the button name nor the `quarantine`
 * token says where the file goes or what happens to it there. Fixed copy.
 *
 * The line used to end "and left unexecuted and reveal-only", which
 * promised two properties this spike does not implement.
 * `docs/spike-log.md` § Slice 5d records RCS-001-R11's reveal-only rule as
 * **honored by omission**: there is no reveal affordance and no listing
 * command, so nothing sets a flag and nothing enforces one. "Unexecuted"
 * is no better: the two quarantine paths do not even agree with each other
 * -- the copy path creates its destination `0o600` on unix, while the
 * rename path moves the file with whatever mode it already had, and
 * Windows has neither -- so no single sentence about the file's own
 * permissions is true of a quarantine in general, and the line says
 * nothing about them at all rather than pick the flattering half.
 *
 * What is true on every path is the negative, and that is what it now
 * says: this product gives the user no way back to the file. Stating the
 * absence is also the more useful warning, since it is what makes the move
 * hard to undo.
 */
const QUARANTINE_SCOPE_LINE =
  'the file will be MOVED out of the project into the quarantine directory, outside any workspace; this product then offers no way to list, open or restore it'

/**
 * The disclosures the surface states when the report is unknown or carries
 * none of its own (HAP-001-R33, R34).
 *
 * These lines are the contract's honesty about what is *not* prevented, so
 * they are the one thing on this surface that must not depend on a fetch
 * succeeding. `wrongroot_status` fails silently to `null` -- an automatic
 * refresh is not a user act, so it raises no banner -- and the disclosures
 * used to be rendered inside that `null` check: with the status rejecting,
 * the user got no discipline line, no disclosures and no banner, while Scan
 * stayed enabled and Quarantine stayed offered. The surface went on
 * offering the acts and stopped saying what it does not prevent.
 *
 * The fallback is the **advisory** pair rather than the `enforced` line
 * alone, and deliberately: with no report in hand the product cannot claim
 * an enforcement it has not been told about, so it states the weaker,
 * safer pair. They are the renderer's own fixed copy, matching
 * `OutputDiscipline::disclosures`; when a report does arrive its own
 * strings are rendered verbatim in their place.
 */
const FALLBACK_DISCLOSURES: readonly string[] = [
  'a write inside the project but outside the outbox is detected after the run, never prevented',
  'a write outside the project is possible and is detected after the run, not prevented',
]

/**
 * Stated in place of the output-discipline line when `wrongroot_status`
 * has not answered (HAP-001-R33): the report is unknown, and an unknown
 * report is said rather than left as a blank space that reads like a clean
 * one. Fixed copy.
 */
const OUTPUT_DISCIPLINE_UNKNOWN_LINE =
  'output discipline: not reported — the report could not be read; the disclosures below hold in every mode'

/**
 * Stated when `misplaced_list` did not answer (HAP-001-R32).
 *
 * A rejection used to set an empty list, which renders no table at all --
 * pixel-for-pixel what a project with nothing misplaced looks like. That is
 * the one reading this surface must never allow by accident: "no findings"
 * and "the findings could not be read" are opposite facts, and the second
 * one silently rendering as the first is how a detection surface stops
 * being a detection surface. Fixed copy.
 */
const MISPLACED_UNAVAILABLE_SENTENCE =
  'the findings could not be read; this is not a report that nothing is misplaced'

/**
 * Stated when the listing answered but some of its rows did not have the
 * shape the DTO promises and were dropped ({@link isMisplacedRow}), so a
 * shortened table is never read as a shorter list of findings. Fixed copy.
 */
const MISPLACED_ROWS_DROPPED_SENTENCE =
  'some findings could not be read and are not listed; the table below is incomplete'

/**
 * How long a remedy may go unanswered before the surface says so.
 *
 * This is a **notice deadline, not a cancellation one**, and the difference
 * is the whole of R3-042's answer. `harnessStop(id, STOP_DEADLINE_MS)`
 * passes its deadline to the shell, which enforces it -- graceful, then
 * forceful, within the window. `misplaced_remedy` takes `{ name, sha256,
 * remedy }` and nothing else, so the renderer has no deadline to hand it
 * and no way to withdraw a request already made.
 *
 * What it must not do is give up on its own. The remedy holds the
 * publication surface lock and may be part-way through moving a file out of
 * the project; releasing the freeze on a timer would put a second delete
 * button in front of the user while the first delete is still running, and
 * would report an outcome nobody observed. So the wait stands, and what
 * changes is that it stops being silent: a remedy that has not answered
 * within this window says so, and keeps saying so until it does.
 */
const REMEDY_UNANSWERED_NOTICE_MS = 10_000

/**
 * Stated while a remedy has been in flight past
 * {@link REMEDY_UNANSWERED_NOTICE_MS} -- the difference between a frozen
 * surface and a frozen surface that has said why. Fixed copy, and
 * deliberately claims nothing about what the remedy did: nothing here has
 * observed it.
 */
const REMEDY_UNANSWERED_SENTENCE =
  'the remedy has not answered yet; it may still be running, so nothing here can say whether the file has moved, and the findings stay frozen until it answers'

/**
 * Marked beside a finding's name when the name as displayed is not the name
 * as it arrived -- that is, when stripping control and format characters
 * changed it (`docs/renderer-content-security.md`).
 *
 * Two findings whose names differ only by an invisible character render
 * identically, and this surface offers to delete one of them. The mark does
 * not say which characters were removed (that would put them back on the
 * screen) -- it says the displayed name is not the whole name, which is
 * enough for the user to stop trusting the two rows to be distinguishable
 * by eye and to use the digest column instead. Fixed copy.
 */
const NAME_HAS_HIDDEN_CHARACTERS_MARK = '(this name contains hidden characters; compare by digest)'

/**
 * Whether `name` renders as something other than itself, i.e. whether
 * {@link stripControlCharacters} removed anything from it.
 */
function hasHiddenCharacters(name: string): boolean {
  return stripControlCharacters(name) !== name
}

/**
 * Whether `input` confirms the quarantine of `row`: an exact,
 * case-sensitive match against the row's own short digest, the fact the
 * block shows -- slice 2's shape and its R1-001 discipline, the same gate
 * the 5b approval and the 5c guidance write use. The typed value is a gate
 * only: the request carries the row's full `sha256`, never anything typed.
 *
 * Two refusals stand in front of that comparison, and both matter because
 * this gate is the only thing between a click and a deleted file.
 *
 * An **empty** `sha256Short` would otherwise be confirmed by an empty
 * input: the user types nothing, the strings match, and the button that
 * removes a file from the project becomes clickable having asked for
 * nothing at all. A gate that a blank row satisfies is not a gate.
 *
 * A `sha256Short` that is **not a prefix of** `sha256` means the fact the
 * user is being asked to read and the fact the request will carry are not
 * the same fact. The gate shows and checks the short digest; the request
 * binds the full one; nothing in between had ever compared them, so a
 * payload whose two digest fields disagree would have the user confirm one
 * file and the shell act on another. They are two views of one identity or
 * the row is not coherent, and an incoherent row is refused rather than
 * confirmed.
 */
function isQuarantineConfirmed(row: MisplacedRow, input: string): boolean {
  if (row.sha256Short === '') return false
  if (!row.sha256.startsWith(row.sha256Short)) return false
  return input === row.sha256Short
}

// -- Slice 5e: catalog repair and recovery re-approval (HAP-001-R18, R23, R39, R40) --

/**
 * Stated in place of the catalog line before any preview has arrived: the
 * product has not read the Catalog for repairable damage, which is a fact
 * and is said rather than left as a blank space that reads like a clean
 * one -- the {@link OUTPUT_DISCIPLINE_UNKNOWN_LINE} discipline. Fixed copy.
 *
 * It said "previewing reads and writes nothing", which is false of the
 * half that matters to a user deciding whether to press it: previewing
 * reads the **whole** Catalog -- `catalog_repair_preview` replays every
 * line of it under the publication surface lock -- and writes nothing
 * (slice 5e review, R1-009). "Reads nothing" was a claim about holding no
 * handle, said as though it were a claim about reading no data.
 */
const CATALOG_NOT_PREVIEWED_LINE =
  'catalog: not previewed — nothing here has read it yet; previewing reads the whole catalog and writes nothing'

/**
 * Stated when `catalog_repair_preview` did not answer, or did not answer
 * the shape its DTO promises.
 *
 * A failed preview and a catalog with nothing to repair are opposite facts,
 * and this is the {@link MISPLACED_UNAVAILABLE_SENTENCE} argument applied to
 * the Catalog: an empty drops list is exactly what a healthy catalog looks
 * like, so "I could not look" must never render as "there is nothing
 * wrong". Fixed copy.
 */
const CATALOG_PREVIEW_UNAVAILABLE_SENTENCE =
  'the repair preview could not be read; this is not a report that the catalog is healthy'

/** What a repairable preview means, in words rather than a bare boolean. Fixed copy. */
const CATALOG_REPAIRABLE_VERDICT =
  'a repair would drop the lines below and remove no registration'

/**
 * What a non-repairable preview means. Both halves are said, because either
 * one alone misleads: a preview is non-repairable when a line refuses the
 * whole apply (HAP-001-R39) *and* when there is simply nothing to drop, and
 * "no repair is offered" would read as damage the product declines to fix.
 * Fixed copy.
 */
const CATALOG_NOT_REPAIRABLE_VERDICT =
  'no repair is offered: either a line below may not be dropped, or there is nothing to drop'

/**
 * The catalog line once a preview has arrived: the three counts in a fixed
 * order, zeros included -- every count always accounted for, like
 * {@link formatScanSummary}'s five -- the digest the apply would bind to in
 * its short form, and the verdict the preview's own `repairable` carries.
 * Never a line's content and never a path.
 */
function formatCatalogPreviewLine(preview: CatalogRepairPreview): string {
  const counts = [
    `${preview.drops.length} drops`,
    `${preview.refusals.length} refusals`,
    `${preview.keptRecords} records kept`,
  ]
  const verdict = preview.repairable ? CATALOG_REPAIRABLE_VERDICT : CATALOG_NOT_REPAIRABLE_VERDICT
  return `catalog: ${counts.join(', ')}; sha256 short ${shortDigest(preview.sha256)} — ${verdict}`
}

/**
 * Which rule would drop a line: fixed copy per closed token through an
 * exhaustive switch, never the wire token echoed, with
 * {@link unrecognizedWireToken} answering for a token the union does not
 * name. Neither rule removes a registration, and each arm says why rather
 * than leaving the user to trust the word "duplicate".
 */
function formatRepairRule(rule: RepairRule): string {
  switch (rule) {
    case 'duplicate-record':
      return 'a later record line for a publication an earlier line already registers'
    case 'dangling-alias':
      return 'an alias line no earlier record line carries'
    default:
      return unrecognizedWireToken(rule)
  }
}

/**
 * Why a line refuses the whole repair: fixed copy per closed token through
 * an exhaustive switch, the {@link formatRepairRule} discipline.
 */
function formatRefusalReason(reason: RefusalReason): string {
  switch (reason) {
    case 'catalog-id-mismatch':
      return 'a record line whose catalog identity disagrees with the identity it registers'
    case 'duplicate-across-asset-roots':
      // Said at length on purpose: this reads like `duplicate-record`, the
      // rule that *is* dropped, and the difference is the whole reason it
      // is refused -- these two lines register two artifacts, not one, so
      // the later is not a duplicate of the earlier at all.
      return 'a record line for a publication an earlier line already registers, under a different asset root, so each registers an artifact of its own'
    case 'unparsable':
      return 'a line this version cannot read'
    default:
      return unrecognizedWireToken(reason)
  }
}

/**
 * Stated on every refusal line (HAP-001-R39): the line is the only one
 * registering that artifact, or content this version cannot decode, so it
 * is left exactly where it is. There is no sidecar, no quarantine file and
 * no other way to get it out of the way from this product. Fixed copy.
 */
const REFUSAL_NEEDS_OWNER_DECISION =
  'it is not dropped: this needs an owner decision, not a repair'

/**
 * One line a repair would drop, named by its **number** and never by its
 * content -- the Catalog is synchronized, untrusted text (HAP-001-R40,
 * RCS-001-R14), and a number identifies exactly one line without putting
 * any of it on the screen.
 *
 * The publication identity is shown in its short form when the line carries
 * one, and its absence is stated rather than left blank: a dangling alias
 * whose identity is not 64 hex characters carries `null`, which is exactly
 * why no record carries it.
 */
function formatRepairDrop(drop: RepairDrop): string {
  const publication =
    drop.publicationId === null
      ? 'publication not reported'
      : `publication ${shortDigest(drop.publicationId)}`
  return `line ${drop.line}: ${formatRepairRule(drop.rule)}; ${publication}`
}

/** One line that refuses the repair, named the same way, with what that means for the user. */
function formatRepairRefusal(refusal: RepairRefusal): string {
  return `line ${refusal.line}: ${formatRefusalReason(refusal.reason)}; ${REFUSAL_NEEDS_OWNER_DECISION}`
}

/**
 * Stated on the repair confirmation block before the decision (HAP-001-R5,
 * R39; `docs/spike-log.md` § Slice 5e, D3): the repair rewrites a file
 * inside the project, and neither the button name nor the `repair` word
 * says what happens to what it takes out.
 *
 * What is true is that the catalog as it stands is copied into the product
 * work area first, and that **nothing in this product lists or restores
 * that copy** -- the same absence the quarantine line states, and for the
 * same reason: stating it is the more useful warning, because it is what
 * makes the act hard to undo from here.
 */
const CATALOG_REPAIR_SCOPE_LINE =
  'the lines above will be REMOVED from the project catalog; the catalog as it stands is copied into the product work area first, and this product offers no way to list, open or restore that copy'

/**
 * Whether `input` confirms the repair of `preview`: an exact,
 * case-sensitive match against the short form of the digest the block shows
 * -- slice 2's shape and its R1-001 discipline, the same gate the 5b
 * approval, the 5c guidance write and the 5d quarantine use. The typed
 * value is a gate only: the request carries the preview's own full
 * `sha256`, never anything typed.
 *
 * An empty short digest confirms nothing. A preview whose `sha256` is the
 * empty string is not one the shell produces, but were one to arrive, an
 * empty input would otherwise satisfy the gate in front of a rewrite of the
 * project's Catalog -- a gate a blank payload satisfies is not a gate
 * (the R3-018 lesson, applied here).
 */
function isCatalogRepairConfirmed(preview: CatalogRepairPreview, input: string): boolean {
  const short = shortDigest(preview.sha256)
  if (short === '') return false
  return input === short
}

/**
 * Whether `preview` has the shape `CatalogRepairPreviewDto` promises,
 * checked field by field before it is allowed to reach render.
 *
 * The same decision {@link isMisplacedRow} makes about a listing row, made
 * about the whole payload: `drops` and `refusals` are typed as arrays and
 * the wire types them as whatever arrives, so `.map` off either one
 * unchecked throws mid-render -- and a render throw inside this panel
 * closes the panel entire, the wrong-roots table and every freeze guard
 * with it. A payload that fails this is dropped whole and
 * {@link CATALOG_PREVIEW_UNAVAILABLE_SENTENCE} says so, rather than a
 * half-read plan standing behind a button that rewrites the Catalog.
 */
function isCatalogRepairPreview(preview: unknown): preview is CatalogRepairPreview {
  if (typeof preview !== 'object' || preview === null) return false
  const candidate = preview as Record<string, unknown>
  if (typeof candidate.sha256 !== 'string') return false
  if (typeof candidate.repairable !== 'boolean') return false
  if (typeof candidate.keptRecords !== 'number') return false
  if (!Array.isArray(candidate.drops) || !Array.isArray(candidate.refusals)) return false
  const drops = candidate.drops.every((drop: unknown) => {
    if (typeof drop !== 'object' || drop === null) return false
    const row = drop as Record<string, unknown>
    return (
      typeof row.line === 'number' &&
      typeof row.rule === 'string' &&
      (row.publicationId === null || typeof row.publicationId === 'string')
    )
  })
  const refusals = candidate.refusals.every((refusal: unknown) => {
    if (typeof refusal !== 'object' || refusal === null) return false
    const row = refusal as Record<string, unknown>
    return typeof row.line === 'number' && typeof row.reason === 'string'
  })
  return drops && refusals
}

/**
 * The receipt of a completed repair: what it dropped, what it kept, and
 * both digests in short form -- the bytes that were repaired (the content
 * of the copy now in the work area) and the catalog as it now stands.
 * Never a path.
 */
function formatCatalogRepairedLine(repaired: CatalogRepaired): string {
  return `catalog repaired: ${repaired.droppedLines} lines dropped, ${repaired.keptRecords} records kept; was ${shortDigest(repaired.originalSha256)}, now ${shortDigest(repaired.sha256)}`
}

/**
 * The Recovery block's standing disclaimer (HAP-001-R18, R22, D3): a
 * recovery entry is bytes a publication held when its outbox path stopped
 * naming the file, kept so that what was digested and approved survives.
 * Re-publishing one is a fresh, explicit, per-artifact approval that no
 * standing policy covers, and the entry itself is never removed by this
 * product. Fixed copy, never wire text.
 */
const RECOVERY_ADVISORY_LINE =
  'advisory: these are bytes a publication held when its outbox path stopped naming them; re-publishing one is a fresh approval no standing policy covers, and nothing here ever removes an entry'

/**
 * Stated when `recovery_list` did not answer, or did not answer a list.
 *
 * An empty table is pixel-for-pixel what a device with no recovery entries
 * looks like, and the two are opposite facts -- the
 * {@link MISPLACED_UNAVAILABLE_SENTENCE} argument, which this surface needs
 * for the same reason: an entry that is not listed is an approval that
 * cannot be given, and the user would have no way to tell that from having
 * nothing to approve. Fixed copy.
 */
const RECOVERY_UNAVAILABLE_SENTENCE =
  'the recovery entries could not be read; this is not a report that there are none'

/**
 * Stated when `recovery_list` answered `workspace-unavailable`, which is
 * the shell's answer while **no workspace is active** -- idle, not a read
 * that failed (slice 5e review, R1-007).
 *
 * `refreshOutboxStatus` and `refreshPublications` have always told those
 * two apart; this fetch did not, so at idle the panel said the entries
 * "could not be read" and that this was not a report that there are none.
 * Both halves of that are the wrong claim before a workspace is picked,
 * and worse: it made a genuine read failure say exactly what idle says,
 * which inverts the purpose of the sentence beside it. The one clause that
 * stays is the one that is still true -- an unread listing is not an empty
 * device. Fixed copy, its own accessible name.
 */
const RECOVERY_NO_WORKSPACE_SENTENCE =
  'no workspace is active, so the recovery entries were not read; this is not a report that there are none'

/**
 * Stated when the listing answered but some of its rows did not have the
 * shape the DTO promises and were dropped ({@link isRecoveryEntry}), so a
 * shortened table is never read as a shorter list of entries. Fixed copy.
 */
const RECOVERY_ROWS_DROPPED_SENTENCE =
  'some recovery entries could not be read and are not listed; the table below is incomplete'

/** The count line: how many entries this device's journal accounts for. */
function formatRecoveryCountLine(entries: RecoveryEntry[]): string {
  return `recovery entries: ${entries.length}`
}

/**
 * Marked beside an entry the probe could not confirm, and never used to
 * hide one (HAP-001-R18): an entry that stopped being what it was filed as
 * is exactly what a user needs told, and the reason it can no longer be
 * approved. Fixed copy; the entry stays in the table with no Approve
 * button.
 */
const RECOVERY_UNUSABLE_MARK =
  'unusable: it did not open as a regular file with a link count of one, or its bytes no longer hash to the digest it is filed under; it cannot be approved'

/**
 * Marked beside an entry whose class is not `generated-heavy`
 * (HAP-001-R18, R4; slice 5e review, R1-004). The class is read from the
 * display name beside it, so an entry whose bytes are perfectly intact --
 * `usable: yes` -- is still refused by the shell when its recovered name
 * carries, say, an executable extension. The row stays with no Approve
 * button, the {@link RECOVERY_UNUSABLE_MARK} shape: the reason is said, and
 * the entry is never hidden. Fixed copy.
 */
const RECOVERY_UNAPPROVABLE_CLASS_MARK =
  'this class cannot be approved for publication: only a generated-heavy entry can be, and the class is read from the name above'

/**
 * Stated on the Recovery block (slice 5e review, R1-005).
 *
 * The work area these entries live in is device configuration
 * (HAP-001-R5) and the journal that accounts for them is one per device,
 * so `recovery_list` answers device-wide: the `outbox-escape` step that
 * writes an entry carries no project identity, and there is nothing to
 * filter on. The block sits among project-scoped blocks -- the Catalog,
 * the publications table, the quarantine findings -- and said nothing
 * about it, which left its position to imply a scope it does not have.
 * Fixed copy.
 */
const RECOVERY_DEVICE_WIDE_LINE =
  'this list is every recovery entry this device holds, including entries preserved while another project was open; it is not filtered by the active project'

/**
 * The same fact stated where it changes what happens (R1-005): the entries
 * come from the device, the publication goes to the project that is active
 * **now**. `recovery_approve` derives the identity from the active project
 * and takes that project's asset root, so an entry an escape wrote under
 * another project is registered here as this project's artifact -- and
 * `recovered from` above then names a publication this project's catalog
 * does not hold. Fixed copy, on the block where the decision is made.
 */
const RECOVERY_DEVICE_SCOPE_LINE =
  'these entries belong to this device, not to this project; approving one registers those bytes in the project that is active now, under its identity and its asset root'

/**
 * Stated on the recovery approval block before the decision
 * (`docs/spike-log.md` § Slice 5e, D9, D10): the two facts the row's
 * columns do not carry and a user would otherwise have to assume.
 *
 * The identity registered comes from the **bytes that were read**, which is
 * not always the escaped publication's -- the file behind a held handle can
 * have been rewritten in place before the escape was detected -- so
 * `recovered from` above is a location fact and not what this will be
 * filed as. And the entry is kept afterwards: registering these bytes does
 * not make the preserved copy disposable, and this product defines no way
 * to remove one.
 */
const RECOVERY_APPROVAL_SCOPE_LINE =
  're-publishing registers these bytes under the identity they hash to, which is not always the identity of the publication they were recovered from; the recovery entry itself is kept'

/**
 * Stated on the recovery approval block as the attribution fact
 * (HAP-001-R11, R22, R36): fixed copy, not a wire value. Nothing about a
 * recovery entry attributes it to a run -- the shell records
 * `Attribution::Unattributed` for every one -- so the block states the bare
 * unattributed fact with nothing standing in for a producer, exactly as the
 * 5b approval block does for an entry location alone cannot attribute.
 */
const RECOVERY_ATTRIBUTION_LINE = 'attribution: unattributed'

/**
 * Whether `entry` has the shape `RecoveryEntryDto` promises, checked field
 * by field before it reaches render -- the {@link isMisplacedRow}
 * discipline, and for the same measured reason: a row missing `sha256`
 * reaches `PlainTextLine` as `undefined` and throws `Array.from(undefined)`
 * mid-render, which closes this whole panel.
 *
 * A row that fails is dropped rather than repaired: there is no honest way
 * to render an entry whose digest or provenance is missing, and this
 * surface offers to re-publish what it lists.
 */
function isRecoveryEntry(entry: unknown): entry is RecoveryEntry {
  if (typeof entry !== 'object' || entry === null) return false
  const candidate = entry as Record<string, unknown>
  return (
    typeof candidate.sha256 === 'string' &&
    (candidate.size === null || typeof candidate.size === 'number') &&
    typeof candidate.recoveredFrom === 'string' &&
    typeof candidate.recoveredAt === 'number' &&
    typeof candidate.displayName === 'string' &&
    (candidate.class === null || typeof candidate.class === 'string') &&
    typeof candidate.usable === 'boolean'
  )
}

/**
 * Whether a recovery row offers approval: the probe confirmed the entry is
 * still what it is filed under, **and** its class is `generated-heavy`.
 *
 * Both halves refuse, and the shell refuses on both too -- so the panel
 * offers no button it knows the shell would answer `refused` to, exactly
 * as {@link isApprovable} does for a candidates row. The class is the half
 * that is easy to miss: it is read from the display name above it, so a
 * recovered name carrying an executable extension classifies as
 * `executable` whatever the bytes are (HAP-001-R4 is name-and-type, never
 * content shape) while `usable` still says yes (R1-004).
 *
 * A `null` class is not a classification, so it is not `generated-heavy`
 * either; such an entry is unusable anyway.
 */
function isRecoveryApprovable(entry: RecoveryEntry): boolean {
  return entry.usable && entry.class === 'generated-heavy'
}

/**
 * Whether `input` confirms the approval of `entry`: an exact,
 * case-sensitive match against the short form of the digest the block
 * shows, and nothing else -- the gate every act on this surface has used
 * since slice 2. The request carries the entry's own full `sha256`, never
 * anything typed, and the shell re-derives the digest from its own handle
 * regardless.
 */
function isRecoveryApprovalConfirmed(entry: RecoveryEntry, input: string): boolean {
  const short = shortDigest(entry.sha256)
  if (short === '') return false
  return input === short
}

/**
 * One recovery entry's publication progress, tracked by the panel per
 * entry digest from the approval on -- the same three phases
 * {@link RowPublication} tracks for a candidate row, because the act that
 * follows is the same one: the existing `artifact_publish`, carrying the
 * approval `recovery_approve` returned.
 */
type RecoveryProgress =
  | { phase: 'approved'; approval: ArtifactApproval }
  | { phase: 'publishing'; approval: ArtifactApproval }
  | { phase: 'published'; publication: Publication }

const EMPTY_RECOVERY_PROGRESS: ReadonlyMap<string, RecoveryProgress> = new Map()

/**
 * First built-in harness adapter control panel (`docs/spike-log.md` §
 * Slice 3): pick a workspace, pick a built-in adapter and an approved
 * executable, send a size-capped prompt, and watch the resulting
 * structured event transcript.
 *
 * A sibling of `HarnessPanel` and `ApprovalSurface`, never nested inside
 * either: `App.tsx` mounts all three side by side. Every rendered piece of
 * agent output -- the echoed prompt, every event's text -- goes through
 * {@link PlainTextLine}, matching `HarnessPanel`'s own no-markup-sink
 * guarantee; a `tool-call` proposal is rendered as inert data only, never
 * as anything a click could execute (RCS-001-R6/R16/R18,
 * `docs/renderer-content-security.md`).
 *
 * Spike slice 4 adds the `pty-cli` adapter's degraded-fallback path on the
 * same surface: a fixed transport disclosure while a `pty` adapter is
 * selected, and the three `terminal-*` event kinds rendered as plain text
 * in the same transcript (`docs/spike-log.md` § Slice 4).
 */
export function AgentPanel() {
  const [workspace, setWorkspace] = useState<Workspace | null>(null)
  const [workspaceStatus, setWorkspaceStatus] = useState<string | null>(null)
  const [isPickingWorkspace, setIsPickingWorkspace] = useState(false)
  /**
   * ADR-0005 sub-slice 1i follow-up: remounts `DefinitionSection` (as its
   * own `key`, below) on every successful "Pick workspace," so its
   * internal state and its mount-time quiet scan are always fresh for
   * the workspace just picked. Bumped only in `handlePickWorkspace`'s own
   * success path, deliberately *not* wherever `workspace` itself changes
   * -- the mount-time `workspaceCurrent()` effect below also calls
   * `setWorkspace`, to display an already-active workspace from a
   * previous session, and that is not a pick: the backend's active
   * workspace does not depend on this component's own state catching up
   * to it, so `DefinitionSection`'s first, `workspace`-independent mount
   * already scans the right thing in that case. Keying on `workspace`'s
   * own identity directly would remount a second time regardless, for a
   * scan that could only ever repeat the first one's result.
   */
  const [definitionGeneration, setDefinitionGeneration] = useState(0)
  /** Bumped with `definitionGeneration` on a pick, not on a handoff resume: the section keeps its outcome. */
  const [handoffGeneration, setHandoffGeneration] = useState(0)

  const [adapters, setAdapters] = useState<AdapterDescriptor[]>([])
  const [adapterId, setAdapterId] = useState<string | null>(null)

  const [approvals, setApprovals] = useState<Approval[]>([])
  const [approvalId, setApprovalId] = useState<ApprovalId | null>(null)

  const [prompt, setPrompt] = useState('')

  const [activeId, setActiveId] = useState<ProcessId | null>(null)
  /**
   * How many `harness_spawn` calls this panel has in flight -- a count, not
   * a flag.
   *
   * A boolean here said "the last spawn to settle has settled", which is a
   * different fact from "no spawn is pending" the moment more than one can
   * exist: a spawn whose generation a later Start had already replaced
   * still cleared the flag in its own `finally`, and the run-active freeze
   * came off while a child process was live and another spawn was still
   * out (R3-034). `handleStart` refuses a second spawn outright now
   * (R3-033), so the count should never exceed one; it is kept as a count
   * because the value's *meaning* is "any spawn pending", and a flag can
   * only express that while exactly one exists.
   */
  const [pendingSpawns, setPendingSpawns] = useState(0)
  const isSpawning = pendingSpawns > 0
  const [badge, setBadge] = useState('idle')
  /**
   * RSP-001 D2: after an agent run ends, and only when the memory state is
   * `publication-pending`, the panel proposes publishing the memory. It
   * never publishes by itself: only the button calls `memory_publish`.
   */
  const [memoryProposal, setMemoryProposal] = useState<
    { kind: 'proposed' } | { kind: 'publishing' } | { kind: 'published' } | { kind: 'failed'; text: string } | null
  >(null)
  const memoryProposalRequest = useRef(0)
  /**
   * A publish started from the proposal is still running. A run end that
   * lands meanwhile must not clear it or invalidate its answer: the result
   * of an export that already ran is the user's to see.
   */
  const memoryPublishing = useRef(false)
  /**
   * A run ended while that publish was running. The publish may predate the
   * run's memory, so once it settles the status is read again and the
   * proposal is made if the memory is `publication-pending`.
   */
  const runEndedDuringPublish = useRef(false)
  useEffect(
    () => () => {
      memoryProposalRequest.current += 1
    },
    [],
  )
  const proposeMemoryPublish = useCallback(() => {
    // A publish from this panel's button, or from the Memory section's: the
    // shell reads without a fetch while one runs, so wait for it to settle.
    if (memoryPublishing.current || memoryPublishInFlight()) {
      runEndedDuringPublish.current = true
      return
    }
    memoryProposalRequest.current += 1
    const request = memoryProposalRequest.current
    setMemoryProposal(null)
    // The read after a run end reuses a fetch made in the last 30 seconds.
    memoryStatus({ reuseRecent: true }).then(
      (status) => {
        if (request !== memoryProposalRequest.current) return
        setMemoryProposal(
          status.binary === 'approved' && status.state === 'publication-pending' ? { kind: 'proposed' } : null,
        )
      },
      () => {
        if (request === memoryProposalRequest.current) setMemoryProposal(null)
      },
    )
  }, [])
  useEffect(
    () =>
      onMemoryPublishSettled(() => {
        // The panel's own publish settles through its own handler below.
        if (memoryPublishing.current || !runEndedDuringPublish.current) return
        runEndedDuringPublish.current = false
        proposeMemoryPublish()
      }),
    [proposeMemoryPublish],
  )
  const publishMemoryNow = () => {
    memoryProposalRequest.current += 1
    const request = memoryProposalRequest.current
    memoryPublishing.current = true
    runEndedDuringPublish.current = false
    setMemoryProposal({ kind: 'publishing' })
    memoryPublish().then(
      () => {
        memoryPublishing.current = false
        // Another publish (the Memory section's) may still run: the
        // listener above reads once it settles.
        const deferred = runEndedDuringPublish.current && !memoryPublishInFlight()
        if (deferred) runEndedDuringPublish.current = false
        if (request !== memoryProposalRequest.current) return
        setMemoryProposal({ kind: 'published' })
        if (!deferred) return
        // A run ended during the publish: read again, and propose if that
        // run left memory unpublished.
        memoryStatus({ reuseRecent: true }).then(
          (status) => {
            if (request !== memoryProposalRequest.current) return
            if (status.binary === 'approved' && status.state === 'publication-pending') {
              setMemoryProposal({ kind: 'proposed' })
            }
          },
          () => {
            // Nothing says whether that run left memory unpublished:
            // propose again rather than keep a "published" that covers
            // nothing about it.
            if (request === memoryProposalRequest.current) setMemoryProposal({ kind: 'proposed' })
          },
        )
      },
      (error: unknown) => {
        memoryPublishing.current = false
        // The failure stays shown with its Publish button, which is the
        // proposal the run end would have made.
        runEndedDuringPublish.current = false
        if (request === memoryProposalRequest.current) {
          setMemoryProposal({ kind: 'failed', text: memoryFailureSentence(error) })
        }
      },
    )
  }
  const [transcript, setTranscriptState] = useState<TranscriptState>(EMPTY_TRANSCRIPT)
  /** The rich messages shown as plain text for the transcript's node budget (S11). */
  const pastRichBudget = useMemo(() => entriesPastRichBudget(transcript.entries), [transcript.entries])
  /**
   * The transcript as every write so far has left it, ahead of the render
   * that shows it (S13): a launch keeps the outgoing run's transcript from
   * here, since its click's render can be a frame behind one queued in the
   * same tick. Written only by {@link updateTranscript}, beside the state
   * it mirrors.
   */
  const transcriptRef = useRef<TranscriptState>(EMPTY_TRANSCRIPT)
  /**
   * Every transcript write: `update` gets the latest transcript, queued
   * writes included, and its result is both rendered and mirrored in
   * {@link transcriptRef}. Writes keep the order they are made in, as the
   * state updaters they replace did.
   */
  const updateTranscript = useCallback((update: (current: TranscriptState) => TranscriptState) => {
    const next = update(transcriptRef.current)
    transcriptRef.current = next
    setTranscriptState(next)
  }, [])
  const [error, setError] = useState<BannerError | null>(null)
  /**
   * True while the switch section's prepare is in flight: the shell holds
   * the launch slot for it and may be stopping the live run, so Start and
   * the workspace pick wait, as the shell would refuse them `run-active`.
   */
  const [switchPreparing, setSwitchPreparing] = useState(false)
  /**
   * The loader-table host picked in the switch-check line for the picked
   * adapter, or `null`: what the switch section's prepare sends as the
   * host of a target bound to none.
   */
  const [switchHost, setSwitchHost] = useState<string | null>(null)

  /**
   * True from the Start click until the run ends (its terminal `state`
   * frame, or a successful stop) or the spawn is rejected. While true, the
   * workspace, adapter and approval controls are disabled and their
   * handlers ignore input: the transport disclosure derives from the
   * selected adapter, so a selection change under a streaming run would
   * hide the disclosure while pty output keeps arriving (slice 4 review,
   * R3-005). A rejected stop leaves the run -- and this -- as it was.
   */
  const runActive = isSpawning || activeId !== null

  /**
   * The same fact as {@link runActive}, readable synchronously.
   *
   * `runActive` is a render value, so every handler closes over the value
   * from the render it was created in -- one render behind a run that has
   * just started. `handleStart` raises the pending-spawn count inside a
   * click handler, so two clicks batched into one tick (Start, then a
   * remedy, with no re-render between them) reach a remedy handler whose
   * `runActive` still reads `false` **and** a remedy button whose
   * `disabled` has not been recomputed either. Both halves of the freeze
   * were one render stale at the same moment, which left the handler-side
   * `runActive` check unable to refuse anything a click could actually
   * deliver -- deleting it left the whole suite green, because nothing
   * could reach it.
   *
   * The ref is set synchronously where the run starts, so the refusal is
   * available in the tick the race happens in. **`handleStart` reads it
   * too** (R3-033): Start is one of those entry points, it carries the same
   * one-render-stale `disabled`, and the second click on it does not open a
   * remedy but a second child process -- one whose id the generation check
   * then discards, leaving a running process with no active id, no Stop
   * button and no transcript.
   *
   * **It is cleared synchronously too, at every place the run stops being
   * in flight**, and not by an effect mirroring {@link runActive}. An
   * effect was what cleared it, and an effect runs *after* the commit it
   * belongs to: React had already painted the run's end -- the badge
   * reading its terminal token, Start enabled again -- while this still
   * read `true`. A Start click landing in that window reached
   * `handleStart`, was refused by a run that had already ended, and
   * spawned nothing, silently; the user's click simply did not happen.
   * The window opens whenever React's scheduler yields between the commit
   * and the passive-effect flush, which is why it never reproduced in
   * isolation and cost this file an intermittent second-Start failure in
   * three of its multi-run tests (slice 5e review, R3-071 -- the
   * `selectOption` race the log blamed is not it: every one of those
   * failures is downstream of a selection the helper already asserted,
   * and the first run of each had spawned).
   *
   * There are exactly three places a run stops being in flight, and each
   * clears this beside the state update it mirrors: the terminal `state`
   * frame in `handleFrame`, a confirmed stop in `handleStop`, and a
   * rejected spawn in `launchRun` (Start's, or a switch restart's that
   * spawned nothing) -- the last two after their generation
   * check, so a spawn or a stop a later Start already replaced clears
   * nothing (R3-034's rule, applied to the ref rather than to a flag).
   * `handleStop`'s check was added by the scoped re-review (R3-071b): the
   * clear alone, without it, released the freeze while the **next** run's
   * child was live, which is the one thing this ref must never do.
   *
   * **That invariant is held by a guard over this file's own source**, not
   * only by the three tests that reach the three sites: `AgentPanel.test.tsx`
   * reads this module through Vite's `?raw` and asserts that every
   * `setActiveId(null)` here sits beside a `runActiveRef.current = false`,
   * and that the only other `setActiveId` call is the one that raises an
   * id. A fourth clearing site added later is the failure mode no timing
   * test can reach, and that is exactly how `handleStop` came to be the
   * one async handler on this panel without a generation check.
   *
   * The conservative lag the remedy handlers want is still there, and it
   * always came from the other half of their guard: they read
   * `runActiveRef.current || runActive`, and `runActive` is the render
   * value, one render behind. `handleStart` reads the ref alone because
   * it is the one entry point whose refusal costs a dropped click rather
   * than a deferred remedy. The shell refuses independently either way --
   * `misplaced_remedy` holds the publication surface lock and re-checks
   * `any_running()` itself -- so this guard exists to make the surface
   * answer the same way the shell does, not to be the only thing standing
   * between a click and a moved file. What it must never do is go false
   * while a run is live, which is why {@link pendingSpawns} counts rather
   * than flags (R3-034).
   */
  const runActiveRef = useRef(false)

  /**
   * The line the operator types to answer a live pseudo-terminal child
   * (#187). Kept across runs like {@link prompt}; cleared only by a send of
   * it the shell confirmed for the run it was sent to.
   */
  const [terminalLine, setTerminalLine] = useState('')
  /**
   * True while one `harness_send_input` call is pending: the terminal
   * input controls are disabled and the field is held, so a second send
   * waits for the first to settle and the child receives them in order.
   * One flag for the panel, not one per run: at most one send exists at a
   * time, so the flag a late answer clears is always its own.
   */
  const [sendingInput, setSendingInput] = useState(false)
  /**
   * The same fact as {@link sendingInput}, readable synchronously: two
   * clicks dispatched before the disabled state renders must still send
   * once, the {@link runActiveRef} rule applied to this one control group.
   */
  const sendingInputRef = useRef(false)

  /**
   * Tracks whether this component instance is still mounted, guarding
   * every async continuation below against a post-unmount state update --
   * mirrors `HarnessPanel`/`ApprovalSurface`'s own `mountedRef` (R3-001).
   */
  const mountedRef = useRef(true)
  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
    }
  }, [])

  useEffect(() => {
    workspaceCurrent()
      .then((current) => {
        if (!mountedRef.current) return
        setWorkspace(current)
      })
      .catch((currentError: unknown) => {
        if (!mountedRef.current) return
        setError(isShellError(currentError) ? currentError : 'unexpected')
      })
  }, [])

  /**
   * The outbox's status for the active workspace (`docs/spike-log.md` §
   * Slice 5), or `null` while unknown or while no workspace is active.
   */
  const [outbox, setOutbox] = useState<OutboxStatus | null>(null)

  /**
   * The sequence number of the most recently *started* `outbox_status`
   * fetch -- the same sequenced-fetch pattern as `approvals_list` below
   * (R3-008): the mount-time fetch and a pick-time fetch can be in flight
   * together, and only the latest one's response is applied.
   */
  const latestOutboxStatusRequestRef = useRef(0)

  /**
   * Fetches the outbox status: on mount, and again after a successful
   * workspace pick. A `workspace-unavailable` rejection is the shell's
   * answer while no workspace is active -- the panel already shows that no
   * workspace is picked, so it clears the line and raises no alert; any
   * other rejection reaches the banner like every other mount-time fetch.
   * A stable callback, so the mount effect below can list it as its one
   * dependency.
   */
  const refreshOutboxStatus = useCallback(() => {
    const requestId = (latestOutboxStatusRequestRef.current += 1)
    outboxStatus()
      .then((status) => {
        if (!mountedRef.current) return
        if (requestId !== latestOutboxStatusRequestRef.current) return
        setOutbox(status)
      })
      .catch((statusError: unknown) => {
        if (!mountedRef.current) return
        if (requestId !== latestOutboxStatusRequestRef.current) return
        if (isShellError(statusError) && statusError.code === 'workspace-unavailable') {
          setOutbox(null)
          return
        }
        setError(isShellError(statusError) ? statusError : 'unexpected')
      })
  }, [])

  useEffect(() => {
    refreshOutboxStatus()
  }, [refreshOutboxStatus])

  /**
   * The active project's publications (`docs/spike-log.md` § Slice 5b):
   * every record `publications_list` returned after the shell's restart
   * replay, or `null` while unknown or while no workspace is active. A
   * publication this panel completes is merged in directly from
   * `artifact_publish`'s own response.
   */
  const [publications, setPublications] = useState<Publication[] | null>(null)

  /**
   * The sequence number of the most recently *started* `publications_list`
   * fetch -- the same sequenced-fetch pattern as `outbox_status` above
   * (R3-008): only the latest fetch's response is applied.
   */
  const latestPublicationsRequestRef = useRef(0)

  /**
   * Fetches the project's publications: on mount, and again after a
   * successful workspace pick (a new workspace is another project's
   * Catalog). A `workspace-unavailable` rejection is the shell's answer
   * while no workspace is active -- no table and no alert, as for the
   * outbox status; any other rejection reaches the banner.
   */
  const refreshPublications = useCallback(() => {
    const requestId = (latestPublicationsRequestRef.current += 1)
    publicationsList()
      .then((records) => {
        if (!mountedRef.current) return
        if (requestId !== latestPublicationsRequestRef.current) return
        setPublications(records)
      })
      .catch((listError: unknown) => {
        if (!mountedRef.current) return
        if (requestId !== latestPublicationsRequestRef.current) return
        if (isShellError(listError) && listError.code === 'workspace-unavailable') {
          setPublications(null)
          return
        }
        setError(isShellError(listError) ? listError : 'unexpected')
      })
  }, [])

  useEffect(() => {
    refreshPublications()
  }, [refreshPublications])

  /**
   * Each managed kind's state (slice 5c, HAP-001 D18): the guidance note
   * the user named at the workspace root and the fixed `.gitignore`, with
   * the snapshots recorded for each. `null` status means unknown -- no
   * workspace, or a fetch that did not answer -- and renders no status line.
   */
  const [managed, setManaged] = useState<Record<GuidanceKind, ManagedFileState>>(EMPTY_GUIDANCE)

  /**
   * The guidance file the section is currently about: the last name the
   * shell itself answered for, kept as a ref so the stable fetch callbacks
   * below never close over a stale name. It follows the shell's own answer
   * and never the typed draft (slice 5c review, R1-004/R3-005): a name the
   * shell refuses with `guidance-file-invalid` must not become the name the
   * automatic fetches reuse with `surfaceError: false`, where the same
   * rejection would be swallowed and the section's status line, Preview,
   * Remove and every Restore would silently vanish. The input's own draft is
   * `guidanceFileDraft` state; leaving the field or pressing Enter commits
   * it, and only an accepted commit moves this ref.
   */
  const guidanceFileRef = useRef(DEFAULT_GUIDANCE_FILE)
  const [guidanceFileDraft, setGuidanceFileDraft] = useState(DEFAULT_GUIDANCE_FILE)

  /**
   * The generation of the guidance section's context: the workspace it is
   * about and the file name it is about. Bumped by a workspace pick and by
   * a committed file name, the same generation guard `spawnGenerationRef`
   * puts on a run's continuations (slice 5c review, R1-001). A
   * `guidance_preview` that resolves after either has moved is dropped
   * rather than opening a write block bound to the previous project's file,
   * digest and gate -- facts the shell's own `fileSha256` binding cannot
   * tell apart when two projects share a byte-identical `AGENTS.md` from
   * one template.
   */
  const guidanceContextRef = useRef(0)

  /**
   * The sequence number of the most recently *started* `guidance_status`
   * and `guidance_snapshots` fetch, per kind -- the same sequenced-fetch
   * pattern as `outbox_status` above (R3-008), counted per kind so the two
   * kinds' fetches never invalidate each other. A response that is no
   * longer the latest for its kind is silently dropped.
   */
  const latestGuidanceStatusRef = useRef<Record<GuidanceKind, number>>({ guidance: 0, ignore: 0 })
  const latestGuidanceSnapshotsRef = useRef<Record<GuidanceKind, number>>({
    guidance: 0,
    ignore: 0,
  })

  /**
   * Fetches one kind's status. `surfaceError` separates the two callers:
   * an automatic refresh -- on mount, after a workspace pick, after a
   * write -- is not a user act, so a rejection only clears the line (no
   * workspace is the ordinary case, and the missing workspace is already
   * visible); a refresh the user asked for by committing a file name shows
   * the rule's own message in the banner and leaves the previous line
   * standing, since nothing about the previously shown file changed.
   */
  const fetchGuidanceStatus = useCallback(
    (kind: GuidanceKind, file: string | undefined, surfaceError: boolean) => {
      const requestId = (latestGuidanceStatusRef.current[kind] += 1)
      guidanceStatus(kind, file)
        .then((status) => {
          if (!mountedRef.current) return
          if (requestId !== latestGuidanceStatusRef.current[kind]) return
          // The committed name follows the shell's own answer, never the
          // typed draft (R1-004/R3-005): a refused name never gets this far,
          // so it can never become the name a later automatic fetch reuses.
          if (kind === 'guidance') guidanceFileRef.current = status.file
          setManaged((previous) => withManagedFile(previous, kind, (state) => ({ ...state, status })))
        })
        .catch((statusError: unknown) => {
          if (!mountedRef.current) return
          if (requestId !== latestGuidanceStatusRef.current[kind]) return
          if (!surfaceError) {
            setManaged((previous) =>
              withManagedFile(previous, kind, (state) => ({ ...state, status: null })),
            )
            return
          }
          setError(isShellError(statusError) ? statusError : 'unexpected')
        })
    },
    [],
  )

  /**
   * Fetches one kind's snapshots, newest first. Sequenced per kind like the
   * status fetch. Every caller is an automatic refresh -- the listing is
   * never a user act of its own -- so a rejection empties the table
   * silently rather than raising a banner the user cannot act on; a
   * command the user *did* ask for reports its own `snapshot-unavailable`.
   */
  const fetchGuidanceSnapshots = useCallback((kind: GuidanceKind) => {
    const requestId = (latestGuidanceSnapshotsRef.current[kind] += 1)
    guidanceSnapshots(kind)
      .then((snapshots) => {
        if (!mountedRef.current) return
        if (requestId !== latestGuidanceSnapshotsRef.current[kind]) return
        // A payload that is not the list the contract promises renders as
        // no table rather than throwing mid-render and taking the whole
        // panel down with it -- the same fail-safe-to-nothing discipline
        // `handleFrame` applies to a frame it does not recognize.
        const listed = Array.isArray(snapshots) ? snapshots : []
        setManaged((previous) =>
          withManagedFile(previous, kind, (state) => ({ ...state, snapshots: listed })),
        )
      })
      .catch(() => {
        if (!mountedRef.current) return
        if (requestId !== latestGuidanceSnapshotsRef.current[kind]) return
        setManaged((previous) => withManagedFile(previous, kind, (state) => ({ ...state, snapshots: [] })))
      })
  }, [])

  /**
   * Both kinds' status and snapshots: on mount, and again after a
   * successful workspace pick (the managed files are the project's, like
   * its outbox and its Catalog). The guidance kind is asked about the
   * committed file name; the ignore kind takes no file at all.
   */
  const refreshGuidance = useCallback(() => {
    fetchGuidanceStatus('guidance', guidanceFileRef.current, false)
    fetchGuidanceStatus('ignore', undefined, false)
    fetchGuidanceSnapshots('guidance')
    fetchGuidanceSnapshots('ignore')
  }, [fetchGuidanceStatus, fetchGuidanceSnapshots])

  useEffect(() => {
    refreshGuidance()
  }, [refreshGuidance])

  /** The pending guidance write the user is disposing of, or `null` while no block is open. */
  const [guidanceWrite, setGuidanceWrite] = useState<GuidanceWrite | null>(null)

  /**
   * The digest the user has typed into the guidance write block. Only ever
   * set from the input's own change events -- never from a proposal, a file
   * name, a candidate, or any other harness-originated string (TM-001-R1).
   */
  const [guidanceInput, setGuidanceInput] = useState('')

  /** The last completed write's result line, or `null` while none has completed since the section was reset. */
  const [guidanceResult, setGuidanceResult] = useState<string | null>(null)

  /** True while a guidance preview, apply, removal or restore is in flight (one at a time). */
  const [guidanceBusy, setGuidanceBusy] = useState(false)

  /**
   * The same flag as `guidanceBusy`, set synchronously so a second click
   * landing before React has re-rendered the disabled button is still
   * refused -- the write must happen once per confirmed gate, never twice.
   */
  const guidanceBusyRef = useRef(false)

  /**
   * True while a `guidance_pin` is in flight. Pin has its own flag rather
   * than sharing `guidanceBusy`, because it stays live while a run is active
   * and writes no project file -- but it is still one at a time (slice 5c
   * review, R3-013): a double-click must pin once, and with only one call in
   * flight no slow answer can land on top of a newer one. The ref is set
   * synchronously so the second click of a double-click is refused before
   * React has re-rendered the disabled button.
   */
  const guidancePinBusyRef = useRef(false)
  const [guidancePinBusy, setGuidancePinBusy] = useState(false)

  /**
   * The active project's wrong-root state (slice 5d, HAP-001 D16): the
   * output-discipline report `wrongroot_status` answered, or `null` while
   * unknown; the findings the last scan left standing; the last scan's own
   * summary line, or `null` while none has run since the section was reset;
   * and the last remedy's receipt.
   */
  const [wrongRoot, setWrongRoot] = useState<WrongRootStatus | null>(null)
  const [misplaced, setMisplaced] = useState<MisplacedRow[]>([])
  const [scanSummary, setScanSummary] = useState<string | null>(null)
  const [remedyResult, setRemedyResult] = useState<string | null>(null)

  /**
   * Why the findings table is empty, when it is empty for a reason other
   * than "nothing is misplaced": `unavailable` when `misplaced_list` did
   * not answer or did not answer a list, `dropped` when it answered a list
   * some of whose rows were not findings. `null` when the listing is
   * exactly what the shell reported.
   *
   * An empty table is the same picture as a clean project, so the reason
   * has to be carried separately and stated -- this is the one surface
   * where "I found nothing" and "I could not look" must never render alike.
   */
  const [misplacedFault, setMisplacedFault] = useState<'unavailable' | 'dropped' | null>(null)

  /**
   * The generation of the wrong-root section's context: the workspace it is
   * about. Bumped by a workspace pick, the same generation guard
   * `guidanceContextRef` puts on the guidance section and
   * `spawnGenerationRef` on a run's continuations (slice 5c review,
   * R1-001). A scan or a remedy that resolves after the user has picked
   * another project is dropped whole rather than posting one project's
   * findings, counts or receipt under the next -- the shell's own
   * name-and-digest binding cannot tell two projects apart whose
   * `docs/report.pdf` came byte-identical from one template.
   */
  const wrongRootContextRef = useRef(0)

  /**
   * The sequence number of the most recently *started* `wrongroot_status`
   * and `misplaced_list` fetch -- the same sequenced-fetch pattern as
   * `outbox_status` above (R3-008): only the latest fetch's response is
   * applied.
   */
  const latestWrongRootStatusRef = useRef(0)
  const latestMisplacedRef = useRef(0)

  /**
   * Fetches the output-discipline report. An automatic refresh -- on mount,
   * after a workspace pick, after a scan, after a remedy -- is not a user
   * act, so a rejection only clears the line rather than raising a banner
   * the user cannot act on, exactly as the guidance fetches and the outbox
   * status line do.
   */
  const refreshWrongRootStatus = useCallback(() => {
    const context = wrongRootContextRef.current
    const requestId = (latestWrongRootStatusRef.current += 1)
    wrongRootStatus()
      .then((status) => {
        if (!mountedRef.current) return
        if (context !== wrongRootContextRef.current) return
        if (requestId !== latestWrongRootStatusRef.current) return
        setWrongRoot(status)
      })
      .catch(() => {
        if (!mountedRef.current) return
        if (context !== wrongRootContextRef.current) return
        if (requestId !== latestWrongRootStatusRef.current) return
        setWrongRoot(null)
      })
  }, [])

  /**
   * Fetches the findings the last scan left standing. Sequenced and
   * generation-guarded like the status fetch. A payload that is not the
   * list the contract promises becomes no rows rather than throwing
   * mid-render and taking the whole panel down with it -- the
   * fail-safe-to-nothing discipline `handleFrame`, `fetchGuidanceSnapshots`
   * and `handleListOutbox` already apply -- and each row is checked
   * ({@link isMisplacedRow}) before it is allowed to render, since the
   * list-level guard says nothing about what is in the list.
   *
   * Unlike the status fetch, this one is **not silent when it fails**. It
   * raises no banner (an automatic refresh is not a user act, and the user
   * has nothing to retry) but it does record why the table is empty, so
   * "the findings could not be read" never renders as "nothing is
   * misplaced". Every path sets the fault, including the success path,
   * which clears it.
   */
  const refreshMisplaced = useCallback(() => {
    const context = wrongRootContextRef.current
    const requestId = (latestMisplacedRef.current += 1)
    misplacedList()
      .then((rows) => {
        if (!mountedRef.current) return
        if (context !== wrongRootContextRef.current) return
        if (requestId !== latestMisplacedRef.current) return
        if (!Array.isArray(rows)) {
          setMisplaced([])
          setMisplacedFault('unavailable')
          return
        }
        const findings = rows.filter(isMisplacedRow)
        setMisplaced(findings)
        setMisplacedFault(findings.length === rows.length ? null : 'dropped')
      })
      .catch(() => {
        if (!mountedRef.current) return
        if (context !== wrongRootContextRef.current) return
        if (requestId !== latestMisplacedRef.current) return
        setMisplaced([])
        setMisplacedFault('unavailable')
      })
  }, [])

  /**
   * Both wrong-root fetches: on mount, again after a successful workspace
   * pick (the findings are the project's, and the shell clears them when
   * the active workspace changes), and again after every scan and every
   * remedy.
   */
  const refreshWrongRoot = useCallback(() => {
    refreshWrongRootStatus()
    refreshMisplaced()
  }, [refreshWrongRootStatus, refreshMisplaced])

  useEffect(() => {
    refreshWrongRoot()
  }, [refreshWrongRoot])

  /** True while a `wrongroot_scan` is in flight (one at a time). */
  const [isScanning, setIsScanning] = useState(false)

  /**
   * The same flag as `isScanning`, set synchronously so a second click
   * landing before React has re-rendered the disabled button starts no
   * second walk.
   */
  const scanBusyRef = useRef(false)

  /**
   * The identity of the row whose quarantine confirmation block is open, or
   * `null` -- the name **and** the full digest, which is the same pair
   * `misplaced_remedy` binds a request to.
   *
   * The block used to be bound by name alone. The section refetches on
   * every scan and on every run-end `misplaced` frame, and a run-end frame
   * arrives without the user doing anything at all: a refetch that returned
   * the same name at different bytes swapped the identity facts inside an
   * open confirmation -- the digest the user was part-way through reading
   * and typing among them -- while the block stayed open and looked
   * unchanged. Binding to the pair means the block the user opened either
   * still names the finding they opened it for, or it is gone. It closes
   * rather than re-binds: the facts they had read no longer describe
   * anything, and the decision has to be taken again on the new ones.
   */
  const [quarantining, setQuarantining] = useState<{ name: string; sha256: string } | null>(null)

  /**
   * The digest the user has typed into the quarantine block. Only ever set
   * from the input's own change events -- never from a finding's name, its
   * digest, or any other harness- or project-originated string (TM-001-R1).
   */
  const [quarantineInput, setQuarantineInput] = useState('')

  /** True while a `misplaced_remedy` is in flight (one at a time, whichever remedy). */
  const [remedyBusy, setRemedyBusy] = useState(false)

  /**
   * The same flag as `remedyBusy`, set synchronously so a second click
   * landing before React has re-rendered the disabled buttons is still
   * refused -- a remedy must run once per choice, never twice, and
   * quarantine removes the original.
   */
  const remedyBusyRef = useRef(false)

  /**
   * True once a remedy has been in flight past
   * {@link REMEDY_UNANSWERED_NOTICE_MS} and until it settles: what turns a
   * silently frozen section into one that has said why (R3-042).
   */
  const [remedyUnanswered, setRemedyUnanswered] = useState(false)

  /**
   * Closes the quarantine confirmation block and clears its typed gate.
   * The two always move together -- a gate that outlived its block would
   * pre-fill the next one, which is exactly what TM-001-R1 forbids -- so
   * they are cleared from one place rather than from each of the four that
   * close the block.
   */
  const closeQuarantineBlock = useCallback(() => {
    setQuarantining(null)
    setQuarantineInput('')
  }, [])

  /**
   * The active project's Catalog repair state (slice 5e; HAP-001-R23, R39,
   * R40): the plan `catalog_repair_preview` answered, or `null` while none
   * has been asked for or the last one could not be read; whether that
   * absence is a fault rather than "nothing asked yet"; the digest typed
   * into the repair gate; and the last completed repair's receipt.
   */
  const [catalogPreview, setCatalogPreview] = useState<CatalogRepairPreview | null>(null)
  const [catalogFault, setCatalogFault] = useState(false)
  /**
   * The digest the user has typed into the repair gate. Only ever set from
   * the input's own change events -- never from the preview, a drop's
   * publication identity, or any other harness-originated string
   * (TM-001-R1).
   */
  const [catalogInput, setCatalogInput] = useState('')
  const [catalogResult, setCatalogResult] = useState<string | null>(null)

  /**
   * True while a `catalog_repair_preview` is in flight, and the same flag
   * set synchronously so a second click landing before React has
   * re-rendered the disabled button starts no second read. The preview is
   * the section's **read**: it is not among the commands the shell refuses
   * with `run-active`, so it stays live while a run is active, exactly as
   * Scan does (slice 5e, D4).
   *
   * It is not lock-free, and this said it was (R1-009):
   * `catalog_repair_preview_for` takes the publication surface lock for
   * the length of the replay -- not against staleness but against tearing,
   * since a replay racing an append reads a half-written line and calls
   * the Catalog corrupt. What it takes no part in is the **run** freeze.
   */
  const [catalogPreviewBusy, setCatalogPreviewBusy] = useState(false)
  const catalogPreviewBusyRef = useRef(false)

  /**
   * The same pair for the **write**. A repair rewrites a file inside the
   * project, so it is frozen while a run is active -- the shell refuses it
   * with `run-active` in the same window -- and it runs once per confirmed
   * gate, never twice.
   */
  const [catalogRepairBusy, setCatalogRepairBusy] = useState(false)
  const catalogRepairBusyRef = useRef(false)

  /**
   * The generation of the Catalog block's context: the workspace it is
   * about. Bumped by a workspace pick, the guard `guidanceContextRef` and
   * `wrongRootContextRef` already put on their sections. A preview or a
   * repair that resolves after the user has picked another project is
   * dropped whole rather than posting one project's plan, receipt or
   * digest binding under the next -- and the digest binding is exactly the
   * fact that two projects whose catalogs came byte-identical from one
   * template cannot be told apart by.
   */
  const catalogContextRef = useRef(0)

  /**
   * This device's recovery entries (slice 5e, HAP-001-R18), each entry's
   * publication progress from its approval on, and why the table is short
   * or empty when it is empty for a reason other than "there are none".
   */
  const [recovery, setRecovery] = useState<RecoveryEntry[]>([])
  /**
   * Why the table is short or empty for a reason other than "there are
   * none". `no-workspace` is idle -- nothing was read because nothing
   * could be asked -- and is a different fact from `unavailable`, a read
   * that was made and failed (R1-007).
   */
  const [recoveryFault, setRecoveryFault] = useState<
    'unavailable' | 'no-workspace' | 'dropped' | null
  >(null)
  const [recoveryProgress, setRecoveryProgress] =
    useState<ReadonlyMap<string, RecoveryProgress>>(EMPTY_RECOVERY_PROGRESS)

  /** The digest of the entry whose approval block is open, or `null`. */
  const [approvingRecovery, setApprovingRecovery] = useState<string | null>(null)

  /**
   * The digest the user has typed into the recovery approval gate. Only
   * ever set from the input's own change events -- never from an entry's
   * digest, its provenance, or any other harness-originated string
   * (TM-001-R1).
   */
  const [recoveryInput, setRecoveryInput] = useState('')

  /**
   * True while a `recovery_approve` or the `artifact_publish` that follows
   * one is in flight, and the same flag set synchronously so a second click
   * landing before React has re-rendered the disabled buttons is still
   * refused. Both are writes and both freeze while a run is active; the
   * listing beside them does not.
   */
  const [recoveryBusy, setRecoveryBusy] = useState(false)
  const recoveryBusyRef = useRef(false)

  /** The generation of the Recovery block's context, bumped by a workspace pick like the Catalog block's. */
  const recoveryContextRef = useRef(0)

  /**
   * The sequence number of the most recently *started* `recovery_list`
   * fetch -- the sequenced-fetch pattern every listing here uses (R3-008):
   * only the latest fetch's response is applied.
   */
  const latestRecoveryRef = useRef(0)

  /**
   * Fetches this device's recovery entries: on mount, and again after a
   * successful workspace pick. An automatic refresh is not a user act, so a
   * rejection raises no banner -- but it does record *why* the table is
   * empty, the `misplaced_list` discipline: "there are none" and "they
   * could not be read" are opposite facts on a surface whose whole job is
   * to say what survived.
   */
  const refreshRecovery = useCallback(() => {
    const context = recoveryContextRef.current
    const requestId = (latestRecoveryRef.current += 1)
    recoveryList()
      .then((entries) => {
        if (!mountedRef.current) return
        if (context !== recoveryContextRef.current) return
        if (requestId !== latestRecoveryRef.current) return
        if (!Array.isArray(entries)) {
          setRecovery([])
          setRecoveryFault('unavailable')
          return
        }
        const listed = entries.filter(isRecoveryEntry)
        setRecovery(listed)
        setRecoveryFault(listed.length === entries.length ? null : 'dropped')
      })
      .catch((listError: unknown) => {
        if (!mountedRef.current) return
        if (context !== recoveryContextRef.current) return
        if (requestId !== latestRecoveryRef.current) return
        setRecovery([])
        // Idle is not a failure (R1-007): `workspace-unavailable` is the
        // shell's answer while no workspace is active, the same answer
        // `outbox_status` and `publications_list` give, and each of those
        // has always met it with its own quiet state rather than the fault
        // line. Told apart here so the fault line keeps meaning "a read
        // was made and it failed".
        setRecoveryFault(
          isShellError(listError) && listError.code === 'workspace-unavailable'
            ? 'no-workspace'
            : 'unavailable',
        )
      })
  }, [])

  useEffect(() => {
    refreshRecovery()
  }, [refreshRecovery])

  /**
   * Closes the recovery approval block and clears its typed gate. The two
   * always move together -- a gate that outlived its block would pre-fill
   * the next one, which is what TM-001-R1 forbids -- so they are cleared
   * from one place, the {@link closeQuarantineBlock} shape.
   */
  const closeRecoveryApproval = useCallback(() => {
    setApprovingRecovery(null)
    setRecoveryInput('')
  }, [])

  useEffect(() => {
    adaptersList()
      .then((list) => {
        if (!mountedRef.current) return
        setAdapters(list)
      })
      .catch((listError: unknown) => {
        if (!mountedRef.current) return
        setError(isShellError(listError) ? listError : 'unexpected')
      })
  }, [])

  /**
   * The sequence number of the most recently *started* `approvals_list`
   * fetch, mirroring `HarnessPanel`'s own sequenced-fetch pattern
   * (R3-008): a response is only applied if it is still the latest one in
   * flight, otherwise it is a stale response from an earlier fetch and is
   * silently dropped.
   */
  const latestApprovalsRequestRef = useRef(0)

  /**
   * Fetches the approvals on record: on mount, and again whenever an
   * approve or revoke is recorded anywhere on the page (#182) -- the
   * Executable approval region is a sibling with its own state, so without
   * this the select kept offering the list it saw at mount until a restart.
   */
  const refreshApprovals = useCallback(() => {
    const requestId = (latestApprovalsRequestRef.current += 1)
    approvalsList()
      .then((records) => {
        if (!mountedRef.current) return
        if (requestId !== latestApprovalsRequestRef.current) return
        setApprovals(records)
      })
      .catch((listError: unknown) => {
        if (!mountedRef.current) return
        if (requestId !== latestApprovalsRequestRef.current) return
        setError(isShellError(listError) ? listError : 'unexpected')
      })
  }, [])

  useEffect(() => {
    refreshApprovals()
    return onApprovalsChanged(refreshApprovals)
  }, [refreshApprovals])

  /**
   * The chosen approval, only while the list still holds it as active and
   * its executable as present (#182, #184). A revocation recorded elsewhere
   * withdraws it from the select, and a file the shell found gone or
   * changed disables its option;
   * the stale id left in `approvalId` must not keep Start enabled for a
   * launch the gate would deny. Derived rather than cleared: nothing
   * writes the selection while a run is active, as before.
   */
  const chosenApprovalId = approvals.some(
    (approval) => approval.approvalId === approvalId && isLaunchableApproval(approval),
  )
    ? approvalId
    : null

  /**
   * The id of the current generation's run once known, or `null` while
   * the spawn is still in flight. Set when `harnessSpawn` resolves and
   * cleared only when the next Start bumps the generation -- deliberately
   * *not* when the run ends, so a same-channel frame carrying a foreign
   * id is still dropped after the run's terminal `state` frame or a
   * successful stop, while a trailing frame carrying the run's own id is
   * still applied (R1-011/R3-011). A ref rather than state: `handleFrame`
   * is a stable `useCallback(..., [])` and must never close over a stale
   * value. Whether the run is *running* is `activeId` state plus
   * `runEndedRef`, not this.
   */
  const runIdRef = useRef<ProcessId | null>(null)

  /**
   * Per-spawn generation token (R1-001/R3-001). Incremented on every Start
   * before `harnessSpawn` is called, and captured in the closure of that
   * spawn's own Channel `onmessage` -- so a frame from an earlier run's
   * channel is rejected by its generation alone, whatever its timing and
   * whatever id it carries, and never by relying on the new run's id
   * already being known.
   */
  const spawnGenerationRef = useRef(0)

  /**
   * The outgoing run's transcript and candidates while a launch is
   * pending, or `null` (S13, S8): set when the launch begins, written by
   * that run's frames, fetches and publication lines, and cleared when the
   * launch is accepted, which discards them, or when it starts nothing,
   * which puts them back on screen.
   */
  const outgoingRunRef = useRef<OutgoingRun | null>(null)

  /**
   * The run whose transcript a launch that started nothing put back on
   * screen, or `null` when the transcript on screen is the current
   * generation's own (S13). Its frames still reach that transcript (S8).
   * The next launch's outgoing run: after a restart held for review,
   * "Start anyway" replaces that run's transcript, not the held launch's.
   */
  const restoredRunRef = useRef<TranscriptRun | null>(null)

  /**
   * True once the current generation's run has ended: its terminal `state`
   * frame was applied, or a stop succeeded. A terminal frame can arrive
   * before `harnessSpawn` itself resolves (an instantly exiting process),
   * so the resolve handler consults this and never marks such a run
   * active after the fact (R3-002).
   */
  const runEndedRef = useRef(true)

  /**
   * The recovery of the kept run while its attachment is pending, or `null`
   * (RM-4, S15): its generation, and the step that takes back everything it
   * put on screen. A Start, a switch restart, a handoff resume or a
   * workspace pick made meanwhile wins over it ({@link abandonRecovery}).
   */
  const recoveryRef = useRef<{ generation: number; rollback: () => void } | null>(null)

  /**
   * False once anything a recovery must yield to has happened on this
   * panel -- a launch or a workspace pick -- so a kept-run answer landing
   * after it starts no recovery (RM-4).
   */
  const recoveryOpenRef = useRef(true)

  /**
   * The generation of a recovered run that had already ended when the panel
   * asked for it (RM-4): its terminal frame is a replay, and the memory
   * proposal a run's end makes is not made again for it. Candidates and
   * wrong-root refreshes are read-only and are repeated.
   */
  const replayedEndGenerationRef = useRef<number | null>(null)

  /**
   * The current run's candidates table (`docs/spike-log.md` § Slice 5):
   * the rows `candidates_list` returned for the run id the run's own
   * `candidates` event named, with that run id, or `null` until then.
   * Cleared by the next Start along with the transcript, so a new run never
   * shows the previous run's inventory beside its own output.
   */
  const [candidates, setCandidates] = useState<CandidatesInventory | null>(null)

  /**
   * The candidates table as every write so far has left it, ahead of the
   * render that shows it (S8): a launch keeps the outgoing run's table from
   * here, as it keeps its transcript from {@link transcriptRef}. Written
   * only by {@link showCandidates}, beside the state it mirrors.
   */
  const candidatesRef = useRef<CandidatesInventory | null>(null)

  /**
   * The sequence number of the most recently *started* `candidates_list`
   * fetch for the table on screen (R3-008 pattern): only the latest
   * fetch's response is applied.
   */
  const latestCandidatesRequestRef = useRef(0)

  /**
   * The same for the fetches started for the outgoing run's table while a
   * launch is pending (S8): counted apart, so they never supersede the
   * launching run's own fetch, nor it theirs.
   */
  const latestKeptCandidatesRequestRef = useRef(0)

  /**
   * The sequence number of the latest fetch started for each run's table,
   * by the run's launch generation (S4): one run's fetches can start on
   * both channels above -- for the table on screen, then for the same
   * run's table kept aside once a launch took it off the screen -- and the
   * two counters cannot order them, so the latest fetch for that run wins
   * whichever lands last. Holds only the runs a fetch can still reach: the
   * one on screen and the outgoing one.
   */
  const latestRunCandidatesRequestRef = useRef(new Map<number, number>())

  /**
   * Bumped every time a fetched inventory is applied (slice 5b): the
   * identity a pending `artifact_approve` or `artifact_publish` response
   * must still match before it touches a row -- a response that lands after
   * a new run's inventory replaced the rows is dropped, even when the new
   * inventory lists the same names (stale-response guard). A rejected Start
   * restores the same inventory, so a response landing then still applies.
   */
  const appliedInventoryRef = useRef(0)

  /**
   * Counts the `artifact-state` frames this panel has rendered (slice 5b):
   * the publish channel carries no sequence number, so each transcript
   * line is keyed by this counter instead.
   */
  const publicationLineSeqRef = useRef(0)

  /**
   * The adapter id the current generation's run was started with (slice 5b):
   * copied into the inventory when it is applied, so the approval block's
   * scope line follows the producing launch rather than the selection at
   * approval time.
   */
  const runAdapterIdRef = useRef<string | null>(null)

  /**
   * Each row's publication progress by candidate name (slice 5b), from the
   * approval on; reset with every applied inventory, so a new run's rows
   * never inherit an earlier run's approvals.
   */
  const [rowPublications, setRowPublications] =
    useState<ReadonlyMap<string, RowPublication>>(EMPTY_ROW_PUBLICATIONS)

  /** The name of the row whose approval block is open, or `null`. */
  const [approvingName, setApprovingName] = useState<string | null>(null)

  /**
   * The digest the user has typed into the approval block. Only ever set
   * from the input's own change events -- never from a candidate name, a
   * proposal, or any other harness-originated string (TM-001-R1).
   */
  const [approvalInput, setApprovalInput] = useState('')

  /** True while an `artifact_approve` call is in flight (one at a time). */
  const [isApproving, setIsApproving] = useState(false)

  /** True while a whole-outbox `candidates_list` is in flight (slice 5c). */
  const [isListingOutbox, setIsListingOutbox] = useState(false)

  /**
   * The launch generation whose run's transcript is on screen (S8): the run
   * a launch that started nothing put back, or else the current
   * generation's.
   */
  const screenGeneration = useCallback(
    () => restoredRunRef.current?.generation ?? spawnGenerationRef.current,
    [],
  )

  /**
   * Appends `entry` to the transcript of generation `generation`'s run (S8):
   * on screen while that transcript is, kept aside with it while a launch
   * that replaced it is pending, and nowhere once a run replaced it.
   */
  const appendRunEntry = useCallback(
    (generation: number, entry: TranscriptItem) => {
      if (generation === screenGeneration()) {
        updateTranscript((previous) => appendTranscriptEntry(previous, entry))
        return
      }
      const outgoing = outgoingRunRef.current
      if (outgoing !== null && generation === outgoing.run.generation) {
        outgoing.transcript = appendTranscriptEntry(outgoing.transcript, entry)
      }
    },
    [screenGeneration, updateTranscript],
  )

  /**
   * Shows an error generation `generation`'s run met (S2), as
   * {@link appendRunEntry} places its lines: in the banner while that run's
   * transcript is on screen, kept with it while a launch that replaced it
   * is pending, and nowhere once a run replaced it.
   */
  const showRunError = useCallback(
    (generation: number, runError: PanelError) => {
      if (generation === screenGeneration()) {
        setError(runError)
        return
      }
      const outgoing = outgoingRunRef.current
      if (outgoing !== null && generation === outgoing.run.generation) {
        outgoing.error = runError
      }
    },
    [screenGeneration],
  )

  /** Every candidates table write: rendered, and mirrored in {@link candidatesRef}. */
  const showCandidates = useCallback((next: CandidatesInventory | null) => {
    candidatesRef.current = next
    setCandidates(next)
  }, [])

  /**
   * Shows a new inventory: the rows, the run id an approval request names,
   * and a clean slate for the rows' publication progress and the approval
   * block (slice 5b).
   */
  const applyInventory = useCallback(
    (inventory: CandidatesInventory) => {
      appliedInventoryRef.current += 1
      showCandidates(inventory)
      setRowPublications(EMPTY_ROW_PUBLICATIONS)
      setApprovingName(null)
      setApprovalInput('')
    },
    [showCandidates],
  )

  /**
   * Fetches the rows behind `run`'s `candidates` event, by the run id the
   * shell minted (never a path), into that run's table wherever it is when
   * they land (S8): on screen while the run's transcript is, kept aside
   * with it while a launch that replaced it is pending, and nowhere once a
   * run replaced it -- so a response landing after the next Start never
   * dresses a new run in an old run's candidates. Sequenced with the fetches
   * for the table on screen when it starts for that table, and apart from
   * them when it starts for the outgoing run's; either is dropped once a
   * later fetch for the table on screen has started, or a later fetch for
   * the same run on either channel (S4). Its error goes where its rows
   * would ({@link showRunError}).
   */
  const fetchRunCandidates = useCallback(
    (run: TranscriptRun, runId: string) => {
      const forScreen = run.generation === screenGeneration()
      const screenRequest = forScreen
        ? (latestCandidatesRequestRef.current += 1)
        : latestCandidatesRequestRef.current
      const keptRequest = forScreen ? null : (latestKeptCandidatesRequestRef.current += 1)
      const runRequests = latestRunCandidatesRequestRef.current
      const runRequest = (runRequests.get(run.generation) ?? 0) + 1
      runRequests.set(run.generation, runRequest)
      // A run neither on screen nor outgoing is never fetched for again.
      const outgoingGeneration = outgoingRunRef.current?.run.generation
      for (const generation of runRequests.keys()) {
        if (
          generation !== run.generation &&
          generation !== screenGeneration() &&
          generation !== outgoingGeneration
        ) {
          runRequests.delete(generation)
        }
      }
      const isLatest = () =>
        mountedRef.current &&
        screenRequest === latestCandidatesRequestRef.current &&
        (keptRequest === null || keptRequest === latestKeptCandidatesRequestRef.current) &&
        runRequest === latestRunCandidatesRequestRef.current.get(run.generation)
      candidatesList(runId)
        .then((rows) => {
          if (!isLatest()) return
          const inventory = { runId, rows, adapterId: run.adapterId }
          const outgoing = outgoingRunRef.current
          if (outgoing !== null && run.generation === outgoing.run.generation) {
            outgoing.candidates = inventory
          } else if (run.generation === screenGeneration()) {
            applyInventory(inventory)
          }
        })
        .catch((listError: unknown) => {
          if (!isLatest()) return
          showRunError(run.generation, isShellError(listError) ? listError : 'unexpected')
        })
    },
    [applyInventory, screenGeneration, showRunError],
  )

  const handleFrame = useCallback((generation: number, frame: HarnessFrame) => {
    if (!mountedRef.current) return
    // Stale-channel guard (R1-001/R3-001): every `harnessSpawn` wires a
    // fresh Channel to this same handler, so a trailing frame from an
    // earlier run's channel can still arrive after a new run has started
    // -- even before the new run's id is known. Only the current
    // generation's frames are applied; every other channel's are dropped
    // outright -- never appended on screen, never allowed to move the badge.
    if (generation !== spawnGenerationRef.current) {
      // Except the run whose transcript a launch took off the screen: the
      // outgoing run's while that launch is pending (S13), kept aside with
      // its transcript and table, so a launch that starts nothing puts back
      // what the run printed up to the refusal; and the run such a launch
      // put back, whose frames reach the screen again until the next launch
      // (S8). Its transcript and candidates alone, and the wrong-root
      // findings its run-end scan replaced (S3): the badge, the run's end
      // and its other fetches belong to the current generation, and Start
      // was only enabled once that run's end was known. The same id check
      // as below holds for that run's channel.
      const run = outgoingRunRef.current?.run ?? restoredRunRef.current
      if (run === null || generation !== run.generation) return
      if (run.runId !== null && frame.body.id !== run.runId) return
      if (frame.stream === 'event' && frame.body.kind === 'candidates') {
        fetchRunCandidates(run, frame.body.payload.runId)
      }
      if (frame.stream === 'event' && frame.body.kind === 'misplaced') {
        // The findings are the project's, whichever run's scan replaced
        // them: the section follows them as it does the current run's.
        refreshWrongRoot()
      }
      const entry = frameTranscriptEntry(frame)
      if (entry !== null) appendRunEntry(generation, entry)
      return
    }
    // Belt and braces once the id is known: a frame on the current channel
    // carrying another run's id is dropped too, for the rest of this
    // generation -- after the run has ended as much as while it runs.
    // While the spawn is still in flight the generation alone decides, so
    // a frame that beats the spawn promise is applied, not dropped -- a
    // terminal frame arriving that early must still end the run (R3-002).
    if (runIdRef.current !== null && frame.body.id !== runIdRef.current) return
    if (frame.stream === 'state') {
      // Every `state` frame is terminal by contract (`HarnessStateFrameBody`
      // extends `ProcessTerminalState`, whose closed token set is exited/
      // killed/orphan-risk/uncertain), so the run is over: free the single
      // active slot here, not only from the Stop path (R3-002).
      runEndedRef.current = true
      // Beside the state update, not an effect behind it (R3-071): this
      // commit re-enables Start, and a click on it must not meet a freeze
      // the run it named has already left.
      runActiveRef.current = false
      setActiveId(null)
      setBadge(formatTerminalToken(frame.body))
      // A replayed end is an old one: its proposal belongs to the window
      // that saw it, and the Memory section still offers publishing.
      if (generation !== replayedEndGenerationRef.current) proposeMemoryPublish()
    } else if (frame.stream === 'event') {
      if (frame.body.kind === 'candidates') {
        // The run's subdirectory has been inventoried: fetch the rows behind
        // the summary, into this run's table wherever it is by then.
        fetchRunCandidates(
          { generation, runId: runIdRef.current, adapterId: runAdapterIdRef.current },
          frame.body.payload.runId,
        )
      }
      if (frame.body.kind === 'misplaced') {
        // The run-end scan replaced the shell's findings for this project
        // (slice 5d, D4/D5): the section's table and status line follow
        // them rather than leaving the transcript's counts to speak for a
        // table that still shows the previous scan's rows. Both fetches
        // carry their own workspace-generation and sequence guards.
        refreshWrongRoot()
      }
    }
    const entry = frameTranscriptEntry(frame)
    if (entry !== null) updateTranscript((previous) => appendTranscriptEntry(previous, entry))
  }, [appendRunEntry, fetchRunCandidates, proposeMemoryPublish, refreshWrongRoot, updateTranscript])

  /**
   * Everything the panel holds for a project, refreshed for `picked`, the
   * workspace now active: a pick's (`handlePickWorkspace`) and a handoff
   * resume's, which the shell activated before it started the target there.
   * `remountHandoff` is false for the resume, whose own section holds the
   * outcome it is still showing.
   */
  function applyWorkspace(picked: Workspace, remountHandoff: boolean) {
    setWorkspaceStatus(null)
    setWorkspace(picked)
    // The agent-definition section is the project's too, and it owns
    // every bit of its own state internally with no prop this panel
    // could reset -- so, unlike every refresh below, this one works by
    // remounting it fresh instead (its own `key`, where it is mounted).
    setDefinitionGeneration((generation) => generation + 1)
    // The outbox is declared per project: a new workspace means a new
    // status, fetched afresh rather than carried over -- and the Catalog
    // is the project's too, so its publications are fetched afresh.
    refreshOutboxStatus()
    refreshPublications()
    // The managed files are the project's as well: the open write block
    // and the last result belong to the project that was active when
    // they were made, so the section is reset before both kinds are
    // fetched afresh (slice 5c). The context generation bumps with the
    // reset, so a preview still in flight for the previous project opens
    // no block over the new one (R1-001).
    guidanceContextRef.current += 1
    setGuidanceWrite(null)
    setGuidanceInput('')
    setGuidanceResult(null)
    refreshGuidance()
    // The findings are the project's too, and the shell clears them when
    // the active workspace changes (slice 5d, D5): the open quarantine
    // block, its typed gate, the last scan's counts and the last remedy's
    // receipt all belong to the project that was active when they were
    // made, so the section is reset before it is fetched afresh. The
    // context generation bumps with the reset, so a scan or a remedy
    // still in flight for the previous project posts nothing here
    // (R1-001) -- the shell's own name-and-digest binding cannot tell two
    // projects apart whose `docs/report.pdf` came from one template.
    wrongRootContextRef.current += 1
    setWrongRoot(null)
    setMisplaced([])
    setMisplacedFault(null)
    setScanSummary(null)
    setRemedyResult(null)
    closeQuarantineBlock()
    refreshWrongRoot()
    // The Catalog is the project's and the recovery entries are read
    // against it, so both blocks reset before either is asked again
    // (slice 5e): the plan, its typed gate, the last receipt, the open
    // approval and every entry's publication progress belong to the
    // project that was active when they were made. Each context
    // generation bumps with its reset, so a preview, a repair, a listing
    // or an approval still in flight for the previous project posts
    // nothing here -- and the Catalog's digest binding is precisely the
    // fact two projects whose catalogs came from one template share.
    catalogContextRef.current += 1
    setCatalogPreview(null)
    setCatalogFault(false)
    setCatalogInput('')
    setCatalogResult(null)
    recoveryContextRef.current += 1
    setRecovery([])
    setRecoveryFault(null)
    setRecoveryProgress(EMPTY_RECOVERY_PROGRESS)
    closeRecoveryApproval()
    refreshRecovery()
    if (remountHandoff) setHandoffGeneration((generation) => generation + 1)
  }

  async function handlePickWorkspace() {
    // Belt and braces with the button's own `disabled`: never move the
    // workspace under an active run. The ref is read first because the
    // render value is one render behind a run that has just started.
    if (runActiveRef.current || runActive) return
    // Nor under a remedy in flight. The generation guard drops a remedy
    // that resolves after a pick, which is right for a *receipt* -- posting
    // one project's move under the next reads as a move inside that one --
    // but it is the wrong answer for a quarantine, because the file has
    // already left the project by then and dropping the receipt is the
    // product silently declining to say so. Between telling the user about
    // a deletion under the wrong project heading and not telling them at
    // all, the honest fix is neither: hold the pick until the remedy
    // resolves, so the receipt is always posted under the project it
    // belongs to. A remedy is one file operation and the pick opens a
    // native dialog the user must then work through, so the wait is short
    // and the window it closes -- "confirm quarantine, then pick another
    // project" -- is ordinary clicking, not a race the user has to lose.
    if (remedyBusyRef.current) return
    // A pick wins over a recovery still pending (RM-4): nothing of that
    // run lands over the project the user is moving to.
    recoveryOpenRef.current = false
    abandonRecovery()
    setError(null)
    setWorkspaceStatus(null)
    setIsPickingWorkspace(true)
    try {
      const picked = await workspacePick()
      // The workspace changed in the shell whatever this panel does next: a
      // clear vault inside it is now unavailable, so the page reads it again.
      requestVaultRefresh()
      if (!mountedRef.current) return
      applyWorkspace(picked, true)
    } catch (pickError: unknown) {
      if (!mountedRef.current) return
      if (isShellError(pickError) && pickError.code === 'no-workspace') {
        setWorkspaceStatus('No workspace selected')
        return
      }
      setError(isShellError(pickError) ? pickError : 'unexpected')
    } finally {
      if (mountedRef.current) setIsPickingWorkspace(false)
    }
  }

  async function handleStart() {
    // Never a second child process. Start carries `disabled={runActive ||
    // ...}` like every other entry point on this panel, and that attribute
    // is one render behind a run that has just started -- so two clicks
    // batched into one tick both used to reach here with the button still
    // enabled, and both spawned. The second one's generation then won the
    // check below, so the *first* process was left with no active id: no
    // Stop button, no transcript, and no way for this surface to reach it
    // again (R3-033). The ref is the same synchronous read every remedy
    // makes, on the entry point whose second click costs the most.
    if (runActiveRef.current) return
    // Belt-and-suspenders: the Start button is already disabled while a
    // required selection is missing or the prompt exceeds the advisory
    // cap, but never spawn on a value this panel itself considers invalid.
    if (adapterId === null || chosenApprovalId === null) return
    if (promptByteLength(prompt) > PROMPT_MAX_BYTES) return

    const runAdapterId = adapterId
    const approval = chosenApprovalId
    const sentPrompt = prompt
    const outcome = await launchRun(
      sentPrompt,
      runAdapterId,
      (onFrame) =>
        harnessSpawn({ type: 'adapter', adapterId: runAdapterId, approvalId: approval, prompt: sentPrompt }, onFrame),
      (id) => id,
    )
    // Only for a launch still current: a spawn a later Start already
    // replaced raises no banner over the next run. Above the error the
    // restored run met while the launch was pending, when there is one (S2).
    if (outcome.settled === 'rejected' && outcome.current) {
      setError(keepRestoredError(isShellError(outcome.error) ? outcome.error : 'unexpected'))
    }
  }

  /**
   * Restarts an open model switch (checkpoint-and-restart switching, T6)
   * through {@link launchRun}, so a target the shell starts is this panel's
   * run exactly as a Start's is. An answer that spawned nothing -- a plan
   * held for review, or a spawn the shell reports as failed -- ends the
   * launch as a rejected spawn does, and the switch section shows why.
   * Refused while a run is in flight, as Start is (R3-033): a second
   * launch would replace the live run's generation and strand its process.
   */
  function handleSwitchRestart(request: SwitchRestartRequest): Promise<SwitchRestartAnswer> {
    if (runActiveRef.current) {
      return Promise.resolve({
        settled: 'rejected',
        error: { code: 'run-active', message: 'a run is active on this panel' },
      })
    }
    return launchRun(
      request.prompt,
      request.targetAdapter,
      (onFrame) =>
        switchRestart(request.checkpointId, request.prompt, request.approval, request.startAnyway, onFrame),
      (answer) => (answer.result.kind === 'started' ? answer.result.process : null),
    )
  }

  /**
   * Resumes a claimed handoff (handoff-resume S3) through {@link launchRun},
   * so a target the shell starts is this panel's run exactly as a Start's
   * is. The shell makes the claimed worktree the active workspace before it
   * spawns the target there; once it answers with that workspace the panel
   * refreshes everything it holds for a project, as a pick does. A held
   * plan or a refusal changed nothing and refreshes nothing. Refused while
   * a run is in flight, as Start is: a second launch would replace the
   * live run's generation and strand its process.
   */
  async function handleHandoffResume(request: HandoffResumeRequest): Promise<HandoffResumeAnswer> {
    if (runActiveRef.current) {
      return {
        settled: 'rejected',
        error: { code: 'run-active', message: 'a run is active on this panel' },
      }
    }
    const outcome = await launchRun(
      request.prompt,
      request.targetAdapter,
      (onFrame) =>
        handoffResumeStart(
          request.managedRef,
          request.targetAdapter,
          request.prompt,
          request.approval,
          request.startAnyway,
          onFrame,
        ),
      (answer) => (answer.result.kind === 'started' ? answer.result.process : null),
    )
    if (outcome.settled === 'answered' && outcome.value.workspace !== null && mountedRef.current) {
      applyWorkspace(outcome.value.workspace, false)
    }
    return outcome
  }

  /**
   * The launch steps every run on this panel shares, Start's and a switch
   * restart's alike: a new generation, the echoed prompt, the run-active
   * freeze, then `call`, whose answer `spawned` reads for the new process
   * id. `null` means the call answered without spawning anything, which
   * ends the launch the way a rejected spawn does. The answer or the
   * rejection is returned to the caller, flagged with whether this launch
   * was still current when it settled.
   */
  async function launchRun<T>(
    sentPrompt: string,
    runAdapterId: string,
    call: (onFrame: (frame: HarnessFrame) => void) => Promise<T>,
    spawned: (value: T) => ProcessId | null,
    recovery: { ended: boolean } | null = null,
  ): Promise<LaunchOutcome<T>> {
    // A launch wins over a recovery still pending (RM-4); a recovery is
    // this path too, and only ever the first thing a panel does.
    if (recovery === null) {
      recoveryOpenRef.current = false
      abandonRecovery()
    }
    // The previous run's transcript and candidates table, kept aside so a
    // launch that starts nothing can put them back (R3-019): both are
    // replaced below on the premise that a new run replaces them, and a
    // refusal, or an answer that spawned nothing, means none did. The
    // user then still sees the outgoing run's output while deciding what
    // to do next ("Start anyway" on a switch held for review included).
    // Both are the outgoing run's as they stand at the refusal (S13, S8):
    // the latest writes, not this click's render, plus what that run's
    // channel, candidates fetch and publication lines deliver while the
    // launch is pending. The outgoing run is the one whose transcript is
    // on screen: the current generation's, or the run an earlier launch
    // that started nothing put back.
    const outgoing: OutgoingRun = {
      run: restoredRunRef.current ?? {
        generation: spawnGenerationRef.current,
        runId: runIdRef.current,
        adapterId: runAdapterIdRef.current,
      },
      transcript: transcriptRef.current,
      candidates: candidatesRef.current,
      error: null,
    }
    outgoingRunRef.current = outgoing
    restoredRunRef.current = null
    const previousCandidates = outgoing.candidates
    const generation = (spawnGenerationRef.current += 1)
    runEndedRef.current = false
    runIdRef.current = null
    runAdapterIdRef.current = runAdapterId
    replayedEndGenerationRef.current = recovery?.ended === true ? generation : null
    // A recovery keeps the banner: a mount-time fetch may have failed.
    if (recovery === null) setError(null)
    // The echoed prompt is entered before the spawn is even requested,
    // keyed by generation rather than by id, so a frame that beats the
    // spawn promise still lands after it in the transcript.
    updateTranscript(() => ({
      entries: [{ type: 'prompt', key: `prompt-${generation}`, text: sentPrompt }],
      trimmedCount: 0,
    }))
    showCandidates(null)
    // Synchronously, beside the state update it mirrors: a remedy click
    // batched into this same tick must see the run as active, and the
    // pending-spawn count will not be visible to it until the next render.
    // Not for a recovery, which holds no freeze while its attachment is
    // pending, so a Start or a pick made meanwhile can win over it (RM-4).
    if (recovery === null) {
      runActiveRef.current = true
      setPendingSpawns((pending) => pending + 1)
    }
    const isCurrent = () => mountedRef.current && generation === spawnGenerationRef.current
    /** Stops keeping the outgoing run's frames aside, unless a later launch keeps its own by now. */
    const releaseOutgoing = () => {
      if (outgoingRunRef.current === outgoing) outgoingRunRef.current = null
    }
    /**
     * Takes back everything a recovery put on screen (RM-4): the panel is
     * left as it was before it, and its channel's later frames are stale.
     */
    const rollback = () => {
      if (recoveryRef.current?.generation === generation) recoveryRef.current = null
      releaseOutgoing()
      spawnGenerationRef.current += 1
      runEndedRef.current = true
      runIdRef.current = null
      runAdapterIdRef.current = outgoing.run.adapterId
      replayedEndGenerationRef.current = null
      updateTranscript(() => outgoing.transcript)
      showCandidates(outgoing.candidates)
      // A recovery only starts on a panel that has run nothing yet.
      setBadge('idle')
    }
    if (recovery !== null) recoveryRef.current = { generation, rollback }
    const withdraw = () => {
      // No process started, so nothing is in flight any more -- and the
      // retry the banner invites is a Start click that must not be
      // refused by this generation's own freeze (R3-071). After the
      // generation check, never before it: a spawn a later Start already
      // replaced must clear nothing (R3-034).
      runActiveRef.current = false
      // No process, so no run to echo a prompt for: withdraw this
      // generation's own echoed prompt -- only that entry, so a frame that
      // already reached the current channel before the rejection is kept
      // rather than wiped (R1-012/R3-012). With no such frame, no run
      // replaced the previous run's transcript, so it comes back as it
      // stands now, with the frames its channel delivered meanwhile; every
      // other generation's frame was kept off the screen, so nothing else
      // can be in the transcript by then. That run stays the one on
      // screen, so the next launch keeps its frames aside in turn.
      releaseOutgoing()
      const current = transcriptRef.current
      const entries = current.entries.filter((entry) => entry.key !== `prompt-${generation}`)
      const restored = entries.length === 0
      restoredRunRef.current = restored ? outgoing.run : null
      updateTranscript(() => (restored ? outgoing.transcript : { ...current, entries }))
      // Likewise the candidates table: no run replaced the previous run's
      // inventory, so the table this Start cleared comes back as it stands
      // now -- a new inventory when that run's own fetch landed meanwhile
      // (S8) -- unless a frame that reached the current channel before the
      // rejection already produced a new one, which is kept, like such a
      // frame's transcript entry is (R3-019, R1-012 analogue).
      if (candidatesRef.current === null && outgoing.candidates !== null) {
        if (outgoing.candidates === previousCandidates) showCandidates(previousCandidates)
        else applyInventory(outgoing.candidates)
      }
      // And the error that run's candidates fetch or publication met while
      // the launch was pending (S2), kept with it like its transcript: the
      // banner shows it below its own error, which the caller then sets to
      // the refusal's message when the refusal carries one. Only when that
      // run is back on screen: once a frame of the refused launch took the
      // transcript, the error goes with the run, as its transcript did.
      const kept = outgoing.error
      if (restored && kept !== null) {
        setError((current) => ({
          error:
            current === null
              ? null
              : isRestoredRunError(current)
                ? current.error
                : isAttachFailedError(current)
                  ? current.attachFailed
                  : current,
          restored: kept,
        }))
      }
    }
    try {
      const value = await call((frame) => handleFrame(generation, frame))
      if (!isCurrent()) return { settled: 'answered', value, current: false }
      const id = spawned(value)
      if (id === null) {
        if (recovery !== null) rollback()
        else withdraw()
        return { settled: 'answered', value, current: true }
      }
      if (recoveryRef.current?.generation === generation) recoveryRef.current = null
      // A run replaced the outgoing one: what that run printed meanwhile
      // has no screen to come back to.
      releaseOutgoing()
      // The id is known from here on for the rest of this generation,
      // whether or not the run is still going.
      runIdRef.current = id
      // The run's terminal `state` frame may already have arrived and
      // ended it before the id was known: leave it ended, never mark it
      // active after the fact (R3-002).
      if (runEndedRef.current) return { settled: 'answered', value, current: true }
      // A launch holds this since its start; a recovery from here (RM-4).
      runActiveRef.current = true
      setActiveId(id)
      setBadge('running')
      return { settled: 'answered', value, current: true }
    } catch (launchError: unknown) {
      if (!isCurrent()) return { settled: 'rejected', error: launchError, current: false }
      if (recovery !== null) rollback()
      else withdraw()
      return { settled: 'rejected', error: launchError, current: true }
    } finally {
      // This spawn's own share of the count, never the whole flag: a spawn
      // whose generation a later Start replaced must not report that no
      // spawn is pending (R3-034).
      if (mountedRef.current && recovery === null) setPendingSpawns((pending) => pending - 1)
    }
  }

  /** Takes back a recovery whose attachment is still pending, if there is one (RM-4). */
  function abandonRecovery() {
    const pending = recoveryRef.current
    if (pending !== null && pending.generation === spawnGenerationRef.current) pending.rollback()
    recoveryRef.current = null
  }

  /**
   * Recovers the run the shell kept (RM-4, S15): attaches to it through
   * {@link launchRun}, so the run takes its own generation and its frames,
   * replayed and live, reach {@link handleFrame} like a launch's. Once
   * attached, the adapter select shows the run's adapter, as it would after
   * its own Start, and the transcript gets the recovery line. A refused
   * attachment leaves the panel as it was; only for a run still running is
   * the refusal shown, since nothing else would say an agent is at work.
   */
  async function recoverKeptRun(kept: KeptRun) {
    const outcome = await launchRun(
      kept.prompt,
      kept.adapterId,
      (onFrame) => harnessAttach(kept.runId, onFrame),
      () => kept.id,
      { ended: kept.ended },
    )
    if (!outcome.current) return
    if (outcome.settled === 'rejected') {
      if (!kept.ended) {
        setError({ attachFailed: isShellError(outcome.error) ? outcome.error : 'unexpected' })
      }
      return
    }
    setAdapterId(kept.adapterId)
    updateTranscript((previous) =>
      appendTranscriptEntry(previous, {
        type: 'recovery',
        key: `recovery-${spawnGenerationRef.current}`,
        text: formatRecoveryLine(outcome.value),
      }),
    )
  }

  const startRecovery = useEffectEvent((kept: KeptRun) => {
    if (!mountedRef.current || !recoveryOpenRef.current) return
    recoveryOpenRef.current = false
    void recoverKeptRun(kept)
  })

  // On mount, the run the shell kept, if any (RM-4, S15). Under StrictMode's
  // second mount the first answer is dropped, so the run is attached once.
  // A failed read leaves the panel as it is with no kept run.
  useEffect(() => {
    let cancelled = false
    harnessKeptRun().then(
      (kept) => {
        if (!cancelled && kept !== null) startRecovery(kept)
      },
      () => {},
    )
    return () => {
      cancelled = true
    }
  }, [])

  /**
   * Stops the run `activeId` names, and applies the confirmed terminal
   * state to **that** run alone.
   *
   * The generation is captured before the await and re-read after it, the
   * check every other async handler on this panel already carries
   * (R1-001/R3-001). It is not defence in depth here: the renderer gives
   * the supervisor {@link STOP_DEADLINE_MS} to confirm, and the run's own
   * terminal `state` frame can land inside that window on its own channel
   * -- ending the run, clearing the id and re-enabling Start -- so the
   * user can start the next run before this stop ever answers. Without
   * the check that answer writes run 1's badge over run 2's, nulls run 2's
   * id and leaves a live child with no Stop button (R3-106), and clears
   * the synchronous freeze **while run 2's child is live**, which is the
   * one thing {@link runActiveRef} must never do (R3-071b).
   */
  async function handleStop() {
    if (activeId === null) return
    setError(null)
    const generation = spawnGenerationRef.current
    // The run whose transcript is on screen at the click, as `runPublish`
    // holds it: a failure landing after a launch went where that run's
    // errors go ({@link showRunError}), not nowhere.
    const errorGeneration = screenGeneration()
    try {
      const state = await harnessStop(activeId, STOP_DEADLINE_MS)
      if (!mountedRef.current) return
      if (generation !== spawnGenerationRef.current) return
      setBadge(formatTerminalToken(state))
      runEndedRef.current = true
      // The confirmed stop is the run's end; the freeze ends with it and
      // not an effect later (R3-071).
      runActiveRef.current = false
      setActiveId(null)
    } catch (stopError: unknown) {
      // A failed stop leaves the run exactly as it was -- active id kept,
      // Stop still enabled -- rather than pretending the process ended
      // (R3-006): the supervisor never confirmed a terminal state.
      if (!mountedRef.current) return
      showRunError(errorGeneration, isShellError(stopError) ? stopError : 'unexpected')
    }
  }

  /**
   * Sends one line or one key to the live pseudo-terminal child `activeId`
   * names, so the operator answers a dialog the child shows (#187).
   *
   * One send at a time: the synchronous {@link sendingInputRef} refuses a
   * second while the first is pending, which keeps the child's input in
   * the order the operator gave it. The generation is captured before the
   * await and re-read after it, as {@link handleStop} does: the run can end
   * on its own channel and the next one start while the shell answers, and
   * that late answer must neither raise a banner over the next run nor
   * clear the line its operator is looking at. The in-flight flag is
   * cleared whatever the generation, since no other send can be pending.
   * A refusal leaves the line in the field for the operator to correct.
   */
  async function handleSendInput(input: TerminalInput) {
    if (activeId === null || sendingInputRef.current) return
    sendingInputRef.current = true
    setSendingInput(true)
    setError(null)
    const generation = spawnGenerationRef.current
    try {
      await harnessSendInput(activeId, input)
      if (!mountedRef.current) return
      if (generation !== spawnGenerationRef.current) return
      if (input.kind === 'line') setTerminalLine('')
    } catch (sendError: unknown) {
      if (!mountedRef.current) return
      if (generation !== spawnGenerationRef.current) return
      setError(isShellError(sendError) ? sendError : 'unexpected')
    } finally {
      sendingInputRef.current = false
      if (mountedRef.current) setSendingInput(false)
    }
  }

  /** Sends the field's line exactly as typed; a blank field sends nothing. */
  function handleSendLine() {
    if (terminalLine === '') return
    void handleSendInput({ kind: 'line', text: terminalLine })
  }

  /**
   * Lists the whole outbox (slice 5c; HAP-001-R11, R12): every entry at the
   * outbox root and one level down, as `candidates_list {}` inventories it
   * without a run -- unattributed, a proposal only -- applied as the
   * candidates table with no run id, so an approval made from it names no
   * run. Sequenced like the run-end fetch and gated on the spawn
   * generation, so a response landing after a Start -- which cleared the
   * table for the new run -- is dropped rather than dressing that run in an
   * unrelated listing. Frozen while a run is active, belt and braces with
   * the button's own `disabled`.
   */
  async function handleListOutbox() {
    // The ref first, then the render value: `runActive` is one render
    // behind a run that has just started, so a click batched into the same
    // tick as Start reaches here with both `disabled` and the closure stale
    // (slice 5d review, R3-051 -- this handler is one of the ten that
    // paragraph counted, closed here in slice 5e).
    if (runActiveRef.current || runActive || isListingOutbox) return
    const generation = spawnGenerationRef.current
    const requestId = (latestCandidatesRequestRef.current += 1)
    setError(null)
    setIsListingOutbox(true)
    try {
      const rows = await candidatesList()
      if (!mountedRef.current) return
      if (generation !== spawnGenerationRef.current) return
      if (requestId !== latestCandidatesRequestRef.current) return
      // A new inventory, like a run's: a clean slate for the rows'
      // publication progress and the approval block. A payload that is not
      // the list the contract promises becomes no rows rather than throwing
      // mid-render and taking the whole panel down with it (slice 5c review,
      // R1-007) -- the fail-safe-to-nothing discipline `handleFrame` and
      // `fetchGuidanceSnapshots` already apply.
      applyInventory({ runId: null, rows: Array.isArray(rows) ? rows : [], adapterId: null })
    } catch (listError: unknown) {
      if (!mountedRef.current) return
      if (generation !== spawnGenerationRef.current) return
      if (requestId !== latestCandidatesRequestRef.current) return
      setError(isShellError(listError) ? listError : 'unexpected')
    } finally {
      if (mountedRef.current) setIsListingOutbox(false)
    }
  }

  /**
   * The target one guidance command names: the committed file for the
   * `guidance` kind, nothing at all for `ignore` -- which always manages
   * `.gitignore` and whose request crosses IPC as exactly `{ kind }`.
   */
  function guidanceRequestFile(kind: GuidanceKind, file: string): string | undefined {
    return kind === 'guidance' ? file : undefined
  }

  /**
   * Commits the guidance file name the user typed (leaving the field, or
   * Enter): asks the shell about that file and shows what it answers. A
   * name the shell refuses reaches the banner with the rule's own message
   * -- never the name -- and leaves the previously shown file's status
   * standing; `guidanceFileRef` moves only when the shell answers, so a
   * refusal cannot poison the automatic fetches (R1-004/R3-005). An open
   * write block is bound to the file it was opened for, so a change of file
   * closes it rather than letting it write to a name whose facts are no
   * longer on screen -- and the context generation bumps with it, so a
   * preview still in flight for the previous name opens nothing either
   * (R1-001). The last write's receipt goes too: it names a file, and that
   * file is no longer the one the section is about (R1-003/R3-007).
   */
  function commitGuidanceFile() {
    const name = guidanceFileDraft
    if (name === guidanceFileRef.current) return
    guidanceContextRef.current += 1
    setGuidanceWrite(null)
    setGuidanceInput('')
    setGuidanceResult(null)
    setError(null)
    fetchGuidanceStatus('guidance', name, true)
  }

  /**
   * The proposal (HAP-001 D18: the system proposes, the user disposes):
   * asks the shell what an apply would write and opens the write block on
   * the answer. Read-only -- nothing is written or snapshotted -- and the
   * block it opens invokes nothing until the typed gate confirms. The gate
   * is the file's own short digest when the file exists, and the proposed
   * block's own when it does not (there is no file digest to have read).
   * Frozen while a run is active, belt and braces with the button's
   * `disabled`.
   *
   * The answer is applied only while the section is still about the same
   * workspace and the same file (R1-001): a preview in flight when the user
   * picks a workspace or commits another name resolves after the section has
   * been reset, and re-opening the block then would bind a write to the
   * previous project's file, digest and gate inside the new project's
   * section. The rejection path is dropped the same way -- a refusal that
   * belongs to a context the user has left names no act to retry.
   */
  async function handleGuidancePreview(kind: GuidanceKind) {
    if (runActiveRef.current || runActive || guidanceBusyRef.current) return
    const status = managed[kind].status
    if (status === null) return

    const context = guidanceContextRef.current
    guidanceBusyRef.current = true
    setGuidanceBusy(true)
    setError(null)
    try {
      const preview = await guidancePreview(kind, guidanceRequestFile(kind, status.file))
      if (!mountedRef.current) return
      if (context !== guidanceContextRef.current) return
      // The file's own short digest is the gate whenever the file exists;
      // for a file that does not, there is no such digest to have read, so
      // the proposal's own result digest stands in for it.
      const short = preview.fileSha256Short
      setGuidanceWrite({
        command: 'apply',
        kind,
        file: preview.file,
        action: preview.action,
        proposed: preview.proposed,
        fileSha256: preview.fileSha256,
        fileSha256Short: short,
        gate: short ?? preview.resultSha256Short,
        gateSubject: short === null ? "proposed block's" : "file's",
        gateVerb: short === null ? 'create the file' : 'write',
      })
      setGuidanceInput('')
      setGuidanceResult(null)
    } catch (previewError: unknown) {
      if (!mountedRef.current) return
      if (context !== guidanceContextRef.current) return
      setGuidanceWrite(null)
      setError(isShellError(previewError) ? previewError : 'unexpected')
    } finally {
      guidanceBusyRef.current = false
      if (mountedRef.current) setGuidanceBusy(false)
    }
  }

  /**
   * Opens the removal block for `kind`, bound to the status the section
   * already shows -- the file, its full digest, its short form as the gate.
   * Invokes nothing: a removal has no proposal to fetch, since what it
   * removes is the block the status line already reports.
   */
  function openGuidanceRemove(kind: GuidanceKind) {
    if (runActiveRef.current || runActive || guidanceBusyRef.current) return
    const status = managed[kind].status
    if (status === null || !isGuidanceBlockRemovable(status)) return
    setGuidanceWrite({
      command: 'remove',
      kind,
      file: status.file,
      action: 'remove',
      fileSha256: status.fileSha256,
      fileSha256Short: status.fileSha256Short,
      gate: status.fileSha256Short ?? '',
      gateSubject: "file's",
      gateVerb: 'remove',
    })
    setGuidanceInput('')
    setGuidanceResult(null)
  }

  /**
   * Opens the restore block for one snapshot, bound to the current state of
   * the file it recorded: the gate is that file's short digest, so the act
   * stands in for having read what is about to be overwritten -- or, for a
   * file the surface shows as absent, the snapshot's own short digest,
   * since there is no current file to have read. Only a snapshot of the
   * file the status line shows -- and of this very kind (R1-006) -- is
   * restorable, and it invokes nothing until the gate confirms.
   */
  function openGuidanceRestore(kind: GuidanceKind, snapshot: Snapshot) {
    if (runActiveRef.current || runActive || guidanceBusyRef.current) return
    const status = managed[kind].status
    if (status === null || snapshot.kind !== kind || snapshot.file !== status.file) return
    const short = status.fileSha256Short
    setGuidanceWrite({
      command: 'restore',
      kind,
      file: status.file,
      action: 'restore',
      snapshot,
      fileSha256: status.fileSha256,
      fileSha256Short: short,
      gate: short ?? snapshot.sha256Short,
      gateSubject: short === null ? "snapshot's" : "file's",
      gateVerb: 'restore',
    })
    setGuidanceInput('')
    setGuidanceResult(null)
  }

  /**
   * The write itself (HAP-001 D18, R42; TM-001-R1/R7): only the user's
   * click on the final button reaches here, and only once the typed short
   * digest confirms the block -- re-checked here rather than trusted to the
   * button's `disabled`. The request carries the digest the shell itself
   * reported, never the typed value; the shell verifies it against the file
   * on disk and refuses with `guidance-file-changed` if it moved.
   *
   * A refusal keeps the block open with the typed gate intact, so the user
   * can read the banner and try again -- except `guidance-file-changed`,
   * where the facts the block was bound to are stale by definition: the
   * block closes and the section is fetched afresh.
   *
   * Both continuations carry the same context guard the preview does
   * (R1-001): a write in flight when the user picks a workspace or commits
   * another file name has already reached the shell for the project it was
   * bound to, but its receipt names a file, and posting it under the section
   * the user has moved to would read as a write into *that* project.
   */
  async function handleGuidanceWrite() {
    if (runActiveRef.current || runActive || guidanceBusyRef.current) return
    const write = guidanceWrite
    if (write === null) return
    if (!isGuidanceConfirmed(write, guidanceInput)) return

    const context = guidanceContextRef.current
    guidanceBusyRef.current = true
    setGuidanceBusy(true)
    setError(null)
    try {
      const applied = await invokeGuidanceWrite(write)
      if (!mountedRef.current) return
      if (context !== guidanceContextRef.current) return
      setGuidanceWrite(null)
      setGuidanceInput('')
      setGuidanceResult(formatGuidanceResultLine(applied))
      // The file and the store both moved: this kind's status and
      // snapshots are fetched afresh, and only this kind's.
      fetchGuidanceStatus(write.kind, guidanceRequestFile(write.kind, write.file), false)
      fetchGuidanceSnapshots(write.kind)
    } catch (writeError: unknown) {
      if (!mountedRef.current) return
      if (context !== guidanceContextRef.current) return
      setError(isShellError(writeError) ? writeError : 'unexpected')
      if (isShellError(writeError) && writeError.code === 'guidance-file-changed') {
        setGuidanceWrite(null)
        setGuidanceInput('')
        fetchGuidanceStatus(write.kind, guidanceRequestFile(write.kind, write.file), false)
        fetchGuidanceSnapshots(write.kind)
      }
    } finally {
      guidanceBusyRef.current = false
      if (mountedRef.current) setGuidanceBusy(false)
    }
  }

  /**
   * Pins or unpins one snapshot: a pinned snapshot is never pruned. The
   * store's own answer replaces the row, and the kind's status is fetched
   * afresh for its pinned count -- the listing is not, so the answer is not
   * immediately overwritten by a re-read of the same rows. Unlike every
   * other guidance command this one writes no project file, so it stays
   * live while a run is active, as the shell's own `guidance_pin` does --
   * but only one at a time (R3-013), so a double-click pins once and no
   * slow answer lands on top of a newer one.
   */
  async function handleGuidancePin(kind: GuidanceKind, snapshot: Snapshot) {
    if (guidancePinBusyRef.current) return
    if (snapshot.kind !== kind) return
    guidancePinBusyRef.current = true
    setGuidancePinBusy(true)
    setError(null)
    try {
      const updated = await guidancePin(snapshot.id, !snapshot.pinned)
      if (!mountedRef.current) return
      setManaged((previous) =>
        withManagedFile(previous, kind, (state) => ({
          ...state,
          snapshots: state.snapshots.map((recorded) =>
            recorded.id === updated.id ? updated : recorded,
          ),
        })),
      )
      fetchGuidanceStatus(kind, guidanceRequestFile(kind, guidanceFileRef.current), false)
    } catch (pinError: unknown) {
      if (!mountedRef.current) return
      setError(isShellError(pinError) ? pinError : 'unexpected')
    } finally {
      guidancePinBusyRef.current = false
      if (mountedRef.current) setGuidancePinBusy(false)
    }
  }

  /**
   * Scans the active workspace root for output written outside the outbox
   * (slice 5d; HAP-001-R32, R43, R44). Observation only: nothing is moved,
   * copied or recorded, so -- unlike every remedy -- it stays live while a
   * run is active, exactly as the shell's own `wrongroot_scan` does (a
   * run-end scan is this same body). One at a time, by a ref set
   * synchronously as well as by the button's own `disabled`.
   *
   * The answer is applied only while the section is still about the same
   * workspace (R1-001): a scan in flight when the user picks another
   * project resolves after the section has been reset, and its counts and
   * findings belong to the project the user has left.
   */
  async function handleScan() {
    if (scanBusyRef.current) return
    const context = wrongRootContextRef.current
    scanBusyRef.current = true
    setIsScanning(true)
    setError(null)
    try {
      const summary = await wrongRootScan()
      if (!mountedRef.current) return
      if (context !== wrongRootContextRef.current) return
      setScanSummary(formatScanSummary(summary))
      // The scan replaced the shell's findings: the table and the status
      // line follow it rather than the counts this response carried.
      refreshWrongRoot()
    } catch (scanError: unknown) {
      if (!mountedRef.current) return
      if (context !== wrongRootContextRef.current) return
      setError(isShellError(scanError) ? scanError : 'unexpected')
    } finally {
      scanBusyRef.current = false
      if (mountedRef.current) setIsScanning(false)
    }
  }

  /**
   * Opens the quarantine confirmation block for `row` (HAP-001-R32): the
   * block shows that row's identity-bound facts, says in words that the
   * file will be moved out of the project, and opens with an empty input --
   * nothing pre-fills it. Invokes nothing. Frozen while a run is active or a
   * remedy is in flight, belt and braces with the buttons' own `disabled`.
   *
   * It takes the whole row rather than a name because the block is bound to
   * the row's **name and full digest**, the pair `misplaced_remedy` itself
   * binds to: a later refetch reporting that name at other bytes is a
   * different finding, and the block closes rather than re-binding to it
   * under a decision the user is part-way through taking.
   */
  function openQuarantine(row: MisplacedRow) {
    if (runActiveRef.current || runActive || remedyBusyRef.current) return
    setQuarantining({ name: row.name, sha256: row.sha256 })
    setQuarantineInput('')
  }

  /**
   * One of HAP-001-R32's three remedies over one finding (slice 5d).
   * Publish and Ignore do not remove the file -- publish leaves it where it
   * was found and ignore touches no file at all -- so they act on a single
   * click; every remedy in {@link DESTRUCTIVE_REMEDIES} reaches here only
   * through the confirmation block's typed short-digest gate, re-checked
   * here rather than trusted to the button's `disabled`, the discipline the
   * slice 2, 5b and 5c gates set.
   *
   * The request carries the row's own name and full `sha256` -- the
   * identity facts the last scan reported, never anything typed -- and only
   * a remedy the row's own `remedies` array offers is ever sent.
   *
   * Both continuations still carry the workspace-generation guard (R1-001),
   * but as belt and braces rather than as a reachable path: the workspace
   * pick is now held for the length of a remedy, so a remedy can no longer
   * be in flight across one. That guard was the right answer to the *wrong*
   * half of the problem -- it stopped a receipt naming a file from posting
   * under the project the user moved to, which would read as a move inside
   * *that* project, but it did so by discarding the receipt, leaving the
   * user never told that a quarantine had taken the file out. Holding the
   * pick is what makes the receipt land under the project it belongs to.
   */
  async function runRemedy(row: MisplacedRow, remedy: Remedy) {
    if (runActiveRef.current || runActive || remedyBusyRef.current) return
    // Only a remedy this renderer knows how to describe, and only one the
    // row itself offers.
    //
    // The first check is **belt and braces, and measured to be so**:
    // `renderRemedies` already filters the row's array down to the known
    // set, so no button exists for an unknown token and the only other
    // caller passes the literal `'quarantine'`. Deleting this line leaves
    // the whole suite green, which is recorded rather than papered over
    // with a test that reaches it by some route a user cannot. It is kept
    // because it is the check that would still hold if a later caller
    // reached `runRemedy` without going through the cell.
    if (!isKnownRemedy(remedy)) return
    // The second check is not redundant: `remedies` comes off the wire, so
    // this is what keeps the request inside the set the shell reported for
    // *this* finding, and dropping it does turn the suite red.
    if (!row.remedies.includes(remedy)) return
    // The gate is required by the *destructive* set, named explicitly, and
    // not by "is this the one token we happen to check for". Inferring it
    // by exclusion fails open: a second removing remedy would arrive
    // ungated by default, which is the wrong direction for the one surface
    // that deletes a file inside the user's project.
    if (isDestructiveRemedy(remedy) && !isQuarantineConfirmed(row, quarantineInput)) return

    const context = wrongRootContextRef.current
    remedyBusyRef.current = true
    setRemedyBusy(true)
    setError(null)
    setRemedyUnanswered(false)
    // The wait is not cancelled, only narrated: see
    // {@link REMEDY_UNANSWERED_NOTICE_MS} for why a renderer-side deadline
    // on this command cannot be a cancellation one.
    const noticeTimer = setTimeout(() => {
      if (!mountedRef.current) return
      if (context !== wrongRootContextRef.current) return
      setRemedyUnanswered(true)
    }, REMEDY_UNANSWERED_NOTICE_MS)
    try {
      const result = await misplacedRemedy(row.name, row.sha256, remedy)
      if (!mountedRef.current) return
      if (context !== wrongRootContextRef.current) return
      closeQuarantineBlock()
      setRemedyResult(formatRemedyResultLine(result))
      // The finding is gone from the shell's own list either way -- moved,
      // copied, or recorded as ignored -- so the table and the status line
      // are fetched afresh rather than edited here.
      refreshWrongRoot()
    } catch (remedyError: unknown) {
      if (!mountedRef.current) return
      if (context !== wrongRootContextRef.current) return
      setError(isShellError(remedyError) ? remedyError : 'unexpected')
      // A stale surface is stale by definition: the block's facts name a
      // finding the shell no longer reports, so it closes and the section
      // is fetched afresh -- the `guidance-file-changed` precedent.
      if (isShellError(remedyError) && remedyError.code === 'misplaced-unknown') {
        closeQuarantineBlock()
        refreshWrongRoot()
      }
    } finally {
      clearTimeout(noticeTimer)
      remedyBusyRef.current = false
      if (mountedRef.current) {
        setRemedyBusy(false)
        setRemedyUnanswered(false)
      }
    }
  }

  /**
   * Opens the approval block for the row named `name` (slice 5b): the
   * block shows that row's identity-bound facts and an empty input --
   * nothing pre-fills it. Frozen while a run is active or an approve is in
   * flight, belt and braces with the buttons' own `disabled`.
   */
  function openApproval(name: string) {
    if (runActiveRef.current || runActive || isApproving) return
    setApprovingName(name)
    setApprovalInput('')
  }

  /**
   * The approval itself (HAP-001-R22; TM-001-R1/R7): only the user's click
   * on the final button reaches here, and only once the typed short digest
   * confirms the row (`isApprovalConfirmed`) -- re-checked here rather than
   * trusted to the button's `disabled`. Calls `artifact_approve` with the
   * inventory's run id, the row's name, and the row's own full `sha256` --
   * the identity fact the shell listed, never the typed value and never a
   * proposal's digest; the shell verifies it against its own inventory.
   * Both continuations are dropped once unmounted or once a new inventory
   * replaced the rows, and the banner also holds its silence for a run that
   * has since been replaced.
   */
  async function handleConfirmApproval() {
    if (runActiveRef.current || runActive || isApproving) return
    if (candidates === null || approvingName === null) return
    const row = candidates.rows.find((candidate) => candidate.name === approvingName)
    if (row === undefined || row.sha256 === null) return
    if (!isApprovalConfirmed(row, approvalInput)) return
    // No approval toward a destination the surface could not show
    // (HAP-001-R22): the shell would refuse it as `destination-invalid`.
    if (destinationAssetRootId === null) return

    const { runId } = candidates
    const name = row.name
    const sha256 = row.sha256
    const inventory = appliedInventoryRef.current
    // The run whose transcript is on screen at the click, as `runPublish`
    // holds it: a failure landing after a launch went where that run's
    // errors go ({@link showRunError}), not nowhere.
    const errorGeneration = screenGeneration()
    setError(null)
    setIsApproving(true)
    try {
      const approval = await artifactApprove(runId, name, sha256)
      if (!mountedRef.current) return
      if (inventory !== appliedInventoryRef.current) return
      setRowPublications((previous) => new Map(previous).set(name, { phase: 'approved', approval }))
      setApprovingName(null)
      setApprovalInput('')
    } catch (approveError: unknown) {
      if (!mountedRef.current) return
      if (inventory !== appliedInventoryRef.current) return
      showRunError(errorGeneration, isShellError(approveError) ? approveError : 'unexpected')
    } finally {
      if (mountedRef.current) setIsApproving(false)
    }
  }

  /**
   * Publishes an approved row (slice 5b; HAP-001-R35): calls
   * `artifact_publish` with the approval id and a channel, renders every
   * `artifact-state` frame as a transcript line, and applies the resolved
   * publication -- to the Publications table always (the project's own
   * truth, unless a `publications_list` refresh started since, whose own
   * response then defines the table), and to the row while the same
   * inventory is still displayed. Transcript lines and the banner are held
   * to the run whose transcript was on screen at the click, so a new run's
   * transcript never receives an earlier publication's lines. A failure
   * returns the row to `approved` with Publish enabled again: the shell
   * decides whether the same approval can be retried.
   */
  /**
   * The publication itself, shared by the candidates table and the recovery
   * listing (slice 5b, HAP-001-R35; slice 5e): `artifact_publish` with the
   * approval id and a channel, every `artifact-state` frame rendered as a
   * line of the transcript on screen at the click -- kept aside with it
   * while a launch that replaced it is pending, so a launch that starts
   * nothing puts the lines back, and dropped once a run replaced it (S8) --
   * and the resolved publication merged into the Publications table -- the
   * project's own truth, unless a `publications_list` refresh started
   * since, whose own response then defines the table.
   *
   * Resolves with the publication, or `null` when the transaction failed;
   * its code then goes where the lines go ({@link showRunError}): to the
   * banner, or kept with that transcript's run while a launch that
   * replaced it is pending (S2). There is **one** publish flow: a
   * recovery approval is an `ArtifactApproval` like any other, and
   * HAP-001-R18's "a fresh explicit approval" is about the approval, not
   * about a second way to publish one.
   */
  async function runPublish(approval: ArtifactApproval): Promise<Publication | null> {
    const transcriptGeneration = screenGeneration()
    const publicationsRequestId = latestPublicationsRequestRef.current
    setError(null)
    try {
      const publication = await artifactPublish(approval.approvalId, (frame) => {
        if (!mountedRef.current) return
        const seq = (publicationLineSeqRef.current += 1)
        appendRunEntry(transcriptGeneration, {
          type: 'publication-state',
          key: `publication-${seq}`,
          text: formatPublicationStateLine(frame.payload),
        })
      })
      if (!mountedRef.current) return null
      if (publicationsRequestId === latestPublicationsRequestRef.current) {
        setPublications((previous) => [
          ...(previous ?? []).filter(
            (existing) => existing.publicationId !== publication.publicationId,
          ),
          publication,
        ])
      }
      return publication
    } catch (publishError: unknown) {
      if (!mountedRef.current) return null
      showRunError(transcriptGeneration, isShellError(publishError) ? publishError : 'unexpected')
      return null
    }
  }

  async function handlePublish(name: string) {
    if (runActiveRef.current || runActive) return
    const progress = rowPublications.get(name)
    if (progress === undefined || progress.phase !== 'approved') return

    const { approval } = progress
    const inventory = appliedInventoryRef.current
    setRowPublications((previous) => new Map(previous).set(name, { phase: 'publishing', approval }))
    const publication = await runPublish(approval)
    if (!mountedRef.current) return
    if (inventory !== appliedInventoryRef.current) return
    if (publication === null) {
      // A failure returns the row to `approved` with Publish enabled
      // again: the shell decides whether the same approval can be retried.
      setRowPublications((previous) => {
        const current = previous.get(name)
        return current?.phase === 'publishing'
          ? new Map(previous).set(name, { phase: 'approved', approval: current.approval })
          : previous
      })
      return
    }
    setRowPublications((previous) =>
      new Map(previous).set(name, { phase: 'published', publication }),
    )
  }

  /**
   * The Catalog repair proposal (slice 5e; HAP-001-R23, R39, R40): asks the
   * shell what a repair would drop and what refuses it, and opens the
   * confirmation block on the answer when -- and only when -- the plan says
   * it is repairable. Read-only: nothing is copied or rewritten, so it
   * stays live while a run is active, exactly as Scan does and exactly as
   * the shell's own `catalog_repair_preview` does (D4). One at a time, by a
   * ref set synchronously as well as by the button's own `disabled`.
   *
   * A payload that is not the plan its DTO promises becomes no plan at all
   * rather than throwing mid-render -- the fail-safe-to-nothing discipline
   * `handleFrame`, `fetchGuidanceSnapshots`, `handleListOutbox` and
   * `refreshMisplaced` already apply -- and the fault is stated, because an
   * empty drops list is what a healthy catalog looks like.
   */
  async function handleCatalogPreview() {
    if (catalogPreviewBusyRef.current) return
    const context = catalogContextRef.current
    catalogPreviewBusyRef.current = true
    setCatalogPreviewBusy(true)
    setError(null)
    // A new proposal replaces the old one, gate and receipt included: the
    // block that may be open is bound to the previous plan's digest.
    setCatalogPreview(null)
    setCatalogInput('')
    setCatalogResult(null)
    try {
      const preview = await catalogRepairPreview()
      if (!mountedRef.current) return
      if (context !== catalogContextRef.current) return
      if (!isCatalogRepairPreview(preview)) {
        setCatalogPreview(null)
        setCatalogFault(true)
        return
      }
      setCatalogPreview(preview)
      setCatalogFault(false)
    } catch (previewError: unknown) {
      if (!mountedRef.current) return
      if (context !== catalogContextRef.current) return
      setCatalogPreview(null)
      setCatalogFault(true)
      setError(isShellError(previewError) ? previewError : 'unexpected')
    } finally {
      catalogPreviewBusyRef.current = false
      if (mountedRef.current) setCatalogPreviewBusy(false)
    }
  }

  /**
   * The repair itself (slice 5e, D2; TM-001-R1/R7): only the user's click on
   * the final button reaches here, and only once the typed short digest
   * confirms the plan -- re-checked here rather than trusted to the button's
   * `disabled`. The request carries the **preview's own full digest**, never
   * the typed value; the shell compares it with the catalog as it stands and
   * refuses with `catalog-changed` if it moved.
   *
   * Frozen while a run is active, the ref read first because both `disabled`
   * and the closure are one render behind a run that has just started.
   *
   * A refusal keeps the block open with the typed gate intact, so the user
   * can read the banner and retry -- except `catalog-changed`, where the
   * plan the block was bound to is stale by definition: the block closes and
   * the plan is dropped, so the next act has to be a fresh preview. That is
   * the `guidance-file-changed` precedent.
   */
  async function handleCatalogRepair() {
    if (runActiveRef.current || runActive || catalogRepairBusyRef.current) return
    const preview = catalogPreview
    if (preview === null || !preview.repairable) return
    if (!isCatalogRepairConfirmed(preview, catalogInput)) return

    const context = catalogContextRef.current
    catalogRepairBusyRef.current = true
    setCatalogRepairBusy(true)
    setError(null)
    try {
      const repaired = await catalogRepair(preview.sha256)
      if (!mountedRef.current) return
      if (context !== catalogContextRef.current) return
      setCatalogPreview(null)
      setCatalogFault(false)
      setCatalogInput('')
      setCatalogResult(formatCatalogRepairedLine(repaired))
      // The Catalog is where `publications_list` reads the project's
      // records, and a repair has just rewritten it: the table follows the
      // file rather than standing on a listing taken before the drop.
      refreshPublications()
    } catch (repairError: unknown) {
      if (!mountedRef.current) return
      if (context !== catalogContextRef.current) return
      setError(isShellError(repairError) ? repairError : 'unexpected')
      if (isShellError(repairError) && repairError.code === 'catalog-changed') {
        setCatalogPreview(null)
        setCatalogFault(false)
        setCatalogInput('')
      }
    } finally {
      catalogRepairBusyRef.current = false
      if (mountedRef.current) setCatalogRepairBusy(false)
    }
  }

  /**
   * Opens the recovery approval block for the entry `digest` names
   * (HAP-001-R18, R22): the block shows that entry's identity-bound facts,
   * the publication it was recovered from, what re-publishing does, and an
   * empty input -- nothing pre-fills it. Invokes nothing. Frozen while a run
   * is active or a recovery write is in flight, belt and braces with the
   * buttons' own `disabled`.
   *
   * An entry the listing reports as unusable never reaches here, and nor
   * does one whose class the shell would refuse: the probe already said
   * the bytes are not what the entry is filed under, or the policy already
   * said the name is not a `generated-heavy` artifact, and the shell would
   * answer `refused` either way (R1-004).
   */
  function openRecoveryApproval(entry: RecoveryEntry) {
    if (runActiveRef.current || runActive || recoveryBusyRef.current) return
    if (!isRecoveryApprovable(entry)) return
    setApprovingRecovery(entry.sha256)
    setRecoveryInput('')
  }

  /**
   * The recovery approval itself (HAP-001-R18, R22, D3; TM-001-R1/R7): only
   * the user's click on the final button reaches here, and only once the
   * typed short digest confirms the entry -- re-checked here rather than
   * trusted to the button's `disabled`. The request carries the entry's own
   * full digest, the name the journal attests to, and never the typed
   * value.
   *
   * It used to carry that digest twice, as `digest` and as `sha256`, on
   * the reading that the second was "the binding this surface showed". A
   * recovery entry has one digest and it is the name, so the two could
   * never differ from here and the shell's second comparison was the first
   * one repeated (R1-006 / R3-069).
   */
  async function handleConfirmRecoveryApproval() {
    if (runActiveRef.current || runActive || recoveryBusyRef.current) return
    const entry = approvingRecoveryEntry
    if (entry === null) return
    if (!isRecoveryApprovalConfirmed(entry, recoveryInput)) return
    // No approval toward a destination the surface could not show
    // (HAP-001-R22): the shell would refuse it as `destination-invalid`.
    if (destinationAssetRootId === null) return

    const context = recoveryContextRef.current
    const digest = entry.sha256
    recoveryBusyRef.current = true
    setRecoveryBusy(true)
    setError(null)
    try {
      const approval = await recoveryApprove(digest)
      if (!mountedRef.current) return
      if (context !== recoveryContextRef.current) return
      setRecoveryProgress((previous) =>
        new Map(previous).set(digest, { phase: 'approved', approval }),
      )
      closeRecoveryApproval()
    } catch (approveError: unknown) {
      if (!mountedRef.current) return
      if (context !== recoveryContextRef.current) return
      setError(isShellError(approveError) ? approveError : 'unexpected')
      // A stale surface is stale by definition: the block's facts name an
      // entry this device's journal no longer accounts for, so it closes
      // and the listing is read afresh -- the `guidance-file-changed` and
      // `misplaced-unknown` precedent.
      if (isShellError(approveError) && approveError.code === 'recovery-unknown') {
        closeRecoveryApproval()
        refreshRecovery()
      }
    } finally {
      recoveryBusyRef.current = false
      if (mountedRef.current) setRecoveryBusy(false)
    }
  }

  /**
   * Publishes an approved recovery entry through the **existing** publish
   * path (HAP-001-R18): {@link runPublish}, the same body the candidates
   * table's Publish uses, with the approval `recovery_approve` returned.
   * Nothing about the transaction is special-cased here; the entry is kept
   * either way, which is the shell's own `recovery-entry-retained`
   * deferral and not something this surface decides.
   */
  async function handleRecoveryPublish(digest: string) {
    if (runActiveRef.current || runActive || recoveryBusyRef.current) return
    const progress = recoveryProgress.get(digest)
    if (progress === undefined || progress.phase !== 'approved') return

    const { approval } = progress
    const context = recoveryContextRef.current
    recoveryBusyRef.current = true
    setRecoveryBusy(true)
    setRecoveryProgress((previous) =>
      new Map(previous).set(digest, { phase: 'publishing', approval }),
    )
    try {
      const publication = await runPublish(approval)
      if (!mountedRef.current) return
      if (context !== recoveryContextRef.current) return
      if (publication === null) {
        setRecoveryProgress((previous) => {
          const current = previous.get(digest)
          return current?.phase === 'publishing'
            ? new Map(previous).set(digest, { phase: 'approved', approval: current.approval })
            : previous
        })
        return
      }
      setRecoveryProgress((previous) =>
        new Map(previous).set(digest, { phase: 'published', publication }),
      )
    } finally {
      recoveryBusyRef.current = false
      if (mountedRef.current) setRecoveryBusy(false)
    }
  }

  /** The row whose approval block is open, if it is still listed. */
  const approvingCandidate =
    candidates !== null && approvingName !== null
      ? (candidates.rows.find((candidate) => candidate.name === approvingName) ?? null)
      : null
  const approvalConfirmed =
    approvingCandidate !== null && isApprovalConfirmed(approvingCandidate, approvalInput)

  /** The asset root an approval would publish to, or `null` while unknown or unconfigured. */
  const destinationAssetRootId = outbox?.assetRootId ?? null

  /** The descriptor of the adapter the displayed inventory's run was started with, if listed. */
  const inventoryAdapter =
    candidates === null || candidates.adapterId === null
      ? null
      : (adapters.find((adapter) => adapter.id === candidates.adapterId) ?? null)

  /** The work area's status line, or `null` while no workspace is active or its work area is valid. */
  const workAreaLine = workspace === null ? null : formatWorkAreaLine(workspace.workArea)

  /**
   * The finding whose quarantine block is open, if the listing still
   * reports it **at the identity the block was opened for**. A row matching
   * the name at other bytes is a different finding, so the block closes
   * rather than re-binding to it under the user's eyes.
   */
  const quarantiningRow =
    quarantining === null
      ? null
      : (misplaced.find(
          (row) => row.name === quarantining.name && row.sha256 === quarantining.sha256,
        ) ?? null)
  const quarantineConfirmed =
    quarantiningRow !== null && isQuarantineConfirmed(quarantiningRow, quarantineInput)

  /** Whether the typed gate confirms the open guidance write block. */
  const guidanceConfirmed =
    guidanceWrite !== null && isGuidanceConfirmed(guidanceWrite, guidanceInput)

  /** Whether the typed gate confirms the open Catalog repair, and the plan still says one is offered. */
  const catalogRepairConfirmed =
    catalogPreview !== null &&
    catalogPreview.repairable &&
    isCatalogRepairConfirmed(catalogPreview, catalogInput)

  /**
   * The recovery entry whose approval block is open, if the listing still
   * reports it. The block is bound to the entry's **digest**, which is its
   * whole identity here -- unlike a misplaced finding, a recovery entry has
   * no name beside it that could name other bytes -- so a refetch that no
   * longer carries that digest closes the block rather than leaving a
   * decision open over facts nothing reports any more.
   */
  const approvingRecoveryEntry =
    approvingRecovery === null
      ? null
      : (recovery.find((entry) => entry.sha256 === approvingRecovery) ?? null)
  const recoveryApprovalConfirmed =
    approvingRecoveryEntry !== null &&
    // The same pair the row's own button is offered on, re-read from the
    // refetched entry: a listing that arrived while the block was open can
    // report the entry unusable, or reclassify it, and the gate must
    // follow the entry rather than the click that opened it (R1-004).
    isRecoveryApprovable(approvingRecoveryEntry) &&
    isRecoveryApprovalConfirmed(approvingRecoveryEntry, recoveryInput)

  /**
   * One managed kind's block (slice 5c): its own header -- the editable
   * file name for the guidance note, the fixed `.gitignore` line for the
   * ignore rule -- the status line, Preview and Remove, and the Snapshots
   * table once the kind has any. Every fact renders through
   * {@link PlainTextLine}; nothing here writes anything until the write
   * block's typed gate confirms it. Preview is disabled under a write
   * refusal: the shell would reject it whatever the file holds.
   */
  function renderGuidanceBlock(kind: GuidanceKind, header: ReactNode): ReactNode {
    const { status, snapshots } = managed[kind]
    const label = guidanceBlockLabel(kind)
    const frozen = runActive || guidanceBusy
    return (
      <div aria-label={label}>
        {header}
        {status && (
          <p role="status" aria-label={`${label} status`}>
            <PlainTextLine text={formatGuidanceStatusLine(status)} />
          </p>
        )}
        <button
          type="button"
          onClick={() => handleGuidancePreview(kind)}
          disabled={status === null || status.writeRefusal !== null || frozen}
        >
          Preview
        </button>
        <button
          type="button"
          onClick={() => openGuidanceRemove(kind)}
          disabled={status === null || !isGuidanceBlockRemovable(status) || frozen}
        >
          Remove
        </button>
        {snapshots.length > 0 && (
          <table aria-label={`${label} snapshots`}>
            <thead>
              <tr>
                <th>file</th>
                <th>id</th>
                <th>taken at</th>
                <th>sha256 short</th>
                <th>size</th>
                <th>existed</th>
                <th>pinned</th>
                <th>action</th>
              </tr>
            </thead>
            <tbody>
              {snapshots.map((snapshot) => (
                <tr key={snapshot.id}>
                  <td>
                    <PlainTextLine text={snapshot.file} />
                  </td>
                  <td>
                    <PlainTextLine text={snapshot.id} />
                  </td>
                  <td>
                    <PlainTextLine text={formatInstant(snapshot.takenAt)} />
                  </td>
                  <td>
                    <PlainTextLine text={snapshot.sha256Short} />
                  </td>
                  <td>
                    <PlainTextLine text={String(snapshot.size)} />
                  </td>
                  <td>
                    <PlainTextLine text={formatYesNo(snapshot.existed)} />
                  </td>
                  <td>
                    <PlainTextLine text={formatYesNo(snapshot.pinned)} />
                  </td>
                  <td>
                    {/*
                      Every action here is offered only for a snapshot of
                      this very kind (slice 5c review, R1-006). The two file
                      spaces cannot collide today -- the shell lists each
                      kind's snapshots separately -- so this is defence in
                      depth on a surface whose whole point is that the
                      block's facts bind the write.
                    */}
                    {snapshot.kind === kind && (
                      <button
                        type="button"
                        onClick={() => handleGuidancePin(kind, snapshot)}
                        disabled={guidancePinBusy}
                      >
                        {snapshot.pinned ? 'Unpin' : 'Pin'}
                      </button>
                    )}
                    {/*
                      A snapshot of another file is listed -- it is this
                      kind's history -- but restoring it would write a file
                      whose current state the block cannot show, so it is
                      offered only once that file is the one the status line
                      reports.
                    */}
                    {snapshot.kind === kind && status !== null && snapshot.file === status.file && (
                      <>
                        {' '}
                        <button
                          type="button"
                          onClick={() => openGuidanceRestore(kind, snapshot)}
                          disabled={frozen}
                        >
                          Restore
                        </button>
                      </>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
    )
  }

  /**
   * A row's action cell (slice 5b): Approve for an approvable row with no
   * progress yet; once approved, the approval's facts and Publish; once
   * published, the transaction's own state token and the publication's
   * short id; nothing for a row the shell would refuse. Every button is
   * frozen while a run is active (publication of a finished run's
   * candidates is allowed only when no run is active -- spike default).
   */
  function renderRowAction(candidate: Candidate): ReactNode {
    const progress = rowPublications.get(candidate.name)
    if (progress === undefined) {
      if (!isApprovable(candidate)) return null
      return (
        <button
          type="button"
          onClick={() => openApproval(candidate.name)}
          disabled={runActive || isApproving}
        >
          Approve
        </button>
      )
    }
    if (progress.phase === 'published') {
      return (
        <PlainTextLine
          text={`${formatArtifactState(progress.publication.state)} ${shortDigest(progress.publication.publicationId)}`}
        />
      )
    }
    return (
      <>
        <PlainTextLine text={formatApprovedCell(progress.approval)} />
        {!progress.approval.handleHeld && (
          <>
            {' '}
            <mark>{HANDLE_NOT_HELD_MARK}</mark>
          </>
        )}{' '}
        <button
          type="button"
          onClick={() => handlePublish(candidate.name)}
          disabled={runActive || progress.phase === 'publishing'}
        >
          Publish
        </button>
      </>
    )
  }

  /**
   * One finding's remedy cell (slice 5d): exactly the remedies the row's
   * own `remedies` array carries, in the order it carries them, never a set
   * of this component's own -- **intersected with the remedies this
   * renderer knows** ({@link KNOWN_REMEDIES}). A token outside that set
   * renders no button at all, rather than a button whose behaviour would
   * have to be guessed.
   *
   * Which remedies are destructive is read from {@link DESTRUCTIVE_REMEDIES}
   * rather than inferred from what a token is *not*. The old cell asked
   * `remedy === 'quarantine' ? gated : one click`, so anything that was not
   * that exact string became a one-click button -- an unknown remedy was
   * assumed harmless purely because it was unknown. On the one surface in
   * this product that deletes a file inside the user's project, the default
   * for "I do not recognize this" cannot be "act on a single click".
   *
   * Every button is frozen while a run is active or a remedy is in flight,
   * mirroring the shell's own `run-active` refusal so direct IPC and this
   * surface answer alike.
   */
  function renderRemedies(row: MisplacedRow): ReactNode {
    return row.remedies.filter(isKnownRemedy).map((remedy, index) => (
      // Keyed by position, not by token. `remedies` comes off the wire and
      // nothing on it says the tokens are distinct, so a row listing one
      // twice gave two children the same key -- which React reports on
      // `console.error`, the signal this suite treats as a failure, and
      // which makes the two buttons interchangeable to the reconciler
      // (R3-052). The position is stable for the same reason the table's
      // own row key is: the list is replaced whole by each fetch and is
      // never reordered or edited in place.
      <span key={`${index}-${remedy}`}>
        {' '}
        <button
          type="button"
          onClick={() =>
            isDestructiveRemedy(remedy) ? openQuarantine(row) : runRemedy(row, remedy)
          }
          disabled={runActive || remedyBusy}
        >
          {remedyButtonName(remedy)}
        </button>
      </span>
    ))
  }

  /**
   * One recovery entry's action cell (slice 5e): Approve for a usable entry
   * with no progress yet; once approved, the approval's facts and Publish;
   * once published, the transaction's own state token and the
   * publication's short id. An **unusable** entry gets no button at all --
   * the probe already said its bytes are not what it is filed under, so the
   * shell would refuse the approval and offering it would be a button whose
   * only outcome is a banner. The entry is still listed, with the reason
   * beside it (HAP-001-R18).
   *
   * Every button is frozen while a run is active or a recovery write is in
   * flight, mirroring the shell's own `run-active` refusal so direct IPC
   * and this surface answer alike.
   */
  function renderRecoveryAction(entry: RecoveryEntry): ReactNode {
    const progress = recoveryProgress.get(entry.sha256)
    if (progress === undefined) {
      // Both refusing facts, not just `usable` (R1-004): the class is the
      // one the row can carry while every other column reads clean.
      if (!isRecoveryApprovable(entry)) return null
      return (
        <button
          type="button"
          onClick={() => openRecoveryApproval(entry)}
          disabled={runActive || recoveryBusy}
        >
          Approve
        </button>
      )
    }
    if (progress.phase === 'published') {
      return (
        <PlainTextLine
          text={`${formatArtifactState(progress.publication.state)} ${shortDigest(progress.publication.publicationId)}`}
        />
      )
    }
    return (
      <>
        <PlainTextLine text={formatApprovedCell(progress.approval)} />
        {!progress.approval.handleHeld && (
          <>
            {' '}
            <mark>{HANDLE_NOT_HELD_MARK}</mark>
          </>
        )}{' '}
        <button
          type="button"
          onClick={() => handleRecoveryPublish(entry.sha256)}
          disabled={runActive || recoveryBusy || progress.phase === 'publishing'}
        >
          Publish
        </button>
      </>
    )
  }

  const activeApprovals = approvals.filter((approval) => approval.status === 'active')
  const selectedAdapter = adapters.find((adapter) => adapter.id === adapterId) ?? null
  const promptTooLarge = promptByteLength(prompt) > PROMPT_MAX_BYTES
  const startDisabled =
    runActive || switchPreparing || adapterId === null || chosenApprovalId === null || promptTooLarge
  /**
   * What Start still needs, named beside it (#183): a disabled Start with
   * no reason read as a hang during VP-S29's first run. Empty while a run is
   * active -- Start is disabled for the run then, and the badge says so.
   */
  const startNeeds = runActive
    ? []
    : [
        ...(adapterId === null ? ['an adapter'] : []),
        ...(chosenApprovalId === null ? ['an approval'] : []),
        ...(promptTooLarge ? ['a prompt of 16 KiB or less'] : []),
        ...(switchPreparing ? ['the switch preparation to finish'] : []),
      ]

  return (
    <section aria-label="Agent">
      <h2>Agent</h2>

      <p>
        {/* No test hook: the badge is fixed copy, so its own text is what
            a test should ask for, and it is what a user reads. R3-017 and
            R3-032 took the last `data-testid` queries off this surface;
            this one was left behind and a test written after them reached
            for it again (R3-045). */}
        <span>advisory scope — not a sandbox</span>
      </p>
      <p data-testid="agent-producer-line">producer: unsigned (unknown)</p>

      {error && (
        <div role="alert" data-testid="agent-error-banner">
          {isRestoredRunError(error) ? (
            // A launch that started nothing (S2): its refusal's message,
            // when it has one, then the error the run it put back met
            // while it was pending, each on its own line.
            <>
              {error.error !== null && (
                <div>
                  <PanelErrorLine error={error.error} />
                </div>
              )}
              <div>
                <PanelErrorLine error={error.restored} />
              </div>
            </>
          ) : isAttachFailedError(error) ? (
            <>
              <div>{ATTACH_FAILED_LINE}</div>
              <div>
                <PanelErrorLine error={error.attachFailed} />
              </div>
            </>
          ) : (
            <PanelErrorLine error={error} />
          )}
        </div>
      )}

      <div>
        {/*
          Held while a remedy is in flight as well as during a run: a
          quarantine that resolves after the project has changed has already
          taken a file out of the old one, and the generation guard would
          drop its receipt -- correctly, since posting it under the new
          project would read as a move inside that project, but leaving the
          user never told that the file left. Holding the pick for the
          length of one remedy is the only answer that is both.
        */}
        <button
          type="button"
          onClick={handlePickWorkspace}
          disabled={isPickingWorkspace || runActive || remedyBusy || switchPreparing}
        >
          Pick workspace
        </button>
        {workspace && (
          <p>
            Workspace: <PlainTextLine text={workspace.displayPath} />
          </p>
        )}
        {workspaceStatus && <p role="status">{workspaceStatus}</p>}
        {outbox && (
          // A status line like the workspace-pick status beside it, named
          // so the two live regions stay distinguishable (R3-018).
          <p role="status" aria-label="Outbox">
            <PlainTextLine text={formatOutboxStatusLine(outbox)} />
          </p>
        )}
        {workAreaLine !== null && (
          // The work area's own status line (slice 5b, HAP-001-R7), a third
          // named live region beside the outbox line: fixed copy, rendered
          // only while the check reports the area invalid.
          <p role="status" aria-label="Work area">
            {workAreaLine}
          </p>
        )}
        {/*
          The whole-outbox inventory (slice 5c): what unmediated producers
          left at the outbox root or under a run subdirectory the shell no
          longer remembers, listed without a run and approvable as
          unattributed. Live only over an active workspace and never during
          a run, since Start clears the table for the run's own inventory.
        */}
        <button
          type="button"
          onClick={handleListOutbox}
          disabled={runActive || workspace === null || isListingOutbox}
        >
          List outbox
        </button>
      </div>

      <div>
        <label htmlFor="agent-adapter">Adapter</label>
        <select
          id="agent-adapter"
          value={adapterId ?? ''}
          disabled={runActive}
          onChange={(event) => {
            // A `change` dispatched at a disabled select still reaches
            // React; the guard keeps the selection frozen regardless -- and
            // the ref is read first, because `runActive` and `disabled` are
            // both one render behind a run that has just started.
            if (runActiveRef.current || runActive) return
            setAdapterId(event.target.value === '' ? null : event.target.value)
          }}
        >
          <option value="">Select an adapter</option>
          {adapters.map((adapter) => (
            <option key={adapter.id} value={adapter.id}>
              {stripControlCharacters(adapter.displayName)}
            </option>
          ))}
        </select>
        <SwitchCheckLine
          adapterId={adapterId}
          contextKey={String(definitionGeneration)}
          disabled={runActive}
          onHostChange={setSwitchHost}
        />
        {selectedAdapter && (
          <p>
            <PlainTextLine text={selectedAdapter.notes} />
          </p>
        )}
        {selectedAdapter?.transportClass === 'pty' && (
          <p data-testid="agent-transport-disclosure">{PTY_TRANSPORT_DISCLOSURE}</p>
        )}

        <label htmlFor="agent-approval">Approval</label>
        <select
          id="agent-approval"
          value={chosenApprovalId === null ? '' : String(chosenApprovalId)}
          disabled={runActive}
          onChange={(event) => {
            if (runActiveRef.current || runActive) return
            setApprovalId(event.target.value === '' ? null : event.target.value)
          }}
        >
          <option value="">Select an approval</option>
          {activeApprovals.map((approval) => {
            // An approval whose executable the shell found gone or changed
            // stays listed, named and disabled, rather than vanishing: the
            // operator learns why it cannot be picked (#184).
            const note = executablePresenceNote(approval)
            const path = stripControlCharacters(approval.evidence.canonicalPath)
            return (
              <option
                key={approval.approvalId}
                value={approval.approvalId}
                disabled={!isLaunchableApproval(approval)}
              >
                {note === null ? path : `${path} (${note})`}
              </option>
            )
          })}
        </select>

        <label htmlFor="agent-prompt">Prompt</label>
        <textarea
          id="agent-prompt"
          value={prompt}
          onChange={(event) => setPrompt(event.target.value)}
          aria-invalid={promptTooLarge}
        />
        {promptTooLarge && (
          <p data-testid="agent-prompt-size-validation">
            {`Prompt exceeds the 16 KiB size limit (${promptByteLength(prompt)} bytes); reduce it before starting.`}
          </p>
        )}

        <button
          type="button"
          onClick={handleStart}
          disabled={startDisabled}
          aria-describedby={startNeeds.length > 0 ? 'agent-start-needs' : undefined}
        >
          Start
        </button>
        <button type="button" onClick={handleStop} disabled={activeId === null}>
          Stop
        </button>
        {startNeeds.length > 0 && (
          <p id="agent-start-needs">{`Start needs: ${startNeeds.join(', ')}.`}</p>
        )}

        {/* #187: the operator answers a dialog the child shows -- only while
            a run is live and its adapter's transport is the pseudo-terminal
            one (the adapter select is frozen for the run, so the selected
            adapter is the run's own). The field is held read-only rather
            than disabled while a send is pending, so it keeps focus for the
            next Enter. */}
        {activeId !== null && selectedAdapter?.transportClass === 'pty' && (
          <fieldset>
            <legend>Answer the terminal</legend>
            <p>A line is sent followed by Enter; a key is sent on its own.</p>
            <label htmlFor="agent-terminal-line">Line to send</label>
            <input
              id="agent-terminal-line"
              type="text"
              value={terminalLine}
              readOnly={sendingInput}
              onChange={(event) => {
                if (sendingInputRef.current) return
                setTerminalLine(event.target.value)
              }}
              onKeyDown={(event) => {
                if (event.key !== 'Enter' || event.nativeEvent.isComposing) return
                event.preventDefault()
                handleSendLine()
              }}
            />
            <button
              type="button"
              onClick={handleSendLine}
              disabled={sendingInput || terminalLine === ''}
            >
              Send line
            </button>
            {TERMINAL_KEY_CONTROLS.map((control) => (
              <button
                key={control.key}
                type="button"
                aria-label={control.name}
                onClick={() => void handleSendInput({ kind: 'key', key: control.key })}
                disabled={sendingInput}
              >
                {control.text}
              </button>
            ))}
          </fieldset>
        )}
      </div>

      {/*
        The same-device model switch (checkpoint-and-restart switching,
        T6): its target and approval are the pickers above, and a run it
        starts goes through `launchRun` like any Start. Remounted with
        `DefinitionSection` on a pick, so a checkpoint of one project is
        never offered under the next.
      */}
      <SwitchSection
        key={`switch-${definitionGeneration}`}
        targetAdapterId={adapterId}
        chosenHost={switchHost}
        approvalId={chosenApprovalId}
        runLive={activeId !== null}
        launching={isSpawning}
        onPreparingChange={setSwitchPreparing}
        restart={handleSwitchRestart}
      />

      {/*
        The portable-work handoff (T6 of `odd/tasks/portable-work-handoff.md`):
        its logical agent is the adapter picked above, and the sender's
        steps wait while a run is live, launching or being switched
        (stop-first; the shell would refuse them `run-active`). Remounted
        with `DefinitionSection` on a pick, so a handoff prepared in one
        project is never offered under the next.
      */}
      <HandoffSection
        key={`handoff-${handoffGeneration}`}
        adapterId={adapterId}
        runActive={runActive || switchPreparing}
        approvalId={chosenApprovalId}
        chosenHost={switchHost}
        resume={handleHandoffResume}
      />

      <p>
        State: <strong>{badge}</strong>
      </p>
      {memoryProposal !== null && (
        <div aria-label="Memory publication proposal">
          {memoryProposal.kind === 'published' ? (
            <p role="status">Memory published.</p>
          ) : (
            <>
              <p>
                The run ended after your memory was last published. Publish memory now? Omnifrons never publishes on
                its own.
              </p>
              <button type="button" disabled={memoryProposal.kind === 'publishing'} onClick={publishMemoryNow}>
                {memoryProposal.kind === 'publishing' ? 'Publishing memory…' : 'Publish memory now'}
              </button>
            </>
          )}
          {memoryProposal.kind === 'failed' && (
            <p role="alert">
              <PlainTextLine text={memoryProposal.text} />
            </p>
          )}
        </div>
      )}

      <ul aria-label="Agent transcript">
        {transcript.trimmedCount > 0 && (
          <li>
            <mark>
              {`showing the last ${MAX_TRANSCRIPT_ENTRIES} entries; ${transcript.trimmedCount} earlier entries are not shown`}
            </mark>
          </li>
        )}
        {transcript.entries.map((item) => (
          <TranscriptEntryView key={item.key} item={item} pastBudget={pastRichBudget.has(item.key)} />
        ))}
      </ul>

      {candidates && (
        <section aria-label="Candidates">
          <table>
            <thead>
              <tr>
                <th>name</th>
                <th>size</th>
                <th>sha256</th>
                <th>type</th>
                <th>class</th>
                <th>attribution</th>
                <th>state</th>
                <th>action</th>
              </tr>
            </thead>
            <tbody>
              {candidates.rows.map((candidate, index) => (
                // An index key is sound here: the list is replaced whole by
                // each fetch and is never reordered or edited in place.
                <CandidateRow
                  key={index}
                  candidate={candidate}
                  action={renderRowAction(candidate)}
                />
              ))}
            </tbody>
          </table>

          {approvingCandidate && (
            // The publication approval surface (HAP-001-R22; TM-001-R1/R7):
            // the row's identity-bound facts verbatim, each through
            // PlainTextLine, the act-as identity as fixed copy, and a
            // digest-typed confirmation the user fills -- beside the table,
            // outside the transcript, never inside a terminal pane
            // (RCS-001-R6). The destination asset root is not known before
            // the shell answers, so it is shown in the row once approved.
            <div aria-label="Publication approval" data-testid="publication-approval">
              <p>
                name: <PlainTextLine text={approvingCandidate.name} />
              </p>
              <p>
                class: <PlainTextLine text={approvingCandidate.class ?? NULL_FACT} />
              </p>
              <p>
                type: <PlainTextLine text={approvingCandidate.detectedType ?? NULL_FACT} />
              </p>
              <p>
                size:{' '}
                <PlainTextLine
                  text={
                    approvingCandidate.size === null ? NULL_FACT : String(approvingCandidate.size)
                  }
                />
              </p>
              <p>
                sha256: <PlainTextLine text={approvingCandidate.sha256 ?? NULL_FACT} />
              </p>
              <p>
                sha256 short: <PlainTextLine text={approvingCandidate.sha256Short ?? NULL_FACT} />
              </p>
              <p>
                attribution:{' '}
                <PlainTextLine text={formatAttributionFact(approvingCandidate.attribution)} />
              </p>
              <p>
                destination: <PlainTextLine text={formatDestinationFact(outbox)} />
              </p>
              <p>
                scope: <PlainTextLine text={formatScopeFact(candidates, inventoryAdapter)} />
              </p>
              <p>{APPROVAL_ACT_AS_LINE}</p>
              <label htmlFor="agent-approval-confirm-input">
                Type the short digest (
                <PlainTextLine text={approvingCandidate.sha256Short ?? NULL_FACT} />) to approve
              </label>
              <input
                id="agent-approval-confirm-input"
                value={approvalInput}
                disabled={runActive || isApproving}
                onChange={(event) => setApprovalInput(event.target.value)}
              />
              <button
                type="button"
                onClick={handleConfirmApproval}
                disabled={
                  !approvalConfirmed || destinationAssetRootId === null || runActive || isApproving
                }
              >
                Approve publication
              </button>
            </div>
          )}
        </section>
      )}

      {/*
        The guidance-note installer (slice 5c; HAP-001 D18, R42): a sibling
        of the transcript, the candidates table and the Publications table,
        never inside any of them (RCS-001-R6). The system proposes -- a
        preview of the exact block it would write -- and the user disposes,
        through a typed short-digest gate over the file's own digest. The
        proposed block is display-only text throughout: nothing here reads
        it as an instruction and nothing renders it as markup, so no content
        path can approve or trigger anything (HAP-001-R22, TM-001-R1).
      */}
      <section aria-label="Guidance">
        <p>{GUIDANCE_ADVISORY_LINE}</p>

        {renderGuidanceBlock(
          'guidance',
          <>
            <label htmlFor="agent-guidance-file">Guidance file</label>
            <input
              id="agent-guidance-file"
              value={guidanceFileDraft}
              onChange={(event) => setGuidanceFileDraft(event.target.value)}
              onBlur={commitGuidanceFile}
              onKeyDown={(event) => {
                if (event.key === 'Enter') commitGuidanceFile()
              }}
            />
          </>,
        )}

        {renderGuidanceBlock('ignore', <p>{`Ignore file: ${IGNORE_FILE}`}</p>)}

        {guidanceWrite && (
          // The write surface: the facts the request is bound to, the
          // proposed block one line per text line, the reversibility
          // sentence, the act-as identity, and a digest-typed confirmation
          // the user fills. Nothing here is pre-filled from any
          // harness-originated value (TM-001-R1), and the request carries
          // the shell's own digest, never the typed one.
          <div aria-label="Guidance write" data-testid="guidance-write">
            <p>
              file: <PlainTextLine text={guidanceWrite.file} />
            </p>
            <p>
              action: <PlainTextLine text={formatGuidanceAction(guidanceWrite.action)} />
            </p>
            {guidanceWrite.command === 'apply' && (
              <>
                <p>proposed:</p>
                {/*
                  The proposed block, named rather than hooked (slice 5c
                  review, R3-017): one child per rendered line, so the
                  container's accessible name is enough to reach both the
                  block and its lines without a `data-testid`.
                */}
                <div aria-label="proposed block">
                  {splitProposedLines(guidanceWrite.proposed).map((line, index) => (
                    // An index key is sound here: the list is derived once
                    // from an immutable proposal and is never reordered or
                    // edited.
                    <div key={index}>
                      <PlainTextLine text={line} />
                    </div>
                  ))}
                </div>
              </>
            )}
            {guidanceWrite.command === 'remove' && <p>{GUIDANCE_REMOVE_SCOPE_LINE}</p>}
            {guidanceWrite.command === 'restore' && (
              // The snapshot's recorded facts, then the two disclosures the
              // facts alone do not carry (R1-002): that its bytes are never
              // shown, and -- when it recorded no file -- that restoring it
              // deletes rather than writes. Both stand before the gate.
              <>
                <p>
                  <PlainTextLine text={formatSnapshotFact(guidanceWrite.snapshot)} />
                </p>
                <p>{GUIDANCE_RESTORE_BYTES_LINE}</p>
                {!guidanceWrite.snapshot.existed && <p>{GUIDANCE_RESTORE_REMOVES_LINE}</p>}
              </>
            )}
            {guidanceWrite.fileSha256Short === null ? (
              <p>file: absent</p>
            ) : (
              <p>
                file sha256 short: <PlainTextLine text={guidanceWrite.fileSha256Short} />
              </p>
            )}
            <p>{GUIDANCE_SNAPSHOT_SENTENCE}</p>
            <p>{APPROVAL_ACT_AS_LINE}</p>
            <label htmlFor="agent-guidance-gate">
              {`Type the ${guidanceWrite.gateSubject} short digest (`}
              <PlainTextLine text={guidanceWrite.gate} />
              {`) to ${guidanceWrite.gateVerb}`}
            </label>
            <input
              id="agent-guidance-gate"
              value={guidanceInput}
              disabled={runActive || guidanceBusy}
              onChange={(event) => setGuidanceInput(event.target.value)}
            />
            <button
              type="button"
              onClick={handleGuidanceWrite}
              disabled={!guidanceConfirmed || runActive || guidanceBusy}
            >
              {guidanceWriteButtonName(guidanceWrite)}
            </button>
          </div>
        )}

        {guidanceResult !== null && (
          <p role="status" aria-label="Guidance result">
            <PlainTextLine text={guidanceResult} />
          </p>
        )}
      </section>

      {/*
        ADR-0005 sub-slice 1i: the agent-definition scan and verify, a
        sibling of Guidance. Unlike Guidance's own state (reset here and
        refetched through `refreshGuidance` after a pick -- see
        `handlePickWorkspace` above), `DefinitionSection` owns every bit
        of its own loading/error/data state internally and exposes no
        prop this panel could use to reset it. Keying it on
        `definitionGeneration` (bumped only on a successful pick, see
        where that state is declared above) makes a pick, or a switch
        from one workspace to another, replace it with a brand new
        instance instead of leaving the previous one's report on screen:
        React unmounts the old instance (its own `mountedRef` cleanup
        stops any still-in-flight scan or verify from touching state
        nobody can see anymore) and mounts a fresh one, whose own mount
        effect runs a quiet scan against the newly active workspace.
      */}
      <DefinitionSection key={definitionGeneration} />

      {/*
        Wrong roots (slice 5d; HAP-001-R32, R33, R34, D16): a sibling of the
        transcript, the Candidates region, the Guidance region and the
        Publications region, never inside any of them, and never inside an
        output pane (RCS-001-R6). Every fact renders through
        `PlainTextLine`; nothing here moves a file until its own remedy is
        chosen, and quarantine -- the one remedy that removes the original
        -- only through a typed short-digest gate.
      */}
      <section aria-label="Wrong roots">
        {wrongRoot ? (
          <p role="status" aria-label="Output discipline">
            <PlainTextLine text={formatWrongRootStatusLine(wrongRoot)} />
          </p>
        ) : (
          // The report is unknown, which is a fact and is stated. It is
          // given a name of its own rather than reusing `Output discipline`
          // so that "the report says X" and "there is no report" can never
          // be read as the same thing by anything downstream.
          <p role="status" aria-label="Output discipline unavailable">
            {OUTPUT_DISCIPLINE_UNKNOWN_LINE}
          </p>
        )}
        {/*
          Every disclosure the report carries, one line each and verbatim:
          they are the contract's own honesty about what is *not* prevented
          (HAP-001-R33, R34), so none may be collapsed, truncated, or hidden
          behind a toggle.

          Rendered **outside** the status check, which is the whole point.
          These lines used to live inside `{wrongRoot && ...}`, and
          `wrongroot_status` fails silently to `null`: with the status
          rejecting, the surface showed no discipline line, no disclosures
          and no banner, while Scan stayed enabled and Quarantine stayed
          offered -- the product still doing the thing and no longer saying
          what it does not prevent. A disclosure that a failed fetch can
          remove is not a disclosure. `FALLBACK_DISCLOSURES` also covers a
          report that arrives carrying none, which the contract says cannot
          happen and which this surface therefore must not depend on.
        */}
        <ul aria-label="Output discipline disclosures">
          {(wrongRoot && Array.isArray(wrongRoot.disclosures) && wrongRoot.disclosures.length > 0
            ? wrongRoot.disclosures
            : FALLBACK_DISCLOSURES
          ).map((disclosure, index) => (
            // An index key is sound here: the list is replaced whole by
            // each fetch and is never reordered or edited in place.
            <li key={index}>
              <PlainTextLine text={String(disclosure)} />
            </li>
          ))}
        </ul>

        {/*
          The scan observes and holds nothing, so it stays live while a run
          is active -- the shell's own `wrongroot_scan` takes no lock and a
          run-end scan is this same body.
        */}
        <button type="button" onClick={handleScan} disabled={isScanning}>
          Scan
        </button>
        {scanSummary !== null && (
          <p role="status" aria-label="Wrong roots scan">
            <PlainTextLine text={scanSummary} />
          </p>
        )}

        {/*
          Why the table is empty, when it is empty for a reason other than
          "nothing is misplaced" (HAP-001-R32). An empty table and a failed
          listing look identical, and on a detection surface they are
          opposite facts, so the reason is carried separately and said out
          loud rather than left to be inferred from a blank space.
        */}
        {misplacedFault !== null && (
          // Two faults, two accessible names: `unavailable` is "there is no
          // table because the listing did not answer", `dropped` is "the
          // table below is real but short". Naming both "Misplaced files
          // unavailable" told a screen reader the findings were unavailable
          // while the findings were on the screen beside it (R3-047).
          <p
            role="status"
            aria-label={
              misplacedFault === 'unavailable'
                ? 'Misplaced files unavailable'
                : 'Misplaced files incomplete'
            }
          >
            {misplacedFault === 'unavailable'
              ? MISPLACED_UNAVAILABLE_SENTENCE
              : MISPLACED_ROWS_DROPPED_SENTENCE}
          </p>
        )}

        {misplaced.length > 0 && (
          <table aria-label="Misplaced files">
            <thead>
              <tr>
                <th>name</th>
                <th>class</th>
                <th>type</th>
                <th>size</th>
                <th>sha256 short</th>
                <th>reason</th>
                <th>remedies</th>
              </tr>
            </thead>
            <tbody>
              {misplaced.map((row, index) => (
                // An index key is sound here: the list is replaced whole by
                // each fetch and is never reordered or edited in place.
                <tr key={index}>
                  <td>
                    {/*
                      The project-relative name the scan reported:
                      display-only text. It is never resolved as a path,
                      never used to build a link, and never sent anywhere
                      but back to `misplaced_remedy` as the finding's own
                      identity (RCS-001-R14).

                      Stripping happens for display only, so two findings
                      whose names differ solely by an invisible character
                      render as the same string in this cell -- and one of
                      them is about to be offered a delete button. The mark
                      says the displayed name is not the whole name, which
                      is what tells the user to compare the digest column
                      instead of trusting their eyes.
                    */}
                    <PlainTextLine text={row.name} />
                    {hasHiddenCharacters(row.name) && ` ${NAME_HAS_HIDDEN_CHARACTERS_MARK}`}
                  </td>
                  <td>
                    <PlainTextLine text={row.class} />
                  </td>
                  <td>
                    <PlainTextLine text={row.detectedType} />
                  </td>
                  <td>
                    <PlainTextLine text={String(row.size)} />
                  </td>
                  <td>
                    <PlainTextLine text={row.sha256Short} />
                  </td>
                  <td>
                    <PlainTextLine text={formatWrongRootReason(row.reason)} />
                  </td>
                  <td>{renderRemedies(row)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}

        {quarantiningRow && (
          // The quarantine confirmation (HAP-001-R32; TM-001-R1/R7): the
          // finding's identity-bound facts verbatim, each through
          // PlainTextLine, the sentence saying what the move does, the
          // act-as identity as fixed copy, and a digest-typed confirmation
          // the user fills -- beside the table, outside the transcript,
          // never inside a terminal pane (RCS-001-R6).
          //
          // A `section` rather than a `div` carrying an `aria-label`: the
          // label is what names this block for a screen reader, and an
          // `aria-label` on a role-less element names nothing. Moving the
          // test hook off `data-testid` and onto `aria-label` was the shape
          // of the earlier fix, not its substance; an element with a real
          // role and an accessible name is the substance.
          <section aria-label="Quarantine confirmation">
            <p>
              name: <PlainTextLine text={quarantiningRow.name} />
              {hasHiddenCharacters(quarantiningRow.name) &&
                ` ${NAME_HAS_HIDDEN_CHARACTERS_MARK}`}
            </p>
            <p>
              class: <PlainTextLine text={quarantiningRow.class} />
            </p>
            <p>
              type: <PlainTextLine text={quarantiningRow.detectedType} />
            </p>
            <p>
              size: <PlainTextLine text={String(quarantiningRow.size)} />
            </p>
            <p>
              sha256: <PlainTextLine text={quarantiningRow.sha256} />
            </p>
            <p>
              sha256 short: <PlainTextLine text={quarantiningRow.sha256Short} />
            </p>
            <p>
              reason: <PlainTextLine text={formatWrongRootReason(quarantiningRow.reason)} />
            </p>
            <p>{QUARANTINE_SCOPE_LINE}</p>
            <p>{APPROVAL_ACT_AS_LINE}</p>
            <label htmlFor="agent-quarantine-gate">
              Type the short digest (
              <PlainTextLine text={quarantiningRow.sha256Short} />) to quarantine
            </label>
            <input
              id="agent-quarantine-gate"
              value={quarantineInput}
              disabled={runActive || remedyBusy}
              onChange={(event) => setQuarantineInput(event.target.value)}
            />
            <button
              type="button"
              onClick={() => runRemedy(quarantiningRow, 'quarantine')}
              disabled={!quarantineConfirmed || runActive || remedyBusy}
            >
              Quarantine file
            </button>
          </section>
        )}

        {remedyUnanswered && (
          // A remedy that has gone unanswered past the notice window. The
          // section stays frozen -- the request cannot be withdrawn and the
          // file may be part-way out of the project -- so what this line
          // adds is the fact, not a way out (R3-042).
          <p role="status" aria-label="Remedy unanswered">
            {REMEDY_UNANSWERED_SENTENCE}
          </p>
        )}

        {remedyResult !== null && (
          <p role="status" aria-label="Remedy result">
            <PlainTextLine text={remedyResult} />
          </p>
        )}
      </section>

      {/*
        The Catalog repair (slice 5e; HAP-001-R23, R39, R40, D18): a sibling
        of the transcript, the Candidates region, the Guidance region, the
        Wrong roots region and the Publications region, never inside any of
        them (RCS-001-R6). The system proposes -- a preview naming the lines
        by number -- and the user disposes, through a typed short-digest
        gate over the catalog's own digest. **No line's content is ever
        rendered**: the Catalog is synchronized, portable, untrusted text
        (HAP-001-R40), and a line number identifies exactly one line without
        putting any of it on the screen.
      */}
      <section aria-label="Catalog">
        {catalogPreview !== null ? (
          <p role="status" aria-label="Catalog plan">
            <PlainTextLine text={formatCatalogPreviewLine(catalogPreview)} />
          </p>
        ) : catalogFault ? (
          // Why there is no plan, when there is no plan for a reason other
          // than "none was asked for". It **replaces** the not-previewed
          // line rather than standing beside it: a preview that was asked
          // for and did not answer is not a catalog "nothing here has read
          // yet", and saying both would make one of the two false. Its own
          // accessible name, so "the plan says X", "no plan was asked for"
          // and "the plan could not be read" are three facts downstream can
          // never confuse -- the `Output discipline unavailable` shape.
          <p role="status" aria-label="Catalog preview unavailable">
            {CATALOG_PREVIEW_UNAVAILABLE_SENTENCE}
          </p>
        ) : (
          <p role="status" aria-label="Catalog plan">{CATALOG_NOT_PREVIEWED_LINE}</p>
        )}
        {/*
          The preview reads the whole Catalog and holds no handle, so it
          stays live while a run is active -- the shell's own
          `catalog_repair_preview` refuses no run, and seeing what is wrong
          is not a write (slice 5e, D4). It does take the publication
          surface lock for the length of the read, so it is serialized
          against a publication in progress rather than free of the shell's
          locking altogether (R1-009).
        */}
        <button type="button" onClick={handleCatalogPreview} disabled={catalogPreviewBusy}>
          Preview repair
        </button>

        {catalogPreview !== null && catalogPreview.drops.length > 0 && (
          <ul aria-label="Catalog repair drops">
            {catalogPreview.drops.map((drop, index) => (
              // An index key is sound here: the list is replaced whole by
              // each preview and is never reordered or edited in place.
              <li key={index}>
                <PlainTextLine text={formatRepairDrop(drop)} />
              </li>
            ))}
          </ul>
        )}
        {catalogPreview !== null && catalogPreview.refusals.length > 0 && (
          <ul aria-label="Catalog repair refusals">
            {catalogPreview.refusals.map((refusal, index) => (
              <li key={index}>
                <PlainTextLine text={formatRepairRefusal(refusal)} />
              </li>
            ))}
          </ul>
        )}

        {catalogPreview !== null && catalogPreview.repairable && (
          // The repair confirmation (TM-001-R1/R7): the plan's identity
          // facts verbatim, the sentence saying what the rewrite removes
          // and that this product offers no way back to the copy it keeps,
          // the act-as identity as fixed copy, and a digest-typed
          // confirmation the user fills. A plan whose `repairable` is false
          // renders none of this -- there is no Repair button at all.
          <section aria-label="Catalog repair confirmation">
            <p>
              sha256: <PlainTextLine text={catalogPreview.sha256} />
            </p>
            <p>
              sha256 short: <PlainTextLine text={shortDigest(catalogPreview.sha256)} />
            </p>
            <p>
              lines to drop: <PlainTextLine text={String(catalogPreview.drops.length)} />
            </p>
            <p>
              records kept: <PlainTextLine text={String(catalogPreview.keptRecords)} />
            </p>
            <p>{CATALOG_REPAIR_SCOPE_LINE}</p>
            <p>{APPROVAL_ACT_AS_LINE}</p>
            <label htmlFor="agent-catalog-gate">
              Type the short digest (
              <PlainTextLine text={shortDigest(catalogPreview.sha256)} />) to repair
            </label>
            <input
              id="agent-catalog-gate"
              value={catalogInput}
              disabled={runActive || catalogRepairBusy}
              onChange={(event) => setCatalogInput(event.target.value)}
            />
            <button
              type="button"
              onClick={handleCatalogRepair}
              disabled={!catalogRepairConfirmed || runActive || catalogRepairBusy}
            >
              Repair catalog
            </button>
          </section>
        )}

        {catalogResult !== null && (
          <p role="status" aria-label="Catalog repair result">
            <PlainTextLine text={catalogResult} />
          </p>
        )}
      </section>

      {/*
        Recovery entries (slice 5e; HAP-001-R18, R22, D3): the bytes a
        publication held when its outbox path stopped naming them. Another
        sibling region, never nested. Every entry this device's journal
        accounts for is listed -- an unusable one included, with the reason
        said and no Approve button -- and re-publishing one goes through the
        5b approval shape and then the existing Publish path, unchanged.
      */}
      <section aria-label="Recovery">
        <p>{RECOVERY_ADVISORY_LINE}</p>
        <p>{RECOVERY_DEVICE_WIDE_LINE}</p>
        {recoveryFault === 'unavailable' ? (
          // A listing that did not answer **replaces** the count rather
          // than standing beside it: `recovery entries: 0` is a claim about
          // this device, and it is the one claim a failed read must not
          // make. Three faults, three accessible names, the R3-047 shape.
          <p role="status" aria-label="Recovery entries unavailable">
            {RECOVERY_UNAVAILABLE_SENTENCE}
          </p>
        ) : recoveryFault === 'no-workspace' ? (
          // Idle replaces the count for the same reason and says a
          // different thing: nothing was read, because nothing was asked
          // (R1-007).
          <p role="status" aria-label="Recovery entries not read">
            {RECOVERY_NO_WORKSPACE_SENTENCE}
          </p>
        ) : (
          <p role="status" aria-label="Recovery count">
            <PlainTextLine text={formatRecoveryCountLine(recovery)} />
          </p>
        )}
        {recoveryFault === 'dropped' && (
          // The count beside it is real and the table below is short of the
          // listing, which is a different fact from "there is no table".
          <p role="status" aria-label="Recovery entries incomplete">
            {RECOVERY_ROWS_DROPPED_SENTENCE}
          </p>
        )}

        {recovery.length > 0 && (
          <table aria-label="Recovery entries">
            <thead>
              <tr>
                <th>sha256 short</th>
                <th>name</th>
                <th>size</th>
                <th>recovered at</th>
                <th>recovered from</th>
                <th>class</th>
                <th>usable</th>
                <th>action</th>
              </tr>
            </thead>
            <tbody>
              {recovery.map((entry, index) => (
                // An index key is sound here: the list is replaced whole by
                // each fetch and is never reordered or edited in place.
                <tr key={index}>
                  <td>
                    <PlainTextLine text={shortDigest(entry.sha256)} />
                  </td>
                  <td>
                    {/* The name the re-publication would register and write
                        this under, in full: it is what the class below is
                        read from, and a short form would hide the extension
                        that decides it (R1-004). */}
                    <PlainTextLine text={entry.displayName} />
                  </td>
                  <td>
                    <PlainTextLine text={entry.size === null ? NULL_FACT : String(entry.size)} />
                  </td>
                  <td>
                    <PlainTextLine text={formatInstant(entry.recoveredAt)} />
                  </td>
                  <td>
                    <PlainTextLine text={shortDigest(entry.recoveredFrom)} />
                  </td>
                  <td>
                    <PlainTextLine text={entry.class ?? NULL_FACT} />
                    {/* Marked only for an entry the probe *did* confirm: an
                        unusable one already carries its own mark, and two
                        marks saying "no button" would not say more than
                        one. */}
                    {entry.usable && !isRecoveryApprovable(entry) && (
                      <>
                        {' '}
                        <mark>{RECOVERY_UNAPPROVABLE_CLASS_MARK}</mark>
                      </>
                    )}
                  </td>
                  <td>
                    <PlainTextLine text={formatYesNo(entry.usable)} />
                    {!entry.usable && (
                      <>
                        {' '}
                        <mark>{RECOVERY_UNUSABLE_MARK}</mark>
                      </>
                    )}
                  </td>
                  <td>{renderRecoveryAction(entry)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}

        {approvingRecoveryEntry && (
          // The recovery approval surface (HAP-001-R18, R22; TM-001-R1/R7):
          // the entry's identity-bound facts verbatim, each through
          // PlainTextLine, **the publication it was recovered from in full**
          // -- so the user knows what they are re-publishing -- the
          // unattributed fact with nothing standing in for a producer, the
          // destination, what re-publishing actually registers, the act-as
          // identity as fixed copy, and a digest-typed confirmation the user
          // fills. Beside the table, outside the transcript (RCS-001-R6).
          <section aria-label="Recovery approval">
            <p>
              sha256: <PlainTextLine text={approvingRecoveryEntry.sha256} />
            </p>
            <p>
              sha256 short: <PlainTextLine text={shortDigest(approvingRecoveryEntry.sha256)} />
            </p>
            <p>
              {/* What this will be registered and written as -- the fact the
                  block asked permission for without showing (R1-004). */}
              name: <PlainTextLine text={approvingRecoveryEntry.displayName} />
            </p>
            <p>
              size:{' '}
              <PlainTextLine
                text={
                  approvingRecoveryEntry.size === null
                    ? NULL_FACT
                    : String(approvingRecoveryEntry.size)
                }
              />
            </p>
            <p>
              recovered at: <PlainTextLine text={formatInstant(approvingRecoveryEntry.recoveredAt)} />
            </p>
            <p>
              recovered from: <PlainTextLine text={approvingRecoveryEntry.recoveredFrom} />
            </p>
            <p>
              {/* The class this project's policy gives that name and these
                  bytes: the fact that decides whether the approval is
                  allowed at all (R1-004). */}
              class: <PlainTextLine text={approvingRecoveryEntry.class ?? NULL_FACT} />
            </p>
            <p>
              usable: <PlainTextLine text={formatYesNo(approvingRecoveryEntry.usable)} />
            </p>
            <p>{RECOVERY_ATTRIBUTION_LINE}</p>
            <p>
              destination: <PlainTextLine text={formatDestinationFact(outbox)} />
            </p>
            <p>{RECOVERY_APPROVAL_SCOPE_LINE}</p>
            <p>{RECOVERY_DEVICE_SCOPE_LINE}</p>
            <p>{APPROVAL_ACT_AS_LINE}</p>
            <label htmlFor="agent-recovery-gate">
              Type the short digest (
              <PlainTextLine text={shortDigest(approvingRecoveryEntry.sha256)} />) to approve
            </label>
            <input
              id="agent-recovery-gate"
              value={recoveryInput}
              disabled={runActive || recoveryBusy}
              onChange={(event) => setRecoveryInput(event.target.value)}
            />
            <button
              type="button"
              onClick={handleConfirmRecoveryApproval}
              disabled={
                !recoveryApprovalConfirmed ||
                destinationAssetRootId === null ||
                runActive ||
                recoveryBusy
              }
            >
              Approve recovery entry
            </button>
          </section>
        )}
      </section>

      {publications && (
        // The project's Catalog as this device sees it (`docs/spike-log.md`
        // § Slice 5b): beside the transcript and the candidates table, never
        // inside either. Rendered once a list was received, empty or not.
        <section aria-label="Publications">
          <table>
            <thead>
              <tr>
                <th>names</th>
                <th>state</th>
                <th>provider state</th>
                <th>reference</th>
                <th>catalog id</th>
                <th>availability</th>
              </tr>
            </thead>
            <tbody>
              {publications.map((publication) => (
                <PublicationRow key={publication.publicationId} publication={publication} />
              ))}
            </tbody>
          </table>
          {/* The provider states that call for a word or an explicit action
              (issue #269): a retry of the upload, a download of an asset
              this device has not verified. A separate list, so the table's
              own columns stay the record's facts. */}
          <PublicationActions
            publications={publications}
            onUpdated={(updated) =>
              setPublications((current) =>
                current === null
                  ? current
                  : current.map((known) =>
                      known.publicationId === updated.publicationId ? updated : known,
                    ),
              )
            }
          />
        </section>
      )}
    </section>
  )
}

export default AgentPanel

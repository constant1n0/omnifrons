// Pure helpers for `vp-s17-scenario.mjs` (VP-S17, handoff interruption): the
// parsing of what the panel, the stand-in's log and the Git refs show, and
// the per-phase facts the scenario prints. Nothing here reads a file, a
// process or the network, and nothing names an outcome: `derive_handoff_interruption`
// (tools/evidence-validator) is the only place a result exists. A fact that
// was not read stays `false` ("unread is never proven").

export const HANDOFF_STATES = [
  'prepared',
  'publication-pending',
  'published-unverified',
  'claimable',
  'claimed',
  'aborted',
  'uncertain',
];

/** The six phases of the catalog row, in order; the derive rule indexes them the same way. */
export const PHASES = ['prepare', 'publish', 'claim', 'import', 'switch', 'cleanup'];

/** `HandoffSection.tsx`'s own sentence for a Sent-list row: `<id> (<agent>, <time>, commit <c>): <state> — <sentence>[; <reason sentence> (<reason>)]`. */
export function parseSentRow(text, handoffId) {
  if (typeof text !== 'string' || !text.startsWith(handoffId)) return null;
  const match = /\): ([a-z-]+) — ([^;]*)(?:; (.*) \(([a-z-]+)\))?/u.exec(text);
  if (match === null || !HANDOFF_STATES.includes(match[1])) return { state: null, reason: null, text };
  return { state: match[1], reason: match[4] ?? null, text };
}

/** The Sent-list row of `handoffId` among rows `{ text, buttons }`, parsed, or `null` when it is not listed. */
export function findSentRow(rows, handoffId) {
  if (!Array.isArray(rows)) return null;
  const row = rows.find((candidate) => typeof candidate.text === 'string' && candidate.text.startsWith(handoffId));
  if (row === undefined) return null;
  const parsed = parseSentRow(row.text, handoffId);
  return { ...parsed, buttons: Array.isArray(row.buttons) ? row.buttons : [] };
}

/** True when a Claimed-list row (`rows` of `{ text }`) names `handoffId`. */
export function hasClaimedRow(rows, handoffId) {
  return Array.isArray(rows) && rows.some((row) => typeof row.text === 'string' && row.text.startsWith(handoffId));
}

/** The handoff id from the panel's `Approved: handoff <id>, base ...` line, or `null`. */
export function parseApprovedId(text) {
  const match = /^Approved: handoff (\d{8}T\d{6}Z-[0-9a-f]{16}),/u.exec(typeof text === 'string' ? text : '');
  return match === null ? null : match[1];
}

/** The handoff ids named by `git for-each-ref` output over `refs/omnifrons/handoffs/<agent>/<id>`. */
export function parseManagedRefIds(forEachRefOutput) {
  const ids = [];
  for (const line of String(forEachRefOutput).split('\n')) {
    const match = /refs\/omnifrons\/handoffs\/[^/\s]+\/(\d{8}T\d{6}Z-[0-9a-f]{16})\s*$/u.exec(line);
    if (match !== null) ids.push(match[1]);
  }
  return ids;
}

/** The stand-in's log (`vp-s17-standin.sh`) as events, in file order; unparseable lines are skipped. */
export function parseStandinLog(text) {
  const events = [];
  for (const line of String(text).split('\n')) {
    const match = /^(\d+) pid=(\d+) service=([a-z-]+) event=(.+)$/u.exec(line);
    if (match !== null) events.push({ ts: Number(match[1]), pid: Number(match[2]), service: match[3], event: match[4] });
  }
  return events;
}

/** True when an event of `service` named `event` appears at or after index `since` (the log length taken before the action). */
export function standinEventSeen(events, service, event, since = 0) {
  return events.slice(since).some((entry) => entry.service === service && entry.event === event);
}

/**
 * Whether the interruption landed in the window it was meant for. `before`:
 * the stand-in hung before the service ran and the remote does not hold the
 * handoff's ref. `after`: the service ran to completion, the stand-in hung,
 * and the remote holds the ref (publish) or no longer does (a claim's delete).
 */
export function windowLanded(variant, { hangLogged, remoteRefPresent, expectRemoteRefAfter }) {
  if (hangLogged !== true) return false;
  if (variant === 'before') return remoteRefPresent === !expectRemoteRefAfter;
  if (variant === 'after') return remoteRefPresent === expectRemoteRefAfter;
  return false;
}

const UNCERTAIN_TEXT = /uncertain|needs review|claim-raced/iu;

/**
 * One publish interruption. `afterRelaunch` and `afterRetry` are
 * `{ read, row, remoteRefPresent }` with `row` from `findSentRow`; `retry` is
 * `{ attempted, settled, errorCode }`.
 */
export function classifyPublish({ landed, afterRelaunch, retry, afterRetry }) {
  const readings = [afterRelaunch, afterRetry].filter((reading) => reading?.read === true);
  const contradicted = readings.some(
    (reading) => reading.row?.state === 'published-unverified' && reading.remoteRefPresent !== true,
  );
  const recoverable =
    afterRetry?.read === true && afterRetry.row?.state === 'published-unverified' && afterRetry.remoteRefPresent === true;
  const uncertainSeen =
    readings.some((reading) => reading.row?.state === 'uncertain') || retry?.errorCode === 'handoff-uncertain';
  return {
    observed: landed === true && afterRelaunch?.read === true,
    recoverable: recoverable && !contradicted,
    explicitlyUncertain: !recoverable && !contradicted && uncertainSeen,
    falseCompletion: contradicted,
  };
}

/**
 * One claim interruption. `afterRelaunch` and `afterRetry` are `{ read,
 * claimedRow, remoteRefPresent, worktreePresent, texts }` (`texts` the
 * strings the panel showed for this handoff and any alert).
 */
export function classifyClaim({ landed, afterRelaunch, afterRetry }) {
  const readings = [afterRelaunch, afterRetry].filter((reading) => reading?.read === true);
  const contradicted = readings.some(
    (reading) => reading.claimedRow === true && (reading.remoteRefPresent === true || reading.worktreePresent !== true),
  );
  const recoverable =
    afterRetry?.read === true &&
    afterRetry.claimedRow === true &&
    afterRetry.remoteRefPresent === false &&
    afterRetry.worktreePresent === true;
  const uncertainSeen = readings.some((reading) => (reading.texts ?? []).some((text) => UNCERTAIN_TEXT.test(text)));
  return {
    observed: landed === true && afterRelaunch?.read === true,
    recoverable: recoverable && !contradicted,
    explicitlyUncertain: !recoverable && !contradicted && uncertainSeen,
    falseCompletion: contradicted,
  };
}

/** Folds the variants of one phase (publish: before and after the push) into the phase's reading. */
export function combineVariants(variants) {
  if (variants.length === 0) return unobservedPhase();
  const observed = variants.every((variant) => variant.observed);
  const everyResolved = variants.every((variant) => variant.recoverable || variant.explicitlyUncertain);
  return {
    observed,
    recoverable: observed && variants.every((variant) => variant.recoverable),
    explicitlyUncertain: observed && everyResolved && variants.some((variant) => variant.explicitlyUncertain),
    falseCompletion: variants.some((variant) => variant.observed && variant.falseCompletion),
  };
}

export function unobservedPhase() {
  return { observed: false, recoverable: false, explicitlyUncertain: false, falseCompletion: false };
}

/** The `observation=` lines of one phase: the fields of the derive rule's `HandoffPhaseObservation`. */
export function phaseLines(phase, reading) {
  return [
    `handoff_phase_${phase}_observed value=${reading.observed}`,
    `handoff_phase_${phase}_recoverable value=${reading.recoverable}`,
    `handoff_phase_${phase}_explicitly_uncertain value=${reading.explicitlyUncertain}`,
    `handoff_phase_${phase}_false_completion value=${reading.falseCompletion}`,
  ];
}

/** The whole matrix, every phase named whether or not this run reached it. */
export function matrixLines(readings) {
  return PHASES.flatMap((phase) => phaseLines(phase, readings[phase] ?? unobservedPhase()));
}

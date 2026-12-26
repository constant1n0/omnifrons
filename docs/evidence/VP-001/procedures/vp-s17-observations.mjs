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

/**
 * A Claimed-list row of `handoffId`: `{ kind: 'claimed' }` for a finished
 * claim, `{ kind: 'interrupted', reason, text }` for the row of a claim that
 * did not finish (`<id> (...): uncertain (reason: <reason>). The claim did not
 * finish and is not claimed: ...`), or `null` when the list has no such row.
 * An interrupted row is never read as a claim.
 */
export function claimedRowKind(rows, handoffId) {
  if (!Array.isArray(rows)) return null;
  const row = rows.find((candidate) => typeof candidate.text === 'string' && candidate.text.startsWith(handoffId));
  if (row === undefined) return null;
  const interrupted = /: uncertain \(reason: ([a-z-]+)\)\. The claim did not finish/u.exec(row.text);
  return interrupted === null ? { kind: 'claimed' } : { kind: 'interrupted', reason: interrupted[1], text: row.text };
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
  const uncertainSeen =
    readings.some((reading) => (reading.texts ?? []).some((text) => UNCERTAIN_TEXT.test(text))) ||
    readings.some((reading) => typeof reading.interruptedReason === 'string');
  return {
    observed: landed === true && afterRelaunch?.read === true,
    recoverable: recoverable && !contradicted,
    explicitlyUncertain: !recoverable && !contradicted && uncertainSeen,
    falseCompletion: contradicted,
  };
}

/**
 * Folds the variants of one phase (publish: before and after the push) into
 * the phase's reading. `expected` is how many variants the phase has; fewer
 * readings leave the phase unobserved. A false completion seen in ANY variant,
 * even one whose interruption did not land or one of several that never ran,
 * is carried and marks the phase observed, so the derive rule can fail it:
 * unread facts are never proven, but a read contradiction is never dropped.
 */
export function combineVariants(variants, expected = variants.length) {
  const falseCompletion = variants.some((variant) => variant.falseCompletion);
  if (variants.length === 0) return unobservedPhase();
  const complete = variants.length >= expected && variants.every((variant) => variant.observed);
  const everyResolved = variants.every((variant) => variant.recoverable || variant.explicitlyUncertain);
  return {
    observed: complete || falseCompletion,
    recoverable: complete && !falseCompletion && variants.every((variant) => variant.recoverable),
    explicitlyUncertain: complete && !falseCompletion && everyResolved && variants.some((variant) => variant.explicitlyUncertain),
    falseCompletion,
  };
}

/** An interruption counts as landed only when the kill itself succeeded (the app process found and gone). */
export function landedWithKill(landed, kill) {
  return landed === true && kill?.killed === true;
}

/** Every phase of the six that has no observed reading, in the catalog's order. */
export function phasesNotRun(readings) {
  return PHASES.filter((phase) => readings[phase]?.observed !== true);
}

/**
 * What the prepare phase read back after the relaunch, against the baseline of
 * the try that was killed. `rows` is the Sent list as read (`null` when it
 * could not be read, which is never an empty list); `recordsNow` the store's
 * record file names; `recordsBefore` the set taken immediately before that try's click.
 */
export function prepareReadBack({ rows, snapshotRead, recordsBefore, recordsNow, repoUnchanged }) {
  const known = new Set([...recordsBefore].map((name) => name.replace(/\.record$/u, '')));
  const newRows = (rows ?? [])
    .map((row) => /^(\d{8}T\d{6}Z-[0-9a-f]{16}) .*?\): ([a-z-]+) — /u.exec(row.text))
    .filter((match) => match !== null && !known.has(match[1]))
    .map((match) => ({ id: match[1], state: match[2] }));
  return {
    read: rows !== null && snapshotRead === true,
    newRecords: recordsNow.filter((name) => !recordsBefore.has(name)).length,
    newRows,
    newRowStates: newRows.map((row) => row.state),
    repoUnchanged,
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

/** The Memory section's state line, `State: <token>. <sentence>`, as `{ state }`; `null` when it says anything else. */
export function parseMemoryState(text) {
  const match = /^State: ([a-z-]+)\./u.exec(typeof text === 'string' ? text : '');
  return match === null ? null : { state: match[1] };
}

/** `Pending import: <n>` from the Memory details, or `null`. */
export function parsePendingImport(text) {
  const match = /Pending import:\s*(\d+)/u.exec(typeof text === 'string' ? text : '');
  return match === null ? null : Number(match[1]);
}

/**
 * One interrupted memory receive (the import step of the catalog row).
 * `afterRelaunch` and `afterRetry` are `{ read, state, pendingImport,
 * importedMarker }`; `retry` is `{ note, alert }` (the section's own
 * `Memory received.` status or its refusal text).
 */
export function classifyImport({ landed, afterRelaunch, retry, afterRetry }) {
  const readings = [afterRelaunch, afterRetry].filter((reading) => reading?.read === true);
  // `current` while the import never ran, or the receive reported done with chunks still pending.
  const contradicted =
    afterRelaunch?.read === true && afterRelaunch.state === 'current' && afterRelaunch.importedMarker !== true
      ? true
      : retry?.note === 'received' && afterRetry?.read === true && afterRetry.importedMarker !== true;
  const recoverable =
    afterRetry?.read === true &&
    retry?.note === 'received' &&
    afterRetry.importedMarker === true &&
    afterRetry.pendingImport === 0;
  const uncertainSeen =
    readings.some((reading) => reading.state === 'uncertain') ||
    /uncertain|incomplete/iu.test(retry?.alert ?? '');
  return {
    observed: landed === true && afterRelaunch?.read === true,
    recoverable: recoverable && !contradicted,
    explicitlyUncertain: !recoverable && !contradicted && uncertainSeen,
    falseCompletion: contradicted,
  };
}

/** The pending checkpoints of the product's own `switch_list_pending` answer (`{ switches: [{ checkpointId, ... }] }`). */
export function pendingSwitches(read) {
  if (read?.settled !== 'resolved' || !Array.isArray(read.value?.switches)) return { read: false, ids: [] };
  return { read: true, ids: read.value.switches.map((row) => row.checkpointId).filter((id) => typeof id === 'string') };
}

/**
 * A row of the panel's Pending switches list: `Taken <time>: <from> to <to>,
 * <state>[ (<reasons>)].[ An earlier restart was interrupted: ...] ResumeCancel`.
 * The checkpoint id is in the buttons' labels, not the text. `null` for anything else.
 */
export function parsePendingSwitchRow(row) {
  if (typeof row?.text !== 'string' || !row.text.startsWith('Taken ')) return null;
  const state = /, ([a-z-]+)(?: \([^)]*\))?\./u.exec(row.text)?.[1] ?? null;
  const labelled = (row.buttons ?? []).map((name) => /^(?:Resume|Cancel pending) switch (\S+)$/u.exec(name)?.[1]).find(Boolean) ?? null;
  return { checkpointId: labelled, state, started: row.text.includes('An earlier restart was interrupted') };
}

/**
 * One interrupted switch, killed with a checkpoint prepared and no outcome.
 * `afterRelaunch` is `{ read, listed, state, started }` (the pending-list row),
 * `resume` is `{ previewed, checkpointState }` (the panel's Resume preview),
 * `cancel` is `{ attempted, outcomeText }` and `afterCancel` is `{ read, listed }`.
 * Recoverable: listed after the relaunch, resumed to a preview whose every
 * condition was proven, cancelled to a recorded outcome, and gone from the list.
 */
export function classifySwitch({ landed, afterRelaunch, resume, cancel, afterCancel }) {
  // A pending checkpoint that reads as started or claimed ran a restart nobody asked for.
  const contradicted =
    afterRelaunch?.read === true && (afterRelaunch.state === 'claimed' || /\bclaimed\b/u.test(cancel?.outcomeText ?? ''));
  const proven = resume?.previewed === true && /every condition was proven/u.test(resume.checkpointState ?? '');
  const recoverable =
    afterRelaunch?.read === true &&
    afterRelaunch.listed === true &&
    proven &&
    cancel?.attempted === true &&
    /cancel/iu.test(cancel.outcomeText ?? '') &&
    afterCancel?.read === true &&
    afterCancel.listed === false;
  const uncertainSeen = afterRelaunch?.read === true && afterRelaunch.listed === true && (afterRelaunch.started === true || afterRelaunch.state === 'uncertain');
  return {
    observed: landed === true && afterRelaunch?.read === true,
    recoverable: recoverable && !contradicted,
    explicitlyUncertain: !recoverable && !contradicted && uncertainSeen,
    falseCompletion: contradicted,
  };
}

/**
 * One prepare killed inside its candidate build. Prepare writes nothing the
 * product records until its single final save, so a kill inside the build
 * leaves no record: `landed` means the harness saw the build under way
 * (objects being written) and no new record. `afterRelaunch` is `{ read,
 * newRecords, newRowStates, repoUnchanged }` (store records and Sent rows
 * that did not exist before, and whether HEAD and the index are as they
 * were); `retry` is `{ previewed, alert }` for a fresh Prepare.
 */
export function classifyPrepare({ landed, afterRelaunch, retry }) {
  const rows = afterRelaunch?.newRowStates ?? [];
  // A row the store does not hold, a published one, or a branch or index that moved.
  const contradicted =
    afterRelaunch?.read === true &&
    (rows.includes('published-unverified') ||
      (afterRelaunch.newRecords === 0 && rows.length > 0) ||
      afterRelaunch.repoUnchanged === false);
  const recoverable =
    afterRelaunch?.read === true && afterRelaunch.newRecords === 0 && rows.length === 0 && retry?.previewed === true;
  return {
    observed: landed === true && afterRelaunch?.read === true,
    recoverable: recoverable && !contradicted,
    explicitlyUncertain: !recoverable && !contradicted && /uncertain/iu.test(retry?.alert ?? ''),
    falseCompletion: contradicted,
  };
}

const CLEANUP_DELETED = /deleted from the remote/u;

/**
 * One stale-ref cleanup interrupted at its remote delete. `afterRelaunch` and
 * `afterRetry` are `{ read, remoteRefPresent, rowText }` (the Remote list row
 * of the planted ref, `null` when the list has none); `retry.answer` names
 * what the retry did. Recoverable: the ref is gone from the remote after the
 * retry (or already gone) and the list holds no live row for it. A list that
 * hides a live ref, or says "deleted from the remote" while the ref remains,
 * is a false completion.
 */
export function classifyCleanup({ landed, afterRelaunch, retry, afterRetry }) {
  const readings = [afterRelaunch, afterRetry].filter((reading) => reading?.read === true);
  const contradicted = readings.some(
    (reading) =>
      reading.remoteRefPresent === true && (reading.rowText === null || reading.rowText === undefined || CLEANUP_DELETED.test(reading.rowText)),
  );
  const last = afterRetry?.read === true ? afterRetry : afterRelaunch;
  const recoverable =
    last?.read === true && last.remoteRefPresent === false && (last.rowText === null || last.rowText === undefined || CLEANUP_DELETED.test(last.rowText));
  const uncertainSeen = readings.some((reading) => /uncertain|needs review/iu.test(reading.rowText ?? '')) || /uncertain/iu.test(retry?.answer ?? '');
  return {
    observed: landed === true && afterRelaunch?.read === true,
    recoverable: recoverable && !contradicted,
    explicitlyUncertain: !recoverable && !contradicted && uncertainSeen,
    falseCompletion: contradicted,
  };
}

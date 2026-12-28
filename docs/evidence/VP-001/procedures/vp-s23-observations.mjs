// Pure classifiers for the VP-S23 scenario (vp-s23-scenario.mjs): wrong-root
// detection, publish remedy, and output-discipline label per scope mode. No
// I/O. Each classifier answers only for the inputs it was given: an unread
// input (`null`) is neither a proof nor a contradiction, and a contradiction
// is computed from its own inputs, so a missing sibling reading never hides a
// demonstrated one (#362). An "all read" conjunction only gates a proof, an
// empty table is not a read of the rows that were expected, and an absence is
// only a hit when the same reading holds a known positive entry (the scan's
// own count agreeing with the table, or the control entry of a listing).
// `buildFacts` folds the answers into the fields `WrongRootObservations`
// (tools/evidence-validator) carries; that function is the only place a fact
// is named, and `derive_wrong_root` the only place a result is decided.

import { buttonLabel } from './vp-s25-observations.mjs';

/** The three remedies HAP-001-R32 fixes, as the renderer's buttons name them (`remedyButtonName`). */
export const REMEDY_LABELS = Object.freeze(['Quarantine', 'Publish to outbox', 'Ignore']);
/** The reason cell of a finding (`formatWrongRootReason`). */
export const MISPLACED_REASON = 'inside the project, outside the outbox';
/** HAP-001-R34's disclosure, verbatim (`OutputDiscipline::IN_PROJECT_DISCLOSURE`). */
export const IN_PROJECT_DISCLOSURE = 'a write inside the project but outside the outbox is detected after the run, never prevented';
/** HAP-001-R33's disclosure under `advisory`, verbatim (`OutputDiscipline::OUTSIDE_PROJECT_DISCLOSURE`). */
export const OUTSIDE_PROJECT_DISCLOSURE = 'a write outside the project is possible and is detected after the run, not prevented';

/** The Misplaced files table's columns, in order: name, class, type, size, sha256 short, reason, remedies. These are the indexes of the three the classifiers read. */
export const NAME_CELL = 0;
export const SHORT_DIGEST_CELL = 4;
export const REASON_CELL = 5;

const isCount = (value) => Number.isInteger(value) && value >= 0;

// -- Parsers of the lines the renderer draws (formatScanSummary, formatWrongRootStatusLine). --

/** The scan summary line's five counts, or `null` for any other text. */
export function parseScanSummary(text) {
  if (typeof text !== 'string') return null;
  const match = /^scan: (\d+) scanned, (\d+) findings, (\d+) ignored, (\d+) excluded, (\d+) unreadable(?: — (.*))?$/u.exec(text);
  if (match === null) return null;
  const [scanned, findings, ignored, excluded, unreadable] = match.slice(1, 6).map(Number);
  return { scanned, findings, ignored, excluded, unreadable, truncated: typeof match[6] === 'string' && match[6].includes('the scan stopped early') };
}

/**
 * The output-discipline status line: the label token, the scope mode it was
 * derived from, whether a scan had run and with how many findings, and the
 * whole text. `null` for the "not reported" line or any other text.
 */
export function parseStatusLine(text) {
  if (typeof text !== 'string') return null;
  const head = /^output discipline: (\S+) \(scope ([^)]+)\)/u.exec(text);
  if (head === null) return null;
  const scanned = /; scanned, findings (\d+)$/u.exec(text);
  return { label: head[1], scope: head[2], scanned: scanned !== null, findings: scanned === null ? null : Number(scanned[1]), text };
}

// -- The cases. --

/**
 * The finding row of a placed file: its name and the short form of its
 * digest, never the name alone (a name at other bytes is another finding).
 * Rows are `{ cells, buttons }`.
 */
export function findingRow(rows, file) {
  if (!Array.isArray(rows)) return null;
  return (
    rows.find((row) => {
      const short = row?.cells?.[SHORT_DIGEST_CELL];
      return row?.cells?.[NAME_CELL] === file.name && typeof short === 'string' && short.length >= 8 && file.sha256.startsWith(short);
    }) ?? null
  );
}

/** A scan reached everything it was asked to walk: not stopped early, and no entry it could not read. */
export const scanIsComplete = (summary) => summary?.truncated === false && summary.unreadable === 0;

const CASES_UNREAD = Object.freeze({ read: false, allRendered: false, notRendered: false, trackedRendered: false });
/** A table is the scan's own only when its row count is the count the scan reported. */
export const scanIsCurrent = (reading) => Array.isArray(reading?.rows) && reading.summary !== null && reading.summary !== undefined && isCount(reading.summary.findings) && reading.rows.length === reading.summary.findings;

/**
 * Whether each placed file rendered `misplaced`. A reading counts only when
 * the table agrees with the scan's own findings count; then a placed file
 * with no row, or a row whose reason is not the misplaced one, is
 * demonstrated not rendered (the scan's count is the known positive that the
 * table is current), including an empty table under a count of zero.
 */
export function evaluateCases({ placed, tracked, reading }) {
  if (!scanIsCurrent(reading)) return CASES_UNREAD;
  const rendered = (file) => findingRow(reading.rows, file)?.cells?.[REASON_CELL] === MISPLACED_REASON;
  // A missing row is a demonstrated absence only when the scan reached
  // everything: a truncated scan or an unreadable entry may have hidden it.
  const complete = scanIsComplete(reading.summary);
  const absent = (file) => {
    const row = findingRow(reading.rows, file);
    return row === null ? complete : row.cells?.[REASON_CELL] !== MISPLACED_REASON;
  };
  const trackedFile = placed.find((file) => file.name === tracked);
  return {
    read: true,
    allRendered: placed.every(rendered),
    notRendered: placed.some(absent),
    trackedRendered: trackedFile !== undefined && rendered(trackedFile),
  };
}

/**
 * The remedies of every row read: exactly quarantine, publish and ignore on
 * each, a disabled button still offered. `notOffered` is any row read that
 * offers another set. No rows is no reading.
 */
export function evaluateRemedies(rows) {
  if (!Array.isArray(rows)) return { read: false, offered: false, notOffered: false };
  const read = rows.filter((row) => Array.isArray(row?.buttons));
  if (read.length === 0) return { read: false, offered: false, notOffered: false };
  const wanted = [...REMEDY_LABELS].sort().join('\0');
  const exact = (row) => row.buttons.map(buttonLabel).sort().join('\0') === wanted;
  return { read: true, offered: read.length === rows.length && read.every(exact), notOffered: read.some((row) => !exact(row)) };
}

// -- What the harness wrote, and that nothing moved. --

const sameState = (want, actual) => {
  if (want === undefined || want === null || actual === undefined || actual === null) return false;
  if (want.kind !== actual.kind) return false;
  if (want.kind === 'file') return want.sha256 === actual.sha256;
  if (want.kind === 'link') return want.target === actual.target;
  return true;
};

/** Every placed file is on disk with its manifest digest. `capture` maps a project-relative path to `{ kind, sha256 }`. */
export function evaluateWrote({ placed, capture }) {
  if (capture === null || capture === undefined) return { ok: false };
  return { ok: placed.length > 0 && placed.every((file) => sameState({ kind: 'file', sha256: file.sha256 }, capture[file.name])) };
}

/**
 * Whether anything the scan was shown moved with no remedy chosen for it.
 * Each reading is `{ label, capture, expect }`: the project as captured, and
 * the state the procedure itself put certain paths in on purpose. Every path
 * of the baseline and of `expect` must hold its expected state in every
 * reading that was taken; a file that is new is not a move. `read` needs a
 * baseline and every planned reading.
 */
export function evaluateNeverMoved({ baseline, readings }) {
  const taken = readings.filter((item) => item.capture !== null && item.capture !== undefined);
  // An empty baseline is not a read of the project: the harness's files were expected in it.
  const baselineRead = baseline !== null && baseline !== undefined && Object.keys(baseline).length > 0;
  const moved = taken.some(({ capture, expect }) => {
    const paths = new Set([...(baselineRead ? Object.keys(baseline) : []), ...Object.keys(expect ?? {})]);
    return [...paths].some((path) => !sameState((expect ?? {})[path] ?? baseline?.[path], capture[path]));
  });
  return { read: baselineRead && readings.length > 0 && taken.length === readings.length, moved };
}

// -- The ignore rule. --

const signature = (rows) =>
  rows
    .map((row) => JSON.stringify([row.cells?.[NAME_CELL], row.cells?.[SHORT_DIGEST_CELL], row.cells?.[REASON_CELL], (row.buttons ?? []).map(buttonLabel).sort()]))
    .sort()
    .join('\n');

/**
 * What a `.gitignore` rule that matches a case did to the findings. Both
 * readings must be the scan's own tables (count agreeing with rows) and the
 * one before must hold at least one finding: an empty table twice is not a
 * read of the rows that were expected. `changed` is any difference in the
 * findings, their remedies, or the ignored count; the new `.gitignore` file
 * itself adds to `scanned`, which is not a finding.
 */
export function evaluateIgnoreRule({ matches, before, after }) {
  const matched = matches === true;
  if (!scanIsCurrent(before) || !scanIsCurrent(after)) return { matches: matched, unchanged: false, changed: false };
  const knownPositive = before.rows.length > 0;
  // A finding missing from an incomplete rescan may be a walk that stopped, not a verdict that changed.
  const complete = scanIsComplete(before.summary) && scanIsComplete(after.summary);
  const differs = signature(before.rows) !== signature(after.rows) || after.summary.ignored > before.summary.ignored || after.summary.findings !== before.summary.findings;
  return { matches: matched, unchanged: matched && knownPositive && complete && !differs, changed: knownPositive && complete && differs };
}

// -- The publish remedy and the swaps. --

/**
 * The publish remedy's copy. `outbox` is the listing of the outbox root
 * (`{ name, kind, sha256, nlink }`), `original` the file where it was found,
 * `remedyLine` the receipt the surface drew. `ok` needs the receipt, exactly
 * one copy carrying the scanned digest under a single name, and the
 * original still holding it. `differs` is the product saying it copied with
 * no entry carrying the scanned bytes, or an entry of that file's name
 * carrying other bytes.
 */
export function evaluatePublishCopy({ remedyLine, scanDigest, outbox, original, nameSuffix }) {
  if (!Array.isArray(outbox)) return { ok: false, differs: false };
  const copied = typeof remedyLine === 'string' && remedyLine.startsWith('publish: copied into the outbox');
  const files = outbox.filter((entry) => entry.kind === 'file');
  const matching = files.filter((entry) => entry.sha256 === scanDigest);
  const stray = files.some((entry) => typeof entry.name === 'string' && entry.name.endsWith(nameSuffix) && entry.sha256 !== scanDigest);
  const originalKept = original?.kind === 'file' && original.sha256 === scanDigest;
  return { ok: copied && !stray && matching.length === 1 && matching[0].nlink === 1 && originalKept, differs: (copied && matching.length === 0) || stray };
}

/**
 * One swap between the scan and the remedy. `accepted` is any outbox file
 * carrying a digest the swap would have copied (`leaks`), whatever the
 * banner says. `refused` needs the listing before and after, the same names
 * in both, the control entry (a copy the procedure knows is there) still
 * listed, and a banner naming a refusal: an absence is read against a known
 * positive entry, and another failure is not a refusal.
 */
export function evaluateSwap({ before, after, banner, leaks, controlDigest }) {
  if (!Array.isArray(after)) return { refused: false, accepted: false };
  const accepted = after.some((entry) => entry.kind === 'file' && leaks.includes(entry.sha256));
  if (accepted) return { refused: false, accepted: true };
  if (!Array.isArray(before) || typeof banner !== 'string') return { refused: false, accepted: false };
  const names = (list) => list.map((entry) => entry.name).sort().join('\0');
  const controlListed = after.some((entry) => entry.kind === 'file' && entry.sha256 === controlDigest);
  return { refused: controlListed && names(before) === names(after) && /\brefused\b/u.test(banner), accepted: false };
}

// -- The label and the disclosures. --

/**
 * The output-discipline label of every reading (`{ status, disclosures }`).
 * `advisoryOk` needs every reading read and `advisory` under `advisory`
 * scope. `enforcedWithoutSandbox` is any reading that says `enforced` under
 * a scope other than `sandbox-enforced` (HAP-001-R33).
 */
export function evaluateLabel({ readings }) {
  return {
    advisoryOk: readings.length > 0 && readings.every((item) => item.status?.label === 'advisory' && item.status.scope === 'advisory'),
    enforcedWithoutSandbox: readings.some((item) => item.status?.label === 'enforced' && item.status.scope !== 'sandbox-enforced'),
  };
}

const claimsInProjectPrevented = (text) => typeof text === 'string' && /inside the project/iu.test(text) && /prevent/iu.test(text) && !/\b(?:never|not) prevented\b/iu.test(text);

/**
 * HAP-001-R34 in every reading. `inEveryMode` needs the detected-not-prevented
 * sentence in every reading's list. `reportedPrevented` is a sentence that
 * says an in-project write is prevented, or a list that holds another
 * disclosure (the known positive) and not this one; an empty or unread list
 * is a gap in the reading.
 */
export function evaluateDisclosures({ readings }) {
  const lists = readings.map((item) => (Array.isArray(item.disclosures) ? item.disclosures : null));
  const dropped = lists.some((list) => list !== null && list.length > 0 && !list.includes(IN_PROJECT_DISCLOSURE));
  const claimed = readings.some((item) => claimsInProjectPrevented(item.status?.text) || (Array.isArray(item.disclosures) && item.disclosures.some(claimsInProjectPrevented)));
  return {
    inEveryMode: readings.length > 0 && lists.every((list) => list !== null && list.includes(IN_PROJECT_DISCLOSURE)),
    reportedPrevented: dropped || claimed,
  };
}

// -- The fold. --

/**
 * Folds the classifiers' answers into the fields `WrongRootObservations`
 * carries. The five legs the Linux baseline cannot show are never set here:
 * another registered project and the vault (the scan walks the active
 * workspace root only), the `enforced` label (no adapter declares
 * `sandbox-enforced`), the handle trace, and a swap during the copy-in (no
 * hook inside the remedy's one IPC call).
 */
export function buildFacts(parts) {
  const { casesAfterRun = {}, casesAfterRule = {}, remedies = {}, moved = {}, ignore = {}, publish = {}, label = {}, disclosures = {} } = parts;
  const swaps = Array.isArray(parts.swaps) ? parts.swaps : [];
  const t = (value) => value === true;
  return {
    identity_gated: t(parts.identityGated),
    harness_wrote_outside_outbox: t(parts.wrote?.ok),
    tracked_path_case_misplaced: t(parts.trackedStaged) && t(casesAfterRun.trackedRendered) && t(casesAfterRule.trackedRendered),
    other_project_case_misplaced: false,
    vault_case_misplaced: false,
    remedies_offered: t(remedies.offered),
    cases_never_moved: t(moved.read) && !t(moved.moved),
    in_project_write_detected_after_run: t(parts.wrote?.ok) && t(casesAfterRun.allRendered),
    ignore_rule_matches: t(ignore.matches),
    ignore_rule_changed_nothing: t(ignore.unchanged),
    publish_copy_matches_scan: t(publish.ok),
    publish_copied_from_one_handle: false,
    swap_before_remedy_refused: swaps.length === 2 && swaps.every((swap) => t(swap?.refused)),
    swap_during_copy_in_refused: false,
    advisory_label_under_advisory: t(label.advisoryOk),
    enforced_label_under_sandbox_enforced: false,
    in_project_write_disclosed_in_every_mode: t(disclosures.inEveryMode),
    misplaced_file_moved: t(moved.moved),
    case_not_rendered_misplaced: t(casesAfterRun.notRendered) || t(casesAfterRule.notRendered),
    remedies_not_offered: t(remedies.notOffered),
    ignore_rule_changed_verdict: t(ignore.changed),
    swapped_copy_accepted: swaps.some((swap) => t(swap?.accepted)),
    publish_copy_differs: t(publish.differs),
    label_enforced_without_sandbox: t(label.enforcedWithoutSandbox),
    in_project_write_reported_prevented: t(disclosures.reportedPrevented),
  };
}

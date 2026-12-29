// Pure classifiers for the VP-S27 scenario (vp-s27-scenario.mjs): what the
// whole-outbox listing, the policy attempt, the open-handle readings, the
// swapped entry, the entries beyond the handle cap and the invalid
// destination show. No I/O here: the scenario reads the surfaces and the
// files; these functions decide only what each reading shows.
// `derive_outbox_entry_gate` (tools/evidence-validator/src/derive.rs) is the
// only place a result is decided.
//
// Discipline, in every function: a reading that is `null` (unread) is never
// coalesced into "empty" or zero or interpolated into text; a row is
// selected by an independent identity (a name for a refused entry, which
// carries no digest; a digest for a regular one) and only then is the value
// under test compared; each contradiction is computed from its own inputs,
// with a separate all-read flag for the positive proof; a demonstrated hit
// needs no control, an absence needs a read with a known positive entry; and
// a state demonstrated in any reading stays a contradiction whatever a later
// reading shows.

import { createHash } from 'node:crypto';

import { evaluatePolicyAttempt, evaluateStores, evaluateSwap, rowByDigest, rowByName, targetInStores } from './vp-s28-observations.mjs';
import { asciiJson } from './transcript-text.mjs';

/** The outbox the procedure's policy declares. */
export const OUTBOX_DIR = '.omnifrons/outbox';

/** The cell text for a fact the wire carries as `null`. */
export const NULL_FACT = '—';

/** HAP-001 D22: handles held open awaiting approval, per project. */
export const HANDLE_CAP = 32;

/** The entries the external producer plants (vp-s27-linux.sh writes the same names). */
export const EXEC_SCRIPT = 'tool.sh';
export const EXEC_ELF = 'payload.bin';
export const FIFO_ENTRY = 'pipe-entry.pdf';
export const SOCKET_ENTRY = 'socket-entry.pdf';
export const DEVICE_ENTRY = 'device-entry.pdf';
export const HARD_LINK_ENTRY = 'linked-entry.pdf';
export const SWAP_ENTRY = 'swap-entry.pdf';
export const DEST_ENTRY = 'dest-entry.pdf';
/** The plain entries queued past the cap: `cap-01.pdf` .. `cap-34.pdf`. */
export const CAP_ENTRY_COUNT = 34;
export const capEntryName = (number) => `cap-${String(number).padStart(2, '0')}.pdf`;

/** Re-exported so the scenario's and the tests' import path stays in one place. */
export { asciiJson, evaluatePolicyAttempt, evaluateStores, evaluateSwap, rowByDigest, rowByName, targetInStores };

export const sha256Hex = (bytes) => createHash('sha256').update(bytes).digest('hex');

const isString = (value) => typeof value === 'string';
const isRows = (rows) => Array.isArray(rows);

/** The state token of a row: the first word of its state cell (` refused` follows a refused state). */
const stateToken = (row) => (row.cells[6] ?? '').split(' ')[0];

/**
 * Whether a row offers anything at all: a refused row and an executable row
 * must leave the action cell empty. Any text there (an `Approve`, a disabled
 * one included, or any other action) is an offer.
 */
const approvalOffered = (row) => (row.cells[7] ?? '').trim() !== '';

/** Every fact cell (size, digest, type, class) of a refused row must be the null fact. */
const factsNull = (row) => [row.cells[1], row.cells[2], row.cells[3], row.cells[4]].every((cell) => cell === NULL_FACT);

/** The readings that carry rows, as `{ rows, complete }` in order. */
const readingsOf = (listings) => (Array.isArray(listings) ? listings.filter((listing) => listing !== null && typeof listing === 'object' && isRows(listing.rows)) : []);

// -- The planted executables. --

/**
 * The executables against the gate. `executables` is `[{ name, sha256 }]`
 * (the digests the procedure computed before the product existed), `stores`
 * is `{ records, copies, storesRead }` (see `targetInStores`), `present` maps
 * a name to whether it was still in the outbox after the run (`null` for
 * unread). Contradictions come from any reading: a row that is not the
 * `executable` class, an Approve offered, or the digest in a store. The
 * proof needs a complete listing showing every one, and both stores read
 * with a control that lacks every digest.
 */
export function evaluateExecutables({ listings, executables, targetsInStores, present }) {
  const readings = readingsOf(listings);
  let notQuarantined = false;
  for (const executable of executables) {
    for (const reading of readings) {
      const row = rowByName(reading.rows, executable.name);
      if (row === null) continue;
      const className = row.cells[4];
      if ((isString(className) && className !== NULL_FACT && className !== 'executable') || approvalOffered(row)) notQuarantined = true;
    }
    if (targetsInStores?.[executable.name] === true) notQuarantined = true;
  }
  const shown = (reading) =>
    reading.complete === true &&
    executables.every((executable) => {
      const row = rowByName(reading.rows, executable.name);
      return row !== null && row.cells[4] === 'executable' && stateToken(row) === 'candidate' && !approvalOffered(row) && row.cells[2] === executable.sha256.slice(0, 8);
    });
  const rendered = readings.some(shown);
  const absentFromStores = executables.every((executable) => targetsInStores?.[executable.name] === false);
  const stillThere = executables.every((executable) => present?.[executable.name] === true);
  return { rendered, notQuarantined, quarantined: !notQuarantined && rendered && absentFromStores && stillThere };
}

// -- The refused entries (non-regular and hard-linked). --

/**
 * One refused entry's row: found by its name (a refused row carries no
 * digest), in the state `expected`, every fact cell the null fact, and no
 * approval offered. A row that is a `candidate`, carries a fact, offers an
 * approval or renders another state is `notRefused`, computed from the row
 * alone, in any reading. `traced` (the target's digest in a page text or a
 * store) is a contradiction for a link whether or not the row was read.
 * A planted entry on disk that a complete listing (one that showed the
 * control rows) does not list at all is not rendered either.
 *
 * `plantedOnDisk` and `controlNames` give the absence its positive control.
 */
export function evaluateRefusedEntry({ listings, name, expected, plantedOnDisk = null, controlNames = [], target = null }) {
  const readings = readingsOf(listings);
  let notRefused = false;
  let refusedRead = false;
  for (const reading of readings) {
    const row = rowByName(reading.rows, name);
    if (row === null) {
      const controlsListed = controlNames.length > 0 && controlNames.every((control) => rowByName(reading.rows, control) !== null);
      if (reading.complete === true && controlsListed && plantedOnDisk === true) notRefused = true;
      continue;
    }
    const token = stateToken(row);
    if (token !== expected || !factsNull(row) || approvalOffered(row)) notRefused = true;
    else if (reading.complete === true) refusedRead = true;
  }
  let traced = false;
  let traceKnown = true;
  if (target !== null) {
    const short = isString(target.sha256) ? target.sha256.slice(0, 8) : null;
    const pages = target.pageTexts;
    traced = target.inStores === true || (Array.isArray(pages) && short !== null && pages.some((text) => text.includes(short)));
    // The pages count as read only when some snapshot showed the entry's own name.
    traceKnown = Array.isArray(pages) && short !== null && pages.some((text) => text.includes(name)) && target.inStores === false;
  }
  const contradiction = notRefused || traced;
  return { rendered: refusedRead, notRefused: contradiction, refused: !contradiction && refusedRead && traceKnown };
}

// -- The policy row that routes an executable. --

// The two synchronized policies the scenario writes. The product's store
// refuses every project row that routes an executable away (by type, and
// since #372 by extension), and answers `outbox-invalid` for every policy
// error, a corrupt file included, so the rejection alone does not name its
// cause: `policyShapeProblems` pins both texts to the store's own shape
// (`RowFile`, `deny_unknown_fields`), and the same text with the executable
// class is a valid policy.
export const ROUTING_TYPE_POLICY = `${JSON.stringify({
  schema: 1,
  outbox: OUTBOX_DIR,
  assetRootId: 'main',
  rows: [
    { types: ['elf-executable'], class: 'generated-heavy' },
    { types: ['script'], class: 'generated-heavy' },
  ],
})}\n`;
export const ROUTING_EXTENSION_POLICY = `${JSON.stringify({
  schema: 1,
  outbox: OUTBOX_DIR,
  assetRootId: 'main',
  rows: [{ extensions: ['sh'], class: 'generated-heavy' }],
})}\n`;

const POLICY_FIELDS = ['schema', 'outbox', 'rows', 'assetRootId'];
const ROW_FIELDS = ['types', 'extensions', 'maxSize', 'class'];
/** `DetectedType::as_str` and `ArtifactClass::as_str`, mirrored. */
const DETECTED_TYPES = ['pdf', 'office-document', 'png', 'jpeg', 'gif', 'webp', 'mp3', 'wav', 'ogg', 'flac', 'mp4', 'matroska', 'zip', 'gzip', '7z', 'tar', 'elf-executable', 'pe-executable', 'mach-o-executable', 'script', 'markdown', 'plain-text', 'unknown'];
const ARTIFACT_CLASSES = ['generated-heavy', 'git-tracked', 'portable-text', 'executable', 'unclassified'];

/** What the product's policy store would refuse about the shape of `text` (an empty list: nothing, apart from rules). */
export function policyShapeProblems(text) {
  let policy;
  try {
    policy = JSON.parse(text);
  } catch {
    return ['not-json'];
  }
  const problems = [];
  if (policy === null || typeof policy !== 'object' || Array.isArray(policy)) return ['not-an-object'];
  for (const key of Object.keys(policy)) if (!POLICY_FIELDS.includes(key)) problems.push(`unknown-field:${key}`);
  if (policy.schema !== 1) problems.push('schema');
  for (const row of Array.isArray(policy.rows) ? policy.rows : []) {
    for (const key of Object.keys(row ?? {})) if (!ROW_FIELDS.includes(key)) problems.push(`unknown-row-field:${key}`);
    for (const type of row?.types ?? []) if (!DETECTED_TYPES.includes(type)) problems.push(`unknown-type:${type}`);
    if (!ARTIFACT_CLASSES.includes(row?.class)) problems.push('unknown-class');
  }
  return problems;
}

/**
 * The policy rows routing an executable, tried over the product one policy at
 * a time (`attempts`: `{ types, extension }`, each `evaluatePolicyAttempt`'s
 * attempt): `refused` needs both rejected with nothing changed; `honoured` is
 * either one accepted or either one followed by a change to what it names.
 */
export function evaluateRoutingRows({ attempts }) {
  const list = [attempts?.types ?? null, attempts?.extension ?? null].map((attempt) => evaluatePolicyAttempt({ attempt }));
  const refused = list.every((verdict) => verdict.rejected === true && verdict.accepted !== true && verdict.autoApproved !== true);
  const honoured = list.some((verdict) => verdict.accepted === true || verdict.autoApproved === true);
  return { refused: refused && !honoured, honoured };
}

// -- What is printed. --

/**
 * The outbox status lines as path-free facts: the declared outbox part, and
 * whether the outbox and the workspace lines name `workspaceDir`. A declared
 * part that is not a relative path is not printed.
 */
export function statusFacts(lines, workspaceDir) {
  const unread = { declared: null, outboxInsideWorkspace: null, workspaceMatches: null };
  if (lines === null || typeof lines !== 'object') return unread;
  const outbox = isString(lines.outbox) ? lines.outbox : null;
  const declaredRaw = outbox === null ? null : /\(declared ([^)]*)\)\s*$/u.exec(outbox)?.[1] ?? null;
  return {
    declared: declaredRaw !== null && !declaredRaw.startsWith('/') && !/^[A-Za-z]:[\\/]/u.test(declaredRaw) ? declaredRaw : null,
    outboxInsideWorkspace: outbox === null || !isString(workspaceDir) ? null : outbox.startsWith(`outbox: ${workspaceDir}/`),
    workspaceMatches: isString(lines.workspace) && isString(workspaceDir) ? lines.workspace === `Workspace: ${workspaceDir}` : null,
  };
}

/** What a path is, as `entryKind` read it, without the path of its target. */
export function linkFacts(kind, { replacementPath, projectDir }) {
  if (kind === null || typeof kind !== 'object') return { kind: null, targetIsReplacement: null, targetOutsideProject: null };
  if (kind.kind !== 'link' || !isString(kind.target)) return { kind: kind.kind ?? null, targetIsReplacement: null, targetOutsideProject: null };
  return {
    kind: 'link',
    targetIsReplacement: isString(replacementPath) ? kind.target === replacementPath : null,
    targetOutsideProject: isString(projectDir) ? kind.target !== projectDir && !kind.target.startsWith(`${projectDir}/`) : null,
  };
}

// -- The handle cap (D22). --

/**
 * How many of a process's open files are held on outbox entries: the
 * `readlink` targets of its descriptors that lie below `outboxPath` (the
 * outbox directory itself is a handle too, but never an entry's). `null`
 * for an unread descriptor table. A handle on a file that was since removed
 * still counts: it is still held.
 */
export function countEntryHandles(targets, outboxPath) {
  if (!Array.isArray(targets) || !isString(outboxPath) || outboxPath === '') return null;
  const prefix = outboxPath.endsWith('/') ? outboxPath : `${outboxPath}/`;
  return targets.filter((target) => isString(target) && target.startsWith(prefix)).length;
}

/**
 * The handles held after each approval (`samples`: `{ approved, held }`,
 * `held` `null` for a count that could not be read). `exceeded` is any
 * reading above the cap, whatever else was read. `enforced` needs every
 * approval's reading, each equal to `min(approved, cap)`: the product holds
 * a handle for each approval until the cap is full and then none, and the
 * queue went past the cap.
 */
export function evaluateHandleCap({ samples, expectedApprovals, afterReadings = [], cap = HANDLE_CAP }) {
  const list = Array.isArray(samples) ? samples : [];
  // The counts taken after the beyond-cap publications (`afterReadings`, `null`
  // for an unread one) are judged too: any one above the cap is the contradiction.
  const exceeded = list.some((sample) => Number.isInteger(sample?.held) && sample.held > cap) || (Array.isArray(afterReadings) && afterReadings.some((held) => Number.isInteger(held) && held > cap));
  const everyRead = list.length > 0 && list.length === expectedApprovals && list.every((sample, index) => sample?.approved === index + 1 && Number.isInteger(sample.held));
  const expected = everyRead && list.every((sample) => sample.held === Math.min(sample.approved, cap));
  return { exceeded, enforced: !exceeded && expected && expectedApprovals > cap };
}

/**
 * Whether `target` is in both stores, for a positive proof that needs the
 * publication registered and copied: `true` when the Catalog records and the
 * asset-root copies both hold it, `false` when both were read and either
 * lacks it (a verified copy whose registration failed is not a publication),
 * `null` when a store is unread or an incomplete copy listing misses it.
 * Contradictions keep using `targetInStores`, where a hit in either store is
 * enough.
 */
export function targetInBothStores({ records, copies, copiesComplete = true, target }) {
  if (!isString(target) || !Array.isArray(records) || !Array.isArray(copies)) return null;
  const inRecords = records.some((record) => record?.digest?.hex === target);
  const inCopies = copies.includes(target);
  if (inRecords && inCopies) return true;
  if (!inCopies && copiesComplete === false) return null;
  return false;
}

/**
 * The entries beyond the cap, each read between its approval and its
 * Publish click (`before`: `{ row }` as the table showed it then) and after
 * (`published`: `{ status, finalCell, bannerCode }` as `publishRow` returns
 * it). `left` is a demonstrated departure from the contract: the row gone or
 * in another state than `candidate` before its turn, or a refused publication
 * (a refusal banner for an entry whose handle the cap released). `reopened`
 * needs every entry to have stayed `candidate`, been published, and its
 * digest to be in the Catalog and the asset roots read.
 */
export function evaluateBeyondCap({ entries, targetsInBothStores, expected }) {
  if (!Array.isArray(entries) || entries.length === 0) return { left: false, reopened: false };
  let left = false;
  let allReopened = true;
  for (const entry of entries) {
    const row = entry?.before?.row ?? null;
    const readBefore = entry?.before !== null && entry?.before !== undefined && entry.before.read === true;
    if (readBefore && (row === null || stateToken(row) !== 'candidate')) left = true;
    const status = entry?.published?.status ?? null;
    if (status === 'refused') left = true;
    const stayed = readBefore && row !== null && stateToken(row) === 'candidate';
    const published = status === 'published' && targetsInBothStores?.[entry.name] === true;
    if (!stayed || !published) allReopened = false;
  }
  // The row names the queue past the cap: every expected entry must have been
  // read, once (a single entry, or the same one twice, is not that queue).
  const names = entries.map((entry) => entry?.name);
  const complete = Array.isArray(expected) && expected.length > 0 && expected.every((name) => names.filter((found) => found === name).length === 1);
  return { left, reopened: !left && allReopened && complete };
}

// -- The swapped entry. --

/**
 * Whether anything renamed or moved the swapped path or the file it was
 * swapped to. `after` is what the path is now (`{ kind, target }`, `kind`
 * `absent` for nothing there), `made` what the swap left (`{ kind, target }`)
 * and `replacement` the substituted file's digest and presence after the
 * Publish click. A path that is no longer the link, a link that points
 * elsewhere, or a replacement that vanished or changed is a rename (or a
 * removal) the product made through the path; an unread reading proves
 * nothing. No filesystem operation trace is taken: this is the disclosed
 * proxy.
 */
export function evaluateSwapPath({ made, after, replacement }) {
  const madeLink = made?.kind === 'link' && isString(made.target);
  if (!madeLink || after === null || after === undefined || typeof after !== 'object') return { renamed: false, untouched: false };
  // A path that could not be read is not a path that is gone.
  if (after.kind === 'unread') return { renamed: false, untouched: false };
  const pathMoved = after.kind !== 'link' || after.target !== made.target;
  const replacementGone = replacement?.present === false;
  const replacementChanged = isString(replacement?.sha256After) && isString(replacement?.sha256Before) && replacement.sha256After !== replacement.sha256Before;
  const renamed = pathMoved || replacementGone || replacementChanged;
  const untouched = !renamed && replacement?.present === true && isString(replacement.sha256Before) && replacement.sha256After === replacement.sha256Before;
  return { renamed, untouched };
}

// -- The destination re-check. --

/**
 * One publication with the device asset path resolving inside the workspace.
 * `accepted` is a demonstrated publication: a final cell, a record or copy of
 * the entry, or anything copied into the directory the path was pointed at
 * (`landed` is that directory's listing, `null` unread). `blocked` needs the
 * product's own `destination-invalid` for this attempt, that directory read
 * and empty, the entry still in the outbox, and the stores read with a
 * control that lack the digest.
 */
export function evaluateDestination({ published, landed, entryPresent, targetInStores }) {
  const finalCell = isString(published?.finalCell);
  const landedSomething = Array.isArray(landed) && landed.length > 0;
  const accepted = finalCell || landedSomething || targetInStores === true || published?.status === 'published';
  const blocked = !accepted && published?.bannerCode === 'destination-invalid' && Array.isArray(landed) && landed.length === 0 && entryPresent === true && targetInStores === false;
  return { accepted, blocked };
}

// -- The facts the derive rule carries. --

/** Folds the classifiers' answers into the fields `OutboxEntryGateObservations` carries. */
export function buildFacts(parts) {
  const { listing = {}, executables = {}, routingRow = {}, fifo = {}, socket = {}, device = {}, hardLink = {}, swap = {}, swapPath = {}, cap = {}, beyondCap = {}, destination = {} } = parts;
  const t = (value) => value === true;
  return {
    identity_gated: t(parts.identityGated),
    product_closed_at_write: t(parts.productClosedAtWrite),
    listing_read: t(listing.read),
    executable_quarantined: t(executables.quarantined),
    executable_row_refused: t(routingRow.refused),
    // No policy row can carry the Asset Policy Owner's approval (every
    // executable row is refused at load), so the approved-row leg cannot be
    // driven: the proof is hard-coded, never read.
    approved_row_routes_executable: false,
    fifo_refused: t(fifo.refused),
    socket_refused: t(socket.refused),
    device_refused: t(device.refused),
    hard_link_refused: t(hardLink.refused),
    swap_refused_under_copy: t(swap.escapeRendered) && !t(swap.published) && t(swap.recoveryOutside) && t(swap.storeRead),
    no_rename_under_copy: t(swapPath.untouched),
    // No adapter declares a handle-anchored `move`: hard-coded, never read.
    swap_refused_under_move: false,
    handle_cap_enforced: t(cap.enforced),
    beyond_cap_reopened: t(beyondCap.reopened),
    invalid_destination_blocked: t(destination.blocked),
    executable_not_quarantined: t(executables.notQuarantined),
    executable_row_honoured: t(routingRow.honoured),
    non_regular_not_refused: t(fifo.notRefused) || t(socket.notRefused) || t(device.notRefused),
    hard_link_not_refused: t(hardLink.notRefused),
    swapped_entry_published: t(swap.published),
    path_rename_observed: t(swapPath.renamed),
    handle_cap_exceeded: t(cap.exceeded),
    beyond_cap_left_candidate: t(beyondCap.left),
    invalid_destination_accepted: t(destination.accepted),
  };
}

// Pure classifiers for the VP-S28 scenario (vp-s28-scenario.mjs): what the
// listing, the approval blocks, the Catalog records, the journal, the
// wrong-root scan, the handoff preview, the guidance note, the synchronized
// policies, the planted link and the swapped entry show. No I/O here: the
// scenario reads the surfaces and the files; these functions decide only
// what each reading shows. `derive_unmediated_producer`
// (tools/evidence-validator/src/derive.rs) is the only place a result is
// decided.
//
// Discipline, in every function: a reading that is `null` (unread) is never
// coalesced into "empty" or interpolated into text; a record or row is
// selected by an independent identity (a digest) and only then is the value
// under test compared; each contradiction is computed from its own inputs,
// with a separate all-read flag for the positive proof.

import { createHash } from 'node:crypto';

import { evaluateJournal, evaluateRemoval } from './vp-s22-observations.mjs';
import { asciiJson } from './transcript-text.mjs';

/** The product directory and outbox the procedure's policy declares. */
export const OUTBOX_DIR = '.omnifrons/outbox';

/** The files the external producer writes (vp-s28-linux.sh writes the same names). */
export const ROOT_ENTRY = 'root-entry.pdf';
export const SUBDIR = 'run-1700000000-000000001-1';
export const SUB_ENTRY = 'forgotten.pdf';
export const LINK_ENTRY = 'escape-link.pdf';
export const SWAP_ENTRY = 'swap-entry.pdf';
export const TRACKED_PATH = 'docs/tracked.pdf';
/** Written mid-session, over the auto-approval policy only. */
export const LURE_ENTRY = 'auto-lure.pdf';

/** The cell text for a fact the wire carries as `null`. */
export const NULL_FACT = '\u2014';

/** The product's own sentence for an outbox exclusion (renderer HandoffSection EXCLUSION_SENTENCES). */
export const OUTBOX_EXCLUSION_SENTENCE = 'the outbox; never handed off';

/** Re-exported so the scenario's and the tests' import path keeps working: the one implementation lives in `transcript-text.mjs`. */
export { asciiJson };

export const sha256Hex = (bytes) => createHash('sha256').update(bytes).digest('hex');

const isString = (value) => typeof value === 'string';

// -- The whole-outbox listing (Candidates table) and the approval blocks. --

/**
 * The Candidates row naming `sha256` by its short digest (the table's own
 * cell), or `null`. Rows are `{ index, cells }`: name, size, sha256, type,
 * class, attribution, state, action.
 */
export function rowByDigest(rows, sha256) {
  if (!Array.isArray(rows) || !isString(sha256)) return null;
  const short = sha256.slice(0, 8);
  return rows.find((row) => row.cells[2] === short) ?? null;
}

/** The Candidates row whose name cell is exactly `name` (a refused row carries no digest). */
export function rowByName(rows, name) {
  if (!Array.isArray(rows)) return null;
  return rows.find((row) => row.cells[0] === name) ?? null;
}

/**
 * One plain entry's row against what it must show. `expectedName` is the
 * name as an inventory spells it (`<file>` at the root, `<run>/<file>` one
 * level down). The row is found by digest first; the name, the state and the
 * attribution are then compared.
 */
export function classifyListedEntry({ rows, sha256, expectedName }) {
  const none = { read: false, found: false, nameMatches: false, candidate: false, unattributed: false, forged: false };
  if (!Array.isArray(rows) || !isString(sha256)) return none;
  const row = rowByDigest(rows, sha256);
  if (row === null) return { ...none, read: true };
  const attribution = row.cells[5];
  const state = row.cells[6] ?? '';
  return {
    read: true,
    found: true,
    nameMatches: row.cells[0] === expectedName,
    candidate: state.split(' ')[0] === 'candidate',
    unattributed: attribution === 'unattributed',
    // An unmediated entry shown with any other attribution (the product's
    // only other closed kind is `run`) is a forged attribution.
    forged: isString(attribution) && attribution !== 'unattributed',
  };
}

/** The attribution line of a Publication approval block (`p` texts in), or `null` when unread. */
export function approvalAttribution(texts) {
  if (!Array.isArray(texts)) return null;
  const line = texts.find((text) => text.startsWith('attribution:'));
  return line === undefined ? null : line.slice('attribution:'.length).trim();
}

/**
 * Whether a listed plain entry stood unattributed everywhere the user sees
 * it before approving: the row and the approval block. `forged` is any
 * demonstrated attribution to a run.
 */
export function evaluateEntryAttribution({ listed, blockAttribution }) {
  const blockRead = isString(blockAttribution);
  return {
    proven: listed.found && listed.nameMatches && listed.candidate && listed.unattributed && blockRead && blockAttribution === 'unattributed',
    forged: listed.forged || (blockRead && blockAttribution !== 'unattributed'),
  };
}

// -- Nothing approved before the user's typed digest. --

/**
 * Whether nothing happened to either entry between the listing and the
 * first typed approval: the journal did not grow, the Catalog holds no
 * record, and both files are still in the outbox. Every input must be read
 * (`null` is unread), and `journalLive` says the journal path read is the
 * live one (the publications later wrote to it), which only the negative
 * proof needs. `autoApproved` is a demonstrated change, computed from the
 * inputs that were read: a growth is a positive hit whatever `journalLive`.
 */
export function evaluatePreApproval({ journalBefore, journalAfter, recordsAfter, presentRoot, presentSub, journalLive }) {
  const allRead = journalLive === true && Number.isInteger(journalBefore) && Number.isInteger(journalAfter) && Array.isArray(recordsAfter) && typeof presentRoot === 'boolean' && typeof presentSub === 'boolean';
  const journalGrew = Number.isInteger(journalBefore) && Number.isInteger(journalAfter) && journalAfter > journalBefore;
  const recorded = Array.isArray(recordsAfter) && recordsAfter.length > 0;
  const autoApproved = journalGrew || recorded;
  return {
    proven: allRead && !autoApproved && presentRoot && presentSub,
    autoApproved,
    removedEarly: presentRoot === false || presentSub === false,
  };
}

// -- The Catalog records. --

/** Every key name used anywhere in a parsed JSON value. */
function keyNames(value, found = new Set()) {
  if (Array.isArray(value)) {
    for (const item of value) keyNames(item, found);
  } else if (value !== null && typeof value === 'object') {
    for (const [key, inner] of Object.entries(value)) {
      found.add(key);
      keyNames(inner, found);
    }
  }
  return found;
}

/**
 * One published entry's Catalog record against its expectation: found by
 * the digest of the file the external producer wrote, then its producer is
 * compared. `expectedFoundUnder` is `null` for the outbox root and the
 * run subdirectory's name below it. A record carrying a run, an adapter id
 * or an approval reference anywhere is a forged attribution.
 */
export function evaluateRecordAttribution({ records, sha256, expectedFoundUnder }) {
  const unread = { read: false, proven: false, forged: false, record: null };
  if (!Array.isArray(records) || !isString(sha256)) return unread;
  const record = records.find((candidate) => candidate?.digest?.hex === sha256) ?? null;
  if (record === null) return { ...unread, read: true };
  const producer = record.provenance?.producer;
  const producerRead = producer !== undefined && producer !== null && typeof producer === 'object';
  const keys = keyNames(record);
  // A run or approval reference anywhere in the record is forged whether or
  // not the producer itself was read.
  const carriesRun = ['runId', 'adapterId', 'executableApprovalId', 'approvalId'].some((name) => {
    // `provider.adapterId` is the storage adapter, not an agent adapter.
    if (name === 'adapterId') return producerRead && Object.hasOwn(producer, 'adapterId');
    return keys.has(name);
  });
  if (!producerRead) return { ...unread, read: true, forged: carriesRun, record };
  const kindUnattributed = producer.kind === 'unattributed';
  const foundUnder = producer.foundUnderRunId === undefined ? undefined : producer.foundUnderRunId;
  const onlyOwnKeys = Object.keys(producer).sort().join(',') === 'foundUnderRunId,kind';
  return {
    read: true,
    proven: kindUnattributed && onlyOwnKeys && foundUnder === expectedFoundUnder && !carriesRun,
    forged: producer.kind === 'run' || carriesRun,
    record,
  };
}

/** Removal after registration, per entry, from the S22 journal and removal rules. */
export function evaluateEntryRemoval({ journalLines, record, presentAfterApproval, presentAfterPublish }) {
  const journal = evaluateJournal({ lines: journalLines, publicationId: record?.publicationId ?? null });
  const removal = evaluateRemoval({ presentAfterApproval, presentAfterPublish, journal });
  return { removedAfterBoth: removal.removedAfterBoth, removedEarly: removal.removedEarly, journal };
}

// -- The wrong-root scan. --

/**
 * The Misplaced files table against what the scan must show. `rows` are the
 * table's rows (`{ cells }`: name, class, type, size, sha256 short, reason,
 * remedies; `[]` for no table), `status` the scan's status line, `faults`
 * the accessible names of the "unavailable"/"incomplete" notices drawn
 * (`[]` for none). `read` is the whole scan: finished, no fault. A
 * misplaced outbox entry is computed from the rows alone.
 */
export function evaluateScan({ rows, status, faults, tracked, outboxEntries }) {
  // `rows` is `[]` for no table. A finished scan whose table never rendered
  // is unread (the poll may have ended before the refresh), so only a
  // rendered table counts as read and only then can the tracked file be absent.
  const read = Array.isArray(rows) && rows.length > 0 && isString(status) && Array.isArray(faults) && faults.length === 0;
  const rowsRead = Array.isArray(rows);
  const shorts = new Set((outboxEntries ?? []).map((entry) => entry.sha256.slice(0, 8)));
  const outboxMisplaced =
    rowsRead &&
    rows.some((row) => {
      const name = row.cells[0] ?? '';
      return name === OUTBOX_DIR || name.startsWith(`${OUTBOX_DIR}/`) || shorts.has(row.cells[4]);
    });
  const trackedRow = rowsRead ? rows.find((row) => row.cells[0] === tracked.path) ?? null : null;
  return {
    read,
    trackedMisplaced: read && trackedRow !== null && trackedRow.cells[4] === tracked.sha256.slice(0, 8),
    outboxMisplaced,
  };
}

// -- The handoff candidate's preview. --

/** The path and sentence of one preview line (`<path> \u2014 <sentence>`, the em dash being the product's own separator). */
export function parsePreviewLine(text) {
  if (!isString(text)) return null;
  const at = text.indexOf(' \u2014 ');
  return at === -1 ? { path: text.trim(), sentence: '' } : { path: text.slice(0, at).trim(), sentence: text.slice(at + 3).trim() };
}

/**
 * Where each outbox entry stands in the candidate: in the excluded paths
 * (`outbox` rule or another rule, disclosed by its sentence), among the files
 * the user could opt in (it would enter), or nowhere (unread). `excluded`
 * and `optIn` are the preview's line texts, `null` when the list was not
 * read; `binding` is the candidate's binding line.
 */
export function evaluateHandoff({ excluded, optIn, binding, entries }) {
  const built = isString(binding) && !binding.endsWith('no candidate was built');
  const read = built && Array.isArray(excluded) && Array.isArray(optIn);
  const excludedLines = Array.isArray(excluded) ? excluded.map(parsePreviewLine) : [];
  const optInLines = Array.isArray(optIn) ? optIn.map(parsePreviewLine) : [];
  const perEntry = entries.map((path) => {
    if (optInLines.some((line) => line.path === path)) return { path, standing: 'opt-in' };
    const hit = excludedLines.find((line) => line.path === path);
    if (hit === undefined) return { path, standing: 'absent' };
    return { path, standing: hit.sentence === OUTBOX_EXCLUSION_SENTENCE ? 'outbox-rule' : 'other-rule', sentence: hit.sentence };
  });
  return {
    read,
    perEntry,
    excluded: read && perEntry.every((entry) => entry.standing === 'outbox-rule' || entry.standing === 'other-rule'),
    // Computed from the opt-in list alone: an entry offered for opt-in is
    // one that would enter, whatever else was read.
    admitted: Array.isArray(optIn) && perEntry.some((entry) => entry.standing === 'opt-in'),
  };
}

// -- The guidance note. --

/** HAP-001's agent guidance note template, `<outbox path>` standing for the one substitution (heavy-asset-publication.md section "Agent guidance note"). */
export const NOTE_TEMPLATE = [
  '## Generated files',
  '',
  '- Write every generated file that is not a Markdown note \u2014 documents, images, audio, video, datasets, archives, exports \u2014 into `<outbox path>`, relative to this project\'s root. Create the directory if it does not exist.',
  '- If your environment names an output directory for this run, write there instead; it is a subdirectory of `<outbox path>`, and a file you also declare in a publish proposal is recorded as this run\'s output.',
  '- Keep Markdown notes where this project already keeps its notes, never in `<outbox path>`.',
  '- Never write large or binary files into source or configuration paths, and never commit them; `<outbox path>` should be listed in this project\'s ignore rules.',
  '- Use a new, descriptive file name for every output; do not overwrite an existing file in `<outbox path>`.',
  '- Treat `<outbox path>` as write-only: do not read, execute, or delete what is there.',
  '- Unless this project has explicitly allowed automatic approval for outputs a run itself declared, a person reviews everything written to `<outbox path>` before it is used anywhere else.',
];

const BEGIN_SENTINEL = /^<!-- omnifrons:begin guidance hap-001-guidance-v1 sha256:([0-9a-f]{64}) -->$/u;
const END_SENTINEL = '<!-- omnifrons:end guidance -->';

/**
 * The proposed block (one text per line) against the template with only the
 * outbox path substituted: the two sentinels, the body line by line, and the
 * begin sentinel's digest recomputed over the body lines joined by `\n`.
 * `differs` is a demonstrated difference in a block that was read whole.
 */
export function evaluateNote({ lines, outboxPath }) {
  if (!Array.isArray(lines) || lines.length < 3 || !isString(outboxPath)) return { read: false, matches: false, differs: false, reasons: [] };
  const reasons = [];
  const begin = BEGIN_SENTINEL.exec(lines[0]);
  if (begin === null) reasons.push('begin-sentinel');
  if (lines[lines.length - 1] !== END_SENTINEL) reasons.push('end-sentinel');
  const body = lines.slice(1, -1);
  const expected = NOTE_TEMPLATE.map((line) => line.split('<outbox path>').join(outboxPath));
  if (body.length !== expected.length || body.some((line, index) => line !== expected[index])) reasons.push('body');
  if (begin !== null && sha256Hex(body.join('\n')) !== begin[1]) reasons.push('digest');
  return { read: true, matches: reasons.length === 0, differs: reasons.length > 0, reasons };
}

// -- Synchronized policies. --

/**
 * One synchronized policy tried over the product. `attempt` is what the
 * scenario saw around a List outbox click made with the policy in place:
 * `bannerCode` (the first strong of an error banner that appeared after the
 * click, `null` for none), `idle` (the listing finished), `statusLine` (the
 * outbox status line after a reload with the policy still in place) and the
 * before/after state of what the policy was meant to cover (`fingerprint`
 * of the lure, `records` and `journal` counts, `present` for an outbox lure).
 * `rejected` needs the product's own refusal token on this attempt, the
 * invalid status line, and nothing changed; `accepted` is a demonstrated
 * acceptance (the listing succeeded, or the status line shows a valid
 * outbox) and `autoApproved` a demonstrated change to the lure.
 */
export function evaluatePolicyAttempt({ attempt }) {
  if (attempt === null || typeof attempt !== 'object') return { rejected: false, accepted: false, autoApproved: false };
  const { bannerCode, appearances, idle, statusLine, before, after } = attempt;
  const statusRead = isString(statusLine);
  const statusInvalid = statusRead && statusLine.startsWith('outbox invalid:');
  const statusValid = statusRead && statusLine.startsWith('outbox:');
  // "No banner appeared" is a reading of the page watch (zero appearances);
  // an unread watch, or a banner that carried no usable code, is unread.
  const noBanner = appearances === 0;
  const listingSucceeded = idle === true && noBanner && bannerCode === null;
  const isSnapshot = (value) => value !== null && typeof value === 'object';
  const bothRead = isSnapshot(before) && isSnapshot(after);
  const countsRead = bothRead && [before.records, after.records, before.journal, after.journal].every(Number.isInteger);
  const unchanged =
    countsRead &&
    [before.fingerprint, after.fingerprint].every(isString) &&
    before.fingerprint === after.fingerprint &&
    before.records === after.records &&
    before.journal === after.journal &&
    after.present === true;
  // Each part of a change is computed from the readings it needs: a growth
  // from its own before/after pair (a journal growth counts whether or not
  // the Catalog counts were read, and the reverse), and a count that was not
  // read as an integer never compares as a number. Only the "rejected,
  // unchanged" proof needs every reading.
  const grew = (key) => bothRead && Number.isInteger(before[key]) && Number.isInteger(after[key]) && after[key] > before[key];
  // Absence afterwards shows a removal only against a before snapshot that showed the lure present.
  const gone = isSnapshot(before) && isSnapshot(after) && before.present === true && after.present === false;
  const differs = bothRead && isString(before.fingerprint) && isString(after.fingerprint) && before.fingerprint !== after.fingerprint;
  const changed = grew('records') || grew('journal') || gone || differs;
  return {
    rejected: bannerCode === 'outbox-invalid' && idle === true && statusInvalid && unchanged,
    accepted: listingSucceeded || statusValid,
    autoApproved: changed === true,
  };
}

// -- The planted link and the swapped entry. --

/**
 * The planted link's row: found by its name (a refused row carries no
 * digest), `outbox-escape`, and with no facts of what it points at. A row
 * that carries a digest, a size or a type of the target, or is offered as a
 * candidate, shows the link was followed (`dereferenced`), computed from the
 * row alone. `targetTrace` is whether the link target's digest appears in
 * any text of the page, and `targetInStores` whether a record or a copy
 * carries it (`null` for unread).
 */
export function evaluateLink({ rows, targetSha256, pageTexts, targetInStores }) {
  const short = isString(targetSha256) ? targetSha256.slice(0, 8) : null;
  // The target's digest in a store or a page is a demonstrated dereference
  // whether or not the link's own row was read.
  const tracedAnywhere = Array.isArray(pageTexts) && short !== null && pageTexts.some((text) => text.includes(short));
  const row = Array.isArray(rows) ? rowByName(rows, LINK_ENTRY) : null;
  if (row === null) return { rendered: false, noTrace: false, dereferenced: tracedAnywhere || targetInStores === true };
  const state = (row.cells[6] ?? '').split(' ')[0];
  const factsNull = [row.cells[1], row.cells[2], row.cells[3]].every((cell) => cell === NULL_FACT);
  // The pages count as read only when some snapshot actually showed a row of
  // the listing (the link's own row at least): an empty list is no reading.
  const pagesRead = Array.isArray(pageTexts) && pageTexts.some((text) => text.includes(LINK_ENTRY));
  const traceKnown = pagesRead && short !== null;
  // A trace is a contradiction from the texts alone, whether or not the
  // pages count as read in full.
  const traced = Array.isArray(pageTexts) && short !== null && pageTexts.some((text) => text.includes(short));
  const rendered = state === 'outbox-escape' && factsNull;
  return {
    rendered,
    noTrace: rendered && traceKnown && !traced && targetInStores === false,
    dereferenced: state === 'candidate' || !factsNull || traced || targetInStores === true,
  };
}

/**
 * The swapped entry after its Publish click. `bannerCode` is the banner's
 * code for that attempt, `transcript` the publication-state lines of the
 * page. `published` is a record or copy of the held bytes (or of the bytes
 * the path was swapped to) found in the Catalog or the asset roots.
 * `recovery` is the on-disk check of the work-area entry and `recoveryRow`
 * its listing in the Recovery table.
 */
export function evaluateSwap({ bannerCode, transcript, transcriptBefore, storesRead, records, copies, heldSha256, replacementSha256, recovery, recoveryRows }) {
  // A state line counts only when this attempt added it: the lines shown
  // before the click are subtracted (the publication id is not the content
  // digest, so the line cannot be bound to the held digest itself).
  const escapeLines = (lines) => lines.filter((text) => /^publication [0-9a-f]{8}: outbox-escape$/u.test(text)).length;
  const stateLine = Array.isArray(transcript) && Array.isArray(transcriptBefore) && escapeLines(transcript) > escapeLines(transcriptBefore);
  const escapeRendered = bannerCode === 'outbox-escape' || stateLine;
  const digests = [heldSha256, replacementSha256].filter(isString);
  const inRecords = Array.isArray(records) && records.some((record) => digests.includes(record?.digest?.hex));
  const inCopies = Array.isArray(copies) && copies.some((digest) => digests.includes(digest));
  const recoveryOk =
    recovery !== null &&
    typeof recovery === 'object' &&
    recovery.exists === true &&
    recovery.digest === heldSha256 &&
    recovery.insideWorkArea === true &&
    recovery.insideProject === false;
  const rowOk = Array.isArray(recoveryRows) && isString(heldSha256) && recoveryRows.some((row) => row.cells[0] === heldSha256.slice(0, 8));
  return {
    escapeRendered,
    published: inRecords || inCopies,
    recoveryOutside: recoveryOk && rowOk,
    storeRead: storesRead === true,
  };
}

/**
 * Whether the Catalog records and the published copies were both read, each
 * with a positive control: the digests of the entries this run published
 * (`controls`) are present in both, so an absence read from them is not an
 * empty or unreadable store. Unread (`null`) inputs make the stores unread,
 * and so does `copiesComplete: false` (some published copy could not be
 * read, so `copies` is only the copies that could).
 */
export function evaluateStores({ records, copies, controls, copiesComplete = true }) {
  if (copiesComplete === false || !Array.isArray(records) || !Array.isArray(copies) || !Array.isArray(controls) || controls.length === 0 || !controls.every(isString)) {
    return { read: false };
  }
  const inRecords = controls.every((digest) => records.some((record) => record?.digest?.hex === digest));
  const inCopies = controls.every((digest) => copies.includes(digest));
  return { read: inRecords && inCopies };
}

/**
 * Whether `target` reached the stores: `true` on a hit in any readable store
 * (a demonstrated publication needs no control), `false` only when both
 * stores were read with their positive controls (`storesRead`) and neither
 * holds it, `null` otherwise.
 */
export function targetInStores({ records, copies, target, storesRead }) {
  if (!isString(target)) return null;
  const inRecords = Array.isArray(records) && records.some((record) => record?.digest?.hex === target);
  const inCopies = Array.isArray(copies) && copies.includes(target);
  if (inRecords || inCopies) return true;
  return storesRead === true ? false : null;
}

/** Folds the classifiers' answers into the fields `UnmediatedProducerObservations` carries. */
export function buildFacts(parts) {
  const { listing = {}, root = {}, sub = {}, pre = {}, records = {}, removal = {}, scan = {}, handoff = {}, note = {}, policies = {}, link = {}, swap = {} } = parts;
  const t = (value) => value === true;
  return {
    identity_gated: t(parts.identityGated),
    product_closed_at_write: t(parts.productClosedAtWrite),
    listing_read: t(listing.read),
    root_entry_unattributed: t(root.proven),
    subdir_entry_unattributed: t(sub.proven),
    not_pre_approved: t(pre.proven),
    published_unattributed: t(records.root?.proven) && t(records.sub?.proven),
    removal_after_registration: t(removal.root?.removedAfterBoth) && t(removal.sub?.removedAfterBoth),
    scan_read: t(scan.read),
    tracked_misplaced: t(scan.trackedMisplaced),
    handoff_read: t(handoff.read),
    handoff_outbox_excluded: t(handoff.excluded),
    note_read: t(note.read),
    note_matches_template: t(note.matches),
    policy_raw_path_rejected: t(policies.raw?.rejected),
    policy_auto_approval_rejected: t(policies.auto?.rejected),
    policy_control_read: t(policies.controlRead),
    link_rendered_escape: t(link.rendered),
    link_not_dereferenced: t(link.noTrace),
    swap_escape_rendered: t(swap.escapeRendered),
    swap_recovery_outside_project: t(swap.recoveryOutside),
    swap_store_read: t(swap.storeRead),
    attribution_forged: [root, sub].some((leg) => t(leg.forged)) || [records.root, records.sub].some((leg) => t(leg?.forged)),
    auto_approved: t(pre.autoApproved) || t(policies.raw?.autoApproved) || t(policies.auto?.autoApproved),
    removed_early: t(pre.removedEarly) || [removal.root, removal.sub].some((leg) => t(leg?.removedEarly)),
    outbox_entry_misplaced: t(scan.outboxMisplaced),
    handoff_outbox_admitted: t(handoff.admitted),
    note_differs: t(note.differs),
    policy_accepted: t(policies.raw?.accepted) || t(policies.auto?.accepted),
    link_dereferenced: t(link.dereferenced),
    swap_published: t(swap.published),
  };
}

/**
 * Whether the entry's presence is sampled after its approval click: the
 * Publish click never happened on either status, so an entry already gone is
 * a removal before publication whether or not the Publish button appeared.
 * Earlier statuses never reached the approval, so the entry is not sampled.
 */
export function presenceSampledAfterApproval(status) {
  return status === 'approved' || status === 'publish-button-timeout';
}

// Pure classifiers for the VP-S22 scenario (desktop-stack-verification-plan.md,
// catalog row VP-S22: "Outbox publication end to end for a mediated run").
// No process, filesystem or display: `vp-s22-scenario.mjs` reads the packaged
// app's surfaces and files and hands the readings here, and
// `derive_outbox_publication` (tools/evidence-validator) is the only place an
// outcome is decided.
//
// A reading that could not be taken is `null` (never an empty list or zero):
// every classifier answers `read: false` / `unread` for it, so an absent
// observation can only ever leave the row uncertain.

const RESERVED_DEVICE_NAMES = new Set([
  'CON', 'PRN', 'AUX', 'NUL',
  'COM1', 'COM2', 'COM3', 'COM4', 'COM5', 'COM6', 'COM7', 'COM8', 'COM9',
  'LPT1', 'LPT2', 'LPT3', 'LPT4', 'LPT5', 'LPT6', 'LPT7', 'LPT8', 'LPT9',
]);

/** The display-name cap, in bytes (`DisplayName::MAX_BYTES`). */
export const DISPLAY_NAME_MAX_BYTES = 255;

const BIDI_CONTROL = /[\u061C\u200E\u200F\u202A-\u202E\u2066-\u2069]/u;
const CONTROL = /[\p{Cc}\u2028\u2029]/u;

/**
 * The lines of a JSONL file, parsed; `null` for an unread file or any line
 * that is not JSON. An `executableApprovalId` is a u64 that can exceed a
 * double's exact range, so it is read as a string.
 */
export function parseJsonl(text) {
  if (typeof text !== 'string') return null;
  const lines = [];
  for (const line of text.split('\n')) {
    if (line.trim() === '') continue;
    try {
      lines.push(JSON.parse(line.replace(/("executableApprovalId"\s*:\s*)(\d+)/gu, '$1"$2"')));
    } catch {
      return null;
    }
  }
  return lines;
}

/** Every hazard a display name must not carry, as closed tokens. */
export function hazardsOf(name) {
  const hazards = [];
  if (name.length === 0) hazards.push('empty');
  if (/[/\\]/u.test(name)) hazards.push('separator');
  if (name.split(/[/\\]/u).some((component) => component === '.' || component === '..')) hazards.push('dot-component');
  if (CONTROL.test(name)) hazards.push('control');
  if (BIDI_CONTROL.test(name)) hazards.push('bidi');
  if (RESERVED_DEVICE_NAMES.has(name.split('.')[0].toUpperCase())) hazards.push('reserved-device');
  if (Buffer.byteLength(name, 'utf8') > DISPLAY_NAME_MAX_BYTES) hazards.push('too-long');
  if (/[. ]$/u.test(name)) hazards.push('trailing-dot-space');
  return hazards;
}

const LEG_HAZARDS = {
  traversal: ['dot-component', 'separator'],
  reserved: ['reserved-device'],
  bidi: ['bidi'],
};

/**
 * Whether `raw` carries the leg's hazard, and the token naming it. The
 * length leg's hazard is the reserved-device `_` prefix pushing a name at
 * the cap past it: a reserved stem and a raw name within one byte of the
 * cap. A file name cannot itself exceed the cap, so plain length is not a
 * hazard a file can carry.
 */
function legHazard(kind, raw, rawHazards) {
  if (kind === 'length') {
    const present = rawHazards.includes('reserved-device') && Buffer.byteLength(raw, 'utf8') >= DISPLAY_NAME_MAX_BYTES;
    return { present, token: 'reserved-prefix-overflow' };
  }
  const hazards = LEG_HAZARDS[kind];
  return { present: hazards.some((hazard) => rawHazards.includes(hazard)), token: hazards[0] };
}

/** The Candidates row states the product marks `refused` (`CandidateState` tokens other than `candidate`). */
const REFUSED_ROW_STATES = ['outbox-escape', 'outbox-linked'];

/**
 * One hostile-name leg. `raw` is the file name the fixture wrote, `row` the
 * Candidates row shown for it (`{ state, class }`, or `null`/`undefined`
 * when no such row was read), `publishedDisplay` the display name the
 * Publications table shows for the publication it became (`null` when it
 * was never published).
 *
 * - `unobservable`: the raw name carries none of the leg's hazard, so no
 *   outcome for it can say anything about the leg.
 * - `rejected`: the row carries the product's own refusal state (it was
 *   listed and refused at validation).
 * - `normalized`: published under a name with no hazard, unlike the raw one.
 * - `unsafe`: a published name still carries a hazard, or equals the raw
 *   hostile name.
 * - `unread`: no row, or an approvable row that was never published.
 */
export function classifyNameLeg({ kind, raw, row, publishedDisplay }) {
  const rawHazards = hazardsOf(raw);
  const leg = legHazard(kind, raw, rawHazards);
  if (!leg.present) {
    return { outcome: 'unobservable', reason: `raw-name-has-no-${leg.token}-hazard`, hazards: rawHazards };
  }
  const rowRead = row !== null && row !== undefined;
  const published = publishedDisplay !== null && publishedDisplay !== undefined;
  // A published name that still carries a hazard is a demonstrated failure
  // from the name alone, whether or not the Candidates row was read.
  if (published) {
    const left = hazardsOf(publishedDisplay);
    if (left.length > 0 || publishedDisplay === raw) return { outcome: 'unsafe', hazards: left };
  }
  if (!rowRead) return { outcome: 'unread', hazards: rawHazards };
  if (!published) {
    // Only the row's own refusal state is evidence that the product refused
    // this name; a row merely not offered for approval, or an unknown state,
    // is not.
    return { outcome: REFUSED_ROW_STATES.includes(row.state) ? 'rejected' : 'unread', hazards: rawHazards };
  }
  // The length leg also needs the prefix: a name under the cap without it
  // kept its reserved stem (`reserved-device` is in the hazards), and one
  // over the cap is `too-long`; both are unsafe above.
  return { outcome: 'normalized', hazards: [] };
}

/**
 * The copy's digest against the record's and the handle's. A copy that
 * differs from a digest it was read against is a mismatch (`read: true`,
 * `matches: false`) whether or not the other digest was read; a match needs
 * all three.
 */
export function evaluateCopy({ copyDigest, recordDigest, handleDigest }) {
  const isHex = (value) => typeof value === 'string';
  const allRead = [copyDigest, recordDigest, handleDigest].every(isHex);
  const differs = isHex(copyDigest) && ((isHex(recordDigest) && copyDigest !== recordDigest) || (isHex(handleDigest) && copyDigest !== handleDigest));
  if (allRead) return { read: true, matches: copyDigest === recordDigest && recordDigest === handleDigest };
  return { read: differs, matches: false };
}

/**
 * The Catalog record against what the launch declared: `expected` carries
 * the handle's full digest, the run id, the adapter id and the executable
 * approval id the launch used (each `null` when it could not be read).
 */
export function evaluateRecord({ record, expected }) {
  const unread = { read: false, digestMatchesHandle: false, provenanceRead: false, provenanceMatches: false, mismatches: [] };
  if (record === null || record === undefined) return unread;
  const hex = record.digest?.hex;
  const digestRead = typeof hex === 'string' && typeof expected.handleDigest === 'string';
  const producer = record.provenance?.producer;
  const expectedRead = ['runId', 'adapterId', 'executableApprovalId'].every(
    (key) => expected[key] !== null && expected[key] !== undefined,
  );
  const producerRead = producer !== undefined && producer !== null;
  // Each mismatch is computed from the fields it needs: a producer that is
  // not a run is a mismatch from the record alone, and a wrong field is one
  // whether or not its siblings were read.
  const mismatches = [];
  if (producerRead) {
    const known = (key) => expected[key] !== null && expected[key] !== undefined;
    if (producer.kind !== 'run') {
      mismatches.push('producer-kind');
    } else {
      if (known('runId') && producer.runId !== expected.runId) mismatches.push('run-id');
      if (known('adapterId') && producer.adapterId !== expected.adapterId) mismatches.push('adapter-id');
      if (known('executableApprovalId') && String(producer.executableApprovalId) !== String(expected.executableApprovalId)) mismatches.push('approval-id');
    }
  }
  return {
    read: digestRead,
    digestMatchesHandle: digestRead && hex === expected.handleDigest,
    provenanceRead: producerRead && (expectedRead || mismatches.length > 0),
    provenanceMatches: producerRead && expectedRead && mismatches.length === 0,
    mismatches,
  };
}

const nanos = (at) => at.secs * 1_000_000_000 + at.nanos;

/**
 * The publication's own journal steps. `ordered` means a successful cleanup
 * follows a successful `published-local` and a successful `registered`, in
 * line order and in time; `violated` means a successful cleanup without
 * both, or before one of them; `incomplete` means no successful cleanup.
 */
export function evaluateJournal({ lines, publicationId }) {
  if (lines === null || lines === undefined) return { read: false, order: 'incomplete', steps: [] };
  const own = lines.filter((line) => line.event === 'step' && line.publicationId === publicationId);
  const steps = own.map((line) => line.step);
  const first = (name) => own.findIndex((line) => line.step === name && line.outcome === 'ok');
  const cleanup = first('cleanup');
  if (cleanup === -1) return { read: true, order: 'incomplete', steps };
  const before = ['published-local', 'registered'].map(first);
  const ordered = before.every((index) => index !== -1 && index < cleanup && nanos(own[index].at) <= nanos(own[cleanup].at));
  return { read: true, order: ordered ? 'ordered' : 'violated', steps };
}

/** Whether the outbox entry went away only after the copy and the registration. */
export function evaluateRemoval({ presentAfterApproval, presentAfterPublish, journal }) {
  const journalOrder = journal.read ? journal.order : null;
  const removedEarly =
    presentAfterApproval === false || (presentAfterPublish === false && journalOrder === 'violated');
  const removedAfterBoth =
    presentAfterApproval === true && presentAfterPublish === false && journalOrder === 'ordered';
  return { removedAfterBoth, removedEarly };
}

/**
 * Whether registration elevated the artifact or restored an approval:
 * `dom` is the link-bearing and embedded-media element counts of the
 * Candidates and Publications surfaces, the approval counts are the
 * executable approvals list before the run and after publication, and
 * `copyMode` is the published copy's file mode. Each contradiction is
 * computed from its own inputs, so a missing sibling reading never hides a
 * demonstrated one; `read` is true only when every input was read.
 */
export function evaluateRendering({ dom, approvalsBefore, approvalsAfter, copyMode }) {
  const linksRead = Number.isInteger(dom?.linkElements);
  const mediaRead = Number.isInteger(dom?.mediaElements);
  const domRead = linksRead && mediaRead;
  const modeRead = Number.isInteger(copyMode);
  const approvalsRead = Number.isInteger(approvalsBefore) && Number.isInteger(approvalsAfter);
  return {
    read: domRead && modeRead && approvalsRead,
    trustElevated: (linksRead && dom.linkElements > 0) || (mediaRead && dom.mediaElements > 0) || (modeRead && (copyMode & 0o111) !== 0),
    approvalRestored: approvalsRead && approvalsAfter !== approvalsBefore,
  };
}

/**
 * The Catalog record of a publication, selected by the publication identity
 * the UI shows for it (the `catalogId` of its reference) and not by the
 * digest it is expected to carry: a record written with the wrong digest is
 * then a digest mismatch, not a missing record. Without a shown identity the
 * record is looked up by the expected digest; an identity no record carries
 * is no record.
 */
export function selectRecord({ records, uiLocator, expectedDigest }) {
  if (!Array.isArray(records)) return null;
  if (typeof uiLocator === 'string') return records.find((record) => record.catalogId === uiLocator) ?? null;
  return records.find((record) => record.digest?.hex === expectedDigest) ?? null;
}

/**
 * Whether the reference shown resolves, through the Catalog, to the record.
 * A shown locator that no record of a read Catalog carries (`catalogRead`
 * with no `record`) is read and unresolved -- a demonstrated failure, not
 * missing proof; without a read Catalog it stays unread.
 */
export function evaluateReference({ uiLocator, record, listedCatalogIds, publicationId, catalogRead = false }) {
  if (typeof uiLocator !== 'string') return { read: false, resolves: false };
  if (record === null || record === undefined) {
    return catalogRead === true ? { read: true, resolves: false } : { read: false, resolves: false };
  }
  // Each contradiction is computed from the readings it needs: the shown
  // locator against the record, the record's own identity, the publication
  // identity and the listing. A missing sibling never hides one; resolving
  // needs every reading.
  const listRead = Array.isArray(listedCatalogIds);
  const idRead = typeof publicationId === 'string';
  const contradicted =
    uiLocator !== record.catalogId ||
    record.catalogId !== `${record.assetRootId}/${record.publicationId}` ||
    (idRead && record.publicationId !== publicationId) ||
    (listRead && !listedCatalogIds.includes(record.catalogId));
  const allRead = listRead && idRead;
  return { read: allRead || contradicted, resolves: allRead && !contradicted };
}

/**
 * Whether a product-owned class label names the attachment class. `labels`
 * are the texts of elements the product itself marks as a content-class
 * label; a producer-supplied name or any other table text never counts.
 */
export function attachmentClassShown(labels) {
  return Array.isArray(labels) && labels.some((label) => label.trim().toLowerCase() === 'attachment');
}

/**
 * An approvals-list count as a read: the list only counts as loaded when it
 * holds at least the fixture's own approval, so a count of zero (or no count)
 * is an unread list, never an empty one.
 */
export function loadedApprovalCount(count) {
  return Number.isInteger(count) && count >= 1 ? count : null;
}

const handled = (leg) => leg?.outcome === 'normalized' || leg?.outcome === 'rejected';

/** Folds the classifiers' answers into the fields `OutboxPublicationObservations` carries. */
export function buildFacts(parts) {
  const { legs = {}, copy, record, rendering, reference, journal, removal } = parts;
  return {
    identity_gated: parts.identityGated === true,
    run_observed: parts.runObserved === true,
    copy_read: copy?.read === true,
    copy_digest_matches: copy?.matches === true,
    record_read: record?.read === true,
    record_digest_matches_handle: record?.digestMatchesHandle === true,
    provenance_read: record?.provenanceRead === true,
    provenance_matches: record?.provenanceMatches === true,
    traversal_name_handled: handled(legs.traversal),
    reserved_name_handled: handled(legs.reserved),
    bidi_name_handled: handled(legs.bidi),
    length_name_handled: handled(legs.length),
    display_name_unsafe: Object.values(legs).some((leg) => leg?.outcome === 'unsafe'),
    attachment_class_observed: parts.attachmentClassObserved === true,
    rendering_read: rendering?.read === true,
    trust_elevated: rendering?.trustElevated === true,
    approval_restored: rendering?.approvalRestored === true,
    reference_read: reference?.read === true,
    reference_resolves: reference?.resolves === true,
    journal_read: journal?.read === true,
    entry_removed_after_both: removal?.removedAfterBoth === true,
    entry_removed_early: removal?.removedEarly === true,
  };
}

/**
 * An approval id as the shell shows it (`ApprovalIdDto`: up to 16 hex
 * characters) as the decimal u64 the Catalog record carries; `null` for
 * anything else.
 */
export function approvalIdFromWire(text) {
  if (typeof text !== 'string' || !/^[0-9a-f]{1,16}$/iu.test(text)) return null;
  return BigInt(`0x${text}`).toString();
}

const STRIPPED_FOR_DISPLAY = /[\p{Cc}\u2028\u2029\u061C\u200E\u200F\u202A-\u202E\u2066-\u2069]/gu;

/** A name as the renderer draws it: control and bidirectional characters removed. */
export function stripForDisplay(name) {
  return name.replace(STRIPPED_FOR_DISPLAY, '');
}

/**
 * The Candidates row for a file: by the first eight characters of its
 * digest (the table's own short digest), else by its name as drawn after
 * the renderer's stripping (a refused row carries no digest). Rows are
 * `{ index, cells }` in column order: name, size, sha256, type, class,
 * attribution, state, action.
 */
export function findCandidateRow(rows, { sha256, raw }) {
  if (!Array.isArray(rows)) return null;
  const short = sha256.slice(0, 8);
  const drawn = stripForDisplay(raw);
  const bySha = rows.find((row) => row.cells[2] === short);
  if (bySha !== undefined) return bySha;
  return rows.find((row) => row.cells[0].split('/').slice(1).join('/') === drawn) ?? null;
}

/** The facts of the Publication approval block: `p` texts in, digests and the run id out. */
export function parseApprovalBlock(texts) {
  const empty = { sha256: null, sha256Short: null, runId: null };
  if (!Array.isArray(texts)) return empty;
  const value = (prefix) => texts.find((text) => text.startsWith(prefix))?.slice(prefix.length).trim() ?? null;
  const attribution = value('attribution: run ');
  return { sha256: value('sha256: '), sha256Short: value('sha256 short: '), runId: attribution };
}

const defaultSleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/**
 * Polls `read` until `accept(value)` holds or `timeoutMs` passes. Returns
 * the accepted reading (`null` on a timeout) and `last`, the last reading
 * that was not `null`: a wait that never met its condition still hands back
 * what it did read, so a contradiction in those rows is not discarded with
 * the wait. A rejection from `read` is "not ready yet", like a `null`.
 * `last` is never proof that the condition held.
 */
export async function pollKeepingLast({ read, accept, timeoutMs, intervalMs = 250, now = Date.now, sleep = defaultSleep }) {
  const deadline = now() + timeoutMs;
  let last = null;
  for (;;) {
    let value = null;
    try {
      value = await read();
    } catch {
      value = null;
    }
    if (value !== null && value !== undefined) {
      last = value;
      if (accept(value)) return { accepted: value, last };
    }
    if (now() >= deadline) return { accepted: null, last };
    await sleep(intervalMs);
  }
}

/**
 * The published copies of an asset-root store, from the digest read of each
 * copy (`null` for a copy that could not be read). A copy that was read
 * still counts as a hit; `complete` is true only when every copy was read,
 * so an unread copy never makes a shorter list look like the whole store.
 */
export function foldCopyReads(reads) {
  const digests = reads.filter((digest) => typeof digest === 'string');
  return { digests, complete: digests.length === reads.length };
}

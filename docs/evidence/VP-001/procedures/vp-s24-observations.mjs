// Pure classifiers for the VP-S24 scenario (vp-s24-scenario.mjs): interrupted
// publication and idempotent retry. No I/O. Each classifier answers only for
// the inputs it was given: an unread input (`null`) is neither a proof nor a
// contradiction, and a contradiction is computed from its own inputs, so a
// missing sibling reading never hides a demonstrated one (#362). An "all
// read" conjunction only gates a proof. `buildFacts` folds the answers into
// the fields `InterruptedPublicationObservations` (tools/evidence-validator)
// carries; that function is the only place a fact is named, and
// `derive_interrupted_publication` the only place a result is decided.
//
// The Publications table reader (`entryRead`), the calls-log summary and the
// adapter-confirmation classifiers are the VP-S25 ones
// (vp-s25-observations.mjs): the scenario imports them, nothing is copied.

/** Journal steps whose outcome is `ok`, by name, as `journalSteps` returns them. */
const hasStep = (steps, name, outcome = 'ok') => Array.isArray(steps) && steps.some((item) => item.step === name && item.outcome === outcome);

const isCount = (value) => Number.isInteger(value);

/**
 * The steps one publication's journal lines carry, `{ step, outcome, reason }`
 * in journal order. `lines` are the parsed `publications.jsonl` lines (`null`
 * for an unread journal, which is not an empty one).
 */
export function journalSteps(lines, publicationId) {
  if (!Array.isArray(lines) || typeof publicationId !== 'string') return null;
  return lines
    .filter((line) => line?.event === 'step' && line.publicationId === publicationId)
    .map((line) => ({ step: line.step, outcome: line.outcome, reason: line.reason ?? null }));
}

/** The publication identity the journal's `approved` line recorded for a file's digest; `null` when unread or absent. */
export function publicationIdFor(lines, sha256) {
  if (!Array.isArray(lines)) return null;
  const approval = lines.find((line) => line?.event === 'approved' && line.sha256 === sha256);
  return typeof approval?.publicationId === 'string' ? approval.publicationId : null;
}

/**
 * The first kill landed with the publication at `published-local`: the app
 * process was found and gone, the journal shows the verified step and no
 * registration, the Catalog holds no record and the device holds one copy.
 * Every input must have been read.
 */
export function evaluateInterruptionAtPublishedLocal({ killed, steps, records, copies }) {
  const landed = killed === true && hasStep(steps, 'published-local') && !hasStep(steps, 'registered') && records === 0 && copies === 1;
  return { landed };
}

/**
 * The restart after the first kill registered the publication from its
 * verified `published-local`: the journal's `registered` step carries the
 * resume reason and the Catalog holds exactly one record.
 */
export function evaluateResumedRegistration({ steps, records }) {
  const resumed = Array.isArray(steps) && steps.some((item) => item.step === 'registered' && item.outcome === 'ok' && item.reason === 'resumed-after-restart') && records === 1;
  return { resumed };
}

/**
 * A restart left the verified `published-local` unregistered: the journal
 * shows it without a registration, the Catalog (read) holds no record and the
 * Publications row (read) still says `registration-pending`. A hit from its
 * own three readings; an unread row never demonstrates it.
 */
/** The renderer's null fact (`NULL_FACT` in renderer/src/AgentPanel.tsx): a fact with no value, e.g. no record before registration. */
export const NULL_FACT = '\u2014';
const ROW_NOT_READ = Object.freeze({ read: false, state: null, provider: null, availability: null });

/**
 * This publication's Publications row, before or after registration. A
 * registered row is found by its Catalog identity (`<asset root>/<8 hex>` in
 * the Catalog cell, as VP-S25's `entryRead` finds it). Before registration
 * the row has no record, so its locator and Catalog cells render the null
 * fact (renderer PublicationRow) and the row is found by its file name
 * instead, only when exactly one such row exists. An unread table, an empty
 * name or an ambiguous match is not a reading.
 */
export function publicationRowRead(rows, record, name) {
  if (!Array.isArray(rows)) return ROW_NOT_READ;
  const pick = (cells) => ({ read: true, state: cells[1] ?? null, provider: cells[2] ?? null, availability: cells[5] ?? null });
  if (record !== null && record !== undefined) {
    const id = `${record.assetRootId}/${String(record.publicationId).slice(0, 8)}`;
    const registered = rows.find((cells) => Array.isArray(cells) && cells[4] === id);
    if (registered !== undefined) return pick(registered);
  }
  if (typeof name !== 'string' || name === '') return ROW_NOT_READ;
  const pending = rows.filter((cells) => Array.isArray(cells) && cells[0] === name && cells[3] === NULL_FACT && cells[4] === NULL_FACT);
  return pending.length === 1 ? pick(pending[0]) : ROW_NOT_READ;
}

export function evaluateNotResumed({ steps, records, entry }) {
  const notResumed = hasStep(steps, 'published-local') && !hasStep(steps, 'registered') && records === 0 && entry?.read === true && entry.state === 'registration-pending';
  return { notResumed };
}

/**
 * The second kill landed after the registration: the app process was found
 * and gone, the Catalog holds the record, the journal has no `provider-upload`
 * step (whatever outcome), and the provider was called while the upload was
 * held (the calls log grew between the two counts).
 */
export function evaluateInterruptionAfterRegistration({ killed, steps, records, callsBefore, callsAfter }) {
  const landed =
    killed === true &&
    hasStep(steps, 'registered') &&
    !(Array.isArray(steps) && steps.some((item) => item.step === 'provider-upload')) &&
    records === 1 &&
    isCount(callsBefore) &&
    isCount(callsAfter) &&
    callsAfter > callsBefore;
  return { landed };
}

/**
 * The record, local copy and uploaded object counts of every reading.
 * A reading is `{ label, restart, resumed, records, copies, objects,
 * objectsTotal }`: `restart` marks one taken right after a restart,
 * `resumed` one taken after the upload settled, and each count is an integer
 * or `null` (unread). `objects` counts the objects holding the publication's
 * content, `objectsTotal` every object the fake holds.
 *
 * `read` needs every count of every reading and at least `expectedRestarts`
 * readings taken after a restart; the proofs need `read`; each contradiction
 * needs only its own reading. A count of zero is a reading, not a proof of
 * one.
 */
export function evaluateCounts({ readings, expectedRestarts }) {
  const complete = (item) => [item.records, item.copies, item.objects, item.objectsTotal].every(isCount);
  const read = readings.filter((item) => item.restart).length >= expectedRestarts && readings.every(complete);
  const resumed = readings.filter((item) => item.resumed);
  return {
    read,
    oneRecord: read && readings.filter((item) => item.restart || item.resumed).every((item) => item.records === 1),
    oneCopy: read && readings.every((item) => item.copies === 1),
    oneObjectAfterResume: read && resumed.length > 0 && readings.every((item) => item.objects <= 1 && item.objectsTotal <= 1) && resumed.every((item) => item.objects === 1 && item.objectsTotal === 1),
    multipleRecords: readings.some((item) => isCount(item.records) && item.records > 1),
    multipleObjects: readings.some((item) => (isCount(item.objects) && item.objects > 1) || (isCount(item.objectsTotal) && item.objectsTotal > 1)),
    multipleCopies: readings.some((item) => isCount(item.copies) && item.copies > 1),
  };
}

/** Settled Candidates states that mean the repeated request registered a publication of its own. */
const NEW_PUBLICATION_STATES = new Set(['registered', 'published-local', 'provider-synced']);

/**
 * The repeated publish request. The product acknowledges the existing record
 * in two places: the error banner (`duplicate-publication: ... (publication
 * <8 hex>, catalog <root>/<8 hex>)`) and the transcript line `publication
 * <8 hex>: duplicate-publication`. Either one naming this publication, with
 * one record before and after the request, is the acknowledgement; a settled
 * cell of a new publication, or a record count that grew, is the contradiction
 * (a hit from its own reading, whatever else was read).
 */
export function evaluateAcknowledgement({ banner, transcript, cell, publicationId, recordsBefore, recordsAfter }) {
  const short = typeof publicationId === 'string' && publicationId.length >= 8 ? publicationId.slice(0, 8) : null;
  const bannerShows = typeof banner === 'string' && short !== null && banner.startsWith('duplicate-publication') && banner.includes(`publication ${short}`);
  const transcriptShows = Array.isArray(transcript) && short !== null && transcript.some((line) => line === `publication ${short}: duplicate-publication`);
  const cellState = typeof cell === 'string' ? cell.split(' ')[0] : null;
  const createdRecord = (cellState !== null && NEW_PUBLICATION_STATES.has(cellState)) || (isCount(recordsBefore) && isCount(recordsAfter) && recordsAfter > recordsBefore);
  return { acknowledged: (bannerShows || transcriptShows) && recordsBefore === 1 && recordsAfter === 1 && !createdRecord, createdRecord };
}

/** A Publications row rendered the literal token `uncertain` in its state, provider-state or availability cell. */
export function evaluateUncertainRendering(entries) {
  return entries.some((entry) => entry.read && [entry.state, entry.provider, entry.availability].includes('uncertain'));
}

/**
 * Whether the calls log (as `callsSummary` returns it) shows an upload of this
 * publication's copy followed by a listing: the adapter's own confirmation,
 * the only way to `synced` (HAP-001-R25).
 */
function uploadConfirmedIn(calls, publicationId) {
  const upload = calls.findIndex((call) => call.command === 'upload' && call.argv.some((arg) => arg.endsWith(`/${publicationId}`)));
  return upload !== -1 && calls.slice(upload + 1).some((call) => call.command === 'list');
}

/**
 * A false completion, each hit from its own reading. `entries` are
 * `{ entry, callsLength }` and `catalogStates` `{ latest, callsLength }`: a
 * reading taken before the explicit retry and how many calls the log held
 * when it was taken. A row `synced` (or state `provider-synced`) or a
 * `synced` Catalog provider-state line is a hit only when the calls up to
 * that reading (not the whole log: a later legitimate retry must not clear
 * an earlier `synced`) show no upload of this publication followed by a
 * listing; an upload the product resumed on its own before the reading would
 * show one. An unread log, length or identity demonstrates nothing. A settled
 * `provider-synced` Candidates cell is a hit on its own (a publication that
 * has not been registered cannot have been confirmed), and so is a resume
 * that read `synced` with no upload followed by a listing (`unconfirmed`,
 * computed by `evaluateUnconfirmedCompletion`).
 */
export function evaluateFalseCompletion({ entries, catalogStates, cells, calls, publicationId, unconfirmed }) {
  const unconfirmedAt = (callsLength) =>
    Array.isArray(calls) && typeof publicationId === 'string' && isCount(callsLength) && callsLength <= calls.length && !uploadConfirmedIn(calls.slice(0, callsLength), publicationId);
  const rowHit = entries.some(({ entry, callsLength }) => entry.read && (entry.provider === 'synced' || entry.state === 'provider-synced') && unconfirmedAt(callsLength));
  const catalogHit = catalogStates.some(({ latest, callsLength }) => latest?.state === 'synced' && unconfirmedAt(callsLength));
  const cellHit = cells.some((cell) => typeof cell === 'string' && cell.split(' ')[0] === 'provider-synced');
  return rowHit || catalogHit || cellHit || unconfirmed === true;
}

/** The resumed upload: the entry settled `synced` after the explicit retry, and whether the adapter's confirmation was observed. */
export function evaluateResume({ entry, confirmation }) {
  return { resumed: entry.read && entry.provider === 'synced', confirmed: confirmation?.observed === true };
}

/** Folds the classifiers' answers into the fields `InterruptedPublicationObservations` carries. */
export function buildFacts(parts) {
  const { legA = {}, resumedRegistration = {}, legB = {}, counts = {}, ack = {}, notResumed = {}, resume = {} } = parts;
  const t = (value) => value === true;
  return {
    identity_gated: t(parts.identityGated),
    provider_approved: t(parts.providerApproved),
    adapter_exercised: t(parts.adapterExercised),
    kill_after_published_local_landed: t(legA.landed),
    registration_resumed_after_restart: t(resumedRegistration.resumed),
    kill_after_registration_landed: t(legB.landed),
    counts_read_after_every_restart: t(counts.read),
    one_record_after_every_restart: t(counts.oneRecord),
    one_local_copy_after_every_restart: t(counts.oneCopy),
    one_uploaded_object_after_resume: t(counts.oneObjectAfterResume),
    upload_resumed_with_confirmation: t(resume.resumed) && t(resume.confirmed),
    repeated_request_acknowledged: t(ack.acknowledged),
    interruption_rendered_uncertain: t(parts.uncertain),
    multiple_records: t(counts.multipleRecords),
    multiple_uploaded_objects: t(counts.multipleObjects),
    multiple_local_copies: t(counts.multipleCopies),
    false_completion: t(parts.falseCompletion),
    repeated_request_created_record: t(ack.createdRecord),
    registration_not_resumed: t(notResumed.notResumed),
  };
}

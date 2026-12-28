// Pure classifiers for the VP-S25 scenario (vp-s25-scenario.mjs): provider
// unavailable, a non-retryable refusal, then device relocation with a pending
// upload. No I/O. Each classifier answers only for the inputs it was given: an
// unread input (`null`) is neither a proof nor a contradiction, and a
// contradiction is computed from its own inputs, so a missing sibling reading
// never hides a demonstrated one (#362). `buildFacts` folds the answers into
// the fields `ProviderFailureObservations` (tools/evidence-validator) carries;
// that function is the only place a result is decided.

/** The closed availability vocabulary of the Publications table (HAP-001-R27). */
export const AVAILABILITY_VOCABULARY = Object.freeze(['local', 'remote-only', 'unknown']);

/** The app's fixed sentences for a failed provider state (renderer/src/publicationAdvice.ts). */
export const FAILED_SENTENCE = 'Proton Drive refused this file. Retrying will not help until that changes.';
export const LOCATOR_BROKEN_SENTENCE =
  'The file is gone from this device and from Proton Drive, so it can no longer be uploaded or downloaded.';

const SENTENCE_FOR_REASON = { 'provider-failed': FAILED_SENTENCE, 'locator-broken': LOCATOR_BROKEN_SENTENCE };
const OTHER_DEVICE = /\b(?:other|another|different|second)\s+(?:device|computer|machine|laptop|phone)s?\b/iu;
const NOT_READ = Object.freeze({ read: false, state: null, provider: null, availability: null });

/**
 * The Publications row of one record, found by its Catalog identity (the
 * asset root id and the first eight characters of the publication hex), never
 * by its name; the row's own cells are what is compared. `rows` are the
 * table's cells in column order: names, state, provider state, reference,
 * catalog id, availability.
 */
export function entryRead(rows, record) {
  if (!Array.isArray(rows) || record === null || record === undefined) return NOT_READ;
  const id = `${record.assetRootId}/${String(record.publicationId).slice(0, 8)}`;
  const cells = rows.find((candidate) => Array.isArray(candidate) && candidate[4] === id);
  if (cells === undefined) return NOT_READ;
  return { read: true, state: cells[1] ?? null, provider: cells[2] ?? null, availability: cells[5] ?? null };
}

/**
 * The offline step: every entry registered, local and unavailable, with
 * `blocked`, `renderedFailed` and `falseCompletion` as contradictions each
 * found on any one entry that was read.
 */
export function evaluateOffline(entries) {
  const all = (predicate) => entries.length > 0 && entries.every((entry) => entry.read && predicate(entry));
  const any = (predicate) => entries.some((entry) => entry.read && predicate(entry));
  return {
    published: all((entry) => entry.state === 'registered'),
    availabilityLocal: all((entry) => entry.availability === 'local'),
    unavailableRendered: all((entry) => entry.provider === 'unavailable'),
    blocked: any((entry) => entry.state !== 'registered' && entry.state !== 'provider-synced'),
    renderedFailed: any((entry) => entry.provider === 'failed'),
    falseCompletion: any((entry) => entry.provider === 'synced' || entry.state === 'provider-synced'),
  };
}

/** The button label the product renders for a retry (renderer PublicationList). */
export const RETRY_LABEL = 'Retry upload';
const DISABLED_SUFFIX = ' (disabled)';

/**
 * Label contract between the scenario's "Publication actions" page script and
 * this module: a button's `text` is its visible label, and the script appends
 * ` (disabled)` to the label of a button that is disabled (a busy panel).
 * A disabled button is still offered, so the suffix is stripped here and the
 * label is compared on its own.
 */
export function buttonLabel(text) {
  const label = typeof text === 'string' ? text : '';
  return label.endsWith(DISABLED_SUFFIX) ? label.slice(0, -DISABLED_SUFFIX.length) : label;
}

/**
 * The refusal on the second entry: its row says `failed`, its Catalog
 * provider-state line carries a reason, and the surface says the app's fixed
 * sentence for that reason. `actions` are the "Publication actions" list
 * items (`{ text, sentence, buttons }`, button labels as `buttonLabel`
 * reads them); an unread list shows neither the presence nor the absence of
 * a Retry button. A Retry button that is present but disabled is offered
 * (`retryable`). `offersRetry` is the Retry button on its own, whatever the
 * row says, and `refused` the row read `failed`, for the fold's later
 * snapshots. `read` says both the row and the list were read.
 */
export function evaluateRefusal({ entry, catalogReason, actions, entryName }) {
  const failed = entry.read && entry.provider === 'failed';
  const item = Array.isArray(actions) ? (actions.find((candidate) => candidate.text === entryName) ?? null) : null;
  const hasRetry = item !== null && Array.isArray(item.buttons) && item.buttons.some((button) => buttonLabel(button) === RETRY_LABEL);
  const expected = typeof catalogReason === 'string' ? SENTENCE_FOR_REASON[catalogReason] : undefined;
  return {
    rendered: failed && item !== null && expected !== undefined && item.sentence === expected,
    notRetryable: failed && item !== null && !hasRetry,
    retryable: failed && hasRetry,
    offersRetry: hasRetry,
    refused: failed,
    falseCompletion: entry.read && entry.provider === 'synced',
    read: entry.read && Array.isArray(actions),
  };
}

/**
 * Folds the refusal readings of every planned snapshot (the first is the
 * refusal itself, the rest are the later snapshots of the same entry). The
 * proof of rendering is the first snapshot's; the proof of "no Retry" needs
 * every snapshot read, because an unread one shows no absence; each
 * contradiction needs only its own snapshot. Once the entry has read
 * `failed`, a Retry offered in any later snapshot is the refused entry
 * offering a retry whatever its row says then (a refusal turned back into
 * `unavailable` with a Retry is still the contradiction).
 */
export function foldRefusals(refusals) {
  const [first] = refusals;
  const refusedAt = refusals.findIndex((item) => item.refused === true);
  return {
    rendered: first?.rendered === true,
    notRetryable: first?.notRetryable === true && refusals.every((item) => item.read && !item.offersRetry),
    retryable: refusals.some((item) => item.retryable) || (refusedAt !== -1 && refusals.slice(refusedAt + 1).some((item) => item.offersRetry)),
    falseCompletion: refusals.some((item) => item.falseCompletion),
  };
}

/**
 * "Not retried silently": over idle windows (no click, no reload that asks
 * the provider) the fake's call count did not grow. `windows` are
 * `{ before, after }` counts; an unread count is `null`. A call in any read
 * window is a demonstrated retry whatever else was read; silence needs every
 * planned window (`expected`) read and a positive control (the calls log was
 * read and held calls).
 */
export function evaluateSilence({ windows, controlRead, expected = 1 }) {
  const counted = (window) => Number.isInteger(window.before) && Number.isInteger(window.after);
  const silentRetry = windows.some((window) => counted(window) && window.after > window.before);
  const silent = !silentRetry && controlRead === true && windows.length >= expected && windows.every(counted);
  return { silent, silentRetry };
}

/**
 * The relocated artifact: `unknown` until re-verified is the proof, `local`
 * after the bytes left the device asset path is the contradiction (HAP-001-R27
 * and R29). One stale reading is a hit; the proof needs every reading.
 */
export function evaluateRelocation(entries) {
  const read = entries.length > 0 && entries.every((entry) => entry.read);
  return {
    read,
    uncertain: read && entries.every((entry) => entry.availability === 'unknown'),
    staleLocal: entries.some((entry) => entry.read && entry.availability === 'local'),
  };
}

/**
 * The calls log as `{ command, argv }` (never the environment each record
 * also carries); `null` when the log was not read or a line is not a call.
 */
export function callsSummary(lines) {
  if (!Array.isArray(lines)) return null;
  const summary = [];
  for (const line of lines) {
    if (!Array.isArray(line?.argv)) return null;
    const [first, second] = line.argv;
    summary.push({ command: first === 'filesystem' ? (second ?? null) : (first ?? null), argv: line.argv.map(String) });
  }
  return summary;
}

/**
 * The adapter's confirmation observation: after `after` calls, an upload of
 * this publication's copy followed by a listing, and the remote object at the
 * recorded size.
 */
export function evaluateConfirmation({ calls, after, publicationId, remoteSize, recordSize }) {
  if (!Array.isArray(calls) || !Number.isInteger(remoteSize) || remoteSize !== recordSize) return { observed: false };
  const tail = calls.slice(after);
  const upload = tail.findIndex((call) => call.command === 'upload' && call.argv.some((arg) => arg.endsWith(`/${publicationId}`)));
  const observed = upload !== -1 && tail.slice(upload + 1).some((call) => call.command === 'list');
  return { observed };
}

/** Settled Candidates states that mean the local publication or its registration did not proceed. */
const BLOCKING_SETTLED = new Set(['registration-pending', 'integrity-mismatch', 'duplicate-publication', 'outbox-escape', 'outbox-linked', 'refused']);

/**
 * The offline publications as their own Candidates cells settled
 * (`<state> <8 hex>`, `null` when unread), before any Catalog record is
 * needed: a `registration-pending` entry has no record, so this is the only
 * reading of that failure. `blocked` and `falseCompletion` are hits from the
 * cells that were read; `published-local` is intermediate and proves nothing.
 */
export function evaluatePublishCells(cells) {
  const states = Array.isArray(cells) ? cells.filter((cell) => typeof cell === 'string').map((cell) => cell.split(' ')[0]) : [];
  return {
    blocked: states.some((state) => BLOCKING_SETTLED.has(state)),
    falseCompletion: states.includes('provider-synced'),
  };
}

/**
 * A completion without the adapter's confirmation: the entry reads `synced`
 * while the calls log, read and holding calls up to the baseline `after`,
 * shows no upload of this publication followed by a listing after it. Every
 * input must be read; an unread one never demonstrates the absence.
 */
export function evaluateUnconfirmedCompletion({ entry, calls, after, publicationId }) {
  if (!entry?.read || entry.provider !== 'synced') return false;
  if (!Array.isArray(calls) || !Number.isInteger(after) || after < 1 || calls.length < after) return false;
  if (typeof publicationId !== 'string' || publicationId === '') return false;
  const tail = calls.slice(after);
  const upload = tail.findIndex((call) => call.command === 'upload' && call.argv.some((arg) => arg.endsWith(`/${publicationId}`)));
  return upload === -1 || !tail.slice(upload + 1).some((call) => call.command === 'list');
}

/**
 * Every availability cell of every snapshot is in the closed vocabulary and
 * no surface text names another device. `shown` is a hit from what was read;
 * `read` needs every planned snapshot (`expected`), each with at least
 * `minRows` rows (an empty table is not a read of a vocabulary that should be
 * on show), and the texts.
 */
export function evaluateVocabulary({ snapshots, texts, expected = 1, minRows = 1 }) {
  const strayCell = snapshots.some((rows) => Array.isArray(rows) && rows.some((cells) => !AVAILABILITY_VOCABULARY.includes(cells[5])));
  const named = Array.isArray(texts) && texts.some((text) => typeof text === 'string' && OTHER_DEVICE.test(text));
  return {
    read: snapshots.length >= expected && snapshots.every((rows) => Array.isArray(rows) && rows.length >= minRows) && Array.isArray(texts) && texts.every((text) => typeof text === 'string'),
    shown: strayCell || named,
  };
}

/** The latest `provider-state` line per publication, `{ state, reason }`; `null` for an unread Catalog. */
export function providerStateRecords(lines) {
  if (!Array.isArray(lines)) return null;
  const latest = {};
  for (const line of lines) {
    if (line.event === 'provider-state') latest[line.publicationId] = { state: line.state, reason: line.reason ?? null };
  }
  return latest;
}

/** Folds the classifiers' answers into the fields `ProviderFailureObservations` carries. */
export function buildFacts(parts) {
  const { offline = {}, refusal = {}, silence = {}, relocation = {}, resume = {}, confirmation = {}, vocabulary = {} } = parts;
  const t = (value) => value === true;
  return {
    identity_gated: t(parts.identityGated),
    provider_approved: t(parts.providerApproved),
    adapter_exercised: t(parts.adapterExercised),
    offline_published: t(offline.published),
    offline_availability_local: t(offline.availabilityLocal),
    offline_unavailable_rendered: t(offline.unavailableRendered),
    refusal_rendered: t(refusal.rendered),
    refusal_not_retryable: t(refusal.notRetryable),
    not_retried_silently: t(silence.silent),
    relocation_read: t(relocation.read),
    relocation_rendered_uncertain: t(relocation.uncertain),
    // No product surface changes a device asset path: a moved directory is
    // not that proof, so it never becomes true here.
    device_path_changed_through_product: false,
    upload_resumed: t(resume.resumed),
    confirmation_observed: t(confirmation.observed),
    availability_vocabulary_read: t(vocabulary.read),
    offline_publication_blocked: t(offline.blocked),
    offline_rendered_failed: t(offline.renderedFailed),
    false_completion: t(offline.falseCompletion) || t(refusal.falseCompletion) || t(resume.falseCompletion),
    refused_retryable: t(refusal.retryable),
    silent_retry: t(silence.silentRetry),
    stale_local_after_relocation: t(relocation.staleLocal),
    other_device_availability_shown: t(vocabulary.shown),
  };
}

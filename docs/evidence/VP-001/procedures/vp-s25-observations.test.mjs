// `node --test` coverage for `vp-s25-observations.mjs`: the pure classifiers
// the VP-S25 scenario folds into `ProviderFailureObservations`. Each
// contradiction is computed from its own inputs; an unread input is `null`
// and never becomes a positive or a negative reading.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  AVAILABILITY_VOCABULARY,
  FAILED_SENTENCE,
  LOCATOR_BROKEN_SENTENCE,
  buildFacts,
  callsSummary,
  entryRead,
  evaluateConfirmation,
  evaluatePublishCells,
  evaluateUnconfirmedCompletion,
  evaluateOffline,
  evaluateRefusal,
  evaluateRelocation,
  foldRefusals,
  evaluateSilence,
  evaluateVocabulary,
  providerStateRecords,
} from './vp-s25-observations.mjs';

const PUB_A = 'a'.repeat(64);
const PUB_B = 'b'.repeat(64);
const recordA = { assetRootId: 'main', publicationId: PUB_A, size: 40, digest: { hex: '1'.repeat(64) } };
const recordB = { assetRootId: 'main', publicationId: PUB_B, size: 41, digest: { hex: '2'.repeat(64) } };
const idA = 'main/aaaaaaaa';
const idB = 'main/bbbbbbbb';

// A Publications table row: names, state, provider state, reference, catalog id, availability.
const row = (id, state, provider, availability) => [`${id}.pdf`, state, provider, 'locator', id, availability];

test('entryRead selects a row by its Catalog identity, never by its name', () => {
  const rows = [row(idB, 'registered', 'unavailable', 'local'), row(idA, 'registered', 'failed', 'unknown')];
  const read = entryRead(rows, recordA);
  assert.deepEqual(read, { read: true, state: 'registered', provider: 'failed', availability: 'unknown' });
  assert.equal(entryRead(rows, { ...recordA, publicationId: 'c'.repeat(64) }).read, false);
  assert.equal(entryRead(null, recordA).read, false, 'an unread table is not an absent row');
  assert.equal(entryRead(rows, null).read, false, 'an unknown record is not a row');
});

test('an offline snapshot is published, local and unavailable only when every entry was read so', () => {
  const rows = [row(idA, 'registered', 'unavailable', 'local'), row(idB, 'registered', 'unavailable', 'local')];
  const good = evaluateOffline([entryRead(rows, recordA), entryRead(rows, recordB)]);
  assert.deepEqual(good, {
    published: true,
    availabilityLocal: true,
    unavailableRendered: true,
    blocked: false,
    renderedFailed: false,
    falseCompletion: false,
  });
});

test('an unread entry proves nothing offline and contradicts nothing', () => {
  const rows = [row(idA, 'registered', 'unavailable', 'local')];
  const result = evaluateOffline([entryRead(rows, recordA), entryRead(rows, recordB)]);
  assert.equal(result.published, false);
  assert.equal(result.availabilityLocal, false);
  assert.equal(result.unavailableRendered, false);
  assert.equal(result.blocked, false);
  assert.equal(result.renderedFailed, false);
  assert.equal(evaluateOffline([entryRead(null, recordA)]).published, false);
});

test('each offline contradiction survives a missing sibling reading', () => {
  const blocked = evaluateOffline([entryRead([row(idA, 'registration-pending', 'unavailable', 'local')], recordA), entryRead(null, recordB)]);
  assert.equal(blocked.blocked, true);
  const failed = evaluateOffline([entryRead([row(idA, 'registered', 'failed', 'local')], recordA), entryRead(null, recordB)]);
  assert.equal(failed.renderedFailed, true);
  const synced = evaluateOffline([entryRead([row(idA, 'provider-synced', 'synced', 'local')], recordA), entryRead(null, recordB)]);
  assert.equal(synced.falseCompletion, true);
  const syncedProviderOnly = evaluateOffline([entryRead([row(idA, 'registered', 'synced', 'local')], recordA)]);
  assert.equal(syncedProviderOnly.falseCompletion, true);
});

const refusalSurface = (buttons = []) => [{ text: 'second.pdf', sentence: LOCATOR_BROKEN_SENTENCE, buttons }];

test('a refusal is rendered when the row, the Catalog reason and the fixed sentence agree', () => {
  const b = entryRead([row(idB, 'registered', 'failed', 'local')], recordB);
  const result = evaluateRefusal({ entry: b, catalogReason: 'locator-broken', actions: refusalSurface(), entryName: 'second.pdf' });
  assert.deepEqual(result, { rendered: true, notRetryable: true, retryable: false, offersRetry: false, refused: true, falseCompletion: false, read: true });
});

test('the refusal needs its own reason, its own sentence and a read action list', () => {
  const b = entryRead([row(idB, 'registered', 'failed', 'local')], recordB);
  assert.equal(evaluateRefusal({ entry: b, catalogReason: null, actions: refusalSurface(), entryName: 'second.pdf' }).rendered, false);
  assert.equal(evaluateRefusal({ entry: b, catalogReason: 'provider-failed', actions: refusalSurface(), entryName: 'second.pdf' }).rendered, false, 'the sentence of another reason');
  const generic = [{ text: 'second.pdf', sentence: FAILED_SENTENCE, buttons: [] }];
  assert.equal(evaluateRefusal({ entry: b, catalogReason: 'provider-failed', actions: generic, entryName: 'second.pdf' }).rendered, true);
  assert.equal(evaluateRefusal({ entry: b, catalogReason: 'something-else', actions: generic, entryName: 'second.pdf' }).rendered, false);
  const wrongSentence = [{ text: 'second.pdf', sentence: 'Not uploaded yet.', buttons: [] }];
  assert.equal(evaluateRefusal({ entry: b, catalogReason: 'locator-broken', actions: wrongSentence, entryName: 'second.pdf' }).rendered, false);
  const unread = evaluateRefusal({ entry: b, catalogReason: 'locator-broken', actions: null, entryName: 'second.pdf' });
  assert.equal(unread.rendered, false);
  assert.equal(unread.notRetryable, false, 'an unread action list does not show the absence of Retry');
  assert.equal(unread.retryable, false);
  assert.equal(FAILED_SENTENCE.includes('refused'), true);
});

test('Retry upload offered for the failed entry is a contradiction, found without the sentence', () => {
  const b = entryRead([row(idB, 'registered', 'failed', 'local')], recordB);
  const result = evaluateRefusal({ entry: b, catalogReason: null, actions: refusalSurface(['Retry upload']), entryName: 'second.pdf' });
  assert.equal(result.retryable, true);
  assert.equal(result.notRetryable, false);
});

test('a Retry button the page marked disabled is still offered: the label contract is `<label> (disabled)`', () => {
  const b = entryRead([row(idB, 'registered', 'failed', 'local')], recordB);
  const disabled = evaluateRefusal({ entry: b, catalogReason: 'locator-broken', actions: refusalSurface(['Retry upload (disabled)']), entryName: 'second.pdf' });
  assert.equal(disabled.retryable, true, 'a busy panel does not hide the contradiction');
  assert.equal(disabled.notRetryable, false);
  const other = evaluateRefusal({ entry: b, catalogReason: 'locator-broken', actions: refusalSurface(['Dismiss (disabled)', 'Retry uploads']), entryName: 'second.pdf' });
  assert.equal(other.retryable, false, 'only the Retry upload label counts');
  assert.equal(other.notRetryable, true);
});

test('foldRefusals: the proof needs every planned snapshot read, each contradiction needs only its own', () => {
  const b = entryRead([row(idB, 'registered', 'failed', 'local')], recordB);
  const unreadB = entryRead(null, recordB);
  const good = evaluateRefusal({ entry: b, catalogReason: 'locator-broken', actions: refusalSurface(), entryName: 'second.pdf' });
  const unread = evaluateRefusal({ entry: unreadB, catalogReason: 'locator-broken', actions: null, entryName: 'second.pdf' });
  assert.deepEqual(foldRefusals([good, good, good]), { rendered: true, notRetryable: true, retryable: false, falseCompletion: false });
  const partial = foldRefusals([good, good, unread]);
  assert.equal(partial.notRetryable, false, 'an unread later snapshot is not a read absence of Retry');
  assert.equal(partial.rendered, true);
  const retry = evaluateRefusal({ entry: b, catalogReason: 'locator-broken', actions: refusalSurface(['Retry upload (disabled)']), entryName: 'second.pdf' });
  assert.equal(foldRefusals([good, unread, retry]).retryable, true, 'a contradiction survives an unread sibling');
  const synced = evaluateRefusal({ entry: entryRead([row(idB, 'provider-synced', 'synced', 'local')], recordB), catalogReason: 'locator-broken', actions: null, entryName: 'second.pdf' });
  assert.equal(foldRefusals([good, good, synced]).falseCompletion, true, 'a refused entry synced in the last snapshot');
  assert.deepEqual(foldRefusals([]), { rendered: false, notRetryable: false, retryable: false, falseCompletion: false });
});

test('an unread refusal row proves nothing, and a synced refused entry is a false completion', () => {
  const none = evaluateRefusal({ entry: entryRead(null, recordB), catalogReason: 'locator-broken', actions: refusalSurface(), entryName: 'second.pdf' });
  assert.equal(none.rendered, false);
  assert.equal(none.falseCompletion, false);
  const synced = evaluateRefusal({ entry: entryRead([row(idB, 'provider-synced', 'synced', 'local')], recordB), catalogReason: null, actions: null, entryName: 'second.pdf' });
  assert.equal(synced.falseCompletion, true);
});

test('silence is proven only by read windows with a positive control, and a call in a window is a hit without one', () => {
  const quiet = [{ before: 4, after: 4 }, { before: 4, after: 4 }];
  assert.deepEqual(evaluateSilence({ windows: quiet, controlRead: true }), { silent: true, silentRetry: false });
  assert.deepEqual(evaluateSilence({ windows: quiet, controlRead: false }), { silent: false, silentRetry: false });
  assert.deepEqual(evaluateSilence({ windows: [{ before: 4, after: null }], controlRead: true }), { silent: false, silentRetry: false });
  assert.deepEqual(evaluateSilence({ windows: [], controlRead: true }), { silent: false, silentRetry: false });
  const hit = evaluateSilence({ windows: [{ before: 4, after: 4 }, { before: 4, after: 5 }], controlRead: false });
  assert.deepEqual(hit, { silent: false, silentRetry: true });
});

test('silence and the vocabulary need every window and snapshot the procedure planned, not just the ones taken', () => {
  const windows = [{ before: 2, after: 2 }];
  assert.deepEqual(evaluateSilence({ windows, controlRead: true, expected: 2 }), { silent: false, silentRetry: false });
  assert.deepEqual(evaluateSilence({ windows, controlRead: true, expected: 1 }), { silent: true, silentRetry: false });
  const hit = evaluateSilence({ windows: [{ before: 2, after: 3 }], controlRead: true, expected: 4 });
  assert.equal(hit.silentRetry, true, 'a call in a window is a hit even when later windows never ran');
  const snapshots = [[row(idA, 'registered', 'unavailable', 'local')]];
  assert.deepEqual(evaluateVocabulary({ snapshots, texts: [], expected: 2 }), { read: false, shown: false });
  assert.deepEqual(evaluateVocabulary({ snapshots, texts: [], expected: 1 }), { read: true, shown: false });
  const stray = evaluateVocabulary({ snapshots: [[row(idA, 'registered', 'unavailable', 'phone')]], texts: [], expected: 3 });
  assert.equal(stray.shown, true, 'a stray token is a hit whatever else was never read');
});

test('a snapshot without rows is not a read of the vocabulary when rows were expected', () => {
  const full = [row(idA, 'registered', 'unavailable', 'local'), row(idB, 'registered', 'unavailable', 'local')];
  assert.deepEqual(evaluateVocabulary({ snapshots: [full, []], texts: [], minRows: 2 }), { read: false, shown: false });
  assert.deepEqual(evaluateVocabulary({ snapshots: [full, full], texts: [], minRows: 2 }), { read: true, shown: false });
  assert.deepEqual(evaluateVocabulary({ snapshots: [[], []], texts: [] }), { read: false, shown: false }, 'rows are expected by default');
  const stray = evaluateVocabulary({ snapshots: [[row(idA, 'registered', 'unavailable', 'phone')], []], texts: [], minRows: 2 });
  assert.deepEqual(stray, { read: false, shown: true });
});

test('an unread surface text leaves the vocabulary unread', () => {
  const snapshots = [[row(idA, 'registered', 'unavailable', 'local')]];
  assert.deepEqual(evaluateVocabulary({ snapshots, texts: [null] }), { read: false, shown: false });
});

test('relocation: unknown is the proof, local is the contradiction, and unread is neither', () => {
  const reads = (availability) => [entryRead([row(idA, 'registered', 'unavailable', availability)], recordA)];
  assert.deepEqual(evaluateRelocation(reads('unknown')), { read: true, uncertain: true, staleLocal: false });
  assert.deepEqual(evaluateRelocation(reads('local')), { read: true, uncertain: false, staleLocal: true });
  assert.deepEqual(evaluateRelocation([entryRead(null, recordA)]), { read: false, uncertain: false, staleLocal: false });
  const mixed = evaluateRelocation([...reads('unknown'), ...reads('local')]);
  assert.deepEqual(mixed, { read: true, uncertain: false, staleLocal: true });
  const partial = evaluateRelocation([...reads('unknown'), entryRead(null, recordA)]);
  assert.deepEqual(partial, { read: false, uncertain: false, staleLocal: false });
  assert.deepEqual(evaluateRelocation([]), { read: false, uncertain: false, staleLocal: false });
});

test('the adapter confirmation is an upload of the entry followed by a listing, and the remote object at the recorded size', () => {
  const calls = callsSummary([
    { argv: ['filesystem', 'list', '/my-files/Omnifrons', '--json'] },
    { argv: ['filesystem', 'upload', `/data/asset-roots/main/${PUB_A}`, '/my-files/Omnifrons/main', '-f', 'create-new-revision', '--json'] },
    { argv: ['filesystem', 'list', '/my-files/Omnifrons/main', '--json'] },
  ]);
  assert.deepEqual(calls.map((call) => call.command), ['list', 'upload', 'list']);
  assert.deepEqual(evaluateConfirmation({ calls, after: 0, publicationId: PUB_A, remoteSize: 40, recordSize: 40 }), { observed: true });
  assert.deepEqual(evaluateConfirmation({ calls, after: 0, publicationId: PUB_A, remoteSize: 39, recordSize: 40 }), { observed: false });
  assert.deepEqual(evaluateConfirmation({ calls, after: 0, publicationId: PUB_A, remoteSize: null, recordSize: 40 }), { observed: false });
  assert.deepEqual(evaluateConfirmation({ calls, after: 3, publicationId: PUB_A, remoteSize: 40, recordSize: 40 }), { observed: false });
  assert.deepEqual(evaluateConfirmation({ calls: null, after: 0, publicationId: PUB_A, remoteSize: 40, recordSize: 40 }), { observed: false });
  const noListing = callsSummary([{ argv: ['filesystem', 'upload', `/x/${PUB_A}`, '/my-files/Omnifrons/main', '--json'] }]);
  assert.deepEqual(evaluateConfirmation({ calls: noListing, after: 0, publicationId: PUB_A, remoteSize: 40, recordSize: 40 }), { observed: false });
});

test('callsSummary keeps the command and never the environment, and a malformed line is an unread log', () => {
  const summary = callsSummary([{ argv: ['filesystem', 'trash', '/my-files/x'], env: { PROTON_DRIVE_CACHE_DIR: '/c' } }]);
  assert.deepEqual(Object.keys(summary[0]).sort(), ['argv', 'command']);
  assert.equal(callsSummary(null), null);
  assert.equal(callsSummary([{ nothing: true }]), null);
  assert.deepEqual(callsSummary([]), []);
});

test('the vocabulary is closed and an unknown cell or another device is a contradiction', () => {
  assert.deepEqual([...AVAILABILITY_VOCABULARY].sort(), ['local', 'remote-only', 'unknown']);
  const ok = evaluateVocabulary({ snapshots: [[row(idA, 'registered', 'unavailable', 'local')], [row(idA, 'registered', 'synced', 'unknown')]], texts: ['plain'] });
  assert.deepEqual(ok, { read: true, shown: false });
  const stray = evaluateVocabulary({ snapshots: [[row(idA, 'registered', 'unavailable', 'on laptop')]], texts: [] });
  assert.equal(stray.shown, true);
  const named = evaluateVocabulary({ snapshots: [[row(idA, 'registered', 'unavailable', 'local')]], texts: ['Available on another device'] });
  assert.equal(named.shown, true);
  const unread = evaluateVocabulary({ snapshots: [[row(idA, 'registered', 'unavailable', 'local')], null], texts: [] });
  assert.deepEqual(unread, { read: false, shown: false });
  const strayWithUnread = evaluateVocabulary({ snapshots: [[row(idA, 'registered', 'unavailable', 'phone')], null], texts: [] });
  assert.deepEqual(strayWithUnread, { read: false, shown: true });
  assert.deepEqual(evaluateVocabulary({ snapshots: [], texts: [] }), { read: false, shown: false });
});

test('providerStateRecords keeps the latest provider-state line per publication and no more', () => {
  const lines = [
    { event: 'record', record: recordA },
    { event: 'provider-state', publicationId: PUB_A, state: 'unavailable', reason: null },
    { event: 'provider-state', publicationId: PUB_B, state: 'unavailable', reason: null },
    { event: 'provider-state', publicationId: PUB_B, state: 'failed', reason: 'locator-broken' },
  ];
  assert.deepEqual(providerStateRecords(lines)[PUB_B], { state: 'failed', reason: 'locator-broken' });
  assert.deepEqual(providerStateRecords(lines)[PUB_A], { state: 'unavailable', reason: null });
  assert.equal(providerStateRecords(null), null);
});

test('buildFacts folds only what was proven, every contradiction on its own', () => {
  const nothing = buildFacts({});
  for (const [key, value] of Object.entries(nothing)) assert.equal(value, false, key);
  const facts = buildFacts({
    identityGated: true,
    relocation: { staleLocal: true },
    silence: { silentRetry: true },
    refusal: { retryable: true },
  });
  assert.equal(facts.identity_gated, true);
  assert.equal(facts.stale_local_after_relocation, true);
  assert.equal(facts.silent_retry, true);
  assert.equal(facts.refused_retryable, true);
  assert.equal(facts.device_path_changed_through_product, false, 'a moved directory is not a product surface');
  assert.equal(facts.upload_resumed, false);
});

test('a publication that settles failing is a demonstrated blocked publication, read from its own cell', () => {
  assert.deepEqual(evaluatePublishCells(['registered 31794297', 'registration-pending 6c5183c1']), { blocked: true, falseCompletion: false });
  assert.deepEqual(evaluatePublishCells(['refused 31794297', null]), { blocked: true, falseCompletion: false });
  assert.deepEqual(evaluatePublishCells(['provider-synced 31794297', 'registered 6c5183c1']), { blocked: false, falseCompletion: true });
  assert.deepEqual(evaluatePublishCells(['registered 31794297', 'registered 6c5183c1']), { blocked: false, falseCompletion: false });
  // An unread or intermediate cell proves nothing either way.
  assert.deepEqual(evaluatePublishCells([null, 'published-local 6c5183c1']), { blocked: false, falseCompletion: false });
  assert.deepEqual(evaluatePublishCells(null), { blocked: false, falseCompletion: false });
});

test('a resumed entry that reads synced with no upload and listing after the retry is a false completion', () => {
  const entry = { read: true, state: 'registered', provider: 'synced', availability: 'local' };
  const earlier = [
    { command: 'list', argv: [] },
    { command: 'upload', argv: [`/x/${PUB_A}`] },
  ];
  assert.equal(evaluateUnconfirmedCompletion({ entry, calls: earlier, after: 2, publicationId: PUB_A }), true);
  const confirmed = [...earlier, { command: 'upload', argv: [`/x/${PUB_A}`] }, { command: 'list', argv: [] }];
  assert.equal(evaluateUnconfirmedCompletion({ entry, calls: confirmed, after: 2, publicationId: PUB_A }), false);
  // Unread inputs never demonstrate the absence.
  assert.equal(evaluateUnconfirmedCompletion({ entry, calls: null, after: 2, publicationId: PUB_A }), false);
  assert.equal(evaluateUnconfirmedCompletion({ entry, calls: earlier, after: null, publicationId: PUB_A }), false);
  assert.equal(evaluateUnconfirmedCompletion({ entry, calls: earlier, after: 2, publicationId: '' }), false);
  assert.equal(evaluateUnconfirmedCompletion({ entry, calls: [], after: 0, publicationId: PUB_A }), false);
  assert.equal(evaluateUnconfirmedCompletion({ entry: { read: false }, calls: earlier, after: 2, publicationId: PUB_A }), false);
  assert.equal(evaluateUnconfirmedCompletion({ entry: { ...entry, provider: 'unavailable' }, calls: earlier, after: 2, publicationId: PUB_A }), false);
});

test('foldRefusals: a refused entry that later changes state and offers Retry is still a refused entry offering a retry', () => {
  const failed = entryRead([row(idB, 'registered', 'failed', 'local')], recordB);
  const unavailable = entryRead([row(idB, 'registered', 'unavailable', 'local')], recordB);
  const refusal = evaluateRefusal({ entry: failed, catalogReason: 'locator-broken', actions: refusalSurface(), entryName: 'second.pdf' });
  const later = evaluateRefusal({ entry: unavailable, catalogReason: 'locator-broken', actions: refusalSurface(['Retry upload']), entryName: 'second.pdf' });
  const folded = foldRefusals([refusal, refusal, later]);
  assert.equal(folded.retryable, true, 'the Retry offered after the refusal is the contradiction');
  assert.equal(folded.notRetryable, false, 'and never a proof of no Retry');
  // Without a read refusal before it, a Retry on an entry that never read `failed` demonstrates nothing.
  const unreadFirst = evaluateRefusal({ entry: entryRead(null, recordB), catalogReason: 'locator-broken', actions: null, entryName: 'second.pdf' });
  assert.equal(foldRefusals([unreadFirst, later]).retryable, false);
  assert.equal(foldRefusals([later, refusal]).retryable, false, 'a Retry before the refusal is not after it');
  // A `failed` row whose action list was unread still marks the refusal for the later snapshots.
  const failedUnreadList = evaluateRefusal({ entry: failed, catalogReason: 'locator-broken', actions: null, entryName: 'second.pdf' });
  assert.equal(foldRefusals([failedUnreadList, later]).retryable, true);
});

// `node --test` coverage for `vp-s24-observations.mjs`: the pure classifiers
// the VP-S24 scenario folds into `InterruptedPublicationObservations`. Each
// contradiction is computed from its own inputs; an unread input is `null`
// and never becomes a positive or a negative reading, and an all-read
// conjunction only gates a proof, never a contradiction.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { entryRead } from './vp-s25-observations.mjs';

import {
  buildFacts,
  evaluateAcknowledgement,
  evaluateCounts,
  evaluateFalseCompletion,
  evaluateInterruptionAfterRegistration,
  evaluateInterruptionAtPublishedLocal,
  evaluateNotResumed,
  evaluateResume,
  evaluateResumedRegistration,
  evaluateUncertainRendering,
  journalSteps,
  publicationIdFor,
  publicationRowRead,
} from './vp-s24-observations.mjs';

const PUB = 'a'.repeat(64);
const OTHER = 'b'.repeat(64);
const SHA = '1'.repeat(64);
const step = (name, outcome = 'ok', reason = null) => ({ event: 'step', publicationId: PUB, step: name, outcome, reason });
const approved = { event: 'approved', publicationId: PUB, sha256: SHA, assetRootId: 'main' };

const entryOf = (state, provider, availability) => ({ read: true, state, provider, availability });
const NOT_READ = { read: false, state: null, provider: null, availability: null };

const reading = (label, overrides = {}) => ({ label, restart: true, resumed: false, records: 1, copies: 1, objects: 0, objectsTotal: 0, ...overrides });

test('journalSteps reads one publication`s steps and publicationIdFor its approval, both null on an unread journal', () => {
  const lines = [approved, step('published-local'), { event: 'step', publicationId: OTHER, step: 'registered', outcome: 'ok' }, step('registered', 'ok', 'resumed-after-restart')];
  assert.deepEqual(journalSteps(lines, PUB), [
    { step: 'published-local', outcome: 'ok', reason: null },
    { step: 'registered', outcome: 'ok', reason: 'resumed-after-restart' },
  ]);
  assert.equal(publicationIdFor(lines, SHA), PUB);
  assert.equal(publicationIdFor(lines, '2'.repeat(64)), null);
  assert.equal(journalSteps(null, PUB), null, 'an unread journal is not an empty one');
  assert.equal(journalSteps(lines, null), null);
  assert.equal(publicationIdFor(null, SHA), null);
});

test('the kill at published-local lands only with the app gone, the step journaled, no registration and one local copy', () => {
  const steps = [step('published-local'), step('registration-pending', 'failed', 'catalog-write-failed')].map(({ step: name, outcome, reason }) => ({ step: name, outcome, reason }));
  assert.deepEqual(evaluateInterruptionAtPublishedLocal({ killed: true, steps, records: 0, copies: 1 }), { landed: true });
  for (const broken of [
    { killed: false, steps, records: 0, copies: 1 },
    { killed: true, steps: null, records: 0, copies: 1 },
    { killed: true, steps: [], records: 0, copies: 1 },
    { killed: true, steps: [...steps, { step: 'registered', outcome: 'ok', reason: null }], records: 0, copies: 1 },
    { killed: true, steps, records: 1, copies: 1 },
    { killed: true, steps, records: null, copies: 1 },
    { killed: true, steps, records: 0, copies: 0 },
    { killed: true, steps, records: 0, copies: null },
  ]) {
    assert.deepEqual(evaluateInterruptionAtPublishedLocal(broken), { landed: false });
  }
});

test('the restart registered the publication from published-local only when the journal says so and one record exists', () => {
  const steps = [{ step: 'published-local', outcome: 'ok', reason: null }, { step: 'registered', outcome: 'ok', reason: 'resumed-after-restart' }];
  assert.deepEqual(evaluateResumedRegistration({ steps, records: 1 }), { resumed: true });
  assert.deepEqual(evaluateResumedRegistration({ steps, records: 0 }), { resumed: false });
  assert.deepEqual(evaluateResumedRegistration({ steps, records: null }), { resumed: false });
  assert.deepEqual(evaluateResumedRegistration({ steps: null, records: 1 }), { resumed: false });
  const direct = [{ step: 'registered', outcome: 'ok', reason: null }];
  assert.deepEqual(evaluateResumedRegistration({ steps: direct, records: 1 }), { resumed: false }, 'a registration that was not a resume is not the proof');
});

test('registration not resumed is a hit from its own readings: no record, published-local only, and the row still registration-pending', () => {
  const steps = [{ step: 'published-local', outcome: 'ok', reason: null }];
  const pending = entryOf('registration-pending', 'pending', 'local');
  assert.deepEqual(evaluateNotResumed({ steps, records: 0, entry: pending }), { notResumed: true });
  assert.deepEqual(evaluateNotResumed({ steps, records: 1, entry: pending }), { notResumed: false });
  assert.deepEqual(evaluateNotResumed({ steps, records: null, entry: pending }), { notResumed: false });
  assert.deepEqual(evaluateNotResumed({ steps, records: 0, entry: NOT_READ }), { notResumed: false }, 'an unread row is not a hit');
  assert.deepEqual(evaluateNotResumed({ steps, records: 0, entry: entryOf('registered', 'pending', 'local') }), { notResumed: false });
  assert.deepEqual(evaluateNotResumed({ steps: null, records: 0, entry: pending }), { notResumed: false });
  assert.deepEqual(evaluateNotResumed({ steps: [...steps, { step: 'registered', outcome: 'ok', reason: null }], records: 0, entry: pending }), { notResumed: false });
});

test('the kill after registration lands with the app gone, the record, no provider-upload step and a call held at the provider', () => {
  const steps = [{ step: 'published-local', outcome: 'ok', reason: null }, { step: 'registered', outcome: 'ok', reason: 'resumed-after-restart' }];
  const base = { killed: true, steps, records: 1, callsBefore: 0, callsAfter: 1 };
  assert.deepEqual(evaluateInterruptionAfterRegistration(base), { landed: true });
  for (const broken of [
    { ...base, killed: false },
    { ...base, steps: null },
    { ...base, steps: steps.slice(0, 1) },
    { ...base, steps: [...steps, { step: 'provider-upload', outcome: 'ok', reason: null }] },
    { ...base, records: 0 },
    { ...base, records: null },
    { ...base, callsAfter: 0 },
    { ...base, callsBefore: null },
    { ...base, callsAfter: null },
  ]) {
    assert.deepEqual(evaluateInterruptionAfterRegistration(broken), { landed: false });
  }
});

test('counts: every proof needs every reading, each contradiction needs only its own', () => {
  const readings = [
    reading('after-first-restart'),
    reading('after-second-restart'),
    reading('after-resume', { restart: false, resumed: true, objects: 1, objectsTotal: 1 }),
    reading('after-third-restart', { resumed: true, objects: 1, objectsTotal: 1 }),
  ];
  assert.deepEqual(evaluateCounts({ readings, expectedRestarts: 3 }), {
    read: true,
    oneRecord: true,
    oneCopy: true,
    oneObjectAfterResume: true,
    multipleRecords: false,
    multipleObjects: false,
    multipleCopies: false,
  });
  // A planned reading that was never taken leaves every proof unproven.
  const short = evaluateCounts({ readings: readings.slice(0, 3), expectedRestarts: 3 });
  assert.equal(short.read, false);
  assert.equal(short.oneRecord, false);
  assert.equal(short.oneCopy, false);
  assert.equal(short.oneObjectAfterResume, false);
  // A complete set of readings that does not show one record, one copy and one object is no proof either.
  const withCopy = (copies) => [reading('a', { copies }), ...readings.slice(1)];
  assert.equal(evaluateCounts({ readings: withCopy(0), expectedRestarts: 3 }).oneCopy, false, 'no local copy is not one local copy');
  assert.equal(evaluateCounts({ readings: [reading('a', { records: 0 }), ...readings.slice(1)], expectedRestarts: 3 }).oneRecord, false);
  // An unread count is neither a proof nor a contradiction.
  const unread = evaluateCounts({ readings: [reading('a', { records: null }), ...readings.slice(1)], expectedRestarts: 3 });
  assert.equal(unread.read, false);
  assert.equal(unread.multipleRecords, false);
});

test('a count above one is a contradiction found without any other reading, and an empty table is not a count of one', () => {
  const lone = (overrides) => evaluateCounts({ readings: [reading('a', overrides)], expectedRestarts: 3 });
  assert.equal(lone({ records: 2 }).multipleRecords, true);
  assert.equal(lone({ copies: 2 }).multipleCopies, true);
  assert.equal(lone({ objects: 2 }).multipleObjects, true);
  assert.equal(lone({ objectsTotal: 2 }).multipleObjects, true, 'a second object of any content counts');
  assert.equal(lone({ records: 0 }).oneRecord, false);
  assert.equal(lone({ records: 0 }).multipleRecords, false);
});

test('one uploaded object after the resume needs exactly one at every resumed reading and at most one before it', () => {
  const unsettled = [reading('a'), reading('b', { restart: false, resumed: true, objects: 0, objectsTotal: 0 })];
  assert.equal(evaluateCounts({ readings: unsettled, expectedRestarts: 1 }).oneObjectAfterResume, false, 'no object after the resume');
  const noResume = [reading('a', { objects: 1, objectsTotal: 1 })];
  assert.equal(evaluateCounts({ readings: noResume, expectedRestarts: 1 }).oneObjectAfterResume, false, 'no reading was taken after the resume');
  const stray = [reading('a'), reading('b', { restart: false, resumed: true, objects: 1, objectsTotal: 2 })];
  assert.equal(evaluateCounts({ readings: stray, expectedRestarts: 1 }).oneObjectAfterResume, false);
});

test('the repeated request is acknowledged by the duplicate banner or transcript line naming the record, with one record before and after', () => {
  const banner = 'duplicate-publication: this publication already exists (publication aaaaaaaa, catalog main/aaaaaaaa)';
  const transcript = ['publication aaaaaaaa: duplicate-publication'];
  const base = { banner, transcript, cell: 'approved', publicationId: PUB, recordsBefore: 1, recordsAfter: 1 };
  assert.deepEqual(evaluateAcknowledgement(base), { acknowledged: true, createdRecord: false });
  assert.equal(evaluateAcknowledgement({ ...base, banner: null }).acknowledged, true, 'the transcript line alone');
  assert.equal(evaluateAcknowledgement({ ...base, transcript: null }).acknowledged, true, 'the banner alone');
  assert.equal(evaluateAcknowledgement({ ...base, banner: null, transcript: null }).acknowledged, false);
  assert.equal(evaluateAcknowledgement({ ...base, banner: 'duplicate-publication: x (publication cccccccc, catalog main/cccccccc)', transcript: [] }).acknowledged, false, 'another publication`s acknowledgement');
  assert.equal(evaluateAcknowledgement({ ...base, recordsAfter: null }).acknowledged, false);
  assert.equal(evaluateAcknowledgement({ ...base, recordsBefore: null }).acknowledged, false);
});

test('a repeated request that registers a new publication is a hit from its own cell or from the count growing', () => {
  const none = { banner: null, transcript: null, publicationId: PUB, recordsBefore: null, recordsAfter: null };
  for (const cell of ['registered cccccccc', 'published-local cccccccc', 'provider-synced cccccccc']) {
    assert.deepEqual(evaluateAcknowledgement({ ...none, cell }), { acknowledged: false, createdRecord: true }, cell);
  }
  assert.equal(evaluateAcknowledgement({ ...none, cell: null, recordsBefore: 1, recordsAfter: 2 }).createdRecord, true);
  assert.equal(evaluateAcknowledgement({ ...none, cell: 'approved', recordsBefore: 1, recordsAfter: 1 }).createdRecord, false);
  assert.equal(evaluateAcknowledgement({ ...none, cell: null }).createdRecord, false, 'nothing read is nothing demonstrated');
  const grew = evaluateAcknowledgement({ banner: 'duplicate-publication: x (publication aaaaaaaa, catalog main/aaaaaaaa)', transcript: [], cell: null, publicationId: PUB, recordsBefore: 1, recordsAfter: 2 });
  assert.equal(grew.acknowledged, false, 'an acknowledgement beside a second record is not an acknowledgement');
});

test('the explicit uncertain rendering is the literal token in a state, provider or availability cell', () => {
  assert.equal(evaluateUncertainRendering([entryOf('registered', 'pending', 'local')]), false);
  assert.equal(evaluateUncertainRendering([entryOf('registered', 'pending', 'unknown')]), false, '`unknown` is the availability vocabulary, not the row`s token');
  assert.equal(evaluateUncertainRendering([NOT_READ, entryOf('uncertain', 'pending', 'local')]), true);
  assert.equal(evaluateUncertainRendering([entryOf('registered', 'uncertain', 'local')]), true);
  assert.equal(evaluateUncertainRendering([entryOf('registered', 'pending', 'uncertain')]), true);
  assert.equal(evaluateUncertainRendering([]), false);
});

const upload = (id) => ({ command: 'upload', argv: ['filesystem', 'upload', `/cache/${id}`, '/my-files/Omnifrons/main'] });
const list = { command: 'list', argv: ['filesystem', 'list', '/my-files/Omnifrons/main'] };
// A pre-retry reading: the row (or Catalog line) and how many calls the log held when it was taken.
const at = (callsLength, entry) => ({ entry, callsLength });
const catalogAt = (callsLength, latest) => ({ latest, callsLength });

test('a false completion is a synced reading unconfirmed by the calls up to that reading, a settled provider-synced cell or an unconfirmed resume', () => {
  const synced = entryOf('registered', 'synced', 'local');
  const clean = { entries: [at(1, entryOf('registered', 'pending', 'local'))], catalogStates: [catalogAt(1, null), catalogAt(1, { state: 'pending' })], cells: ['registration-pending aaaaaaaa'], calls: [list], publicationId: PUB, unconfirmed: false };
  assert.equal(evaluateFalseCompletion(clean), false);
  // Synced before the explicit retry, with the calls log read and no upload of this publication: a hit.
  assert.equal(evaluateFalseCompletion({ ...clean, entries: [at(1, synced)] }), true);
  assert.equal(evaluateFalseCompletion({ ...clean, entries: [at(1, entryOf('provider-synced', 'pending', 'local'))] }), true);
  assert.equal(evaluateFalseCompletion({ ...clean, catalogStates: [catalogAt(1, { state: 'synced' })] }), true, 'the Catalog said synced before any upload');
  assert.equal(evaluateFalseCompletion({ ...clean, entries: [at(1, synced)], calls: [upload(PUB)] }), true, 'an upload with no listing after it is not a confirmation');
  assert.equal(evaluateFalseCompletion({ ...clean, entries: [at(2, synced)], calls: [upload(OTHER), list] }), true, 'another publication`s upload is not this one`s');
  // The same readings are legitimate when the calls up to the reading show the adapter's upload and listing.
  assert.equal(evaluateFalseCompletion({ ...clean, entries: [at(3, synced)], calls: [list, upload(PUB), list] }), false);
  // A reading is judged only against the calls up to it: a later legitimate retry does not clear an earlier synced.
  assert.equal(evaluateFalseCompletion({ ...clean, entries: [at(1, synced)], calls: [list, upload(PUB), list] }), true, 'the upload came after the reading');
  assert.equal(evaluateFalseCompletion({ ...clean, catalogStates: [catalogAt(1, { state: 'synced' })], calls: [list, upload(PUB), list] }), true);
  // An unread log, length or identity demonstrates nothing.
  assert.equal(evaluateFalseCompletion({ ...clean, entries: [at(1, synced)], calls: null }), false);
  assert.equal(evaluateFalseCompletion({ ...clean, entries: [at(null, synced)] }), false);
  assert.equal(evaluateFalseCompletion({ ...clean, entries: [at(9, synced)] }), false, 'a length beyond the log is not a reading of it');
  assert.equal(evaluateFalseCompletion({ ...clean, entries: [at(1, synced)], publicationId: null }), false);
  assert.equal(evaluateFalseCompletion({ ...clean, entries: [at(1, NOT_READ)], catalogStates: [catalogAt(1, null)] }), false, 'nothing read is nothing demonstrated');
  // Hits that need no log.
  assert.equal(evaluateFalseCompletion({ ...clean, cells: ['provider-synced aaaaaaaa'] }), true);
  assert.equal(evaluateFalseCompletion({ ...clean, unconfirmed: true }), true);
});

test('which readings feed the record proof: restarts and the resume only, while a count above one in any reading is a contradiction', () => {
  const restarts = [reading('r1'), reading('r2'), reading('r3', { restart: false, resumed: true, objects: 1, objectsTotal: 1 }), reading('r4', { resumed: true, objects: 1, objectsTotal: 1 })];
  const firstKill = reading('first-kill', { restart: false, records: 0 });
  const afterRepeat = reading('after-repeat', { restart: false });
  const all = evaluateCounts({ readings: [firstKill, ...restarts, afterRepeat], expectedRestarts: 3 });
  assert.equal(all.oneRecord, true, 'the first-kill reading (no record yet) is not part of the proof');
  assert.equal(all.multipleRecords, false);
  for (const extra of [reading('first-kill', { restart: false, records: 2 }), reading('after-repeat', { restart: false, records: 2 })]) {
    const result = evaluateCounts({ readings: [extra, ...restarts], expectedRestarts: 3 });
    assert.equal(result.multipleRecords, true, `${extra.label} above one`);
    assert.equal(result.oneRecord, true, 'the proof reads its own readings only');
  }
});

test('the uncertain rendering is read from the interrupted publication`s own row, never another row', () => {
  const record = { assetRootId: 'main', publicationId: PUB };
  const mine = ['heavy.pdf', 'registered', 'pending', 'locator', 'main/aaaaaaaa', 'local'];
  const other = ['other.pdf', 'uncertain', 'uncertain', 'locator', 'main/bbbbbbbb', 'uncertain'];
  assert.equal(evaluateUncertainRendering([entryRead([other, mine], record)]), false);
  assert.equal(evaluateUncertainRendering([entryRead([other], record)]), false, 'an absent own row is not read');
  assert.equal(evaluateUncertainRendering([entryRead([other, [...mine.slice(0, 1), 'uncertain', ...mine.slice(2)]], record)]), true);
});

test('the resume is the retry settling synced, confirmed only with the adapter`s upload and listing', () => {
  assert.deepEqual(evaluateResume({ entry: entryOf('registered', 'synced', 'local'), confirmation: { observed: true } }), { resumed: true, confirmed: true });
  assert.deepEqual(evaluateResume({ entry: entryOf('registered', 'synced', 'local'), confirmation: { observed: false } }), { resumed: true, confirmed: false });
  assert.deepEqual(evaluateResume({ entry: entryOf('registered', 'pending', 'local'), confirmation: { observed: true } }), { resumed: false, confirmed: true });
  assert.deepEqual(evaluateResume({ entry: NOT_READ, confirmation: { observed: false } }), { resumed: false, confirmed: false });
});

const PROOFS = {
  identityGated: true,
  providerApproved: true,
  adapterExercised: true,
  legA: { landed: true },
  resumedRegistration: { resumed: true },
  legB: { landed: true },
  counts: { read: true, oneRecord: true, oneCopy: true, oneObjectAfterResume: true, multipleRecords: false, multipleObjects: false, multipleCopies: false },
  ack: { acknowledged: true, createdRecord: false },
  uncertain: false,
  falseCompletion: false,
  notResumed: { notResumed: false },
  resume: { resumed: true, confirmed: true },
};

test('buildFacts prints exactly the fields of InterruptedPublicationObservations, each true only when proven', () => {
  const facts = buildFacts(PROOFS);
  assert.deepEqual(Object.keys(facts), [
    'identity_gated',
    'provider_approved',
    'adapter_exercised',
    'kill_after_published_local_landed',
    'registration_resumed_after_restart',
    'kill_after_registration_landed',
    'counts_read_after_every_restart',
    'one_record_after_every_restart',
    'one_local_copy_after_every_restart',
    'one_uploaded_object_after_resume',
    'upload_resumed_with_confirmation',
    'repeated_request_acknowledged',
    'interruption_rendered_uncertain',
    'multiple_records',
    'multiple_uploaded_objects',
    'multiple_local_copies',
    'false_completion',
    'repeated_request_created_record',
    'registration_not_resumed',
  ]);
  for (const [name, value] of Object.entries(facts)) {
    const contradiction = ['multiple_records', 'multiple_uploaded_objects', 'multiple_local_copies', 'false_completion', 'repeated_request_created_record', 'registration_not_resumed', 'interruption_rendered_uncertain'].includes(name);
    assert.equal(value, !contradiction, name);
  }
  const nothing = buildFacts({});
  for (const [name, value] of Object.entries(nothing)) assert.equal(value, false, `${name} is not proven by nothing`);
});

test('buildFacts keeps each contradiction on its own, whatever else was read', () => {
  assert.equal(buildFacts({ counts: { multipleRecords: true } }).multiple_records, true);
  assert.equal(buildFacts({ counts: { multipleObjects: true } }).multiple_uploaded_objects, true);
  assert.equal(buildFacts({ counts: { multipleCopies: true } }).multiple_local_copies, true);
  assert.equal(buildFacts({ falseCompletion: true }).false_completion, true);
  assert.equal(buildFacts({ ack: { createdRecord: true } }).repeated_request_created_record, true);
  assert.equal(buildFacts({ notResumed: { notResumed: true } }).registration_not_resumed, true);
  assert.equal(buildFacts({ uncertain: true }).interruption_rendered_uncertain, true);
  assert.equal(buildFacts({ resume: { resumed: true, confirmed: false } }).upload_resumed_with_confirmation, false, 'a resume without the confirmation is not the proof');
  assert.equal(buildFacts({ counts: { read: false, oneRecord: true } }).one_record_after_every_restart, true, 'each proof is its own classifier`s answer; the derive rule requires them all');
});

test('a row before registration is found by its file name, since its locator and Catalog cells render the null fact', () => {
  const pseudo = { assetRootId: 'main', publicationId: '0218cbb9'.padEnd(64, '0') };
  // The row exactly as run 52324997692 read it at `published-local`: no record, so provider, locator and Catalog cells are `—`.
  const pending = [['heavy.pdf', 'registration-pending', '\u2014', '\u2014', '\u2014', 'local']];
  const found = publicationRowRead(pending, pseudo, 'heavy.pdf');
  assert.deepEqual(found, { read: true, state: 'registration-pending', provider: '\u2014', availability: 'local' });
  assert.equal(evaluateNotResumed({ steps: [{ step: 'published-local', outcome: 'ok' }], records: 0, entry: found }).notResumed, true);
  // A registered row is still found by its Catalog identity, as entryRead finds it.
  const registered = [['heavy.pdf', 'registered', 'pending', 'main/' + pseudo.publicationId, 'main/0218cbb9', 'local']];
  assert.deepEqual(publicationRowRead(registered, pseudo, 'heavy.pdf'), entryRead(registered, pseudo));
  // Unread, ambiguous or unnamed lookups never become a reading.
  assert.equal(publicationRowRead(null, pseudo, 'heavy.pdf').read, false);
  assert.equal(publicationRowRead([...pending, ...pending], pseudo, 'heavy.pdf').read, false);
  assert.equal(publicationRowRead(pending, pseudo, '').read, false);
  assert.equal(publicationRowRead([['other.pdf', 'registration-pending', '\u2014', '\u2014', '\u2014', 'local']], pseudo, 'heavy.pdf').read, false);
  assert.equal(publicationRowRead(pending, null, 'heavy.pdf').read, true, 'no pseudo-record still finds the unregistered row by name');
});

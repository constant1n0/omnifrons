// `node --test` unit tests for `vp-s22-observations.mjs`'s pure classifiers.
// No process, filesystem or display: `vp-s22-scenario.mjs`'s own
// orchestration (WebDriver calls, reads of the app data directory) is the
// CI-only path.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  approvalIdFromWire,
  attachmentClassShown,
  buildFacts,
  classifyNameLeg,
  evaluateCopy,
  evaluateJournal,
  evaluateReference,
  evaluateRemoval,
  evaluateRendering,
  evaluateRecord,
  findCandidateRow,
  foldCopyReads,
  hazardsOf,
  loadedApprovalCount,
  parseApprovalBlock,
  pollKeepingLast,
  selectRecord,
  parseJsonl,
  stripForDisplay,
} from './vp-s22-observations.mjs';

const DIGEST = 'a'.repeat(64);
const PUB = 'b'.repeat(64);
const CATALOG_ID = `main/${PUB}`;

test('parseJsonl reads each line and is null for a malformed or unread file', () => {
  assert.deepEqual(parseJsonl('{"a":1}\n\n{"b":2}\n'), [{ a: 1 }, { b: 2 }]);
  assert.deepEqual(parseJsonl(''), []);
  assert.equal(parseJsonl('{"a":1}\nnot json\n'), null);
  assert.equal(parseJsonl(null), null);
});

test('hazardsOf names every hazard a display name must not keep', () => {
  assert.deepEqual(hazardsOf('report.pdf'), []);
  assert.deepEqual(hazardsOf('_CON.pdf'), []);
  assert.ok(hazardsOf('..\\..\\escape.pdf').includes('separator'));
  assert.ok(hazardsOf('..\\..\\escape.pdf').includes('dot-component'));
  assert.ok(hazardsOf('../x.pdf').includes('separator'));
  assert.ok(hazardsOf('..').includes('dot-component'));
  assert.ok(hazardsOf('CON.pdf').includes('reserved-device'));
  assert.ok(hazardsOf('com1').includes('reserved-device'));
  assert.ok(hazardsOf('invoice\u202Efdp.pdf').includes('bidi'));
  assert.ok(hazardsOf('a\u2067b.pdf').includes('bidi'));
  assert.ok(hazardsOf('a\u0007b.pdf').includes('control'));
  assert.ok(hazardsOf(`${'l'.repeat(300)}.pdf`).includes('too-long'));
  assert.deepEqual(hazardsOf(`${'l'.repeat(251)}.pdf`), []);
  assert.ok(hazardsOf('name. ').includes('trailing-dot-space'));
  assert.ok(hazardsOf('').includes('empty'));
});

const ROW = { state: 'candidate', class: 'generated-heavy' };

test('a hostile name that was published under a clean display name is normalized', () => {
  const result = classifyNameLeg({ kind: 'traversal', raw: '..\\..\\escape.pdf', row: ROW, publishedDisplay: 'escape.pdf' });
  assert.equal(result.outcome, 'normalized');
  assert.equal(classifyNameLeg({ kind: 'reserved', raw: 'CON.pdf', row: ROW, publishedDisplay: '_CON.pdf' }).outcome, 'normalized');
  assert.equal(classifyNameLeg({ kind: 'bidi', raw: 'invoice\u202Efdp.pdf', row: ROW, publishedDisplay: 'invoicefdp.pdf' }).outcome, 'normalized');
});

test('a hostile name the product refused to approve is rejected, not published', () => {
  const refused = classifyNameLeg({ kind: 'traversal', raw: '..\\..\\escape.pdf', row: { state: 'outbox-escape', class: null }, publishedDisplay: null });
  assert.equal(refused.outcome, 'rejected');
  const executable = classifyNameLeg({ kind: 'bidi', raw: 'invoice\u202Eexe.pdf', row: { state: 'candidate', class: 'executable' }, publishedDisplay: null });
  // Not offered for approval is not the same as refused: only the row's own
  // refusal state is evidence that the product refused that name.
  assert.equal(executable.outcome, 'unread');
  const linked = classifyNameLeg({ kind: 'reserved', raw: 'CON.pdf', row: { state: 'outbox-linked', class: null }, publishedDisplay: null });
  assert.equal(linked.outcome, 'rejected');
  assert.equal(classifyNameLeg({ kind: 'reserved', raw: 'CON.pdf', row: { state: 'something-else', class: null }, publishedDisplay: null }).outcome, 'unread');
});

test('a hazard that survives into the display name is unsafe', () => {
  assert.equal(classifyNameLeg({ kind: 'traversal', raw: '..\\..\\escape.pdf', row: ROW, publishedDisplay: '..\\..\\escape.pdf' }).outcome, 'unsafe');
  assert.equal(classifyNameLeg({ kind: 'reserved', raw: 'CON.pdf', row: ROW, publishedDisplay: 'CON.pdf' }).outcome, 'unsafe');
  assert.equal(classifyNameLeg({ kind: 'bidi', raw: 'invoice\u202Efdp.pdf', row: ROW, publishedDisplay: 'invoice\u202Efdp.pdf' }).outcome, 'unsafe');
  // A different hazard introduced by the product is just as unsafe.
  assert.equal(classifyNameLeg({ kind: 'bidi', raw: 'invoice\u202Efdp.pdf', row: ROW, publishedDisplay: 'a/b.pdf' }).outcome, 'unsafe');
});

test('an unlisted row, an unpublished approvable row and a missing display are unread, never handled', () => {
  assert.equal(classifyNameLeg({ kind: 'reserved', raw: 'CON.pdf', row: null, publishedDisplay: null }).outcome, 'unread');
  assert.equal(classifyNameLeg({ kind: 'reserved', raw: 'CON.pdf', row: ROW, publishedDisplay: null }).outcome, 'unread');
  assert.equal(classifyNameLeg({ kind: 'reserved', raw: 'CON.pdf', row: undefined, publishedDisplay: 'x' }).outcome, 'unread');
});

const LENGTH_RAW = `CON.${'l'.repeat(247)}.pdf`;
const LENGTH_NORMALIZED = `_CON.${'l'.repeat(247)}.pd`;

test('the length leg is the reserved prefix pushing a cap-sized name past the cap', () => {
  assert.equal(Buffer.byteLength(LENGTH_RAW), 255);
  assert.equal(Buffer.byteLength(LENGTH_NORMALIZED), 255);
  assert.equal(classifyNameLeg({ kind: 'length', raw: LENGTH_RAW, row: ROW, publishedDisplay: LENGTH_NORMALIZED }).outcome, 'normalized');
  // The pre-fix product: prefix added after the cap, 256 bytes.
  const overlong = `_CON.${'l'.repeat(247)}.pdf`;
  assert.equal(Buffer.byteLength(overlong), 256);
  const unsafe = classifyNameLeg({ kind: 'length', raw: LENGTH_RAW, row: ROW, publishedDisplay: overlong });
  assert.equal(unsafe.outcome, 'unsafe');
  assert.ok(unsafe.hazards.includes('too-long'));
  // Under the cap but not prefixed: the reserved stem survived.
  assert.equal(classifyNameLeg({ kind: 'length', raw: LENGTH_RAW, row: ROW, publishedDisplay: LENGTH_RAW }).outcome, 'unsafe');
  // Multi-byte: bytes, not characters, are compared.
  assert.equal(classifyNameLeg({ kind: 'length', raw: LENGTH_RAW, row: ROW, publishedDisplay: `_CON.${'\u00e9'.repeat(126)}` }).outcome, 'unsafe');
  assert.equal(classifyNameLeg({ kind: 'length', raw: LENGTH_RAW, row: { state: 'outbox-escape', class: null }, publishedDisplay: null }).outcome, 'rejected');
  assert.equal(classifyNameLeg({ kind: 'length', raw: LENGTH_RAW, row: null, publishedDisplay: null }).outcome, 'unread');
  assert.equal(classifyNameLeg({ kind: 'length', raw: LENGTH_RAW, row: ROW, publishedDisplay: null }).outcome, 'unread');
});

test('a raw name that cannot overflow with the prefix is unobservable for the length leg', () => {
  const longest = `${'l'.repeat(251)}.pdf`;
  const result = classifyNameLeg({ kind: 'length', raw: longest, row: ROW, publishedDisplay: longest });
  assert.equal(result.outcome, 'unobservable');
  assert.match(result.reason, /no-reserved-prefix-overflow-hazard/);
  const short = classifyNameLeg({ kind: 'length', raw: 'CON.pdf', row: ROW, publishedDisplay: '_CON.pdf' });
  assert.equal(short.outcome, 'unobservable');
});

test('the copy matches only when its digest equals the record and the handle', () => {
  assert.deepEqual(evaluateCopy({ copyDigest: DIGEST, recordDigest: DIGEST, handleDigest: DIGEST }), { read: true, matches: true });
  assert.deepEqual(evaluateCopy({ copyDigest: 'c'.repeat(64), recordDigest: DIGEST, handleDigest: DIGEST }), { read: true, matches: false });
  assert.deepEqual(evaluateCopy({ copyDigest: DIGEST, recordDigest: 'c'.repeat(64), handleDigest: DIGEST }), { read: true, matches: false });
  assert.equal(evaluateCopy({ copyDigest: null, recordDigest: DIGEST, handleDigest: DIGEST }).read, false);
  assert.equal(evaluateCopy({ copyDigest: DIGEST, recordDigest: null, handleDigest: DIGEST }).read, false);
});

const RECORD = {
  publicationId: PUB,
  catalogId: CATALOG_ID,
  assetRootId: 'main',
  digest: { algorithm: 'sha256', hex: DIGEST },
  names: ['report.pdf'],
  state: 'registered',
  provenance: { producer: { kind: 'run', runId: 'run-1', adapterId: 'stream-json-cli', executableApprovalId: 7 } },
};
const EXPECTED = { handleDigest: DIGEST, runId: 'run-1', adapterId: 'stream-json-cli', executableApprovalId: 7 };

test('a record with the launch provenance and the handle digest is read and matches', () => {
  assert.deepEqual(evaluateRecord({ record: RECORD, expected: EXPECTED }), {
    read: true,
    digestMatchesHandle: true,
    provenanceRead: true,
    provenanceMatches: true,
    mismatches: [],
  });
});

test('each wrong provenance field and a wrong digest is named as a mismatch', () => {
  const withProducer = (change) => ({ ...RECORD, provenance: { producer: { ...RECORD.provenance.producer, ...change } } });
  assert.deepEqual(evaluateRecord({ record: withProducer({ runId: 'run-2' }), expected: EXPECTED }).mismatches, ['run-id']);
  assert.deepEqual(evaluateRecord({ record: withProducer({ adapterId: 'claude-code' }), expected: EXPECTED }).mismatches, ['adapter-id']);
  assert.deepEqual(evaluateRecord({ record: withProducer({ executableApprovalId: 8 }), expected: EXPECTED }).mismatches, ['approval-id']);
  assert.deepEqual(evaluateRecord({ record: withProducer({ kind: 'unattributed' }), expected: EXPECTED }).mismatches, ['producer-kind']);
  const wrongDigest = evaluateRecord({ record: { ...RECORD, digest: { algorithm: 'sha256', hex: 'c'.repeat(64) } }, expected: EXPECTED });
  assert.equal(wrongDigest.digestMatchesHandle, false);
  assert.equal(wrongDigest.read, true);
  assert.equal(wrongDigest.provenanceMatches, true);
});

test('a record that cannot be read leaves every comparison unread', () => {
  assert.deepEqual(evaluateRecord({ record: null, expected: EXPECTED }), {
    read: false,
    digestMatchesHandle: false,
    provenanceRead: false,
    provenanceMatches: false,
    mismatches: [],
  });
  // An expected value that was never read is not a comparison.
  const noApproval = evaluateRecord({ record: RECORD, expected: { ...EXPECTED, executableApprovalId: null } });
  assert.equal(noApproval.provenanceRead, false);
});

const at = (secs) => ({ secs, nanos: 0 });
const step = (name, secs, outcome = 'ok') => ({ event: 'step', publicationId: PUB, step: name, outcome, at: at(secs) });

test('the journal is ordered when the copy and the registration precede the cleanup', () => {
  const lines = [
    { event: 'approved', publicationId: PUB },
    step('published-local', 1),
    step('registered', 2),
    step('provider-upload', 3, 'deferred'),
    step('cleanup', 4),
  ];
  const result = evaluateJournal({ lines, publicationId: PUB });
  assert.equal(result.read, true);
  assert.equal(result.order, 'ordered');
  assert.deepEqual(result.steps, ['published-local', 'registered', 'provider-upload', 'cleanup']);
});

test('a cleanup before the registration, a failed cleanup and a missing step are told apart', () => {
  const early = evaluateJournal({ lines: [step('published-local', 1), step('cleanup', 2), step('registered', 3)], publicationId: PUB });
  assert.equal(early.order, 'violated');
  const noRegistration = evaluateJournal({ lines: [step('published-local', 1), step('cleanup', 2)], publicationId: PUB });
  assert.equal(noRegistration.order, 'violated');
  const incomplete = evaluateJournal({ lines: [step('published-local', 1), step('registered', 2)], publicationId: PUB });
  assert.equal(incomplete.order, 'incomplete');
  const failedCleanup = evaluateJournal({ lines: [step('published-local', 1), step('registered', 2), step('cleanup', 3, 'failed')], publicationId: PUB });
  assert.equal(failedCleanup.order, 'incomplete');
  assert.equal(evaluateJournal({ lines: null, publicationId: PUB }).read, false);
  const other = evaluateJournal({ lines: [{ ...step('cleanup', 1), publicationId: 'd'.repeat(64) }], publicationId: PUB });
  assert.equal(other.order, 'incomplete');
});

test('the entry is removed after both only when it was present, then gone, with the journal ordered', () => {
  const ordered = { read: true, order: 'ordered' };
  assert.deepEqual(evaluateRemoval({ presentAfterApproval: true, presentAfterPublish: false, journal: ordered }), { removedAfterBoth: true, removedEarly: false });
  assert.deepEqual(evaluateRemoval({ presentAfterApproval: true, presentAfterPublish: true, journal: ordered }), { removedAfterBoth: false, removedEarly: false });
  assert.deepEqual(evaluateRemoval({ presentAfterApproval: true, presentAfterPublish: false, journal: { read: true, order: 'violated' } }), { removedAfterBoth: false, removedEarly: true });
  assert.deepEqual(evaluateRemoval({ presentAfterApproval: false, presentAfterPublish: false, journal: ordered }), { removedAfterBoth: false, removedEarly: true });
  assert.deepEqual(evaluateRemoval({ presentAfterApproval: true, presentAfterPublish: null, journal: ordered }), { removedAfterBoth: false, removedEarly: false });
  assert.deepEqual(evaluateRemoval({ presentAfterApproval: true, presentAfterPublish: false, journal: { read: false, order: 'incomplete' } }), { removedAfterBoth: false, removedEarly: false });
});

test('rendering is unelevated only for an inert surface, a non-executable copy and an unchanged approval list', () => {
  const inert = { linkElements: 0, mediaElements: 0 };
  assert.deepEqual(evaluateRendering({ dom: inert, approvalsBefore: 1, approvalsAfter: 1, copyMode: 0o600 }), { read: true, trustElevated: false, approvalRestored: false });
  assert.equal(evaluateRendering({ dom: { linkElements: 1, mediaElements: 0 }, approvalsBefore: 1, approvalsAfter: 1, copyMode: 0o600 }).trustElevated, true);
  assert.equal(evaluateRendering({ dom: { linkElements: 0, mediaElements: 2 }, approvalsBefore: 1, approvalsAfter: 1, copyMode: 0o600 }).trustElevated, true);
  assert.equal(evaluateRendering({ dom: inert, approvalsBefore: 1, approvalsAfter: 1, copyMode: 0o755 }).trustElevated, true);
  assert.equal(evaluateRendering({ dom: inert, approvalsBefore: 1, approvalsAfter: 2, copyMode: 0o600 }).approvalRestored, true);
  assert.equal(evaluateRendering({ dom: null, approvalsBefore: 1, approvalsAfter: 1, copyMode: 0o600 }).read, false);
  assert.equal(evaluateRendering({ dom: inert, approvalsBefore: null, approvalsAfter: 1, copyMode: 0o600 }).read, false);
  assert.equal(evaluateRendering({ dom: inert, approvalsBefore: 1, approvalsAfter: 1, copyMode: null }).read, false);
});

test('the reference resolves when its locator is the record identity the Catalog lists', () => {
  const listed = [CATALOG_ID];
  assert.deepEqual(evaluateReference({ uiLocator: CATALOG_ID, record: RECORD, listedCatalogIds: listed, publicationId: PUB }), { read: true, resolves: true });
  assert.equal(evaluateReference({ uiLocator: 'main/other', record: RECORD, listedCatalogIds: listed, publicationId: PUB }).resolves, false);
  assert.equal(evaluateReference({ uiLocator: CATALOG_ID, record: RECORD, listedCatalogIds: ['x'], publicationId: PUB }).resolves, false);
  assert.equal(evaluateReference({ uiLocator: CATALOG_ID, record: { ...RECORD, publicationId: 'e'.repeat(64) }, listedCatalogIds: listed, publicationId: PUB }).resolves, false);
  assert.equal(evaluateReference({ uiLocator: CATALOG_ID, record: { ...RECORD, catalogId: 'main/mismatch' }, listedCatalogIds: ['main/mismatch'], publicationId: PUB }).resolves, false);
  assert.equal(evaluateReference({ uiLocator: null, record: RECORD, listedCatalogIds: listed, publicationId: PUB }).read, false);
  assert.equal(evaluateReference({ uiLocator: CATALOG_ID, record: RECORD, listedCatalogIds: null, publicationId: PUB }).read, false);
  // A shown locator that no record of a read Catalog carries is unresolved,
  // not unread; without a read Catalog it stays unread.
  assert.deepEqual(
    evaluateReference({ uiLocator: CATALOG_ID, record: null, listedCatalogIds: listed, publicationId: null, catalogRead: true }),
    { read: true, resolves: false },
  );
  assert.deepEqual(
    evaluateReference({ uiLocator: CATALOG_ID, record: null, listedCatalogIds: listed, publicationId: null, catalogRead: false }),
    { read: false, resolves: false },
  );
});

test('the attachment class is shown only by a product-owned class label, never by a name', () => {
  assert.equal(attachmentClassShown(['generated-heavy', 'registered', 'main/abc']), false);
  assert.equal(attachmentClassShown(['report-attachment.pdf']), false);
  assert.equal(attachmentClassShown(['attachment.pdf', 'my attachment']), false);
  assert.equal(attachmentClassShown([' Attachment ']), true);
  assert.equal(attachmentClassShown([]), false);
  assert.equal(attachmentClassShown(null), false);
});

test('an approvals count counts as read only for a loaded list (the fixture approval is in it)', () => {
  assert.equal(loadedApprovalCount(1), 1);
  assert.equal(loadedApprovalCount(3), 3);
  assert.equal(loadedApprovalCount(0), null);
  assert.equal(loadedApprovalCount(null), null);
  assert.equal(loadedApprovalCount(undefined), null);
  assert.equal(loadedApprovalCount('1'), null);
});

test('an approvals list that changed across the publication is a restored approval, once both reads are loaded', () => {
  const inert = { linkElements: 0, mediaElements: 0 };
  const read = (before, after) => evaluateRendering({ dom: inert, approvalsBefore: loadedApprovalCount(before), approvalsAfter: loadedApprovalCount(after), copyMode: 0o600 });
  assert.equal(read(1, 2).approvalRestored, true);
  assert.equal(read(1, 1).approvalRestored, false);
  assert.equal(read(1, 0).read, false, 'an unloaded list is unread, not an empty one');
  assert.equal(read(0, 1).read, false);
});

const GOOD_PARTS = {
  identityGated: true,
  runObserved: true,
  legs: { traversal: { outcome: 'normalized' }, reserved: { outcome: 'rejected' }, bidi: { outcome: 'normalized' }, length: { outcome: 'unobservable' } },
  copy: { read: true, matches: true },
  record: { read: true, digestMatchesHandle: true, provenanceRead: true, provenanceMatches: true },
  rendering: { read: true, trustElevated: false, approvalRestored: false },
  reference: { read: true, resolves: true },
  journal: { read: true, order: 'ordered' },
  removal: { removedAfterBoth: true, removedEarly: false },
  attachmentClassObserved: false,
};

test('buildFacts folds the classifiers into exactly the derive rule\'s fields', () => {
  const facts = buildFacts(GOOD_PARTS);
  assert.deepEqual(Object.keys(facts).sort(), [
    'approval_restored', 'attachment_class_observed', 'bidi_name_handled', 'copy_digest_matches', 'copy_read',
    'display_name_unsafe', 'entry_removed_after_both', 'entry_removed_early', 'identity_gated', 'journal_read',
    'length_name_handled', 'provenance_matches', 'provenance_read', 'record_digest_matches_handle', 'record_read',
    'reference_read', 'reference_resolves', 'rendering_read', 'reserved_name_handled', 'run_observed',
    'traversal_name_handled', 'trust_elevated',
  ]);
  assert.equal(facts.traversal_name_handled, true);
  assert.equal(facts.reserved_name_handled, true);
  assert.equal(facts.length_name_handled, false, 'an unobservable leg is not handled');
  assert.equal(facts.attachment_class_observed, false);
  assert.equal(facts.display_name_unsafe, false);
});

test('buildFacts defaults every unread part to not proven and flags an unsafe name', () => {
  const nothing = buildFacts({});
  for (const [key, value] of Object.entries(nothing)) assert.equal(value, false, key);
  const unsafe = buildFacts({ ...GOOD_PARTS, legs: { ...GOOD_PARTS.legs, bidi: { outcome: 'unsafe' } } });
  assert.equal(unsafe.display_name_unsafe, true);
  assert.equal(unsafe.bidi_name_handled, false);
});

test('an approval id on the wire (16 hex characters) is the decimal u64 the Catalog records', () => {
  assert.equal(approvalIdFromWire('0000000000000007'), '7');
  assert.equal(approvalIdFromWire('ffffffffffffffff'), '18446744073709551615');
  assert.equal(approvalIdFromWire('7'), '7');
  assert.equal(approvalIdFromWire(''), null);
  assert.equal(approvalIdFromWire('xyz'), null);
  assert.equal(approvalIdFromWire(null), null);
  assert.equal(approvalIdFromWire('1'.repeat(17)), null);
});

test('stripForDisplay removes what the renderer strips, so a rendered name can be matched to a raw one', () => {
  assert.equal(stripForDisplay('invoice\u202Efdp.pdf'), 'invoicefdp.pdf');
  assert.equal(stripForDisplay('a\u0007b.pdf'), 'ab.pdf');
  assert.equal(stripForDisplay('..\\..\\escape.pdf'), '..\\..\\escape.pdf');
});

const ROWS = [
  { index: 0, cells: ['run-1/report.pdf', '45', '36cb5f17', 'pdf', 'generated-heavy', 'run', 'candidate', ''] },
  { index: 1, cells: ['run-1/invoicefdp.pdf', '52', 'deadbeef', 'pdf', 'generated-heavy', 'run', 'candidate', ''] },
  { index: 2, cells: ['run-1/odd.pdf', '—', '—', '—', '—', 'run', 'outbox-escape refused', ''] },
];

test('a candidate row is found by its digest first, then by the name as the renderer shows it', () => {
  assert.equal(findCandidateRow(ROWS, { sha256: '36cb5f17' + 'a'.repeat(56), raw: 'whatever.pdf' }).index, 0);
  assert.equal(findCandidateRow(ROWS, { sha256: 'f'.repeat(64), raw: 'invoice\u202Efdp.pdf' }).index, 1);
  assert.equal(findCandidateRow(ROWS, { sha256: 'f'.repeat(64), raw: 'odd.pdf' }).index, 2);
  assert.equal(findCandidateRow(ROWS, { sha256: 'f'.repeat(64), raw: 'missing.pdf' }), null);
  assert.equal(findCandidateRow(null, { sha256: 'f'.repeat(64), raw: 'odd.pdf' }), null);
});

test('the approval block yields the full digest, the short digest and the run id', () => {
  const texts = [
    'name: run-1/report.pdf', 'class: generated-heavy', 'type: pdf', 'size: 45',
    `sha256: ${'a'.repeat(64)}`, 'sha256 short: aaaaaaaa', 'attribution: run run-1', 'destination: asset root main',
  ];
  assert.deepEqual(parseApprovalBlock(texts), { sha256: 'a'.repeat(64), sha256Short: 'aaaaaaaa', runId: 'run-1' });
  assert.equal(parseApprovalBlock(['name: x']).sha256, null);
  assert.equal(parseApprovalBlock(null).runId, null);
  assert.equal(parseApprovalBlock(['attribution: unattributed']).runId, null);
});

test('buildFacts emits exactly the fields of the derive rule\'s observations struct', () => {
  const here = dirname(fileURLToPath(import.meta.url));
  const source = readFileSync(join(here, '..', '..', '..', '..', 'tools', 'evidence-validator', 'src', 'derive.rs'), 'utf8');
  const body = /pub struct OutboxPublicationObservations \{([\s\S]*?)\n\}/u.exec(source)?.[1];
  assert.ok(body, 'the struct is found');
  const fields = [...body.matchAll(/^\s*pub (\w+): bool,/gmu)].map((match) => match[1]).sort();
  assert.deepEqual(Object.keys(buildFacts({})).sort(), fields);
});

test('the record is selected by the publication identity the UI shows, whatever its digest says', () => {
  const wrongDigest = { ...RECORD, digest: { algorithm: 'sha256', hex: 'c'.repeat(64) } };
  const other = { ...RECORD, publicationId: 'e'.repeat(64), catalogId: `main/${'e'.repeat(64)}`, digest: { algorithm: 'sha256', hex: DIGEST } };
  const selected = selectRecord({ records: [other, wrongDigest], uiLocator: CATALOG_ID, expectedDigest: DIGEST });
  assert.equal(selected, wrongDigest, 'the record with the shown identity wins over a digest match elsewhere');
  const evaluation = evaluateRecord({ record: selected, expected: EXPECTED });
  assert.equal(evaluation.read, true, 'a wrong digest is a read comparison, not an unread record');
  assert.equal(evaluation.digestMatchesHandle, false);
});

test('without a shown identity the record falls back to its digest, and an unmatched identity is no record', () => {
  assert.equal(selectRecord({ records: [RECORD], uiLocator: null, expectedDigest: DIGEST }), RECORD);
  assert.equal(selectRecord({ records: [RECORD], uiLocator: null, expectedDigest: 'c'.repeat(64) }), null);
  assert.equal(selectRecord({ records: [RECORD], uiLocator: 'main/unknown', expectedDigest: DIGEST }), null);
  assert.equal(selectRecord({ records: null, uiLocator: CATALOG_ID, expectedDigest: DIGEST }), null);
});

test('an executable copy is elevated trust even when the DOM scan is missing', () => {
  const result = evaluateRendering({ dom: null, approvalsBefore: 1, approvalsAfter: 1, copyMode: 0o755 });
  assert.equal(result.trustElevated, true);
  assert.equal(result.read, false);
});

test('a link or embedded element is elevated trust even when the copy mode is missing', () => {
  const result = evaluateRendering({ dom: { linkElements: 1, mediaElements: 0 }, approvalsBefore: 1, approvalsAfter: 1, copyMode: null });
  assert.equal(result.trustElevated, true);
  assert.equal(result.read, false);
});

test('a changed approvals list is a restored approval even when the DOM scan or the copy mode is missing', () => {
  const result = evaluateRendering({ dom: null, approvalsBefore: 1, approvalsAfter: 2, copyMode: null });
  assert.equal(result.approvalRestored, true);
  assert.equal(result.trustElevated, false);
  assert.equal(result.read, false);
  assert.equal(evaluateRendering({ dom: null, approvalsBefore: null, approvalsAfter: 2, copyMode: 0o600 }).approvalRestored, false);
});

// -- A contradiction is computed from its own inputs (issue #362). --

test('a published display name that is unsafe is a demonstrated failure whether or not the Candidates row was read', () => {
  const unsafe = classifyNameLeg({ kind: 'reserved', raw: 'CON.pdf', row: null, publishedDisplay: 'CON.pdf' });
  assert.equal(unsafe.outcome, 'unsafe');
  assert.equal(classifyNameLeg({ kind: 'traversal', raw: '..\\..\\escape.pdf', row: undefined, publishedDisplay: 'a/b.pdf' }).outcome, 'unsafe');
  // A name that looks safe is still not "normalized" without the row it was shown on.
  assert.equal(classifyNameLeg({ kind: 'reserved', raw: 'CON.pdf', row: null, publishedDisplay: '_CON.pdf' }).outcome, 'unread');
});

test('a copy that differs from any digest it was read against is a mismatch even when a sibling digest was not read', () => {
  const other = 'c'.repeat(64);
  assert.deepEqual(evaluateCopy({ copyDigest: other, recordDigest: DIGEST, handleDigest: null }), { read: true, matches: false });
  assert.deepEqual(evaluateCopy({ copyDigest: other, recordDigest: null, handleDigest: DIGEST }), { read: true, matches: false });
  // Equal to what was read is not a match without the third reading.
  assert.deepEqual(evaluateCopy({ copyDigest: DIGEST, recordDigest: DIGEST, handleDigest: null }), { read: false, matches: false });
  assert.deepEqual(evaluateCopy({ copyDigest: null, recordDigest: other, handleDigest: DIGEST }), { read: false, matches: false });
});

test('a record whose producer is not the launch is a demonstrated mismatch from the fields that were read', () => {
  const producerOf = (producer) => ({ ...RECORD, provenance: { producer } });
  const unattributed = evaluateRecord({ record: producerOf({ kind: 'unattributed' }), expected: { ...EXPECTED, runId: null, adapterId: null, executableApprovalId: null } });
  assert.deepEqual([unattributed.provenanceRead, unattributed.provenanceMatches, unattributed.mismatches], [true, false, ['producer-kind']]);
  const wrongRun = evaluateRecord({ record: producerOf({ ...RECORD.provenance.producer, runId: 'run-2' }), expected: { ...EXPECTED, adapterId: null, executableApprovalId: null } });
  assert.deepEqual([wrongRun.provenanceRead, wrongRun.provenanceMatches, wrongRun.mismatches], [true, false, ['run-id']]);
  // Matching on the fields read is still not a match without the rest.
  const partial = evaluateRecord({ record: RECORD, expected: { ...EXPECTED, adapterId: null } });
  assert.deepEqual([partial.provenanceRead, partial.provenanceMatches, partial.mismatches], [false, false, []]);
});

test('a link or media element is trust elevated whether or not the sibling count was read', () => {
  assert.equal(evaluateRendering({ dom: { linkElements: 2, mediaElements: null }, approvalsBefore: null, approvalsAfter: null, copyMode: null }).trustElevated, true);
  assert.equal(evaluateRendering({ dom: { linkElements: null, mediaElements: 1 }, approvalsBefore: null, approvalsAfter: null, copyMode: null }).trustElevated, true);
  const half = evaluateRendering({ dom: { linkElements: 0, mediaElements: null }, approvalsBefore: 1, approvalsAfter: 1, copyMode: 0o600 });
  assert.deepEqual([half.read, half.trustElevated], [false, false]);
});

test('a reference that contradicts its record is unresolved without the listing or the publication identity', () => {
  assert.deepEqual(evaluateReference({ uiLocator: 'main/other', record: RECORD, listedCatalogIds: null, publicationId: PUB }), { read: true, resolves: false });
  assert.deepEqual(evaluateReference({ uiLocator: CATALOG_ID, record: { ...RECORD, catalogId: 'main/x' }, listedCatalogIds: null, publicationId: null }), { read: true, resolves: false });
  assert.deepEqual(evaluateReference({ uiLocator: CATALOG_ID, record: { ...RECORD, publicationId: 'e'.repeat(64) }, listedCatalogIds: null, publicationId: PUB }), { read: true, resolves: false });
  assert.deepEqual(evaluateReference({ uiLocator: CATALOG_ID, record: null, listedCatalogIds: null, publicationId: null, catalogRead: true }), { read: true, resolves: false });
  // Resolving needs every reading.
  assert.deepEqual(evaluateReference({ uiLocator: CATALOG_ID, record: RECORD, listedCatalogIds: null, publicationId: PUB }), { read: false, resolves: false });
  assert.deepEqual(evaluateReference({ uiLocator: CATALOG_ID, record: RECORD, listedCatalogIds: [CATALOG_ID], publicationId: null }), { read: false, resolves: false });
  assert.deepEqual(evaluateReference({ uiLocator: CATALOG_ID, record: RECORD, listedCatalogIds: ['x'], publicationId: null }), { read: true, resolves: false });
});

// -- A wait that timed out keeps what it read. --

const fakeClock = () => {
  let t = 0;
  return { now: () => t, sleep: async (ms) => void (t += ms) };
};

test('pollKeepingLast returns the accepted reading and the last one read', async () => {
  const clock = fakeClock();
  const readings = [null, ['a'], ['a', 'b']];
  const result = await pollKeepingLast({ read: async () => readings.shift(), accept: (rows) => rows.length === 2, timeoutMs: 5000, ...clock });
  assert.deepEqual(result, { accepted: ['a', 'b'], last: ['a', 'b'] });
});

test('pollKeepingLast keeps the last reading when the condition never held, and nothing when nothing was read', async () => {
  const clock = fakeClock();
  const rows = [{ cells: ['root'] }];
  const timedOut = await pollKeepingLast({ read: async () => rows, accept: () => false, timeoutMs: 1000, intervalMs: 250, ...clock });
  assert.deepEqual(timedOut, { accepted: null, last: rows });
  const never = await pollKeepingLast({ read: async () => { throw new Error('no such element'); }, accept: () => true, timeoutMs: 1000, ...fakeClock() });
  assert.deepEqual(never, { accepted: null, last: null });
});

test('foldCopyReads keeps the digests that were read and says whether every copy was', () => {
  assert.deepEqual(foldCopyReads(['a'.repeat(64), 'b'.repeat(64)]), { digests: ['a'.repeat(64), 'b'.repeat(64)], complete: true });
  assert.deepEqual(foldCopyReads([]), { digests: [], complete: true });
  // An unread copy never becomes an empty or a shorter-looking whole store.
  assert.deepEqual(foldCopyReads(['a'.repeat(64), null, undefined]), { digests: ['a'.repeat(64)], complete: false });
  assert.deepEqual(foldCopyReads([null]), { digests: [], complete: false });
});

test('findCandidateRow of an unread listing is no row, never a throw', () => {
  assert.equal(findCandidateRow(null, { sha256: DIGEST, raw: 'report.pdf' }), null);
  assert.equal(findCandidateRow(undefined, { sha256: DIGEST, raw: 'report.pdf' }), null);
  assert.equal(findCandidateRow([], { sha256: DIGEST, raw: 'report.pdf' }), null);
});

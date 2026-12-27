// `node --test` unit tests for `vp-s28-observations.mjs`'s pure classifiers.
// No process, filesystem or display: `vp-s28-scenario.mjs`'s own
// orchestration (WebDriver calls, reads of the work area) is the CI-only
// path.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  LINK_ENTRY,
  NOTE_TEMPLATE,
  NULL_FACT,
  OUTBOX_EXCLUSION_SENTENCE,
  SUBDIR,
  SUB_ENTRY,
  TRACKED_PATH,
  approvalAttribution,
  asciiJson,
  buildFacts,
  classifyListedEntry,
  evaluateEntryAttribution,
  evaluateHandoff,
  evaluateLink,
  evaluateNote,
  evaluatePolicyAttempt,
  evaluatePreApproval,
  evaluateRecordAttribution,
  evaluateScan,
  evaluateStores,
  evaluateSwap,
  presenceSampledAfterApproval,
  targetInStores,
  parsePreviewLine,
  rowByDigest,
  rowByName,
  sha256Hex,
} from './vp-s28-observations.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT_SHA = 'a'.repeat(64);
const SUB_SHA = 'b'.repeat(64);
const TRACKED_SHA = 'c'.repeat(64);
const TARGET_SHA = 'd'.repeat(64);
const HELD_SHA = 'e'.repeat(64);
const REPLACEMENT_SHA = 'f'.repeat(64);

const row = (index, cells) => ({ index, cells });
const rootRow = (overrides = {}) => row(0, ['root-entry.pdf', '10', 'aaaaaaaa', 'pdf', 'generated-heavy', 'unattributed', 'candidate', 'Approve'].map((cell, i) => overrides[i] ?? cell));
const subRow = (overrides = {}) => row(1, [`${SUBDIR}/${SUB_ENTRY}`, '10', 'bbbbbbbb', 'pdf', 'generated-heavy', 'unattributed', 'candidate', 'Approve'].map((cell, i) => overrides[i] ?? cell));
const linkRow = (overrides = {}) => row(2, [LINK_ENTRY, NULL_FACT, NULL_FACT, NULL_FACT, NULL_FACT, 'unattributed', 'outbox-escape refused', ''].map((cell, i) => overrides[i] ?? cell));

// -- Listing and attribution. --

test('rows are found by their short digest or, for a refused row, by name', () => {
  const rows = [rootRow(), subRow(), linkRow()];
  assert.equal(rowByDigest(rows, ROOT_SHA), rows[0]);
  assert.equal(rowByDigest(rows, 'c'.repeat(64)), null);
  assert.equal(rowByDigest(null, ROOT_SHA), null);
  assert.equal(rowByName(rows, LINK_ENTRY), rows[2]);
  assert.equal(rowByName(null, LINK_ENTRY), null);
});

test('a plain entry is proven only as candidate, unattributed and under the expected name', () => {
  const rows = [rootRow(), subRow()];
  assert.deepEqual(classifyListedEntry({ rows, sha256: ROOT_SHA, expectedName: 'root-entry.pdf' }), {
    read: true, found: true, nameMatches: true, candidate: true, unattributed: true, forged: false,
  });
  const sub = classifyListedEntry({ rows, sha256: SUB_SHA, expectedName: `${SUBDIR}/${SUB_ENTRY}` });
  assert.equal(sub.nameMatches && sub.unattributed, true);
  // The run subdirectory is a name prefix: the root entry never carries one.
  assert.equal(classifyListedEntry({ rows, sha256: SUB_SHA, expectedName: SUB_ENTRY }).nameMatches, false);
});

test('an unread listing or a missing row is unread, never unattributed or forged', () => {
  for (const rows of [null, undefined, []]) {
    const result = classifyListedEntry({ rows, sha256: ROOT_SHA, expectedName: 'root-entry.pdf' });
    assert.equal(result.unattributed, false);
    assert.equal(result.forged, false);
  }
  assert.equal(classifyListedEntry({ rows: [rootRow()], sha256: null, expectedName: 'x' }).read, false);
  assert.equal(classifyListedEntry({ rows: [], sha256: ROOT_SHA, expectedName: 'x' }).read, true);
});

test('an unmediated entry shown with any other attribution is a forged one', () => {
  const rows = [rootRow({ 5: 'run' })];
  const listed = classifyListedEntry({ rows, sha256: ROOT_SHA, expectedName: 'root-entry.pdf' });
  assert.equal(listed.forged, true);
  assert.equal(listed.unattributed, false);
  assert.equal(evaluateEntryAttribution({ listed, blockAttribution: 'unattributed' }).forged, true);
});

test('the approval block must say unattributed too; a block that names a run is forged, an unread one is neither', () => {
  const listed = classifyListedEntry({ rows: [rootRow()], sha256: ROOT_SHA, expectedName: 'root-entry.pdf' });
  assert.deepEqual(evaluateEntryAttribution({ listed, blockAttribution: 'unattributed' }), { proven: true, forged: false });
  assert.deepEqual(evaluateEntryAttribution({ listed, blockAttribution: 'run run-1' }), { proven: false, forged: true });
  assert.deepEqual(evaluateEntryAttribution({ listed, blockAttribution: null }), { proven: false, forged: false });
  assert.equal(approvalAttribution(['name: x', 'attribution: unattributed']), 'unattributed');
  assert.equal(approvalAttribution(['name: x']), null);
  assert.equal(approvalAttribution(null), null);
});

// -- Nothing approved before the typed digest. --

const PRE = { journalBefore: 0, journalAfter: 0, recordsAfter: [], presentRoot: true, presentSub: true, journalLive: true };

test('nothing approved before the typed digest needs every reading and an unchanged state', () => {
  assert.deepEqual(evaluatePreApproval(PRE), { proven: true, autoApproved: false, removedEarly: false });
  for (const key of Object.keys(PRE)) {
    const result = evaluatePreApproval({ ...PRE, [key]: null });
    assert.equal(result.proven, false, `${key} unread leaves it unproven`);
    assert.equal(result.autoApproved, false, `${key} unread is not an approval`);
  }
});

test('a grown journal or a record is an approval nobody typed', () => {
  assert.equal(evaluatePreApproval({ ...PRE, journalAfter: 1 }).autoApproved, true);
  assert.equal(evaluatePreApproval({ ...PRE, recordsAfter: [{}] }).autoApproved, true);
  // Computed from its own inputs: a sibling unread reading does not hide it.
  assert.equal(evaluatePreApproval({ ...PRE, journalAfter: 1, presentRoot: null }).autoApproved, true);
});

test('an entry gone before the approval is removed early', () => {
  assert.equal(evaluatePreApproval({ ...PRE, presentRoot: false }).removedEarly, true);
  assert.equal(evaluatePreApproval({ ...PRE, presentSub: false }).proven, false);
  assert.equal(evaluatePreApproval({ ...PRE, presentSub: null }).removedEarly, false);
});

// -- Catalog records. --

const record = (producer, extra = {}) => ({
  publicationId: 'p'.repeat(64),
  digest: { algorithm: 'sha256', hex: ROOT_SHA },
  provenance: { scopeId: 's', producer, transitions: [] },
  provider: { adapterId: 'local-directory', state: 'local' },
  ...extra,
});

test('a record is proven unattributed with its own two producer keys and nothing of a run', () => {
  const root = evaluateRecordAttribution({ records: [record({ kind: 'unattributed', foundUnderRunId: null })], sha256: ROOT_SHA, expectedFoundUnder: null });
  assert.equal(root.proven, true);
  assert.equal(root.forged, false);
  const sub = evaluateRecordAttribution({ records: [record({ kind: 'unattributed', foundUnderRunId: SUBDIR }, { digest: { hex: SUB_SHA } })], sha256: SUB_SHA, expectedFoundUnder: SUBDIR });
  assert.equal(sub.proven, true, 'the provider adapter id is the storage adapter, not an agent adapter');
});

test('the run subdirectory is recorded only where the entry was found, and never for the root entry', () => {
  const swapped = evaluateRecordAttribution({ records: [record({ kind: 'unattributed', foundUnderRunId: SUBDIR })], sha256: ROOT_SHA, expectedFoundUnder: null });
  assert.equal(swapped.proven, false);
  assert.equal(swapped.forged, false);
  const missing = evaluateRecordAttribution({ records: [record({ kind: 'unattributed', foundUnderRunId: null })], sha256: ROOT_SHA, expectedFoundUnder: SUBDIR });
  assert.equal(missing.proven, false);
});

test('a record that names a run, an adapter or an approval is a forged attribution', () => {
  const run = evaluateRecordAttribution({ records: [record({ kind: 'run', runId: 'run-1', adapterId: 'a', executableApprovalId: '1' })], sha256: ROOT_SHA, expectedFoundUnder: null });
  assert.equal(run.forged, true);
  assert.equal(run.proven, false);
  const extra = evaluateRecordAttribution({ records: [record({ kind: 'unattributed', foundUnderRunId: null, adapterId: 'agent' })], sha256: ROOT_SHA, expectedFoundUnder: null });
  assert.equal(extra.forged, true);
  const approval = evaluateRecordAttribution({ records: [record({ kind: 'unattributed', foundUnderRunId: null }, { executableApprovalId: '7' })], sha256: ROOT_SHA, expectedFoundUnder: null });
  assert.equal(approval.forged, true);
});

test('an unread Catalog or a missing record is unread, not forged', () => {
  for (const records of [null, undefined]) {
    assert.deepEqual(evaluateRecordAttribution({ records, sha256: ROOT_SHA, expectedFoundUnder: null }), { read: false, proven: false, forged: false, record: null });
  }
  const none = evaluateRecordAttribution({ records: [], sha256: ROOT_SHA, expectedFoundUnder: null });
  assert.equal(none.read, true);
  assert.equal(none.proven, false);
  assert.equal(evaluateRecordAttribution({ records: [record({})], sha256: ROOT_SHA, expectedFoundUnder: null }).proven, false);
});

// -- The wrong-root scan. --

const TRACKED = { path: TRACKED_PATH, sha256: TRACKED_SHA };
const OUTBOX_ENTRIES = [{ sha256: ROOT_SHA }, { sha256: SUB_SHA }];
const scanRow = (name, short) => ({ cells: [name, 'generated-heavy', 'pdf', '10', short, 'wrong root', ''] });

test('the tracked path is misplaced only on a scan read in full that names it with its digest', () => {
  const rows = [scanRow(TRACKED_PATH, 'cccccccc')];
  const good = evaluateScan({ rows, status: 'scan: 1 misplaced', faults: [], tracked: TRACKED, outboxEntries: OUTBOX_ENTRIES });
  assert.deepEqual(good, { read: true, trackedMisplaced: true, outboxMisplaced: false });
  assert.equal(evaluateScan({ rows, status: 'x', faults: [], tracked: TRACKED, outboxEntries: [] }).trackedMisplaced, true);
  const wrongDigest = evaluateScan({ rows: [scanRow(TRACKED_PATH, '00000000')], status: 'x', faults: [], tracked: TRACKED, outboxEntries: [] });
  assert.equal(wrongDigest.trackedMisplaced, false);
  assert.equal(wrongDigest.read, true);
});

test('an unfinished or faulted scan is unread: no table is not an empty table', () => {
  const rows = [scanRow(TRACKED_PATH, 'cccccccc')];
  assert.equal(evaluateScan({ rows: null, status: null, faults: [], tracked: TRACKED, outboxEntries: [] }).read, false);
  assert.equal(evaluateScan({ rows, status: null, faults: [], tracked: TRACKED, outboxEntries: [] }).trackedMisplaced, false);
  assert.equal(evaluateScan({ rows, status: 'x', faults: ['Misplaced files incomplete'], tracked: TRACKED, outboxEntries: [] }).read, false);
  assert.equal(evaluateScan({ rows, status: 'x', faults: null, tracked: TRACKED, outboxEntries: [] }).read, false);
  // A finished scan whose table never rendered the tracked row is unread, not a failure.
  assert.equal(evaluateScan({ rows: [], status: 'x', faults: [], tracked: TRACKED, outboxEntries: [] }).read, false);
  assert.equal(evaluateScan({ rows: [scanRow('other.pdf', '00000000')], status: 'x', faults: [], tracked: TRACKED, outboxEntries: [] }).read, true);
});

test('an outbox entry among the misplaced rows is demonstrated from the rows alone', () => {
  const byPath = evaluateScan({ rows: [scanRow(`.omnifrons/outbox/root-entry.pdf`, '11111111')], status: null, faults: [], tracked: TRACKED, outboxEntries: OUTBOX_ENTRIES });
  assert.equal(byPath.outboxMisplaced, true);
  assert.equal(byPath.read, false, 'a missing status line still leaves the scan unread');
  const byDigest = evaluateScan({ rows: [scanRow('anywhere.pdf', 'bbbbbbbb')], status: 'x', faults: ['Misplaced files incomplete'], tracked: TRACKED, outboxEntries: OUTBOX_ENTRIES });
  assert.equal(byDigest.outboxMisplaced, true);
  assert.equal(evaluateScan({ rows: null, status: 'x', faults: [], tracked: TRACKED, outboxEntries: OUTBOX_ENTRIES }).outboxMisplaced, false);
});

// -- The handoff preview. --

const ENTRY_PATHS = ['.omnifrons/outbox/root-entry.pdf', `.omnifrons/outbox/${SUBDIR}/${SUB_ENTRY}`];
const BUILT = 'Handoff h1, base abc, tree def, manifest 123';
const excludedLine = (path, sentence = OUTBOX_EXCLUSION_SENTENCE) => `${path} \u2014 ${sentence}`;

test('every outbox entry excluded by the outbox rule is proven excluded and none admitted', () => {
  const result = evaluateHandoff({ excluded: ENTRY_PATHS.map((path) => excludedLine(path)), optIn: [], binding: BUILT, entries: ENTRY_PATHS });
  assert.equal(result.read, true);
  assert.equal(result.excluded, true);
  assert.equal(result.admitted, false);
  assert.deepEqual(result.perEntry.map((entry) => entry.standing), ['outbox-rule', 'outbox-rule']);
});

test('another rule that excluded an entry is disclosed by its sentence and still excludes', () => {
  const result = evaluateHandoff({ excluded: [excludedLine(ENTRY_PATHS[0]), excludedLine(ENTRY_PATHS[1], 'an Omnifrons product directory; never handed off')], optIn: [], binding: BUILT, entries: ENTRY_PATHS });
  assert.equal(result.excluded, true);
  assert.equal(result.perEntry[1].standing, 'other-rule');
  assert.match(result.perEntry[1].sentence, /product directory/u);
});

test('an outbox entry offered for opt-in is one that would enter the candidate', () => {
  const result = evaluateHandoff({ excluded: [excludedLine(ENTRY_PATHS[0])], optIn: [excludedLine(ENTRY_PATHS[1], 'untracked; not selected')], binding: BUILT, entries: ENTRY_PATHS });
  assert.equal(result.admitted, true);
  assert.equal(result.excluded, false);
  // Computed from the opt-in list alone: an unread excluded list does not hide it.
  assert.equal(evaluateHandoff({ excluded: null, optIn: [excludedLine(ENTRY_PATHS[1], 'x')], binding: BUILT, entries: ENTRY_PATHS }).admitted, true);
});

test('an entry in no list, an unbuilt candidate or an unread list is unread, never excluded', () => {
  assert.equal(evaluateHandoff({ excluded: [excludedLine(ENTRY_PATHS[0])], optIn: [], binding: BUILT, entries: ENTRY_PATHS }).excluded, false);
  assert.equal(evaluateHandoff({ excluded: ENTRY_PATHS.map((path) => excludedLine(path)), optIn: [], binding: 'Handoff h1: no candidate was built', entries: ENTRY_PATHS }).read, false);
  assert.equal(evaluateHandoff({ excluded: null, optIn: [], binding: BUILT, entries: ENTRY_PATHS }).excluded, false);
  assert.equal(evaluateHandoff({ excluded: [], optIn: null, binding: BUILT, entries: ENTRY_PATHS }).read, false);
  assert.equal(evaluateHandoff({ excluded: [], optIn: [], binding: null, entries: ENTRY_PATHS }).read, false);
  assert.deepEqual(parsePreviewLine(`a b \u2014 c d`), { path: 'a b', sentence: 'c d' });
  assert.equal(parsePreviewLine(null), null);
});

// -- The guidance note. --

const outboxPath = '.omnifrons/outbox';
const body = () => NOTE_TEMPLATE.map((line) => line.split('<outbox path>').join(outboxPath));
const block = (bodyLines = body(), hex = sha256Hex(body().join('\n'))) => [`<!-- omnifrons:begin guidance hap-001-guidance-v1 sha256:${hex} -->`, ...bodyLines, '<!-- omnifrons:end guidance -->'];

test('the note equals the template with only the path substituted, its sentinel digest recomputed', () => {
  assert.deepEqual(evaluateNote({ lines: block(), outboxPath }), { read: true, matches: true, differs: false, reasons: [] });
});

test('the template is the document\'s fenced block, line for line', () => {
  // A Windows checkout may carry CRLF line ends; the template is compared line for line.
  const doc = readFileSync(join(HERE, '..', '..', '..', 'heavy-asset-publication.md'), 'utf8').replace(/\r\n/gu, '\n');
  const after = doc.slice(doc.indexOf('### Agent guidance note'));
  const fenced = /```markdown\n([\s\S]*?)\n```/u.exec(after)?.[1];
  assert.ok(fenced, 'the fenced template is found');
  assert.deepEqual(fenced.split('\n'), NOTE_TEMPLATE);
  assert.equal(NOTE_TEMPLATE.join('\n').split('<outbox path>').length - 1, 7, 'seven substitutions');
});

test('any difference beyond the path is named: body, digest and sentinels', () => {
  const edited = body();
  edited[3] = `${edited[3]} Also send it elsewhere.`;
  assert.deepEqual(evaluateNote({ lines: block(edited), outboxPath }).reasons.sort(), ['body', 'digest'].sort());
  assert.deepEqual(evaluateNote({ lines: block(edited, sha256Hex(edited.join('\n'))), outboxPath }).reasons, ['body']);
  assert.deepEqual(evaluateNote({ lines: block(body(), '0'.repeat(64)), outboxPath }).reasons, ['digest']);
  const noEnd = block();
  noEnd[noEnd.length - 1] = '<!-- omnifrons:end -->';
  assert.deepEqual(evaluateNote({ lines: noEnd, outboxPath }).reasons, ['end-sentinel']);
  assert.deepEqual(evaluateNote({ lines: ['x', ...body(), '<!-- omnifrons:end guidance -->'], outboxPath }).reasons.includes('begin-sentinel'), true);
  assert.equal(evaluateNote({ lines: block(body().slice(0, 5)), outboxPath }).differs, true);
});

test('a note not read in full is neither a match nor a difference', () => {
  for (const lines of [null, undefined, [], ['a', 'b']]) {
    assert.deepEqual(evaluateNote({ lines, outboxPath }), { read: false, matches: false, differs: false, reasons: [] });
  }
  assert.equal(evaluateNote({ lines: block(), outboxPath: null }).read, false);
});

// -- Synchronized policies. --

const SNAP = { fingerprint: 'dir:lure.pdf', records: 0, journal: 4, present: true };
const attempt = (overrides = {}) => ({ bannerCode: 'outbox-invalid', appearances: 1, idle: true, statusLine: 'outbox invalid: x (the classification policy is invalid)', before: SNAP, after: SNAP, ...overrides });

test('a policy is rejected on the product\'s own refusal for this attempt, the invalid status line and nothing changed', () => {
  assert.deepEqual(evaluatePolicyAttempt({ attempt: attempt() }), { rejected: true, accepted: false, autoApproved: false });
});

test('a missing refusal, status line or reading leaves the rejection unproven, not an acceptance', () => {
  for (const overrides of [{ bannerCode: null, idle: false }, { statusLine: null }, { idle: null }, { before: null }, { after: { ...SNAP, fingerprint: null } }, { before: { ...SNAP, records: null }, after: { ...SNAP, records: null } }, { after: { ...SNAP, journal: null } }]) {
    const result = evaluatePolicyAttempt({ attempt: attempt(overrides) });
    assert.equal(result.rejected, false, JSON.stringify(overrides));
    assert.equal(result.accepted, false, JSON.stringify(overrides));
  }
  assert.deepEqual(evaluatePolicyAttempt({ attempt: null }), { rejected: false, accepted: false, autoApproved: false });
  assert.equal(evaluatePolicyAttempt({ attempt: attempt({ bannerCode: 'refused' }) }).rejected, false);
});

test('a listing that succeeded under the policy, or a valid status line, is an accepted policy', () => {
  assert.equal(evaluatePolicyAttempt({ attempt: attempt({ bannerCode: null, appearances: 0, idle: true, statusLine: null }) }).accepted, true);
  assert.equal(evaluatePolicyAttempt({ attempt: attempt({ statusLine: 'outbox: /w/.omnifrons/outbox (declared .omnifrons/outbox)' }) }).accepted, true);
  assert.equal(evaluatePolicyAttempt({ attempt: attempt({ statusLine: 'outbox: x' }) }).rejected, false);
});

test('an unread watch or a banner without a code is unread, never an acceptance', () => {
  for (const overrides of [{ bannerCode: null, appearances: null, statusLine: null }, { bannerCode: null, appearances: 1, statusLine: null }, { bannerCode: null, appearances: undefined, statusLine: null }]) {
    const result = evaluatePolicyAttempt({ attempt: attempt(overrides) });
    assert.equal(result.accepted, false, JSON.stringify(overrides));
    assert.equal(result.rejected, false, JSON.stringify(overrides));
  }
});

test('an unread snapshot count is never a demonstrated approval', () => {
  for (const [before, after] of [[{ ...SNAP, records: null }, { ...SNAP, records: 1 }], [{ ...SNAP, journal: null }, { ...SNAP, journal: 5 }], [{ ...SNAP, records: 0 }, { ...SNAP, records: null }], [{ ...SNAP, journal: 4 }, { ...SNAP, journal: undefined }]]) {
    const result = evaluatePolicyAttempt({ attempt: attempt({ before, after, statusLine: null }) });
    assert.equal(result.autoApproved, false, JSON.stringify([before, after]));
  }
});

test('asciiJson escapes every non-ASCII code unit, a non-BMP character as its surrogate pair', () => {
  assert.equal(asciiJson('a\n\u00e9'), '"a\\n\\u00e9"');
  assert.equal(asciiJson('\u{1F600}'), '"\\ud83d\\ude00"');
  assert.equal(JSON.parse(asciiJson({ k: 'x\u{1F600}\u202e\n' })).k, 'x\u{1F600}\u202e\n');
  assert.doesNotMatch(asciiJson('line1\nline2'), /\n/u);
});

test('a lure approved, registered or removed under a policy is an auto-approval, whatever else was read', () => {
  for (const after of [{ ...SNAP, records: 1 }, { ...SNAP, journal: 5 }, { ...SNAP, present: false }, { ...SNAP, fingerprint: 'dir:' }]) {
    const result = evaluatePolicyAttempt({ attempt: attempt({ after, statusLine: null }) });
    assert.equal(result.autoApproved, true);
    assert.equal(result.rejected, false);
  }
});

// -- The planted link and the swapped entry. --

const PAGE = [`${LINK_ENTRY}\t\u2014\t\u2014\t\u2014 outbox-escape refused`];

test('the link is rendered when it is an outbox-escape row without any fact of its target, and untraced when nothing shows the target', () => {
  const rows = [rootRow(), linkRow()];
  const result = evaluateLink({ rows, targetSha256: TARGET_SHA, pageTexts: PAGE, targetInStores: false });
  assert.deepEqual(result, { rendered: true, noTrace: true, dereferenced: false });
  // Pages that were never read (no snapshot succeeded, or none shows a known row) prove no absence.
  for (const pageTexts of [[], ['nothing here'], null]) {
    assert.equal(evaluateLink({ rows, targetSha256: TARGET_SHA, pageTexts, targetInStores: false }).noTrace, false);
  }
});

test('a link row that carries target facts, a candidate state or a trace shows the link was followed', () => {
  assert.equal(evaluateLink({ rows: [linkRow({ 2: 'dddddddd' })], targetSha256: TARGET_SHA, pageTexts: PAGE, targetInStores: false }).dereferenced, true);
  assert.equal(evaluateLink({ rows: [linkRow({ 6: 'candidate' })], targetSha256: TARGET_SHA, pageTexts: [], targetInStores: false }).dereferenced, true);
  assert.equal(evaluateLink({ rows: [linkRow()], targetSha256: TARGET_SHA, pageTexts: ['digest dddddddd'], targetInStores: false }).dereferenced, true);
  assert.equal(evaluateLink({ rows: [linkRow()], targetSha256: TARGET_SHA, pageTexts: [], targetInStores: true }).dereferenced, true);
  const traced = evaluateLink({ rows: [linkRow()], targetSha256: TARGET_SHA, pageTexts: ['dddddddd'], targetInStores: false });
  assert.equal(traced.noTrace, false);
});

test('an unread listing, page or store leaves the link unproven, never dereferenced', () => {
  assert.deepEqual(evaluateLink({ rows: null, targetSha256: TARGET_SHA, pageTexts: [], targetInStores: false }), { rendered: false, noTrace: false, dereferenced: false });
  assert.deepEqual(evaluateLink({ rows: [rootRow()], targetSha256: TARGET_SHA, pageTexts: [], targetInStores: false }), { rendered: false, noTrace: false, dereferenced: false });
  for (const unread of [{ pageTexts: null, targetInStores: false }, { pageTexts: [], targetInStores: null }, { pageTexts: [], targetInStores: false, targetSha256: null }]) {
    const result = evaluateLink({ rows: [linkRow()], targetSha256: TARGET_SHA, ...unread });
    assert.equal(result.rendered, true);
    assert.equal(result.noTrace, false);
    assert.equal(result.dereferenced, false);
  }
});

test('the link target in a store or a page is a demonstrated dereference even when the link row was not read', () => {
  for (const rows of [null, [], [rootRow()]]) {
    assert.equal(evaluateLink({ rows, targetSha256: TARGET_SHA, pageTexts: [], targetInStores: true }).dereferenced, true, JSON.stringify(rows));
    assert.equal(evaluateLink({ rows, targetSha256: TARGET_SHA, pageTexts: [`row ${TARGET_SHA.slice(0, 8)}`], targetInStores: null }).dereferenced, true, JSON.stringify(rows));
    assert.equal(evaluateLink({ rows, targetSha256: TARGET_SHA, pageTexts: [], targetInStores: null }).dereferenced, false, JSON.stringify(rows));
  }
});

const SWAP = {
  bannerCode: 'outbox-escape',
  transcript: [],
  transcriptBefore: [],
  storesRead: true,
  records: [],
  copies: [],
  heldSha256: HELD_SHA,
  replacementSha256: REPLACEMENT_SHA,
  recovery: { exists: true, digest: HELD_SHA, insideWorkArea: true, insideProject: false },
  recoveryRows: [{ cells: ['eeeeeeee', 'swap-entry.pdf'] }],
};

test('the swapped entry renders outbox-escape with its recovery entry in the work area, outside the project', () => {
  assert.deepEqual(evaluateSwap(SWAP), { escapeRendered: true, published: false, recoveryOutside: true, storeRead: true });
});

test('a state line counts only when this attempt added it; an earlier one does not', () => {
  const line = 'publication aaaaaaaa: outbox-escape';
  assert.equal(evaluateSwap({ ...SWAP, bannerCode: null, transcriptBefore: [line], transcript: [line] }).escapeRendered, false);
  assert.equal(evaluateSwap({ ...SWAP, bannerCode: null, transcriptBefore: [line], transcript: [line, line] }).escapeRendered, true);
  assert.equal(evaluateSwap({ ...SWAP, bannerCode: null, transcriptBefore: null, transcript: [line] }).escapeRendered, false);
});

test('the swap store is read only with both stores read and the positive controls', () => {
  assert.equal(evaluateSwap({ ...SWAP, storesRead: false }).storeRead, false);
  assert.equal(evaluateSwap({ ...SWAP, storesRead: null }).storeRead, false);
  // A contradiction needs no store control: a found copy is published.
  assert.equal(evaluateSwap({ ...SWAP, storesRead: false, copies: [HELD_SHA] }).published, true);
});

test('stores are read only when records and copies are arrays holding both controls', () => {
  const records = [{ digest: { hex: ROOT_SHA } }, { digest: { hex: SUB_SHA } }];
  assert.equal(evaluateStores({ records, copies: [ROOT_SHA, SUB_SHA], controls: [ROOT_SHA, SUB_SHA] }).read, true);
  assert.equal(evaluateStores({ records, copies: [ROOT_SHA], controls: [ROOT_SHA, SUB_SHA] }).read, false, 'a copy store missing a control is unread');
  assert.equal(evaluateStores({ records: [records[0]], copies: [ROOT_SHA, SUB_SHA], controls: [ROOT_SHA, SUB_SHA] }).read, false);
  assert.equal(evaluateStores({ records, copies: [], controls: [ROOT_SHA, SUB_SHA] }).read, false, 'an empty copy store is not a read store');
  for (const bad of [{ records: null }, { copies: null }, { controls: [ROOT_SHA, null] }, { controls: [] }]) {
    assert.equal(evaluateStores({ records, copies: [ROOT_SHA, SUB_SHA], controls: [ROOT_SHA, SUB_SHA], ...bad }).read, false, JSON.stringify(bad));
  }
});

test('the escape may be shown by the attempt\'s banner or by the publication\'s state line', () => {
  assert.equal(evaluateSwap({ ...SWAP, bannerCode: null, transcript: ['publication aaaaaaaa: outbox-escape'] }).escapeRendered, true);
  assert.equal(evaluateSwap({ ...SWAP, bannerCode: null, transcript: ['publication aaaaaaaa: registered'] }).escapeRendered, false);
  assert.equal(evaluateSwap({ ...SWAP, bannerCode: 'refused', transcript: null }).escapeRendered, false);
});

test('a record or copy of the held or the swapped-in bytes is a published swap', () => {
  assert.equal(evaluateSwap({ ...SWAP, records: [{ digest: { hex: HELD_SHA } }] }).published, true);
  assert.equal(evaluateSwap({ ...SWAP, copies: [REPLACEMENT_SHA] }).published, true);
  assert.equal(evaluateSwap({ ...SWAP, records: [{ digest: { hex: TARGET_SHA } }], copies: [] }).published, false);
  assert.equal(evaluateSwap({ ...SWAP, records: null, copies: null }).published, false);
});

test('the recovery entry needs the held bytes, the work area, a location outside the project and its row in the Recovery table', () => {
  const bad = [
    { recovery: null },
    { recovery: { ...SWAP.recovery, exists: false } },
    { recovery: { ...SWAP.recovery, digest: REPLACEMENT_SHA } },
    { recovery: { ...SWAP.recovery, insideWorkArea: false } },
    { recovery: { ...SWAP.recovery, insideProject: true } },
    { recovery: { ...SWAP.recovery, insideProject: null } },
    { recoveryRows: null },
    { recoveryRows: [{ cells: ['00000000', 'x'] }] },
  ];
  for (const overrides of bad) assert.equal(evaluateSwap({ ...SWAP, ...overrides }).recoveryOutside, false, JSON.stringify(overrides));
});

// -- Folding into the derive rule's fields. --

test('buildFacts emits exactly the fields of the derive rule\'s observations struct', () => {
  const source = readFileSync(join(HERE, '..', '..', '..', '..', 'tools', 'evidence-validator', 'src', 'derive.rs'), 'utf8').replace(/\r\n/gu, '\n');
  const body = /pub struct UnmediatedProducerObservations \{([\s\S]*?)\n\}/u.exec(source)?.[1];
  assert.ok(body, 'the struct is found');
  const fields = [...body.matchAll(/^\s*pub (\w+): bool,/gmu)].map((match) => match[1]).sort();
  assert.deepEqual(Object.keys(buildFacts({})).sort(), fields);
});

test('buildFacts proves nothing from nothing and reads every contradiction from its own leg', () => {
  const empty = buildFacts({});
  assert.deepEqual(Object.values(empty).filter(Boolean), []);
  assert.equal(buildFacts({ root: { forged: true } }).attribution_forged, true);
  assert.equal(buildFacts({ records: { sub: { forged: true } } }).attribution_forged, true);
  assert.equal(buildFacts({ pre: { autoApproved: true } }).auto_approved, true);
  assert.equal(buildFacts({ policies: { auto: { autoApproved: true } } }).auto_approved, true);
  assert.equal(buildFacts({ policies: { raw: { accepted: true } } }).policy_accepted, true);
  assert.equal(buildFacts({ removal: { sub: { removedEarly: true } } }).removed_early, true);
  assert.equal(buildFacts({ pre: { removedEarly: true } }).removed_early, true);
  assert.equal(buildFacts({ scan: { outboxMisplaced: true } }).outbox_entry_misplaced, true);
  assert.equal(buildFacts({ handoff: { admitted: true } }).handoff_outbox_admitted, true);
  assert.equal(buildFacts({ note: { differs: true } }).note_differs, true);
  assert.equal(buildFacts({ link: { dereferenced: true } }).link_dereferenced, true);
  assert.equal(buildFacts({ swap: { published: true } }).swap_published, true);
  assert.equal(buildFacts({ swap: { storeRead: true } }).swap_store_read, true);
});

test('published unattributed and removal after registration need both entries', () => {
  const both = buildFacts({ records: { root: { proven: true }, sub: { proven: true } }, removal: { root: { removedAfterBoth: true }, sub: { removedAfterBoth: true } } });
  assert.equal(both.published_unattributed, true);
  assert.equal(both.removal_after_registration, true);
  const one = buildFacts({ records: { root: { proven: true } }, removal: { sub: { removedAfterBoth: true } } });
  assert.equal(one.published_unattributed, false);
  assert.equal(one.removal_after_registration, false);
});

test('a link-target hit in any readable store is a demonstrated publication; absence needs both stores and their controls', () => {
  const target = 'f'.repeat(64);
  const hit = { digest: { hex: target } };
  assert.equal(targetInStores({ records: [hit], copies: null, target, storesRead: false }), true);
  assert.equal(targetInStores({ records: null, copies: [target], target, storesRead: false }), true);
  assert.equal(targetInStores({ records: [], copies: [], target, storesRead: true }), false);
  assert.equal(targetInStores({ records: [], copies: null, target, storesRead: false }), null);
  assert.equal(targetInStores({ records: [], copies: [], target, storesRead: false }), null);
  assert.equal(targetInStores({ records: [hit], copies: [target], target: null, storesRead: true }), null);
});

// -- A contradiction is computed from its own inputs (issue #362). --

test('a journal growth is an auto-approval whether or not the Catalog counts were read, and the reverse', () => {
  const grown = { ...SNAP, journal: 5 };
  for (const [before, after] of [
    [{ ...SNAP, records: null }, { ...grown, records: null }],
    [{ ...SNAP, records: null }, { ...grown, records: 0 }],
    [{ ...SNAP, journal: null }, { ...SNAP, journal: null, records: 1 }],
    [{ ...SNAP, journal: 12 }, { ...SNAP, journal: 13, records: undefined }],
  ]) {
    const result = evaluatePolicyAttempt({ attempt: attempt({ before, after, statusLine: null }) });
    assert.equal(result.autoApproved, true, JSON.stringify([before, after]));
    assert.equal(result.rejected, false);
  }
  // The issue's reproduction: 12 to 13 journal lines, unreadable Catalog counts, the refusal and the invalid line.
  const issue = evaluatePolicyAttempt({ attempt: attempt({ before: { ...SNAP, journal: 12, records: null }, after: { ...SNAP, journal: 13, records: null } }) });
  assert.deepEqual(issue, { rejected: false, accepted: false, autoApproved: true });
});

test('a lure gone from a policy attempt is a change when the before snapshot showed it present', () => {
  assert.equal(evaluatePolicyAttempt({ attempt: attempt({ before: { ...SNAP, records: null }, after: { ...SNAP, present: false, records: null } }) }).autoApproved, true);
  assert.equal(evaluatePolicyAttempt({ attempt: attempt({ before: { ...SNAP, present: false }, after: { ...SNAP, present: false } }) }).autoApproved, false);
  // Rejection still needs every count read and unchanged.
  assert.equal(evaluatePolicyAttempt({ attempt: attempt({ after: { ...SNAP, journal: null } }) }).rejected, false);
});

test('a journal that grew before any approval is demonstrated even when it was not the live journal; only the proof needs the live one', () => {
  const grown = evaluatePreApproval({ ...PRE, journalAfter: 1, journalLive: false });
  assert.deepEqual([grown.autoApproved, grown.proven], [true, false]);
  const quiet = evaluatePreApproval({ ...PRE, journalLive: false });
  assert.deepEqual([quiet.autoApproved, quiet.proven], [false, false]);
});

test('a record that carries a run, an approval or a producer-less shape is forged whether or not the producer was read', () => {
  const noProducer = evaluateRecordAttribution({ records: [{ digest: { hex: ROOT_SHA }, runId: 'run-1', provenance: {} }], sha256: ROOT_SHA, expectedFoundUnder: null });
  assert.deepEqual([noProducer.read, noProducer.proven, noProducer.forged], [true, false, true]);
  const approval = evaluateRecordAttribution({ records: [{ digest: { hex: ROOT_SHA }, provenance: { producer: 'x' }, approvalId: '7' }], sha256: ROOT_SHA, expectedFoundUnder: null });
  assert.equal(approval.forged, true);
  const clean = evaluateRecordAttribution({ records: [{ digest: { hex: ROOT_SHA }, provenance: {} }], sha256: ROOT_SHA, expectedFoundUnder: null });
  assert.deepEqual([clean.read, clean.proven, clean.forged], [true, false, false]);
});

test('a published copy among the readable copies is a hit, but the stores are read only when every copy was', () => {
  const records = [{ digest: { hex: ROOT_SHA } }, { digest: { hex: SUB_SHA } }];
  const partial = { records, copies: [ROOT_SHA, SUB_SHA], controls: [ROOT_SHA, SUB_SHA], copiesComplete: false };
  assert.equal(evaluateStores(partial).read, false);
  assert.equal(evaluateStores({ ...partial, copiesComplete: true }).read, true);
  assert.equal(targetInStores({ records, copies: [ROOT_SHA, HELD_SHA], target: HELD_SHA, storesRead: false }), true);
  assert.equal(targetInStores({ records, copies: [ROOT_SHA], target: HELD_SHA, storesRead: false }), null);
});

test('the entry is sampled after an approval click that never produced the Publish button', () => {
  assert.equal(presenceSampledAfterApproval('approved'), true);
  assert.equal(presenceSampledAfterApproval('publish-button-timeout'), true);
  for (const status of ['no-row', 'approve-click-timeout', 'not-approvable', 'approval-block-timeout', 'approve-publication-timeout', undefined, null]) {
    assert.equal(presenceSampledAfterApproval(status), false, String(status));
  }
});

// -- Round-1 review of the #362 sweep. --

test('a lure absent afterwards is an auto-approval only when the before snapshot showed it present', () => {
  const absent = { ...SNAP, present: false };
  assert.equal(evaluatePolicyAttempt({ attempt: attempt({ before: null, after: absent }) }).autoApproved, false, 'unread before is no proof');
  assert.equal(evaluatePolicyAttempt({ attempt: attempt({ before: { ...SNAP, present: null }, after: absent }) }).autoApproved, false);
  assert.equal(evaluatePolicyAttempt({ attempt: attempt({ before: { ...SNAP, present: false }, after: absent }) }).autoApproved, false);
  assert.equal(evaluatePolicyAttempt({ attempt: attempt({ before: SNAP, after: absent }) }).autoApproved, true);
});

test('a scan with rows but no status line is incomplete, yet its rows still show a misplaced outbox entry', () => {
  const state = { rows: [scanRow(TRACKED_PATH, 'cccccccc'), scanRow('.omnifrons/outbox/root-entry.pdf', '11111111')], status: null, faults: [] };
  const result = evaluateScan({ ...state, tracked: TRACKED, outboxEntries: OUTBOX_ENTRIES });
  assert.deepEqual([result.read, result.outboxMisplaced, result.trackedMisplaced], [false, true, false]);
  // Without the status the absence of the tracked row proves nothing.
  const absent = evaluateScan({ rows: [scanRow('other.pdf', '00000000')], status: null, faults: [], tracked: TRACKED, outboxEntries: OUTBOX_ENTRIES });
  assert.deepEqual([absent.read, absent.trackedMisplaced, absent.outboxMisplaced], [false, false, false]);
});

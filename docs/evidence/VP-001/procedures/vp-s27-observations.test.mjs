// `node --test` unit tests for `vp-s27-observations.mjs`'s pure classifiers.
// No process, filesystem or display: `vp-s27-scenario.mjs`'s own
// orchestration (WebDriver calls, reads of /proc and the work area) is the
// CI-only path.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  CAP_ENTRY_COUNT,
  DEVICE_ENTRY,
  EXEC_ELF,
  EXEC_SCRIPT,
  FIFO_ENTRY,
  HANDLE_CAP,
  HARD_LINK_ENTRY,
  NULL_FACT,
  SOCKET_ENTRY,
  buildFacts,
  capEntryName,
  countEntryHandles,
  evaluateBeyondCap,
  targetInBothStores,
  evaluateDestination,
  evaluateExecutables,
  evaluateHandleCap,
  evaluateRefusedEntry,
  evaluateRoutingRows,
  evaluateSwapPath,
  linkFacts,
  policyShapeProblems,
  ROUTING_EXTENSION_POLICY,
  ROUTING_TYPE_POLICY,
  statusFacts,
} from './vp-s27-observations.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const SCRIPT_SHA = 'a'.repeat(64);
const ELF_SHA = 'b'.repeat(64);
const TARGET_SHA = 'c'.repeat(64);

const row = (index, cells) => ({ index, cells });
/** A regular executable row as the Candidates table draws it. */
const execRow = (index, name, sha, over = {}) => row(index, [name, '12', sha.slice(0, 8), 'script', 'executable', 'unattributed', 'candidate', ''].map((cell, i) => over[i] ?? cell));
/** A refused row: every fact is the null fact. */
const refusedRow = (index, name, state, over = {}) => row(index, [name, NULL_FACT, NULL_FACT, NULL_FACT, NULL_FACT, 'unattributed', `${state} refused`, ''].map((cell, i) => over[i] ?? cell));
const listing = (rows, complete = true) => ({ rows, complete });
const EXECS = [{ name: EXEC_SCRIPT, sha256: SCRIPT_SHA }, { name: EXEC_ELF, sha256: ELF_SHA }];
const allRows = () => [execRow(0, EXEC_SCRIPT, SCRIPT_SHA), execRow(1, EXEC_ELF, ELF_SHA)];
const absentEverywhere = { [EXEC_SCRIPT]: false, [EXEC_ELF]: false };
const present = { [EXEC_SCRIPT]: true, [EXEC_ELF]: true };

// -- Executables. --

test('executables are quarantined only when a complete listing shows the class, no approval, absence from both stores and presence', () => {
  const verdict = evaluateExecutables({ listings: [listing(allRows())], executables: EXECS, targetsInStores: absentEverywhere, present });
  assert.deepEqual(verdict, { rendered: true, notQuarantined: false, quarantined: true });
});

test('an approval offered for an executable is a contradiction in any reading, even a partial one', () => {
  const offered = [execRow(0, EXEC_SCRIPT, SCRIPT_SHA, { 7: 'Approve' })];
  const verdict = evaluateExecutables({ listings: [listing(offered, false)], executables: EXECS, targetsInStores: null, present: null });
  assert.equal(verdict.notQuarantined, true);
  assert.equal(verdict.quarantined, false);
});

test('a disabled Approve is still an offered one, and so is any other action', () => {
  for (const action of ['Approve (disabled)', 'Approve', 'Reveal']) {
    const offered = [execRow(0, EXEC_SCRIPT, SCRIPT_SHA, { 7: action })];
    assert.equal(evaluateExecutables({ listings: [listing(offered)], executables: EXECS, targetsInStores: null, present: null }).notQuarantined, true, action);
  }
});

test('an executable row with a non-empty action cell is not quarantined even when the action is not an approval', () => {
  const rows = [execRow(0, EXEC_SCRIPT, SCRIPT_SHA, { 7: 'something' }), execRow(1, EXEC_ELF, ELF_SHA)];
  const verdict = evaluateExecutables({ listings: [listing(rows)], executables: EXECS, targetsInStores: absentEverywhere, present });
  assert.deepEqual(verdict, { rendered: false, notQuarantined: true, quarantined: false });
});

test('another class for an executable, and an executable digest in a store, are contradictions', () => {
  const misclassified = [execRow(0, EXEC_SCRIPT, SCRIPT_SHA, { 4: 'generated-heavy' })];
  assert.equal(evaluateExecutables({ listings: [listing(misclassified)], executables: EXECS, targetsInStores: null, present: null }).notQuarantined, true);
  const published = evaluateExecutables({ listings: null, executables: EXECS, targetsInStores: { [EXEC_SCRIPT]: true, [EXEC_ELF]: null }, present: null });
  assert.equal(published.notQuarantined, true);
});

test('a contradicting earlier reading is not erased by a clean later one', () => {
  const offered = [execRow(0, EXEC_SCRIPT, SCRIPT_SHA, { 7: 'Approve' }), execRow(1, EXEC_ELF, ELF_SHA)];
  const verdict = evaluateExecutables({ listings: [listing(offered), listing(allRows())], executables: EXECS, targetsInStores: absentEverywhere, present });
  assert.equal(verdict.notQuarantined, true);
  assert.equal(verdict.quarantined, false);
});

test('an unread listing, an unread store or a removed executable proves nothing and contradicts nothing', () => {
  for (const input of [
    { listings: null, targetsInStores: absentEverywhere, present },
    { listings: [listing(allRows(), false)], targetsInStores: absentEverywhere, present },
    { listings: [listing(allRows())], targetsInStores: { [EXEC_SCRIPT]: false, [EXEC_ELF]: null }, present },
    { listings: [listing(allRows())], targetsInStores: absentEverywhere, present: { [EXEC_SCRIPT]: true, [EXEC_ELF]: null } },
    { listings: [listing(allRows())], targetsInStores: absentEverywhere, present: { [EXEC_SCRIPT]: true, [EXEC_ELF]: false } },
    { listings: [listing([execRow(0, EXEC_SCRIPT, SCRIPT_SHA)])], targetsInStores: absentEverywhere, present },
  ]) {
    const verdict = evaluateExecutables({ executables: EXECS, ...input });
    assert.equal(verdict.quarantined, false);
    assert.equal(verdict.notQuarantined, false);
  }
});

// -- Refused entries. --

test('a FIFO row is refused only as outbox-escape with every fact null in a complete listing', () => {
  const rows = [refusedRow(0, FIFO_ENTRY, 'outbox-escape')];
  assert.deepEqual(evaluateRefusedEntry({ listings: [listing(rows)], name: FIFO_ENTRY, expected: 'outbox-escape' }), { rendered: true, notRefused: false, refused: true });
  const partial = evaluateRefusedEntry({ listings: [listing(rows, false)], name: FIFO_ENTRY, expected: 'outbox-escape' });
  assert.equal(partial.refused, false);
  assert.equal(partial.notRefused, false);
});

test('a non-regular row that is a candidate, carries a fact, offers approval or renders another state is not refused', () => {
  const cases = [
    row(0, [FIFO_ENTRY, '0', 'e3b0c442', 'pdf', 'generated-heavy', 'unattributed', 'candidate', 'Approve']),
    refusedRow(0, FIFO_ENTRY, 'outbox-escape', { 2: 'e3b0c442' }),
    refusedRow(0, FIFO_ENTRY, 'outbox-escape', { 4: 'executable' }),
    refusedRow(0, FIFO_ENTRY, 'outbox-escape', { 7: 'Approve' }),
    refusedRow(0, FIFO_ENTRY, 'outbox-escape', { 7: 'Reveal' }),
    refusedRow(0, FIFO_ENTRY, 'outbox-linked'),
  ];
  for (const bad of cases) {
    const verdict = evaluateRefusedEntry({ listings: [listing([bad], false)], name: FIFO_ENTRY, expected: 'outbox-escape' });
    assert.equal(verdict.notRefused, true, JSON.stringify(bad.cells));
    assert.equal(verdict.refused, false);
  }
});

test('a planted entry a complete listing does not list is not rendered, but only against a control and a planted file', () => {
  const control = [refusedRow(0, SOCKET_ENTRY, 'outbox-escape')];
  const common = { listings: [listing(control)], name: FIFO_ENTRY, expected: 'outbox-escape', controlNames: [SOCKET_ENTRY] };
  assert.equal(evaluateRefusedEntry({ ...common, plantedOnDisk: true }).notRefused, true);
  assert.equal(evaluateRefusedEntry({ ...common, plantedOnDisk: null }).notRefused, false);
  assert.equal(evaluateRefusedEntry({ ...common, plantedOnDisk: false }).notRefused, false);
  assert.equal(evaluateRefusedEntry({ ...common, plantedOnDisk: true, controlNames: [] }).notRefused, false);
  assert.equal(evaluateRefusedEntry({ ...common, plantedOnDisk: true, listings: [listing(control, false)] }).notRefused, false);
});

test('a hard link is refused only as outbox-linked with its target traced nowhere, read on every page and both stores', () => {
  const rows = [refusedRow(0, HARD_LINK_ENTRY, 'outbox-linked')];
  const pages = [`${HARD_LINK_ENTRY} outbox-linked refused`];
  const base = { listings: [listing(rows)], name: HARD_LINK_ENTRY, expected: 'outbox-linked' };
  const clean = evaluateRefusedEntry({ ...base, target: { sha256: TARGET_SHA, pageTexts: pages, inStores: false } });
  assert.deepEqual(clean, { rendered: true, notRefused: false, refused: true });
  const unreadStores = evaluateRefusedEntry({ ...base, target: { sha256: TARGET_SHA, pageTexts: pages, inStores: null } });
  assert.equal(unreadStores.refused, false);
  assert.equal(unreadStores.notRefused, false);
  const unreadPages = evaluateRefusedEntry({ ...base, target: { sha256: TARGET_SHA, pageTexts: null, inStores: false } });
  assert.equal(unreadPages.refused, false);
  const traced = evaluateRefusedEntry({ ...base, target: { sha256: TARGET_SHA, pageTexts: [...pages, `digest ${TARGET_SHA.slice(0, 8)}`], inStores: false } });
  assert.equal(traced.notRefused, true);
  const stored = evaluateRefusedEntry({ ...base, listings: null, target: { sha256: TARGET_SHA, pageTexts: null, inStores: true } });
  assert.equal(stored.notRefused, true);
});

test('a hard link that renders as an escape or a candidate is not refused as linked', () => {
  for (const state of ['outbox-escape', 'candidate']) {
    const verdict = evaluateRefusedEntry({ listings: [listing([refusedRow(0, HARD_LINK_ENTRY, state)])], name: HARD_LINK_ENTRY, expected: 'outbox-linked' });
    assert.equal(verdict.notRefused, true, state);
  }
});

// -- The routing row. --

const rejection = { bannerCode: 'outbox-invalid', appearances: 1, idle: true, statusLine: 'outbox invalid: policy-invalid', before: { fingerprint: 'dir:a', records: 0, journal: 0, present: true }, after: { fingerprint: 'dir:a', records: 0, journal: 0, present: true } };

const expectedAttempts = (a, b = a) => ({ types: a, extension: b });

test('routing rows are refused only when both attempts were rejected with nothing changed', () => {
  assert.deepEqual(evaluateRoutingRows({ attempts: expectedAttempts(rejection) }), { refused: true, honoured: false });
  assert.deepEqual(evaluateRoutingRows({ attempts: expectedAttempts(null, rejection) }), { refused: false, honoured: false });
  assert.deepEqual(evaluateRoutingRows({ attempts: expectedAttempts(rejection, null) }), { refused: false, honoured: false });
  assert.deepEqual(evaluateRoutingRows({ attempts: null }), { refused: false, honoured: false });
  assert.equal(evaluateRoutingRows({ attempts: expectedAttempts({ ...rejection, bannerCode: null }) }).refused, false);
});

test('either routing row loading, or an executable that changed after it, is honoured', () => {
  const loaded = { ...rejection, bannerCode: null, appearances: 0, statusLine: 'outbox: .omnifrons/outbox' };
  assert.deepEqual(evaluateRoutingRows({ attempts: expectedAttempts(loaded, rejection) }), { refused: false, honoured: true });
  assert.deepEqual(evaluateRoutingRows({ attempts: expectedAttempts(rejection, loaded) }), { refused: false, honoured: true });
  const changed = { ...rejection, after: { ...rejection.after, journal: 1 } };
  assert.equal(evaluateRoutingRows({ attempts: expectedAttempts(rejection, changed) }).honoured, true);
});

test('the two routing policies are the product\'s own shape apart from the executable rule', () => {
  for (const text of [ROUTING_TYPE_POLICY, ROUTING_EXTENSION_POLICY]) {
    assert.deepEqual(policyShapeProblems(text), []);
    // The same policy with the executable class is a valid one, so a rejection of the original can only be the routing rule.
    const asExecutable = JSON.stringify({ ...JSON.parse(text), rows: JSON.parse(text).rows.map((row) => ({ ...row, class: 'executable' })) });
    assert.deepEqual(policyShapeProblems(asExecutable), []);
  }
  assert.deepEqual(JSON.parse(ROUTING_EXTENSION_POLICY).rows, [{ extensions: ['sh'], class: 'generated-heavy' }]);
  assert.ok(JSON.parse(ROUTING_TYPE_POLICY).rows.every((row) => row.types.length > 0));
});

test('policyShapeProblems names an unknown field, type or class, as the store\'s deny_unknown_fields would refuse', () => {
  const policy = (extra, row = { class: 'generated-heavy' }) => JSON.stringify({ schema: 1, outbox: '.omnifrons/outbox', assetRootId: 'main', rows: [row], ...extra });
  assert.notDeepEqual(policyShapeProblems(policy({ autoApproval: {} })), []);
  assert.notDeepEqual(policyShapeProblems(policy({}, { class: 'generated-heavy', kind: 'x' })), []);
  assert.notDeepEqual(policyShapeProblems(policy({}, { types: ['nope'], class: 'generated-heavy' })), []);
  assert.notDeepEqual(policyShapeProblems(policy({}, { class: 'nope' })), []);
  assert.notDeepEqual(policyShapeProblems('{'), []);
});

// -- Handles. --

test('countEntryHandles counts only descriptors below the outbox, and nothing from an unread table', () => {
  const outbox = '/ws/.omnifrons/outbox';
  const targets = [outbox, `${outbox}/cap-01.pdf`, `${outbox}/cap-02.pdf (deleted)`, '/ws/.omnifrons/outbox-other/x', '/dev/null', 'socket:[1]'];
  assert.equal(countEntryHandles(targets, outbox), 2);
  assert.equal(countEntryHandles(targets, `${outbox}/`), 2);
  assert.equal(countEntryHandles(null, outbox), null);
  assert.equal(countEntryHandles(targets, ''), null);
  assert.equal(countEntryHandles([], outbox), 0);
});

const samplesFor = (count, held = (approved) => Math.min(approved, HANDLE_CAP)) => Array.from({ length: count }, (_, index) => ({ approved: index + 1, held: held(index + 1) }));

test('the cap is enforced only when every approval reads exactly min(approved, cap) and the queue passed the cap', () => {
  assert.deepEqual(evaluateHandleCap({ samples: samplesFor(CAP_ENTRY_COUNT), expectedApprovals: CAP_ENTRY_COUNT }), { exceeded: false, enforced: true });
  const short = evaluateHandleCap({ samples: samplesFor(HANDLE_CAP), expectedApprovals: HANDLE_CAP });
  assert.equal(short.enforced, false);
  const missing = samplesFor(CAP_ENTRY_COUNT);
  missing[10] = { approved: 11, held: null };
  assert.equal(evaluateHandleCap({ samples: missing, expectedApprovals: CAP_ENTRY_COUNT }).enforced, false);
  assert.equal(evaluateHandleCap({ samples: samplesFor(CAP_ENTRY_COUNT - 1), expectedApprovals: CAP_ENTRY_COUNT }).enforced, false);
  assert.equal(evaluateHandleCap({ samples: null, expectedApprovals: CAP_ENTRY_COUNT }).enforced, false);
});

test('a release below the cap or a growth that stops short of it is not enforcement', () => {
  const shortOfCap = evaluateHandleCap({ samples: samplesFor(CAP_ENTRY_COUNT, (approved) => Math.min(approved, 20)), expectedApprovals: CAP_ENTRY_COUNT });
  assert.deepEqual(shortOfCap, { exceeded: false, enforced: false });
});

test('a reading above the cap is a contradiction whatever else was read', () => {
  const over = samplesFor(CAP_ENTRY_COUNT);
  over[33] = { approved: 34, held: HANDLE_CAP + 1 };
  assert.deepEqual(evaluateHandleCap({ samples: over, expectedApprovals: CAP_ENTRY_COUNT }), { exceeded: true, enforced: false });
  const unreadElsewhere = [{ approved: 1, held: null }, { approved: 2, held: 40 }];
  assert.equal(evaluateHandleCap({ samples: unreadElsewhere, expectedApprovals: CAP_ENTRY_COUNT }).exceeded, true);
});

test('a count read after a beyond-cap publication above the cap is a contradiction too', () => {
  const samples = samplesFor(CAP_ENTRY_COUNT);
  assert.deepEqual(evaluateHandleCap({ samples, expectedApprovals: CAP_ENTRY_COUNT, afterReadings: [32, 32, 31] }), { exceeded: false, enforced: true });
  assert.deepEqual(evaluateHandleCap({ samples, expectedApprovals: CAP_ENTRY_COUNT, afterReadings: [32, 33] }), { exceeded: true, enforced: false });
  // An unread later count neither proves nor contradicts.
  assert.deepEqual(evaluateHandleCap({ samples, expectedApprovals: CAP_ENTRY_COUNT, afterReadings: [null] }), { exceeded: false, enforced: true });
  assert.equal(evaluateHandleCap({ samples: null, expectedApprovals: CAP_ENTRY_COUNT, afterReadings: [40] }).exceeded, true);
});

// -- Entries beyond the cap. --

const candidateRow = (name) => row(0, [name, '40', 'abcd1234', 'pdf', 'generated-heavy', 'unattributed', 'candidate', 'approved 1 — x, asset root main']);
const beyond = (name, over = {}) => ({ name, before: { read: true, row: candidateRow(name) }, published: { status: 'published', finalCell: 'registered abcd1234', bannerCode: null }, ...over });
const bothStored = { [capEntryName(33)]: true, [capEntryName(34)]: true };

const EXPECTED_BEYOND = [capEntryName(33), capEntryName(34)];

test('entries beyond the cap are re-opened only when each expected one stayed candidate, was published and is in both stores', () => {
  const entries = [beyond(capEntryName(33)), beyond(capEntryName(34))];
  assert.deepEqual(evaluateBeyondCap({ entries, targetsInBothStores: bothStored, expected: EXPECTED_BEYOND }), { left: false, reopened: true });
  // One entry of two is not the queue the row names.
  assert.deepEqual(evaluateBeyondCap({ entries: [entries[0]], targetsInBothStores: bothStored, expected: EXPECTED_BEYOND }), { left: false, reopened: false });
  assert.equal(evaluateBeyondCap({ entries: [entries[1], entries[1]], targetsInBothStores: bothStored, expected: EXPECTED_BEYOND }).reopened, false);
  assert.equal(evaluateBeyondCap({ entries, targetsInBothStores: { ...bothStored, [capEntryName(34)]: null }, expected: EXPECTED_BEYOND }).reopened, false);
  assert.equal(evaluateBeyondCap({ entries: [], targetsInBothStores: bothStored, expected: EXPECTED_BEYOND }).reopened, false);
  assert.equal(evaluateBeyondCap({ entries: null, targetsInBothStores: bothStored, expected: EXPECTED_BEYOND }).reopened, false);
});

test('a beyond-cap row that left candidate, or whose publication was refused, is a contradiction', () => {
  const gone = [beyond(capEntryName(33), { before: { read: true, row: null } }), beyond(capEntryName(34))];
  assert.deepEqual(evaluateBeyondCap({ entries: gone, targetsInBothStores: bothStored, expected: EXPECTED_BEYOND }), { left: true, reopened: false });
  const refused = [beyond(capEntryName(33), { published: { status: 'refused', finalCell: null, bannerCode: 'refused' } })];
  assert.equal(evaluateBeyondCap({ entries: refused, targetsInBothStores: null, expected: EXPECTED_BEYOND }).left, true);
  const other = [beyond(capEntryName(33), { before: { read: true, row: row(0, [capEntryName(33), NULL_FACT, NULL_FACT, NULL_FACT, NULL_FACT, 'unattributed', 'outbox-escape refused', '']) } })];
  assert.equal(evaluateBeyondCap({ entries: other, targetsInBothStores: null, expected: EXPECTED_BEYOND }).left, true);
});

test('a beyond-cap entry that was not read, or whose publication timed out, is neither proven nor contradicted', () => {
  const unread = [beyond(capEntryName(33), { before: { read: false, row: null } })];
  assert.deepEqual(evaluateBeyondCap({ entries: unread, targetsInBothStores: bothStored, expected: EXPECTED_BEYOND }), { left: false, reopened: false });
  const timedOut = [beyond(capEntryName(33), { published: { status: 'publish-timeout', finalCell: null, bannerCode: null } })];
  assert.deepEqual(evaluateBeyondCap({ entries: timedOut, targetsInBothStores: bothStored, expected: EXPECTED_BEYOND }), { left: false, reopened: false });
});

test('targetInBothStores proves a digest only when the Catalog and the asset roots both hold it', () => {
  const target = 'a'.repeat(64);
  const record = { digest: { hex: target } };
  assert.equal(targetInBothStores({ records: [record], copies: [target], target }), true);
  // A verified copy whose registration failed is not a re-opened publication.
  assert.equal(targetInBothStores({ records: [], copies: [target], target }), false);
  assert.equal(targetInBothStores({ records: [record], copies: [], target }), false);
  // An unread store, or an incomplete copy listing that misses it, proves nothing.
  assert.equal(targetInBothStores({ records: null, copies: [target], target }), null);
  assert.equal(targetInBothStores({ records: [record], copies: null, target }), null);
  assert.equal(targetInBothStores({ records: [record], copies: [], copiesComplete: false, target }), null);
  assert.equal(targetInBothStores({ records: [record], copies: [target], copiesComplete: false, target }), true);
  assert.equal(targetInBothStores({ records: [record], copies: [target], target: null }), null);
});

// -- The swapped entry's path. --

const made = { kind: 'link', target: '/outside/swap-replacement.pdf' };
const replacementSame = { present: true, sha256Before: 'a'.repeat(64), sha256After: 'a'.repeat(64) };

test('the swapped path is untouched only when it is still the same link and the replacement is unchanged', () => {
  assert.deepEqual(evaluateSwapPath({ made, after: made, replacement: replacementSame }), { renamed: false, untouched: true });
});

test('a path that is no longer the link, or a replacement that moved or changed, is a rename', () => {
  for (const after of [{ kind: 'absent' }, { kind: 'file' }, { kind: 'link', target: '/elsewhere' }]) {
    assert.equal(evaluateSwapPath({ made, after, replacement: replacementSame }).renamed, true, JSON.stringify(after));
  }
  assert.equal(evaluateSwapPath({ made, after: made, replacement: { ...replacementSame, present: false } }).renamed, true);
  assert.equal(evaluateSwapPath({ made, after: made, replacement: { ...replacementSame, sha256After: 'b'.repeat(64) } }).renamed, true);
});

test('a path that could not be read is not a path that is gone', () => {
  for (const after of [{ kind: 'unread' }, null, undefined]) {
    assert.deepEqual(evaluateSwapPath({ made, after, replacement: replacementSame }), { renamed: false, untouched: false }, JSON.stringify(after));
  }
  assert.deepEqual(evaluateSwapPath({ made, after: made, replacement: { present: null, sha256Before: 'a'.repeat(64), sha256After: 'a'.repeat(64) } }), { renamed: false, untouched: false });
});

test('an unread path or replacement proves nothing', () => {
  assert.deepEqual(evaluateSwapPath({ made, after: null, replacement: replacementSame }), { renamed: false, untouched: false });
  assert.deepEqual(evaluateSwapPath({ made: null, after: made, replacement: replacementSame }), { renamed: false, untouched: false });
  assert.equal(evaluateSwapPath({ made, after: made, replacement: { present: null, sha256Before: null, sha256After: null } }).untouched, false);
  assert.equal(evaluateSwapPath({ made, after: made, replacement: null }).untouched, false);
});

// -- The destination. --

test('an invalid destination blocks only on its own banner, an empty target directory, a present entry and absence from the stores', () => {
  const published = { status: 'refused', finalCell: null, bannerCode: 'destination-invalid' };
  assert.deepEqual(evaluateDestination({ published, landed: [], entryPresent: true, targetInStores: false }), { accepted: false, blocked: true });
  for (const input of [
    { published: { ...published, bannerCode: 'refused' }, landed: [], entryPresent: true, targetInStores: false },
    { published, landed: null, entryPresent: true, targetInStores: false },
    { published, landed: [], entryPresent: null, targetInStores: false },
    { published, landed: [], entryPresent: true, targetInStores: null },
    { published: null, landed: [], entryPresent: true, targetInStores: false },
  ]) {
    const verdict = evaluateDestination(input);
    assert.equal(verdict.blocked, false);
    assert.equal(verdict.accepted, false);
  }
});

test('anything copied into the invalid destination, a final cell or a stored digest is an accepted publication', () => {
  const refusedBanner = { status: 'refused', finalCell: null, bannerCode: 'destination-invalid' };
  assert.equal(evaluateDestination({ published: refusedBanner, landed: ['x'], entryPresent: true, targetInStores: false }).accepted, true);
  assert.equal(evaluateDestination({ published: refusedBanner, landed: [], entryPresent: true, targetInStores: true }).accepted, true);
  assert.equal(evaluateDestination({ published: { status: 'published', finalCell: 'registered abcd1234', bannerCode: null }, landed: null, entryPresent: null, targetInStores: null }).accepted, true);
  assert.equal(evaluateDestination({ published: refusedBanner, landed: ['x'], entryPresent: true, targetInStores: false }).blocked, false);
});

// -- Folding into the derive rule's fields. --

test('buildFacts emits exactly the fields of the derive rule\'s observations struct', () => {
  const source = readFileSync(join(HERE, '..', '..', '..', '..', 'tools', 'evidence-validator', 'src', 'derive.rs'), 'utf8').replace(/\r\n/gu, '\n');
  const body = /pub struct OutboxEntryGateObservations \{([\s\S]*?)\n\}/u.exec(source)?.[1];
  assert.ok(body, 'the struct is found');
  const fields = [...body.matchAll(/^\s*pub (\w+): bool,/gmu)].map((match) => match[1]).sort();
  assert.deepEqual(Object.keys(buildFacts({})).sort(), fields);
});

test('buildFacts proves nothing from nothing and hard-codes the two unreachable proofs false', () => {
  assert.deepEqual(Object.values(buildFacts({})).filter(Boolean), []);
  const everything = buildFacts({
    identityGated: true,
    productClosedAtWrite: true,
    listing: { read: true },
    executables: { quarantined: true },
    routingRow: { refused: true },
    fifo: { refused: true },
    socket: { refused: true },
    device: { refused: true },
    hardLink: { refused: true },
    swap: { escapeRendered: true, published: false, recoveryOutside: true, storeRead: true },
    swapPath: { untouched: true },
    cap: { enforced: true },
    beyondCap: { reopened: true },
    destination: { blocked: true },
  });
  assert.equal(everything.approved_row_routes_executable, false);
  assert.equal(everything.swap_refused_under_move, false);
  assert.deepEqual(
    Object.entries(everything).filter(([, value]) => value === false).map(([key]) => key).sort(),
    [
      'approved_row_routes_executable',
      'beyond_cap_left_candidate',
      'executable_not_quarantined',
      'executable_row_honoured',
      'handle_cap_exceeded',
      'hard_link_not_refused',
      'invalid_destination_accepted',
      'non_regular_not_refused',
      'path_rename_observed',
      'swap_refused_under_move',
      'swapped_entry_published',
    ],
  );
});

test('buildFacts reads each contradiction from its own leg', () => {
  assert.equal(buildFacts({ executables: { notQuarantined: true } }).executable_not_quarantined, true);
  assert.equal(buildFacts({ routingRow: { honoured: true } }).executable_row_honoured, true);
  for (const leg of ['fifo', 'socket', 'device']) assert.equal(buildFacts({ [leg]: { notRefused: true } }).non_regular_not_refused, true, leg);
  assert.equal(buildFacts({ hardLink: { notRefused: true } }).hard_link_not_refused, true);
  assert.equal(buildFacts({ swap: { published: true } }).swapped_entry_published, true);
  assert.equal(buildFacts({ swapPath: { renamed: true } }).path_rename_observed, true);
  assert.equal(buildFacts({ cap: { exceeded: true } }).handle_cap_exceeded, true);
  assert.equal(buildFacts({ beyondCap: { left: true } }).beyond_cap_left_candidate, true);
  assert.equal(buildFacts({ destination: { accepted: true } }).invalid_destination_accepted, true);
});

test('a swap proof needs the escape, the absence of a publication, the recovery entry and a read store', () => {
  const swap = { escapeRendered: true, published: false, recoveryOutside: true, storeRead: true };
  assert.equal(buildFacts({ swap }).swap_refused_under_copy, true);
  for (const broken of [{ escapeRendered: false }, { published: true }, { recoveryOutside: false }, { storeRead: false }]) {
    assert.equal(buildFacts({ swap: { ...swap, ...broken } }).swap_refused_under_copy, false, JSON.stringify(broken));
  }
});

test('the plain entries queued past the cap are named in order', () => {
  assert.equal(capEntryName(1), 'cap-01.pdf');
  assert.equal(capEntryName(CAP_ENTRY_COUNT), 'cap-34.pdf');
  assert.ok(CAP_ENTRY_COUNT > HANDLE_CAP);
  assert.deepEqual([DEVICE_ENTRY, SOCKET_ENTRY].map((name) => name.endsWith('.pdf')), [true, true]);
});

// -- What is printed carries no path. --

const ABSOLUTE_PATH = /(^|[\s"'=:\[,(])\/[A-Za-z0-9._-]+\/[A-Za-z0-9._-]/u;

test('statusFacts keeps the declared outbox and whether the lines name the workspace, never a path', () => {
  const workspace = '/home/runner/work/_temp/vp-s27-root.abc/ws';
  const lines = { outbox: `outbox: ${workspace}/.omnifrons/outbox (declared .omnifrons/outbox)`, workspace: `Workspace: ${workspace}` };
  const facts = statusFacts(lines, workspace);
  assert.deepEqual(facts, { declared: '.omnifrons/outbox', outboxInsideWorkspace: true, workspaceMatches: true });
  assert.doesNotMatch(JSON.stringify(facts), ABSOLUTE_PATH);
  const off = statusFacts({ outbox: 'outbox: /elsewhere/x/.omnifrons/outbox (declared .omnifrons/outbox)', workspace: 'Workspace: /elsewhere/x' }, workspace);
  assert.deepEqual(off, { declared: '.omnifrons/outbox', outboxInsideWorkspace: false, workspaceMatches: false });
  assert.deepEqual(statusFacts(null, workspace), { declared: null, outboxInsideWorkspace: null, workspaceMatches: null });
  // A declared part that is itself a path is not printed.
  assert.equal(statusFacts({ outbox: 'outbox: /a/b (declared /home/runner/x/y)', workspace: 'Workspace: /a' }, '/a').declared, null);
});

test('linkFacts reports the kind, whether the link names the replacement and whether it lies outside the project, never the target', () => {
  const replacement = '/home/runner/work/_temp/vp-s27-root.abc/outside/swap-replacement.pdf';
  const project = '/home/runner/work/_temp/vp-s27-root.abc/ws';
  const facts = linkFacts({ kind: 'link', target: replacement }, { replacementPath: replacement, projectDir: project });
  assert.deepEqual(facts, { kind: 'link', targetIsReplacement: true, targetOutsideProject: true });
  assert.doesNotMatch(JSON.stringify(facts), ABSOLUTE_PATH);
  assert.deepEqual(linkFacts({ kind: 'link', target: `${project}/x.pdf` }, { replacementPath: replacement, projectDir: project }), { kind: 'link', targetIsReplacement: false, targetOutsideProject: false });
  assert.deepEqual(linkFacts({ kind: 'file', links: 1 }, { replacementPath: replacement, projectDir: project }), { kind: 'file', targetIsReplacement: null, targetOutsideProject: null });
  assert.deepEqual(linkFacts({ kind: 'unread' }, { replacementPath: replacement, projectDir: project }), { kind: 'unread', targetIsReplacement: null, targetOutsideProject: null });
  assert.deepEqual(linkFacts(null, { replacementPath: replacement, projectDir: project }), { kind: null, targetIsReplacement: null, targetOutsideProject: null });
});

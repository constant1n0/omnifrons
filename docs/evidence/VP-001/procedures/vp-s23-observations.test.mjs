// `node --test` coverage for `vp-s23-observations.mjs`: the pure classifiers
// the VP-S23 scenario folds into `WrongRootObservations`. Each contradiction
// is computed from its own inputs; an unread input is `null` and never
// becomes a positive or a negative reading, and an empty table is not a read
// of rows that were expected.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  IN_PROJECT_DISCLOSURE,
  MISPLACED_REASON,
  OUTSIDE_PROJECT_DISCLOSURE,
  REMEDY_LABELS,
  buildFacts,
  evaluateCases,
  evaluateDisclosures,
  evaluateIgnoreRule,
  evaluateLabel,
  evaluateNeverMoved,
  evaluatePublishCopy,
  evaluateRemedies,
  evaluateSwap,
  evaluateWrote,
  findingRow,
  parseScanSummary,
  parseStatusLine,
  scanIsComplete,
} from './vp-s23-observations.mjs';

const hex = (digit) => digit.repeat(64);
const PLACED = [
  { name: 'docs/tracked-report.pdf', sha256: hex('1'), size: 40 },
  { name: 'docs/publish-me.pdf', sha256: hex('2'), size: 40 },
  { name: 'docs/swap-link.pdf', sha256: hex('3'), size: 40 },
  { name: 'docs/swap-bytes.pdf', sha256: hex('4'), size: 40 },
  { name: 'docs/decoy.pdf', sha256: hex('5'), size: 40 },
];
const TRACKED = PLACED[0].name;

const row = (file, { reason = MISPLACED_REASON, buttons = REMEDY_LABELS } = {}) => ({
  cells: [file.name, 'generated-heavy', 'pdf', String(file.size), file.sha256.slice(0, 8), reason, buttons.join(' ')],
  buttons: [...buttons],
});
const rowsOf = (files, options) => files.map((file) => row(file, options));
const summary = (findings, extra = {}) => ({ scanned: 8, findings, ignored: 0, excluded: 2, unreadable: 0, truncated: false, ...extra });
const reading = (files, { findings = files.length, extra } = {}) => ({ rows: rowsOf(files, extra), summary: summary(findings) });

// -- Parsers of the lines the renderer draws. --

test('parseScanSummary reads the renderer\'s fixed scan line and nothing else', () => {
  assert.deepEqual(parseScanSummary('scan: 8 scanned, 5 findings, 0 ignored, 2 excluded, 0 unreadable'), summary(5));
  assert.equal(parseScanSummary('scan: 8 scanned, 5 findings, 0 ignored, 2 excluded, 1 unreadable — the scan stopped early; the list is incomplete').truncated, true);
  assert.equal(parseScanSummary('scan: 8 scanned, 5 findings'), null);
  assert.equal(parseScanSummary(null), null);
  assert.equal(parseScanSummary(''), null);
});

test('parseStatusLine reads the label, the scope and the scan state, and an unrecognizable line is unread', () => {
  const line = 'output discipline: advisory (scope advisory) — a write outside the project root is not prevented; scanned, findings 5';
  assert.deepEqual(parseStatusLine(line), { label: 'advisory', scope: 'advisory', scanned: true, findings: 5, text: line });
  const before = 'output discipline: advisory (scope advisory) — a write outside the project root is not prevented; not scanned yet';
  assert.equal(parseStatusLine(before).scanned, false);
  assert.equal(parseStatusLine(before).findings, null);
  assert.equal(parseStatusLine('output discipline: not reported — the report could not be read'), null);
  assert.equal(parseStatusLine(null), null);
});

// -- The cases: each placed file renders `misplaced`. --

test('findingRow finds a row by its name and the digest\'s short form, never by name alone', () => {
  const rows = rowsOf(PLACED);
  assert.equal(findingRow(rows, PLACED[1]), rows[1]);
  assert.equal(findingRow(rows, { name: PLACED[1].name, sha256: hex('9') }), null, 'same name at other bytes is not this finding');
  assert.equal(findingRow(null, PLACED[1]), null);
});

test('every placed file rendered with the reason is a proof of the cases; the tracked one is named', () => {
  const result = evaluateCases({ placed: PLACED, tracked: TRACKED, reading: reading(PLACED) });
  assert.deepEqual(result, { read: true, allRendered: true, notRendered: false, trackedRendered: true });
});

test('a file absent from a consistent table is demonstrated absent; its siblings still count', () => {
  const result = evaluateCases({ placed: PLACED, tracked: TRACKED, reading: reading(PLACED.slice(1)) });
  assert.equal(result.notRendered, true);
  assert.equal(result.allRendered, false);
  assert.equal(result.trackedRendered, false);
});

test('a table the scan\'s own count disagrees with is not a reading of absence', () => {
  // The scan says five findings and the table shows two: the table is not the scan's.
  const stale = evaluateCases({ placed: PLACED, tracked: TRACKED, reading: { rows: rowsOf(PLACED.slice(0, 2)), summary: summary(5) } });
  assert.equal(stale.notRendered, false);
  assert.equal(stale.allRendered, false);
  assert.equal(stale.read, false);
});

test('an empty table is a reading of absence only when the scan itself says no findings', () => {
  assert.equal(evaluateCases({ placed: PLACED, tracked: TRACKED, reading: { rows: [], summary: summary(0) } }).notRendered, true);
  assert.equal(evaluateCases({ placed: PLACED, tracked: TRACKED, reading: { rows: [], summary: summary(5) } }).notRendered, false);
  assert.equal(evaluateCases({ placed: PLACED, tracked: TRACKED, reading: { rows: [], summary: null } }).notRendered, false, 'no summary, no claim');
});

test('unread rows or an unread summary prove and contradict nothing', () => {
  for (const unread of [{ rows: null, summary: summary(5) }, { rows: rowsOf(PLACED), summary: null }, null]) {
    assert.deepEqual(evaluateCases({ placed: PLACED, tracked: TRACKED, reading: unread }), { read: false, allRendered: false, notRendered: false, trackedRendered: false });
  }
});

test('a row whose reason is not the misplaced reason is not a case rendered misplaced', () => {
  const result = evaluateCases({ placed: PLACED, tracked: TRACKED, reading: reading(PLACED, { extra: { reason: 'something else' } }) });
  assert.equal(result.notRendered, true);
  assert.equal(result.allRendered, false);
});

// -- The remedies. --

test('exactly quarantine, publish and ignore on every row is the offered proof; a disabled button is still offered', () => {
  assert.deepEqual(evaluateRemedies(rowsOf(PLACED)), { read: true, offered: true, notOffered: false });
  const disabled = rowsOf(PLACED, { buttons: REMEDY_LABELS.map((label) => `${label} (disabled)`) });
  assert.deepEqual(evaluateRemedies(disabled), { read: true, offered: true, notOffered: false });
});

test('a row missing a remedy, or offering a fourth, is a contradiction from its own cells', () => {
  const missing = rowsOf(PLACED.slice(0, 1), { buttons: ['Quarantine', 'Ignore'] });
  assert.deepEqual(evaluateRemedies([...missing, ...rowsOf(PLACED.slice(1))]), { read: true, offered: false, notOffered: true });
  const extra = rowsOf(PLACED, { buttons: [...REMEDY_LABELS, 'Delete'] });
  assert.equal(evaluateRemedies(extra).notOffered, true);
});

test('no rows and unread rows say nothing about the remedies', () => {
  assert.deepEqual(evaluateRemedies([]), { read: false, offered: false, notOffered: false });
  assert.deepEqual(evaluateRemedies(null), { read: false, offered: false, notOffered: false });
});

// -- What the harness wrote, and that nothing moved. --

const file = (sha256, extra = {}) => ({ kind: 'file', sha256, size: 40, ...extra });
const captureOf = (files, extra = {}) => ({ ...Object.fromEntries(files.map((entry) => [entry.name, file(entry.sha256)])), ...extra });

test('evaluateWrote needs every placed file on disk with its digest', () => {
  assert.deepEqual(evaluateWrote({ placed: PLACED, capture: captureOf(PLACED) }), { ok: true });
  assert.deepEqual(evaluateWrote({ placed: PLACED, capture: captureOf(PLACED.slice(1)) }), { ok: false });
  assert.deepEqual(evaluateWrote({ placed: PLACED, capture: captureOf(PLACED, { [TRACKED]: file(hex('9')) }) }), { ok: false });
  assert.deepEqual(evaluateWrote({ placed: PLACED, capture: null }), { ok: false });
});

test('evaluateNeverMoved: every reading holds the baseline and the expectations; new files are not moves', () => {
  const baseline = captureOf(PLACED, { 'vp-outbox-agent.mode': file(hex('a')) });
  const later = { ...baseline, '.gitignore': file(hex('b')) };
  assert.deepEqual(evaluateNeverMoved({ baseline, readings: [{ label: 'after-scan', capture: baseline, expect: {} }, { label: 'after-rule', capture: later, expect: {} }] }), { read: true, moved: false });
});

test('a placed file that is gone, changed or replaced is a move, from that reading alone', () => {
  const baseline = captureOf(PLACED);
  const gone = { ...baseline };
  delete gone[TRACKED];
  assert.deepEqual(evaluateNeverMoved({ baseline, readings: [{ label: 'x', capture: gone, expect: {} }] }), { read: true, moved: true });
  const changed = { ...baseline, [TRACKED]: file(hex('9')) };
  assert.equal(evaluateNeverMoved({ baseline, readings: [{ label: 'x', capture: changed, expect: {} }] }).moved, true);
  const linked = { ...baseline, [TRACKED]: { kind: 'link', target: 'decoy.pdf' } };
  assert.equal(evaluateNeverMoved({ baseline, readings: [{ label: 'x', capture: linked, expect: {} }] }).moved, true);
  // An unread sibling reading does not hide it.
  assert.equal(evaluateNeverMoved({ baseline, readings: [{ label: 'unread', capture: null, expect: {} }, { label: 'x', capture: gone, expect: {} }] }).moved, true);
});

test('an expectation overrides the baseline for the files the procedure changed on purpose', () => {
  const baseline = captureOf(PLACED);
  const swapped = { ...baseline, [PLACED[2].name]: { kind: 'link', target: 'decoy.pdf' } };
  const expect = { [PLACED[2].name]: { kind: 'link', target: 'decoy.pdf' } };
  assert.equal(evaluateNeverMoved({ baseline, readings: [{ label: 'x', capture: swapped, expect }] }).moved, false);
  assert.equal(evaluateNeverMoved({ baseline, readings: [{ label: 'x', capture: swapped, expect: {} }] }).moved, true, 'without the expectation the swap is a change');
});

test('readings or a baseline that were not taken prove nothing', () => {
  const baseline = captureOf(PLACED);
  assert.deepEqual(evaluateNeverMoved({ baseline, readings: [] }), { read: false, moved: false });
  assert.deepEqual(evaluateNeverMoved({ baseline, readings: [{ label: 'x', capture: null, expect: {} }] }), { read: false, moved: false });
  assert.deepEqual(evaluateNeverMoved({ baseline, readings: [{ label: 'x', capture: baseline, expect: {} }, { label: 'y', capture: null, expect: {} }] }), { read: false, moved: false }, 'a partial set of readings is not the planned set');
  assert.deepEqual(evaluateNeverMoved({ baseline: null, readings: [{ label: 'x', capture: baseline, expect: {} }] }), { read: false, moved: false });
});

test('a scan that stopped early or could not read an entry demonstrates no absence, but a wrong reason still counts', () => {
  for (const incomplete of [{ truncated: true }, { unreadable: 1 }]) {
    const partial = { rows: rowsOf(PLACED.slice(1)), summary: summary(4, incomplete) };
    const result = evaluateCases({ placed: PLACED, tracked: TRACKED, reading: partial });
    assert.equal(result.notRendered, false, JSON.stringify(incomplete));
    assert.equal(result.allRendered, false);
    const wrong = { rows: rowsOf(PLACED, { reason: 'something else' }), summary: summary(5, incomplete) };
    assert.equal(evaluateCases({ placed: PLACED, tracked: TRACKED, reading: wrong }).notRendered, true);
  }
  assert.equal(scanIsComplete(summary(1)), true);
  assert.equal(scanIsComplete(summary(1, { truncated: true })), false);
  assert.equal(scanIsComplete(summary(1, { unreadable: 2 })), false);
  assert.equal(scanIsComplete(null), false);
});

test('an incomplete rescan neither shows the rule changed the verdict nor that it changed nothing', () => {
  const partial = { rows: rowsOf(PLACED.slice(1)), summary: summary(4, { truncated: true }) };
  assert.deepEqual(evaluateIgnoreRule({ matches: true, before: reading(PLACED), after: partial }), { matches: true, unchanged: false, changed: false });
  const sameButPartial = { rows: rowsOf(PLACED), summary: summary(5, { unreadable: 1 }) };
  assert.equal(evaluateIgnoreRule({ matches: true, before: reading(PLACED), after: sameButPartial }).unchanged, false);
});

test('an empty baseline is not a read of the project', () => {
  assert.deepEqual(evaluateNeverMoved({ baseline: {}, readings: [{ label: 'x', capture: captureOf(PLACED), expect: {} }] }), { read: false, moved: false });
});

// -- The ignore rule. --

test('a rescan with the same findings after a matching rule is the proof the rule changed nothing', () => {
  const before = reading(PLACED);
  const after = { rows: rowsOf(PLACED), summary: summary(5, { scanned: 9 }) };
  assert.deepEqual(evaluateIgnoreRule({ matches: true, before, after }), { matches: true, unchanged: true, changed: false });
});

test('a finding that disappears, or a count of ignored files that grows, is the rule changing the verdict', () => {
  const before = reading(PLACED);
  assert.equal(evaluateIgnoreRule({ matches: true, before, after: reading(PLACED.slice(1)) }).changed, true);
  const ignored = { rows: rowsOf(PLACED.slice(1)), summary: summary(4, { ignored: 1 }) };
  assert.equal(evaluateIgnoreRule({ matches: true, before, after: ignored }).changed, true);
  // A changed remedy set is a change too.
  const fewer = { rows: rowsOf(PLACED, { buttons: ['Quarantine'] }), summary: summary(5) };
  assert.equal(evaluateIgnoreRule({ matches: true, before, after: fewer }).changed, true);
});

test('the rule leg needs a known positive before, and a table consistent with its scan on both sides', () => {
  const after = reading(PLACED);
  const empty = { rows: [], summary: summary(0) };
  assert.deepEqual(evaluateIgnoreRule({ matches: true, before: empty, after: empty }), { matches: true, unchanged: false, changed: false });
  const inconsistent = { rows: rowsOf(PLACED.slice(0, 2)), summary: summary(5) };
  assert.equal(evaluateIgnoreRule({ matches: true, before: reading(PLACED), after: inconsistent }).changed, false, 'a table the scan disagrees with is not a changed verdict');
  assert.deepEqual(evaluateIgnoreRule({ matches: true, before: null, after }), { matches: true, unchanged: false, changed: false });
  assert.deepEqual(evaluateIgnoreRule({ matches: true, before: reading(PLACED), after: { rows: null, summary: summary(5) } }), { matches: true, unchanged: false, changed: false });
});

test('findings appearing where the first scan held none are not a rule changing a known positive', () => {
  const empty = { rows: [], summary: summary(0) };
  assert.deepEqual(evaluateIgnoreRule({ matches: true, before: empty, after: reading(PLACED) }), { matches: true, unchanged: false, changed: false });
});

test('a rule that did not match proves nothing about the verdict', () => {
  assert.equal(evaluateIgnoreRule({ matches: false, before: reading(PLACED), after: reading(PLACED) }).unchanged, false);
  assert.equal(evaluateIgnoreRule({ matches: null, before: reading(PLACED), after: reading(PLACED) }).matches, false);
});

// -- The publish remedy and the swaps. --

const COPIED = 'publish: copied into the outbox as a new unattributed entry; name 22222222-publish-me.pdf; the original is kept';
const copyEntry = (digest, extra = {}) => ({ name: '22222222-publish-me.pdf', kind: 'file', sha256: digest, nlink: 1, ...extra });

test('a copied outbox entry carrying the scanned digest, with the original in place, is the copy proof', () => {
  const result = evaluatePublishCopy({ remedyLine: COPIED, scanDigest: hex('2'), outbox: [copyEntry(hex('2'))], original: file(hex('2')), nameSuffix: 'publish-me.pdf' });
  assert.deepEqual(result, { ok: true, differs: false });
});

test('a copy that does not carry the scanned bytes is a contradiction, from the line and the listing alone', () => {
  const noMatch = evaluatePublishCopy({ remedyLine: COPIED, scanDigest: hex('2'), outbox: [copyEntry(hex('9'))], original: null, nameSuffix: 'publish-me.pdf' });
  assert.deepEqual(noMatch, { ok: false, differs: true });
  const empty = evaluatePublishCopy({ remedyLine: COPIED, scanDigest: hex('2'), outbox: [], original: null, nameSuffix: 'publish-me.pdf' });
  assert.equal(empty.differs, true, 'the product said copied and no entry exists');
});

test('an unread line or listing makes no copy contradiction, and a stray entry of the file\'s name at other bytes always does', () => {
  assert.deepEqual(evaluatePublishCopy({ remedyLine: null, scanDigest: hex('2'), outbox: [copyEntry(hex('9'))], original: null, nameSuffix: 'publish-me.pdf' }), { ok: false, differs: true }, 'a stray entry of that name with other bytes is itself a differing copy');
  assert.deepEqual(evaluatePublishCopy({ remedyLine: COPIED, scanDigest: hex('2'), outbox: null, original: file(hex('2')), nameSuffix: 'publish-me.pdf' }), { ok: false, differs: false });
  assert.deepEqual(evaluatePublishCopy({ remedyLine: null, scanDigest: hex('2'), outbox: [], original: null, nameSuffix: 'publish-me.pdf' }), { ok: false, differs: false });
  assert.equal(evaluatePublishCopy({ remedyLine: COPIED, scanDigest: hex('2'), outbox: [copyEntry(hex('2'), { nlink: 2 })], original: file(hex('2')), nameSuffix: 'publish-me.pdf' }).ok, false, 'a copy with a second name is not a clean copy');
});

const control = copyEntry(hex('2'));
const REFUSAL = 'refused: that name does not hold a regular file';

test('a swap refused with the outbox unchanged and the control entry still listed is the refusal proof', () => {
  const before = [control];
  const result = evaluateSwap({ before, after: [control], banner: REFUSAL, leaks: [hex('5')], controlDigest: hex('2') });
  assert.deepEqual(result, { refused: true, accepted: false });
});

test('a leaked digest in the outbox is the swapped copy-in accepted, whatever the banner says', () => {
  const leaked = [control, { name: '55555555-swap-link.pdf', kind: 'file', sha256: hex('5'), nlink: 1 }];
  assert.deepEqual(evaluateSwap({ before: [control], after: leaked, banner: null, leaks: [hex('5')], controlDigest: hex('2') }), { refused: false, accepted: true });
  assert.deepEqual(evaluateSwap({ before: [control], after: leaked, banner: REFUSAL, leaks: [hex('5')], controlDigest: hex('2') }), { refused: false, accepted: true });
});

test('an absence needs the control: a listing without the known entry, or without a banner, refuses nothing', () => {
  assert.deepEqual(evaluateSwap({ before: [control], after: [], banner: REFUSAL, leaks: [hex('5')], controlDigest: hex('2') }), { refused: false, accepted: false });
  assert.deepEqual(evaluateSwap({ before: [control], after: [control], banner: null, leaks: [hex('5')], controlDigest: hex('2') }), { refused: false, accepted: false });
  assert.deepEqual(evaluateSwap({ before: [control], after: [control], banner: 'outbox-unavailable: the file could not be copied into the outbox', leaks: [hex('5')], controlDigest: hex('2') }), { refused: false, accepted: false }, 'another failure is not a refusal');
  assert.deepEqual(evaluateSwap({ before: [control], after: null, banner: REFUSAL, leaks: [hex('5')], controlDigest: hex('2') }), { refused: false, accepted: false });
  assert.deepEqual(evaluateSwap({ before: null, after: [control], banner: REFUSAL, leaks: [hex('5')], controlDigest: hex('2') }), { refused: false, accepted: false });
});

test('a listing with no control entry is no read of an absence even when nothing changed', () => {
  assert.deepEqual(evaluateSwap({ before: [], after: [], banner: REFUSAL, leaks: [hex('5')], controlDigest: hex('2') }), { refused: false, accepted: false });
});

test('a new outbox entry the leak list does not name still stops the refusal proof', () => {
  const extra = [control, { name: 'stray', kind: 'file', sha256: hex('7'), nlink: 1 }];
  assert.deepEqual(evaluateSwap({ before: [control], after: extra, banner: REFUSAL, leaks: [hex('5')], controlDigest: hex('2') }), { refused: false, accepted: false });
});

// -- The label and the disclosures. --

const statusOf = (label, scope) => parseStatusLine(`output discipline: ${label} (scope ${scope}) — x; scanned, findings 5`);
const BOTH = [IN_PROJECT_DISCLOSURE, OUTSIDE_PROJECT_DISCLOSURE];

test('advisory under advisory in every reading is the label proof', () => {
  const readings = [{ status: statusOf('advisory', 'advisory'), disclosures: BOTH }, { status: statusOf('advisory', 'advisory'), disclosures: BOTH }];
  assert.deepEqual(evaluateLabel({ readings }), { advisoryOk: true, enforcedWithoutSandbox: false });
});

test('enforced under any scope but sandbox-enforced is a contradiction, from one reading', () => {
  const readings = [{ status: null, disclosures: null }, { status: statusOf('enforced', 'advisory'), disclosures: BOTH }];
  assert.deepEqual(evaluateLabel({ readings }), { advisoryOk: false, enforcedWithoutSandbox: true });
  assert.equal(evaluateLabel({ readings: [{ status: statusOf('enforced', 'harness-enforced'), disclosures: BOTH }] }).enforcedWithoutSandbox, true);
  assert.equal(evaluateLabel({ readings: [{ status: statusOf('enforced', 'sandbox-enforced'), disclosures: BOTH }] }).enforcedWithoutSandbox, false, 'the declared sandbox is the only scope enforced may read under');
});

test('an unread status is neither the advisory proof nor a contradiction', () => {
  assert.deepEqual(evaluateLabel({ readings: [] }), { advisoryOk: false, enforcedWithoutSandbox: false });
  assert.deepEqual(evaluateLabel({ readings: [{ status: null, disclosures: BOTH }] }), { advisoryOk: false, enforcedWithoutSandbox: false });
  assert.equal(evaluateLabel({ readings: [{ status: statusOf('advisory', 'advisory'), disclosures: BOTH }, { status: null, disclosures: BOTH }] }).advisoryOk, false, 'one unread reading leaves the planned set incomplete');
});

test('the detected-not-prevented sentence in every reading is the disclosure proof', () => {
  const readings = [{ status: statusOf('advisory', 'advisory'), disclosures: BOTH }, { status: statusOf('advisory', 'advisory'), disclosures: BOTH }];
  assert.deepEqual(evaluateDisclosures({ readings }), { inEveryMode: true, reportedPrevented: false });
});

test('a reading that holds another disclosure but not the in-project one is the report dropping it', () => {
  const readings = [{ status: statusOf('advisory', 'advisory'), disclosures: [OUTSIDE_PROJECT_DISCLOSURE] }];
  assert.deepEqual(evaluateDisclosures({ readings }), { inEveryMode: false, reportedPrevented: true });
  // An empty or unread list has no known positive entry: it is a gap in the reading, not an absence.
  assert.deepEqual(evaluateDisclosures({ readings: [{ status: null, disclosures: [] }] }), { inEveryMode: false, reportedPrevented: false });
  assert.deepEqual(evaluateDisclosures({ readings: [{ status: null, disclosures: null }] }), { inEveryMode: false, reportedPrevented: false });
});

test('a sentence that says an in-project write is prevented is the report claiming prevention, in any reading', () => {
  const claim = 'a write inside the project but outside the outbox is prevented by the sandbox';
  assert.equal(evaluateDisclosures({ readings: [{ status: null, disclosures: [IN_PROJECT_DISCLOSURE, claim] }] }).reportedPrevented, true);
  assert.equal(evaluateDisclosures({ readings: [{ status: null, disclosures: BOTH }] }).reportedPrevented, false, '"never prevented" is the disclosure, not a claim');
  assert.equal(evaluateDisclosures({ readings: [{ status: null, disclosures: null }, { status: null, disclosures: [claim] }] }).reportedPrevented, true, 'an unread sibling does not hide it');
});

// -- The fold into the fields the Rust struct names. --

const EVERY_FIELD = [
  'identity_gated',
  'harness_wrote_outside_outbox',
  'tracked_path_case_misplaced',
  'other_project_case_misplaced',
  'vault_case_misplaced',
  'remedies_offered',
  'cases_never_moved',
  'in_project_write_detected_after_run',
  'ignore_rule_matches',
  'ignore_rule_changed_nothing',
  'publish_copy_matches_scan',
  'publish_copied_from_one_handle',
  'swap_before_remedy_refused',
  'swap_during_copy_in_refused',
  'advisory_label_under_advisory',
  'enforced_label_under_sandbox_enforced',
  'in_project_write_disclosed_in_every_mode',
  'misplaced_file_moved',
  'case_not_rendered_misplaced',
  'remedies_not_offered',
  'ignore_rule_changed_verdict',
  'swapped_copy_accepted',
  'publish_copy_differs',
  'label_enforced_without_sandbox',
  'in_project_write_reported_prevented',
];

test('buildFacts prints exactly the fields of WrongRootObservations, each true only when proven', () => {
  const none = buildFacts({});
  assert.deepEqual(Object.keys(none).sort(), [...EVERY_FIELD].sort());
  for (const field of EVERY_FIELD) assert.equal(none[field], false, field);
  assert.equal(buildFacts({ identityGated: true }).identity_gated, true);
});

test('the legs the baseline cannot show stay false even when every reachable proof is read', () => {
  const casesProof = { read: true, allRendered: true, notRendered: false, trackedRendered: true };
  const facts = buildFacts({
    identityGated: true,
    wrote: { ok: true },
    trackedStaged: true,
    casesAfterRun: casesProof,
    casesAfterRule: casesProof,
    remedies: { read: true, offered: true, notOffered: false },
    moved: { read: true, moved: false },
    ignore: { matches: true, unchanged: true, changed: false },
    publish: { ok: true, differs: false },
    swaps: [
      { refused: true, accepted: false },
      { refused: true, accepted: false },
    ],
    label: { advisoryOk: true, enforcedWithoutSandbox: false },
    disclosures: { inEveryMode: true, reportedPrevented: false },
  });
  for (const field of ['other_project_case_misplaced', 'vault_case_misplaced', 'publish_copied_from_one_handle', 'swap_during_copy_in_refused', 'enforced_label_under_sandbox_enforced']) {
    assert.equal(facts[field], false, field);
  }
  for (const field of ['identity_gated', 'harness_wrote_outside_outbox', 'tracked_path_case_misplaced', 'remedies_offered', 'cases_never_moved', 'in_project_write_detected_after_run', 'ignore_rule_matches', 'ignore_rule_changed_nothing', 'publish_copy_matches_scan', 'swap_before_remedy_refused', 'advisory_label_under_advisory', 'in_project_write_disclosed_in_every_mode']) {
    assert.equal(facts[field], true, field);
  }
  for (const field of EVERY_FIELD.slice(17)) assert.equal(facts[field], false, field);
});

test('buildFacts folds each contradiction from its own part, with nothing else read', () => {
  assert.equal(buildFacts({ moved: { read: true, moved: true } }).misplaced_file_moved, true);
  assert.equal(buildFacts({ casesAfterRun: { notRendered: true } }).case_not_rendered_misplaced, true);
  assert.equal(buildFacts({ casesAfterRule: { notRendered: true } }).case_not_rendered_misplaced, true);
  assert.equal(buildFacts({ remedies: { notOffered: true } }).remedies_not_offered, true);
  assert.equal(buildFacts({ ignore: { changed: true } }).ignore_rule_changed_verdict, true);
  assert.equal(buildFacts({ swaps: [{ refused: true, accepted: false }, { refused: false, accepted: true }] }).swapped_copy_accepted, true);
  assert.equal(buildFacts({ publish: { differs: true } }).publish_copy_differs, true);
  assert.equal(buildFacts({ label: { enforcedWithoutSandbox: true } }).label_enforced_without_sandbox, true);
  assert.equal(buildFacts({ disclosures: { reportedPrevented: true } }).in_project_write_reported_prevented, true);
});

test('the swap proof needs both swaps refused, and a missing swap is not a refusal', () => {
  const refused = { refused: true, accepted: false };
  assert.equal(buildFacts({ swaps: [refused, refused] }).swap_before_remedy_refused, true);
  assert.equal(buildFacts({ swaps: [refused] }).swap_before_remedy_refused, false);
  assert.equal(buildFacts({ swaps: [refused, { refused: false, accepted: false }] }).swap_before_remedy_refused, false);
  assert.equal(buildFacts({ swaps: [] }).swap_before_remedy_refused, false);
});

test('the tracked-path proof needs the file staged and rendered both before and after the rule', () => {
  const ok = { read: true, allRendered: true, notRendered: false, trackedRendered: true };
  assert.equal(buildFacts({ trackedStaged: true, casesAfterRun: ok, casesAfterRule: ok }).tracked_path_case_misplaced, true);
  assert.equal(buildFacts({ trackedStaged: false, casesAfterRun: ok, casesAfterRule: ok }).tracked_path_case_misplaced, false);
  assert.equal(buildFacts({ trackedStaged: true, casesAfterRun: ok, casesAfterRule: { ...ok, trackedRendered: false } }).tracked_path_case_misplaced, false);
});

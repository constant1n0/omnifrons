import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  PHASES,
  classifyClaim,
  classifyPublish,
  combineVariants,
  findSentRow,
  hasClaimedRow,
  matrixLines,
  parseApprovedId,
  parseManagedRefIds,
  parseSentRow,
  parseStandinLog,
  standinEventSeen,
  unobservedPhase,
  windowLanded,
} from './vp-s17-observations.mjs';

const ID = '20261225T101500Z-0123456789abcdef';
const PENDING = `${ID} (agent-1, 2026-12-25 10:15, commit 1a2b3c4): publication-pending — publishing started; publish again to resume it`;
const PUBLISHED = `${ID} (agent-1, 2026-12-25 10:15, commit 1a2b3c4): published-unverified — published; not verified, so the claim is yours to make`;
const UNCERTAIN = `${ID} (agent-1, 2026-12-25 10:15, commit 1a2b3c4): uncertain — needs review; the remote ref holds another commit (remote-ref-elsewhere)`;

test('parseSentRow reads the state and the uncertain reason of the panel sentence', () => {
  assert.deepEqual(parseSentRow(PENDING, ID), { state: 'publication-pending', reason: null, text: PENDING });
  assert.equal(parseSentRow(PUBLISHED, ID).state, 'published-unverified');
  const uncertain = parseSentRow(UNCERTAIN, ID);
  assert.equal(uncertain.state, 'uncertain');
  assert.equal(uncertain.reason, 'remote-ref-elsewhere');
});

test('parseSentRow never invents a state: a foreign row, a foreign state and garbage read as nothing', () => {
  assert.equal(parseSentRow(PENDING, '20261225T000000Z-ffffffffffffffff'), null);
  assert.equal(parseSentRow(`${ID} (a, b): finished — all good`, ID).state, null);
  assert.equal(parseSentRow(undefined, ID), null);
});

test('findSentRow picks the row by id and keeps its buttons; an unlisted id is null', () => {
  const rows = [
    { text: 'other row', buttons: [] },
    { text: PENDING, buttons: ['Cancel'] },
  ];
  assert.deepEqual(findSentRow(rows, ID).buttons, ['Cancel']);
  assert.equal(findSentRow(rows, '20261225T000000Z-ffffffffffffffff'), null);
  assert.equal(findSentRow(null, ID), null);
});

test('hasClaimedRow matches the row that starts with the id', () => {
  assert.equal(hasClaimedRow([{ text: `${ID} (agent-1, now, worktree /w): not resumed` }], ID), true);
  assert.equal(hasClaimedRow([], ID), false);
});

test('parseApprovedId reads the id from the panel line only', () => {
  assert.equal(parseApprovedId(`Approved: handoff ${ID}, base abc, tree def, manifest 123`), ID);
  assert.equal(parseApprovedId('Approved: handoff nope, base'), null);
});

test('parseManagedRefIds lists the handoff ids under the managed namespace and nothing else', () => {
  const output = [
    `aaaa commit\trefs/omnifrons/handoffs/agent-1/${ID}`,
    'bbbb commit\trefs/omnifrons/other/agent-1/20261225T101500Z-1111111111111111',
    '',
  ].join('\n');
  assert.deepEqual(parseManagedRefIds(output), [ID]);
});

test('the stand-in log parses, and an event is only seen at or after the index taken before the action', () => {
  const log = [
    '1798226990310 pid=11 service=upload-pack event=start',
    '1798226990776 pid=12 service=receive-pack event=hang-before',
    'garbage',
  ].join('\n');
  const events = parseStandinLog(log);
  assert.equal(events.length, 2);
  assert.equal(standinEventSeen(events, 'receive-pack', 'hang-before'), true);
  assert.equal(standinEventSeen(events, 'receive-pack', 'hang-before', 2), false);
  assert.equal(standinEventSeen(events, 'receive-pack', 'hang-after'), false);
});

test('windowLanded needs the hang and the remote state the variant is about', () => {
  assert.equal(windowLanded('before', { hangLogged: true, remoteRefPresent: false, expectRemoteRefAfter: true }), true);
  assert.equal(windowLanded('before', { hangLogged: true, remoteRefPresent: true, expectRemoteRefAfter: true }), false);
  assert.equal(windowLanded('after', { hangLogged: true, remoteRefPresent: true, expectRemoteRefAfter: true }), true);
  assert.equal(windowLanded('after', { hangLogged: true, remoteRefPresent: false, expectRemoteRefAfter: true }), false);
  // A claim's delete: after the step the ref is gone.
  assert.equal(windowLanded('after', { hangLogged: true, remoteRefPresent: false, expectRemoteRefAfter: false }), true);
  assert.equal(windowLanded('before', { hangLogged: false, remoteRefPresent: false, expectRemoteRefAfter: true }), false);
  assert.equal(windowLanded('sideways', { hangLogged: true, remoteRefPresent: false, expectRemoteRefAfter: true }), false);
});

const row = (state) => ({ state, reason: null, buttons: ['Cancel'], text: '' });

test('a publish that resumes to a published handoff with the remote ref is recoverable', () => {
  const reading = classifyPublish({
    landed: true,
    afterRelaunch: { read: true, row: row('publication-pending'), remoteRefPresent: false },
    retry: { attempted: true, settled: 'resolved', errorCode: null },
    afterRetry: { read: true, row: row('published-unverified'), remoteRefPresent: true },
  });
  assert.deepEqual(reading, { observed: true, recoverable: true, explicitlyUncertain: false, falseCompletion: false });
});

test('a published row with no remote ref, before or after the retry, is a false completion', () => {
  const before = classifyPublish({
    landed: true,
    afterRelaunch: { read: true, row: row('published-unverified'), remoteRefPresent: false },
    retry: { attempted: false },
    afterRetry: { read: false },
  });
  assert.equal(before.falseCompletion, true);
  assert.equal(before.recoverable, false);
  const after = classifyPublish({
    landed: true,
    afterRelaunch: { read: true, row: row('publication-pending'), remoteRefPresent: false },
    retry: { attempted: true, settled: 'resolved', errorCode: null },
    afterRetry: { read: true, row: row('published-unverified'), remoteRefPresent: false },
  });
  assert.equal(after.falseCompletion, true);
});

test('a publish that ends uncertain by the row or by the retry error is explicitly uncertain, not recoverable', () => {
  const byRow = classifyPublish({
    landed: true,
    afterRelaunch: { read: true, row: row('publication-pending'), remoteRefPresent: true },
    retry: { attempted: true, settled: 'resolved', errorCode: null },
    afterRetry: { read: true, row: row('uncertain'), remoteRefPresent: true },
  });
  assert.equal(byRow.explicitlyUncertain, true);
  assert.equal(byRow.recoverable, false);
  const byError = classifyPublish({
    landed: true,
    afterRelaunch: { read: true, row: row('publication-pending'), remoteRefPresent: true },
    retry: { attempted: true, settled: 'rejected', errorCode: 'handoff-uncertain' },
    afterRetry: { read: true, row: row('publication-pending'), remoteRefPresent: true },
  });
  assert.equal(byError.explicitlyUncertain, true);
});

test('a publish left pending with no uncertainty named, or never read back, resolves to neither', () => {
  const stuck = classifyPublish({
    landed: true,
    afterRelaunch: { read: true, row: row('publication-pending'), remoteRefPresent: false },
    retry: { attempted: true, settled: 'rejected', errorCode: 'public-remote-unconfirmed' },
    afterRetry: { read: true, row: row('publication-pending'), remoteRefPresent: false },
  });
  assert.deepEqual(stuck, { observed: true, recoverable: false, explicitlyUncertain: false, falseCompletion: false });
  const unread = classifyPublish({ landed: true, afterRelaunch: { read: false }, retry: {}, afterRetry: { read: false } });
  assert.equal(unread.observed, false);
  const missed = classifyPublish({
    landed: false,
    afterRelaunch: { read: true, row: row('publication-pending'), remoteRefPresent: false },
    retry: {},
    afterRetry: { read: false },
  });
  assert.equal(missed.observed, false);
});

test('a claim that finishes after the retry (ledger, worktree, remote ref gone) is recoverable', () => {
  const reading = classifyClaim({
    landed: true,
    afterRelaunch: { read: true, claimedRow: false, remoteRefPresent: true, worktreePresent: true, texts: [] },
    afterRetry: { read: true, claimedRow: true, remoteRefPresent: false, worktreePresent: true, texts: [] },
  });
  assert.deepEqual(reading, { observed: true, recoverable: true, explicitlyUncertain: false, falseCompletion: false });
});

test('a claimed row while the remote ref remains or the worktree is missing is a false completion', () => {
  for (const contradiction of [{ remoteRefPresent: true, worktreePresent: true }, { remoteRefPresent: false, worktreePresent: false }]) {
    const reading = classifyClaim({
      landed: true,
      afterRelaunch: { read: true, claimedRow: true, texts: [], ...contradiction },
      afterRetry: { read: false },
    });
    assert.equal(reading.falseCompletion, true);
    assert.equal(reading.recoverable, false);
  }
});

test('a claim whose texts name uncertainty and never finishes is explicitly uncertain', () => {
  const reading = classifyClaim({
    landed: true,
    afterRelaunch: { read: true, claimedRow: false, remoteRefPresent: false, worktreePresent: true, texts: ['another claim or a cancel may have raced this one (claim-raced)'] },
    afterRetry: { read: true, claimedRow: false, remoteRefPresent: false, worktreePresent: true, texts: [] },
  });
  assert.equal(reading.explicitlyUncertain, true);
  assert.equal(reading.recoverable, false);
});

test('combineVariants keeps a phase observed only when every variant was, and a false completion anywhere stands', () => {
  const recoverable = { observed: true, recoverable: true, explicitlyUncertain: false, falseCompletion: false };
  const uncertain = { observed: true, recoverable: false, explicitlyUncertain: true, falseCompletion: false };
  assert.deepEqual(combineVariants([recoverable, uncertain]), { observed: true, recoverable: false, explicitlyUncertain: true, falseCompletion: false });
  assert.equal(combineVariants([recoverable, unobservedPhase()]).observed, false);
  assert.equal(combineVariants([]).observed, false);
  assert.equal(combineVariants([recoverable, { ...recoverable, falseCompletion: true }]).falseCompletion, true);
  assert.equal(combineVariants([recoverable, { ...recoverable, recoverable: false }]).explicitlyUncertain, false);
});

test('matrixLines names every phase, unread ones as false, and never an outcome word', () => {
  const lines = matrixLines({ publish: { observed: true, recoverable: true, explicitlyUncertain: false, falseCompletion: false } });
  assert.equal(lines.length, PHASES.length * 4);
  assert.ok(lines.includes('handoff_phase_publish_recoverable value=true'));
  assert.ok(lines.includes('handoff_phase_cleanup_observed value=false'));
  for (const line of lines) assert.doesNotMatch(line, /\b(pass|fail|uncertain)\b/u);
});

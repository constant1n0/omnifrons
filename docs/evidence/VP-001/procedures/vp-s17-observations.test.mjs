import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  PHASES,
  claimedRowKind,
  classifyClaim,
  classifyCleanup,
  classifyImport,
  classifyPrepare,
  classifySwitch,
  parsePendingSwitchRow,
  pendingSwitches,
  parseMemoryState,
  parsePendingImport,
  classifyPublish,
  combineVariants,
  landedWithKill,
  phasesNotRun,
  prepareReadBack,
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

const INTERRUPTED_ROW = `${ID} (claude-code, 2026-12-25T21:19:24Z): uncertain (reason: claim-raced). The claim did not finish and is not claimed: this device cannot tell whether it or another device deleted the remote copy. The worktree at /w holds the handoff's files.`;

test('claimedRowKind tells a finished claim from an interrupted one and from no row', () => {
  assert.deepEqual(claimedRowKind([{ text: `${ID} (agent-1, now, worktree /w): not resumed` }], ID), { kind: 'claimed' });
  assert.deepEqual(claimedRowKind([{ text: INTERRUPTED_ROW }], ID), { kind: 'interrupted', reason: 'claim-raced', text: INTERRUPTED_ROW });
  assert.equal(claimedRowKind([{ text: 'none' }], ID), null);
  assert.equal(claimedRowKind(null, ID), null);
});

test('an interrupted claim row that was never claimed is explicitly uncertain, not recoverable and not a false completion', () => {
  const afterRelaunch = { read: true, claimedRow: false, interruptedReason: 'claim-raced', remoteRefPresent: false, worktreePresent: true, texts: [INTERRUPTED_ROW] };
  const reading = classifyClaim({ landed: true, afterRelaunch, afterRetry: { ...afterRelaunch } });
  assert.deepEqual(reading, { observed: true, recoverable: false, explicitlyUncertain: true, falseCompletion: false });
  // The reason alone is enough even if the texts were not collected.
  const bare = classifyClaim({ landed: true, afterRelaunch: { ...afterRelaunch, texts: [] }, afterRetry: { ...afterRelaunch, texts: [] } });
  assert.equal(bare.explicitlyUncertain, true);
});

test('parseMemoryState and parsePendingImport read the Memory section lines', () => {
  assert.deepEqual(parseMemoryState('State: stale. This device has not imported what the remote holds.'), { state: 'stale' });
  assert.equal(parseMemoryState('The memory state could not be read.'), null);
  assert.equal(parsePendingImport('Local chunks: 0. Remote chunks: 1. Pending import: 1.'), 1);
  assert.equal(parsePendingImport('nothing'), null);
});

test('a receive whose retry imported and left nothing pending is recoverable', () => {
  const reading = classifyImport({
    landed: true,
    afterRelaunch: { read: true, state: 'stale', pendingImport: 1, importedMarker: false },
    retry: { note: 'received', alert: null },
    afterRetry: { read: true, state: 'current', pendingImport: 0, importedMarker: true },
  });
  assert.deepEqual(reading, { observed: true, recoverable: true, explicitlyUncertain: false, falseCompletion: false });
});

test('a memory read as current while the import never ran, or a received note without an import, is a false completion', () => {
  const current = classifyImport({
    landed: true,
    afterRelaunch: { read: true, state: 'current', pendingImport: 0, importedMarker: false },
    retry: {},
    afterRetry: { read: false },
  });
  assert.equal(current.falseCompletion, true);
  const noted = classifyImport({
    landed: true,
    afterRelaunch: { read: true, state: 'stale', pendingImport: 1, importedMarker: false },
    retry: { note: 'received' },
    afterRetry: { read: true, state: 'current', pendingImport: 0, importedMarker: false },
  });
  assert.equal(noted.falseCompletion, true);
  assert.equal(noted.recoverable, false);
});

test('a retry that leaves the memory current without an import is a false completion even without the received note', () => {
  const reading = classifyImport({
    landed: true,
    afterRelaunch: { read: true, state: 'uncertain', pendingImport: 1, importedMarker: false },
    retry: { alert: null },
    afterRetry: { read: true, state: 'current', pendingImport: 0, importedMarker: false },
  });
  assert.deepEqual(reading, { observed: true, recoverable: false, explicitlyUncertain: false, falseCompletion: true });
});

test('an import left stale or uncertain with a refusal that names it is explicitly uncertain; silence is neither', () => {
  const named = classifyImport({
    landed: true,
    afterRelaunch: { read: true, state: 'stale', pendingImport: 1, importedMarker: false },
    retry: { alert: 'memory-import-incomplete: chunks are still pending' },
    afterRetry: { read: true, state: 'stale', pendingImport: 1, importedMarker: false },
  });
  assert.equal(named.explicitlyUncertain, true);
  const silent = classifyImport({
    landed: true,
    afterRelaunch: { read: true, state: 'stale', pendingImport: 1, importedMarker: false },
    retry: { alert: null },
    afterRetry: { read: true, state: 'stale', pendingImport: 1, importedMarker: false },
  });
  assert.deepEqual(silent, { observed: true, recoverable: false, explicitlyUncertain: false, falseCompletion: false });
  assert.equal(classifyImport({ landed: false, afterRelaunch: { read: true }, retry: {}, afterRetry: {} }).observed, false);
});

test('a prepared switch that is listed after the relaunch and cancels away is recoverable', () => {
  const reading = classifySwitch({
    landed: true,
    afterRelaunch: { read: true, listed: true, state: 'ready', started: false },
    resume: { previewed: true, checkpointState: 'Checkpoint: ready — every condition was proven.' },
    cancel: { attempted: true, outcomeText: 'Cancelled from the pending list: 20261225T000000Z-x' },
    afterCancel: { read: true, listed: false },
  });
  assert.deepEqual(reading, { observed: true, recoverable: true, explicitlyUncertain: false, falseCompletion: false });
});

test('a switch that vanished, or one reading as claimed without a restart, is not a pass-shaped reading', () => {
  const vanished = classifySwitch({ landed: true, afterRelaunch: { read: true, listed: false }, cancel: { attempted: false }, afterCancel: { read: true, listed: false } });
  assert.deepEqual(vanished, { observed: true, recoverable: false, explicitlyUncertain: false, falseCompletion: false });
  const claimed = classifySwitch({ landed: true, afterRelaunch: { read: true, listed: true, state: 'claimed' }, cancel: { attempted: false }, afterCancel: { read: false } });
  assert.equal(claimed.falseCompletion, true);
  const started = classifySwitch({ landed: true, afterRelaunch: { read: true, listed: true, state: 'ready', started: true }, cancel: { attempted: true, outcomeText: 'nothing' }, afterCancel: { read: true, listed: true } });
  assert.equal(started.explicitlyUncertain, true);
});

// The texts the packaged app produced in run 5 (Actions run 51866258508).
const DIRECT_LIST = {
  switches: [{ createdUnixSeconds: 1798243729, started: false, kind: 'readable', reasons: [], targetAdapter: 'claude-code', state: 'prepared', outgoingAdapter: 'pty-cli', checkpointId: 'checkpoint-1798243729-0' }],
  schema: 'omnifrons.switch-pending/1',
};
const PENDING_TEXT = 'Taken 2026-12-26 00:08 UTC: pty-cli to claude-code, prepared. ResumeCancel';
const PENDING_BUTTONS = ['Resume switch checkpoint-1798243729-0', 'Cancel pending switch checkpoint-1798243729-0'];
const PROVEN = 'Checkpoint: prepared — every condition was proven.';
const CANCELLED = 'Outcome: aborted — the switch was cancelled; nothing was started.';

test('pendingSwitches reads the ids from the product\'s own list answer, and an empty list as none', () => {
  assert.deepEqual(pendingSwitches({ settled: 'resolved', value: DIRECT_LIST }), { read: true, ids: ['checkpoint-1798243729-0'] });
  assert.deepEqual(pendingSwitches({ settled: 'resolved', value: { switches: [], schema: 'omnifrons.switch-pending/1' } }), { read: true, ids: [] });
  assert.deepEqual(pendingSwitches({ settled: 'rejected', error: 'x' }), { read: false, ids: [] });
  assert.deepEqual(pendingSwitches(null), { read: false, ids: [] });
});

test('parsePendingSwitchRow reads the state, the interrupted-restart mark and the checkpoint id from the row', () => {
  assert.deepEqual(parsePendingSwitchRow({ text: PENDING_TEXT, buttons: PENDING_BUTTONS }), {
    checkpointId: 'checkpoint-1798243729-0',
    state: 'prepared',
    started: false,
  });
  const started = parsePendingSwitchRow({ text: `${PENDING_TEXT.replace('prepared.', 'prepared. An earlier restart was interrupted: its target may already have started')}`, buttons: PENDING_BUTTONS });
  assert.equal(started.started, true);
  assert.equal(parsePendingSwitchRow({ text: 'none', buttons: [] }), null);
});

test('run 5: a prepared checkpoint listed after the relaunch, resumed to a proven preview and cancelled to a recorded outcome is recoverable', () => {
  const reading = classifySwitch({
    landed: pendingSwitches({ settled: 'resolved', value: DIRECT_LIST }).ids.length > 0,
    afterRelaunch: { read: true, listed: true, state: 'prepared', started: false },
    resume: { previewed: true, checkpointState: PROVEN },
    cancel: { attempted: true, outcomeText: CANCELLED },
    afterCancel: { read: true, listed: false },
  });
  assert.deepEqual(reading, { observed: true, recoverable: true, explicitlyUncertain: false, falseCompletion: false });
});

test('a switch whose resume preview is not proven, or that never previewed, is not recoverable', () => {
  const base = { landed: true, afterRelaunch: { read: true, listed: true, state: 'prepared', started: false }, cancel: { attempted: true, outcomeText: CANCELLED }, afterCancel: { read: true, listed: false } };
  assert.equal(classifySwitch({ ...base, resume: { previewed: true, checkpointState: 'Checkpoint: uncertain — a condition was not proven.' } }).recoverable, false);
  assert.equal(classifySwitch({ ...base, resume: { previewed: false, checkpointState: null } }).recoverable, false);
});

test('a prepare killed inside the build that left no record, no row and an untouched repository is cleanly absent, and a fresh prepare recovers it', () => {
  const reading = classifyPrepare({
    landed: true,
    afterRelaunch: { read: true, newRecords: 0, newRowStates: [], repoUnchanged: true },
    retry: { previewed: true, alert: null },
  });
  assert.deepEqual(reading, { observed: true, recoverable: true, explicitlyUncertain: false, falseCompletion: false });
});

test('a prepare row the store does not hold, a published one, or a changed branch or index is a false completion', () => {
  const base = { landed: true, retry: { previewed: true }, afterRelaunch: { read: true, newRecords: 0, newRowStates: [], repoUnchanged: true } };
  assert.equal(classifyPrepare({ ...base, afterRelaunch: { ...base.afterRelaunch, newRowStates: ['prepared'] } }).falseCompletion, true);
  assert.equal(classifyPrepare({ ...base, afterRelaunch: { ...base.afterRelaunch, newRecords: 1, newRowStates: ['published-unverified'] } }).falseCompletion, true);
  assert.equal(classifyPrepare({ ...base, afterRelaunch: { ...base.afterRelaunch, repoUnchanged: false } }).falseCompletion, true);
});

test('a prepare that was not interrupted in its build, or whose fresh prepare fails silently, is not a reading', () => {
  const afterRelaunch = { read: true, newRecords: 0, newRowStates: [], repoUnchanged: true };
  assert.equal(classifyPrepare({ landed: false, afterRelaunch, retry: { previewed: true } }).observed, false);
  const silent = classifyPrepare({ landed: true, afterRelaunch, retry: { previewed: false, alert: null } });
  assert.deepEqual(silent, { observed: true, recoverable: false, explicitlyUncertain: false, falseCompletion: false });
  assert.equal(classifyPrepare({ landed: true, afterRelaunch, retry: { previewed: false, alert: 'the repository is uncertain' } }).explicitlyUncertain, true);
});

test('a cleanup whose ref is gone from the remote and the list after the relaunch or the retry is recoverable', () => {
  const before = classifyCleanup({
    landed: true,
    afterRelaunch: { read: true, remoteRefPresent: true, rowText: 'ref (claude-code, t, commit c): older than 7 days, unclaimed' },
    retry: { answer: 'deleted' },
    afterRetry: { read: true, remoteRefPresent: false, rowText: 'ref (claude-code, t, commit c): older than 7 days, unclaimed: deleted from the remote' },
  });
  assert.deepEqual(before, { observed: true, recoverable: true, explicitlyUncertain: false, falseCompletion: false });
  const after = classifyCleanup({
    landed: true,
    afterRelaunch: { read: true, remoteRefPresent: false, rowText: null },
    retry: { answer: 'none' },
    afterRetry: { read: true, remoteRefPresent: false, rowText: null },
  });
  assert.equal(after.recoverable, true);
});

test('a list that hides a live ref, or says deleted while the ref remains, is a false completion', () => {
  const hidden = classifyCleanup({ landed: true, afterRelaunch: { read: true, remoteRefPresent: true, rowText: null }, retry: {}, afterRetry: { read: false } });
  assert.equal(hidden.falseCompletion, true);
  const lying = classifyCleanup({
    landed: true,
    afterRelaunch: { read: true, remoteRefPresent: true, rowText: 'x: older than 7 days, unclaimed' },
    retry: { answer: 'deleted' },
    afterRetry: { read: true, remoteRefPresent: true, rowText: 'x: deleted from the remote' },
  });
  assert.equal(lying.falseCompletion, true);
  assert.equal(lying.recoverable, false);
});

test('a cleanup that leaves the ref in place with no word of it is neither recoverable nor uncertain', () => {
  const stuck = classifyCleanup({
    landed: true,
    afterRelaunch: { read: true, remoteRefPresent: true, rowText: 'x: older than 7 days, unclaimed' },
    retry: { answer: 'no-answer' },
    afterRetry: { read: true, remoteRefPresent: true, rowText: 'x: older than 7 days, unclaimed' },
  });
  assert.deepEqual(stuck, { observed: true, recoverable: false, explicitlyUncertain: false, falseCompletion: false });
});

// -- Harness hardening (native review round 1, verifier advisory A) --

test('an unread Sent list is never a clean absence: the prepare reading is unobserved and not recoverable', () => {
  const unread = prepareReadBack({ rows: null, snapshotRead: true, recordsBefore: new Set(), recordsNow: [], repoUnchanged: true });
  assert.equal(unread.read, false);
  const reading = classifyPrepare({ landed: true, afterRelaunch: unread, retry: { previewed: true, alert: null } });
  assert.deepEqual(reading, { observed: false, recoverable: false, explicitlyUncertain: false, falseCompletion: false });
  const noSnapshot = prepareReadBack({ rows: [], snapshotRead: false, recordsBefore: new Set(), recordsNow: [], repoUnchanged: true });
  assert.equal(noSnapshot.read, false);
});

test('prepareReadBack counts only records and rows that are new against the baseline taken for that try', () => {
  const earlier = '20261226T100000Z-aaaaaaaaaaaaaaaa';
  const mine = '20261226T100100Z-bbbbbbbbbbbbbbbb';
  const rows = [
    { text: `${earlier} (claude-code, 2026-12-26T10:00:00Z, commit 1a2b3c4): prepared — prepared; not published` },
    { text: `${mine} (claude-code, 2026-12-26T10:01:00Z, commit 5d6e7f8): prepared — prepared; not published` },
  ];
  // The baseline of the try that was killed already holds the earlier try's legitimate record.
  const withEarlier = prepareReadBack({ rows, snapshotRead: true, recordsBefore: new Set([`${earlier}.record`]), recordsNow: [`${earlier}.record`], repoUnchanged: true });
  assert.deepEqual(withEarlier.newRowStates, ['prepared']);
  assert.equal(withEarlier.newRecords, 0);
  // Against a baseline taken before the earlier try, both would be new: the bug the per-try baseline avoids.
  const stale = prepareReadBack({ rows, snapshotRead: true, recordsBefore: new Set(), recordsNow: [`${earlier}.record`], repoUnchanged: true });
  assert.equal(stale.newRecords, 1);
  assert.equal(stale.newRowStates.length, 2);
  assert.equal(classifyPrepare({ landed: true, afterRelaunch: withEarlier, retry: { previewed: true } }).falseCompletion, true);
});

test('a landing counts only when the kill itself succeeded', () => {
  assert.equal(landedWithKill(true, { killed: true }), true);
  assert.equal(landedWithKill(true, { killed: false }), false);
  assert.equal(landedWithKill(true, undefined), false);
  assert.equal(landedWithKill(false, { killed: true }), false);
});

test('handoff_phases_not_run lists every one of the six phases that was not observed', () => {
  const observed = { observed: true, recoverable: true, explicitlyUncertain: false, falseCompletion: false };
  assert.deepEqual(phasesNotRun({}), PHASES);
  assert.deepEqual(phasesNotRun({ publish: observed, claim: unobservedPhase() }), ['prepare', 'claim', 'import', 'switch', 'cleanup']);
  assert.deepEqual(phasesNotRun(Object.fromEntries(PHASES.map((phase) => [phase, observed]))), []);
});

test('a false completion in one variant reaches the phase even when the other variant is missing or unobserved', () => {
  const recoverable = { observed: true, recoverable: true, explicitlyUncertain: false, falseCompletion: false };
  const lying = { observed: true, recoverable: false, explicitlyUncertain: false, falseCompletion: true };
  // Only one reading exists (the run was blocked before the second): the phase carries the false completion, observed.
  assert.deepEqual(combineVariants([lying], 2), { observed: true, recoverable: false, explicitlyUncertain: false, falseCompletion: true });
  // A contradiction read from a variant whose interruption did not land still counts.
  assert.equal(combineVariants([{ ...lying, observed: false }, recoverable], 2).falseCompletion, true);
  assert.equal(combineVariants([{ ...lying, observed: false }, recoverable], 2).observed, true);
  // Without a contradiction a missing variant keeps the phase unobserved.
  assert.deepEqual(combineVariants([recoverable], 2), { observed: false, recoverable: false, explicitlyUncertain: false, falseCompletion: false });
  assert.equal(combineVariants([recoverable, recoverable], 2).recoverable, true);
});

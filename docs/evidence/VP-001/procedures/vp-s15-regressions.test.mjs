// `node --test` regressions for the seven findings of the independent
// verification of ec890c9 (the feature document's L98), one or more per
// finding, each from the case the verification named, and for the fourth
// short run (L115: entries trimmed before they were drawn). A missing, malformed,
// stale or interrupted reading may only leave a fact unproven; a
// contradiction needs two independent fresh readings. Platform-neutral
// except where marked.

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import * as O from './vp-s15-observations.mjs';
import { drawInUpdates, promptThen } from './vp-s15-panel-model.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const NONCE = '0123abcd-4567-89ef-0123-456789abcdef';
const PROMPT = O.promptFor('leg', NONCE);
const CTX = { prompt: PROMPT, nonce: NONCE };
const LINUX_ONLY = process.platform === 'linux' ? {} : { skip: 'sed and /proc (Linux only)' };

const span = (text) => ['span', text, 0, 0];
const mark = (text) => ['mark', text, 0, 0];
const marked = (drops, parts) => (drops > 0 ? [mark(`${drops} frames dropped before this entry — degraded, restart to replay`), ...parts] : parts);
const I = {
  prompt: () => [['#text', 'you: '], span(PROMPT)],
  log: () => [span('harness log: harness-logs/run-1-000000000-0.jsonl')],
  out: (n, drops = 0) => marked(drops, [span(`vp-s15 run=${NONCE} out=${n}`)]),
  diag: (text) => [span(`diagnostic: ${text}`)],
  end: (token = 'exited (code 0)') => [span(`state: ${token}`)],
  trimmed: (count, drops = 0) => [mark(`showing the last 2000 entries; ${count} earlier entries are not shown${drops > 0 ? `, and they had reported ${drops} ${drops === 1 ? 'frame' : 'frames'} dropped before them` : ''}`)],
  recovery: (replayed, evicted = 0) => [mark(`Omnifrons recovered ${replayed} ${replayed === 1 ? 'entry' : 'entries'} of this run after the window restarted${evicted > 0 ? `; ${evicted} older ${evicted === 1 ? 'entry is' : 'entries are'} no longer kept` : ''}.`)],
};
const outs = (from, to) => Array.from({ length: to - from }, (_, at) => I.out(from + at));
let tokens = 0;
const reading = (items, extra = {}) => ({ page: 'p1', nonce: NONCE, token: `t${(tokens += 1)}`, timeOrigin: 10, start: true, stop: false, badge: 'exited (code 0)', items, ...extra });
const status = (extra = {}) => ({ pid: 42, starttime: '7', stdout: 3, stderr: 0, pending: false, done: false, ...extra });

// -- 1. The equation balances places, not totals. --

test('1: a marker explains the drops right before its own entry only, never a jump after it', () => {
  // Written 0..3; shown 0, then 1 with one drop before it, then 3: nothing is
  // missing before 1, and nothing announces the 2 missing before 3.
  const accounting = O.account(reading([I.prompt(), I.log(), I.out(0), I.out(1, 1), I.out(3), I.end()]), { ...CTX, written: { out: 4, err: 0 } });
  assert.equal(accounting.accounted, false);
  assert.ok(accounting.violations.some((violation) => violation.kind === 'gap' && violation.n === 3), JSON.stringify(accounting.violations));
});

test('1: every marker shifted one frame earlier is a gap at each jump', () => {
  const items = [I.prompt(), I.log(), I.out(0), I.out(1, 2), I.out(4), I.out(5, 1), I.out(7), I.end()];
  const accounting = O.account(reading(items), { ...CTX, written: { out: 8, err: 0 } });
  assert.equal(accounting.accounted, false);
  assert.ok(accounting.violations.some((violation) => violation.kind === 'gap'));
});

test('1: with entries hidden by the trimmed line, the flood is never accounted for: their places are unknown', () => {
  // A message replaced by a shell diagnostic among the hidden entries would
  // balance the same totals.
  const shown = [...outs(18_000 - 1999, 18_000), I.end()];
  const written = 21_600;
  const items = [I.trimmed(written - 1999 + 2), ...shown];
  const judged = O.judgeFlood(reading(items), { ...CTX, status: status({ stdout: 18_000, stderr: 3_600, done: true }) });
  assert.equal(judged.accounted, false);
});

// -- 2. A replay count must be possible. --

const before = reading([I.prompt(), I.log(), ...outs(0, 20)], { page: 'p1', badge: 'running', stop: true, start: false });
const after = (items) => reading(items, { page: 'p2', badge: 'running', stop: true, start: false });
const RESTART = { before, pages: { before: 'p1', after: 'p2' }, ...CTX, status: status({ stdout: 60 }) };

test('2: a live run recovered with zero replayed entries is not recovered', () => {
  const judged = O.judgeRestart({ ...RESTART, after: after([I.prompt(), I.log(), ...outs(0, 25), I.recovery(0), ...outs(25, 40)]), finals: null });
  assert.equal(judged.recovered, false);
});

test('2: a recovery whose opening frame is missing, nothing evicted, is not recovered', () => {
  const judged = O.judgeRestart({ ...RESTART, after: after([I.prompt(), ...outs(0, 25), I.recovery(25), ...outs(25, 40)]), finals: null });
  assert.equal(judged.recovered, false);
  const neverShown = reading([I.prompt(), ...outs(0, 20)], { page: 'p1', badge: 'running', stop: true, start: false });
  assert.equal(O.judgeRestart({ ...RESTART, before: neverShown, after: after([I.prompt(), ...outs(0, 25), I.recovery(25), ...outs(25, 40)]), finals: null }).recovered, false, 'missing before as well');
});

test('2: a recovery whose replayed frames are not the ones read before is not recovered, nor came back', () => {
  const withShell = reading([I.prompt(), I.log(), ...outs(0, 10), I.diag('harness log unavailable: x'), ...outs(10, 20)], { page: 'p1', badge: 'running', stop: true, start: false });
  assert.equal(O.judgeRestart({ ...RESTART, before: withShell, after: after([I.prompt(), I.log(), ...outs(0, 25), I.recovery(26), ...outs(25, 40)]), finals: null }).recovered, false);
  assert.equal(O.judgeKillText({ ...KILL_REF(), before: withShell }).cameBack, false);
});

test('2: a kill recovery reporting more than the 2,000 kept frames never came back', () => {
  const lines = ['State: running', `you: ${PROMPT}`, 'harness log: harness-logs/run-1-000000000-0.jsonl', ...Array.from({ length: 20 }, (_, n) => `vp-s15 run=${NONCE} out=${n}`), 'Omnifrons recovered 2501 entries of this run after the window restarted.', 'Candidates'];
  const first = O.parseTextReading(lines.join('\n'), { prompt: PROMPT, marker: 'm-2501' });
  const judged = O.judgeKillText({ checked: true, before, first, second: first, finals: [null, null], ...CTX, accounts: [null, null], click: null, pidAfter: 'unread' });
  assert.equal(judged.cameBack, false);
});

// -- 3. Missing and stale readings decide nothing. --

const copyLines = (upTo, end = null) => ['State: running', `you: ${PROMPT}`, 'harness log: harness-logs/run-1-000000000-0.jsonl', ...Array.from({ length: 20 }, (_, n) => `vp-s15 run=${NONCE} out=${n}`), 'Omnifrons recovered 21 entries of this run after the window restarted.', ...Array.from({ length: upTo - 20 }, (_, at) => `vp-s15 run=${NONCE} out=${20 + at}`), ...(end === null ? [] : [`state: ${end}`]), 'Candidates'];
let markers = 0;
const copy = (upTo, end = null, badge = end ?? 'running') => O.parseTextReading(copyLines(upTo, end).join('\n').replace('State: running', `State: ${badge}`), { prompt: PROMPT, marker: `vp-s15-clip-${(markers += 1)}` });
const END = 'exited (code unreported)';
const KILL_REF = () => KILL;
const KILL = { checked: true, before, first: copy(25), second: copy(45), finals: [copy(60, END), copy(60, END)], ...CTX, accounts: [status({ stdout: 60 }), status({ stdout: 60 })], click: { sent: true, aliveBefore: true, goneAfter: true }, pidAfter: 'gone' };

test('the kill leg\'s copies, as a right product gives them, prove every kill fact: the cases below are not unread by accident', () => {
  const judged = O.judgeKillText(KILL);
  assert.deepEqual([judged.cameBack, judged.recovered, judged.continued, judged.accounted, judged.stopped], [true, true, true, true, true]);
});

test('the restart, as a right product gives it, proves every reload fact', () => {
  const final = () => reading([I.prompt(), I.log(), ...outs(0, 25), I.recovery(26), ...outs(25, 60), I.end(END)], { page: 'p2', badge: END, stop: false });
  const judged = O.judgeRestart({ ...RESTART, after: after([I.prompt(), I.log(), ...outs(0, 25), I.recovery(26), ...outs(25, 40)]), finals: [final(), final()] });
  assert.deepEqual([judged.beforeRead, judged.recovered, judged.continued, judged.accounted], [true, true, true, true]);
});

test('3: copies that did not replace a clipboard marker prove nothing', () => {
  const unmarked = (upTo) => O.parseTextReading(copyLines(upTo).join('\n'), { prompt: PROMPT });
  assert.equal(O.judgeKillText({ ...KILL, first: unmarked(25), second: unmarked(45) }).cameBack, false);
  const oneUnmarked = O.judgeKillText({ ...KILL, second: unmarked(45) });
  assert.deepEqual([oneUnmarked.cameBack, oneUnmarked.continued, oneUnmarked.stopped], [true, false, false], 'the unmarked copy alone is unread');
});

test('3: a missing reading before the kill proves no continuation', () => {
  assert.equal(O.judgeKillText({ ...KILL, before: null }).continued, false);
});

test('3: a missing second copy leaves the kill leg\'s stop unproven', () => {
  assert.equal(O.judgeKillText({ ...KILL, second: null }).stopped, false);
});

test('3: a stale last reading, of another page than the recovered one, accounts for nothing', () => {
  const final = reading([I.prompt(), I.log(), ...outs(0, 25), I.recovery(26), ...outs(25, 60), I.end(END)], { page: 'p1', badge: END, stop: false });
  const fresh = reading([I.prompt(), I.log(), ...outs(0, 25), I.recovery(26), ...outs(25, 60), I.end(END)], { page: 'p2', badge: END, stop: false });
  const judged = O.judgeRestart({ ...RESTART, after: after([I.prompt(), I.log(), ...outs(0, 25), I.recovery(26), ...outs(25, 40)]), finals: [final, fresh] });
  assert.equal(judged.accounted, false);
});

test('3: a gap seen in one intermediate reading only is no contradiction', () => {
  const gapped = reading([I.prompt(), I.log(), ...outs(0, 10), ...outs(11, 20)], { page: 'p1', badge: 'running', stop: true });
  const final = () => reading([I.prompt(), I.log(), ...outs(0, 25), I.recovery(26), ...outs(25, 60), I.end(END)], { page: 'p2', badge: END, stop: false });
  const judged = O.judgeRestart({ ...RESTART, before: gapped, after: after([I.prompt(), I.log(), ...outs(0, 25), I.recovery(26), ...outs(25, 40)]), finals: [final(), final()] });
  assert.equal(judged.gap, false);
});

test('3: an account of another process after the stop is no write after it', () => {
  const final = reading([I.prompt(), I.log(), ...outs(0, 60), I.end(END)], { badge: END, stop: false });
  const judged = O.judgeStop({ finals: [final, reading(final.items, { badge: END, stop: false })], ...CTX, accounts: [status({ stdout: 60 }), status({ stdout: 0, pid: 43, starttime: '9' })], pid: 'gone' });
  assert.equal(judged.writtenAfter, false);
});

// -- 4. A clipboard copy that a later intact copy disproves is no contradiction. --

test('4: one damaged copy returned twice, then two intact copies: no contradiction', () => {
  const damaged = (marker) => O.parseTextReading(copyLines(25).filter((line) => line !== `vp-s15 run=${NONCE} out=22`).join('\n'), { prompt: PROMPT, marker });
  const judged = O.judgeKillText({ ...KILL, first: damaged('m-a'), second: damaged('m-b') });
  assert.equal(judged.contradictions.gap, false, 'disproved by the intact copies after it');
  const sameCopy = damaged('m-c');
  assert.equal(O.judgeKillText({ ...KILL, first: sameCopy, second: sameCopy }).stopped, false, 'the same copy twice is not two copies');
});

// -- 5. One slow reading never decides that a run was not recovered. --

test('5: a single idle reading is too few to decide run_not_recovered', () => {
  const idle = reading([], { page: null, start: true, stop: false, badge: 'idle' });
  assert.equal(O.judgeNotRecovered({ samples: [{ reading: idle, at: 0 }], accounts: [status({ stdout: 1 }), status({ stdout: 9 })] }), false);
  assert.equal(O.judgeNotRecovered({ readings: [idle], accounts: [status({ stdout: 1 }), status({ stdout: 9 })], polls: 1 }), false, 'the old call decides nothing either');
});

// -- 6. Process identity. --

test('6: a driver chain this session did not start is never the kill target', () => {
  const rows = [
    { pid: 1, ppid: 0, comm: 'systemd', starttime: '1' },
    { pid: 500, ppid: 1, comm: 'tauri-driver', starttime: '2' },
    { pid: 501, ppid: 500, comm: 'WebKitWebDriver', starttime: '3' },
    { pid: 502, ppid: 501, comm: 'omnifrons-shell', starttime: '4' },
    { pid: 503, ppid: 502, comm: 'WebKitWebProces', starttime: '5' },
    { pid: 900, ppid: 1, comm: 'node', starttime: '6' },
  ];
  assert.notEqual(O.findKillTarget(rows).status, 'one', 'no session to tie it to');
  assert.notEqual(O.findKillTarget(rows, { self: 900 }).status, 'one', 'not below this scenario\'s own ancestors');
});

test('6: a /proc read that fails for another reason than absence is unread, not gone', async () => {
  const { readStat } = await import('./vp-s15-scenario.mjs');
  const failing = (code) => () => {
    throw Object.assign(new Error(code), { code });
  };
  assert.equal(O.pidState(readStat(42, failing('EIO')), '7'), 'unread');
  assert.equal(O.pidState(readStat(42, failing('ENOENT')), '7'), 'gone');
  assert.equal(O.pidState(readStat(42, failing('ESRCH')), '7'), 'gone');
  assert.equal(O.pidState('42 (vp-outbox-agent) Z 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 7 1 1', '7'), 'gone', 'a zombie');
});

test('6: a fixture registered by its nonce before its launch, not yet by its pid, is found and ended at the end', async () => {
  const { endLeftoverFixtures } = await import('./vp-s15-scenario.mjs');
  const alive = new Set([77]);
  const stat = (pid) => (alive.has(pid) ? `${pid} (vp-outbox-agent) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 7 1 1` : null);
  const account = () => ({ pid: 77, starttime: '7', stdout: 1, stderr: 0, pending: false, done: false });
  const ended = await endLeftoverFixtures([{ leg: 'kill', nonce: NONCE, mode: 's15-steady' }], { stat, account, kill: (pid) => alive.delete(pid), pause: async () => undefined });
  assert.deepEqual(ended.map((entry) => [entry.leg, entry.pid, entry.state]), [['kill', 77, 'gone']]);
});

// -- 7. Redaction, for any number of leading slashes. --

test('7: the scenario\'s own lines redact a path after three slashes', LINUX_ONLY, () => {
  const result = spawnSync(process.execPath, ['--input-type=module', '-e', `import { emit } from ${JSON.stringify(join(HERE, 'vp-s15-scenario.mjs'))}; emit('error', 'bad ///tmp/owned/file and reason:///tmp/x and cc -I///tmp/y');`], { encoding: 'utf8', timeout: 20_000 });
  assert.equal(result.stdout, 'error=bad <path> and reason:<path> and cc -I<path>\n');
});

test('7: the VP-S2 path filter redacts a path after any number of leading slashes', LINUX_ONLY, () => {
  const result = spawnSync('sed', ['-E', '-f', join(HERE, 'vp-s2-redact.sed')], { input: 'bad ///tmp/owned/file\nx ////a/b and reason:///tmp/x and cc -I///tmp/y\n', encoding: 'utf8', env: { ...process.env, LC_ALL: 'C.UTF-8' }, timeout: 20_000 });
  assert.equal(result.stdout, 'bad <path>\nx <path> and reason:<path> and cc -I<path>\n');
});

// -- L115: an update that brings more than the panel keeps trims entries it never draws. --

/** The flood's 21,600 lines, every fourth frame lost and announced on the next, drawn in updates of `batch`. */
function bigFlood(batch) {
  const all = [I.prompt(), I.log()];
  let pending = 0;
  for (let n = 0; n < 18_000; n += 1) {
    if (n % 4 === 3) {
      pending += 1;
      continue;
    }
    all.push(I.out(n, pending));
    pending = 0;
  }
  for (let e = 0; e < 3_600; e += 1) {
    all.push(marked(pending, [span(`diagnostic: vp-s15 run=${NONCE} err=${e}`)]));
    pending = 0;
  }
  all.push(I.end());
  return { all, ...drawInUpdates(all, promptThen(all, batch), I.trimmed) };
}
const FLOOD_DONE = status({ stdout: 18_000, stderr: 3_600, done: true });

test('L115: a flood drawn in updates of more than 2,000 entries is accounted for, the entries never drawn by number at their update\'s edge', () => {
  for (const batch of [1, 3_000, 6_000]) {
    const run = bigFlood(batch);
    const judged = O.judgeFlood({ finals: [reading(run.shown), reading(run.shown)], record: run.record, ...CTX, status: FLOOD_DONE, page: 'p1' });
    assert.equal(judged.accounted, true, `batch ${batch}`);
  }
});

test('L115: the recovered flood is judged against the page before the reload, whatever updates drew it', () => {
  const run = bigFlood(6_000);
  const frames = run.all.slice(1);
  const evicted = frames.length - 2_000;
  const dropsOf = (slice) => slice.reduce((sum, parts) => sum + (O.classifyItem(parts).drops ?? 0), 0);
  const view = [I.trimmed(2, dropsOf(frames.slice(evicted, evicted + 1))), ...frames.slice(evicted + 1), [mark(`Omnifrons recovered 2000 entries of this run after the window restarted; ${evicted} older entries are no longer kept, and they had reported ${dropsOf(frames.slice(0, evicted))} frames dropped before them.`)]];
  const judged = O.judgeFloodRecovered({ readings: [reading(view, { page: 'p2' }), reading(view, { page: 'p2' })], before: reading(run.shown), beforePage: 'p1', ...CTX, status: FLOOD_DONE, page: 'p2' });
  assert.equal(judged.accounted, true);
});

// `node --test` coverage for the pure VP-S15 judges (`vp-s15-observations.mjs`):
// readings that prove, readings that contradict and readings that must
// stay unread are each pinned, rule by rule. The page scripts run in a
// jsdom page (the renderer's own jsdom) holding the markup AgentPanel.tsx
// draws, and the templates the judges parse are tied to the product's
// source. Platform-neutral: nothing here spawns a process or opens a window.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { drawInUpdates, promptThen } from './vp-s15-panel-model.mjs';

import {
  ARM_SCRIPT,
  CLICK_SCRIPT,
  EXPECTED_MANIFESTS,
  FACT_NAMES,
  LEGS,
  MAX_SHOWN,
  PROGRESS_SCRIPT,
  READ_SCRIPT,
  STOP_TOKENS,
  account,
  buildFacts,
  classifyItem,
  expectedMalformed,
  findKillTarget,
  judgeCancel,
  judgeFlood,
  judgeFloodRecovered,
  judgeKill,
  judgeMalformed,
  judgeNotRecovered,
  judgeRestart,
  judgeStop,
  manifestMatches,
  parseProcStat,
  parseReading,
  parseStatus,
  parseTextReading,
  parseWebProcessLog,
  pidState,
  progressEnded,
  stopClickPoint,
  judgeKillText,
  findApp,
  parseGeometry,
  STOP_RECT_SCRIPT,
  RECORD_SCRIPT,
  MAX_RECORD,
  parseRecord,
  NOT_RECOVERED_MIN_READINGS,
  NOT_RECOVERED_MIN_SPAN_MS,
  promptFor,
  targetStillHolds,
} from './vp-s15-observations.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = join(HERE, '..', '..', '..', '..');
/** A source file as text, line ends normalized (a Windows checkout has CRLF). */
const source = (...parts) => readFileSync(join(REPO, ...parts), 'utf8').replace(/\r\n/gu, '\n');

const NONCE = '0123abcd-4567-89ef-0123-456789abcdef';
const OTHER = 'ffffffff-4567-89ef-0123-456789abcdef';
const PROMPT = promptFor('leg', NONCE);
const CTX = { prompt: PROMPT, nonce: NONCE };

// -- Items, as READ_SCRIPT gives them: the children of one list item. --

const span = (text) => ['span', text, 0, 0];
const mark = (text) => ['mark', text, 0, 0];
const marked = (drops, parts) => (drops > 0 ? [mark(`${drops} frames dropped before this entry — degraded, restart to replay`), ...parts] : parts);
const I = {
  prompt: (text = PROMPT) => [['#text', 'you: '], span(text)],
  log: () => [span('harness log: harness-logs/run-1-000000000-0.jsonl')],
  out: (n, drops = 0, nonce = NONCE) => marked(drops, [span(`vp-s15 run=${nonce} out=${n}`)]),
  err: (n, drops = 0, nonce = NONCE) => marked(drops, [span(`diagnostic: vp-s15 run=${nonce} err=${n}`)]),
  diag: (text, drops = 0) => marked(drops, [span(`diagnostic: ${text}`)]),
  text: (text, truncated = false, drops = 0) => marked(drops, truncated ? [span(text), span(' (truncated)')] : [span(text)]),
  end: (token = 'exited (code 0)', drops = 0) => marked(drops, [span(`state: ${token}`)]),
  candidates: () => [span('candidates: 0 total, 0 candidate, 0 escape, 0 linked, 0 attributed, 0 unattributed, 0 unreadable, 0 unmatched proposals')],
  scan: () => [span('scan: 3 scanned, 0 findings, 0 ignored, 0 excluded, 0 unreadable')],
  trimmed: (count, drops = 0) => [mark(`showing the last 2000 entries; ${count} earlier entries are not shown${drops > 0 ? `, and they had reported ${drops} ${drops === 1 ? 'frame' : 'frames'} dropped before them` : ''}`)],
  recovery: (replayed, evicted = 0, drops = 0) => {
    let line = `Omnifrons recovered ${replayed} ${replayed === 1 ? 'entry' : 'entries'} of this run after the window restarted`;
    if (evicted > 0) line += `; ${evicted} older ${evicted === 1 ? 'entry is' : 'entries are'} no longer kept${drops > 0 ? `, and they had reported ${drops} ${drops === 1 ? 'frame' : 'frames'} dropped before them` : ''}`;
    return [mark(`${line}.`)];
  },
};
let tokens = 0;
/** A fresh reading: each has its own read token. */
const reading = (items, extra = {}) => ({ page: 'p1', nonce: NONCE, token: `t${(tokens += 1)}`, timeOrigin: 10, start: true, stop: false, badge: 'exited (code 0)', items, ...extra });
/** Two fresh readings of the same page and transcript. */
const twice = (items, extra = {}) => [reading(items, extra), reading(items, extra)];
const outs = (from, to, drops = () => 0) => Array.from({ length: to - from }, (_, at) => I.out(from + at, drops(from + at)));
const status = (extra = {}) => ({ pid: 42, starttime: '7', stdout: 3, stderr: 0, pending: false, done: false, ...extra });

// -- The fixture. --

test('the prompt carries the leg and the launch nonce', () => {
  assert.equal(promptFor('flood', NONCE), `VP-S15 flood: run=${NONCE}`);
});

test('each manifest is read exactly, whatever its key order, and anything else is not', () => {
  for (const [mode, manifest] of Object.entries(EXPECTED_MANIFESTS)) {
    assert.equal(manifestMatches(mode, JSON.stringify(manifest)), true, mode);
    const reversed = Object.fromEntries(Object.entries(manifest).reverse());
    assert.equal(manifestMatches(mode, JSON.stringify(reversed)), true, `${mode} reordered`);
    assert.equal(manifestMatches(mode, JSON.stringify({ ...manifest, extra: 1 })), false, `${mode} with more`);
  }
  assert.equal(manifestMatches('s15-flood', JSON.stringify({ ...EXPECTED_MANIFESTS['s15-flood'], bursts: 5 })), false);
  assert.equal(manifestMatches('s15-flood', JSON.stringify(EXPECTED_MANIFESTS['s15-steady'])), false);
  assert.equal(manifestMatches('s2-corpus', '{}'), false);
  assert.equal(manifestMatches('s15-flood', 'not json'), false);
  assert.equal(manifestMatches('s15-flood', null), false);
});

test('the judges expect what the fixture writes: the manifests, the over-long line, the line cap', () => {
  const fixture = source('tools', 'vp-outbox-agent', 'src', 's15.rs');
  const constant = (name) => Number(new RegExp(`const ${name}: (?:u64|usize) = ([0-9_]+);`, 'u').exec(fixture)[1].replace(/_/gu, ''));
  const flood = EXPECTED_MANIFESTS['s15-flood'];
  assert.equal(flood.stdout.lines, constant('FLOOD_BURSTS') * constant('FLOOD_OUT_PER_BURST'));
  assert.equal(flood.stderr.lines, constant('FLOOD_BURSTS') * constant('FLOOD_ERR_PER_BURST'));
  assert.equal(flood.pauseMs, constant('FLOOD_PAUSE_MS'));
  assert.equal(EXPECTED_MANIFESTS['s15-steady'].stdout.intervalMs, constant('STEADY_INTERVAL_MS'));
  assert.equal(EXPECTED_MANIFESTS['s15-steady'].stdout.maxLines, constant('STEADY_MAX_LINES'));
  assert.equal(EXPECTED_MANIFESTS['s15-malformed'].overLongBytes, constant('OVER_LONG_BYTES'));
  assert.match(source('crates', 'omnifrons-app', 'src', 'harness_adapter.rs'), /pub const LINE_ASSEMBLER_CAP_BYTES: usize = 64 \* 1024;/u);
  const lines = expectedMalformed(NONCE);
  assert.equal(lines.length, 11);
  const overLong = lines.find((line) => line.label === 'over-long');
  assert.equal(overLong.text.length, 64 * 1024);
  assert.equal(overLong.truncated, true);
  assert.ok(overLong.text.startsWith(`{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"vp-s15 run=${NONCE} bad=over-long x`));
  assert.equal(lines.find((line) => line.label === 'not-utf8').text, `vp-s15 run=${NONCE} bad=not-utf8 \ufffd\ufffd end`);
  assert.equal(lines.find((line) => line.label === 'wrong-type').text, `{"text":42,"type":"text","vp-s15":"run=${NONCE} bad=wrong-type"}`);
});

test('the fixture account is read exactly for its launch, and anything else is unread', () => {
  const text = JSON.stringify({ mode: 's15-steady', nonce: NONCE, pid: 42, starttime: '7', stdout: 3, stderr: 0, pending: false, done: false });
  assert.deepEqual(parseStatus(text, { mode: 's15-steady', nonce: NONCE }), status());
  assert.equal(parseStatus(text, { mode: 's15-flood', nonce: NONCE }), null, 'another mode');
  assert.equal(parseStatus(text, { mode: 's15-steady', nonce: OTHER }), null, 'another launch');
  const base = JSON.parse(text);
  for (const broken of [{ ...base, extra: 1 }, { ...base, pid: 0 }, { ...base, pid: '42' }, { ...base, starttime: 'x' }, { ...base, stdout: -1 }, { ...base, pending: 'no' }, (({ done, ...rest }) => rest)(base)]) {
    assert.equal(parseStatus(JSON.stringify(broken), { mode: 's15-steady', nonce: NONCE }), null, JSON.stringify(broken));
  }
  assert.equal(parseStatus('{', { mode: 's15-steady', nonce: NONCE }), null);
  assert.deepEqual(parseStatus(JSON.stringify({ ...base, starttime: null }), { mode: 's15-steady', nonce: NONCE }).starttime, null);
});

// -- Processes. --

const stat = (pid, comm, ppid, starttime, state = 'S') => `${pid} (${comm}) ${state} ${ppid} ${pid} ${pid} 0 -1 4194560 1 0 0 0 0 0 0 0 20 0 1 0 ${starttime} 1000 10 18446744073709551615`;

test('a /proc stat line is read with its name, state, parent and start time, a name with spaces and parentheses included', () => {
  assert.deepEqual(parseProcStat(stat(12, 'omnifrons-shell', 11, '777')), { comm: 'omnifrons-shell', state: 'S', ppid: 11, starttime: '777' });
  assert.deepEqual(parseProcStat(stat(13, 'a (b) c', 12, '8')), { comm: 'a (b) c', state: 'S', ppid: 12, starttime: '8' });
  assert.equal(parseProcStat('garbage'), null);
  assert.equal(parseProcStat(null), null);
});

test('a process is gone when no process has its pid, it is a zombie, or another start time holds it; unread when the read failed or no start time tells', () => {
  assert.equal(pidState(null, '7'), 'gone');
  assert.equal(pidState(stat(42, 'vp-outbox-agent', 12, '7'), '7'), 'alive');
  assert.equal(pidState(stat(42, 'vp-outbox-agent', 12, '7', 'Z'), '7'), 'gone', 'a zombie');
  assert.equal(pidState(stat(42, 'other', 1, '9'), '7'), 'gone', 'the pid was reused');
  assert.equal(pidState(stat(42, 'vp-outbox-agent', 12, '7'), null), 'unread');
  assert.equal(pidState(undefined, '7'), 'unread', 'a read that failed otherwise than by absence');
  assert.equal(pidState('garbage', '7'), 'unread');
  assert.equal(pidState(null, null), 'gone');
});

// The scenario (pid 90) runs below with-webdriver.sh (pid 9), which started the driver.
const TABLE = [
  { pid: 1, ppid: 0, comm: 'systemd', starttime: '1' },
  { pid: 9, ppid: 1, comm: 'with-webdriver.', starttime: '2' },
  { pid: 90, ppid: 9, comm: 'node', starttime: '3' },
  { pid: 10, ppid: 9, comm: 'tauri-driver', starttime: '5' },
  { pid: 11, ppid: 10, comm: 'WebKitWebDriver', starttime: '6' },
  { pid: 12, ppid: 11, comm: 'omnifrons-shell', starttime: '7' },
  { pid: 20, ppid: 12, comm: 'bwrap', starttime: '8' },
  { pid: 13, ppid: 20, comm: 'WebKitWebProces', starttime: '9' },
  { pid: 14, ppid: 12, comm: 'WebKitNetworkPr', starttime: '9' },
  { pid: 30, ppid: 1, comm: 'WebKitWebProces', starttime: '3' },
  // Another session's chain, not below this scenario's wrapper.
  { pid: 60, ppid: 1, comm: 'tauri-driver', starttime: '4' },
  { pid: 61, ppid: 60, comm: 'WebKitWebDriver', starttime: '4' },
  { pid: 62, ppid: 61, comm: 'omnifrons-shell', starttime: '4' },
  { pid: 63, ppid: 62, comm: 'WebKitWebProces', starttime: '4' },
];
const SELF = { self: 90 };

test('the kill target is the one web process below the app of this session\'s own driver, never another', () => {
  assert.deepEqual(findKillTarget(TABLE, SELF), { status: 'one', app: { pid: 12, starttime: '7' }, target: { pid: 13, starttime: '9' } });
  assert.equal(findKillTarget(TABLE).status, 'unbound', 'no session to tie it to');
  assert.equal(findKillTarget(TABLE, { self: 63 }).status, 'no-driver', 'from the other chain, whose driver init started');
  assert.equal(findKillTarget(TABLE.filter((row) => row.pid !== 12), SELF).status, 'no-app');
  assert.equal(findKillTarget([...TABLE, { pid: 40, ppid: 11, comm: 'omnifrons-shell', starttime: '9' }], SELF).status, 'many-apps');
  assert.equal(findKillTarget([...TABLE, { pid: 41, ppid: 9, comm: 'tauri-driver', starttime: '9' }], SELF).status, 'many-drivers');
  assert.equal(findKillTarget(TABLE.map((row) => (row.pid === 11 ? { ...row, comm: 'bash' } : row)), SELF).status, 'no-driver', 'an app the native driver did not start');
  assert.equal(findKillTarget(TABLE.filter((row) => row.pid !== 13), SELF).status, 'no-web-process', 'the web process of another app is never a target');
  assert.equal(findKillTarget([...TABLE, { pid: 15, ppid: 12, comm: 'WebKitWebProces', starttime: '9' }], SELF).status, 'many-web-processes');
  assert.equal(findKillTarget(null, SELF).status, 'unread');
});

test('the target is killed only if it still holds right before: same pid, start time and app', () => {
  const found = findKillTarget(TABLE, SELF);
  assert.equal(targetStillHolds(TABLE, found, SELF), true);
  assert.equal(targetStillHolds(TABLE.map((row) => (row.pid === 13 ? { ...row, starttime: '99' } : row)), found, SELF), false, 'the pid was reused');
  assert.equal(targetStillHolds(TABLE.map((row) => (row.pid === 12 ? { ...row, starttime: '99' } : row)), found, SELF), false, 'another app');
  assert.equal(targetStillHolds(TABLE.filter((row) => row.pid !== 13), found, SELF), false);
  assert.equal(targetStillHolds(TABLE, found), false, 'unbound');
  assert.equal(targetStillHolds(TABLE, { status: 'no-app' }, SELF), false);
});

test('the app under test is the one omnifrons-shell below this session\'s own driver', () => {
  assert.deepEqual(findApp(TABLE, SELF), { status: 'one', app: { pid: 12, starttime: '7' } });
  assert.equal(findApp(TABLE.filter((row) => row.pid !== 12), SELF).status, 'no-app');
  assert.equal(findApp([...TABLE, { pid: 40, ppid: 11, comm: 'omnifrons-shell', starttime: '9' }], SELF).status, 'many-apps');
  assert.equal(findApp(TABLE).status, 'unbound');
  assert.equal(findApp(null, SELF).status, 'unread');
});

test('a window\'s size is read from xwininfo only in its exact shape', () => {
  const info = 'xwininfo: Window id: 0x1 "Omnifrons"\n\n  Absolute upper-left X:  0\n  Width: 1280\n  Height: 1900\n  Depth: 24\n';
  assert.deepEqual(parseGeometry(info), { width: 1280, height: 1900 });
  assert.deepEqual(parseGeometry(info.replace(/\n/gu, '\r\n')), { width: 1280, height: 1900 });
  for (const broken of [info.replace('Width: 1280', 'Width: x'), info.replace('  Height: 1900\n', ''), `${info}  Width: 10\n`, '', null]) assert.equal(parseGeometry(broken), null, JSON.stringify(broken));
});

// -- The malformed leg. --

const malformedItems = (lines = expectedMalformed(NONCE)) => [I.prompt(), I.log(), ...lines.map((line) => (line.kind === 'message' ? I.out(line.n) : I.text(line.text, line.truncated))), I.end()];
const DONE11 = status({ stdout: 11, done: true });
const malformed = (items, account_ = DONE11, finals = twice(items)) => judgeMalformed({ finals, ...CTX, status: account_, page: 'p1' });

test('every malformed line shown as its raw line, each message around it, in order, in two readings: proven', () => {
  const result = malformed(malformedItems());
  assert.deepEqual([result.read, result.eachShown, result.lost, result.misshown, result.repeated, result.reordered], [true, true, false, false, false, false]);
  const withShell = [...malformedItems()];
  withShell.splice(5, 0, I.diag('harness log unavailable: x'));
  assert.equal(malformed(withShell).eachShown, true, 'a shell diagnostic between them');
  const one = reading(malformedItems());
  assert.equal(malformed(null, DONE11, [one, one]).read, false, 'the same reading twice is not two');
  assert.equal(malformed(null, DONE11, [reading(malformedItems()), reading(malformedItems(), { page: 'p0' })]).read, false, 'a reading of another page');
});

test('a malformed line or a message found nowhere, in both readings, is lost; in one only, nothing', () => {
  const lines = expectedMalformed(NONCE);
  for (const at of [1, 2, 10]) {
    const result = malformed(malformedItems(lines.filter((_, index) => index !== at)));
    assert.deepEqual([result.lost, result.eachShown], [true, false], `without line ${at}`);
  }
  const once = malformed(null, DONE11, [reading(malformedItems(lines.filter((_, index) => index !== 1))), reading(malformedItems())]);
  assert.deepEqual([once.lost, once.eachShown], [false, false]);
});

test('a malformed line shown otherwise than its raw line is misshown: altered, understood, untruncated or as a diagnostic', () => {
  const lines = expectedMalformed(NONCE);
  const variants = [
    lines.map((line) => (line.label === 'cut-json' ? { ...line, text: `vp-s15 run=${NONCE} bad=cut-json` } : line)),
    lines.map((line) => (line.label === 'over-long' ? { ...line, truncated: false } : line)),
    lines.map((line) => (line.label === 'not-utf8' ? { ...line, text: `vp-s15 run=${NONCE} bad=not-utf8  end` } : line)),
  ];
  for (const variant of variants) assert.deepEqual([malformed(malformedItems(variant)).misshown], [true]);
  const asDiagnostic = malformedItems().map((item) => (item[0][1] === `vp-s15 run=${NONCE} bad=not-json <not json>` ? I.diag(`vp-s15 run=${NONCE} bad=not-json <not json>`) : item));
  assert.equal(malformed(asDiagnostic).misshown, true);
});

test('a malformed line twice is repeated; all once in another order is reordered', () => {
  const lines = expectedMalformed(NONCE);
  assert.equal(malformed(malformedItems([...lines, lines[1]])).repeated, true);
  const swapped = [...lines];
  [swapped[1], swapped[3]] = [swapped[3], swapped[1]];
  const result = malformed(malformedItems(swapped));
  assert.deepEqual([result.reordered, result.lost, result.eachShown], [true, false, false]);
});

test('the malformed leg is unread with a marker, before its end, or without the done account', () => {
  const marked = malformedItems();
  marked[3] = I.out(0, 1);
  const cases = [
    [marked, DONE11],
    [malformedItems().slice(0, -1), DONE11],
    [malformedItems().map((item, index, all) => (index === all.length - 1 ? I.end('killed') : item)), DONE11],
    [malformedItems(), status({ stdout: 11, done: false })],
    [malformedItems(), status({ stdout: 10, done: true })],
    [malformedItems(), null],
  ];
  for (const [items, account_] of cases) {
    const result = malformed(items, account_);
    assert.deepEqual([result.read, result.lost, result.misshown], [false, false, false]);
  }
  assert.equal(malformed(null, DONE11, [null, null]).read, false);
});

// -- The flood. --

const FLOOD_DONE = status({ stdout: 18_000, stderr: 3_600, done: true });

/**
 * A flood as the page drew it: every entry (`all`, the prompt and the
 * opening first), and the last 2,000 shown under the trimmed line, with
 * the record of every update the page drew (`batch` entries each, after
 * the prompt alone). `lostEvery` frames lost after every kept one,
 * announced on the next frame.
 */
function floodRun({ lostEvery = 0, shellAt = -1, batch = 64 } = {}) {
  const all = [I.prompt(), I.log()];
  let n = 0;
  let pending = 0;
  while (n < 18_000) {
    if (all.length === shellAt) all.push(I.diag('harness log unavailable: injected'));
    all.push(I.out(n, pending));
    pending = 0;
    n += 1;
    for (let lost = 0; lost < lostEvery && n < 18_000; lost += 1) {
      n += 1;
      pending += 1;
    }
  }
  let e = 0;
  while (e < 3_600) {
    all.push(I.err(e, pending));
    pending = 0;
    e += 1;
    for (let lost = 0; lost < lostEvery && e < 3_600; lost += 1) {
      e += 1;
      pending += 1;
    }
  }
  all.push(I.end('exited (code 0)', pending));
  const { record, shown } = drawInUpdates(all, promptThen(all, batch), I.trimmed);
  return { all, shown, record };
}

const flood = ({ finals, record, account_ = FLOOD_DONE }) => judgeFlood({ finals, record, ...CTX, status: account_, page: 'p1' });

test('the flood drawn whole, each jump explained in its own place, bounded at 2,000 entries, drops reported: proven', () => {
  const run = floodRun({ lostEvery: 2 });
  const result = flood({ finals: twice(run.shown), record: run.record });
  assert.deepEqual([result.read, result.accounted, result.bounded, result.dropsReported, result.exceeded, result.gap], [true, true, true, true, false, false]);
  assert.equal(result.whole.frames.length, run.all.length - 1);
  assert.deepEqual(result.byNumber, { stretches: 0, entries: 0, drops: 0 });
  const shell = floodRun({ lostEvery: 2, shellAt: 100 });
  assert.equal(flood({ finals: twice(shell.shown), record: shell.record }).accounted, true, 'a shell diagnostic among the trimmed entries, seen by the record');
});

test('the flood drawn in updates larger than the 2,000 entries kept: the entries never drawn are accounted for by number, and counted', () => {
  for (const batch of [3_000, 6_000]) {
    const run = floodRun({ lostEvery: 2, batch });
    const result = flood({ finals: twice(run.shown), record: run.record });
    assert.deepEqual([result.read, result.accounted, result.bounded, result.gap], [true, true, true, false], `batch ${batch}`);
    assert.equal(result.byNumber.entries, classifyItem(run.shown[0]).count - run.record.removed, `batch ${batch}`);
    assert.ok(result.byNumber.stretches >= 1);
  }
  const shell = floodRun({ lostEvery: 2, shellAt: 100, batch: 3_000 });
  assert.equal(flood({ finals: twice(shell.shown), record: shell.record }).accounted, false, 'a shell diagnostic never drawn: the count is more than written, unproven');
});

test('the flood without a whole record is never accounted for, the trimmed entries\' places being unknown', () => {
  const run = floodRun({ lostEvery: 2 });
  const firstRemoval = run.record.ops.findIndex((op) => op[0] === 'R');
  const lessRemoved = { ...run.record, ops: run.record.ops.map((op, at) => (at === firstRemoval ? ['R', op[1].slice(1)] : op)).filter((op) => op[0] !== 'R' || op[1].length > 0) };
  for (const record of [null, lessRemoved, { ...run.record, overflow: true }, { ...run.record, added: run.record.added.filter((_, at) => at !== 50) }]) {
    const result = flood({ finals: twice(run.shown), record });
    assert.deepEqual([result.read, result.accounted, result.bounded], [true, false, true], JSON.stringify(record === null ? null : { removed: record.removed, overflow: record.overflow }));
  }
});

test('the flood with a marker one frame early, or a message replaced by a shell line, as the record shows it, is not accounted for', () => {
  const run = floodRun({ lostEvery: 2 });
  const shifted = run.all.map((parts, at) => {
    if (at === 11) return I.out(classifyItem(parts).n, 2);
    if (at === 12) return I.out(classifyItem(parts).n, 0);
    return parts;
  });
  const drawnOf = (entries) => drawInUpdates(entries, promptThen(entries, 64), I.trimmed);
  const record = drawnOf(shifted).record;
  assert.equal(flood({ finals: twice(run.shown), record }).accounted, false, 'a marker one frame early');
  const replaced = run.all.map((parts, at) => (at === 20 ? I.diag('harness log unavailable: x') : parts));
  assert.equal(flood({ finals: twice(run.shown), record: drawnOf(replaced).record }).accounted, false, 'a message replaced by a shell line');
});

test('the flood: a gap among the entries shown in both last readings is a contradiction; in one, nothing', () => {
  const run = floodRun();
  const gapped = run.shown.filter((parts) => classifyItem(parts).n !== 3_000 || classifyItem(parts).stream !== 'err');
  gapped[0] = I.trimmed(classifyItem(run.shown[0]).count + 1);
  assert.equal(flood({ finals: twice(gapped), record: null }).gap, true);
  assert.equal(flood({ finals: [reading(gapped), reading(run.shown)], record: null }).gap, false);
});

test('the flood shows more than 2,000 entries in two readings: exceeded; fewer, nothing trimmed: not bounded', () => {
  const run = floodRun();
  const more = [run.shown[0], I.out(0, 0), ...run.shown.slice(1)];
  assert.equal(flood({ finals: twice(more), record: null }).exceeded, true);
  assert.equal(flood({ finals: [reading(more), reading(run.shown)], record: null }).exceeded, false, 'in one reading only');
  const small = flood({ finals: twice([I.prompt(), I.log(), ...outs(0, 3), I.end()]), record: null });
  assert.equal(small.bounded, false);
});

test('the flood is unread before its end, without the fixture\'s full account, stopped, or from one reading', () => {
  const run = floodRun();
  const cases = [
    [twice(run.shown.slice(0, -1)), FLOOD_DONE],
    [twice(run.shown), status({ stdout: 17_999, stderr: 3_600, done: true })],
    [twice(run.shown), { ...FLOOD_DONE, done: false }],
    [twice(run.shown.map((item, index, all) => (index === all.length - 1 ? I.end('killed') : item))), FLOOD_DONE],
    [[reading(run.shown), null], FLOOD_DONE],
  ];
  for (const [finals, account_] of cases) assert.equal(flood({ finals, record: run.record, account_ }).read, false);
});

test('the ended flood, recovered: places among the entries shown, equal to what the page showed before wherever both show it, the evicted closed by number', () => {
  const run = floodRun({ lostEvery: 2 });
  const beforeReading = reading(run.shown);
  const frames = run.all.slice(1);
  const evicted = frames.length - 2_000;
  const dropsOf = (slice) => slice.reduce((sum, parts) => sum + (classifyItem(parts).drops ?? 0), 0);
  const view = (replayed = 2_000, evictedFrames = evicted, evictedDrops = dropsOf(frames.slice(0, evicted)), shownFrames = frames.slice(evicted + 1)) => [I.trimmed(2, dropsOf(frames.slice(evicted, evicted + 1))), ...shownFrames, I.recovery(replayed, evictedFrames, evictedDrops)];
  const recovered = (items, over = {}) => judgeFloodRecovered({ readings: twice(items, { page: 'p2' }), before: beforeReading, beforePage: 'p1', ...CTX, status: FLOOD_DONE, page: 'p2', ...over });
  const right = recovered(view());
  assert.deepEqual([right.read, right.accounted], [true, true]);
  assert.deepEqual(right.byNumber, { evicted, evictedDrops: dropsOf(frames.slice(0, evicted)), trimmed: 2, trimmedDrops: dropsOf(frames.slice(evicted, evicted + 1)) });
  assert.equal(recovered(view(), { readings: twice(view(), { page: 'p1' }) }).read, false, 'another page');
  assert.equal(recovered(view(), { before: null }).accounted, false, 'without the reading before the reload');
  assert.equal(recovered(view(), { before: reading(run.shown, { page: 'p2' }), beforePage: 'p2' }).accounted, false, 'a reading before of the recovered page');
  assert.equal(recovered(view(), { before: reading(run.shown.slice(0, -1)) }).accounted, false, 'a reading before the run\'s end');
  assert.equal(recovered(view(1_999)).accounted, false, 'a recovered count that is not what was replayed');
  assert.equal(recovered(view(2_000, evicted, dropsOf(frames.slice(0, evicted)) - 1)).accounted, false, 'evicted drops one short');
  assert.equal(recovered(view(2_000, evicted - 1)).accounted, false, 'an evicted count that does not add up');
  const altered = frames.slice(evicted + 1);
  altered[5] = I.out(classifyItem(altered[5]).n, (classifyItem(altered[5]).drops ?? 0) + 1);
  assert.equal(recovered(view(2_000, evicted, dropsOf(frames.slice(0, evicted)) - 1, altered)).accounted, false, 'a replayed frame not as drawn before, the totals still closed');
  // What was evicted cannot be placed: drops moved among the evicted entries leave the same counts.
  const fromBig = floodRun({ lostEvery: 2, batch: 6_000 });
  assert.deepEqual(fromBig.shown, run.shown, 'the same run, drawn in other updates, shows the same');
  assert.equal(recovered(view(), { before: reading(fromBig.shown) }).accounted, true);
});

// -- The restart legs. --

const END = 'exited (code unreported)';
const before = reading([I.prompt(), I.log(), ...outs(0, 20)], { page: 'p1', badge: 'running', stop: true, start: false });
const afterItems = [I.prompt(), I.log(), ...outs(0, 25), I.recovery(26), ...outs(25, 40)];
const after = reading(afterItems, { page: 'p2', badge: 'running', stop: true, start: false });
const finalItems = (token = END) => [I.prompt(), I.log(), ...outs(0, 25), I.recovery(26), ...outs(25, 60), I.end(token)];
const finals = (token = END, extra = {}) => twice(finalItems(token), { page: 'p2', badge: token, stop: false, ...extra });
const RESTART = { before, after, finals: finals(), pages: { before: 'p1', after: 'p2' }, ...CTX, status: status({ stdout: 60 }) };

test('a restart: the same run recovered, the frames read before drawn again first, messages going on, every number accounted for', () => {
  const result = judgeRestart(RESTART);
  assert.deepEqual([result.beforeRead, result.recovered, result.continued, result.accounted, result.gap, result.repeated], [true, true, true, true, false, false]);
});

test('a restart is not recovered on the old page, without the running badge and Stop, with nothing recovered, or an impossible count', () => {
  assert.equal(judgeRestart({ ...RESTART, after: { ...after, page: 'p1' }, pages: { before: 'p1', after: 'p1' } }).recovered, false);
  assert.equal(judgeRestart({ ...RESTART, after: { ...after, badge: 'idle' } }).recovered, false);
  assert.equal(judgeRestart({ ...RESTART, after: { ...after, stop: false } }).recovered, false);
  assert.equal(judgeRestart({ ...RESTART, after: reading(before.items, { page: 'p2', badge: 'running', stop: true }) }).recovered, false);
  assert.equal(judgeRestart({ ...RESTART, after: reading([I.prompt(), I.log(), ...outs(0, 25), I.recovery(30)], { page: 'p2', badge: 'running', stop: true }) }).recovered, false, 'more recovered than shown');
  assert.equal(judgeRestart({ ...RESTART, after: reading([I.prompt(), I.log(), ...outs(0, 25), I.recovery(2_001)], { page: 'p2', badge: 'running', stop: true }) }).recovered, false, 'more than the kept run holds');
  assert.equal(judgeRestart({ ...RESTART, after: reading([I.prompt(), I.log(), ...outs(0, 5), I.out(5, 1), ...outs(7, 25), I.recovery(26)], { page: 'p2', badge: 'running', stop: true }) }).recovered, false, 'not the frames read before');
  assert.equal(judgeRestart({ ...RESTART, before: null }).recovered, false, 'nothing read before');
});

test('a restart has not continued when no number after the recovery line goes past what was read before', () => {
  const stalled = reading([I.prompt(), I.log(), ...outs(0, 20), I.recovery(21)], { page: 'p2', badge: 'running', stop: true });
  assert.deepEqual([judgeRestart({ ...RESTART, after: stalled }).continued, judgeRestart({ ...RESTART, after: stalled }).recovered], [false, true]);
});

test('a restart is not accounted for while a line was being written, after a run that ended by itself, short, or from readings that disagree', () => {
  assert.equal(judgeRestart({ ...RESTART, status: status({ stdout: 60, pending: true }) }).accounted, false);
  assert.equal(judgeRestart({ ...RESTART, finals: finals('exited (code 0)') }).accounted, false);
  const short = judgeRestart({ ...RESTART, status: status({ stdout: 61 }) });
  assert.deepEqual([short.accounted, short.gap], [false, true], 'the same open tail in both last readings');
  assert.equal(judgeRestart({ ...RESTART, finals: [finals()[0], reading(finalItems().slice(0, -1), { page: 'p2', badge: END, stop: false })] }).accounted, false);
});

test('a contradiction counts when two fresh readings show it at the same place', () => {
  const repeatedBefore = reading([I.prompt(), I.log(), I.out(0), I.out(0), ...outs(1, 20)], { page: 'p1', badge: 'running', stop: true });
  assert.equal(judgeRestart({ ...RESTART, before: repeatedBefore }).repeated, false, 'in one reading, disproved by the later ones');
  const gapItems = [I.prompt(), I.log(), ...outs(0, 10), ...outs(11, 25), I.recovery(26), ...outs(25, 60), I.end(END)];
  assert.equal(judgeRestart({ ...RESTART, finals: twice(gapItems, { page: 'p2', badge: END, stop: false }) }).gap, true, 'in both last readings');
});

test('the cancelled live run: two agreeing readings accounted for to its stop, with no recovery line', () => {
  const liveItems = [I.prompt(), I.log(), ...outs(0, 30), I.end('killed')];
  const cancel = (over) => judgeCancel({ finals: twice(liveItems, { badge: 'killed', stop: false }), ...CTX, status: status({ stdout: 30 }), page: 'p1', ...over });
  assert.equal(cancel({}).accounted, true);
  assert.equal(cancel({ finals: finals() }).accounted, false, 'a recovered run of another page');
  assert.equal(cancel({ status: status({ stdout: 30, pending: true }) }).accounted, false);
  assert.equal(cancel({ status: status({ stdout: 31 }) }).gap, true);
  assert.equal(cancel({ finals: [reading(liveItems), null] }).accounted, false, 'one reading');
});

test('stop: the product\'s own state on the badge and the last entry in two readings, Stop disabled, the account of the same process still, the process gone', () => {
  const accounts = [status({ stdout: 60 }), status({ stdout: 60 })];
  const stop = (over) => judgeStop({ finals: finals(), ...CTX, accounts, pid: 'gone', page: 'p2', ...over });
  for (const token of STOP_TOKENS) assert.deepEqual(stop({ finals: finals(token) }), { stopped: true, writtenAfter: false }, token);
  assert.equal(stop({ finals: finals(END, { badge: 'killed' }) }).stopped, false, 'badge and entry disagree');
  assert.equal(stop({ finals: finals('exited (code 0)') }).stopped, false, 'it ended by itself');
  assert.equal(stop({ finals: finals('orphan-risk') }).stopped, false);
  assert.equal(stop({ finals: finals(END, { stop: true }) }).stopped, false, 'Stop still enabled');
  assert.equal(stop({ finals: finals(END, { page: 'p1' }) }).stopped, false, 'another page');
  assert.deepEqual(stop({ accounts: [status({ stdout: 60 }), status({ stdout: 61 })] }), { stopped: false, writtenAfter: true });
  assert.deepEqual(stop({ pid: 'alive' }), { stopped: false, writtenAfter: true });
  assert.deepEqual(stop({ pid: 'unread' }), { stopped: false, writtenAfter: false });
  assert.deepEqual(stop({ accounts: [status({ stdout: 60 }), null] }), { stopped: false, writtenAfter: false });
  assert.deepEqual(stop({ accounts: [status({ stdout: 60 }), status({ stdout: 61, pid: 43 })] }), { stopped: false, writtenAfter: false }, 'another process');
  assert.equal(stop({ accounts: [status({ stdout: 60, pending: true }), status({ stdout: 60, pending: true })] }).stopped, false);
});

test('a restarted panel that never recovered is told only from enough exact readings over long enough, the fixture still writing', () => {
  const idle = () => reading([], { page: null, start: true, stop: false, badge: 'idle' });
  const samples = (count, gap = 1_500) => Array.from({ length: count }, (_, at) => ({ reading: idle(), at: at * gap }));
  const writing = [status({ stdout: 10 }), status({ stdout: 40 })];
  assert.equal(NOT_RECOVERED_MIN_READINGS, 20);
  assert.equal(NOT_RECOVERED_MIN_SPAN_MS, 25_000);
  assert.equal(judgeNotRecovered({ samples: samples(20), accounts: writing }), true);
  assert.equal(judgeNotRecovered({ samples: samples(19, 2_000), accounts: writing }), false, 'too few readings');
  assert.equal(judgeNotRecovered({ samples: samples(30, 500), accounts: writing }), false, 'too short a span');
  const withNull = samples(20);
  withNull[5] = { reading: null, at: withNull[5].at };
  assert.equal(judgeNotRecovered({ samples: withNull, accounts: writing }), false, 'a reading missed');
  const same = samples(20);
  same[3] = { reading: same[2].reading, at: same[3].at };
  assert.equal(judgeNotRecovered({ samples: same, accounts: writing }), false, 'the same reading twice');
  const recovered = samples(20);
  recovered[7] = { reading: reading([I.prompt(), I.recovery(1)], { page: null, start: true, stop: false, badge: 'idle' }), at: recovered[7].at };
  assert.equal(judgeNotRecovered({ samples: recovered, accounts: writing }), false);
  const oldPage = samples(20);
  oldPage[4] = { reading: reading([], { page: 'p1', start: true, stop: false, badge: 'idle' }), at: oldPage[4].at };
  assert.equal(judgeNotRecovered({ samples: oldPage, accounts: writing }), false, 'the old page');
  assert.equal(judgeNotRecovered({ samples: samples(20), accounts: [status({ stdout: 10 }), status({ stdout: 10 })] }), false, 'the fixture stopped');
  assert.equal(judgeNotRecovered({ samples: samples(20), accounts: [status({ stdout: 10 }), status({ stdout: 40, pid: 43 })] }), false, 'another process');
  assert.equal(judgeNotRecovered({ samples: [], accounts: writing }), false);
});

test('the kill is checked when the one target still held, was signalled and was gone', () => {
  const found = findKillTarget(TABLE, SELF);
  const base = { found, held: true, sent: true, gone: true };
  assert.deepEqual(judgeKill(base), { checked: true });
  for (const key of ['held', 'sent', 'gone']) assert.deepEqual(judgeKill({ ...base, [key]: false }), { checked: false }, key);
  assert.deepEqual(judgeKill({ ...base, found: { status: 'many-web-processes' } }), { checked: false });
  assert.deepEqual(judgeKill({}), { checked: false });
});

// -- The facts. --

const PROVEN = {
  identityGated: true,
  manifests: { 's15-flood': true, 's15-malformed': true, 's15-steady': true },
  malformed: { read: true, eachShown: true },
  flood: { read: true, accounted: true, bounded: true, dropsReported: true },
  floodRecovered: { read: true, accounted: true },
  reload: { restart: { recovered: true, continued: true, accounted: true }, stop: { stopped: true } },
  kill: { kill: { checked: true }, text: { cameBack: true, recovered: true, continued: true, accounted: true, stopped: true, writtenAfter: false, contradictions: { foreign: false, gap: false, repeated: false, reordered: false } } },
  cancel: { run: { accounted: true }, stop: { stopped: true } },
  ends: Object.fromEntries(LEGS.map((leg) => [leg, 'gone'])),
};
const CONTRADICTIONS = ['foreign_entry', 'silent_gap', 'entry_repeated', 'entry_reordered', 'bound_exceeded', 'malformed_line_lost', 'malformed_line_misshown', 'run_not_recovered', 'written_after_stop', 'fixture_alive_after_end'];

test('the facts are exactly the fields of StreamRecoveryObservations, in its order', () => {
  const derive = source('tools', 'evidence-validator', 'src', 'derive.rs');
  const struct = /pub struct StreamRecoveryObservations \{([\s\S]*?)\n\}/u.exec(derive)[1];
  const fields = [...struct.matchAll(/pub (\w+): bool,/gu)].map((match) => match[1]);
  assert.deepEqual(fields, [...FACT_NAMES]);
  assert.deepEqual(Object.keys(buildFacts({})), [...FACT_NAMES]);
});

test('nothing judged proves nothing and contradicts nothing; everything proven is every proof', () => {
  assert.ok(Object.values(buildFacts({})).every((value) => value === false));
  assert.ok(Object.values(buildFacts(undefined)).every((value) => value === false));
  const facts = buildFacts(PROVEN);
  for (const name of FACT_NAMES) assert.equal(facts[name], !CONTRADICTIONS.includes(name), name);
});

test('each contradiction reaches its fact from any leg that saw it', () => {
  const cases = [
    ['foreign_entry', { flood: { foreign: true } }],
    ['foreign_entry', { malformed: { foreign: true } }],
    ['silent_gap', { kill: { text: { contradictions: { gap: true } } } }],
    ['entry_repeated', { kill: { text: { contradictions: { repeated: true } } } }],
    ['written_after_stop', { kill: { text: { writtenAfter: true } } }],
    ['silent_gap', { floodRecovered: { gap: true } }],
    ['entry_repeated', { cancel: { run: { repeated: true } } }],
    ['entry_reordered', { reload: { restart: { reordered: true } } }],
    ['bound_exceeded', { flood: { exceeded: true } }],
    ['malformed_line_lost', { malformed: { lost: true } }],
    ['malformed_line_misshown', { malformed: { misshown: true } }],
    ['run_not_recovered', { reload: { notRecovered: true } }],
    ['written_after_stop', { cancel: { stop: { writtenAfter: true } } }],
    ['fixture_alive_after_end', { ends: { flood: 'alive' } }],
  ];
  for (const [name, parts] of cases) {
    const facts = buildFacts(parts);
    assert.equal(facts[name], true, `${name} ${JSON.stringify(parts)}`);
    assert.deepEqual(CONTRADICTIONS.filter((other) => facts[other]), [name], JSON.stringify(parts));
  }
});

test('no fixture left needs every leg\'s fixture gone; unread is not gone', () => {
  for (const leg of LEGS) {
    for (const state of ['unread', 'alive', undefined]) {
      assert.equal(buildFacts({ ...PROVEN, ends: { ...PROVEN.ends, [leg]: state } }).no_fixture_left, false, `${leg} ${state}`);
    }
  }
  assert.equal(buildFacts({ ...PROVEN, manifests: { ...PROVEN.manifests, 's15-steady': false } }).fixture_identified, false);
});

// -- The page scripts, in a jsdom page holding the panel's markup. --

const { JSDOM } = createRequire(join(REPO, 'renderer', 'package.json'))('jsdom');

const escape = (text) => text.replace(/&/gu, '&amp;').replace(/</gu, '&lt;');
const itemHtml = (parts) => `<li>${parts.map(([tag, text]) => (tag === '#text' ? escape(text) : `<${tag}>${escape(text)}</${tag}>`)).join('')}</li>`;

/** The Agent section as AgentPanel.tsx draws it: Start, Stop, the badge, the transcript list. */
function page({ items = [], startDisabled = false, stopDisabled = true, badge = 'idle', extra = '' } = {}) {
  const dom = new JSDOM(`<!doctype html><html><body><section aria-label="Agent"><button type="button"${startDisabled ? ' disabled' : ''}>Start</button><button type="button"${stopDisabled ? ' disabled' : ''}>Stop</button>${extra}<p>State: <strong>${badge}</strong></p><ul aria-label="Agent transcript">${items.map(itemHtml).join('')}</ul></section></body></html>`, { runScripts: 'outside-only' });
  const run = (script, args = []) => {
    const result = dom.window.eval(`(function () { ${script} })`).apply(null, args);
    return result === undefined ? undefined : JSON.parse(JSON.stringify(result));
  };
  return { dom, run };
}

test('READ_SCRIPT reads the panel\'s markup into a reading the judges take whole', () => {
  const items = [I.trimmed(4, 1), I.out(3, 2), I.err(0), I.text('raw', true), I.recovery(3, 1, 1), I.end('killed')];
  const { run } = page({ items, badge: 'running', stopDisabled: false, startDisabled: true });
  run(ARM_SCRIPT, [NONCE, 'p9', MAX_RECORD]);
  const parsed = parseReading(run(READ_SCRIPT, ['r1']), 'r1');
  assert.notEqual(parsed, null);
  assert.deepEqual([parsed.page, parsed.nonce, parsed.start, parsed.stop, parsed.badge], ['p9', NONCE, false, true, 'running']);
  assert.deepEqual(parsed.items, items);
  assert.deepEqual(parsed.items.map(classifyItem).map((entry) => entry.kind), ['trimmed', 'numbered', 'numbered', 'text', 'recovery', 'terminal']);
  assert.equal(parseReading(page({ items: [I.prompt()] }).run(READ_SCRIPT, ['r2']), 'r2').page, null, 'an unarmed page has no token');
});

test('READ_SCRIPT reads no control it cannot tell apart, and a second transcript list leaves the reading unread', () => {
  const doubled = page({ extra: '<button>Stop</button>' });
  assert.equal(parseReading(doubled.run(READ_SCRIPT, ['r3']), 'r3').stop, null);
  const twoLists = page({ extra: '<ul aria-label="Agent transcript"></ul>' });
  assert.equal(parseReading(twoLists.run(READ_SCRIPT, ['r4']), 'r4'), null);
  const stray = page();
  stray.dom.window.document.querySelector('ul').appendChild(stray.dom.window.document.createElement('div'));
  assert.equal(parseReading(stray.run(READ_SCRIPT, ['r5']), 'r5'), null);
  const attributed = page({ items: [I.out(0)] });
  attributed.dom.window.document.querySelector('li span').setAttribute('style', 'display:none');
  assert.equal(classifyItem(parseReading(attributed.run(READ_SCRIPT, ['r6']), 'r6').items[0]).kind, 'other');
});

test('the arm script records every list item the page adds, in order, and each step in the order made', async () => {
  const { dom, run } = page({ items: [I.prompt()] });
  assert.equal(run(ARM_SCRIPT, [NONCE, 'p7', MAX_RECORD]).recording, true);
  const list = dom.window.document.querySelector('ul');
  const add = (parts) => list.insertAdjacentHTML('beforeend', itemHtml(parts));
  add(I.log());
  add(I.out(0));
  // One update: the trimmed line inserted, the prompt removed, one entry added.
  list.insertAdjacentHTML('afterbegin', itemHtml(I.trimmed(1)));
  list.removeChild(list.children[1]);
  add(I.out(1, 1));
  await new Promise((resolve) => setImmediate(resolve));
  // The next: the line's text changed, two entries removed, one added; read before the observer reported it.
  list.firstElementChild.firstElementChild.firstChild.nodeValue = I.trimmed(3)[0][1];
  list.removeChild(list.children[1]);
  list.removeChild(list.children[1]);
  add(I.out(2));
  const read = run(RECORD_SCRIPT);
  assert.equal(read.page, 'p7');
  const record = parseRecord(read.record);
  assert.deepEqual(record.added, [I.prompt(), I.log(), I.out(0), I.trimmed(1), I.out(1, 1), I.out(2)]);
  assert.deepEqual(record.ops, [['A', 4], ['R', [0]], ['A', 1], ['C', I.trimmed(1)[0][1]], ['R', [1, 2]], ['A', 1]]);
  assert.deepEqual([record.removed, record.replaced, record.overflow], [3, false, false]);
  list.lastElementChild.firstElementChild.firstChild.nodeValue = 'changed';
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(parseRecord(run(RECORD_SCRIPT).record).ops.at(-1), ['X'], 'an entry\'s text changed in place');
  list.children[1].firstElementChild.firstChild.nodeValue = '9 frames dropped before this entry — degraded, restart to replay';
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(parseRecord(run(RECORD_SCRIPT).record).ops.at(-1), ['X'], 'a degraded marker\'s text changed in place: only the trimmed line\'s text is an update');
  list.lastElementChild.firstElementChild.textContent = 'replaced';
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(parseRecord(run(RECORD_SCRIPT).record).ops.at(-1), ['X'], 'an entry\'s children replaced');
  list.remove();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(parseRecord(run(RECORD_SCRIPT).record).replaced, true, 'the list itself replaced');
  const small = page({ items: [I.prompt()] });
  small.run(ARM_SCRIPT, [NONCE, 'p8', 1]);
  small.dom.window.document.querySelector('ul').insertAdjacentHTML('beforeend', itemHtml(I.log()));
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(parseRecord(small.run(RECORD_SCRIPT).record).overflow, true);
  assert.equal(page().run(RECORD_SCRIPT), null, 'never armed');
});

test('PROGRESS_SCRIPT and CLICK_SCRIPT see and press only the one named button', () => {
  const { dom, run } = page({ items: [I.prompt(), I.recovery(1)], stopDisabled: false, badge: 'running' });
  run(ARM_SCRIPT, [NONCE, 'p3', MAX_RECORD]);
  assert.deepEqual(run(PROGRESS_SCRIPT), { page: 'p3', start: true, stop: true, badge: 'running', items: 2, last: 'Omnifrons recovered 1 entry of this run after the window restarted.', terminal: null, recovery: true });
  const ended = page({ items: [I.prompt(), I.end('exited (code unreported)', 2)], badge: 'exited (code unreported)', startDisabled: true });
  const progress = ended.run(PROGRESS_SCRIPT);
  assert.equal(progress.terminal, 'state: exited (code unreported)', 'read past the degraded marker');
  assert.equal(progressEnded(progress), true, 'Start disabled after a reload does not hide the end');
  let clicks = 0;
  dom.window.document.querySelectorAll('button')[1].addEventListener('click', () => {
    clicks += 1;
  });
  dom.window.Element.prototype.scrollIntoView = () => undefined;
  assert.equal(run(CLICK_SCRIPT, ['Stop']), 'clicked');
  assert.equal(clicks, 1);
  assert.equal(run(CLICK_SCRIPT, ['Pause']), 'none');
  const disabled = page();
  disabled.dom.window.Element.prototype.scrollIntoView = () => undefined;
  assert.equal(disabled.run(CLICK_SCRIPT, ['Stop']), 'disabled');
});

// -- The product's markup and words, from its source. --

test('the words the judges parse are the panel\'s own', () => {
  const panel = source('renderer', 'src', 'AgentPanel.tsx');
  assert.match(panel, /const MAX_TRANSCRIPT_ENTRIES = 2000\n/u);
  assert.equal(MAX_SHOWN, 2000);
  assert.ok(panel.includes('{`${droppedBefore} frames dropped before this entry — degraded, restart to replay`}'));
  assert.ok(panel.includes('{`showing the last ${MAX_TRANSCRIPT_ENTRIES} entries; ${transcript.trimmedCount} earlier entries are not shown${formatReportedDrops(transcript.trimmedDrops)}`}'));
  assert.ok(panel.includes("return drops > 0 ? `, and they had reported ${drops} ${drops === 1 ? 'frame' : 'frames'} dropped before them` : ''"));
  assert.ok(panel.includes("let line = `Omnifrons recovered ${replayed} ${replayed === 1 ? 'entry' : 'entries'} of this run after the window restarted`"));
  assert.ok(panel.includes("line += `; ${evictedFrames} older ${evictedFrames === 1 ? 'entry is' : 'entries are'} no longer kept${formatReportedDrops(evictedDrops)}`"));
  assert.ok(panel.includes('return `${line}.`'));
  assert.ok(panel.includes('you: <PlainTextLine text={item.text} />'));
  assert.ok(panel.includes("<PlainTextLine text={`state: ${item.token}`} />"));
  assert.ok(panel.includes('<PlainTextLine text={`diagnostic: ${event.payload.text}`} />'));
  assert.ok(panel.includes('{event.payload.truncated && <span> (truncated)</span>}'));
  assert.ok(panel.includes('<PlainTextLine text={`harness log: ${event.payload.name}`} />'));
  assert.ok(panel.includes('State: <strong>{badge}</strong>'));
  assert.ok(panel.includes('<ul aria-label="Agent transcript">'));
  assert.ok(panel.includes("return state.code === null ? 'exited (code unreported)' : `exited (code ${state.code})`"));
  assert.match(source('renderer', 'src', 'PlainTextLine.tsx'), /return <span>\{stripControlCharacters\(text\)\}<\/span>/u);
});

// -- The kill leg without WebDriver. --

test('a run has ended for the wait only with Stop disabled, a badge that is not running and the same state last', () => {
  const done = { stop: false, badge: 'killed', terminal: 'state: killed' };
  assert.equal(progressEnded(done), true);
  for (const broken of [{ ...done, stop: true }, { ...done, stop: null }, { ...done, badge: null }, { ...done, badge: 'running', terminal: 'state: running' }, { ...done, terminal: null }, { ...done, terminal: 'state: exited (code 0)' }, null]) {
    assert.equal(progressEnded(broken), false, JSON.stringify(broken));
  }
});

test('the real click lands on Stop only when the measurement has its shape and the button is in view', () => {
  const rect = { x: 100.4, y: 50.6, width: 800, height: 600, scrollX: 0, scrollY: 0, ratio: 1 };
  assert.deepEqual(stopClickPoint(rect), { x: 100, y: 51 });
  assert.deepEqual(stopClickPoint({ ...rect, ratio: 2 }), { x: 201, y: 101 });
  for (const broken of [{ ...rect, y: 700 }, { ...rect, x: -1 }, { ...rect, ratio: 0 }, { ...rect, width: 'x' }, (({ ratio, ...rest }) => rest)(rect), null]) {
    assert.equal(stopClickPoint(broken), null, JSON.stringify(broken));
  }
  const { run, dom } = page({ stopDisabled: false });
  dom.window.Element.prototype.getBoundingClientRect = () => ({ left: 10, top: 20, width: 40, height: 10 });
  const measured = run(STOP_RECT_SCRIPT);
  assert.deepEqual([measured.x, measured.y], [30, 25]);
  assert.equal(page({ extra: '<button>Stop</button>' }).run(STOP_RECT_SCRIPT), null);
});

/** The page's text as a copy gives it: other panels, the Agent badge, the transcript list, the next section. */
const copied = (lines, { badge = 'running' } = {}) => ['Harness', 'State: idle', 'Agent', 'Start Stop', `State: ${badge}`, ...lines, 'Candidates', ''].join('\n');
const recoveredLines = (upTo, end = null) => [`you: ${PROMPT}`, 'harness log: harness-logs/run-1-000000000-0.jsonl', ...Array.from({ length: 20 }, (_, n) => `vp-s15 run=${NONCE} out=${n}`), 'Omnifrons recovered 21 entries of this run after the window restarted.', ...Array.from({ length: upTo - 20 }, (_, at) => `vp-s15 run=${NONCE} out=${20 + at}`), ...(end === null ? [] : [`state: ${end}`])];

test('the product\'s own log lines about its web process are read in their exact shape only', () => {
  const log = [
    "2027-01-02T12:40:00.1Z  WARN omnifrons_shell::web_process: the main window's web process ended reason=\"crashed\" decision=\"reload\"",
    "2027-01-02T12:40:01.1Z  WARN omnifrons_shell::web_process: the main window's web process ended reason=crashed decision=give-up",
    "2027-01-02T12:40:02.1Z  WARN omnifrons_shell::web_process: the main window's web process ended reason=\"lost\" decision=\"reload\"",
    '2027-01-02T12:40:03.1Z  WARN other: something else',
  ].join('\r\n');
  assert.deepEqual(parseWebProcessLog(log), [{ reason: 'crashed', decision: 'reload' }, { reason: 'crashed', decision: 'give-up' }]);
  assert.deepEqual(parseWebProcessLog(''), []);
  assert.equal(parseWebProcessLog(null), null);
});

let markers = 0;
/** A copy of the page's text that replaced its own clipboard marker. */
const textOf = (lines, badge) => parseTextReading(copied(lines, { badge }), { prompt: PROMPT, marker: `vp-s15-clip-${(markers += 1)}` });
const KILL_TEXT = {
  checked: true,
  before: reading([I.prompt(), I.log(), ...outs(0, 20)], { page: 'p1', badge: 'running', stop: true }),
  first: textOf(recoveredLines(25), 'running'),
  second: textOf(recoveredLines(45), 'running'),
  finals: [textOf(recoveredLines(60, END), END), textOf(recoveredLines(60, END), END)],
  ...CTX,
  accounts: [status({ stdout: 60 }), status({ stdout: 60 })],
  click: { sent: true, aliveBefore: true, goneAfter: true },
  pidAfter: 'gone',
};

test('text copies prove the window came back, recovered, went on, was accounted for and stopped', () => {
  const proven = judgeKillText(KILL_TEXT);
  assert.deepEqual([proven.cameBack, proven.recovered, proven.continued, proven.accounted, proven.stopped, proven.writtenAfter], [true, true, true, true, true, false]);
  assert.deepEqual(proven.contradictions, { foreign: false, gap: false, repeated: false, reordered: false });
  assert.equal(judgeKillText({ ...KILL_TEXT, checked: false }).cameBack, false);
  assert.equal(judgeKillText({ ...KILL_TEXT, first: textOf(recoveredLines(25).filter((line) => !line.startsWith('Omnifrons recovered')), 'running') }).cameBack, false, 'no recovery line, no proof the page came back');
  assert.equal(judgeKillText({ ...KILL_TEXT, first: null }).cameBack, false);
  assert.equal(judgeKillText({ ...KILL_TEXT, second: textOf(recoveredLines(20), 'running') }).continued, false, 'nothing after the recovery line');
  const longBefore = reading([I.prompt(), I.log(), ...outs(0, 50)], { page: 'p1', badge: 'running', stop: true });
  assert.equal(judgeKillText({ ...KILL_TEXT, before: longBefore }).continued, false, 'none past what was read before');
});

test('after the kill, Stop is proved only by all of it: one click, the fixture gone, two equal ended copies, a still account, the equation', () => {
  const stoppedWith = (over) => judgeKillText({ ...KILL_TEXT, ...over }).stopped;
  assert.equal(stoppedWith({}), true);
  for (const click of [{ sent: false, aliveBefore: true, goneAfter: true }, { sent: true, aliveBefore: false, goneAfter: true }, { sent: true, aliveBefore: true, goneAfter: false }, null]) {
    const judged = judgeKillText({ ...KILL_TEXT, click });
    assert.deepEqual([judged.recovered, judged.stopped], [false, false], JSON.stringify(click));
  }
  assert.equal(stoppedWith({ finals: [KILL_TEXT.finals[0], textOf(recoveredLines(61, END), END)] }), false, 'two copies that differ');
  assert.equal(stoppedWith({ finals: [KILL_TEXT.finals[0], null] }), false, 'one copy');
  assert.equal(stoppedWith({ finals: [textOf(recoveredLines(60, END), 'running'), textOf(recoveredLines(60, END), 'running')] }), false, 'badge and end disagree');
  assert.equal(stoppedWith({ finals: [textOf(recoveredLines(60), 'running'), textOf(recoveredLines(60), 'running')] }), false, 'no end');
  assert.equal(stoppedWith({ finals: [textOf(recoveredLines(60, 'exited (code 0)'), 'exited (code 0)'), textOf(recoveredLines(60, 'exited (code 0)'), 'exited (code 0)')] }), false, 'not a stop\'s end');
  assert.equal(stoppedWith({ accounts: [status({ stdout: 60 }), null] }), false, 'the account read once');
  assert.equal(stoppedWith({ accounts: [status({ stdout: 60, pending: true }), status({ stdout: 60, pending: true })] }), false);
  const short = judgeKillText({ ...KILL_TEXT, accounts: [status({ stdout: 61 }), status({ stdout: 61 })] });
  assert.deepEqual([short.accounted, short.stopped], [false, false], 'the equation open');
  const moving = judgeKillText({ ...KILL_TEXT, accounts: [status({ stdout: 59 }), status({ stdout: 60 })] });
  assert.deepEqual([moving.accounted, moving.stopped, moving.writtenAfter], [true, false, true], 'the account still moving after the end');
  const idle = judgeKillText({ ...KILL_TEXT, first: textOf(recoveredLines(25), 'idle') });
  assert.deepEqual([idle.cameBack, idle.recovered, idle.stopped], [true, false, false], 'the badge line not running');
});

test('written after the stop: both copies show the end, and the account changed or the fixture still runs', () => {
  assert.equal(judgeKillText({ ...KILL_TEXT, accounts: [status({ stdout: 60 }), status({ stdout: 61 })] }).writtenAfter, true);
  assert.equal(judgeKillText({ ...KILL_TEXT, pidAfter: 'alive', click: { sent: true, aliveBefore: true, goneAfter: false } }).writtenAfter, true);
  assert.equal(judgeKillText({ ...KILL_TEXT, pidAfter: 'unread' }).writtenAfter, false);
  const noEnd = [textOf(recoveredLines(60), 'running'), textOf(recoveredLines(60), 'running')];
  assert.equal(judgeKillText({ ...KILL_TEXT, finals: noEnd, pidAfter: 'alive', accounts: [status({ stdout: 60 }), status({ stdout: 61 })] }).writtenAfter, false, 'no end shown: the fixture may rightly still write');
});

test('a contradiction in the copies counts when two copies show it at the same place, and is unread in one', () => {
  const withGap = (upTo, end) => recoveredLines(upTo, end).filter((line) => line !== `vp-s15 run=${NONCE} out=23`);
  const once = judgeKillText({ ...KILL_TEXT, first: textOf(withGap(25), 'running') });
  assert.deepEqual([once.contradictions.gap, once.single.gap], [false, true]);
  const disproved = judgeKillText({ ...KILL_TEXT, first: textOf(withGap(25), 'running'), second: textOf(withGap(45), 'running') });
  assert.deepEqual([disproved.contradictions.gap, disproved.single.gap], [false, true], 'two copies, then intact ones that reach the place');
  const kept = judgeKillText({ ...KILL_TEXT, first: textOf(withGap(25), 'running'), second: textOf(withGap(45), 'running'), finals: [textOf(withGap(60, END), END), textOf(withGap(60, END), END)] });
  assert.deepEqual([kept.contradictions.gap, kept.cameBack], [true, true], 'every copy that reaches the place shows it');
  const elsewhere = judgeKillText({ ...KILL_TEXT, first: textOf(withGap(25), 'running'), second: textOf(recoveredLines(45).filter((line) => line !== `vp-s15 run=${NONCE} out=30`), 'running') });
  assert.equal(elsewhere.contradictions.gap, false, 'two gaps at two places are two single sightings');
  const repeated = [...recoveredLines(60, END).slice(0, 30), `vp-s15 run=${NONCE} out=27`, ...recoveredLines(60, END).slice(30)];
  assert.equal(judgeKillText({ ...KILL_TEXT, finals: [textOf(repeated, END), textOf(repeated, END)] }).contradictions.repeated, true);
  const short = judgeKillText({ ...KILL_TEXT, accounts: [status({ stdout: 62 }), status({ stdout: 62 })] });
  assert.equal(short.contradictions.gap, true, 'the same open equation in both last copies');
  const oneShort = judgeKillText({ ...KILL_TEXT, finals: [textOf(recoveredLines(60, END).filter((line) => line !== `vp-s15 run=${NONCE} out=59`), END), KILL_TEXT.finals[1]] });
  assert.deepEqual([oneShort.contradictions.gap, oneShort.single.gap], [false, true], 'an open equation in one last copy only');
});

test('the text path is the kill leg\'s: its proofs and its contradictions seen twice reach the facts', () => {
  const facts = buildFacts({ kill: { kill: { checked: true }, text: { cameBack: true, recovered: true, continued: true, accounted: true, stopped: true, contradictions: { gap: false }, single: { gap: true } } } });
  assert.deepEqual([facts.kill_target_checked, facts.kill_came_back, facts.kill_recovered, facts.kill_continued, facts.kill_accounted, facts.kill_stopped, facts.silent_gap], [true, true, true, true, true, true, false]);
  assert.equal(buildFacts({ kill: { text: { contradictions: { reordered: true } } } }).entry_reordered, true);
  const accountedOnly = buildFacts({ kill: { text: { accounted: true, stopped: false } } });
  assert.deepEqual([accountedOnly.kill_accounted, accountedOnly.kill_stopped], [true, false]);
});

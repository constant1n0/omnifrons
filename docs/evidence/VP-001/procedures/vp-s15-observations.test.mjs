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
const reading = (items, extra = {}) => ({ page: 'p1', nonce: NONCE, timeOrigin: 10, start: true, stop: false, badge: 'exited (code 0)', items, ...extra });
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

const stat = (pid, comm, ppid, starttime) => `${pid} (${comm}) S ${ppid} ${pid} ${pid} 0 -1 4194560 1 0 0 0 0 0 0 0 20 0 1 0 ${starttime} 1000 10 18446744073709551615`;

test('a /proc stat line is read with its name, parent and start time, a name with spaces and parentheses included', () => {
  assert.deepEqual(parseProcStat(stat(12, 'omnifrons-shell', 11, '777')), { comm: 'omnifrons-shell', ppid: 11, starttime: '777' });
  assert.deepEqual(parseProcStat(stat(13, 'a (b) c', 12, '8')), { comm: 'a (b) c', ppid: 12, starttime: '8' });
  assert.equal(parseProcStat('garbage'), null);
  assert.equal(parseProcStat(null), null);
});

test('a process is gone when its pid is free or held by another start time; unread without a start time', () => {
  assert.equal(pidState(null, '7'), 'gone');
  assert.equal(pidState(stat(42, 'vp-outbox-agent', 12, '7'), '7'), 'alive');
  assert.equal(pidState(stat(42, 'other', 1, '9'), '7'), 'gone', 'the pid was reused');
  assert.equal(pidState(stat(42, 'vp-outbox-agent', 12, '7'), null), 'unread');
  assert.equal(pidState('garbage', '7'), 'unread');
  assert.equal(pidState(null, null), 'gone');
});

const TABLE = [
  { pid: 1, ppid: 0, comm: 'systemd', starttime: '1' },
  { pid: 10, ppid: 1, comm: 'tauri-driver', starttime: '5' },
  { pid: 11, ppid: 10, comm: 'WebKitWebDriver', starttime: '6' },
  { pid: 12, ppid: 11, comm: 'omnifrons-shell', starttime: '7' },
  { pid: 20, ppid: 12, comm: 'bwrap', starttime: '8' },
  { pid: 13, ppid: 20, comm: 'WebKitWebProces', starttime: '9' },
  { pid: 14, ppid: 12, comm: 'WebKitNetworkPr', starttime: '9' },
  { pid: 30, ppid: 1, comm: 'WebKitWebProces', starttime: '3' },
];

test('the kill target is the one web process below the one app the native driver started, never another', () => {
  assert.deepEqual(findKillTarget(TABLE), { status: 'one', app: { pid: 12, starttime: '7' }, target: { pid: 13, starttime: '9' } });
  assert.equal(findKillTarget(TABLE.filter((row) => row.pid !== 12)).status, 'no-app');
  assert.equal(findKillTarget([...TABLE, { pid: 40, ppid: 11, comm: 'omnifrons-shell', starttime: '9' }]).status, 'many-apps');
  assert.equal(findKillTarget(TABLE.map((row) => (row.pid === 11 ? { ...row, comm: 'bash' } : row))).status, 'no-app', 'an app the driver did not start');
  assert.equal(findKillTarget(TABLE.filter((row) => row.pid !== 13)).status, 'no-web-process', 'the web process of another app is never a target');
  assert.equal(findKillTarget([...TABLE, { pid: 15, ppid: 12, comm: 'WebKitWebProces', starttime: '9' }]).status, 'many-web-processes');
  assert.equal(findKillTarget(null).status, 'unread');
});

test('the target is killed only if it still holds right before: same pid, start time and app', () => {
  const found = findKillTarget(TABLE);
  assert.equal(targetStillHolds(TABLE, found), true);
  assert.equal(targetStillHolds(TABLE.map((row) => (row.pid === 13 ? { ...row, starttime: '99' } : row)), found), false, 'the pid was reused');
  assert.equal(targetStillHolds(TABLE.map((row) => (row.pid === 12 ? { ...row, starttime: '99' } : row)), found), false, 'another app');
  assert.equal(targetStillHolds(TABLE.filter((row) => row.pid !== 13), found), false);
  assert.equal(targetStillHolds(TABLE, { status: 'no-app' }), false);
});

test('the app under test is the one omnifrons-shell below the native driver', () => {
  assert.deepEqual(findApp(TABLE), { status: 'one', app: { pid: 12, starttime: '7' } });
  assert.equal(findApp(TABLE.filter((row) => row.pid !== 12)).status, 'no-app');
  assert.equal(findApp([...TABLE, { pid: 40, ppid: 11, comm: 'omnifrons-shell', starttime: '9' }]).status, 'many-apps');
  assert.equal(findApp(null).status, 'unread');
});

test('a window\'s size is read from xwininfo only in its exact shape', () => {
  const info = 'xwininfo: Window id: 0x1 "Omnifrons"\n\n  Absolute upper-left X:  0\n  Width: 1280\n  Height: 1900\n  Depth: 24\n';
  assert.deepEqual(parseGeometry(info), { width: 1280, height: 1900 });
  assert.deepEqual(parseGeometry(info.replace(/\n/gu, '\r\n')), { width: 1280, height: 1900 });
  for (const broken of [info.replace('Width: 1280', 'Width: x'), info.replace('  Height: 1900\n', ''), `${info}  Width: 10\n`, '', null]) assert.equal(parseGeometry(broken), null, JSON.stringify(broken));
});

// -- One entry. --

test('each entry the panel draws is told by its exact shape', () => {
  assert.deepEqual(classifyItem(I.prompt()), { kind: 'prompt', text: PROMPT, drops: 0 });
  assert.deepEqual(classifyItem(I.out(7)), { kind: 'numbered', stream: 'out', nonce: NONCE, n: 7, drops: 0, truncated: false });
  assert.deepEqual(classifyItem(I.err(3, 2)), { kind: 'numbered', stream: 'err', nonce: NONCE, n: 3, drops: 2, truncated: false });
  assert.deepEqual(classifyItem(I.end()), { kind: 'terminal', token: 'exited (code 0)', drops: 0, truncated: false });
  assert.equal(classifyItem(I.log()).kind, 'shell');
  assert.equal(classifyItem(I.candidates()).kind, 'shell');
  assert.equal(classifyItem(I.scan()).kind, 'shell');
  assert.equal(classifyItem(I.diag('harness log unavailable: permission denied')).kind, 'shell');
  assert.deepEqual(classifyItem(I.trimmed(5)), { kind: 'trimmed', count: 5, drops: 0 });
  assert.deepEqual(classifyItem(I.trimmed(5, 1)), { kind: 'trimmed', count: 5, drops: 1 });
  assert.deepEqual(classifyItem(I.trimmed(5, 9)), { kind: 'trimmed', count: 5, drops: 9 });
  assert.deepEqual(classifyItem(I.recovery(1)), { kind: 'recovery', replayed: 1, evictedFrames: 0, evictedDrops: 0 });
  assert.deepEqual(classifyItem(I.recovery(0)), { kind: 'recovery', replayed: 0, evictedFrames: 0, evictedDrops: 0 });
  assert.deepEqual(classifyItem(I.recovery(2000, 1, 4)), { kind: 'recovery', replayed: 2000, evictedFrames: 1, evictedDrops: 4 });
  assert.deepEqual(classifyItem(I.text('raw', true)), { kind: 'text', text: 'raw', drops: 0, truncated: true });
  assert.deepEqual(classifyItem(I.text('raw')), { kind: 'text', text: 'raw', drops: 0, truncated: false });
  assert.equal(classifyItem(I.diag(`vp-s15 run=${NONCE} err=1x`)).kind, 'text', 'a numbered line gone wrong is not the shell\'s');
  assert.equal(classifyItem(I.out(1, 0, OTHER)).nonce, OTHER);
});

test('an entry of any other shape is other: a wrong count or number, an attribute, a child element, a marker alone', () => {
  const others = [
    [mark('showing the last 2000 entries; 5 earlier entries are not shown, and they had reported 1 frames dropped before them')],
    [mark('showing the last 2000 entries; 5 earlier entries are not shown, and they had reported 2 frame dropped before them')],
    [mark('showing the last 2500 entries; 5 earlier entries are not shown')],
    [mark('showing the last 2000 entries; 0 earlier entries are not shown')],
    [mark('Omnifrons recovered 1 entries of this run after the window restarted.')],
    [mark('Omnifrons recovered 2 entries of this run after the window restarted; 0 older entries are no longer kept.')],
    [mark('Omnifrons recovered 2 entries of this run after the window restarted; 1 older entries are no longer kept.')],
    [mark('Omnifrons recovered 2 entries of this run after the window restarted')],
    [mark('0 frames dropped before this entry — degraded, restart to replay'), span('x')],
    [mark('3 frames dropped before this entry'), span('x')],
    [mark('3 frames dropped before this entry — degraded, restart to replay')],
    [['span', 'x', 1, 0]],
    [['span', 'x', 0, 1]],
    [['div', 'x', 0, 0]],
    [span('x'), span(' truncated')],
    [['#text', 'you: '], span('x'), span('y')],
    [['#text', 'x']],
    'x',
  ];
  for (const parts of others) assert.equal(classifyItem(parts).kind, 'other', JSON.stringify(parts));
  assert.equal(classifyItem([span(`vp-s15 run=${NONCE} out=01`)]).kind, 'text', 'a number written otherwise is no number');
});

test('a page reading is taken only in its exact shape', () => {
  const raw = (over = {}, list = {}) => ({ complete: true, page: 'p1', nonce: NONCE, timeOrigin: 5, start: true, stop: false, badge: 'running', lists: 1, list: { attrs: [['aria-label', 'Agent transcript']], stray: [], items: [{ a: 0, p: I.prompt() }], ...list }, ...over });
  assert.deepEqual(parseReading(raw()), { page: 'p1', nonce: NONCE, timeOrigin: 5, start: true, stop: false, badge: 'running', items: [I.prompt()] });
  assert.equal(parseReading(raw({ page: null, nonce: null, start: null, stop: null, badge: null })).page, null);
  const broken = [raw({ complete: false }), raw({ lists: 2 }), raw({ list: null }), raw({ timeOrigin: 'x' }), raw({ start: 'yes' }), raw({ badge: 3 }), raw({}, { attrs: [['aria-label', 'Agent transcript'], ['class', 'x']] }), raw({}, { stray: ['div'] }), raw({}, { items: [{ a: 1, p: I.prompt() }] }), raw({}, { items: [{ a: 0, p: [['span', 'x']] }] }), raw({}, { items: 'x' }), null, [], 'x'];
  for (const value of broken) assert.equal(parseReading(value), null, JSON.stringify(value));
});

// -- The accounting. --

test('a live transcript of this launch is read, with nothing contradicted', () => {
  const result = account(reading([I.prompt(), I.log(), ...outs(0, 5), I.err(0), I.err(1)]), CTX);
  assert.deepEqual([result.read, result.foreign, result.repeated, result.reordered, result.unmarkedJump, result.deficit], [true, false, false, false, false, false]);
  assert.deepEqual(result.numbered, { out: 5, err: 2 });
  assert.equal(result.ended, false);
});

test('a numbered entry of another launch is foreign', () => {
  assert.equal(account(reading([I.prompt(), I.out(0), I.out(1, 0, OTHER)]), CTX).foreign, true);
});

test('a number shown twice is repeated; one below an earlier one, or after the end, is reordered', () => {
  assert.equal(account(reading([I.prompt(), I.out(0), I.out(1), I.out(1)]), CTX).repeated, true);
  assert.equal(account(reading([I.prompt(), I.out(0), I.out(2, 1), I.out(1)]), CTX).reordered, true);
  assert.equal(account(reading([I.prompt(), I.out(0), I.end(), I.out(1)]), CTX).reordered, true);
  assert.equal(account(reading([I.prompt(), I.err(1), I.out(0)]), CTX).reordered, false, 'each stream has its own order');
});

test('each contradiction is located: its kind, its stream and the number where it shows', () => {
  const result = account(reading([I.prompt(), I.out(0), I.out(3), I.out(3), I.err(5), I.err(2), I.out(4, 0, OTHER)]), CTX);
  assert.deepEqual(result.violations, [
    { kind: 'gap', stream: 'out', n: 3 },
    { kind: 'repeated', stream: 'out', n: 3 },
    { kind: 'reordered', stream: 'err', n: 2 },
    { kind: 'foreign', stream: 'out', n: 4 },
  ]);
  assert.deepEqual(account(reading([I.prompt(), ...outs(0, 3)]), CTX).violations, []);
});

test('a jump is explained only by the markers up to it, on any entry between', () => {
  assert.equal(account(reading([I.prompt(), I.out(0), I.out(3, 2)]), CTX).unmarkedJump, false);
  assert.equal(account(reading([I.prompt(), I.out(0), I.err(0, 2), I.out(3)]), CTX).unmarkedJump, false, 'announced on a stderr line between');
  assert.equal(account(reading([I.prompt(), I.out(0), I.out(3, 1)]), CTX).unmarkedJump, true, 'one short');
  assert.equal(account(reading([I.prompt(), I.out(0), I.out(3), I.err(0, 2)]), CTX).unmarkedJump, true, 'announced after the jump');
  assert.equal(account(reading([I.prompt(), I.out(0, 3), I.out(1), I.err(5)]), CTX).unmarkedJump, false, 'a stream\'s first number jumps nothing');
});

test('the equation: exactly accounted for is a proof, fewer is a gap once the run ended, more is neither', () => {
  const ended = (items) => reading([I.prompt(), I.log(), ...items, I.end()]);
  const exact = account(ended([...outs(0, 3), I.out(5, 2)]), { ...CTX, written: { out: 6, err: 0 } });
  assert.deepEqual([exact.accounted, exact.deficit, exact.ended], [true, false, true]);
  const short = account(ended(outs(0, 3)), { ...CTX, written: { out: 4, err: 0 } });
  assert.deepEqual([short.accounted, short.deficit], [false, true]);
  const notLast = account(reading([I.prompt(), I.log(), ...outs(0, 3), I.end(), I.scan()]), { ...CTX, written: { out: 4, err: 0 } });
  assert.deepEqual([notLast.ended, notLast.deficit, notLast.accounted], [false, false, false], 'a frame after the terminal entry: the end is not the last frame');
  const live = account(reading([I.prompt(), ...outs(0, 3)]), { ...CTX, written: { out: 4, err: 0 } });
  assert.deepEqual([live.accounted, live.deficit], [false, false], 'still arriving');
  const more = account(ended([I.out(0, 2)]), { ...CTX, written: { out: 1, err: 0 } });
  assert.deepEqual([more.accounted, more.deficit], [false, false]);
  const text = account(ended([I.out(0), I.text('garbled')]), { ...CTX, written: { out: 2, err: 0 } });
  assert.deepEqual([text.accounted, text.deficit], [false, false], 'an unnamed text could be the missing one');
  const beyond = account(ended([I.out(0), I.out(5)]), { ...CTX, written: { out: 2, err: 0 } });
  assert.equal(beyond.accounted, false, 'a number past what was written');
  assert.equal(account(ended([...outs(0, 3), I.candidates(), I.scan()]), { ...CTX, written: { out: 3, err: 0 } }).accounted, true, 'the shell\'s own lines count for nothing');
});

test('trimmed entries count, less the prompt and the opening frame, with the drops the trimmed line reports', () => {
  // Shown: 1,999 messages and the end; trimmed: the prompt, the opening and
  // message 0, with 4 drops reported among them; 6 drops before message 1006.
  const items = [I.trimmed(3, 4), ...outs(1, 1000), I.out(1006, 6), ...outs(1007, 2006), I.end()];
  assert.equal(items.length - 1, MAX_SHOWN);
  const result = account(reading(items), { ...CTX, written: { out: 2010, err: 0 } });
  assert.deepEqual([result.read, result.trimmed, result.trimmedDrops, result.accounted], [true, 3, 4, true]);
  assert.equal(account(reading(items), { ...CTX, written: { out: 2011, err: 0 } }).deficit, true);
  assert.equal(account(reading([I.trimmed(3), ...outs(0, 5, () => 0).map(() => I.out(0, 0, OTHER))]), CTX).read, false, 'with the prompt trimmed, the nonce ties the launch');
  assert.equal(account(reading([I.trimmed(3), I.log()]), CTX).read, false, 'nothing ties it');
});

test('a recovered run counts its evicted frames, the opening among them, and the drops they had reported', () => {
  const items = [I.prompt(), I.out(4), ...outs(5, 8), I.recovery(4, 3, 2), ...outs(8, 10), I.end('exited (code unreported)')];
  const result = account(reading(items), { ...CTX, written: { out: 10, err: 0 } });
  assert.deepEqual([result.read, result.recovered, result.accounted, result.beforeRecovery], [true, true, true, 4]);
  assert.equal(account(reading(items), { ...CTX, written: { out: 11, err: 0 } }).deficit, true);
  const endedRun = account(reading([I.prompt(), I.log(), ...outs(0, 2), I.end(), I.recovery(4)]), { ...CTX, written: { out: 2, err: 0 } });
  assert.deepEqual([endedRun.ended, endedRun.accounted], [true, true], 'an ended run\'s recovery line follows its end');
});

test('a transcript whose frame is out of place is unread: the prompt, the trimmed line, two recovery lines, another shape', () => {
  const unread = [
    [I.log(), I.prompt(), I.out(0)],
    [I.prompt('VP-S15 leg: run=someone else'), I.out(0)],
    [I.prompt(), I.trimmed(2), I.out(0)],
    [I.trimmed(2), I.prompt(), I.out(0)],
    [I.prompt(), I.recovery(1), I.recovery(1)],
    [I.prompt(), I.prompt()],
    [I.prompt(), [['div', 'x', 0, 0]]],
    [I.out(0)],
  ];
  for (const items of unread) {
    const result = account(reading(items), CTX);
    assert.deepEqual([result.read, result.foreign, result.repeated], [false, false, false], JSON.stringify(items));
  }
  assert.equal(account(null, CTX).read, false);
  assert.equal(account(reading([I.prompt()]), { prompt: PROMPT, nonce: 'not-a-uuid' }).read, false);
});

// -- The malformed leg. --

const malformedItems = (lines = expectedMalformed(NONCE)) => [I.prompt(), I.log(), ...lines.map((line) => (line.kind === 'message' ? I.out(line.n) : I.text(line.text, line.truncated))), I.end()];
const DONE11 = status({ stdout: 11, done: true });

test('every malformed line shown as its raw line, each message around it, in order: proven', () => {
  const result = judgeMalformed(reading(malformedItems()), { ...CTX, status: DONE11 });
  assert.deepEqual([result.read, result.eachShown, result.lost, result.misshown, result.repeated, result.reordered], [true, true, false, false, false, false]);
  const withShell = [...malformedItems()];
  withShell.splice(5, 0, I.diag('harness log unavailable: x'));
  assert.equal(judgeMalformed(reading(withShell), { ...CTX, status: DONE11 }).eachShown, true, 'a shell diagnostic between them');
});

test('a malformed line or a message found nowhere is lost', () => {
  const lines = expectedMalformed(NONCE);
  for (const at of [1, 2, 10]) {
    const result = judgeMalformed(reading(malformedItems(lines.filter((_, index) => index !== at))), { ...CTX, status: DONE11 });
    assert.deepEqual([result.lost, result.eachShown], [true, false], `without line ${at}`);
  }
});

test('a malformed line shown otherwise than its raw line is misshown: altered, understood, untruncated or as a diagnostic', () => {
  const lines = expectedMalformed(NONCE);
  const variants = [
    lines.map((line) => (line.label === 'cut-json' ? { ...line, text: `vp-s15 run=${NONCE} bad=cut-json` } : line)),
    lines.map((line) => (line.label === 'over-long' ? { ...line, truncated: false } : line)),
    lines.map((line) => (line.label === 'not-utf8' ? { ...line, text: `vp-s15 run=${NONCE} bad=not-utf8  end` } : line)),
  ];
  for (const variant of variants) assert.deepEqual([judgeMalformed(reading(malformedItems(variant)), { ...CTX, status: DONE11 }).misshown], [true]);
  const asDiagnostic = malformedItems().map((item) => (item[0][1] === `vp-s15 run=${NONCE} bad=not-json <not json>` ? I.diag(`vp-s15 run=${NONCE} bad=not-json <not json>`) : item));
  assert.equal(judgeMalformed(reading(asDiagnostic), { ...CTX, status: DONE11 }).misshown, true);
});

test('a malformed line twice is repeated; all once in another order is reordered', () => {
  const lines = expectedMalformed(NONCE);
  assert.equal(judgeMalformed(reading(malformedItems([...lines, lines[1]])), { ...CTX, status: DONE11 }).repeated, true);
  const swapped = [...lines];
  [swapped[1], swapped[3]] = [swapped[3], swapped[1]];
  const result = judgeMalformed(reading(malformedItems(swapped)), { ...CTX, status: DONE11 });
  assert.deepEqual([result.reordered, result.lost, result.eachShown], [true, false, false]);
});

test('the malformed leg is unread with a marker, before its end, or without the done account', () => {
  const marked = malformedItems();
  marked[3] = I.out(0, 1);
  const cases = [
    [reading(marked), DONE11],
    [reading(malformedItems().slice(0, -1)), DONE11],
    [reading(malformedItems().map((item, index, all) => (index === all.length - 1 ? I.end('killed') : item))), DONE11],
    [reading(malformedItems()), status({ stdout: 11, done: false })],
    [reading(malformedItems()), status({ stdout: 10, done: true })],
    [reading(malformedItems()), null],
    [null, DONE11],
  ];
  for (const [value, account_] of cases) {
    const result = judgeMalformed(value, { ...CTX, status: account_ });
    assert.deepEqual([result.read, result.lost, result.misshown], [false, false, false]);
  }
});

// -- The flood. --

const FLOOD_DONE = status({ stdout: 18_000, stderr: 3_600, done: true });

/** A flood transcript of `shown` out messages and the end, every earlier one trimmed (2 hidden shell entries), `drops` reported in the trimmed line. */
function floodItems({ shown = 1999, drops = 100, marker = 50 } = {}) {
  const written = 21_600;
  const last = 18_000;
  const shownOut = outs(last - shown, last);
  shownOut[0] = I.out(last - shown, marker);
  const hiddenOurs = written - shown - drops - marker;
  return [I.trimmed(hiddenOurs + 2, drops), ...shownOut, I.end()];
}

test('the flood accounted for to the last frame, bounded at 2,000 entries, with drops reported: proven', () => {
  const result = judgeFlood(reading(floodItems()), { ...CTX, status: FLOOD_DONE });
  assert.deepEqual([result.read, result.accounted, result.bounded, result.dropsReported, result.exceeded, result.gap], [true, true, true, true, false, false]);
});

test('the flood with one frame unaccounted for is a silent gap; with no drop reported, not proven', () => {
  const items = floodItems();
  items[0] = I.trimmed(Number(/; (\d+) earlier/u.exec(items[0][0][1])[1]) - 1, 100);
  assert.deepEqual([judgeFlood(reading(items), { ...CTX, status: FLOOD_DONE }).gap], [true]);
  const none = judgeFlood(reading(floodItems({ drops: 0, marker: 0 })), { ...CTX, status: FLOOD_DONE });
  assert.deepEqual([none.accounted, none.dropsReported], [true, false]);
});

test('the flood shows more than 2,000 entries: exceeded; fewer, nothing trimmed: not bounded', () => {
  const items = floodItems();
  items.splice(1, 0, I.out(0, 0));
  assert.equal(judgeFlood(reading(items), { ...CTX, status: FLOOD_DONE }).exceeded, true);
  const small = judgeFlood(reading([I.prompt(), I.log(), ...outs(0, 3), I.end()]), { ...CTX, status: FLOOD_DONE });
  assert.equal(small.bounded, false);
});

test('the flood is unread before its end, without the fixture\'s full account, or stopped', () => {
  for (const [value, account_] of [[reading(floodItems().slice(0, -1)), FLOOD_DONE], [reading(floodItems()), status({ stdout: 17_999, stderr: 3_600, done: true })], [reading(floodItems()), { ...FLOOD_DONE, done: false }], [reading(floodItems().map((item, index, all) => (index === all.length - 1 ? I.end('killed') : item))), FLOOD_DONE]]) {
    assert.equal(judgeFlood(value, { ...CTX, status: account_ }).read, false);
  }
});

test('the ended flood, recovered: its counts close the equation again, on the page armed after the reload', () => {
  // 2,000 replayed, the first trimmed with the prompt; the opening among the evicted ones.
  const replayed = [...outs(16_002, 18_000), I.end()];
  const evicted = 21_600 - 1_998 - 100;
  const items = [I.trimmed(2), ...replayed, I.recovery(2_000, evicted, 100)];
  const proven = judgeFloodRecovered(reading(items, { page: 'p2' }), { ...CTX, status: FLOOD_DONE, page: 'p2' });
  assert.deepEqual([proven.read, proven.accounted], [true, true]);
  assert.equal(judgeFloodRecovered(reading(items, { page: 'p1' }), { ...CTX, status: FLOOD_DONE, page: 'p2' }).read, false, 'another page');
  const wrongCount = [I.trimmed(2), ...replayed, I.recovery(1_999, evicted, 100)];
  assert.equal(judgeFloodRecovered(reading(wrongCount, { page: 'p2' }), { ...CTX, status: FLOOD_DONE, page: 'p2' }).accounted, false, 'a recovered count that is not what was replayed');
  const more = [I.trimmed(2), ...replayed, I.recovery(2_001, evicted - 1, 100)];
  assert.equal(judgeFloodRecovered(reading(more, { page: 'p2' }), { ...CTX, status: FLOOD_DONE, page: 'p2' }).exceeded, true);
  const lostDrops = [I.trimmed(2), ...replayed, I.recovery(2_000, evicted, 99)];
  assert.equal(judgeFloodRecovered(reading(lostDrops, { page: 'p2' }), { ...CTX, status: FLOOD_DONE, page: 'p2' }).gap, true);
});

// -- The restart legs. --

const before = reading([I.prompt(), I.log(), ...outs(0, 20)], { page: 'p1', badge: 'running', stop: true, start: false });
const after = reading([I.prompt(), I.log(), ...outs(0, 25), I.recovery(26), ...outs(25, 40)], { page: 'p2', nonce: NONCE, badge: 'running', stop: true, start: false });
const final = (token = 'exited (code unreported)', extra = {}) => reading([I.prompt(), I.log(), ...outs(0, 25), I.recovery(26), ...outs(25, 60), I.end(token)], { page: 'p2', badge: token, stop: false, ...extra });
const RESTART = { before, after, final: final(), pages: { before: 'p1', after: 'p2' }, ...CTX, status: status({ stdout: 60 }) };

test('a restart: the same run recovered, messages going on past what was read before, every number accounted for', () => {
  const result = judgeRestart(RESTART);
  assert.deepEqual([result.beforeRead, result.recovered, result.continued, result.accounted, result.gap, result.repeated], [true, true, true, true, false, false]);
});

test('a restart is not recovered on the old page, without the running badge and Stop, or with nothing recovered', () => {
  assert.equal(judgeRestart({ ...RESTART, after: { ...after, page: 'p1' }, pages: { before: 'p1', after: 'p1' } }).recovered, false);
  assert.equal(judgeRestart({ ...RESTART, after: { ...after, badge: 'idle' } }).recovered, false);
  assert.equal(judgeRestart({ ...RESTART, after: { ...after, stop: false } }).recovered, false);
  assert.equal(judgeRestart({ ...RESTART, after: reading(before.items, { page: 'p2', badge: 'running', stop: true }) }).recovered, false);
  assert.equal(judgeRestart({ ...RESTART, after: reading([I.prompt(), I.log(), ...outs(0, 25), I.recovery(30)], { page: 'p2', badge: 'running', stop: true }) }).recovered, false, 'more recovered than shown');
});

test('a restart has not continued when no number after the recovery line goes past what was read before', () => {
  const stalled = reading([I.prompt(), I.log(), ...outs(0, 15), I.recovery(16), ...outs(15, 20)], { page: 'p2', badge: 'running', stop: true });
  assert.deepEqual([judgeRestart({ ...RESTART, after: stalled }).continued, judgeRestart({ ...RESTART, after: stalled }).recovered], [false, true]);
});

test('a restart is not accounted for while a line was being written, after a run that ended by itself, or short', () => {
  assert.equal(judgeRestart({ ...RESTART, status: status({ stdout: 60, pending: true }) }).accounted, false);
  assert.equal(judgeRestart({ ...RESTART, final: final('exited (code 0)') }).accounted, false);
  const short = judgeRestart({ ...RESTART, status: status({ stdout: 61 }) });
  assert.deepEqual([short.accounted, short.gap], [false, true]);
});

test('a contradiction in any of the three readings counts', () => {
  assert.equal(judgeRestart({ ...RESTART, before: reading([I.prompt(), I.out(0), I.out(0)], { page: 'p1' }) }).repeated, true);
  assert.equal(judgeRestart({ ...RESTART, after: reading([I.prompt(), I.out(0), I.recovery(1), I.out(3)], { page: 'p2', badge: 'running', stop: true }) }).gap, true);
});

test('the cancelled live run: accounted for to its stop, with no recovery line', () => {
  const live = reading([I.prompt(), I.log(), ...outs(0, 30), I.end('killed')], { badge: 'killed', stop: false });
  assert.equal(judgeCancel({ final: live, ...CTX, status: status({ stdout: 30 }) }).accounted, true);
  assert.equal(judgeCancel({ final: final(), ...CTX, status: status({ stdout: 60 }) }).accounted, false, 'a recovered run');
  assert.equal(judgeCancel({ final: live, ...CTX, status: status({ stdout: 30, pending: true }) }).accounted, false);
  assert.equal(judgeCancel({ final: live, ...CTX, status: status({ stdout: 31 }) }).gap, true);
});

test('stop: the product\'s own state on the badge and the last entry, Stop disabled, the account still, the process gone', () => {
  const accounts = [status({ stdout: 60 }), status({ stdout: 60 })];
  for (const token of STOP_TOKENS) assert.deepEqual(judgeStop({ final: final(token), ...CTX, accounts, pid: 'gone' }), { stopped: true, writtenAfter: false }, token);
  assert.equal(judgeStop({ final: final('exited (code unreported)', { badge: 'killed' }), ...CTX, accounts, pid: 'gone' }).stopped, false, 'badge and entry disagree');
  assert.equal(judgeStop({ final: final('exited (code 0)'), ...CTX, accounts, pid: 'gone' }).stopped, false, 'it ended by itself');
  assert.equal(judgeStop({ final: final('orphan-risk'), ...CTX, accounts, pid: 'gone' }).stopped, false);
  assert.equal(judgeStop({ final: final(undefined, { stop: true }), ...CTX, accounts, pid: 'gone' }).stopped, false, 'Stop still enabled');
  assert.deepEqual(judgeStop({ final: final(), ...CTX, accounts: [status({ stdout: 60 }), status({ stdout: 61 })], pid: 'gone' }), { stopped: false, writtenAfter: true });
  assert.deepEqual(judgeStop({ final: final(), ...CTX, accounts, pid: 'alive' }), { stopped: false, writtenAfter: true });
  assert.deepEqual(judgeStop({ final: final(), ...CTX, accounts, pid: 'unread' }), { stopped: false, writtenAfter: false });
  assert.deepEqual(judgeStop({ final: final(), ...CTX, accounts: [status({ stdout: 60 }), null], pid: 'gone' }), { stopped: false, writtenAfter: false });
  assert.equal(judgeStop({ final: final(), ...CTX, accounts: [status({ stdout: 60, pending: true }), status({ stdout: 60, pending: true })], pid: 'gone' }).stopped, false);
});

test('a restarted panel that never recovered is told only from exact readings over the whole bound, the fixture still writing', () => {
  const fresh = reading([], { page: null, start: true, stop: false, badge: 'idle' });
  const writing = [status({ stdout: 10 }), status({ stdout: 40 })];
  assert.equal(judgeNotRecovered({ readings: [fresh, fresh, fresh], accounts: writing, polls: 3 }), true);
  assert.equal(judgeNotRecovered({ readings: [fresh, fresh], accounts: writing, polls: 3 }), false, 'a reading missed');
  assert.equal(judgeNotRecovered({ readings: [fresh, null, fresh], accounts: writing, polls: 3 }), false);
  assert.equal(judgeNotRecovered({ readings: [fresh, { ...fresh, items: [I.prompt(), I.recovery(1)] }, fresh], accounts: writing, polls: 3 }), false);
  assert.equal(judgeNotRecovered({ readings: [fresh, { ...fresh, page: 'p1' }, fresh], accounts: writing, polls: 3 }), false, 'the old page');
  assert.equal(judgeNotRecovered({ readings: [fresh, { ...fresh, badge: null }, fresh], accounts: writing, polls: 3 }), false, 'the panel not drawn');
  assert.equal(judgeNotRecovered({ readings: [fresh, fresh, fresh], accounts: [status({ stdout: 10 }), status({ stdout: 10 })], polls: 3 }), false, 'the fixture stopped');
  assert.equal(judgeNotRecovered({ readings: [fresh, fresh, fresh], accounts: [status({ stdout: 10 }), status({ stdout: 40, done: true })], polls: 3 }), false);
  assert.equal(judgeNotRecovered({ readings: [], accounts: writing, polls: 0 }), false);
});

test('the kill is checked when the one target still held, was signalled and was gone', () => {
  const found = findKillTarget(TABLE);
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
  run(ARM_SCRIPT, [NONCE, 'p9']);
  const parsed = parseReading(run(READ_SCRIPT));
  assert.notEqual(parsed, null);
  assert.deepEqual([parsed.page, parsed.nonce, parsed.start, parsed.stop, parsed.badge], ['p9', NONCE, false, true, 'running']);
  assert.deepEqual(parsed.items, items);
  assert.deepEqual(parsed.items.map(classifyItem).map((entry) => entry.kind), ['trimmed', 'numbered', 'numbered', 'text', 'recovery', 'terminal']);
  assert.equal(parseReading(page({ items: [I.prompt()] }).run(READ_SCRIPT)).page, null, 'an unarmed page has no token');
});

test('READ_SCRIPT reads no control it cannot tell apart, and a second transcript list leaves the reading unread', () => {
  const doubled = page({ extra: '<button>Stop</button>' });
  assert.equal(parseReading(doubled.run(READ_SCRIPT)).stop, null);
  const twoLists = page({ extra: '<ul aria-label="Agent transcript"></ul>' });
  assert.equal(parseReading(twoLists.run(READ_SCRIPT)), null);
  const stray = page();
  stray.dom.window.document.querySelector('ul').appendChild(stray.dom.window.document.createElement('div'));
  assert.equal(parseReading(stray.run(READ_SCRIPT)), null);
  const attributed = page({ items: [I.out(0)] });
  attributed.dom.window.document.querySelector('li span').setAttribute('style', 'display:none');
  assert.equal(classifyItem(parseReading(attributed.run(READ_SCRIPT)).items[0]).kind, 'other');
});

test('PROGRESS_SCRIPT and CLICK_SCRIPT see and press only the one named button', () => {
  const { dom, run } = page({ items: [I.prompt(), I.recovery(1)], stopDisabled: false, badge: 'running' });
  run(ARM_SCRIPT, [NONCE, 'p3']);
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

test('a copied page is read as this launch\'s transcript, line by line, with the nearest badge above it', () => {
  const reading = parseTextReading(copied(recoveredLines(25)), { prompt: PROMPT });
  assert.deepEqual([reading.via, reading.badge, reading.stop, reading.page], ['text', 'running', null, null]);
  assert.equal(reading.items.length, 2 + 20 + 1 + 5);
  const entries = reading.items.map(classifyItem);
  assert.deepEqual(entries.map((entry) => entry.kind).slice(0, 3), ['prompt', 'shell', 'numbered']);
  assert.equal(entries[22].kind, 'recovery');
  const marked = parseTextReading(copied([`you: ${PROMPT}`, `3 frames dropped before this entry — degraded, restart to replay${`vp-s15 run=${NONCE} out=4`}`]), { prompt: PROMPT });
  assert.deepEqual(classifyItem(marked.items[1]), { kind: 'numbered', stream: 'out', nonce: NONCE, n: 4, drops: 3, truncated: false });
  assert.equal(parseTextReading(copied(['you: another prompt']), { prompt: PROMPT }), null);
  assert.equal(parseTextReading(copied([`you: ${PROMPT}`, `you: ${PROMPT}`]), { prompt: PROMPT }), null);
  assert.equal(parseTextReading(null, { prompt: PROMPT }), null);
  assert.equal(parseTextReading(`you: ${PROMPT}\r\nvp-s15 run=${NONCE} out=0\r\n`, { prompt: PROMPT }).items.length, 2, 'CRLF');
});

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

const textOf = (lines, badge) => parseTextReading(copied(lines, { badge }), { prompt: PROMPT });
const END = 'exited (code unreported)';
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
  const twice = judgeKillText({ ...KILL_TEXT, first: textOf(withGap(25), 'running'), second: textOf(withGap(45), 'running') });
  assert.deepEqual([twice.contradictions.gap, twice.cameBack], [true, true]);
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

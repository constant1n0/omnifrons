// `node --test` coverage for the VP-S15 transcript (`vp-s15-transcript.mjs`):
// one entry, a page reading and a copy of the page's text in their exact
// shape, the record of every entry the page drew, the accounting of a run
// place by place, and the contradictions several readings confirm.
// Platform-neutral: nothing here spawns a process or opens a window.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { MAX_SHOWN, account, classifyItem, confirmSightings, parseReading, parseRecord, parseTextReading, wholeRun } from './vp-s15-transcript.mjs';

const promptFor = (leg, nonce) => `VP-S15 ${leg}: run=${nonce}`;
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
const reading = (items, extra = {}) => ({ page: 'p1', nonce: NONCE, token: `t${(tokens += 1)}`, timeOrigin: 10, start: true, stop: false, badge: 'exited (code 0)', items, ...extra });
const outs = (from, to, drops = () => 0) => Array.from({ length: to - from }, (_, at) => I.out(from + at, drops(from + at)));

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

// -- A page reading. --

test('a page reading is taken only in its exact shape, and only for the read token it was asked with', () => {
  const raw = (over = {}, list = {}) => ({ complete: true, token: 'k1', page: 'p1', nonce: NONCE, timeOrigin: 5, start: true, stop: false, badge: 'running', lists: 1, list: { attrs: [['aria-label', 'Agent transcript']], stray: [], items: [{ a: 0, p: I.prompt() }], ...list }, ...over });
  assert.deepEqual(parseReading(raw(), 'k1'), { page: 'p1', nonce: NONCE, token: 'k1', timeOrigin: 5, start: true, stop: false, badge: 'running', items: [I.prompt()] });
  assert.equal(parseReading(raw({ page: null, nonce: null, start: null, stop: null, badge: null }), 'k1').page, null);
  assert.equal(parseReading(raw(), 'k2'), null, 'an old answer');
  assert.equal(parseReading(raw(), undefined), null, 'no token asked for');
  assert.equal(parseReading(raw({ token: '' }), ''), null);
  const broken = [raw({ complete: false }), raw({ lists: 2 }), raw({ list: null }), raw({ timeOrigin: 'x' }), raw({ start: 'yes' }), raw({ badge: 3 }), raw({}, { attrs: [['aria-label', 'Agent transcript'], ['class', 'x']] }), raw({}, { stray: ['div'] }), raw({}, { items: [{ a: 1, p: I.prompt() }] }), raw({}, { items: [{ a: 0, p: [['span', 'x']] }] }), raw({}, { items: 'x' }), null, [], 'x'];
  for (const value of broken) assert.equal(parseReading(value, 'k1'), null, JSON.stringify(value));
});

// -- The accounting, place by place. --

const ended = (items, token = 'exited (code 0)') => reading([I.prompt(), I.log(), ...items, I.end(token)]);
const written = (out, err = 0) => ({ ...CTX, written: { out, err } });

test('a live transcript of this launch is read, with nothing contradicted', () => {
  const result = account(reading([I.prompt(), I.log(), ...outs(0, 5), I.err(0), I.err(1)]), CTX);
  assert.deepEqual([result.read, result.foreign, result.repeated, result.reordered, result.unmarkedJump, result.deficit, result.openingShown], [true, false, false, false, false, false, true]);
  assert.deepEqual(result.numbered, { out: 5, err: 2 });
  assert.equal(result.ended, false);
});

test('foreign, repeated and reordered numbers are located, each stream in its own order', () => {
  const result = account(reading([I.prompt(), I.log(), I.out(0), I.out(2, 1), I.out(2), I.err(5, 5), I.err(2), I.out(4, 1, OTHER)]), CTX);
  assert.deepEqual(result.violations, [
    { kind: 'repeated', stream: 'out', n: 2 },
    { kind: 'reordered', stream: 'err', n: 2 },
    { kind: 'foreign', stream: 'out', n: 4 },
  ]);
  assert.equal(account(reading([I.prompt(), I.log(), I.out(0), I.end(), I.out(1)]), CTX).reordered, true, 'after the end');
  assert.deepEqual(account(reading([I.prompt(), I.log(), I.err(1, 1), I.out(0)]), CTX).violations, [], 'stderr before stdout: two readers');
});

test('a jump is explained only by the markers on the frames after the last number shown and up to the next one', () => {
  const gaps = (items) => account(reading([I.prompt(), I.log(), ...items]), CTX).violations.filter((violation) => violation.kind === 'gap');
  assert.deepEqual(gaps([I.out(0), I.out(3, 2)]), [], 'on the next number itself');
  assert.deepEqual(gaps([I.out(0), I.err(0, 2), I.out(3)]), [], 'on a stderr line between');
  assert.deepEqual(gaps([I.out(0), I.out(3, 1)]), [{ kind: 'gap', stream: 'out', n: 3, after: 0 }], 'one short');
  assert.deepEqual(gaps([I.out(0), I.out(3), I.err(0, 2)]), [{ kind: 'gap', stream: 'out', n: 3, after: 0 }], 'announced after the jump');
  assert.deepEqual(gaps([I.out(0), I.out(1, 1), I.out(3)]), [{ kind: 'gap', stream: 'out', n: 3, after: 1 }], 'announced on the number before the jump: credit never carries');
  assert.deepEqual(gaps([I.out(1, 1), I.out(2)]), [], 'the head: out 0 lost before out 1, nothing hidden');
  assert.deepEqual(gaps([I.out(2, 1), I.out(3)]), [{ kind: 'gap', stream: 'out', n: 2, after: -1 }], 'the head one short');
  // One marker for both streams' losses, where both gaps cover it.
  assert.deepEqual(gaps([I.out(0), I.err(0), I.out(2), I.err(2, 2)]), [{ kind: 'gap', stream: 'out', n: 2, after: 0 }], 'out 1 was lost before out 2, the marker comes after it');
  assert.deepEqual(gaps([I.out(0), I.err(0), I.out(2, 2), I.err(2)]), [], 'out 1 and err 1 both lost before out 2');
  // Two streams competing for one marker: it explains only as many as it counts.
  assert.deepEqual(gaps([I.out(0), I.err(0), I.out(2, 1), I.err(2)]).length, 1);
});

test('the whole closed place by place is a proof; a marker left over, an unnamed entry, a hidden entry or a missing opening is not', () => {
  assert.equal(account(ended([...outs(0, 3), I.out(5, 2)]), written(6)).accounted, true);
  assert.equal(account(ended([...outs(0, 3), I.out(5, 2), I.err(1, 1)]), written(6, 2)).accounted, true, 'err 0 lost before err 1');
  assert.equal(account(ended([...outs(0, 3), I.candidates(), I.scan()]), written(3)).accounted, true, 'the shell\'s own lines count for nothing');
  assert.equal(account(ended([I.out(0), I.diag('harness log unavailable: x'), I.out(1)]), written(2)).accounted, true, 'a shell diagnostic in the middle');
  assert.equal(account(ended([...outs(0, 3), I.out(3, 1)]), written(4)).accounted, false, 'a marker left over');
  assert.equal(account(ended([I.out(0), I.text('garbled'), I.out(2)]), written(3)).accounted, false, 'an unnamed entry');
  assert.equal(account(reading([I.prompt(), ...outs(0, 3), I.end()]), written(3)).accounted, false, 'no opening frame');
  const tail = account(ended([...outs(0, 3)], 'exited (code 0)'), written(5));
  assert.deepEqual([tail.accounted, tail.violations], [false, [{ kind: 'gap', stream: 'out', n: 5, after: 2 }]], 'the tail lost with no marker');
  assert.equal(account(reading([I.prompt(), I.log(), ...outs(0, 3), I.end(undefined, 2)]), written(5)).accounted, true, 'the tail announced on the end');
  assert.equal(account(ended([I.out(0), I.out(5)]), written(2)).accounted, false, 'a number past what was written');
  const noErr = account(ended(outs(0, 3)), written(3, 2));
  assert.deepEqual([noErr.accounted, noErr.violations], [false, [{ kind: 'gap', stream: 'err', n: 2, after: -1 }]], 'a whole stream lost with no marker');
  assert.equal(account(ended([...outs(0, 3), I.end(undefined, 2)].slice(0, -1).concat([I.out(3, 2)])), written(4, 2)).accounted, true, 'a whole stream lost, announced'); 
});

test('the totals: fewer than written, once the end is the last frame, is a deficit; still arriving, nothing', () => {
  const short = account(ended(outs(0, 3)), written(4));
  assert.deepEqual([short.accounted, short.deficit], [false, true]);
  assert.deepEqual([account(reading([I.prompt(), I.log(), ...outs(0, 3)]), written(4)).deficit, account(reading([I.prompt(), I.log(), ...outs(0, 3), I.end(), I.scan()]), written(4)).deficit], [false, false]);
  assert.equal(account(ended([I.out(0), I.text('garbled')]), written(2)).deficit, false, 'an unnamed text could be the missing one');
});

test('with entries trimmed or evicted, nothing is accounted for: their places are unknown; a jump among those shown still is a gap', () => {
  // Trimmed: the prompt, the opening and out 0, with 4 drops among them;
  // shown: 1,999 numbers and the end, 6 lost before out 1011.
  const trimmed = [I.trimmed(3, 4), ...outs(5, 1005), I.out(1011, 6), ...outs(1012, 2010), I.end()];
  assert.equal(trimmed.length - 1, MAX_SHOWN);
  const result = account(reading(trimmed), written(2010));
  assert.deepEqual([result.read, result.hidden, result.trimmed, result.trimmedDrops, result.accounted, result.deficit, result.violations], [true, true, 3, 4, false, false, []]);
  assert.equal(account(reading(trimmed), written(2011)).deficit, true, 'the totals still say when one is missing');
  const jump = [I.trimmed(3), ...outs(1, 10), ...outs(11, 20), I.end()];
  assert.deepEqual(account(reading(jump), written(20)).violations, [{ kind: 'gap', stream: 'out', n: 11, after: 9 }]);
  const evicted = account(reading([I.prompt(), I.out(4), ...outs(5, 8), I.recovery(4, 3, 2), ...outs(8, 10), I.end('exited (code unreported)')]), written(10));
  assert.deepEqual([evicted.read, evicted.recovered, evicted.hidden, evicted.accounted, evicted.deficit, evicted.beforeRecovery], [true, true, true, false, false, 4]);
  assert.equal(account(reading([I.trimmed(3), ...Array.from({ length: 5 }, () => I.out(0, 0, OTHER))]), CTX).read, false, 'with the prompt trimmed, the nonce ties the launch');
});

test('an ended run\'s recovery line follows its end, which is still the last frame', () => {
  const result = account(reading([I.prompt(), I.log(), ...outs(0, 2), I.end(), I.recovery(4)]), written(2));
  assert.deepEqual([result.ended, result.accounted], [true, true]);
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
    assert.deepEqual([result.read, result.foreign, result.repeated, result.violations], [false, false, false, []], JSON.stringify(items));
  }
  assert.equal(account(null, CTX).read, false);
  assert.equal(account(reading([I.prompt()]), { prompt: PROMPT, nonce: 'not-a-uuid' }).read, false);
});

// -- Contradictions several readings confirm. --

test('a place counts when two readings show it and none later that reaches it shows it gone', () => {
  const gapped = (upTo) => account(reading([I.prompt(), I.log(), ...outs(0, 10), ...outs(11, upTo)]), CTX);
  const whole = (upTo) => account(reading([I.prompt(), I.log(), ...outs(0, upTo)]), CTX);
  assert.deepEqual(confirmSightings([gapped(15), gapped(20)]), { foreign: false, gap: true, repeated: false, reordered: false, single: { foreign: false, gap: false, repeated: false, reordered: false } });
  const once = confirmSightings([gapped(15), whole(20)]);
  assert.deepEqual([once.gap, once.single.gap], [false, true]);
  const disproved = confirmSightings([gapped(15), gapped(16), whole(20)]);
  assert.deepEqual([disproved.gap, disproved.single.gap], [false, true], 'a later reading reaching the place without it');
  const notReached = confirmSightings([gapped(15), gapped(16), whole(8)]);
  assert.equal(notReached.gap, true, 'a later reading that does not reach the place disproves nothing');
  assert.equal(confirmSightings([gapped(15), account(null, CTX), gapped(16)]).gap, true, 'an unread reading takes no part');
  const elsewhere = account(reading([I.prompt(), I.log(), ...outs(0, 12), ...outs(13, 20)]), CTX);
  assert.equal(confirmSightings([gapped(20), elsewhere]).gap, false, 'two places, once each');
});

test('the same open total in two readings is a gap; in one, it decides nothing', () => {
  const short = () => account(ended(outs(0, 3)), written(4));
  assert.equal(confirmSightings([short(), short()]).gap, true);
  const once = confirmSightings([short(), account(ended(outs(0, 3)), written(3))]);
  assert.deepEqual([once.gap, once.single.gap], [false, true]);
  const differently = account(ended(outs(0, 2)), written(4));
  assert.equal(confirmSightings([short(), differently]).gap, false, 'two different totals');
});

// -- The record of every entry the page drew. --

test('the record is read in its exact shape only', () => {
  const raw = { added: [{ a: 0, p: I.prompt() }], removed: 0, replaced: false, overflow: false };
  assert.deepEqual(parseRecord(raw), { added: [I.prompt()], removed: 0, replaced: false, overflow: false });
  for (const broken of [{ ...raw, removed: -1 }, { ...raw, replaced: 'no' }, { ...raw, added: [{ a: 1, p: I.prompt() }] }, { ...raw, added: 'x' }, (({ overflow, ...rest }) => rest)(raw), null]) assert.equal(parseRecord(broken), null, JSON.stringify(broken));
});

test('the whole run is what the record saw drawn, when the trimmed line counts exactly the entries it saw leave', () => {
  const all = [I.prompt(), I.log(), ...outs(0, 5), I.end()];
  // Shown: the last 3 of 8 entries, 5 trimmed; the trimmed line was added once.
  const shown = reading([I.trimmed(5), ...all.slice(5)]);
  const record = { added: [...all.slice(0, 5), I.trimmed(1), ...all.slice(5)], removed: 5, replaced: false, overflow: false };
  const run = wholeRun(record, shown);
  assert.deepEqual(run.items, all);
  assert.equal(run.via, 'record');
  assert.equal(account(run, written(5)).accounted, true);
  assert.equal(wholeRun({ ...record, removed: 4 }, shown), null, 'an entry drawn and gone in one commit: the count is short');
  assert.equal(wholeRun({ ...record, added: record.added.filter((_, at) => at !== 2) }, shown), null, 'an entry the record never saw');
  assert.equal(wholeRun({ ...record, overflow: true }, shown), null);
  assert.equal(wholeRun({ ...record, replaced: true }, shown), null);
  assert.equal(wholeRun({ ...record, added: [...record.added.slice(0, -1), I.end('killed')] }, shown), null, 'the tail is not what is shown');
  assert.equal(wholeRun(null, shown), null);
});

// -- A copy of the page's text. --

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


test('a copy is read only if it replaced the marker put on the clipboard before it', () => {
  const text = copied(recoveredLines(25));
  assert.equal(parseTextReading(text, { prompt: PROMPT, marker: 'vp-s15-clip-1' }).token, 'vp-s15-clip-1');
  assert.equal(parseTextReading('vp-s15-clip-1', { prompt: PROMPT, marker: 'vp-s15-clip-1' }), null, 'the copy did not happen');
  assert.equal(parseTextReading(`${text}vp-s15-clip-1`, { prompt: PROMPT, marker: 'vp-s15-clip-1' }), null, 'the marker still among it');
  assert.equal(parseTextReading(text, { prompt: PROMPT, marker: '' }), null);
  assert.equal(parseTextReading(text, { prompt: PROMPT }).token, null, 'without a marker, a copy is not fresh');
});

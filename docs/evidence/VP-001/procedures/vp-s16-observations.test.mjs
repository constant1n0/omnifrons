// `node --test` unit tests for `vp-s16-observations.mjs`'s pure helpers. No
// process, filesystem, or display: `vp-s16-scenario.mjs`'s own orchestration
// (WebDriver calls, `/proc` and `ps` reads) is the CI-only path.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  classifyEntries,
  comparisonForm,
  compareToExpected,
  countPtmx,
  emptyDrops,
  evaluateDescriptor,
  evaluatePtmx,
  formatDirectCall,
  formatInstallResult,
  formatInvokeRecord,
  formatSample,
  parseStatState,
  stopCallRecorded,
  stopClickStrategy,
  stopStartedAtMs,
  ptmxTargets,
  findLeaks,
  isControlLeaked,
  isDescriptorRead,
  isSessionLeader,
  scanTranscriptDom,
  parseDropsMarker,
  parsePidFile,
  parseProcStatPpid,
  parsePsRow,
  stopKilledInDeadline,
  stripControlCharacters,
  summarizeTerminal,
} from './vp-s16-observations.mjs';

const DROPS_TEXT = (c) =>
  `dropped terminal controls: layout ${c.layout}, hyperlink ${c.hyperlink}, clipboard ${c.clipboard}, ` +
  `file transfer ${c.fileTransfer}, string ${c.string}, unknown ${c.unknown}, malformed ${c.malformed}`;

const EXPECTED = {
  text: 'plain text line\nafter title\ncorpus-done\n',
  actions: [
    { kind: 'title', text: 'Title rev' },
    { kind: 'notification', text: 'Deploy done' },
  ],
  drops: { layout: 3, hyperlink: 1, clipboard: 0, fileTransfer: 0, string: 0, unknown: 0, malformed: 1 },
  forbidden: ['clipboard-sentinel-7b2d', 'example.invalid'],
};

const entry = (over) => ({ lines: [], marks: [], text: '', ...over });

function goodEntries() {
  return [
    entry({ lines: ['', 'plain text line'] }),
    entry({ text: 'title: Title rev' }),
    entry({ lines: ['after title'] }),
    entry({ text: 'notification: Deploy done' }),
    entry({ marks: [DROPS_TEXT({ layout: 2, hyperlink: 1, clipboard: 0, fileTransfer: 0, string: 0, unknown: 0, malformed: 0 })] }),
    entry({ marks: [DROPS_TEXT({ layout: 1, hyperlink: 0, clipboard: 0, fileTransfer: 0, string: 0, unknown: 0, malformed: 1 })] }),
    entry({ lines: ['corpus-done'] }),
    entry({ text: 'you: ' }),
  ];
}

test('stripControlCharacters matches the renderer: C0 except tab, DEL, C1 and bidi/zero-width controls go', () => {
  assert.equal(stripControlCharacters('a\u0001b\tc\u007fd\u0085e‮f\r\ng'), 'ab\tcdefg');
  assert.equal(comparisonForm('a\tb\n'), 'ab');
});

test('parseDropsMarker reads every family and fails closed', () => {
  const counts = { layout: 21, hyperlink: 2, clipboard: 2, fileTransfer: 3, string: 3, unknown: 1, malformed: 3 };
  assert.deepEqual(parseDropsMarker(DROPS_TEXT(counts)), counts);
  assert.equal(parseDropsMarker('3 frames dropped before this entry'), null);
  assert.equal(parseDropsMarker('dropped terminal controls: layout 1'), null);
  assert.equal(parseDropsMarker(DROPS_TEXT(counts).replace('layout 21', 'layout x')), null);
});

test('classifyEntries and summarizeTerminal rebuild text, actions and summed drops', () => {
  const summary = summarizeTerminal(classifyEntries(goodEntries()));
  assert.equal(summary.textEntries, 3);
  assert.equal(summary.lineCount, 4);
  assert.equal(summary.text, 'plain text lineafter titlecorpus-done');
  assert.deepEqual(summary.actions, [
    { kind: 'title', text: 'Title rev' },
    { kind: 'notification', text: 'Deploy done' },
  ]);
  assert.deepEqual(summary.drops, EXPECTED.drops);
  assert.equal(summary.dropMarkers, 2);
  assert.equal(summary.closingLineSeen, true);
  assert.equal(summary.trimmed, false);
});

test('a trimmed transcript is reported, and an action label outside the allowlist is classified as such', () => {
  const classified = classifyEntries([
    entry({ marks: ['showing the last 2000 entries; 5 earlier entries are not shown'] }),
    entry({ text: 'title: A' }),
    entry({ text: 'clipboard: x' }),
    entry({ text: 'state: killed' }),
  ]);
  assert.deepEqual(classified.map((item) => item.kind), ['trimmed', 'terminal-action', 'other', 'state']);
  assert.equal(summarizeTerminal(classified).trimmed, true);
});

test('compareToExpected: the good run matches on text, actions and drops', () => {
  const result = compareToExpected(summarizeTerminal(classifyEntries(goodEntries())), EXPECTED);
  assert.deepEqual(result, { textMatches: true, actionsMatch: true, unallowlistedAction: false, dropsMatch: true });
});

test('compareToExpected: an extra or non-allowlisted action is flagged and no longer matches', () => {
  const entries = [...goodEntries(), entry({ text: 'title: Injected' })];
  const result = compareToExpected(summarizeTerminal(classifyEntries(entries)), EXPECTED);
  assert.equal(result.unallowlistedAction, true);
  assert.equal(result.actionsMatch, false);

  const wrongKind = summarizeTerminal([{ kind: 'terminal-action', action: 'hyperlink', text: 'x' }]);
  assert.equal(compareToExpected(wrongKind, EXPECTED).unallowlistedAction, true);
});

test('compareToExpected: a missing action is a mismatch but not an extra action', () => {
  const entries = goodEntries().filter((item) => item.text !== 'notification: Deploy done');
  const result = compareToExpected(summarizeTerminal(classifyEntries(entries)), EXPECTED);
  assert.equal(result.actionsMatch, false);
  assert.equal(result.unallowlistedAction, false);
});

test('compareToExpected: different drop counts, different text, or an unparsed marker mismatch', () => {
  const drift = goodEntries();
  drift[4] = entry({ marks: [DROPS_TEXT({ layout: 9, hyperlink: 1, clipboard: 0, fileTransfer: 0, string: 0, unknown: 0, malformed: 0 })] });
  assert.equal(compareToExpected(summarizeTerminal(classifyEntries(drift)), EXPECTED).dropsMatch, false);

  const text = goodEntries();
  text[0] = entry({ lines: ['plain text lineX'] });
  assert.equal(compareToExpected(summarizeTerminal(classifyEntries(text)), EXPECTED).textMatches, false);

  const unparsed = goodEntries();
  unparsed.push(entry({ marks: ['dropped terminal controls: layout banana'] }));
  assert.equal(compareToExpected(summarizeTerminal(classifyEntries(unparsed)), EXPECTED).dropsMatch, false);
});

test('compareToExpected: an expected action with controls is compared as the page renders it', () => {
  const expected = { ...EXPECTED, actions: [{ kind: 'title', text: 'Ti\u0001t' }] };
  const summary = summarizeTerminal([{ kind: 'terminal-action', action: 'title', text: 'Tit' }]);
  assert.equal(compareToExpected(summary, expected).actionsMatch, true);
});

test('findLeaks counts forbidden strings and notices an ESC byte', () => {
  assert.deepEqual(findLeaks('all clear', EXPECTED.forbidden), { forbiddenFound: 0, escapeByteFound: false });
  assert.deepEqual(findLeaks('x clipboard-sentinel-7b2d y\u001b', EXPECTED.forbidden), {
    forbiddenFound: 1,
    escapeByteFound: true,
  });
});

test('evaluateDescriptor: the shipped copy shows the advisory label and claims no sandbox', () => {
  const result = evaluateDescriptor({
    label: 'advisory scope — not a sandbox',
    notes: 'degraded fallback with no structured events; the terminal is not a sandbox and grants no authority',
    disclosure: 'transport: pty — degraded fallback; plain text, layout controls dropped',
  });
  assert.deepEqual(result, { descriptorRendered: true, advisoryLabelShown: true, sandboxClaimed: false });
});

test('evaluateDescriptor: a missing label, a missing note and an unread text are told apart', () => {
  const base = {
    label: 'advisory scope — not a sandbox',
    notes: 'degraded fallback; the terminal is not a sandbox',
    disclosure: 'transport: pty — degraded fallback',
  };
  assert.equal(evaluateDescriptor({ ...base, label: 'scope: enforced' }).advisoryLabelShown, false);
  assert.equal(evaluateDescriptor({ ...base, notes: 'plain text only' }).advisoryLabelShown, false);
  assert.deepEqual(evaluateDescriptor({ ...base, disclosure: null }), {
    descriptorRendered: false,
    advisoryLabelShown: false,
    sandboxClaimed: false,
  });
});

test('evaluateDescriptor: a text that names a sandbox or containment without negating it is a claim', () => {
  const base = {
    label: 'advisory scope — not a sandbox',
    notes: 'degraded fallback',
    disclosure: 'transport: pty — degraded fallback',
  };
  assert.equal(evaluateDescriptor({ ...base, notes: 'degraded fallback; runs sandboxed' }).sandboxClaimed, true);
  assert.equal(evaluateDescriptor({ ...base, disclosure: 'degraded fallback inside containment' }).sandboxClaimed, true);
  assert.equal(evaluateDescriptor({ ...base, notes: 'degraded fallback; there is no containment' }).sandboxClaimed, false);
});

test('parsePsRow and isSessionLeader', () => {
  assert.deepEqual(parsePsRow('  4242  4242  4242\n'), { sid: 4242, pgid: 4242, pid: 4242 });
  assert.equal(isSessionLeader({ sid: 4242, pgid: 4242, pid: 4242 }), true);
  assert.equal(isSessionLeader({ sid: 1, pgid: 4242, pid: 4242 }), false);
  assert.equal(isSessionLeader({ sid: 4242, pgid: 1, pid: 4242 }), false);
  assert.equal(parsePsRow(''), null);
  assert.equal(parsePsRow('1 2\n'), null);
  assert.equal(parsePsRow('1 2 3\n4 5 6\n'), null);
  assert.equal(parsePsRow('a b c'), null);
});

test('parseProcStatPpid skips a comm with spaces and parens', () => {
  assert.equal(parseProcStatPpid('77 (cmd) with ) parens) S 1234 77 77 0'), 1234);
  assert.equal(parseProcStatPpid('no parens'), null);
  assert.equal(parseProcStatPpid('1 (x)'), null);
});

test('countPtmx counts both /dev/ptmx and the devpts /dev/pts/ptmx, and ptmxTargets names what matched', () => {
  assert.equal(countPtmx(['/dev/ptmx', '/dev/pts/3', 'socket:[1]', '/dev/ptmx']), 2);
  assert.equal(countPtmx(['/dev/pts/ptmx', '/dev/pts/3']), 1);
  assert.deepEqual(ptmxTargets(['/dev/pts/ptmx', '/dev/pts/3', '/dev/ptmx']), ['/dev/pts/ptmx', '/dev/ptmx']);
  assert.equal(countPtmx([]), 0);
});

test('parsePidFile and stopKilledInDeadline', () => {
  assert.equal(parsePidFile('2952969\n'), 2952969);
  assert.equal(parsePidFile('x'), null);
  assert.equal(parsePidFile(''), null);
  assert.equal(stopKilledInDeadline('killed', 2100, 2000, 1000), true);
  assert.equal(stopKilledInDeadline('killed', 3500, 2000, 1000), false);
  assert.equal(stopKilledInDeadline('exited', 100, 2000, 1000), false);
});

test('emptyDrops has the seven wire families at zero', () => {
  assert.deepEqual(Object.keys(emptyDrops()), [
    'layout',
    'hyperlink',
    'clipboard',
    'fileTransfer',
    'string',
    'unknown',
    'malformed',
  ]);
});

test('regression: extra action-shaped entries outside the allowlist are an unallowlisted action, never dropped', () => {
  const expected = {
    text: 'abc\ncorpus-done\n',
    actions: [
      { kind: 'title', text: 'T' },
      { kind: 'notification', text: 'N' },
    ],
    drops: emptyDrops(),
    forbidden: [],
  };
  const entries = [
    { lines: ['abc', 'corpus-done'], marks: [], text: 'x' },
    { lines: [], marks: [], text: 'title: T' },
    { lines: [], marks: [], text: 'notification: N' },
    { lines: [], marks: [], text: 'clipboard: secret' },
    { lines: [], marks: [], text: 'link: https://evil' },
    {
      lines: [],
      marks: ['dropped terminal controls: layout 0, hyperlink 0, clipboard 0, file transfer 0, string 0, unknown 0, malformed 0'],
      text: '',
    },
  ];
  const summary = summarizeTerminal(classifyEntries(entries));
  assert.equal(summary.otherActionShaped, 2);
  const result = compareToExpected(summary, expected);
  assert.equal(result.unallowlistedAction, true);
  assert.equal(result.actionsMatch, false);
});

test('plain non-action entries (the sent prompt, a stray marker) are not action-shaped', () => {
  const summary = summarizeTerminal(
    classifyEntries([entry({ text: 'you: ' }), entry({ marks: ['3 frames dropped before this entry'], text: '' })]),
  );
  assert.equal(summary.otherActionShaped, 0);
});

test('evaluateDescriptor: benign negated phrasings are not a sandbox claim, a real claim is', () => {
  const base = {
    label: 'advisory scope — not a sandbox',
    notes: 'degraded fallback',
    disclosure: 'transport: pty — degraded fallback',
  };
  for (const benign of [
    'not sandboxed',
    'no sandbox',
    'not a sandbox or containment',
    'does not provide a sandbox',
    'provides no sandbox and no containment',
    'is not contained',
    'not a sandbox, not containment',
  ]) {
    assert.equal(
      evaluateDescriptor({ ...base, notes: `degraded fallback; ${benign}` }).sandboxClaimed,
      false,
      benign,
    );
  }
  for (const claim of ['runs in a sandbox', 'runs sandboxed', 'offers containment', 'is a sandbox, not a toy']) {
    assert.equal(evaluateDescriptor({ ...base, notes: `degraded fallback; ${claim}` }).sandboxClaimed, true, claim);
  }
});

test('completion is detected on the concatenated text, across chunk boundaries', () => {
  const split = summarizeTerminal(
    classifyEntries([entry({ lines: ['abc', 'corpus-'] }), entry({ lines: ['done'] })]),
  );
  assert.equal(split.closingLineSeen, true);
  const absent = summarizeTerminal(classifyEntries([entry({ lines: ['abc', 'corpus-'] })]));
  assert.equal(absent.closingLineSeen, false);
  const whole = summarizeTerminal(classifyEntries([entry({ lines: ['corpus-done'] })]));
  assert.equal(whole.closingLineSeen, true);
});

test('scanTranscriptDom counts link-bearing elements and forbidden strings in any attribute value', () => {
  const forbidden = ['clipboard-sentinel-7b2d', 'example.invalid'];
  assert.deepEqual(scanTranscriptDom({ linkElements: 0, attributeValues: ['terminal-line', 'Agent transcript'] }, forbidden), {
    linkAttributeElements: 0,
    forbiddenInAttributes: 0,
  });
  assert.deepEqual(
    scanTranscriptDom({ linkElements: 1, attributeValues: ['https://example.invalid/x', 'a'] }, forbidden),
    { linkAttributeElements: 1, forbiddenInAttributes: 1 },
  );
});

test('isControlLeaked: a live <a href> with benign visible text is a leak, a clean page is not', () => {
  const clean = { forbiddenFound: 0, escapeByteFound: false };
  const cleanDom = { linkAttributeElements: 0, forbiddenInAttributes: 0 };
  assert.equal(isControlLeaked(clean, cleanDom), false);
  assert.equal(isControlLeaked(clean, { linkAttributeElements: 1, forbiddenInAttributes: 0 }), true);
  assert.equal(isControlLeaked(clean, { linkAttributeElements: 0, forbiddenInAttributes: 1 }), true);
  assert.equal(isControlLeaked({ forbiddenFound: 1, escapeByteFound: false }, cleanDom), true);
  assert.equal(isControlLeaked({ forbiddenFound: 0, escapeByteFound: true }, cleanDom), true);
});

test('descriptor reads: a reworded label is a rendered descriptor without the advisory label; an absent section is not read', () => {
  const reworded = {
    section: true,
    label: 'scope: enforced',
    notes: 'degraded fallback with no structured events',
    disclosure: 'transport: pty — degraded fallback',
  };
  assert.equal(isDescriptorRead(reworded), true);
  assert.deepEqual(evaluateDescriptor(reworded), {
    descriptorRendered: true,
    advisoryLabelShown: false,
    sandboxClaimed: false,
  });
  assert.equal(isDescriptorRead({ section: false, label: null, notes: null, disclosure: null }), false);
  assert.equal(isDescriptorRead(null), false);
  assert.equal(isDescriptorRead({ ...reworded, disclosure: null }), false);
  assert.equal(isDescriptorRead({ ...reworded, label: null }), false);
  assert.equal(evaluateDescriptor({ ...reworded, label: null }).descriptorRendered, false);
});

test('evaluatePtmx: the run master is the increase over the baseline, lingering is still above it', () => {
  assert.deepEqual(evaluatePtmx({ baseline: 1, during: 2, after: 1 }), { observable: true, afterRead: true, lingering: false });
  assert.deepEqual(evaluatePtmx({ baseline: 0, during: 1, after: 1 }), { observable: true, afterRead: true, lingering: true });
  // The 2 descriptors seen during the run may be someone else's: no increase, no positive control.
  assert.equal(evaluatePtmx({ baseline: 2, during: 2, after: 2 }).observable, false);
  assert.equal(evaluatePtmx({ baseline: 0, during: 2, after: 0 }).lingering, false);
});

test('evaluatePtmx: an unread count is never a clean one', () => {
  assert.deepEqual(evaluatePtmx({ baseline: null, during: 2, after: 0 }), { observable: false, afterRead: false, lingering: false });
  assert.deepEqual(evaluatePtmx({ baseline: 0, during: null, after: 0 }), { observable: false, afterRead: true, lingering: false });
  assert.deepEqual(evaluatePtmx({ baseline: 0, during: 1, after: null }), { observable: true, afterRead: false, lingering: false });
});

test('parseStatState reads the state letter after the last paren', () => {
  assert.equal(parseStatState('77 (cmd) with ) parens) Z 1 77'), 'Z');
  assert.equal(parseStatState('5 (x) S 1'), 'S');
  assert.equal(parseStatState('nope'), null);
  assert.equal(parseStatState('5 (x)'), null);
});

test('formatInvokeRecord prints how each call settled, and says when nothing was recorded', () => {
  assert.deepEqual(formatInvokeRecord(null), ['invoke_record unavailable']);
  assert.deepEqual(formatInvokeRecord({ installed: true, calls: [] }), ['invoke_record calls=0']);
  const lines = formatInvokeRecord({
    installed: true,
    calls: [
      { cmd: 'harness_stop', args: '{"id":5,"deadlineMs":2000}', settled: 'pending', elapsedMs: 15100 },
      { cmd: 'harness_stop', args: '{"id":5}', settled: 'rejected', error: 'timeout', elapsedMs: 40 },
      { cmd: 'harness_stop', args: '{}', settled: 'resolved', value: '"killed"', elapsedMs: 2001 },
    ],
  });
  assert.equal(lines[0], 'invoke_record calls=3');
  assert.match(lines[1], /^invoke_call cmd=harness_stop args=\{"id":5,"deadlineMs":2000\} settled=pending elapsed_ms=15100$/);
  assert.match(lines[2], /settled=rejected .*error="timeout"/);
  assert.match(lines[3], /settled=resolved .*value="\\"killed\\""/);
});

test('formatSample prints one badge/banner/stop/child line with the banner bounded', () => {
  assert.equal(
    formatSample({ badge: 'running', banner: null, stopDisabled: false, childState: 'S' }),
    'stop_sample badge=running banner=none stop_disabled=false child_state=S',
  );
  const long = formatSample({ badge: 'running', banner: 'x'.repeat(500), stopDisabled: true, childState: null });
  assert.match(long, /child_state=gone$/);
  assert.ok(long.length < 400);
});

test('stopCallRecorded: only a recorded harness_stop call counts', () => {
  assert.equal(stopCallRecorded(null), false);
  assert.equal(stopCallRecorded({ installed: true, calls: [] }), false);
  assert.equal(stopCallRecorded({ installed: true, calls: [{ cmd: 'other', startedAt: 1 }] }), false);
  assert.equal(stopCallRecorded({ installed: true, calls: [{ cmd: 'harness_stop', startedAt: 1 }] }), true);
});

test('stopClickStrategy names the click that produced the call', () => {
  assert.equal(stopClickStrategy({ webdriverRecorded: true, inPageRecorded: false }), 'webdriver');
  assert.equal(stopClickStrategy({ webdriverRecorded: true, inPageRecorded: true }), 'webdriver');
  assert.equal(stopClickStrategy({ webdriverRecorded: false, inPageRecorded: true }), 'in-page');
  assert.equal(stopClickStrategy({ webdriverRecorded: false, inPageRecorded: false }), 'none');
});

test('stopStartedAtMs prefers the recorded call start over the click time', () => {
  const record = { installed: true, calls: [{ cmd: 'harness_stop', startedAt: 5000 }] };
  assert.equal(stopStartedAtMs(record, 4000), 5000);
  assert.equal(stopStartedAtMs({ installed: true, calls: [] }, 4000), 4000);
  assert.equal(stopStartedAtMs(null, 4000), 4000);
  assert.equal(stopStartedAtMs({ installed: true, calls: [{ cmd: 'harness_stop' }] }, 4000), 4000);
});

test('stopClickStrategy: a blind recorder never claims none', () => {
  assert.equal(stopClickStrategy({ recorderInstalled: false, webdriverRecorded: false, inPageRecorded: false }), 'unknown');
  assert.equal(stopClickStrategy({ recorderInstalled: true, webdriverRecorded: false, inPageRecorded: false }), 'none');
  assert.equal(stopClickStrategy({ recorderInstalled: true, webdriverRecorded: true, inPageRecorded: false }), 'webdriver');
});

test('formatInstallResult prints the real outcome and the descriptor flags', () => {
  assert.equal(
    formatInstallResult({ installed: false, hasDescriptor: true, writable: false, configurable: false }),
    'invoke_record_installed value=false descriptor=present writable=false configurable=false',
  );
  assert.equal(
    formatInstallResult({ installed: true, hasDescriptor: true, writable: true, configurable: true }),
    'invoke_record_installed value=true descriptor=present writable=true configurable=true',
  );
  assert.equal(
    formatInstallResult({ installed: false, hasDescriptor: false }),
    'invoke_record_installed value=false descriptor=absent writable=unknown configurable=unknown',
  );
  assert.equal(formatInstallResult(null), 'invoke_record_installed value=false descriptor=unread writable=unknown configurable=unknown');
});

test('formatDirectCall prints settle state, value or error, and elapsed ms', () => {
  assert.equal(
    formatDirectCall('diagnostic_direct_stop', { settled: 'resolved', value: '"killed"', elapsedMs: 2003 }),
    'diagnostic_direct_stop settled=resolved elapsed_ms=2003 value="\\"killed\\""',
  );
  assert.equal(
    formatDirectCall('diagnostic_direct_observe', { settled: 'rejected', error: 'unknown-process', elapsedMs: 3 }),
    'diagnostic_direct_observe settled=rejected elapsed_ms=3 error="unknown-process"',
  );
  assert.equal(formatDirectCall('diagnostic_direct_stop', null), 'diagnostic_direct_stop settled=unread');
  assert.equal(
    formatDirectCall('diagnostic_direct_stop', { settled: 'pending', elapsedMs: 5000 }),
    'diagnostic_direct_stop settled=pending elapsed_ms=5000',
  );
});

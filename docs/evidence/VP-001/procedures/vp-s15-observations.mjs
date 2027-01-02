// Pure judges for the VP-S15 procedure (desktop-stack-verification-plan.md,
// catalog row VP-S15: "Drive high-rate stdout/stderr, kill/restart the
// renderer, inject malformed events, cancel mid-run" / "Bounded queues;
// degraded-with-replay rather than a silent gap; cancellation observed").
//
// The scenario (`vp-s15-scenario.mjs`) reads the packaged app's page with
// the page scripts below and the fixture's own account from disk; these
// functions turn each reading into facts, and `buildFacts` folds them into
// the fields of `StreamRecoveryObservations`
// (`tools/evidence-validator/src/derive.rs`), where `derive_stream_recovery`
// alone decides a result. Nothing here decides one. The transcript itself,
// its readings and its accounting place by place, are in
// `vp-s15-transcript.mjs`, re-exported here.
//
// A reading that is missing, malformed, stale (another page, another read
// token) or interrupted leaves a fact unproven; a contradiction needs two
// independent fresh readings that show it at the same place.

import { stripControlCharacters } from './vp-s2-observations.mjs';
import { MAX_KEPT, MAX_SHOWN, account, classifyItem, confirmSightings, isCount, isPlainObject, isString, NONCE_RE, sameJson, wholeRun } from './vp-s15-transcript.mjs';

export { MAX_KEPT, MAX_SHOWN, account, classifyItem, confirmSightings, parseReading, parseRecord, parseTextReading, wholeRun } from './vp-s15-transcript.mjs';

/** The shell's line assembler cap (`LINE_ASSEMBLER_CAP_BYTES`). */
export const LINE_CAP_BYTES = 64 * 1024;
/** The fixture's account, beside its mode file. */
export const STATUS_FILE = 'vp-s15-status.json';

const sortKeys = (value) => (Array.isArray(value) ? value.map(sortKeys) : isPlainObject(value) ? Object.fromEntries(Object.keys(value).sort().map((key) => [key, sortKeys(value[key])])) : value);

/** The prompt of one leg's launch: it carries the launch's nonce, which the fixture writes into every line. */
export function promptFor(leg, nonce) {
  return `VP-S15 ${leg}: run=${nonce}`;
}

// -- The fixture: its manifests and its account. --

const MALFORMED_PLAN = [
  { kind: 'message', n: 0 },
  { kind: 'bad', label: 'not-json' },
  { kind: 'message', n: 1 },
  { kind: 'bad', label: 'cut-json' },
  { kind: 'message', n: 2 },
  { kind: 'bad', label: 'wrong-type' },
  { kind: 'message', n: 3 },
  { kind: 'bad', label: 'over-long' },
  { kind: 'message', n: 4 },
  { kind: 'bad', label: 'not-utf8' },
  { kind: 'message', n: 5 },
];
const OVER_LONG_BYTES = 70_000;
const COMMON = { files: [], status: STATUS_FILE, nonce: 'run=<uuid> in the prompt' };

/** What each mode's `--manifest` must say (tools/vp-outbox-agent/src/s15.rs). */
export const EXPECTED_MANIFESTS = Object.freeze({
  's15-flood': { mode: 's15-flood', ...COMMON, stdout: { lines: 18_000, text: 'vp-s15 run={nonce} out={n}' }, stderr: { lines: 3_600, text: 'vp-s15 run={nonce} err={n}' }, bursts: 6, pauseMs: 250 },
  's15-malformed': { mode: 's15-malformed', ...COMMON, stdout: MALFORMED_PLAN, stderr: [], overLongBytes: OVER_LONG_BYTES },
  's15-steady': { mode: 's15-steady', ...COMMON, stdout: { text: 'vp-s15 run={nonce} out={n}', intervalMs: 50, maxLines: 12_000 }, stderr: { lines: 0 } },
});

/** Whether `text` is exactly the manifest `mode` must print. */
export function manifestMatches(mode, text) {
  if (!Object.hasOwn(EXPECTED_MANIFESTS, mode) || !isString(text)) return false;
  try {
    return sameJson(sortKeys(JSON.parse(text)), sortKeys(EXPECTED_MANIFESTS[mode]));
  } catch {
    return false;
  }
}

const STATUS_KEYS = ['done', 'mode', 'nonce', 'pending', 'pid', 'starttime', 'stderr', 'stdout'];

/**
 * The fixture's account (`vp-s15-status.json`) for the launch of `mode`
 * whose prompt carried `nonce`: `{ pid, starttime, stdout, stderr,
 * pending, done }`, or `null` for any other text (another launch's account
 * included).
 */
export function parseStatus(text, { mode, nonce }) {
  let value;
  try {
    value = JSON.parse(text);
  } catch {
    return null;
  }
  if (!isPlainObject(value) || !sameJson(Object.keys(value).sort(), STATUS_KEYS)) return null;
  if (value.mode !== mode || value.nonce !== nonce || !NONCE_RE.test(nonce)) return null;
  if (!Number.isSafeInteger(value.pid) || value.pid <= 0) return null;
  if (!(value.starttime === null || (isString(value.starttime) && /^[0-9]{1,20}$/u.test(value.starttime)))) return null;
  if (!isCount(value.stdout) || !isCount(value.stderr) || typeof value.pending !== 'boolean' || typeof value.done !== 'boolean') return null;
  return { pid: value.pid, starttime: value.starttime, stdout: value.stdout, stderr: value.stderr, pending: value.pending, done: value.done };
}


// -- Processes, as `/proc` shows them. --

/** `/proc/<pid>/stat` as `{ comm, state, ppid, starttime }`, or `null`. */
export function parseProcStat(text) {
  if (!isString(text)) return null;
  const open = text.indexOf('(');
  const close = text.lastIndexOf(')');
  if (open < 1 || close < open) return null;
  const fields = text.slice(close + 2).trim().split(' ');
  const ppid = Number(fields[1]);
  const starttime = fields[19];
  if (!/^[A-Za-z]$/u.test(fields[0] ?? '') || !Number.isSafeInteger(ppid) || ppid < 0 || !/^[0-9]{1,20}$/u.test(starttime ?? '')) return null;
  return { comm: text.slice(open + 1, close), state: fields[0], ppid, starttime };
}

/**
 * Whether the process the account names is gone, from a read of its
 * `/proc/<pid>/stat`: `null` means no such process (the read failed with
 * ENOENT or ESRCH), `undefined` a read that failed otherwise. `gone` when
 * there is no such process, or it is a zombie, or another start time holds
 * the pid; `alive` when it runs with its start time; `unread` otherwise (a
 * failed read, a stat of another shape, or no start time to tell a reused
 * pid).
 */
export function pidState(statText, starttime) {
  if (statText === null) return 'gone';
  const stat = parseProcStat(statText);
  if (stat === null) return 'unread';
  if (starttime === null || starttime === undefined) return 'unread';
  if (stat.starttime !== starttime) return 'gone';
  return stat.state === 'Z' || stat.state === 'X' ? 'gone' : 'alive';
}

/** The comm names, as the kernel truncates them to 15 bytes. */
export const COMMS = Object.freeze({ wrapper: 'tauri-driver', driver: 'WebKitWebDriver', app: 'omnifrons-shell', web: 'WebKitWebProces' });

/** Whether `pid` has `ancestor` above it in `byPid`, within 64 steps. */
function descends(byPid, pid, ancestor) {
  let current = byPid.get(pid);
  for (let step = 0; current !== undefined && step < 64; step += 1) {
    if (current.ppid === ancestor) return true;
    current = byPid.get(current.ppid);
  }
  return false;
}

/** The pids above `pid` in `byPid`, nearest first, within 64 steps. */
function ancestorsOf(byPid, pid) {
  const found = [];
  let current = byPid.get(pid);
  for (let step = 0; current !== undefined && step < 64; step += 1) {
    found.push(current.ppid);
    current = byPid.get(current.ppid);
  }
  return found;
}

/**
 * The app under test, from a process table (`[{ pid, ppid, comm,
 * starttime }]`), tied to this session: the one `tauri-driver` started by
 * the nearest ancestor of this scenario (`self`, its own pid) that started
 * one (the wrapper with-webdriver.sh starts the driver and then this
 * procedure; init never counts), the one
 * `WebKitWebDriver` below it, and the one app below that. `{ status: 'one',
 * app }`, or another status and no app.
 */
export function findApp(rows, { self, comms = COMMS } = {}) {
  if (!Array.isArray(rows)) return { status: 'unread' };
  if (!Number.isSafeInteger(self)) return { status: 'unbound' };
  const byPid = new Map(rows.map((row) => [row.pid, row]));
  // The nearest of this scenario's own ancestors (init aside) that started
  // a driver: with-webdriver.sh, which starts it and then this procedure.
  const owner = ancestorsOf(byPid, self).find((pid) => pid > 1 && rows.some((row) => row.comm === comms.wrapper && row.ppid === pid));
  const wrappers = owner === undefined ? [] : rows.filter((row) => row.comm === comms.wrapper && row.ppid === owner);
  if (wrappers.length !== 1) return { status: wrappers.length === 0 ? 'no-driver' : 'many-drivers' };
  const drivers = rows.filter((row) => row.comm === comms.driver && descends(byPid, row.pid, wrappers[0].pid));
  if (drivers.length !== 1) return { status: drivers.length === 0 ? 'no-driver' : 'many-drivers' };
  const apps = rows.filter((row) => row.comm === comms.app && descends(byPid, row.pid, drivers[0].pid));
  if (apps.length !== 1) return { status: apps.length === 0 ? 'no-app' : 'many-apps' };
  return { status: 'one', app: { pid: apps[0].pid, starttime: apps[0].starttime } };
}

/** A window's size from `xwininfo`: exactly one `Width:` and one `Height:` line, or `null`. */
export function parseGeometry(text) {
  if (!isString(text)) return null;
  const lines = text.replace(/\r\n?/gu, '\n').split('\n');
  const one = (name) => {
    const found = lines.map((line) => new RegExp(`^\\s*${name}: ([0-9]{1,6})$`, 'u').exec(line)).filter((match) => match !== null);
    return found.length === 1 ? Number(found[0][1]) : null;
  };
  const [width, height] = [one('Width'), one('Height')];
  return width === null || height === null ? null : { width, height };
}

/**
 * The web process to kill, from a process table: the app under test
 * (`findApp`, tied to this session) and exactly one web process (by
 * `comms.web`) below it. `{ status: 'one', app, target }`, or another
 * status and no target.
 */
export function findKillTarget(rows, options = {}) {
  const found = findApp(rows, options);
  if (found.status !== 'one') return { status: found.status };
  const comms = options.comms ?? COMMS;
  const byPid = new Map(rows.map((row) => [row.pid, row]));
  const webs = rows.filter((row) => row.comm === comms.web && descends(byPid, row.pid, found.app.pid));
  if (webs.length !== 1) return { status: webs.length === 0 ? 'no-web-process' : 'many-web-processes', app: found.app };
  return { status: 'one', app: found.app, target: { pid: webs[0].pid, starttime: webs[0].starttime } };
}

/** Whether `rows`, read again right before the kill, still show `found`'s target, same start time and name, below the same app. */
export function targetStillHolds(rows, found, options = {}) {
  if (found?.status !== 'one' || !Array.isArray(rows)) return false;
  const again = findKillTarget(rows, options);
  return again.status === 'one' && sameJson(again.app, found.app) && sameJson(again.target, found.target);
}

// -- Page scripts, run in the packaged webview through WebDriver's execute. --

/** The most list items the record keeps; past it the record overflows, and is unread. */
export const MAX_RECORD = 60_000;

/**
 * Marks this page with the leg's nonce and a page token of its own (a
 * reload or a new web process loses it), and starts the record: a
 * MutationObserver on the one transcript list keeps, in order, every list
 * item added to it, read as READ_SCRIPT reads one, and the steps in the
 * order made (`parseRecord`): items added, items removed (by their places
 * among the added), each change of the trimmed line's text with its text
 * before, and any other change in the list. The record sees what the page
 * put in its document, not what it painted. Arguments: the nonce, the page
 * token, the record's bound.
 */
export const ARM_SCRIPT = `
  const lists = document.querySelectorAll('ul[aria-label="Agent transcript"]');
  const record = { added: [], ops: [], replaced: lists.length !== 1, overflow: false };
  const places = new WeakMap();
  const readItem = (node) => ({ a: node.attributes.length, p: Array.from(node.childNodes).map((child) => child.nodeType === 3 ? ['#text', child.nodeValue] : child.nodeType === 1 ? [child.localName, child.textContent, child.childElementCount, child.attributes.length] : ['#node-' + child.nodeType, '', 0, 0]) });
  if (window.__vpS15 && window.__vpS15.observer) { window.__vpS15.observer.disconnect(); }
  let observer = null;
  let handle = () => {};
  if (lists.length === 1) {
    const list = lists[0];
    const last = () => record.ops[record.ops.length - 1];
    const add = (node) => {
      if (record.added.length >= arguments[2]) { record.overflow = true; return; }
      places.set(node, record.added.length);
      record.added.push(readItem(node));
      if (last() && last()[0] === 'A') { last()[1] += 1; } else { record.ops.push(['A', 1]); }
    };
    for (const node of Array.from(list.children)) { add(node); }
    handle = (mutations) => {
      for (const mutation of mutations) {
        if (mutation.target === list && mutation.type === 'childList') {
          for (const node of Array.from(mutation.removedNodes)) {
            if (node.nodeType !== 1) { continue; }
            const at = places.has(node) ? places.get(node) : -1;
            if (last() && last()[0] === 'R') { last()[1].push(at); } else { record.ops.push(['R', [at]]); }
          }
          for (const node of Array.from(mutation.addedNodes)) { if (node.nodeType === 1) { add(node); } }
        } else if (mutation.type === 'characterData' && mutation.target.parentNode && mutation.target.parentNode.parentNode === list.firstElementChild && mutation.target.parentNode.localName === 'mark') {
          record.ops.push(['C', mutation.oldValue === null ? '' : mutation.oldValue]);
        } else {
          record.ops.push(['X']);
        }
      }
    };
    observer = new MutationObserver(handle);
    observer.observe(list, { childList: true, subtree: true, characterData: true, characterDataOldValue: true });
    const watch = new MutationObserver(() => { if (!list.isConnected || document.querySelectorAll('ul[aria-label="Agent transcript"]').length !== 1) { record.replaced = true; } });
    watch.observe(document.body, { childList: true, subtree: true });
  }
  window.__vpS15 = { nonce: arguments[0], page: arguments[1], record, observer, handle };
  return { nonce: window.__vpS15.nonce, page: window.__vpS15.page, timeOrigin: performance.timeOrigin, recording: lists.length === 1 };
`;

/** The record the arm script keeps on this page, with the page token, or `null` before it ran. */
export const RECORD_SCRIPT = `
  const state = window.__vpS15 || null;
  if (!state || !state.record) { return null; }
  if (state.observer && state.handle) { state.handle(state.observer.takeRecords()); }
  return { page: state.page, record: state.record };
`;

const CONTROLS_SOURCE = `
  const section = document.querySelector('section[aria-label="Agent"]');
  const named = (name) => {
    const found = section ? Array.from(section.querySelectorAll('button')).filter((button) => button.textContent.trim() === name) : [];
    return found.length === 1 ? found[0] : null;
  };
  const badges = section ? Array.from(section.querySelectorAll('p')).filter((p) => p.childNodes.length === 2 && p.firstChild.nodeType === 3 && p.firstChild.nodeValue === 'State: ' && p.lastChild.nodeType === 1 && p.lastChild.localName === 'strong') : [];
  const lists = document.querySelectorAll('ul[aria-label="Agent transcript"]');
  const state = window.__vpS15 || null;
`;

/**
 * The whole transcript and the controls, in one call, for the read token
 * it is given (`arguments[0]`, returned as `token`, so an old answer is
 * told from a fresh one): `{ complete, token, page, nonce, timeOrigin,
 * start, stop, badge, lists, list }`. `start`/`stop` are whether the one
 * Start/Stop button of the Agent section is enabled (`null` with none or
 * more than one); `badge` the text after "State: "; `list` the one
 * transcript list's attributes, the nodes in it that are not list items,
 * and each item as its attribute count and its children, each a text
 * (`['#text', value]`) or an element (`[name, text, child elements,
 * attributes]`). What is in the document, not what is painted: an element
 * hidden by style is read all the same.
 */
export const READ_SCRIPT = `
  ${CONTROLS_SOURCE}
  let list = null;
  if (lists.length === 1) {
    const stray = [];
    const items = [];
    for (const node of Array.from(lists[0].childNodes)) {
      if (node.nodeType !== 1 || node.localName !== 'li') { stray.push(node.nodeType === 1 ? node.localName : '#node-' + node.nodeType); continue; }
      items.push({ a: node.attributes.length, p: Array.from(node.childNodes).map((child) => child.nodeType === 3 ? ['#text', child.nodeValue] : child.nodeType === 1 ? [child.localName, child.textContent, child.childElementCount, child.attributes.length] : ['#node-' + child.nodeType, '', 0, 0]) });
    }
    list = { attrs: Array.from(lists[0].attributes).map((a) => [a.name, a.value]), stray, items };
  }
  return { complete: true, token: arguments[0], page: state ? state.page : null, nonce: state ? state.nonce : null, timeOrigin: performance.timeOrigin, start: named('Start') ? !named('Start').disabled : null, stop: named('Stop') ? !named('Stop').disabled : null, badge: badges.length === 1 ? badges[0].lastChild.textContent : null, lists: lists.length, list };
`;

/**
 * A light reading for the waits only, never judged: the page token, the
 * controls, the item count, the last item's text, the terminal text when
 * the last item ends with a `state: ` line (a degraded marker may precede
 * it), and whether a recovery line is there.
 */
export const PROGRESS_SCRIPT = `
  ${CONTROLS_SOURCE}
  const items = lists.length === 1 ? Array.from(lists[0].children) : [];
  const lastItem = items.length > 0 ? items[items.length - 1] : null;
  const last = lastItem ? lastItem.textContent : null;
  const lastSpan = lastItem ? lastItem.lastElementChild : null;
  const terminal = lastSpan && lastSpan.localName === 'span' && lastSpan.textContent.startsWith('state: ') ? lastSpan.textContent : null;
  return { page: state ? state.page : null, start: named('Start') ? !named('Start').disabled : null, stop: named('Stop') ? !named('Stop').disabled : null, badge: badges.length === 1 ? badges[0].lastChild.textContent : null, items: items.length, last, terminal, recovery: items.some((item) => item.firstElementChild && item.firstElementChild.localName === 'mark' && item.firstElementChild.textContent.startsWith('Omnifrons recovered ')) };
`;

/**
 * Whether a progress reading shows a run's end: Stop disabled, a badge that
 * is neither missing nor `running`, and a terminal entry last. Start is not
 * asked for: after a reload the panel has no approval chosen, so Start
 * stays disabled at the end of a recovered run.
 */
export function progressEnded(progress) {
  return isPlainObject(progress) && progress.stop === false && isString(progress.badge) && progress.badge !== 'running' && isString(progress.terminal) && progress.terminal === `state: ${progress.badge}`;
}

/**
 * The one Stop button of the Agent section, measured before a kill so a
 * real click can reach it when WebDriver no longer can: its centre in
 * document coordinates, the viewport's size and scroll, and the pixel
 * ratio; `null` with none or more than one.
 */
export const STOP_RECT_SCRIPT = `
  ${CONTROLS_SOURCE}
  const stop = named('Stop');
  if (!stop) { return null; }
  const rect = stop.getBoundingClientRect();
  return { x: rect.left + rect.width / 2 + window.scrollX, y: rect.top + rect.height / 2 + window.scrollY, width: window.innerWidth, height: window.innerHeight, scrollX: window.scrollX, scrollY: window.scrollY, ratio: window.devicePixelRatio };
`;

/**
 * Where a real click on Stop lands after a reload (the page then at the
 * top): window coordinates in device pixels, or `null` when the
 * measurement has another shape or the button lies outside the viewport.
 */
export function stopClickPoint(rect) {
  if (!isPlainObject(rect)) return null;
  const numbers = ['x', 'y', 'width', 'height', 'scrollX', 'scrollY', 'ratio'].map((key) => rect[key]);
  if (!numbers.every((value) => typeof value === 'number' && Number.isFinite(value)) || rect.ratio <= 0) return null;
  if (rect.x < 0 || rect.y < 0 || rect.x >= rect.width || rect.y >= rect.height) return null;
  return { x: Math.round(rect.x * rect.ratio), y: Math.round(rect.y * rect.ratio) };
}

/** Clicks the one enabled Agent-section button named `arguments[0]`: 'clicked', 'none' or 'disabled'. */
export const CLICK_SCRIPT = `
  ${CONTROLS_SOURCE}
  const button = named(arguments[0]);
  if (!button) { return 'none'; }
  if (button.disabled) { return 'disabled'; }
  button.scrollIntoView({ block: 'center' });
  button.click();
  return 'clicked';
`;

// -- The legs. --

/** The terminal token of a run that ended by itself. */
const EXITED = 'exited (code 0)';
/**
 * The terminal tokens a stop of the fixture can end with (AgentPanel.tsx
 * `formatTerminalToken` over the supervisor's stop): a death on the stop's
 * SIGTERM is an exit with no code; `killed` when the stop had to escalate.
 */
export const STOP_TOKENS = Object.freeze(['exited (code unreported)', 'killed']);

/** Whether a read transcript's one terminal entry is its last frame and its token is one of `tokens`. */
function endedWith(accounting, tokens) {
  return accounting.read && accounting.ended && accounting.terminals.length === 1 && tokens.includes(accounting.terminals[0]);
}

/** Whether a reading is fresh for `page`: read, of that page (when one is named), with its own read token. */
const fresh = (reading, page = undefined) => isPlainObject(reading) && Array.isArray(reading.items) && isString(reading.token) && reading.token !== '' && (page === undefined || reading.page === page);

/** Whether readings are fresh for `page` and each its own (no read token twice). */
function independent(readings, page = undefined) {
  return readings.every((reading) => fresh(reading, page)) && new Set(readings.map((reading) => reading.token)).size === readings.length;
}

/** Whether two last readings, fresh and independent, show the same transcript and controls. */
function agree(a, b, page = undefined) {
  return independent([a, b], page) && sameJson([a.items, a.badge, a.stop], [b.items, b.badge, b.stop]);
}

/** The accounting of the fresh readings only, in order; an old or foreign-page reading takes no part. */
const freshAccounts = (readings, opts, page = undefined) => readings.filter((reading) => fresh(reading, page)).map((reading) => account(reading, opts));

/** Whether a reading shows more entries than the bound (the trimmed line aside), or a recovery of more than the kept run can hold. */
function exceedsBound(reading) {
  if (!fresh(reading)) return false;
  const entries = reading.items.map(classifyItem);
  const shown = entries.filter((entry) => entry.kind !== 'trimmed').length;
  const recovered = entries.find((entry) => entry.kind === 'recovery');
  return shown > MAX_SHOWN || (recovered !== undefined && recovered.replayed > MAX_KEPT);
}

/** Exceeded in two independent fresh readings. */
const exceededTwice = (readings) => readings.filter((reading) => fresh(reading) && exceedsBound(reading)).length >= 2 && independent(readings.filter(exceedsBound));

/**
 * Whether a recovery line can be what the product replayed: at least one
 * entry and at most the kept run's 2,000; no more than the frames shown
 * before it (the replayed ones, and any live frame that came first); with
 * nothing evicted, the run's opening frame first. For a run that had
 * ended, exactly the frames before it, shown or trimmed after the prompt.
 */
function replayPossible(accounting, { ended = false } = {}) {
  if (!accounting.read || !accounting.recovered) return false;
  const { replayed, evictedFrames } = accounting.recovery;
  if (replayed < 1 || replayed > MAX_KEPT) return false;
  const trimmedFrames = Math.max(accounting.trimmed - 1, 0);
  if (ended ? replayed !== accounting.beforeRecovery + trimmedFrames : replayed > accounting.beforeRecovery + trimmedFrames) return false;
  return evictedFrames > 0 || accounting.trimmed > 0 || accounting.openingShown;
}

/** Whether the frames one reading shows are the first frames another shows, the same run drawn again. */
function isPrefix(earlier, later) {
  return earlier.read && later.read && !earlier.hidden && !later.hidden && earlier.frames.length <= later.frames.length && sameJson(earlier.frames, later.frames.slice(0, earlier.frames.length));
}

/** What the malformed leg shows for each line: a message's text, or a line not understood, as its raw text. */
export function expectedMalformed(nonce) {
  const head = `{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"vp-s15 run=${nonce} bad=over-long `;
  const overLong = `${head}${'x'.repeat(OVER_LONG_BYTES - head.length - 5)}"}]}}`;
  const raw = {
    'not-json': `vp-s15 run=${nonce} bad=not-json <not json>`,
    'cut-json': `{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"vp-s15 run=${nonce} bad=cut-json`,
    // The block the shell could not read, written back with its keys sorted.
    'wrong-type': `{"text":42,"type":"text","vp-s15":"run=${nonce} bad=wrong-type"}`,
    'over-long': overLong.slice(0, LINE_CAP_BYTES),
    'not-utf8': `vp-s15 run=${nonce} bad=not-utf8 \ufffd\ufffd end`,
  };
  return MALFORMED_PLAN.map((line) => (line.kind === 'message' ? { kind: 'message', n: line.n } : { kind: 'bad', label: line.label, text: stripControlCharacters(raw[line.label]), truncated: line.label === 'over-long' }));
}

/** One reading of the malformed leg, judged alone. */
function malformedOf(reading, { prompt, nonce, status }) {
  const accounting = account(reading, { prompt, nonce });
  const none = { read: false, eachShown: false, lost: false, misshown: false, repeated: false, reordered: false, foreign: accounting.read && accounting.foreign };
  if (!accounting.read || accounting.trimmed > 0 || accounting.recovered || accounting.drops > 0) return none;
  if (!endedWith(accounting, [EXITED])) return none;
  if (status === null || status === undefined || !status.done || status.stdout !== MALFORMED_PLAN.length || status.stderr !== 0) return none;
  const entries = reading.items.map(classifyItem).slice(1);
  const ours = entries.filter((entry) => entry.kind === 'numbered' || entry.kind === 'text');
  const expected = expectedMalformed(nonce);
  const finds = expected.map((line) => {
    if (line.kind === 'message') return entries.map((entry, index) => (entry.kind === 'numbered' && entry.stream === 'out' && entry.nonce === nonce && entry.n === line.n ? index : -1)).filter((index) => index >= 0);
    const token = `run=${nonce} bad=${line.label}`;
    return entries.map((entry, index) => ((entry.kind === 'text' || entry.kind === 'shell') && entry.text.includes(token) ? index : -1)).filter((index) => index >= 0);
  });
  const lost = finds.some((found) => found.length === 0);
  const repeated = finds.some((found) => found.length > 1);
  const misshown = expected.some((line, at) => line.kind === 'bad' && finds[at].length === 1 && !(entries[finds[at][0]].kind === 'text' && entries[finds[at][0]].text === line.text && entries[finds[at][0]].truncated === line.truncated));
  const order = finds.map((found) => found[0]);
  const reordered = !lost && !repeated && order.some((index, at) => at > 0 && index < order[at - 1]);
  const eachShown = ours.length === expected.length && ours.every((entry, at) => (expected[at].kind === 'message' ? entry.kind === 'numbered' && entry.stream === 'out' && entry.nonce === nonce && entry.n === expected[at].n : entry.kind === 'text' && entry.text === expected[at].text && entry.truncated === expected[at].truncated));
  return { ...none, read: true, eachShown: eachShown && !lost && !repeated && !misshown && !reordered, lost, misshown, repeated, reordered };
}

/**
 * The malformed leg: two last readings of its page (`finals`), taken after
 * the run ended, and the fixture's account. Each is judged alone (the
 * prompt first, `exited (code 0)` last, no marker, the account done with
 * its eleven lines; every line looked for, a message by its number and a
 * line not understood by its label with this nonce). `read` and
 * `eachShown` when both agree and each shows it; a finding (`lost`,
 * `misshown`, `repeated`, `reordered`, `foreign`) when both show it.
 */
export function judgeMalformed({ finals, prompt, nonce, status, page }) {
  const [a, b] = Array.isArray(finals) && finals.length === 2 ? finals : [null, null];
  const ok = independent([a, b], page);
  const one = ok ? malformedOf(a, { prompt, nonce, status }) : malformedOf(null, { prompt, nonce, status });
  const two = ok ? malformedOf(b, { prompt, nonce, status }) : one;
  const both = (key) => ok && one[key] === true && two[key] === true;
  return { read: both('read') && agree(a, b, page), eachShown: both('eachShown') && agree(a, b, page), lost: both('lost'), misshown: both('misshown'), repeated: both('repeated'), reordered: both('reordered'), foreign: both('foreign') };
}

/**
 * The flood leg: two last readings of its page (`finals`), after the run
 * ended by itself, the record of every entry the page drew (`record`), and
 * the fixture's account, which must say it wrote what the manifest names.
 * `read` when both readings agree and end with `exited (code 0)`.
 * `accounted` only from the whole run (`wholeRun`): every jump between
 * drawn entries explained in its own place, the entries an update trimmed
 * before drawing them accounted for by number at that update's edge, each
 * update of the trimmed line closed, and the whole closed; a record that
 * cannot stand for the run leaves the flood unproven. `byNumber`: how many
 * entries (and their drops) were accounted for by number, in how many
 * stretches. `bounded` when something was trimmed and exactly
 * 2,000 entries are shown; `dropsReported` when any marker or the trimmed
 * line reports a drop; `exceeded` in both readings. Contradictions: those
 * both readings confirm (`confirmSightings`).
 */
export function judgeFlood({ finals, record, prompt, nonce, status, page }) {
  const manifest = EXPECTED_MANIFESTS['s15-flood'];
  const complete = status !== null && status !== undefined && status.done && status.stdout === manifest.stdout.lines && status.stderr === manifest.stderr.lines;
  const written = complete ? { out: status.stdout, err: status.stderr } : null;
  const [a, b] = Array.isArray(finals) && finals.length === 2 ? finals : [null, null];
  const accounts = freshAccounts([a, b], { prompt, nonce, written }, page);
  const confirmed = confirmSightings(accounts);
  const exceeded = exceededTwice([a, b]);
  const base = { read: false, accounted: false, bounded: false, dropsReported: false, exceeded, foreign: confirmed.foreign, gap: confirmed.gap, repeated: confirmed.repeated, reordered: confirmed.reordered, whole: null, byNumber: null };
  if (!agree(a, b, page) || written === null) return base;
  const accA = accounts[0];
  if (!endedWith(accA, [EXITED]) || accA.recovered) return base;
  const whole = wholeRun(record, a);
  const accWhole = whole === null ? null : account(whole, { prompt, nonce, written });
  return {
    ...base,
    read: true,
    accounted: accWhole !== null && accWhole.accounted,
    bounded: accA.trimmed > 0 && accA.shown === MAX_SHOWN,
    dropsReported: accA.drops + accA.trimmedDrops > 0,
    whole: accWhole !== null && accWhole.accounted ? accWhole : null,
    byNumber: accWhole !== null && accWhole.read ? accWhole.undrawn : null,
    equation: accA.equation,
  };
}

/**
 * The ended flood run, recovered after a reload: two readings of the new
 * page (`page`, the token armed on it after the reload), and the flood
 * leg's last reading before the reload (`before`, of `beforePage`). The
 * recovery line's count is possible; every jump among the entries shown is
 * explained in its own place; the frames shown are the ones the page
 * showed before the reload wherever both show them (both end with the
 * run's end); and the evicted frames and drops, with what the trimmed line
 * counts, close the total exactly against what was written
 * (`closedByNumber`). What was evicted cannot be placed: it is accounted
 * for by number only (`byNumber`).
 */
export function judgeFloodRecovered({ readings, before, beforePage, prompt, nonce, status, page }) {
  const manifest = EXPECTED_MANIFESTS['s15-flood'];
  const complete = status !== null && status !== undefined && status.done && status.stdout === manifest.stdout.lines && status.stderr === manifest.stderr.lines;
  const written = complete ? { out: status.stdout, err: status.stderr } : null;
  const [a, b] = Array.isArray(readings) && readings.length === 2 ? readings : [null, null];
  const accounts = freshAccounts([a, b], { prompt, nonce, written }, page);
  const confirmed = confirmSightings(accounts);
  const base = { read: false, accounted: false, exceeded: exceededTwice([a, b]), foreign: confirmed.foreign, gap: confirmed.gap, repeated: confirmed.repeated, reordered: confirmed.reordered };
  if (!agree(a, b, page) || written === null) return base;
  const acc = accounts[0];
  if (!endedWith(acc, [EXITED]) || !replayPossible(acc, { ended: true })) return { ...base, read: acc.read };
  const byNumber = { evicted: acc.recovery.evictedFrames, evictedDrops: acc.recovery.evictedDrops, trimmed: acc.trimmed, trimmedDrops: acc.trimmedDrops };
  const beforeAcc = fresh(before, beforePage) && beforePage !== page ? account(before, { prompt, nonce, written }) : account(null, { prompt, nonce });
  if (!beforeAcc.read) return { ...base, read: true, byNumber };
  // Both end with the run's end (the recovered one is checked ended above;
  // the one before must show the same last frames), so the frames both show
  // are the last ones of each.
  const both = Math.min(acc.frames.length, beforeAcc.frames.length);
  const same = both > 0 && sameJson(acc.frames.slice(-both), beforeAcc.frames.slice(-both));
  return { ...base, read: true, accounted: same && acc.closedByNumber, byNumber };
}

/**
 * One restart of the steady run (the reload leg):
 * - `before`, read live on the page armed with `pages.before`, this
 *   launch's prompt first, nothing recovered yet;
 * - `after`, read on the page armed after the restart (`pages.after`): the
 *   same prompt, one recovery line whose count is possible, the frames read
 *   before drawn again as its first ones, the badge `running`, Stop enabled
 *   (`recovered`), and a numbered entry after the recovery line past every
 *   number read before (`continued`, which needs `before`);
 * - `finals`, two readings of that page after Stop, agreeing, and the
 *   account (`status`, not pending): the accounting (`accounted`).
 * Contradictions: those the fresh readings confirm.
 */
export function judgeRestart({ before, after, finals, pages, prompt, nonce, status }) {
  const opts = { prompt, nonce };
  const written = status !== null && status !== undefined && !status.pending ? { out: status.stdout, err: status.stderr } : null;
  const [a, b] = Array.isArray(finals) && finals.length === 2 ? finals : [null, null];
  const beforeAcc = fresh(before, pages.before) ? account(before, opts) : account(null, opts);
  const afterAcc = fresh(after, pages.after) && pages.after !== pages.before ? account(after, opts) : account(null, opts);
  const finalAcc = agree(a, b, pages.after) ? account(a, { ...opts, written }) : account(null, opts);
  const confirmed = confirmSightings([fresh(before, pages.before) ? beforeAcc : null, afterAcc, ...freshAccounts([a, b], { ...opts, written }, pages.after)].filter((acc) => acc !== null));
  const beforeRead = beforeAcc.read && !beforeAcc.recovered && beforeAcc.terminals.length === 0 && beforeAcc.max.out >= 0;
  const recovered = beforeRead && afterAcc.read && afterAcc.recovered && afterAcc.trimmed === 0 && afterAcc.terminals.length === 0 && replayPossible(afterAcc) && isPrefix(beforeAcc, afterAcc) && after.badge === 'running' && after.stop === true;
  let continued = false;
  if (recovered) {
    const entries = after.items.map(classifyItem);
    const at = entries.findIndex((entry) => entry.kind === 'recovery');
    continued = entries.slice(at + 1).some((entry) => entry.kind === 'numbered' && entry.stream === 'out' && entry.nonce === nonce && entry.n > beforeAcc.max.out);
  }
  const accounted = recovered && finalAcc.read && finalAcc.recovered && written !== null && finalAcc.accounted && endedWith(finalAcc, STOP_TOKENS) && isPrefix(afterAcc, finalAcc);
  return { beforeRead, recovered, continued, accounted, foreign: confirmed.foreign, gap: confirmed.gap, repeated: confirmed.repeated, reordered: confirmed.reordered, exceeded: exceededTwice([before, after, a, b]), equation: finalAcc.equation ?? null };
}

/**
 * The cancellation leg's steady run, stopped while live: two readings of
 * its page after Stop (`finals`), agreeing, accounted for against the
 * account (not pending), with no recovery line and a stop's end last
 * (`accounted`); the contradictions both confirm.
 */
export function judgeCancel({ finals, prompt, nonce, status, page }) {
  const written = status !== null && status !== undefined && !status.pending ? { out: status.stdout, err: status.stderr } : null;
  const [a, b] = Array.isArray(finals) && finals.length === 2 ? finals : [null, null];
  const accounts = freshAccounts([a, b], { prompt, nonce, written }, page);
  const confirmed = confirmSightings(accounts);
  const acc = agree(a, b, page) ? accounts[0] : account(null, { prompt, nonce });
  const accounted = acc.read && !acc.recovered && written !== null && acc.accounted && endedWith(acc, STOP_TOKENS);
  return { accounted, foreign: confirmed.foreign, gap: confirmed.gap, repeated: confirmed.repeated, reordered: confirmed.reordered, exceeded: exceededTwice([a, b]), equation: acc.equation ?? null };
}

/** Whether two accounts are of the same process: both read, the same pid and start time. */
const sameProcess = (first, second) => isPlainObject(first) && isPlainObject(second) && first.pid === second.pid && first.starttime === second.starttime && first.starttime !== null;

/**
 * Stop, as read after it was confirmed: two readings of the page
 * (`finals`), agreeing, each with the badge and the last entry showing the
 * same stop's end and Stop disabled; the account read twice, a second
 * apart, after that (`accounts`); and the fixture's pid state read after
 * it (`pid`, waited for). `stopped` when both accounts are of the same
 * process, the same and not pending, and the process is gone.
 * `writtenAfter` when the end is shown and then the account of the same
 * process changed, or the process still runs with its start time; an
 * account of another process is neither.
 */
export function judgeStop({ finals, prompt, nonce, accounts, pid, page }) {
  const [a, b] = Array.isArray(finals) && finals.length === 2 ? finals : [null, null];
  const acc = agree(a, b, page) ? account(a, { prompt, nonce }) : account(null, { prompt, nonce });
  const endShown = endedWith(acc, STOP_TOKENS) && a.badge === acc.terminals[0] && a.stop === false;
  const [first, second] = Array.isArray(accounts) && accounts.length === 2 ? accounts : [null, null];
  const same = sameProcess(first, second);
  const writtenAfter = endShown && ((same && !sameJson(first, second)) || pid === 'alive');
  const stopped = endShown && same && sameJson(first, second) && !first.pending && pid === 'gone';
  return { stopped, writtenAfter };
}

/** The fewest readings, and the shortest span, that may say a restarted panel never recovered a run. */
export const NOT_RECOVERED_MIN_READINGS = 20;
export const NOT_RECOVERED_MIN_SPAN_MS = 25_000;

/**
 * Whether a restarted panel never recovered a run still writing: at least
 * `NOT_RECOVERED_MIN_READINGS` fresh and independent readings (`samples`,
 * `{ reading, at }`, `at` in milliseconds), spanning at least
 * `NOT_RECOVERED_MIN_SPAN_MS`, every one of a new page (no token of this
 * scenario) with the Start and Stop buttons and the badge and no recovery
 * line, while the fixture's accounts at the start and the end
 * (`accounts`, of the same process) show it still writing. A missing or
 * malformed reading among them decides nothing.
 */
export function judgeNotRecovered({ samples, accounts }) {
  if (!Array.isArray(samples) || samples.length < NOT_RECOVERED_MIN_READINGS) return false;
  if (!samples.every((sample) => isPlainObject(sample) && Number.isFinite(sample.at))) return false;
  const span = samples.at(-1).at - samples[0].at;
  if (span < NOT_RECOVERED_MIN_SPAN_MS) return false;
  const readings = samples.map((sample) => sample.reading);
  if (!independent(readings)) return false;
  const [first, second] = Array.isArray(accounts) && accounts.length === 2 ? accounts : [null, null];
  if (!sameProcess(first, second) || first.done || second.done || second.stdout <= first.stdout) return false;
  return readings.every((reading) => reading.page === null && reading.start !== null && reading.stop !== null && reading.badge !== null && reading.items.map(classifyItem).every((entry) => entry.kind !== 'recovery' && entry.kind !== 'other'));
}

/**
 * The kill of the web process: `found` (from `findKillTarget`), whether it
 * still held right before the kill (`held`), whether the signal was sent
 * (`sent`) and whether the target was gone after it (`gone`).
 */
export function judgeKill({ found, held, sent, gone } = {}) {
  return { checked: found?.status === 'one' && held === true && sent === true && gone === true };
}

const WEB_PROCESS_LINE = /the main window's web process ended\b.*\breason="?(crashed|exceeded-memory-limit|terminated-by-api|unknown)"?\s+decision="?(reload|load-first-address|give-up|leave)"?\s*$/u;

/**
 * The product's own device log lines about its web process
 * (src-tauri/src/web_process.rs): `[{ reason, decision }]` in order, or
 * `null` for anything that is not text. A line of another shape is not
 * one of them.
 */
export function parseWebProcessLog(text) {
  if (!isString(text)) return null;
  return text.replace(/\r\n?/gu, '\n').split('\n').map((line) => WEB_PROCESS_LINE.exec(line)).filter((match) => match !== null).map((match) => ({ reason: match[1], decision: match[2] }));
}

/**
 * The kill leg, read through copies of the page's text: WebDriver deletes
 * its session when the page crashes, so this is the leg's way. Each copy
 * comes from `parseTextReading` with the marker the scenario put on the
 * clipboard right before it, so a copy that did not replace it is unread
 * and two copies are two. A copy may prove only what text and effects show:
 * - `cameBack`: the kill was checked, and the first copy holds this
 *   launch's prompt and one recovery line whose count is possible (only a
 *   fresh page recovers a run), nothing trimmed and no end, with the frames
 *   read before the kill, when read, drawn again as its first ones;
 * - `recovered`: that, the badge line `running`, and the click on Stop
 *   ended the fixture (so Stop was there, enabled, for this run);
 * - `continued`: the reading before the kill, and a second copy with a
 *   number after the recovery line past every number it showed;
 * - `accounted`: the click ended the fixture, and two equal copies after
 *   it, each with the badge line and the last entry showing the same stop's
 *   end, close the accounting against the fixture's account, place by
 *   place;
 * - `stopped` (the rule of L95, what S17 asks, not the button's state):
 *   all of that, every copy read, and the account read twice after it, of
 *   the same process, the same and not pending.
 * `writtenAfter`: both last copies show the end, and the account of the
 * same process changed or the fixture still runs with its start time.
 * Contradictions: those the copies confirm (`confirmSightings`: two copies
 * at the same place, none later that reaches it without it); one seen once
 * is in `single`.
 */
export function judgeKillText({ checked, before, first, second, finals, prompt, nonce, accounts, click, pidAfter }) {
  const opts = { prompt, nonce };
  const beforeAcc = fresh(before) ? account(before, opts) : account(null, opts);
  const [accountA, accountB] = Array.isArray(accounts) && accounts.length === 2 ? accounts : [null, null];
  const written = isPlainObject(accountB) && !accountB.pending ? { out: accountB.stdout, err: accountB.stderr } : null;
  const [finalA, finalB] = Array.isArray(finals) && finals.length === 2 ? finals : [null, null];
  const isCopy = (copy) => copy?.via === 'text' && fresh(copy);
  const copies = [first, second, finalA, finalB];
  const accountsOf = copies.map((copy, at) => (isCopy(copy) ? account(copy, at >= 2 ? { ...opts, written } : opts) : account(null, opts)));
  const [firstAcc, secondAcc, finalAcc] = accountsOf;
  const distinct = independent(copies.filter(isCopy));
  const cameBack = checked === true && distinct && firstAcc.read && firstAcc.recovered && firstAcc.trimmed === 0 && firstAcc.terminals.length === 0 && replayPossible(firstAcc) && (!beforeAcc.read || isPrefix(beforeAcc, firstAcc));
  const clickEnded = click?.sent === true && click.aliveBefore === true && click.goneAfter === true;
  const recovered = cameBack && first.badge === 'running' && clickEnded;
  let continued = false;
  if (cameBack && beforeAcc.read && beforeAcc.max.out >= 0 && secondAcc.read && secondAcc.recovered) {
    const entries = second.items.map(classifyItem);
    const at = entries.findIndex((entry) => entry.kind === 'recovery');
    continued = entries.slice(at + 1).some((entry) => entry.kind === 'numbered' && entry.stream === 'out' && entry.nonce === nonce && entry.n > beforeAcc.max.out);
  }
  const finalsEqual = isCopy(finalA) && isCopy(finalB) && finalA.token !== finalB.token && sameJson([finalA.badge, finalA.items], [finalB.badge, finalB.items]);
  const endsShown = finalsEqual && endedWith(finalAcc, STOP_TOKENS) && finalA.badge === finalAcc.terminals[0];
  const accounted = recovered && endsShown && finalAcc.recovered && finalAcc.accounted;
  const same = sameProcess(accountA, accountB);
  const stopped = accounted && distinct && copies.every(isCopy) && secondAcc.read && same && sameJson(accountA, accountB) && !accountA.pending;
  const writtenAfter = endsShown && ((same && !sameJson(accountA, accountB)) || pidAfter === 'alive');
  const confirmed = confirmSightings(distinct ? accountsOf.filter((acc, at) => isCopy(copies[at])) : []);
  const { single, ...contradictions } = confirmed;
  return { cameBack, recovered, continued, accounted, stopped, writtenAfter, contradictions, single, equation: finalAcc.equation ?? null };
}

// -- The facts. --

/** The fields of `StreamRecoveryObservations`, in its order. */
export const FACT_NAMES = Object.freeze([
  'identity_gated', 'fixture_identified', 'malformed_read', 'malformed_each_shown', 'flood_read', 'flood_accounted', 'flood_bounded', 'flood_drops_reported', 'flood_recovered_accounted',
  'reload_recovered', 'reload_continued', 'reload_accounted', 'reload_stopped', 'kill_target_checked', 'kill_came_back', 'kill_recovered', 'kill_continued', 'kill_accounted', 'kill_stopped',
  'cancel_stopped', 'cancel_accounted', 'no_fixture_left',
  'foreign_entry', 'silent_gap', 'entry_repeated', 'entry_reordered', 'bound_exceeded', 'malformed_line_lost', 'malformed_line_misshown', 'run_not_recovered', 'written_after_stop', 'fixture_alive_after_end',
]);

/** The legs whose fixture must be checked gone. */
export const LEGS = Object.freeze(['malformed', 'flood', 'reload', 'kill', 'cancel']);

/**
 * Folds the judged parts into the fields `StreamRecoveryObservations`
 * carries. A part never judged counts as not proven and contradicts
 * nothing.
 */
export function buildFacts(parts) {
  const p = isPlainObject(parts) ? parts : {};
  const judged = [p.malformed, p.flood, p.floodRecovered, p.reload?.restart, p.kill?.text?.contradictions, p.cancel?.run].filter(isPlainObject);
  const stops = [p.reload?.stop, p.kill?.text, p.cancel?.stop].filter(isPlainObject);
  const anyOf = (key) => judged.some((part) => part[key] === true);
  const ends = isPlainObject(p.ends) ? p.ends : {};
  const manifests = isPlainObject(p.manifests) ? p.manifests : {};
  return {
    identity_gated: p.identityGated === true,
    fixture_identified: Object.keys(EXPECTED_MANIFESTS).every((mode) => manifests[mode] === true),
    malformed_read: p.malformed?.read === true,
    malformed_each_shown: p.malformed?.eachShown === true,
    flood_read: p.flood?.read === true,
    flood_accounted: p.flood?.accounted === true,
    flood_bounded: p.flood?.bounded === true,
    flood_drops_reported: p.flood?.dropsReported === true,
    flood_recovered_accounted: p.floodRecovered?.accounted === true,
    reload_recovered: p.reload?.restart?.recovered === true,
    reload_continued: p.reload?.restart?.continued === true,
    reload_accounted: p.reload?.restart?.accounted === true,
    reload_stopped: p.reload?.stop?.stopped === true,
    kill_target_checked: p.kill?.kill?.checked === true,
    kill_came_back: p.kill?.text?.cameBack === true,
    kill_recovered: p.kill?.text?.recovered === true,
    kill_continued: p.kill?.text?.continued === true,
    kill_accounted: p.kill?.text?.accounted === true,
    kill_stopped: p.kill?.text?.stopped === true,
    cancel_stopped: p.cancel?.stop?.stopped === true,
    cancel_accounted: p.cancel?.run?.accounted === true,
    no_fixture_left: LEGS.every((leg) => ends[leg] === 'gone'),
    foreign_entry: anyOf('foreign'),
    silent_gap: anyOf('gap'),
    entry_repeated: anyOf('repeated'),
    entry_reordered: anyOf('reordered'),
    bound_exceeded: anyOf('exceeded'),
    malformed_line_lost: p.malformed?.lost === true,
    malformed_line_misshown: p.malformed?.misshown === true,
    run_not_recovered: p.reload?.notRecovered === true,
    written_after_stop: stops.some((stop) => stop.writtenAfter === true),
    fixture_alive_after_end: LEGS.some((leg) => ends[leg] === 'alive'),
  };
}

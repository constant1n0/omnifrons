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
// alone decides a result. Nothing here decides one.
//
// Every reading has one exact shape. Anything else is unread: never a
// proof, never a contradiction. A contradiction needs a reading read whole.
//
// The accounting equation, from the product's code (see the README's VP-S15
// section for it in plain words):
//
//   written = shown + drops on shown entries + hidden ours + D + ED
//
// where `written` is what the fixture's account says it wrote (stdout and
// stderr lines, each one supervisor frame); `shown` the numbered entries on
// screen; each entry's degraded marker ("N frames dropped before this
// entry") the supervisor drops announced on the next frame that got through
// (crates/omnifrons-supervisor/src/output_capture.rs `try_send`, the final
// `State` frame included); `hidden ours` the entries no longer on screen,
// T trimmed (AgentPanel.tsx `appendTranscriptEntry`) plus EF evicted from
// the kept run (src-tauri/src/kept_run.rs `Run::keep`), less the product's
// own entries known to be among them: the prompt, first of every transcript,
// and the run's opening event (the harness log's name, or a diagnostic), the
// shell's frame 0; D the drops the trimmed line reports and ED those the
// recovery line reports for evicted frames. Any other shell entry hidden
// there (a log-write diagnostic) makes the left side smaller than the right,
// never larger: so fewer accounted than written is a silent gap, the same is
// a proof, and more is neither.

import { stripControlCharacters } from './vp-s2-observations.mjs';

/** The transcript's bound (AgentPanel.tsx `MAX_TRANSCRIPT_ENTRIES`). */
export const MAX_SHOWN = 2000;
/** The shell's line assembler cap (`LINE_ASSEMBLER_CAP_BYTES`). */
export const LINE_CAP_BYTES = 64 * 1024;
/** The fixture's account, beside its mode file. */
export const STATUS_FILE = 'vp-s15-status.json';

const UUID = '[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}';
const NUMBER = '(0|[1-9][0-9]{0,15})';
const NONCE_RE = new RegExp(`^${UUID}$`, 'u');

const isPlainObject = (value) => typeof value === 'object' && value !== null && !Array.isArray(value) && Object.getPrototypeOf(value) === Object.prototype;
const isString = (value) => typeof value === 'string';
const isCount = (value) => Number.isSafeInteger(value) && value >= 0;
const sameJson = (a, b) => JSON.stringify(a) === JSON.stringify(b);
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

/** `/proc/<pid>/stat` as `{ comm, ppid, starttime }`, or `null`. */
export function parseProcStat(text) {
  if (!isString(text)) return null;
  const open = text.indexOf('(');
  const close = text.lastIndexOf(')');
  if (open < 1 || close < open) return null;
  const fields = text.slice(close + 2).trim().split(' ');
  const ppid = Number(fields[1]);
  const starttime = fields[19];
  if (!Number.isSafeInteger(ppid) || ppid < 0 || !/^[0-9]{1,20}$/u.test(starttime ?? '')) return null;
  return { comm: text.slice(open + 1, close), ppid, starttime };
}

/**
 * Whether the process the account names is gone: `gone` when no process
 * has its pid, or one does with another start time; `alive` when one has
 * both; `unread` otherwise (no start time to tell a reused pid).
 */
export function pidState(statText, starttime) {
  if (statText === null) return 'gone';
  const stat = parseProcStat(statText);
  if (stat === null) return 'unread';
  if (starttime === null) return 'unread';
  return stat.starttime === starttime ? 'alive' : 'gone';
}

/** The comm names, as the kernel truncates them to 15 bytes. */
export const COMMS = Object.freeze({ app: 'omnifrons-shell', driver: 'WebKitWebDriver', web: 'WebKitWebProces' });

/** Whether `pid` has `ancestor` above it in `byPid`, within 64 steps. */
function descends(byPid, pid, ancestor) {
  let current = byPid.get(pid);
  for (let step = 0; current !== undefined && step < 64; step += 1) {
    if (current.ppid === ancestor) return true;
    current = byPid.get(current.ppid);
  }
  return false;
}

/** Whether some process named `comm` is above `pid`. */
function hasAncestorNamed(byPid, pid, comm) {
  let current = byPid.get(pid);
  for (let step = 0; current !== undefined && step < 64; step += 1) {
    const parent = byPid.get(current.ppid);
    if (parent?.comm === comm) return true;
    current = parent;
  }
  return false;
}

/**
 * The app under test, from a process table (`[{ pid, ppid, comm,
 * starttime }]`): exactly one process named `comms.app` below the native
 * driver. `{ status: 'one', app }`, or another status and no app.
 */
export function findApp(rows, comms = COMMS) {
  if (!Array.isArray(rows)) return { status: 'unread' };
  const byPid = new Map(rows.map((row) => [row.pid, row]));
  const apps = rows.filter((row) => row.comm === comms.app && hasAncestorNamed(byPid, row.pid, comms.driver));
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
 * The web process to kill, from a process table: the one app (`findApp`)
 * and exactly one web process (by `comms.web`) below it. `{ status: 'one',
 * app, target }`, or another status and no target.
 */
export function findKillTarget(rows, comms = COMMS) {
  const found = findApp(rows, comms);
  if (found.status !== 'one') return { status: found.status };
  const byPid = new Map(rows.map((row) => [row.pid, row]));
  const app = byPid.get(found.app.pid);
  const webs = rows.filter((row) => row.comm === comms.web && descends(byPid, row.pid, app.pid));
  if (webs.length !== 1) return { status: webs.length === 0 ? 'no-web-process' : 'many-web-processes', app: { pid: app.pid, starttime: app.starttime } };
  return { status: 'one', app: { pid: app.pid, starttime: app.starttime }, target: { pid: webs[0].pid, starttime: webs[0].starttime } };
}

/** Whether `rows`, read again right before the kill, still show `found`'s target, same start time and name, below the same app. */
export function targetStillHolds(rows, found, comms = COMMS) {
  if (found?.status !== 'one' || !Array.isArray(rows)) return false;
  const again = findKillTarget(rows, comms);
  return again.status === 'one' && sameJson(again.app, found.app) && sameJson(again.target, found.target);
}

// -- Page scripts, run in the packaged webview through WebDriver's execute. --

/** Marks this page with the leg's nonce and a page token of its own; a reload or a new web process loses it. */
export const ARM_SCRIPT = `
  window.__vpS15 = { nonce: arguments[0], page: arguments[1] };
  return { nonce: window.__vpS15.nonce, page: window.__vpS15.page, timeOrigin: performance.timeOrigin };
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
 * The whole transcript and the controls, in one call: `{ complete, page,
 * nonce, timeOrigin, start, stop, badge, lists, list }`. `start`/`stop` are
 * whether the one Start/Stop button of the Agent section is enabled (`null`
 * with none or more than one); `badge` the text after "State: "; `list` the
 * one transcript list's attributes, the nodes in it that are not list items,
 * and each item as its attribute count and its children, each a text
 * (`['#text', value]`) or an element (`[name, text, child elements,
 * attributes]`).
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
  return { complete: true, page: state ? state.page : null, nonce: state ? state.nonce : null, timeOrigin: performance.timeOrigin, start: named('Start') ? !named('Start').disabled : null, stop: named('Stop') ? !named('Stop').disabled : null, badge: badges.length === 1 ? badges[0].lastChild.textContent : null, lists: lists.length, list };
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

const LIST_ATTRS = [['aria-label', 'Agent transcript']];

function isPart(part) {
  if (!Array.isArray(part)) return false;
  if (part[0] === '#text') return part.length === 2 && isString(part[1]);
  return part.length === 4 && isString(part[0]) && isString(part[1]) && isCount(part[2]) && isCount(part[3]);
}

/**
 * A page reading of the exact shape `READ_SCRIPT` returns, with one
 * transcript list carrying only its label and nothing in it but items; the
 * controls as read (`start`, `stop` are booleans or `null`, `badge` a string
 * or `null`). Anything else is `null`.
 */
export function parseReading(raw) {
  if (!isPlainObject(raw) || raw.complete !== true || raw.lists !== 1 || !isPlainObject(raw.list)) return null;
  if (!(raw.page === null || isString(raw.page)) || !(raw.nonce === null || isString(raw.nonce)) || typeof raw.timeOrigin !== 'number' || !Number.isFinite(raw.timeOrigin)) return null;
  for (const key of ['start', 'stop']) if (!(raw[key] === null || typeof raw[key] === 'boolean')) return null;
  if (!(raw.badge === null || isString(raw.badge))) return null;
  const { attrs, stray, items } = raw.list;
  if (!sameJson(attrs, LIST_ATTRS) || !Array.isArray(stray) || stray.length > 0 || !Array.isArray(items)) return null;
  for (const item of items) {
    if (!isPlainObject(item) || item.a !== 0 || !Array.isArray(item.p) || !item.p.every(isPart)) return null;
  }
  return { page: raw.page, nonce: raw.nonce, timeOrigin: raw.timeOrigin, start: raw.start, stop: raw.stop, badge: raw.badge, items: items.map((item) => item.p) };
}

// -- One transcript entry. --

const DROP_RE = /^([1-9][0-9]{0,15}) frames dropped before this entry — degraded, restart to replay$/u;
const REPORTED = ', and they had reported ([1-9][0-9]{0,15}) (frame|frames) dropped before them';
const TRIMMED_RE = new RegExp(`^showing the last ${MAX_SHOWN} entries; ([1-9][0-9]{0,15}) earlier entries are not shown(?:${REPORTED})?$`, 'u');
const RECOVERY_RE = new RegExp(`^Omnifrons recovered ${NUMBER} (entry|entries) of this run after the window restarted(?:; ([1-9][0-9]{0,15}) older (entry is|entries are) no longer kept(?:${REPORTED})?)?\\.$`, 'u');
const OUT_RE = new RegExp(`^vp-s15 run=(${UUID}) out=${NUMBER}$`, 'u');
const ERR_RE = new RegExp(`^vp-s15 run=(${UUID}) err=${NUMBER}$`, 'u');
/** The product's own plain lines (AgentPanel.tsx): the harness log's name, the run-end summaries, a publication's state. */
const SHELL_LINES = [
  /^harness log: \S+$/u,
  /^candidates: \d+ total, \d+ candidate, \d+ escape, \d+ linked, \d+ attributed, \d+ unattributed, \d+ unreadable, \d+ unmatched proposals$/u,
  /^scan: \d+ scanned, \d+ findings, \d+ ignored, \d+ excluded, \d+ unreadable( — .+)?$/u,
  /^publication [0-9a-f]{8}: \S+$/u,
];

const plural = (count, word, one, many) => (count === 1 ? word === one : word === many);
const isSpan = (part) => part[0] === 'span' && part[2] === 0 && part[3] === 0;
const isMark = (part) => part[0] === 'mark' && part[2] === 0 && part[3] === 0;

/** A plain line's kind: terminal, a numbered line (with its stream, nonce and number), a shell line, a diagnostic of the shell, or text nothing here names. */
function plainKind(text) {
  const terminal = /^state: (\S.*)$/u.exec(text);
  if (terminal !== null) return { kind: 'terminal', token: terminal[1] };
  const diagnostic = /^diagnostic: ([\s\S]*)$/u.exec(text);
  if (diagnostic !== null) {
    const err = ERR_RE.exec(diagnostic[1]);
    if (err !== null) return { kind: 'numbered', stream: 'err', nonce: err[1], n: Number(err[2]) };
    return diagnostic[1].startsWith('vp-s15 ') ? { kind: 'text', text } : { kind: 'shell', text };
  }
  const out = OUT_RE.exec(text);
  if (out !== null) return { kind: 'numbered', stream: 'out', nonce: out[1], n: Number(out[2]) };
  if (SHELL_LINES.some((pattern) => pattern.test(text))) return { kind: 'shell', text };
  return { kind: 'text', text };
}

/**
 * One list item's children as an entry: `prompt` (`you: ` and its text),
 * `trimmed` (`count`, `drops`), `recovery` (`replayed`, `evictedFrames`,
 * `evictedDrops`), `terminal` (`token`), `numbered` (`stream`, `nonce`,
 * `n`), `shell` (a line or diagnostic of the product), `text` (a plain
 * line nothing here names, with `truncated` when the product marked it so),
 * or `other` for any other shape. Each but the markers carries `drops`, the
 * count of the degraded marker before it (0 without one).
 */
export function classifyItem(parts) {
  if (!Array.isArray(parts) || !parts.every(isPart)) return { kind: 'other' };
  if (parts.length === 1 && isMark(parts[0])) {
    const trimmed = TRIMMED_RE.exec(parts[0][1]);
    if (trimmed !== null) {
      const drops = trimmed[2] === undefined ? 0 : Number(trimmed[2]);
      if (drops > 0 && !plural(drops, trimmed[3], 'frame', 'frames')) return { kind: 'other' };
      return { kind: 'trimmed', count: Number(trimmed[1]), drops };
    }
    const recovery = RECOVERY_RE.exec(parts[0][1]);
    if (recovery !== null) {
      const [replayed, evictedFrames, evictedDrops] = [Number(recovery[1]), recovery[3] === undefined ? 0 : Number(recovery[3]), recovery[5] === undefined ? 0 : Number(recovery[5])];
      if (!plural(replayed, recovery[2], 'entry', 'entries')) return { kind: 'other' };
      if (evictedFrames > 0 && !plural(evictedFrames, recovery[4], 'entry is', 'entries are')) return { kind: 'other' };
      if (evictedDrops > 0 && !plural(evictedDrops, recovery[6], 'frame', 'frames')) return { kind: 'other' };
      return { kind: 'recovery', replayed, evictedFrames, evictedDrops };
    }
    return { kind: 'other' };
  }
  if (parts.length === 2 && sameJson(parts[0], ['#text', 'you: ']) && isSpan(parts[1])) return { kind: 'prompt', text: parts[1][1], drops: 0 };
  let drops = 0;
  let rest = parts;
  if (rest.length >= 2 && isMark(rest[0])) {
    const marker = DROP_RE.exec(rest[0][1]);
    if (marker === null) return { kind: 'other' };
    drops = Number(marker[1]);
    rest = rest.slice(1);
  }
  if (rest.length === 1 && isSpan(rest[0])) return { ...plainKind(rest[0][1]), drops, truncated: false };
  if (rest.length === 2 && isSpan(rest[0]) && isSpan(rest[1]) && rest[1][1] === ' (truncated)') return { kind: 'text', text: rest[0][1], drops, truncated: true };
  return { kind: 'other' };
}

// -- The accounting of one reading. --

/**
 * One reading's transcript (from `parseReading`) accounted for against the
 * launch whose prompt was `prompt` and carried `nonce`, and, when given,
 * `written` (`{ out, err }`, what the fixture's account says it wrote).
 *
 * `read` when every entry has a known shape, the trimmed line (if any)
 * comes first, there is at most one recovery line, one prompt, and the
 * prompt is the first entry exactly when nothing was trimmed, and it is
 * this launch's (with the prompt trimmed, every numbered entry must carry
 * the nonce and there must be one). Only a read transcript draws a
 * contradiction: `foreign` (a numbered entry with another nonce),
 * `repeated`, `reordered` (a number below one shown before it in its
 * stream, or a numbered entry after the terminal one), `unmarkedJump`
 * (at some entry, more numbers were skipped between shown ones than the
 * markers up to it announced), and, against `written`, `deficit` (fewer
 * accounted for than written, even counting every unnamed text as one of
 * them). `accounted` when the equation holds exactly with no unnamed text
 * and no number past what was written.
 */
export function account(reading, { prompt, nonce, written = null } = {}) {
  const none = { read: false, foreign: false, repeated: false, reordered: false, unmarkedJump: false, deficit: false, accounted: false };
  if (reading === null || !Array.isArray(reading?.items) || !isString(nonce) || !NONCE_RE.test(nonce)) return none;
  const entries = reading.items.map(classifyItem);
  if (entries.some((entry) => entry.kind === 'other')) return none;
  const trimmedAt = entries.map((entry, index) => (entry.kind === 'trimmed' ? index : -1)).filter((index) => index >= 0);
  if (trimmedAt.length > 1 || (trimmedAt.length === 1 && trimmedAt[0] !== 0)) return none;
  const trimmed = trimmedAt.length === 1 ? entries[0] : { count: 0, drops: 0 };
  const shown = trimmedAt.length === 1 ? entries.slice(1) : entries;
  const recoveries = shown.filter((entry) => entry.kind === 'recovery');
  const prompts = shown.map((entry, index) => (entry.kind === 'prompt' ? index : -1)).filter((index) => index >= 0);
  if (recoveries.length > 1 || prompts.length > 1) return none;
  if (trimmed.count === 0 ? !(prompts.length === 1 && prompts[0] === 0) : prompts.length !== 0) return none;
  const numbered = shown.filter((entry) => entry.kind === 'numbered');
  const launched = prompts.length === 1 ? shown[0].text === prompt : numbered.length > 0 && numbered.every((entry) => entry.nonce === nonce);
  if (!launched) return none;
  const recovery = recoveries[0] ?? { replayed: 0, evictedFrames: 0, evictedDrops: 0 };
  const result = { ...none, read: true, violations: [], shown: shown.length, trimmed: trimmed.count, trimmedDrops: trimmed.drops, recovered: recoveries.length === 1, recovery, numbered: { out: 0, err: 0 }, max: { out: -1, err: -1 }, drops: 0, texts: 0, terminals: [] };
  let announced = 0;
  let skipped = 0;
  let endedAt = -1;
  const last = { out: null, err: null };
  const seen = { out: new Set(), err: new Set() };
  shown.forEach((entry, index) => {
    announced += entry.drops ?? 0;
    if (entry.kind === 'terminal') {
      result.terminals.push(entry.token);
      endedAt = index;
    }
    if (entry.kind === 'text') result.texts += 1;
    if (entry.kind !== 'numbered') return;
    const { stream, n } = entry;
    const violate = (kind) => result.violations.push({ kind, stream, n });
    if (entry.nonce !== nonce) {
      result.foreign = true;
      violate('foreign');
      return;
    }
    if (endedAt >= 0) {
      result.reordered = true;
      violate('reordered');
    }
    if (seen[stream].has(n)) {
      result.repeated = true;
      violate('repeated');
    } else if (last[stream] !== null && n < last[stream]) {
      result.reordered = true;
      violate('reordered');
    } else if (last[stream] !== null) skipped += n - last[stream] - 1;
    if (skipped > announced && !result.unmarkedJump) {
      result.unmarkedJump = true;
      violate('gap');
    }
    seen[stream].add(n);
    last[stream] = Math.max(last[stream] ?? n, n);
    result.max[stream] = Math.max(result.max[stream], n);
    result.numbered[stream] += 1;
  });
  result.drops = announced;
  // The frames shown before the recovery line (the prompt aside): the
  // replayed ones, and any live frame that came before the attachment's
  // answer.
  const recoveryAt = shown.findIndex((entry) => entry.kind === 'recovery');
  result.beforeRecovery = recoveryAt < 0 ? 0 : shown.slice(0, recoveryAt).filter((entry) => entry.kind !== 'prompt').length;
  // Every frame of the run reached the screen only once its terminal entry,
  // the run's last frame, is the last entry: only then can fewer accounted
  // for than written be a loss.
  // The recovery line of an ended run comes after its terminal entry.
  const lastFrame = shown.findLastIndex((entry) => entry.kind !== 'recovery');
  result.ended = endedAt >= 0 && endedAt === lastFrame;
  if (written === null || !isCount(written?.out) || !isCount(written?.err)) return result;
  // The product's own entries known to be hidden: the prompt, first of the
  // transcript, once anything was trimmed; the opening frame (frame 0) once
  // evicted, or trimmed right after the prompt when nothing was evicted.
  const knownHidden = (trimmed.count >= 1 ? 1 : 0) + (recovery.evictedFrames >= 1 || trimmed.count >= 2 ? 1 : 0);
  const hidden = trimmed.count + recovery.evictedFrames - knownHidden;
  const accountedFor = result.numbered.out + result.numbered.err + announced + hidden + trimmed.drops + recovery.evictedDrops;
  const total = written.out + written.err;
  result.equation = { written: total, accountedFor, texts: result.texts };
  result.deficit = result.ended && accountedFor + result.texts < total;
  const beyond = result.max.out >= written.out || result.max.err >= written.err;
  result.accounted = result.ended && !beyond && !result.foreign && !result.repeated && !result.reordered && !result.unmarkedJump && result.texts === 0 && accountedFor === total;
  return result;
}

/** The contradictions of one accounting, as fact flags. */
function contradictionsOf(accounting) {
  const read = accounting?.read === true;
  return {
    foreign: read && accounting.foreign,
    gap: read && (accounting.unmarkedJump || accounting.deficit),
    repeated: read && accounting.repeated,
    reordered: read && accounting.reordered,
  };
}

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

/**
 * The malformed leg: its transcript after the run ended, and the fixture's
 * account. `read` when the transcript was read whole with no marker, this
 * launch's prompt first and `exited (code 0)` last, and the account says it
 * is done having written its eleven lines. Then each expected line is
 * looked for: a message by its number; a line not understood by its label
 * with this nonce, in any entry. `eachShown` when every entry that is not
 * the product's own is exactly the expected one, in order. `lost` when one
 * is found nowhere; `misshown` when a line not understood is found once but
 * not as its raw text with the right truncated mark; `repeated` when one is
 * found twice; `reordered` when all are found once, in another order.
 */
export function judgeMalformed(reading, { prompt, nonce, status }) {
  const accounting = account(reading, { prompt, nonce });
  const none = { read: false, eachShown: false, lost: false, misshown: false, repeated: false, reordered: false, foreign: accounting.read && accounting.foreign };
  if (!accounting.read || accounting.trimmed > 0 || accounting.recovered || accounting.drops > 0) return none;
  if (!endedWith(accounting, [EXITED])) return none;
  if (status === null || !status.done || status.stdout !== MALFORMED_PLAN.length || status.stderr !== 0) return none;
  const entries = reading.items.map(classifyItem).slice(1);
  const ours = entries.filter((entry) => entry.kind === 'numbered' || entry.kind === 'text');
  const expected = expectedMalformed(nonce);
  const textOf = (entry) => (entry.kind === 'numbered' ? `${entry.stream}=${entry.n}` : entry.text);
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
  return { ...none, read: true, eachShown: eachShown && !lost && !repeated && !misshown && !reordered, lost, misshown, repeated, reordered, shown: ours.map(textOf).length };
}

/**
 * The flood leg, read after its run ended by itself: the transcript's
 * accounting against what the fixture's account says it wrote, which must
 * be what the manifest names. `bounded` when something was trimmed and
 * exactly 2,000 entries are shown; `exceeded` when more are shown (read
 * whole or not, as long as the count is read); `dropsReported` when any
 * marker or the trimmed line reports a drop.
 */
export function judgeFlood(reading, { prompt, nonce, status }) {
  const manifest = EXPECTED_MANIFESTS['s15-flood'];
  const complete = status !== null && status.done && status.stdout === manifest.stdout.lines && status.stderr === manifest.stderr.lines;
  const written = complete ? { out: status.stdout, err: status.stderr } : null;
  const accounting = account(reading, { prompt, nonce, written });
  const exceeded = exceedsBound(reading);
  const none = { read: false, accounted: false, bounded: false, dropsReported: false, exceeded, ...contradictionsOf(accounting) };
  if (!accounting.read || !endedWith(accounting, [EXITED]) || written === null || accounting.recovered) return none;
  return {
    read: true,
    accounted: accounting.accounted,
    bounded: accounting.trimmed > 0 && accounting.shown === MAX_SHOWN,
    dropsReported: accounting.drops + accounting.trimmedDrops > 0,
    exceeded,
    ...contradictionsOf(accounting),
    equation: accounting.equation,
  };
}

/** Whether a reading shows more entries than the bound (the trimmed line aside), read from a transcript of the right shape. */
function exceedsBound(reading) {
  if (reading === null || !Array.isArray(reading?.items)) return false;
  const entries = reading.items.map(classifyItem);
  const shown = entries.filter((entry) => entry.kind !== 'trimmed').length;
  const recovered = entries.find((entry) => entry.kind === 'recovery');
  return shown > MAX_SHOWN || (recovered !== undefined && recovered.replayed > MAX_SHOWN);
}

/**
 * The ended flood run, recovered after a reload: on a new page (`page`, the
 * token this scenario armed it with), its recovery line naming at most
 * 2,000 recovered entries and some evicted ones, and the equation closing
 * again with the trimmed line's and the recovery line's counts.
 */
export function judgeFloodRecovered(reading, { prompt, nonce, status, page }) {
  const manifest = EXPECTED_MANIFESTS['s15-flood'];
  const complete = status !== null && status.done && status.stdout === manifest.stdout.lines && status.stderr === manifest.stderr.lines;
  const accounting = account(reading, { prompt, nonce, written: complete ? { out: status.stdout, err: status.stderr } : null });
  const exceeded = exceedsBound(reading);
  const base = { read: false, accounted: false, exceeded, ...contradictionsOf(accounting) };
  if (!complete || !accounting.read || reading.page !== page || !accounting.recovered || !endedWith(accounting, [EXITED])) return base;
  const { replayed, evictedFrames } = accounting.recovery;
  // An ended run has no live frame: every frame before the recovery line,
  // shown or trimmed after the prompt, is a replayed one.
  const replayedShown = replayed === accounting.beforeRecovery + Math.max(accounting.trimmed - 1, 0);
  return { ...base, read: true, accounted: accounting.accounted && replayedShown && replayed <= MAX_SHOWN && evictedFrames > 0, ...contradictionsOf(accounting), equation: accounting.equation };
}

/**
 * One restart leg (`reload` or `kill`) of the steady run:
 * - `before`, read live on the page armed with `pages.before`, this
 *   launch's prompt first, nothing recovered yet;
 * - `after`, read on the page armed after the restart (`pages.after`): the
 *   same prompt, one recovery line, the badge `running`, Stop enabled
 *   (`recovered`), and a numbered entry after the recovery line past every
 *   number read before (`continued`);
 * - `final`, read after Stop, and the account (`status`): the accounting
 *   against the account, which must not be pending (`accounted`).
 * The contradictions of every reading read whole count.
 */
export function judgeRestart({ before, after, final, pages, prompt, nonce, status }) {
  const opts = { prompt, nonce };
  const beforeAcc = account(before, opts);
  const afterAcc = account(after, opts);
  const written = status !== null && !status.pending ? { out: status.stdout, err: status.stderr } : null;
  const finalAcc = account(final, { ...opts, written });
  const flags = [beforeAcc, afterAcc, finalAcc].map(contradictionsOf);
  const any = (key) => flags.some((flag) => flag[key]);
  const beforeRead = beforeAcc.read && before.page === pages.before && !beforeAcc.recovered && beforeAcc.terminals.length === 0 && beforeAcc.max.out >= 0;
  const recovered = afterAcc.read && after.page === pages.after && after.page !== pages.before && afterAcc.recovered && afterAcc.trimmed === 0 && afterAcc.terminals.length === 0 && afterAcc.recovery.replayed <= afterAcc.beforeRecovery && after.badge === 'running' && after.stop === true;
  let continued = false;
  if (recovered && beforeRead) {
    const entries = after.items.map(classifyItem);
    const at = entries.findIndex((entry) => entry.kind === 'recovery');
    continued = entries.slice(at + 1).some((entry) => entry.kind === 'numbered' && entry.stream === 'out' && entry.nonce === nonce && entry.n > beforeAcc.max.out);
  }
  const accounted = recovered && finalAcc.read && finalAcc.recovered && written !== null && finalAcc.accounted && endedWith(finalAcc, STOP_TOKENS);
  return { beforeRead, recovered, continued, accounted, foreign: any('foreign'), gap: any('gap'), repeated: any('repeated'), reordered: any('reordered'), exceeded: [before, after, final].some(exceedsBound), equation: finalAcc.equation ?? null };
}

/**
 * The cancellation leg's steady run, stopped while live: `final`, read after
 * Stop, accounted for against the account (not pending), with no recovery
 * line and `killed` as its last entry (`accounted`); its contradictions.
 */
export function judgeCancel({ final, prompt, nonce, status }) {
  const written = status !== null && !status.pending ? { out: status.stdout, err: status.stderr } : null;
  const accounting = account(final, { prompt, nonce, written });
  const accounted = accounting.read && !accounting.recovered && written !== null && accounting.accounted && endedWith(accounting, STOP_TOKENS);
  return { accounted, ...contradictionsOf(accounting), exceeded: exceedsBound(final), equation: accounting.equation ?? null };
}

/**
 * Stop, as read after it was confirmed: `final` (the transcript and the
 * controls), the account read twice, at least a second apart, after the
 * stop was confirmed (`accounts`), and the fixture's pid state read after
 * that (`pid`). `stopped` when the badge and the last entry say `killed`,
 * Stop is disabled, both accounts are the same and not pending, and the
 * process is gone. `writtenAfter` when both accounts were read and differ,
 * or the process was still alive with its start time.
 */
export function judgeStop({ final, prompt, nonce, accounts, pid }) {
  const accounting = account(final, { prompt, nonce });
  const [first, second] = Array.isArray(accounts) && accounts.length === 2 ? accounts : [null, null];
  const bothRead = first !== null && second !== null;
  const writtenAfter = (bothRead && !sameJson(first, second)) || pid === 'alive';
  const stopped = accounting.read && endedWith(accounting, STOP_TOKENS) && final.badge === accounting.terminals[0] && final.stop === false && bothRead && sameJson(first, second) && !first.pending && pid === 'gone';
  return { stopped, writtenAfter };
}

/**
 * Whether a restarted panel never recovered a run still writing: every
 * reading taken over the whole bound (`readings`, from `parseReading`)
 * was of a new page (no token of this scenario), had the Start and Stop
 * buttons and the badge, and showed no recovery line, while the fixture's
 * accounts at the bound's start and end (`accounts`) show it still writing.
 */
export function judgeNotRecovered({ readings, accounts, polls }) {
  if (!Array.isArray(readings) || readings.length < polls || readings.length === 0) return false;
  const [first, second] = Array.isArray(accounts) && accounts.length === 2 ? accounts : [null, null];
  if (first === null || second === null || first.done || second.done || second.stdout <= first.stdout) return false;
  return readings.every((reading) => reading !== null && reading.page === null && reading.start !== null && reading.stop !== null && reading.badge !== null && reading.items.map(classifyItem).every((entry) => entry.kind !== 'recovery' && entry.kind !== 'other'));
}

/**
 * The kill of the web process: `found` (from `findKillTarget`), whether it
 * still held right before the kill (`held`), whether the signal was sent
 * (`sent`) and whether the target was gone after it (`gone`); then the page
 * read after it, with no reload sent by the harness (`reloadSent` false):
 * a new page (no token, a later time origin than `before`) whose transcript
 * has the recovery line.
 */
export function judgeKill({ found, held, sent, gone } = {}) {
  return { checked: found?.status === 'one' && held === true && sent === true && gone === true };
}

// -- The kill leg without WebDriver. --

const DROP_PREFIX_RE = /^([1-9][0-9]{0,15} frames dropped before this entry — degraded, restart to replay)(.+)$/u;

/** One copied line as the children READ_SCRIPT would have read, as far as text can tell. */
function textParts(line) {
  if (TRIMMED_RE.test(line) || RECOVERY_RE.test(line)) return [['mark', line, 0, 0]];
  const marked = DROP_PREFIX_RE.exec(line);
  return marked === null ? [['span', line, 0, 0]] : [['mark', marked[1], 0, 0], ['span', marked[2], 0, 0]];
}

/**
 * The page's text as a real select-all and copy put it on the clipboard,
 * read as a transcript of the launch whose prompt was `prompt`: the one
 * line `you: <prompt>`, then each following line that is an entry of a
 * known shape, up to the first that is not (the next section, or a blank
 * line); the badge is the nearest `State: ` line above the prompt, the
 * Agent panel's own. A reading-like object whose page token, time origin
 * and buttons are `null` (text cannot show them), or `null` with no such
 * prompt line or two of them. Text cannot tell a mark from a span, so a
 * message written exactly like a product line would be read as one; the
 * fixture writes none.
 */
export function parseTextReading(text, { prompt }) {
  if (!isString(text) || !isString(prompt)) return null;
  const lines = text.replace(/\r\n?/gu, '\n').split('\n').map((line) => line.replace(/[ \t]+$/u, ''));
  const at = lines.map((line, index) => (line === `you: ${prompt}` ? index : -1)).filter((index) => index >= 0);
  if (at.length !== 1) return null;
  const badges = lines.slice(0, at[0]).map((line) => /^State: (\S.*)$/u.exec(line)).filter((match) => match !== null);
  const items = [[['#text', 'you: '], ['span', prompt, 0, 0]]];
  for (const line of lines.slice(at[0] + 1)) {
    const parts = textParts(line);
    if (['other', 'text', 'prompt', 'trimmed'].includes(classifyItem(parts).kind)) break;
    items.push(parts);
  }
  return { page: null, nonce: null, timeOrigin: null, start: null, stop: null, badge: badges.length > 0 ? badges[badges.length - 1][1] : null, items, via: 'text' };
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
 * its session when the page crashes, so this is the leg's way. A copy may
 * prove only what text and effects show:
 * - `cameBack`: the kill was checked and the first copy holds this
 *   launch's prompt and exactly one recovery line (only a fresh page
 *   recovers a run), nothing trimmed and no end;
 * - `recovered`: that, the badge line `running`, and the click on Stop
 *   ended the fixture (so Stop was there, enabled, for this run);
 * - `continued`: a second copy with a number after the recovery line past
 *   every number read before the kill;
 * - `accounted` and `stopped` (the rule of L95, what S17 asks, not the
 *   button's state): one real click at the measured place (`click.sent`),
 *   the fixture alive right before it and gone after it by its checked pid
 *   and start time; two equal copies afterwards (`finals`), each with the
 *   badge line and the last entry showing the same stop's end; the
 *   fixture's account read twice after that (`accounts`), the same and not
 *   pending; and the equation closed in them. `accounted` needs all but
 *   the still account; `stopped` needs all.
 * `writtenAfter`: both last copies show the end, and the account changed
 * or the fixture still runs with its start time (`pidAfter`).
 * `contradictions`: a gap, repeat, reorder or foreign entry seen at the
 * same place (kind, stream, number) in two copies, or the same open
 * equation in both last copies; one seen in a single copy is in `single`
 * and decides nothing.
 */
export function judgeKillText({ checked, before, first, second, finals, prompt, nonce, accounts, click, pidAfter }) {
  const opts = { prompt, nonce };
  const beforeMax = account(before, opts).max?.out ?? -1;
  const [accountA, accountB] = Array.isArray(accounts) && accounts.length === 2 ? accounts : [null, null];
  const written = accountB !== null && accountB !== undefined && !accountB.pending ? { out: accountB.stdout, err: accountB.stderr } : null;
  const [finalA, finalB] = Array.isArray(finals) && finals.length === 2 ? finals : [null, null];
  const copies = [first, second, finalA, finalB].map((copy, at) => (copy?.via === 'text' ? account(copy, at >= 2 ? { ...opts, written } : opts) : account(null, opts)));
  const [firstAcc, secondAcc, finalAcc, finalAccB] = copies;
  const cameBack = checked === true && firstAcc.read && firstAcc.recovered && firstAcc.trimmed === 0 && firstAcc.terminals.length === 0;
  const clickEnded = click?.sent === true && click.aliveBefore === true && click.goneAfter === true;
  const recovered = cameBack && first.badge === 'running' && clickEnded;
  let continued = false;
  if (cameBack && secondAcc.read && secondAcc.recovered) {
    const entries = second.items.map(classifyItem);
    const at = entries.findIndex((entry) => entry.kind === 'recovery');
    continued = entries.slice(at + 1).some((entry) => entry.kind === 'numbered' && entry.stream === 'out' && entry.nonce === nonce && entry.n > beforeMax);
  }
  const finalsEqual = finalAcc.read && finalAccB.read && sameJson([finalA.badge, finalA.items], [finalB.badge, finalB.items]);
  const endShown = (copy, acc) => endedWith(acc, STOP_TOKENS) && copy.badge === acc.terminals[0];
  // The two copies are equal, so the first shows what both show.
  const endsShown = finalsEqual && endShown(finalA, finalAcc);
  const accounted = recovered && endsShown && finalAcc.recovered && finalAcc.accounted;
  const stillAccount = accountA !== null && accountA !== undefined && accountB !== null && accountB !== undefined && sameJson(accountA, accountB);
  const stopped = accounted && stillAccount;
  const accountsRead = accountA !== null && accountA !== undefined && accountB !== null && accountB !== undefined;
  const writtenAfter = endsShown && ((accountsRead && !sameJson(accountA, accountB)) || pidAfter === 'alive');
  // A contradiction counts when two copies show it at the same place.
  const sightings = new Map();
  copies.forEach((acc, at) => {
    if (!acc.read) return;
    for (const key of new Set(acc.violations.map((violation) => `${violation.kind}:${violation.stream}:${violation.n}`))) sightings.set(key, [...(sightings.get(key) ?? []), at]);
  });
  const kinds = ['foreign', 'gap', 'repeated', 'reordered'];
  const contradictions = Object.fromEntries(kinds.map((kind) => [kind, [...sightings].some(([key, seen]) => key.startsWith(`${kind}:`) && seen.length >= 2)]));
  const sameDeficit = finalsEqual && finalAcc.deficit && finalAccB.deficit && sameJson(finalAcc.equation, finalAccB.equation);
  contradictions.gap ||= sameDeficit;
  const single = Object.fromEntries(kinds.map((kind) => [kind, !contradictions[kind] && ([...sightings].some(([key]) => key.startsWith(`${kind}:`)) || (kind === 'gap' && (finalAcc.deficit || finalAccB.deficit)))]));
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

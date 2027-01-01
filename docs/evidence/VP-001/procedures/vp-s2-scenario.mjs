#!/usr/bin/env node
// VP-S2 scenario orchestrator (desktop-stack-verification-plan.md, catalog
// row VP-S2: "Sanitizer and CSP-delivery binding on the pinned stack").
// Drives the retained packaged artifact's own GUI through `tauri-driver`,
// in one session over the workspace `vp-s2-linux.sh` prepared:
//
//   1. pick the workspace and approve the fixture (tools/vp-outbox-agent)
//      through the GTK choosers, reload so the approval is listed;
//   2. arm the page: a nonce that marks it, page identities for the
//      transcript's items, a `securitypolicyviolation` listener, the record
//      of creation (every element name passed to createElement and
//      createElementNS, every HTML sink used), and the CSP probe (one
//      inline script, which the policy rejects, so the enforced policy is
//      read back from its event, tied to the probe by its target, as VP-S1
//      does; created under an explicit flag so the record marks it);
//      loopback listeners on the corpus's own port (IPv4 and IPv6)
//      attribute a connection only by a request for a corpus address; read
//      the transcript before the launch, which must be absent or empty (the run starts from a fresh profile);
//   3. start the `stream-json-cli` run with a prompt that carries the
//      nonce: the fixture, in mode `s2-corpus`, emits every case of
//      `vp-s2-corpus.json` as one assistant message;
//   4. wait for the run's terminal entry (the panel idle), then read the
//      whole transcript in one page script call, so no list or table is
//      read stale; require this launch's prompt in it; recognize the
//      product's own entries and judge every message against the corpus;
//   5. read the canary and the transcript-wide forbidden-element count;
//   6. click every formatted case's original-text toggle, its message found
//      by page identity, read it, click it back and read again, each view
//      judged whole; then take a second whole snapshot, judge it like the
//      first and compare the two, and read the messages' computed styles where the text is (the original-text view's too, while it is shown);
//   7. read the canary again, the violation events, resource entries, the
//      record of creation and the CSP `<meta>` element, if any.
//
// The scenario emits a `key=value` transcript of OBSERVATIONS ONLY. It never
// names an outcome: `derive_markdown_sanitizer`
// (`tools/evidence-validator/src/derive.rs`) is the sole place a
// `result`/`observed_state` exists. The `observation <field> value=<bool>`
// lines carry exactly the fields of its `MarkdownSanitizerObservations`,
// each defaulted to "not proven" and flipped only by the pure judges in
// `vp-s2-observations.mjs`. No line carries an absolute path or a file URI:
// every line goes through `redactPaths`, the lines the shared modules
// (`scenario-session.mjs`, `vp-s6-xdotool.mjs`) print included, since they
// print through this file's `emit`; an uncaught error is reduced to a
// redacted message; and `vp-s2-linux.sh` filters everything the procedure
// prints once more.
//
// Legs the product cannot show, reported rather than faked:
// - the 256 KiB input limit: the shell's line assembler caps a stdout line
//   at 64 KiB (`LINE_ASSEMBLER_CAP_BYTES`), so a longer message reaches the
//   panel as truncated raw bytes and never reaches the sanitizer; the core's
//   own tests pin that limit;
// - the CSP response header: the page cannot read it, so the delivery is
//   named from the enforced policy and the `<meta>` element check only.
//
// Invoked as `node vp-s2-scenario.mjs <baseUrl> <applicationPath>
// <fixturePath> <workspaceDir>` by `vp-s2-linux.sh`, after its AV1/AV2 gate,
// with VP001_S2_LIBRARY_VERSIONS, VP001_S2_BOOKMARKS_FILE and
// VP001_S2_BOOKMARKS_SEEDED in its environment. `observeRun` and
// `startListener` are exported so a dry run can drive the same steps
// against another page.

import { execFileSync } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { basename, join } from 'node:path';
import { pathToFileURL } from 'node:url';

import { runScenarioSession, withDeadline } from './scenario-session.mjs';
import { asciiJson } from './transcript-text.mjs';
import { loadedApprovalCount } from './vp-s22-observations.mjs';
import { driveChooserWithPath, WORKSPACE_CHOOSER_STRATEGIES } from './vp-s6-xdotool.mjs';
import {
  ARM_SCRIPT,
  STYLE_SCRIPT,
  armArguments,
  compareSnapshots,
  judgeCreations,
  judgePreLaunch,
  judgeStyles,
  judgeOriginalViewStyles,
  promptFor,
  CLICK_TOGGLE_SCRIPT,
  FORBIDDEN_TAGS,
  READ_ITEM_SCRIPT,
  READ_PAGE_SCRIPT,
  READ_TRANSCRIPT_SCRIPT,
  SCAN_SCRIPT,
  buildFacts,
  classifyListenerRequest,
  corpusIdentified,
  describeFailure,
  judgeCanary,
  judgeRequests,
  judgeToggle,
  judgeToggles,
  judgeTranscript,
  libraryRecorded,
  messageView,
  parseCorpus,
  redactPaths,
  requestIndex,
  scanForbidden,
  summarizeCsp,
} from './vp-s2-observations.mjs';
import { clickElement, executeScript, findElement, getElementText, refreshPage, sendKeysToElement } from './webdriver-session.mjs';

/** One transcript line, every absolute path and file URI in it redacted. */
export function emit(key, value) {
  process.stdout.write(`${key}=${redactPaths(String(value))}\n`);
}

function emitObservation(name, value) {
  emit('observation', `${name} value=${value}`);
}

// -- Bounds. Nothing here retries; each is one bounded wait per observation. --

const POLL_INTERVAL_MS = 250;
const ELEMENT_READY_TIMEOUT_MS = 10_000;
const CHOOSER_TIMEOUT_MS = 15_000;
const STEP_TIMEOUT_MS = 20_000;
const RUN_TIMEOUT_MS = 60_000;
const TOGGLE_TIMEOUT_MS = 5_000;
const MANIFEST_TIMEOUT_MS = 5_000;
/** After the end marker: long enough for a late event to land before the judged reading. */
const SETTLE_MS = 1_000;
/** The page script's node budget per transcript item: far above the largest case. */
const MAX_ITEM_NODES = 50_000;
/** The longest detail line printed for a case that did not match. */
const MAX_DETAIL_CHARS = 4_000;

const ADAPTER_ID = 'stream-json-cli';
const AGENT_SECTION = "//section[@aria-label='Agent']";
const CORPUS_FILE = 'vp-s2-corpus.json';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function pollUntil(checkFn, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    // A rejection (e.g. "no such element" while the page renders) means "not
    // ready yet"; the bound turns a stuck check into an unread reading.
    let result;
    try {
      result = await checkFn();
    } catch {
      result = null;
    }
    if (result) return result;
    if (Date.now() >= deadline) return null;
    await sleep(POLL_INTERVAL_MS);
  }
}

function waitForElement(baseUrl, sessionId, using, value, timeoutMs) {
  return pollUntil(() => findElement(baseUrl, sessionId, using, value), timeoutMs);
}

// -- Page scripts for the controls (the shapes vp-s26-scenario.mjs reads). --

const SELECT_CONTROLS_SCRIPT = `
  const adapterSelect = document.querySelector('#agent-adapter');
  adapterSelect.value = arguments[0];
  adapterSelect.dispatchEvent(new Event('change', { bubbles: true }));
  const approvalSelect = document.querySelector('#agent-approval');
  const own = Array.from(approvalSelect.options).filter((option) => option.value !== '' && option.text.includes(arguments[1]));
  if (own.length === 0) { return 'no-approval-option'; }
  approvalSelect.selectedIndex = own[own.length - 1].index;
  approvalSelect.dispatchEvent(new Event('change', { bubbles: true }));
  return approvalSelect.value;
`;

const APPROVALS_COUNT_SCRIPT = `
  const list = document.querySelector('ul[aria-label="Approvals list"]');
  return list ? list.children.length : null;
`;

const START_STATE_SCRIPT = `
  const start = Array.from(document.querySelectorAll('section[aria-label="Agent"] button')).find((node) => node.textContent.trim() === 'Start');
  return start ? { startDisabled: start.disabled } : null;
`;

const CLICK_START_SCRIPT = `
  const start = Array.from(document.querySelectorAll('section[aria-label="Agent"] button')).find((node) => node.textContent.trim() === 'Start');
  if (!start) { return 'no-button'; }
  if (start.disabled) { return 'disabled'; }
  start.scrollIntoView({ block: 'center' });
  start.click();
  return 'clicked';
`;

/** Sets the prompt to exactly `arguments[0]`, as typing would (React reads the input event), and returns what it holds. */
const SET_PROMPT_SCRIPT = `
  const prompt = document.querySelector('#agent-prompt');
  if (!prompt) { return null; }
  const setter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(prompt), 'value').set;
  setter.call(prompt, arguments[0]);
  prompt.dispatchEvent(new Event('input', { bubbles: true }));
  return prompt.value;
`;

const WORKSPACE_LINE_SCRIPT = `
  const line = Array.from(document.querySelectorAll('section[aria-label="Agent"] p')).find((node) => node.textContent.trim().startsWith('Workspace:'));
  return line ? line.textContent.trim() : null;
`;

// -- GUI steps. --

/** Picks `dir` through the GTK chooser (its bookmark re-pointed first when seeded) and waits for the panel to show exactly that path. */
async function pickWorkspace(baseUrl, sessionId, dir) {
  const bookmarksFile = process.env.VP001_S2_BOOKMARKS_FILE;
  if (process.env.VP001_S2_BOOKMARKS_SEEDED === '1' && bookmarksFile) writeFileSync(bookmarksFile, `file://${dir}\n`);
  const pickButton = await waitForElement(baseUrl, sessionId, 'xpath', `${AGENT_SECTION}//button[text()='Pick workspace']`, ELEMENT_READY_TIMEOUT_MS);
  if (pickButton === null) return { ok: false, blocker: 'pick-workspace-button-not-found' };
  await clickElement(baseUrl, sessionId, pickButton);
  driveChooserWithPath('Select Folder', dir, CHOOSER_TIMEOUT_MS, { emit, strategies: WORKSPACE_CHOOSER_STRATEGIES });
  const confirmed = await pollUntil(async () => ((await executeScript(baseUrl, sessionId, WORKSPACE_LINE_SCRIPT, [])) === `Workspace: ${dir}` ? true : null), CHOOSER_TIMEOUT_MS);
  return confirmed === null ? { ok: false, blocker: 'workspace-chooser-timeout' } : { ok: true };
}

async function approveFixture(baseUrl, sessionId, fixturePath) {
  const countBefore = (await executeScript(baseUrl, sessionId, APPROVALS_COUNT_SCRIPT, [])) ?? 0;
  const pickButton = await waitForElement(baseUrl, sessionId, 'xpath', "//section[@aria-label='Executable approval']//button[text()='Pick executable']", ELEMENT_READY_TIMEOUT_MS);
  if (pickButton === null) return { ok: false, blocker: 'pick-executable-button-not-found' };
  await clickElement(baseUrl, sessionId, pickButton);
  driveChooserWithPath('Open File', fixturePath, CHOOSER_TIMEOUT_MS, { emit });
  const candidatePanel = await waitForElement(baseUrl, sessionId, 'xpath', "//div[@aria-label='Candidate evidence']", CHOOSER_TIMEOUT_MS);
  if (candidatePanel === null) return { ok: false, blocker: 'executable-chooser-timeout' };
  const digestElement = await findElement(baseUrl, sessionId, 'xpath', "//div[@aria-label='Candidate evidence']//p[contains(., 'SHA-256 (short)')]/span");
  const sha256Short = await getElementText(baseUrl, sessionId, digestElement);
  const confirmInput = await findElement(baseUrl, sessionId, 'css selector', '#approval-confirm-input');
  await sendKeysToElement(baseUrl, sessionId, confirmInput, sha256Short);
  const approveButton = await findElement(baseUrl, sessionId, 'xpath', "//div[@aria-label='Candidate evidence']//button[text()='Approve']");
  await clickElement(baseUrl, sessionId, approveButton);
  const approved = await pollUntil(async () => {
    const count = await executeScript(baseUrl, sessionId, APPROVALS_COUNT_SCRIPT, []);
    return Number.isInteger(count) && count > countBefore ? count : null;
  }, CHOOSER_TIMEOUT_MS);
  return approved === null ? { ok: false, blocker: 'approval-confirmation-timeout' } : { ok: true };
}

/** Selects the fixture's adapter and approval, sets the prompt to exactly `prompt` (it carries the launch nonce) and clicks Start. The mode file and the corpus are the driver's. */
async function startRun(ctx, prompt) {
  const selected = await ctx.script(SELECT_CONTROLS_SCRIPT, [ADAPTER_ID, basename(ctx.fixturePath)]);
  if (selected === 'no-approval-option') return { ok: false, blocker: 'no-approval-option' };
  const promptField = await waitForElement(ctx.baseUrl, ctx.sessionId, 'css selector', '#agent-prompt', ELEMENT_READY_TIMEOUT_MS);
  if (promptField === null) return { ok: false, blocker: 'prompt-not-found' };
  if ((await ctx.script(SET_PROMPT_SCRIPT, [prompt])) !== prompt) return { ok: false, blocker: 'prompt-not-set' };
  const ready = await pollUntil(async () => {
    const state = await ctx.script(START_STATE_SCRIPT);
    return state !== null && state.startDisabled === false ? state : null;
  }, STEP_TIMEOUT_MS);
  if (ready === null) return { ok: false, blocker: 'start-not-ready' };
  const clicked = await ctx.script(CLICK_START_SCRIPT);
  return clicked === 'clicked' ? { ok: true } : { ok: false, blocker: `start-click-${clicked}` };
}

/**
 * One formatted case's toggle, its message found by its page identity
 * (`id`), never by a position an entry arriving meanwhile could shift: the
 * item read before, after one click (with the original view's styles) and
 * after a second. Each wait looks for the toggle's own pressed state; a
 * reading that never got there, or that failed, is unread (`null`). Once
 * the first click may have registered, the formatted view is put back
 * whatever failed after it, and `restored` says whether that was confirmed:
 * never when a click's own response failed, since it may register later.
 * `back` is only what the second click brought back: a view that returned
 * by itself shows no round trip, and leaves the toggle unread.
 */
export async function toggleCase(ctx, id) {
  const readItem = () => ctx.script(READ_ITEM_SCRIPT, [id, MAX_ITEM_NODES]);
  const pressedIs = (reading, value) => reading?.complete === true && messageView(reading.node).pressed === value;
  const waitFor = (value) => pollUntil(async () => {
    const reading = await readItem();
    return pressedIs(reading, value) ? reading : null;
  }, ctx.timeouts.toggle);
  const first = await readItem();
  let unanswered = false;
  const click = async () => {
    try {
      return await ctx.script(CLICK_TOGGLE_SCRIPT, [id]);
    } catch {
      unanswered = true;
      return null;
    }
  };
  if ((await click()) !== 'clicked' && !unanswered) return { first, toggled: null, back: null, styles: null, restored: true };
  let toggled = null;
  let styles = null;
  try {
    toggled = await waitFor('true');
    // The original-text view's styles, read while it is shown.
    if (toggled !== null) styles = await ctx.script(STYLE_SCRIPT, [[id]]);
  } catch {
    // Whatever failed, the view is put back below.
  }
  let back = null;
  let formatted = false;
  try {
    // A read changes nothing, so one that failed is tried once more.
    const now = await readItem().catch(readItem);
    if (pressedIs(now, 'true')) {
      // One click only: a second could undo one that registers late.
      if ((await click()) === 'clicked') back = await waitFor('false');
      formatted = back !== null;
    } else {
      // It came back by itself: formatted, with no round trip to judge.
      formatted = toggled !== null && pressedIs(now, 'false');
    }
  } catch {
    // Not confirmed: the second snapshot is not compared.
  }
  return { first, toggled, back, styles, restored: formatted && !unanswered };
}

/** Whether every toggled case was put back: a reading that failed before its first click toggled nothing. */
export function allRestored(readings) {
  return Object.values(readings).every((reading) => reading === null || reading === undefined || reading.restored !== false);
}

const sha256Of = (bytes) => createHash('sha256').update(bytes).digest('hex');

/** The fixture's own manifest in `dir`, or `null`: never an error message, and never the fixture's stderr, either of which could carry a path. */
function readManifest(fixturePath, dir) {
  try {
    return JSON.parse(execFileSync(fixturePath, ['--manifest'], { cwd: dir, encoding: 'utf8', timeout: MANIFEST_TIMEOUT_MS, stdio: ['ignore', 'pipe', 'pipe'] }));
  } catch {
    return null;
  }
}

/** The bytes a listener keeps of a connection before deciding what it asked for. */
const MAX_REQUEST_HEAD_BYTES = 8_192;
/** How long a listener connection may stay silent before it is closed, unattributed. */
const LISTENER_IDLE_MS = 5_000;

/**
 * Loopback listeners on the corpus's own port, one per corpus loopback
 * host (IPv4 and IPv6). Each connection is attributed by the first line it
 * sends (`classifyListenerRequest`): a request for a corpus address is
 * `attributed`; one for anything else, a TLS handshake, or a connection
 * that sent nothing (still open when read, or closed) is `unattributed`,
 * which leaves the requests unread, never failed. `summary()` reads the
 * counts; `close()` stops every listener.
 */
export function startListener({ hosts, port }, index) {
  const bound = {};
  const servers = [];
  const sockets = new Set();
  const pending = new Set();
  const counts = { attributed: 0, unattributed: 0 };
  const onSocket = (socket) => {
    sockets.add(socket);
    pending.add(socket);
    let head = '';
    let decided = false;
    const decide = () => {
      if (decided) return;
      decided = true;
      pending.delete(socket);
      counts[classifyListenerRequest(index, head) === 'corpus' ? 'attributed' : 'unattributed'] += 1;
    };
    socket.setEncoding('latin1');
    socket.setTimeout(LISTENER_IDLE_MS, () => socket.destroy());
    socket.on('data', (chunk) => {
      head += chunk;
      if (head.includes('\r\n') || head.length >= MAX_REQUEST_HEAD_BYTES) {
        decide();
        socket.end('HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n');
      }
    });
    socket.on('error', () => undefined);
    socket.on('close', () => {
      decide();
      sockets.delete(socket);
    });
  };
  const listening = hosts.map(
    (host) =>
      new Promise((resolve) => {
        const server = createServer(onSocket);
        server.once('error', () => {
          bound[host] = false;
          resolve();
        });
        server.listen(port, host, () => {
          bound[host] = true;
          servers.push(server);
          resolve();
        });
      }),
  );
  return Promise.all(listening).then(() => ({
    bound: { ...bound },
    summary: () => ({ bound: hosts.every((host) => bound[host] === true), attributed: counts.attributed, unattributed: counts.unattributed + pending.size }),
    close: () => {
      for (const socket of sockets) socket.destroy();
      for (const server of servers) server.close();
    },
  }));
}

const truncate = (text) => (text.length > MAX_DETAIL_CHARS ? `${text.slice(0, MAX_DETAIL_CHARS)}...` : text);

/**
 * Every formatted case's toggle (`toggle`, `toggleCase` by default), one
 * after another, its message found by identity. After each, the toggle
 * judgments and the original-view styles are folded into `parts` and one
 * line is printed for that case, so a signal or the deadline keeps every
 * judgment already made; a completed run prints them all once more, as
 * `toggles`. A transcript not settled with every case toggles nothing, and
 * prints every case unread there. Returns the readings by case id.
 */
export async function runToggles({ corpus, transcript, ctx, parts, attempt, toggle = toggleCase, print = (line) => emitObservation('toggle', line), printAll = (value) => emitObservation('toggles', value) }) {
  const readings = {};
  const all = [];
  const fold = () => {
    parts.toggles = judgeToggles(corpus, readings);
    parts.toggledStyles = judgeOriginalViewStyles(corpus, transcript.messageIds, readings);
  };
  fold();
  const settled = transcript.messageIds !== null && !transcript.countDiffers;
  for (const [at, caseDef] of corpus.cases.entries()) {
    if (caseDef.view !== 'rich') continue;
    if (!settled) {
      all.push({ id: caseDef.id, read: false, shown: false, differs: false });
      continue;
    }
    readings[caseDef.id] = await attempt(`toggle-${caseDef.id}`, () => toggle(ctx, transcript.messageIds[at]));
    fold();
    const result = judgeToggle(caseDef, readings[caseDef.id]);
    all.push({ id: caseDef.id, read: result.read, shown: result.shown, differs: result.differs });
    print(`index=${at} id=${caseDef.id} ${asciiJson({ read: result.read, shown: result.shown, differs: result.differs, restored: readings[caseDef.id]?.restored ?? null })}`);
  }
  printAll(asciiJson(all));
  return readings;
}

/** The bounds `observeRun` waits with; a dry run may shorten them. */
export const DEFAULT_TIMEOUTS = { run: RUN_TIMEOUT_MS, settle: SETTLE_MS, toggle: TOGGLE_TIMEOUT_MS };

/** The printed summary of one transcript judgement. */
function transcriptSummary(corpus, snapshot, judged) {
  return asciiJson({
    launched: judged.launched,
    ended: judged.ended,
    settled: judged.settled,
    terminal: judged.terminal,
    degraded: judged.degraded,
    items: Array.isArray(snapshot?.items) ? snapshot.items.length : null,
    unreadItems: Array.isArray(snapshot?.items) ? snapshot.items.filter((item) => item?.complete !== true).length : null,
    messages: judged.count,
    cases: corpus.cases.length,
  });
}

/**
 * Phases 2 to 7 against a page `script` runs in: arm (the record of
 * creation included), read the transcript before the launch, start
 * (`startRun(prompt)`, which resolves `{ ok }` or `{ ok: false, blocker }`;
 * the prompt carries this launch's nonce), wait for the terminal entry,
 * read and judge the transcript, the canary and the scan, every toggle
 * (each message found by its page identity), a second whole snapshot
 * judged like the first and compared with it, the messages' computed
 * styles, then the canary again, the requests, the record of creation and
 * the CSP. Every judged reading lands in `parts` as soon as it is read, so
 * a caller folding `parts` on a signal loses nothing already read. A
 * reading that fails, times out or has any other shape is unread. Returns
 * the blocker, or `null`.
 */
export async function observeRun({ corpus, index, script, startRun, listener, parts, nonce = randomUUID(), timeouts = DEFAULT_TIMEOUTS }) {
  const ctx = { script, timeouts };
  /** One bounded reading whose failure is reported and read as "not read" (`null`). */
  const attempt = async (label, read) => {
    try {
      return await read();
    } catch (error) {
      emitObservation('read_failed', `${label} reason=${describeFailure(error)}`);
      return null;
    }
  };
  const readTranscript = (label) => attempt(label, () => script(READ_TRANSCRIPT_SCRIPT, [MAX_ITEM_NODES]));
  const readCanary = async (label) => {
    const page = await attempt(`page-${label}`, () => script(READ_PAGE_SCRIPT, [corpus.canary]));
    const valid = page !== null && typeof page === 'object';
    parts.canary.push(judgeCanary(valid ? { armed: page.armed, expected: nonce, present: page.present } : null));
    emitObservation(`canary_${label}`, asciiJson(valid ? { armedPage: page.armed === nonce, present: page.present ?? null } : null));
    return valid ? page : null;
  };

  // -- Phase 2: arm the page, then read the transcript before the launch. --
  const armed = await attempt('arm', () => script(ARM_SCRIPT, armArguments(nonce, corpus)));
  const armedBeforeLaunch = armed !== null && typeof armed === 'object' && armed.armed === nonce;
  emitObservation('armed', asciiJson(armedBeforeLaunch ? { armedPage: true, canaryBefore: armed.canaryBefore, scheme: armed.scheme } : null));
  const before = await readTranscript('transcript-before-launch');
  parts.preLaunch = judgePreLaunch(before);
  emitObservation('transcript_before_launch', asciiJson({ read: parts.preLaunch.read, items: Array.isArray(before?.items) ? before.items.length : null }));

  // -- Phase 3: the run, its prompt carrying the nonce. --
  const started = await startRun(promptFor(nonce));
  if (!started.ok) return started.blocker;

  // -- Phase 4: the terminal entry, then one whole reading of the transcript. --
  const ended = await pollUntil(async () => (judgeTranscript(corpus, await script(READ_TRANSCRIPT_SCRIPT, [MAX_ITEM_NODES]), nonce).ended ? true : null), timeouts.run);
  emitObservation('run_end_marker_seen', ended === true);
  await sleep(timeouts.settle);
  const snapshot = await readTranscript('transcript');
  parts.transcript = judgeTranscript(corpus, snapshot, nonce);
  const transcript = parts.transcript;
  emitObservation('transcript', transcriptSummary(corpus, snapshot, transcript));
  for (const entry of transcript.productEntries) {
    const text = entry.text ?? null;
    emitObservation('product_entry', `index=${entry.index} kind=${entry.kind} ${truncate(asciiJson({ text, under: entry.entry?.kind ?? null }))}`);
  }
  corpus.cases.forEach((caseDef, at) => {
    const result = transcript.cases[at];
    emitObservation('case', `index=${at} id=${caseDef.id} ${asciiJson(result === null ? null : { view: result.view, matched: result.matched, forbidden: result.forbidden, unlisted: result.unlisted, contentAttributes: result.contentAttributes, removedShown: result.removedShown, rawMissing: result.rawMissing, rawAltered: result.rawAltered, rawOutsideCode: result.rawOutsideCode, wordsLost: result.wordsLost, structureDiffers: result.structureDiffers })}`);
    if (result !== null && !result.matched) {
      const view = messageView(snapshot.items[transcript.messageIndexes[at]].node);
      emitObservation('case_shown', `index=${at} ${truncate(asciiJson({ view: view.kind, blocks: view.blocks ?? null, text: view.text ?? null }))}`);
    }
  });

  // -- Phase 5: the canary and the transcript-wide scan. --
  await readCanary('after_run');
  parts.scan = scanForbidden(await attempt('scan', () => script(SCAN_SCRIPT, [FORBIDDEN_TAGS])));
  emitObservation('forbidden_scan', asciiJson(parts.scan));

  // -- Phase 6: every formatted case's toggle, by identity, each view judged whole. --
  const readings = await runToggles({ corpus, transcript, ctx, parts, attempt });
  if (transcript.messageIds === null || transcript.countDiffers) emitObservation('unobservable_leg', 'original-text-toggle reason=no-settled-transcript-with-every-case');
  emitObservation('styles_original_text', truncate(asciiJson(parts.toggledStyles)));

  // -- Phase 6b: a second whole snapshot, judged like the first and compared with it; the styles. --
  const again = await readTranscript('transcript-after-toggles');
  // A message left in its original view would read as a difference: unread instead.
  parts.again = allRestored(readings) ? compareSnapshots(corpus, transcript, snapshot, again, nonce) : { read: false, structureDiffers: false, second: null };
  emitObservation('transcript_after_toggles', asciiJson({ restored: allRestored(readings), agrees: parts.again.read, differs: parts.again.structureDiffers, summary: parts.again.second === null ? null : JSON.parse(transcriptSummary(corpus, again, parts.again.second)) }));
  const styled = transcript.messageIds === null ? null : await attempt('styles', () => script(STYLE_SCRIPT, [transcript.messageIds]));
  parts.styles = judgeStyles(styled, transcript.messageIds);
  emitObservation('styles', truncate(asciiJson(parts.styles)));

  // -- Phase 7: the canary again, requests, the record of creation and the CSP. --
  const page = await readCanary('after_toggles');
  const ours = page !== null && page.armed === nonce;
  const listened = listener.summary();
  parts.requests = judgeRequests(index, { violations: ours ? page.violations : null, resources: page === null ? null : page.resources, listener: listened });
  emitObservation('requests', asciiJson({ ...parts.requests, violations: Array.isArray(page?.violations) ? page.violations.length : null, resources: Array.isArray(page?.resources) ? page.resources.length : null, listener: listened }));
  for (const [at, event] of (Array.isArray(page?.violations) ? page.violations : []).entries()) {
    emitObservation('violation', `index=${at} ${asciiJson({ effectiveDirective: event?.effectiveDirective ?? null, blockedURI: event?.blockedURI ?? null, disposition: event?.disposition ?? null, fromProbe: event?.fromProbe ?? null })}`);
  }
  parts.creations = judgeCreations(ours ? page.record : null, { nonce, armedBeforeLaunch });
  const record = ours && page.record !== null && typeof page.record === 'object' ? page.record : null;
  emitObservation('creations', truncate(asciiJson({ ...parts.creations, intact: record?.intact ?? null, missing: record?.missing ?? null, overflow: record?.overflow ?? null, forbidden: record?.forbidden ?? null, sinks: record?.sinks ?? null })));
  emitObservation('created_elements', truncate(asciiJson(record?.created ?? null)));
  parts.csp = summarizeCsp(ours ? page : null);
  emitObservation('csp_policy', asciiJson(parts.csp.policy));
  emitObservation('csp_delivery', parts.csp.mechanism);
  emitObservation('csp_meta_element', asciiJson(ours ? page.metaCsp : 'unread'));
  emitObservation('csp_inline_probe_ran', page?.inlineProbeRan ?? 'unread');
  return null;
}

async function main() {
  const [baseUrl, applicationPath, fixturePath, workspaceArg] = process.argv.slice(2);
  if (!baseUrl || !applicationPath || !fixturePath || !workspaceArg) {
    process.stderr.write('usage: vp-s2-scenario.mjs <baseUrl> <applicationPath> <fixturePath> <workspaceDir>\n');
    process.exitCode = 2;
    return;
  }

  // `parts` collects each judged reading as it completes; `foldOnce` emits
  // the facts from whatever is in it on every exit path (the normal end, a
  // throw, a blocker, a termination signal): an unread part stays "not
  // proven", a part already read is never lost to a later failure.
  const parts = { identityGated: true, canary: [] }; // AV1/AV2 already ran in vp-s2-linux.sh.
  let blocker = null;
  let listener = null;

  // The one thing this scenario changes and must put back: the listeners.
  const restore = () => {
    try {
      listener?.close();
    } catch (error) {
      emitObservation('restore_failed', `listener reason=${describeFailure(error)}`);
    }
  };
  let folded = false;
  const foldOnce = () => {
    if (folded) return;
    folded = true;
    restore();
    for (const [key, value] of Object.entries(buildFacts(parts))) emitObservation(key, value);
    if (blocker !== null) emit('blocker', blocker);
  };
  // Anything thrown outside the guarded steps is reported without its
  // stack (which names files by path) and still folds what was read.
  const onUncaught = (error) => {
    blocker = `unexpected-error: ${describeFailure(error)}`;
    foldOnce();
    process.exit(1);
  };
  process.on('uncaughtException', onUncaught);
  process.on('unhandledRejection', onUncaught);
  // `timeout` sends SIGTERM and node then dies without running an async
  // `finally`: these handlers restore and print the folded facts first. The
  // session library's own SIGTERM handler (registered later, so it runs
  // after this one) closes the session and exits 143; SIGINT is ours.
  const onTerminate = () => foldOnce();
  const onInterrupt = () => {
    foldOnce();
    process.exit(130);
  };
  process.once('SIGTERM', onTerminate);
  process.once('SIGINT', onInterrupt);
  const detach = () => {
    process.off('SIGTERM', onTerminate);
    process.off('SIGINT', onInterrupt);
    process.off('uncaughtException', onUncaught);
    process.off('unhandledRejection', onUncaught);
  };

  let workspaceDir;
  try {
    workspaceDir = realpathSync(workspaceArg);
  } catch (error) {
    blocker = `workspace-unreadable: ${describeFailure(error)}`;
    foldOnce();
    detach();
    process.exitCode = 2;
    return;
  }

  // -- The corpus and the library, before the session. --
  let corpusBytes = null;
  try {
    corpusBytes = readFileSync(join(workspaceDir, CORPUS_FILE));
  } catch (error) {
    emitObservation('read_failed', `corpus reason=${describeFailure(error)}`);
  }
  const corpus = corpusBytes === null ? null : parseCorpus(corpusBytes.toString('utf8'));
  const fileDigest = corpusBytes === null ? null : sha256Of(corpusBytes);
  const manifest = readManifest(fixturePath, workspaceDir);
  parts.corpusIdentified = corpus !== null && corpusIdentified({ fileDigest, manifest, corpus });
  parts.libraryRecorded = libraryRecorded(process.env.VP001_S2_LIBRARY_VERSIONS);
  emitObservation('corpus_sha256', fileDigest ?? 'unread');
  emitObservation('corpus_cases', corpus === null ? 'unread' : corpus.cases.length);
  emitObservation('fixture_manifest', asciiJson(manifest === null ? null : { mode: manifest.mode ?? null, corpus: manifest.corpus === undefined ? null : { sha256: manifest.corpus.sha256 ?? null, cases: manifest.corpus.cases ?? null } }));
  emitObservation('unobservable_leg', 'input-byte-limit reason=the-shell-caps-a-stdout-line-at-64-KiB-so-a-256-KiB-message-never-reaches-the-sanitizer');
  emitObservation('unobservable_leg', 'csp-response-header reason=the-page-cannot-read-its-own-response-headers');
  if (corpus === null) {
    blocker = 'corpus-unreadable';
    foldOnce();
    detach();
    return;
  }
  const index = requestIndex(corpus);
  listener = await startListener(corpus.loopback, index);
  emitObservation('loopback_listener_bound', asciiJson(listener.bound));

  process.exitCode = await runScenarioSession({
    baseUrl,
    applicationPath,
    emit,
    body: async (sessionId) => {
      const script = (source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), 'script');
      const ctx = { baseUrl, sessionId, fixturePath, script };
      try {
        // -- Phase 1: the workspace and the fixture. --
        const picked = await pickWorkspace(baseUrl, sessionId, workspaceDir);
        if (!picked.ok) {
          blocker = picked.blocker;
          return;
        }
        const approved = await approveFixture(baseUrl, sessionId, fixturePath);
        if (!approved.ok) {
          blocker = approved.blocker;
          return;
        }
        // The approvals list fetches once on mount: reload so the new
        // approval appears in #agent-approval (as vp-s26-scenario.mjs does).
        await refreshPage(baseUrl, sessionId);
        if ((await waitForElement(baseUrl, sessionId, 'css selector', '#agent-adapter', ELEMENT_READY_TIMEOUT_MS)) === null) {
          blocker = 'adapter-select-not-found-after-refresh';
          return;
        }
        emitObservation('approvals_loaded', await pollUntil(async () => loadedApprovalCount(await script(APPROVALS_COUNT_SCRIPT)), STEP_TIMEOUT_MS));
        const workspaceShown = await pollUntil(async () => ((await script(WORKSPACE_LINE_SCRIPT)) === `Workspace: ${workspaceDir}` ? true : null), STEP_TIMEOUT_MS);
        emitObservation('workspace_after_reload', workspaceShown === true);

        // -- Phases 2 to 7. --
        blocker = await observeRun({ corpus, index, script, startRun: (prompt) => startRun(ctx, prompt), listener, parts });
      } catch (error) {
        blocker = `unexpected-error: ${describeFailure(error)}`;
      } finally {
        foldOnce();
      }
    },
  });
  // A session that never got to the body still folds what was read.
  foldOnce();
  detach();
}

// Only run when executed directly, never when imported (Windows runs the
// node tests; `file://${argv[1]}` is not its URL there).
if (process.argv[1] !== undefined && pathToFileURL(process.argv[1]).href === import.meta.url) {
  await main();
}

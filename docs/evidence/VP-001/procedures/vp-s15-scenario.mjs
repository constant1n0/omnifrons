#!/usr/bin/env node
// VP-S15 scenario orchestrator (desktop-stack-verification-plan.md, catalog
// row VP-S15: "Drive high-rate stdout/stderr, kill/restart the renderer,
// inject malformed events, cancel mid-run"). Drives the retained packaged
// artifact's own GUI through `tauri-driver`, in one session over the
// workspace `vp-s15-linux.sh` prepared:
//
//   1. pick the workspace and approve the fixture (tools/vp-outbox-agent)
//      through the GTK choosers, reload so the approval is listed, and read
//      the fixture's manifest of each of its three VP-S15 modes;
//   2. five legs, one fixture run each, every launch through the approved
//      `stream-json-cli` launch with a prompt carrying a fresh nonce, which
//      the fixture writes into every line:
//      - malformed (`s15-malformed`): after the run ended by itself, the
//        whole transcript;
//      - flood (`s15-flood`): after the run ended by itself, the whole
//        transcript; then a reload, and the recovered transcript;
//      - reload (`s15-steady`): the transcript while it runs, a reload, the
//        recovered transcript once messages went on, Stop, the last one;
//      - cancel (`s15-steady`): Stop on the live run, the last transcript;
//      - kill (`s15-steady`), last: the restart is the kill of the one
//        WebKitWebProcess below the one app process the native driver
//        started (checked by pid, parent and start time, again right before
//        the signal). WebDriver deletes its session when the page crashes,
//        so after one short check that says so, the leg reads the page
//        through real copies of its text and stops the run by a real click
//        (see `killByText`).
//      Each leg ends with its fixture stopped, by itself or by Stop, and its
//      pid checked gone; at the very end, whatever happened, every fixture
//      still running is ended by its checked pid and that is printed apart
//      (`harness_ended_fixtures`).
//
// Every page change (a launch, Stop, a reload, a kill, an arm) is followed
// by a wait for its effect before the next judged reading. Facts are folded
// as they are made: a signal or a blocker prints every fact read so far,
// the rest unproven. The scenario prints OBSERVATIONS ONLY; derive_stream_
// recovery (tools/evidence-validator/src/derive.rs) alone decides. Every
// line goes through `redactPaths`, and `vp-s15-linux.sh` filters everything
// once more.
//
// Before the legs, the app's window is sized to the screen (less a margin)
// by its checked id, so Stop shows without scrolling after a reload; the
// sizes obtained are printed. A failed call prints why (the WebDriver error
// name, the HTTP status, the first line of its message, how long it took).
// After the kill, what can be known without the page is printed too (the
// product's own log line about its web process, whether a new web process
// runs below the app, whether the fixture went on writing). A copy of the
// page's text is read as strictly as a page reading and proves only what
// it shows; what it cannot read stays unread.
//
// Invoked as `node vp-s15-scenario.mjs <baseUrl> <applicationPath>
// <fixturePath> <workspaceDir>` by `vp-s15-linux.sh`, after its AV1/AV2
// gate, with VP001_S15_BOOKMARKS_FILE and VP001_S15_BOOKMARKS_SEEDED in its
// environment.

import { execFileSync } from 'node:child_process';
import { homedir } from 'node:os';
import { randomUUID } from 'node:crypto';
import { readFileSync, readdirSync, realpathSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import { pathToFileURL } from 'node:url';

import { runScenarioSession, withDeadline } from './scenario-session.mjs';
import { asciiJson } from './transcript-text.mjs';
import { describeFailure, redactPaths } from './vp-s2-observations.mjs';
import { loadedApprovalCount } from './vp-s22-observations.mjs';
import { driveChooserWithPath, parseMapState, parseSearchIds, WORKSPACE_CHOOSER_STRATEGIES } from './vp-s6-xdotool.mjs';
import {
  ARM_SCRIPT,
  CLICK_SCRIPT,
  EXPECTED_MANIFESTS,
  PROGRESS_SCRIPT,
  MAX_RECORD,
  READ_SCRIPT,
  RECORD_SCRIPT,
  STATUS_FILE,
  STOP_RECT_SCRIPT,
  STOP_TOKENS,
  account,
  buildFacts,
  findApp,
  findKillTarget,
  judgeCancel,
  judgeFlood,
  judgeFloodRecovered,
  judgeKill,
  judgeKillText,
  judgeMalformed,
  judgeNotRecovered,
  judgeRestart,
  judgeStop,
  manifestMatches,
  parseGeometry,
  parseProcStat,
  parseReading,
  parseRecord,
  parseStatus,
  parseTextReading,
  parseWebProcessLog,
  pidState,
  progressEnded,
  promptFor,
  stopClickPoint,
  targetStillHolds,
} from './vp-s15-observations.mjs';
import { clickElement, executeScript, findElement, getElementText, refreshPage, sendKeysToElement } from './webdriver-session.mjs';

/**
 * `redactPaths` for any number of leading slashes: a run of three or more
 * after a character that cannot end a name (or after `:`, or glued to a
 * command-line flag) is first made one, so `///tmp/x`, `reason:///tmp/x`
 * and `-I///tmp/x` are redacted as `/tmp/x` would be; `https://host` keeps
 * its two.
 */
export function redactLine(text) {
  return redactPaths(String(text).replace(/(^|[^A-Za-z0-9_.~%@+-])\/{3,}/gu, '$1/').replace(/(^|[^A-Za-z0-9_.~%/@+:-])(-{1,2}[A-Za-z][A-Za-z0-9-]*=?)\/{3,}/gu, '$1$2/'));
}

/** One transcript line, every absolute path and file URI in it redacted. */
export function emit(key, value) {
  process.stdout.write(`${key}=${redactLine(String(value))}\n`);
}

const emitObservation = (name, value) => emit('observation', `${name} value=${value}`);

// -- Bounds: each wait is one bounded poll; nothing is retried past it. --

const POLL_INTERVAL_MS = 250;
const ELEMENT_READY_TIMEOUT_MS = 10_000;
const CHOOSER_TIMEOUT_MS = 15_000;
const STEP_TIMEOUT_MS = 20_000;
const MALFORMED_TIMEOUT_MS = 60_000;
const FLOOD_TIMEOUT_MS = 240_000;
const RECOVERY_TIMEOUT_MS = 30_000;
const STOP_TIMEOUT_MS = 20_000;
const GONE_TIMEOUT_MS = 10_000;
/** The copies of the page's text after the kill, polled until one shows the recovery line. */
const COPY_INTERVAL_MS = 2_000;
/** Between the two copies before the click, so messages can go on. */
const COPY_GAP_MS = 3_000;
/** What the window is made shorter than the screen by, so its frame fits. */
const WINDOW_MARGIN = 100;
const MANIFEST_TIMEOUT_MS = 5_000;
/** After an end, long enough for a late frame to land before the judged reading. */
const SETTLE_MS = 1_000;
/** Between the two readings of the fixture's account after a stop: 20 steady intervals. */
const ACCOUNT_GAP_MS = 1_000;
/** The numbers a steady run must show before its restart or its stop, and after its recovery. */
const STEADY_LEAD = 20;

const ADAPTER_ID = 'stream-json-cli';
const AGENT_SECTION = "//section[@aria-label='Agent']";
const MODE_FILE = 'vp-outbox-agent.mode';
const OUT_NUMBER = /^vp-s15 run=[0-9a-f-]{36} out=(0|[1-9][0-9]*)$/u;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Polls `check` until it answers something truthy or the bound passes (`null`); a rejection is "not yet". */
async function pollUntil(check, timeoutMs, intervalMs = POLL_INTERVAL_MS) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    let result;
    try {
      result = await check();
    } catch {
      result = null;
    }
    if (result) return result;
    if (Date.now() >= deadline) return null;
    await sleep(intervalMs);
  }
}

// -- Page scripts for the controls (the shapes vp-s2-scenario.mjs drives). --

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
const SET_PROMPT_SCRIPT = `
  const prompt = document.querySelector('#agent-prompt');
  if (!prompt) { return null; }
  const setter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(prompt), 'value').set;
  setter.call(prompt, arguments[0]);
  prompt.dispatchEvent(new Event('input', { bubbles: true }));
  return prompt.value;
`;
const APPROVALS_COUNT_SCRIPT = `
  const list = document.querySelector('ul[aria-label="Approvals list"]');
  return list ? list.children.length : null;
`;
const WORKSPACE_LINE_SCRIPT = `
  const line = Array.from(document.querySelectorAll('section[aria-label="Agent"] p')).find((node) => node.textContent.trim().startsWith('Workspace:'));
  return line ? line.textContent.trim() : null;
`;

// -- Processes, from /proc: names, parents and start times only. --

function procTable() {
  const rows = [];
  for (const entry of readdirSync('/proc')) {
    if (!/^\d+$/u.test(entry)) continue;
    try {
      const stat = parseProcStat(readFileSync(`/proc/${entry}/stat`, 'utf8'));
      if (stat !== null) rows.push({ pid: Number(entry), ...stat });
    } catch {
      // It ended between the listing and the read.
    }
  }
  return rows;
}

/**
 * `/proc/<pid>/stat` as text; `null` when there is no such process (the
 * read failed with ENOENT or ESRCH); `undefined` when it failed otherwise
 * (EIO, EACCES...), which leaves the process's state unread, never gone.
 */
export function readStat(pid, read = readFileSync) {
  try {
    return read(`/proc/${pid}/stat`, 'utf8');
  } catch (error) {
    return error?.code === 'ENOENT' || error?.code === 'ESRCH' ? null : undefined;
  }
}

const statOf = (pid) => readStat(pid);

// -- The fixture: its mode, its manifest, its account. --

function writeMode(workspaceDir, mode) {
  writeFileSync(join(workspaceDir, MODE_FILE), `${mode}\n`);
}

/** The fixture's manifest for `mode`, read in the workspace, or `null`: never its stderr, which could carry a path. */
function readManifest(fixturePath, workspaceDir, mode) {
  try {
    writeMode(workspaceDir, mode);
    return execFileSync(fixturePath, ['--manifest'], { cwd: workspaceDir, encoding: 'utf8', timeout: MANIFEST_TIMEOUT_MS, stdio: ['ignore', 'pipe', 'pipe'] });
  } catch {
    return null;
  }
}

function readStatus(workspaceDir, mode, nonce) {
  try {
    return parseStatus(readFileSync(join(workspaceDir, STATUS_FILE), 'utf8'), { mode, nonce });
  } catch {
    return null;
  }
}

// -- GUI steps. --

async function waitForElement(ctx, using, value, timeoutMs) {
  return pollUntil(() => findElement(ctx.baseUrl, ctx.sessionId, using, value), timeoutMs);
}

async function pickWorkspace(ctx, dir) {
  const bookmarksFile = process.env.VP001_S15_BOOKMARKS_FILE;
  if (process.env.VP001_S15_BOOKMARKS_SEEDED === '1' && bookmarksFile) writeFileSync(bookmarksFile, `file://${dir}\n`);
  const pickButton = await waitForElement(ctx, 'xpath', `${AGENT_SECTION}//button[text()='Pick workspace']`, ELEMENT_READY_TIMEOUT_MS);
  if (pickButton === null) return 'pick-workspace-button-not-found';
  await clickElement(ctx.baseUrl, ctx.sessionId, pickButton);
  driveChooserWithPath('Select Folder', dir, CHOOSER_TIMEOUT_MS, { emit, strategies: WORKSPACE_CHOOSER_STRATEGIES });
  const shown = await pollUntil(async () => ((await ctx.script(WORKSPACE_LINE_SCRIPT)) === `Workspace: ${dir}` ? true : null), CHOOSER_TIMEOUT_MS);
  return shown === null ? 'workspace-chooser-timeout' : null;
}

async function approveFixture(ctx, fixturePath) {
  const countBefore = (await ctx.script(APPROVALS_COUNT_SCRIPT)) ?? 0;
  const pickButton = await waitForElement(ctx, 'xpath', "//section[@aria-label='Executable approval']//button[text()='Pick executable']", ELEMENT_READY_TIMEOUT_MS);
  if (pickButton === null) return 'pick-executable-button-not-found';
  await clickElement(ctx.baseUrl, ctx.sessionId, pickButton);
  driveChooserWithPath('Open File', fixturePath, CHOOSER_TIMEOUT_MS, { emit });
  if ((await waitForElement(ctx, 'xpath', "//div[@aria-label='Candidate evidence']", CHOOSER_TIMEOUT_MS)) === null) return 'executable-chooser-timeout';
  const digest = await findElement(ctx.baseUrl, ctx.sessionId, 'xpath', "//div[@aria-label='Candidate evidence']//p[contains(., 'SHA-256 (short)')]/span");
  const sha256Short = await getElementText(ctx.baseUrl, ctx.sessionId, digest);
  await sendKeysToElement(ctx.baseUrl, ctx.sessionId, await findElement(ctx.baseUrl, ctx.sessionId, 'css selector', '#approval-confirm-input'), sha256Short);
  await clickElement(ctx.baseUrl, ctx.sessionId, await findElement(ctx.baseUrl, ctx.sessionId, 'xpath', "//div[@aria-label='Candidate evidence']//button[text()='Approve']"));
  const approved = await pollUntil(async () => {
    const count = await ctx.script(APPROVALS_COUNT_SCRIPT);
    return Number.isInteger(count) && count > countBefore ? count : null;
  }, CHOOSER_TIMEOUT_MS);
  return approved === null ? 'approval-confirmation-timeout' : null;
}

/** The last shown stdout number, from a progress reading, or -1. */
function lastOut(progress) {
  const match = OUT_NUMBER.exec(progress?.last ?? '');
  return match === null ? -1 : Number(match[1]);
}

/**
 * One leg's launch: the mode file, the page armed with the leg's nonce and
 * a page token, the adapter, the approval and the prompt set, Start clicked
 * once it is enabled, and the badge `running` or the run already ended.
 * Resolves `{ nonce, prompt, page }`, or `{ blocker }`.
 */
async function launch(ctx, leg, mode) {
  const nonce = randomUUID();
  const prompt = promptFor(leg, nonce);
  const page = `${leg}-1-${randomUUID()}`;
  writeMode(ctx.workspaceDir, mode);
  const armed = await ctx.script(ARM_SCRIPT, [nonce, page, MAX_RECORD]);
  if (armed?.page !== page) return { blocker: `${leg}-arm-failed` };
  if ((await ctx.script(SELECT_CONTROLS_SCRIPT, [ADAPTER_ID, basename(ctx.fixturePath)])) === 'no-approval-option') return { blocker: `${leg}-no-approval-option` };
  if ((await ctx.script(SET_PROMPT_SCRIPT, [prompt])) !== prompt) return { blocker: `${leg}-prompt-not-set` };
  const ready = await pollUntil(async () => (await ctx.script(PROGRESS_SCRIPT))?.start === true, STEP_TIMEOUT_MS);
  if (ready === null) return { blocker: `${leg}-start-not-ready` };
  // Registered by its nonce before Start, so the scenario's end can find it
  // by its account even if nothing after this point is reached.
  const fixture = { leg, mode, nonce };
  ctx.fixtures.push(fixture);
  if ((await ctx.script(CLICK_SCRIPT, ['Start'])) !== 'clicked') return { blocker: `${leg}-start-not-clicked` };
  const started = await pollUntil(async () => {
    const progress = await ctx.script(PROGRESS_SCRIPT);
    return progress?.badge === 'running' || (progress?.start === true && /^state: /u.test(progress?.last ?? '')) ? progress : null;
  }, STEP_TIMEOUT_MS);
  emitObservation(`${leg}_launched`, started !== null);
  if (started === null) return { blocker: `${leg}-not-started` };
  // The fixture, by its own account, kept so the scenario's end can check it.
  const account_ = await pollUntil(() => readStatus(ctx.workspaceDir, mode, nonce), STEP_TIMEOUT_MS);
  if (account_ !== null) Object.assign(fixture, { pid: account_.pid, starttime: account_.starttime });
  emitObservation(`${leg}_fixture_pid`, account_?.pid ?? 'unread');
  return { nonce, prompt, page };
}

/**
 * A failed call as one transcript-safe line, never empty: the WebDriver
 * error name (or the error's own name and a system code), the HTTP status,
 * the first line of its message with paths redacted (`(empty)` for none)
 * and how long the call took.
 */
export function describeCallFailure(error, ms) {
  const name = typeof error?.error === 'string' && error.error !== '' ? error.error : typeof error?.name === 'string' && error.name !== '' ? error.name : 'unknown';
  const code = typeof error?.code === 'string' ? error.code : typeof error?.cause?.code === 'string' ? error.cause.code : null;
  const status = Number.isInteger(error?.status) ? error.status : 'none';
  const raw = error instanceof Error ? error.message : String(error ?? '');
  const firstLine = redactLine(raw.split('\n')[0].trim()).slice(0, 200);
  return `name=${name}${code === null ? '' : ` code=${code}`} status=${status} message=${JSON.stringify(firstLine === '' ? '(empty)' : firstLine).replace(/[^\x20-\x7e]/gu, '?')} ms=${Math.max(0, Math.round(ms))}`;
}

/**
 * One whole reading of the page, with a fresh read token (so an old answer
 * is never taken for this one), or `null` (reported, with why and how
 * long) when it failed or had another shape. `read` runs a page script with
 * its arguments.
 */
async function readWhole(ctx, label, read = (source, args) => ctx.script(source, args)) {
  const started = Date.now();
  const token = randomUUID();
  try {
    const parsed = parseReading(await read(READ_SCRIPT, [token]), token);
    if (parsed === null) emitObservation('read_unread', `${label} ms=${Date.now() - started}`);
    return parsed;
  } catch (error) {
    emitObservation('read_failed', `${label} ${describeCallFailure(error, Date.now() - started)}`);
    return null;
  }
}

/** Prints one reading's summary: its entries, markers and, against the account, its equation. */
function printReading(label, reading, ctxOpts) {
  const accounting = account(reading, ctxOpts);
  emitObservation(label, asciiJson(reading === null ? null : { items: reading.items.length, badge: reading.badge, read: accounting.read, trimmed: accounting.trimmed ?? null, trimmedDrops: accounting.trimmedDrops ?? null, drops: accounting.drops ?? null, recovery: accounting.recovery ?? null, numbered: accounting.numbered ?? null, ended: accounting.ended ?? null, equation: accounting.equation ?? null }));
}

/**
 * The run's end on a page (`progressEnded`): Stop disabled, the badge
 * showing the state the last entry shows. Start is not waited for: after a
 * reload no approval is chosen, so it stays disabled (the first diagnostic
 * run's reload leg). Resolves `{ ended, last }`, `last` being the last
 * progress read, so a timeout still says what the page showed.
 */
async function waitForEnd(ctx, timeoutMs, read = (source) => ctx.script(source)) {
  let last = null;
  const ended = await pollUntil(async () => {
    const progress = await read(PROGRESS_SCRIPT);
    last = progress;
    return progressEnded(progress) ? progress : null;
  }, timeoutMs, 500);
  return { ended, last };
}

/** The fixture's pid state, waited for up to a bound: `gone`, or what it still is. */
async function waitGone(status) {
  if (status === null) return 'unread';
  const gone = await pollUntil(() => (pidState(statOf(status.pid), status.starttime) === 'gone' ? true : null), GONE_TIMEOUT_MS);
  return gone === true ? 'gone' : pidState(statOf(status.pid), status.starttime);
}

// -- The legs. --

async function malformedLeg(ctx, parts) {
  const mode = 's15-malformed';
  const run = await launch(ctx, 'malformed', mode);
  if (run.blocker) return run.blocker;
  const { ended } = await waitForEnd(ctx, MALFORMED_TIMEOUT_MS);
  emitObservation('malformed_end_seen', ended !== null);
  const finals = await twoFinals(ctx, 'malformed');
  const status = readStatus(ctx.workspaceDir, mode, run.nonce);
  parts.ends.malformed = ended === null ? 'unread' : await waitGone(status);
  parts.malformed = judgeMalformed({ finals, prompt: run.prompt, nonce: run.nonce, status, page: run.page });
  printReading('malformed_reading', finals[0], { prompt: run.prompt, nonce: run.nonce });
  emitObservation('malformed', asciiJson(parts.malformed));
  return null;
}

/** Two readings a second apart after a settle, each with its own read token. */
async function twoFinals(ctx, leg, read = undefined) {
  await sleep(SETTLE_MS);
  const a = await readWhole(ctx, `${leg}-final-1`, read);
  await sleep(ACCOUNT_GAP_MS);
  const b = await readWhole(ctx, `${leg}-final-2`, read);
  return [a, b];
}

/** The record of every entry this page drew since it was armed with `page`, or `null`. */
async function readRecord(ctx, page) {
  const started = Date.now();
  try {
    const raw = await ctx.script(RECORD_SCRIPT);
    const record = isRecordOf(raw, page) ? parseRecord(raw.record) : null;
    const counts = (kind) => (record === null ? 0 : record.ops.filter((op) => op[0] === kind).length);
    emitObservation('record', asciiJson(record === null ? null : { added: record.added.length, removed: record.removed, lineChanges: counts('C'), otherChanges: counts('X'), replaced: record.replaced, overflow: record.overflow }));
    return record;
  } catch (error) {
    emitObservation('read_failed', `record ${describeCallFailure(error, Date.now() - started)}`);
    return null;
  }
}

const isRecordOf = (raw, page) => raw !== null && typeof raw === 'object' && raw.page === page;

async function floodLeg(ctx, parts) {
  const mode = 's15-flood';
  const run = await launch(ctx, 'flood', mode);
  if (run.blocker) return run.blocker;
  const opts = { prompt: run.prompt, nonce: run.nonce };
  const { ended } = await waitForEnd(ctx, FLOOD_TIMEOUT_MS);
  emitObservation('flood_end_seen', ended !== null);
  const finals = await twoFinals(ctx, 'flood');
  const record = await readRecord(ctx, run.page);
  const status = readStatus(ctx.workspaceDir, mode, run.nonce);
  parts.ends.flood = ended === null ? 'unread' : await waitGone(status);
  parts.flood = judgeFlood({ finals, record, ...opts, status, page: run.page });
  printReading('flood_reading', finals[0], { ...opts, written: status === null ? null : { out: status.stdout, err: status.stderr } });
  emitObservation('flood', asciiJson({ ...parts.flood, whole: parts.flood.whole === null ? null : { frames: parts.flood.whole.frames.length, equation: parts.flood.whole.equation } }));
  // The entries trimmed before they were drawn: accounted for by number, not by place.
  emitObservation('flood_by_number', asciiJson(parts.flood.byNumber));
  if (ended === null) return null;
  // The ended run, recovered by a reload.
  await refreshPage(ctx.baseUrl, ctx.sessionId);
  const back = await pollUntil(async () => {
    const progress = await ctx.script(PROGRESS_SCRIPT);
    return progress?.page === null && progress.recovery ? progress : null;
  }, RECOVERY_TIMEOUT_MS);
  emitObservation('flood_recovery_seen', back !== null);
  const page = `flood-2-${randomUUID()}`;
  const armed = back === null ? null : await ctx.script(ARM_SCRIPT, [run.nonce, page, MAX_RECORD]).catch(() => null);
  const readings = armed?.page === page ? await twoFinals(ctx, 'flood-recovered') : [null, null];
  parts.floodRecovered = judgeFloodRecovered({ readings, before: finals[0], beforePage: run.page, ...opts, status, page });
  printReading('flood_recovered_reading', readings[0], { ...opts, written: status === null ? null : { out: status.stdout, err: status.stderr } });
  emitObservation('flood_recovered', asciiJson(parts.floodRecovered));
  // The evicted entries (and the ones trimmed after the recovery): accounted for by number, not by place.
  emitObservation('flood_recovered_by_number', asciiJson(parts.floodRecovered.byNumber ?? null));
  return null;
}

/** Stop on the page `read` reaches: the click, the product's own end, two last readings, the account twice and the pid. */
async function stopAndRead(ctx, leg, run, read, page) {
  const clicked = await read(CLICK_SCRIPT, ['Stop']).catch(() => null);
  emitObservation(`${leg}_stop_clicked`, clicked === 'clicked');
  const waited = clicked === 'clicked' ? await waitForEnd(ctx, STOP_TIMEOUT_MS, read) : { ended: null, last: null };
  const ended = waited.ended;
  const confirmed = ended !== null && STOP_TOKENS.includes(ended.badge);
  emitObservation(`${leg}_stop_confirmed`, asciiJson({ confirmed, badge: (ended ?? waited.last)?.badge ?? null, stop: (ended ?? waited.last)?.stop ?? null, terminal: (ended ?? waited.last)?.terminal ?? null }));
  const finals = await twoFinals(ctx, leg, read);
  // The account is compared, and the pid judged, only after a confirmed end:
  // before it, the fixture may rightly still be writing.
  const first = readStatus(ctx.workspaceDir, 's15-steady', run.nonce);
  await sleep(ACCOUNT_GAP_MS);
  const second = readStatus(ctx.workspaceDir, 's15-steady', run.nonce);
  const pid = ended === null ? 'unread' : await waitGone(second);
  const accounts = ended === null ? [null, null] : [first, second];
  const stop = judgeStop({ finals, prompt: run.prompt, nonce: run.nonce, accounts, pid, page });
  return { finals, status: second, stop, ended: ended !== null, pid };
}

/**
 * The recovery after a restart, polled with whole readings up to
 * `timeoutMs`, each kept with the time it was taken (`samples`): the first
 * reading of a new page with a recovery line, or `null`.
 */
async function pollRecovery(ctx, label, read, samples, timeoutMs) {
  return pollUntil(async () => {
    const reading = await readWhole(ctx, label, read);
    samples.push({ reading, at: Date.now() });
    return reading !== null && reading.page === null && reading.items.some((item) => item[0]?.[0] === 'mark' && item[0][1].startsWith('Omnifrons recovered ')) ? reading : null;
  }, timeoutMs, 1_000);
}

/** The steady run's lead, the reading before the restart and the fixture's account then. */
async function beforeRestart(ctx, leg, run) {
  const lead = await pollUntil(async () => lastOut(await ctx.script(PROGRESS_SCRIPT)) >= STEADY_LEAD, STEP_TIMEOUT_MS);
  emitObservation(`${leg}_lead_seen`, lead !== null);
  const before = await readWhole(ctx, `${leg}-before`);
  return { before, maxBefore: account(before, { prompt: run.prompt, nonce: run.nonce }).max?.out ?? -1, accountBefore: readStatus(ctx.workspaceDir, 's15-steady', run.nonce) };
}

async function reloadLeg(ctx, parts) {
  const leg = 'reload';
  const run = await launch(ctx, leg, 's15-steady');
  if (run.blocker) return run.blocker;
  const part = { restart: null, stop: null, notRecovered: false };
  parts.reload = part;
  const opts = { prompt: run.prompt, nonce: run.nonce };
  const { before, maxBefore, accountBefore } = await beforeRestart(ctx, leg, run);
  await refreshPage(ctx.baseUrl, ctx.sessionId);
  const read = (source, args) => ctx.script(source, args);
  const samples = [];
  const recovered = await pollRecovery(ctx, 'reload-recovery-poll', read, samples, RECOVERY_TIMEOUT_MS);
  part.notRecovered = recovered === null && judgeNotRecovered({ samples, accounts: [accountBefore, readStatus(ctx.workspaceDir, 's15-steady', run.nonce)] });
  emitObservation('reload_recovery_seen', recovered !== null);
  if (recovered === null) {
    parts.ends.reload = 'unread';
    return 'reload-not-recovered';
  }
  const page = `${leg}-2-${randomUUID()}`;
  const armed = await read(ARM_SCRIPT, [run.nonce, page, MAX_RECORD]).catch(() => null);
  const onward = await pollUntil(async () => lastOut(await read(PROGRESS_SCRIPT)) > maxBefore + STEADY_LEAD, STEP_TIMEOUT_MS);
  emitObservation(`${leg}_messages_went_on`, onward !== null);
  const after = armed?.page === page ? await readWhole(ctx, `${leg}-after`, read) : null;
  const stopped = await stopAndRead(ctx, leg, run, read, page);
  parts.ends[leg] = stopped.ended ? stopped.pid : 'unread';
  part.restart = judgeRestart({ before, after, finals: stopped.finals, pages: { before: run.page, after: page }, ...opts, status: stopped.status });
  part.stop = stopped.stop;
  for (const [label, reading] of [['before', before], ['after', after], ['final', stopped.finals[0]]]) printReading(`${leg}_${label}_reading`, reading, { ...opts, written: label === 'final' && stopped.status !== null && !stopped.status.pending ? { out: stopped.status.stdout, err: stopped.status.stderr } : null });
  emitObservation(leg, asciiJson({ restart: part.restart, stop: part.stop, notRecovered: part.notRecovered }));
  return null;
}

/** One call whose failure is printed with why and how long; `{ ok, value }`. */
async function attemptCall(label, call) {
  const started = Date.now();
  try {
    return { ok: true, value: await call() };
  } catch (error) {
    emitObservation('call_failed', `${label} ${describeCallFailure(error, Date.now() - started)}`);
    return { ok: false, value: null };
  }
}

/** The app's device log lines about its web process, from the log named by the app's pid. */
function productWebProcessLog(appPid) {
  const dir = join(process.env.XDG_DATA_HOME || join(homedir(), '.local', 'share'), 'dev.omnifrons.app', 'logs');
  let names;
  try {
    names = readdirSync(dir).filter((name) => new RegExp(`^omnifrons-[0-9]+-[0-9]+-${appPid}\\.log$`, 'u').test(name));
  } catch (error) {
    return { files: null, reason: describeFailure(error), lines: null };
  }
  if (names.length !== 1) return { files: names.length, lines: null };
  try {
    return { files: 1, lines: parseWebProcessLog(readFileSync(join(dir, names[0]), 'utf8')) };
  } catch (error) {
    return { files: 1, reason: describeFailure(error), lines: null };
  }
}

/**
 * Runs an X11 tool; tests inject their own. With `input`, it goes to the
 * tool's stdin and its output is not waited for (`xclip -i` stays behind
 * to serve the selection until another client takes it).
 */
const runTool = (command, args, input = undefined) => (input === undefined ? execFileSync(command, args, { encoding: 'utf8', timeout: 10_000, stdio: ['ignore', 'pipe', 'pipe'] }) : execFileSync(command, args, { input, timeout: 10_000, stdio: ['pipe', 'ignore', 'ignore'] }));

/** The app's one window `xwininfo` shows viewable, by the app's checked pid, or `null`; printed under `label`. */
async function appWindow(exec, appPid, label) {
  if (!Number.isSafeInteger(appPid)) return null;
  const ids = await attemptCall(`${label}-x11-search`, async () => parseSearchIds(exec('xdotool', ['search', '--pid', String(appPid)])));
  const viewable = [];
  for (const id of ids.ok ? ids.value : []) {
    const state = await attemptCall(`${label}-x11-xwininfo`, async () => parseMapState(exec('xwininfo', ['-id', id])));
    // Only a window xwininfo shows viewable: no weaker check here.
    if (state.ok && state.value === 'IsViewable') viewable.push(id);
  }
  emitObservation(`${label}_x11_window`, asciiJson({ windows: ids.ok ? ids.value.length : null, viewable: viewable.length }));
  return viewable.length === 1 ? viewable[0] : null;
}

const VIEWPORT_SCRIPT = 'return { width: window.innerWidth, height: window.innerHeight };';

/**
 * Before the legs: the app's one viewable window, found by the pid of the
 * one app below the native driver, is sized to the screen less a margin,
 * so the whole control area (Stop among it) shows without scrolling once a
 * page reloads at its top. Prints and returns the sizes obtained: the
 * screen, the size asked for, the window's and the page's viewport.
 */
export async function sizeWindow(ctx) {
  const exec = ctx.exec ?? runTool;
  const table = ctx.table ?? procTable;
  const pause = ctx.pause ?? sleep;
  const root = await attemptCall('size-x11-root', async () => parseGeometry(exec('xwininfo', ['-root'])));
  const screen = root.ok ? root.value : null;
  const requested = screen === null ? null : { width: screen.width, height: screen.height - WINDOW_MARGIN };
  const app = findApp(table(), { self: ctx.self ?? process.pid });
  const id = app.status === 'one' ? await appWindow(exec, app.app.pid, 'size') : null;
  let window = null;
  let viewport = null;
  if (id !== null && requested !== null) {
    const sized = await attemptCall('size-x11-windowsize', async () => exec('xdotool', ['windowsize', id, String(requested.width), String(requested.height)]));
    await pause(500);
    if (sized.ok) window = (await attemptCall('size-x11-geometry', async () => parseGeometry(exec('xwininfo', ['-id', id])))).value;
    const read = await ctx.script(VIEWPORT_SCRIPT).catch(() => null);
    viewport = Number.isSafeInteger(read?.width) && Number.isSafeInteger(read?.height) ? { width: read.width, height: read.height } : null;
  }
  const result = { screen, requested, window, viewport };
  emitObservation('window_size', asciiJson(result));
  return result;
}

/** Whether a copy's transcript holds the recovery line. */
const copyRecovered = (reading) => Array.isArray(reading?.items) && reading.items.some((item) => item[0]?.[0] === 'mark' && item[0][1].startsWith('Omnifrons recovered '));

/**
 * The kill leg's way, with no WebDriver (which deletes its session when the
 * page crashes): the app's one viewable window, a real select-all and copy
 * read back from the clipboard, polled until a copy shows the recovery
 * line, and a second one later; one real click where Stop was measured
 * before the kill, judged by its effect, the fixture ending; two copies
 * after it, and the fixture's account read twice. `exec` runs xdotool,
 * xwininfo and xclip (the workflow installs them); `gone` waits for the
 * fixture's pid to go.
 */
export async function killByText(ctx, parts, run, { kill, rect, before }) {
  const part = parts.kill;
  const exec = ctx.exec ?? runTool;
  const gone = ctx.gone ?? waitGone;
  const window = await appWindow(exec, kill.found.app?.pid, 'kill');
  const copy = async (label) => {
    if (window === null) return null;
    // A known marker on the clipboard first: a copy that does not replace
    // it, or still holds it, is unread, so two copies are two.
    const marker = `vp-s15-clip-${randomUUID()}`;
    const cleared = await attemptCall(`x11-mark-${label}`, async () => exec('xclip', ['-i', '-selection', 'clipboard'], marker));
    if (!cleared.ok) return null;
    const activated = await attemptCall(`x11-activate-${label}`, async () => exec('xdotool', ['windowactivate', '--sync', window]));
    const keyed = activated.ok && (await attemptCall(`x11-copy-${label}`, async () => exec('xdotool', ['key', '--clearmodifiers', 'ctrl+a', 'ctrl+c']))).ok;
    await sleep(500);
    const text = keyed ? await attemptCall(`x11-clipboard-${label}`, async () => exec('xclip', ['-o', '-selection', 'clipboard'])) : { ok: false, value: null };
    const reading = text.ok ? parseTextReading(text.value, { prompt: run.prompt, marker }) : null;
    if (text.ok && reading === null) emitObservation('copy_unread', `${label} replaced=${!String(text.value).includes(marker)}`);
    return reading;
  };
  let first = null;
  if (window !== null) await pollUntil(async () => copyRecovered((first = await copy('first'))), RECOVERY_TIMEOUT_MS, COPY_INTERVAL_MS);
  if (window !== null) await sleep(COPY_GAP_MS);
  const second = await copy('second');
  // One real click on Stop where it was measured, judged by its effect.
  const point = stopClickPoint(rect);
  const account0 = readStatus(ctx.workspaceDir, 's15-steady', run.nonce);
  const aliveBefore = account0 !== null && pidState(statOf(account0.pid), account0.starttime) === 'alive';
  let sent = false;
  let goneAfter = false;
  if (window !== null && point !== null && aliveBefore) {
    sent = (await attemptCall('x11-click-stop', async () => exec('xdotool', ['mousemove', '--window', window, String(point.x), String(point.y), 'click', '1']))).ok;
    goneAfter = sent && (await gone(account0)) === 'gone';
  }
  emitObservation('kill_x11_stop', asciiJson({ point, aliveBefore, sent, goneAfter }));
  if (window !== null) await sleep(SETTLE_MS);
  const finalA = await copy('final-1');
  if (window !== null) await sleep(ACCOUNT_GAP_MS);
  const finalB = await copy('final-2');
  const accountA = readStatus(ctx.workspaceDir, 's15-steady', run.nonce);
  await sleep(ACCOUNT_GAP_MS);
  const accountB = readStatus(ctx.workspaceDir, 's15-steady', run.nonce);
  const pidAfter = accountB === null ? 'unread' : pidState(statOf(accountB.pid), accountB.starttime);
  part.text = judgeKillText({ checked: part.kill?.checked === true, before, first, second, finals: [finalA, finalB], prompt: run.prompt, nonce: run.nonce, accounts: [accountA, accountB], click: { sent, aliveBefore, goneAfter }, pidAfter });
  if (sent && goneAfter) parts.ends.kill = 'gone';
  for (const [label, reading] of [['first', first], ['second', second], ['final_1', finalA], ['final_2', finalB]]) printReading(`kill_text_${label}_reading`, reading, { prompt: run.prompt, nonce: run.nonce, written: label.startsWith('final') && accountB !== null && !accountB.pending ? { out: accountB.stdout, err: accountB.stderr } : null });
  emitObservation('kill_text', asciiJson(part.text));
}

/**
 * The kill leg, run last: the target checked, the kill, one short check
 * that WebDriver no longer answers (it deletes its session when the page
 * crashes), what is known without the page, then the page's text as the
 * way of this leg (`killByText`). What it cannot read stays unread.
 */
async function killLeg(ctx, parts) {
  const leg = 'kill';
  const run = await launch(ctx, leg, 's15-steady');
  if (run.blocker) return run.blocker;
  const part = { kill: null, text: null };
  parts.kill = part;
  const { before, accountBefore } = await beforeRestart(ctx, leg, run);
  const rect = await ctx.script(STOP_RECT_SCRIPT).catch(() => null);
  emitObservation('kill_stop_rect', asciiJson(rect));
  const found = findKillTarget(procTable(), { self: process.pid });
  const held = targetStillHolds(procTable(), found, { self: process.pid });
  let sent = false;
  if (held) {
    try {
      process.kill(found.target.pid, 'SIGKILL');
      sent = true;
    } catch {
      sent = false;
    }
  }
  const gone = sent && (await pollUntil(() => (pidState(statOf(found.target.pid), found.target.starttime) === 'gone' ? true : null), GONE_TIMEOUT_MS)) === true;
  const kill = { found, held, sent, gone };
  emitObservation('kill_target', asciiJson({ status: found.status, app: found.app?.pid ?? null, target: found.target?.pid ?? null, held, sent, gone }));
  part.kill = judgeKill(kill);
  // One short check: WebDriver deletes its session on a page crash.
  const check = await attemptCall('kill-webdriver-check', () => ctx.script(PROGRESS_SCRIPT));
  emitObservation('kill_webdriver_after_kill', `answered=${check.ok}`);
  await sleep(COPY_GAP_MS);
  const accountAfter = readStatus(ctx.workspaceDir, 's15-steady', run.nonce);
  const now = findKillTarget(procTable(), { self: process.pid });
  emitObservation('kill_without_page', asciiJson({ productLog: found.app ? productWebProcessLog(found.app.pid) : null, webProcess: { status: now.status, replaced: now.status === 'one' && found.target !== undefined && now.target.pid !== found.target.pid }, fixtureWentOn: accountBefore !== null && accountAfter !== null ? accountAfter.stdout > accountBefore.stdout : null }));
  await killByText(ctx, parts, run, { kill, rect, before });
  emitObservation('kill_way', `x11-text answered=${part.text?.cameBack === true}`);
  if (parts.ends.kill !== 'gone') parts.ends.kill = 'unread';
  return null;
}

async function cancelLeg(ctx, parts) {
  const run = await launch(ctx, 'cancel', 's15-steady');
  if (run.blocker) return run.blocker;
  const lead = await pollUntil(async () => lastOut(await ctx.script(PROGRESS_SCRIPT)) >= STEADY_LEAD, STEP_TIMEOUT_MS);
  emitObservation('cancel_lead_seen', lead !== null);
  const stopped = await stopAndRead(ctx, 'cancel', run, (source, args) => ctx.script(source, args), run.page);
  parts.ends.cancel = stopped.ended ? stopped.pid : 'unread';
  parts.cancel = { run: judgeCancel({ finals: stopped.finals, prompt: run.prompt, nonce: run.nonce, status: stopped.status, page: run.page }), stop: stopped.stop };
  printReading('cancel_final_reading', stopped.finals[0], { prompt: run.prompt, nonce: run.nonce, written: stopped.status === null || stopped.status.pending ? null : { out: stopped.status.stdout, err: stopped.status.stderr } });
  emitObservation('cancel', asciiJson(parts.cancel));
  return null;
}

/**
 * The five legs in order, against a session's page. Stops at the first
 * blocker; a steady fixture a blocker left running is named (by pid) so the
 * run says so. Every judged part lands in `parts` as soon as it is made.
 */
export async function runLegs(ctx, parts, legs = { malformedLeg, floodLeg, reloadLeg, cancelLeg, killLeg }) {
  // The kill leg last: a session it loses costs no other leg.
  const steps = [() => legs.malformedLeg(ctx, parts), () => legs.floodLeg(ctx, parts), () => legs.reloadLeg(ctx, parts), () => legs.cancelLeg(ctx, parts), () => legs.killLeg(ctx, parts)];
  for (const step of steps) {
    const blocker = await step();
    if (blocker !== null) return blocker;
  }
  return null;
}

/**
 * A registered fixture's pid and start time: as recorded at its launch, or,
 * when the scenario stopped before it could record them, from its own
 * account, found by the launch's mode and nonce (`account`). `null` when
 * neither says.
 */
function resolveFixture(fixture, account) {
  if (Number.isSafeInteger(fixture.pid)) return { pid: fixture.pid, starttime: fixture.starttime ?? null };
  const found = typeof account === 'function' && fixture.nonce !== undefined ? account(fixture) : null;
  return found === null || found === undefined ? null : { pid: found.pid, starttime: found.starttime };
}

/** `endLeftoverFixtures` with no wait, synchronously, for a signal or a crash: SIGKILL to each fixture still running. */
export function endLeftoverFixturesNow(fixtures, { stat = statOf, account = null, kill = (pid, signal) => process.kill(pid, signal) } = {}) {
  const ended = [];
  for (const fixture of fixtures) {
    const known = resolveFixture(fixture, account);
    if (known === null) {
      ended.push({ leg: fixture.leg, pid: null, signal: null, state: 'unfound' });
      continue;
    }
    if (pidState(stat(known.pid), known.starttime) !== 'alive') continue;
    let signal = null;
    try {
      kill(known.pid, 'SIGKILL');
      signal = 'SIGKILL';
    } catch {
      // Gone meanwhile.
    }
    ended.push({ leg: fixture.leg, pid: known.pid, signal, state: pidState(stat(known.pid), known.starttime) });
  }
  return ended;
}

/**
 * The scenario's last act, whatever happened: every fixture it registered
 * (by its nonce, before Start) that is still running, checked by its pid
 * and start time, is ended (SIGTERM, then SIGKILL after a bound); one whose
 * pid neither its launch nor its account gives is listed as `unfound`.
 * Returns what was done; printed as its own fact, apart from
 * `no_fixture_left`, which it never makes true.
 */
export async function endLeftoverFixtures(fixtures, { stat = statOf, account = null, kill = (pid, signal) => process.kill(pid, signal), pause = sleep } = {}) {
  const ended = [];
  for (const fixture of fixtures) {
    const known = resolveFixture(fixture, account);
    if (known === null) {
      ended.push({ leg: fixture.leg, pid: null, signal: null, state: 'unfound' });
      continue;
    }
    if (pidState(stat(known.pid), known.starttime) !== 'alive') continue;
    let state = 'alive';
    let signal = null;
    for (const next of ['SIGTERM', 'SIGKILL']) {
      try {
        kill(known.pid, next);
        signal = next;
      } catch {
        // Gone meanwhile.
      }
      for (let tries = 0; tries < 20; tries += 1) {
        state = pidState(stat(known.pid), known.starttime);
        if (state !== 'alive') break;
        await pause(150);
      }
      if (state !== 'alive') break;
    }
    ended.push({ leg: fixture.leg, pid: known.pid, signal, state });
  }
  return ended;
}

async function main() {
  const [baseUrl, applicationPath, fixturePath, workspaceArg] = process.argv.slice(2);
  if (!baseUrl || !applicationPath || !fixturePath || !workspaceArg) {
    process.stderr.write('usage: vp-s15-scenario.mjs <baseUrl> <applicationPath> <fixturePath> <workspaceDir>\n');
    process.exitCode = 2;
    return;
  }
  // AV1/AV2 already ran in vp-s15-linux.sh. `ends` is each leg's fixture.
  const parts = { identityGated: true, manifests: {}, ends: {}, kill: {} };
  const fixtures = [];
  let workspaceDir;
  // A registered fixture's account, found by its launch's mode and nonce.
  const accountOf = (fixture) => (workspaceDir === undefined ? null : readStatus(workspaceDir, fixture.mode, fixture.nonce));
  let leftoversDone = false;
  const printLeftovers = (ended) => {
    leftoversDone = true;
    emitObservation('harness_ended_fixtures', asciiJson(ended));
  };
  let blocker = null;
  let folded = false;
  const foldOnce = () => {
    if (folded) return;
    folded = true;
    // On a signal there is no time to wait: any fixture still running is killed at once.
    if (!leftoversDone) printLeftovers(endLeftoverFixturesNow(fixtures, { account: accountOf }));
    for (const [key, value] of Object.entries(buildFacts(parts))) emitObservation(key, value);
    if (blocker !== null) emit('blocker', blocker);
  };
  const onUncaught = (error) => {
    blocker = `unexpected-error: ${describeFailure(error)}`;
    foldOnce();
    process.exit(1);
  };
  process.on('uncaughtException', onUncaught);
  process.on('unhandledRejection', onUncaught);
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

  try {
    workspaceDir = realpathSync(workspaceArg);
  } catch (error) {
    blocker = `workspace-unreadable: ${describeFailure(error)}`;
    foldOnce();
    detach();
    process.exitCode = 2;
    return;
  }
  for (const mode of Object.keys(EXPECTED_MANIFESTS)) {
    parts.manifests[mode] = manifestMatches(mode, readManifest(fixturePath, workspaceDir, mode));
  }
  emitObservation('fixture_manifests', asciiJson(parts.manifests));
  emitObservation('unobservable_leg', 'supervisor-channel-bound reason=seen-only-through-the-drops-the-page-reports');
  emitObservation('unobservable_leg', 'kept-run-byte-bound reason=the-flood-lines-are-small-so-the-2000-frame-bound-binds-first');

  process.exitCode = await runScenarioSession({
    baseUrl,
    applicationPath,
    emit,
    body: async (sessionId) => {
      const ctx = { baseUrl, sessionId, fixturePath, workspaceDir, fixtures, script: (source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), 'script') };
      try {
        await sizeWindow(ctx);
        blocker = await pickWorkspace(ctx, workspaceDir);
        if (blocker !== null) return;
        blocker = await approveFixture(ctx, fixturePath);
        if (blocker !== null) return;
        // The approvals list fetches once on mount: reload so the approval is listed.
        await refreshPage(baseUrl, sessionId);
        if ((await waitForElement(ctx, 'css selector', '#agent-adapter', ELEMENT_READY_TIMEOUT_MS)) === null) {
          blocker = 'adapter-select-not-found-after-refresh';
          return;
        }
        emitObservation('approvals_loaded', await pollUntil(async () => loadedApprovalCount(await ctx.script(APPROVALS_COUNT_SCRIPT)), STEP_TIMEOUT_MS));
        blocker = await runLegs(ctx, parts);
      } catch (error) {
        blocker = `unexpected-error: ${describeFailure(error)}`;
      } finally {
        printLeftovers(await endLeftoverFixtures(fixtures, { account: accountOf }));
        foldOnce();
      }
    },
  });
  foldOnce();
  detach();
}

// Only run when executed directly, never when imported.
if (process.argv[1] !== undefined && pathToFileURL(process.argv[1]).href === import.meta.url) {
  await main();
}

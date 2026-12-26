#!/usr/bin/env node
// VP-S17 scenario orchestrator (desktop-stack-verification-plan.md, catalog
// row VP-S17: "Handoff interruption on each OS"; procedure: interrupt at
// prepare, publish, claim, import, switch and cleanup; pass: "Recoverable or
// explicitly `uncertain`; never false completion"; evidence: "Interruption
// matrix"). This step of the harness runs the PUBLISH and CLAIM phases, each
// interrupted twice (before the remote service ran, and after it ran but
// before its answer ended), plus the kill-and-relaunch proof every phase
// stands on. Prepare, import, switch and cleanup are printed as unobserved.
//
// How an interruption is made: the clones' `core.sshCommand` is
// `vp-s17-standin.sh <marks-dir>` (see vp-s17-linux.sh), which runs the Git
// service locally and, when a marker file exists, hangs before or after it.
// The scenario arms the marker, clicks the panel's button, waits for the
// stand-in's own log line (the proof the step was in flight), SIGKILLs the
// packaged app (`omnifrons-shell`), ends the hung stand-in, and relaunches
// the app through a NEW WebDriver session. After the relaunch it reads what
// the panel says, what the remote and the local refs hold, retries through
// the path the product offers, and reads again.
//
// Retry paths. Claim: the panel's own List remote -> Preview -> Claim. Publish:
// the panel offers no publish after a restart (the preview that carries the
// Publish button is gone; the Sent list offers Cancel only), so the retry is a
// DIAGNOSTIC direct `handoff_publish` call from the page, labelled
// `retry_path value=direct-ipc` -- the command the sentence "publish again to
// resume it" refers to, not a click on the panel.
//
// Prints observations only (`observation=`/`gate=`/`blocker=` lines); no
// outcome word is chosen here: `derive_handoff_interruption`
// (tools/evidence-validator) is the only place a result exists.
//
// Invoked as `node vp-s17-scenario.mjs <baseUrl> <applicationPath>
// <senderDir> <receiverDir> <bareDir> <marksDir>` by `vp-s17-linux.sh`, after
// its AV1/AV2 gate. Env: VP001_S17_BOOKMARKS_FILE (the GTK bookmarks file the
// driver seeded, rewritten here before each chooser so Alt+1 lands on the
// right clone; unset when the driver skipped seeding).

import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';

import { runScenarioSession, withDeadline } from './scenario-session.mjs';
import {
  clickElement,
  createSession,
  deleteSession,
  executeScript,
  findElement,
  getElementText,
  refreshPage,
  sendKeysToElement,
} from './webdriver-session.mjs';
import { driveChooserWithPath, WORKSPACE_CHOOSER_STRATEGIES } from './vp-s6-xdotool.mjs';
import {
  claimedRowKind,
  classifyCleanup,
  classifyClaim,
  classifyImport,
  classifyPrepare,
  classifyPublish,
  classifySwitch,
  combineVariants,
  findSentRow,
  landedWithKill,
    matrixLines,
  parseApprovedId,
  parseManagedRefIds,
  parseMemoryState,
  parsePendingImport,
  parsePendingSwitchRow,
  pendingSwitches,
  phasesNotRun,
  prepareReadBack,
  parseStandinLog,
  standinEventSeen,
  windowLanded,
} from './vp-s17-observations.mjs';

function emit(key, value) {
  process.stdout.write(`${key}=${value}\n`);
}

const json = (value) => JSON.stringify(value);

// -- Bounds. Nothing here retries a step; each is one bounded wait. --

const POLL_INTERVAL_MS = 250;
const ELEMENT_READY_TIMEOUT_MS = 10_000;
const CHOOSER_TIMEOUT_MS = 15_000;
const STEP_TIMEOUT_MS = 60_000;
/** A push reaches the remote under a 120 s Git deadline (HTP-001 D2); a clean one here takes seconds. */
const REMOTE_STEP_TIMEOUT_MS = 90_000;
const HANG_LOG_TIMEOUT_MS = 40_000;
const KILL_GONE_TIMEOUT_MS = 10_000;
const DIRECT_CALL_TIMEOUT_MS = 90_000;
const SETTLE_MS = 1_000;

const HANDOFF = "//section[@aria-label='Handoff']";
const AGENT_SECTION = "//section[@aria-label='Agent']";
const SHELL_COMM = 'omnifrons-shell';

async function pollUntil(checkFn, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    // A rejection (e.g. "no such element" while the page renders) means "not
    // ready yet", like a falsy result; the bound turns a stuck check into a blocker.
    let result;
    try {
      result = await checkFn();
    } catch {
      result = null;
    }
    if (result) return result;
    if (Date.now() >= deadline) return null;
    await new Promise((resolve) => setTimeout(resolve, POLL_INTERVAL_MS));
  }
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// -- Page scripts. --

const SNAPSHOT_SCRIPT = `
  const root = document.querySelector('section[aria-label="Handoff"]');
  if (!root) { return null; }
  const textOf = (selector) => { const node = root.querySelector(selector); return node ? node.textContent : null; };
  const rowsOf = (label) => {
    const list = root.querySelector('ul[aria-label="' + label + '"]');
    if (!list) { return null; }
    return Array.from(list.children).map((item) => {
      const buttons = Array.from(item.querySelectorAll('button')).map((node) => node.getAttribute('aria-label') || node.textContent.trim());
      const clone = item.cloneNode(true);
      clone.querySelectorAll('button').forEach((node) => node.remove());
      return { text: clone.textContent, buttons };
    });
  };
  const paragraphs = Array.from(root.querySelectorAll('p')).map((node) => node.textContent);
  const alertNode = root.querySelector('[role="alert"]');
  const statusNode = root.querySelector('[role="status"]');
  return {
    alert: alertNode ? alertNode.textContent : null,
    busy: statusNode ? statusNode.textContent : null,
    preview: Boolean(root.querySelector('section[aria-label="Handoff preview"]')),
    approval: textOf('p[aria-label="Approval"]'),
    published: textOf('p[aria-label="Published"]'),
    claimedParagraph: textOf('p[aria-label="Claimed"]'),
    consentSection: Boolean(root.querySelector('section[aria-label="Remote consent"]')),
    consentGranted: paragraphs.some((text) => /consent granted\\.$/.test(text)),
    confirmedNote: paragraphs.includes('Confirmed for this handoff.'),
    received: Boolean(root.querySelector('section[aria-label="Received handoff"]')),
    sent: rowsOf('Sent handoff list'),
    remote: rowsOf('Remote handoff list'),
    claimedList: rowsOf('Claimed handoff list'),
    claimedUnavailable: textOf('p[aria-label="Claimed handoffs unavailable"]'),
    buttons: Array.from(root.querySelectorAll('button')).map((node) => ({
      text: node.textContent.trim(),
      aria: node.getAttribute('aria-label'),
      disabled: node.disabled,
    })),
  };
`;

// Every alert, status and error-banner text in the whole document, not only
// the Handoff section: a refusal the panel shows elsewhere is still evidence.
const ALERTS_SCRIPT = `
  const nodes = Array.from(document.querySelectorAll('[role="alert"], [role="status"], [data-testid*="error"], [aria-label*="rror"]'));
  return nodes.map((node) => ({ role: node.getAttribute('role'), label: node.getAttribute('aria-label'), text: node.textContent.slice(0, 300) }));
`;

const SELECT_ADAPTER_SCRIPT = `
  const select = document.querySelector('#agent-adapter');
  if (!select) { return null; }
  const values = Array.from(select.options).map((option) => option.value).filter((value) => value !== '');
  if (values.length === 0) { return null; }
  select.value = values.includes('claude-code') ? 'claude-code' : values[0];
  select.dispatchEvent(new Event('change', { bubbles: true }));
  return select.value;
`;

// An XPath-addressed scroll: a button below the fold is not interactable for a
// WebDriver click (the VP-S16 lesson), and an element reference is not
// needed to find it again.
const SCROLL_XPATH_SCRIPT = `
  const node = document.evaluate(arguments[0], document, null, XPathResult.FIRST_ORDERED_NODE_TYPE, null).singleNodeValue;
  if (!node) { return false; }
  node.scrollIntoView({ block: 'center' });
  return true;
`;

const CLICK_XPATH_IN_PAGE_SCRIPT = `
  const node = document.evaluate(arguments[0], document, null, XPathResult.FIRST_ORDERED_NODE_TYPE, null).singleNodeValue;
  if (!node) { return false; }
  node.click();
  return true;
`;

// `window.__TAURI_INTERNALS__.invoke` cannot be wrapped (non-writable, VP-S16);
// calling it is fine. The result is read back by name.
const DIRECT_CALL_SCRIPT = `
  const name = arguments[0];
  window.__vpS17Direct = window.__vpS17Direct || {};
  const entry = { settled: 'pending', startedAt: Date.now() };
  window.__vpS17Direct[name] = entry;
  try {
    window.__TAURI_INTERNALS__.invoke(arguments[1], arguments[2]).then(
      (value) => { entry.settled = 'resolved'; entry.value = value; },
      (error) => { entry.settled = 'rejected'; entry.error = error; },
    );
  } catch (error) { entry.settled = 'threw'; entry.error = String(error); }
  return true;
`;

const READ_DIRECT_CALL_SCRIPT = `
  const entry = window.__vpS17Direct && window.__vpS17Direct[arguments[0]];
  return entry ? { settled: entry.settled, value: entry.value, error: entry.error } : null;
`;

// -- Fixture and process helpers (the harness's own reads; the product is never asked). --

let fixture = null; // { baseUrl, applicationPath, sender, receiver, bare, marks, bookmarks }

function git(dir, args) {
  return execFileSync('git', ['-C', dir, ...args], { encoding: 'utf8', timeout: 20_000 });
}

/** The managed refs the bare remote holds, as handoff ids. */
function remoteRefIds() {
  return parseManagedRefIds(git(fixture.bare, ['for-each-ref', '--format=%(objectname) %(refname)', 'refs/omnifrons/handoffs/']));
}

function localRefIds(dir) {
  return parseManagedRefIds(git(dir, ['for-each-ref', '--format=%(objectname) %(refname)', 'refs/omnifrons/handoffs/']));
}

/** Removes every managed ref from the bare remote, so the next phase starts from a known remote. */
function resetRemoteRefs() {
  const refs = git(fixture.bare, ['for-each-ref', '--format=%(refname)', 'refs/omnifrons/']).split('\n').filter(Boolean);
  for (const ref of refs) git(fixture.bare, ['update-ref', '-d', ref]);
  emit('gate', `fixture-remote-reset removed=${refs.length}`);
}

/** Whether `id` is a registered worktree of the receiver whose directory exists. */
function receiverWorktreePresent(id) {
  const path = join(dirname(fixture.receiver), `${basename(fixture.receiver)}-handoffs`, id);
  const listed = git(fixture.receiver, ['worktree', 'list', '--porcelain'])
    .split('\n')
    .some((line) => line === `worktree ${path}`);
  return listed && existsSync(path);
}

/** The receiver-side store files naming this handoff (file names only; the content is the product's). */
function receiverLedger(id) {
  const found = [];
  const walk = (dir, depth) => {
    if (depth > 6) return;
    let entries;
    try {
      entries = readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      const path = join(dir, entry.name);
      if (entry.isDirectory()) walk(path, depth + 1);
      else if (entry.name.includes(id)) found.push(path.replace(`${process.env.HOME}/`, '~/'));
    }
  };
  walk(join(process.env.HOME ?? '', '.local', 'share'), 0);
  return found;
}

function standinEvents() {
  const path = join(fixture.marks, 'standin.log');
  return existsSync(path) ? parseStandinLog(readFileSync(path, 'utf8')) : [];
}

function arm(kind, service) {
  writeFileSync(join(fixture.marks, `${kind}-${service}`), '');
  emit('gate', `standin-armed marker=${kind}-${service}`);
}

function disarmAll() {
  for (const name of readdirSync(fixture.marks)) {
    if (name.startsWith('hang-')) rmSync(join(fixture.marks, name), { force: true });
  }
}

/** Every process whose `comm` is `name`, read from /proc (no pattern is matched against a command line). */
function pidsByComm(name) {
  const pids = [];
  for (const entry of readdirSync('/proc')) {
    if (!/^\d+$/u.test(entry)) continue;
    try {
      if (readFileSync(`/proc/${entry}/comm`, 'utf8').trim() === name) pids.push(Number(entry));
    } catch {
      // The process ended between the listing and the read.
    }
  }
  return pids;
}

/** SIGKILL the packaged app. Returns what was observed; never throws. */
async function killApp(label) {
  const pids = pidsByComm(SHELL_COMM);
  for (const pid of pids) {
    try {
      process.kill(pid, 'SIGKILL');
    } catch {
      // Already gone.
    }
  }
  const gone = pids.length > 0 && (await pollUntil(() => (pids.every((pid) => !existsSync(`/proc/${pid}`)) ? true : null), KILL_GONE_TIMEOUT_MS)) === true;
  emit('observation', `${label}_app_killed pids=${json(pids)} signal=SIGKILL gone=${gone}`);
  return { killed: pids.length > 0 && gone };
}

/**
 * Folds the kill's own result into an interruption: it counts as landed only
 * when the app process was found and gone, whatever the stand-in's log said
 * of the window. Printed beside the window line, which keeps its meaning.
 */
function withKillResult(label, landing, kill) {
  const landed = landedWithKill(landing.landed, kill);
  emit('observation', `${label}_kill_confirmed value=${kill?.killed === true}`);
  emit('observation', `${label}_interruption_landed_with_kill value=${landed}`);
  return { ...landing, landed, killed: kill?.killed === true };
}

/** Ends the stand-in processes left hanging by the kill: only pids the stand-in itself recorded, and only while still `sleep`. */
function reapStandins(label) {
  let ended = 0;
  for (const name of readdirSync(fixture.marks)) {
    if (!/^standin-\d+\.pid$/u.test(name)) continue;
    const pid = Number(readFileSync(join(fixture.marks, name), 'utf8').trim());
    try {
      if (readFileSync(`/proc/${pid}/comm`, 'utf8').trim() === 'sleep') {
        process.kill(pid, 'SIGKILL');
        ended += 1;
      }
    } catch {
      // Not running any more.
    }
    rmSync(join(fixture.marks, name), { force: true });
  }
  disarmAll();
  emit('observation', `${label}_standin_hangs_ended value=${ended}`);
}

// -- One WebDriver session's helpers. --

function makeUi(baseUrl, sessionId) {
  const script = (label, source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), label);
  const wait = (xpath, ms = ELEMENT_READY_TIMEOUT_MS) => pollUntil(() => findElement(baseUrl, sessionId, 'xpath', xpath), ms);

  const ui = {
    script,
    wait,
    snapshot: () => script('snapshot', SNAPSHOT_SCRIPT),
    /** Polls the panel snapshot until `predicate(snapshot)` returns something truthy. */
    until: (predicate, ms = STEP_TIMEOUT_MS) =>
      pollUntil(async () => {
        const snap = await script('snapshot', SNAPSHOT_SCRIPT);
        return snap === null ? null : predicate(snap);
      }, ms),
    /** Scrolled WebDriver click; an in-page click if the WebDriver one is refused. Returns the strategy used, or null. */
    async click(xpath) {
      const element = await wait(xpath);
      if (element === null) return null;
      await script('scroll', SCROLL_XPATH_SCRIPT, [xpath]);
      try {
        await withDeadline(clickElement(baseUrl, sessionId, element), 'click');
        return 'webdriver';
      } catch {
        return (await script('click-in-page', CLICK_XPATH_IN_PAGE_SCRIPT, [xpath])) ? 'in-page' : null;
      }
    },
    async direct(name, command, args, timeoutMs = DIRECT_CALL_TIMEOUT_MS) {
      await script('direct-start', DIRECT_CALL_SCRIPT, [name, command, args]);
      const settled = await pollUntil(async () => {
        const read = await script('direct-read', READ_DIRECT_CALL_SCRIPT, [name]);
        return read !== null && read.settled !== 'pending' ? read : null;
      }, timeoutMs);
      return settled ?? { settled: 'pending', error: 'no answer within the bound' };
    },
  };
  return ui;
}

const button = (text) => `${HANDOFF}//button[normalize-space(.)='${text}']`;
const buttonStarting = (text) => `${HANDOFF}//button[starts-with(normalize-space(.), '${text}')]`;
const buttonLabelled = (label) => `${HANDOFF}//button[@aria-label='${label}']`;

/** What the panel shows right now: busy text, alerts anywhere, which controls are enabled, and the rows of each list. */
async function describePanel(ui, label) {
  const snap = await ui.snapshot().catch(() => null);
  const alerts = await ui.script('alerts', ALERTS_SCRIPT).catch(() => null);
  emit(
    'observation',
    `${label}_panel value=${json({
      busy: snap?.busy ?? null,
      alert: snap?.alert ?? null,
      alertsAnywhere: alerts,
      received: snap?.received ?? null,
      consentSection: snap?.consentSection ?? null,
      remoteRows: snap?.remote?.map((row) => ({ text: row.text, buttons: row.buttons })) ?? null,
      claimedRows: snap?.claimedList?.map((row) => row.text) ?? null,
      enabledButtons: snap?.buttons?.filter((b) => !b.disabled).map((b) => b.aria ?? b.text) ?? null,
      disabledButtons: snap?.buttons?.filter((b) => b.disabled).map((b) => b.aria ?? b.text) ?? null,
    })}`,
  );
  return snap;
}

/** An error as the page saw it: the shell's `{ code, message }` or a plain string. */
function errorCode(error) {
  if (error === null || error === undefined) return null;
  if (typeof error === 'string') return error;
  return error.code ?? error.message ?? json(error);
}

async function setBookmark(dir) {
  if (fixture.bookmarks === null) return;
  writeFileSync(fixture.bookmarks, `file://${dir}\n`);
}

async function pickWorkspace(ui, dir) {
  const pick = await ui.wait(`${AGENT_SECTION}//button[text()='Pick workspace']`);
  if (pick === null) return 'pick-workspace-button-not-found';
  await setBookmark(dir);
  if ((await ui.click(`${AGENT_SECTION}//button[text()='Pick workspace']`)) === null) return 'pick-workspace-click-failed';
  driveChooserWithPath('Select Folder', dir, CHOOSER_TIMEOUT_MS, { emit, strategies: WORKSPACE_CHOOSER_STRATEGIES });
  const confirmed = await ui.wait(`${AGENT_SECTION}//p[starts-with(normalize-space(.), 'Workspace:')]`, CHOOSER_TIMEOUT_MS);
  return confirmed === null ? 'workspace-chooser-timeout' : null;
}

/** Makes `dir` the workspace and selects an adapter; returns a blocker name or null. */
async function openWorkspace(ui, baseUrl, sessionId, dir, label) {
  const shown = await ui.wait(`${AGENT_SECTION}//p[starts-with(normalize-space(.), 'Workspace:')]`, 4_000);
  const text = shown === null ? null : await getElementText(baseUrl, sessionId, shown);
  emit('observation', `${label}_workspace_on_launch value=${json(text)}`);
  if (text === null || !text.includes(dir)) {
    const blocker = await pickWorkspace(ui, dir);
    if (blocker !== null) return blocker;
  }
  const adapter = await pollUntil(() => ui.script('select-adapter', SELECT_ADAPTER_SCRIPT), ELEMENT_READY_TIMEOUT_MS);
  if (adapter === null) return 'adapter-select-not-found';
  const workspaceNode = await ui.wait(`${AGENT_SECTION}//p[starts-with(normalize-space(.), 'Workspace:')]`, ELEMENT_READY_TIMEOUT_MS);
  const shownWorkspace = workspaceNode === null ? null : await getElementText(baseUrl, sessionId, workspaceNode);
  const isTarget = shownWorkspace !== null && shownWorkspace.includes(dir);
  emit('observation', `${label}_workspace_shown value=${json(shownWorkspace)} is_target=${isTarget}`);
  if (!isTarget) return 'workspace-not-target';
  emit('gate', `workspace-ready label=${label} adapter=${adapter}`);
  const handoffReady = await ui.wait(button('Prepare handoff'));
  if (handoffReady === null) return 'handoff-section-not-found';
  await sleep(SETTLE_MS); // the claimed list is read when the section mounts
  return null;
}

// -- Handoff panel flows. Each returns `{ blocker }` (a name) or its result. --

/** Writes a new line into the sender's tracked file so each handoff carries its own change. */
function changeSenderFile(label) {
  writeFileSync(join(fixture.sender, 'a.txt'), `a\nchange for ${label}\n`);
}

async function prepareAndApprove(ui) {
  if ((await ui.click(button('Prepare handoff'))) === null) return { blocker: 'prepare-click-failed' };
  const ready = await ui.until((snap) =>
    snap.preview && snap.buttons.some((b) => b.text === 'Approve handoff' && !b.disabled)
      ? { ok: true }
      : snap.alert
        ? { alert: snap.alert }
        : null,
  );
  if (ready === null) return { blocker: 'prepare-timeout' };
  if (ready.alert !== undefined) return { blocker: `prepare-alert: ${ready.alert}` };
  if ((await ui.click(button('Approve handoff'))) === null) return { blocker: 'approve-click-failed' };
  const approved = await ui.until((snap) => (snap.approval ? { text: snap.approval } : snap.alert ? { alert: snap.alert } : null));
  if (approved === null) return { blocker: 'approve-timeout' };
  if (approved.alert !== undefined) return { blocker: `approve-alert: ${approved.alert}` };
  const id = parseApprovedId(approved.text);
  return id === null ? { blocker: `approve-unparsed: ${approved.text}` } : { id };
}

/** Grants the remote consent if the panel asks, then confirms the public remote for this handoff. */
async function consentAndConfirm(ui) {
  let snap = await ui.snapshot();
  if (snap !== null && !snap.consentGranted) {
    if (snap.buttons.some((b) => b.text === 'Check remote consent')) {
      await ui.click(button('Check remote consent'));
      snap = await ui.until((s) => (s.consentSection || s.consentGranted ? s : null), STEP_TIMEOUT_MS);
    }
    if (snap !== null && snap.consentSection) {
      await ui.click(buttonStarting('Allow Git to reach'));
      snap = await ui.until((s) => (s.consentGranted ? s : null), STEP_TIMEOUT_MS);
    }
  }
  if (snap === null || !snap.consentGranted) return { blocker: 'consent-not-granted' };
  if ((await ui.click(buttonStarting('Confirm publishing to'))) === null) return { blocker: 'confirm-click-failed' };
  const confirmed = await ui.until((s) => (s.confirmedNote ? s : null), STEP_TIMEOUT_MS);
  return confirmed === null ? { blocker: 'confirm-timeout' } : {};
}

/** Prepares, approves, grants consent and confirms: a handoff ready for the Publish click. */
async function readyToPublish(ui, label) {
  changeSenderFile(label);
  const prepared = await prepareAndApprove(ui);
  if (prepared.blocker !== undefined) return prepared;
  const confirmed = await consentAndConfirm(ui);
  if (confirmed.blocker !== undefined) return confirmed;
  const publishable = await ui.until((s) => s.buttons.some((b) => b.text === 'Publish handoff' && !b.disabled), STEP_TIMEOUT_MS);
  if (publishable === null) return { blocker: 'publish-button-not-enabled' };
  return { id: prepared.id };
}

async function publishAndWait(ui) {
  if ((await ui.click(button('Publish handoff'))) === null) return { blocker: 'publish-click-failed' };
  const done = await ui.until((s) => (s.published ? { text: s.published } : s.alert ? { alert: s.alert } : null), REMOTE_STEP_TIMEOUT_MS);
  if (done === null) return { blocker: 'publish-timeout' };
  return done.alert === undefined ? { text: done.text } : { blocker: `publish-alert: ${done.alert}` };
}

async function readSentRows(ui) {
  await ui.click(button('Show sent handoffs'));
  await sleep(300);
  await ui.until((s) => (s.busy === null && s.sent !== null ? s : null), STEP_TIMEOUT_MS);
  const snap = await ui.snapshot();
  return snap?.sent ?? null;
}

/** The remote list; grants the consent the panel asks for and lists again. Returns `{ rows, alert }`. */
async function readRemoteRows(ui) {
  for (let attempt = 0; attempt < 2; attempt += 1) {
    await ui.click(button('List remote handoffs'));
    await sleep(300);
    const snap = await ui.until((s) => (s.busy === null ? s : null), STEP_TIMEOUT_MS);
    if (snap !== null && snap.consentSection && attempt === 0) {
      await ui.click(buttonStarting('Allow Git to reach'));
      await ui.until((s) => (s.consentGranted ? s : null), STEP_TIMEOUT_MS);
      continue;
    }
    return { rows: snap?.remote ?? null, alert: snap?.alert ?? null };
  }
  return { rows: null, alert: null };
}

async function readClaimedRows(ui) {
  await sleep(SETTLE_MS);
  const snap = await ui.until((s) => (s.busy === null ? s : null), STEP_TIMEOUT_MS);
  return { rows: snap?.claimedList ?? null, unavailable: snap?.claimedUnavailable ?? null };
}

// -- Phases. --

/** Waits for the stand-in's own line proving the step was in flight, then reads how far the remote had got. */
async function landInterruption({ label, variant, id, service, since, expectRemoteRefAfter }) {
  const event = `hang-${variant}`;
  const hangLogged = (await pollUntil(() => (standinEventSeen(standinEvents(), service, event, since) ? true : null), HANG_LOG_TIMEOUT_MS)) === true;
  const remoteRefPresent = remoteRefIds().includes(id);
  const landed = windowLanded(variant, { hangLogged, remoteRefPresent, expectRemoteRefAfter });
  const events = standinEvents().slice(since).map((entry) => `${entry.service}:${entry.event}`);
  emit('observation', `${label}_standin_events value=${json(events)}`);
  emit('observation', `${label}_remote_ref_at_kill value=${remoteRefPresent}`);
  emit('observation', `${label}_interruption_landed value=${landed}`);
  return { hangLogged, remoteRefPresent, landed };
}

/** Publish, interrupted: prepare, approve, consent and confirm, arm the stand-in, click Publish, kill the app. */
async function interruptPublish(ui, variant, run) {
  const label = `publish_${variant}`;
  const ready = await readyToPublish(ui, label);
  if (ready.blocker !== undefined) return { blocker: ready.blocker };
  const since = standinEvents().length;
  arm(`hang-${variant}`, 'receive-pack');
  if ((await ui.click(button('Publish handoff'))) === null) return { blocker: 'publish-click-failed' };
  const landing = await landInterruption({ label, variant, id: ready.id, service: 'receive-pack', since, expectRemoteRefAfter: true });
  const panel = await ui.snapshot().catch(() => null);
  emit('observation', `${label}_panel_before_kill value=${json({ busy: panel?.busy ?? null, published: panel?.published ?? null })}`);
  run.killed = true;
  const kill = await killApp(label);
  reapStandins(label);
  return { id: ready.id, variant, ...withKillResult(label, landing, kill) };
}

/**
 * Resumes an interrupted publish. When the Sent row offers a `Publish again
 * <id>` button (the panel's own path, once it exists) it is clicked and the
 * answer read from the panel; otherwise the command is called directly as a
 * diagnostic. Either way the path used is printed.
 */
async function retryPublish(ui, id, label) {
  const record = (name, read) =>
    emit('observation', `${label}_${name} value=${json({ settled: read.settled, value: read.value ?? null, error: errorCode(read.error) })}`);
  const rows = await readSentRows(ui);
  const offered = findSentRow(rows, id)?.buttons.find((name) => name === `Publish again ${id}`) ?? null;
  if (offered !== null) {
    emit('observation', `${label}_retry_path value=panel-publish-again`);
    if ((await ui.click(buttonLabelled(offered))) === null) return { attempted: false, settled: 'not-clicked', errorCode: 'publish-again-click-failed' };
    await sleep(300);
    const snap = await ui.until((s) => (s.busy === null ? s : null), REMOTE_STEP_TIMEOUT_MS);
    const alert = snap?.alert ?? null;
    emit('observation', `${label}_retry_answer value=${json({ alert, busy: snap === null ? 'still busy' : null })}`);
    return {
      attempted: true,
      settled: snap === null ? 'pending' : alert === null ? 'resolved' : 'rejected',
      errorCode: alert === null ? null : /uncertain|needs review/iu.test(alert) ? 'handoff-uncertain' : alert,
    };
  }
  emit('observation', `${label}_retry_path value=direct-ipc`);
  let read = await ui.direct(`${label}-publish-1`, 'handoff_publish', { handoffId: id });
  record('retry_publish_1', read);
  let code = read.settled === 'rejected' ? errorCode(read.error) : null;
  if (code === 'public-remote-unconfirmed') {
    const confirm = await ui.direct(`${label}-confirm`, 'handoff_confirm_public_remote', { handoffId: id }, 30_000);
    record('retry_confirm', confirm);
    read = await ui.direct(`${label}-publish-2`, 'handoff_publish', { handoffId: id });
    record('retry_publish_2', read);
    code = read.settled === 'rejected' ? errorCode(read.error) : null;
  }
  return { attempted: true, settled: read.settled, errorCode: code };
}

async function observePublish(ui, rec) {
  const label = `publish_${rec.variant}`;
  const readBack = async (stage) => {
    const rows = await readSentRows(ui);
    const row = findSentRow(rows, rec.id);
    const remoteRefPresent = remoteRefIds().includes(rec.id);
    emit('observation', `${label}_${stage}_row value=${json(row === null ? null : { state: row.state, reason: row.reason, buttons: row.buttons, text: row.text })}`);
    emit('observation', `${label}_${stage}_remote_ref_present value=${remoteRefPresent}`);
    emit('observation', `${label}_${stage}_local_ref_present value=${localRefIds(fixture.sender).includes(rec.id)}`);
    return { read: rows !== null, row, remoteRefPresent };
  };
  const afterRelaunch = await readBack('after_relaunch');
  const retry = await retryPublish(ui, rec.id, label);
  const afterRetry = await readBack('after_retry');
  const reading = classifyPublish({ landed: rec.landed, afterRelaunch, retry, afterRetry });
  emit('observation', `${label}_reading value=${json(reading)}`);
  return reading;
}

/** Claim, interrupted: list, preview, arm the stand-in, click Claim, kill the app. */
/** The receiving clone as Git sees it: what the preview's fetch depends on. */
function describeReceiver(label) {
  const read = (...args) => {
    try {
      return git(fixture.receiver, args).trim();
    } catch (error) {
      return `unreadable: ${error instanceof Error ? error.message.split('\n')[0] : String(error)}`;
    }
  };
  emit(
    'observation',
    `${label}_receiver_git value=${json({
      toplevel: read('rev-parse', '--show-toplevel'),
      remoteUrl: read('remote', 'get-url', 'origin'),
      sshCommandUsesStandin: read('config', '--get', 'core.sshCommand').includes('vp-s17-standin.sh'),
      sshVariant: read('config', '--get', 'ssh.variant'),
      upstream: read('rev-parse', '--abbrev-ref', '@{upstream}'),
      receivedRefs: read('for-each-ref', '--format=%(refname)', 'refs/omnifrons/received/'),
    })}`,
  );
}

/** Diagnostic only: the two commands the panel's Preview rests on, called directly and polled in the page. */
async function diagnoseDirect(ui, label, managedRef) {
  const record = (name, read) =>
    emit('observation', `${label}_direct_${name} value=${json({ settled: read.settled, value: read.value ?? null, error: read.error ?? null })}`);
  record('list_remote', await ui.direct(`${label}-list-remote`, 'handoff_list_remote', {}, 60_000));
  if (managedRef !== undefined) {
    record('receive_preview', await ui.direct(`${label}-receive-preview`, 'handoff_receive_preview', { managedRef }, 130_000));
  }
}

/** Waits for the Received handoff section, printing the panel every few seconds so a stall shows where it is. */
async function waitForPreview(ui, label) {
  const deadline = Date.now() + STEP_TIMEOUT_MS;
  for (let sample = 0; Date.now() < deadline; sample += 1) {
    const snap = await ui.snapshot().catch(() => null);
    if (snap !== null && snap.alert) return { alert: snap.alert };
    // The Received section can be on screen while the preview is still
    // running (run 51948528422: `received: true` with `busy: previewing`, and
    // Claim stayed disabled), so the preview counts as done only once the
    // panel is no longer busy.
    if (snap !== null && snap.received && !snap.busy) return { ok: true };
    if (sample % 20 === 0) await describePanel(ui, `${label}_preview_wait_${sample / 20}`);
    await sleep(POLL_INTERVAL_MS);
  }
  await describePanel(ui, `${label}_preview_wait_end`);
  return null;
}

/** Claim, interrupted: list, preview, arm the stand-in, click Claim, kill the app. */
async function interruptClaim(ui, variant, handoff, run) {
  const label = `claim_${variant}`;
  const { id, managedRef } = handoff;
  describeReceiver(label);
  const listed = await readRemoteRows(ui);
  await describePanel(ui, `${label}_after_list_remote`);
  if (!(listed.rows ?? []).some((row) => row.text.startsWith(id))) return { blocker: `claim-handoff-not-listed alert=${json(listed.alert)}` };
  const since = standinEvents().length;
  if ((await ui.click(buttonLabelled(`Preview ${id}`))) === null) return { blocker: 'preview-click-failed' };
  const previewed = await waitForPreview(ui, label);
  emit('observation', `${label}_standin_events_during_preview value=${json(standinEvents().slice(since).map((entry) => `${entry.service}:${entry.event}`))}`);
  if (previewed === null || previewed.alert !== undefined) {
    await describePanel(ui, `${label}_preview_failed`);
    await diagnoseDirect(ui, label, managedRef);
    emit('observation', `${label}_standin_events_after_diagnostics value=${json(standinEvents().slice(since).map((entry) => `${entry.service}:${entry.event}`))}`);
    return { blocker: `preview-failed alert=${json(previewed?.alert ?? null)}` };
  }
  await describePanel(ui, `${label}_after_preview`);
  const claimSince = standinEvents().length;
  arm(`hang-${variant}`, 'receive-pack');
  if ((await ui.click(button('Claim handoff'))) === null) return { blocker: 'claim-click-failed' };
  const landing = await landInterruption({ label, variant, id, service: 'receive-pack', since: claimSince, expectRemoteRefAfter: false });
  emit('observation', `${label}_worktree_present_at_kill value=${receiverWorktreePresent(id)}`);
  run.killed = true;
  const kill = await killApp(label);
  reapStandins(label);
  return { id, managedRef, variant, ...withKillResult(label, landing, kill) };
}

/** Read-only direct calls after a relaunch: what the product's own list commands answer, beside what the panel drew. */
async function diagnoseClaimLists(ui, label, stage) {
  for (const [name, command] of [['list_claimed', 'handoff_list_claimed'], ['list_remote', 'handoff_list_remote']]) {
    const read = await ui.direct(`${label}-${stage}-${name}`, command, {}, 60_000);
    emit('observation', `${label}_${stage}_direct_${name} value=${json({ settled: read.settled, value: read.value ?? null, error: read.error ?? null })}`);
  }
}

async function observeClaim(ui, rec) {
  const label = `claim_${rec.variant}`;
  const id = rec.id;
  const readBack = async (stage, extraTexts = []) => {
    const claimed = await readClaimedRows(ui);
    const rowKind = claimedRowKind(claimed.rows, id);
    const claimedRow = rowKind?.kind === 'claimed';
    const interruptedReason = rowKind?.kind === 'interrupted' ? rowKind.reason : null;
    if (rowKind?.kind === 'interrupted') emit('observation', `${label}_${stage}_interrupted_row value=${json({ reason: rowKind.reason, text: rowKind.text })}`);
    const remote = await readRemoteRows(ui);
    const remoteRow = (remote.rows ?? []).find((row) => row.text.startsWith(id)) ?? null;
    const remoteRefPresent = remoteRefIds().includes(id);
    const worktreePresent = receiverWorktreePresent(id);
    const texts = [...extraTexts, remote.alert, remoteRow?.text, ...(claimed.rows ?? []).filter((row) => row.text.startsWith(id)).map((row) => row.text)].filter(Boolean);
    emit('observation', `${label}_${stage}_claimed_list value=${json({ listed: claimedRow, interrupted: interruptedReason !== null, rows: (claimed.rows ?? []).map((row) => row.text), unavailable: claimed.unavailable })}`);
    emit('observation', `${label}_${stage}_remote_row value=${json(remoteRow === null ? null : { text: remoteRow.text, buttons: remoteRow.buttons })}`);
    emit('observation', `${label}_${stage}_remote_ref_present value=${remoteRefPresent}`);
    emit('observation', `${label}_${stage}_worktree_present value=${worktreePresent}`);
    return { read: claimed.rows !== null && remote.rows !== null, claimedRow, interruptedReason, remoteRefPresent, worktreePresent, texts, hasRemoteRow: remoteRow !== null };
  };
  const afterRelaunch = await readBack('after_relaunch');
  await describePanel(ui, `${label}_after_relaunch`);
  await diagnoseClaimLists(ui, label, 'after_relaunch');
  let retryTexts = [];
  let uiRetryReached = false;
  if (afterRelaunch.hasRemoteRow) {
    emit('observation', `${label}_retry_path value=panel-preview-then-claim`);
    const clicked = (await ui.click(buttonLabelled(`Preview ${id}`))) !== null;
    const previewed = clicked ? await waitForPreview(ui, `${label}_retry`) : null;
    if (previewed?.ok === true && (await ui.click(button('Claim handoff'))) !== null) {
      const result = await ui.until((s) => (s.claimedParagraph ? { text: s.claimedParagraph } : s.alert ? { alert: s.alert } : null), REMOTE_STEP_TIMEOUT_MS);
      retryTexts = [result?.text ?? result?.alert ?? 'no answer within the bound'];
      uiRetryReached = true;
      emit('observation', `${label}_retry_answer value=${json(retryTexts[0])}`);
    } else {
      emit('observation', `${label}_retry_answer value=${json(previewed?.alert ?? 'preview-or-claim-not-reachable')}`);
      await describePanel(ui, `${label}_retry_unreachable`);
    }
  } else {
    emit('observation', `${label}_retry_path value=none-the-remote-lists-no-row`);
  }
  const afterRetry = await readBack('after_retry', retryTexts);
  const reading = classifyClaim({ landed: rec.landed, afterRelaunch, afterRetry });
  emit('observation', `${label}_reading value=${json(reading)}`);
  // Diagnostics after the reading, never part of it: the commands the panel cannot reach. A direct claim
  // is the one a restart would need when the remote no longer lists the handoff; it can write the record.
  if (rec.managedRef !== undefined && !uiRetryReached) {
    const read = await ui.direct(`${label}-direct-claim`, 'handoff_claim', { managedRef: rec.managedRef }, 130_000);
    emit('observation', `${label}_direct_claim value=${json({ settled: read.settled, value: read.value ?? null, error: read.error ?? null })}`);
    await diagnoseClaimLists(ui, label, 'after_direct_claim');
    const finalClaimed = await readClaimedRows(ui);
    emit('observation', `${label}_after_direct_claim_panel_claimed_list value=${json((finalClaimed.rows ?? []).map((row) => row.text))}`);
    emit('observation', `${label}_after_direct_claim_receiver_ledger value=${json(receiverLedger(id))}`);
  }
  return reading;
}

// -- Import phase: a memory receive interrupted while Engram's import runs. --
//
// The fixture is `omnifrons-test-fakes`'s fake-engram (never a real `engram`),
// approved through the Memory section like any program; the memory repository
// is a local clone one commit behind its bare remote, so a receive fetches and
// fast-forwards before it imports. The fake's behaviour is its `mode` file
// under $ENGRAM_DATA_DIR (the packaged app inherits that variable from the
// workflow step); its `calls.jsonl` shows when the import was started.

const MEMORY = "//section[@aria-label='Memory']";

const MEMORY_SNAPSHOT_SCRIPT = `
  const root = document.querySelector('section[aria-label="Memory"]');
  if (!root) { return null; }
  const textOf = (selector) => { const node = root.querySelector(selector); return node ? node.textContent : null; };
  const statusNode = root.querySelector('[role="status"]');
  const alertNode = root.querySelector('[role="alert"]');
  return {
    state: textOf('p[aria-label="Memory state"]'),
    posture: textOf('p[aria-label="Memory posture"]'),
    details: textOf('[aria-label="Memory details"]'),
    status: statusNode ? statusNode.textContent : null,
    alert: alertNode ? alertNode.textContent : null,
    chosen: Boolean(root.querySelector('[aria-label="Chosen program"]')),
    buttons: Array.from(root.querySelectorAll('button')).map((node) => ({ text: node.textContent.trim(), disabled: node.disabled })),
  };
`;

function memoryFixture() {
  const repo = process.env.VP001_S17_MEMORY_REPO ?? null;
  const remote = process.env.VP001_S17_MEMORY_REMOTE ?? null;
  const engram = process.env.VP001_S17_FAKE_ENGRAM ?? null;
  const data = process.env.ENGRAM_DATA_DIR ?? null;
  return repo && remote && engram && data ? { repo, remote, engram, data } : null;
}

function engramModes(memory, modes) {
  mkdirSync(join(memory.data, 'fake'), { recursive: true });
  writeFileSync(join(memory.data, 'fake', 'mode'), `${modes.join('\n')}\n`);
  emit('gate', `fake-engram-modes value=${json(modes)}`);
}

function importCalls(memory) {
  const path = join(memory.data, 'fake', 'calls.jsonl');
  if (!existsSync(path)) return 0;
  return readFileSync(path, 'utf8')
    .split('\n')
    .filter((line) => line.includes('"--import"')).length;
}

function memoryFacts(memory) {
  const head = git(memory.repo, ['rev-parse', 'HEAD']).trim();
  const remoteHead = git(memory.remote, ['rev-parse', 'main']).trim();
  return { head, remoteHead, fastForwarded: head === remoteHead, importedMarker: existsSync(join(memory.data, 'fake', 'imported')) };
}

async function memorySnapshot(ui, label) {
  const snap = await ui.script('memory', MEMORY_SNAPSHOT_SCRIPT).catch(() => null);
  emit('observation', `${label}_memory_panel value=${json(snap)}`);
  return snap;
}

/** The fake's own record of what ran: how many calls, their argv, and whether the app's environment reached it. */
function fakeCalls(memory) {
  const path = join(memory.data, 'fake', 'calls.jsonl');
  if (!existsSync(path)) return { calls: 0, argv: [], dataDirSeen: [] };
  const calls = readFileSync(path, 'utf8')
    .split('\n')
    .filter(Boolean)
    .map((line) => {
      try {
        return JSON.parse(line);
      } catch {
        return null;
      }
    })
    .filter(Boolean);
  return { calls: calls.length, argv: calls.map((call) => call.argv), dataDirSeen: calls.map((call) => call.env?.ENGRAM_DATA_DIR ?? null) };
}

/** What the Memory section shows, the alerts anywhere in the page, and what the fake saw. */
async function memoryDump(ui, memory, label) {
  const alerts = await ui.script('alerts', ALERTS_SCRIPT).catch(() => null);
  emit('observation', `${label}_memory_alerts value=${json((alerts ?? []).filter((entry) => entry.role === 'alert' || /rror/u.test(entry.label ?? '')))}`);
  const snap = await memorySnapshot(ui, label);
  emit('observation', `${label}_fake_calls value=${json(fakeCalls(memory))}`);
  return snap;
}

async function directMemoryStatus(ui, label) {
  const read = await ui.direct(`${label}-memory-status`, 'memory_status', {}, 60_000);
  emit('observation', `${label}_direct_memory_status value=${json({ settled: read.settled, value: read.value ?? null, error: read.error ?? null })}`);
}

/** Chooses and approves the fake Engram, then saves the repository and project. Returns a blocker name or null. */
async function setUpMemory(ui, baseUrl, sessionId, memory) {
  engramModes(memory, ['counts=0,1,1']);
  try {
    const stat = statSync(memory.engram);
    emit('observation', `memory_fake_file value=${json({ mode: (stat.mode & 0o777).toString(8), size: stat.size, uid: stat.uid, processUid: process.getuid?.() })}`);
  } catch (error) {
    emit('observation', `memory_fake_file value=${json(String(error))}`);
  }
  await memoryDump(ui, memory, 'memory_before_chooser');
  if ((await ui.click(`${MEMORY}//button[starts-with(normalize-space(.), 'Choose')]`)) === null) return 'memory-choose-click-failed';
  driveChooserWithPath('Open File', memory.engram, CHOOSER_TIMEOUT_MS, { emit });
  if ((await ui.wait(`${MEMORY}//div[@aria-label='Chosen program']`, CHOOSER_TIMEOUT_MS)) === null) {
    await memoryDump(ui, memory, 'memory_chooser_timeout');
    return 'memory-chooser-timeout';
  }
  await memoryDump(ui, memory, 'memory_after_chooser');
  if ((await ui.click(`${MEMORY}//button[normalize-space(.)='Approve and pin this program']`)) === null) return 'memory-approve-click-failed';
  // Approval is settled when the chosen-program block is gone (a success clears it) or the section refused it.
  const settled = await pollUntil(async () => {
    const snap = await ui.script('memory', MEMORY_SNAPSHOT_SCRIPT);
    if (snap === null) return null;
    if (snap.alert !== null) return { alert: snap.alert, snap };
    return snap.chosen ? null : { snap };
  }, 30_000);
  await memoryDump(ui, memory, 'memory_after_approve');
  await directMemoryStatus(ui, 'memory_after_approve');
  if (settled === null) return 'memory-approve-did-not-settle';
  if (settled.alert !== undefined) return `memory-approve-refused alert=${json(settled.alert)}`;
  if (!(settled.snap.details ?? '').includes('is pinned by its SHA-256')) return `memory-approved-but-not-pinned details=${json(settled.snap.details)}`;
  for (const [label, value] of [['Memory repository', memory.repo], ['Engram project', 'omnifrons']]) {
    const input = await ui.wait(`${MEMORY}//label[contains(normalize-space(.), '${label}')]//input`);
    if (input === null) return 'memory-input-not-found';
    await sendKeysToElement(baseUrl, sessionId, input, value);
  }
  if ((await ui.click(`${MEMORY}//button[normalize-space(.)='Save memory settings']`)) === null) return 'memory-save-click-failed';
  const saved = await pollUntil(async () => {
    const snap = await ui.script('memory', MEMORY_SNAPSHOT_SCRIPT);
    return snap?.details?.includes('Repository:') ? { ok: true } : snap?.alert ? { alert: snap.alert } : null;
  }, STEP_TIMEOUT_MS);
  await memoryDump(ui, memory, 'memory_after_save');
  if (saved === null || saved.alert !== undefined) return `memory-save-failed alert=${json(saved?.alert ?? null)}`;
  return null;
}

async function interruptImport(ui, baseUrl, sessionId, memory, run) {
  const blocker = await setUpMemory(ui, baseUrl, sessionId, memory);
  if (blocker !== null) return { blocker };
  await memorySnapshot(ui, 'import_before_receive');
  emit('observation', `import_facts_before value=${json(memoryFacts(memory))}`);
  engramModes(memory, ['counts=0,1,1', 'import-hang']);
  const callsBefore = importCalls(memory);
  const ready = await pollUntil(async () => {
    const snap = await ui.script('memory', MEMORY_SNAPSHOT_SCRIPT);
    return snap?.buttons.some((b) => b.text === 'Receive memory' && !b.disabled) ? true : null;
  }, STEP_TIMEOUT_MS);
  if (ready === null) return { blocker: 'memory-receive-not-enabled' };
  if ((await ui.click(`${MEMORY}//button[normalize-space(.)='Receive memory']`)) === null) return { blocker: 'memory-receive-click-failed' };
  const started = (await pollUntil(() => (importCalls(memory) > callsBefore ? true : null), HANG_LOG_TIMEOUT_MS)) === true;
  const facts = memoryFacts(memory);
  // In the window: the pull is done (the repository holds the upstream head) and the import was started but never ended.
  const landed = started && facts.fastForwarded && !facts.importedMarker;
  emit('observation', `import_standin_import_started value=${started}`);
  emit('observation', `import_facts_at_kill value=${json(facts)}`);
  emit('observation', `import_interruption_landed value=${landed}`);
  await memorySnapshot(ui, 'import_at_kill');
  run.killed = true;
  const kill = await killApp('import');
  return withKillResult('import', { landed }, kill);
}

async function observeImport(ui, memory, rec) {
  const readBack = async (stage, note = null) => {
    const snap = await memorySnapshot(ui, `import_${stage}`);
    const facts = memoryFacts(memory);
    emit('observation', `import_${stage}_facts value=${json(facts)}`);
    return {
      read: snap !== null && parseMemoryState(snap.state) !== null,
      state: parseMemoryState(snap?.state)?.state ?? null,
      pendingImport: parsePendingImport(snap?.details),
      importedMarker: facts.importedMarker,
      note,
    };
  };
  const afterRelaunch = await readBack('after_relaunch');
  engramModes(memory, ['counts=0,1,1', 'import-count=1', 'import-clears-pending']);
  emit('observation', 'import_retry_path value=panel-receive-memory');
  const enabled = await pollUntil(async () => {
    const snap = await ui.script('memory', MEMORY_SNAPSHOT_SCRIPT);
    return snap?.buttons.some((b) => b.text === 'Receive memory' && !b.disabled) ? true : null;
  }, STEP_TIMEOUT_MS);
  let retry = { note: null, alert: null };
  if (enabled !== null && (await ui.click(`${MEMORY}//button[normalize-space(.)='Receive memory']`)) !== null) {
    const answer = await pollUntil(async () => {
      const snap = await ui.script('memory', MEMORY_SNAPSHOT_SCRIPT);
      if (snap?.status === 'Memory received.') return { note: 'received', alert: null };
      return snap?.alert ? { note: null, alert: snap.alert } : null;
    }, REMOTE_STEP_TIMEOUT_MS);
    retry = answer ?? { note: null, alert: null };
  }
  emit('observation', `import_retry_answer value=${json(retry)}`);
  const afterRetry = await readBack('after_retry');
  const reading = classifyImport({ landed: rec.landed, afterRelaunch, retry, afterRetry });
  emit('observation', `import_reading value=${json(reading)}`);
  return reading;
}

async function importStage(run, readings) {
  const memory = memoryFixture();
  if (memory === null) {
    emit('observation', 'import_phase_skipped value="no fake engram, memory repository or ENGRAM_DATA_DIR was handed over"');
    return;
  }
  let interrupted = null;
  await segment('import-kill', run, async (ui, baseUrl, sessionId) => {
    const result = await interruptImport(ui, baseUrl, sessionId, memory, run);
    if (result.blocker !== undefined) run.blocker = result.blocker;
    else interrupted = result;
  });
  if (run.blocker !== null || interrupted === null) return;
  await segment('import-relaunch', run, async (ui) => {
    readings.import = await observeImport(ui, memory, interrupted);
  });
}

// -- Switch phase: a checkpoint prepared, the app killed before any restart. --
//
// The restart itself needs an approved executable the packaged app does not
// have here (no harness is installed on the runner), so the interruption is the
// kill between `Prepare switch` and `Restart`: a saved checkpoint with no
// outcome. The relaunch reads the Pending switches list; the retry is Resume
// (the panel's own path back into the preview) and then Cancel switch.

const SWITCH = "//section[@aria-label='Model switch']";

const SWITCH_SNAPSHOT_SCRIPT = `
  const root = document.querySelector('section[aria-label="Model switch"]');
  if (!root) { return null; }
  const textOf = (selector) => { const node = root.querySelector(selector); return node ? node.textContent : null; };
  const list = root.querySelector('ul[aria-label="Pending switches"]');
  const alertNode = root.querySelector('[role="alert"]');
  const statusNode = root.querySelector('[role="status"]');
  return {
    alert: alertNode ? alertNode.textContent : null,
    busy: statusNode ? statusNode.textContent : null,
    preview: Boolean(root.querySelector('section[aria-label="Switch preview"]')),
    checkpointState: textOf('p[aria-label="Checkpoint state"]'),
    pending: list ? Array.from(list.children).map((item) => ({
      text: item.textContent,
      buttons: Array.from(item.querySelectorAll('button')).map((node) => node.getAttribute('aria-label') || node.textContent.trim()),
    })) : null,
    outcome: textOf('section[aria-label="Switch outcome"]'),
    cancelled: textOf('p[aria-label="Cancelled checkpoint"]'),
    buttons: Array.from(root.querySelectorAll('button')).map((node) => ({ text: node.textContent.trim(), aria: node.getAttribute('aria-label'), disabled: node.disabled })),
  };
`;

async function switchSnapshot(ui, label) {
  const snap = await ui.script('switch', SWITCH_SNAPSHOT_SCRIPT).catch(() => null);
  emit('observation', `${label}_switch_panel value=${json(snap)}`);
  return snap;
}

/** The pending checkpoint ids the product itself lists, by a read-only direct call. */
async function listPendingDirect(ui, label) {
  const read = await ui.direct(`${label}-list-pending`, 'switch_list_pending', {}, 30_000);
  emit('observation', `${label}_direct_switch_list_pending value=${json({ settled: read.settled, value: read.value ?? null, error: read.error ?? null })}`);
  return read;
}

// A switch leaves a run, so the phase first starts one with a fixture that needs no credentials: the
// VP-S16 fixture agent through `pty-cli` (approved like VP-S16 approves it), stopped before the switch,
// which then leaves "the workspace's last finished run".

const STATE_BADGE = `${AGENT_SECTION}//p[starts-with(normalize-space(.), 'State:')]/strong`;

const SELECT_PTY_SCRIPT = `
  const adapterSelect = document.querySelector('#agent-adapter');
  adapterSelect.value = 'pty-cli';
  adapterSelect.dispatchEvent(new Event('change', { bubbles: true }));
  const approvalSelect = document.querySelector('#agent-approval');
  if (approvalSelect.options.length === 0) { return 'no-approval-option'; }
  approvalSelect.selectedIndex = approvalSelect.options.length - 1;
  approvalSelect.dispatchEvent(new Event('change', { bubbles: true }));
  return approvalSelect.value;
`;

const SELECT_OTHER_ADAPTER_SCRIPT = `
  const select = document.querySelector('#agent-adapter');
  const values = Array.from(select.options).map((option) => option.value).filter((value) => value !== '' && value !== 'pty-cli');
  if (values.length === 0) { return null; }
  select.value = values.includes('claude-code') ? 'claude-code' : values[0];
  select.dispatchEvent(new Event('change', { bubbles: true }));
  return select.value;
`;

async function readBadge(ui, baseUrl, sessionId) {
  const element = await ui.wait(STATE_BADGE, 2_000);
  return element === null ? null : getElementText(baseUrl, sessionId, element);
}

/** Approves the fixture, starts it through `pty-cli`, stops it, and leaves another adapter picked. Returns a blocker name or null. */
async function startAndStopFixtureRun(ui, baseUrl, sessionId, fixturePath) {
  if ((await ui.click("//section[@aria-label='Executable approval']//button[text()='Pick executable']")) === null) return 'pick-executable-button-not-found';
  driveChooserWithPath('Open File', fixturePath, CHOOSER_TIMEOUT_MS, { emit });
  if ((await ui.wait("//div[@aria-label='Candidate evidence']", CHOOSER_TIMEOUT_MS)) === null) return 'executable-chooser-timeout';
  const digest = await ui.wait("//div[@aria-label='Candidate evidence']//p[contains(., 'SHA-256 (short)')]/span");
  const input = await ui.wait('//*[@id="approval-confirm-input"]');
  if (digest === null || input === null) return 'approval-evidence-not-found';
  await sendKeysToElement(baseUrl, sessionId, input, await getElementText(baseUrl, sessionId, digest));
  if ((await ui.click("//div[@aria-label='Candidate evidence']//button[text()='Approve']")) === null) return 'approve-click-failed';
  if ((await ui.wait("//ul[@aria-label='Approvals list']/li", CHOOSER_TIMEOUT_MS)) === null) return 'approval-confirmation-timeout';
  await refreshPage(baseUrl, sessionId);
  if ((await ui.wait('//*[@id="agent-adapter"]')) === null) return 'adapter-select-not-found-after-refresh';
  const approval = await pollUntil(() => ui.script('select-pty', SELECT_PTY_SCRIPT), ELEMENT_READY_TIMEOUT_MS);
  if (approval === null || approval === 'no-approval-option') return 'no-approval-option-after-refresh';
  emit('gate', `switch-run-controls adapter=pty-cli approval_id=${approval}`);
  if ((await ui.click(`${AGENT_SECTION}//button[text()='Start']`)) === null) return 'start-click-failed';
  const running = await pollUntil(async () => ((await readBadge(ui, baseUrl, sessionId)) === 'running' ? true : null), STEP_TIMEOUT_MS / 4);
  if (running === null) return 'run-did-not-start';
  emit('observation', 'switch_run_started value=true');
  if ((await ui.click(`${AGENT_SECTION}//button[text()='Stop']`)) === null) return 'stop-click-failed';
  const stopped = await pollUntil(async () => {
    const badge = await readBadge(ui, baseUrl, sessionId);
    return badge !== null && badge !== 'running' ? badge : null;
  }, STEP_TIMEOUT_MS / 2);
  emit('observation', `switch_run_state_after_stop value=${json(stopped)}`);
  if (stopped === null) return 'run-did-not-stop';
  const other = await ui.script('select-other-adapter', SELECT_OTHER_ADAPTER_SCRIPT);
  emit('observation', `switch_target_adapter value=${json(other)}`);
  return other === null ? 'no-other-adapter-for-the-switch' : null;
}

async function interruptSwitch(ui, baseUrl, sessionId, run) {
  const fixturePath = process.env.VP001_S17_RUN_FIXTURE ?? null;
  if (fixturePath === null) return { blocker: 'switch-run-fixture-not-handed-over' };
  const runBlocker = await startAndStopFixtureRun(ui, baseUrl, sessionId, fixturePath);
  if (runBlocker !== null) return { blocker: `switch-run-setup-failed: ${runBlocker}` };

  if ((await ui.click(`${SWITCH}//button[normalize-space(.)='Prepare switch']`)) === null) return { blocker: 'switch-prepare-click-failed' };
  const prepared = await pollUntil(async () => {
    const snap = await ui.script('switch', SWITCH_SNAPSHOT_SCRIPT);
    return snap?.preview ? { ok: true } : snap?.alert ? { alert: snap.alert } : null;
  }, STEP_TIMEOUT_MS);
  await switchSnapshot(ui, 'switch_after_prepare');
  if (prepared === null || prepared.alert !== undefined) return { blocker: `switch-prepare-failed alert=${json(prepared?.alert ?? null)}` };
  const listed = pendingSwitches(await listPendingDirect(ui, 'switch_before_kill'));
  const landed = listed.read && listed.ids.length > 0;
  emit('observation', `switch_interruption_landed value=${landed}`);
  run.killed = true;
  const kill = await killApp('switch');
  return { ...withKillResult('switch', { landed }, kill), checkpointIds: listed.ids };
}

async function observeSwitch(ui, rec) {
  const rowFor = (snap) => {
    const rows = (snap?.pending ?? []).map((row) => ({ row, parsed: parsePendingSwitchRow(row) })).filter((entry) => entry.parsed !== null);
    return rows.find((entry) => rec.checkpointIds.includes(entry.parsed.checkpointId)) ?? (rec.checkpointIds.length === 0 ? (rows[0] ?? null) : null);
  };
  const describe = (snap) => {
    const entry = rowFor(snap);
    return { read: snap !== null && snap.pending !== null, listed: entry !== null, state: entry?.parsed.state ?? null, started: entry?.parsed.started ?? false, row: entry?.row ?? null };
  };
  await listPendingDirect(ui, 'switch_after_relaunch');
  const first = await switchSnapshot(ui, 'switch_after_relaunch');
  const afterRelaunch = describe(first);
  emit('observation', `switch_after_relaunch_row value=${json(afterRelaunch.row)}`);
  let resume = { previewed: false, checkpointState: null };
  let cancel = { attempted: false, outcomeText: null };
  if (afterRelaunch.listed) {
    emit('observation', 'switch_retry_path value=panel-resume-then-cancel');
    const resumeLabel = afterRelaunch.row.buttons.find((name) => name.startsWith('Resume switch '));
    if (resumeLabel !== undefined && (await ui.click(`${SWITCH}//button[@aria-label='${resumeLabel}']`)) !== null) {
      await sleep(SETTLE_MS);
      const previewed = await switchSnapshot(ui, 'switch_after_resume');
      resume = { previewed: previewed?.preview === true, checkpointState: previewed?.checkpointState ?? null };
    }
    emit('observation', `switch_resume_preview value=${json(resume)}`);
    const cancelLabel = afterRelaunch.row.buttons.find((name) => name.startsWith('Cancel pending switch '));
    const previewCancel = `${SWITCH}//button[normalize-space(.)='Cancel switch']`;
    const cancelXpath =
      (await ui.wait(previewCancel, 1_000)) !== null
        ? previewCancel
        : cancelLabel === undefined
          ? null
          : `${SWITCH}//button[@aria-label='${cancelLabel}']`;
    if (cancelXpath !== null && (await ui.click(cancelXpath)) !== null) {
      await sleep(SETTLE_MS);
      const done = await pollUntil(async () => {
        const snap = await ui.script('switch', SWITCH_SNAPSHOT_SCRIPT);
        return snap?.busy === null && (snap.outcome !== null || snap.alert !== null) ? snap : null;
      }, STEP_TIMEOUT_MS);
      cancel = { attempted: true, outcomeText: done?.cancelled ?? done?.outcome ?? done?.alert ?? null };
    }
  } else {
    emit('observation', 'switch_retry_path value=none-the-pending-list-has-no-row');
  }
  emit('observation', `switch_cancel_answer value=${json(cancel)}`);
  await switchSnapshot(ui, 'switch_after_cancel');
  // The pending list is not drawn at all once it is empty, so "gone" is read from the product's own list.
  const direct = pendingSwitches(await listPendingDirect(ui, 'switch_after_cancel'));
  const afterCancel = { read: direct.read, listed: rec.checkpointIds.some((id) => direct.ids.includes(id)) };
  const reading = classifySwitch({ landed: rec.landed, afterRelaunch, resume, cancel, afterCancel });
  emit('observation', `switch_reading value=${json(reading)}`);
  return reading;
}

async function switchStage(run, readings) {
  let interrupted = null;
  await segment('switch-kill', run, async (ui, baseUrl, sessionId) => {
    const result = await interruptSwitch(ui, baseUrl, sessionId, run);
    if (result.blocker !== undefined) run.blocker = result.blocker;
    else interrupted = result;
  });
  if (run.blocker !== null || interrupted === null) return;
  await segment('switch-relaunch', run, async (ui) => {
    readings.switch = await observeSwitch(ui, interrupted);
  });
}

// -- Prepare phase: the app killed inside the candidate build. --
//
// Prepare's only product write is its final record save (`sender::prepare`:
// build the candidate, then one atomic replace into `sent/<id>.record`); the
// build itself reads the repository and writes loose objects. So the window
// is the build, and the harness widens it with 600 tracked files rewritten to
// 24 KB each (`bulk/`, committed by vp-s17-linux.sh), then kills the app as
// soon as the repository's loose objects start growing and no record exists.
// Up to three tries inside one session; if none lands, the phase is left
// unobserved with the reason printed.

const BULK_FILES = 600;
const PREPARE_TRIES = 3;
const PREPARE_WATCH_MS = 20_000;

const bulkName = (index) => join(fixture.sender, 'bulk', `f${String(index).padStart(3, '0')}.txt`);

function writeBulk(label) {
  const filler = 'x'.repeat(24_000);
  for (let index = 0; index < BULK_FILES; index += 1) writeFileSync(bulkName(index), `${label} ${index}\n${filler}\n`);
}

/** Back to the committed content (`vp-s17-linux.sh` writes `bulk file <n>`), without touching git. */
function restoreBulk() {
  for (let index = 0; index < BULK_FILES; index += 1) writeFileSync(bulkName(index), `bulk file ${index}\n`);
}

function findSentDir() {
  const walk = (dir, depth) => {
    if (depth > 4) return null;
    let entries;
    try {
      entries = readdirSync(dir, { withFileTypes: true });
    } catch {
      return null;
    }
    for (const entry of entries) {
      if (!entry.isDirectory()) continue;
      const path = join(dir, entry.name);
      if (entry.name === 'handoffs' && existsSync(join(path, 'sent'))) return join(path, 'sent');
      const found = walk(path, depth + 1);
      if (found !== null) return found;
    }
    return null;
  };
  return walk(join(process.env.HOME ?? '', '.local', 'share'), 0);
}

const sentRecords = (sentDir) => readdirSync(sentDir).filter((name) => name.endsWith('.record'));

function countLooseObjects(repo) {
  let total = 0;
  for (const name of readdirSync(join(repo, '.git', 'objects'))) {
    if (/^[0-9a-f]{2}$/u.test(name)) total += readdirSync(join(repo, '.git', 'objects', name)).length;
  }
  return total;
}

/** HEAD and the index's content (not its stat data, which a status may refresh). */
function repoFacts(repo) {
  return {
    head: git(repo, ['rev-parse', 'HEAD']).trim(),
    index: createHash('sha256').update(git(repo, ['ls-files', '-s'])).digest('hex'),
  };
}

async function interruptPrepare(ui, run) {
  const sentDir = findSentDir();
  if (sentDir === null) return { unobserved: 'handoff-store-directory-not-found' };
  for (let attempt = 1; attempt <= PREPARE_TRIES; attempt += 1) {
    writeBulk(`prepare-${attempt}`);
    // Every baseline is taken here, per try, immediately before this try's click: an earlier try
    // that finished and saved legitimately must not count as this try's record or row.
    const recordsBefore = new Set(sentRecords(sentDir));
    const factsBefore = repoFacts(fixture.sender);
    const baseline = countLooseObjects(fixture.sender);
    const countBefore = recordsBefore.size;
    if ((await ui.click(button('Prepare handoff'))) === null) return { unobserved: 'prepare-click-failed' };
    const started = Date.now();
    let trigger = null;
    while (Date.now() - started < PREPARE_WATCH_MS) {
      if (sentRecords(sentDir).length > countBefore) {
        trigger = 'record-first';
        break;
      }
      if (countLooseObjects(fixture.sender) > baseline + 5) {
        trigger = 'objects-growing';
        break;
      }
      await sleep(30);
    }
    emit('observation', `prepare_try_${attempt} value=${json({ trigger, msSinceClick: Date.now() - started, looseObjectsBaseline: baseline })}`);
    if (trigger === 'objects-growing') {
      run.killed = true;
      const kill = await killApp('prepare');
      const written = sentRecords(sentDir).length - countBefore;
      emit('observation', `prepare_records_written_by_the_interrupted_prepare value=${written}`);
      emit('observation', `prepare_interruption_landed value=${written === 0}`);
      const landing = withKillResult('prepare', { landed: written === 0 }, kill);
      return { ...landing, sentDir, recordsBefore, factsBefore, attempt };
    }
    // Finished before it could be caught (or never started): wait for its preview, then try again.
    await ui.until((snap) => (snap.preview ? true : snap.alert ? true : null), 120_000);
    await sleep(300);
  }
  restoreBulk();
  return { unobserved: `window-not-hit-in-${PREPARE_TRIES}-tries` };
}

async function observePrepare(ui, rec) {
  // `null` stays null: a Sent list that could not be read is not an empty one.
  const rows = await readSentRows(ui);
  const factsAfter = repoFacts(fixture.sender);
  const repoUnchanged = factsAfter.head === rec.factsBefore.head && factsAfter.index === rec.factsBefore.index;
  const snap = await ui.snapshot();
  const afterRelaunch = prepareReadBack({
    rows,
    snapshotRead: snap !== null,
    recordsBefore: rec.recordsBefore,
    recordsNow: sentRecords(rec.sentDir),
    repoUnchanged,
  });
  emit(
    'observation',
    `prepare_after_relaunch value=${json({ read: afterRelaunch.read, newRecords: afterRelaunch.newRecords, newRows: afterRelaunch.newRows, repoUnchanged, previewOpen: snap?.preview ?? null })}`,
  );
  emit('observation', 'prepare_retry_path value=panel-prepare-handoff');
  let retry = { previewed: false, alert: null };
  if ((await ui.click(button('Prepare handoff'))) !== null) {
    const answer = await ui.until(
      (s) => (s.preview && s.buttons.some((b) => b.text === 'Approve handoff' && !b.disabled) ? { ok: true } : s.alert ? { alert: s.alert } : null),
      180_000,
    );
    retry = { previewed: answer?.ok === true, alert: answer?.alert ?? null };
  }
  emit('observation', `prepare_retry_answer value=${json(retry)}`);
  restoreBulk();
  const reading = classifyPrepare({ landed: rec.landed, afterRelaunch, retry });
  emit('observation', `prepare_reading value=${json(reading)}`);
  return reading;
}

async function prepareStage(run, readings) {
  let interrupted = null;
  await segment('prepare-kill', run, async (ui) => {
    const result = await interruptPrepare(ui, run);
    if (result.unobserved !== undefined) emit('observation', `prepare_phase_unobserved value=${json(result.unobserved)}`);
    else if (!result.landed) emit('observation', 'prepare_phase_unobserved value="the interruption did not land: a record was written before the kill, or the kill was not confirmed"');
    else interrupted = result;
  });
  restoreBulk();
  if (run.blocker !== null || interrupted === null) return;
  await segment('prepare-relaunch', run, async (ui) => {
    readings.prepare = await observePrepare(ui, interrupted);
  });
}

// -- Cleanup phase: a stale ref's remote delete interrupted. --
//
// `handoff_cleanup_stale` takes a managed ref and the commit it must still
// hold, refuses unless the age in the REF NAME's handoff id exceeds seven
// days, and deletes under a lease on that commit; it reads no envelope. The
// remote list shows any ref under the namespace whose name parses. So the
// fixture plants a name-only stale ref (an id dated 2026-01-01) on the bare
// remote, pointing at its main commit. It is not a real handoff, and the
// transcript says so: what is observed is the cleanup path, not a handoff's
// content. The product's clock is not touched.

const STALE_IDS = ['20260101T000000Z-0123456789abcdef', '20260101T000001Z-fedcba9876543210'];

function plantStaleRef(id) {
  const commit = git(fixture.bare, ['rev-parse', 'main']).trim();
  const ref = `refs/omnifrons/handoffs/claude-code/${id}`;
  git(fixture.bare, ['update-ref', ref, commit]);
  emit('gate', `stale-ref-planted ref=${ref} commit=${commit} content=name-only`);
  return { id, commit };
}

async function interruptCleanup(ui, variant, planted, run) {
  const label = `cleanup_${variant}`;
  const listed = await readRemoteRows(ui);
  const row = (listed.rows ?? []).find((candidate) => candidate.text.startsWith(planted.id));
  emit('observation', `${label}_listed_row value=${json(row ?? null)}`);
  if (row === undefined || !row.buttons.includes(`Clean up ${planted.id}`)) return { blocker: `cleanup-row-not-offered alert=${json(listed.alert)}` };
  const since = standinEvents().length;
  arm(`hang-${variant}`, 'receive-pack');
  if ((await ui.click(buttonLabelled(`Clean up ${planted.id}`))) === null) return { blocker: 'cleanup-click-failed' };
  const landing = await landInterruption({ label, variant, id: planted.id, service: 'receive-pack', since, expectRemoteRefAfter: false });
  run.killed = true;
  const kill = await killApp(label);
  reapStandins(label);
  return { id: planted.id, variant, ...withKillResult(label, landing, kill) };
}

async function observeCleanup(ui, rec) {
  const label = `cleanup_${rec.variant}`;
  const readBack = async (stage) => {
    const remote = await readRemoteRows(ui);
    const row = (remote.rows ?? []).find((candidate) => candidate.text.startsWith(rec.id)) ?? null;
    const remoteRefPresent = remoteRefIds().includes(rec.id);
    emit('observation', `${label}_${stage}_remote_row value=${json(row)}`);
    emit('observation', `${label}_${stage}_remote_ref_present value=${remoteRefPresent}`);
    return { read: remote.rows !== null, remoteRefPresent, rowText: row?.text ?? null, buttons: row?.buttons ?? [] };
  };
  const afterRelaunch = await readBack('after_relaunch');
  let retry = { answer: 'none' };
  if (afterRelaunch.buttons.includes(`Clean up ${rec.id}`)) {
    emit('observation', `${label}_retry_path value=panel-clean-up`);
    if ((await ui.click(buttonLabelled(`Clean up ${rec.id}`))) !== null) {
      const answered = await ui.until((s) => {
        const text = (s.remote ?? []).find((r) => r.text.startsWith(rec.id))?.text ?? '';
        return /deleted from the remote|not deleted/u.test(text) ? { text } : s.alert ? { text: s.alert } : null;
      }, REMOTE_STEP_TIMEOUT_MS);
      retry = { answer: answered?.text ?? 'no-answer' };
    }
  } else {
    emit('observation', `${label}_retry_path value=none-no-clean-up-offered`);
  }
  emit('observation', `${label}_retry_answer value=${json(retry)}`);
  const afterRetry = await readBack('after_retry');
  const reading = classifyCleanup({ landed: rec.landed, afterRelaunch, retry, afterRetry });
  emit('observation', `${label}_reading value=${json(reading)}`);
  return reading;
}

async function cleanupStage(run, variants) {
  resetRemoteRefs();
  let first = null;
  await segment('cleanup-before-kill', run, async (ui) => {
    const result = await interruptCleanup(ui, 'before', plantStaleRef(STALE_IDS[0]), run);
    if (result.blocker !== undefined) run.blocker = result.blocker;
    else first = result;
  });
  if (run.blocker !== null || first === null) return;
  let second = null;
  await segment('cleanup-before-relaunch', run, async (ui) => {
    variants.push(await observeCleanup(ui, first));
    resetRemoteRefs();
    const result = await interruptCleanup(ui, 'after', plantStaleRef(STALE_IDS[1]), run);
    if (result.blocker !== undefined) run.blocker = result.blocker;
    else second = result;
  });
  if (run.blocker !== null || second === null) return;
  await segment('cleanup-after-relaunch', run, async (ui) => {
    variants.push(await observeCleanup(ui, second));
  });
  resetRemoteRefs();
}

// -- Sessions. A kill ends a session without a clean DELETE; the next segment
// creates a NEW session, which is the relaunch under test. --

const sessionOpen = { value: false };

async function segment(name, run, body) {
  emit('gate', `segment-start name=${name}`);
  run.killed = false;
  sessionOpen.value = true;
  const webdriver = {
    createSession,
    deleteSession: async (baseUrl, sessionId) => {
      try {
        return await deleteSession(baseUrl, sessionId);
      } catch (error) {
        // After a SIGKILL the driver may refuse the delete of a session whose
        // app is gone; that is the expected shape of the kill, not a blocker.
        if (!run.killed) throw error;
        emit('observation', `${name}_session_delete_after_kill value=${json(error instanceof Error ? error.message : String(error))}`);
        return undefined;
      }
    },
  };
  const status = await runScenarioSession({
    baseUrl: fixture.baseUrl,
    applicationPath: fixture.applicationPath,
    emit,
    webdriver,
    body: async (sessionId) => {
      const ui = makeUi(fixture.baseUrl, sessionId);
      const opened = await openWorkspace(ui, fixture.baseUrl, sessionId, run.workspace, name);
      if (opened !== null) {
        run.blocker = opened;
        return;
      }
      await body(ui, fixture.baseUrl, sessionId);
    },
  });
  sessionOpen.value = false;
  emit('gate', `segment-end name=${name} status=${status}`);
  if (status !== 0) {
    run.sessionFailed = true;
    if (run.blocker === null) run.blocker = `${name}-session-failed`;
  }
  return status;
}

async function main() {
  const [baseUrl, applicationPath, sender, receiver, bare, marks] = process.argv.slice(2);
  if (!baseUrl || !applicationPath || !sender || !receiver || !bare || !marks) {
    process.stderr.write('usage: vp-s17-scenario.mjs <baseUrl> <applicationPath> <senderDir> <receiverDir> <bareDir> <marksDir>\n');
    process.exitCode = 2;
    return;
  }
  fixture = { baseUrl, applicationPath, sender, receiver, bare, marks, bookmarks: process.env.VP001_S17_BOOKMARKS_FILE ?? null };

  const run = { killed: false, blocker: null, sessionFailed: false, workspace: sender };
  const proof = { relaunchProven: false };
  const publish = [];
  const claim = [];
  const cleanup = [];
  const handoffs = {};

  const readings = {};
  // The matrix as it stands: a phase with fewer readings than variants stays unobserved unless one of
  // them read a false completion, which is carried so the derive rule can fail it.
  let summaryPrinted = false;
  const printSummary = () => {
    if (summaryPrinted) return;
    summaryPrinted = true;
    emit('observation', 'identity_gated value=true');
    emit('observation', `relaunch_proven value=${proof.relaunchProven}`);
    for (const [phase, variants] of [['publish', publish], ['claim', claim], ['cleanup', cleanup]]) {
      if (variants.length > 0) readings[phase] = combineVariants(variants, 2);
    }
    for (const line of matrixLines(readings)) emit('observation', line);
    emit('observation', `handoff_phases_not_run value=${phasesNotRun(readings).join(',')}`);
  };
  // Node's default SIGTERM action skips `finally`: the step's `timeout` would lose the matrix. While a
  // session is open `runScenarioSession`'s own handler tears it down and exits; otherwise exit here.
  process.on('SIGTERM', () => {
    printSummary();
    if (!sessionOpen.value) {
      emit('blocker', 'terminated: SIGTERM');
      process.exit(143);
    }
  });
  const clearBlocker = (stage) => {
    if (run.blocker !== null) emit('observation', `${stage}_stage_blocker value=${json(run.blocker)}`);
    run.blocker = null;
  };
  const settle = (result) => {
    if (result?.blocker !== undefined) run.blocker = result.blocker;
    return result?.blocker === undefined;
  };

  try {
    // AV1/AV2 already gated in vp-s17-linux.sh before this script was invoked.
    // 1. Kill-and-relaunch proof: a prepared handoff is persisted, the app is killed, a new session reads it back.
    let proofId = null;
    await segment('proof-kill', run, async (ui) => {
      changeSenderFile('proof');
      const prepared = await prepareAndApprove(ui);
      if (!settle(prepared)) return;
      proofId = prepared.id;
      emit('observation', `proof_handoff_id value=${proofId}`);
      run.killed = true;
      const result = await killApp('proof');
      if (!result.killed) run.blocker = 'proof-app-not-killed';
    });
    if (run.blocker !== null || proofId === null) return;

    publishClaim: {
    let pendingPublish = null;
    await segment('proof-relaunch', run, async (ui) => {
      const row = findSentRow(await readSentRows(ui), proofId);
      proof.relaunchProven = row !== null && row.state === 'prepared';
      emit('observation', `relaunch_persisted_row value=${json(row === null ? null : { state: row.state, text: row.text })}`);
      emit('observation', `relaunch_proven value=${proof.relaunchProven}`);
      if (!proof.relaunchProven) {
        run.blocker = 'relaunch-not-proven';
        return;
      }
      // 2. Publish, interrupted while the push is in flight (the remote is untouched).
      const result = await interruptPublish(ui, 'before', run);
      if (settle(result)) pendingPublish = result;
    });
    if (run.blocker !== null || pendingPublish === null) break publishClaim;

    // 3. Publish, interrupted after the push completed (the remote holds the ref, the answer never ends).
    let secondPublish = null;
    await segment('publish-before-relaunch', run, async (ui) => {
      publish.push(await observePublish(ui, pendingPublish));
      resetRemoteRefs();
      const result = await interruptPublish(ui, 'after', run);
      if (settle(result)) secondPublish = result;
    });
    if (run.blocker !== null || secondPublish === null) break publishClaim;

    // 4. Observe it, then publish two handoffs cleanly for the claim phase.
    await segment('publish-after-relaunch', run, async (ui) => {
      publish.push(await observePublish(ui, secondPublish));
      resetRemoteRefs();
      for (const key of ['claimBefore', 'claimAfter']) {
        const ready = await readyToPublish(ui, key);
        if (!settle(ready)) return;
        const published = await publishAndWait(ui);
        if (!settle(published)) return;
        handoffs[key] = { id: ready.id, managedRef: /^Published: (\S+) at commit/u.exec(published.text)?.[1] };
        emit('observation', `${key}_handoff_published id=${ready.id} panel=${json(published.text)}`);
      }
    });
    if (run.blocker !== null || !handoffs.claimBefore || !handoffs.claimAfter) break publishClaim;

    // 5. Claim on the receiving clone, interrupted before the remote delete ran, then after it ran.
    run.workspace = receiver;
    let firstClaim = null;
    await segment('claim-before-kill', run, async (ui) => {
      const result = await interruptClaim(ui, 'before', handoffs.claimBefore, run);
      if (settle(result)) firstClaim = result;
    });
    if (run.blocker !== null || firstClaim === null) break publishClaim;
    let secondClaim = null;
    await segment('claim-before-relaunch', run, async (ui) => {
      claim.push(await observeClaim(ui, firstClaim));
      const result = await interruptClaim(ui, 'after', handoffs.claimAfter, run);
      if (settle(result)) secondClaim = result;
    });
    if (run.blocker !== null || secondClaim === null) break publishClaim;
    await segment('claim-after-relaunch', run, async (ui) => {
      claim.push(await observeClaim(ui, secondClaim));
    });
    }
    // The later phases stand on the relaunch proof alone, not on how the earlier ones ended.
    if (!proof.relaunchProven) return;
    clearBlocker('publish-and-claim');
    run.workspace = sender;
    await importStage(run, readings);
    clearBlocker('import');
    await switchStage(run, readings);
    clearBlocker('switch');
    run.workspace = sender;
    await prepareStage(run, readings);
    clearBlocker('prepare');
    run.workspace = receiver;
    await cleanupStage(run, cleanup);
  } finally {
    if (run.blocker !== null) emit('blocker', run.blocker);
    disarmAll();
    printSummary();
    // A blocker is printed, never an exit code of its own (as VP-S16); only a failed session is one.
    process.exitCode = run.sessionFailed ? 1 : 0;
  }
}

main().catch((error) => {
  emit('blocker', `unexpected-error: ${error instanceof Error ? error.message : String(error)}`);
  process.exitCode = 1;
});

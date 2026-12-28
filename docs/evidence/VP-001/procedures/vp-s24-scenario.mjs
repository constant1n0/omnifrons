#!/usr/bin/env node
// VP-S24 scenario orchestrator (desktop-stack-verification-plan.md, catalog
// row VP-S24: "Interrupted publication and idempotent retry"). Drives the
// retained packaged artifact's own GUI through `tauri-driver`, killing the
// product twice and restarting it through NEW WebDriver sessions: pick the
// scratch workspace, approve the `vp-outbox-agent` fixture, approve the
// `fake-proton-drive` binary as the Proton Drive provider through the
// product's chooser, run the fixture (one PDF, `heavy.pdf`), publish it, kill
// the product with the publication at `published-local`, restart, kill it
// again after the registration with the upload held at the provider, restart,
// repeat the same publish request, resume the upload with the explicit retry,
// and restart once more. Every step is read back from what the product
// renders and from what it, the fake and the filesystem hold. It emits a
// `key=value` transcript of OBSERVATIONS ONLY: `derive_interrupted_publication`
// (`tools/evidence-validator/src/derive.rs`) is the sole place a
// `result`/`observed_state` exists, and the `observation <field> value=<bool>`
// lines carry exactly the fields of its `InterruptedPublicationObservations`,
// each defaulted to "not proven" and flipped only by a bounded, positive check
// (the pure classifiers in `vp-s24-observations.mjs`).
//
// DISCLOSURE: the provider binary is `fake-proton-drive`, a faithful local
// fake of the Proton Drive CLI (crates/omnifrons-test-fakes), standing in for
// the real backend. The product's own adapter (`ProtonDriveCliBlobStore`) ran
// against it; no real CLI, credential, account or network was involved. The
// fake takes its failure modes from `<cache>/fake/mode` and records each
// call's argv in `<cache>/fake/calls.jsonl` (read for argv only: the
// environment each record carries is never printed); the objects it holds
// are the files under `<cache>/fake/remote/`.
//
// How each leg is driven, and what cannot be:
// - kill after `published-local`: the registration is one local append to the
//   Catalog straight after the journal line, with no hook to stop between the
//   two, so the exact instant is not reachable (printed as an unobservable
//   leg). The state is: the procedure makes the Catalog file read-only before
//   the publish, the product's own registration then fails and the
//   publication stands at `published-local` without a record (rendered
//   `registration-pending`, HAP-001-R29), and the product is killed in that
//   state. The journal therefore also carries the `registration-pending` step
//   a crash at the instant would not; the restart's recovery reads only the
//   verified `published-local` and registers from it. The Catalog is made
//   writable again right after the kill;
// - kill after registration: the fake's `hang` mode holds the first provider
//   call of the upload step (a listing), so the restart that registers the
//   publication (the listing's replay) is stopped with the record in the
//   Catalog and no `provider-upload` step journaled, and the product is
//   killed there. The provider's own call
//   is a child process of the product and outlives it (it only lists);
//   the procedure waits for it to end, then makes the fake reachable;
// - the repeated publish request: a second run of the fixture writes the same
//   bytes; its candidate is approved (typed digest) and published again;
// - the resume: the explicit "Retry upload" the restarted product offers on
//   the `pending` record (HAP-001-R30: nothing retries silently).
//
// Invoked as `node vp-s24-scenario.mjs <baseUrl> <applicationPath>
// <fixturePath> <fakeProviderPath> <workspaceDir>` by `vp-s24-linux.sh`,
// after its AV1/AV2 gate, with `XDG_DATA_HOME=<root>/data`.

import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { accessSync, chmodSync, constants, existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import { pathToFileURL } from 'node:url';

import { createSession, deleteSession, clickElement, executeScript, findElement, getElementText, refreshPage, sendKeysToElement } from './webdriver-session.mjs';
import { runScenarioSession, withDeadline } from './scenario-session.mjs';
import { driveChooserWithPath, WORKSPACE_CHOOSER_STRATEGIES } from './vp-s6-xdotool.mjs';
import { asciiJson } from './transcript-text.mjs';
import { approvalIdFromWire, findCandidateRow, parseApprovalBlock, parseJsonl, pollKeepingLast } from './vp-s22-observations.mjs';
import { callsSummary, evaluateConfirmation, evaluateUnconfirmedCompletion, providerStateRecords } from './vp-s25-observations.mjs';
import {
  buildFacts,
  evaluateAcknowledgement,
  evaluateCounts,
  evaluateFalseCompletion,
  evaluateInterruptionAfterRegistration,
  evaluateInterruptionAtPublishedLocal,
  evaluateNotResumed,
  evaluateResume,
  evaluateResumedRegistration,
  evaluateUncertainRendering,
  journalSteps,
  publicationIdFor,
  publicationRowRead,
} from './vp-s24-observations.mjs';

function emit(key, value) {
  process.stdout.write(`${key}=${value}\n`);
}
function emitObservation(name, value) {
  emit('observation', `${name} value=${value}`);
}

// -- Bounds. Nothing here retries; each is one bounded wait per observation. --

const POLL_INTERVAL_MS = 250;
const ELEMENT_READY_TIMEOUT_MS = 10_000;
const CHOOSER_TIMEOUT_MS = 15_000;
const RUN_TIMEOUT_MS = 40_000;
const STEP_TIMEOUT_MS = 20_000;
const PUBLISH_TIMEOUT_MS = 40_000;
const MANIFEST_TIMEOUT_MS = 5_000;
/** How long a restarted product may take to register the publication and call the held provider. */
const RESUME_TIMEOUT_MS = 100_000;
/** The reload that triggers the listing's replay when the mount did not. */
const RELOAD_AFTER_MS = 15_000;
const KILL_GONE_TIMEOUT_MS = 10_000;
/** The held provider call sleeps 60 s in the fake's `hang` mode. */
const PROVIDER_CALL_END_TIMEOUT_MS = 90_000;
const FILE_READ_LIMIT = 4 * 1024 * 1024;

const ADAPTER_ID = 'stream-json-cli';
const AGENT_SECTION = "//section[@aria-label='Agent']";
const APP_IDENTIFIER = 'dev.omnifrons.app';
const PROMPT = 'VP-S24: write the file and propose its publication.';
const CONFIGURED_PREFIX = 'Set up:';
const PROVIDER_CACHE_DIR = 'proton-drive-cache';
const SHELL_COMM = process.env.VP001_S24_PRODUCT_COMM ?? 'omnifrons-shell';
const REACHABLE_MODE = '';
const HANG_MODE = 'hang\n';
const ENTRY_NAME = 'heavy.pdf';
/** A terminal Candidates cell: success and refusals alike, so reaching it says only that the row settled, never that it published. */
const SETTLED_CELL = /^(registered|published-local|registration-pending|provider-synced|integrity-mismatch|duplicate-publication|outbox-escape|outbox-linked|refused) [0-9a-f]{8}$/u;

// -- Page scripts (read-only except the named clicks). --

const SELECT_CONTROLS_SCRIPT = `
  const adapterSelect = document.querySelector('#agent-adapter');
  if (!adapterSelect) { return 'no-adapter-select'; }
  adapterSelect.value = arguments[0];
  adapterSelect.dispatchEvent(new Event('change', { bubbles: true }));
  const approvalSelect = document.querySelector('#agent-approval');
  const own = Array.from(approvalSelect.options).filter((option) => option.value !== '' && option.text.includes(arguments[1]));
  if (own.length === 0) { return 'no-approval-option'; }
  approvalSelect.selectedIndex = own[own.length - 1].index;
  approvalSelect.dispatchEvent(new Event('change', { bubbles: true }));
  return approvalSelect.value;
`;

const CANDIDATE_ROWS_SCRIPT = `
  const section = document.querySelector('section[aria-label="Candidates"]');
  if (!section) { return null; }
  return Array.from(section.querySelectorAll('tbody tr')).map((row, index) => ({
    index,
    cells: Array.from(row.children).map((cell) => cell.textContent.trim()),
  }));
`;

const CLICK_ROW_BUTTON_SCRIPT = `
  const section = document.querySelector('section[aria-label="Candidates"]');
  const row = section ? section.querySelectorAll('tbody tr')[arguments[0]] : null;
  if (!row) { return 'no-row'; }
  const button = Array.from(row.querySelectorAll('button')).find((node) => node.textContent.trim() === arguments[1]);
  if (!button) { return 'no-button'; }
  if (button.disabled) { return 'disabled'; }
  button.scrollIntoView({ block: 'center' });
  button.click();
  return 'clicked';
`;

const PROBE_ROW_BUTTON_SCRIPT = `
  const section = document.querySelector('section[aria-label="Candidates"]');
  const row = section ? section.querySelectorAll('tbody tr')[arguments[0]] : null;
  const button = row ? Array.from(row.querySelectorAll('button')).find((node) => node.textContent.trim() === arguments[1]) : null;
  return button && !button.disabled ? 'ready' : 'absent';
`;

const APPROVAL_BLOCK_SCRIPT = `
  const block = document.querySelector('[data-testid="publication-approval"]');
  if (!block) { return null; }
  return Array.from(block.querySelectorAll('p')).map((node) => node.textContent.trim());
`;

const CLICK_APPROVE_PUBLICATION_SCRIPT = `
  const block = document.querySelector('[data-testid="publication-approval"]');
  const button = block ? Array.from(block.querySelectorAll('button')).find((node) => node.textContent.trim() === 'Approve publication') : null;
  if (!button) { return 'no-button'; }
  if (button.disabled) { return 'disabled'; }
  button.scrollIntoView({ block: 'center' });
  button.click();
  return 'clicked';
`;

const APPROVALS_COUNT_SCRIPT = `
  const list = document.querySelector('ul[aria-label="Approvals list"]');
  return list ? list.children.length : null;
`;

const START_STATE_SCRIPT = `
  const start = Array.from(document.querySelectorAll('section[aria-label="Agent"] button')).find((node) => node.textContent.trim() === 'Start');
  return start ? { startDisabled: start.disabled } : null;
`;

// The Publications table as drawn: one entry per body row, cells in column
// order (names, state, provider state, reference, catalog id, availability).
const PUBLICATION_ROWS_SCRIPT = `
  const section = document.querySelector('section[aria-label="Publications"]');
  if (!section) { return null; }
  return Array.from(section.querySelectorAll('tbody tr')).map((row) => Array.from(row.children).map((cell) => cell.textContent.trim()));
`;

// The "Publication actions" list inside it: an absent list is an empty one
// (the component renders nothing when no publication needs a word), but only
// when the Publications section itself was read.
const ACTION_ITEMS_SCRIPT = `
  const publications = document.querySelector('section[aria-label="Publications"]');
  if (!publications) { return null; }
  const section = publications.querySelector('section[aria-label="Publication actions"]');
  if (!section) { return []; }
  return Array.from(section.querySelectorAll('li')).map((item) => ({
    text: item.firstElementChild ? item.firstElementChild.textContent.trim() : '',
    buttons: Array.from(item.querySelectorAll('button')).map((node) => node.textContent.trim() + (node.disabled ? ' (disabled)' : '')),
  }));
`;

// Clicks "Retry upload" on the Publication actions item whose first element
// names the entry (scrolled into view first).
const CLICK_RETRY_SCRIPT = `
  const publications = document.querySelector('section[aria-label="Publications"]');
  const section = publications ? publications.querySelector('section[aria-label="Publication actions"]') : null;
  const item = section ? Array.from(section.querySelectorAll('li')).find((node) => node.firstElementChild && node.firstElementChild.textContent.trim() === arguments[0]) : null;
  if (!item) { return 'no-item'; }
  const button = Array.from(item.querySelectorAll('button')).find((node) => node.textContent.trim() === 'Retry upload');
  if (!button) { return 'no-button'; }
  if (button.disabled) { return 'disabled'; }
  button.scrollIntoView({ block: 'center' });
  button.click();
  return 'clicked';
`;

// The error banner's whole text (`<code>: <message> (publication <short>, catalog <id>)`
// for a duplicate), and the transcript's lines (the shell's `publication <short>: <state>` lines).
const BANNER_TEXT_SCRIPT = `
  const banner = document.querySelector('[data-testid="agent-error-banner"]');
  return banner ? banner.textContent.trim() : null;
`;

const TRANSCRIPT_LINES_SCRIPT = `
  const list = document.querySelector('ul[aria-label="Agent transcript"]');
  return list ? Array.from(list.querySelectorAll('li')).map((node) => node.textContent.trim()) : null;
`;

const PROVIDER_STATE_SCRIPT = `
  const node = document.querySelector('p[aria-label="Provider state"]');
  return node ? node.textContent.trim() : null;
`;

const CLICK_PROVIDER_BUTTON_SCRIPT = `
  const section = document.querySelector('section[aria-labelledby="provider-heading"]');
  const scope = arguments[1] === 'chosen' ? section && section.querySelector('[aria-label="Chosen program"]') : section;
  const button = scope ? Array.from(scope.querySelectorAll('button')).find((node) => node.textContent.trim().startsWith(arguments[0])) : null;
  if (!button) { return 'no-button'; }
  if (button.disabled) { return 'disabled'; }
  button.scrollIntoView({ block: 'center' });
  button.click();
  return 'clicked';
`;

const CHOSEN_PROGRAM_SCRIPT = `
  const section = document.querySelector('section[aria-labelledby="provider-heading"]');
  const chosen = section ? section.querySelector('[aria-label="Chosen program"]') : null;
  return chosen ? chosen.textContent.trim() : null;
`;

const WORKSPACE_LINE_SCRIPT = `
  const node = Array.from(document.querySelectorAll('section[aria-label="Agent"] p')).find((item) => item.textContent.trim().startsWith('Workspace:'));
  return node ? node.textContent.trim() : null;
`;

// -- Helpers shared by the steps below. --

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

function waitForElement(baseUrl, sessionId, using, value, timeoutMs) {
  return pollUntil(() => findElement(baseUrl, sessionId, using, value), timeoutMs);
}

/** One bounded read whose failure is reported and read as "not read" (`null`), never thrown past the readings already taken. */
async function attempt(label, read) {
  try {
    return await read();
  } catch (error) {
    emitObservation('read_failed', `${label} reason=${asciiJson(error instanceof Error ? error.message : String(error))}`);
    return null;
  }
}

async function pickWorkspace(baseUrl, sessionId, workspaceDir) {
  const pickButton = await waitForElement(baseUrl, sessionId, 'xpath', `${AGENT_SECTION}//button[text()='Pick workspace']`, ELEMENT_READY_TIMEOUT_MS);
  if (pickButton === null) return { ok: false, blocker: 'pick-workspace-button-not-found' };
  await clickElement(baseUrl, sessionId, pickButton);
  // Not branched on: a chooser that never closes still falls through to the
  // wait below, which raises its own blocker.
  driveChooserWithPath('Select Folder', workspaceDir, CHOOSER_TIMEOUT_MS, { emit, strategies: WORKSPACE_CHOOSER_STRATEGIES });
  const confirmed = await waitForElement(baseUrl, sessionId, 'xpath', `${AGENT_SECTION}//p[starts-with(normalize-space(.), 'Workspace:')]`, CHOOSER_TIMEOUT_MS);
  return confirmed === null ? { ok: false, blocker: 'workspace-chooser-timeout' } : { ok: true };
}

/**
 * The workspace of a (re)launched product: shown on launch when the product
 * keeps it, picked through the chooser when it does not. Returns a blocker
 * name, or `null` when the Agent panel shows the workspace.
 */
async function openWorkspace({ baseUrl, sessionId, workspaceDir, label }) {
  const script = (source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), 'script');
  const shown = await pollUntil(() => script(WORKSPACE_LINE_SCRIPT), ELEMENT_READY_TIMEOUT_MS);
  // Whether the product kept a workspace line on launch, never the line itself (it names a path).
  emitObservation(`${label}_workspace_line_shown_on_launch`, shown !== null);
  if (shown === null || !shown.includes(workspaceDir)) {
    const picked = await pickWorkspace(baseUrl, sessionId, workspaceDir);
    if (!picked.ok) return picked.blocker;
  }
  const line = await pollUntil(() => script(WORKSPACE_LINE_SCRIPT), ELEMENT_READY_TIMEOUT_MS);
  return line !== null && line.includes(workspaceDir) ? null : 'workspace-not-target';
}

async function approveFixture(baseUrl, sessionId, fixturePath) {
  const countBefore = (await executeScript(baseUrl, sessionId, APPROVALS_COUNT_SCRIPT, [])) ?? 0;
  const pickButton = await waitForElement(baseUrl, sessionId, 'xpath', "//section[@aria-label='Executable approval']//button[text()='Pick executable']", ELEMENT_READY_TIMEOUT_MS);
  if (pickButton === null) return { ok: false, blocker: 'pick-executable-button-not-found' };
  await clickElement(baseUrl, sessionId, pickButton);
  driveChooserWithPath('Open File', fixturePath, CHOOSER_TIMEOUT_MS, { emit });
  const panel = await waitForElement(baseUrl, sessionId, 'xpath', "//div[@aria-label='Candidate evidence']", CHOOSER_TIMEOUT_MS);
  if (panel === null) return { ok: false, blocker: 'executable-chooser-timeout' };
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

/**
 * Chooses the fake CLI through the provider section's own chooser, checks the
 * probe it shows (a short digest and a size, no path), approves it, and reads
 * the section's state line. The caller never touches a credential.
 */
async function approveProvider(baseUrl, sessionId, providerPath) {
  const script = (source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), 'script');
  const ready = await pollUntil(async () => ((await script(CLICK_PROVIDER_BUTTON_SCRIPT, ['Choose', 'section'])) === 'clicked' ? 'clicked' : null), ELEMENT_READY_TIMEOUT_MS);
  if (ready === null) return { ok: false, blocker: 'choose-provider-button-not-found', state: null, probe: null };
  driveChooserWithPath('Open File', providerPath, CHOOSER_TIMEOUT_MS, { emit });
  const probe = await pollUntil(() => script(CHOSEN_PROGRAM_SCRIPT), CHOOSER_TIMEOUT_MS);
  if (probe === null) return { ok: false, blocker: 'provider-chooser-timeout', state: null, probe: null };
  const approve = await pollUntil(async () => ((await script(CLICK_PROVIDER_BUTTON_SCRIPT, ['Approve', 'chosen'])) === 'clicked' ? 'clicked' : null), STEP_TIMEOUT_MS);
  if (approve === null) return { ok: false, blocker: 'approve-provider-button-not-found', state: null, probe };
  const state = await pollUntil(async () => {
    const text = await script(PROVIDER_STATE_SCRIPT);
    return typeof text === 'string' && text.startsWith(CONFIGURED_PREFIX) ? text : null;
  }, STEP_TIMEOUT_MS);
  return { ok: state !== null, blocker: state === null ? 'provider-not-configured-after-approval' : null, state, probe };
}

/**
 * Selects the adapter and the fixture's approval (reloading first, since the
 * approvals list is fetched once on mount). A restarted product that no
 * longer lists the approval has it approved again through the chooser.
 * Returns a blocker name, or the approval's wire id.
 */
async function selectControls({ baseUrl, sessionId, fixturePath }) {
  const script = (source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), 'script');
  await withDeadline(refreshPage(baseUrl, sessionId), 'refresh');
  if ((await waitForElement(baseUrl, sessionId, 'css selector', '#agent-adapter', ELEMENT_READY_TIMEOUT_MS)) === null) return { blocker: 'adapter-select-not-found' };
  let selected = await script(SELECT_CONTROLS_SCRIPT, [ADAPTER_ID, basename(fixturePath)]);
  if (selected === 'no-approval-option') {
    const approved = await approveFixture(baseUrl, sessionId, fixturePath);
    if (!approved.ok) return { blocker: approved.blocker };
    await withDeadline(refreshPage(baseUrl, sessionId), 'refresh');
    if ((await waitForElement(baseUrl, sessionId, 'css selector', '#agent-adapter', ELEMENT_READY_TIMEOUT_MS)) === null) return { blocker: 'adapter-select-not-found-after-refresh' };
    selected = await script(SELECT_CONTROLS_SCRIPT, [ADAPTER_ID, basename(fixturePath)]);
  }
  if (selected === 'no-approval-option' || selected === 'no-adapter-select') return { blocker: 'no-approval-option-after-approval' };
  emit('gate', `controls-selected adapter=${ADAPTER_ID} approval_id=${selected}`);
  return { approvalId: selected };
}

// -- Reads and writes on disk (Linux only, like the rest of this procedure). --

/** The product's application-data directory (Tauri's `app_local_data_dir`), or `null` when the work area is not there. */
function findAppDataDir() {
  const home = process.env.HOME ?? '';
  const candidates = [process.env.VP001_APP_DATA_DIR, join(process.env.XDG_DATA_HOME ?? join(home, '.local', 'share'), APP_IDENTIFIER)].filter(Boolean);
  return candidates.find((dir) => existsSync(join(dir, 'work-area', 'journal'))) ?? null;
}

function readTextOrNull(path) {
  try {
    return readFileSync(path, 'utf8');
  } catch {
    return null;
  }
}

function sizeOrNull(path) {
  try {
    return statSync(path).size;
  } catch {
    return null;
  }
}

/** The fixture's own manifest: what it writes and the digest of each file. */
function readManifest(fixturePath, workspaceDir) {
  try {
    const output = execFileSync(fixturePath, ['--manifest'], { cwd: workspaceDir, encoding: 'utf8', timeout: MANIFEST_TIMEOUT_MS });
    const manifest = JSON.parse(output);
    return Array.isArray(manifest.files) && manifest.files.length > 0 ? manifest : null;
  } catch {
    return null;
  }
}

/** Sets the fake's failure mode (read once when each call starts, so it changes only later calls) and makes sure its object store exists. */
function setFakeMode(cacheDir, text) {
  mkdirSync(join(cacheDir, 'fake', 'remote'), { recursive: true, mode: 0o700 });
  writeFileSync(join(cacheDir, 'fake', 'mode'), text);
}

/** The calls log as parsed lines: `[]` before any call, `null` when it could not be read as one. */
function readCalls(cacheDir) {
  const path = join(cacheDir, 'fake', 'calls.jsonl');
  if (!existsSync(path)) return existsSync(join(cacheDir, 'fake')) ? [] : null;
  return parseJsonl(readTextOrNull(path));
}

const callCount = (cacheDir) => readCalls(cacheDir)?.length ?? null;

/** The Catalog's parsed lines (`null` when unread), from the workspace. */
function readCatalogLines(workspaceDir) {
  return parseJsonl(readTextOrNull(join(workspaceDir, '.omnifrons', 'catalog.jsonl')));
}

/** The publication journal's parsed lines (`null` when unread). */
function readJournalLines(appData) {
  return appData === null ? null : parseJsonl(readTextOrNull(join(appData, 'work-area', 'journal', 'publications.jsonl')));
}

/** The Catalog `record` lines carrying a content digest: how many, `null` when the Catalog was not read. */
export function recordCount(lines, sha256) {
  return Array.isArray(lines) ? lines.filter((line) => line?.event === 'record' && line.record?.digest?.hex === sha256).length : null;
}

/** The record the Catalog holds for a content digest, or `null`. */
function recordOf(lines, sha256) {
  return (Array.isArray(lines) ? lines.find((line) => line?.event === 'record' && line.record?.digest?.hex === sha256)?.record : null) ?? null;
}

/** Every regular file below `dir`; `null` when a directory could not be read (a missing store is not an empty one). */
export function listFiles(dir) {
  const files = [];
  const pending = [dir];
  while (pending.length > 0) {
    const current = pending.pop();
    let entries;
    try {
      entries = readdirSync(current, { withFileTypes: true });
    } catch {
      return null;
    }
    for (const entry of entries) {
      const path = join(current, entry.name);
      if (entry.isDirectory()) pending.push(path);
      else if (entry.isFile()) files.push(path);
    }
  }
  return files;
}

/** The staging names the local adapter leaves behind a crash: `.<hex>.<pid>-<seq>.part`. They are not copies. */
const isStagingName = (path) => /^\.[0-9a-f]{64}\..+\.part$/u.test(basename(path));

function sha256OfFileOrNull(path) {
  try {
    if (statSync(path).size > FILE_READ_LIMIT) return null;
    return createHash('sha256').update(readFileSync(path)).digest('hex');
  } catch {
    return null;
  }
}

/**
 * How many of `files` hold the content `sha256`. A file that could not be
 * read leaves the count unproven (`null`) unless a second match already
 * demonstrates a count above one.
 */
export function matchingCount(files, sha256) {
  if (files === null) return null;
  let matches = 0;
  let unread = 0;
  for (const path of files) {
    const digest = sha256OfFileOrNull(path);
    if (digest === null) unread += 1;
    else if (digest === sha256) matches += 1;
  }
  return unread > 0 && matches <= 1 ? null : matches;
}

/** One counts reading (records, local copies, uploaded objects) of the entry, printed and returned. */
function takeReading({ ctx, workspaceDir, label, restart = false, resumed = false }) {
  const sha256 = ctx.entry.sha256;
  const records = recordCount(readCatalogLines(workspaceDir), sha256);
  const assetFiles = ctx.appData === null ? null : listFiles(join(ctx.appData, 'asset-roots'));
  const copies = assetFiles === null ? null : matchingCount(assetFiles.filter((path) => !isStagingName(path)), sha256);
  const staging = assetFiles === null ? null : assetFiles.filter(isStagingName).length;
  const remoteFiles = ctx.cacheDir === null ? null : listFiles(join(ctx.cacheDir, 'fake', 'remote'));
  const objects = matchingCount(remoteFiles, sha256);
  const reading = { label, restart, resumed, records, copies, objects, objectsTotal: remoteFiles === null ? null : remoteFiles.length };
  ctx.readings.push(reading);
  emitObservation(`counts_${label}`, asciiJson({ records, copies, objects, objectsTotal: reading.objectsTotal, stagingFiles: staging, afterRestart: restart, afterResume: resumed }));
  return reading;
}

/** The Catalog's latest provider-state line of one publication, `null` when unread or absent. */
function catalogStateOf(workspaceDir, publicationId) {
  const latest = providerStateRecords(readCatalogLines(workspaceDir));
  return latest === null ? null : (latest[publicationId] ?? null);
}

/** Keeps the Catalog's latest provider-state line with the calls-log length at the reading (a reading taken before the upload resumed). */
function noteCatalogState(ctx, workspaceDir) {
  const latest = ctx.publicationId === null ? null : catalogStateOf(workspaceDir, ctx.publicationId);
  ctx.catalogStates.push({ latest, callsLength: ctx.cacheDir === null ? null : callCount(ctx.cacheDir) });
}

/** The journal's steps of one publication, printed as the transcript's journal lines. */
function printJournal(label, appData, publicationId) {
  const steps = journalSteps(readJournalLines(appData), publicationId);
  emitObservation(`journal_${label}`, asciiJson(steps));
  return steps;
}

// -- Processes: the kill, and the provider calls that outlive it. --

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

/**
 * The provider CLI calls running as children of the given product processes:
 * a child whose argument list names the `filesystem` command group. Only the
 * pids are kept, never an argument.
 */
function providerCalls(parents) {
  const found = [];
  for (const entry of readdirSync('/proc')) {
    if (!/^\d+$/u.test(entry)) continue;
    try {
      const stat = readFileSync(`/proc/${entry}/stat`, 'utf8');
      const parent = Number(stat.slice(stat.lastIndexOf(')') + 2).split(' ')[1]);
      if (parents.includes(parent) && readFileSync(`/proc/${entry}/cmdline`, 'utf8').split('\0').includes('filesystem')) found.push(Number(entry));
    } catch {
      // The process ended between the listing and the read.
    }
  }
  return found;
}

const allGone = (pids) => pids.every((pid) => !existsSync(`/proc/${pid}`));

/**
 * SIGKILL the packaged app (found by exact process name) and wait until it is
 * gone. `held` are the provider calls it had running; they are not signalled.
 * Returns what was observed; never throws.
 */
async function killApp(label) {
  const pids = pidsByComm(SHELL_COMM);
  const held = providerCalls(pids);
  for (const pid of pids) {
    try {
      process.kill(pid, 'SIGKILL');
    } catch {
      // Already gone.
    }
  }
  const gone = pids.length > 0 && (await pollUntil(() => (allGone(pids) ? true : null), KILL_GONE_TIMEOUT_MS)) === true;
  emitObservation(`${label}_app_killed`, `${asciiJson({ processes: pids.length, signal: 'SIGKILL', gone, providerCallsRunning: held.length })}`);
  return { killed: pids.length > 0 && gone, held };
}

/** Waits for the provider calls the killed product left running to end on their own (they are never signalled). */
async function awaitProviderCalls(label, held) {
  const ended = held.length === 0 || (await pollUntil(() => (allGone(held) ? true : null), PROVIDER_CALL_END_TIMEOUT_MS)) === true;
  emitObservation(`${label}_provider_calls_ended`, asciiJson({ outlived: held.length, ended }));
  return ended;
}

// -- The publication of the fixture entry, and the page readings between steps. --

/**
 * Starts one run of the fixture and waits for its candidate row; returns a
 * blocker name or `null`. The adapter and approval choices live in the
 * renderer's state, which a reload resets, so Start is only clicked once it is
 * read enabled (a disabled Start would otherwise look like a run that never
 * produced a candidate: the first VP-S24 evidence run's `candidates-timeout`).
 */
export async function startRun({ baseUrl, sessionId, entry, startReadyMs = STEP_TIMEOUT_MS }) {
  const script = (source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), 'script');
  const prompt = await waitForElement(baseUrl, sessionId, 'css selector', '#agent-prompt', ELEMENT_READY_TIMEOUT_MS);
  if (prompt === null) return 'prompt-not-found';
  await sendKeysToElement(baseUrl, sessionId, prompt, PROMPT);
  const startButton = await waitForElement(baseUrl, sessionId, 'xpath', `${AGENT_SECTION}//button[text()='Start']`, ELEMENT_READY_TIMEOUT_MS);
  if (startButton === null) return 'start-button-not-found';
  const startReady = await pollUntil(async () => ((await script(START_STATE_SCRIPT))?.startDisabled === false ? true : null), startReadyMs);
  if (startReady === null) return 'start-button-disabled';
  await clickElement(baseUrl, sessionId, startButton);
  const inventory = await pollKeepingLast({
    read: () => script(CANDIDATE_ROWS_SCRIPT),
    accept: (rows) => findCandidateRow(rows, { sha256: entry.sha256, raw: entry.name }) !== null,
    timeoutMs: RUN_TIMEOUT_MS,
    intervalMs: POLL_INTERVAL_MS,
  });
  for (const row of inventory.last ?? []) emitObservation(`candidate_row_${row.index}`, asciiJson(row.cells));
  if (inventory.accepted === null) return 'candidates-timeout';
  await pollUntil(async () => ((await script(START_STATE_SCRIPT))?.startDisabled === false ? true : null), STEP_TIMEOUT_MS);
  return null;
}

/**
 * Approves and publishes the fixture file through the Candidates table:
 * Approve, the typed short digest, Approve publication, Publish. Never throws
 * for a product refusal; the returned `status` says how far it got. `settled`
 * means the row reached a terminal cell (success and refusals alike: the cell
 * itself says which) or the error banner named a duplicate publication, which
 * is the acknowledgement of a repeated request and leaves the row `approved`.
 * `banner` is the banner's text and `transcript` the transcript's lines at
 * that moment, read once after the click.
 */
async function publishFile({ baseUrl, sessionId, entry }) {
  const call = (label, promise) => withDeadline(promise, label);
  const script = (source, args = []) => call('script', executeScript(baseUrl, sessionId, source, args));
  const readRows = () => script(CANDIDATE_ROWS_SCRIPT);
  const row = findCandidateRow(await readRows(), { sha256: entry.sha256, raw: entry.name });
  if (row === null) return { status: 'no-row', finalCell: null, banner: null, transcript: null };
  const stopped = (status) => ({ status, finalCell: null, banner: null, transcript: null });
  // `disabled` is a busy panel (a previous publication still settling): retry.
  const approveClick = await pollUntil(async () => {
    const result = await script(CLICK_ROW_BUTTON_SCRIPT, [row.index, 'Approve']);
    return result === 'clicked' || result === 'no-button' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (approveClick !== 'clicked') return stopped(approveClick === null ? 'approve-click-timeout' : 'not-approvable');
  const block = await pollUntil(async () => {
    const parsed = parseApprovalBlock(await script(APPROVAL_BLOCK_SCRIPT));
    return parsed.sha256 === entry.sha256 && parsed.sha256Short !== null ? parsed : null;
  }, STEP_TIMEOUT_MS);
  if (block === null) return stopped('approval-block-timeout');
  const input = await findElement(baseUrl, sessionId, 'css selector', '#agent-approval-confirm-input');
  await sendKeysToElement(baseUrl, sessionId, input, block.sha256Short);
  const approved = await pollUntil(async () => ((await script(CLICK_APPROVE_PUBLICATION_SCRIPT)) === 'clicked' ? 'clicked' : null), STEP_TIMEOUT_MS);
  if (approved === null) return stopped('approve-publication-timeout');
  const publishReady = await pollUntil(async () => ((await script(PROBE_ROW_BUTTON_SCRIPT, [row.index, 'Publish'])) === 'ready' ? 'ready' : null), STEP_TIMEOUT_MS);
  if (publishReady === null) return stopped('publish-button-timeout');
  const publishClick = await pollUntil(async () => ((await script(CLICK_ROW_BUTTON_SCRIPT, [row.index, 'Publish'])) === 'clicked' ? 'clicked' : null), STEP_TIMEOUT_MS);
  if (publishClick === null) return stopped('publish-click-timeout');
  const settled = await pollUntil(async () => {
    const cell = (await readRows())?.[row.index]?.cells[7] ?? null;
    if (cell !== null && SETTLED_CELL.test(cell)) return { cell, banner: null };
    const banner = await script(BANNER_TEXT_SCRIPT);
    return typeof banner === 'string' && banner.startsWith('duplicate-publication') ? { cell, banner } : null;
  }, PUBLISH_TIMEOUT_MS);
  if (settled === null) return stopped('publish-timeout');
  const transcript = await attempt('publish-transcript', () => script(TRANSCRIPT_LINES_SCRIPT));
  return { status: 'settled', finalCell: settled.cell, banner: settled.banner, transcript };
}

/**
 * A reload (the Publications list is fetched once on mount, so a table read
 * before it is stale: the reload is also what runs the restart replay) and the
 * two readings of the surface: the table and the actions list. A wait that
 * never saw `expectedRows` keeps the last table it did read; each reading that
 * failed is `null`.
 */
async function takeSnapshot({ baseUrl, sessionId, label, expectedRows = 1 }) {
  const script = (source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), 'script');
  await withDeadline(refreshPage(baseUrl, sessionId), 'refresh');
  const waited = await pollKeepingLast({
    read: () => script(PUBLICATION_ROWS_SCRIPT),
    accept: (rows) => rows.length >= expectedRows,
    timeoutMs: STEP_TIMEOUT_MS,
    intervalMs: POLL_INTERVAL_MS,
  });
  const rows = waited.accepted ?? waited.last;
  const actions = await attempt(`${label}-actions`, () => script(ACTION_ITEMS_SCRIPT));
  for (const [index, cells] of (rows ?? []).entries()) emitObservation(`snapshot_${label}_row_${index}`, asciiJson(cells));
  emitObservation(`snapshot_${label}_actions`, asciiJson(actions));
  return { rows, actions };
}

/** Clicks "Retry upload" for the named entry (once the panel is not busy) and waits for `settled` over a table and actions reading. */
async function retryUpload({ baseUrl, sessionId, entryName, settled }) {
  const script = (source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), 'script');
  const clicked = await pollUntil(async () => {
    const result = await script(CLICK_RETRY_SCRIPT, [entryName]);
    return result === 'clicked' || result === 'no-item' || result === 'no-button' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (clicked !== 'clicked') return { status: clicked === null ? 'retry-click-timeout' : clicked };
  const done = await pollKeepingLast({
    read: async () => ({ rows: await script(PUBLICATION_ROWS_SCRIPT), actions: await script(ACTION_ITEMS_SCRIPT) }),
    accept: (reading) => settled(reading),
    timeoutMs: PUBLISH_TIMEOUT_MS,
    intervalMs: POLL_INTERVAL_MS,
  });
  return { status: done.accepted === null ? 'retry-timeout' : 'retried' };
}

// -- The scenario. --

/** The restarts the counts must be read after (the first two kills' restarts and the last clean one). */
const EXPECTED_RESTARTS = 3;
const CATALOG_RELATIVE = ['.omnifrons', 'catalog.jsonl'];

/** Everything the steps read, kept where the `finalize` can fold it whatever step ended the run. */
export function newContext(workspaceDir) {
  return {
    workspaceDir,
    blocker: null,
    sessionFailed: false,
    killed: false,
    appData: null,
    cacheDir: null,
    entry: null,
    providerApproved: false,
    publicationId: null,
    /** The identity the journal's `approved` line gives, shaped as a Catalog record for the table lookup before a record exists. */
    pseudoRecord: null,
    publishCells: [],
    snapshots: {},
    readings: [],
    /** The Catalog's latest provider-state line at each reading taken before the upload resumed. */
    catalogStates: [],
    legA: { killed: false, steps: null, records: null, copies: null },
    restart1: { steps: null, records: null },
    legB: { killed: false, steps: null, records: null, callsBefore: null, callsAfter: null },
    callsBeforeRestart: null,
    callsAfterKillB: null,
    notResumed: { notResumed: false },
    ack: null,
    resume: null,
  };
}

const catalogPath = (workspaceDir) => join(workspaceDir, ...CATALOG_RELATIVE);

/**
 * Makes the Catalog file read-only (creating it empty when absent, so a read
 * of it still answers "no record"): the product's registration, a local
 * append, then fails. Returns whether the file now refuses a write for this
 * process (a root user, or a filesystem that ignores modes, would not).
 */
function lockCatalog(workspaceDir) {
  const path = catalogPath(workspaceDir);
  mkdirSync(join(workspaceDir, CATALOG_RELATIVE[0]), { recursive: true });
  writeFileSync(path, '', { flag: 'a' });
  chmodSync(path, 0o444);
  try {
    accessSync(path, constants.W_OK);
    return false;
  } catch {
    return true;
  }
}

/** Makes the Catalog writable again; never throws (the caller's `finalize` retries it). */
function unlockCatalog(workspaceDir) {
  try {
    chmodSync(catalogPath(workspaceDir), 0o644);
    return true;
  } catch {
    return false;
  }
}

/** One snapshot, kept in the context under its label as soon as it is read. */
async function snapshot({ baseUrl, sessionId, ctx, label }) {
  const taken = await attempt(`${label}-snapshot`, () => takeSnapshot({ baseUrl, sessionId, label }));
  // How many calls the log held once the table was read: a `synced` row is judged against the calls up to here.
  if (taken !== null) ctx.snapshots[label] = { ...taken, callsLength: ctx.cacheDir === null ? null : callCount(ctx.cacheDir) };
  return taken;
}

/** The Publications row of the entry in a snapshot, read by its Catalog identity (the record, or the journal's identity before one exists). */
function entryIn(ctx, taken, record) {
  // Before registration the row has no Catalog cell, so it is found by its file name (publicationRowRead).
  return publicationRowRead(taken?.rows ?? null, record ?? ctx.pseudoRecord, ctx.entry?.name ?? null);
}

const sessionOpen = { value: false };

/**
 * One WebDriver session: `before` runs ahead of the launch, `body` inside it.
 * A kill ends a session without a clean DELETE; the next segment creates a
 * NEW session, which is the restart under test.
 */
async function segment({ name, ctx, baseUrl, applicationPath, before = () => {}, body }) {
  emit('gate', `segment-start name=${name}`);
  ctx.killed = false;
  sessionOpen.value = true;
  const webdriver = {
    createSession,
    deleteSession: async (url, sessionId) => {
      try {
        return await deleteSession(url, sessionId);
      } catch (error) {
        // After a SIGKILL the driver may refuse the delete of a session whose
        // app is gone; that is the expected shape of the kill, not a blocker.
        if (!ctx.killed) throw error;
        emitObservation(`${name}_session_delete_after_kill`, asciiJson(error instanceof Error ? error.message : String(error)));
        return undefined;
      }
    },
  };
  let status = 1;
  try {
    before();
    status = await runScenarioSession({
      baseUrl,
      applicationPath,
      emit,
      webdriver,
      body: async (sessionId) => {
        try {
          await body(sessionId);
        } catch (error) {
          ctx.blocker = `unexpected-error: ${asciiJson(error instanceof Error ? error.message : String(error))}`;
          if (process.env.VP001_DEBUG) console.error(error);
        }
      },
    });
  } catch (error) {
    ctx.blocker = `${name}-failed: ${asciiJson(error instanceof Error ? error.message : String(error))}`;
  } finally {
    sessionOpen.value = false;
  }
  emit('gate', `segment-end name=${name} status=${status}`);
  if (status !== 0) {
    ctx.sessionFailed = true;
    if (ctx.blocker === null) ctx.blocker = `${name}-session-failed`;
  }
}

/** Segment 1: set up, publish with the Catalog refusing the registration, kill with the publication at `published-local`. */
async function publishThenKill({ ctx, baseUrl, sessionId, fixturePath, providerPath, workspaceDir }) {
  const manifest = readManifest(fixturePath, workspaceDir);
  if (manifest === null) return void (ctx.blocker = 'manifest-unavailable');
  const entry = manifest.files.find((file) => file.name === ENTRY_NAME);
  if (entry === undefined) return void (ctx.blocker = 'manifest-lacks-the-entry');
  ctx.entry = entry;
  emitObservation('manifest', asciiJson({ mode: manifest.mode, files: manifest.files.map((file) => ({ name: file.name, sha256: file.sha256.slice(0, 8), size: file.size })) }));

  const workspaceResult = await pickWorkspace(baseUrl, sessionId, workspaceDir);
  if (!workspaceResult.ok) return void (ctx.blocker = workspaceResult.blocker);
  const provider = await approveProvider(baseUrl, sessionId, providerPath);
  emitObservation('provider_probe', asciiJson(provider.probe));
  emitObservation('provider_state_line', asciiJson(provider.state));
  ctx.providerApproved = provider.ok;
  if (!provider.ok) return void (ctx.blocker = provider.blocker);
  const approvalResult = await approveFixture(baseUrl, sessionId, fixturePath);
  if (!approvalResult.ok) return void (ctx.blocker = approvalResult.blocker);
  const controls = await selectControls({ baseUrl, sessionId, fixturePath });
  if (controls.blocker !== undefined) return void (ctx.blocker = controls.blocker);
  emitObservation('executable_approval_id_decimal', approvalIdFromWire(controls.approvalId));
  ctx.appData = findAppDataDir();
  emitObservation('app_data_dir_found', ctx.appData !== null);
  if (ctx.appData === null) return void (ctx.blocker = 'app-data-dir-not-found');
  ctx.cacheDir = join(ctx.appData, 'work-area', PROVIDER_CACHE_DIR);
  // The provider is reachable; nothing calls it before the registration.
  setFakeMode(ctx.cacheDir, REACHABLE_MODE);

  // The Catalog refuses the product's registration write.
  const locked = lockCatalog(workspaceDir);
  emitObservation('catalog_write_refused', locked);
  if (!locked) return void (ctx.blocker = 'catalog-still-writable');

  const blocker = await startRun({ baseUrl, sessionId, entry });
  if (blocker !== null) return void (ctx.blocker = blocker);
  const published = await publishFile({ baseUrl, sessionId, entry }).catch((error) => ({ status: `error: ${error instanceof Error ? error.message : String(error)}`, finalCell: null, banner: null, transcript: null }));
  emitObservation(`publish_${ENTRY_NAME}`, asciiJson({ status: published.status, finalCell: published.finalCell }));
  // Kept before any Catalog record is required: a `registration-pending` entry
  // has none, and its settled cell is the only reading of that failure.
  ctx.publishCells.push(typeof published.finalCell === 'string' ? published.finalCell : null);

  const journalLines = readJournalLines(ctx.appData);
  ctx.publicationId = publicationIdFor(journalLines, entry.sha256);
  emitObservation('publication_id_short', asciiJson(ctx.publicationId === null ? null : ctx.publicationId.slice(0, 8)));
  const approvedLine = Array.isArray(journalLines) ? journalLines.find((line) => line?.event === 'approved' && line.sha256 === entry.sha256) : null;
  if (ctx.publicationId !== null && typeof approvedLine?.assetRootId === 'string') ctx.pseudoRecord = { assetRootId: approvedLine.assetRootId, publicationId: ctx.publicationId };
  await snapshot({ baseUrl, sessionId, ctx, label: 'published-local' });

  // The first kill, with the publication at `published-local` and no record.
  ctx.killed = true;
  const kill = await killApp('first');
  // State first: the Catalog is writable again before any read below.
  unlockCatalog(workspaceDir);
  const steps = printJournal('first_kill', ctx.appData, ctx.publicationId);
  const reading = takeReading({ ctx, workspaceDir, label: 'first-kill' });
  noteCatalogState(ctx, workspaceDir);
  ctx.legA = { killed: kill.killed, steps, records: reading.records, copies: reading.copies };
  if (!kill.killed) ctx.blocker = 'first-app-not-killed';
}

/**
 * Segment 2: the restart (the fake holds every provider call) registers the
 * publication from `published-local` and calls the held provider; the product
 * is killed there, before any `provider-upload` step.
 */
async function restartAndKillAfterRegistration({ ctx, baseUrl, sessionId, workspaceDir }) {
  const opened = await openWorkspace({ baseUrl, sessionId, workspaceDir, label: 'restart_1' });
  if (opened !== null) {
    takeReading({ ctx, workspaceDir, label: 'first-restart-unopened' });
    return void (ctx.blocker = opened);
  }
  const sha256 = ctx.entry.sha256;
  const started = Date.now();
  let reloaded = false;
  let registered = false;
  for (;;) {
    // A count above one is a demonstrated contradiction, not a missing registration: it ends the wait and is read below.
    registered = (recordCount(readCatalogLines(workspaceDir), sha256) ?? 0) >= 1 && (callCount(ctx.cacheDir) ?? -1) > (ctx.callsBeforeRestart ?? Number.MAX_SAFE_INTEGER);
    if (registered || Date.now() - started >= RESUME_TIMEOUT_MS) break;
    if (!reloaded && Date.now() - started >= RELOAD_AFTER_MS) {
      // The listing's replay runs on mount; a reload runs it again.
      reloaded = true;
      await attempt('restart-1-reload', () => withDeadline(refreshPage(baseUrl, sessionId), 'refresh'));
      emitObservation('restart_1_reloaded', true);
    }
    await sleep(POLL_INTERVAL_MS);
  }
  emitObservation('restart_1_registered_and_provider_called', registered);
  if (!registered) {
    // A count read on this path too, so a record count above one still reaches the fold.
    takeReading({ ctx, workspaceDir, label: 'first-restart-unresumed', restart: true });
    // Demonstrated only from its own readings: the journal at `published-local`,
    // no record, and the table (reloaded once more) still `registration-pending`.
    const taken = await snapshot({ baseUrl, sessionId, ctx, label: 'restart-1-unresumed' });
    const steps = printJournal('restart_1_unresumed', ctx.appData, ctx.publicationId);
    ctx.notResumed = evaluateNotResumed({ steps, records: recordCount(readCatalogLines(workspaceDir), sha256), entry: entryIn(ctx, taken, null) });
    return void (ctx.blocker = 'registration-not-resumed-after-restart');
  }
  takeReading({ ctx, workspaceDir, label: 'first-restart', restart: true });
  noteCatalogState(ctx, workspaceDir);
  ctx.legB.callsBefore = ctx.callsBeforeRestart;

  // The second kill, with the registration done and the upload held.
  ctx.killed = true;
  const kill = await killApp('second');
  ctx.legB.killed = kill.killed;
  ctx.legB.callsAfter = callCount(ctx.cacheDir);
  ctx.legB.steps = printJournal('second_kill', ctx.appData, ctx.publicationId);
  ctx.legB.records = recordCount(readCatalogLines(workspaceDir), sha256);
  ctx.restart1 = { steps: ctx.legB.steps, records: ctx.legB.records };
  if (!kill.killed) return void (ctx.blocker = 'second-app-not-killed');
  // The provider call the product left running only lists; it ends on its own.
  await awaitProviderCalls('second', kill.held);
  setFakeMode(ctx.cacheDir, REACHABLE_MODE);
  ctx.callsAfterKillB = callCount(ctx.cacheDir);
}

/**
 * Segment 3: the restart with the provider reachable shows the record
 * `pending`; the same publish request is repeated (a second run writes the
 * same bytes) and must acknowledge the existing record; the upload is then
 * resumed with the explicit retry.
 */
async function repeatThenResume({ ctx, baseUrl, sessionId, fixturePath, workspaceDir }) {
  const opened = await openWorkspace({ baseUrl, sessionId, workspaceDir, label: 'restart_2' });
  if (opened !== null) {
    takeReading({ ctx, workspaceDir, label: 'second-restart-unopened' });
    return void (ctx.blocker = opened);
  }
  const { entry } = ctx;
  const record = () => recordOf(readCatalogLines(workspaceDir), entry.sha256);

  const restarted = await snapshot({ baseUrl, sessionId, ctx, label: 'restart-2' });
  const before = takeReading({ ctx, workspaceDir, label: 'second-restart', restart: true });
  noteCatalogState(ctx, workspaceDir);
  emitObservation('restart_2_row', asciiJson(entryIn(ctx, restarted, record())));

  // The repeated publish request, for the same bytes. The snapshot reloaded the
  // page, which resets the adapter and approval choices: select them again.
  const controls = await selectControls({ baseUrl, sessionId, fixturePath });
  if (controls.blocker !== undefined) return void (ctx.blocker = controls.blocker);
  const blocker = await startRun({ baseUrl, sessionId, entry });
  if (blocker !== null) return void (ctx.blocker = blocker);
  const repeated = await publishFile({ baseUrl, sessionId, entry }).catch((error) => ({ status: `error: ${error instanceof Error ? error.message : String(error)}`, finalCell: null, banner: null, transcript: null }));
  const lines = Array.isArray(repeated.transcript) ? repeated.transcript.filter((line) => /^publication [0-9a-f]{8}: /u.test(line)) : null;
  emitObservation('repeated_request', asciiJson({ status: repeated.status, finalCell: repeated.finalCell, banner: repeated.banner, transcriptLines: lines }));
  ctx.publishCells.push(typeof repeated.finalCell === 'string' ? repeated.finalCell : null);
  const after = takeReading({ ctx, workspaceDir, label: 'after-repeat' });
  noteCatalogState(ctx, workspaceDir);
  ctx.ack = evaluateAcknowledgement({
    banner: repeated.banner,
    transcript: lines,
    cell: repeated.finalCell,
    publicationId: ctx.publicationId,
    recordsBefore: before.records,
    recordsAfter: after.records,
  });
  emitObservation('repeated_request_result', asciiJson(ctx.ack));
  const afterRepeat = await snapshot({ baseUrl, sessionId, ctx, label: 'after-repeat' });

  // The resume: the explicit retry, unless the product already uploaded on its own.
  const current = record();
  const alreadySynced = entryIn(ctx, afterRepeat, current).provider === 'synced';
  const retried = alreadySynced
    ? { status: 'not-needed-already-synced' }
    : await retryUpload({
        baseUrl,
        sessionId,
        entryName: ENTRY_NAME,
        settled: (reading) => publicationRowRead(reading.rows, current ?? ctx.pseudoRecord, ctx.entry?.name ?? null).provider === 'synced',
      });
  emitObservation('resume_retry', asciiJson(retried));
  await snapshot({ baseUrl, sessionId, ctx, label: 'resumed' });
  takeReading({ ctx, workspaceDir, label: 'after-resume', resumed: true });
}

/** Segment 4: one more restart, now with the upload settled. */
async function restartSettled({ ctx, baseUrl, sessionId, workspaceDir }) {
  const opened = await openWorkspace({ baseUrl, sessionId, workspaceDir, label: 'restart_3' });
  if (opened !== null) {
    takeReading({ ctx, workspaceDir, label: 'third-restart-unopened' });
    return void (ctx.blocker = opened);
  }
  const settled = await snapshot({ baseUrl, sessionId, ctx, label: 'restart-3' });
  emitObservation('restart_3_row', asciiJson(entryIn(ctx, settled, recordOf(readCatalogLines(workspaceDir), ctx.entry.sha256))));
  takeReading({ ctx, workspaceDir, label: 'third-restart', restart: true, resumed: true });
}

/**
 * Folds every reading the segments took into the facts, whatever segment
 * ended the run: a reading that was never taken is an unread input, so an
 * unread proof stays false and a contradiction found in a reading that was
 * taken still stands.
 */
export function foldFacts({ ctx, parts }) {
  const sha256 = ctx.entry?.sha256 ?? null;
  const catalogLines = readCatalogLines(ctx.workspaceDir);
  const record = sha256 === null ? null : recordOf(catalogLines, sha256);
  const publicationId = record?.publicationId ?? ctx.publicationId;
  const entryAt = (label) => publicationRowRead(ctx.snapshots[label]?.rows ?? null, record ?? ctx.pseudoRecord, ctx.entry?.name ?? null);
  const calls = ctx.cacheDir === null ? null : callsSummary(readCalls(ctx.cacheDir));
  const baseline = ctx.callsAfterKillB;

  const resumedEntry = entryAt('resumed');
  const remoteSize = record === null || ctx.cacheDir === null ? null : sizeOrNull(join(ctx.cacheDir, 'fake', 'remote', 'Omnifrons', record.assetRootId, record.publicationId));
  const confirmation = evaluateConfirmation({ calls, after: baseline ?? Number.MAX_SAFE_INTEGER, publicationId: publicationId ?? '', remoteSize, recordSize: record?.size ?? null });
  const unconfirmed = evaluateUnconfirmedCompletion({ entry: resumedEntry, calls, after: baseline, publicationId: publicationId ?? '' });
  // Readings taken before the upload resumed: the offline publication, the
  // restart that left it pending and the repeated request's own table.
  const falseCompletion = evaluateFalseCompletion({
    entries: ['published-local', 'restart-2', 'after-repeat'].map((label) => ({ entry: entryAt(label), callsLength: ctx.snapshots[label]?.callsLength ?? null })),
    catalogStates: ctx.catalogStates,
    cells: ctx.publishCells,
    calls,
    publicationId,
    unconfirmed,
  });

  if (calls !== null) {
    const counts = {};
    for (const call of calls) counts[call.command] = (counts[call.command] ?? 0) + 1;
    emitObservation('calls_summary', asciiJson({ total: calls.length, byCommand: counts, beforeRestart: ctx.callsBeforeRestart, afterSecondKill: baseline }));
  }
  emitObservation('remote_object_size', asciiJson(remoteSize));
  Object.assign(parts, {
    providerApproved: ctx.providerApproved,
    adapterExercised: calls !== null && calls.some((call) => call.command === 'list' || call.command === 'upload'),
    legA: evaluateInterruptionAtPublishedLocal(ctx.legA),
    resumedRegistration: evaluateResumedRegistration(ctx.restart1),
    legB: evaluateInterruptionAfterRegistration(ctx.legB),
    counts: evaluateCounts({ readings: ctx.readings, expectedRestarts: EXPECTED_RESTARTS }),
    ack: ctx.ack ?? { acknowledged: false, createdRecord: false },
    uncertain: evaluateUncertainRendering(['restart-2', 'after-repeat', 'resumed', 'restart-3'].map(entryAt)),
    falseCompletion,
    notResumed: ctx.notResumed,
    resume: evaluateResume({ entry: resumedEntry, confirmation }),
  });
}

/**
 * Restores the state this procedure changed, folds what was read and prints
 * the facts and the disclosures. Idempotent: the normal end and a SIGTERM
 * both reach it. State first: the Catalog is writable and the fake reachable
 * before any read, so a read that throws can never leave either changed.
 */
let finalized = false;
function finalize(ctx, parts) {
  if (finalized) return;
  finalized = true;
  if (!unlockCatalog(ctx.workspaceDir) && existsSync(catalogPath(ctx.workspaceDir))) emitObservation('restore_failed', asciiJson('catalog-still-read-only'));
  if (ctx.cacheDir !== null) {
    try {
      setFakeMode(ctx.cacheDir, REACHABLE_MODE);
    } catch {
      // The fake's mode is only this run's own state.
    }
  }
  try {
    foldFacts({ ctx, parts });
  } catch (error) {
    emitObservation('fold_failed', asciiJson(error instanceof Error ? error.message : String(error)));
  }
  emitObservation('unobservable_leg', 'kill-at-the-instant-between-published-local-and-registration reason=registration-is-one-local-append-straight-after-the-journal-line-with-no-hook-the-state-was-reached-by-making-the-catalog-refuse-the-write-so-the-journal-also-carries-registration-pending');
  emitObservation('leg_route', 'kill-after-registration route=the-fake-holds-the-first-provider-call-of-the-upload-step-a-listing-so-the-kill-lands-with-the-record-registered-and-no-provider-upload-step-journaled');
  for (const [key, value] of Object.entries(buildFacts(parts))) emitObservation(key, value);
  if (ctx.blocker !== null) emit('blocker', ctx.blocker);
}

async function main() {
  const [baseUrl, applicationPath, fixturePath, providerPath, workspaceDir] = process.argv.slice(2);
  if (!baseUrl || !applicationPath || !fixturePath || !providerPath || !workspaceDir) {
    process.stderr.write('usage: vp-s24-scenario.mjs <baseUrl> <applicationPath> <fixturePath> <fakeProviderPath> <workspaceDir>\n');
    process.exitCode = 2;
    return;
  }
  emit('gate', 'provider-backend kind=local-fake binary=fake-proton-drive note=a-faithful-local-fake-stands-in-for-the-real-backend-the-products-own-adapter-ran-against-it-no-real-cli-credential-account-or-network');
  const parts = { identityGated: true }; // AV1/AV2 already ran in vp-s24-linux.sh.
  const ctx = newContext(workspaceDir);
  // Node's default SIGTERM action skips `finally`: the step's `timeout` would
  // lose the facts. While a session is open `runScenarioSession`'s own handler
  // tears it down and exits; otherwise exit here.
  process.on('SIGTERM', () => {
    finalize(ctx, parts);
    if (!sessionOpen.value) {
      emit('blocker', 'terminated: SIGTERM');
      process.exit(143);
    }
  });
  const common = { ctx, baseUrl, applicationPath };
  const args = { ctx, baseUrl, fixturePath, providerPath, workspaceDir };
  try {
    await segment({ ...common, name: 'publish-catalog-refused', body: (sessionId) => publishThenKill({ ...args, sessionId }) });
    if (ctx.blocker === null) {
      await segment({
        ...common,
        name: 'restart-1-upload-held',
        // The count is taken before the launch: the restart's replay may call the provider as soon as the page mounts.
        before: () => {
          ctx.callsBeforeRestart = callCount(ctx.cacheDir);
          setFakeMode(ctx.cacheDir, HANG_MODE);
          emitObservation('fake_mode', asciiJson('hang'));
        },
        body: (sessionId) => restartAndKillAfterRegistration({ ...args, sessionId }),
      });
    }
    if (ctx.blocker === null) await segment({ ...common, name: 'restart-2-repeat-and-resume', body: (sessionId) => repeatThenResume({ ...args, sessionId }) });
    if (ctx.blocker === null) await segment({ ...common, name: 'restart-3-settled', body: (sessionId) => restartSettled({ ...args, sessionId }) });
  } finally {
    finalize(ctx, parts);
    process.exitCode = ctx.sessionFailed ? 1 : 0;
  }
}

// Only run when executed directly, never when imported.
// pathToFileURL, not `file://${argv[1]}`: a Windows path (D:\...) only matches
// import.meta.url once converted, and the node tests run this file everywhere.
if (process.argv[1] !== undefined && import.meta.url === pathToFileURL(process.argv[1]).href) {
  await main();
}

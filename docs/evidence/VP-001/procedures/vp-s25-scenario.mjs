#!/usr/bin/env node
// VP-S25 scenario orchestrator (desktop-stack-verification-plan.md, catalog
// row VP-S25: "Provider unavailable, non-retryable refusal, then device
// relocation with a pending upload"). Drives the retained packaged
// artifact's own GUI through `tauri-driver`: pick the scratch workspace,
// approve the `vp-outbox-agent` fixture, approve the `fake-proton-drive`
// binary as the Proton Drive provider through the product's chooser, run the
// fixture (two PDFs), approve and publish both while the provider is
// unreachable, provoke a non-retryable refusal on the second, relocate the
// device asset path, restore reachability, re-verify, and resume the pending
// upload. Every step is read back from what the product renders and from
// what it and the fake left on disk. It emits a `key=value` transcript of
// OBSERVATIONS ONLY: `derive_provider_failure`
// (`tools/evidence-validator/src/derive.rs`) is the sole place a
// `result`/`observed_state` exists, and the `observation <field> value=<bool>`
// lines carry exactly the fields of its `ProviderFailureObservations`, each
// defaulted to "not proven" and flipped only by a bounded, positive check
// (the pure classifiers in `vp-s25-observations.mjs`).
//
// DISCLOSURE: the provider binary is `fake-proton-drive`, a faithful local
// fake of the Proton Drive CLI (crates/omnifrons-test-fakes), standing in for
// the real backend. The product's own adapter (`ProtonDriveCliBlobStore`)
// ran against it; no real CLI, credential, account or network was involved.
// The fake takes its failure modes from `<cache>/fake/mode` and records each
// call's argv in `<cache>/fake/calls.jsonl`: that log is the adapter's
// confirmation observation, and it is read for argv only (the environment each
// record carries is never printed).
//
// How each leg is driven, and what cannot be:
// - unreachable provider: the fake's `network-error` mode; reachable again
//   is an empty mode file;
// - the non-retryable refusal: the Proton adapter maps every CLI failure to a
//   retryable `unavailable`, so the provider cannot refuse an upload. The
//   product ends a record `failed` / `locator-broken` when an explicit
//   retry finds the device copy gone here and the object absent at the
//   remote (a device that held the bytes): the procedure removes the second
//   entry's device copy and retries it while the fake is reachable;
// - the device asset path change: no product surface changes it (the path is
//   `asset-roots/<id>` under the product data directory), so a directory
//   move on disk is the only route, and the row stays `uncertain` on
//   `device_path_changed_through_product`. What the product then renders is
//   still read: HAP-001-R27 and R29 require `unknown` (R29 also names
//   `relocated-pending-upload`) until the bytes are re-verified; since issue
//   #364 the product renders `local` only while the device copy verifies by
//   digest, so it is expected to say `unknown` after the move and `local`
//   once the root is back (observed, not assumed: `local` after the move is
//   the contradiction);
// - "the pending upload resumes": an explicit "Retry upload" after the
//   directory is moved back (HAP-001-R30: nothing retries silently).
//
// Invoked as `node vp-s25-scenario.mjs <baseUrl> <applicationPath>
// <fixturePath> <fakeProviderPath> <workspaceDir>` by `vp-s25-linux.sh`,
// after its AV1/AV2 gate, with `XDG_DATA_HOME=<root>/data`.

import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, renameSync, rmdirSync, statSync, unlinkSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import { pathToFileURL } from 'node:url';

import { runScenarioSession, withDeadline } from './scenario-session.mjs';
import { clickElement, executeScript, findElement, getElementText, refreshPage, sendKeysToElement } from './webdriver-session.mjs';
import { driveChooserWithPath, WORKSPACE_CHOOSER_STRATEGIES } from './vp-s6-xdotool.mjs';
import { asciiJson } from './transcript-text.mjs';
import { approvalIdFromWire, findCandidateRow, parseApprovalBlock, parseJsonl, pollKeepingLast } from './vp-s22-observations.mjs';
import {
  buildFacts,
  callsSummary,
  entryRead,
  evaluateConfirmation,
  evaluatePublishCells,
  evaluateUnconfirmedCompletion,
  evaluateOffline,
  evaluateRefusal,
  evaluateRelocation,
  evaluateSilence,
  evaluateVocabulary,
  foldRefusals,
  providerStateRecords,
} from './vp-s25-observations.mjs';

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
/** The idle window a "not retried silently" sample spans; it ends after the page is idle. */
const IDLE_WINDOW_MS = 4_000;

const ADAPTER_ID = 'stream-json-cli';
const AGENT_SECTION = "//section[@aria-label='Agent']";
const APP_IDENTIFIER = 'dev.omnifrons.app';
const PROMPT = 'VP-S25: write the files and propose their publication.';
const CONFIGURED_PREFIX = 'Set up:';
const PROVIDER_CACHE_DIR = 'proton-drive-cache';
const RELOCATED_SUFFIX = '.vp-s25-relocated';
const UNREACHABLE_MODE = 'network-error\n';
const REACHABLE_MODE = '';
/** A terminal Candidates cell: success and refusals alike, so reaching it says only that the row settled, never that it published. */
const SETTLED_CELL = /^(registered|published-local|registration-pending|provider-synced|integrity-mismatch|duplicate-publication|outbox-escape|outbox-linked|refused) [0-9a-f]{8}$/u;

// -- Page scripts (read-only except the named clicks). --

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
    sentence: (Array.from(item.querySelectorAll('p')).find((node) => !node.hasAttribute('role')) || { textContent: null }).textContent,
    alert: (item.querySelector('p[role="alert"]') || { textContent: null }).textContent,
    // Label contract with vp-s25-observations.mjs (buttonLabel): the visible label,
    // with ' (disabled)' appended for a disabled button (a disabled button is still offered).
    buttons: Array.from(item.querySelectorAll('button')).map((node) => node.textContent.trim() + (node.disabled ? ' (disabled)' : '')),
  }));
`;

const PUBLICATIONS_TEXT_SCRIPT = `
  const section = document.querySelector('section[aria-label="Publications"]');
  return section ? section.textContent : null;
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

/** Sets the fake's failure mode: read once when each call starts, so it changes only later calls. */
function setFakeMode(cacheDir, text) {
  mkdirSync(join(cacheDir, 'fake'), { recursive: true, mode: 0o700 });
  writeFileSync(join(cacheDir, 'fake', 'mode'), text);
}

/** The calls log as parsed lines: `[]` before any call, `null` when it could not be read as one. */
function readCalls(cacheDir) {
  const path = join(cacheDir, 'fake', 'calls.jsonl');
  if (!existsSync(path)) return existsSync(join(cacheDir, 'fake')) ? [] : null;
  return parseJsonl(readTextOrNull(path));
}

const callCount = (cacheDir) => readCalls(cacheDir)?.length ?? null;

/** The Catalog's `record` lines and its parsed lines, from the workspace. */
function readCatalog(workspaceDir) {
  const lines = parseJsonl(readTextOrNull(join(workspaceDir, '.omnifrons', 'catalog.jsonl')));
  return { lines, records: lines === null ? null : lines.filter((line) => line.event === 'record').map((line) => line.record) };
}

/**
 * Moves the asset root's directory aside and puts an empty one where it was:
 * the device path now holds none of the bytes. `track` receives the
 * relocation as soon as the directory has moved, before the replacement is
 * created, so the caller's `finally` can restore it whatever happens next; if
 * the replacement cannot be created the move is rolled back here (and `track`
 * told, `null`), and the error is rethrown.
 */
function relocateAssetRoot(appData, assetRootId, track) {
  const original = join(appData, 'asset-roots', assetRootId);
  const moved = `${original}${RELOCATED_SUFFIX}`;
  if (existsSync(moved)) throw new Error('relocation target already exists');
  const mode = statSync(original).mode & 0o777;
  renameSync(original, moved);
  const relocation = { original, moved };
  track(relocation);
  try {
    mkdirSync(original, { mode });
  } catch (error) {
    try {
      restoreAssetRoot(relocation);
      track(null);
    } catch {
      // Still tracked: the caller's `finally` retries the restore and reports a failure.
    }
    throw error;
  }
  return relocation;
}

/** Undoes `relocateAssetRoot`; removes only the empty directory this procedure created (when it exists), so a non-empty one throws and loses nothing. */
function restoreAssetRoot({ original, moved }) {
  if (existsSync(original)) rmdirSync(original);
  renameSync(moved, original);
}

// -- The publication of one fixture entry, and the page readings between steps. --

/**
 * Approves and publishes one fixture file through the Candidates table:
 * Approve, the typed short digest, Approve publication, Publish. Never throws
 * for a product refusal; the returned `status` says how far it got. `settled`
 * means the row reached a terminal cell, which may be a refusal: the cell
 * itself (`finalCell`) says which, and the Publications table decides what is
 * proven.
 */
async function publishFile({ baseUrl, sessionId, entry }) {
  const call = (label, promise) => withDeadline(promise, label);
  const readRows = () => call('read-rows', executeScript(baseUrl, sessionId, CANDIDATE_ROWS_SCRIPT, []));
  const row = findCandidateRow(await readRows(), { sha256: entry.sha256, raw: entry.name });
  if (row === null) return { status: 'no-row', finalCell: null };
  const click = (index, label) => call('click-row-button', executeScript(baseUrl, sessionId, CLICK_ROW_BUTTON_SCRIPT, [index, label]));
  // `disabled` is a busy panel (a previous publication still settling): retry.
  const approveClick = await pollUntil(async () => {
    const result = await click(row.index, 'Approve');
    return result === 'clicked' || result === 'no-button' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (approveClick !== 'clicked') return { status: approveClick === null ? 'approve-click-timeout' : 'not-approvable', finalCell: null };
  const block = await pollUntil(async () => {
    const parsed = parseApprovalBlock(await call('read-approval-block', executeScript(baseUrl, sessionId, APPROVAL_BLOCK_SCRIPT, [])));
    return parsed.sha256 === entry.sha256 && parsed.sha256Short !== null ? parsed : null;
  }, STEP_TIMEOUT_MS);
  if (block === null) return { status: 'approval-block-timeout', finalCell: null };
  const input = await findElement(baseUrl, sessionId, 'css selector', '#agent-approval-confirm-input');
  await sendKeysToElement(baseUrl, sessionId, input, block.sha256Short);
  const approved = await pollUntil(async () => {
    const result = await call('click-approve-publication', executeScript(baseUrl, sessionId, CLICK_APPROVE_PUBLICATION_SCRIPT, []));
    return result === 'clicked' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (approved === null) return { status: 'approve-publication-timeout', finalCell: null };
  const publishReady = await pollUntil(async () => {
    const result = await call('probe-publish', executeScript(baseUrl, sessionId, PROBE_ROW_BUTTON_SCRIPT, [row.index, 'Publish']));
    return result === 'ready' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (publishReady === null) return { status: 'publish-button-timeout', finalCell: null };
  const publishClick = await pollUntil(async () => {
    const result = await click(row.index, 'Publish');
    return result === 'clicked' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (publishClick === null) return { status: 'publish-click-timeout', finalCell: null };
  const finalCell = await pollUntil(async () => {
    const cell = (await readRows())?.[row.index]?.cells[7] ?? null;
    return cell !== null && SETTLED_CELL.test(cell) ? cell : null;
  }, PUBLISH_TIMEOUT_MS);
  return { status: finalCell === null ? 'publish-timeout' : 'settled', finalCell };
}

/**
 * A reload (the Publications list is fetched once on mount, so a table read
 * before it is stale) and the three readings of the surface: the table, the
 * actions list and the section's text. A wait that never saw `expectedRows`
 * keeps the last table it did read; each reading that failed is `null`.
 */
async function takeSnapshot({ baseUrl, sessionId, label, expectedRows }) {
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
  const text = await attempt(`${label}-text`, () => script(PUBLICATIONS_TEXT_SCRIPT));
  for (const [index, cells] of (rows ?? []).entries()) emitObservation(`snapshot_${label}_row_${index}`, asciiJson(cells));
  emitObservation(`snapshot_${label}_actions`, asciiJson(actions === null ? null : actions.map((item) => ({ text: item.text, sentence: item.sentence, alert: item.alert, buttons: item.buttons }))));
  return { rows, actions, text };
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

/**
 * Waits an idle window and samples the calls log again. `before` is the count
 * sampled right after the last deliberate action (a click, a file move, a mode
 * change) and before the reload or mode change that opens the window, so a
 * call the product makes on its own in between (on mount, or when the
 * provider is reachable again) lies inside the window and counts as silent.
 */
async function idleWindow(cacheDir, before) {
  await sleep(IDLE_WINDOW_MS);
  return { before, after: callCount(cacheDir) };
}

// -- The scenario. --

/** The idle windows and snapshots a proof of silence or of the closed vocabulary must span. */
const EXPECTED_WINDOWS = 5;
const EXPECTED_SNAPSHOTS = 6;
/** The snapshots that read the refused entry (every one after its refusal), in order. */
const REFUSAL_LABELS = ['refused', 'relocated-unreachable', 'relocated-reachable', 'restored', 'resumed'];

const FIRST = 'first.pdf';
const SECOND = 'second.pdf';

/** Everything the steps read, kept where the `finally` can fold it whatever step ended the run. */
function newContext() {
  return { blocker: null, appData: null, cacheDir: null, relocation: null, providerApproved: false, snapshots: [], windows: [], retryBaseline: null, entries: null, publishCells: [] };
}

async function drive({ baseUrl, sessionId, fixturePath, providerPath, workspaceDir, ctx }) {
  const script = (source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), 'script');
  const manifest = readManifest(fixturePath, workspaceDir);
  if (manifest === null) return void (ctx.blocker = 'manifest-unavailable');
  const first = manifest.files.find((file) => file.name === FIRST);
  const second = manifest.files.find((file) => file.name === SECOND);
  if (first === undefined || second === undefined) return void (ctx.blocker = 'manifest-lacks-the-two-entries');
  ctx.entries = { first, second };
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
  // The approvals list fetches once on mount: reload so the new approval appears.
  await refreshPage(baseUrl, sessionId);
  if ((await waitForElement(baseUrl, sessionId, 'css selector', '#agent-adapter', ELEMENT_READY_TIMEOUT_MS)) === null) {
    return void (ctx.blocker = 'adapter-select-not-found-after-refresh');
  }
  const selected = await script(SELECT_CONTROLS_SCRIPT, [ADAPTER_ID, basename(fixturePath)]);
  if (selected === 'no-approval-option') return void (ctx.blocker = 'no-approval-option-after-refresh');
  emit('gate', `controls-selected adapter=${ADAPTER_ID} approval_id=${selected}`);
  emitObservation('executable_approval_id_decimal', approvalIdFromWire(selected));
  ctx.appData = findAppDataDir();
  emitObservation('app_data_dir_found', ctx.appData !== null);
  if (ctx.appData === null) return void (ctx.blocker = 'app-data-dir-not-found');
  ctx.cacheDir = join(ctx.appData, 'work-area', PROVIDER_CACHE_DIR);
  // The provider is unreachable from the first call on.
  setFakeMode(ctx.cacheDir, UNREACHABLE_MODE);
  emitObservation('fake_mode', asciiJson('network-error'));

  // -- The run, then both entries through the product's own gate, offline. --
  const prompt = await waitForElement(baseUrl, sessionId, 'css selector', '#agent-prompt', ELEMENT_READY_TIMEOUT_MS);
  if (prompt === null) return void (ctx.blocker = 'prompt-not-found');
  await sendKeysToElement(baseUrl, sessionId, prompt, PROMPT);
  const startButton = await waitForElement(baseUrl, sessionId, 'xpath', `${AGENT_SECTION}//button[text()='Start']`, ELEMENT_READY_TIMEOUT_MS);
  if (startButton === null) return void (ctx.blocker = 'start-button-not-found');
  await clickElement(baseUrl, sessionId, startButton);
  const inventory = await pollKeepingLast({
    read: () => script(CANDIDATE_ROWS_SCRIPT),
    accept: (rows) => [first, second].every((entry) => findCandidateRow(rows, { sha256: entry.sha256, raw: entry.name }) !== null),
    timeoutMs: RUN_TIMEOUT_MS,
    intervalMs: POLL_INTERVAL_MS,
  });
  for (const row of inventory.last ?? []) emitObservation(`candidate_row_${row.index}`, asciiJson(row.cells));
  if (inventory.accepted === null) return void (ctx.blocker = 'candidates-timeout');
  await pollUntil(async () => ((await script(START_STATE_SCRIPT))?.startDisabled === false ? true : null), STEP_TIMEOUT_MS);
  for (const entry of [first, second]) {
    const published = await publishFile({ baseUrl, sessionId, entry }).catch((error) => ({ status: `error: ${error instanceof Error ? error.message : String(error)}`, finalCell: null }));
    emitObservation(`publish_${entry.name}`, asciiJson(published));
    // Kept before any Catalog record is required: a `registration-pending`
    // entry has none, and its settled cell is the only reading of that failure.
    ctx.publishCells.push(typeof published.finalCell === 'string' ? published.finalCell : null);
  }
  await continueFromOffline({ baseUrl, sessionId, ctx, workspaceDir });
}

/** The Catalog record of a fixture entry, found by the digest its file carries (an identity independent of the table's row). */
function recordOf(workspaceDir, entry) {
  return readCatalog(workspaceDir).records?.find((record) => record.digest?.hex === entry.sha256) ?? null;
}

/** One snapshot, with the table label, kept in the context as soon as it is read. */
async function snapshot({ baseUrl, sessionId, ctx, label, expectedRows = 2 }) {
  const taken = await takeSnapshot({ baseUrl, sessionId, label, expectedRows });
  ctx.snapshots.push({ label, ...taken });
  return taken;
}

/** The offline entries, the refusal, the relocation and the resume, in the row's order. */
async function continueFromOffline({ baseUrl, sessionId, ctx, workspaceDir }) {
  const { first, second } = ctx.entries;
  const cacheDir = ctx.cacheDir;
  const recordA = recordOf(workspaceDir, first);
  const recordB = recordOf(workspaceDir, second);
  emitObservation('records_found', asciiJson({ first: recordA !== null, second: recordB !== null }));
  if (recordA === null || recordB === null) return void (ctx.blocker = 'catalog-records-not-found');

  // Every idle window below starts from a count sampled right after the last
  // deliberate action, before the reload or mode change that opens it.
  // 1. Offline: both registered, `unavailable`, `local`; the provider was called and failed.
  let before = callCount(cacheDir);
  await snapshot({ baseUrl, sessionId, ctx, label: 'offline' });
  ctx.windows.push(await idleWindow(cacheDir, before));

  // 2. The refusal on the second entry: its device copy goes, the provider is
  // reachable for the one explicit retry, then unreachable again.
  const copyB = join(ctx.appData, 'asset-roots', recordB.assetRootId, recordB.publicationId);
  if (!existsSync(copyB)) return void (ctx.blocker = 'second-device-copy-not-found');
  unlinkSync(copyB);
  setFakeMode(cacheDir, REACHABLE_MODE);
  const retried = await retryUpload({
    baseUrl,
    sessionId,
    entryName: SECOND,
    settled: (reading) => entryRead(reading.rows, recordB).provider === 'failed' || (reading.actions ?? []).some((item) => item.text === SECOND && item.alert !== null),
  });
  emitObservation('refusal_retry', asciiJson(retried));
  before = callCount(cacheDir);
  setFakeMode(cacheDir, UNREACHABLE_MODE);
  await snapshot({ baseUrl, sessionId, ctx, label: 'refused' });
  ctx.windows.push(await idleWindow(cacheDir, before));

  // 3. The device asset path changes (a directory move; no product surface does it).
  before = callCount(cacheDir);
  ctx.relocation = relocateAssetRoot(ctx.appData, recordA.assetRootId, (relocation) => void (ctx.relocation = relocation));
  await snapshot({ baseUrl, sessionId, ctx, label: 'relocated-unreachable' });
  ctx.windows.push(await idleWindow(cacheDir, before));

  // 4. Reachability is restored; the bytes are still not at the device path.
  before = callCount(cacheDir);
  setFakeMode(cacheDir, REACHABLE_MODE);
  await snapshot({ baseUrl, sessionId, ctx, label: 'relocated-reachable' });
  ctx.windows.push(await idleWindow(cacheDir, before));

  // 5. Re-verification: the bytes are back at the device path, then an explicit retry resumes the upload.
  restoreAssetRoot(ctx.relocation);
  ctx.relocation = null;
  await snapshot({ baseUrl, sessionId, ctx, label: 'restored' });
  ctx.retryBaseline = callCount(cacheDir);
  const resumed = await retryUpload({
    baseUrl,
    sessionId,
    entryName: FIRST,
    settled: (reading) => entryRead(reading.rows, recordA).provider === 'synced',
  });
  emitObservation('resume_retry', asciiJson(resumed));
  // The resume is the last deliberate action: nothing may call the provider again on its own.
  before = callCount(cacheDir);
  await snapshot({ baseUrl, sessionId, ctx, label: 'resumed' });
  ctx.windows.push(await idleWindow(cacheDir, before));
}

/**
 * Folds every reading the steps took into the facts, whatever step ended the
 * run: a snapshot that was never taken is an unread table, so an unread
 * proof stays false and a contradiction found in a snapshot that was taken
 * still stands.
 */
function foldFacts({ ctx, workspaceDir, parts }) {
  const { first, second } = ctx.entries ?? {};
  const catalog = readCatalog(workspaceDir);
  const find = (entry) => (entry === undefined ? null : (catalog.records?.find((record) => record.digest?.hex === entry.sha256) ?? null));
  const recordA = find(first);
  const recordB = find(second);
  const taken = (label) => ctx.snapshots.find((item) => item.label === label) ?? null;
  const rowsOf = (label) => taken(label)?.rows ?? null;

  const table = evaluateOffline([entryRead(rowsOf('offline'), recordA), entryRead(rowsOf('offline'), recordB)]);
  // The settled Candidates cells are their own reading: a publication that
  // settled failing is blocked even when no record or offline table was read.
  const cells = evaluatePublishCells(ctx.publishCells);
  const offline = { ...table, blocked: table.blocked || cells.blocked, falseCompletion: table.falseCompletion || cells.falseCompletion };
  const reasonB = recordB === null ? null : (providerStateRecords(catalog.lines)?.[recordB.publicationId]?.reason ?? null);
  emitObservation('refusal_catalog_reason', asciiJson(reasonB));
  const refusal = foldRefusals(
    REFUSAL_LABELS.map((label) =>
      evaluateRefusal({ entry: entryRead(rowsOf(label), recordB), catalogReason: reasonB, actions: taken(label)?.actions ?? null, entryName: SECOND }),
    ),
  );
  const calls = ctx.cacheDir === null ? null : callsSummary(readCalls(ctx.cacheDir));
  const silence = evaluateSilence({ windows: ctx.windows, controlRead: calls !== null && calls.length > 0, expected: EXPECTED_WINDOWS });
  const relocation = evaluateRelocation([entryRead(rowsOf('relocated-unreachable'), recordA), entryRead(rowsOf('relocated-reachable'), recordA)]);
  // A `synced` before the resume is a false completion, whichever entry shows
  // it; the refused entry is also read in the `resumed` snapshot, where the
  // first entry is expected to be `synced` and the second must not be.
  const falseIn = (label, record) => evaluateOffline([entryRead(rowsOf(label), record)]).falseCompletion;
  const earlyFalse =
    ['refused', 'relocated-unreachable', 'relocated-reachable', 'restored'].some((label) => [recordA, recordB].some((record) => falseIn(label, record))) || falseIn('resumed', recordB);
  const resumedRead = entryRead(rowsOf('resumed'), recordA);
  const remoteSize = recordA === null || ctx.cacheDir === null ? null : sizeOrNull(join(ctx.cacheDir, 'fake', 'remote', 'Omnifrons', recordA.assetRootId, recordA.publicationId));
  const confirmation = evaluateConfirmation({
    calls,
    after: ctx.retryBaseline ?? Number.MAX_SAFE_INTEGER,
    publicationId: recordA?.publicationId ?? '',
    remoteSize,
    recordSize: recordA?.size ?? null,
  });
  // The first entry `synced` after the resume with no upload and listing of
  // it in the calls log after the retry baseline is a completion without
  // confirmation, demonstrated only when the log and the baseline were read.
  const unconfirmed = evaluateUnconfirmedCompletion({ entry: resumedRead, calls, after: ctx.retryBaseline, publicationId: recordA?.publicationId ?? '' });
  const vocabulary = evaluateVocabulary({ snapshots: ctx.snapshots.map((item) => item.rows), texts: ctx.snapshots.map((item) => item.text), expected: EXPECTED_SNAPSHOTS, minRows: 2 });

  if (calls !== null) {
    const counts = {};
    for (const call of calls) counts[call.command] = (counts[call.command] ?? 0) + 1;
    emitObservation('calls_summary', asciiJson({ total: calls.length, byCommand: counts, windows: ctx.windows, retryBaseline: ctx.retryBaseline }));
  }
  emitObservation('remote_object_size', asciiJson(remoteSize));
  Object.assign(parts, {
    providerApproved: ctx.providerApproved,
    adapterExercised: calls !== null && calls.some((call) => call.command === 'list' || call.command === 'upload'),
    offline,
    refusal,
    silence,
    relocation,
    resume: { resumed: resumedRead.read && resumedRead.provider === 'synced', falseCompletion: earlyFalse || unconfirmed },
    confirmation,
    vocabulary,
  });
}

async function main() {
  const [baseUrl, applicationPath, fixturePath, providerPath, workspaceDir] = process.argv.slice(2);
  if (!baseUrl || !applicationPath || !fixturePath || !providerPath || !workspaceDir) {
    process.stderr.write('usage: vp-s25-scenario.mjs <baseUrl> <applicationPath> <fixturePath> <fakeProviderPath> <workspaceDir>\n');
    process.exitCode = 2;
    return;
  }
  emit('gate', 'provider-backend kind=local-fake binary=fake-proton-drive note=a-faithful-local-fake-stands-in-for-the-real-backend-the-products-own-adapter-ran-against-it-no-real-cli-credential-account-or-network');
  const parts = { identityGated: true }; // AV1/AV2 already ran in vp-s25-linux.sh.
  const ctx = newContext();
  process.exitCode = await runScenarioSession({
    baseUrl,
    applicationPath,
    emit,
    body: async (sessionId) => {
      try {
        await drive({ baseUrl, sessionId, fixturePath, providerPath, workspaceDir, ctx });
      } catch (error) {
        ctx.blocker = `unexpected-error: ${asciiJson(error instanceof Error ? error.message : String(error))}`;
        if (process.env.VP001_DEBUG) console.error(error);
      } finally {
        // State first: the directory this procedure moved goes back before
        // any read, so a read that throws can never leave it moved.
        if (ctx.relocation !== null) {
          try {
            restoreAssetRoot(ctx.relocation);
            ctx.relocation = null;
          } catch (error) {
            emitObservation('restore_failed', asciiJson(error instanceof Error ? error.message : String(error)));
          }
        }
        if (ctx.cacheDir !== null) {
          try {
            setFakeMode(ctx.cacheDir, REACHABLE_MODE);
          } catch {
            // The fake's mode is only this run's own state.
          }
        }
        try {
          foldFacts({ ctx, workspaceDir, parts });
        } catch (error) {
          emitObservation('fold_failed', asciiJson(error instanceof Error ? error.message : String(error)));
        }
        emitObservation('unobservable_leg', 'device-asset-path-change reason=no-product-surface-changes-a-device-asset-path-the-directory-was-moved-on-disk');
        for (const [key, value] of Object.entries(buildFacts(parts))) emitObservation(key, value);
        if (ctx.blocker !== null) emit('blocker', ctx.blocker);
      }
    },
  });
}

// Only run when executed directly, never when imported.
// pathToFileURL, not `file://${argv[1]}`: a Windows path (D:\...) only matches
// import.meta.url once converted, and the node tests run this file everywhere.
if (process.argv[1] !== undefined && import.meta.url === pathToFileURL(process.argv[1]).href) {
  await main();
}

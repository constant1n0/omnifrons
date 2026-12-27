#!/usr/bin/env node
// VP-S22 scenario orchestrator (desktop-stack-verification-plan.md, catalog
// row VP-S22: "Outbox publication end to end for a mediated run"). Drives
// the retained packaged artifact's own GUI end to end through `tauri-driver`
// -- pick the scratch workspace (which already declares its asset root,
// `vp-s22-linux.sh`), approve the `vp-outbox-agent` fixture through the GTK
// chooser, run it with the `stream-json-cli` adapter, read the run-end
// Candidates table, approve each file through the typed short-digest gate,
// publish it -- and then reads back what the product left: the Candidates
// and Publications surfaces, the publication journal, the project's Catalog
// file, the published copy under the asset root, and the outbox entry. It
// emits a `key=value` transcript of OBSERVATIONS ONLY, one per line.
//
// This script never names an outcome: `derive_outbox_publication`
// (`tools/evidence-validator/src/derive.rs`) is the sole place a
// `result`/`observed_state` exists. The `observation <field> value=<bool>`
// lines carry exactly the fields of its `OutboxPublicationObservations`,
// each defaulted to "not proven" and flipped only by a bounded, positive
// check (the pure classifiers in `vp-s22-observations.mjs`); the detail
// lines are the evidence a reviewer reads behind each boolean.
//
// Legs the product cannot show, reported rather than faked:
// - the attachment class: no surface names a content class for a registered
//   artifact (the Candidates and Publications tables are plain text), so
//   `attachment_class_observed` stays false and the row stays uncertain;
//
// The length leg: a file name cannot exceed the 255-byte display cap, so
// the probe is `CON.` + 247 x `l` + `.pdf` (exactly 255 bytes, reserved
// stem): the sanitizer's `_` prefix must count against the cap. The leg is
// handled when the Catalog's display name is at most 255 bytes and carries
// the prefix, or the row was rejected; a longer one is an unsafe name.
//
// What the UI cannot be trusted to show, read from disk instead: the
// renderer strips control and bidirectional characters from every name it
// draws, so a name sanitized or not looks the same in the table. The
// sanitized display name is therefore read from the Catalog record the
// product wrote (`names`), and the table is only used to find the row.
//
// Invoked as `node vp-s22-scenario.mjs <baseUrl> <applicationPath>
// <fixturePath> <workspaceDir>` by `vp-s22-linux.sh`, after its AV1/AV2 gate.

import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { basename, join } from 'node:path';

import { runScenarioSession, withDeadline } from './scenario-session.mjs';
import {
  clickElement,
  executeScript,
  findElement,
  getElementText,
  refreshPage,
  sendKeysToElement,
} from './webdriver-session.mjs';
import { driveChooserWithPath, WORKSPACE_CHOOSER_STRATEGIES } from './vp-s6-xdotool.mjs';
import {
  approvalIdFromWire,
  attachmentClassShown,
  buildFacts,
  classifyNameLeg,
  evaluateCopy,
  evaluateJournal,
  evaluateReference,
  evaluateRecord,
  evaluateRemoval,
  evaluateRendering,
  findCandidateRow,
  parseApprovalBlock,
  loadedApprovalCount,
  parseJsonl,
  selectRecord,
} from './vp-s22-observations.mjs';

function emit(key, value) {
  process.stdout.write(`${key}=${value}\n`);
}

// -- Bounds. Nothing here retries; each is one bounded wait per observation. --

const POLL_INTERVAL_MS = 250;
const ELEMENT_READY_TIMEOUT_MS = 10_000;
const CHOOSER_TIMEOUT_MS = 15_000;
const RUN_TIMEOUT_MS = 40_000;
const STEP_TIMEOUT_MS = 20_000;
const PUBLISH_TIMEOUT_MS = 30_000;
const MANIFEST_TIMEOUT_MS = 5_000;
/** How long the other Candidates rows get to appear once the report row is there. */
const INVENTORY_SETTLE_MS = 3_000;

const ADAPTER_ID = 'stream-json-cli';
const AGENT_SECTION = "//section[@aria-label='Agent']";
const STATE_BADGE = `${AGENT_SECTION}//p[starts-with(normalize-space(.), 'State:')]/strong`;
const APP_IDENTIFIER = 'dev.omnifrons.app';
const ASSET_ROOT_ID = 'main';
const PROMPT = 'VP-S22: write the files and propose their publication.';

/** The hostile-name legs: which fixture file exercises which leg. */
const LEG_FILES = { traversal: '..\\..\\escape.pdf', reserved: 'CON.pdf', bidi: 'invoice\u202Efdp.pdf' };

async function pollUntil(checkFn, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    // A rejection (e.g. "no such element" while the page renders) means "not
    // ready yet": swallowed like a falsy result; the bound turns a stuck
    // check into a blocker.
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

function waitForElement(baseUrl, sessionId, using, value, timeoutMs) {
  return pollUntil(() => findElement(baseUrl, sessionId, using, value), timeoutMs);
}

const SELECT_CONTROLS_SCRIPT = `
  const adapterSelect = document.querySelector('#agent-adapter');
  adapterSelect.value = arguments[0];
  adapterSelect.dispatchEvent(new Event('change', { bubbles: true }));
  const approvalSelect = document.querySelector('#agent-approval');
  // The fixture's own approval: the last option naming its file, never just
  // the last option (approvals from an earlier scenario may be listed).
  const own = Array.from(approvalSelect.options).filter((option) => option.value !== '' && option.text.includes(arguments[1]));
  if (own.length === 0) { return 'no-approval-option'; }
  approvalSelect.selectedIndex = own[own.length - 1].index;
  approvalSelect.dispatchEvent(new Event('change', { bubbles: true }));
  return approvalSelect.value;
`;

// The Candidates table as drawn: one entry per body row, cells in column
// order (name, size, sha256, type, class, attribution, state, action).
const CANDIDATE_ROWS_SCRIPT = `
  const section = document.querySelector('section[aria-label="Candidates"]');
  if (!section) { return null; }
  return Array.from(section.querySelectorAll('tbody tr')).map((row, index) => ({
    index,
    cells: Array.from(row.children).map((cell) => cell.textContent.trim()),
  }));
`;

// Clicks the named button of a Candidates row (scrolled into view first).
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

// Whether a Candidates row's named button is there and enabled, without clicking it.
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

const PUBLICATION_ROWS_SCRIPT = `
  const section = document.querySelector('section[aria-label="Publications"]');
  if (!section) { return null; }
  return Array.from(section.querySelectorAll('tbody tr')).map((row) => Array.from(row.children).map((cell) => cell.textContent.trim()));
`;

const APPROVALS_COUNT_SCRIPT = `
  const list = document.querySelector('ul[aria-label="Approvals list"]');
  return list ? list.children.length : null;
`;

// What the Candidates and Publications surfaces make clickable or embedded,
// and every text they draw (for a content-class label).
const RENDER_SCAN_SCRIPT = `
  const sections = ['Candidates', 'Publications'].map((label) => document.querySelector('section[aria-label="' + label + '"]'));
  if (sections.some((section) => !section)) { return null; }
  const linkAttributes = ['href', 'src', 'action', 'formaction', 'xlink:href'];
  const mediaTags = ['IMG', 'VIDEO', 'AUDIO', 'IFRAME', 'OBJECT', 'EMBED', 'CANVAS', 'A'];
  let linkElements = 0;
  let mediaElements = 0;
  for (const section of sections) {
    for (const element of [section, ...section.querySelectorAll('*')]) {
      if (linkAttributes.some((name) => element.hasAttribute(name))) { linkElements += 1; }
      if (mediaTags.includes(element.tagName)) { mediaElements += 1; }
    }
  }
  // Only an element the product itself marks as a content-class label can
  // name the attachment class; table text carries producer-supplied names.
  const classLabels = Array.from(document.querySelectorAll('[data-testid="content-class"]')).map((node) => node.textContent);
  return { linkElements, mediaElements, classLabels };
`;

const START_STATE_SCRIPT = `
  const start = Array.from(document.querySelectorAll('section[aria-label="Agent"] button')).find((node) => node.textContent.trim() === 'Start');
  return start ? { startDisabled: start.disabled } : null;
`;

async function readBadge(baseUrl, sessionId) {
  const element = await findElement(baseUrl, sessionId, 'xpath', STATE_BADGE);
  return getElementText(baseUrl, sessionId, element);
}
async function pickWorkspace(baseUrl, sessionId, workspaceDir) {
  const pickButton = await waitForElement(
    baseUrl,
    sessionId,
    'xpath',
    `${AGENT_SECTION}//button[text()='Pick workspace']`,
    ELEMENT_READY_TIMEOUT_MS,
  );
  if (pickButton === null) return { ok: false, blocker: 'pick-workspace-button-not-found' };
  await clickElement(baseUrl, sessionId, pickButton);
  // Not branched on: a chooser that never closes still falls through to the
  // wait below, which raises its own blocker (as in vp-s6-scenario.mjs).
  driveChooserWithPath('Select Folder', workspaceDir, CHOOSER_TIMEOUT_MS, {
    emit,
    strategies: WORKSPACE_CHOOSER_STRATEGIES,
  });
  const confirmed = await waitForElement(
    baseUrl,
    sessionId,
    'xpath',
    `${AGENT_SECTION}//p[starts-with(normalize-space(.), 'Workspace:')]`,
    CHOOSER_TIMEOUT_MS,
  );
  return confirmed === null ? { ok: false, blocker: 'workspace-chooser-timeout' } : { ok: true };
}

async function approveFixture(baseUrl, sessionId, fixturePath) {
  // The list may already hold approvals from an earlier scenario on this
  // runner: the fixture's own approval is the one that makes it grow.
  const countBefore = (await executeScript(baseUrl, sessionId, APPROVALS_COUNT_SCRIPT, [])) ?? 0;
  const pickButton = await waitForElement(
    baseUrl,
    sessionId,
    'xpath',
    "//section[@aria-label='Executable approval']//button[text()='Pick executable']",
    ELEMENT_READY_TIMEOUT_MS,
  );
  if (pickButton === null) return { ok: false, blocker: 'pick-executable-button-not-found' };
  await clickElement(baseUrl, sessionId, pickButton);
  driveChooserWithPath('Open File', fixturePath, CHOOSER_TIMEOUT_MS, { emit });

  const candidatePanel = await waitForElement(
    baseUrl,
    sessionId,
    'xpath',
    "//div[@aria-label='Candidate evidence']",
    CHOOSER_TIMEOUT_MS,
  );
  if (candidatePanel === null) return { ok: false, blocker: 'executable-chooser-timeout' };

  const digestElement = await findElement(
    baseUrl,
    sessionId,
    'xpath',
    "//div[@aria-label='Candidate evidence']//p[contains(., 'SHA-256 (short)')]/span",
  );
  const sha256Short = await getElementText(baseUrl, sessionId, digestElement);
  const confirmInput = await findElement(baseUrl, sessionId, 'css selector', '#approval-confirm-input');
  await sendKeysToElement(baseUrl, sessionId, confirmInput, sha256Short);
  const approveButton = await findElement(
    baseUrl,
    sessionId,
    'xpath',
    "//div[@aria-label='Candidate evidence']//button[text()='Approve']",
  );
  await clickElement(baseUrl, sessionId, approveButton);

  const approved = await pollUntil(async () => {
    const count = await executeScript(baseUrl, sessionId, APPROVALS_COUNT_SCRIPT, []);
    return Number.isInteger(count) && count > countBefore ? count : null;
  }, CHOOSER_TIMEOUT_MS);
  return approved === null ? { ok: false, blocker: 'approval-confirmation-timeout' } : { ok: true };
}


// -- Reads of what the product left behind (Linux only, like the rest of this procedure). --

/** JSON with every non-ASCII character escaped, so a hostile name never reaches the transcript raw. */
function asciiJson(value) {
  return JSON.stringify(value).replace(/[^\x20-\x7e]/gu, (char) => `\\u${char.charCodeAt(0).toString(16).padStart(4, '0')}`);
}

function emitObservation(name, value) {
  emit('observation', `${name} value=${value}`);
}

/** The product's application-data directory (Tauri's `app_local_data_dir`), or `null` when the work area is not there. */
function findAppDataDir() {
  const home = process.env.HOME ?? '';
  const candidates = [
    process.env.VP001_APP_DATA_DIR,
    join(process.env.XDG_DATA_HOME ?? join(home, '.local', 'share'), APP_IDENTIFIER),
  ].filter(Boolean);
  return candidates.find((dir) => existsSync(join(dir, 'work-area', 'journal'))) ?? null;
}

function readTextOrNull(path) {
  try {
    return readFileSync(path, 'utf8');
  } catch {
    return null;
  }
}

function sha256OfFileOrNull(path) {
  try {
    return createHash('sha256').update(readFileSync(path)).digest('hex');
  } catch {
    return null;
  }
}

function modeOrNull(path) {
  try {
    return statSync(path).mode & 0o777;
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

/** The Candidates row's facts `classifyNameLeg` needs: the state token and the class. */
function rowFacts(row) {
  return row === null ? null : { state: row.cells[6].split(' ')[0], class: row.cells[4] };
}

const PUBLISHED_CELL = /^(registered|published-local|registration-pending|provider-synced|integrity-mismatch|duplicate-publication|outbox-escape|outbox-linked|refused) [0-9a-f]{8}$/u;

/**
 * Approves and publishes one fixture file through the Candidates table:
 * Approve, the typed short digest, Approve publication, Publish. Never
 * throws for a product refusal; the returned `status` says how far it got.
 * `afterApproval` runs after the approval and before Publish is clicked.
 */
async function publishFile({ baseUrl, sessionId, entry, afterApproval, progress }) {
  const call = (label, promise) => withDeadline(promise, label);
  const readRows = () => call('read-rows', executeScript(baseUrl, sessionId, CANDIDATE_ROWS_SCRIPT, []));
  const rowOf = async () => findCandidateRow(await readRows(), { sha256: entry.sha256, raw: entry.name });
  const row = await rowOf();
  if (row === null) return { status: 'no-row', row: null, block: null, finalCell: null };
  const click = (index, label) => call('click-row-button', executeScript(baseUrl, sessionId, CLICK_ROW_BUTTON_SCRIPT, [index, label]));
  // `disabled` is a busy panel (a previous publication still settling): retry.
  const approveClick = await pollUntil(async () => {
    const result = await click(row.index, 'Approve');
    return result === 'clicked' || result === 'no-button' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (approveClick !== 'clicked') {
    return { status: approveClick === null ? 'approve-click-timeout' : 'not-approvable', row, block: null, finalCell: null };
  }
  const block = await pollUntil(async () => {
    const parsed = parseApprovalBlock(await call('read-approval-block', executeScript(baseUrl, sessionId, APPROVAL_BLOCK_SCRIPT, [])));
    return parsed.sha256 === entry.sha256 && parsed.sha256Short !== null ? parsed : null;
  }, STEP_TIMEOUT_MS);
  if (block === null) return { status: 'approval-block-timeout', row, block: null, finalCell: null };
  progress.block = block;
  const input = await findElement(baseUrl, sessionId, 'css selector', '#agent-approval-confirm-input');
  await sendKeysToElement(baseUrl, sessionId, input, block.sha256Short);
  const approved = await pollUntil(async () => {
    const result = await call('click-approve-publication', executeScript(baseUrl, sessionId, CLICK_APPROVE_PUBLICATION_SCRIPT, []));
    return result === 'clicked' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (approved === null) return { status: 'approve-publication-timeout', row, block, finalCell: null };
  // The Publish button appears once the approval has completed. Only then is
  // the entry sampled (the "present before" half of the removal check): a
  // product that removed it while approving cannot pass, and nothing
  // publishes until Publish is clicked.
  const publishReady = await pollUntil(async () => {
    const result = await call('probe-publish', executeScript(baseUrl, sessionId, PROBE_ROW_BUTTON_SCRIPT, [row.index, 'Publish']));
    return result === 'ready' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (publishReady === null) return { status: 'publish-button-timeout', row, block, finalCell: null };
  if (afterApproval) await afterApproval(block);
  const publishClick = await pollUntil(async () => {
    const result = await click(row.index, 'Publish');
    return result === 'clicked' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (publishClick === null) return { status: 'publish-click-timeout', row, block, finalCell: null };
  const finalCell = await pollUntil(async () => {
    const cell = (await readRows())?.[row.index]?.cells[7] ?? null;
    return cell !== null && PUBLISHED_CELL.test(cell) ? cell : null;
  }, PUBLISH_TIMEOUT_MS);
  return { status: finalCell === null ? 'publish-timeout' : 'published', row, block, finalCell };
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

/** The classification of one leg over every display name the Catalog recorded for it. */
function legOutcome({ kind, raw, row, names }) {
  const classify = (publishedDisplay) => classifyNameLeg({ kind, raw, row: rowFacts(row), publishedDisplay });
  if (names === null || names.length === 0) return classify(null);
  const results = names.map(classify);
  return results.find((result) => result.outcome === 'unsafe') ?? results[0];
}

async function main() {
  const [baseUrl, applicationPath, fixturePath, workspaceDir] = process.argv.slice(2);
  if (!baseUrl || !applicationPath || !fixturePath || !workspaceDir) {
    process.stderr.write('usage: vp-s22-scenario.mjs <baseUrl> <applicationPath> <fixturePath> <workspaceDir>\n');
    process.exitCode = 2;
    return;
  }

  // `parts` collects each reading as it completes, and the `finally` below
  // folds whatever is in it on every exit path (a throw, a blocker, the
  // normal end): an unread part stays "not proven", a part already read is
  // never lost to a later failure.
  const parts = { identityGated: true, legs: {} }; // AV1/AV2 already ran in vp-s22-linux.sh.
  let blocker = null;

  process.exitCode = await runScenarioSession({
    baseUrl,
    applicationPath,
    emit,
    body: async (sessionId) => {
      const call = (label, promise) => withDeadline(promise, label);
      const script = (source, args = []) => call('script', executeScript(baseUrl, sessionId, source, args));
      try {
        const manifest = readManifest(fixturePath, workspaceDir);
        if (manifest === null) {
          blocker = 'manifest-unavailable';
          return;
        }
        const files = manifest.files;
        const report = files.find((file) => file.name === 'report.pdf');
        const longest = files.find((file) => Buffer.byteLength(file.name) === 255 && file.name.startsWith('CON.')) ?? files[0];
        emitObservation('manifest', asciiJson({ mode: manifest.mode, files: files.map((file) => ({ name: file.name, sha256: file.sha256.slice(0, 8), size: file.size })) }));
        if (report === undefined) {
          blocker = 'manifest-lacks-report';
          return;
        }

        const workspaceResult = await pickWorkspace(baseUrl, sessionId, workspaceDir);
        if (!workspaceResult.ok) {
          blocker = workspaceResult.blocker;
          return;
        }
        const approvalResult = await approveFixture(baseUrl, sessionId, fixturePath);
        if (!approvalResult.ok) {
          blocker = approvalResult.blocker;
          return;
        }
        // The approvals list fetches once on mount: reload so the new
        // approval appears in #agent-approval (as in vp-s16-scenario.mjs).
        await refreshPage(baseUrl, sessionId);
        const adapterSelectReady = await waitForElement(baseUrl, sessionId, 'css selector', '#agent-adapter', ELEMENT_READY_TIMEOUT_MS);
        if (adapterSelectReady === null) {
          blocker = 'adapter-select-not-found-after-refresh';
          return;
        }
        const selectedApproval = await script(SELECT_CONTROLS_SCRIPT, [ADAPTER_ID, basename(fixturePath)]);
        if (selectedApproval === 'no-approval-option') {
          blocker = 'no-approval-option-after-refresh';
          return;
        }
        const executableApprovalId = approvalIdFromWire(selectedApproval);
        emit('gate', `controls-selected adapter=${ADAPTER_ID} approval_id=${selectedApproval}`);
        emitObservation('executable_approval_id_decimal', executableApprovalId);
        const approvalsBefore = await pollUntil(async () => loadedApprovalCount(await script(APPROVALS_COUNT_SCRIPT)), STEP_TIMEOUT_MS);
        emitObservation('approvals_before', approvalsBefore);

        // -- The run: type the prompt, Start, wait for the run-end inventory. --
        const prompt = await waitForElement(baseUrl, sessionId, 'css selector', '#agent-prompt', ELEMENT_READY_TIMEOUT_MS);
        if (prompt === null) {
          blocker = 'prompt-not-found';
          return;
        }
        await sendKeysToElement(baseUrl, sessionId, prompt, PROMPT);
        const startButton = await waitForElement(baseUrl, sessionId, 'xpath', `${AGENT_SECTION}//button[text()='Start']`, ELEMENT_READY_TIMEOUT_MS);
        if (startButton === null) {
          blocker = 'start-button-not-found';
          return;
        }
        await clickElement(baseUrl, sessionId, startButton);
        // The run's own file is what the rest depends on: wait for its row,
        // then give the other rows a bounded moment to settle. A hostile name
        // the product omitted leaves that leg unread, not the run blocked.
        const firstInventory = await pollUntil(async () => {
          const rows = await script(CANDIDATE_ROWS_SCRIPT);
          return rows !== null && findCandidateRow(rows, { sha256: report.sha256, raw: report.name }) !== null ? rows : null;
        }, RUN_TIMEOUT_MS);
        const inventory =
          firstInventory === null
            ? null
            : ((await pollUntil(async () => {
                const rows = await script(CANDIDATE_ROWS_SCRIPT);
                return rows !== null && rows.length >= files.length ? rows : null;
              }, INVENTORY_SETTLE_MS)) ?? (await script(CANDIDATE_ROWS_SCRIPT)) ?? firstInventory);
        if (inventory === null) {
          const badge = await readBadge(baseUrl, sessionId).catch(() => null);
          emitObservation('run_state_at_timeout', asciiJson(badge));
          blocker = 'candidates-timeout';
          return;
        }
        for (const row of inventory) emitObservation(`candidate_row_${row.index}`, asciiJson(row.cells));
        const idle = await pollUntil(async () => {
          const state = await script(START_STATE_SCRIPT);
          return state !== null && state.startDisabled === false ? state : null;
        }, STEP_TIMEOUT_MS);
        emitObservation('panel_idle_after_run', idle !== null);
        const reportRow = findCandidateRow(inventory, { sha256: report.sha256, raw: report.name });
        parts.runObserved = reportRow !== null;
        emitObservation('report_row_found_by_digest', reportRow !== null);

        // -- Approve and publish every file through the product's own gate. --
        const outbox = join(workspaceDir, '.omnifrons', 'outbox');
        const entryPath = (runId, name) => join(outbox, runId, name);
        let presentAfterApproval = null;
        const results = new Map();
        for (const entry of files) {
          const progress = { block: null };
          // One file's WebDriver failure ends that file, not the whole run.
          const result = await publishFile({
            baseUrl,
            sessionId,
            entry,
            progress,
            afterApproval:
              entry === report ? (block) => void (presentAfterApproval = block.runId === null ? null : existsSync(entryPath(block.runId, entry.name))) : null,
          }).catch((error) => ({
            status: `error: ${error instanceof Error ? error.message : String(error)}`,
            row: null,
            block: progress.block,
            finalCell: null,
          }));
          results.set(entry.name, result);
          emitObservation(`publish_${files.indexOf(entry)}`, asciiJson({ status: result.status, finalCell: result.finalCell, runId: result.block?.runId ?? null }));
        }
        const reportResult = results.get(report.name);
        const runId = reportResult.block?.runId ?? null;
        emitObservation('run_id', asciiJson(runId));
        emitObservation('entry_present_after_approval', presentAfterApproval);
        const presentAfterPublish = runId === null ? null : existsSync(entryPath(runId, report.name));
        emitObservation('entry_present_after_publish', presentAfterPublish);

        // -- What the surfaces show once everything is published. --
        const scan = await attempt('render-scan', () => script(RENDER_SCAN_SCRIPT));
        emitObservation('render_scan', asciiJson(scan === null ? null : { linkElements: scan.linkElements, mediaElements: scan.mediaElements }));
        const attachmentShown = scan === null ? false : attachmentClassShown(scan.classLabels);
        parts.attachmentClassObserved = attachmentShown;
        emitObservation('attachment_class_surface', attachmentShown ? 'present' : 'absent');
        if (!attachmentShown) {
          emitObservation('unobservable_leg', 'attachment-class reason=no-rendered-surface-names-a-content-class-for-a-registered-artifact');
        }

        // A reload takes the Publications table from `publications_list` (the
        // Catalog), not from the publish responses merged in above.
        const publicationRows = await attempt('reload-publications', async () => {
          await refreshPage(baseUrl, sessionId);
          return pollUntil(async () => {
            const rows = await script(PUBLICATION_ROWS_SCRIPT);
            return rows !== null && rows.length >= 1 ? rows : null;
          }, STEP_TIMEOUT_MS);
        });
        // The approvals list fetches only on mount and after its own approve
        // actions, so a count taken before this reload would be the same
        // fetch as the one before the run. Read it after the reload, once
        // the list holds the fixture's approval (an empty list is unloaded).
        const approvalsAfter = await attempt('approvals-after', () =>
          pollUntil(async () => {
            const count = loadedApprovalCount(await script(APPROVALS_COUNT_SCRIPT));
            if (count === null) return null;
            await new Promise((resolve) => setTimeout(resolve, 500));
            return loadedApprovalCount(await script(APPROVALS_COUNT_SCRIPT));
          }, STEP_TIMEOUT_MS),
        );
        emitObservation('approvals_after', approvalsAfter);
        for (const [index, cells] of (publicationRows ?? []).entries()) emitObservation(`publication_row_${index}`, asciiJson(cells));

        // -- The files the product wrote. --
        const appData = findAppDataDir();
        emitObservation('app_data_dir_found', appData !== null);
        const journalLines = appData === null ? null : parseJsonl(readTextOrNull(join(appData, 'work-area', 'journal', 'publications.jsonl')));
        const catalogLines = parseJsonl(readTextOrNull(join(workspaceDir, '.omnifrons', 'catalog.jsonl')));
        const records = catalogLines === null ? null : catalogLines.filter((line) => line.event === 'record').map((line) => line.record);
        const recordFor = (entry) => records?.find((record) => record.digest?.hex === entry.sha256) ?? null;
        // The report's publication is the Publications row for its display
        // name; its record is the one carrying that row's identity, so a
        // record written with a wrong digest is still found and compared.
        const reportCells = (publicationRows ?? []).find((cells) => cells[0] === report.name) ?? null;
        const record = selectRecord({ records, uiLocator: reportCells === null ? null : reportCells[3], expectedDigest: report.sha256 });
        emitObservation('catalog_records', records === null ? null : records.length);
        emitObservation('journal_lines', journalLines === null ? null : journalLines.length);

        const handleDigest = reportResult.block?.sha256 ?? null;
        const recordEvaluation = evaluateRecord({
          record,
          expected: { handleDigest, runId, adapterId: ADAPTER_ID, executableApprovalId },
        });
        parts.record = recordEvaluation;
        emitObservation('record_mismatches', asciiJson(recordEvaluation.mismatches));
        const copyPath = record === null || appData === null ? null : join(appData, 'asset-roots', record.assetRootId, record.publicationId);
        const copyDigest = copyPath === null ? null : sha256OfFileOrNull(copyPath);
        const copyMode = copyPath === null ? null : modeOrNull(copyPath);
        emitObservation('copy_digest_prefix', copyDigest === null ? null : copyDigest.slice(0, 8));
        emitObservation('copy_mode_octal', copyMode === null ? null : copyMode.toString(8));
        const copy = evaluateCopy({ copyDigest, recordDigest: record?.digest?.hex ?? null, handleDigest });
        parts.copy = copy;
        emitObservation('handle_digest_is_the_fixture_digest', handleDigest === report.sha256);

        const journal = evaluateJournal({ lines: journalLines, publicationId: record?.publicationId ?? null });
        emitObservation('journal_steps', asciiJson(journal.steps));
        emitObservation('journal_order', journal.order);
        parts.journal = journal;
        parts.removal = evaluateRemoval({ presentAfterApproval, presentAfterPublish, journal });
        parts.rendering = evaluateRendering({ dom: scan, approvalsBefore, approvalsAfter, copyMode });
        parts.reference = evaluateReference({
          uiLocator: reportCells === null ? null : reportCells[3],
          record,
          listedCatalogIds: publicationRows === null ? null : publicationRows.map((cells) => cells[3]),
          publicationId: record?.publicationId ?? null,
          catalogRead: Array.isArray(records),
        });

        const legs = parts.legs;
        for (const [kind, raw] of Object.entries({ ...LEG_FILES, length: longest.name })) {
          const entry = files.find((file) => file.name === raw);
          const row = entry === undefined ? null : findCandidateRow(inventory, { sha256: entry.sha256, raw });
          const names = entry === undefined || records === null ? null : (recordFor(entry)?.names ?? null);
          legs[kind] = legOutcome({ kind, raw, row, names });
          emitObservation(`leg_${kind}`, asciiJson({ outcome: legs[kind].outcome, hazards: legs[kind].hazards, reason: legs[kind].reason ?? null, names }));
          if (legs[kind].outcome === 'unobservable') emitObservation('unobservable_leg', `${kind} reason=${legs[kind].reason}`);
        }

      } catch (error) {
        blocker = `unexpected-error: ${error instanceof Error ? error.message : String(error)}`;
        if (process.env.VP001_DEBUG) console.error(error);
      } finally {
        for (const [key, value] of Object.entries(buildFacts(parts))) emitObservation(key, value);
        if (blocker !== null) emit('blocker', blocker);
      }
    },
  });
}

// Only run when executed directly, never when imported.
if (import.meta.url === `file://${process.argv[1]}`) {
  await main();
}

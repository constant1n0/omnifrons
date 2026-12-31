#!/usr/bin/env node
// VP-S23 scenario orchestrator (desktop-stack-verification-plan.md, catalog
// row VP-S23: "Wrong-root detection, publish remedy, and output-discipline
// label per scope mode"). Drives the retained packaged artifact's own GUI
// through `tauri-driver`: pick the scratch workspace (a Git repository,
// `vp-s23-linux.sh`), approve the `vp-outbox-agent` fixture, run it (mode
// `s23-wrong-roots`: the harness writes five PDFs below `docs/`, outside the
// outbox, and proposes nothing), stage one of them in the Git index, scan,
// add a matching `.gitignore` rule and scan again, choose the publish remedy
// for one case, then swap two others between the scan and the remedy and
// choose the publish remedy for each. Every step is read back from what the
// product renders and from what the filesystem holds. It emits a `key=value`
// transcript of OBSERVATIONS ONLY: `derive_wrong_root`
// (`tools/evidence-validator/src/derive.rs`) is the sole place a
// `result`/`observed_state` exists, and the `observation <field> value=<bool>`
// lines carry exactly the fields of its `WrongRootObservations`, each
// defaulted to "not proven" and flipped only by a bounded, positive check
// (the pure classifiers in `vp-s23-observations.mjs`).
//
// DISCLOSURE: no provider is involved (the publish remedy copies into the
// project's outbox; nothing is uploaded), no credential, account or network.
//
// What the baseline cannot show, printed as `unobservable_leg` lines before
// anything else and never faked (README, "VP-S23 procedure"):
// - another registered project and the vault: the wrong-root scan walks the
//   active workspace root only (docs/spike-log.md slice 5d, D3);
// - `harness-enforced` and `sandbox-enforced` scope, and so the `enforced`
//   label: every built-in adapter declares `advisory`, and the reported mode
//   is the weakest any registered adapter declares, so `advisory` is the one
//   scope mode driven;
// - a swap during the copy-in and a handle trace: the remedy opens, hashes
//   and copies inside one IPC call with no hook between the open and the
//   copy, and this procedure attaches no tracer. The swap is made between
//   the scan and the remedy instead (`leg_route`, a disclosed proxy): the
//   remedy then meets a link where it expects a regular file, or other bytes
//   where it expects the digest the scan reported.
// On Linux the `enforced` label, the copy-in swap and the handle trace run
// in the alpha stage (desktop-stack-verification-plan.md, "Linux legs that
// run in the alpha stage"): in the pre-alpha they are not required and the
// row must name each as not exercised; in the alpha they are required. The
// other project and the vault are required in both stages.
//
// "Tracked" is a fact of the filesystem here: `git ls-files` lists the file
// (staged, never committed). The product does not consult Git for the scan;
// that, and that it does not read a `.gitignore` either, is why the rule
// leg is weak evidence (README).
//
// Invoked as `node vp-s23-scenario.mjs <baseUrl> <applicationPath>
// <fixturePath> <workspaceDir>` by `vp-s23-linux.sh`, after its AV1/AV2 gate,
// with `XDG_DATA_HOME=<root>/data`.

import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { lstatSync, readdirSync, readFileSync, readlinkSync, renameSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import { pathToFileURL } from 'node:url';

import { clickElement, executeScript, findElement, getElementText, refreshPage, sendKeysToElement } from './webdriver-session.mjs';
import { runScenarioSession, withDeadline } from './scenario-session.mjs';
import { driveChooserWithPath, WORKSPACE_CHOOSER_STRATEGIES } from './vp-s6-xdotool.mjs';
import { asciiJson } from './transcript-text.mjs';
import { approvalIdFromWire, pollKeepingLast } from './vp-s22-observations.mjs';
import {
  NAME_CELL,
  REASON_CELL,
  SHORT_DIGEST_CELL,
  buildFacts,
  evaluateCases,
  evaluateDisclosures,
  evaluateIgnoreRule,
  evaluateLabel,
  evaluateNeverMoved,
  evaluatePublishCopy,
  evaluateRemedies,
  evaluateSwap,
  evaluateWrote,
  parseScanSummary,
  parseStatusLine,
  scanIsCurrent,
} from './vp-s23-observations.mjs';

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
const SCAN_TIMEOUT_MS = 15_000;
const REMEDY_TIMEOUT_MS = 20_000;
const MANIFEST_TIMEOUT_MS = 5_000;
const GIT_TIMEOUT_MS = 10_000;
const TRANSCRIPT_LINE_TIMEOUT_MS = 5_000;
/** Start is one render behind a launch that has just begun. */
const LAUNCH_SETTLE_MS = 600;
const FILE_READ_LIMIT = 4 * 1024 * 1024;

const ADAPTER_ID = 'stream-json-cli';
const AGENT_SECTION = "//section[@aria-label='Agent']";
const PROMPT = 'VP-S23: write the files outside the outbox.';
const OUTBOX_PATH = ['.omnifrons', 'outbox'];
const MARKER_NAME = 'docs/vp-s23-marker.txt';
const MARKER_TEXT = 'marker\n';
const RULE_TEXT = 'docs/tracked-report.pdf\n';
const TRACKED_NAME = 'docs/tracked-report.pdf';
const PUBLISH_NAME = 'docs/publish-me.pdf';
const SWAP_LINK_NAME = 'docs/swap-link.pdf';
const SWAP_BYTES_NAME = 'docs/swap-bytes.pdf';
const DECOY_NAME = 'docs/decoy.pdf';
const LINK_TARGET = 'decoy.pdf';
const SWAPPED_BYTES = Buffer.from('%PDF-1.7\n% omnifrons vp-s23: bytes swapped in after the scan\n');
/** Planned readings of the project, in order: a plan not completed is a gap, never a clean reading. */
const PLANNED_CAPTURES = ['after-scan', 'after-rule-scan', 'after-publish', 'after-link-swap', 'after-bytes-swap'];
/** Planned readings of the label and the disclosures. */
const PLANNED_LABELS = ['after-scan', 'after-rule-scan', 'after-publish', 'after-swaps'];

/** The legs the Linux baseline cannot show, each with the code fact that makes it so. */
export const UNOBSERVABLE_LEGS = Object.freeze([
  ['other-registered-project', 'the wrong-root scan walks the active workspace root only (docs/spike-log.md slice 5d D3), so a file written into another registered project is never reported'],
  ['vault', 'the wrong-root scan does not cover the vault; the vault is a diagnostic registration only, and a file written there is never reported'],
  ['scope-mode-harness-enforced', 'no adapter declares harness-enforced: every built-in adapter declares advisory and the reported mode is the weakest any registered adapter declares'],
  ['scope-mode-sandbox-enforced', 'no adapter declares sandbox-enforced, so the product never reports it and no scope mode other than advisory can be driven'],
  ['enforced-label', 'the label reads enforced only under sandbox-enforced scope whose write set is the project root, and no adapter declares it'],
  ['swap-during-copy-in', 'the publish remedy opens, hashes and copies inside one IPC call with no hook between the open and the copy; the swap is made between the scan and the remedy instead'],
  ['handle-trace', 'no handle trace is captured: the remedy opens the file inside the product process and this procedure attaches no tracer'],
]);

/** Caveats on how far the evidence reaches, printed before any run. */
export const DISCLOSURES = Object.freeze([
  ['tracked-path', 'the product does not consult Git for the scan; tracked means staged in the Git index (never committed), a fact of the filesystem, and the scan classifies by the policy rows'],
  ['scan-marker', 'a small text file (docs/vp-s23-marker.txt) is written before the first Scan and the .gitignore before the rescan: the scan line carries no timestamp, so a scan is shown to be new only by its count of scanned files moving by one; the policy classifies neither as heavy, so neither is a finding'],
  ['gitignore-rule', 'the product reads no ignore file, so an unchanged verdict after the rule is not a consulted rule being overridden; the leg is weak evidence'],
]);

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

const TRANSCRIPT_LINES_SCRIPT = `
  const list = document.querySelector('ul[aria-label="Agent transcript"]');
  return list ? Array.from(list.querySelectorAll('li')).map((node) => node.textContent.trim()) : null;
`;

// The Wrong roots region as drawn. `fault` names why the listing is not a
// read (`unavailable` or `incomplete`, from the region's own status lines) and
// is `null` otherwise; `rows` is `[]` for a region that drew no table, which
// `shapeReading` treats as unread whenever `fault` is set. `scan` is the scan
// line, present only after an explicit Scan.
const WRONG_ROOTS_SCRIPT = `
  const section = document.querySelector('section[aria-label="Wrong roots"]');
  if (!section) { return null; }
  const text = (selector) => { const node = section.querySelector(selector); return node ? node.textContent.trim() : null; };
  const unavailable = text('p[aria-label="Misplaced files unavailable"]') !== null;
  const incomplete = text('p[aria-label="Misplaced files incomplete"]') !== null;
  const table = section.querySelector('table[aria-label="Misplaced files"]');
  const list = section.querySelector('ul[aria-label="Output discipline disclosures"]');
  return {
    scan: text('p[aria-label="Wrong roots scan"]'),
    status: text('p[aria-label="Output discipline"]'),
    fault: unavailable ? 'unavailable' : (incomplete ? 'incomplete' : null),
    rows: table ? Array.from(table.querySelectorAll('tbody tr')).map((row) => ({
      cells: Array.from(row.children).map((cell) => cell.textContent.trim()),
      buttons: Array.from(row.querySelectorAll('button')).map((node) => node.textContent.trim() + (node.disabled ? ' (disabled)' : '')),
    })) : [],
    disclosures: list ? Array.from(list.querySelectorAll('li')).map((item) => item.textContent.trim()) : null,
  };
`;

const CLICK_SCAN_SCRIPT = `
  const section = document.querySelector('section[aria-label="Wrong roots"]');
  const button = section ? Array.from(section.querySelectorAll('button')).find((node) => node.textContent.trim() === 'Scan') : null;
  if (!button) { return 'no-button'; }
  if (button.disabled) { return 'disabled'; }
  button.scrollIntoView({ block: 'center' });
  button.click();
  return 'clicked';
`;

// Clicks a remedy button on the finding row whose name cell is arguments[0].
const CLICK_REMEDY_SCRIPT = `
  const section = document.querySelector('section[aria-label="Wrong roots"]');
  const table = section ? section.querySelector('table[aria-label="Misplaced files"]') : null;
  const row = table ? Array.from(table.querySelectorAll('tbody tr')).find((item) => item.children[0] && item.children[0].textContent.trim() === arguments[0]) : null;
  if (!row) { return 'no-row'; }
  const button = Array.from(row.querySelectorAll('button')).find((node) => node.textContent.trim() === arguments[1]);
  if (!button) { return 'no-button'; }
  if (button.disabled) { return 'disabled'; }
  button.scrollIntoView({ block: 'center' });
  button.click();
  return 'clicked';
`;

const REMEDY_RESULT_SCRIPT = `
  const node = document.querySelector('section[aria-label="Wrong roots"] p[aria-label="Remedy result"]');
  return node ? node.textContent.trim() : null;
`;

const BANNER_TEXT_SCRIPT = `
  const banner = document.querySelector('[data-testid="agent-error-banner"]');
  return banner ? banner.textContent.trim() : null;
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

/**
 * A failure as the transcript may carry it: a filesystem error by its `code`
 * alone (its message names a local path), anything else as the ASCII-escaped
 * message. Never a raw message.
 */
export function describeFailure(error) {
  if (typeof error?.code === 'string') return error.code;
  return asciiJson(error instanceof Error ? error.message : String(error));
}

/** A blocker name with the failure that caused it, safe to print. */
export const blockerFor = (name, error) => `${name}: ${describeFailure(error)}`;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function waitForElement(baseUrl, sessionId, using, value, timeoutMs) {
  return pollUntil(() => findElement(baseUrl, sessionId, using, value), timeoutMs);
}

/** One bounded read whose failure is reported and read as "not read" (`null`), never thrown past the readings already taken. */
async function attempt(label, read) {
  try {
    return await read();
  } catch (error) {
    emitObservation('read_failed', `${label} reason=${describeFailure(error)}`);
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

// -- Readers of what the filesystem and Git hold. --

const sha256OfFile = (path) => createHash('sha256').update(readFileSync(path)).digest('hex');

function describeEntry(path) {
  const stat = lstatSync(path);
  if (stat.isSymbolicLink()) return { kind: 'link', target: readlinkSync(path), nlink: stat.nlink };
  if (stat.isDirectory()) return { kind: 'dir', nlink: stat.nlink };
  if (stat.isFile()) return { kind: 'file', sha256: stat.size > FILE_READ_LIMIT ? null : sha256OfFile(path), size: stat.size, nlink: stat.nlink };
  return { kind: 'other', nlink: stat.nlink };
}

/**
 * The project as it lies on disk, without following a link: every path
 * below `root` (`.git` and `.omnifrons` aside) mapped to `{ kind, sha256 }`
 * for a file, `{ kind, target }` for a link, `{ kind }` for a directory.
 * `null` when the tree could not be read, which is not an empty project.
 */
export function captureProject(root) {
  const entries = {};
  const walk = (relative) => {
    for (const name of readdirSync(join(root, relative)).sort()) {
      if (relative === '' && (name === '.git' || name === '.omnifrons')) continue;
      const path = relative === '' ? name : `${relative}/${name}`;
      const entry = describeEntry(join(root, path));
      entries[path] = entry.kind === 'file' ? { kind: 'file', sha256: entry.sha256, size: entry.size } : entry.kind === 'link' ? { kind: 'link', target: entry.target } : { kind: entry.kind };
      if (entry.kind === 'dir') walk(path);
    }
  };
  try {
    walk('');
    return entries;
  } catch {
    return null;
  }
}

/**
 * Every entry under the outbox, run directories and what they hold included,
 * each described without following a link. `null` when the outbox could not be read, which
 * is not an empty one.
 */
export function listOutbox(workspaceDir) {
  const root = join(workspaceDir, ...OUTBOX_PATH);
  const entries = [];
  // Depth-first, never through a link: a copy that lands in a run
  // subdirectory is still in the outbox. Names are outbox-relative paths.
  const walk = (relative) => {
    for (const name of readdirSync(join(root, relative)).sort()) {
      const path = relative === '' ? name : `${relative}/${name}`;
      const entry = describeEntry(join(root, path));
      entries.push({ name: path, kind: entry.kind, sha256: entry.sha256 ?? null, nlink: entry.nlink });
      if (entry.kind === 'dir') walk(path);
    }
  };
  try {
    walk('');
    return entries;
  } catch {
    return null;
  }
}

/** The fixture's own manifest: what it writes and the digest of each file; `null` when it cannot be read. */
function readManifest(fixturePath, workspaceDir) {
  try {
    const output = execFileSync(fixturePath, ['--manifest'], { cwd: workspaceDir, encoding: 'utf8', timeout: MANIFEST_TIMEOUT_MS });
    const manifest = JSON.parse(output);
    return Array.isArray(manifest.files) && manifest.files.length > 0 ? manifest : null;
  } catch {
    return null;
  }
}

const GIT_ENV = { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1', GIT_TERMINAL_PROMPT: '0' };

/** Git's exit status for `args` run in the workspace, hooks off; `null` when Git could not run. */
function runGit(workspaceDir, args) {
  const result = spawnSync('git', ['-C', workspaceDir, '-c', 'core.hooksPath=/dev/null', ...args], { env: GIT_ENV, encoding: 'utf8', timeout: GIT_TIMEOUT_MS });
  return result.error !== undefined || result.status === null ? null : result.status;
}

/** Stages `name` in the Git index; `true` only when Git exited 0. */
export const gitStage = (workspaceDir, name) => runGit(workspaceDir, ['add', '--', name]) === 0;

/** Whether `git ls-files` lists `name` (a tracked path): `null` when Git could not say. */
export function gitTracked(workspaceDir, name) {
  const status = runGit(workspaceDir, ['ls-files', '--error-unmatch', '--', name]);
  return status === 0 ? true : status === 1 ? false : null;
}

/** Whether Git's own ignore check matches `name` against the rules, index aside; `null` when Git could not say. */
export function gitRuleMatches(workspaceDir, name) {
  const status = runGit(workspaceDir, ['check-ignore', '--no-index', '-q', '--', name]);
  return status === 0 ? true : status === 1 ? false : null;
}

/** The path swapped for a link to the decoy, as a harness racing the remedy would. */
export function swapToLink(workspaceDir) {
  unlinkSync(join(workspaceDir, SWAP_LINK_NAME));
  symlinkSync(LINK_TARGET, join(workspaceDir, SWAP_LINK_NAME));
}

/** The path swapped for a different regular file, by one rename over it. */
export function swapBytes(workspaceDir) {
  const temporary = join(workspaceDir, 'docs', '.vp-s23-swap.tmp');
  writeFileSync(temporary, SWAPPED_BYTES);
  renameSync(temporary, join(workspaceDir, SWAP_BYTES_NAME));
}

// -- The readings the run takes, kept raw so the fold can be redone on every exit path. --

/** Everything read so far: the fold below turns it into facts, whatever stopped the run. */
export function newContext(workspaceDir) {
  return { workspaceDir, placed: [], trackedStaged: null, marker: null, baseline: null, captures: [], scanA: null, scanB: null, labels: [], ignoreMatches: null, publishInput: null, swapInputs: [] };
}

const placedExpect = (ctx) => ({
  ...Object.fromEntries(ctx.placed.map((file) => [file.name, { kind: 'file', sha256: file.sha256 }])),
  // The marker is not one of the placed files, but once written it must hold.
  ...(ctx.marker === null ? {} : { [MARKER_NAME]: ctx.marker }),
});

/** The rows of the scans whose table is the scan's own, or `null` when neither was. */
function currentRows(...readings) {
  const rows = readings.filter((reading) => scanIsCurrent(reading)).flatMap((reading) => reading.rows);
  return readings.some((reading) => scanIsCurrent(reading)) ? rows : null;
}

/**
 * Folds the raw readings into the parts `buildFacts` takes. Every planned
 * reading that was not taken stands as an unread one, so a run that stopped
 * early never reads as a clean one; every contradiction is computed from the
 * readings that were taken.
 */
export function foldFacts({ ctx, parts }) {
  const { placed } = ctx;
  parts.wrote = evaluateWrote({ placed, capture: ctx.baseline });
  parts.trackedStaged = ctx.trackedStaged === true;
  parts.casesAfterRun = evaluateCases({ placed, tracked: TRACKED_NAME, reading: ctx.scanA });
  parts.casesAfterRule = evaluateCases({ placed, tracked: TRACKED_NAME, reading: ctx.scanB });
  parts.remedies = evaluateRemedies(currentRows(ctx.scanA, ctx.scanB));
  parts.moved = evaluateNeverMoved({
    baseline: ctx.baseline,
    readings: PLANNED_CAPTURES.map((label) => ctx.captures.find((item) => item.label === label) ?? { label, capture: null, expect: {} }),
  });
  parts.ignore = evaluateIgnoreRule({ matches: ctx.ignoreMatches, before: ctx.scanA, after: ctx.scanB });
  parts.publish = ctx.publishInput === null ? { ok: false, differs: false } : evaluatePublishCopy(ctx.publishInput);
  parts.swaps = ctx.swapInputs.map((input) => evaluateSwap(input));
  const readings = PLANNED_LABELS.map((label) => ctx.labels.find((item) => item.label === label) ?? { label, status: null, disclosures: null });
  parts.label = evaluateLabel({ readings });
  parts.disclosures = evaluateDisclosures({ readings });
  return parts;
}

const rowFacts = (row) => ({ name: row.cells?.[NAME_CELL] ?? null, short: row.cells?.[SHORT_DIGEST_CELL] ?? null, reason: row.cells?.[REASON_CELL] ?? null, buttons: row.buttons ?? null });

/** What a scan reading holds, for the transcript: no path, only project-relative names. */
function describeReading(reading) {
  if (reading === null) return null;
  return {
    summary: reading.summary,
    status: reading.status?.text ?? null,
    fault: reading.fault,
    rows: Array.isArray(reading.rows) ? reading.rows.map(rowFacts) : null,
    disclosures: reading.disclosures,
  };
}

function shapeReading(label, raw) {
  if (raw === null || raw === undefined) return null;
  return { label, summary: parseScanSummary(raw.scan), status: parseStatusLine(raw.status), disclosures: raw.disclosures, fault: raw.fault, rows: raw.fault === null ? raw.rows : null };
}

/**
 * A scan's own result: the table agrees with the count, the status line says
 * scanned with that count, and the count of files scanned is exactly the one
 * the procedure's own marker file predicts. The scan line carries no
 * timestamp (an identical line is a repeated scan as much as the one already
 * on screen), so the count moving by one is what shows the click produced a
 * new scan.
 */
const scanSettled = (reading, expectedScanned) =>
  expectedScanned !== null && scanIsCurrent(reading) && reading.status?.scanned === true && reading.status.findings === reading.summary.findings && reading.summary.scanned === expectedScanned;

/**
 * Clicks Scan and reads the Wrong roots region once it settles. The caller
 * has just written one small file the scan counts and does not report, so a
 * scan of this click shows `expectedScanned` files scanned (the count before
 * plus that one); a reading with any other count is an earlier scan's and is
 * not returned, and an unknown `expectedScanned` (`null`) leaves the reading
 * unread. A timeout returns only a reading that has the expected count, never
 * proof that the scan settled.
 */
export async function takeScan({ baseUrl, sessionId, label, expectedScanned, timeoutMs = SCAN_TIMEOUT_MS, reloadTimeoutMs = STEP_TIMEOUT_MS }) {
  const script = (source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), 'script');
  const clicked = await script(CLICK_SCAN_SCRIPT);
  if (clicked !== 'clicked') return { clicked, reading: null };
  const known = typeof expectedScanned === 'number' ? expectedScanned : null;
  const polled = await pollKeepingLast({
    read: async () => shapeReading(label, await script(WRONG_ROOTS_SCRIPT)),
    accept: (reading) => scanSettled(reading, known),
    timeoutMs,
    intervalMs: POLL_INTERVAL_MS,
  });
  const last = known !== null && polled.last !== null && polled.last.summary?.scanned === known ? polled.last : null;
  const settled = polled.accepted ?? last;
  if (settled === null) return { clicked, reading: null };
  // The renderer sets the scan line before the findings refresh lands
  // (renderer/src/AgentPanel.tsx handleScan, then refreshWrongRoot), so the
  // table on screen can still be the previous scan's under the new count. A
  // reload refetches the status and the findings on mount, after this scan
  // completed in the shell: the table is read from it. A reload whose table
  // does not agree with this scan's findings count leaves the rows unread.
  await refreshPage(baseUrl, sessionId);
  const reloaded = await pollKeepingLast({
    read: async () => shapeReading(label, await script(WRONG_ROOTS_SCRIPT)),
    accept: (reading) =>
      reading !== null &&
      reading.fault === null &&
      Array.isArray(reading.rows) &&
      reading.status?.scanned === true &&
      reading.status.findings === settled.summary.findings &&
      reading.rows.length === settled.summary.findings,
    timeoutMs: reloadTimeoutMs,
    intervalMs: POLL_INTERVAL_MS,
  });
  const table = reloaded.accepted;
  return {
    clicked,
    reading: table === null ? { ...settled, rows: null } : { ...settled, rows: table.rows, status: table.status, disclosures: table.disclosures ?? settled.disclosures },
  };
}

/** The label and the disclosures as drawn now, recorded under `label`. */
async function recordLabels({ baseUrl, sessionId, ctx, label, reading = null }) {
  const script = (source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), 'script');
  const taken = reading ?? (await attempt(`labels-${label}`, async () => shapeReading(label, await pollUntil(() => script(WRONG_ROOTS_SCRIPT), STEP_TIMEOUT_MS))));
  ctx.labels.push({ label, status: taken?.status ?? null, disclosures: Array.isArray(taken?.disclosures) ? taken.disclosures : null });
  emitObservation(`labels_${label.replaceAll('-', '_')}`, asciiJson({ status: taken?.status?.text ?? null, disclosures: taken?.disclosures ?? null }));
}

/**
 * Clicks one remedy on one finding row and waits for the surface to answer:
 * a receipt it did not show before, or a banner it did not show before.
 * `clicked` names why nothing was clicked; a timeout is no answer at all
 * (`timedOut`, banner and receipt `null`).
 */
export async function chooseRemedy({ baseUrl, sessionId, name, remedy, previousBanner, previousResult, timeoutMs = REMEDY_TIMEOUT_MS }) {
  const script = (source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), 'script');
  const clicked = await script(CLICK_REMEDY_SCRIPT, [name, remedy]);
  if (clicked !== 'clicked') return { clicked, banner: null, result: null };
  const settled = await pollKeepingLast({
    read: async () => ({ banner: await script(BANNER_TEXT_SCRIPT), result: await script(REMEDY_RESULT_SCRIPT) }),
    accept: (answer) => (answer.banner !== null && answer.banner !== previousBanner) || (answer.result !== null && answer.result !== previousResult),
    timeoutMs,
    intervalMs: POLL_INTERVAL_MS,
  });
  // A remedy that did not answer in time has no answer: what the page still
  // shows is the previous remedy's banner or receipt, never this one's.
  if (settled.accepted === null) return { clicked, banner: null, result: null, timedOut: true };
  return { clicked, ...settled.accepted };
}

/**
 * Selects the fixture's adapter and approval right before Start (a reload
 * resets the renderer-held choice), types the prompt, reads Start enabled
 * before clicking it, and returns a blocker name or `null`. A Start the
 * page keeps disabled is a blocker of its own, never a click.
 */
export async function startRun({ baseUrl, sessionId, fixturePath, startReadyMs = STEP_TIMEOUT_MS }) {
  const script = (source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), 'script');
  const prompt = await waitForElement(baseUrl, sessionId, 'css selector', '#agent-prompt', ELEMENT_READY_TIMEOUT_MS);
  if (prompt === null) return 'prompt-not-found';
  await sendKeysToElement(baseUrl, sessionId, prompt, PROMPT);
  const selected = await script(SELECT_CONTROLS_SCRIPT, [ADAPTER_ID, basename(fixturePath)]);
  if (selected === 'no-approval-option' || selected === 'no-adapter-select') return `${selected}-after-refresh`;
  emit('gate', `controls-selected adapter=${ADAPTER_ID} approval_id=${selected}`);
  emitObservation('executable_approval_id_decimal', approvalIdFromWire(selected));
  const ready = await pollUntil(async () => ((await script(START_STATE_SCRIPT))?.startDisabled === false ? true : null), startReadyMs);
  if (ready === null) return 'start-button-disabled';
  const clicked = await script(CLICK_START_SCRIPT);
  return clicked === 'clicked' ? null : `start-click-${clicked}`;
}

// -- The legs. --

/** Waits until a run has left the panel idle again. */
async function waitIdle({ baseUrl, sessionId }) {
  await sleep(LAUNCH_SETTLE_MS);
  return pollUntil(async () => ((await withDeadline(executeScript(baseUrl, sessionId, START_STATE_SCRIPT, []), 'script'))?.startDisabled === false ? true : null), RUN_TIMEOUT_MS);
}

/**
 * The whole run after the session exists. Everything it reads goes into
 * `ctx`; the caller folds `ctx` on every exit path. Returns a blocker name or
 * `null`.
 */
async function runLegs({ baseUrl, sessionId, fixturePath, workspaceDir, ctx }) {
  const script = (source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), 'script');
  const manifest = readManifest(fixturePath, workspaceDir);
  if (manifest === null) return 'manifest-unavailable';
  ctx.placed = manifest.files.map(({ name, sha256, size }) => ({ name, sha256, size }));
  const byName = (name) => ctx.placed.find((file) => file.name === name);
  emitObservation('manifest', asciiJson({ mode: manifest.mode, files: ctx.placed.map((file) => ({ name: file.name, sha256: file.sha256.slice(0, 8), size: file.size })) }));
  if ([TRACKED_NAME, PUBLISH_NAME, SWAP_LINK_NAME, SWAP_BYTES_NAME, DECOY_NAME].some((name) => byName(name) === undefined)) return 'manifest-lacks-files';

  // -- The run: the harness writes the files outside the outbox. --
  const picked = await pickWorkspace(baseUrl, sessionId, workspaceDir);
  if (!picked.ok) return picked.blocker;
  const approved = await approveFixture(baseUrl, sessionId, fixturePath);
  if (!approved.ok) return approved.blocker;
  // The approvals list fetches once on mount: reload so the new approval
  // appears in #agent-approval (as in vp-s22-scenario.mjs).
  await refreshPage(baseUrl, sessionId);
  const adapterReady = await waitForElement(baseUrl, sessionId, 'css selector', '#agent-adapter', ELEMENT_READY_TIMEOUT_MS);
  if (adapterReady === null) return 'adapter-select-not-found-after-refresh';
  const started = await startRun({ baseUrl, sessionId, fixturePath });
  if (started !== null) return started;
  const written = await pollUntil(() => {
    const capture = captureProject(workspaceDir);
    return capture !== null && evaluateWrote({ placed: ctx.placed, capture }).ok ? capture : null;
  }, RUN_TIMEOUT_MS);
  const idle = await waitIdle({ baseUrl, sessionId });
  emitObservation('panel_idle_after_run', idle !== null);
  // The baseline is taken right after the run ended, before any deliberate action.
  ctx.baseline = captureProject(workspaceDir);
  emitObservation('harness_files_on_disk', evaluateWrote({ placed: ctx.placed, capture: ctx.baseline }).ok);
  if (written === null) return 'harness-files-timeout';
  const transcript = await pollUntil(async () => {
    const lines = await script(TRANSCRIPT_LINES_SCRIPT);
    return Array.isArray(lines) && lines.some((line) => parseScanSummary(line) !== null) ? lines : null;
  }, TRANSCRIPT_LINE_TIMEOUT_MS);
  const runEndLine = transcript === null ? null : (transcript.find((line) => parseScanSummary(line) !== null) ?? null);
  emitObservation('run_end_scan_line', asciiJson(runEndLine));
  // The run-end scan's count of files scanned is the count before the marker.
  const runEndScanned = parseScanSummary(runEndLine)?.scanned ?? null;

  // -- The tracked path, the scan, and what it rendered. --
  ctx.trackedStaged = gitStage(workspaceDir, TRACKED_NAME) ? gitTracked(workspaceDir, TRACKED_NAME) : false;
  emitObservation('tracked_path_staged', ctx.trackedStaged);
  // The marker: one more file the scan counts and does not report, so the
  // count moving by one shows the click's scan is a new one.
  try {
    writeFileSync(join(workspaceDir, MARKER_NAME), MARKER_TEXT);
  } catch (error) {
    return blockerFor('scan-marker-failed', error);
  }
  ctx.marker = { kind: 'file', sha256: createHash('sha256').update(MARKER_TEXT).digest('hex') };
  const firstScan = await takeScan({ baseUrl, sessionId, label: 'after-scan', expectedScanned: runEndScanned === null ? null : runEndScanned + 1 });
  ctx.scanA = firstScan.reading;
  emitObservation('scan_after_scan', asciiJson(describeReading(ctx.scanA)));
  if (firstScan.clicked !== 'clicked') return `scan-click-${firstScan.clicked}`;
  await recordLabels({ baseUrl, sessionId, ctx, label: 'after-scan', reading: ctx.scanA });
  ctx.captures.push({ label: 'after-scan', capture: captureProject(workspaceDir), expect: placedExpect(ctx) });

  // -- The ignore rule: a `.gitignore` line that matches the tracked case. --
  writeFileSync(join(workspaceDir, '.gitignore'), RULE_TEXT);
  ctx.ignoreMatches = gitRuleMatches(workspaceDir, TRACKED_NAME);
  emitObservation('ignore_rule_matches_per_git', ctx.ignoreMatches);
  const secondScan = await takeScan({ baseUrl, sessionId, label: 'after-rule-scan', expectedScanned: ctx.scanA === null ? null : ctx.scanA.summary.scanned + 1 });
  ctx.scanB = secondScan.reading;
  emitObservation('scan_after_rule_scan', asciiJson(describeReading(ctx.scanB)));
  if (secondScan.clicked !== 'clicked') return `rescan-click-${secondScan.clicked}`;
  await recordLabels({ baseUrl, sessionId, ctx, label: 'after-rule-scan', reading: ctx.scanB });
  ctx.captures.push({ label: 'after-rule-scan', capture: captureProject(workspaceDir), expect: placedExpect(ctx) });

  // -- The publish remedy on one case. --
  const publishFile = byName(PUBLISH_NAME);
  const resultBefore = await script(REMEDY_RESULT_SCRIPT);
  const bannerBefore = await script(BANNER_TEXT_SCRIPT);
  const published = await chooseRemedy({ baseUrl, sessionId, name: PUBLISH_NAME, remedy: 'Publish to outbox', previousBanner: bannerBefore, previousResult: resultBefore });
  emitObservation('remedy_publish', asciiJson({ clicked: published.clicked, banner: published.banner, result: published.result }));
  if (published.clicked !== 'clicked') return `publish-click-${published.clicked}`;
  const afterPublish = captureProject(workspaceDir);
  ctx.publishInput = { remedyLine: published.result, scanDigest: publishFile.sha256, outbox: listOutbox(workspaceDir), original: afterPublish?.[PUBLISH_NAME] ?? null, nameSuffix: basename(PUBLISH_NAME) };
  emitObservation('outbox_after_publish', asciiJson(ctx.publishInput.outbox));
  ctx.captures.push({ label: 'after-publish', capture: afterPublish, expect: placedExpect(ctx) });
  await recordLabels({ baseUrl, sessionId, ctx, label: 'after-publish' });

  // -- The swaps between the scan and the remedy (the disclosed proxy for a swap during the copy-in). --
  emit('observation', 'leg_route value=swap-before-remedy route=the-path-is-swapped-between-the-scan-and-the-remedy-click-for-want-of-a-hook-inside-the-copy-in');
  const linkOutboxBefore = listOutbox(workspaceDir);
  try {
    swapToLink(workspaceDir);
  } catch (error) {
    return blockerFor('swap-link-failed', error);
  }
  const linked = await chooseRemedy({ baseUrl, sessionId, name: SWAP_LINK_NAME, remedy: 'Publish to outbox', previousBanner: await script(BANNER_TEXT_SCRIPT), previousResult: await script(REMEDY_RESULT_SCRIPT) });
  emitObservation('remedy_swap_link', asciiJson({ clicked: linked.clicked, banner: linked.banner }));
  if (linked.clicked !== 'clicked') return `swap-link-click-${linked.clicked}`;
  ctx.swapInputs.push({ before: linkOutboxBefore, after: listOutbox(workspaceDir), banner: linked.banner, leaks: [byName(DECOY_NAME).sha256], controlDigest: publishFile.sha256 });
  const linkExpect = { ...placedExpect(ctx), [SWAP_LINK_NAME]: { kind: 'link', target: LINK_TARGET } };
  ctx.captures.push({ label: 'after-link-swap', capture: captureProject(workspaceDir), expect: linkExpect });

  const bytesOutboxBefore = listOutbox(workspaceDir);
  try {
    swapBytes(workspaceDir);
  } catch (error) {
    return blockerFor('swap-bytes-failed', error);
  }
  const swappedDigest = createHash('sha256').update(SWAPPED_BYTES).digest('hex');
  const rewritten = await chooseRemedy({ baseUrl, sessionId, name: SWAP_BYTES_NAME, remedy: 'Publish to outbox', previousBanner: linked.banner, previousResult: await script(REMEDY_RESULT_SCRIPT) });
  emitObservation('remedy_swap_bytes', asciiJson({ clicked: rewritten.clicked, banner: rewritten.banner }));
  if (rewritten.clicked !== 'clicked') return `swap-bytes-click-${rewritten.clicked}`;
  ctx.swapInputs.push({ before: bytesOutboxBefore, after: listOutbox(workspaceDir), banner: rewritten.banner, leaks: [swappedDigest], controlDigest: publishFile.sha256 });
  const bytesExpect = { ...linkExpect, [SWAP_BYTES_NAME]: { kind: 'file', sha256: swappedDigest } };
  ctx.captures.push({ label: 'after-bytes-swap', capture: captureProject(workspaceDir), expect: bytesExpect });
  await recordLabels({ baseUrl, sessionId, ctx, label: 'after-swaps' });
  return null;
}

async function main() {
  const [baseUrl, applicationPath, fixturePath, workspaceDir] = process.argv.slice(2);
  if (!baseUrl || !applicationPath || !fixturePath || !workspaceDir) {
    process.stderr.write('usage: vp-s23-scenario.mjs <baseUrl> <applicationPath> <fixturePath> <workspaceDir>\n');
    process.exitCode = 2;
    return;
  }
  emit('gate', 'provider-backend kind=none reason=the-publish-remedy-copies-into-the-outbox-and-uploads-nothing');
  // The baseline's own limits are facts before any run: reported first, never faked.
  for (const [leg, reason] of UNOBSERVABLE_LEGS) emitObservation('unobservable_leg', `${leg} reason=${reason}`);
  // Caveats the record must carry, printed like the legs above.
  for (const [topic, text] of DISCLOSURES) emitObservation('disclosure', `${topic} text=${text}`);

  // `ctx` collects each reading as it completes, and the `finally` below folds
  // whatever is in it on every exit path (a throw, a blocker, the normal end):
  // an unread part stays "not proven", a part already read is never lost to a
  // later failure.
  const ctx = newContext(workspaceDir);
  const parts = { identityGated: true }; // AV1/AV2 already ran in vp-s23-linux.sh.
  let blocker = null;

  process.exitCode = await runScenarioSession({
    baseUrl,
    applicationPath,
    emit,
    body: async (sessionId) => {
      try {
        blocker = await runLegs({ baseUrl, sessionId, fixturePath, workspaceDir, ctx });
      } catch (error) {
        blocker = blockerFor('unexpected-error', error);
        if (process.env.VP001_DEBUG) console.error(error);
      } finally {
        foldFacts({ ctx, parts });
        for (const [key, value] of Object.entries(buildFacts(parts))) emitObservation(key, value);
        if (blocker !== null) emit('blocker', blocker);
      }
    },
  });
}

// Only run when executed directly, never when imported (Windows CI runs the
// node tests that spawn this script; `file://${argv[1]}` is not its URL there).
if (process.argv[1] !== undefined && pathToFileURL(process.argv[1]).href === import.meta.url) {
  await main();
}

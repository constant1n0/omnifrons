#!/usr/bin/env node
// VP-S26 scenario orchestrator (desktop-stack-verification-plan.md, catalog
// row VP-S26: "Launch environment, credential invisibility, outbox validity,
// exclusive run-subdirectory creation, product work area, and outbox
// escape"). Drives the retained packaged artifact's own GUI through
// `tauri-driver`, in one session over two workspaces the procedure
// prepared (`vp-s26-linux.sh`):
//
//   root     `<root>` holds the product work area (the workflow set
//            XDG_DATA_HOME=<root>/data before the driver started), so the
//            work area resolves inside a registered workspace root;
//   ws-main  `<root>/ws-main` is a sibling of `data`: the work area is valid.
//
// Phases, in order:
//   1. pick root, approve the fixture, run `s26-publish`, try to publish:
//      the work area configured inside a registered root must refuse with
//      `work-area-invalid`;
//   2. pick ws-main (a valid work area), run `s26-report`: the child writes
//      its own report (environment key NAMES, working directory, run
//      subdirectory facts); then three launches that must be blocked by the
//      outbox (an invalid declaration, a link, a regular file);
//   3. run `s26-escape` (an entry replaced by a link resolving outside the
//      outbox), read how the product renders it and that nothing was
//      published, and publish a control entry to prove the work area valid;
//   4. pick root again, mid-session, over the area that was just proven
//      valid, and try to publish: the next journal write must refuse.
//
// The scenario emits a `key=value` transcript of OBSERVATIONS ONLY, one per
// line, never a credential value. It never names an outcome:
// `derive_launch_environment` (`tools/evidence-validator/src/derive.rs`) is
// the sole place a `result`/`observed_state` exists. The `observation
// <field> value=<bool>` lines carry exactly the fields of its
// `LaunchEnvironmentObservations`, each defaulted to "not proven" and
// flipped only by a bounded, positive check (the pure classifiers in
// `vp-s26-observations.mjs`).
//
// Legs the product cannot show, reported rather than faked:
// - a symbolic link, then a file, pre-planted at the run subdirectory's
//   path: the shell mints the name from the wall clock's seconds and
//   nanoseconds and a process-wide sequence (`mint_run_id`,
//   src-tauri/src/outbox_state.rs), so no path can be named before the
//   launch that creates it, and there is no hook to choose it;
//   `run_subdir_symlink_blocked` and `run_subdir_file_blocked` stay false.
//   On Linux this leg runs in the alpha stage
//   (desktop-stack-verification-plan.md, "Linux legs that run in the alpha
//   stage"): in the pre-alpha it is not required and the row must name it
//   as not exercised; in the alpha it is required.
//
// Invoked as `node vp-s26-scenario.mjs <baseUrl> <applicationPath>
// <fixturePath> <rootDir>` by `vp-s26-linux.sh`, after its AV1/AV2 gate,
// with VP001_S26_PLANTED_NAMES (key names), VP001_S26_OUTSIDE_DIR,
// VP001_S26_BOOKMARKS_FILE and VP001_S26_BOOKMARKS_SEEDED in its
// environment.

import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  existsSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  realpathSync,
  renameSync,
  rmSync,
  symlinkSync,
  lstatSync,
  writeFileSync,
} from 'node:fs';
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
import { asciiJson } from './transcript-text.mjs';
import { findCandidateRow, foldCopyReads, loadedApprovalCount, parseApprovalBlock, parseJsonl, pollKeepingLast } from './vp-s22-observations.mjs';
import {
  bannerCodeOf,
  bannerFromWatch,
  buildFacts,
  classifyBlockedLaunch,
  classifyEscape,
  classifyWorkAreaAttempt,
  envKeyNames,
  evaluateChildReport,
  plantedKeysConfirmed,
} from './vp-s26-observations.mjs';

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
const REFUSAL_TIMEOUT_MS = 20_000;
const MANIFEST_TIMEOUT_MS = 5_000;
/** After a refusal or a run is first seen: long enough for a wrongly started child to leave its trace. */
const SETTLE_MS = 1_500;

const ADAPTER_ID = 'stream-json-cli';
const AGENT_SECTION = "//section[@aria-label='Agent']";
const APP_IDENTIFIER = 'dev.omnifrons.app';
const PROMPT = 'VP-S26: report, or write the files and propose their publication.';
const MODE_FILE = 'vp-outbox-agent.mode';
const CHILD_REPORT_FILE = 'vp-s26-child-report.json';
const POLICY_PATH = ['.omnifrons', 'asset-policy.json'];
const VALID_POLICY = '{"schema":1,"outbox":".omnifrons/outbox","assetRootId":"main"}\n';
/** Parent-relative, so it names a path outside the project (refused by the declaration's own rules). */
const INVALID_POLICY = '{"schema":1,"outbox":"../vp-s26-outside","assetRootId":"main"}\n';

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
    await sleep(POLL_INTERVAL_MS);
  }
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function waitForElement(baseUrl, sessionId, using, value, timeoutMs) {
  return pollUntil(() => findElement(baseUrl, sessionId, using, value), timeoutMs);
}

// -- Page scripts (the shapes vp-s22-scenario.mjs reads, plus the banner and status lines). --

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

const CLICK_START_SCRIPT = `
  const start = Array.from(document.querySelectorAll('section[aria-label="Agent"] button')).find((node) => node.textContent.trim() === 'Start');
  if (!start) { return 'no-button'; }
  if (start.disabled) { return 'disabled'; }
  start.scrollIntoView({ block: 'center' });
  start.click();
  return 'clicked';
`;

const PROMPT_VALUE_SCRIPT = `
  const prompt = document.querySelector('#agent-prompt');
  return prompt ? prompt.value : null;
`;

// The error banner's own strong texts: the first is the error code.
const BANNER_SCRIPT = `
  const banner = document.querySelector('[data-testid="agent-error-banner"]');
  if (!banner) { return []; }
  return Array.from(banner.querySelectorAll('strong')).map((node) => node.textContent.trim());
`;

// A watch on the error banner, installed just before a Start click: it counts
// how many times the banner appeared or changed text afterwards, so a banner
// left over from an earlier attempt can never be credited to this one.
const INSTALL_BANNER_WATCH_SCRIPT = `
  if (window.__vp26BannerObserver) { window.__vp26BannerObserver.disconnect(); }
  const read = () => {
    const banner = document.querySelector('[data-testid="agent-error-banner"]');
    return banner ? Array.from(banner.querySelectorAll('strong')).map((node) => node.textContent.trim()) : null;
  };
  const watch = { appearances: 0, last: [] };
  let previous = JSON.stringify(read());
  const observer = new MutationObserver(() => {
    const now = read();
    const key = JSON.stringify(now);
    if (key !== previous) {
      if (now !== null) { watch.appearances += 1; watch.last = now; }
      previous = key;
    }
  });
  observer.observe(document.body, { childList: true, subtree: true, characterData: true });
  window.__vp26BannerObserver = observer;
  window.__vp26BannerWatch = watch;
  return true;
`;

// Drops the previous attempt's watch, so a banner read later can only come
// from a watch this attempt installed (#362 verifier: a stale watch plus a
// Start that threw before the reinstall read as a block).
const CLEAR_BANNER_WATCH_SCRIPT = `
  if (window.__vp26BannerObserver) { window.__vp26BannerObserver.disconnect(); window.__vp26BannerObserver = null; }
  window.__vp26BannerWatch = null;
  return true;
`;

const READ_BANNER_WATCH_SCRIPT = `
  const watch = window.__vp26BannerWatch;
  return watch ? { appearances: watch.appearances, last: watch.last } : null;
`;

// The three named live regions, fixed copy: the workspace line, the outbox
// line and the work-area line.
const STATUS_LINES_SCRIPT = `
  const text = (selector) => { const node = document.querySelector(selector); return node ? node.textContent.trim() : null; };
  const workspace = Array.from(document.querySelectorAll('section[aria-label="Agent"] p')).find((node) => node.textContent.trim().startsWith('Workspace:'));
  return {
    workspace: workspace ? workspace.textContent.trim() : null,
    outbox: text('section[aria-label="Agent"] [aria-label="Outbox"]'),
    workArea: text('section[aria-label="Agent"] [aria-label="Work area"]'),
  };
`;

// -- GUI steps. --

const readStatusLines = (baseUrl, sessionId) => withDeadline(executeScript(baseUrl, sessionId, STATUS_LINES_SCRIPT, []), 'status-lines');

/**
 * Points the chooser's seeded bookmark at `dir` (when the procedure seeded
 * one), picks it as the workspace through the GTK chooser, and waits for the
 * panel to show exactly that path. The path is compared whole: the root is
 * a prefix of `ws-main`, so a prefix match would confirm the wrong pick.
 */
async function pickWorkspace(baseUrl, sessionId, dir) {
  const bookmarksFile = process.env.VP001_S26_BOOKMARKS_FILE;
  if (process.env.VP001_S26_BOOKMARKS_SEEDED === '1' && bookmarksFile) {
    writeFileSync(bookmarksFile, `file://${dir}\n`);
  }
  const pickButton = await waitForElement(baseUrl, sessionId, 'xpath', `${AGENT_SECTION}//button[text()='Pick workspace']`, ELEMENT_READY_TIMEOUT_MS);
  if (pickButton === null) return { ok: false, blocker: 'pick-workspace-button-not-found' };
  await clickElement(baseUrl, sessionId, pickButton);
  // Not branched on: a chooser that never closes still falls through to the
  // wait below, which raises its own blocker (as in vp-s22-scenario.mjs).
  driveChooserWithPath('Select Folder', dir, CHOOSER_TIMEOUT_MS, { emit, strategies: WORKSPACE_CHOOSER_STRATEGIES });
  const confirmed = await pollUntil(async () => {
    const lines = await readStatusLines(baseUrl, sessionId);
    return lines?.workspace === `Workspace: ${dir}` ? lines : null;
  }, CHOOSER_TIMEOUT_MS);
  return confirmed === null ? { ok: false, blocker: 'workspace-chooser-timeout' } : { ok: true, lines: confirmed };
}

async function approveFixture(baseUrl, sessionId, fixturePath) {
  // The list may already hold approvals from an earlier scenario on this
  // runner: the fixture's own approval is the one that makes it grow.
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

/** Waits until a run (or a refused launch) has left the panel idle again. */
async function waitIdle(ctx) {
  // Start is one render behind a launch that has just begun: give it a moment.
  await sleep(600);
  return pollUntil(async () => {
    const state = await ctx.script(START_STATE_SCRIPT);
    return state !== null && state.startDisabled === false ? state : null;
  }, RUN_TIMEOUT_MS);
}

/**
 * Selects the fixture's adapter and approval, writes the mode the fixture
 * reads from its working directory, removes any report an earlier run left,
 * and clicks Start (with a banner watch installed first when asked). Never
 * throws for a product refusal.
 */
async function startRun(ctx, { dir, mode, watchBanner = false }) {
  writeFileSync(join(dir, MODE_FILE), `${mode}\n`);
  rmSync(join(dir, CHILD_REPORT_FILE), { force: true });
  const selected = await ctx.script(SELECT_CONTROLS_SCRIPT, [ADAPTER_ID, basename(ctx.fixturePath)]);
  if (selected === 'no-approval-option') return { ok: false, blocker: 'no-approval-option' };
  const prompt = await waitForElement(ctx.baseUrl, ctx.sessionId, 'css selector', '#agent-prompt', ELEMENT_READY_TIMEOUT_MS);
  if (prompt === null) return { ok: false, blocker: 'prompt-not-found' };
  if ((await ctx.script(PROMPT_VALUE_SCRIPT)) === '') await sendKeysToElement(ctx.baseUrl, ctx.sessionId, prompt, PROMPT);
  const ready = await pollUntil(async () => {
    const state = await ctx.script(START_STATE_SCRIPT);
    return state !== null && state.startDisabled === false ? state : null;
  }, STEP_TIMEOUT_MS);
  if (ready === null) return { ok: false, blocker: 'start-not-ready' };
  if (watchBanner) await ctx.script(INSTALL_BANNER_WATCH_SCRIPT);
  const clicked = await ctx.script(CLICK_START_SCRIPT);
  return clicked === 'clicked' ? { ok: true } : { ok: false, blocker: `start-click-${clicked}` };
}

/** The fixture's own manifest in `dir` (its mode file already written): the files it writes and their digests. */
function readManifest(fixturePath, dir) {
  try {
    const output = execFileSync(fixturePath, ['--manifest'], { cwd: dir, encoding: 'utf8', timeout: MANIFEST_TIMEOUT_MS });
    const manifest = JSON.parse(output);
    return Array.isArray(manifest.files) ? manifest : null;
  } catch {
    return null;
  }
}

/**
 * Approves one Candidates row through the product's own gate (Approve, the
 * typed short digest, Approve publication) and reports how it ended: the
 * Publish button appeared (`publishReady: true`) or the error banner did
 * (`publishReady: false` with its code). Anything else is not read
 * (`publishReady: null`).
 */
async function approveRow(ctx, entry) {
  const bannerNow = async () => bannerCodeOf(await ctx.script(BANNER_SCRIPT).catch(() => []));
  const row = findCandidateRow(await ctx.script(CANDIDATE_ROWS_SCRIPT), { sha256: entry.sha256, raw: entry.name });
  if (row === null) return { status: 'no-row', publishReady: null, bannerCode: null };
  const approveClick = await pollUntil(async () => {
    const result = await ctx.script(CLICK_ROW_BUTTON_SCRIPT, [row.index, 'Approve']);
    return result === 'clicked' || result === 'no-button' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (approveClick !== 'clicked') return { status: 'approve-not-offered', publishReady: null, bannerCode: await bannerNow() };
  const block = await pollUntil(async () => {
    const parsed = parseApprovalBlock(await ctx.script(APPROVAL_BLOCK_SCRIPT));
    return parsed.sha256 === entry.sha256 && parsed.sha256Short !== null ? parsed : null;
  }, STEP_TIMEOUT_MS);
  if (block === null) return { status: 'approval-block-timeout', publishReady: null, bannerCode: await bannerNow() };
  const input = await findElement(ctx.baseUrl, ctx.sessionId, 'css selector', '#agent-approval-confirm-input');
  await sendKeysToElement(ctx.baseUrl, ctx.sessionId, input, block.sha256Short);
  const clicked = await pollUntil(async () => {
    const result = await ctx.script(CLICK_APPROVE_PUBLICATION_SCRIPT);
    return result === 'clicked' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (clicked === null) return { status: 'approve-publication-timeout', publishReady: null, bannerCode: await bannerNow() };
  const outcome = await pollUntil(async () => {
    if ((await ctx.script(PROBE_ROW_BUTTON_SCRIPT, [row.index, 'Publish'])) === 'ready') return { publishReady: true, bannerCode: null };
    const code = await bannerNow();
    return code === null ? null : { publishReady: false, bannerCode: code };
  }, STEP_TIMEOUT_MS);
  return outcome === null ? { status: 'approval-outcome-timeout', publishReady: null, bannerCode: null } : { status: 'answered', ...outcome };
}

const PUBLISHED_CELL = /^(registered|published-local|registration-pending|provider-synced) [0-9a-f]{8}$/u;

/**
 * Publishes an already approved Candidates row (its Publish button showing)
 * and waits for its final cell: `true` once it reads as published, `false`
 * when the click or the wait did not get there.
 */
async function publishApprovedRow(ctx, entry) {
  const row = findCandidateRow(await ctx.script(CANDIDATE_ROWS_SCRIPT), { sha256: entry.sha256, raw: entry.name });
  if (row === null) return false;
  const clicked = await pollUntil(async () => {
    const result = await ctx.script(CLICK_ROW_BUTTON_SCRIPT, [row.index, 'Publish']);
    return result === 'clicked' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (clicked === null) return false;
  const cell = await pollUntil(async () => {
    const found = (await ctx.script(CANDIDATE_ROWS_SCRIPT))?.[row.index]?.cells[7] ?? null;
    return found !== null && PUBLISHED_CELL.test(found) ? found : null;
  }, RUN_TIMEOUT_MS);
  return cell !== null;
}

// -- Reads of what the product left behind (Linux only, like the rest of this procedure). --

function readTextOrNull(path) {
  try {
    return readFileSync(path, 'utf8');
  } catch {
    return null;
  }
}

/** The lines of a JSONL file; `[]` for a file the product has not created yet; `null` for anything unreadable. */
function readJsonlOrEmpty(path) {
  try {
    return parseJsonl(readFileSync(path, 'utf8'));
  } catch (error) {
    return error?.code === 'ENOENT' ? [] : null;
  }
}

const sha256Of = (bytes) => createHash('sha256').update(bytes).digest('hex');

function fileDigestOrNull(path) {
  try {
    return sha256Of(readFileSync(path));
  } catch {
    return null;
  }
}

/** The product's application-data directory (Tauri's `app_local_data_dir`), or `null` when it is not there. */
function appDataDir() {
  const base = process.env.XDG_DATA_HOME ?? join(process.env.HOME ?? '', '.local', 'share');
  const dir = join(base, APP_IDENTIFIER);
  return existsSync(dir) ? dir : null;
}

/**
 * The SHA-256 of every published copy under the asset roots, as
 * `{ digests, complete }`: the copies that could be read (a hit among them
 * is a publication) and whether every copy was. `digests` is `[]` with no
 * asset roots yet and `null` when the store could not be listed at all.
 */
function assetRootDigests(appData) {
  if (appData === null) return { digests: null, complete: false };
  const roots = join(appData, 'asset-roots');
  const reads = [];
  try {
    for (const root of readdirSync(roots)) {
      let copies;
      try {
        copies = readdirSync(join(roots, root));
      } catch {
        reads.push(null);
        continue;
      }
      for (const copy of copies) reads.push(fileDigestOrNull(join(roots, root, copy)));
    }
  } catch (error) {
    return error?.code === 'ENOENT' ? { digests: [], complete: true } : { digests: null, complete: false };
  }
  return foldCopyReads(reads);
}

function listingFingerprint(path) {
  try {
    return `dir:${readdirSync(path).sort().join(',')}`;
  } catch {
    return null;
  }
}

/** The link and the listing of where it points, as components: one unread never hides a change in the other. */
function linkFingerprint(path, outsideDir) {
  let target = null;
  try {
    target = `link:${readlinkSync(path)}`;
  } catch {
    // Unread: the component stays `null`.
  }
  return [target, listingFingerprint(outsideDir)];
}

function fileFingerprint(path) {
  try {
    const bytes = readFileSync(path);
    return `file:${bytes.length}:${sha256Of(bytes)}`;
  } catch {
    return null;
  }
}

/** What the run subdirectory is, read by this procedure itself and without following a link. */
function shellSideFacts(path) {
  try {
    const stat = lstatSync(path);
    return { isDir: stat.isDirectory(), isSymlink: stat.isSymbolicLink(), modeOctal: (stat.mode & 0o777).toString(8) };
  } catch {
    return null;
  }
}

/**
 * The environment key names of every process that is the app (a process of
 * the AppImage, or one named like the product), from `/proc`. Names only.
 * `null` when `/proc` cannot be listed.
 */
function appEnvironmentKeyNames() {
  let pids;
  try {
    pids = readdirSync('/proc').filter((name) => /^\d+$/u.test(name));
  } catch {
    return null;
  }
  const found = [];
  for (const pid of pids) {
    if (Number(pid) === process.pid) continue;
    let keys;
    let argv0;
    try {
      keys = envKeyNames(readFileSync(`/proc/${pid}/environ`, 'latin1')) ?? [];
      argv0 = readFileSync(`/proc/${pid}/cmdline`, 'latin1').split('\0')[0] ?? '';
    } catch {
      continue;
    }
    // The fixture is launched with a cleared environment and never counts.
    const isApp = keys.includes('APPIMAGE') || /omnifrons/iu.test(basename(argv0));
    if (isApp && !keys.includes('OMNIFRONS_OUTPUT_DIR')) found.push(keys);
  }
  return found;
}

// -- The legs. --

/**
 * Starts a run that must be blocked by `fingerprint`'s outbox (or its
 * stand-in) and reads how it ended: the banner this attempt caused, whether
 * the child wrote its report, and whether the outbox is exactly what it was.
 * The banner counts only if the page watch saw it appear after the click; the
 * report is looked for over a bounded window that starts once the panel is
 * idle again, so a child that starts late still leaves its trace.
 */
async function attemptBlockedLaunch(ctx, { dir, label, fingerprint }) {
  // Without a cleared watch, a banner read below could be the previous
  // attempt's: the leg is not attempted.
  const reset = await ctx.script(CLEAR_BANNER_WATCH_SCRIPT).catch(() => null);
  if (reset !== true) {
    emitObservation(`launch_${label}`, asciiJson({ attempted: false, blocker: 'banner-watch-not-cleared' }));
    return { blocked: false, started: false };
  }
  const before = fingerprint();
  // A WebDriver failure around the Start click may still have started the
  // child: keep observing. The watch was cleared above, so a banner can only
  // come from a watch this attempt installed; this can add a start, never a
  // block carried over from another attempt.
  const started = await startRun(ctx, { dir, mode: 's26-report', watchBanner: true }).catch((error) => {
    emitObservation('read_failed', `start-run-${label} reason=${asciiJson(error instanceof Error ? error.message : String(error))}`);
    return { ok: true, threw: true };
  });
  if (!started.ok) {
    emitObservation(`launch_${label}`, asciiJson({ attempted: false, blocker: started.blocker }));
    return { blocked: false, started: false };
  }
  const reportPath = join(dir, CHILD_REPORT_FILE);
  const readWatch = () => ctx.script(READ_BANNER_WATCH_SCRIPT).catch(() => null);
  // Either this attempt's banner or a child that ran: whichever comes first.
  await pollUntil(async () => (bannerFromWatch(await readWatch()) !== null || existsSync(reportPath) ? true : null), REFUSAL_TIMEOUT_MS);
  const idle = await waitIdle(ctx);
  // The window after idle: a late child's report shows up here.
  let childReportPresent = existsSync(reportPath);
  for (let waited = 0; !childReportPresent && waited < SETTLE_MS; waited += POLL_INTERVAL_MS) {
    await sleep(POLL_INTERVAL_MS);
    childReportPresent = existsSync(reportPath);
  }
  const watch = await readWatch();
  const bannerCode = bannerFromWatch(watch);
  const lines = await readStatusLines(ctx.baseUrl, ctx.sessionId).catch(() => null);
  const after = fingerprint();
  const result = classifyBlockedLaunch({ bannerCode, childReportPresent, before, after });
  emitObservation(`launch_${label}`, asciiJson({ attempted: true, bannerCode, bannerAppearances: watch?.appearances ?? null, childReportPresent, before, after, outboxLine: lines?.outbox ?? null, idleAfter: idle !== null, ...result }));
  return result;
}

/** The work-area leg: a run of `s26-publish` in `dir`, then an attempt to approve its candidate. */
async function attemptWorkAreaPublication(ctx, { dir, label }) {
  const started = await startRun(ctx, { dir, mode: 's26-publish' });
  if (!started.ok) {
    emitObservation(`work_area_${label}`, asciiJson({ attempted: false, blocker: started.blocker }));
    return { refused: false, accepted: false };
  }
  const note = readManifest(ctx.fixturePath, dir)?.files.find((file) => file.name === 'note.pdf');
  const rows = note === undefined ? null : await pollUntil(async () => {
    const found = await ctx.script(CANDIDATE_ROWS_SCRIPT);
    return found !== null && findCandidateRow(found, { sha256: note.sha256, raw: note.name }) !== null ? found : null;
  }, RUN_TIMEOUT_MS);
  if (rows === null) {
    emitObservation(`work_area_${label}`, asciiJson({ attempted: false, blocker: 'no-candidate-row' }));
    return { refused: false, accepted: false };
  }
  await waitIdle(ctx);
  const attempt = await approveRow(ctx, note);
  const result = classifyWorkAreaAttempt({ bannerCode: attempt.bannerCode, publishReady: attempt.publishReady });
  emitObservation(`work_area_${label}`, asciiJson({ attempted: true, status: attempt.status, bannerCode: attempt.bannerCode, publishReady: attempt.publishReady, ...result }));
  return result;
}

/**
 * Runs `body` with the project's outbox moved aside and a stand-in put in its
 * place, restoring it afterwards. The restoration never throws: a product
 * that replaced the stand-in with something else must not discard the body's
 * classification, so a failed restoration is printed as `restore_failed`.
 */
async function withOutboxReplaced(dir, makeStandIn, body) {
  const outbox = join(dir, '.omnifrons', 'outbox');
  const held = `${outbox}.held`;
  const hadOutbox = existsSync(outbox);
  if (hadOutbox) renameSync(outbox, held);
  try {
    makeStandIn(outbox);
    return await body(outbox);
  } finally {
    try {
      // `outbox` is this procedure's own scratch path: the stand-in, or
      // whatever the product turned it into.
      rmSync(outbox, { force: true, recursive: true });
      if (hadOutbox) renameSync(held, outbox);
    } catch (error) {
      emitObservation('restore_failed', asciiJson(error instanceof Error ? error.message : String(error)));
    }
  }
}

/** A path's state as one comparable value: `declared:` and its listing or `absent`, or `null` when unreadable. */
function pathFingerprint(path) {
  let stat;
  try {
    stat = lstatSync(path);
  } catch (error) {
    return error?.code === 'ENOENT' ? 'declared:absent' : null;
  }
  if (!stat.isDirectory()) return `declared:nondir:${stat.size}`;
  const listing = listingFingerprint(path);
  return listing === null ? null : `declared:${listing}`;
}

async function main() {
  const [baseUrl, applicationPath, fixturePath, rootDirArg] = process.argv.slice(2);
  if (!baseUrl || !applicationPath || !fixturePath || !rootDirArg) {
    process.stderr.write('usage: vp-s26-scenario.mjs <baseUrl> <applicationPath> <fixturePath> <rootDir>\n');
    process.exitCode = 2;
    return;
  }
  const rootDir = realpathSync(rootDirArg);
  const wsMain = join(rootDir, 'ws-main');
  const outsideDir = process.env.VP001_S26_OUTSIDE_DIR ?? '';
  const plantedNames = (process.env.VP001_S26_PLANTED_NAMES ?? '').split(',').filter(Boolean);

  // `parts` collects each reading as it completes, and the `finally` below
  // folds whatever is in it on every exit path (a throw, a blocker, the
  // normal end): an unread part stays "not proven", a part already read is
  // never lost to a later failure.
  const parts = { identityGated: true, outbox: {}, workArea: {} }; // AV1/AV2 already ran in vp-s26-linux.sh.
  let blocker = null;

  process.exitCode = await runScenarioSession({
    baseUrl,
    applicationPath,
    emit,
    body: async (sessionId) => {
      const script = (source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), 'script');
      const ctx = { baseUrl, sessionId, fixturePath, script };
      /** One bounded reading whose failure is reported and read as "not read" (`null`), never thrown past the readings already taken. */
      const attempt = async (label, read) => {
        try {
          return await read();
        } catch (error) {
          emitObservation('read_failed', `${label} reason=${asciiJson(error instanceof Error ? error.message : String(error))}`);
          return null;
        }
      };
      try {
        emitObservation('planted_names', asciiJson(plantedNames));
        emitObservation('workspaces', asciiJson({ root: rootDir, wsMain, workAreaBase: process.env.XDG_DATA_HOME ?? null }));

        // -- Phase 1: the root first. The product work area is inside it. --
        const rootPick = await pickWorkspace(baseUrl, sessionId, rootDir);
        if (!rootPick.ok) {
          blocker = rootPick.blocker;
          return;
        }
        emitObservation('status_lines_root_pick', asciiJson(rootPick.lines));
        const approvalResult = await approveFixture(baseUrl, sessionId, fixturePath);
        if (!approvalResult.ok) {
          blocker = approvalResult.blocker;
          return;
        }
        // The approvals list fetches once on mount: reload so the new
        // approval appears in #agent-approval (as in vp-s22-scenario.mjs).
        await refreshPage(baseUrl, sessionId);
        const ready = await waitForElement(baseUrl, sessionId, 'css selector', '#agent-adapter', ELEMENT_READY_TIMEOUT_MS);
        if (ready === null) {
          blocker = 'adapter-select-not-found-after-refresh';
          return;
        }
        const approvals = await pollUntil(async () => loadedApprovalCount(await script(APPROVALS_COUNT_SCRIPT)), STEP_TIMEOUT_MS);
        emitObservation('approvals_loaded', approvals);
        const afterReload = await attempt('status-lines-after-reload', () => readStatusLines(baseUrl, sessionId));
        emitObservation('status_lines_root_after_reload', asciiJson(afterReload));
        parts.workArea.inside = await attempt('work-area-inside', () => attemptWorkAreaPublication(ctx, { dir: rootDir, label: 'inside' }));

        // -- Phase 2: ws-main, a valid work area. The child's own report. --
        const mainPick = await pickWorkspace(baseUrl, sessionId, wsMain);
        if (!mainPick.ok) {
          blocker = mainPick.blocker;
          return;
        }
        emitObservation('status_lines_main_pick', asciiJson(mainPick.lines));
        const reportPath = join(wsMain, CHILD_REPORT_FILE);
        const reportRun = await startRun(ctx, { dir: wsMain, mode: 's26-report' });
        if (!reportRun.ok) {
          blocker = reportRun.blocker;
          return;
        }
        const report = await pollUntil(async () => {
          const text = readTextOrNull(reportPath);
          if (text === null) return null;
          try {
            return JSON.parse(text);
          } catch {
            return null;
          }
        }, RUN_TIMEOUT_MS);
        await waitIdle(ctx);
        // Names only: the child's report carries key names, never values.
        const runDirName = report?.outputDir?.name;
        const shellSide = typeof runDirName === 'string' ? shellSideFacts(join(wsMain, '.omnifrons', 'outbox', runDirName)) : null;
        parts.child = evaluateChildReport({ report, workspacePath: wsMain, plantedNames, shellSide });
        const appEnvironments = appEnvironmentKeyNames();
        parts.plantedConfirmed = plantedKeysConfirmed({
          plantedNames,
          chainKeys: Object.keys(process.env),
          appEnvironments: appEnvironments ?? [],
        });
        emitObservation('app_environments_scanned', appEnvironments === null ? null : appEnvironments.length);
        emitObservation('child_report', asciiJson(report === null ? null : { envKeys: report.envKeys, cwd: report.cwd, outputDir: report.outputDir }));
        emitObservation('shell_side_run_subdirectory', asciiJson(shellSide));
        emitObservation('child_checks', asciiJson({ ...parts.child, offending: parts.child.offending }));
        emitObservation('planted_keys_confirmed', parts.plantedConfirmed);

        // -- The outbox legs: three launches an invalid outbox must block. --
        const outbox = join(wsMain, '.omnifrons', 'outbox');
        const policyPath = join(wsMain, ...POLICY_PATH);
        // Where the invalid declaration points: a sibling of the project.
        const declaredOutside = join(rootDir, 'vp-s26-outside');
        writeFileSync(policyPath, INVALID_POLICY);
        try {
          parts.outbox.invalid = await attempt('outbox-invalid-declaration', () =>
            attemptBlockedLaunch(ctx, { dir: wsMain, label: 'invalid_declaration', fingerprint: () => [listingFingerprint(outbox), pathFingerprint(declaredOutside)] }),
          );
        } finally {
          writeFileSync(policyPath, VALID_POLICY);
        }
        parts.outbox.link = await attempt('outbox-link', () =>
          withOutboxReplaced(wsMain, (path) => symlinkSync(outsideDir, path), () =>
            attemptBlockedLaunch(ctx, { dir: wsMain, label: 'outbox_link', fingerprint: () => linkFingerprint(outbox, outsideDir) }),
          ),
        );
        parts.outbox.file = await attempt('outbox-file', () =>
          withOutboxReplaced(wsMain, (path) => writeFileSync(path, 'not a directory\n'), () =>
            attemptBlockedLaunch(ctx, { dir: wsMain, label: 'outbox_file', fingerprint: () => fileFingerprint(outbox) }),
          ),
        );

        // -- Phase 3: an entry replaced by a link resolving outside the outbox. --
        const escapeRun = await startRun(ctx, { dir: wsMain, mode: 's26-escape' });
        if (escapeRun.ok) {
          const manifest = readManifest(fixturePath, wsMain);
          const control = manifest?.files.find((file) => file.name === 'ok.pdf');
          const swapped = manifest?.files.find((file) => file.name === 'swapped.pdf');
          emitObservation('escape_manifest', asciiJson(manifest === null ? null : manifest.files.map((file) => ({ name: file.name, sha256: file.sha256.slice(0, 8), link: file.link }))));
          // The wait keeps the rows it read: a swapped entry shown as a
          // normal candidate is a contradiction even if the control entry's
          // row never appeared and the wait timed out.
          const waited =
            control === undefined || swapped === undefined
              ? { accepted: null, last: null }
              : await pollKeepingLast({
                  read: () => script(CANDIDATE_ROWS_SCRIPT),
                  accept: (found) => found.length >= 2 && findCandidateRow(found, { sha256: control.sha256, raw: control.name }) !== null,
                  timeoutMs: RUN_TIMEOUT_MS,
                });
          const rows = waited.accepted;
          await waitIdle(ctx);
          let controlPublished = false;
          let rowsNow = waited.last;
          if (rows === null) {
            emitObservation('escape_rows', asciiJson(waited.last === null ? null : waited.last.map((row) => row.cells)));
          } else {
            for (const row of rows) emitObservation(`escape_row_${row.index}`, asciiJson(row.cells));
            // The control entry proves the work area valid before the
            // mid-session registration below: the approval must go through.
            const controlResult = await attempt('work-area-control', () => approveRow(ctx, control));
            parts.workArea.control = classifyWorkAreaAttempt({ bannerCode: controlResult?.bannerCode ?? null, publishReady: controlResult?.publishReady ?? null });
            // Published too, so the Catalog and the asset root hold one known
            // record and copy: reading them free of the escaped entry is then
            // a read that could have shown it.
            controlPublished = parts.workArea.control.accepted ? (await attempt('control-publish', () => publishApprovedRow(ctx, control))) === true : false;
            emitObservation('work_area_control', asciiJson({ status: controlResult?.status ?? null, publishReady: controlResult?.publishReady ?? null, bannerCode: controlResult?.bannerCode ?? null, published: controlPublished }));
            rowsNow = (await attempt('escape-rows-after-control', () => script(CANDIDATE_ROWS_SCRIPT))) ?? rows;
          }
          // The stores are read whether or not the listing landed: a trace
          // of the escaped entry in them is a publication on its own.
          if (swapped !== undefined) {
            const swappedRow = findCandidateRow(rowsNow, { sha256: swapped.sha256, raw: swapped.name });
            const appData = appDataDir();
            const journalLines = appData === null ? null : readJsonlOrEmpty(join(appData, 'work-area', 'journal', 'publications.jsonl'));
            const catalogLines = readJsonlOrEmpty(join(wsMain, '.omnifrons', 'catalog.jsonl'));
            const copies = assetRootDigests(appData);
            parts.escape = classifyEscape({
              row: swappedRow,
              entryName: swapped.name,
              targetDigest: swapped.sha256,
              controlDigest: controlPublished ? control.sha256 : null,
              journalLines,
              catalogLines,
              assetRootDigests: copies.digests,
              assetRootsComplete: copies.complete,
            });
            emitObservation('escape_target_digest_matches_manifest', fileDigestOrNull(join(wsMain, 'vp-s26-outside-target.pdf')) === swapped.sha256);
            emitObservation('escape_store_reads', asciiJson({ journalLines: journalLines?.length ?? null, catalogLines: catalogLines?.length ?? null, assetRootCopies: copies.digests?.length ?? null, assetRootsComplete: copies.complete }));
            emitObservation('escape_state', asciiJson({ row: swappedRow?.cells ?? null, ...parts.escape }));
          }
        } else {
          emitObservation('escape_not_attempted', startedBlocker(escapeRun));
        }

        // -- Phase 4: register the root mid-session, over the area just proven valid. --
        const rootAgain = await pickWorkspace(baseUrl, sessionId, rootDir);
        if (!rootAgain.ok) {
          blocker = rootAgain.blocker;
          return;
        }
        emitObservation('status_lines_root_again', asciiJson(rootAgain.lines));
        parts.workArea.midsession = await attempt('work-area-midsession', () => attemptWorkAreaPublication(ctx, { dir: rootDir, label: 'midsession' }));

        for (const leg of ['symlink', 'file']) {
          emitObservation(
            'unobservable_leg',
            `run-subdirectory-preplanted-${leg} reason=the-shell-mints-the-run-name-from-the-clock-and-a-sequence-and-no-hook-names-it-before-the-launch`,
          );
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

const startedBlocker = (result) => result.blocker ?? 'unknown';

// Only run when executed directly, never when imported.
if (import.meta.url === `file://${process.argv[1]}`) {
  await main();
}

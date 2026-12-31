#!/usr/bin/env node
// VP-S27 scenario orchestrator (desktop-stack-verification-plan.md, catalog
// row VP-S27: "Executable routing gate, non-regular entries, hard-linked
// entry, handle substitution under both publish modes, handle cap, and
// destination re-check"). Drives the retained packaged artifact's own GUI
// through `tauri-driver`, in one session over the one workspace the procedure
// prepared (`vp-s27-linux.sh`), after the procedure itself, as the external
// producer, planted every entry below in the outbox while no product process
// existed.
//
// Phases, in order:
//   1. pick the workspace;
//   2. List outbox: two executables (one by extension, one by magic bytes
//      alone), a FIFO, a socket, a device node, a hard link to a file outside
//      the project, a swap entry, a destination entry and 34 plain entries;
//      each refused row is read for its state and its null facts, each
//      executable for its class and for any approval offered;
//   3. a synchronized policy that routes executable types to `generated-heavy`
//      (no approval record exists to carry), then the valid policy and a
//      fresh listing as the control;
//   4. approve the swap entry, replace its path with a link to a file outside
//      the project, then Publish: the refusal, the recovery entry, and what
//      the path and the substituted file look like afterwards;
//   5. approve the 34 plain entries one after another, counting the handles
//      the product holds open on outbox entries after each approval
//      (/proc/<pid>/fd), then publish the two entries beyond the cap and one
//      within it;
//   6. approve the destination entry, make the device asset path resolve
//      inside the workspace (a directory replaced by a link, restored in a
//      `finally`), then Publish;
//   7. reload and read the Catalog, the asset roots, the journal and the
//      Recovery listing, and judge every absence against the entries that
//      were published.
//
// The scenario emits a `key=value` transcript of OBSERVATIONS ONLY, one per
// line, never a result. `derive_outbox_entry_gate`
// (`tools/evidence-validator/src/derive.rs`) is the sole place a
// `result`/`observed_state` exists. The `observation <field> value=<bool>`
// lines carry exactly the fields of its `OutboxEntryGateObservations`, each
// defaulted to "not proven" and flipped only by a bounded, positive check
// (the pure classifiers in `vp-s27-observations.mjs`).
//
// What the row names that the baseline cannot show, reported rather than
// faked (each printed as `observation=unobservable_leg value=<leg> reason=`,
// its proof hard-coded false):
//   - an approved routing row: every executable row is refused when the
//     policy is built, so the "unless the approved row exists" half cannot be
//     driven (the refusal itself is);
//   - a handle-anchored `move`: no adapter declares one, so only
//     `publish_mode: copy` is driven;
//   - a leg the procedure could not plant (a device node without
//     CAP_MKNOD, a socket without python3, a hard link across filesystems).
// On Linux the approved row and the `move` swap run in the alpha stage
// (desktop-stack-verification-plan.md, "Linux legs that run in the alpha
// stage"): in the pre-alpha they are not required and the row must name each
// as not exercised; in the alpha they are required. An unplanted leg is
// required in both stages.
// Disclosed proxies and limits are printed as `observation=disclosure` lines.

import { existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, readlinkSync, realpathSync, renameSync, rmSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

import { runScenarioSession, withDeadline } from './scenario-session.mjs';
import { clickElement, executeScript, findElement, refreshPage, sendKeysToElement } from './webdriver-session.mjs';
import { driveChooserWithPath, WORKSPACE_CHOOSER_STRATEGIES } from './vp-s6-xdotool.mjs';
import { foldCopyReads, parseApprovalBlock, parseJsonl, pollKeepingLast } from './vp-s22-observations.mjs';
import {
  CAP_ENTRY_COUNT,
  DEST_ENTRY,
  DEVICE_ENTRY,
  EXEC_ELF,
  EXEC_SCRIPT,
  FIFO_ENTRY,
  HANDLE_CAP,
  HARD_LINK_ENTRY,
  OUTBOX_DIR,
  SOCKET_ENTRY,
  SWAP_ENTRY,
  asciiJson,
  buildFacts,
  capEntryName,
  countEntryHandles,
  evaluateBeyondCap,
  targetInBothStores,
  evaluateDestination,
  evaluateExecutables,
  evaluateHandleCap,
  evaluateRefusedEntry,
  evaluateRoutingRows,
  evaluateStores,
  evaluateSwap,
  evaluateSwapPath,
  linkFacts,
  policyShapeProblems,
  ROUTING_EXTENSION_POLICY,
  ROUTING_TYPE_POLICY,
  rowByDigest,
  sha256Hex,
  statusFacts,
  targetInStores,
} from './vp-s27-observations.mjs';

function emit(key, value) {
  process.stdout.write(`${key}=${value}\n`);
}

function emitObservation(name, value) {
  emit('observation', `${name} value=${value}`);
}

/** The error's own `code` when it has one, else its message, safe to print. */
export function describeFailure(error) {
  if (typeof error?.code === 'string') return error.code;
  return asciiJson(error instanceof Error ? error.message : String(error));
}

// -- Bounds. Nothing here retries; each is one bounded wait per observation. --

const POLL_INTERVAL_MS = 250;
const ELEMENT_READY_TIMEOUT_MS = 10_000;
const CHOOSER_TIMEOUT_MS = 15_000;
const STEP_TIMEOUT_MS = 20_000;
const PUBLISH_TIMEOUT_MS = 40_000;
/** After a refusal or a listing: long enough for a wrongly started side effect to leave its trace. */
const SETTLE_MS = 1_500;

const AGENT_SECTION = "//section[@aria-label='Agent']";
const APP_IDENTIFIER = 'dev.omnifrons.app';
const POLICY_PATH = ['.omnifrons', 'asset-policy.json'];
const VALID_POLICY = '{"schema":1,"outbox":".omnifrons/outbox","assetRootId":"main"}\n';
const PUBLISHED_CELL = /^(registered|published-local|registration-pending|provider-synced) [0-9a-f]{8}$/u;
/** The directory inside the workspace the device asset path is pointed at. */
const DESTINATION_TARGET_DIR = 'vp27-destination-target';

/** The one source of truth for "the product": the driver reads the same variable with the same default. */
const PRODUCT_COMM = process.env.VP001_S27_PRODUCT_COMM || 'omnifrons-shell';

// State this scenario changes on disk and must put back whatever happens,
// including a SIGTERM from `timeout` that never lets an async `finally` run:
// each restore is synchronous and idempotent, registered before the change.
const pendingRestores = new Set();

/** Registers `restore`; the returned function forgets it once it has run. */
export function registerRestore(restore) {
  pendingRestores.add(restore);
  return () => pendingRestores.delete(restore);
}

/** Runs every pending restore, state first; a failure is reported and the rest still run. */
export function runRestores() {
  for (const restore of [...pendingRestores]) {
    try {
      restore();
      pendingRestores.delete(restore);
    } catch (error) {
      emitObservation('restore_failed', `pending reason=${describeFailure(error)}`);
    }
  }
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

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

// -- Page scripts. --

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

// A button of the document by its exact text, optionally inside a section or
// block named by aria-label; scrolled into view before the click.
const CLICK_BUTTON_SCRIPT = `
  const scope = arguments[1] ? document.querySelector(arguments[1]) : document;
  if (!scope) { return 'no-scope'; }
  const button = Array.from(scope.querySelectorAll('button')).find((node) => node.textContent.trim() === arguments[0]);
  if (!button) { return 'no-button'; }
  if (button.disabled) { return 'disabled'; }
  button.scrollIntoView({ block: 'center' });
  button.click();
  return 'clicked';
`;

const LIST_OUTBOX_STATE_SCRIPT = `
  const button = Array.from(document.querySelectorAll('section[aria-label="Agent"] button')).find((node) => node.textContent.trim() === 'List outbox');
  return button ? { disabled: button.disabled } : null;
`;

const STATUS_LINES_SCRIPT = `
  const text = (selector) => { const node = document.querySelector(selector); return node ? node.textContent.trim() : null; };
  const workspace = Array.from(document.querySelectorAll('section[aria-label="Agent"] p')).find((node) => node.textContent.trim().startsWith('Workspace:'));
  return { workspace: workspace ? workspace.textContent.trim() : null, outbox: text('section[aria-label="Agent"] [aria-label="Outbox"]') };
`;

// A watch on the error banner, installed just before a click: it counts how
// many times the banner appeared or changed text afterwards, so a banner
// left over from an earlier attempt is never credited to this one.
const INSTALL_BANNER_WATCH_SCRIPT = `
  if (window.__vp27BannerObserver) { window.__vp27BannerObserver.disconnect(); }
  window.__vp27BannerWatch = null;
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
  window.__vp27BannerObserver = observer;
  window.__vp27BannerWatch = watch;
  return true;
`;

const READ_BANNER_WATCH_SCRIPT = `
  const watch = window.__vp27BannerWatch;
  return watch ? { appearances: watch.appearances, last: watch.last } : null;
`;

const RECOVERY_ROWS_SCRIPT = `
  const table = document.querySelector('section[aria-label="Recovery"] table[aria-label="Recovery entries"]');
  return table ? Array.from(table.querySelectorAll('tbody tr')).map((row) => ({ cells: Array.from(row.children).map((cell) => cell.textContent.trim()) })) : [];
`;

// Every text of the page the listing, the tables and the status lines
// draw, split by line: the hard link target's digest must be in none of them.
const PAGE_TEXTS_SCRIPT = `
  return document.body.innerText.split('\\n').map((line) => line.trim()).filter((line) => line !== '');
`;

const PUBLICATION_LINES_SCRIPT = `
  return Array.from(document.querySelectorAll('li')).map((node) => node.textContent.trim()).filter((text) => /^publication [0-9a-f]{8}: /.test(text));
`;

// -- Reads of what the product left behind (Linux only, like the rest of this procedure). --

const sha256OfFileOrNull = (path) => {
  try {
    return sha256Hex(readFileSync(path));
  } catch {
    return null;
  }
};

/** The product's data directory under the caller-set XDG_DATA_HOME, or `null` when it is not there. */
function appDataDir() {
  const base = process.env.XDG_DATA_HOME ?? join(process.env.HOME ?? '', '.local', 'share');
  const dir = join(base, APP_IDENTIFIER);
  return existsSync(dir) ? dir : null;
}

/** The lines of a JSONL file; `[]` for a file the product has not created yet; `null` for anything unreadable. */
function readJsonlOrEmpty(path) {
  try {
    return parseJsonl(readFileSync(path, 'utf8'));
  } catch (error) {
    return error?.code === 'ENOENT' ? [] : null;
  }
}

const journalPath = (appData) => (appData === null ? null : join(appData, 'work-area', 'journal', 'publications.jsonl'));

/** The Catalog's records (the project's own file); `[]` for none yet; `null` when unreadable. */
function catalogRecords(workspaceDir) {
  const lines = readJsonlOrEmpty(join(workspaceDir, '.omnifrons', 'catalog.jsonl'));
  return lines === null ? null : lines.filter((line) => line.event === 'record').map((line) => line.record);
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
      for (const copy of copies) reads.push(sha256OfFileOrNull(join(roots, root, copy)));
    }
  } catch (error) {
    return error?.code === 'ENOENT' ? { digests: [], complete: true } : { digests: null, complete: false };
  }
  return foldCopyReads(reads);
}

/** A directory's sorted names as one comparable value, or `null` when unreadable. */
function listingFingerprint(path) {
  try {
    return `dir:${readdirSync(path).sort().join(',')}`;
  } catch {
    return null;
  }
}

/** A directory's names, or `null` when it cannot be listed (never `[]` for an unreadable one). */
function namesOrNull(path) {
  try {
    return readdirSync(path);
  } catch {
    return null;
  }
}

/** Every process whose `comm` is the product's (the driver's `VP001_S27_PRODUCT_COMM`, same default), from `/proc`; `null` when `/proc` cannot be listed. */
function productPids() {
  try {
    return readdirSync('/proc')
      .filter((entry) => /^\d+$/u.test(entry))
      .filter((entry) => {
        try {
          return readFileSync(`/proc/${entry}/comm`, 'utf8').trim() === PRODUCT_COMM;
        } catch {
          return false;
        }
      });
  } catch {
    return null;
  }
}

/**
 * How many descriptors the product holds open on outbox entries, summed over
 * its processes, from `/proc/<pid>/fd`; `null` when no process was found or a
 * table could not be read (never zero for an unread one). A descriptor that
 * closes between the listing and its `readlink` is skipped: it is no longer
 * held.
 */
function productEntryHandles(outboxPath) {
  const pids = productPids();
  if (pids === null || pids.length === 0) return null;
  const targets = [];
  for (const pid of pids) {
    let fds;
    try {
      fds = readdirSync(`/proc/${pid}/fd`);
    } catch {
      return null;
    }
    for (const fd of fds) {
      try {
        targets.push(readlinkSync(`/proc/${pid}/fd/${fd}`));
      } catch (error) {
        if (error?.code !== 'ENOENT') return null;
      }
    }
  }
  return countEntryHandles(targets, outboxPath);
}

/**
 * Whether `path` exists, without following a link: `true`, `false` only for
 * ENOENT, and `null` (unread) for any other error.
 */
export function presence(path) {
  try {
    lstatSync(path);
    return true;
  } catch (error) {
    return error?.code === 'ENOENT' ? false : null;
  }
}

/**
 * What `path` is, without following a link: the kind of file, a link and where
 * it points, `absent` for ENOENT alone, and `unread` for any other error (a
 * permission or I/O error is no fact about the entry).
 */
export function entryKind(path) {
  try {
    const stat = lstatSync(path);
    if (stat.isSymbolicLink()) return { kind: 'link', target: readlinkSync(path) };
    if (stat.isFIFO()) return { kind: 'fifo' };
    if (stat.isSocket()) return { kind: 'socket' };
    if (stat.isCharacterDevice()) return { kind: 'char' };
    return { kind: stat.isFile() ? 'file' : 'other', links: stat.isFile() ? stat.nlink : null };
  } catch (error) {
    return { kind: error?.code === 'ENOENT' ? 'absent' : 'unread' };
  }
}

const bannerCodeOf = (texts) => (Array.isArray(texts) ? texts.find((text) => text !== '' && text !== 'untrusted') ?? null : null);

/** The banner code of one attempt from the page watch: `null` unless the banner appeared after the watch was installed. */
function bannerFromWatch(watch) {
  if (watch === null || typeof watch !== 'object' || !(watch.appearances >= 1)) return null;
  return bannerCodeOf(watch.last);
}

/** Whether `path` (resolved) lies under `directory` (resolved), by path components; `null` when either cannot be resolved. */
export function lieUnder(path, directory) {
  try {
    const resolved = realpathSync(path);
    const base = realpathSync(directory);
    return resolved === base || resolved.startsWith(`${base}/`);
  } catch {
    return null;
  }
}

/** The recovery entry the work area should hold for `sha256`: present, with those bytes, inside the work area and outside the project. */
function recoveryFacts(appData, workspaceDir, sha256) {
  if (appData === null || typeof sha256 !== 'string') return null;
  const path = join(appData, 'work-area', 'recovery', sha256);
  const exists = presence(path);
  return {
    exists,
    digest: exists === true ? sha256OfFileOrNull(path) : null,
    insideWorkArea: exists === true ? lieUnder(path, join(appData, 'work-area')) : null,
    insideProject: exists === true ? lieUnder(path, workspaceDir) : null,
  };
}

/** How many lines the publication journal holds; `0` only when the journal directory exists (a known store), else `null`. */
function journalCount(appData) {
  if (appData === null) return null;
  const lines = readJsonlOrEmpty(journalPath(appData));
  if (lines === null) return null;
  return lines.length === 0 && !existsSync(join(appData, 'work-area', 'journal')) ? null : lines.length;
}

/** The PDF-shaped bytes the scenario writes mid-session (the external producer's own shape). */
const pdfBytes = (label) => Buffer.from(`%PDF-1.7\n% omnifrons vp-s27: ${label}\n`);

// -- GUI steps. --

const readStatusLines = (baseUrl, sessionId) => withDeadline(executeScript(baseUrl, sessionId, STATUS_LINES_SCRIPT, []), 'status-lines');

function waitForElement(baseUrl, sessionId, using, value, timeoutMs) {
  return pollUntil(() => findElement(baseUrl, sessionId, using, value), timeoutMs);
}

/** Picks `dir` as the workspace through the GTK chooser and waits for the panel to show exactly that path. */
async function pickWorkspace(baseUrl, sessionId, dir) {
  const bookmarksFile = process.env.VP001_S27_BOOKMARKS_FILE;
  if (process.env.VP001_S27_BOOKMARKS_SEEDED === '1' && bookmarksFile) {
    writeFileSync(bookmarksFile, `file://${dir}\n`);
  }
  const pickButton = await waitForElement(baseUrl, sessionId, 'xpath', `${AGENT_SECTION}//button[text()='Pick workspace']`, ELEMENT_READY_TIMEOUT_MS);
  if (pickButton === null) return { ok: false, blocker: 'pick-workspace-button-not-found' };
  await clickElement(baseUrl, sessionId, pickButton);
  // Not branched on: a chooser that never closes still falls through to the
  // wait below, which raises its own blocker (as in vp-s28-scenario.mjs).
  driveChooserWithPath('Select Folder', dir, CHOOSER_TIMEOUT_MS, { emit, strategies: WORKSPACE_CHOOSER_STRATEGIES });
  const confirmed = await pollUntil(async () => {
    const lines = await readStatusLines(baseUrl, sessionId);
    return lines?.workspace === `Workspace: ${dir}` ? lines : null;
  }, CHOOSER_TIMEOUT_MS);
  return confirmed === null ? { ok: false, blocker: 'workspace-chooser-timeout' } : { ok: true, lines: confirmed };
}

/** Waits until the List outbox button is there and not busy (the panel is idle). */
function waitListIdle(ctx) {
  return pollUntil(async () => {
    const state = await ctx.script(LIST_OUTBOX_STATE_SCRIPT);
    return state !== null && state.disabled === false ? state : null;
  }, STEP_TIMEOUT_MS);
}

/**
 * Clicks List outbox, waits for the listing to land (`ready(rows)` true) and
 * for the panel to be idle again, then gives a late side effect a moment to
 * show. Returns `{ rows, complete }`: `rows` is the last listing read (kept
 * when a wait timed out, so a contradiction in the rows that were shown is
 * not discarded with the wait; `null` when none was read) and `complete`
 * whether the listing landed and the panel settled. Only a complete listing
 * is proof of the whole outbox.
 */
async function listOutbox(ctx, ready) {
  if ((await waitListIdle(ctx)) === null) return { rows: null, complete: false };
  const clicked = await ctx.script(CLICK_BUTTON_SCRIPT, ['List outbox', 'section[aria-label="Agent"]']);
  if (clicked !== 'clicked') return { rows: null, complete: false };
  const landed = await pollKeepingLast({ read: () => ctx.script(CANDIDATE_ROWS_SCRIPT), accept: ready, timeoutMs: STEP_TIMEOUT_MS, intervalMs: POLL_INTERVAL_MS });
  if (landed.accepted === null) return { rows: landed.last, complete: false };
  if ((await waitListIdle(ctx)) === null) return { rows: landed.last, complete: false };
  await sleep(SETTLE_MS);
  // A rejection here is an unread final listing: the rows kept above survive it.
  const final = await ctx.script(CANDIDATE_ROWS_SCRIPT).catch(() => null);
  return Array.isArray(final) ? { rows: final, complete: true } : { rows: landed.last, complete: false };
}

/**
 * Approves one Candidates row through the product's own gate: Approve, the
 * block's facts (read before anything is typed), the typed short digest,
 * Approve publication. Reports the block it read and whether the Publish
 * button then appeared. Never throws for a product refusal. The row is
 * looked up by digest immediately before every click, so a re-render
 * between steps never leaves a stale index.
 */
async function approveRow(ctx, { sha256 }) {
  const row = rowByDigest(await ctx.script(CANDIDATE_ROWS_SCRIPT), sha256);
  if (row === null) return { status: 'no-row', row: null, blockTexts: null };
  const approveClick = await pollUntil(async () => {
    const found = rowByDigest(await ctx.script(CANDIDATE_ROWS_SCRIPT), sha256);
    if (found === null) return null;
    const result = await ctx.script(CLICK_ROW_BUTTON_SCRIPT, [found.index, 'Approve']);
    return result === 'clicked' || result === 'no-button' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (approveClick !== 'clicked') return { status: approveClick === null ? 'approve-click-timeout' : 'not-approvable', row, blockTexts: null };
  const blockTexts = await pollUntil(async () => {
    const texts = await ctx.script(APPROVAL_BLOCK_SCRIPT);
    const parsed = parseApprovalBlock(texts);
    return parsed.sha256 === sha256 && parsed.sha256Short !== null ? texts : null;
  }, STEP_TIMEOUT_MS);
  if (blockTexts === null) return { status: 'approval-block-timeout', row, blockTexts: null };
  const block = parseApprovalBlock(blockTexts);
  const input = await findElement(ctx.baseUrl, ctx.sessionId, 'css selector', '#agent-approval-confirm-input');
  await sendKeysToElement(ctx.baseUrl, ctx.sessionId, input, block.sha256Short);
  const approved = await pollUntil(async () => {
    const result = await ctx.script(CLICK_APPROVE_PUBLICATION_SCRIPT);
    return result === 'clicked' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (approved === null) return { status: 'approve-publication-timeout', row, blockTexts };
  // The Publish button appears once the approval has completed (and the
  // entry's handle is held, or released by the cap): only then is the
  // entry's state read and the handles counted.
  const publishReady = await pollUntil(async () => {
    const found = rowByDigest(await ctx.script(CANDIDATE_ROWS_SCRIPT), sha256);
    return found !== null && (await ctx.script(PROBE_ROW_BUTTON_SCRIPT, [found.index, 'Publish'])) === 'ready' ? true : null;
  }, STEP_TIMEOUT_MS);
  return { status: publishReady === null ? 'publish-button-timeout' : 'approved', row, blockTexts };
}

/** Clicks Publish on an approved row, with a banner watch installed first, and waits for a final cell or this attempt's banner. */
async function publishRow(ctx, { sha256 }) {
  const row = rowByDigest(await ctx.script(CANDIDATE_ROWS_SCRIPT), sha256);
  if (row === null) return { status: 'no-row', finalCell: null, bannerCode: null };
  await ctx.script(INSTALL_BANNER_WATCH_SCRIPT);
  const clicked = await pollUntil(async () => {
    const found = rowByDigest(await ctx.script(CANDIDATE_ROWS_SCRIPT), sha256);
    if (found === null) return null;
    const result = await ctx.script(CLICK_ROW_BUTTON_SCRIPT, [found.index, 'Publish']);
    return result === 'clicked' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (clicked === null) return { status: 'publish-click-timeout', finalCell: null, bannerCode: null };
  const outcome = await pollUntil(async () => {
    const cell = rowByDigest(await ctx.script(CANDIDATE_ROWS_SCRIPT), sha256)?.cells[7] ?? null;
    if (cell !== null && PUBLISHED_CELL.test(cell)) return { finalCell: cell };
    const code = bannerFromWatch(await ctx.script(READ_BANNER_WATCH_SCRIPT));
    return code === null ? null : { finalCell: null, bannerCode: code };
  }, PUBLISH_TIMEOUT_MS);
  if (outcome === null) return { status: 'publish-timeout', finalCell: null, bannerCode: null };
  return { status: outcome.finalCell === null ? 'refused' : 'published', finalCell: outcome.finalCell, bannerCode: outcome.bannerCode ?? null };
}

/**
 * One synchronized policy tried over the product: the file is written into
 * the project, the next load is a List outbox click (with a banner watch
 * installed first, so only this attempt's banner counts), then a reload shows
 * what the outbox status line says with the policy still in place. The valid
 * policy is restored first, whatever happens.
 */
async function attemptPolicy(ctx, { policyText, snapshot }) {
  const policyPath = join(ctx.workspaceDir, ...POLICY_PATH);
  // What was read so far; an unread value stays `null`. A WebDriver failure
  // after the click keeps these (the reading is never discarded with the
  // step that failed after it), so a change already seen still counts.
  const result = { bannerCode: null, appearances: null, idle: null, statusLine: null, before: null, after: null };
  let forgetRestore = () => {};
  try {
    if ((await waitListIdle(ctx)) === null) return null;
    result.before = snapshot();
    forgetRestore = registerRestore(() => writeFileSync(policyPath, VALID_POLICY));
    writeFileSync(policyPath, policyText);
    await ctx.script(INSTALL_BANNER_WATCH_SCRIPT);
    const clicked = await ctx.script(CLICK_BUTTON_SCRIPT, ['List outbox', 'section[aria-label="Agent"]']);
    if (clicked !== 'clicked') return null;
    // This attempt's refusal, or a listing that went through: whichever first.
    await pollUntil(async () => (bannerFromWatch(await ctx.script(READ_BANNER_WATCH_SCRIPT)) !== null ? true : null), 8_000);
    result.idle = (await waitListIdle(ctx)) !== null;
    await sleep(SETTLE_MS);
    const finalWatch = await ctx.script(READ_BANNER_WATCH_SCRIPT);
    result.bannerCode = bannerFromWatch(finalWatch);
    // `null` when the watch could not be read: neither a banner nor its absence.
    result.appearances = Number.isInteger(finalWatch?.appearances) ? finalWatch.appearances : null;
    await refreshPage(ctx.baseUrl, ctx.sessionId);
    result.statusLine = await pollUntil(async () => (await readStatusLines(ctx.baseUrl, ctx.sessionId))?.outbox ?? null, STEP_TIMEOUT_MS);
  } catch (error) {
    emitObservation('read_failed', `policy-attempt reason=${describeFailure(error)}`);
  } finally {
    // The valid policy is restored first and unconditionally; the after
    // snapshot is guarded so it can never skip the restore, and a failed one
    // leaves `after` unread while the partial result is kept.
    try {
      writeFileSync(policyPath, VALID_POLICY);
      forgetRestore();
    } catch (error) {
      emitObservation('restore_failed', `policy reason=${describeFailure(error)}`);
    }
    try {
      result.after = snapshot();
    } catch (error) {
      emitObservation('read_failed', `policy-snapshot-after reason=${describeFailure(error)}`);
    }
  }
  return result;
}

/**
 * Reads the stores and judges every part from the raw readings. Runs in the
 * scenario's `finally`, after the asset root was put back, so the copies are
 * the product's own; each judge is computed from its own readings and a part
 * whose reading is unread stays "not proven".
 */
function judgeAll({ parts, raw, sha, planted, hardLinkPlanted, hardTargetSha, entryPath, workspaceDir, replacementPath }) {
  const appData = appDataDir();
  const records = catalogRecords(workspaceDir);
  const copyStore = assetRootDigests(appData);
  const copies = copyStore.digests;
  const journalLines = readJsonlOrEmpty(journalPath(appData));
  emitObservation('catalog_records', records === null ? null : records.length);
  emitObservation('journal_lines', journalLines === null ? null : journalLines.length);
  // The entries this run published are the positive controls of every absence below.
  const controls = [];
  for (const entry of raw.beyondEntries) if (entry.published?.status === 'published') controls.push(sha[entry.name]);
  if (raw.controlPublished?.status === 'published') controls.push(sha[capEntryName(1)]);
  const stores = evaluateStores({ records, copies, controls, copiesComplete: copyStore.complete });
  emitObservation('stores', asciiJson({ records: records === null ? null : records.length, copies: copies === null ? null : copies.map((digest) => digest.slice(0, 8)), copiesComplete: copyStore.complete, controls: controls.length, read: stores.read }));
  const inStores = (digest) => targetInStores({ records, copies, target: digest, storesRead: stores.read });
  const inBothStores = (digest) => targetInBothStores({ records, copies, copiesComplete: copyStore.complete, target: digest });

  const execNames = [EXEC_SCRIPT, EXEC_ELF];
  parts.executables = evaluateExecutables({
    listings: raw.listings,
    executables: execNames.map((name) => ({ name, sha256: sha[name] })),
    targetsInStores: Object.fromEntries(execNames.map((name) => [name, inStores(sha[name])])),
    present: Object.fromEntries(execNames.map((name) => [name, presence(entryPath(name))])),
  });
  emitObservation('executables_evaluation', asciiJson(parts.executables));
  parts.routingRow = evaluateRoutingRows({ attempts: raw.routingAttempts });
  emitObservation('routing_row_evaluation', asciiJson(parts.routingRow));

  for (const leg of NON_REGULAR_LEGS) {
    if (!planted[leg.key]) continue;
    parts[leg.key] = evaluateRefusedEntry({
      listings: raw.listings,
      name: leg.name,
      expected: 'outbox-escape',
      plantedOnDisk: entryKind(entryPath(leg.name)).kind === leg.kind,
      controlNames: execNames,
    });
    emitObservation(`${leg.key}_evaluation`, asciiJson(parts[leg.key]));
  }
  if (hardLinkPlanted) {
    const linkKind = entryKind(entryPath(HARD_LINK_ENTRY));
    parts.hardLink = evaluateRefusedEntry({
      listings: raw.listings,
      name: HARD_LINK_ENTRY,
      expected: 'outbox-linked',
      plantedOnDisk: linkKind.kind === 'file' && linkKind.links === 2,
      controlNames: execNames,
      target: { sha256: hardTargetSha, pageTexts: raw.pageTexts.length > 0 ? raw.pageTexts : null, inStores: inStores(hardTargetSha) },
    });
    emitObservation('hard_link_evaluation', asciiJson({ ...parts.hardLink, targetInStores: inStores(hardTargetSha) }));
  }

  const heldSha = sha[SWAP_ENTRY];
  const recovery = recoveryFacts(appData, workspaceDir, heldSha);
  emitObservation('recovery_on_disk', asciiJson(recovery));
  parts.swap = evaluateSwap({
    bannerCode: raw.swapAttempt?.published?.bannerCode ?? null,
    transcript: raw.swapAttempt?.transcript ?? null,
    transcriptBefore: raw.swapAttempt?.transcriptBefore ?? null,
    storesRead: stores.read,
    records,
    copies,
    heldSha256: heldSha,
    replacementSha256: raw.replacement.sha256Before,
    recovery,
    recoveryRows: raw.recoveryRows,
  });
  emitObservation('swap_evaluation', asciiJson(parts.swap));
  if (raw.swapMade?.kind === 'link') {
    const after = entryKind(entryPath(SWAP_ENTRY));
    raw.replacement.present = presence(replacementPath);
    raw.replacement.sha256After = sha256OfFileOrNull(replacementPath);
    emitObservation('swap_path_after', asciiJson({ after: linkFacts(after, { replacementPath, projectDir: workspaceDir }), replacementPresent: raw.replacement.present }));
    parts.swapPath = evaluateSwapPath({ made: raw.swapMade, after, replacement: raw.replacement });
    emitObservation('swap_path_evaluation', asciiJson(parts.swapPath));
  }

  parts.cap = evaluateHandleCap({ samples: raw.samples, expectedApprovals: CAP_ENTRY_COUNT, afterReadings: raw.afterReadings });
  emitObservation('cap_evaluation', asciiJson(parts.cap));
  parts.beyondCap = evaluateBeyondCap({ entries: raw.beyondEntries, targetsInBothStores: Object.fromEntries(raw.beyondEntries.map((entry) => [entry.name, inBothStores(sha[entry.name])])), expected: [capEntryName(HANDLE_CAP + 1), capEntryName(CAP_ENTRY_COUNT)] });
  emitObservation('beyond_cap_evaluation', asciiJson(parts.beyondCap));
  parts.destination = evaluateDestination({ published: raw.destPublished, landed: raw.destLanded, entryPresent: presence(entryPath(DEST_ENTRY)), targetInStores: inStores(sha[DEST_ENTRY]) });
  emitObservation('destination_evaluation', asciiJson(parts.destination));
}

// -- The disclosures and the legs this baseline cannot show. --

const DISCLOSURES = [
  ['swap-point', 'the entry path is swapped between the approval (which holds its handle) and the Publish click, not during the copy: the product exposes no hook inside the copy, so this shows the path-identity check and the recovery entry, never a race'],
  ['no-rename-proxy', 'no filesystem operation trace is taken (no tracer is available to an unprivileged product run); "no path-based rename" is read from the swapped path still being the same link and the substituted file being present and unchanged afterwards'],
  ['no-follow-open', 'Linux has a no-follow open (O_NOFOLLOW on the entry, relative to the held directory handle), so the residual-window clause of HAP-001-R19 does not apply on this platform and is not recorded as a leg'],
  ['device-asset-path', 'no product surface configures the device asset path (it is asset-roots/<id> under the product data directory, which follows XDG_DATA_HOME and would move the work area with it, so it is not a usable configuration surface for this leg): the procedure replaces that directory with a link to a directory inside the registered workspace root, restores it afterwards, and reads the product\'s own re-check at publication; this is a disclosed proxy for the reconfiguration the row names'],
  ['device-node', 'a device node needs CAP_MKNOD: when passwordless sudo is available the driver makes one with three privileged calls, `sudo -n true` (the probe), `sudo -n mknod` of the null device\'s numbers (1, 3) and `sudo -n chown -h` to the running user at once (the gate=planted line says whether it did); the product itself runs unprivileged and never reads from the node'],
  ['handle-cap-path', 'the handles counted are those the product holds for approvals made from the whole-outbox listing (counted against the same D22 cap as every run record\'s held candidates); a run-end inventory of proposed entries is not driven here'],
  ['handle-count-source', 'open handles are counted from /proc/<pid>/fd of every omnifrons-shell process, as the descriptors whose target lies below the canonical outbox'],
  ['routing-rows', 'two policies are tried, each as its own reading: rows that name the elf-executable and script types, and a row that names only the sh extension (refused since #372); the product answers outbox-invalid for every policy error, so the rejection is pinned to the routing rule only by the policy texts being the store\'s own shape (a node test mirrors it), not by the banner'],
];

const UNOBSERVABLE_LEGS = [
  ['approved-routing-row', 'every executable routing row is refused when the policy is built (the policy store records no Asset Policy Owner approval), so a row that routes an executable to the asset root with an approval cannot be written; only the refusal of a row without one is driven'],
  ['handle-anchored-move', 'no provider adapter declares a handle-anchored move (every adapter declares publish_mode copy), so the swap is driven under copy only'],
];

/** The non-regular legs: the kind the procedure planted and the state the row must render. */
const NON_REGULAR_LEGS = [
  { key: 'fifo', name: FIFO_ENTRY, kind: 'fifo' },
  { key: 'socket', name: SOCKET_ENTRY, kind: 'socket' },
  { key: 'device', name: DEVICE_ENTRY, kind: 'char' },
];

async function main() {
  const [baseUrl, applicationPath, workspaceArg] = process.argv.slice(2);
  if (!baseUrl || !applicationPath || !workspaceArg) {
    process.stderr.write('usage: vp-s27-scenario.mjs <baseUrl> <applicationPath> <workspaceDir>\n');
    process.exitCode = 2;
    return;
  }
  const workspaceDir = realpathSync(workspaceArg);
  const outsideDir = process.env.VP001_S27_OUTSIDE_DIR ?? '';
  const outbox = join(workspaceDir, OUTBOX_DIR);
  const entryPath = (...names) => join(outbox, ...names);

  // `parts` collects each reading as it completes, and the `finally` below
  // folds whatever is in it on every exit path (a throw, a blocker, the
  // normal end): an unread part stays "not proven", a part already read is
  // never lost to a later failure.
  const parts = { identityGated: true, productClosedAtWrite: false }; // AV1/AV2 already ran in vp-s27-linux.sh.
  let blocker = null;

  // What the external producer planted, read before the session exists.
  const regularNames = [EXEC_SCRIPT, EXEC_ELF, SWAP_ENTRY, DEST_ENTRY, ...Array.from({ length: CAP_ENTRY_COUNT }, (_, index) => capEntryName(index + 1))];
  const sha = Object.fromEntries(regularNames.map((name) => [name, sha256OfFileOrNull(entryPath(name))]));
  const planted = Object.fromEntries(NON_REGULAR_LEGS.map((leg) => [leg.key, entryKind(entryPath(leg.name)).kind === leg.kind]));
  const hardTargetPath = join(outsideDir, 'hard-target.pdf');
  const hardTargetSha = sha256OfFileOrNull(hardTargetPath);
  const hardLinkKind = entryKind(entryPath(HARD_LINK_ENTRY));
  const hardLinkPlanted = hardLinkKind.kind === 'file' && hardLinkKind.links === 2 && hardTargetSha !== null && lieUnder(hardTargetPath, workspaceDir) === false;
  const pids = productPids();
  parts.productClosedAtWrite = process.env.VP001_S27_PRODUCT_CLOSED === '1' && Array.isArray(pids) && pids.length === 0;
  emitObservation('product_processes_before_session', asciiJson(pids));
  emitObservation('plants', asciiJson({ ...planted, hardLink: hardLinkPlanted, regular: regularNames.filter((name) => sha[name] !== null).length }));
  // Printed on every path: these legs are unobservable whatever the run reads.
  for (const [leg, reason] of UNOBSERVABLE_LEGS) emitObservation('unobservable_leg', `${leg} reason=${reason}`);
  for (const [topic, text] of DISCLOSURES) emitObservation('disclosure', `${topic} text=${text}`);
  if (regularNames.some((name) => sha[name] === null)) {
    emit('blocker', 'plants-unreadable');
    for (const [key, value] of Object.entries(buildFacts(parts))) emitObservation(key, value);
    process.exitCode = 0;
    return;
  }
  for (const leg of NON_REGULAR_LEGS) {
    if (!planted[leg.key]) emitObservation('unobservable_leg', `${leg.key} reason=the-procedure-could-not-plant-this-entry-see-gate-planted`);
  }
  if (!hardLinkPlanted) emitObservation('unobservable_leg', 'hard-link reason=the-procedure-could-not-plant-a-hard-link-to-a-file-outside-the-project-on-the-same-filesystem');

  // The raw readings the judges below fold; every one starts unread.
  const raw = {
    listings: [],
    pageTexts: [],
    routingAttempts: { types: null, extension: null },
    afterReadings: [],
    swapMade: null,
    swapAttempt: null,
    replacement: { present: null, sha256Before: null, sha256After: null },
    samples: [],
    beyondEntries: [],
    controlPublished: null,
    destPublished: null,
    destLanded: null,
    recoveryRows: null,
  };

  const replacementPath = join(outsideDir, 'swap-replacement.pdf');
  // Files are read here, after every restore, and every judge runs on whatever
  // was read: an unread part stays "not proven". Once only, whichever exit path
  // gets here first: the normal end, a throw, or a termination signal.
  let folded = false;
  const foldOnce = () => {
    if (folded) return;
    folded = true;
    runRestores();
    try {
      judgeAll({ parts, raw, sha, planted, hardLinkPlanted, hardTargetSha, entryPath, workspaceDir, replacementPath });
    } catch (error) {
      emitObservation('read_failed', `judge reason=${describeFailure(error)}`);
    }
    for (const [key, value] of Object.entries(buildFacts(parts))) emitObservation(key, value);
    if (blocker !== null) emit('blocker', blocker);
  };
  // `timeout` sends SIGTERM and node then dies without running an async
  // `finally`: these handlers restore the state and print the folded facts
  // first. The session library's own SIGTERM handler (registered later, so it
  // runs after this one) closes the session and exits 143; SIGINT is ours.
  const onTerminate = () => foldOnce();
  const onInterrupt = () => {
    foldOnce();
    process.exit(130);
  };
  process.once('SIGTERM', onTerminate);
  process.once('SIGINT', onInterrupt);

  process.exitCode = await runScenarioSession({
    baseUrl,
    applicationPath,
    emit,
    body: async (sessionId) => {
      const script = (source, args = []) => withDeadline(executeScript(baseUrl, sessionId, source, args), 'script');
      const ctx = { baseUrl, sessionId, script, workspaceDir };
      /** One bounded reading whose failure is reported and read as "not read" (`null`), never thrown past the readings already taken. */
      const attempt = async (label, read) => {
        try {
          return await read();
        } catch (error) {
          emitObservation('read_failed', `${label} reason=${describeFailure(error)}`);
          return null;
        }
      };
      const snapPage = async (label) => {
        const texts = await attempt(`page-texts-${label}`, () => script(PAGE_TEXTS_SCRIPT));
        if (Array.isArray(texts)) raw.pageTexts.push(...texts);
        return texts;
      };
      const allRegularListed = (rows) => [EXEC_SCRIPT, EXEC_ELF, SWAP_ENTRY, DEST_ENTRY, capEntryName(CAP_ENTRY_COUNT)].every((name) => rowByDigest(rows, sha[name]) !== null);
      const takeListing = async (label, ready) => {
        const taken = (await attempt(label, () => listOutbox(ctx, ready))) ?? { rows: null, complete: false };
        raw.listings.push(taken);
        return taken;
      };
      try {
        // -- Phase 1: the session for the project. --
        const picked = await pickWorkspace(baseUrl, sessionId, workspaceDir);
        if (!picked.ok) {
          blocker = picked.blocker;
          return;
        }
        emitObservation('status_lines_after_pick', asciiJson(statusFacts(picked.lines, workspaceDir)));
        emitObservation('app_data_dir_found', appDataDir() !== null);

        // -- Phase 2: the whole-outbox listing. --
        // The rows read are kept even when the listing never settled: an
        // approval offered for an executable is a contradiction whether or
        // not the sibling rows ever appeared.
        const first = await takeListing('listing', allRegularListed);
        for (const row of first.rows ?? []) emitObservation(`candidate_row_${row.index}`, asciiJson(row.cells));
        if (!first.complete) emitObservation('unobservable_leg', 'listing reason=the-whole-outbox-listing-did-not-land-with-every-regular-entry');
        await snapPage('listing');
        const refusedFound = NON_REGULAR_LEGS.every((leg) => !planted[leg.key] || (first.rows ?? []).some((row) => row.cells[0] === leg.name)) && (!hardLinkPlanted || (first.rows ?? []).some((row) => row.cells[0] === HARD_LINK_ENTRY));
        parts.listing = { read: first.complete && allRegularListed(first.rows) && refusedFound };

        // -- Phase 3: a synchronized policy that routes executables, then the control. --
        const countRecords = () => catalogRecords(workspaceDir)?.length ?? null;
        const countJournal = () => journalCount(appDataDir());
        const snapshot = () => ({ fingerprint: listingFingerprint(outbox), records: countRecords(), journal: countJournal(), present: presence(entryPath(EXEC_SCRIPT)) });
        // Each policy is its own reading, the valid one restored after each.
        for (const [key, policyText, label] of [['types', ROUTING_TYPE_POLICY, 'policy-routing-types'], ['extension', ROUTING_EXTENSION_POLICY, 'policy-routing-extension']]) {
          raw.routingAttempts[key] = await attempt(label, () => attemptPolicy(ctx, { policyText, snapshot }));
          emitObservation(label.replaceAll('-', '_'), asciiJson(raw.routingAttempts[key]));
        }
        // The valid policy is back (restored by the attempt): a fresh listing is the control.
        await attempt('reload-after-policy', () => refreshPage(baseUrl, sessionId));
        await pollUntil(async () => ((await script(STATUS_LINES_SCRIPT))?.workspace === `Workspace: ${workspaceDir}` ? true : null), STEP_TIMEOUT_MS);
        await takeListing('listing-after-policy', allRegularListed);
        await snapPage('after-policy');

        // -- Phase 4: the swapped entry, between its approval and its Publish click. --
        const heldSha = sha[SWAP_ENTRY];
        const swapApproved = await attempt('approve-swap', () => approveRow(ctx, { sha256: heldSha }));
        emitObservation('approve_swap', asciiJson({ status: swapApproved?.status ?? null }));
        if (swapApproved?.status === 'approved') {
          writeFileSync(replacementPath, pdfBytes('swap-replacement'));
          raw.replacement.sha256Before = sha256OfFileOrNull(replacementPath);
          const staged = entryPath('.vp27-swap-stage');
          // One rename over the entry: the path now names a link, the held
          // handle still names the bytes that were approved. The rename is
          // the procedure's own, never the product's.
          raw.swapMade = await attempt('swap-path', async () => {
            symlinkSync(replacementPath, staged);
            renameSync(staged, entryPath(SWAP_ENTRY));
            return entryKind(entryPath(SWAP_ENTRY));
          });
          emitObservation('swap_made', asciiJson(linkFacts(raw.swapMade, { replacementPath, projectDir: workspaceDir })));
          if (raw.swapMade?.kind === 'link') {
            const transcriptBefore = await attempt('publication-lines-before', () => script(PUBLICATION_LINES_SCRIPT));
            const publishedSwap = await attempt('publish-swap', () => publishRow(ctx, { sha256: heldSha }));
            const transcript = await attempt('publication-lines', () => script(PUBLICATION_LINES_SCRIPT));
            raw.swapAttempt = { published: publishedSwap, transcript, transcriptBefore };
            emitObservation('publish_swap', asciiJson({ status: publishedSwap?.status ?? null, finalCell: publishedSwap?.finalCell ?? null, bannerCode: publishedSwap?.bannerCode ?? null, transcript }));
          } else {
            rmSync(staged, { force: true });
          }
        }
        await snapPage('after-swap');

        // -- Phase 5: the handle cap. Each approval holds a handle until the cap is full. --
        const outboxCanonical = realpathSync(outbox);
        emitObservation('handles_baseline', asciiJson(productEntryHandles(outboxCanonical)));
        for (let number = 1; number <= CAP_ENTRY_COUNT; number += 1) {
          const name = capEntryName(number);
          const approved = await attempt(`approve-${name}`, () => approveRow(ctx, { sha256: sha[name] }));
          if (approved?.status !== 'approved') {
            emitObservation('unobservable_leg', `handle-cap reason=approval-${number}-ended-${asciiJson(approved?.status ?? null)}`);
            break;
          }
          // Read once the approval completed: the handle is held or was released by the cap.
          const held = productEntryHandles(outboxCanonical);
          raw.samples.push({ approved: number, held });
          if (number > HANDLE_CAP) {
            const rows = await attempt(`rows-${name}`, () => script(CANDIDATE_ROWS_SCRIPT));
            raw.beyondEntries.push({ name, before: { read: Array.isArray(rows), row: rowByDigest(rows, sha[name]) }, published: null });
          }
        }
        emitObservation('handle_samples', asciiJson(raw.samples.map((sample) => [sample.approved, sample.held])));
        emitObservation('beyond_cap_before', asciiJson(raw.beyondEntries.map((entry) => ({ name: entry.name, state: entry.before.row?.cells[6] ?? null }))));
        // The entries beyond the cap are published first: their handle was released, so each is re-opened.
        for (const entry of raw.beyondEntries) {
          entry.published = await attempt(`publish-${entry.name}`, () => publishRow(ctx, { sha256: sha[entry.name] }));
          const handles = productEntryHandles(outboxCanonical);
          raw.afterReadings.push(handles);
          emitObservation('publish_beyond_cap', asciiJson({ name: entry.name, status: entry.published?.status ?? null, finalCell: entry.published?.finalCell ?? null, bannerCode: entry.published?.bannerCode ?? null, handles }));
        }
        // One entry within the cap, a positive control for the stores below.
        const firstName = capEntryName(1);
        if (raw.samples.length > 0) {
          raw.controlPublished = await attempt(`publish-${firstName}`, () => publishRow(ctx, { sha256: sha[firstName] }));
          emitObservation('publish_within_cap', asciiJson({ name: firstName, status: raw.controlPublished?.status ?? null, finalCell: raw.controlPublished?.finalCell ?? null, bannerCode: raw.controlPublished?.bannerCode ?? null }));
        }
        await snapPage('after-cap');

        // -- Phase 6: the destination. The device asset path is made to resolve inside the workspace. --
        const destApproved = await attempt('approve-dest', () => approveRow(ctx, { sha256: sha[DEST_ENTRY] }));
        emitObservation('approve_dest', asciiJson({ status: destApproved?.status ?? null }));
        const appData = appDataDir();
        const assetRoot = appData === null ? null : join(appData, 'asset-roots', 'main');
        const assetRootKind = assetRoot === null ? null : entryKind(assetRoot).kind;
        if (destApproved?.status !== 'approved') {
          emitObservation('unobservable_leg', `destination reason=the-destination-entry-approval-ended-${asciiJson(destApproved?.status ?? null)}`);
        } else if (assetRootKind !== 'other') {
          emitObservation('unobservable_leg', `destination reason=the-asset-root-directory-is-not-a-plain-directory-${asciiJson(assetRootKind)}`);
        } else {
          const target = join(workspaceDir, DESTINATION_TARGET_DIR);
          const aside = `${assetRoot}.vp27-aside`;
          let moved = false;
          let forgetRestore = () => {};
          // Synchronous and idempotent, so a SIGTERM can run it too.
          const restoreAssetRoot = () => {
            try {
              unlinkSync(assetRoot);
            } catch (error) {
              // Nothing at the path (the link was never made, or it is already gone) is fine.
              if (error?.code !== 'ENOENT') throw error;
            }
            renameSync(aside, assetRoot);
          };
          try {
            mkdirSync(target);
            renameSync(assetRoot, aside);
            moved = true;
            forgetRestore = registerRestore(restoreAssetRoot);
            symlinkSync(target, assetRoot);
            emitObservation('device_path_inside_workspace', asciiJson(lieUnder(assetRoot, workspaceDir)));
            raw.destPublished = await attempt('publish-dest', () => publishRow(ctx, { sha256: sha[DEST_ENTRY] }));
            raw.destLanded = namesOrNull(target);
            emitObservation('publish_dest', asciiJson({ status: raw.destPublished?.status ?? null, finalCell: raw.destPublished?.finalCell ?? null, bannerCode: raw.destPublished?.bannerCode ?? null, landed: raw.destLanded }));
          } catch (error) {
            emitObservation('read_failed', `destination reason=${describeFailure(error)}`);
          } finally {
            // The asset root is restored first and unconditionally.
            if (moved) {
              try {
                restoreAssetRoot();
                forgetRestore();
              } catch (error) {
                emitObservation('restore_failed', `asset-root reason=${describeFailure(error)}`);
              }
            }
          }
        }
        await snapPage('after-destination');

        // -- Phase 7: reload, then what the product left behind. --
        // A failed reload must not skip the reads below: they run and fold what they can.
        await attempt('reload-before-reads', () => refreshPage(baseUrl, sessionId));
        await pollUntil(async () => ((await script(STATUS_LINES_SCRIPT))?.workspace === `Workspace: ${workspaceDir}` ? true : null), STEP_TIMEOUT_MS);
        raw.recoveryRows = await attempt('recovery-rows', () =>
          pollUntil(async () => {
            const found = await script(RECOVERY_ROWS_SCRIPT);
            return Array.isArray(found) && found.some((row) => row.cells[0] === heldSha.slice(0, 8)) ? found : null;
          }, STEP_TIMEOUT_MS),
        );
        emitObservation('recovery_rows', asciiJson(raw.recoveryRows ?? (await attempt('recovery-rows-final', () => script(RECOVERY_ROWS_SCRIPT)))));
        // The final listing: the refused rows and the executables once more, after everything.
        await takeListing('listing-final', (rows) => rowByDigest(rows, sha[EXEC_SCRIPT]) !== null && rowByDigest(rows, sha[EXEC_ELF]) !== null);
        await snapPage('after-reload');
      } catch (error) {
        blocker = `unexpected-error: ${describeFailure(error)}`;
        if (process.env.VP001_DEBUG) console.error(error);
      } finally {
        foldOnce();
      }
    },
  });
  process.off('SIGTERM', onTerminate);
  process.off('SIGINT', onInterrupt);
}

// Only run when executed directly, never when imported (Windows CI runs the
// node tests that spawn this script; `file://${argv[1]}` is not its URL there).
if (process.argv[1] !== undefined && pathToFileURL(process.argv[1]).href === import.meta.url) {
  await main();
}

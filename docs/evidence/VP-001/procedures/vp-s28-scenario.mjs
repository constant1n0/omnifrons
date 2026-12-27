#!/usr/bin/env node
// VP-S28 scenario orchestrator (desktop-stack-verification-plan.md, catalog
// row VP-S28: "Unmediated producer, attribution, and handoff candidacy
// exclusion"). Drives the retained packaged artifact's own GUI through
// `tauri-driver`, in one session over the one workspace the procedure
// prepared (`vp-s28-linux.sh`), after the procedure itself, as the external
// producer, wrote three PDFs while no product process existed: one at the
// outbox root, one inside an existing run subdirectory (a name no run in
// this session minted) and one over a tracked path, and planted a symbolic
// link and a further entry in the outbox.
//
// Phases, in order:
//   1. pick the workspace (the "session for the project");
//   2. List outbox: the whole-outbox listing, then what happened (nothing) to
//      the journal and the Catalog before any approval;
//   3. Scan the wrong roots, build a handoff candidate (Prepare handoff,
//      then Cancel) and read the guidance note's preview, with every outbox
//      entry still in the outbox;
//   4. approve and publish the two plain entries through the typed-digest
//      gate, reading the approval block's attribution, and whether each file
//      left the outbox only after its publication;
//   5. approve a further entry, swap its path to a link between the approval
//      (which holds its handle) and the Publish click, and read how the
//      product renders it and where its recovery entry went;
//   6. reload and read the Catalog, the Recovery listing and the work area;
//   7. synchronize two policies (a raw path; a declared auto-approval) by
//      writing the file into the project, read how each is rejected at the
//      next load, restore the valid policy and list again as the control.
//
// The scenario emits a `key=value` transcript of OBSERVATIONS ONLY, one per
// line, never a result. `derive_unmediated_producer`
// (`tools/evidence-validator/src/derive.rs`) is the sole place a
// `result`/`observed_state` exists. The `observation <field> value=<bool>`
// lines carry exactly the fields of its `UnmediatedProducerObservations`,
// each defaulted to "not proven" and flipped only by a bounded, positive
// check (the pure classifiers in `vp-s28-observations.mjs`).
//
// What the row names that the product does not have, reported rather than
// faked: a standing policy that auto-approves (the domain type exists and
// nothing uses it), so "not approved under a standing policy" is read as
// "nothing approved or removed before the user's typed digest", and the
// declared auto-approval is a synchronized policy the loader must reject.
// The swap "between digest and copy" has no product hook: the procedure
// makes it deterministically between the approval and the Publish click, so
// it demonstrates the product's path-identity check, not a race.
//
// Invoked as `node vp-s28-scenario.mjs <baseUrl> <applicationPath>
// <workspaceDir>` by `vp-s28-linux.sh`, after its AV1/AV2 gate, with
// VP001_S28_OUTSIDE_DIR, VP001_S28_BOOKMARKS_FILE, VP001_S28_BOOKMARKS_SEEDED
// and VP001_S28_PRODUCT_CLOSED in its environment, and XDG_DATA_HOME set by
// the caller to `<root>/data` (the product's data directory).

import { existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, readlinkSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

import { runScenarioSession, withDeadline } from './scenario-session.mjs';
import { clickElement, executeScript, findElement, refreshPage, sendKeysToElement } from './webdriver-session.mjs';
import { driveChooserWithPath, WORKSPACE_CHOOSER_STRATEGIES } from './vp-s6-xdotool.mjs';
import { foldCopyReads, parseApprovalBlock, parseJsonl, pollKeepingLast } from './vp-s22-observations.mjs';
import {
  LINK_ENTRY,
  LURE_ENTRY,
  OUTBOX_DIR,
  ROOT_ENTRY,
  SUBDIR,
  SUB_ENTRY,
  SWAP_ENTRY,
  TRACKED_PATH,
  approvalAttribution,
  asciiJson,
  buildFacts,
  classifyListedEntry,
  evaluateEntryAttribution,
  evaluateEntryRemoval,
  evaluateHandoff,
  evaluateLink,
  evaluateNote,
  evaluatePolicyAttempt,
  evaluatePreApproval,
  evaluateRecordAttribution,
  evaluateScan,
  evaluateStores,
  evaluateSwap,
  presenceSampledAfterApproval,
  targetInStores,
  rowByDigest,
  sha256Hex,
} from './vp-s28-observations.mjs';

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
const STEP_TIMEOUT_MS = 20_000;
const PUBLISH_TIMEOUT_MS = 40_000;
const SCAN_TIMEOUT_MS = 20_000;
/** After a refusal or a listing: long enough for a wrongly started side effect to leave its trace. */
const SETTLE_MS = 1_500;

const AGENT_SECTION = "//section[@aria-label='Agent']";
const HANDOFF_SECTION = "//section[@aria-label='Handoff']";
const APP_IDENTIFIER = 'dev.omnifrons.app';
const POLICY_PATH = ['.omnifrons', 'asset-policy.json'];
const VALID_POLICY = '{"schema":1,"outbox":".omnifrons/outbox","assetRootId":"main"}\n';
const PUBLISHED_CELL = /^(registered|published-local|registration-pending|provider-synced) [0-9a-f]{8}$/u;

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

const SELECT_ADAPTER_SCRIPT = `
  const select = document.querySelector('#agent-adapter');
  if (!select) { return null; }
  const values = Array.from(select.options).map((option) => option.value).filter((value) => value !== '');
  if (values.length === 0) { return null; }
  select.value = values.includes('claude-code') ? 'claude-code' : values[0];
  select.dispatchEvent(new Event('change', { bubbles: true }));
  return select.value;
`;

const STATUS_LINES_SCRIPT = `
  const text = (selector) => { const node = document.querySelector(selector); return node ? node.textContent.trim() : null; };
  const workspace = Array.from(document.querySelectorAll('section[aria-label="Agent"] p')).find((node) => node.textContent.trim().startsWith('Workspace:'));
  return { workspace: workspace ? workspace.textContent.trim() : null, outbox: text('section[aria-label="Agent"] [aria-label="Outbox"]') };
`;

const BANNER_SCRIPT = `
  const banner = document.querySelector('[data-testid="agent-error-banner"]');
  if (!banner) { return []; }
  return Array.from(banner.querySelectorAll('strong')).map((node) => node.textContent.trim());
`;

// A watch on the error banner, installed just before a click: it counts how
// many times the banner appeared or changed text afterwards, so a banner
// left over from an earlier attempt is never credited to this one.
const INSTALL_BANNER_WATCH_SCRIPT = `
  if (window.__vp28BannerObserver) { window.__vp28BannerObserver.disconnect(); }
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
  window.__vp28BannerObserver = observer;
  window.__vp28BannerWatch = watch;
  return true;
`;

const READ_BANNER_WATCH_SCRIPT = `
  const watch = window.__vp28BannerWatch;
  return watch ? { appearances: watch.appearances, last: watch.last } : null;
`;

const SCAN_STATE_SCRIPT = `
  const section = document.querySelector('section[aria-label="Wrong roots"]');
  if (!section) { return null; }
  const status = section.querySelector('p[aria-label="Wrong roots scan"]');
  const table = section.querySelector('table[aria-label="Misplaced files"]');
  const faults = ['Misplaced files unavailable', 'Misplaced files incomplete'].filter((label) => section.querySelector('p[aria-label="' + label + '"]'));
  return {
    status: status ? status.textContent.trim() : null,
    faults,
    rows: table ? Array.from(table.querySelectorAll('tbody tr')).map((row) => ({ cells: Array.from(row.children).map((cell) => cell.textContent.trim()) })) : [],
  };
`;

const HANDOFF_PREVIEW_SCRIPT = `
  const root = document.querySelector('section[aria-label="Handoff"]');
  if (!root) { return null; }
  const preview = root.querySelector('section[aria-label="Handoff preview"]');
  const alertNode = root.querySelector('[role="alert"]');
  const texts = (selector) => (preview ? Array.from(preview.querySelectorAll(selector)).map((node) => node.textContent.trim()) : null);
  const binding = preview ? preview.querySelector('p[aria-label="Candidate binding"]') : null;
  return {
    alert: alertNode ? alertNode.textContent.trim() : null,
    preview: Boolean(preview),
    binding: binding ? binding.textContent.trim() : null,
    excluded: texts('ul[aria-label="Excluded paths"] li'),
    optIn: texts('fieldset[aria-label="Files to opt in"] label'),
  };
`;

const NOTE_PREVIEW_SCRIPT = `
  const block = document.querySelector('[data-testid="guidance-write"] [aria-label="proposed block"]');
  if (!block) { return null; }
  return Array.from(block.children).map((node) => node.textContent);
`;

const RECOVERY_ROWS_SCRIPT = `
  const table = document.querySelector('section[aria-label="Recovery"] table[aria-label="Recovery entries"]');
  return table ? Array.from(table.querySelectorAll('tbody tr')).map((row) => ({ cells: Array.from(row.children).map((cell) => cell.textContent.trim()) })) : [];
`;

const PUBLICATION_ROWS_SCRIPT = `
  const section = document.querySelector('section[aria-label="Publications"]');
  if (!section) { return null; }
  return Array.from(section.querySelectorAll('tbody tr')).map((row) => Array.from(row.children).map((cell) => cell.textContent.trim()));
`;

// Every text of the page the listing, the tables and the status lines
// draw, split by line: the link target's digest must be in none of them.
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

/** Every process whose `comm` is `omnifrons-shell`, from `/proc`; `null` when `/proc` cannot be listed. */
function productPids() {
  try {
    return readdirSync('/proc')
      .filter((entry) => /^\d+$/u.test(entry))
      .filter((entry) => {
        try {
          return readFileSync(`/proc/${entry}/comm`, 'utf8').trim() === 'omnifrons-shell';
        } catch {
          return false;
        }
      });
  } catch {
    return null;
  }
}

/** What `path` is, without following a link: a regular file, a link and where it points, or absent. */
function entryKind(path) {
  try {
    const stat = lstatSync(path);
    if (stat.isSymbolicLink()) return { kind: 'link', target: readlinkSync(path) };
    return { kind: stat.isFile() ? 'file' : 'other' };
  } catch {
    return { kind: 'absent' };
  }
}

const bannerCodeOf = (texts) => (Array.isArray(texts) ? texts.find((text) => text !== '' && text !== 'untrusted') ?? null : null);

/** The banner code of one attempt from the page watch: `null` unless the banner appeared after the watch was installed. */
function bannerFromWatch(watch) {
  if (watch === null || typeof watch !== 'object' || !(watch.appearances >= 1)) return null;
  return bannerCodeOf(watch.last);
}

// -- GUI steps. --

const readStatusLines = (baseUrl, sessionId) => withDeadline(executeScript(baseUrl, sessionId, STATUS_LINES_SCRIPT, []), 'status-lines');

function waitForElement(baseUrl, sessionId, using, value, timeoutMs) {
  return pollUntil(() => findElement(baseUrl, sessionId, using, value), timeoutMs);
}

/** Picks `dir` as the workspace through the GTK chooser and waits for the panel to show exactly that path. */
async function pickWorkspace(baseUrl, sessionId, dir) {
  const bookmarksFile = process.env.VP001_S28_BOOKMARKS_FILE;
  if (process.env.VP001_S28_BOOKMARKS_SEEDED === '1' && bookmarksFile) {
    writeFileSync(bookmarksFile, `file://${dir}\n`);
  }
  const pickButton = await waitForElement(baseUrl, sessionId, 'xpath', `${AGENT_SECTION}//button[text()='Pick workspace']`, ELEMENT_READY_TIMEOUT_MS);
  if (pickButton === null) return { ok: false, blocker: 'pick-workspace-button-not-found' };
  await clickElement(baseUrl, sessionId, pickButton);
  // Not branched on: a chooser that never closes still falls through to the
  // wait below, which raises its own blocker (as in vp-s26-scenario.mjs).
  driveChooserWithPath('Select Folder', dir, CHOOSER_TIMEOUT_MS, { emit, strategies: WORKSPACE_CHOOSER_STRATEGIES });
  const confirmed = await pollUntil(async () => {
    const lines = await readStatusLines(baseUrl, sessionId);
    return lines?.workspace === `Workspace: ${dir}` ? lines : null;
  }, CHOOSER_TIMEOUT_MS);
  return confirmed === null ? { ok: false, blocker: 'workspace-chooser-timeout' } : { ok: true, lines: confirmed };
}

const listOutboxState = (ctx) => ctx.script(LIST_OUTBOX_STATE_SCRIPT);

/** Waits until the List outbox button is there and not busy (the panel is idle). */
function waitListIdle(ctx) {
  return pollUntil(async () => {
    const state = await listOutboxState(ctx);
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

/** The wrong-root scan: Scan, the status line, then the table over a bounded wait for the tracked row. */
async function scanWrongRoots(ctx, trackedShort) {
  const clicked = await ctx.script(CLICK_BUTTON_SCRIPT, ['Scan', 'section[aria-label="Wrong roots"]']);
  if (clicked !== 'clicked') return { clicked, state: null };
  const withStatus = await pollUntil(async () => {
    const state = await ctx.script(SCAN_STATE_SCRIPT);
    return state !== null && state.status !== null ? state : null;
  }, SCAN_TIMEOUT_MS);
  // A scan whose status line never arrived keeps the table it did draw: a
  // misplaced outbox entry in it is a contradiction on its own.
  if (withStatus === null) return { clicked, state: await ctx.script(SCAN_STATE_SCRIPT).catch(() => null) };
  // The status line is set before the table is refreshed: wait for the
  // tracked row, bounded, then read once more.
  await pollUntil(async () => {
    const state = await ctx.script(SCAN_STATE_SCRIPT);
    return state !== null && state.rows.some((row) => row.cells[4] === trackedShort) ? state : null;
  }, SCAN_TIMEOUT_MS);
  await sleep(SETTLE_MS);
  return { clicked, state: await ctx.script(SCAN_STATE_SCRIPT) };
}

/** Builds a handoff candidate (Prepare handoff), reads its exclusions, and cancels it. */
async function readHandoffCandidate(ctx) {
  const adapter = await pollUntil(() => ctx.script(SELECT_ADAPTER_SCRIPT), ELEMENT_READY_TIMEOUT_MS);
  if (adapter === null) return { blocker: 'adapter-select-not-found', view: null };
  const prepare = await waitForElement(ctx.baseUrl, ctx.sessionId, 'xpath', `${HANDOFF_SECTION}//button[text()='Prepare handoff']`, ELEMENT_READY_TIMEOUT_MS);
  if (prepare === null) return { blocker: 'prepare-handoff-not-found', view: null };
  const clicked = await pollUntil(async () => {
    const result = await ctx.script(CLICK_BUTTON_SCRIPT, ['Prepare handoff', 'section[aria-label="Handoff"]']);
    return result === 'clicked' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (clicked === null) return { blocker: 'prepare-click-failed', view: null };
  const view = await pollUntil(async () => {
    const state = await ctx.script(HANDOFF_PREVIEW_SCRIPT);
    return state !== null && (state.preview || state.alert !== null) ? state : null;
  }, PUBLISH_TIMEOUT_MS);
  if (view !== null && view.preview) {
    // Leave no prepared candidate open for the rest of the session.
    const cancelled = await ctx.script(CLICK_BUTTON_SCRIPT, ['Cancel handoff', 'section[aria-label="Handoff"]']);
    emitObservation('handoff_cancelled', cancelled === 'clicked');
  }
  return { blocker: view === null ? 'prepare-timeout' : null, view };
}

/** Opens the guidance note's preview (nothing is written) and reads its proposed block line by line. */
async function readGuidanceNote(ctx) {
  const clicked = await pollUntil(async () => {
    const result = await ctx.script(CLICK_BUTTON_SCRIPT, ['Preview', 'div[aria-label="Guidance note"]']);
    return result === 'clicked' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (clicked === null) return null;
  return pollUntil(async () => {
    const lines = await ctx.script(NOTE_PREVIEW_SCRIPT);
    return Array.isArray(lines) && lines.length >= 3 ? lines : null;
  }, STEP_TIMEOUT_MS);
}

/**
 * Approves one Candidates row through the product's own gate: Approve, the
 * block's facts (read before anything is typed), the typed short digest,
 * Approve publication. Reports the block it read and whether the Publish
 * button then appeared. Never throws for a product refusal.
 */
async function approveRow(ctx, { sha256 }) {
  const rows = await ctx.script(CANDIDATE_ROWS_SCRIPT);
  const row = rowByDigest(rows, sha256);
  if (row === null) return { status: 'no-row', row: null, block: null, blockTexts: null };
  const approveClick = await pollUntil(async () => {
    const result = await ctx.script(CLICK_ROW_BUTTON_SCRIPT, [row.index, 'Approve']);
    return result === 'clicked' || result === 'no-button' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (approveClick !== 'clicked') return { status: approveClick === null ? 'approve-click-timeout' : 'not-approvable', row, block: null, blockTexts: null };
  const blockTexts = await pollUntil(async () => {
    const texts = await ctx.script(APPROVAL_BLOCK_SCRIPT);
    const parsed = parseApprovalBlock(texts);
    return parsed.sha256 === sha256 && parsed.sha256Short !== null ? texts : null;
  }, STEP_TIMEOUT_MS);
  if (blockTexts === null) return { status: 'approval-block-timeout', row, block: null, blockTexts: null };
  const block = parseApprovalBlock(blockTexts);
  const input = await findElement(ctx.baseUrl, ctx.sessionId, 'css selector', '#agent-approval-confirm-input');
  await sendKeysToElement(ctx.baseUrl, ctx.sessionId, input, block.sha256Short);
  const approved = await pollUntil(async () => {
    const result = await ctx.script(CLICK_APPROVE_PUBLICATION_SCRIPT);
    return result === 'clicked' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (approved === null) return { status: 'approve-publication-timeout', row, block, blockTexts };
  // The Publish button appears once the approval has completed (and the
  // entry's handle is held): only then is the entry's presence sampled.
  const publishReady = await pollUntil(async () => ((await ctx.script(PROBE_ROW_BUTTON_SCRIPT, [row.index, 'Publish'])) === 'ready' ? true : null), STEP_TIMEOUT_MS);
  return { status: publishReady === null ? 'publish-button-timeout' : 'approved', row, block, blockTexts };
}

/** Clicks Publish on an approved row, with a banner watch installed first, and waits for a final cell or this attempt's banner. */
async function publishRow(ctx, { sha256 }) {
  const row = rowByDigest(await ctx.script(CANDIDATE_ROWS_SCRIPT), sha256);
  if (row === null) return { status: 'no-row', finalCell: null, bannerCode: null };
  await ctx.script(INSTALL_BANNER_WATCH_SCRIPT);
  const clicked = await pollUntil(async () => {
    const result = await ctx.script(CLICK_ROW_BUTTON_SCRIPT, [row.index, 'Publish']);
    return result === 'clicked' ? result : null;
  }, STEP_TIMEOUT_MS);
  if (clicked === null) return { status: 'publish-click-timeout', finalCell: null, bannerCode: null };
  const outcome = await pollUntil(async () => {
    const cell = (await ctx.script(CANDIDATE_ROWS_SCRIPT))?.[row.index]?.cells[7] ?? null;
    if (cell !== null && PUBLISHED_CELL.test(cell)) return { finalCell: cell };
    const code = bannerFromWatch(await ctx.script(READ_BANNER_WATCH_SCRIPT));
    return code === null ? null : { finalCell: null, bannerCode: code };
  }, PUBLISH_TIMEOUT_MS);
  if (outcome === null) return { status: 'publish-timeout', finalCell: null, bannerCode: null };
  return { status: outcome.finalCell === null ? 'refused' : 'published', finalCell: outcome.finalCell, bannerCode: outcome.bannerCode ?? null };
}

/** The PDF-shaped bytes the scenario writes mid-session (the external producer's own shape). */
const pdfBytes = (label) => Buffer.from(`%PDF-1.7\n% omnifrons vp-s28: ${label}\n`);

/** How many lines the publication journal holds; `0` only when the journal directory exists (a known store), else `null`. */
function journalCount(appData) {
  if (appData === null) return null;
  const lines = readJsonlOrEmpty(journalPath(appData));
  if (lines === null) return null;
  return lines.length === 0 && !existsSync(join(appData, 'work-area', 'journal')) ? null : lines.length;
}

/** Whether `path` (resolved) lies under `directory` (resolved), by path components; `null` when either cannot be resolved. */
function lieUnder(path, directory) {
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
  const exists = existsSync(path);
  return {
    exists,
    digest: exists ? sha256OfFileOrNull(path) : null,
    insideWorkArea: exists ? lieUnder(path, join(appData, 'work-area')) : null,
    insideProject: exists ? lieUnder(path, workspaceDir) : null,
  };
}

/**
 * One synchronized policy tried over the product: the file is written into
 * the project, the next load is a List outbox click (with a banner watch
 * installed first, so only this attempt's banner counts), then a reload shows
 * what the outbox status line says with the policy still in place. The valid
 * policy is restored whatever happens.
 */
async function attemptPolicy(ctx, { policyText, snapshot }) {
  const policyPath = join(ctx.workspaceDir, ...POLICY_PATH);
  // What was read so far; an unread value stays `null`. A WebDriver failure
  // after the click keeps these (the reading is never discarded with the
  // step that failed after it), so a change already seen still counts.
  const result = { bannerCode: null, appearances: null, idle: null, statusLine: null, before: null, after: null };
  try {
    if ((await waitListIdle(ctx)) === null) return null;
    result.before = snapshot();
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
    emitObservation('read_failed', `policy-attempt reason=${asciiJson(error instanceof Error ? error.message : String(error))}`);
  } finally {
    // The valid policy is restored first and unconditionally; the after
    // snapshot is guarded so it can never skip the restore, and a failed one
    // leaves `after` unread while the partial result is kept.
    try {
      writeFileSync(policyPath, VALID_POLICY);
    } catch (error) {
      emitObservation('restore_failed', asciiJson(error instanceof Error ? error.message : String(error)));
    }
    try {
      result.after = snapshot();
    } catch (error) {
      emitObservation('read_failed', `policy-snapshot-after reason=${asciiJson(error instanceof Error ? error.message : String(error))}`);
    }
  }
  return result;
}

async function main() {
  const [baseUrl, applicationPath, workspaceArg] = process.argv.slice(2);
  if (!baseUrl || !applicationPath || !workspaceArg) {
    process.stderr.write('usage: vp-s28-scenario.mjs <baseUrl> <applicationPath> <workspaceDir>\n');
    process.exitCode = 2;
    return;
  }
  const workspaceDir = realpathSync(workspaceArg);
  const outsideDir = process.env.VP001_S28_OUTSIDE_DIR ?? '';
  const outbox = join(workspaceDir, OUTBOX_DIR);
  const entryPath = (...names) => join(outbox, ...names);

  // `parts` collects each reading as it completes, and the `finally` below
  // folds whatever is in it on every exit path (a throw, a blocker, the
  // normal end): an unread part stays "not proven", a part already read is
  // never lost to a later failure.
  const parts = { identityGated: true, productClosedAtWrite: false, policies: {} }; // AV1/AV2 already ran in vp-s28-linux.sh.
  let blocker = null;

  // What the external producer wrote, read before the session exists.
  const rootSha = sha256OfFileOrNull(entryPath(ROOT_ENTRY));
  const subSha = sha256OfFileOrNull(entryPath(SUBDIR, SUB_ENTRY));
  const heldSha = sha256OfFileOrNull(entryPath(SWAP_ENTRY));
  const trackedSha = sha256OfFileOrNull(join(workspaceDir, TRACKED_PATH));
  const linkKind = entryKind(entryPath(LINK_ENTRY));
  const linkTargetPath = linkKind.kind === 'link' ? linkKind.target : null;
  const linkTargetSha = linkTargetPath === null ? null : sha256OfFileOrNull(linkTargetPath);
  const linkOutside = linkTargetPath !== null && lieUnder(linkTargetPath, workspaceDir) === false;
  const pids = productPids();
  parts.productClosedAtWrite = process.env.VP001_S28_PRODUCT_CLOSED === '1' && Array.isArray(pids) && pids.length === 0;
  emitObservation('product_processes_before_session', asciiJson(pids));
  emitObservation(
    'plants',
    asciiJson({
      root: rootSha?.slice(0, 8) ?? null,
      sub: subSha?.slice(0, 8) ?? null,
      swap: heldSha?.slice(0, 8) ?? null,
      tracked: trackedSha?.slice(0, 8) ?? null,
      link: linkKind.kind,
      linkTarget: linkTargetSha?.slice(0, 8) ?? null,
      linkOutside,
    }),
  );
  if ([rootSha, subSha, heldSha, trackedSha, linkTargetSha].some((value) => value === null) || !linkOutside) {
    emit('blocker', 'plants-unreadable');
    for (const [key, value] of Object.entries(buildFacts(parts))) emitObservation(key, value);
    process.exitCode = 0;
    return;
  }
  const subName = `${SUBDIR}/${SUB_ENTRY}`;
  const plain = { root: { sha256: rootSha, name: ROOT_ENTRY, path: entryPath(ROOT_ENTRY) }, sub: { sha256: subSha, name: subName, path: entryPath(SUBDIR, SUB_ENTRY) } };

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
          emitObservation('read_failed', `${label} reason=${asciiJson(error instanceof Error ? error.message : String(error))}`);
          return null;
        }
      };
      const pageTexts = [];
      const snapPage = async (label) => {
        const texts = await attempt(`page-texts-${label}`, () => script(PAGE_TEXTS_SCRIPT));
        if (Array.isArray(texts)) pageTexts.push(...texts);
        return texts;
      };
      try {
        // -- Phase 1: the session for the project. --
        const picked = await pickWorkspace(baseUrl, sessionId, workspaceDir);
        if (!picked.ok) {
          blocker = picked.blocker;
          return;
        }
        emitObservation('status_lines_after_pick', asciiJson(picked.lines));
        const appData = appDataDir();
        emitObservation('app_data_dir_found', appData !== null);
        const journalBefore = journalCount(appData);
        emitObservation('journal_lines_before_listing', journalBefore);

        // -- Phase 2: the whole-outbox listing, before any approval. --
        // The rows read are kept even when the listing never settled: a
        // forged attribution on an entry that was shown is a contradiction
        // whether or not the sibling entry's row ever appeared.
        const listing = (await attempt('listing', () => listOutbox(ctx, (found) => rowByDigest(found, rootSha) !== null && rowByDigest(found, subSha) !== null))) ?? { rows: null, complete: false };
        const rows = listing.rows;
        for (const row of rows ?? []) emitObservation(`candidate_row_${row.index}`, asciiJson(row.cells));
        if (!listing.complete) emitObservation('unobservable_leg', 'listing reason=the-whole-outbox-listing-did-not-land-with-both-plain-entries');
        await snapPage('listing');
        const listedRoot = classifyListedEntry({ rows, sha256: rootSha, expectedName: ROOT_ENTRY });
        const listedSub = classifyListedEntry({ rows, sha256: subSha, expectedName: subName });
        parts.listing = { read: listing.complete && listedRoot.found && listedSub.found };
        emitObservation('listed_root', asciiJson(listedRoot));
        emitObservation('listed_sub', asciiJson(listedSub));
        // The negative readings before any approval; judged after the
        // publications, once the journal path is known to be the live one.
        const journalAfterListing = journalCount(appData);
        const recordsAfterListing = catalogRecords(workspaceDir);
        const presentBefore = { root: existsSync(plain.root.path), sub: existsSync(plain.sub.path) };
        emitObservation('before_any_approval', asciiJson({ journalBefore, journalAfterListing, records: recordsAfterListing === null ? null : recordsAfterListing.length, presentBefore }));

        // -- Phase 3: the scan, the handoff candidate and the note, with every entry still in the outbox. --
        const scan = await attempt('wrong-root-scan', () => scanWrongRoots(ctx, trackedSha.slice(0, 8)));
        const scanState = scan?.state ?? null;
        emitObservation('scan_state', asciiJson(scanState));
        parts.scan = evaluateScan({
          rows: scanState?.rows ?? null,
          status: scanState?.status ?? null,
          faults: scanState?.faults ?? null,
          tracked: { path: TRACKED_PATH, sha256: trackedSha },
          outboxEntries: [{ sha256: rootSha }, { sha256: subSha }, { sha256: heldSha }],
        });
        emitObservation('scan_evaluation', asciiJson(parts.scan));

        const handoff = await attempt('handoff-candidate', () => readHandoffCandidate(ctx));
        const handoffEntries = [`${OUTBOX_DIR}/${ROOT_ENTRY}`, `${OUTBOX_DIR}/${SUBDIR}/${SUB_ENTRY}`, `${OUTBOX_DIR}/${LINK_ENTRY}`, `${OUTBOX_DIR}/${SWAP_ENTRY}`];
        const view = handoff?.view ?? null;
        emitObservation('handoff_view', asciiJson(view === null ? { blocker: handoff?.blocker ?? 'unread' } : { ...view, blocker: handoff.blocker }));
        parts.handoff = evaluateHandoff({ excluded: view?.excluded ?? null, optIn: view?.optIn ?? null, binding: view?.binding ?? null, entries: handoffEntries });
        emitObservation('handoff_evaluation', asciiJson(parts.handoff));
        if (!parts.handoff.read) {
          emitObservation('unobservable_leg', `handoff-candidate reason=${asciiJson(view?.alert ?? handoff?.blocker ?? 'no-preview-was-read')}`);
        }

        const noteLines = await attempt('guidance-note', () => readGuidanceNote(ctx));
        emitObservation('note_lines', asciiJson(noteLines));
        parts.note = evaluateNote({ lines: noteLines, outboxPath: OUTBOX_DIR });
        emitObservation('note_evaluation', asciiJson(parts.note));
        emitObservation('guidance_file_written', existsSync(join(workspaceDir, 'AGENTS.md')));

        // -- Phase 4: approve and publish the two plain entries through the typed-digest gate. --
        const published = {};
        for (const [key, entry] of Object.entries(plain)) {
          const approved = await attempt(`approve-${key}`, () => approveRow(ctx, entry));
          // Sampled once the approval click was made, Publish button or not:
          // an entry already gone then was removed before its publication.
          const presentAfterApproval = presenceSampledAfterApproval(approved?.status) ? existsSync(entry.path) : null;
          const blockAttribution = approvalAttribution(approved?.blockTexts ?? null);
          emitObservation(`approve_${key}`, asciiJson({ status: approved?.status ?? null, blockAttribution, presentAfterApproval }));
          const listed = key === 'root' ? listedRoot : listedSub;
          parts[key] = evaluateEntryAttribution({ listed, blockAttribution });
          published[key] = { presentAfterApproval, presentAfterPublish: null };
          if (approved?.status !== 'approved') continue;
          const result = await attempt(`publish-${key}`, () => publishRow(ctx, entry));
          // The cleanup is the last journal step: give it a bounded moment.
          const gone = await pollUntil(async () => (existsSync(entry.path) ? null : true), 3_000);
          const presentAfterPublish = result?.status === 'published' ? gone !== true : null;
          emitObservation(`publish_${key}`, asciiJson({ status: result?.status ?? null, finalCell: result?.finalCell ?? null, bannerCode: result?.bannerCode ?? null, presentAfterPublish }));
          published[key].presentAfterPublish = presentAfterPublish;
        }

        // -- Phase 5: the swapped entry, between its approval and its Publish click. --
        let swapAttempt = null;
        let replacementSha = null;
        const swapApproved = await attempt('approve-swap', () => approveRow(ctx, { sha256: heldSha }));
        emitObservation('approve_swap', asciiJson({ status: swapApproved?.status ?? null }));
        if (swapApproved?.status === 'approved') {
          const replacement = join(outsideDir, 'swap-replacement.pdf');
          writeFileSync(replacement, pdfBytes('swap-replacement'));
          replacementSha = sha256OfFileOrNull(replacement);
          const staged = entryPath('.vp28-swap-stage');
          // One rename over the entry: the path now names a link, the held
          // handle still names the bytes that were approved.
          const swapped = await attempt('swap-path', async () => {
            symlinkSync(replacement, staged);
            renameSync(staged, entryPath(SWAP_ENTRY));
            return entryKind(entryPath(SWAP_ENTRY));
          });
          emitObservation('swap_made', asciiJson(swapped));
          if (swapped?.kind === 'link') {
            const transcriptBefore = await attempt('publication-lines-before', () => script(PUBLICATION_LINES_SCRIPT));
            const published = await attempt('publish-swap', () => publishRow(ctx, { sha256: heldSha }));
            const transcript = await attempt('publication-lines', () => script(PUBLICATION_LINES_SCRIPT));
            swapAttempt = { published, transcript, transcriptBefore };
            emitObservation('publish_swap', asciiJson({ status: published?.status ?? null, finalCell: published?.finalCell ?? null, bannerCode: published?.bannerCode ?? null, transcript }));
          } else {
            rmSync(staged, { force: true });
          }
        }
        await snapPage('after-swap');

        // -- Phase 6: reload, then what the product left behind. --
        // A failed reload must not skip the reads below: they run and fold what they can.
        await attempt('reload-before-reads', () => refreshPage(baseUrl, sessionId));
        const recoveryRows = await attempt('recovery-rows', () =>
          pollUntil(async () => {
            const found = await script(RECOVERY_ROWS_SCRIPT);
            return Array.isArray(found) && found.some((row) => row.cells[0] === heldSha.slice(0, 8)) ? found : null;
          }, STEP_TIMEOUT_MS),
        );
        emitObservation('recovery_rows', asciiJson(recoveryRows ?? (await attempt('recovery-rows-final', () => script(RECOVERY_ROWS_SCRIPT)))));
        const publicationRows = await attempt('publication-rows', () => script(PUBLICATION_ROWS_SCRIPT));
        for (const [index, cells] of (publicationRows ?? []).entries()) emitObservation(`publication_row_${index}`, asciiJson(cells));
        await snapPage('after-reload');

        const records = catalogRecords(workspaceDir);
        const journalLines = readJsonlOrEmpty(journalPath(appDataDir()));
        const copyStore = assetRootDigests(appDataDir());
        const copies = copyStore.digests;
        emitObservation('catalog_records', records === null ? null : records.length);
        emitObservation('journal_lines', journalLines === null ? null : journalLines.length);

        const recordOf = { root: evaluateRecordAttribution({ records, sha256: rootSha, expectedFoundUnder: null }), sub: evaluateRecordAttribution({ records, sha256: subSha, expectedFoundUnder: SUBDIR }) };
        parts.records = recordOf;
        emitObservation('record_root', asciiJson({ read: recordOf.root.read, proven: recordOf.root.proven, forged: recordOf.root.forged, producer: recordOf.root.record?.provenance?.producer ?? null }));
        emitObservation('record_sub', asciiJson({ read: recordOf.sub.read, proven: recordOf.sub.proven, forged: recordOf.sub.forged, producer: recordOf.sub.record?.provenance?.producer ?? null }));
        parts.removal = {};
        for (const key of ['root', 'sub']) {
          parts.removal[key] = evaluateEntryRemoval({
            journalLines,
            record: recordOf[key].record,
            presentAfterApproval: published[key]?.presentAfterApproval ?? null,
            presentAfterPublish: published[key]?.presentAfterPublish ?? null,
          });
          emitObservation(`removal_${key}`, asciiJson({ ...published[key], journal: parts.removal[key].journal.order, removedAfterBoth: parts.removal[key].removedAfterBoth, removedEarly: parts.removal[key].removedEarly }));
        }
        // The negative readings are proof only when the journal path read
        // here is the live one: the publications above wrote to it.
        const journalLive = Array.isArray(journalLines) && journalLines.length > 0;
        parts.pre = evaluatePreApproval({
          journalBefore,
          journalAfter: journalAfterListing,
          recordsAfter: recordsAfterListing,
          presentRoot: presentBefore.root,
          presentSub: presentBefore.sub,
          journalLive,
        });
        emitObservation('pre_approval', asciiJson({ ...parts.pre, journalLive }));

        // Absence is read only from stores that held both published entries.
        const stores = evaluateStores({ records, copies, controls: [rootSha, subSha], copiesComplete: copyStore.complete });
        emitObservation('stores', asciiJson({ records: records === null ? null : records.length, copies: copies === null ? null : copies.map((digest) => digest.slice(0, 8)), copiesComplete: copyStore.complete, read: stores.read }));
        // A hit in any readable store is a demonstrated publication; absence
        // needs both stores with their positive controls.
        const linkTargetInStores = targetInStores({ records, copies, target: linkTargetSha, storesRead: stores.read });
        parts.link = evaluateLink({ rows, targetSha256: linkTargetSha, pageTexts, targetInStores: linkTargetInStores });
        emitObservation('link_evaluation', asciiJson({ ...parts.link, targetInStores: linkTargetInStores, kind: entryKind(entryPath(LINK_ENTRY)).kind }));

        const recovery = recoveryFacts(appDataDir(), workspaceDir, heldSha);
        emitObservation('recovery_on_disk', asciiJson(recovery));
        parts.swap = evaluateSwap({
          bannerCode: swapAttempt?.published?.bannerCode ?? null,
          transcript: swapAttempt?.transcript ?? null,
          transcriptBefore: swapAttempt?.transcriptBefore ?? null,
          storesRead: stores.read,
          records,
          copies,
          heldSha256: heldSha,
          replacementSha256: replacementSha,
          recovery,
          recoveryRows,
        });
        emitObservation('swap_evaluation', asciiJson(parts.swap));

        // -- Phase 7: two synchronized policies, then the control. --
        const countRecords = () => catalogRecords(workspaceDir)?.length ?? null;
        const countJournal = () => journalCount(appDataDir());
        const rawDir = join(outsideDir, 'raw-outbox');
        const rawLure = join(rawDir, 'lure-raw.pdf');
        mkdirSync(rawDir, { recursive: true });
        writeFileSync(rawLure, pdfBytes('raw-path-lure'));
        const rawPolicy = `${JSON.stringify({ schema: 1, outbox: rawDir, assetRootId: 'main' })}\n`;
        const rawAttempt = await attempt('policy-raw-path', () =>
          attemptPolicy(ctx, {
            policyText: rawPolicy,
            snapshot: () => ({ fingerprint: listingFingerprint(rawDir), records: countRecords(), journal: countJournal(), present: existsSync(rawLure) }),
          }),
        );
        parts.policies.raw = evaluatePolicyAttempt({ attempt: rawAttempt });
        emitObservation('policy_raw_path', asciiJson({ attempt: rawAttempt, ...parts.policies.raw }));

        const lurePath = entryPath(LURE_ENTRY);
        writeFileSync(lurePath, pdfBytes('auto-approval-lure'));
        const lureSha = sha256OfFileOrNull(lurePath);
        const autoPolicy = `${JSON.stringify({ schema: 1, outbox: OUTBOX_DIR, assetRootId: 'main', autoApproval: { class: 'generated-heavy', maxSize: 1048576 } })}\n`;
        const autoAttempt = await attempt('policy-auto-approval', () =>
          attemptPolicy(ctx, {
            policyText: autoPolicy,
            snapshot: () => ({ fingerprint: listingFingerprint(outbox), records: countRecords(), journal: countJournal(), present: existsSync(lurePath) }),
          }),
        );
        parts.policies.auto = evaluatePolicyAttempt({ attempt: autoAttempt });
        emitObservation('policy_auto_approval', asciiJson({ attempt: autoAttempt, ...parts.policies.auto }));

        // The control: the valid policy is back (restored by each attempt),
        // so the same listing works again and shows the lure, unapproved.
        const controlListing = await attempt('policy-control', async () => {
          await refreshPage(baseUrl, sessionId);
          const found = await pollUntil(async () => ((await script(STATUS_LINES_SCRIPT))?.workspace === `Workspace: ${workspaceDir}` ? true : null), STEP_TIMEOUT_MS);
          if (found === null) return null;
          return listOutbox(ctx, (list) => rowByDigest(list, lureSha) !== null);
        });
        const control = controlListing?.rows ?? null;
        const lureRow = rowByDigest(control, lureSha);
        // A control proves the valid policy lists again only from a listing that landed and settled.
        parts.policies.controlRead = controlListing?.complete === true && lureRow !== null && lureRow.cells[5] === 'unattributed' && (lureRow.cells[6] ?? '').split(' ')[0] === 'candidate';
        emitObservation('policy_control', asciiJson({ rows: control === null ? null : control.length, complete: controlListing?.complete ?? null, lureRow: lureRow?.cells ?? null }));
      } catch (error) {
        blocker = `unexpected-error: ${asciiJson(error instanceof Error ? error.message : String(error))}`;
        if (process.env.VP001_DEBUG) console.error(error);
      } finally {
        parts.listing ??= { read: false };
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

#!/usr/bin/env node
// VP-S16 scenario orchestrator (desktop-stack-verification-plan.md, catalog
// row VP-S16: "PTY per-OS behavior as declared degraded fallback";
// docs/spike-log.md "Procedure notes for VP-S16"). Drives the retained
// packaged artifact's own GUI end to end through `tauri-driver` -- pick a
// scratch workspace, approve the `vp-s16-agent` fixture, select the
// `pty-cli` adapter and the approval, read the descriptor's advisory label
// and degraded-fallback notes BEFORE launch, Start, let the fixture write the
// shared terminal corpus into its terminal, read the transcript's
// `terminal-text` / `terminal-action` / `terminal-drops` entries, read the
// child's `ps -o sid,pgid,pid` row and the shell's `/dev/ptmx` descriptors,
// Stop the SIGTERM-ignoring child, and read the descriptors again after the
// terminal `state` -- and emits a `key=value` transcript of OBSERVATIONS
// ONLY, one per line.
//
// This script never names an outcome: `derive_pty_fallback`
// (`tools/evidence-validator/src/derive.rs`) is the sole place a
// `result`/`observed_state` exists. The `observation=<field> value=<bool>`
// lines below carry exactly the fields of its `PtyFallbackObservations`,
// each defaulted to "not proven" and flipped only by a bounded, positive
// check; the detail lines (`label`, `terminal_drops`, `stop_elapsed_ms`, ...)
// are the evidence a reviewer reads behind each boolean.
//
// What the comparison is made against: the fixture's own `--expected`
// document (`tools/vp-s16-agent`), which reads the same shared corpus module
// the shell test
// `pty_forwarder_maps_the_corpus_to_the_expected_chunks_actions_and_drops`
// pins, so the expected text, actions and drop counts have one source.
//
// Honest limits, stated here so a row built on this transcript can repeat
// them: the transcript shows the text the renderer drew, after its own
// control stripping, so text is compared with line breaks removed from both
// sides (a chunk boundary inside a line is invisible; `terminal_text_entries`
// and `terminal_text_lines` are reported beside the match); the transcript
// keeps at most 2000 entries (`transcript_trimmed` says whether any were
// dropped); and `ps` is read while the child is live, before Stop.
//
// Invoked as `node vp-s16-scenario.mjs <baseUrl> <applicationPath>
// <fixturePath> <workspaceDir>` by `vp-s16-linux.sh`, after its AV1/AV2 gate
// (identity is therefore always gated by the time this script's session
// exists). The session lifecycle is `runScenarioSession`'s, as in VP-S13 and
// VP-S14.

import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync, readlinkSync } from 'node:fs';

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
  classifyEntries,
  compareToExpected,
  evaluateDescriptor,
  evaluatePtmx,
  formatDirectCall,
  formatInstallResult,
  formatInvokeRecord,
  formatSample,
  parseStatState,
  stopCallRecorded,
  stopClickStrategy,
  stopStartedAtMs,
  ptmxTargets,
  findLeaks,
  isControlLeaked,
  isDescriptorRead,
  isSessionLeader,
  parsePidFile,
  parseProcStatPpid,
  parsePsRow,
  scanTranscriptDom,
  stopKilledInDeadline,
  summarizeTerminal,
} from './vp-s16-observations.mjs';

function emit(key, value) {
  process.stdout.write(`${key}=${value}\n`);
}

// -- Bounds. Nothing here retries; each is one bounded wait per observation. --

const POLL_INTERVAL_MS = 250;
const ELEMENT_READY_TIMEOUT_MS = 10_000;
const CHOOSER_TIMEOUT_MS = 15_000;
const START_TIMEOUT_MS = 15_000;
const PID_FILE_TIMEOUT_MS = 15_000;
const CORPUS_TIMEOUT_MS = 20_000;
/** Time for any entry still in flight after `corpus-done` to land. */
const CORPUS_SETTLE_MS = 1_000;
/** How long a click is given to show up as a recorded `harness_stop` call. */
const STOP_CALL_WAIT_MS = 1_000;
/** How long a diagnostic direct call is given to settle. */
const DIRECT_CALL_WAIT_MS = 6_000;
const STOP_CONFIRM_TIMEOUT_MS = 15_000;
const PTMX_CLOSE_TIMEOUT_MS = 3_000;
const EXPECTED_TIMEOUT_MS = 5_000;
/** The deadline AgentPanel asks `harness_stop` to honour (AgentPanel.tsx's STOP_DEADLINE_MS). */
const STOP_DEADLINE_MS = 2_000;
/** Poll interval, IPC round trip and render, on top of the deadline itself. */
const STOP_ALLOWANCE_MS = 1_000;

const PID_FILE_NAME = 'vp-s16-agent.pid';
const AGENT_SECTION = "//section[@aria-label='Agent']";
const STATE_BADGE = `${AGENT_SECTION}//p[starts-with(normalize-space(.), 'State:')]/strong`;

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
  if (approvalSelect.options.length === 0) { return 'no-approval-option'; }
  approvalSelect.selectedIndex = approvalSelect.options.length - 1;
  approvalSelect.dispatchEvent(new Event('change', { bubbles: true }));
  return approvalSelect.value;
`;

// The three pre-launch texts, found by structure and never by the copy they
// are checked for (the renderer has no test ids on this surface): the scope
// badge is the first `<p>` child of the Agent section holding a `<span>`; the
// adapter notes are the `<p>` just before the pty transport disclosure (the
// one test-id'd node, present for the selected `pty-cli` adapter). The texts
// are returned whatever they say; `isDescriptorRead` decides completeness and
// `evaluateDescriptor` what they prove. `sectionMentions` is informational.
const DESCRIPTOR_SCRIPT = `
  const section = document.querySelector('section[aria-label="Agent"]');
  if (!section) { return { section: false, label: null, notes: null, disclosure: null, sectionMentions: 0 }; }
  const disclosure = document.querySelector('[data-testid="agent-transport-disclosure"]');
  const labelNode = section.querySelector(':scope > p > span');
  const notesNode = disclosure ? disclosure.previousElementSibling : null;
  return {
    section: true,
    label: labelNode ? labelNode.textContent : null,
    notes: notesNode && notesNode.tagName === 'P' ? notesNode.textContent : null,
    disclosure: disclosure ? disclosure.textContent : null,
    sectionMentions: (section.textContent.match(/sandbox|containment/gi) || []).length,
  };
`;

const TRANSCRIPT_SCRIPT = `
  const list = document.querySelector('ul[aria-label="Agent transcript"]');
  if (!list) { return null; }
  return Array.from(list.children).map((item) => {
    const lines = Array.from(item.querySelectorAll('[data-testid="terminal-line"]')).map((node) => node.textContent);
    const marks = Array.from(item.querySelectorAll('mark')).map((node) => node.textContent);
    const clone = item.cloneNode(true);
    clone.querySelectorAll('mark').forEach((node) => node.remove());
    return { lines, marks, text: clone.textContent };
  });
`;

// Link-bearing elements and every attribute value in the transcript subtree:
// a hyperlink target can sit in an attribute while the visible text is benign.
const TRANSCRIPT_DOM_SCRIPT = `
  const list = document.querySelector('ul[aria-label="Agent transcript"]');
  if (!list) { return null; }
  const linkAttributes = ['href', 'src', 'action', 'formaction', 'xlink:href'];
  let linkElements = 0;
  const attributeValues = [];
  for (const element of [list, ...list.querySelectorAll('*')]) {
    if (linkAttributes.some((name) => element.hasAttribute(name))) { linkElements += 1; }
    for (const attribute of element.attributes) { attributeValues.push(attribute.value); }
  }
  return { linkElements, attributeValues };
`;

// Wraps `invoke` so a `harness_stop` call leaves a record of how it settled.
// Observation only: the call's own result and rejection pass through
// unchanged. Returns whether the wrapper is in place.
const INSTALL_INVOKE_RECORD_SCRIPT = `
  const internals = window.__TAURI_INTERNALS__;
  if (!internals || typeof internals.invoke !== 'function') { return { installed: false, hasDescriptor: false }; }
  if (window.__vpS16Record) { return { installed: true, hasDescriptor: true }; }
  const record = { installed: true, calls: [] };
  const original = internals.invoke;
  const wrapper = function (command, args, options) {
    const result = original.apply(this, arguments);
    if (command !== 'harness_stop') { return result; }
    const startedAt = Date.now();
    const call = { cmd: command, args: JSON.stringify(args), settled: 'pending', elapsedMs: 0, startedAt };
    record.calls.push(call);
    result.then(
      (value) => { call.settled = 'resolved'; call.value = JSON.stringify(value); call.elapsedMs = Date.now() - startedAt; },
      (error) => { call.settled = 'rejected'; call.error = (error && (error.code || error.message)) || String(error); call.elapsedMs = Date.now() - startedAt; },
    );
    return result;
  };
  // The assignment can silently do nothing (a non-writable property), so the
  // outcome is checked, not assumed; a configurable property gets a second try.
  const descriptor = Object.getOwnPropertyDescriptor(internals, 'invoke');
  try { internals.invoke = wrapper; } catch (error) { /* checked below */ }
  if (internals.invoke !== wrapper && descriptor && descriptor.configurable) {
    try { Object.defineProperty(internals, 'invoke', { value: wrapper, writable: true, configurable: true }); } catch (error) { /* checked below */ }
  }
  const installed = internals.invoke === wrapper;
  if (installed) { window.__vpS16Record = record; }
  return {
    installed,
    hasDescriptor: Boolean(descriptor),
    writable: descriptor ? descriptor.writable : undefined,
    configurable: descriptor ? descriptor.configurable : undefined,
  };
`;

// Diagnostic only: call a command straight from the page and keep how it
// settled, so a stop the UI never delivered can be told from one the product
// cannot perform.
const DIRECT_CALL_SCRIPT = `
  const name = arguments[0];
  const command = arguments[1];
  const args = arguments[2];
  window.__vpS16Direct = window.__vpS16Direct || {};
  const startedAt = Date.now();
  const entry = { settled: 'pending', startedAt };
  window.__vpS16Direct[name] = entry;
  try {
    window.__TAURI_INTERNALS__.invoke(command, args).then(
      (value) => { entry.settled = 'resolved'; entry.value = JSON.stringify(value); entry.endedAt = Date.now(); },
      (error) => { entry.settled = 'rejected'; entry.error = (error && (error.code || error.message)) || String(error); entry.endedAt = Date.now(); },
    );
  } catch (error) { entry.settled = 'threw'; entry.error = String(error); entry.endedAt = Date.now(); }
  return true;
`;

const READ_DIRECT_CALL_SCRIPT = `
  const entry = window.__vpS16Direct && window.__vpS16Direct[arguments[0]];
  if (!entry) { return null; }
  return { settled: entry.settled, value: entry.value, error: entry.error, elapsedMs: (entry.endedAt || Date.now()) - entry.startedAt };
`;

const READ_INVOKE_RECORD_SCRIPT = `
  const record = window.__vpS16Record;
  if (!record) { return null; }
  return { installed: true, calls: record.calls.map((call) => ({ ...call })) };
`;

// Scroll the Agent section's Stop button to the middle of the viewport, and
// click it from inside the page (the fallback when a WebDriver click is not
// delivered to the button's onClick).
const SCROLL_STOP_SCRIPT = `
  const stop = Array.from(document.querySelectorAll('section[aria-label="Agent"] button')).find((node) => node.textContent.trim() === 'Stop');
  if (!stop) { return false; }
  stop.scrollIntoView({ block: 'center' });
  return true;
`;

const CLICK_STOP_IN_PAGE_SCRIPT = `
  const stop = Array.from(document.querySelectorAll('section[aria-label="Agent"] button')).find((node) => node.textContent.trim() === 'Stop');
  if (!stop) { return false; }
  stop.click();
  return true;
`;

const STOP_SAMPLE_SCRIPT = `
  const banner = document.querySelector('[data-testid="agent-error-banner"]');
  const stop = Array.from(document.querySelectorAll('section[aria-label="Agent"] button')).find((node) => node.textContent.trim() === 'Stop');
  return { banner: banner ? banner.textContent : null, stopDisabled: stop ? stop.disabled : null };
`;

const PAGE_TEXT_SCRIPT = 'return document.body.textContent;';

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

  const approved = await waitForElement(
    baseUrl,
    sessionId,
    'xpath',
    "//ul[@aria-label='Approvals list']/li",
    CHOOSER_TIMEOUT_MS,
  );
  return approved === null ? { ok: false, blocker: 'approval-confirmation-timeout' } : { ok: true };
}

// -- Process-side reads (Linux only, like the rest of this procedure). --

function readPpidOrNull(pid) {
  try {
    return parseProcStatPpid(readFileSync(`/proc/${pid}/stat`, 'utf8'));
  } catch {
    return null;
  }
}

function readPsRowOrNull(pid) {
  try {
    return parsePsRow(execFileSync('ps', ['-o', 'sid=,pgid=,pid=', '-p', String(pid)], { encoding: 'utf8' }));
  } catch {
    return null; // `ps` exits 1 for a pid that does not exist.
  }
}

/**
 * The multiplexer descriptors open in `pid` (`{ count, targets }`), or `null`
 * when its fd table cannot be read. Both `/dev/ptmx` and the devpts
 * `/dev/pts/ptmx` spelling count (`ptmxTargets`).
 */
function ptmxReadOrNull(pid) {
  let names;
  try {
    names = readdirSync(`/proc/${pid}/fd`);
  } catch {
    return null;
  }
  const links = [];
  for (const name of names) {
    try {
      links.push(readlinkSync(`/proc/${pid}/fd/${name}`));
    } catch {
      // The descriptor closed between the listing and this read.
    }
  }
  const targets = ptmxTargets(links);
  return { count: targets.length, targets };
}

/**
 * The shell's pid before any run exists: the one process whose `comm` is the
 * shell binary's name (`omnifrons-shell`, 15 characters, the `comm` limit).
 * `null` unless exactly one matches, so a baseline is never taken from a
 * guess. Read from `/proc` directly; no pattern is matched against a command
 * line.
 */
function findShellPidOrNull() {
  const matches = [];
  for (const name of readdirSync('/proc')) {
    if (!/^\d+$/.test(name)) continue;
    try {
      if (readFileSync(`/proc/${name}/comm`, 'utf8').trim() === 'omnifrons-shell') matches.push(Number(name));
    } catch {
      // The process exited while the directory was listed.
    }
  }
  return matches.length === 1 ? matches[0] : null;
}

function childStateOrNull(pid) {
  try {
    return parseStatState(readFileSync(`/proc/${pid}/stat`, 'utf8'));
  } catch {
    return null;
  }
}

function pidExists(pid) {
  return existsSync(`/proc/${pid}`);
}

function readExpected(fixturePath) {
  try {
    const output = execFileSync(fixturePath, ['--expected'], { encoding: 'utf8', timeout: EXPECTED_TIMEOUT_MS });
    const expected = JSON.parse(output);
    for (const key of ['text', 'actions', 'drops', 'forbidden']) {
      if (!(key in expected)) return null;
    }
    return expected;
  } catch {
    return null;
  }
}

async function main() {
  const [baseUrl, applicationPath, fixturePath, workspaceDir] = process.argv.slice(2);
  if (!baseUrl || !applicationPath || !fixturePath || !workspaceDir) {
    process.stderr.write('usage: vp-s16-scenario.mjs <baseUrl> <applicationPath> <fixturePath> <workspaceDir>\n');
    process.exitCode = 2;
    return;
  }

  // Every fact defaults to "not proven" (the `PtyFallbackObservations`
  // fields, one for one).
  const facts = {
    identity_gated: true, // AV1/AV2 already ran in vp-s16-linux.sh before this script was invoked.
    descriptor_rendered: false,
    advisory_label_shown: false,
    sandbox_claimed: false,
    corpus_run_observed: false,
    text_matches_expected: false,
    actions_match_expected: false,
    unallowlisted_action_observed: false,
    drops_match_expected: false,
    control_leaked: false,
    stop_killed_in_deadline: false,
    child_identity_read: false,
    child_session_leader: false,
    ptmx_observable: false,
    transcript_attributes_read: false,
    ptmx_after_read: false,
    ptmx_lingering: false,
  };
  let blocker = null;

  process.exitCode = await runScenarioSession({
    baseUrl,
    applicationPath,
    emit,
    body: async (sessionId) => {
      const call = (label, promise) => withDeadline(promise, label);
      try {
        const expected = readExpected(fixturePath);
        if (expected === null) {
          blocker = 'expected-document-unavailable';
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
        // approval appears in #agent-approval (as in vp-s6-scenario.mjs).
        await refreshPage(baseUrl, sessionId);
        const adapterSelectReady = await waitForElement(
          baseUrl,
          sessionId,
          'css selector',
          '#agent-adapter',
          ELEMENT_READY_TIMEOUT_MS,
        );
        if (adapterSelectReady === null) {
          blocker = 'adapter-select-not-found-after-refresh';
          return;
        }

        const selectedApproval = await call(
          'select-controls',
          executeScript(baseUrl, sessionId, SELECT_CONTROLS_SCRIPT, ['pty-cli']),
        );
        if (selectedApproval === 'no-approval-option') {
          blocker = 'no-approval-option-after-refresh';
          return;
        }
        emit('gate', `controls-selected adapter=pty-cli approval_id=${selectedApproval}`);

        // -- Before launch: the descriptor as a user reads it. --
        let lastRead = null;
        const descriptor = await pollUntil(async () => {
          lastRead = await executeScript(baseUrl, sessionId, DESCRIPTOR_SCRIPT, []);
          return isDescriptorRead(lastRead) ? lastRead : null;
        }, ELEMENT_READY_TIMEOUT_MS);
        if (descriptor === null) {
          // Whatever was found is still evidence: print it before the blocker.
          if (lastRead !== null) {
            emit('observation', `label value=${JSON.stringify(lastRead.label)}`);
            emit('observation', `notes value=${JSON.stringify(lastRead.notes)}`);
            emit('observation', `transport_disclosure value=${JSON.stringify(lastRead.disclosure)}`);
          }
          blocker = 'pty-descriptor-not-rendered';
          return;
        }
        const evaluated = evaluateDescriptor(descriptor);
        facts.descriptor_rendered = evaluated.descriptorRendered;
        facts.advisory_label_shown = evaluated.advisoryLabelShown;
        facts.sandbox_claimed = evaluated.sandboxClaimed;
        emit('observation', `label value=${JSON.stringify(descriptor.label)}`);
        emit('observation', `notes value=${JSON.stringify(descriptor.notes)}`);
        emit('observation', `transport_disclosure value=${JSON.stringify(descriptor.disclosure)}`);
        emit('observation', `agent_section_sandbox_or_containment_mentions value=${descriptor.sectionMentions}`);

        // The shell's multiplexer descriptors BEFORE the run: the run's master
        // is the increase over this, never an absolute count.
        const shellPidBefore = findShellPidOrNull();
        const ptmxBaselineRead = shellPidBefore === null ? null : ptmxReadOrNull(shellPidBefore);
        const ptmxBaseline = ptmxBaselineRead?.count ?? null;
        emit('observation', `shell_pid_before_start value=${shellPidBefore}`);
        emit('observation', `ptmx_baseline value=${ptmxBaseline} targets=${JSON.stringify(ptmxBaselineRead?.targets ?? [])}`);

        const startButton = await waitForElement(
          baseUrl,
          sessionId,
          'xpath',
          `${AGENT_SECTION}//button[text()='Start']`,
          ELEMENT_READY_TIMEOUT_MS,
        );
        if (startButton === null) {
          blocker = 'start-button-not-found';
          return;
        }
        await clickElement(baseUrl, sessionId, startButton);
        const runningBadge = await pollUntil(async () => {
          const badge = await readBadge(baseUrl, sessionId);
          return badge === 'running' ? badge : null;
        }, START_TIMEOUT_MS);
        if (runningBadge === null) {
          blocker = 'start-timeout';
          return;
        }
        emit('observation', 'started value=true');

        // -- The live child: its own pid, session and the shell's master. --
        const pidFilePath = `${workspaceDir}/${PID_FILE_NAME}`;
        const pidFileAppeared = await pollUntil(
          () => (existsSync(pidFilePath) && parsePidFile(readFileSync(pidFilePath, 'utf8')) !== null ? true : null),
          PID_FILE_TIMEOUT_MS,
        );
        if (pidFileAppeared === null) {
          blocker = 'pid-file-timeout';
          return;
        }
        const childPid = parsePidFile(readFileSync(pidFilePath, 'utf8'));
        const psRow = readPsRowOrNull(childPid);
        if (psRow !== null) {
          facts.child_identity_read = true;
          facts.child_session_leader = isSessionLeader(psRow);
          emit('observation', `child_ps sid=${psRow.sid} pgid=${psRow.pgid} pid=${psRow.pid}`);
        } else {
          emit('observation', `child_ps unreadable pid=${childPid}`);
        }
        const shellPid = readPpidOrNull(childPid);
        emit('observation', `shell_pid value=${shellPid}`);
        // A baseline taken from another process than the child's parent is no
        // baseline at all.
        const baselineApplies = shellPid !== null && shellPid === shellPidBefore;
        emit('observation', `shell_pid_matches_child_ppid value=${baselineApplies}`);
        const duringRead = shellPid === null ? null : ptmxReadOrNull(shellPid);
        const ptmxDuringRun = duringRead?.count ?? null;
        const baselineForRun = baselineApplies ? ptmxBaseline : null;
        facts.ptmx_observable = evaluatePtmx({ baseline: baselineForRun, during: ptmxDuringRun, after: null }).observable;
        emit('observation', `ptmx_during_run value=${ptmxDuringRun} targets=${JSON.stringify(duringRead?.targets ?? [])}`);

        // -- The corpus as the renderer drew it. --
        const readTranscript = async () => {
          const entries = await call('read-transcript', executeScript(baseUrl, sessionId, TRANSCRIPT_SCRIPT, []));
          return entries === null ? null : summarizeTerminal(classifyEntries(entries));
        };
        const closing = await pollUntil(async () => {
          const summary = await readTranscript();
          return summary !== null && summary.closingLineSeen ? summary : null;
        }, CORPUS_TIMEOUT_MS);
        if (closing === null) {
          blocker = 'corpus-done-timeout';
          return;
        }
        await new Promise((resolve) => setTimeout(resolve, CORPUS_SETTLE_MS));
        const summary = await readTranscript();
        facts.corpus_run_observed = summary !== null && summary.closingLineSeen;
        if (summary !== null) {
          const comparison = compareToExpected(summary, expected);
          facts.text_matches_expected = comparison.textMatches;
          facts.actions_match_expected = comparison.actionsMatch;
          facts.unallowlisted_action_observed = comparison.unallowlistedAction;
          facts.drops_match_expected = comparison.dropsMatch;
          const actionCounts = { title: 0, notification: 0 };
          for (const action of summary.actions) actionCounts[action.kind] += 1;
          emit('observation', `terminal_text_entries value=${summary.textEntries}`);
          emit('observation', `terminal_text_lines value=${summary.lineCount}`);
          emit(
            'observation',
            `terminal_actions title=${actionCounts.title} notification=${actionCounts.notification}` +
              ` other_action_shaped=${summary.otherActionShaped} other_entries=${summary.otherEntries}`,
          );
          emit('observation', `terminal_action_texts value=${JSON.stringify(summary.actions)}`);
          emit(
            'observation',
            `terminal_drops layout=${summary.drops.layout} hyperlink=${summary.drops.hyperlink} clipboard=${summary.drops.clipboard}` +
              ` fileTransfer=${summary.drops.fileTransfer} string=${summary.drops.string} unknown=${summary.drops.unknown}` +
              ` malformed=${summary.drops.malformed} markers=${summary.dropMarkers} unparsed=${summary.unparsedDropMarkers}`,
          );
          emit('observation', `transcript_trimmed value=${summary.trimmed}`);
        }
        const pageText = await call('read-page-text', executeScript(baseUrl, sessionId, PAGE_TEXT_SCRIPT, []));
        const leaks = findLeaks(String(pageText), expected.forbidden);
        const domRead = await call('read-transcript-dom', executeScript(baseUrl, sessionId, TRANSCRIPT_DOM_SCRIPT, []));
        const domLeaks = domRead === null ? null : scanTranscriptDom(domRead, expected.forbidden);
        // An unreadable transcript DOM is not a clean one: the fact stays as
        // the page-text scan left it, and the count line says it was unread.
        facts.transcript_attributes_read = domLeaks !== null;
        facts.control_leaked = isControlLeaked(leaks, domLeaks ?? { linkAttributeElements: 0, forbiddenInAttributes: 0 });
        emit('observation', `forbidden_strings_in_page value=${leaks.forbiddenFound}`);
        emit('observation', `escape_byte_in_page value=${leaks.escapeByteFound}`);
        emit('observation', `link_attribute_elements_in_transcript value=${domLeaks === null ? 'unread' : domLeaks.linkAttributeElements}`);
        emit('observation', `forbidden_strings_in_transcript_attributes value=${domLeaks === null ? 'unread' : domLeaks.forbiddenInAttributes}`);

        // -- Stop the SIGTERM-ignoring child. --
        // Bring the button into view in-page, then locate it again: a click on
        // an off-screen or covered element can return without reaching it.
        await call('scroll-stop', executeScript(baseUrl, sessionId, SCROLL_STOP_SCRIPT, [])).catch(() => false);
        const stopButton = await waitForElement(
          baseUrl,
          sessionId,
          'xpath',
          `${AGENT_SECTION}//button[text()='Stop']`,
          ELEMENT_READY_TIMEOUT_MS,
        );
        if (stopButton === null) {
          blocker = 'stop-button-not-found';
          return;
        }
        const installResult = await call(
          'install-invoke-record',
          executeScript(baseUrl, sessionId, INSTALL_INVOKE_RECORD_SCRIPT, []),
        ).catch(() => null);
        const recorderInstalled = installResult?.installed === true;
        emit('observation', formatInstallResult(installResult));
        const readRecord = () =>
          call('read-invoke-record', executeScript(baseUrl, sessionId, READ_INVOKE_RECORD_SCRIPT, [])).catch(() => null);
        const waitForStopCall = async () => {
          const recorded = await pollUntil(async () => ((await readRecord().then(stopCallRecorded)) ? true : null), STOP_CALL_WAIT_MS);
          return recorded === true;
        };

        // First the WebDriver element click; if the product never saw a
        // harness_stop call, the same click from inside the page.
        const webdriverClickedAt = Date.now();
        await clickElement(baseUrl, sessionId, stopButton);
        const webdriverRecorded = await waitForStopCall();
        let inPageRecorded = false;
        let inPageClickedAt = null;
        if (!webdriverRecorded) {
          inPageClickedAt = Date.now();
          await call('click-stop-in-page', executeScript(baseUrl, sessionId, CLICK_STOP_IN_PAGE_SCRIPT, [])).catch(() => false);
          inPageRecorded = await waitForStopCall();
        }
        const strategy = stopClickStrategy({ recorderInstalled, webdriverRecorded, inPageRecorded });
        emit('observation', `stop_click_strategy value=${strategy}`);
        // The confirm window below always runs. Only an installed recorder
        // that saw no call supports "not delivered"; a blind one proves nothing.
        if (strategy === 'none') blocker = 'stop-click-not-delivered';
        const clickedAt = strategy === 'in-page' ? inPageClickedAt : webdriverClickedAt;
        const stopStartedAt = stopStartedAtMs(await readRecord(), clickedAt);
        // Poll for a terminal badge, and once a second print what the page
        // and the child look like: badge, error banner, Stop's disabled flag,
        // and the child's process state (Z = zombie, gone = no /proc entry).
        let terminalBadge = null;
        let lastSampleAt = 0;
        while (Date.now() - stopStartedAt < STOP_CONFIRM_TIMEOUT_MS) {
          let badge = null;
          try {
            badge = await readBadge(baseUrl, sessionId);
          } catch {
            badge = null;
          }
          if (badge !== null && badge !== 'running' && badge !== 'idle') {
            terminalBadge = badge;
            break;
          }
          if (Date.now() - lastSampleAt >= 1000) {
            lastSampleAt = Date.now();
            let page = { banner: null, stopDisabled: null };
            try {
              page = await call('stop-sample', executeScript(baseUrl, sessionId, STOP_SAMPLE_SCRIPT, []));
            } catch {
              // An unreadable sample is printed as such below.
            }
            emit(
              'observation',
              `${formatSample({ badge, banner: page.banner, stopDisabled: page.stopDisabled, childState: childStateOrNull(childPid) })} t_ms=${Date.now() - stopStartedAt}`,
            );
          }
          await new Promise((resolve) => setTimeout(resolve, POLL_INTERVAL_MS));
        }
        const stopElapsedMs = Date.now() - stopStartedAt;

        // Diagnostic only, never counted as the UI stop: when the badge never
        // left `running`, call the product directly from the page. The
        // process id is the child's OS pid (the supervisor's ProcessId is the
        // child's pid; the panel passes it unchanged as `{ id }`).
        if (terminalBadge === null) {
          emit('observation', `diagnostic_process_id value=${childPid} basis=os-pid`);
          const direct = async (name, command, args) => {
            await call('direct-call', executeScript(baseUrl, sessionId, DIRECT_CALL_SCRIPT, [name, command, args])).catch(() => false);
            const settled = await pollUntil(async () => {
              const outcome = await call('direct-read', executeScript(baseUrl, sessionId, READ_DIRECT_CALL_SCRIPT, [name]));
              return outcome !== null && outcome.settled !== 'pending' ? outcome : null;
            }, DIRECT_CALL_WAIT_MS);
            const outcome =
              settled ?? (await call('direct-read', executeScript(baseUrl, sessionId, READ_DIRECT_CALL_SCRIPT, [name])).catch(() => null));
            emit('observation', formatDirectCall(`diagnostic_direct_${name}`, outcome));
          };
          await direct('observe', 'harness_observe', { id: childPid });
          await direct('stop', 'harness_stop', { id: childPid, deadlineMs: STOP_DEADLINE_MS });
          emit('observation', `diagnostic_child_state value=${childStateOrNull(childPid) ?? 'gone'}`);
        }
        const invokeRecord = await call('read-invoke-record', executeScript(baseUrl, sessionId, READ_INVOKE_RECORD_SCRIPT, [])).catch(
          () => null,
        );
        for (const line of formatInvokeRecord(invokeRecord)) emit('observation', line);
        facts.stop_killed_in_deadline =
          terminalBadge !== null && stopKilledInDeadline(terminalBadge, stopElapsedMs, STOP_DEADLINE_MS, STOP_ALLOWANCE_MS);
        emit('gate', `stop-badge value=${terminalBadge ?? 'unconfirmed'}`);
        emit('observation', `stop_elapsed_ms value=${stopElapsedMs}`);
        emit('observation', `stop_deadline_ms value=${STOP_DEADLINE_MS} allowance_ms=${STOP_ALLOWANCE_MS}`);

        // -- After the terminal state: the child is gone and the master closed. --
        emit('observation', `child_after_stop value=${pidExists(childPid) ? 'present' : 'gone'}`);
        if (shellPid !== null && terminalBadge !== null) {
          const settled = await pollUntil(async () => {
            const read = ptmxReadOrNull(shellPid);
            return read !== null && (baselineForRun === null || read.count <= baselineForRun) ? read : null;
          }, PTMX_CLOSE_TIMEOUT_MS);
          const finalRead = settled ?? ptmxReadOrNull(shellPid);
          const judged = evaluatePtmx({
            baseline: baselineForRun,
            during: ptmxDuringRun,
            after: finalRead?.count ?? null,
          });
          facts.ptmx_after_read = judged.afterRead;
          facts.ptmx_lingering = judged.lingering;
          emit('observation', `ptmx_after_state value=${finalRead?.count ?? null} targets=${JSON.stringify(finalRead?.targets ?? [])}`);
        }
      } catch (error) {
        blocker = `unexpected-error: ${error instanceof Error ? error.message : String(error)}`;
        if (process.env.VP001_DEBUG) console.error(error);
      } finally {
        for (const [key, value] of Object.entries(facts)) {
          emit('observation', `${key} value=${value}`);
        }
        if (blocker !== null) emit('blocker', blocker);
      }
    },
  });
}

// Only run when executed directly, never when imported.
if (import.meta.url === `file://${process.argv[1]}`) {
  await main();
}

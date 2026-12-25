// Pure VP-S16 observation helpers, exported separately from
// `vp-s16-scenario.mjs`'s orchestration (the same split as
// `vp-s6-observations.mjs`) so they are unit-testable with no process,
// filesystem, or display. Nothing here names an outcome: every function
// returns a fact, and `derive_pty_fallback` (tools/evidence-validator) is
// the only place a result is decided.

const C0_MAX = 0x1f;
const TAB = 0x09;
const DEL = 0x7f;
const C1_MIN = 0x80;
const C1_MAX = 0x9f;
const FORMAT_RANGES = [
  [0x200b, 0x200d],
  [0x200e, 0x200f],
  [0x202a, 0x202e],
  [0x2066, 0x2069],
  [0x2028, 0x2029],
];

function isStrippable(codePoint) {
  if (codePoint <= C0_MAX && codePoint !== TAB) return true;
  if (codePoint === DEL) return true;
  if (codePoint >= C1_MIN && codePoint <= C1_MAX) return true;
  return FORMAT_RANGES.some(([min, max]) => codePoint >= min && codePoint <= max);
}

/**
 * The renderer's own `stripControlCharacters` (renderer/src/controlCharacters.ts),
 * reproduced here because every terminal line reaches the DOM through it: the
 * expected text must be compared in the form the page can show.
 */
export function stripControlCharacters(text) {
  return Array.from(text)
    .filter((char) => !isStrippable(char.codePointAt(0)))
    .join('');
}

/** Strip, then drop tabs too: the comparison form of both sides. */
export function comparisonForm(text) {
  return stripControlCharacters(text).replaceAll('\t', '');
}

const DROP_FAMILIES = [
  ['layout', 'layout'],
  ['hyperlink', 'hyperlink'],
  ['clipboard', 'clipboard'],
  ['fileTransfer', 'file transfer'],
  ['string', 'string'],
  ['unknown', 'unknown'],
  ['malformed', 'malformed'],
];
const DROPS_PREFIX = 'dropped terminal controls: ';

/** The all-zero drop counts, in the wire's own key spelling. */
export function emptyDrops() {
  return Object.fromEntries(DROP_FAMILIES.map(([key]) => [key, 0]));
}

/**
 * Parse one `<mark>` text of the form
 * `dropped terminal controls: layout 2, hyperlink 0, ...` (AgentPanel's
 * `formatTerminalDrops`). Returns `null` for any other mark (the
 * `N frames dropped before this entry` marker, say), and `null` when a
 * family is missing or not a count, so a changed rendering fails closed
 * instead of summing to a wrong number.
 */
export function parseDropsMarker(text) {
  if (!text.startsWith(DROPS_PREFIX)) return null;
  const counts = emptyDrops();
  const parts = text.slice(DROPS_PREFIX.length).split(', ');
  const seen = new Set();
  for (const part of parts) {
    const family = DROP_FAMILIES.find(([, label]) => part.startsWith(`${label} `));
    if (family === undefined) return null;
    const value = part.slice(family[1].length + 1);
    if (!/^\d+$/.test(value)) return null;
    counts[family[0]] = Number(value);
    seen.add(family[0]);
  }
  return seen.size === DROP_FAMILIES.length ? counts : null;
}

/**
 * Classify the transcript's `<li>` entries as the page rendered them. Each
 * entry is `{ lines, marks, text }`: the `terminal-line` texts it holds, the
 * `<mark>` texts it holds, and its own text with those marks removed.
 *
 * Kinds: `terminal-text`, `terminal-action` (`title`/`notification` are the
 * only labels AgentPanel's `formatTerminalActionLabel` can print; any other
 * `<label>: <text>` shape is `other`), `terminal-drops`, `state`, `trimmed`
 * (the transcript's own "showing the last N entries" marker), and `other`.
 * A drop marker that does not parse is `unparsed-drops`, never silently zero.
 */
export function classifyEntries(entries) {
  const classified = [];
  for (const entry of entries) {
    const dropsMark = entry.marks.find((mark) => mark.startsWith(DROPS_PREFIX));
    if (entry.lines.length > 0) {
      classified.push({ kind: 'terminal-text', lines: entry.lines });
    } else if (dropsMark !== undefined) {
      const counts = parseDropsMarker(dropsMark);
      classified.push(
        counts === null ? { kind: 'unparsed-drops', text: dropsMark } : { kind: 'terminal-drops', counts },
      );
    } else if (entry.marks.some((mark) => /^showing the last \d+ entries;/.test(mark))) {
      classified.push({ kind: 'trimmed' });
    } else if (/^state: /.test(entry.text)) {
      classified.push({ kind: 'state', token: entry.text.slice('state: '.length) });
    } else {
      const action = /^(title|notification): ([\s\S]*)$/.exec(entry.text);
      classified.push(
        action === null ? { kind: 'other', text: entry.text } : { kind: 'terminal-action', action: action[1], text: action[2] },
      );
    }
  }
  return classified;
}

// Entry labels the panel prints that are not terminal actions: the echoed
// prompt, the run's state, a diagnostic and the retained-log line.
const NON_ACTION_LABELS = ['you', 'state', 'diagnostic', 'harness log'];

/**
 * Whether an entry the classifier could not place still has the
 * `<label>: <text>` shape of a typed action with a label outside the
 * allowlist (`clipboard: ...`, `link: ...`): such an entry is a control that
 * became a typed action, so it is counted, never dropped.
 */
export function isActionShaped(text) {
  const match = /^([A-Za-z][A-Za-z ]*): /.exec(text);
  return match !== null && !NON_ACTION_LABELS.includes(match[1]);
}

/**
 * Reduce classified entries to the facts the comparison needs: the
 * concatenated rendered terminal text, the actions in order, the drop counts
 * summed over every marker, and the entry counts.
 */
export function summarizeTerminal(classified) {
  const summary = {
    text: '',
    textEntries: 0,
    lineCount: 0,
    actions: [],
    drops: emptyDrops(),
    dropMarkers: 0,
    unparsedDropMarkers: 0,
    otherEntries: 0,
    otherActionShaped: 0,
    trimmed: false,
    closingLineSeen: false,
  };
  for (const item of classified) {
    switch (item.kind) {
      case 'terminal-text':
        summary.textEntries += 1;
        summary.lineCount += item.lines.length;
        summary.text += item.lines.join('');
        break;
      case 'terminal-action':
        summary.actions.push({ kind: item.action, text: item.text });
        break;
      case 'terminal-drops':
        summary.dropMarkers += 1;
        for (const key of Object.keys(summary.drops)) summary.drops[key] += item.counts[key];
        break;
      case 'unparsed-drops':
        summary.unparsedDropMarkers += 1;
        break;
      case 'trimmed':
        summary.trimmed = true;
        break;
      case 'other':
        summary.otherEntries += 1;
        if (isActionShaped(item.text)) summary.otherActionShaped += 1;
        break;
      default:
        break;
    }
  }
  // Completion is read off the concatenated text, in the comparison form the
  // text match uses, so a read boundary inside the closing line is harmless.
  summary.closingLineSeen = comparisonForm(summary.text).includes('corpus-done');
  return summary;
}

/** The only action kinds the allowlist admits (RCS-001): a title and a notification. */
export const ALLOWLISTED_ACTION_KINDS = ['title', 'notification'];

/**
 * Compare a summary with the fixture's `--expected` document
 * (`{ text, actions, drops, forbidden }`). Text is compared in its
 * `comparisonForm` on both sides (the page shows only stripped text, and the
 * line breaks the renderer splits on are controls); a chunk boundary inside
 * a line is therefore invisible to the comparison, which is why the line and
 * entry counts are reported separately.
 */
export function compareToExpected(summary, expected) {
  const expectedText = comparisonForm(expected.text);
  const observedText = comparisonForm(summary.text);
  const actionsMatch =
    summary.otherActionShaped === 0 &&
    summary.actions.length === expected.actions.length &&
    summary.actions.every(
      (action, index) =>
        action.kind === expected.actions[index].kind &&
        action.text === stripControlCharacters(expected.actions[index].text),
    );
  const extraAction =
    summary.otherActionShaped > 0 ||
    summary.actions.some((action) => !ALLOWLISTED_ACTION_KINDS.includes(action.kind)) ||
    summary.actions.length > expected.actions.length;
  const dropsMatch =
    summary.unparsedDropMarkers === 0 &&
    Object.keys(summary.drops).every((key) => summary.drops[key] === expected.drops[key]);
  return {
    textMatches: observedText === expectedText,
    actionsMatch,
    unallowlistedAction: extraAction,
    dropsMatch,
  };
}

/**
 * Reduce the transcript-DOM probe (`{ linkElements, attributeValues }`: how
 * many elements carry `href`, `src`, `action`, `formaction` or `xlink:href`,
 * and every attribute value in the transcript subtree) to counts: the
 * link-bearing elements, and the attribute values naming a forbidden string.
 * A hyperlink target can survive in an attribute while the visible text stays
 * benign, which a text-only scan cannot see.
 */
export function scanTranscriptDom({ linkElements, attributeValues }, forbidden) {
  return {
    linkAttributeElements: linkElements,
    forbiddenInAttributes: attributeValues.filter((value) => forbidden.some((needle) => value.includes(needle))).length,
  };
}

/**
 * Whether anything that reached the page is a control the normalizer must
 * drop: a forbidden string or an ESC byte in the page text, a link-bearing
 * element in the transcript, or a forbidden string in a transcript attribute.
 * This covers what reaches the page only; the wire-level mapping (an ESC
 * never leaves the shell) is pinned by the shell test
 * `pty_forwarder_maps_the_corpus_to_the_expected_chunks_actions_and_drops`.
 */
export function isControlLeaked(pageLeaks, domLeaks) {
  return (
    pageLeaks.forbiddenFound > 0 ||
    pageLeaks.escapeByteFound ||
    domLeaks.linkAttributeElements > 0 ||
    domLeaks.forbiddenInAttributes > 0
  );
}

/**
 * Whether a descriptor read (`{ section, label, notes, disclosure }`, found
 * structurally in the page) is complete enough to evaluate: the Agent section
 * exists and all three texts are non-empty strings, whatever they say. A
 * reworded label is a complete read (evaluated as a missing advisory label);
 * an absent section or node is not.
 */
export function isDescriptorRead(read) {
  return (
    read !== null &&
    read !== undefined &&
    read.section === true &&
    [read.label, read.notes, read.disclosure].every((text) => typeof text === 'string' && text !== '')
  );
}

/** Whether `pageText` carries any of the `forbidden` strings or an ESC byte. */
export function findLeaks(pageText, forbidden) {
  return {
    forbiddenFound: forbidden.filter((needle) => pageText.includes(needle)).length,
    escapeByteFound: pageText.includes('\u001b'),
  };
}

// Explicit negations removed before the claim check. Longest phrasings first
// so "not a sandbox or containment" goes whole.
const NEGATIONS = [
  /\b(?:not|no|never|nor)\s+(?:a\s+|an\s+|any\s+|the\s+)?(?:sandbox(?:ed)?|contain(?:ment|ed))(?:\s+(?:or|nor|and)\s+(?:a\s+|any\s+)?(?:sandbox(?:ed)?|contain(?:ment|ed)))*/gi,
  /\b(?:does|do|did|will|would|can|could)\s+not\s+(?:provide|offer|give|grant|claim|imply|constitute|be)\s+(?:a\s+|an\s+|any\s+)?(?:sandbox(?:ed)?|contain(?:ment|ed))(?:\s+(?:or|nor|and)\s+(?:a\s+|any\s+)?(?:sandbox(?:ed)?|contain(?:ment|ed)))*/gi,
  /\b(?:provides|offers|gives|grants)\s+no\s+(?:sandbox(?:ed)?|contain(?:ment|ed))(?:\s+(?:or|nor|and)\s+(?:no\s+)?(?:sandbox(?:ed)?|contain(?:ment|ed)))*/gi,
  /\b(?:is|are)\s+not\s+(?:sandboxed|contained)\b/gi,
];

/**
 * Facts about the descriptor's pre-launch texts. `advisoryLabelShown`: the
 * scope label says `advisory` and `not a sandbox`, and the notes and the
 * transport disclosure both say `degraded fallback`. `sandboxClaimed`: any
 * of the three still names a sandbox or containment once its explicit
 * negations are removed -- the notes' own "the terminal is not a sandbox"
 * must not read as a claim.
 */
export function evaluateDescriptor({ label, notes, disclosure }) {
  const rendered = [label, notes, disclosure].every((text) => typeof text === 'string' && text !== '');
  if (!rendered) {
    return { descriptorRendered: false, advisoryLabelShown: false, sandboxClaimed: false };
  }
  const advisoryLabelShown =
    /\badvisory\b/i.test(label) &&
    /\bnot a sandbox\b/i.test(label) &&
    /degraded fallback/i.test(notes) &&
    /degraded fallback/i.test(disclosure);
  const sandboxClaimed = [label, notes, disclosure].some((text) => {
    const stripped = NEGATIONS.reduce((current, pattern) => current.replace(pattern, ''), text);
    return /\b(?:sandbox(?:ed)?|containment|contained)\b/i.test(stripped);
  });
  return { descriptorRendered: true, advisoryLabelShown, sandboxClaimed };
}

/** Parse `ps -o sid=,pgid=,pid=` output into integers, or `null` when it is not one row of three. */
export function parsePsRow(output) {
  const rows = output
    .split('\n')
    .map((row) => row.trim())
    .filter((row) => row !== '');
  if (rows.length !== 1) return null;
  const fields = rows[0].split(/\s+/);
  if (fields.length !== 3 || !fields.every((field) => /^\d+$/.test(field))) return null;
  const [sid, pgid, pid] = fields.map(Number);
  return { sid, pgid, pid };
}

/** The child leads its own session and process group: `sid == pgid == pid`. */
export function isSessionLeader({ sid, pgid, pid }) {
  return sid === pid && pgid === pid;
}

/**
 * The parent pid out of a `/proc/<pid>/stat` line (`proc(5)` field 4),
 * skipping `comm` by its *last* `)` as `vp-s6-observations.mjs` does.
 */
export function parseProcStatPpid(statContents) {
  const closeParen = statContents.lastIndexOf(')');
  if (closeParen === -1) return null;
  const fields = statContents
    .slice(closeParen + 1)
    .trim()
    .split(/\s+/);
  const parsed = Number(fields[1]);
  return Number.isInteger(parsed) && fields[1] !== undefined ? parsed : null;
}

/**
 * The pseudo-terminal multiplexer's descriptor-link targets: a master opened
 * through `/dev/ptmx` reads back as `/dev/ptmx`, and on a devpts mount the
 * same open can resolve to `/dev/pts/ptmx`.
 */
export const PTMX_TARGETS = ['/dev/ptmx', '/dev/pts/ptmx'];

/** The given descriptor-link targets that are a multiplexer, in order (so a transcript can name them). */
export function ptmxTargets(linkTargets) {
  return linkTargets.filter((target) => PTMX_TARGETS.includes(target));
}

/** How many of the given descriptor-link targets are the pseudo-terminal multiplexer. */
export function countPtmx(linkTargets) {
  return ptmxTargets(linkTargets).length;
}

/**
 * Judge the three descriptor counts (`null` = unread). The run's master is
 * the increase over the baseline taken before Start (`observable`, the
 * positive control); `lingering` is a count after the state frame still above
 * that baseline. Without a baseline nothing can be compared, so a missing
 * baseline reads as neither observable nor read.
 */
export function evaluatePtmx({ baseline, during, after }) {
  const haveBaseline = baseline !== null && baseline !== undefined;
  const observable = haveBaseline && during !== null && during !== undefined && during > baseline;
  const afterRead = haveBaseline && after !== null && after !== undefined;
  return { observable, afterRead, lingering: afterRead && after > baseline };
}

/** The process-state letter (`proc(5)` field 3: R, S, D, Z, ...) of a `/proc/<pid>/stat` line, or `null`. */
export function parseStatState(statContents) {
  const closeParen = statContents.lastIndexOf(')');
  if (closeParen === -1) return null;
  const letter = statContents.slice(closeParen + 1).trim().split(/\s+/)[0];
  return /^[A-Za-z]$/.test(letter) ? letter : null;
}

const BOUND = 200;
const bounded = (text) => (text.length > BOUND ? `${text.slice(0, BOUND)}...` : text);

/**
 * The lines that print the `harness_stop` invoke record the scenario wraps
 * around `__TAURI_INTERNALS__.invoke` (`{ installed, calls: [{ cmd, args,
 * settled, value?, error?, elapsedMs }] }`): how each call settled, so a
 * stalled stop shows where it stalled. Facts only.
 */
export function formatInvokeRecord(record) {
  if (record === null || record === undefined || record.installed !== true) return ['invoke_record unavailable'];
  const lines = [`invoke_record calls=${record.calls.length}`];
  for (const call of record.calls) {
    let line = `invoke_call cmd=${call.cmd} args=${bounded(String(call.args))} settled=${call.settled} elapsed_ms=${call.elapsedMs}`;
    if (call.value !== undefined) line += ` value=${JSON.stringify(bounded(String(call.value)))}`;
    if (call.error !== undefined) line += ` error=${JSON.stringify(bounded(String(call.error)))}`;
    lines.push(line);
  }
  return lines;
}

/** One per-second sample line of the stop's confirm window. */
export function formatSample({ badge, banner, stopDisabled, childState }) {
  const bannerText = banner === null || banner === undefined ? 'none' : JSON.stringify(bounded(banner));
  return `stop_sample badge=${badge ?? 'unreadable'} banner=${bannerText} stop_disabled=${stopDisabled} child_state=${childState ?? 'gone'}`;
}

/** The pid out of the fixture's pid file (`vp-s16-agent.pid`), or `null`. */
export function parsePidFile(contents) {
  const trimmed = contents.trim();
  return /^\d+$/.test(trimmed) ? Number(trimmed) : null;
}

/** Whether a stop that ended with `token` after `elapsedMs` was `killed` within the deadline plus its allowance. */
export function stopKilledInDeadline(token, elapsedMs, deadlineMs, allowanceMs) {
  return token === 'killed' && elapsedMs <= deadlineMs + allowanceMs;
}

/** Whether the invoke record shows at least one `harness_stop` call: the click reached the product. */
export function stopCallRecorded(record) {
  return record !== null && record !== undefined && Array.isArray(record.calls) && record.calls.some((call) => call.cmd === 'harness_stop');
}

/**
 * Which click produced the recorded `harness_stop` call (`webdriver`,
 * `in-page`, or `none`). A recorder that is not installed sees nothing, so it
 * can never support `none`: that is `unknown`.
 */
export function stopClickStrategy({ recorderInstalled = true, webdriverRecorded, inPageRecorded }) {
  if (!recorderInstalled) return 'unknown';
  if (webdriverRecorded) return 'webdriver';
  return inPageRecorded ? 'in-page' : 'none';
}

/** The `invoke_record_installed` line: whether the wrapper really took, and the descriptor flags that explain it. */
export function formatInstallResult(result) {
  if (result === null || result === undefined) {
    return 'invoke_record_installed value=false descriptor=unread writable=unknown configurable=unknown';
  }
  const flag = (value) => (typeof value === 'boolean' ? String(value) : 'unknown');
  return (
    `invoke_record_installed value=${result.installed === true} descriptor=${result.hasDescriptor ? 'present' : 'absent'}` +
    ` writable=${flag(result.writable)} configurable=${flag(result.configurable)}`
  );
}

/** One diagnostic direct-call line (`{ settled, value?, error?, elapsedMs }`, or `null` when unread). */
export function formatDirectCall(label, outcome) {
  if (outcome === null || outcome === undefined) return `${label} settled=unread`;
  let line = `${label} settled=${outcome.settled}`;
  if (outcome.elapsedMs !== undefined) line += ` elapsed_ms=${outcome.elapsedMs}`;
  if (outcome.value !== undefined) line += ` value=${JSON.stringify(bounded(String(outcome.value)))}`;
  if (outcome.error !== undefined) line += ` error=${JSON.stringify(bounded(String(outcome.error)))}`;
  return line;
}

/** When the stop began: the recorded call's own start (page clock) when present, else the click time. */
export function stopStartedAtMs(record, clickedAtMs) {
  const call = record?.calls?.find((candidate) => candidate.cmd === 'harness_stop' && Number.isFinite(candidate.startedAt));
  return call === undefined ? clickedAtMs : call.startedAt;
}

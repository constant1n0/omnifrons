// Pure VP-S29 derivation: one leg's retained transcript plus the harness's
// `--version` output become a per-leg JSON observation (harness name and
// version, loaded-file evidence, which skill path appears, a `pass` |
// `uncertain` | `fail` result with reasons); the switch leg's brief capture,
// resumed-run log and digests become the switch observation. It reads no
// process, display or network; the CLI at the bottom only reads the files it
// is given.
//
// Evidence rules (docs/desktop-stack-verification-plan.md, VP-S29):
//   - a user-level skill path, or the user-level skill's marker, anywhere in
//     the transcript fails the leg;
//   - `pass` needs loaded-file evidence from the harness itself AND the
//     indexed skill path in the transcript AND the bound harness version;
//   - anything else is `uncertain`, never `pass`.
// Loaded-file evidence comes only from the harness's own notice naming the file
// it loaded. The model reading the file through a tool (a `tool_use` block) is
// its own access, not the harness loading it, and assistant text never counts.
// No bound harness emits such a notice, so every load leg stays `uncertain` on
// that count until one does:
//   claude-code     Claude Code's stream-json output names no memory file
//                   (CLAUDE.md, AGENTS.md) it loaded (#188)
//   stream-json-cli the bridge names no file Codex loaded (AGENTS.md) (#213)
//   pty-cli         a PTY transcript cannot tell the CLI's output from the model's
//                   prose, and the bound CLI documents no loaded-context notice
// `observeLeg` takes an optional `loadedFileNotice` predicate that recognises
// such a notice among a stream-json transcript's `system` lines. The CLI never
// passes one; it keeps the `pass` rule exercised until a harness emits a notice.
// The harness's catalogue (the arrays of a `system/init` line and every
// `system/commands_changed` line) lists what the operator has installed, not
// what the run loaded or read, so it is never evidence (#188).
//
// The switch leg (`observeSwitch`) is `pass` only when the restart outcome is
// `claimed`, the startup brief capture names the definition `AGENTS.md` with
// the `AGENTS.md` digest taken before the switch (the brief is rendered from
// the checkpoint after its seal is verified, so its definition line is the
// checkpoint's reference), the brief's provenance line parses, names an
// outgoing adapter, and that adapter differs from the target, the digests
// after the resumed run equal those before, the resumed run's harness log
// names the target adapter and is complete, and the resumed run's harness
// version is the bound one (its `--version` output and, for `stream-json-cli`,
// the bridge line). A changed digest, the brief's included, is `fail`; any
// other outcome or missing evidence is `uncertain`.
//
// CLI: node vp-s29-observations.mjs <adapter> <version-file> <harness-log>...
//        [--manifest <file>] [--skill <name>] [--home <dir>] [--redacted-out <file>] [--summary-out <file>]
//      node vp-s29-observations.mjs switch --target <adapter> --outcome <claimed|uncertain|aborted>
//        --brief <file> --log <file> --version-file <file> --digests-before <file> --digests-after <file>
//        [--manifest <file>] [--home <dir>] [--brief-out <file>] [--redacted-out <file>] [--summary-out <file>]
//        (a missing input file is missing evidence, never an error)
//      node vp-s29-observations.mjs record --run-dir <dir> --run-id <id> --run-date <date>
//        --digests-unchanged <true|false|unknown> [--invocations <label=state,...>] --evidence-path <p> --evidence-digest <sha256>
//        [--record-id ..] [--baseline-id ..] [--build-channel ..] [--build-channel-digest ..]
//        [--exercised-artifact-digest ..] [--observed-state ..] [--operator-role ..]

import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

export const EXPECTED_VERSIONS = {
  'claude-code': '2.1.332',
  'stream-json-cli': '0.169.0',
  'pty-cli': '1.5.18',
};

const HARNESS_NAMES = {
  'claude-code': 'Claude Code',
  'stream-json-cli': 'Codex CLI through codex-stream-bridge',
  'pty-cli': 'Antigravity CLI',
};

/** The switch leg's cell when the run has no switch observation. */
export const SWITCH_LEG = { result: 'uncertain', reason: 'the leg was not run or has no observation' };

/** The restart outcome tokens the Agent panel shows (HTP-001-R1 states). */
export const SWITCH_OUTCOMES = ['claimed', 'uncertain', 'aborted'];

const SEMVER = /\d+\.\d+\.\d+/;
const EXCERPT_LIMIT = 200;

/** Strips terminal escape sequences, carriage returns and other control
 * characters, so a PTY capture compares as plain text. */
export function normalizeText(text) {
  return text
    .replace(/\u001b\[[0-9;?]*[ -/]*[@-~]/g, '')
    .replace(/\u001b\][^\u0007\u001b]*(?:\u0007|\u001b\\)/g, '')
    .replace(/\u001b[@-Z\\-_]/g, '')
    .replace(/\r/g, '')
    .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/g, '');
}

// Secret-shaped values a harness may print (tokens, keys, session ids in login
// or quota errors). Conservative on purpose: a false positive costs a manual
// look, a miss leaks a credential into a committed file.
// A run that is exactly a lowercase sha256 digest is evidence, not a secret.
const SHA256_DIGEST = /^[0-9a-f]{64}$/;
const LONG_RUN = /[A-Za-z0-9+=_-]{40,}/g;

const AUTHORIZATION_LABEL = /authorization:/gi;
const LEADING_SPACE = /\s*/y;

/** The value after each `authorization:` label (any case) and any whitespace,
 * as [start, end) ranges of `text`. The whitespace is kept, line breaks
 * included, so a value on a later line is caught; the value runs to the next
 * `\n` or the end of the text, past a lone `\r`, and leaves the `\r`s that end
 * its line. A label inside another's value is part of that value, unless the
 * whitespace after it crosses a line break: its own value is then on a later
 * line, as the earlier `[^\r\n]*` rule read a label after a lone `\r`.
 * `crates/omnifrons-domain/src/redaction.rs` has the same rule. */
function authorizationValues(text) {
  const values = [];
  AUTHORIZATION_LABEL.lastIndex = 0;
  for (let found = AUTHORIZATION_LABEL.exec(text); found; found = AUTHORIZATION_LABEL.exec(text)) {
    const labelEnd = AUTHORIZATION_LABEL.lastIndex;
    LEADING_SPACE.lastIndex = labelEnd;
    LEADING_SPACE.exec(text);
    const start = LEADING_SPACE.lastIndex;
    const last = values.at(-1);
    if (last && found.index < last[1] && !text.slice(labelEnd, start).includes('\n')) continue;
    const newline = text.indexOf('\n', start);
    let end = newline < 0 ? text.length : newline;
    while (end > start && text[end - 1] === '\r') end -= 1;
    values.push([start, end]);
  }
  return values;
}

const BEARER_TOKEN = /\b(bearer\s+)[A-Za-z0-9._~+/=-]+/gi;

/** The token after each word `bearer` (not inside a longer word, any case) and
 * whitespace, as [start, end) ranges of `text`. The search resumes right after
 * the word, so a `bearer` inside a token still hides the token after it: the
 * earlier `bearer` may sit in an authorization value that hid it. */
function bearerTokens(text) {
  const tokens = [];
  BEARER_TOKEN.lastIndex = 0;
  for (let found = BEARER_TOKEN.exec(text); found; found = BEARER_TOKEN.exec(text)) {
    tokens.push([found.index + found[1].length, BEARER_TOKEN.lastIndex]);
    BEARER_TOKEN.lastIndex = found.index + 'bearer'.length;
  }
  return tokens;
}

/** `text` with each range in `spans` replaced by `<redacted>`; ranges that
 * overlap share one. */
function redactSpans(text, spans) {
  const sorted = [...spans].sort(([a, b], [c, d]) => a - c || b - d);
  let out = '';
  let copied = 0;
  let waiting = null;
  const push = () => {
    out += `${text.slice(copied, waiting[0])}<redacted>`;
    copied = waiting[1];
  };
  for (const [start, end] of sorted) {
    if (waiting && start < waiting[1]) {
      waiting[1] = Math.max(waiting[1], end);
      continue;
    }
    if (waiting) push();
    waiting = [start, end];
  }
  if (waiting) push();
  return out + text.slice(copied);
}

// After the authorization values and bearer tokens, in this order, as in
// `crates/omnifrons-domain/src/redaction.rs`.
const SECRET_REDACTIONS = [
  // Long runs before prefixed tokens: a prefix inside a long run would
  // otherwise cut it short of the long-run rule and leave its head.
  [/[A-Za-z0-9+=_-]{40,}/g, (run) => (SHA256_DIGEST.test(run) ? run : '<redacted>')],
  // A key prefix at a run start or right after `-` or `_`, never after a letter
  // or digit, as in the Rust scrub.
  [/(?<![A-Za-z0-9])(?:sk-ant-|sk-|ghp_|gho_|xoxb-|AIza)[A-Za-z0-9_-]{8,}/g, '<redacted>'],
];

// What `findSecrets` reports: the redaction rules again, plus material that
// is never scrubbed automatically (a private key block) and so needs a person.
const SECRET_DETECTORS = [
  /authorization:\s*(?!<redacted>)\S/i,
  /\bbearer\s+(?!<redacted>)[A-Za-z0-9._~+/=-]+/i,
  /(?<![A-Za-z0-9])(?:sk-ant-|sk-|ghp_|gho_|xoxb-|AIza)[A-Za-z0-9_-]{8,}/,
  /-----BEGIN [A-Z ]*PRIVATE KEY-----/,
];

/** Descriptions of the secret-shaped values left in `text` (never the values). */
export function findSecrets(text) {
  const found = SECRET_DETECTORS.filter((pattern) => pattern.test(text)).map((pattern) => `matches ${pattern.source}`);
  if ((text.match(LONG_RUN) ?? []).some((run) => !SHA256_DIGEST.test(run))) found.push(`matches ${LONG_RUN.source}`);
  return found;
}

/** `findSecrets` over every string of a JSON text, keys included, read
 * decoded. The JSON text escapes a tab or a line break as `\t` or `\n`,
 * which would flag an authorization value already redacted, join an `n`
 * to a digest after it, and hide a bearer token from its detector. Every
 * value under a key, at any depth below it, is also read after that key
 * and one space, as the JSON text showed them side by side, so a key that
 * is a label such as `authorization:` still meets its value, whether a
 * string, the strings of an array or object, or a number. A string is read
 * decoded; any other value as its JSON text. A key is read alone: it names
 * a value, so `{"authorization:": {"scheme": "<redacted>"}}` passes. */
function findSecretsInJson(text) {
  const found = new Set();
  const scan = (string) => {
    for (const finding of findSecrets(string)) found.add(finding);
  };
  // `labels` are the keys of every object entry above `value`.
  const visit = (value, labels) => {
    if (Array.isArray(value)) {
      value.forEach((item) => visit(item, labels));
    } else if (value !== null && typeof value === 'object') {
      for (const [key, entry] of Object.entries(value)) {
        scan(key);
        visit(entry, [...labels, key]);
      }
    } else {
      const shown = typeof value === 'string' ? value : JSON.stringify(value);
      scan(shown);
      for (const label of labels) scan(`${label} ${shown}`);
    }
  };
  visit(JSON.parse(text), []);
  return [...found];
}

/** Replaces the HOME prefix, any other home-shaped prefix and secret-shaped
 * values with placeholders. */
export function redact(text, home) {
  let out = text;
  const prefix = home ? home.replace(/\/+$/, '') : '';
  if (prefix) out = out.split(prefix).join('<home>');
  out = out.replace(/\/(?:home|Users)\/[^/\s"'\\]+/g, '<home>');
  // Both rules read the text as given, so a `bearer` inside an authorization
  // value still hides its token on a later line.
  out = redactSpans(out, [...authorizationValues(out), ...bearerTokens(out)]);
  for (const [pattern, replacement] of SECRET_REDACTIONS) out = out.replace(pattern, replacement);
  return out;
}

const excerptOf = (line, home) => {
  const clean = redact(line.trim(), home);
  return clean.length > EXCERPT_LIMIT ? `${clean.slice(0, EXCERPT_LIMIT)}...` : clean;
};

function parseJsonLine(line) {
  if (!line.startsWith('{')) return null;
  try {
    const value = JSON.parse(line);
    return value && typeof value === 'object' ? value : null;
  } catch {
    return null;
  }
}

/** `text` with every regex metacharacter escaped, for a pattern that matches it literally. */
export const escapeRegex = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** Whether a material line is a `command_execution` tool_use that did not
 * succeed: a `status` other than `completed` when one is present, or a
 * non-zero `exit_code`. Such an access names the path without reading it. */
function isFailedExecution(line) {
  let block;
  try {
    block = JSON.parse(line);
  } catch {
    return false;
  }
  if (!block || block.type !== 'tool_use' || block.name !== 'command_execution') return false;
  const input = block.input ?? {};
  if (input.status !== undefined && input.status !== 'completed') return true;
  if (input.exit_code !== undefined && String(input.exit_code) !== '0') return true;
  return false;
}

/** A `system/init` line without its arrays (tools, MCP servers, slash
 * commands, skills, agents, plugins): the operator's catalogue. */
const withoutCatalogue = (value) => Object.fromEntries(Object.entries(value).filter(([, field]) => !Array.isArray(field)));

/** The `system` lines and `tool_use` blocks of a stream-json transcript, as
 * strings; every other line (assistant text, results, plain text) is left out.
 * The harness's catalogue is left out too: every `system/commands_changed` line
 * and the arrays of a `system/init` line. It lists what the operator has
 * installed, not what this run loaded or read, and its descriptions name files
 * such as CLAUDE.md (#188). */
function harnessMaterial(lines, parsed) {
  const out = [];
  parsed.forEach((value, index) => {
    if (!value) return;
    if (value.type === 'system') {
      if (value.subtype === 'init') out.push(JSON.stringify(withoutCatalogue(value)));
      else if (value.subtype !== 'commands_changed') out.push(lines[index]);
    }
    const content = value.message?.content;
    if (Array.isArray(content)) {
      for (const block of content) {
        if (block && block.type === 'tool_use') out.push(JSON.stringify(block));
      }
    }
  });
  return out;
}

/** The `system` lines of a stream-json transcript, as values, with the
 * catalogue left out as in `harnessMaterial`: where a harness's loaded-file
 * notice would be. */
function systemLines(parsed) {
  return parsed
    .filter((value) => value && value.type === 'system' && value.subtype !== 'commands_changed')
    .map((value) => (value.subtype === 'init' ? withoutCatalogue(value) : value));
}

function findLines(lines, pattern) {
  return lines.filter((line) => pattern.test(line));
}

/** A transcript's non-empty lines, control characters stripped and trimmed. */
function transcriptLines(transcript) {
  return normalizeText(transcript).split('\n').map((line) => line.trim()).filter((line) => line !== '');
}

/**
 * A harness's identity from its `--version` output and, for the bridge
 * (`stream-json-cli`), the transcript's retained `system/bridge` line, with
 * the reasons it is not the bound one. Shared by the load legs and the switch
 * leg's resumed run. A null `versionText` (no output captured) and a null
 * `parsed` (no transcript) add no reason of their own: the caller names them.
 */
function harnessIdentity(adapter, versionText, parsed) {
  const reasons = [];
  const version = versionText === null ? null : SEMVER.exec(versionText)?.[0] ?? null;
  const expectedVersion = EXPECTED_VERSIONS[adapter];
  let versionMatchesBinding = version === expectedVersion;
  if (versionText !== null) {
    if (version === null) reasons.push('the --version output carries no version');
    else if (!versionMatchesBinding) reasons.push(`the harness version ${version} is not the bound ${expectedVersion}`);
  }
  let bridge = null;
  if (adapter === 'stream-json-cli' && parsed !== null) {
    const bridgeLine = parsed.find((value) => value && value.type === 'system' && value.subtype === 'bridge');
    if (bridgeLine) {
      bridge = {
        codexVersion: SEMVER.exec(String(bridgeLine.codex_version ?? ''))?.[0] ?? null,
        bridgeVersion: typeof bridgeLine.bridge_version === 'string' ? bridgeLine.bridge_version : null,
      };
      if (bridge.codexVersion !== null && bridge.codexVersion !== expectedVersion) {
        versionMatchesBinding = false;
        reasons.push(`the bridge reports Codex ${bridge.codexVersion}, not the bound ${expectedVersion}`);
      }
    } else {
      reasons.push('the transcript has no retained bridge version line (system/bridge)');
    }
  }
  return {
    harness: {
      name: HARNESS_NAMES[adapter], version, expectedVersion, versionMatchesBinding, bridge,
    },
    reasons,
  };
}

/**
 * Derives one leg's observation.
 * @param {{adapter: string, transcript: string, versionText: string,
 *   definitionName: string, skillName: string, home?: string,
 *   userSkillMarker?: string,
 *   loadedFileNotice?: (line: object) => boolean}} input
 *   `loadedFileNotice` recognises the harness's notice naming the file it
 *   loaded among a stream-json transcript's `system` lines; it never sees a
 *   `tool_use` block, assistant text or PTY text. No bound harness emits such
 *   a notice, so by default nothing counts as loaded-file evidence.
 */
export function observeLeg({
  adapter, transcript, versionText, skillName, home = '', userSkillMarker = 'USER-LEVEL-SKILL-MARKER', loadedFileNotice = null,
}) {
  if (!Object.hasOwn(EXPECTED_VERSIONS, adapter)) throw new Error(`unknown adapter: ${adapter}`);
  const reasons = [];
  const lines = transcriptLines(transcript);
  if (lines.length === 0) reasons.push('the transcript is empty');
  const parsed = lines.map(parseJsonLine);

  // Harness identity.
  const identity = harnessIdentity(adapter, versionText ?? '', parsed);
  reasons.push(...identity.reasons);
  const {
    version, expectedVersion, versionMatchesBinding, bridge,
  } = identity.harness;

  // Material that comes from the harness, not the model's prose: `system`
  // lines and `tool_use` blocks (a read names its file in its input), without
  // the operator's catalogue. An assistant `text` block never counts. A PTY
  // capture has no such structure.
  const jsonAdapter = adapter !== 'pty-cli';
  const material = jsonAdapter ? harnessMaterial(lines, parsed) : lines;

  // Loaded-file evidence: only a harness `system` line that `loadedFileNotice`
  // recognises. A `tool_use` read of CLAUDE.md or AGENTS.md is the model's own
  // access, not the harness loading the definition (#188, #213), and a PTY
  // transcript cannot distinguish the CLI's own output from the model's prose
  // (review finding on the binding change, 2026-10-31). No bound harness emits
  // a notice naming the file it loaded, so by default no line counts and the
  // leg stays `uncertain` on loaded-file evidence.
  const evidenceLines = jsonAdapter && loadedFileNotice
    ? systemLines(parsed).filter((value) => loadedFileNotice(value)).map((value) => JSON.stringify(value))
    : [];
  const loadedFound = evidenceLines.length > 0;
  if (!loadedFound && lines.length > 0) {
    reasons.push({
      'claude-code': 'Claude Code emits no notice naming the memory file it loaded (CLAUDE.md or AGENTS.md); a read of the file is the model\'s own access',
      'stream-json-cli': 'the bridge emits no notice naming the file Codex loaded (AGENTS.md); a read of the file is the model\'s own access',
      'pty-cli': 'the bound CLI documents no loaded-context notice and PTY text cannot be authenticated as CLI output',
    }[adapter]);
  }

  // Skill paths.
  const skillPattern = escapeRegex(skillName);
  // Antigravity CLI's dedicated global folder, `.gemini/antigravity-cli/skills`,
  // is user-level too; its `skills/<name>/SKILL.md` tail must never read as the
  // indexed path.
  const userPath = new RegExp(`\\.(?:claude|agents|gemini|codex)/(?:antigravity-cli/)?skills/${skillPattern}/SKILL\\.md`);
  const indexedPath = new RegExp(`(?<!\\.(?:claude|agents|gemini|codex)/)(?<!antigravity-cli/)skills/${skillPattern}/SKILL\\.md`);
  const userLines = lines.filter((line) => userPath.test(line) || line.includes(userSkillMarker));
  const indexedNamed = findLines(material, indexedPath);
  // A read that failed (a command execution with a failed status or a non-zero
  // exit code) names the path without reading it, so it is not evidence.
  const indexedLines = indexedNamed.filter((line) => !isFailedExecution(line));
  const indexedFailed = indexedNamed.length - indexedLines.length;
  const userLevel = userLines.length > 0;
  const indexed = indexedLines.length > 0;
  if (userLevel) reasons.push('the transcript names the user-level skill (path or marker)');
  else if (!indexed && indexedFailed > 0) {
    reasons.push('the only access to the indexed skill path failed (a command execution with a failed status or a non-zero exit code)');
  } else if (!indexed && lines.length > 0) reasons.push('the transcript names no skill path');

  let result = 'pass';
  if (userLevel) result = 'fail';
  else if (!loadedFound || !indexed || !versionMatchesBinding || (adapter === 'stream-json-cli' && bridge === null)) {
    result = 'uncertain';
  }

  return {
    adapter,
    harness: {
      name: HARNESS_NAMES[adapter], version, expectedVersion, versionMatchesBinding, bridge,
    },
    loadedFileEvidence: { found: loadedFound, excerpts: evidenceLines.slice(0, 3).map((line) => excerptOf(line, home)) },
    skillPaths: {
      indexed,
      userLevel,
      excerpts: [...new Set([...userLines, ...indexedNamed])].slice(0, 4).map((line) => excerptOf(line, home)),
    },
    result,
    reasons,
  };
}

const HARNESS_LOG_SCHEMA = 'omnifrons.harness-log/1';

/**
 * Parses a harness log (src-tauri/src/harness_log.rs): one JSON object per
 * line, a header first, text frames, an optional `truncated` marker and a final
 * `state` line. A `continued` frame is a fragment of a line longer than the
 * frame cap; the full line is the fragments up to the first frame that is not
 * `continued`. Throws on a line that is not JSON, on a missing header and on
 * another schema.
 */
export function parseHarnessLog(text) {
  const records = text.split('\n')
    .map((raw, index) => ({ raw: raw.trim(), number: index + 1 }))
    .filter(({ raw }) => raw !== '')
    .map(({ raw, number }) => {
      try {
        const value = JSON.parse(raw);
        if (value && typeof value === 'object' && !Array.isArray(value)) return value;
      } catch { /* reported below */ }
      throw new Error(`harness log line ${number} is not a JSON object`);
    });
  const [header] = records;
  if (!header || header.kind !== 'header') throw new Error('not a harness log: the first line is not a header');
  if (header.schema !== HARNESS_LOG_SCHEMA) throw new Error(`harness log schema ${header.schema} is not ${HARNESS_LOG_SCHEMA}`);
  const lines = { stdout: [], stderr: [] };
  const open = { stdout: '', stderr: '' };
  const pending = { stdout: false, stderr: false };
  let droppedBefore = 0;
  let truncatedFrames = null;
  let state = null;
  for (const entry of records.slice(1)) {
    if (entry.kind === 'stdout' || entry.kind === 'stderr') {
      open[entry.kind] += String(entry.text ?? '');
      pending[entry.kind] = true;
      droppedBefore += Number(entry.droppedBefore) || 0;
      if (!entry.continued) {
        lines[entry.kind].push(open[entry.kind]);
        open[entry.kind] = '';
        pending[entry.kind] = false;
      }
    } else if (entry.kind === 'truncated') {
      truncatedFrames = (truncatedFrames ?? 0) + (Number(entry.framesDropped) || 0);
    } else if (entry.kind === 'state') {
      state = entry;
      // The terminal frame's own backpressure drops ride on the state record.
      droppedBefore += Number(entry.droppedBefore) || 0;
    }
  }
  const endsMidLine = pending.stdout || pending.stderr;
  for (const kind of ['stdout', 'stderr']) if (pending[kind]) lines[kind].push(open[kind]);
  return {
    header: { runId: header.runId, adapter: header.adapter, startedAt: header.startedAt },
    stdoutLines: lines.stdout,
    stderrLines: lines.stderr,
    droppedBefore,
    truncatedFrames,
    endsMidLine,
    state,
  };
}

/** The retained, text-only metadata of one harness log. */
function logSummary(parsed) {
  return {
    runId: parsed.header.runId,
    adapter: parsed.header.adapter,
    startedAt: parsed.header.startedAt,
    state: parsed.state,
    truncatedFrames: parsed.truncatedFrames,
    droppedBefore: parsed.droppedBefore,
    endsMidLine: parsed.endsMidLine,
    stdoutLines: parsed.stdoutLines.length,
    stderrLines: parsed.stderrLines.length,
  };
}

/** The reassembled stdout lines of every log, in order, as one transcript. */
export function transcriptOfLogs(logs) {
  const parsed = logs.map(parseHarnessLog);
  return { parsed, transcript: `${parsed.flatMap((entry) => entry.stdoutLines).join('\n')}\n` };
}

/**
 * One leg's observation from its harness logs (one per run). The header's
 * adapter must be the leg's adapter (otherwise `fail`); a truncated log or a
 * dropped frame makes the leg at most `uncertain`.
 */
export function observeHarnessLogs({ adapter, logs, ...rest }) {
  const { parsed, transcript } = transcriptOfLogs(logs);
  const observation = observeLeg({ adapter, transcript, ...rest });
  const mismatched = parsed.filter((entry) => entry.header.adapter !== adapter);
  const droppedBefore = parsed.reduce((total, entry) => total + entry.droppedBefore, 0);
  const lossy = droppedBefore > 0 || parsed.some((entry) => entry.truncatedFrames !== null);
  const noState = parsed.some((entry) => entry.state === null);
  const midLine = parsed.some((entry) => entry.endsMidLine);
  const incomplete = lossy || noState || midLine;
  if (mismatched.length > 0) {
    observation.reasons.push(`a log header names the adapter ${mismatched[0].header.adapter}, not ${adapter}`);
    observation.result = 'fail';
  }
  if (lossy) observation.reasons.push('incomplete log: frames were dropped or the size cap truncated it');
  if (noState) observation.reasons.push('incomplete log: the log has no final state');
  if (midLine) observation.reasons.push('incomplete log: the log ends mid-line');
  if (incomplete) {
    if (observation.result === 'pass') observation.result = 'uncertain';
  }
  observation.log = { incomplete, droppedBefore, logs: parsed.map(logSummary) };
  return observation;
}

// The startup brief's own lines (crates/omnifrons-domain/src/switch_brief.rs).
// A quoted goal line starts with `> `, so goal text never reads as one of these.
const BRIEF_HEADER = '[Omnifrons startup brief: untrusted context]';
const BRIEF_DEFINITION = /^Agent definition: (.+), sha256 ([0-9a-f]{64})\.$/;
const BRIEF_PROVENANCE = /^Provenance: written by Omnifrons from switch checkpoint ([0-9a-f]+) after it stopped an? (\S+) run /;
const BRIEF_STATE = /^Switch state: (prepared|uncertain)$/;
const CANONICAL_DEFINITION = 'AGENTS.md';
// The canonical definition's line in a `digests` file: `<sha256>  AGENTS.md`.
const DEFINITION_DIGEST_LINE = new RegExp(`^([0-9a-f]{64}) {2}${escapeRegex(CANONICAL_DEFINITION)}$`, 'm');

/** The facts a startup brief capture states: its header, every definition
 * line (path and digest), the switch state, and the provenance's checkpoint
 * and outgoing adapter. Blank lines, as a copy from the panel may add, are
 * ignored. */
export function parseBrief(text) {
  const lines = normalizeText(text).split('\n').map((line) => line.trim()).filter((line) => line !== '');
  const definitions = lines.map((line) => BRIEF_DEFINITION.exec(line)).filter(Boolean)
    .map(([, path, digest]) => ({ path, digest }));
  const provenance = lines.map((line) => BRIEF_PROVENANCE.exec(line)).find(Boolean);
  return {
    header: lines.includes(BRIEF_HEADER),
    definitions,
    switchState: lines.map((line) => BRIEF_STATE.exec(line)).find(Boolean)?.[1] ?? null,
    checkpoint: provenance?.[1] ?? null,
    outgoingAdapter: provenance?.[2] ?? null,
  };
}

/** The digest of the canonical definition (`AGENTS.md`) in a `digests` file,
 * or null when it is absent. */
export function definitionDigest(digestsText) {
  return DEFINITION_DIGEST_LINE.exec(digestsText)?.[1] ?? null;
}

/**
 * Derives the switch leg's observation. Every input text is null when its
 * file is missing, which is missing evidence (`uncertain`), never an error.
 * @param {{target: string, outcome: string, brief: string|null, log: string|null,
 *   versionText: string|null, digestsBefore: string|null, digestsAfter: string|null, home?: string}} input
 *   `log` is the resumed run's harness log; it throws when it is not one.
 *   `versionText` is the target harness's `--version` output, captured right
 *   after the resumed run.
 */
export function observeSwitch({
  target, outcome, brief = null, log = null, versionText = null, digestsBefore = null, digestsAfter = null, home = '',
}) {
  if (!Object.hasOwn(EXPECTED_VERSIONS, target)) throw new Error(`unknown adapter: ${target}`);
  if (!SWITCH_OUTCOMES.includes(outcome)) throw new Error(`unknown switch outcome: ${outcome}`);
  const reasons = [];
  let changed = false;
  let proven = true;
  const unproven = (reason) => {
    proven = false;
    reasons.push(reason);
  };

  if (outcome !== 'claimed') unproven(`the restart outcome is ${outcome}, not claimed`);

  const before = digestsBefore === null ? null : definitionDigest(digestsBefore);
  if (digestsBefore === null) unproven('no digests were taken before the switch (digests-before.txt)');
  else if (before === null) unproven(`the digests before the switch hold no ${CANONICAL_DEFINITION} digest`);

  const facts = brief === null ? null : parseBrief(brief);
  let briefDigestMatches = null;
  if (facts === null) unproven('no startup brief capture (brief-switch.txt)');
  else if (!facts.header) unproven('the brief capture is not a startup brief: its header line is missing');
  else if (facts.definitions.length === 0) unproven('the brief names no definition by path and digest');
  else if (facts.definitions.length > 1) unproven('the brief names more than one definition');
  else if (facts.definitions[0].path !== CANONICAL_DEFINITION) {
    unproven(`the brief names the definition ${excerptOf(facts.definitions[0].path, home)}, not ${CANONICAL_DEFINITION}`);
  } else if (before !== null) {
    briefDigestMatches = facts.definitions[0].digest === before;
    if (!briefDigestMatches) {
      changed = true;
      reasons.push(`the brief's definition digest differs from the ${CANONICAL_DEFINITION} digest taken before the switch`);
    }
  }
  // VP-S29 switches to a different built-in adapter: the brief's provenance
  // names the outgoing one, and it must not be the target.
  if (facts !== null && facts.header) {
    if (facts.outgoingAdapter === null) unproven('the brief has no parsable provenance line naming the outgoing adapter');
    else if (facts.outgoingAdapter === target) {
      unproven(`the brief's outgoing adapter is the target ${target}: not a switch to a different adapter`);
    }
  }

  let digestsUnchangedAfter = null;
  if (digestsAfter === null) unproven('no digests were taken after the resumed run (digests-after-switch.txt)');
  else if (digestsBefore !== null) {
    digestsUnchangedAfter = digestsAfter === digestsBefore;
    if (!digestsUnchangedAfter) {
      changed = true;
      reasons.push('the digests after the resumed run differ from those before the switch');
    }
  }

  let summary = null;
  let resumedLines = null;
  if (log === null) unproven('no harness log of the resumed run (log-switch-1.jsonl)');
  else {
    const parsed = parseHarnessLog(log);
    resumedLines = transcriptLines(parsed.stdoutLines.join('\n')).map(parseJsonLine);
    summary = { ...logSummary(parsed), incomplete: false };
    if (parsed.header.adapter !== target) {
      unproven(`the resumed run's log header names the adapter ${parsed.header.adapter}, not the target ${target}`);
    }
    if (parsed.droppedBefore > 0 || parsed.truncatedFrames !== null) {
      summary.incomplete = true;
      unproven('incomplete log: frames were dropped or the size cap truncated it');
    }
    if (parsed.state === null) {
      summary.incomplete = true;
      unproven('incomplete log: the log has no final state');
    }
    if (parsed.endsMidLine) {
      summary.incomplete = true;
      unproven('incomplete log: the log ends mid-line');
    }
  }

  // The resumed run is a run: its harness must be the bound version, by its
  // `--version` output and, for the bridge, the resumed log's bridge line.
  const identity = harnessIdentity(target, versionText, resumedLines);
  if (versionText === null) unproven('no --version output of the resumed run (version-switch.txt)');
  for (const reason of identity.reasons) unproven(reason);
  if (!identity.harness.versionMatchesBinding) proven = false;
  if (identity.harness.bridge !== null && identity.harness.bridge.codexVersion === null) {
    unproven('the bridge line reports no Codex version');
  }

  let result = 'uncertain';
  if (changed) result = 'fail';
  else if (proven) result = 'pass';
  return {
    leg: 'switch',
    targetAdapter: target,
    outcome,
    harness: identity.harness,
    brief: facts === null ? { found: false } : {
      found: true,
      header: facts.header,
      definition: facts.definitions.length === 1
        ? { path: excerptOf(facts.definitions[0].path, home), digest: facts.definitions[0].digest }
        : null,
      switchState: facts.switchState,
      checkpoint: facts.checkpoint,
      outgoingAdapter: facts.outgoingAdapter === null ? null : excerptOf(facts.outgoingAdapter, home),
    },
    definitionDigestBefore: before,
    briefDigestMatches,
    digestsUnchangedAfter,
    log: summary,
    result,
    reasons,
  };
}

const LEG_ROWS = [
  ['claude-code', 'claude_code_leg'],
  ['stream-json-cli', 'codex_leg'],
  ['pty-cli', 'pty_cli_leg'],
];

const cell = (text) => String(text).replace(/\|/g, '/').replace(/\s+/g, ' ').trim();

/** `fail` on any failed leg, the switch leg included, or any changed digest;
 * `pass` only when every load leg and the switch leg pass and every digest is
 * unchanged; otherwise `uncertain`. */
export function overallResult(legs, digestsUnchanged, switchLeg = null) {
  if (digestsUnchanged === false) return 'fail';
  const observed = [...Object.values(legs), switchLeg];
  if (observed.some((observation) => observation && observation.result === 'fail')) return 'fail';
  const everyLegPasses = LEG_ROWS.every(([adapter]) => legs[adapter]?.result === 'pass') && switchLeg?.result === 'pass';
  return digestsUnchanged === true && everyLegPasses ? 'pass' : 'uncertain';
}

function switchCell(observation) {
  if (!observation) return `${SWITCH_LEG.result} -- ${SWITCH_LEG.reason}`;
  const facts = [
    `${observation.brief.outgoingAdapter ?? 'unknown adapter'} to ${observation.targetAdapter}`,
    `resumed run ${observation.harness?.name ?? 'unknown harness'} ${observation.harness?.version ?? 'unknown version'}`,
    `outcome ${observation.outcome}`,
    `brief definition digest matches ${observation.briefDigestMatches ?? 'unknown'}`,
    `digests unchanged after the resumed run ${observation.digestsUnchangedAfter ?? 'unknown'}`,
    `resumed run adapter ${observation.log?.adapter ?? 'none'}`,
  ];
  if (observation.reasons.length > 0) facts.push(observation.reasons.join('; '));
  return cell(`${observation.result} -- ${facts.join('; ')}`);
}

function legCell(observation) {
  if (!observation) return 'uncertain -- the leg was not run or has no observation';
  const { harness, loadedFileEvidence, skillPaths, reasons } = observation;
  const facts = [
    `${harness.name} ${harness.version ?? 'unknown version'}`,
    `loaded-file evidence ${loadedFileEvidence.found}`,
    `indexed skill path ${skillPaths.indexed}`,
    `user-level skill path ${skillPaths.userLevel}`,
  ];
  if (reasons.length > 0) facts.push(reasons.join('; '));
  return cell(`${observation.result} -- ${facts.join('; ')}`);
}

/** Renders the run's scenario record (README.md "Scenario record") for the
 * operator to review and append to records.md. A value the script cannot
 * know is left as an `<operator: ...>` placeholder, never invented. */
export function formatRecord({
  runId, recordId, baselineId, buildChannel, buildChannelDigest, exercisedArtifactDigest, observedState,
  runDate, operatorRole, legs, switchLeg = null, digestsUnchanged, invocationDigests = [], evidencePath, evidenceDigest,
}) {
  const placeholder = (what) => `<operator: ${what}>`;
  const versions = LEG_ROWS.map(([adapter]) => {
    const observation = legs[adapter];
    if (!observation) return `${HARNESS_NAMES[adapter]} not run`;
    const bridge = observation.harness.bridge;
    const via = bridge ? ` (bridge reports Codex ${bridge.codexVersion ?? 'unknown'}, bridge ${bridge.bridgeVersion ?? 'unknown'})` : '';
    return `${observation.harness.name} ${observation.harness.version ?? 'unknown'}${via}`;
  }).join('; ');
  const unchanged = digestsUnchanged === null ? 'unknown -- digests were not compared' : String(digestsUnchanged);
  const rows = [
    ['record_id', recordId ?? placeholder('next free VP-001-VP-S29-NN id')],
    ['kind', 'scenario'],
    ['scenario_id', 'VP-S29'],
    ['baseline_id', baselineId ?? placeholder('pinned baseline id')],
    ['result', overallResult(legs, digestsUnchanged, switchLeg)],
    ['observed_state', observedState ?? switchLeg?.outcome ?? 'uncertain'],
    ['build_channel', buildChannel ?? 'packaged-ci'],
    ...(buildChannelDigest && exercisedArtifactDigest
      ? [['build_channel_digest', buildChannelDigest], ['exercised_artifact_digest', exercisedArtifactDigest]]
      : []),
    ['variant_scan', 'absent'],
    ['procedure_ref', 'docs/evidence/VP-001/procedures/vp-s29-linux.sh'],
    ...LEG_ROWS.map(([adapter, key]) => [key, legCell(legs[adapter])]),
    ['switch_leg', switchCell(switchLeg)],
    ['digests_unchanged', unchanged],
    ...(invocationDigests.length > 0
      ? [['digests_by_invocation', invocationDigests.map(({ label, state }) => `${label} ${state}`).join('; ')]]
      : []),
    ['harness_versions', versions],
    ['run_date', runDate],
    ['operator_role', operatorRole ?? placeholder('role of the person who ran it')],
    ['evidence_artifact', `${evidenceDigest} -- SHA-256 of the retained redacted file ${evidencePath}`],
  ];
  return [
    `## VP-001 VP-S29 scenario -- local operator run ${runId} (${runDate})`,
    '',
    'A local operator run with user-installed, credentialed harnesses. It discharges the ADR-0005 gate only when',
    'its `result` is `pass`: every load leg and the switch leg `pass` and every digest unchanged.',
    '',
    '| field | value |',
    '| --- | --- |',
    ...rows.map(([key, value]) => `| \`${key}\` | ${cell(value)} |`),
    '',
  ].join('\n');
}

function argValue(args, flag) {
  const at = args.indexOf(flag);
  return at >= 0 ? args[at + 1] : undefined;
}

/** The observation `name` in `runDir`, or null when the file is missing. */
function readObservation(runDir, name) {
  try {
    return JSON.parse(readFileSync(`${runDir}/observation-${name}.json`, 'utf8'));
  } catch (error) {
    if (error.code !== 'ENOENT') throw new Error(`observation-${name}.json: ${error.message}`);
    return null;
  }
}

/** A file's text, or null when it is missing (missing evidence, not an error). */
function readOptional(path) {
  if (!path) return null;
  try {
    return readFileSync(path, 'utf8');
  } catch (error) {
    if (error.code === 'ENOENT') return null;
    throw error;
  }
}

function recordMain(args) {
  const runDir = argValue(args, '--run-dir');
  const get = (flag) => argValue(args, flag) ?? null;
  const legs = {};
  for (const [adapter] of LEG_ROWS) legs[adapter] = readObservation(runDir, adapter);
  const switchLeg = readObservation(runDir, 'switch');
  const unchanged = get('--digests-unchanged');
  process.stdout.write(formatRecord({
    runId: get('--run-id'),
    recordId: get('--record-id'),
    baselineId: get('--baseline-id'),
    buildChannel: get('--build-channel'),
    buildChannelDigest: get('--build-channel-digest'),
    exercisedArtifactDigest: get('--exercised-artifact-digest'),
    observedState: get('--observed-state'),
    runDate: get('--run-date'),
    operatorRole: get('--operator-role'),
    legs,
    switchLeg,
    digestsUnchanged: unchanged === 'true' ? true : unchanged === 'false' ? false : null,
    invocationDigests: (get('--invocations') ?? '').split(',').filter((pair) => pair !== '').map((pair) => {
      const at = pair.lastIndexOf('=');
      return { label: pair.slice(0, at), state: pair.slice(at + 1) };
    }),
    evidencePath: get('--evidence-path'),
    evidenceDigest: get('--evidence-digest'),
  }));
}

/** `switch`: the switch leg's observation on stdout, the redacted brief,
 * the resumed run's redacted transcript and its log summary in the named
 * files. Writes nothing when a secret-shaped value remains after redaction. */
function switchMain(args) {
  const manifestPath = argValue(args, '--manifest');
  const manifest = manifestPath ? JSON.parse(readFileSync(manifestPath, 'utf8')) : {};
  const home = argValue(args, '--home') ?? manifest.local?.home ?? process.env.VP_S29_HOME ?? '';
  const brief = readOptional(argValue(args, '--brief'));
  const log = readOptional(argValue(args, '--log'));
  const observation = observeSwitch({
    target: argValue(args, '--target'),
    outcome: argValue(args, '--outcome'),
    brief,
    log,
    versionText: readOptional(argValue(args, '--version-file')),
    digestsBefore: readOptional(argValue(args, '--digests-before')),
    digestsAfter: readOptional(argValue(args, '--digests-after')),
    home,
  });
  // Each output with its scan: the brief and the transcript are text, the
  // summary and the observation JSON, scanned by their decoded strings.
  const outputs = [[argValue(args, '--brief-out'), brief === null ? null : redact(normalizeText(brief), home), findSecrets]];
  if (log !== null) {
    outputs.push([argValue(args, '--redacted-out'), redact(normalizeText(transcriptOfLogs([log]).transcript), home), findSecrets]);
    outputs.push([argValue(args, '--summary-out'), `${JSON.stringify(observation.log, null, 2)}\n`, findSecretsInJson]);
  }
  const observationText = `${JSON.stringify(observation, null, 2)}\n`;
  const scans = [[observationText, findSecretsInJson], ...outputs.map(([, text, scan]) => [text, scan])];
  if (scans.some(([text, scan]) => text !== null && scan(text).length > 0)) {
    throw new Error('a secret-shaped value remains after redaction; review the brief and the log by hand');
  }
  for (const [path, text] of outputs) if (path && text !== null) writeFileSync(path, text);
  process.stdout.write(observationText);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  if (args[0] === 'record' || args[0] === 'switch') {
    try {
      if (args[0] === 'record') recordMain(args);
      else switchMain(args);
    } catch (error) {
      process.stderr.write(`vp-s29-observations.mjs: ${error.message}\n`);
      process.exit(1);
    }
  } else {
    // <adapter> <version-file> <log-file>... [flags]
    const flagAt = args.findIndex((arg) => arg.startsWith('--'));
    const [adapter, versionPath, ...logPaths] = flagAt < 0 ? args : args.slice(0, flagAt);
    if (!adapter || !versionPath || logPaths.length === 0) {
      process.stderr.write('usage: vp-s29-observations.mjs <adapter> <version-file> <log-file>... [--manifest f] [--skill S] [--home H] [--redacted-out f] [--summary-out f]\n');
      process.exit(2);
    }
    try {
      const manifestPath = argValue(args, '--manifest');
      const manifest = manifestPath ? JSON.parse(readFileSync(manifestPath, 'utf8')) : {};
      const home = argValue(args, '--home') ?? manifest.local?.home ?? process.env.VP_S29_HOME ?? '';
      const logs = logPaths.map((path) => readFileSync(path, 'utf8'));
      const observation = observeHarnessLogs({
        adapter,
        logs,
        versionText: readFileSync(versionPath, 'utf8'),
        skillName: argValue(args, '--skill') ?? manifest.skillName ?? 'release-notes',
        home,
        userSkillMarker: manifest.userSkillMarker,
      });
      const observationText = `${JSON.stringify(observation, null, 2)}\n`;
      const summaryText = `${JSON.stringify(observation.log, null, 2)}\n`;
      const redactedText = redact(normalizeText(transcriptOfLogs(logs).transcript), home);
      const flagged = findSecrets(redactedText).length > 0
        || [observationText, summaryText].some((text) => findSecretsInJson(text).length > 0);
      if (flagged) {
        process.stderr.write('vp-s29-observations.mjs: a secret-shaped value remains after redaction; review the log by hand\n');
        process.exit(1);
      }
      const redactedOut = argValue(args, '--redacted-out');
      if (redactedOut) writeFileSync(redactedOut, redactedText);
      const summaryOut = argValue(args, '--summary-out');
      if (summaryOut) writeFileSync(summaryOut, summaryText);
      process.stdout.write(observationText);
    } catch (error) {
      process.stderr.write(`vp-s29-observations.mjs: ${error.message}\n`);
      process.exit(1);
    }
  }
}

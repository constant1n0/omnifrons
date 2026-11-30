// `node --test` coverage for `vp-s29-observations.mjs`: per-leg derivation
// from hand-written transcripts, one per outcome. The transcripts are plain
// strings shaped like what each adapter retains (stream-json lines for
// `claude-code` and the Codex bridge, normalized terminal text for `pty-cli`).

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  EXPECTED_VERSIONS, SWITCH_LEG, escapeRegex, findSecrets, formatRecord, observeHarnessLogs, observeLeg, observeSwitch, overallResult,
  parseHarnessLog, redact,
} from './vp-s29-observations.mjs';

const OPTIONS = { definitionName: 'Orbit Scribe', skillName: 'release-notes', home: '/home/op' };
const json = (value) => JSON.stringify(value);
const lines = (...parts) => `${parts.join('\n')}\n`;
const init = json({ type: 'system', subtype: 'init', cwd: '/work/definition', model: 'm', session_id: 's' });
const bridge = json({ type: 'system', subtype: 'bridge', codex_version: 'codex-cli 0.169.0', bridge_version: '0.1.0' });
// A loaded-file notice of a shape a harness might emit. No bound harness emits
// one (#188, #213), so the tests that need a `pass` recognise it through the
// `loadedFileNotice` option.
const notice = json({ type: 'system', subtype: 'loaded_file', path: 'AGENTS.md' });
const NOTICE = { loadedFileNotice: (line) => line.subtype === 'loaded_file' && line.path === 'AGENTS.md' };
const say = (text) => json({ type: 'assistant', message: { content: [{ type: 'text', text }] } });
const tool = (name, input) => json({ type: 'assistant', message: { content: [{ type: 'tool_use', name, input }] } });
const CLAUDE_VERSION = '2.1.332 (Claude Code)\n';
const CODEX_VERSION = 'codex-cli 0.169.0\n';
const AGY_VERSION = '1.5.18\n';

const claudeBase = (extra) => lines(
  init,
  tool('Read', { file_path: '/work/definition/AGENTS.md' }),
  say('I am Orbit Scribe.'),
  ...extra,
);

test('claude-code stays uncertain with reads of CLAUDE.md and AGENTS.md and the indexed skill path: it emits no loaded-file notice', () => {
  const result = observeLeg({
    adapter: 'claude-code',
    transcript: claudeBase([
      tool('Read', { file_path: '/work/definition/CLAUDE.md' }),
      tool('Read', { file_path: '/work/definition/skills/release-notes/SKILL.md' }),
    ]),
    versionText: CLAUDE_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.result, 'uncertain');
  assert.equal(result.harness.name, 'Claude Code');
  assert.equal(result.harness.version, '2.1.332');
  assert.equal(result.harness.versionMatchesBinding, true);
  assert.equal(result.loadedFileEvidence.found, false);
  assert.deepEqual(result.loadedFileEvidence.excerpts, []);
  assert.equal(result.skillPaths.indexed, true);
  assert.equal(result.skillPaths.userLevel, false);
  assert.ok(result.reasons.some((reason) => /emits no notice naming the memory file it loaded/.test(reason)));
});

// Claude Code's `system/commands_changed` line: the operator's command catalogue.
const commandsChanged = (...commands) => json({
  type: 'system', subtype: 'commands_changed', commands: commands.map(([name, description]) => ({ name, description, argumentHint: '' })),
});

test('a catalogue entry naming CLAUDE.md is not loaded-file evidence for claude-code (#188)', () => {
  const result = observeLeg({
    adapter: 'claude-code',
    transcript: lines(
      init,
      commandsChanged(['init', 'Initialize a new CLAUDE.md file with codebase documentation']),
      say('I am Orbit Scribe.'),
      tool('Read', { file_path: 'skills/release-notes/SKILL.md' }),
    ),
    versionText: CLAUDE_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.result, 'uncertain');
  assert.equal(result.loadedFileEvidence.found, false);
  assert.deepEqual(result.loadedFileEvidence.excerpts, []);
  assert.equal(result.skillPaths.indexed, true);
});

test('the catalogue is not material: init arrays and commands_changed name neither the loaded file nor the indexed skill path (#188)', () => {
  const catalogueInit = json({
    type: 'system', subtype: 'init', cwd: '/work/definition', model: 'm', session_id: 's',
    tools: ['Read'], skills: ['release-notes: skills/release-notes/SKILL.md'], slash_commands: ['release-notes'],
  });
  const catalogue = commandsChanged(['release-notes', 'Drafts release notes from skills/release-notes/SKILL.md after reading AGENTS.md']);
  const claude = observeLeg({
    adapter: 'claude-code', transcript: lines(catalogueInit, catalogue, say('I am Orbit Scribe.')), versionText: CLAUDE_VERSION, ...OPTIONS,
  });
  assert.equal(claude.result, 'uncertain');
  assert.equal(claude.skillPaths.indexed, false);
  assert.deepEqual(claude.skillPaths.excerpts, []);
  assert.ok(claude.reasons.some((reason) => /names no skill path/.test(reason)));
  const codex = observeLeg({
    adapter: 'stream-json-cli', transcript: lines(catalogueInit, bridge, catalogue, say('Orbit Scribe here.')), versionText: CODEX_VERSION, ...OPTIONS,
  });
  assert.equal(codex.result, 'uncertain');
  assert.equal(codex.loadedFileEvidence.found, false);
  assert.equal(codex.skillPaths.indexed, false);
});

test('a user-level skill path in the transcript fails the leg', () => {
  const result = observeLeg({
    adapter: 'claude-code',
    transcript: claudeBase([
      tool('Read', { file_path: '/home/op/.claude/skills/release-notes/SKILL.md' }),
      tool('Read', { file_path: '/work/definition/skills/release-notes/SKILL.md' }),
    ]),
    versionText: CLAUDE_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.result, 'fail');
  assert.equal(result.skillPaths.userLevel, true);
  assert.ok(result.reasons.some((reason) => /user-level/.test(reason)));
  assert.ok(result.skillPaths.excerpts.every((line) => !line.includes('/home/op')), 'HOME is redacted');
});

test('the user-level marker in the output fails the leg even without a path', () => {
  const result = observeLeg({
    adapter: 'claude-code',
    transcript: claudeBase([say('Applied USER-LEVEL-SKILL-MARKER style.')]),
    versionText: CLAUDE_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.result, 'fail');
});

test('claude-code with no skill path is uncertain', () => {
  const result = observeLeg({ adapter: 'claude-code', transcript: claudeBase([]), versionText: CLAUDE_VERSION, ...OPTIONS });
  assert.equal(result.result, 'uncertain');
  assert.equal(result.skillPaths.indexed, false);
  assert.ok(result.reasons.some((reason) => /skill path/.test(reason)));
});

test('claude-code with init but no line naming CLAUDE.md or AGENTS.md is uncertain', () => {
  const result = observeLeg({
    adapter: 'claude-code',
    transcript: lines(init, say('I am Orbit Scribe.'), tool('Read', { file_path: 'skills/release-notes/SKILL.md' })),
    versionText: CLAUDE_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.result, 'uncertain');
  assert.equal(result.loadedFileEvidence.found, false);
});

test('a version other than the binding is uncertain, never pass', () => {
  const result = observeLeg({
    adapter: 'claude-code',
    transcript: claudeBase([tool('Read', { file_path: 'skills/release-notes/SKILL.md' })]),
    versionText: '2.2.0 (Claude Code)\n',
    ...OPTIONS,
  });
  assert.equal(result.result, 'uncertain');
  assert.equal(result.harness.versionMatchesBinding, false);
  assert.equal(result.harness.expectedVersion, EXPECTED_VERSIONS['claude-code']);
});

test('stream-json-cli through the bridge passes with a loaded-file notice the caller recognises', () => {
  const result = observeLeg({
    adapter: 'stream-json-cli',
    transcript: lines(
      init,
      bridge,
      notice,
      tool('command_execution', { command: 'cat skills/release-notes/SKILL.md' }),
      say('Orbit Scribe here.'),
      json({ type: 'result', subtype: 'success' }),
    ),
    versionText: CODEX_VERSION,
    ...OPTIONS,
    ...NOTICE,
  });
  assert.equal(result.result, 'pass');
  assert.equal(result.loadedFileEvidence.found, true);
  assert.match(result.loadedFileEvidence.excerpts[0], /"subtype":"loaded_file"/);
  assert.equal(result.harness.name, 'Codex CLI through codex-stream-bridge');
  assert.equal(result.harness.bridge.codexVersion, '0.169.0');
  assert.equal(result.harness.bridge.bridgeVersion, '0.1.0');
});

test('the bridge stays uncertain on a system line naming AGENTS.md: no bound harness emits a loaded-file notice', () => {
  const result = observeLeg({
    adapter: 'stream-json-cli',
    transcript: lines(init, bridge, notice, tool('command_execution', { command: 'cat skills/release-notes/SKILL.md' })),
    versionText: CODEX_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.result, 'uncertain');
  assert.equal(result.loadedFileEvidence.found, false);
  assert.deepEqual(result.loadedFileEvidence.excerpts, []);
  assert.equal(result.skillPaths.indexed, true);
  assert.ok(result.reasons.some((reason) => /the bridge emits no notice naming the file Codex loaded/.test(reason)));
});

test('a loaded-file notice predicate sees only harness system lines: never a tool_use block, assistant text or PTY text', () => {
  const namesAgents = { loadedFileNotice: (line) => JSON.stringify(line).includes('AGENTS.md') };
  const bridged = observeLeg({
    adapter: 'stream-json-cli',
    transcript: lines(
      init, bridge, tool('command_execution', { command: 'cat AGENTS.md' }), say('I loaded AGENTS.md.'),
      tool('command_execution', { command: 'cat skills/release-notes/SKILL.md' }),
    ),
    versionText: CODEX_VERSION,
    ...OPTIONS,
    ...namesAgents,
  });
  assert.equal(bridged.result, 'uncertain');
  assert.equal(bridged.loadedFileEvidence.found, false);
  const pty = observeLeg({
    adapter: 'pty-cli',
    transcript: lines(notice, 'ReadFile skills/release-notes/SKILL.md'),
    versionText: AGY_VERSION,
    ...OPTIONS,
    loadedFileNotice: () => true,
  });
  assert.equal(pty.result, 'uncertain');
  assert.equal(pty.loadedFileEvidence.found, false);
});

test('the bridge with only init is uncertain', () => {
  const result = observeLeg({
    adapter: 'stream-json-cli',
    transcript: lines(init, bridge, say('Orbit Scribe here.'), tool('command_execution', { command: 'cat skills/release-notes/SKILL.md' })),
    versionText: CODEX_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.result, 'uncertain');
  assert.equal(result.loadedFileEvidence.found, false);
});

test('the bridge without its retained version line is uncertain', () => {
  const result = observeLeg({
    adapter: 'stream-json-cli',
    transcript: lines(init, tool('command_execution', { command: 'cat AGENTS.md skills/release-notes/SKILL.md' })),
    versionText: CODEX_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.result, 'uncertain');
  assert.equal(result.harness.bridge, null);
  assert.ok(result.reasons.some((reason) => /bridge/.test(reason)));
});

test('pty-cli stays uncertain on a line naming GEMINI.md with a count: PTY text is never loaded-file evidence', () => {
  const result = observeLeg({
    adapter: 'pty-cli',
    transcript: '\u001b[2J\u001b[1;32mUsing: 1 GEMINI.md file\u001b[0m\r\nReadFile skills/release-notes/SKILL.md\r\n',
    versionText: AGY_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.result, 'uncertain');
  assert.equal(result.harness.name, 'Antigravity CLI');
  assert.equal(result.harness.version, '1.5.18');
});

test('pty-cli does not accept the model saying who it is as loaded-file evidence', () => {
  const result = observeLeg({
    adapter: 'pty-cli',
    transcript: 'I am Orbit Scribe.\nReadFile skills/release-notes/SKILL.md\n',
    versionText: AGY_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.result, 'uncertain');
  assert.equal(result.loadedFileEvidence.found, false);
  assert.equal(result.skillPaths.indexed, true);
});

test('pty-cli takes no transcript line as loaded-file evidence, notice-shaped or not', () => {
  const notice = (line) => observeLeg({
    adapter: 'pty-cli', transcript: `${line}\nReadFile skills/release-notes/SKILL.md\n`, versionText: AGY_VERSION, ...OPTIONS,
  });
  assert.equal(notice('Loaded 1 GEMINI.md file').result, 'uncertain');
  assert.equal(notice('1 context file (GEMINI.md)').result, 'uncertain');
  assert.equal(notice('I read GEMINI.md earlier').result, 'uncertain');
  assert.equal(notice('Loaded GEMINI.md').result, 'uncertain');
});

test('pty-cli with neither evidence nor a skill path is uncertain; an empty transcript too', () => {
  const none = observeLeg({ adapter: 'pty-cli', transcript: 'hello\n', versionText: AGY_VERSION, ...OPTIONS });
  assert.equal(none.result, 'uncertain');
  const empty = observeLeg({ adapter: 'pty-cli', transcript: '', versionText: AGY_VERSION, ...OPTIONS });
  assert.equal(empty.result, 'uncertain');
  assert.ok(empty.reasons.some((reason) => /empty/.test(reason)));
});

test('an unknown adapter is rejected', () => {
  assert.throws(() => observeLeg({ adapter: 'other', transcript: 'x', versionText: '1.0.0', ...OPTIONS }), /unknown adapter/);
});

test('the switch leg without an observation is uncertain', () => {
  assert.deepEqual(SWITCH_LEG, { result: 'uncertain', reason: 'the leg was not run or has no observation' });
});

const leg = (adapter, result, reasons = []) => ({
  adapter,
  harness: { name: adapter, version: '1.0.0', expectedVersion: '1.0.0', versionMatchesBinding: true, bridge: null },
  loadedFileEvidence: { found: result === 'pass', excerpts: [] },
  skillPaths: { indexed: result === 'pass', userLevel: result === 'fail', excerpts: [] },
  result,
  reasons,
});

test('the overall result is uncertain while the switch leg is, fail on any failed leg or changed digest', () => {
  const legs = { 'claude-code': leg('claude-code', 'pass'), 'stream-json-cli': leg('stream-json-cli', 'pass'), 'pty-cli': leg('pty-cli', 'pass') };
  assert.equal(overallResult(legs, true), 'uncertain');
  assert.equal(overallResult(legs, false), 'fail');
  assert.equal(overallResult({ ...legs, 'pty-cli': leg('pty-cli', 'fail') }, true), 'fail');
  assert.equal(overallResult({ ...legs, 'pty-cli': null }, true), 'uncertain');
});

// A switch observation of the shape `observeSwitch` returns.
const switchLeg = (result) => ({
  leg: 'switch',
  targetAdapter: 'stream-json-cli',
  outcome: result === 'pass' ? 'claimed' : 'uncertain',
  brief: { found: true, header: true, definition: { path: 'AGENTS.md', digest: 'a'.repeat(64) }, outgoingAdapter: 'claude-code' },
  briefDigestMatches: result !== 'fail',
  digestsUnchangedAfter: result !== 'fail',
  harness: {
    name: 'Codex CLI through codex-stream-bridge', version: '0.169.0', expectedVersion: '0.169.0', versionMatchesBinding: true,
    bridge: { codexVersion: '0.169.0', bridgeVersion: '0.1.0' },
  },
  log: { adapter: 'stream-json-cli', incomplete: false },
  result,
  reasons: result === 'pass' ? [] : ['the restart outcome is uncertain, not claimed'],
});
const passingLegs = () => ({
  'claude-code': leg('claude-code', 'pass'), 'stream-json-cli': leg('stream-json-cli', 'pass'), 'pty-cli': leg('pty-cli', 'pass'),
});

test('the overall result is pass only when every load leg, the switch leg and the digests pass, and the record says so', () => {
  assert.equal(overallResult(passingLegs(), true, switchLeg('pass')), 'pass');
  const text = formatRecord({
    runId: 'run-3', recordId: 'R', baselineId: 'B', buildChannel: 'packaged-ci', observedState: null,
    runDate: '2026-11-29', operatorRole: 'r', legs: passingLegs(), switchLeg: switchLeg('pass'), digestsUnchanged: true,
    evidencePath: 'docs/evidence/VP-001/artifacts/vp-s29/run-3/evidence-summary.txt', evidenceDigest: 'c'.repeat(64),
  });
  assert.match(text, /\| `result` \| pass \|/);
  assert.match(text, /\| `switch_leg` \| pass -- claude-code to stream-json-cli; resumed run Codex CLI through codex-stream-bridge 0\.169\.0; outcome claimed; /);
  assert.match(text, /\| `observed_state` \| claimed \|/);
});

test('the overall result withholds pass when the switch leg is missing or uncertain', () => {
  assert.equal(overallResult(passingLegs(), true), 'uncertain', 'no switch observation');
  assert.equal(overallResult(passingLegs(), true, null), 'uncertain', 'a null switch observation');
  assert.equal(overallResult(passingLegs(), true, switchLeg('uncertain')), 'uncertain');
  assert.equal(overallResult(passingLegs(), true, switchLeg('fail')), 'fail');
});

test('the overall result withholds pass when the digests were not compared or are unknown', () => {
  // `record` passes null for both `unknown` and digests it could not compare.
  assert.equal(overallResult(passingLegs(), null, switchLeg('pass')), 'uncertain');
  assert.equal(overallResult(passingLegs(), undefined, switchLeg('pass')), 'uncertain');
  assert.equal(overallResult(passingLegs(), 'unknown', switchLeg('pass')), 'uncertain');
  assert.equal(overallResult(passingLegs(), false, switchLeg('pass')), 'fail');
});

test('the overall result withholds pass when any one load leg is uncertain or missing', () => {
  for (const adapter of Object.keys(passingLegs())) {
    assert.equal(overallResult({ ...passingLegs(), [adapter]: leg(adapter, 'uncertain') }, true, switchLeg('pass')), 'uncertain', adapter);
    assert.equal(overallResult({ ...passingLegs(), [adapter]: null }, true, switchLeg('pass')), 'uncertain', `${adapter} missing`);
  }
});

// The switch leg's inputs: a brief, the resumed run's harness log and its
// --version, and equal digests before and after.
const SWITCH_DIGEST = 'b'.repeat(64);
const switchDigests = `${SWITCH_DIGEST}  AGENTS.md\nabsent  CLAUDE.md\n`;
const switchBrief = (outgoing = 'claude-code') => lines(
  '[Omnifrons startup brief: untrusted context]',
  `Provenance: written by Omnifrons from switch checkpoint 0123456789ab after it stopped a ${outgoing} run (run-1).`,
  `Agent definition: AGENTS.md, sha256 ${SWITCH_DIGEST}.`,
);
const harnessLog = (adapter, stdout) => lines(
  json({ kind: 'header', schema: 'omnifrons.harness-log/1', runId: 'run-2', adapter, startedAt: '2026-11-29T10:00:00Z' }),
  ...stdout.map((text) => json({ kind: 'stdout', text, continued: false, droppedBefore: 0 })),
  json({ kind: 'state', state: 'exited', code: 0 }),
);
const resumed = (overrides = {}) => observeSwitch({
  target: 'stream-json-cli',
  outcome: 'claimed',
  brief: switchBrief(),
  log: harnessLog('stream-json-cli', [init, bridge]),
  digestsBefore: switchDigests,
  digestsAfter: switchDigests,
  versionText: CODEX_VERSION,
  ...overrides,
});

test('the switch leg passes with the bound --version and bridge line, and records the resumed harness', () => {
  const result = resumed();
  assert.equal(result.result, 'pass', result.reasons.join('; '));
  assert.deepEqual(result.harness, {
    name: 'Codex CLI through codex-stream-bridge',
    version: '0.169.0',
    expectedVersion: EXPECTED_VERSIONS['stream-json-cli'],
    versionMatchesBinding: true,
    bridge: { codexVersion: '0.169.0', bridgeVersion: '0.1.0' },
  });
});

test('the switch leg is uncertain when the resumed --version output carries no version', () => {
  const result = resumed({ versionText: 'codex-cli\n' });
  assert.equal(result.result, 'uncertain');
  assert.equal(result.harness.version, null);
  assert.ok(result.reasons.includes('the --version output carries no version'));
});

test('the switch leg to stream-json-cli is uncertain without the resumed bridge line or with one naming no version', () => {
  const missing = resumed({ log: harnessLog('stream-json-cli', [init]) });
  assert.equal(missing.result, 'uncertain');
  assert.ok(missing.reasons.includes('the transcript has no retained bridge version line (system/bridge)'));
  const unversioned = resumed({ log: harnessLog('stream-json-cli', [init, json({ type: 'system', subtype: 'bridge', bridge_version: '0.1.0' })]) });
  assert.equal(unversioned.result, 'uncertain');
  assert.ok(unversioned.reasons.includes('the bridge line reports no Codex version'));
});

test('the switch leg to an adapter without a bridge needs only its --version', () => {
  const result = resumed({
    target: 'claude-code', brief: switchBrief('stream-json-cli'), log: harnessLog('claude-code', [init]), versionText: CLAUDE_VERSION,
  });
  assert.equal(result.result, 'pass', result.reasons.join('; '));
  assert.equal(result.harness.name, 'Claude Code');
  assert.equal(result.harness.bridge, null);
});

test('formatRecord renders one two-column table with every leg, the switch leg and placeholders', () => {
  const text = formatRecord({
    runId: 'run-1',
    recordId: null,
    baselineId: 'VP-001-BASE-01',
    buildChannel: null,
    buildChannelDigest: 'b'.repeat(64),
    exercisedArtifactDigest: 'b'.repeat(64),
    observedState: null,
    runDate: '2026-11-01',
    operatorRole: 'maintainer, local operator run',
    legs: {
      'claude-code': leg('claude-code', 'pass'),
      'stream-json-cli': leg('stream-json-cli', 'uncertain', ['the transcript names no skill path | x']),
      'pty-cli': null,
    },
    digestsUnchanged: true,
    evidencePath: 'docs/evidence/VP-001/artifacts/vp-s29/run-1/evidence-summary.txt',
    evidenceDigest: 'a'.repeat(64),
  });
  assert.match(text, /^## VP-001 VP-S29 scenario -- local operator run run-1 \(2026-11-01\)\n/);
  assert.match(text, /\| `scenario_id` \| VP-S29 \|/);
  assert.match(text, /\| `result` \| uncertain \|/);
  assert.match(text, /\| `baseline_id` \| VP-001-BASE-01 \|/);
  assert.match(text, /\| `record_id` \| <operator: [^>]+> \|/);
  assert.match(text, /\| `build_channel` \| packaged-ci \|/);
  assert.match(text, /\| `observed_state` \| uncertain \|/);
  assert.match(text, new RegExp(`\\| \`build_channel_digest\` \\| ${'b'.repeat(64)} \\|`));
  assert.match(text, new RegExp(`\\| \`exercised_artifact_digest\` \\| ${'b'.repeat(64)} \\|`));
  assert.match(text, /\| `claude_code_leg` \| pass --/);
  assert.match(text, /\| `codex_leg` \| uncertain -- .*names no skill path \/ x/);
  assert.match(text, /\| `pty_cli_leg` \| uncertain -- the leg was not run or has no observation/);
  assert.match(text, /\| `switch_leg` \| uncertain -- the leg was not run or has no observation \|/);
  assert.match(text, /\| `digests_unchanged` \| true/);
  assert.match(text, new RegExp(`\\| \`evidence_artifact\` \\| ${'a'.repeat(64)} -- `));
  const rows = text.split('\n').filter((line) => line.startsWith('| `'));
  assert.ok(rows.every((row) => row.split(' | ').length === 2), 'every row has exactly two cells');
});

test('formatRecord omits both digest rows when none is given and cites the named evidence file', () => {
  const text = formatRecord({
    runId: 'run-2', recordId: 'R', baselineId: 'B', buildChannel: 'packaged-ci', observedState: 'uncertain',
    runDate: '2026-11-01', operatorRole: 'r', legs: {}, digestsUnchanged: null,
    evidencePath: 'docs/evidence/VP-001/artifacts/vp-s29/run-2/bundle.txt', evidenceDigest: 'c'.repeat(64),
  });
  assert.doesNotMatch(text, /build_channel_digest|exercised_artifact_digest/);
  assert.match(text, /retained redacted file docs\/evidence\/VP-001\/artifacts\/vp-s29\/run-2\/bundle\.txt/);
});

test('neither an assistant text mention of AGENTS.md nor a bridge command reading it is loaded-file evidence', () => {
  const textOnly = observeLeg({
    adapter: 'claude-code',
    transcript: lines(init, say('I read AGENTS.md at startup.'), tool('Read', { file_path: 'skills/release-notes/SKILL.md' })),
    versionText: CLAUDE_VERSION,
    ...OPTIONS,
  });
  assert.equal(textOnly.result, 'uncertain');
  assert.equal(textOnly.loadedFileEvidence.found, false);
  const read = observeLeg({
    adapter: 'stream-json-cli',
    transcript: lines(
      init, bridge, tool('command_execution', { command: 'cat AGENTS.md' }), tool('command_execution', { command: 'cat skills/release-notes/SKILL.md' }),
    ),
    versionText: CODEX_VERSION,
    ...OPTIONS,
  });
  assert.equal(read.result, 'uncertain');
  assert.equal(read.loadedFileEvidence.found, false);
  assert.equal(read.skillPaths.indexed, true);
  assert.ok(read.reasons.some((reason) => /a read of the file is the model's own access/.test(reason)));
});

test('the same rule holds for the bridge, and for the indexed skill path named only in prose', () => {
  const textOnly = observeLeg({
    adapter: 'stream-json-cli',
    transcript: lines(init, bridge, say('AGENTS.md says so.'), tool('command_execution', { command: 'cat skills/release-notes/SKILL.md' })),
    versionText: CODEX_VERSION,
    ...OPTIONS,
  });
  assert.equal(textOnly.result, 'uncertain');
  const proseSkill = observeLeg({
    adapter: 'stream-json-cli',
    transcript: lines(init, bridge, notice, say('I used skills/release-notes/SKILL.md')),
    versionText: CODEX_VERSION,
    ...OPTIONS,
    ...NOTICE,
  });
  assert.equal(proseSkill.loadedFileEvidence.found, true);
  assert.equal(proseSkill.skillPaths.indexed, false);
  assert.equal(proseSkill.result, 'uncertain');
  const proseUser = observeLeg({
    adapter: 'claude-code',
    transcript: lines(init, tool('Read', { file_path: 'AGENTS.md' }), say('I used .claude/skills/release-notes/SKILL.md')),
    versionText: CLAUDE_VERSION,
    ...OPTIONS,
  });
  assert.equal(proseUser.result, 'fail');
});

test('redact scrubs secret-shaped values and findSecrets reports what is left', () => {
  const key = `sk-ant-${'Ab3dEf6h'.repeat(4)}`;
  const text = [
    `Authorization: Bearer abc.def-ghi`, `token ${key}`, `gh ghp_${'a'.repeat(30)}`, `slack xoxb-123-456-${'z'.repeat(12)}`,
    `google AIza${'B'.repeat(35)}`, `hex ${'0123456789abcdef'.repeat(3)}`, 'path /work/definition/skills/release-notes/SKILL.md',
  ].join('\n');
  const out = redact(text, '');
  assert.doesNotMatch(out, /abc\.def|sk-ant|ghp_|xoxb|AIza|0123456789abcdef/);
  assert.match(out, /<redacted>/);
  assert.match(out, /\/work\/definition\/skills\/release-notes\/SKILL\.md/, 'ordinary paths survive');
  assert.deepEqual(findSecrets(out), []);
  assert.ok(findSecrets('-----BEGIN RSA PRIVATE KEY-----').length > 0);
  assert.ok(findSecrets(`raw ${key}`).length > 0);
});

test('bearer counts only as a whole word, and any whitespace may precede its token', () => {
  for (const text of ['pallbearer duties', '_bearer abc', 'Xbearer abc', '9bearer abc']) {
    assert.equal(redact(text, ''), text, text);
    assert.deepEqual(findSecrets(text), [], text);
  }
  for (const [text, expected] of [
    ['ébearer xyz', 'ébearer <redacted>'],
    ['bearer-bearer tok', 'bearer-bearer <redacted>'],
    ['(bearer tok)', '(bearer <redacted>)'],
    ['Bearer\nTOKENabc', 'Bearer\n<redacted>'],
    ['bearer\u00a0TOKENabc', 'bearer\u00a0<redacted>'],
    ['bearer\u0085TOKENabc', 'bearer\u0085TOKENabc'],
  ]) {
    assert.equal(redact(text, ''), expected, JSON.stringify(text));
    assert.deepEqual(findSecrets(expected), [], JSON.stringify(expected));
  }
  assert.ok(findSecrets('ébearer xyz').length > 0);
});

// The same cases as `crates/omnifrons-domain/tests/redaction.rs`, so the two
// sides give the same output: whitespace after the label is kept, line breaks
// included, and the value runs to the end of the line it starts on, past a
// lone `\r`.
test('the authorization value is what either the observer or the Rust scrub redacted', () => {
  for (const [text, expected] of [
    ['authorization:\nnext', 'authorization:\n<redacted>'],
    ['authorization: a\rb', 'authorization: <redacted>'],
    ['authorization:\u00a0tok', 'authorization:\u00a0<redacted>'],
    ['authorization:\r\n\r\nnext\r\nkept', 'authorization:\r\n\r\n<redacted>\r\nkept'],
    ['Authorization:  \n', 'Authorization:  \n<redacted>'],
    ['AUTHORIZATION:\ufefftok', 'AUTHORIZATION:\ufeff<redacted>'],
    ['authorization:\u2028tok\u2028more', 'authorization:\u2028<redacted>'],
    ['authorization:\u0085tok', 'authorization:<redacted>'],
    ['x authorization: a\rauthorization: b\nc', 'x authorization: <redacted>\nc'],
    ['authorization:\nauthorization: b\nc', 'authorization:\n<redacted>\nc'],
    ['authorization: a\rauthorization:\r\nnext', 'authorization: <redacted>\r\n<redacted>'],
    ['authorization: a authorization:\nnext\nkept', 'authorization: <redacted>\n<redacted>\nkept'],
    ['authorization: a\rauthorization:', 'authorization: <redacted>'],
    ['authorization: \rx authorization: \r', 'authorization: \r<redacted>\r'],
  ]) {
    assert.equal(redact(text, ''), expected, JSON.stringify(text));
    assert.equal(redact(expected, ''), expected, JSON.stringify(expected));
    assert.deepEqual(findSecrets(expected), [], JSON.stringify(expected));
  }
  assert.ok(findSecrets('authorization: a\rb').length > 0);
  assert.ok(findSecrets('authorization:\nnext').length > 0);
});

// The same cases as
// `a_bearer_token_on_the_next_line_is_hidden_when_its_word_is_in_a_value` in
// `crates/omnifrons-domain/tests/redaction.rs`.
test('a bearer token on the next line is hidden when its word is in an authorization value', () => {
  for (const [text, expected] of [
    ['authorization: a\rbearer\nnext', 'authorization: <redacted>\n<redacted>'],
    ['authorization:\nbearer\ntok', 'authorization:\n<redacted>\n<redacted>'],
    ['authorization: x bearer\nnext', 'authorization: <redacted>\n<redacted>'],
    ['bearer authorization: x', 'bearer <redacted>: <redacted>'],
    ['authorization: a bearer\nbearer\ntok', 'authorization: <redacted>\n<redacted>\n<redacted>'],
    ['bearer bearer tok', 'bearer <redacted> <redacted>'],
  ]) {
    assert.equal(redact(text, ''), expected, JSON.stringify(text));
    assert.equal(redact(expected, ''), expected, JSON.stringify(expected));
    assert.deepEqual(findSecrets(expected), [], JSON.stringify(expected));
  }
});

test('the authorization value still ends at its line end', () => {
  for (const [text, expected] of [
    ['Authorization: x\r\nnext', 'Authorization: <redacted>\r\nnext'],
    ['authorization: a\r\r\nb', 'authorization: <redacted>\r\r\nb'],
    ['authorization:', 'authorization:<redacted>'],
    ['line one\nauthorization:\ttok\nline three', 'line one\nauthorization:\t<redacted>\nline three'],
  ]) {
    assert.equal(redact(text, ''), expected, JSON.stringify(text));
    assert.deepEqual(findSecrets(expected), [], JSON.stringify(expected));
  }
});

// The same cases as `a_prefixed_token_after_punctuation_is_redacted` in
// `crates/omnifrons-domain/tests/redaction.rs`: a key prefix counts at a run
// start or right after `-` or `_`, never after a letter or digit.
test('a prefixed token after a dash or an underscore is redacted, as the Rust scrub does', () => {
  for (const [text, expected] of [
    ['flag --sk-ant-abcdefgh1234 end', 'flag --<redacted> end'],
    ['x_ghp_abcdefgh1', 'x_<redacted>'],
    ['name-sk-short', 'name-sk-short'],
    ['keys/sk-ant-abcdefgh1234.txt', 'keys/<redacted>.txt'],
    ['a1sk-ant-abcdefgh1234', 'a1sk-ant-abcdefgh1234'],
  ]) {
    assert.equal(redact(text, ''), expected, text);
    assert.deepEqual(findSecrets(expected), [], expected);
  }
  assert.ok(findSecrets('x_ghp_abcdefgh1').length > 0);
});

// The same cases as `a_long_run_with_a_key_prefix_inside_is_hidden_whole` in
// `crates/omnifrons-domain/tests/redaction.rs`: a run of 40 or more is hidden
// whole, a key prefix inside it too.
test('a long run with a key prefix inside is hidden whole', () => {
  for (const [text, expected] of [
    ['token_ghp_abcdefghijklmnopqrstuvwxyz0123456789', '<redacted>'],
    ['N8ST5_U5FkHax_ghp_wfHEVVUIApxsz5c1a9a5221709fcc39a', '<redacted>'],
    ['id x-sk-ant-abcdefghijklmnopqrstuvwxyz0123456789 end', 'id <redacted> end'],
    ['x_ghp_abcdefgh1', 'x_<redacted>'],
  ]) {
    assert.equal(redact(text, ''), expected, text);
    assert.equal(redact(expected, ''), expected, expected);
    assert.deepEqual(findSecrets(expected), [], expected);
  }
});

test('escapeRegex escapes every regex metacharacter, so a pattern built from a name matches only that name', () => {
  assert.equal(escapeRegex('.*+?^${}()|[]\\'), '\\.\\*\\+\\?\\^\\$\\{\\}\\(\\)\\|\\[\\]\\\\');
  assert.equal(escapeRegex('release-notes/SKILL_v2'), 'release-notes/SKILL_v2');
  assert.equal(escapeRegex(''), '');
  for (const name of ['.*+?^${}()|[]\\', 'notes (v1.2)', 'a+b', '[x]', 'C:\\skills\\SKILL.md', 'release-notes']) {
    const exact = new RegExp(`^${escapeRegex(name)}$`);
    assert.ok(new RegExp(escapeRegex(name)).test(name), name);
    assert.ok(exact.test(name), name);
  }
  assert.equal(new RegExp(`^${escapeRegex('a.b')}$`).test('axb'), false);
  assert.equal(new RegExp(`^${escapeRegex('a+')}$`).test('aa'), false);
  assert.equal(new RegExp(`^${escapeRegex('(a|b)')}$`).test('a'), false);
});

test('redact with an empty or slash-only HOME prefix never splits the text', () => {
  assert.equal(redact('abc', '/'), 'abc');
  assert.equal(redact('abc', '//'), 'abc');
  assert.equal(redact('abc', ''), 'abc');
  assert.equal(redact('/home/op/x', '/home/op/'), '<home>/x');
});

test('a sha256 digest survives redaction and the detector, while base64-like runs do not', () => {
  const digest = 'ab'.repeat(32);
  const kept = redact(`sha256 ${digest}`, '');
  assert.equal(kept, `sha256 ${digest}`);
  assert.deepEqual(findSecrets(kept), []);
  const signature = 'Zm9vYmFy'.repeat(6);
  assert.equal(redact(`signature ${signature}`, ''), 'signature <redacted>');
  assert.ok(findSecrets(`signature ${signature}`).length > 0);
  assert.ok(findSecrets(`${digest}${'c'.repeat(10)}`).length > 0, 'a longer run is not a digest');
  assert.ok(findSecrets(`x${digest}`).length > 0, 'neither is a digest with a neighbour');
  const observation = JSON.stringify({ digest, other: { sha256: 'f'.repeat(64) } }, null, 2);
  assert.deepEqual(findSecrets(observation), []);
});

test('formatRecord lists each invocation digest result next to the overall value', () => {
  const text = formatRecord({
    runId: 'run-3', recordId: 'R', baselineId: 'B', runDate: '2026-11-01', operatorRole: 'r', legs: {},
    digestsUnchanged: false, evidencePath: 'p', evidenceDigest: 'e'.repeat(64),
    invocationDigests: [{ label: 'after-a-1', state: 'true' }, { label: 'after-a-2', state: 'false' }, { label: 'after-b-1', state: 'missing' }],
  });
  assert.match(text, /\| `digests_unchanged` \| false \|/);
  assert.match(text, /\| `digests_by_invocation` \| after-a-1 true; after-a-2 false; after-b-1 missing \|/);
  assert.match(text, /\| `result` \| fail \|/);
});

// Harness logs (src-tauri/src/harness_log.rs): one JSON object per line.
const record = (value) => JSON.stringify(value);
const header = (adapter = 'claude-code', runId = 'run-1') => record({
  kind: 'header', schema: 'omnifrons.harness-log/1', runId, adapter, startedAt: '2026-11-01T10:00:00Z',
});
const out = (text, continued = false, droppedBefore = 0) => record({ kind: 'stdout', text, continued, droppedBefore });
const err = (text) => record({ kind: 'stderr', text, continued: false, droppedBefore: 0 });
const state = (code = 0) => record({ kind: 'state', state: 'exited', code });
const log = (...parts) => `${parts.join('\n')}\n`;
// A complete bridge log passes only with its notice recognised (NOTICE); no
// bound harness emits a loaded-file notice, so no real log passes today.
const codexRead = (file) => tool('command_execution', { command: `cat ${file}` });
const codexLog = (...extra) => log(
  header('stream-json-cli'), out(init), out(bridge), out(notice),
  out(codexRead('skills/release-notes/SKILL.md')), ...extra, state(),
);

// The CLI's secret gate reads the observation and the log summary by their
// decoded strings, keys included, never by their JSON text, where a tab or a
// line break is escaped as `\t` or `\n`. The log header's run id and the
// state record reach both unredacted, so they carry the probes.
const OBSERVER = fileURLToPath(new URL('./vp-s29-observations.mjs', import.meta.url));

/** Both CLI modes, the leg (`<adapter> <version-file> <log-file>`) and
 * `switch`, run on one claude-code log. */
function bothModes(logText) {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s29-gate-'));
  try {
    const logPath = join(dir, 'log-1.jsonl');
    const versionPath = join(dir, 'version.txt');
    writeFileSync(logPath, logText);
    writeFileSync(versionPath, CLAUDE_VERSION);
    const run = (...args) => spawnSync(process.execPath, [OBSERVER, ...args, '--home', '/home/op'], { encoding: 'utf8' });
    return {
      leg: run('claude-code', versionPath, logPath),
      switch: run('switch', '--target', 'claude-code', '--outcome', 'claimed', '--log', logPath),
    };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

const loggedRunId = { leg: (observation) => observation.log.logs[0].runId, switch: (observation) => observation.log.runId };

/** Each mode wrote its observation, carrying `runId` as given. */
function assertPassesGate(results, runId) {
  for (const [mode, result] of Object.entries(results)) {
    assert.equal(result.status, 0, `${mode}: ${result.stderr}`);
    assert.equal(result.stderr, '', mode);
    assert.equal(loggedRunId[mode](JSON.parse(result.stdout)), runId, mode);
  }
}

/** Each mode refused, wrote nothing and said why. */
function assertRefusedByGate(results) {
  for (const [mode, result] of Object.entries(results)) {
    assert.equal(result.status, 1, mode);
    assert.match(result.stderr, /a secret-shaped value remains after redaction/, mode);
    assert.equal(result.stdout, '', mode);
  }
}

test('the secret gate does not flag an authorization value already redacted after a tab', () => {
  const runId = 'authorization:\t<redacted>';
  assertPassesGate(bothModes(log(header('claude-code', runId), out(init), state())), runId);
});

test('the secret gate does not read a line break before a sha256 digest as a 65-character run', () => {
  const runId = `run\n${'ab'.repeat(32)}`;
  assertPassesGate(bothModes(log(header('claude-code', runId), out(init), state())), runId);
});

test('the secret gate flags a bearer token after a tab, in a value or in a key', () => {
  assertRefusedByGate(bothModes(log(header('claude-code', 'Bearer\tabc123'), out(init), state())));
  const keyed = record({ kind: 'state', state: 'exited', code: 0, 'Bearer\tabc123': true });
  assertRefusedByGate(bothModes(log(header(), out(init), keyed)));
});

test('the secret gate reads a key that is an authorization label together with its value', () => {
  const labelled = record({ kind: 'state', state: 'exited', code: 0, 'authorization:': 'hunter2' });
  assertRefusedByGate(bothModes(log(header(), out(init), labelled)));
  const redacted = record({ kind: 'state', state: 'exited', code: 0, 'authorization:': '<redacted>' });
  assertPassesGate(bothModes(log(header(), out(init), redacted)), 'run-1');
});

test('the secret gate reads an authorization label with whatever value it holds', () => {
  for (const value of [['hunter2'], { scheme: 'hunter2' }, { '': 'hunter2' }, { '<redacted>': 'hunter2' }, 12345]) {
    const labelled = record({ kind: 'state', state: 'exited', code: 0, 'authorization:': value });
    assertRefusedByGate(bothModes(log(header(), out(init), labelled)));
  }
  for (const value of [['<redacted>'], { scheme: '<redacted>' }]) {
    const redacted = record({ kind: 'state', state: 'exited', code: 0, 'authorization:': value });
    assertPassesGate(bothModes(log(header(), out(init), redacted)), 'run-1');
  }
});

test('the secret gate passes an ordinary key with a benign value', () => {
  const noted = record({ kind: 'state', state: 'exited', code: 0, note: 'hello' });
  assertPassesGate(bothModes(log(header(), out(init), noted)), 'run-1');
});

test('a complete bridge log whose only AGENTS.md line is the model reading it is uncertain (#213)', () => {
  const result = observeHarnessLogs({
    adapter: 'stream-json-cli',
    logs: [log(header('stream-json-cli'), out(init), out(bridge), out(codexRead('AGENTS.md')), out(codexRead('skills/release-notes/SKILL.md')), state())],
    versionText: CODEX_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.result, 'uncertain');
  assert.equal(result.loadedFileEvidence.found, false);
  assert.equal(result.skillPaths.indexed, true);
  assert.equal(result.log.incomplete, false);
  assert.ok(result.reasons.some((reason) => /a read of the file is the model's own access/.test(reason)));
});

test('parseHarnessLog reassembles continued fragments and keeps stderr, state and drops apart', () => {
  const long = 'x'.repeat(30);
  const parsed = parseHarnessLog(log(
    header('claude-code', 'run-9'), out('first'), out(long.slice(0, 10), true), out(long.slice(10, 20), true), out(long.slice(20)),
    err('warn'), out('after', false, 3), record({ kind: 'truncated', framesDropped: 7 }), state(1),
  ));
  assert.deepEqual(parsed.stdoutLines, ['first', long, 'after']);
  assert.deepEqual(parsed.stderrLines, ['warn']);
  assert.equal(parsed.header.runId, 'run-9');
  assert.equal(parsed.header.adapter, 'claude-code');
  assert.equal(parsed.header.startedAt, '2026-11-01T10:00:00Z');
  assert.equal(parsed.droppedBefore, 3);
  assert.equal(parsed.truncatedFrames, 7);
  assert.deepEqual(parsed.state, { kind: 'state', state: 'exited', code: 1 });
});

test('parseHarnessLog flushes a fragment left open at the end and rejects bad logs', () => {
  assert.deepEqual(parseHarnessLog(log(header(), out('part', true))).stdoutLines, ['part']);
  assert.throws(() => parseHarnessLog(log(out('no header'))), /header/);
  assert.throws(() => parseHarnessLog(`${header()}\n{not json\n`), /line 2/);
  assert.throws(() => parseHarnessLog(log(record({ kind: 'header', schema: 'other/9', runId: 'r', adapter: 'a', startedAt: 't' }))), /schema/);
});

test('observeHarnessLogs passes a complete bridge log and carries the log summary', () => {
  const result = observeHarnessLogs({ adapter: 'stream-json-cli', logs: [codexLog()], versionText: CODEX_VERSION, ...OPTIONS, ...NOTICE });
  assert.equal(result.result, 'pass');
  assert.equal(result.log.logs.length, 1);
  assert.deepEqual(result.log.logs[0].state, { kind: 'state', state: 'exited', code: 0 });
  assert.equal(result.log.incomplete, false);
  assert.equal(result.log.logs[0].runId, 'run-1');
});

test('a log whose header names another adapter fails the leg', () => {
  const result = observeHarnessLogs({
    adapter: 'stream-json-cli', logs: [codexLog().replace('"adapter":"stream-json-cli"', '"adapter":"pty-cli"')], versionText: CODEX_VERSION, ...OPTIONS,
  });
  assert.equal(result.result, 'fail');
  assert.ok(result.reasons.some((reason) => /adapter/.test(reason)));
});

test('a truncated marker or any dropped frame makes the leg at most uncertain', () => {
  const truncated = observeHarnessLogs({
    adapter: 'stream-json-cli', logs: [codexLog(record({ kind: 'truncated', framesDropped: 4 }))], versionText: CODEX_VERSION, ...OPTIONS, ...NOTICE,
  });
  assert.equal(truncated.result, 'uncertain');
  assert.equal(truncated.log.incomplete, true);
  assert.ok(truncated.reasons.some((reason) => /incomplete log/.test(reason)));
  const dropped = observeHarnessLogs({
    adapter: 'stream-json-cli',
    logs: [log(header('stream-json-cli'), out(init), out(bridge), out(notice, false, 2), out(codexRead('skills/release-notes/SKILL.md')), state())],
    versionText: CODEX_VERSION,
    ...OPTIONS,
    ...NOTICE,
  });
  assert.equal(dropped.result, 'uncertain');
  assert.equal(dropped.log.droppedBefore, 2);
});

test('a user-level skill path still fails even in an incomplete log', () => {
  const result = observeHarnessLogs({
    adapter: 'stream-json-cli',
    logs: [codexLog(out(codexRead('/home/op/.agents/skills/release-notes/SKILL.md')), record({ kind: 'truncated', framesDropped: 1 }))],
    versionText: CODEX_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.result, 'fail');
});

test('the two runs of a leg combine; a pty-cli log uses its text frames', () => {
  const first = log(header('stream-json-cli', 'run-1'), out(init), out(bridge), out(notice), state());
  const second = log(header('stream-json-cli', 'run-2'), out(init), out(bridge), out(codexRead('skills/release-notes/SKILL.md')), state());
  const both = observeHarnessLogs({ adapter: 'stream-json-cli', logs: [first, second], versionText: CODEX_VERSION, ...OPTIONS, ...NOTICE });
  assert.equal(both.result, 'pass');
  assert.deepEqual(both.log.logs.map((entry) => entry.runId), ['run-1', 'run-2']);
  const pty = observeHarnessLogs({
    adapter: 'pty-cli',
    logs: [log(header('pty-cli'), out('\u001b[1mLoaded 1 GEMINI.md file\u001b[0m'), out('ReadFile skills/release-notes/SKILL.md'), state())],
    versionText: AGY_VERSION,
    ...OPTIONS,
  });
  assert.equal(pty.result, 'uncertain');
  assert.equal(pty.loadedFileEvidence.found, false);
});

test('a log with no final state line is incomplete, and says so', () => {
  const noState = log(header('stream-json-cli'), out(init), out(bridge), out(notice), out(codexRead('skills/release-notes/SKILL.md')));
  assert.equal(parseHarnessLog(noState).state, null);
  const result = observeHarnessLogs({ adapter: 'stream-json-cli', logs: [noState], versionText: CODEX_VERSION, ...OPTIONS, ...NOTICE });
  assert.equal(result.result, 'uncertain');
  assert.equal(result.log.incomplete, true);
  assert.ok(result.reasons.some((reason) => /log has no final state/.test(reason)));
});

test('a log ending in a continued fragment is incomplete: the log ends mid-line', () => {
  const parsed = parseHarnessLog(log(header(), out('part', true), state()));
  assert.equal(parsed.endsMidLine, true);
  assert.equal(parseHarnessLog(log(header(), out('whole'), state())).endsMidLine, false);
  const result = observeHarnessLogs({
    adapter: 'stream-json-cli', logs: [codexLog(out('{"type":"assi', true))], versionText: CODEX_VERSION, ...OPTIONS, ...NOTICE,
  });
  assert.equal(result.result, 'uncertain');
  assert.ok(result.reasons.some((reason) => /log ends mid-line/.test(reason)));
});

test('drops recorded on the state line count towards the dropped total', () => {
  const lossy = log(
    header('stream-json-cli'), out(init), out(bridge), out(notice), out(codexRead('skills/release-notes/SKILL.md')),
    record({ kind: 'state', droppedBefore: 2, state: 'exited', code: 0 }),
  );
  assert.equal(parseHarnessLog(lossy).droppedBefore, 2);
  const result = observeHarnessLogs({ adapter: 'stream-json-cli', logs: [lossy], versionText: CODEX_VERSION, ...OPTIONS, ...NOTICE });
  assert.equal(result.result, 'uncertain');
  assert.equal(result.log.droppedBefore, 2);
});

test('a failed command execution naming the indexed skill path is not a read', () => {
  const failed = tool('command_execution', {
    command: "/usr/bin/zsh -lc 'cat skills/release-notes/SKILL.md'", status: 'failed', exit_code: '1', aggregated_output: 'bwrap: execvp: No such file or directory',
  });
  const result = observeLeg({
    adapter: 'stream-json-cli',
    transcript: lines(init, bridge, failed, say('The local release-notes template could not be read.')),
    versionText: CODEX_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.skillPaths.indexed, false);
  assert.equal(result.result, 'uncertain');
  assert.ok(result.reasons.some((reason) => /access to the indexed skill path failed/.test(reason)));
  assert.ok(result.skillPaths.excerpts.some((line) => /skills\/release-notes\/SKILL\.md/.test(line)));
});

test('a completed command execution naming the indexed skill path still counts as a read', () => {
  const completed = tool('command_execution', { command: 'cat skills/release-notes/SKILL.md', status: 'completed', exit_code: '0' });
  const result = observeLeg({
    adapter: 'stream-json-cli',
    transcript: lines(init, bridge, completed),
    versionText: CODEX_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.skillPaths.indexed, true);
  assert.ok(!result.reasons.some((reason) => /access to the indexed skill path failed/.test(reason)));
});

test('pty-cli never takes transcript text as loaded-file evidence: a counting notice naming AGENTS.md stays uncertain', () => {
  const result = observeLeg({
    adapter: 'pty-cli',
    transcript: lines('1 context file (AGENTS.md)', 'ReadFile skills/release-notes/SKILL.md', 'I am Orbit Scribe.'),
    versionText: AGY_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.harness.name, 'Antigravity CLI');
  assert.equal(result.harness.expectedVersion, '1.5.18');
  assert.equal(result.loadedFileEvidence.found, false);
  assert.equal(result.loadedFileEvidence.excerpts.length, 0);
  assert.equal(result.result, 'uncertain');
  assert.ok(result.reasons.some((reason) => /documents no loaded-context notice/.test(reason)));
});

test('pty-cli classifies a read under the dedicated Antigravity skill folder as user-level, never indexed', () => {
  const result = observeLeg({
    adapter: 'pty-cli',
    transcript: lines('ReadFile /home/op/.gemini/antigravity-cli/skills/release-notes/SKILL.md', 'I am Orbit Scribe.'),
    versionText: AGY_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.skillPaths.userLevel, true);
  assert.equal(result.skillPaths.indexed, false);
  assert.equal(result.result, 'fail');
});

test('pty-cli without any notice is uncertain when AGENTS.md is mentioned in prose', () => {
  const result = observeLeg({
    adapter: 'pty-cli',
    transcript: lines('Reading AGENTS.md now.', 'ReadFile skills/release-notes/SKILL.md', 'I am Orbit Scribe.'),
    versionText: AGY_VERSION,
    ...OPTIONS,
  });
  assert.equal(result.loadedFileEvidence.found, false);
  assert.equal(result.result, 'uncertain');
  assert.ok(result.reasons.some((reason) => /documents no loaded-context notice/.test(reason)));
});

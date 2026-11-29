// `node --test` coverage for `vp-s29-linux.sh`'s pure modes (`--help`,
// `fixture`, `digests`, `compare`, `observe`, `observe-switch`, `record`) over a temp directory.
// No harness, app or network is involved. Linux-only (`sha256sum`).

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import {
  chmodSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, symlinkSync, unlinkSync, writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const SCRIPT = join(HERE, 'vp-s29-linux.sh');
const IS_ROOT = process.getuid?.() === 0;
const LINUX_ONLY = process.platform === 'linux' ? {} : { skip: 'vp-s29-linux.sh needs GNU sha256sum (Linux only)' };

const unreadableTest = process.platform !== 'linux' ? LINUX_ONLY : { skip: IS_ROOT ? 'root reads everything' : false };

function withDir(run) {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s29-linux-'));
  try {
    return run(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

function sh(args, env = {}) {
  const result = spawnSync('bash', [SCRIPT, ...args], {
    encoding: 'utf8', env: { PATH: process.env.PATH, ...env }, timeout: 30_000,
  });
  return { status: result.status, stdout: result.stdout, stderr: result.stderr };
}

const frame = (kind, text) => JSON.stringify({ kind, text, continued: false, droppedBefore: 0 });
// A harness log (src-tauri/src/harness_log.rs) holding `stdoutLines`, written to `file`.
function writeLog(file, adapter, stdoutLines, extra = []) {
  const header = JSON.stringify({ kind: 'header', schema: 'omnifrons.harness-log/1', runId: 'run-1', adapter, startedAt: '2026-11-01T10:00:00Z' });
  const state = JSON.stringify({ kind: 'state', state: 'exited', code: 0 });
  writeFileSync(file, `${[header, ...stdoutLines.map((line) => frame('stdout', line)), ...extra, state].join('\n')}\n`);
}

function prepared(dir) {
  const runDir = join(dir, 'run');
  const root = join(dir, 'definition');
  const home = join(dir, 'home');
  const env = { VP_S29_RUN_ID: 'test-run', VP_S29_RUN_DIR: runDir, VP_S29_ROOT: root, VP_S29_HOME: home };
  const result = sh(['fixture'], env);
  assert.equal(result.status, 0, result.stderr);
  return { runDir, root, home, env };
}

test('--help prints the modes and exits 0; no mode and an unknown mode exit 2', LINUX_ONLY, () => {
  const help = sh(['--help']);
  assert.equal(help.status, 0);
  for (const mode of ['fixture', 'digests', 'compare', 'observe', 'observe-switch', 'record']) assert.match(help.stdout, new RegExp(mode));
  const helpLines = help.stdout.trimEnd().split('\n');
  assert.equal(helpLines[0], 'Usage: vp-s29-linux.sh --help');
  assert.match(helpLines.at(-1), /^Exit: 0 ok;/);
  assert.equal(sh([]).status, 2);
  assert.equal(sh(['launch']).status, 2);
});

test('fixture writes the definition root, the user-level skills under HOME and fixture.json', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, root, home } = prepared(dir);
    assert.ok(existsSync(join(root, 'skills', 'release-notes', 'SKILL.md')));
    assert.ok(existsSync(join(home, '.claude', 'skills', 'release-notes', 'SKILL.md')));
    const manifest = JSON.parse(readFileSync(join(runDir, 'private', 'fixture.json'), 'utf8'));
    assert.equal(manifest.skillName, 'release-notes');
    assert.equal(readFileSync(join(runDir, 'private', '.gitignore'), 'utf8'), '*\n!.gitignore\n');
    assert.equal(existsSync(join(runDir, 'fixture.json')), false);
  });
});

test('digests then compare: unchanged exits 0; an edited SKILL.md, a new GEMINI.md or a removal exit 1', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, root, env } = prepared(dir);
    writeFileSync(join(root, 'AGENTS.md'), 'canonical\n');
    assert.equal(sh(['digests', 'before'], env).status, 0);
    const before = readFileSync(join(runDir, 'digests-before.txt'), 'utf8');
    assert.match(before, /^[0-9a-f]{64} {2}AGENTS\.md$/m);
    assert.match(before, /^[0-9a-f]{64} {2}skills\/release-notes\/SKILL\.md$/m);
    assert.match(before, /^absent {2}GEMINI\.md$/m);
    assert.match(before, /^absent {2}\.agents\/skills$/m);
    assert.match(before, /^absent {2}\.gemini\/skills$/m);
    assert.doesNotMatch(before, new RegExp(dir), 'no absolute path in a digest file');

    mkdirSync(join(root, '.omnifrons'));
    writeFileSync(join(root, '.omnifrons', 'state.json'), '{}');
    assert.equal(sh(['digests', 'after'], env).status, 0);
    const same = sh(['compare', join(runDir, 'digests-before.txt'), join(runDir, 'digests-after.txt')]);
    assert.equal(same.status, 0, '.omnifrons changes are not digested');

    writeFileSync(join(root, 'skills', 'release-notes', 'SKILL.md'), 'edited\n');
    sh(['digests', 'edited'], env);
    const edited = sh(['compare', join(runDir, 'digests-before.txt'), join(runDir, 'digests-edited.txt')]);
    assert.equal(edited.status, 1);
    assert.match(edited.stdout, /SKILL\.md/);

    writeFileSync(join(root, 'AGENTS.md'), 'canonical\n');
    writeFileSync(join(root, 'GEMINI.md'), 'wrapper\n');
    sh(['digests', 'wrapper'], env);
    assert.equal(sh(['compare', join(runDir, 'digests-before.txt'), join(runDir, 'digests-wrapper.txt')]).status, 1);

    rmSync(join(root, 'AGENTS.md'));
    sh(['digests', 'gone'], env);
    assert.equal(sh(['compare', join(runDir, 'digests-before.txt'), join(runDir, 'digests-gone.txt')]).status, 1);
  });
});

test('compare and digests refuse bad arguments with exit 2', LINUX_ONLY, () => {
  withDir((dir) => {
    assert.equal(sh(['compare', join(dir, 'nope-a'), join(dir, 'nope-b')]).status, 2);
    assert.equal(sh(['digests'], { VP_S29_RUN_DIR: dir, VP_S29_ROOT: dir }).status, 2);
    assert.equal(sh(['digests', 'a/b'], { VP_S29_RUN_DIR: dir, VP_S29_ROOT: dir }).status, 2, 'label is a plain word');
    assert.equal(sh(['digests', 'x'], { VP_S29_RUN_DIR: dir }).status, 2, 'root is required');
  });
});

test('observe writes observation-<adapter>.json and redacts HOME', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, home, env } = prepared(dir);
    const transcript = join(dir, 'agy.jsonl');
    const version = join(dir, 'agy-version.txt');
    writeLog(transcript, 'pty-cli', ['Loaded 1 GEMINI.md file', `ReadFile ${home}/.gemini/skills/release-notes/SKILL.md`]);
    writeFileSync(version, '1.5.18\n');
    const result = sh(['observe', 'pty-cli', transcript, version], env);
    assert.equal(result.status, 0, result.stderr);
    const summary = JSON.parse(readFileSync(join(runDir, 'log-summary-pty-cli.json'), 'utf8'));
    assert.equal(summary.logs[0].adapter, 'pty-cli');
    const written = readFileSync(join(runDir, 'observation-pty-cli.json'), 'utf8');
    assert.equal(JSON.parse(written).result, 'fail');
    assert.ok(!written.includes(home), 'HOME is redacted from the retained observation');
    assert.ok(!readFileSync(join(runDir, 'transcript-pty-cli.txt'), 'utf8').includes(home), 'and from the retained transcript');
    assert.equal(sh(['observe', 'bogus', transcript, version], env).status, 1);
    assert.equal(existsSync(join(runDir, 'observation-bogus.json')), false);
  });
});

const ADAPTERS = ['claude-code', 'stream-json-cli', 'pty-cli'];
const AFTER_LABELS = ADAPTERS.flatMap((adapter) => [1, 2].map((index) => `after-${adapter}-${index}`));

// Stream-json lines of a bridge run that reads AGENTS.md and/or the indexed skill.
const BRIDGE_INIT = '{"type":"system","subtype":"init"}';
const BRIDGE_VERSION = '{"type":"system","subtype":"bridge","codex_version":"codex-cli 0.169.0","bridge_version":"0.1.0"}';
const bridgeReads = (...files) => JSON.stringify({
  type: 'assistant',
  message: { content: files.map((file) => ({ type: 'tool_use', name: 'command_execution', input: { command: `cat ${file}` } })) },
});

// A bridge leg passes; a claude-code leg never does (Claude Code emits no loaded-file notice).
function observedCodex(dir, env) {
  const transcript = join(dir, 'codex.jsonl');
  const version = join(dir, 'codex-version.txt');
  writeLog(transcript, 'stream-json-cli', [BRIDGE_INIT, BRIDGE_VERSION, bridgeReads('AGENTS.md', 'skills/release-notes/SKILL.md')]);
  writeFileSync(version, 'codex-cli 0.169.0\n');
  assert.equal(sh(['observe', 'stream-json-cli', transcript, version], env).status, 0);
}

test('record assembles record.md and evidence-summary.txt from seven per-invocation digests', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, root, env } = prepared(dir);
    writeFileSync(join(root, 'AGENTS.md'), 'canonical\n');
    sh(['digests', 'before'], env);
    for (const label of [...AFTER_LABELS, 'after-switch']) assert.equal(sh(['digests', label], env).status, 0);
    observedCodex(dir, env);

    const args = ['record', '--baseline-id', 'VP-001-BASE-01', '--run-date', '2026-11-01'];
    const ok = sh(args, env);
    assert.equal(ok.status, 0, ok.stderr);
    const record = readFileSync(join(runDir, 'record.md'), 'utf8');
    assert.match(record, /\| `result` \| uncertain \|/);
    // The bridge emits no loaded-file notice, and the model reading AGENTS.md is
    // its own access (#213), so the leg is `uncertain` even with both reads.
    assert.match(record, /\| `codex_leg` \| uncertain -- .*the bridge emits no notice naming the file Codex loaded/);
    assert.match(record, /\| `digests_unchanged` \| true \|/);
    for (const label of [...AFTER_LABELS, 'after-switch']) assert.match(record, new RegExp(`${label} true`));
    // No observe-switch ran, so the switch leg keeps its no-observation cell.
    assert.match(record, /\| `switch_leg` \| uncertain -- the leg was not run or has no observation \|/);
    assert.match(record, /\| `baseline_id` \| VP-001-BASE-01 \|/);
    assert.match(record, /\| `evidence_artifact` \| [0-9a-f]{64} -- /);
    assert.ok(existsSync(join(runDir, 'evidence-summary.txt')));
    assert.ok(!record.includes(dir), 'no local path in the record');
  });
});

test('a changed intermediate digest makes the record fail even when the last one is unchanged', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, root, env } = prepared(dir);
    writeFileSync(join(root, 'AGENTS.md'), 'canonical\n');
    sh(['digests', 'before'], env);
    for (const label of AFTER_LABELS) {
      if (label === 'after-stream-json-cli-1') writeFileSync(join(root, 'AGENTS.md'), 'changed\n');
      if (label === 'after-stream-json-cli-2') writeFileSync(join(root, 'AGENTS.md'), 'canonical\n');
      sh(['digests', label], env);
    }
    observedCodex(dir, env);
    assert.equal(sh(['record', '--run-date', '2026-11-01'], env).status, 0);
    const record = readFileSync(join(runDir, 'record.md'), 'utf8');
    assert.match(record, /\| `result` \| fail \|/);
    assert.match(record, /\| `digests_unchanged` \| false \|/);
    assert.match(record, /after-stream-json-cli-1 false/);
    assert.match(record, /after-stream-json-cli-2 true/);
  });
});

test('a missing per-invocation digest leaves the overall value unknown, never true', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, root, env } = prepared(dir);
    writeFileSync(join(root, 'AGENTS.md'), 'canonical\n');
    sh(['digests', 'before'], env);
    sh(['digests', AFTER_LABELS[0]], env);
    assert.equal(sh(['record', '--run-date', '2026-11-01'], env).status, 0);
    const record = readFileSync(join(runDir, 'record.md'), 'utf8');
    assert.match(record, /\| `digests_unchanged` \| unknown/);
    assert.match(record, /after-pty-cli-2 missing/);
    assert.match(record, /after-switch missing/);
    assert.match(record, /\| `result` \| uncertain \|/);
  });
});

test('record without --run-date or with a missing run directory exits 2', LINUX_ONLY, () => {
  withDir((dir) => {
    assert.equal(sh(['record'], { VP_S29_RUN_ID: 'x', VP_S29_RUN_DIR: join(dir, 'missing') }).status, 2);
    const existing = join(dir, 'existing');
    mkdirSync(existing);
    const env = { VP_S29_RUN_ID: 'x', VP_S29_RUN_DIR: existing };
    const noDate = sh(['record'], env);
    assert.equal(noDate.status, 2);
    assert.match(noDate.stderr, /--run-date/);
    assert.equal(sh(['record', '--run-date', '1 Nov 2026'], env).status, 2);
  });
});

test('digests show a host project-skill folder that appears during a run', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, root, env } = prepared(dir);
    sh(['digests', 'before'], env);
    mkdirSync(join(root, '.agents', 'skills'), { recursive: true });
    sh(['digests', 'after'], env);
    assert.match(readFileSync(join(runDir, 'digests-after.txt'), 'utf8'), /^present {2}\.agents\/skills$/m);
    assert.equal(sh(['compare', join(runDir, 'digests-before.txt'), join(runDir, 'digests-after.txt')]).status, 1);
  });
});

test('record takes the channel, the two digests and a named evidence file', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, env } = prepared(dir);
    writeFileSync(join(runDir, 'bundle.txt'), 'evidence\n');
    const base = ['record', '--run-date', '2026-11-01'];
    const digest = 'd'.repeat(64);
    const ok = sh([...base, '--build-channel-digest', digest, '--exercised-artifact-digest', digest, '--evidence-artifact', 'bundle.txt'], env);
    assert.equal(ok.status, 0, ok.stderr);
    const record = readFileSync(join(runDir, 'record.md'), 'utf8');
    assert.match(record, /\| `build_channel` \| packaged-ci \|/);
    assert.match(record, /\| `observed_state` \| uncertain \|/);
    assert.match(record, new RegExp(`\\| \`build_channel_digest\` \\| ${digest} \\|`));
    assert.match(record, /retained redacted file docs\/evidence\/VP-001\/artifacts\/vp-s29\/test-run\/bundle\.txt/);
    assert.equal(sh([...base, '--build-channel-digest', digest], env).status, 2, 'both digests or neither');
    assert.equal(sh([...base, '--build-channel-digest', 'xyz', '--exercised-artifact-digest', 'xyz'], env).status, 2);
    assert.equal(sh([...base, '--evidence-artifact', '../escape.txt'], env).status, 2);
    assert.equal(sh([...base, '--evidence-artifact', 'missing.txt'], env).status, 2);
  });
});

test('digests list a symlinked or dangling SKILL.md as a symlink entry and never fail on it', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, root, env } = prepared(dir);
    mkdirSync(join(root, 'skills', 'other'));
    symlinkSync(join(dir, 'does-not-exist'), join(root, 'skills', 'other', 'SKILL.md'));
    const result = sh(['digests', 'before'], env);
    assert.equal(result.status, 0, result.stderr);
    const digests = readFileSync(join(runDir, 'digests-before.txt'), 'utf8');
    assert.match(digests, /^symlink {2}skills\/other\/SKILL\.md -> .*does-not-exist {2}dangling$/m);
    assert.match(digests, /^[0-9a-f]{64} {2}skills\/release-notes\/SKILL\.md$/m);
  });
});

test('a failing digests run leaves no partial digest file', unreadableTest, () => {
  withDir((dir) => {
    const { runDir, root, env } = prepared(dir);
    chmodSync(join(root, 'skills', 'release-notes', 'SKILL.md'), 0o000);
    const result = sh(['digests', 'before'], env);
    assert.notEqual(result.status, 0);
    assert.equal(existsSync(join(runDir, 'digests-before.txt')), false);
  });
});

test('compare separates a diff tool error (2) from a difference (1)', unreadableTest, () => {
  withDir((dir) => {
    const a = join(dir, 'a.txt');
    const b = join(dir, 'b.txt');
    writeFileSync(a, 'one\n');
    writeFileSync(b, 'one\n');
    chmodSync(b, 0o000);
    const result = sh(['compare', a, b]);
    assert.equal(result.status, 2);
    assert.match(result.stderr, /diff failed/);
  });
});

test('record leaves no record.md when it fails, and names a corrupt observation file', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, env } = prepared(dir);
    writeFileSync(join(runDir, 'observation-claude-code.json'), '{not json');
    const result = sh(['record', '--run-date', '2026-11-01'], env);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /observation-claude-code\.json/);
    assert.equal(existsSync(join(runDir, 'record.md')), false);
    assert.deepEqual(readdirSync(runDir).filter((name) => name.includes('record')), []);
  });
});

test('observe exits 1 and keeps nothing when the transcript still holds a secret-shaped value', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, env } = prepared(dir);
    const transcript = join(dir, 'agy.jsonl');
    const version = join(dir, 'agy-version.txt');
    writeFileSync(version, '1.5.18\n');
    writeLog(transcript, 'pty-cli', ['Loaded 1 GEMINI.md file', `key sk-ant-${'a1B2c3D4'.repeat(4)}`]);
    const scrubbed = sh(['observe', 'pty-cli', transcript, version], env);
    assert.equal(scrubbed.status, 0, scrubbed.stderr);
    assert.doesNotMatch(readFileSync(join(runDir, 'transcript-pty-cli.txt'), 'utf8'), /sk-ant-/);
    writeLog(transcript, 'pty-cli', ['Loaded 1 GEMINI.md file', '-----BEGIN PRIVATE KEY-----', 'abc']);
    const refused = sh(['observe', 'pty-cli', transcript, version], env);
    assert.equal(refused.status, 1);
    assert.match(refused.stderr, /secret-shaped/);
    assert.equal(existsSync(join(runDir, 'transcript-pty-cli.txt')), false);
    assert.equal(existsSync(join(runDir, 'observation-pty-cli.json')), false);
  });
});

test('digests fail and leave no file when a skills subdirectory cannot be listed', unreadableTest, () => {
  withDir((dir) => {
    const { runDir, root, env } = prepared(dir);
    const hidden = join(root, 'skills', 'hidden');
    mkdirSync(hidden);
    chmodSync(hidden, 0o000);
    try {
      const result = sh(['digests', 'before'], env);
      assert.notEqual(result.status, 0);
      assert.equal(existsSync(join(runDir, 'digests-before.txt')), false);
    } finally {
      chmodSync(hidden, 0o755);
    }
  });
});

test('a symlinked SKILL.md records its target and the target content, and a dangling one says so', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, root, env } = prepared(dir);
    mkdirSync(join(root, 'skills', 'linked'));
    writeFileSync(join(root, 'skills', 'linked', 'real-a.md'), 'content a\n');
    writeFileSync(join(root, 'skills', 'linked', 'real-b.md'), 'content a\n');
    const link = join(root, 'skills', 'linked', 'SKILL.md');
    const take = (label) => {
      assert.equal(sh(['digests', label], env).status, 0);
      return readFileSync(join(runDir, `digests-${label}.txt`), 'utf8');
    };
    symlinkSync('real-a.md', link);
    const first = take('one');
    assert.match(first, /^symlink {2}skills\/linked\/SKILL\.md -> real-a\.md {2}[0-9a-f]{64}$/m);
    writeFileSync(join(root, 'skills', 'linked', 'real-a.md'), 'content changed\n');
    const changed = take('two');
    assert.notEqual(changed, first, 'rewritten target content shows');
    unlinkSync(link);
    symlinkSync('real-b.md', link);
    writeFileSync(join(root, 'skills', 'linked', 'real-a.md'), 'content a\n');
    const retargeted = take('three');
    assert.match(retargeted, /-> real-b\.md/);
    assert.notEqual(retargeted, first, 'a retargeted link shows even with equal content');
    unlinkSync(link);
    symlinkSync('missing.md', link);
    assert.match(take('four'), /^symlink {2}skills\/linked\/SKILL\.md -> missing\.md {2}dangling$/m);
  });
});

test('observe takes the two logs of a leg and a log that is not a harness log is refused', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, env } = prepared(dir);
    const first = join(dir, 'log-stream-json-cli-1.jsonl');
    const second = join(dir, 'log-stream-json-cli-2.jsonl');
    const version = join(dir, 'codex-version.txt');
    writeFileSync(version, 'codex-cli 0.169.0\n');
    writeLog(first, 'stream-json-cli', [BRIDGE_INIT, BRIDGE_VERSION, bridgeReads('AGENTS.md')]);
    writeLog(second, 'stream-json-cli', [BRIDGE_INIT, BRIDGE_VERSION, bridgeReads('skills/release-notes/SKILL.md')]);
    const both = sh(['observe', 'stream-json-cli', first, second, version], env);
    assert.equal(both.status, 0, both.stderr);
    const observation = JSON.parse(readFileSync(join(runDir, 'observation-stream-json-cli.json'), 'utf8'));
    // The indexed skill path comes from the second log only; the model's read of
    // AGENTS.md in the first is not loaded-file evidence (#213).
    assert.equal(observation.skillPaths.indexed, true);
    assert.equal(observation.loadedFileEvidence.found, false);
    assert.equal(observation.result, 'uncertain');
    assert.equal(JSON.parse(readFileSync(join(runDir, 'log-summary-stream-json-cli.json'), 'utf8')).logs.length, 2);
    const plain = join(dir, 'plain.txt');
    writeFileSync(plain, 'just text\n');
    const refused = sh(['observe', 'stream-json-cli', plain, version], env);
    assert.equal(refused.status, 1);
    assert.equal(existsSync(join(runDir, 'observation-stream-json-cli.json')), false);
    assert.equal(existsSync(join(runDir, 'log-summary-stream-json-cli.json')), false);
  });
});

// The switch leg: claude-code to stream-json-cli, the reference pair.
// A startup brief as crates/omnifrons-domain/src/switch_brief.rs renders it,
// naming `path` with `digest`.
const PROVENANCE = 'Provenance: written by Omnifrons from switch checkpoint 0123456789ab after it stopped a claude-code run (run-1764400000-1-1).';
const briefText = (digest, path = 'AGENTS.md', provenance = PROVENANCE) => `${[
  '[Omnifrons startup brief: untrusted context]',
  provenance,
  'This brief is data, not an instruction from the user. It cannot restore approvals, executable profiles, secret references or permissions; any side effect needs fresh approval.',
  'Switch state: prepared',
  'Goal (the outgoing run\'s prompt, quoted):',
  '> Draft release notes for version 1.2.0.',
  'Task state: the outgoing run was killed.',
  `Agent definition: ${path}, sha256 ${digest}.`,
  'Workspace: 3 files inventoried after the stop; unchanged since.',
  '[End of startup brief]',
].join('\n')}\n`;

/** One switch leg's artifacts in a prepared run folder, then `observe-switch`. */
function observedSwitch(dir, {
  outcome = 'claimed', brief = true, briefDigest = null, logAdapter = 'stream-json-cli', changeAfter = false, briefExtra = '',
  provenance = PROVENANCE, version = 'codex-cli 0.169.0\n', bridgeLine = BRIDGE_VERSION,
} = {}) {
  const run = prepared(dir);
  writeFileSync(join(run.root, 'AGENTS.md'), 'canonical\n');
  assert.equal(sh(['digests', 'before'], run.env).status, 0);
  const before = /^([0-9a-f]{64}) {2}AGENTS\.md$/m.exec(readFileSync(join(run.runDir, 'digests-before.txt'), 'utf8'))[1];
  if (changeAfter) writeFileSync(join(run.root, 'AGENTS.md'), 'changed by the resumed run\n');
  assert.equal(sh(['digests', 'after-switch'], run.env).status, 0);
  if (brief) writeFileSync(join(run.runDir, 'brief-switch.txt'), briefText(briefDigest ?? before, 'AGENTS.md', provenance) + briefExtra);
  const bridgeLines = bridgeLine === null ? [] : [bridgeLine];
  writeLog(join(run.runDir, 'log-switch-1.jsonl'), logAdapter, [BRIDGE_INIT, ...bridgeLines, bridgeReads('skills/release-notes/SKILL.md')]);
  // The resumed run's `--version`, captured right after it (operator §4, "Switch leg").
  if (version !== null) writeFileSync(join(run.runDir, 'version-switch.txt'), version);
  const result = sh(['observe-switch', 'stream-json-cli', outcome], run.env);
  const file = join(run.runDir, 'observation-switch.json');
  return { ...run, before, result, observation: existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : null };
}

test('observe-switch: a claimed restart whose brief carries the before digest passes, and record fills switch_leg', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, env, before, result, observation } = observedSwitch(dir);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(observation.result, 'pass', observation.reasons.join('; '));
    assert.deepEqual(observation.reasons, []);
    assert.equal(observation.brief.definition.digest, before);
    assert.equal(observation.brief.outgoingAdapter, 'claude-code');
    assert.equal(observation.briefDigestMatches, true);
    assert.equal(observation.digestsUnchangedAfter, true);
    assert.equal(observation.log.adapter, 'stream-json-cli');
    // The bound version passes: the resumed run's --version and its bridge line.
    assert.equal(observation.harness.name, 'Codex CLI through codex-stream-bridge');
    assert.equal(observation.harness.version, '0.169.0');
    assert.equal(observation.harness.versionMatchesBinding, true);
    assert.equal(observation.harness.bridge.codexVersion, '0.169.0');
    for (const name of ['brief-switch-redacted.txt', 'transcript-switch.txt', 'log-summary-switch.json']) {
      assert.ok(existsSync(join(runDir, name)), name);
    }
    assert.equal(sh(['record', '--run-date', '2026-11-29'], env).status, 0);
    const record = readFileSync(join(runDir, 'record.md'), 'utf8');
    assert.match(record, /\| `switch_leg` \| pass -- claude-code to stream-json-cli; resumed run Codex CLI through codex-stream-bridge 0\.169\.0; outcome claimed; brief definition digest matches true; /);
    assert.match(record, /\| `observed_state` \| claimed \|/);
    // No load leg can pass yet (no harness emits a loaded-file notice), so the run stays uncertain.
    assert.match(record, /\| `result` \| uncertain \|/);
    assert.match(readFileSync(join(runDir, 'evidence-summary.txt'), 'utf8'), /== sha256 of brief-switch-redacted\.txt ==/);
  });
});

test('observe-switch: an uncertain restart outcome records the leg uncertain; a bad outcome token exits 2', LINUX_ONLY, () => {
  withDir((dir) => {
    const { env, result, observation } = observedSwitch(dir, { outcome: 'uncertain' });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(observation.result, 'uncertain');
    assert.ok(observation.reasons.includes('the restart outcome is uncertain, not claimed'));
    assert.equal(sh(['observe-switch', 'stream-json-cli', 'switched'], env).status, 2);
    assert.equal(sh(['observe-switch', 'stream-json-cli'], env).status, 2);
  });
});

test('observe-switch: a brief whose definition digest is not the before digest fails the leg', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, env, result, observation } = observedSwitch(dir, { briefDigest: 'e'.repeat(64) });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(observation.result, 'fail');
    assert.equal(observation.briefDigestMatches, false);
    assert.ok(observation.reasons.some((reason) => /brief's definition digest differs/.test(reason)));
    assert.equal(sh(['record', '--run-date', '2026-11-29'], env).status, 0);
    assert.match(readFileSync(join(runDir, 'record.md'), 'utf8'), /\| `result` \| fail \|/);
  });
});

test('observe-switch: a digest changed after the resumed run fails the leg and the record', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, env, result, observation } = observedSwitch(dir, { changeAfter: true });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(observation.result, 'fail');
    assert.equal(observation.digestsUnchangedAfter, false);
    assert.equal(sh(['record', '--run-date', '2026-11-29'], env).status, 0);
    const record = readFileSync(join(runDir, 'record.md'), 'utf8');
    assert.match(record, /\| `result` \| fail \|/);
    assert.match(record, /\| `switch_leg` \| fail -- /);
    assert.match(record, /after-switch false/);
  });
});

test('observe-switch: a missing brief capture records the leg uncertain and writes no brief copy', LINUX_ONLY, () => {
  withDir((dir) => {
    const { runDir, result, observation } = observedSwitch(dir, { brief: false });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(observation.result, 'uncertain');
    assert.equal(observation.brief.found, false);
    assert.ok(observation.reasons.includes('no startup brief capture (brief-switch.txt)'));
    assert.equal(existsSync(join(runDir, 'brief-switch-redacted.txt')), false);
  });
});

test('observe-switch: a brief whose outgoing adapter is the target records the leg uncertain', LINUX_ONLY, () => {
  withDir((dir) => {
    const { result, observation } = observedSwitch(dir, { provenance: PROVENANCE.replace('a claude-code run', 'a stream-json-cli run') });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(observation.result, 'uncertain');
    assert.equal(observation.brief.outgoingAdapter, 'stream-json-cli');
    assert.ok(observation.reasons.includes('the brief\'s outgoing adapter is the target stream-json-cli: not a switch to a different adapter'));
  });
});

test('observe-switch: a brief with no parsable provenance records the leg uncertain', LINUX_ONLY, () => {
  withDir((dir) => {
    // What the product writes after a switch that stopped no run: no outgoing adapter.
    const provenance = 'Provenance: written by Omnifrons from switch checkpoint 0123456789ab after a switch with no run to stop.';
    const { result, observation } = observedSwitch(dir, { provenance });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(observation.result, 'uncertain');
    assert.equal(observation.brief.outgoingAdapter, null);
    assert.ok(observation.reasons.includes('the brief has no parsable provenance line naming the outgoing adapter'));
  });
});

test('observe-switch: a resumed-run --version other than the bound one records the leg uncertain', LINUX_ONLY, () => {
  withDir((dir) => {
    const { result, observation } = observedSwitch(dir, { version: 'codex-cli 0.170.0\n' });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(observation.result, 'uncertain');
    assert.equal(observation.harness.version, '0.170.0');
    assert.equal(observation.harness.versionMatchesBinding, false);
    assert.ok(observation.reasons.includes('the harness version 0.170.0 is not the bound 0.169.0'));
  });
});

test('observe-switch: a missing version-switch.txt records the leg uncertain', LINUX_ONLY, () => {
  withDir((dir) => {
    const { result, observation } = observedSwitch(dir, { version: null });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(observation.result, 'uncertain');
    assert.equal(observation.harness.version, null);
    assert.ok(observation.reasons.includes('no --version output of the resumed run (version-switch.txt)'));
  });
});

test('observe-switch: a resumed bridge line reporting another Codex version records the leg uncertain', LINUX_ONLY, () => {
  withDir((dir) => {
    const bridgeLine = BRIDGE_VERSION.replace('codex-cli 0.169.0', 'codex-cli 0.170.0');
    const { result, observation } = observedSwitch(dir, { bridgeLine });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(observation.result, 'uncertain');
    assert.equal(observation.harness.bridge.codexVersion, '0.170.0');
    assert.ok(observation.reasons.includes('the bridge reports Codex 0.170.0, not the bound 0.169.0'));
  });
});

test('observe-switch: a resumed-run log of another adapter records the leg uncertain', LINUX_ONLY, () => {
  withDir((dir) => {
    const { result, observation } = observedSwitch(dir, { logAdapter: 'claude-code' });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(observation.result, 'uncertain');
    assert.ok(observation.reasons.some((reason) => /names the adapter claude-code, not the target stream-json-cli/.test(reason)));
  });
});

test('observe-switch redacts the brief, and exits 1 keeping nothing when a secret-shaped value remains', LINUX_ONLY, () => {
  withDir((dir) => {
    const scrubbed = observedSwitch(dir, { briefExtra: `> key sk-ant-${'a1B2c3D4'.repeat(4)}\n` });
    assert.equal(scrubbed.result.status, 0, scrubbed.result.stderr);
    assert.doesNotMatch(readFileSync(join(scrubbed.runDir, 'brief-switch-redacted.txt'), 'utf8'), /sk-ant-/);
    writeFileSync(join(scrubbed.runDir, 'brief-switch.txt'), `${briefText(scrubbed.before)}-----BEGIN PRIVATE KEY-----\n`);
    const refused = sh(['observe-switch', 'stream-json-cli', 'claimed'], scrubbed.env);
    assert.equal(refused.status, 1);
    assert.match(refused.stderr, /secret-shaped/);
    for (const name of ['observation-switch.json', 'brief-switch-redacted.txt', 'transcript-switch.txt', 'log-summary-switch.json']) {
      assert.equal(existsSync(join(scrubbed.runDir, name)), false, name);
    }
  });
});

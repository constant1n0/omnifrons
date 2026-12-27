// `node --test` coverage for `vp-s22-linux.sh` (mirrors vp-s16-linux.test.mjs
// in shape, with stubs for `vp-s6-linux.sh` and `vp-s22-scenario.mjs`): the
// usage/exit contract, the workspace and bookmark the scenario is handed
// (and the bookmark's restoration), and the leg-status mapping of an AV
// rejection and a scenario wedge. Linux-only (GNU timeout).

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const DIGEST = 'b'.repeat(64);
const LINUX_ONLY = process.platform === 'linux' ? {} : { skip: 'vp-s22-linux.sh needs GNU timeout (Linux only)' };
const AV_PASS = 'echo "gate=av-stub-pass"; exit 0';

// Reports what the driver handed over: the argument shape, that the
// workspace exists, and the seeded bookmark line.
const REPORT_SCENARIO_BODY = `
import { existsSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
const [baseUrl, applicationPath, fixturePath, workspaceDir] = process.argv.slice(2);
const bookmarks = readFileSync(join(process.env.HOME, '.config', 'gtk-3.0', 'bookmarks'), 'utf8');
process.stdout.write('stub=scenario-ran argc=' + process.argv.slice(2).length + '\\n');
process.stdout.write('stub=base-url value=' + baseUrl + '\\n');
process.stdout.write('stub=artifact-is-file value=' + statSync(applicationPath).isFile() + '\\n');
process.stdout.write('stub=fixture-is-file value=' + statSync(fixturePath).isFile() + '\\n');
process.stdout.write('stub=workspace-is-dir value=' + statSync(workspaceDir).isDirectory() + '\\n');
process.stdout.write('stub=bookmark-seeded value=' + (bookmarks === 'file://' + workspaceDir + '\\n') + '\\n');
process.stdout.write('stub=policy value=' + readFileSync(join(workspaceDir, '.omnifrons', 'asset-policy.json'), 'utf8').trim() + '\\n');
process.stdout.write('stub=mode value=' + readFileSync(join(workspaceDir, 'vp-outbox-agent.mode'), 'utf8').trim() + '\\n');
process.stdout.write('stub=workspace-path value=' + workspaceDir + '\\n');
`;

const WEDGE_SCENARIO_BODY = `
process.on('SIGTERM', () => {});
setTimeout(() => {}, 30_000);
`;

function run({ args = null, avBody = AV_PASS, scenarioBody = REPORT_SCENARIO_BODY, scenarioTimeout = '30s', bookmarks = null, fixtureMode = 0o755 }) {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s22-linux-'));
  try {
    copyFileSync(join(HERE, 'vp-s22-linux.sh'), join(dir, 'vp-s22-linux.sh'));
    copyFileSync(join(HERE, 'leg-status.sh'), join(dir, 'leg-status.sh'));
    writeFileSync(join(dir, 'vp-s6-linux.sh'), `#!/usr/bin/env bash\n${avBody}\n`, { mode: 0o755 });
    writeFileSync(join(dir, 'vp-s22-scenario.mjs'), `${scenarioBody}\n`);
    writeFileSync(join(dir, 'artifact.AppImage'), '');
    writeFileSync(join(dir, 'fixture-agent'), '', { mode: fixtureMode });
    chmodSync(join(dir, 'fixture-agent'), fixtureMode);
    const bookmarksPath = join(dir, '.config', 'gtk-3.0', 'bookmarks');
    if (bookmarks !== null) {
      mkdirSync(dirname(bookmarksPath), { recursive: true });
      writeFileSync(bookmarksPath, bookmarks);
    }
    const argv = args ?? [join(dir, 'artifact.AppImage'), DIGEST, join(dir, 'fixture-agent')];
    const result = spawnSync('bash', [join(dir, 'vp-s22-linux.sh'), ...argv], {
      encoding: 'utf8',
      env: { ...process.env, HOME: dir, VP001_AV_TIMEOUT: '1s', VP001_SCENARIO_TIMEOUT: scenarioTimeout },
      timeout: 30_000,
    });
    const stdout = result.stdout;
    const workspace = /stub=workspace-path value=(.*)/.exec(stdout)?.[1] ?? null;
    return {
      status: result.status,
      stdout,
      stderr: result.stderr,
      bookmarksAfter: existsSync(bookmarksPath) ? readFileSync(bookmarksPath, 'utf8') : null,
      workspaceRemoved: workspace === null ? null : !existsSync(workspace),
    };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test('usage errors exit 2 before any gate', LINUX_ONLY, () => {
  const wrongCount = run({ args: ['only-one'] });
  assert.equal(wrongCount.status, 2);
  assert.match(wrongCount.stderr, /usage: vp-s22-linux\.sh/);
  assert.doesNotMatch(wrongCount.stdout, /gate=av-stub-pass/);

  const missingArtifact = run({ args: ['/nonexistent', DIGEST, '/nonexistent'] });
  assert.equal(missingArtifact.status, 2);
  assert.match(missingArtifact.stderr, /artifact not found/);
});

test('a non-hex digest and a non-executable fixture are usage errors', LINUX_ONLY, () => {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s22-usage-'));
  try {
    writeFileSync(join(dir, 'artifact.AppImage'), '');
    writeFileSync(join(dir, 'fixture-agent'), '', { mode: 0o644 });
    const script = join(HERE, 'vp-s22-linux.sh');
    const badDigest = spawnSync('bash', [script, join(dir, 'artifact.AppImage'), 'nothex', join(dir, 'fixture-agent')], { encoding: 'utf8' });
    assert.equal(badDigest.status, 2);
    assert.match(badDigest.stderr, /not 64 hex digits/);
    const notExecutable = spawnSync('bash', [script, join(dir, 'artifact.AppImage'), DIGEST, join(dir, 'fixture-agent')], { encoding: 'utf8' });
    assert.equal(notExecutable.status, 2);
    assert.match(notExecutable.stderr, /fixture not found or not executable/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('the scenario is handed the artifact, fixture and a prepared workspace, then everything is cleaned up', LINUX_ONLY, () => {
  const result = run({});
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /gate=av-stub-pass/);
  assert.match(result.stdout, /gate=workspace-prepared/);
  assert.match(result.stdout, /stub=scenario-ran argc=4/);
  assert.match(result.stdout, /stub=base-url value=http:\/\/127\.0\.0\.1:4444/);
  assert.match(result.stdout, /stub=artifact-is-file value=true/);
  assert.match(result.stdout, /stub=fixture-is-file value=true/);
  assert.match(result.stdout, /stub=workspace-is-dir value=true/);
  assert.match(result.stdout, /stub=bookmark-seeded value=true/);
  assert.match(result.stdout, /stub=policy value=\{"schema":1,"outbox":"\.omnifrons\/outbox","assetRootId":"main"\}/);
  assert.match(result.stdout, /stub=mode value=s22-publish/);
  assert.equal(result.workspaceRemoved, true);
  assert.equal(result.bookmarksAfter, null, 'a bookmark file the script created is removed again');
});

test('a pre-existing bookmarks file is restored byte for byte', LINUX_ONLY, () => {
  const original = 'file:///home/someone/Documents Documents\n';
  const result = run({ bookmarks: original });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /stub=bookmark-seeded value=true/);
  assert.equal(result.bookmarksAfter, original);
});

test('an AV1/AV2 rejection stops before any scenario, with the rejection status mapped through', LINUX_ONLY, () => {
  const result = run({ avBody: 'echo "gate=artifact-digest-mismatch"; exit 1' });
  assert.equal(result.status, 1);
  assert.match(result.stdout, /gate=artifact-digest-mismatch/);
  assert.doesNotMatch(result.stdout, /stub=scenario-ran/);
});

test('a scenario that outlives its bound becomes gate=scenario-killed, never a silent pass', LINUX_ONLY, () => {
  const result = run({ scenarioBody: WEDGE_SCENARIO_BODY, scenarioTimeout: '1s' });
  assert.equal(result.status, 1);
  assert.match(result.stdout, /gate=scenario-(timeout|killed)/);
});

// Leaves a read-only directory inside the workspace, so removing the
// scratch workspace fails for a non-root caller.
const UNREMOVABLE_SCENARIO_BODY = `
import { chmodSync, mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
const workspaceDir = process.argv[5];
mkdirSync(join(workspaceDir, 'locked'));
writeFileSync(join(workspaceDir, 'locked', 'file'), 'x');
chmodSync(join(workspaceDir, 'locked'), 0o500);
process.stdout.write('stub=workspace-path value=' + workspaceDir + '\\n');
`;

test('the bookmarks are restored even when the scratch workspace cannot be removed', LINUX_ONLY, () => {
  const original = 'file:///home/someone/Documents Documents\n';
  const dir = mkdtempSync(join(tmpdir(), 'vp-s22-trap-'));
  let workspace = null;
  try {
    copyFileSync(join(HERE, 'vp-s22-linux.sh'), join(dir, 'vp-s22-linux.sh'));
    copyFileSync(join(HERE, 'leg-status.sh'), join(dir, 'leg-status.sh'));
    writeFileSync(join(dir, 'vp-s6-linux.sh'), `#!/usr/bin/env bash\n${AV_PASS}\n`, { mode: 0o755 });
    writeFileSync(join(dir, 'vp-s22-scenario.mjs'), `${UNREMOVABLE_SCENARIO_BODY}\n`);
    writeFileSync(join(dir, 'artifact.AppImage'), '');
    writeFileSync(join(dir, 'fixture-agent'), '', { mode: 0o755 });
    const bookmarksPath = join(dir, '.config', 'gtk-3.0', 'bookmarks');
    mkdirSync(dirname(bookmarksPath), { recursive: true });
    writeFileSync(bookmarksPath, original);
    const result = spawnSync('bash', [join(dir, 'vp-s22-linux.sh'), join(dir, 'artifact.AppImage'), DIGEST, join(dir, 'fixture-agent')], {
      encoding: 'utf8',
      env: { ...process.env, HOME: dir, VP001_AV_TIMEOUT: '1s', VP001_SCENARIO_TIMEOUT: '30s' },
      timeout: 30_000,
    });
    workspace = /stub=workspace-path value=(.*)/.exec(result.stdout)?.[1] ?? null;
    assert.equal(readFileSync(bookmarksPath, 'utf8'), original, 'the caller\'s bookmarks are restored first');
  } finally {
    if (workspace !== null) {
      try {
        chmodSync(join(workspace, 'locked'), 0o700);
      } catch {
        // Already removed (a root caller can remove it).
      }
      rmSync(dirname(workspace), { recursive: true, force: true });
    }
    rmSync(dir, { recursive: true, force: true });
  }
});

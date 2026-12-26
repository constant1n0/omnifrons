// `node --test` coverage for `vp-s17-linux.sh` (mirrors vp-s16-linux.test.mjs,
// with stubs for `vp-s6-linux.sh` and `vp-s17-scenario.mjs`): the usage/exit
// contract, the fixture the scenario is handed (two clones behind an ssh://
// remote reached through the stand-in), the bookmark and its restoration, and
// the leg-status mapping of an AV rejection and a scenario wedge. Linux-only
// (GNU timeout) and needs `git`.

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const DIGEST = 'c'.repeat(64);
const LINUX_ONLY = process.platform === 'linux' ? {} : { skip: 'vp-s17-linux.sh needs GNU timeout (Linux only)' };
const AV_PASS = 'echo "gate=av-stub-pass"; exit 0';

// Reports what the driver handed over and what the fixture can do: the
// argument shape, the clones' remote configuration, a real `git ls-remote`
// through the stand-in (which must log it), and that the stand-in log starts empty.
const REPORT_SCENARIO_BODY = `
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
const [baseUrl, applicationPath, sender, receiver, bare, marks] = process.argv.slice(2);
const out = (line) => process.stdout.write(line + '\\n');
const git = (dir, ...args) => execFileSync('git', ['-C', dir, ...args], { encoding: 'utf8' }).trim();
out('stub=scenario-ran argc=' + process.argv.slice(2).length);
out('stub=base-url value=' + baseUrl);
out('stub=artifact-is-file value=' + statSync(applicationPath).isFile());
out('stub=log-empty-at-start value=' + (readFileSync(join(marks, 'standin.log'), 'utf8') === ''));
for (const [name, dir] of [['sender', sender], ['receiver', receiver]]) {
  out('stub=' + name + '-url value=' + git(dir, 'remote', 'get-url', 'origin'));
  out('stub=' + name + '-ssh-command-uses-standin value=' + git(dir, 'config', 'core.sshCommand').includes('vp-s17-standin.sh ' + marks));
  out('stub=' + name + '-ssh-variant value=' + git(dir, 'config', 'ssh.variant'));
}
out('stub=sender-upstream value=' + git(sender, 'rev-parse', '--abbrev-ref', '@{upstream}'));
out('stub=receiver-upstream value=' + git(receiver, 'rev-parse', '--abbrev-ref', '@{upstream}'));
out('stub=ls-remote-via-standin value=' + (git(sender, 'ls-remote', 'origin').length > 0));
out('stub=log-has-upload-pack value=' + readFileSync(join(marks, 'standin.log'), 'utf8').includes('service=upload-pack event=done rc=0'));
out('stub=bare-is-bare value=' + git(bare, 'rev-parse', '--is-bare-repository'));
out('stub=bulk-files value=' + git(sender, 'ls-files', 'bulk').split('\\n').length);
out('stub=bulk-content value=' + readFileSync(join(sender, 'bulk', 'f007.txt'), 'utf8').trim());
out('stub=sender-clean value=' + (git(sender, 'status', '--porcelain') === ''));
out('stub=bookmarks-env value=' + (process.env.VP001_S17_BOOKMARKS_FILE === join(process.env.HOME, '.config', 'gtk-3.0', 'bookmarks')));
out('stub=bookmark-seeded value=' + (readFileSync(process.env.VP001_S17_BOOKMARKS_FILE, 'utf8') === 'file://' + sender + '\\n'));
out('stub=memory-env value=' + (process.env.VP001_S17_MEMORY_REPO ? 'set' : 'unset'));
if (process.env.VP001_S17_MEMORY_REPO) {
  const repo = process.env.VP001_S17_MEMORY_REPO;
  const remote = process.env.VP001_S17_MEMORY_REMOTE;
  out('stub=memory-behind-by value=' + git(remote, 'rev-list', '--count', git(repo, 'rev-parse', 'HEAD') + '..main'));
  out('stub=memory-remote-has-manifest value=' + git(remote, 'ls-tree', '-r', '--name-only', 'main').includes('.engram/manifest.json'));
  out('stub=memory-upstream value=' + git(repo, 'rev-parse', '--abbrev-ref', '@{upstream}'));
  out('stub=fake-engram-is-file value=' + statSync(process.env.VP001_S17_FAKE_ENGRAM).isFile());
  out('stub=engram-data-dir-clean value=' + (!existsSync(join(process.env.ENGRAM_DATA_DIR, 'fake', 'mode'))));
}
out('stub=sender-path value=' + sender);
`;

const WEDGE_SCENARIO_BODY = `
process.on('SIGTERM', () => {});
setTimeout(() => {}, 30_000);
`;

function run({ args = null, avBody = AV_PASS, scenarioBody = REPORT_SCENARIO_BODY, scenarioTimeout = '60s', bookmarks = null, withFakeEngram = false, failGit = null }) {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s17-linux-'));
  try {
    for (const name of ['vp-s17-linux.sh', 'leg-status.sh', 'vp-s17-standin.sh']) copyFileSync(join(HERE, name), join(dir, name));
    chmodSync(join(dir, 'vp-s17-standin.sh'), 0o755);
    writeFileSync(join(dir, 'vp-s6-linux.sh'), `#!/usr/bin/env bash\n${avBody}\n`, { mode: 0o755 });
    writeFileSync(join(dir, 'vp-s17-scenario.mjs'), `${scenarioBody}\n`);
    writeFileSync(join(dir, 'artifact.AppImage'), '');
    const bookmarksPath = join(dir, '.config', 'gtk-3.0', 'bookmarks');
    if (bookmarks !== null) {
      mkdirSync(dirname(bookmarksPath), { recursive: true });
      writeFileSync(bookmarksPath, bookmarks);
    }
    // A `git` in front of the real one that fails any call naming `failGit` (e.g. `commit`) and runs the rest.
    const shimDir = join(dir, 'shim');
    mkdirSync(shimDir);
    const realGit = spawnSync('sh', ['-c', 'command -v git'], { encoding: 'utf8' }).stdout.trim();
    writeFileSync(
      join(shimDir, 'git'),
      `#!/bin/sh\nfor arg in "$@"; do\n  if [ -n "$VP17_FAIL_GIT" ] && [ "$arg" = "$VP17_FAIL_GIT" ]; then echo "shim: git $arg failed" >&2; exit 1; fi\ndone\nexec ${realGit} "$@"\n`,
      { mode: 0o755 },
    );
    const dataDir = join(dir, 'engram-data');
    mkdirSync(join(dataDir, 'fake'), { recursive: true });
    writeFileSync(join(dataDir, 'fake', 'mode'), 'stale-from-an-earlier-run\n');
    writeFileSync(join(dir, 'fake-engram'), '#!/bin/sh\nexit 0\n', { mode: 0o755 });
    const argv = args ?? [join(dir, 'artifact.AppImage'), DIGEST, ...(withFakeEngram ? [join(dir, 'fake-engram')] : [])];
    const result = spawnSync('bash', [join(dir, 'vp-s17-linux.sh'), ...argv], {
      encoding: 'utf8',
      env: { ...process.env, ...(failGit === null ? {} : { PATH: `${shimDir}:${process.env.PATH}`, VP17_FAIL_GIT: failGit }), HOME: dir, VP001_AV_TIMEOUT: '1s', VP001_SCENARIO_TIMEOUT: scenarioTimeout, ...(withFakeEngram ? { ENGRAM_DATA_DIR: dataDir } : {}) },
      timeout: 120_000,
    });
    const sender = /stub=sender-path value=(.*)/.exec(result.stdout)?.[1] ?? null;
    return {
      status: result.status,
      stdout: result.stdout,
      stderr: result.stderr,
      bookmarksAfter: existsSync(bookmarksPath) ? readFileSync(bookmarksPath, 'utf8') : null,
      fixtureRemoved: sender === null ? null : !existsSync(sender),
    };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test('usage errors exit 2 before any gate', LINUX_ONLY, () => {
  const wrongCount = run({ args: ['only-one'] });
  assert.equal(wrongCount.status, 2);
  assert.match(wrongCount.stderr, /usage: vp-s17-linux\.sh/);
  assert.doesNotMatch(wrongCount.stdout, /gate=av-stub-pass/);

  const missingArtifact = run({ args: ['/nonexistent', DIGEST] });
  assert.equal(missingArtifact.status, 2);
  assert.match(missingArtifact.stderr, /artifact not found/);

  const badDigest = run({ args: [join(HERE, 'vp-s17-linux.sh'), 'nothex'] });
  assert.equal(badDigest.status, 2);
  assert.match(badDigest.stderr, /not 64 hex digits/);
});

test('the scenario is handed two clones behind an ssh remote reached through the stand-in, then everything is cleaned up', LINUX_ONLY, () => {
  const result = run({});
  assert.equal(result.status, 0, result.stderr + result.stdout);
  assert.match(result.stdout, /gate=av-stub-pass/);
  assert.match(result.stdout, /gate=fixture-prepared remote_url=ssh:\/\/example\.invalid\//);
  assert.match(result.stdout, /gate=workspace-prepared/);
  assert.match(result.stdout, /stub=scenario-ran argc=6/);
  assert.match(result.stdout, /stub=base-url value=http:\/\/127\.0\.0\.1:4444/);
  assert.match(result.stdout, /stub=artifact-is-file value=true/);
  assert.match(result.stdout, /stub=log-empty-at-start value=true/);
  assert.match(result.stdout, /stub=sender-url value=ssh:\/\/example\.invalid\//);
  assert.match(result.stdout, /stub=receiver-url value=ssh:\/\/example\.invalid\//);
  assert.match(result.stdout, /stub=sender-ssh-command-uses-standin value=true/);
  assert.match(result.stdout, /stub=receiver-ssh-command-uses-standin value=true/);
  assert.match(result.stdout, /stub=sender-ssh-variant value=simple/);
  assert.match(result.stdout, /stub=sender-upstream value=origin\/main/);
  assert.match(result.stdout, /stub=receiver-upstream value=origin\/main/);
  assert.match(result.stdout, /stub=ls-remote-via-standin value=true/);
  assert.match(result.stdout, /stub=log-has-upload-pack value=true/);
  assert.match(result.stdout, /stub=bare-is-bare value=true/);
  assert.match(result.stdout, /stub=bulk-files value=600/);
  assert.match(result.stdout, /stub=bulk-content value=bulk file 7/);
  assert.match(result.stdout, /stub=sender-clean value=true/);
  assert.match(result.stdout, /stub=bookmarks-env value=true/);
  assert.match(result.stdout, /stub=bookmark-seeded value=true/);
  assert.match(result.stdout, /gate=memory-fixture-skipped/);
  assert.match(result.stdout, /stub=memory-env value=unset/);
  assert.equal(result.fixtureRemoved, true);
  assert.equal(result.bookmarksAfter, null, 'a bookmark file the script created is removed again');
});

test('a pre-existing bookmarks file is restored byte for byte', LINUX_ONLY, () => {
  const original = 'file:///home/someone/Documents Documents\n';
  const result = run({ bookmarks: original });
  assert.equal(result.status, 0, result.stderr + result.stdout);
  assert.match(result.stdout, /stub=bookmark-seeded value=true/);
  assert.equal(result.bookmarksAfter, original);
});

test('an AV1/AV2 rejection stops before any fixture or scenario, with the rejection status mapped through', LINUX_ONLY, () => {
  const result = run({ avBody: 'echo "gate=artifact-digest-mismatch"; exit 1' });
  assert.equal(result.status, 1);
  assert.match(result.stdout, /gate=artifact-digest-mismatch/);
  assert.doesNotMatch(result.stdout, /gate=fixture-prepared|stub=scenario-ran/);
});

test('a scenario that outlives its bound becomes gate=scenario-killed, never a silent pass', LINUX_ONLY, () => {
  const result = run({ scenarioBody: WEDGE_SCENARIO_BODY, scenarioTimeout: '1s' });
  assert.equal(result.status, 1);
  assert.match(result.stdout, /gate=scenario-(timeout|killed)/);
});

test('with a fake engram and a data dir the scenario is also handed a memory repository one commit behind its remote', LINUX_ONLY, () => {
  const result = run({ withFakeEngram: true });
  assert.equal(result.status, 0, result.stderr + result.stdout);
  assert.match(result.stdout, /gate=memory-fixture-prepared/);
  assert.match(result.stdout, /stub=memory-env value=set/);
  assert.match(result.stdout, /stub=memory-behind-by value=1/);
  assert.match(result.stdout, /stub=memory-remote-has-manifest value=true/);
  assert.match(result.stdout, /stub=memory-upstream value=origin\/main/);
  assert.match(result.stdout, /stub=fake-engram-is-file value=true/);
  assert.match(result.stdout, /stub=engram-data-dir-clean value=true/);
});

test('a fake engram that is not an executable file is a usage error', LINUX_ONLY, () => {
  const result = run({ args: [join(HERE, 'vp-s17-linux.sh'), DIGEST, '/nonexistent/fake-engram'] });
  assert.equal(result.status, 2);
  assert.match(result.stderr, /fake engram not found or not executable/);
});

// A failed fixture command must reach the failure gate: `setup_fixture` runs inside an `if`, where
// `set -e` is suspended, so each command has to report its own failure.
for (const command of ['init', 'commit', 'clone', 'config', 'fetch', 'push', 'branch']) {
  test(`a failing git ${command} while the fixture is built prints the failure gate and never gate=fixture-prepared`, LINUX_ONLY, () => {
    const result = run({ failGit: command, withFakeEngram: true });
    assert.equal(result.status, 1, result.stderr + result.stdout);
    // `push` is only run by the memory fixture, which comes after the handoff fixture was legitimately prepared.
    const gate = command === 'push' ? /gate=memory-fixture-setup-failed/ : /gate=fixture-setup-failed/;
    assert.match(result.stdout, gate);
    assert.doesNotMatch(result.stdout, command === 'push' ? /gate=memory-fixture-prepared|stub=scenario-ran/ : /gate=fixture-prepared|gate=memory-fixture-prepared|stub=scenario-ran/);
  });
}

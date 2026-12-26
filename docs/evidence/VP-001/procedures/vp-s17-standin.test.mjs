// `node --test` coverage for `vp-s17-standin.sh`, run through real `git push`,
// `git fetch` and `git ls-remote` against a local bare repository over an
// ssh:// URL whose ssh is the stand-in: a clean run works and is logged, a
// hang-before marker leaves the remote untouched, a hang-after marker lets the
// remote change and then never answers, and only git services are accepted.
// Linux-only (GNU `date +%s%3N`, `timeout`) and needs `git`.

import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { parseStandinLog, standinEventSeen } from './vp-s17-observations.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const STANDIN = join(HERE, 'vp-s17-standin.sh');
const LINUX_ONLY = process.platform === 'linux' ? {} : { skip: 'the stand-in needs GNU date and timeout (Linux only)' };
const GIT_ENV = { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_SYSTEM: '/dev/null' };

function git(dir, ...args) {
  return execFileSync('git', ['-c', 'core.hooksPath=/dev/null', '-C', dir, ...args], { encoding: 'utf8', env: GIT_ENV }).trim();
}

function fixture() {
  const root = mkdtempSync(join(tmpdir(), 'vp-s17-standin-'));
  const marks = join(root, 'marks');
  const bare = join(root, 'remote.git');
  const clone = join(root, 'clone');
  mkdirSync(marks);
  execFileSync('git', ['-c', 'init.defaultBranch=main', 'init', '-q', clone], { env: GIT_ENV });
  git(clone, 'config', 'user.name', 't');
  git(clone, 'config', 'user.email', 't@example.invalid');
  writeFileSync(join(clone, 'a.txt'), 'a\n');
  git(clone, 'add', '-A');
  git(clone, 'commit', '-q', '-m', 'base');
  execFileSync('git', ['clone', '-q', '--bare', clone, bare], { env: GIT_ENV });
  git(clone, 'remote', 'add', 'origin', `ssh://example.invalid${bare}`);
  git(clone, 'config', 'core.sshCommand', `${STANDIN} ${marks}`);
  git(clone, 'config', 'ssh.variant', 'simple');
  const events = () => parseStandinLog(readFileSync(join(marks, 'standin.log'), 'utf8'));
  const remoteRefs = () => git(bare, 'for-each-ref', '--format=%(refname)', 'refs/omnifrons/');
  // `timeout` ends the client like a killed app would; the hung stand-in is ended by pid file, as the scenario does.
  const pushWithin = (ref, seconds) =>
    spawnSync('timeout', ['--kill-after=2s', `${seconds}s`, 'git', '-c', 'core.hooksPath=/dev/null', '-C', clone, 'push', '-q', 'origin', `HEAD:${ref}`], { encoding: 'utf8', env: GIT_ENV });
  const endHangs = () => {
    for (const name of readdirSync(marks).filter((entry) => /^standin-\d+\.pid$/u.test(entry))) {
      const pid = Number(readFileSync(join(marks, name), 'utf8').trim());
      try {
        if (readFileSync(`/proc/${pid}/comm`, 'utf8').trim() === 'sleep') process.kill(pid, 'SIGKILL');
      } catch {
        // already gone
      }
    }
  };
  return { root, marks, clone, bare, events, remoteRefs, pushWithin, endHangs };
}

test('a clean fetch and push run the services locally and log start and done', LINUX_ONLY, () => {
  const f = fixture();
  try {
    git(f.clone, 'fetch', '-q', 'origin');
    const pushed = f.pushWithin('refs/omnifrons/clean', 30);
    assert.equal(pushed.status, 0, pushed.stderr);
    assert.equal(f.remoteRefs(), 'refs/omnifrons/clean');
    const events = f.events();
    assert.ok(standinEventSeen(events, 'upload-pack', 'done rc=0'));
    assert.ok(standinEventSeen(events, 'receive-pack', 'done rc=0'));
    assert.ok(!standinEventSeen(events, 'receive-pack', 'hang-before'));
  } finally {
    rmSync(f.root, { recursive: true, force: true });
  }
});

test('hang-before leaves the remote untouched and never answers', LINUX_ONLY, () => {
  const f = fixture();
  try {
    writeFileSync(join(f.marks, 'hang-before-receive-pack'), '');
    const pushed = f.pushWithin('refs/omnifrons/before', 3);
    f.endHangs();
    assert.equal(pushed.status, 124, 'the push was still waiting when its bound ended');
    assert.equal(f.remoteRefs(), '');
    assert.ok(standinEventSeen(f.events(), 'receive-pack', 'hang-before'));
    assert.ok(!standinEventSeen(f.events(), 'receive-pack', 'done rc=0'));
  } finally {
    rmSync(f.root, { recursive: true, force: true });
  }
});

test('hang-after lets the remote change, then never answers', LINUX_ONLY, () => {
  const f = fixture();
  try {
    writeFileSync(join(f.marks, 'hang-after-receive-pack'), '');
    const pushed = f.pushWithin('refs/omnifrons/after', 3);
    f.endHangs();
    assert.equal(pushed.status, 124);
    assert.equal(f.remoteRefs(), 'refs/omnifrons/after');
    const events = f.events();
    assert.ok(standinEventSeen(events, 'receive-pack', 'done rc=0'));
    assert.ok(standinEventSeen(events, 'receive-pack', 'hang-after'));
  } finally {
    rmSync(f.root, { recursive: true, force: true });
  }
});

test('a request that is not a git service is refused and logged nothing', LINUX_ONLY, () => {
  const root = mkdtempSync(join(tmpdir(), 'vp-s17-standin-refuse-'));
  try {
    const result = spawnSync(STANDIN, [root, 'example.invalid', 'sh -c "echo owned"'], { encoding: 'utf8' });
    assert.equal(result.status, 126);
    assert.match(result.stderr, /not a git service request/);
    assert.doesNotMatch(result.stdout, /owned/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

// `node --test` coverage for `vp-s15-linux.sh` (with stubs for
// `vp-s6-linux.sh` and `vp-s15-scenario.mjs`, as vp-s2-linux.test.mjs does):
// the usage/exit contract, the refusal of a root inside a Git repository,
// the workspace the scenario is handed (and removed again), the bookmark's
// restoration, a signal that still restores, no path in any printed line
// and the leg-status mapping. Then the scenario's own pieces against fakes:
// the WebDriver route after a dead web process, the legs stopping at their
// first blocker, a SIGTERM mid-session folding every fact; and the workflow
// step. Linux-only where it runs bash, GNU timeout or POSIX signals.

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { FACT_NAMES } from './vp-s15-observations.mjs';
import { readAfterRestart, runLegs, switchToOnlyWindow } from './vp-s15-scenario.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const DIGEST = 'c'.repeat(64);
const LINUX_ONLY = process.platform === 'linux' ? {} : { skip: 'vp-s15-linux.sh needs GNU timeout, bash and POSIX signals (Linux only)' };
const AV_PASS = 'echo "gate=av-stub-pass"; exit 0';
const workflow = () => readFileSync(join(HERE, '..', '..', '..', '..', '.github', 'workflows', 'tauri-build.yml'), 'utf8').replace(/\r\n/gu, '\n');

// Reports what the driver handed over, as booleans only.
const REPORT_SCENARIO_BODY = `
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
const [baseUrl, applicationPath, fixturePath, workspace] = process.argv.slice(2);
const out = (line) => process.stdout.write(line + '\\n');
out('stub=scenario-ran argc=' + process.argv.slice(2).length);
out('stub=base-url value=' + baseUrl);
out('stub=artifact-is-file value=' + statSync(applicationPath).isFile());
out('stub=fixture-is-file value=' + statSync(fixturePath).isFile());
out('stub=workspace-entries value=' + readdirSync(workspace).sort().join(','));
out('stub=policy value=' + readFileSync(join(workspace, '.omnifrons', 'asset-policy.json'), 'utf8').trim());
out('stub=bookmarks-seeded-flag value=' + process.env.VP001_S15_BOOKMARKS_SEEDED);
out('stub=bookmark-seeded-with-workspace value=' + (readFileSync(process.env.VP001_S15_BOOKMARKS_FILE, 'utf8') === 'file://' + workspace + '\\n'));
`;

// Prints the paths it was handed, a file URI and a crash's stack trace.
const LEAKY_SCENARIO_BODY = `
const [, applicationPath, fixturePath, workspace] = process.argv.slice(2);
process.stdout.write('stub=leak workspace=' + workspace + ' fixture=' + fixturePath + '\\n');
process.stdout.write('stub=leak uri=file://' + workspace + '/vp-s15-status.json\\n');
process.stderr.write('stub=leak artifact=(' + applicationPath + ')\\n');
throw new Error('crashed while reading ' + workspace + '/vp-s15-status.json');
`;

function makeCheckout({ avBody = AV_PASS, scenarioBody = REPORT_SCENARIO_BODY } = {}) {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s15-linux-')));
  const procedures = join(dir, 'repo', 'docs', 'evidence', 'VP-001', 'procedures');
  mkdirSync(procedures, { recursive: true });
  for (const name of ['vp-s15-linux.sh', 'leg-status.sh', 'vp-s2-redact.sed']) copyFileSync(join(HERE, name), join(procedures, name));
  writeFileSync(join(procedures, 'vp-s6-linux.sh'), `#!/usr/bin/env bash\n${avBody}\n`, { mode: 0o755 });
  writeFileSync(join(procedures, 'vp-s15-scenario.mjs'), `${scenarioBody}\n`);
  writeFileSync(join(dir, 'artifact.AppImage'), '');
  writeFileSync(join(dir, 'fixture-agent'), '', { mode: 0o755 });
  mkdirSync(join(dir, 'root'));
  mkdirSync(join(dir, 'home'));
  return { dir, script: join(procedures, 'vp-s15-linux.sh'), root: join(dir, 'root'), home: join(dir, 'home') };
}

const bookmarksPath = (home) => join(home, '.config', 'gtk-3.0', 'bookmarks');

function run(options = {}) {
  const checkout = makeCheckout(options);
  const { dir, script, root, home } = checkout;
  try {
    if (options.prepare) options.prepare(checkout);
    if (options.bookmarks !== undefined) {
      mkdirSync(dirname(bookmarksPath(home)), { recursive: true });
      writeFileSync(bookmarksPath(home), options.bookmarks);
    }
    const argv = options.args ?? [join(dir, 'artifact.AppImage'), DIGEST, join(dir, 'fixture-agent'), root];
    const result = spawnSync('bash', [script, ...argv], { encoding: 'utf8', env: { ...process.env, HOME: home, VP001_AV_TIMEOUT: '5s', VP001_SCENARIO_TIMEOUT: options.scenarioTimeout ?? '30s' }, timeout: 30_000 });
    return { status: result.status, stdout: result.stdout, stderr: result.stderr, dir, workspaceLeft: existsSync(join(root, 'ws')), rootKept: existsSync(root), bookmarksAfter: existsSync(bookmarksPath(home)) ? readFileSync(bookmarksPath(home), 'utf8') : null, survivors: (options.inspect ?? (() => null))(checkout) };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

/** Every absolute path or file URI in `text`, outside a web address. */
function leakedPaths(text) {
  return [...text.matchAll(/file:\/\S*|(?:^|[^A-Za-z0-9_.~%/@+:-])(\/[^\s/"'()<>[\]{}\x60][^\s"'()<>[\]{}\x60]*)/gmu)].map((match) => match[0].trim());
}

test('usage errors exit 2 before any gate', LINUX_ONLY, () => {
  const wrongCount = run({ args: ['only-one'] });
  assert.equal(wrongCount.status, 2);
  assert.match(wrongCount.stderr, /usage: vp-s15-linux\.sh/u);
  assert.doesNotMatch(wrongCount.stdout, /gate=av-stub-pass/u);
  for (const [argv, message] of [
    [(d) => ['/nonexistent', DIGEST, join(d, 'fixture-agent'), join(d, 'root')], /artifact not found/u],
    [(d) => [join(d, 'artifact.AppImage'), 'nothex', join(d, 'fixture-agent'), join(d, 'root')], /not 64 hex digits/u],
    [(d) => [join(d, 'artifact.AppImage'), DIGEST, join(d, 'artifact.AppImage'), join(d, 'root')], /fixture not found or not executable/u],
    [(d) => [join(d, 'artifact.AppImage'), DIGEST, join(d, 'fixture-agent'), 'relative/root'], /root is not an absolute path/u],
    [(d) => [join(d, 'artifact.AppImage'), DIGEST, join(d, 'fixture-agent'), '/'], /must not be the filesystem root/u],
  ]) {
    const checkout = makeCheckout();
    try {
      const result = spawnSync('bash', [checkout.script, ...argv(checkout.dir)], { encoding: 'utf8', env: { ...process.env, HOME: checkout.home } });
      assert.equal(result.status, 2, String(message));
      assert.match(result.stderr, message);
      assert.doesNotMatch(result.stdout, /gate=av-stub-pass/u);
    } finally {
      rmSync(checkout.dir, { recursive: true, force: true });
    }
  }
});

test('a root inside a Git repository, or one that already holds ws, is refused and left untouched', LINUX_ONLY, () => {
  const inGit = run({ prepare: (c) => mkdirSync(join(c.dir, '.git')), inspect: (c) => existsSync(join(c.dir, '.git')) });
  assert.equal(inGit.status, 2);
  assert.match(inGit.stderr, /root is inside a Git repository/u);
  assert.equal(inGit.survivors, true);
  const held = run({ prepare: (c) => mkdirSync(join(c.root, 'ws', 'precious'), { recursive: true }), inspect: (c) => existsSync(join(c.root, 'ws', 'precious')) });
  assert.equal(held.status, 2);
  assert.match(held.stderr, /root already holds ws/u);
  assert.equal(held.survivors, true);
});

test('the scenario is handed the artifact, the fixture and the prepared workspace, then the workspace is removed', LINUX_ONLY, () => {
  const result = run({});
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /gate=av-stub-pass\n/u);
  assert.match(result.stdout, /gate=workspace-prepared\n/u);
  assert.match(result.stdout, /stub=scenario-ran argc=4\n/u);
  assert.match(result.stdout, /stub=base-url value=http:\/\/127\.0\.0\.1:4444\n/u);
  assert.match(result.stdout, /stub=artifact-is-file value=true\n/u);
  assert.match(result.stdout, /stub=fixture-is-file value=true\n/u);
  assert.match(result.stdout, /stub=workspace-entries value=\.omnifrons\n/u, 'the scenario writes the mode file per leg');
  assert.match(result.stdout, /stub=policy value=\{"schema":1,"outbox":"\.omnifrons\/outbox","assetRootId":"main"\}\n/u);
  assert.match(result.stdout, /stub=bookmark-seeded-with-workspace value=true\n/u);
  assert.equal(result.workspaceLeft, false);
  assert.equal(result.rootKept, true);
  assert.equal(result.bookmarksAfter, null);
});

test('a pre-existing bookmarks file is restored byte for byte', LINUX_ONLY, () => {
  const original = 'file:///home/someone/Documents Documents\n';
  assert.equal(run({ bookmarks: original }).bookmarksAfter, original);
});

test('no printed line holds an absolute path or a file URI, even from a scenario that prints them and crashes', LINUX_ONLY, () => {
  const result = run({ scenarioBody: LEAKY_SCENARIO_BODY });
  const printed = result.stdout + result.stderr;
  assert.match(result.stdout, /stub=leak workspace=<path> fixture=<path>\n/u);
  assert.match(result.stderr, /crashed while reading/u);
  assert.ok(!printed.includes(result.dir));
  assert.ok(!printed.includes(tmpdir()));
  assert.doesNotMatch(printed, /file:\/\//iu);
  assert.deepEqual(leakedPaths(printed), []);
});

test('an AV1/AV2 rejection stops before the scenario; a wedged scenario is a gate, never a silent pass', LINUX_ONLY, () => {
  const rejected = run({ avBody: 'echo "gate=artifact-digest-mismatch"; exit 1' });
  assert.equal(rejected.status, 1);
  assert.doesNotMatch(rejected.stdout, /stub=scenario-ran/u);
  assert.equal(rejected.workspaceLeft, false);
  const wedged = run({ scenarioBody: "process.on('SIGTERM', () => {});\nsetTimeout(() => {}, 30_000);", scenarioTimeout: '1s' });
  assert.equal(wedged.status, 1);
  assert.match(wedged.stdout, /gate=scenario-(timeout|killed)/u);
  assert.equal(wedged.workspaceLeft, false);
});

test('a SIGTERM to the whole step still removes the workspace and restores the bookmark', LINUX_ONLY, async () => {
  const checkout = makeCheckout({ scenarioBody: "process.stdout.write('stub=scenario-sleeping\\n');\nsetTimeout(() => {}, 30_000);" });
  const original = 'file:///home/someone/Music Music\n';
  mkdirSync(dirname(bookmarksPath(checkout.home)), { recursive: true });
  writeFileSync(bookmarksPath(checkout.home), original);
  try {
    const child = spawn('bash', [checkout.script, join(checkout.dir, 'artifact.AppImage'), DIGEST, join(checkout.dir, 'fixture-agent'), checkout.root], { env: { ...process.env, HOME: checkout.home, VP001_AV_TIMEOUT: '5s', VP001_SCENARIO_TIMEOUT: '30s' }, detached: true });
    let stdout = '';
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
    });
    const exited = new Promise((resolve) => child.on('exit', (code) => resolve(code)));
    const deadline = Date.now() + 10_000;
    while (!stdout.includes('stub=scenario-sleeping') && Date.now() < deadline) await new Promise((resolve) => setTimeout(resolve, 50));
    assert.ok(existsSync(join(checkout.root, 'ws')));
    process.kill(-child.pid, 'SIGTERM');
    assert.notEqual(await exited, 0);
    assert.equal(existsSync(join(checkout.root, 'ws')), false);
    assert.equal(readFileSync(bookmarksPath(checkout.home), 'utf8'), original);
  } finally {
    rmSync(checkout.dir, { recursive: true, force: true });
  }
});

// -- The scenario's pieces. --

test('after a dead web process, the same session is tried first, then the one window, and the way is kept', async () => {
  const calls = [];
  const request = async (baseUrl, method, segments, body) => {
    calls.push(`${method} ${segments.slice(2).join('/')}${body ? ` ${body.handle}` : ''}`);
    return method === 'GET' ? ['w1'] : null;
  };
  let failing = true;
  const ctx = { baseUrl: 'http://x', sessionId: 's', request, script: async () => {
    if (failing) throw new Error('no such window');
    return 'read';
  } };
  const route = {};
  await assert.rejects(readAfterRestart({ ...ctx, script: async () => {
    throw new Error('no such window');
  } }, route, 'x'));
  assert.equal(route.way, 'switched-window');
  assert.deepEqual(calls, ['GET window/handles', 'POST window w1']);
  failing = false;
  assert.equal(await readAfterRestart(ctx, route, 'x'), 'read');
  const same = {};
  assert.equal(await readAfterRestart(ctx, same, 'x'), 'read');
  assert.equal(same.way, 'same-session');
});

test('no window to switch to leaves the way unknown, so the next reading tries the session again', async () => {
  for (const handles of [[], ['a', 'b'], null]) {
    const route = {};
    const ctx = { baseUrl: 'http://x', sessionId: 's', request: async () => handles, script: async () => {
      throw new Error('gone');
    } };
    await assert.rejects(readAfterRestart(ctx, route, 'x'), /no-window|gone/u);
    assert.equal(route.way, undefined, JSON.stringify(handles));
    assert.equal(await switchToOnlyWindow('http://x', 's', async () => handles), false);
  }
});

test('the legs run in order and stop at the first blocker, every part already judged kept', async () => {
  const order = [];
  const parts = {};
  const legs = {
    malformedLeg: async (ctx, p) => {
      order.push('malformed');
      p.malformed = { read: true };
      return null;
    },
    floodLeg: async () => {
      order.push('flood');
      return null;
    },
    restartLeg: async (ctx, p, leg) => {
      order.push(leg);
      return leg === 'kill' ? 'kill-not-recovered' : null;
    },
    cancelLeg: async () => {
      order.push('cancel');
      return null;
    },
  };
  assert.equal(await runLegs({}, parts, legs), 'kill-not-recovered');
  assert.deepEqual(order, ['malformed', 'flood', 'reload', 'kill']);
  assert.deepEqual(parts.malformed, { read: true });
});

test('a SIGTERM mid-session folds every fact, unproven, and closes the session', LINUX_ONLY, async () => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s15-scenario-')));
  const seen = [];
  const server = http.createServer((request, response) => {
    seen.push(`${request.method} ${request.url}`);
    request.resume();
    request.on('end', () => {
      if (request.method === 'POST' && request.url === '/session') {
        response.setHeader('Content-Type', 'application/json');
        response.end(JSON.stringify({ value: { sessionId: 'fake-session', capabilities: {} } }));
      } else if (request.method === 'DELETE') {
        response.setHeader('Content-Type', 'application/json');
        response.end(JSON.stringify({ value: null }));
      }
      // Anything else hangs: the scenario is mid-session when the signal lands.
    });
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  try {
    const workspace = join(dir, 'ws');
    mkdirSync(workspace);
    const fixture = join(dir, 'fixture.sh');
    writeFileSync(fixture, `#!/bin/sh\necho 'no manifest at ${dir}' >&2\nexit 3\n`, { mode: 0o755 });
    const child = spawn(process.execPath, [join(HERE, 'vp-s15-scenario.mjs'), `http://127.0.0.1:${server.address().port}`, join(dir, 'a.AppImage'), fixture, workspace], { env: { ...process.env, VP001_S15_BOOKMARKS_SEEDED: '0' } });
    let stdout = '';
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
    });
    const exited = new Promise((resolve) => child.on('exit', resolve));
    const deadline = Date.now() + 10_000;
    while (!stdout.includes('gate=session-created') && Date.now() < deadline) await new Promise((resolve) => setTimeout(resolve, 50));
    assert.match(stdout, /gate=session-created/u);
    child.kill('SIGTERM');
    assert.equal(await exited, 143);
    const facts = Object.fromEntries([...stdout.matchAll(/^observation=(\w+) value=(true|false)$/gmu)].map((match) => [match[1], match[2]]));
    for (const name of FACT_NAMES) assert.ok(name in facts, name);
    assert.equal(facts.identity_gated, 'true');
    for (const name of FACT_NAMES.filter((name) => name !== 'identity_gated')) assert.equal(facts[name], 'false', name);
    assert.match(stdout, /observation=fixture_manifests value=\{"s15-flood":false,"s15-malformed":false,"s15-steady":false\}/u);
    assert.match(stdout, /blocker=terminated: SIGTERM/u);
    assert.ok(seen.includes('DELETE /session/fake-session'));
    assert.ok(!stdout.includes(dir));
    assert.deepEqual(leakedPaths(stdout), []);
  } finally {
    server.closeAllConnections();
    server.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('the scenario prints no path for a workspace that is missing, and exits 2', LINUX_ONLY, () => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s15-scenario-')));
  try {
    const result = spawnSync(process.execPath, [join(HERE, 'vp-s15-scenario.mjs'), 'http://127.0.0.1:9', join(dir, 'a.AppImage'), join(dir, 'fixture'), join(dir, 'no-such-ws')], { encoding: 'utf8', timeout: 20_000 });
    assert.equal(result.status, 2);
    const printed = result.stdout + result.stderr;
    assert.match(printed, /blocker=workspace-unreadable/u);
    assert.ok(!printed.includes(dir), printed);
    assert.deepEqual(leakedPaths(printed), []);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

// -- The workflow step. --

/** The `run: |` body of the VP-S15 step, its commands only. */
function stepCommands() {
  const text = workflow();
  const step = text.slice(text.indexOf('- name: VP-001 VP-S15 scenario (evidence run)'));
  const body = step.slice(step.indexOf('run: |') + 'run: |'.length, step.indexOf('\n      - name:'));
  return { step: step.slice(0, step.indexOf('\n      - name:')), commands: body.split('\n').map((line) => line.trim()).filter((line) => line !== '' && !line.startsWith('#')) };
}

test('the workflow step sends both streams through the path filter before anything else runs', () => {
  const { commands } = stepCommands();
  assert.equal(commands[0], 'set -euo pipefail');
  assert.equal(commands[1], 'exec > >(LC_ALL=C.UTF-8 sed -u -E -f docs/evidence/VP-001/procedures/vp-s2-redact.sed) 2> >(LC_ALL=C.UTF-8 sed -u -E -f docs/evidence/VP-001/procedures/vp-s2-redact.sed >&2)');
});

test('the workflow step is gated like the other evidence steps, runs the driver under openbox and the driver, and keeps its transcript', () => {
  const { step, commands } = stepCommands();
  assert.ok(step.includes("if: runner.os == 'Linux' && github.event_name == 'workflow_dispatch' && inputs.vp001_scenario && hashFiles('rust-toolchain.toml') != '' && hashFiles('src-tauri/tauri.conf.json') != ''"));
  assert.match(step, /timeout-minutes: \d+/u);
  const joined = commands.join('\n');
  assert.ok(joined.includes('docs/evidence/VP-001/procedures/with-openbox.sh docs/evidence/VP-001/procedures/with-webdriver.sh docs/evidence/VP-001/procedures/vp-s15-linux.sh "$1" "$2" "$3" "$4"'));
  assert.ok(joined.includes('"${GITHUB_WORKSPACE}/target/release/vp-outbox-agent"'));
  assert.ok(joined.includes('transcript="${RUNNER_TEMP}/vp-001-vp-s15-transcript.txt"'));
  assert.match(joined, /\| tee "\$\{transcript\}"/u);
  const upload = workflow().slice(workflow().indexOf('- name: Upload VP-001 transcripts'));
  assert.ok(upload.includes('${{ runner.temp }}/vp-001-vp-s15-transcript.txt'));
});

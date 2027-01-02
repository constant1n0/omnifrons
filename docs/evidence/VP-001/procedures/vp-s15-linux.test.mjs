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
import { describeCallFailure, endLeftoverFixtures, endLeftoverFixturesNow, killByText, redactLine, runLegs, sizeWindow } from './vp-s15-scenario.mjs';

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

test('a failed call says why and how long, never with an empty reason', async () => {
  const { WebDriverProtocolError } = await import('./webdriver-session.mjs');
  const empty = new WebDriverProtocolError('', { status: 404, error: 'no such window' });
  assert.equal(describeCallFailure(empty, 31.6), 'name=no such window status=404 message="(empty)" ms=32');
  const pathy = new WebDriverProtocolError('could not read /tmp/secret/x.json\nsecond line', { status: 500, error: 'unknown error' });
  assert.equal(describeCallFailure(pathy, 5), 'name=unknown error status=500 message="could not read <path>" ms=5');
  const refused = Object.assign(new TypeError('fetch failed'), { cause: { code: 'ECONNREFUSED' } });
  assert.equal(describeCallFailure(refused, 0), 'name=TypeError code=ECONNREFUSED status=none message="fetch failed" ms=0');
  assert.equal(describeCallFailure(new Error('script exceeded 30000 ms'), 30_000), 'name=Error status=none message="script exceeded 30000 ms" ms=30000');
  for (const thrown of [null, undefined, '', 'x', { message: '' }]) {
    const line = describeCallFailure(thrown, 1);
    assert.match(line, /^name=\S+.* status=\S+ message="[^"]+" ms=1$/u, JSON.stringify(thrown));
  }
});

test('every fixture still running at the end is ended by its checked pid, and only that one', async () => {
  const alive = new Map([[10, '7'], [11, '8']]);
  const signals = [];
  const stat = (pid) => (alive.has(pid) ? `${pid} (vp-outbox-agent) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 ${alive.get(pid)} 1 1` : null);
  const kill = (pid, signal) => {
    signals.push(`${pid} ${signal}`);
    if (signal === 'SIGKILL' || pid === 10) alive.delete(pid);
  };
  const fixtures = [{ leg: 'kill', pid: 10, starttime: '7' }, { leg: 'cancel', pid: 11, starttime: '8' }, { leg: 'flood', pid: 12, starttime: '9' }, { leg: 'reload', pid: 11, starttime: '99' }];
  // 11 ignores SIGTERM; 12 is gone; the second 11 is another process by its start time.
  alive.set(11, '8');
  const ended = await endLeftoverFixtures(fixtures, { stat, kill, pause: async () => undefined });
  assert.deepEqual(ended, [{ leg: 'kill', pid: 10, signal: 'SIGTERM', state: 'gone' }, { leg: 'cancel', pid: 11, signal: 'SIGKILL', state: 'gone' }]);
  assert.deepEqual(signals, ['10 SIGTERM', '11 SIGTERM', '11 SIGKILL']);
  alive.set(13, '1');
  assert.deepEqual(endLeftoverFixturesNow([{ leg: 'kill', pid: 13, starttime: '1' }, { leg: 'x', pid: 13, starttime: '2' }], { stat, kill }), [{ leg: 'kill', pid: 13, signal: 'SIGKILL', state: 'gone' }]);
  assert.deepEqual(await endLeftoverFixtures([], { stat, kill }), []);
});

/** A fake X display for `killByText`: one viewable window of the app among others, a clipboard that grows, a click that ends the fixture or not. */
function fakeDisplay({ nonce, prompt, onClick = () => undefined, end = 'exited (code unreported)', copyWorks = () => true }) {
  const calls = [];
  let copies = 0;
  let stopped = false;
  let clipboard = '';
  const lines = (upTo) => ['State: idle', `State: ${stopped ? end : 'running'}`, `you: ${prompt}`, 'harness log: harness-logs/run-1-000000000-0.jsonl', ...Array.from({ length: 20 }, (_, n) => `vp-s15 run=${nonce} out=${n}`), 'Omnifrons recovered 21 entries of this run after the window restarted.', ...Array.from({ length: upTo - 20 }, (_, at) => `vp-s15 run=${nonce} out=${20 + at}`), ...(stopped ? [`state: ${end}`] : []), 'Candidates'].join('\n');
  const exec = (command, args, input) => {
    calls.push([command, ...args].join(' '));
    if (command === 'xclip' && args[0] === '-i') {
      clipboard = input;
      return '';
    }
    if (command === 'xdotool' && args[0] === 'key' && copyWorks(copies)) clipboard = lines(stopped ? 40 : 25 + 5 * (copies += 1));
    else if (command === 'xdotool' && args[0] === 'key') copies += 1;
    if (command === 'xdotool' && args[0] === 'search') return '101\n102\n';
    if (command === 'xwininfo') return args[1] === '101' ? '  Map State: IsViewable\n' : '  Map State: IsUnMapped\n';
    if (command === 'xdotool' && args[0] === 'mousemove') {
      stopped = true;
      onClick();
    }
    if (command === 'xclip') return clipboard;
    return '';
  };
  return { exec, calls };
}

test('after the kill the page is read through the app\'s one viewable window: copies, one click on Stop where it was measured, two copies after it', LINUX_ONLY, async () => {
  const { promptFor } = await import('./vp-s15-observations.mjs');
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s15-text-')));
  try {
    const nonce = '0123abcd-4567-89ef-0123-456789abcdef';
    const prompt = promptFor('kill', nonce);
    const starttime = readFileSync(`/proc/${process.pid}/stat`, 'utf8').split(') ')[1].split(' ')[19];
    writeFileSync(join(dir, 'vp-s15-status.json'), JSON.stringify({ mode: 's15-steady', nonce, pid: process.pid, starttime, stdout: 40, stderr: 0, pending: false, done: false }));
    const display = fakeDisplay({ nonce, prompt });
    const parts = { ends: {}, kill: { kill: { checked: true } } };
    const before = { page: 'p1', nonce, token: 'read-1', timeOrigin: 1, start: false, stop: true, badge: 'running', items: [[['#text', 'you: '], ['span', prompt, 0, 0]], [['span', 'harness log: harness-logs/run-1-000000000-0.jsonl', 0, 0]], ...Array.from({ length: 20 }, (_, n) => [['span', `vp-s15 run=${nonce} out=${n}`, 0, 0]])] };
    const rect = { x: 40, y: 1115, width: 1280, height: 1900, scrollX: 0, scrollY: 0, ratio: 1 };
    await killByText({ workspaceDir: dir, exec: display.exec, gone: async () => 'alive' }, parts, { prompt, nonce }, { kill: { found: { app: { pid: 4242 } } }, rect, before });
    assert.deepEqual(display.calls.filter((call) => call.startsWith('xdotool mousemove')), ['xdotool mousemove --window 101 40 1115 click 1'], 'one click, at the measured place');
    assert.equal(display.calls.filter((call) => call === 'xdotool key --clearmodifiers ctrl+a ctrl+c').length, 4, 'two copies before the click, two after');
    assert.ok(display.calls.every((call) => !call.includes('102') || call.startsWith('xwininfo')), 'the unmapped window is never driven');
    const text = parts.kill.text;
    assert.deepEqual([text.cameBack, text.continued, text.recovered, text.stopped], [true, true, false, false], 'this process does not end: the click is not proven by its effect');
    assert.equal(parts.ends.kill, undefined);
    assert.equal(display.calls.filter((call) => call === 'xclip -i -selection clipboard').length, 4, 'a marker on the clipboard before each copy');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('a copy that did not happen leaves the marker on the clipboard, and that copy unread', LINUX_ONLY, async () => {
  const { promptFor } = await import('./vp-s15-observations.mjs');
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s15-text-')));
  try {
    const nonce = '0123abcd-4567-89ef-0123-456789abcdef';
    const prompt = promptFor('kill', nonce);
    // The second copy's keys never reach the page: the old copy is not read again.
    const display = fakeDisplay({ nonce, prompt, copyWorks: (copies) => copies !== 1 });
    const parts = { ends: {}, kill: { kill: { checked: true } } };
    const before = { page: 'p1', nonce, token: 'read-1', timeOrigin: 1, start: false, stop: true, badge: 'running', items: [[['#text', 'you: '], ['span', prompt, 0, 0]], [['span', 'harness log: harness-logs/run-1-000000000-0.jsonl', 0, 0]], ...Array.from({ length: 20 }, (_, n) => [['span', `vp-s15 run=${nonce} out=${n}`, 0, 0]])] };
    await killByText({ workspaceDir: dir, exec: display.exec, gone: async () => 'gone' }, parts, { prompt, nonce }, { kill: { found: { app: { pid: 4242 } } }, rect: null, before });
    assert.deepEqual([parts.kill.text.cameBack, parts.kill.text.continued], [true, false], 'the second copy is unread');
    const working = fakeDisplay({ nonce, prompt });
    const parts2 = { ends: {}, kill: { kill: { checked: true } } };
    await killByText({ workspaceDir: dir, exec: working.exec, gone: async () => 'gone' }, parts2, { prompt, nonce }, { kill: { found: { app: { pid: 4242 } } }, rect: null, before });
    assert.deepEqual([parts2.kill.text.cameBack, parts2.kill.text.continued], [true, true], 'with every copy made');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('a Stop outside the window is never clicked', LINUX_ONLY, async () => {
  const { promptFor } = await import('./vp-s15-observations.mjs');
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s15-text-')));
  try {
    const nonce = '0123abcd-4567-89ef-0123-456789abcdef';
    const prompt = promptFor('kill', nonce);
    const display = fakeDisplay({ nonce, prompt });
    const parts = { ends: {}, kill: { kill: { checked: true } } };
    await killByText({ workspaceDir: dir, exec: display.exec, gone: async () => 'gone' }, parts, { prompt, nonce }, { kill: { found: { app: { pid: 4242 } } }, rect: { x: 423, y: 1115, width: 800, height: 600, scrollX: 0, scrollY: 815, ratio: 1 }, before: null });
    assert.deepEqual(display.calls.filter((call) => call.startsWith('xdotool mousemove')), []);
    assert.equal(parts.kill.text.stopped, false);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('the app\'s window is sized by its checked id before the legs, and the sizes obtained are printed', async () => {
  const calls = [];
  const exec = (command, args) => {
    calls.push([command, ...args].join(' '));
    if (command === 'xwininfo' && args[0] === '-root') return '  Width: 1280\n  Height: 2000\n';
    if (command === 'xdotool' && args[0] === 'search') return '7\n8\n';
    if (command === 'xwininfo') return args[1] === '7' ? '  Map State: IsViewable\n  Width: 1280\n  Height: 1900\n' : '  Map State: IsUnMapped\n  Width: 1\n  Height: 1\n';
    return '';
  };
  const rows = [{ pid: 9, ppid: 1, comm: 'bash', starttime: '1' }, { pid: 90, ppid: 9, comm: 'node', starttime: '1' }, { pid: 10, ppid: 9, comm: 'tauri-driver', starttime: '1' }, { pid: 11, ppid: 10, comm: 'WebKitWebDriver', starttime: '1' }, { pid: 12, ppid: 11, comm: 'omnifrons-shell', starttime: '2' }];
  const sized = await sizeWindow({ exec, self: 90, table: () => rows, script: async () => ({ width: 1280, height: 1876 }), pause: async () => undefined });
  assert.deepEqual(sized, { screen: { width: 1280, height: 2000 }, requested: { width: 1280, height: 1900 }, window: { width: 1280, height: 1900 }, viewport: { width: 1280, height: 1876 } });
  assert.ok(calls.includes('xdotool search --pid 12'));
  assert.ok(calls.includes('xdotool windowsize 7 1280 1900'), 'only the viewable window of the app is sized');
  assert.ok(!calls.some((call) => call.includes('windowsize 8')));
  const noApp = await sizeWindow({ exec, self: 90, table: () => [], script: async () => null, pause: async () => undefined });
  assert.deepEqual([noApp.window, calls.filter((call) => call.startsWith('xdotool windowsize')).length], [null, 1], 'no app, nothing sized');
});

test('the legs run in order, the kill last, and stop at the first blocker, every part already judged kept', async () => {
  const order = [];
  const parts = {};
  const leg = (name, blocker = null) => async (ctx, p) => {
    order.push(name);
    if (name === 'malformed') p.malformed = { read: true };
    return blocker;
  };
  const legs = { malformedLeg: leg('malformed'), floodLeg: leg('flood'), reloadLeg: leg('reload'), cancelLeg: leg('cancel'), killLeg: leg('kill') };
  assert.equal(await runLegs({}, parts, legs), null);
  assert.deepEqual(order, ['malformed', 'flood', 'reload', 'cancel', 'kill']);
  order.length = 0;
  assert.equal(await runLegs({}, parts, { ...legs, reloadLeg: leg('reload', 'reload-not-recovered') }), 'reload-not-recovered');
  assert.deepEqual(order, ['malformed', 'flood', 'reload']);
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
    assert.match(stdout, /observation=harness_ended_fixtures value=\[\]/u, 'printed apart, whatever happened');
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

test('the workflow installs the clipboard reader the kill leg\'s text way needs', () => {
  const packages = /extra-apt-packages: (.+)\n/u.exec(workflow())[1].split(' ');
  for (const name of ['xdotool', 'x11-utils', 'xclip']) assert.ok(packages.includes(name), name);
});

test('the VP-S15 step, and no other, gives its display a screen tall enough for the whole control area', () => {
  const { commands } = stepCommands();
  assert.ok(commands.includes("xvfb-run --auto-servernum --server-args='-screen 0 1280x2000x24' -- bash -c '"), commands.join('\n'));
  assert.equal(workflow().split("--server-args='-screen 0 1280x2000x24'").length - 1, 1);
});

test('a fixture neither its launch nor its account can place is listed as unfound, never taken for gone', async () => {
  const ended = await endLeftoverFixtures([{ leg: 'kill', nonce: 'n', mode: 's15-steady' }], { stat: () => null, account: () => null, kill: () => assert.fail('nothing to signal'), pause: async () => undefined });
  assert.deepEqual(ended, [{ leg: 'kill', pid: null, signal: null, state: 'unfound' }]);
  assert.deepEqual(endLeftoverFixturesNow([{ leg: 'kill', nonce: 'n', mode: 's15-steady' }], { stat: () => null }), [{ leg: 'kill', pid: null, signal: null, state: 'unfound' }]);
  const unreadable = await endLeftoverFixtures([{ leg: 'kill', pid: 7, starttime: '1' }], { stat: () => undefined, kill: () => assert.fail('an unreadable process is not signalled'), pause: async () => undefined });
  assert.deepEqual(unreadable, []);
});

test('the scenario\'s own filter and the path filter agree on paths after any number of leading slashes, and let none through', LINUX_ONLY, () => {
  const lines = [];
  for (const slashes of [1, 2, 3, 4, 7]) {
    const path = `${'/'.repeat(slashes)}tmp/PRIVATE/x`;
    // `reason://tmp/x` has the shape of a web address (scheme, host, path), which both filters keep by design.
    for (const before of [' ', '(', '[', '=', 'reason:', 'cc -I', 'cc --sysroot=', '\u00a0', '']) if (!(before === 'reason:' && slashes === 2)) lines.push(`bad ${before}${path} and more`);
  }
  lines.push('https://127.0.0.1:47619/x and tauri://localhost/x stay');
  const result = spawnSync('sed', ['-E', '-f', join(HERE, 'vp-s2-redact.sed')], { input: `${lines.join('\n')}\n`, encoding: 'utf8', env: { ...process.env, LC_ALL: 'C.UTF-8' }, timeout: 20_000 });
  assert.equal(result.status, 0, result.stderr);
  const filtered = result.stdout.split('\n').slice(0, -1);
  lines.forEach((line, at) => {
    assert.equal(filtered[at], redactLine(line), JSON.stringify(line));
    assert.ok(!filtered[at].includes('PRIVATE'), JSON.stringify(line));
  });
  assert.equal(filtered.at(-1), lines.at(-1));
});

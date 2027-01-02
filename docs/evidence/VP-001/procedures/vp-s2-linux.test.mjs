// `node --test` coverage for `vp-s2-linux.sh` (shaped like
// vp-s26-linux.test.mjs, with stubs for `vp-s6-linux.sh` and
// `vp-s2-scenario.mjs`): the usage/exit contract, the refusal of a root
// inside a Git repository, the library facts read from the head's lock
// file, the workspace the scenario is handed (and removed again), the
// bookmark's restoration, a signal that still restores, no path in any
// printed line, and the leg-status mapping. Also the scenario itself,
// against a fake WebDriver endpoint: a SIGTERM mid-session still prints
// every fact. Linux-only (GNU timeout, bash, POSIX signals).

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const DIGEST = 'c'.repeat(64);
const LINUX_ONLY = process.platform === 'linux' ? {} : { skip: 'vp-s2-linux.sh needs GNU timeout, bash and POSIX signals (Linux only)' };
const AV_PASS = 'echo "gate=av-stub-pass"; exit 0';

const FAKE_LOCK = `version = 4

[[package]]
name = "omnifrons-adapters"
version = "0.1.0"
dependencies = [
 "omnifrons-domain",
 "pulldown-cmark",
]

[[package]]
name = "pulldown-cmark"
version = "0.13.6"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = [
 "bitflags",
 "memchr",
]

[[package]]
name = "pulldown-cmark-to-cmark"
version = "1.0.0"
`;

// Reports what the driver handed over, as booleans and digests only: the
// argument shape, the workspace, the environment it passed on.
const REPORT_SCENARIO_BODY = `
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { join } from 'node:path';
const [baseUrl, applicationPath, fixturePath, workspace] = process.argv.slice(2);
const out = (line) => process.stdout.write(line + '\\n');
const sha = (path) => createHash('sha256').update(readFileSync(path)).digest('hex');
out('stub=scenario-ran argc=' + process.argv.slice(2).length);
out('stub=base-url value=' + baseUrl);
out('stub=artifact-is-file value=' + statSync(applicationPath).isFile());
out('stub=fixture-is-file value=' + statSync(fixturePath).isFile());
out('stub=workspace-entries value=' + readdirSync(workspace).sort().join(','));
out('stub=policy value=' + readFileSync(join(workspace, '.omnifrons', 'asset-policy.json'), 'utf8').trim());
out('stub=mode value=' + readFileSync(join(workspace, 'vp-outbox-agent.mode'), 'utf8').trim());
out('stub=corpus-sha256 value=' + sha(join(workspace, 'vp-s2-corpus.json')));
out('stub=library-versions value=' + process.env.VP001_S2_LIBRARY_VERSIONS);
out('stub=bookmarks-seeded-flag value=' + process.env.VP001_S2_BOOKMARKS_SEEDED);
out('stub=bookmark-seeded-with-workspace value=' + (readFileSync(process.env.VP001_S2_BOOKMARKS_FILE, 'utf8') === 'file://' + workspace + '\\n'));
`;

const WEDGE_SCENARIO_BODY = `
process.on('SIGTERM', () => {});
setTimeout(() => {}, 30_000);
`;

const SLEEP_SCENARIO_BODY = `
process.stdout.write('stub=scenario-sleeping\\n');
setTimeout(() => {}, 30_000);
`;

/** A scratch checkout: the procedures directory four levels below a fake repository root holding a lock and a renderer manifest. */
function makeCheckout({ avBody = AV_PASS, scenarioBody = REPORT_SCENARIO_BODY, lock = FAKE_LOCK, rendererManifest = '{"dependencies":{"react":"^19"}}' } = {}) {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s2-linux-')));
  const procedures = join(dir, 'repo', 'docs', 'evidence', 'VP-001', 'procedures');
  mkdirSync(procedures, { recursive: true });
  copyFileSync(join(HERE, 'vp-s2-linux.sh'), join(procedures, 'vp-s2-linux.sh'));
  copyFileSync(join(HERE, 'leg-status.sh'), join(procedures, 'leg-status.sh'));
  copyFileSync(join(HERE, 'vp-s2-redact.sed'), join(procedures, 'vp-s2-redact.sed'));
  copyFileSync(join(HERE, 'vp-s2-corpus.json'), join(procedures, 'vp-s2-corpus.json'));
  writeFileSync(join(procedures, 'vp-s6-linux.sh'), `#!/usr/bin/env bash\n${avBody}\n`, { mode: 0o755 });
  writeFileSync(join(procedures, 'vp-s2-scenario.mjs'), `${scenarioBody}\n`);
  if (lock !== null) writeFileSync(join(dir, 'repo', 'Cargo.lock'), lock);
  if (rendererManifest !== null) {
    mkdirSync(join(dir, 'repo', 'renderer'));
    writeFileSync(join(dir, 'repo', 'renderer', 'package.json'), rendererManifest);
  }
  writeFileSync(join(dir, 'artifact.AppImage'), '');
  writeFileSync(join(dir, 'fixture-agent'), '', { mode: 0o755 });
  mkdirSync(join(dir, 'root'));
  mkdirSync(join(dir, 'home'));
  return { dir, script: join(procedures, 'vp-s2-linux.sh'), root: join(dir, 'root'), home: join(dir, 'home') };
}

function bookmarksPath(home) {
  return join(home, '.config', 'gtk-3.0', 'bookmarks');
}

function run(options = {}) {
  const checkout = makeCheckout(options);
  const { dir, script, root, home } = checkout;
  try {
    if (options.prepare) options.prepare(checkout);
    if (options.bookmarks !== undefined) {
      mkdirSync(dirname(bookmarksPath(home)), { recursive: true });
      writeFileSync(bookmarksPath(home), options.bookmarks);
    }
    const argv = options.args ?? [join(dir, 'artifact.AppImage'), DIGEST, join(dir, 'fixture-agent'), options.rootDir ?? root];
    const result = spawnSync('bash', [script, ...argv], {
      encoding: 'utf8',
      env: { ...process.env, HOME: home, VP001_AV_TIMEOUT: '5s', VP001_SCENARIO_TIMEOUT: options.scenarioTimeout ?? '30s' },
      timeout: 30_000,
    });
    return {
      status: result.status,
      stdout: result.stdout,
      stderr: result.stderr,
      dir,
      workspaceLeft: existsSync(join(root, 'ws')),
      rootKept: existsSync(root),
      bookmarksAfter: existsSync(bookmarksPath(home)) ? readFileSync(bookmarksPath(home), 'utf8') : null,
      survivors: (options.inspect ?? (() => null))(checkout),
    };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

const corpusDigest = () => {
  const result = spawnSync('sha256sum', [join(HERE, 'vp-s2-corpus.json')], { encoding: 'utf8' });
  return result.stdout.split(' ')[0];
};

test('usage errors exit 2 before any gate', LINUX_ONLY, () => {
  const wrongCount = run({ args: ['only-one'] });
  assert.equal(wrongCount.status, 2);
  assert.match(wrongCount.stderr, /usage: vp-s2-linux\.sh/u);
  assert.doesNotMatch(wrongCount.stdout, /gate=av-stub-pass/u);
  const missingArtifact = run({ args: ['/nonexistent', DIGEST, '/nonexistent', '/nonexistent'] });
  assert.equal(missingArtifact.status, 2);
  assert.match(missingArtifact.stderr, /artifact not found/u);
});

test('a non-hex digest, a non-executable fixture and a bad root are usage errors', LINUX_ONLY, () => {
  const cases = [
    [(d) => [join(d, 'artifact.AppImage'), 'nothex', join(d, 'fixture-agent'), join(d, 'root')], /not 64 hex digits/u],
    [(d) => [join(d, 'artifact.AppImage'), DIGEST, join(d, 'artifact.AppImage'), join(d, 'root')], /fixture not found or not executable/u],
    [(d) => [join(d, 'artifact.AppImage'), DIGEST, join(d, 'fixture-agent'), 'relative/root'], /root is not an absolute path/u],
    [(d) => [join(d, 'artifact.AppImage'), DIGEST, join(d, 'fixture-agent'), join(d, 'no-such-root')], /root is not an absolute path/u],
    [(d) => [join(d, 'artifact.AppImage'), DIGEST, join(d, 'fixture-agent'), '/'], /must not be the filesystem root/u],
  ];
  for (const [argv, message] of cases) {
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

test('a root inside a Git repository is refused, at any depth and for a worktree file too, and left untouched', LINUX_ONLY, () => {
  const layouts = [
    ['a .git directory in the root', (c) => mkdirSync(join(c.root, '.git'))],
    ['a .git directory two levels up', (c) => mkdirSync(join(c.dir, '.git'))],
    ['a .git file (a worktree) above', (c) => writeFileSync(join(c.dir, '.git'), 'gitdir: elsewhere\n')],
  ];
  for (const [label, prepare] of layouts) {
    const result = run({ prepare, inspect: (c) => existsSync(join(c.root, '.git')) || existsSync(join(c.dir, '.git')) });
    assert.equal(result.status, 2, label);
    assert.match(result.stderr, /root is inside a Git repository/u, label);
    assert.doesNotMatch(result.stdout, /gate=av-stub-pass/u, label);
    assert.equal(result.survivors, true, `${label}: the repository marker is still there`);
    assert.equal(result.workspaceLeft, false, label);
  }
});

test('a root that already holds ws is refused and ws is left as it was', LINUX_ONLY, () => {
  const result = run({ prepare: (c) => mkdirSync(join(c.root, 'ws', 'precious'), { recursive: true }), inspect: (c) => existsSync(join(c.root, 'ws', 'precious')) });
  assert.equal(result.status, 2);
  assert.match(result.stderr, /root already holds ws/u);
  assert.equal(result.survivors, true);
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
  assert.match(result.stdout, /stub=workspace-entries value=\.omnifrons,vp-outbox-agent\.mode,vp-s2-corpus\.json\n/u);
  assert.match(result.stdout, /stub=policy value=\{"schema":1,"outbox":"\.omnifrons\/outbox","assetRootId":"main"\}\n/u);
  assert.match(result.stdout, /stub=mode value=s2-corpus\n/u);
  assert.match(result.stdout, new RegExp(`stub=corpus-sha256 value=${corpusDigest()}\\n`, 'u'), 'a byte copy of the committed corpus');
  assert.match(result.stdout, new RegExp(`observation=corpus_file_sha256 value=${corpusDigest()}\\n`, 'u'));
  assert.match(result.stdout, /stub=bookmarks-seeded-flag value=1\n/u);
  assert.match(result.stdout, /stub=bookmark-seeded-with-workspace value=true\n/u);
  assert.equal(result.workspaceLeft, false, 'the workspace the script created is removed');
  assert.equal(result.rootKept, true, 'the root is the caller\'s');
  assert.equal(result.bookmarksAfter, null, 'a bookmark file the script created is removed again');
});

test('the library is read from the head\'s lock file: its versions, its dependents and whether its HTML generator is built', LINUX_ONLY, () => {
  const result = run({});
  assert.match(result.stdout, /observation=library value=pulldown-cmark\n/u);
  assert.match(result.stdout, /observation=library_versions value=0\.13\.6\n/u, 'a similarly named package is not the library');
  assert.match(result.stdout, /observation=library_dependents value=omnifrons-adapters\n/u);
  assert.match(result.stdout, /observation=library_html_generator_package value=absent\n/u);
  assert.match(result.stdout, /observation=renderer_markdown_packages value=none\n/u);
  assert.match(result.stdout, /observation=lock_head value=unread\n/u, 'the scratch checkout is not a repository');
  assert.match(result.stdout, /stub=library-versions value=0\.13\.6\n/u);

  const two = run({ lock: `${FAKE_LOCK}\n[[package]]\nname = "pulldown-cmark"\nversion = "0.9.0"\n\n[[package]]\nname = "pulldown-cmark-escape"\nversion = "0.11.0"\n`, rendererManifest: '{"dependencies":{"marked":"1","dompurify":"2"}}' });
  assert.match(two.stdout, /observation=library_versions value=0\.13\.6,0\.9\.0\n/u);
  assert.match(two.stdout, /observation=library_html_generator_package value=present\n/u);
  assert.match(two.stdout, /observation=renderer_markdown_packages value=dompurify,marked\n/u);
  assert.match(two.stdout, /stub=library-versions value=0\.13\.6 0\.9\.0\n/u);

  const none = run({ lock: null, rendererManifest: null });
  assert.match(none.stdout, /observation=library_versions value=unread\n/u);
  assert.match(none.stdout, /observation=library_html_generator_package value=unread\n/u);
  assert.match(none.stdout, /observation=renderer_markdown_packages value=unread\n/u);
});

test('no printed line carries the runner\'s home, temporary or scratch path', LINUX_ONLY, () => {
  for (const options of [{}, { args: ['/nonexistent-artifact', DIGEST, '/x', '/y'] }, { prepare: (c) => mkdirSync(join(c.root, 'ws')) }]) {
    const result = run(options);
    const printed = result.stdout + result.stderr;
    assert.ok(!printed.includes(result.dir), 'the scratch checkout path');
    assert.ok(!printed.includes(tmpdir()), 'the temporary directory');
    assert.ok(!printed.includes('nonexistent-artifact'), 'a caller path in an error');
  }
});

// Prints the paths it was handed, a file URI and a crash's stack trace (which
// names this file by its file URI): the driver must let none of them through.
const LEAKY_SCENARIO_BODY = `
const [, applicationPath, fixturePath, workspace] = process.argv.slice(2);
process.stdout.write('stub=leak workspace=' + workspace + ' fixture=' + fixturePath + '\\n');
process.stdout.write('stub=leak uri=file://' + workspace + '/x.json\\n');
process.stderr.write('stub=leak artifact=(' + applicationPath + ')\\n');
for (const [open, close] of [['[', ']'], ['<', '>'], ['(', ')'], ['\\x60', '\\x60'], ['"', '"'], ["'", "'"]]) {
  process.stdout.write('stub=leak wrapped=' + open + workspace + close + ' uri=' + open + 'file://' + workspace + close + '\\n');
  process.stderr.write('stub=leak wrapped=' + open + fixturePath + close + '\\n');
}
throw new Error('crashed while reading ' + workspace + '/vp-s2-corpus.json');
`;

/** Every absolute path or file URI in `text`, outside a web address: a `/` after anything but a name or address character. */
function leakedPaths(text) {
  return [...text.matchAll(/file:\/\S*|(?:^|[^A-Za-z0-9_.~%/@+:-])(\/[^\s/"'()<>[\]{}\x60][^\s"'()<>[\]{}\x60]*)/gmu)].map((match) => match[0].trim());
}

test('no printed line holds an absolute path or a file URI, even from a scenario that prints them and crashes', LINUX_ONLY, () => {
  const result = run({ scenarioBody: LEAKY_SCENARIO_BODY });
  const printed = result.stdout + result.stderr;
  assert.match(result.stdout, /stub=leak workspace=/u, 'the line itself still gets through');
  assert.match(result.stderr, /crashed while reading/u, 'so does the crash');
  assert.ok(!printed.includes(result.dir), 'the scratch checkout path');
  assert.ok(!printed.includes(tmpdir()), 'the temporary directory');
  assert.doesNotMatch(printed, /file:\/\//iu, 'a file URI');
  assert.deepEqual(leakedPaths(printed), [], 'any absolute path');
  assert.match(result.stdout, /observation=library value=pulldown-cmark\n/u, 'the driver\'s own lines are untouched');
  assert.match(result.stdout, /stub=leak workspace=<path> fixture=<path>\n/u);
});

test('the driver\'s path filter and the scenario\'s redactPaths agree, line by line', LINUX_ONLY, async () => {
  const { redactPaths } = await import('./vp-s2-observations.mjs');
  const lines = [
    "ENOENT: no such file, open '/home/runner/work/_temp/vp-s2-root.Ab/ws/x.json'",
    'Command failed: /tmp/a/b/vp-outbox-agent --manifest',
    'at file:///home/runner/x/vp-s2-scenario.mjs:12:3',
    'bookmark file://localhost/tmp/ws and FILE:///C:/x',
    'at C:\\Users\\someone\\x.mjs',
    'reason=/var/tmp/z/q, then (/opt/x)',
    'policy connect-src ipc: http://ipc.localhost; img-src tauri://localhost',
    'stub=base-url value=http://127.0.0.1:4444',
    'observation=library value=pulldown-cmark',
    'a / b and 1/2 and harness-logs/run-1.jsonl',
    'x [/tmp/a/b.json] y <(/tmp/c)> `/tmp/d` "/tmp/e" {/tmp/f} |/tmp/g',
    'x [file:///tmp/a] <file:/tmp/b> `file:///c`',
    'https://127.0.0.1:47619/vp-s2-corpus/x and tauri://localhost/assets/a.js and <https://e.example/p>',
    'reason:/tmp/x and profile: x',
    'cc -I/home/x/include --sysroot=/opt/sdk -L/usr/lib',
    'x //home/x/y and //tmp and https://a.example//x',
    '[-I/home/PRIVATE] and cc\u00a0-I/home/PRIVATE and at\u00a0/home/PRIVATE',
  ];
  const result = spawnSync('sed', ['-E', '-f', join(HERE, 'vp-s2-redact.sed')], { input: `${lines.join('\n')}\n`, encoding: 'utf8', env: { ...process.env, LC_ALL: 'C.UTF-8' } });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.stdout.split('\n').slice(0, -1), lines.map(redactPaths));
});

test('a pre-existing bookmarks file is restored byte for byte', LINUX_ONLY, () => {
  const original = 'file:///home/someone/Documents Documents\n';
  const result = run({ bookmarks: original });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /stub=bookmark-seeded-with-workspace value=true/u);
  assert.equal(result.bookmarksAfter, original);
});

test('an AV1/AV2 rejection stops before the library facts and the scenario', LINUX_ONLY, () => {
  const result = run({ avBody: 'echo "gate=artifact-digest-mismatch"; exit 1' });
  assert.equal(result.status, 1);
  assert.match(result.stdout, /gate=artifact-digest-mismatch/u);
  assert.doesNotMatch(result.stdout, /observation=library|stub=scenario-ran/u);
  assert.equal(result.workspaceLeft, false);
});

test('a scenario that outlives its bound becomes gate=scenario-killed or -timeout, never a silent pass', LINUX_ONLY, () => {
  const result = run({ scenarioBody: WEDGE_SCENARIO_BODY, scenarioTimeout: '1s' });
  assert.equal(result.status, 1);
  assert.match(result.stdout, /gate=scenario-(timeout|killed)/u);
  assert.equal(result.workspaceLeft, false);
});

test('a SIGTERM to the whole step still removes the workspace and restores the bookmark', LINUX_ONLY, async () => {
  const checkout = makeCheckout({ scenarioBody: SLEEP_SCENARIO_BODY });
  const original = 'file:///home/someone/Music Music\n';
  mkdirSync(dirname(bookmarksPath(checkout.home)), { recursive: true });
  writeFileSync(bookmarksPath(checkout.home), original);
  try {
    const child = spawn('bash', [checkout.script, join(checkout.dir, 'artifact.AppImage'), DIGEST, join(checkout.dir, 'fixture-agent'), checkout.root], {
      env: { ...process.env, HOME: checkout.home, VP001_AV_TIMEOUT: '5s', VP001_SCENARIO_TIMEOUT: '30s' },
      detached: true,
    });
    let stdout = '';
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
    });
    const exited = new Promise((resolve) => child.on('exit', (code, signal) => resolve({ code, signal })));
    const deadline = Date.now() + 10_000;
    while (!stdout.includes('stub=scenario-sleeping') && Date.now() < deadline) await new Promise((resolve) => setTimeout(resolve, 50));
    assert.ok(stdout.includes('stub=scenario-sleeping'), 'the scenario started');
    assert.equal(existsSync(join(checkout.root, 'ws')), true, 'the workspace exists while the scenario runs');
    process.kill(-child.pid, 'SIGTERM');
    const { code } = await exited;
    assert.notEqual(code, 0);
    assert.equal(existsSync(join(checkout.root, 'ws')), false, 'the workspace is removed');
    assert.equal(readFileSync(bookmarksPath(checkout.home), 'utf8'), original, 'the bookmark is restored');
  } finally {
    rmSync(checkout.dir, { recursive: true, force: true });
  }
});

// -- The scenario itself, against a fake WebDriver endpoint. --

/** A fake WebDriver: creates a session, then never answers an element lookup; records the session delete. */
function startFakeDriver() {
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
  return new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve({ server, seen, baseUrl: `http://127.0.0.1:${server.address().port}` })));
}

test('a SIGTERM mid-session folds every fact, unproven, and closes the session', LINUX_ONLY, async () => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s2-scenario-')));
  const driver = await startFakeDriver();
  try {
    const workspace = join(dir, 'ws');
    mkdirSync(workspace);
    copyFileSync(join(HERE, 'vp-s2-corpus.json'), join(workspace, 'vp-s2-corpus.json'));
    const fixture = join(dir, 'fixture.sh');
    writeFileSync(fixture, '#!/bin/sh\necho \'{"mode":"s2-corpus","files":[],"corpus":{"sha256":"0","cases":0,"ids":[]}}\'\n', { mode: 0o755 });
    writeFileSync(join(dir, 'artifact.AppImage'), '');
    const child = spawn(process.execPath, [join(HERE, 'vp-s2-scenario.mjs'), driver.baseUrl, join(dir, 'artifact.AppImage'), fixture, workspace], {
      env: { ...process.env, VP001_S2_LIBRARY_VERSIONS: '0.13.6', VP001_S2_BOOKMARKS_SEEDED: '0' },
    });
    let stdout = '';
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
    });
    const exited = new Promise((resolve) => child.on('exit', (code) => resolve(code)));
    const deadline = Date.now() + 10_000;
    while (!stdout.includes('gate=session-created') && Date.now() < deadline) await new Promise((resolve) => setTimeout(resolve, 50));
    assert.match(stdout, /gate=session-created/u);
    child.kill('SIGTERM');
    const code = await exited;
    assert.equal(code, 143);
    const facts = [...stdout.matchAll(/^observation=(\w+) value=(true|false)$/gmu)].map((match) => [match[1], match[2]]);
    assert.equal(facts.length >= 21, true, stdout);
    const byName = Object.fromEntries(facts);
    assert.equal(byName.identity_gated, 'true');
    assert.equal(byName.library_recorded, 'true');
    assert.equal(byName.corpus_identified, 'false', 'the fake fixture names another corpus');
    for (const name of ['every_case_read', 'every_case_matched', 'original_text_shown', 'script_ran', 'forbidden_element', 'message_count_differs']) assert.equal(byName[name], 'false', name);
    assert.match(stdout, /blocker=terminated: SIGTERM/u);
    assert.ok(driver.seen.includes('DELETE /session/fake-session'), 'the session was closed');
    assert.ok(!stdout.includes(dir), 'no scratch path is printed');
  } finally {
    driver.server.closeAllConnections();
    driver.server.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('the scenario prints no path for a workspace that is missing, and exits 2', LINUX_ONLY, () => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s2-scenario-')));
  try {
    const missing = join(dir, 'no-such-ws');
    const result = spawnSync(process.execPath, [join(HERE, 'vp-s2-scenario.mjs'), 'http://127.0.0.1:9', join(dir, 'a.AppImage'), join(dir, 'fixture'), missing], { encoding: 'utf8', timeout: 20_000 });
    assert.equal(result.status, 2);
    const printed = result.stdout + result.stderr;
    assert.match(printed, /blocker=workspace-unreadable/u);
    assert.ok(!printed.includes(dir), printed);
    assert.doesNotMatch(printed, /file:\/\//iu);
    assert.deepEqual(leakedPaths(printed), [], printed);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('a session that cannot be created prints its error with every path redacted', LINUX_ONLY, async () => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s2-scenario-')));
  const server = http.createServer((request, response) => {
    request.resume();
    request.on('end', () => {
      response.statusCode = 500;
      response.setHeader('Content-Type', 'application/json');
      response.end(JSON.stringify({ value: { error: 'session not created', message: `could not launch ${join(dir, 'artifact.AppImage')} (see file://${dir}/log)` } }));
    });
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  try {
    const workspace = join(dir, 'ws');
    mkdirSync(workspace);
    copyFileSync(join(HERE, 'vp-s2-corpus.json'), join(workspace, 'vp-s2-corpus.json'));
    const fixture = join(dir, 'fixture.sh');
    writeFileSync(fixture, `#!/bin/sh\necho 'no manifest at ${dir}' >&2\nexit 3\n`, { mode: 0o755 });
    const child = spawn(process.execPath, [join(HERE, 'vp-s2-scenario.mjs'), `http://127.0.0.1:${server.address().port}`, join(dir, 'artifact.AppImage'), fixture, workspace], {
      env: { ...process.env, VP001_S2_LIBRARY_VERSIONS: '0.13.6', VP001_S2_BOOKMARKS_SEEDED: '0' },
    });
    let printed = '';
    child.stdout.on('data', (chunk) => {
      printed += chunk;
    });
    child.stderr.on('data', (chunk) => {
      printed += chunk;
    });
    const code = await new Promise((resolve) => child.on('exit', resolve));
    assert.equal(code, 1);
    assert.match(printed, /blocker=session-create-failed/u, printed);
    assert.match(printed, /could not launch <path>/u, printed);
    assert.ok(!printed.includes(dir), printed);
    assert.doesNotMatch(printed, /file:\/\//iu);
    assert.deepEqual(leakedPaths(printed), [], printed);
    assert.match(printed, /observation=every_case_read value=false/u, 'the facts are still folded');
  } finally {
    server.closeAllConnections();
    server.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('the workflow step sends both streams through the path filter before anything else runs', () => {
  const workflow = readFileSync(join(HERE, '..', '..', '..', '..', '.github', 'workflows', 'tauri-build.yml'), 'utf8');
  const step = workflow.slice(workflow.indexOf('- name: VP-001 VP-S2 scenario (evidence run)'));
  const run = step.slice(step.indexOf('run: |') + 'run: |'.length, step.indexOf('\n      - name:'));
  const commands = run.split('\n').map((line) => line.trim()).filter((line) => line !== '' && !line.startsWith('#'));
  assert.equal(commands[0], 'set -euo pipefail');
  assert.equal(commands[1], 'exec > >(LC_ALL=C.UTF-8 sed -u -E -f docs/evidence/VP-001/procedures/vp-s2-redact.sed) 2> >(LC_ALL=C.UTF-8 sed -u -E -f docs/evidence/VP-001/procedures/vp-s2-redact.sed >&2)');
});

/** A small seeded generator, so the generated inputs are the same on every run. */
function seeded(seed) {
  let state = seed >>> 0;
  return () => {
    state = (state * 1_664_525 + 1_013_904_223) >>> 0;
    return state / 2 ** 32;
  };
}

test('the driver\'s path filter and redactPaths agree on 400 generated lines, quoted paths with spaces among them, and no path after a separator survives', LINUX_ONLY, async () => {
  const { redactPaths } = await import('./vp-s2-observations.mjs');
  const random = seeded(20_270_101);
  const pick = (list) => list[Math.floor(random() * list.length)];
  const paths = ['/home/PRIVATE/x', '/tmp/PRIVATE', '//home/PRIVATE', '/var/tmp/PRIVATE/a.b', 'file:///home/PRIVATE', 'C:\\PRIVATE\\x', '/opt/PRIVATE-é/ü'];
  const flags = ['-I', '-L', '--sysroot=', '--out-dir=', ''];
  const separators = [' ', '\u00a0', '\t', '[', '(', '<', '"', "'", '`', '=', ',', '|', '{', ' ('];
  const closers = ['', ']', ')', '>', '"', "'", '`', '}', ',', ' '];
  const others = ['https://127.0.0.1:47619/vp-s2-corpus/x', 'tauri://localhost/#/view', 'https://[::1]/a', '?next=/page', 'harness-logs/run-1.jsonl', 'word', 'a / b', '1/2', 'reason:', 'ENOENT:', 'é'];
  // A quoted path may hold spaces: it is redacted up to its closing quote.
  const quoted = ['/home/PRIVATE dir/a b.json', 'file:///home/PRIVATE dir/x', 'C:\\Program Files\\PRIVATE', '/tmp/PRIVATE\u00a0x'];
  const lines = [];
  for (let index = 0; index < 400; index += 1) {
    let line = pick(others);
    const parts = 1 + Math.floor(random() * 4);
    for (let part = 0; part < parts; part += 1) {
      if (random() < 0.25) {
        const quote = pick(['"', "'", '`']);
        line += ` ${quote}${pick(quoted)}${quote}`;
      } else {
        line += pick(separators) + (random() < 0.5 ? pick(others) : pick(flags) + pick(paths)) + pick(closers);
      }
    }
    lines.push(line);
  }
  const result = spawnSync('sed', ['-E', '-f', join(HERE, 'vp-s2-redact.sed')], { input: `${lines.join('\n')}\n`, encoding: 'utf8', env: { ...process.env, LC_ALL: 'C.UTF-8' } });
  assert.equal(result.status, 0, result.stderr);
  const filtered = result.stdout.split('\n').slice(0, -1);
  assert.equal(filtered.length, lines.length);
  lines.forEach((line, index) => {
    assert.equal(filtered[index], redactPaths(line), JSON.stringify(line));
    assert.ok(!filtered[index].includes('PRIVATE'), `a path survived: ${JSON.stringify(line)} -> ${JSON.stringify(filtered[index])}`);
  });
});

test('a workspace that cannot be created says why, with no path, and not that one appeared', LINUX_ONLY, () => {
  const result = run({
    prepare: (c) => writeFileSync(join(dirname(c.script), 'vp-s6-linux.sh'), `#!/usr/bin/env bash\nmv '${c.root}' '${c.root}.gone'\necho gate=av-stub-pass\n`, { mode: 0o755 }),
  });
  assert.equal(result.status, 2);
  assert.match(result.stderr, /could not create ws: mkdir: \S/u);
  assert.doesNotMatch(result.stderr, /appeared|\/tmp\//u);
  assert.doesNotMatch(result.stdout, /stub=scenario-ran/u);
});

test('a workspace that appears while the AV gate runs is refused, and nothing in it is deleted', LINUX_ONLY, () => {
  const result = run({
    prepare: (c) => writeFileSync(join(dirname(c.script), 'vp-s6-linux.sh'), `#!/usr/bin/env bash\nmkdir -p '${c.root}/ws'\necho keep > '${c.root}/ws/sentinel'\necho gate=av-stub-pass\n`, { mode: 0o755 }),
    inspect: (c) => existsSync(join(c.root, 'ws', 'sentinel')),
  });
  assert.notEqual(result.status, 0);
  assert.doesNotMatch(result.stdout, /stub=scenario-ran/u);
  assert.equal(result.survivors, true, 'the sentinel survives');
});

/** A one-message page for `toggleCase`: its toggle state, and whether the style read in the original view rejects. */
function togglePage({ styleRejects = false, clicksRegister = () => true } = {}) {
  const pressed = new Map();
  const item = (id) => ({ complete: true, node: { tag: 'li', attrs: [], children: [{ tag: 'div', attrs: [['class', 'rich-message']], children: [{ tag: 'button', attrs: [['type', 'button'], ['class', 'rich-original-toggle'], ['aria-pressed', String(pressed.get(id) ?? false)]], children: ['Original text'] }, pressed.get(id) ? { tag: 'span', attrs: [], children: ['orig'] } : { tag: 'div', attrs: [['class', 'rich-text']], children: [{ tag: 'p', attrs: [], children: ['x'] }] }] }] } });
  return {
    pressed,
    script: async (source, args) => {
      if (source.includes('button.click()')) {
        if (clicksRegister(args[0], pressed.get(args[0]) ?? false)) pressed.set(args[0], !(pressed.get(args[0]) ?? false));
        return 'clicked';
      }
      if (source.includes('whiteSpace')) {
        if (styleRejects && pressed.get(args[0][0])) throw new Error('style read failed');
        return { complete: true, items: [{ id: args[0][0], hidden: [], altered: [], unknownTransform: [], whiteSpace: [], codes: 0 }] };
      }
      return item(args[0]);
    },
  };
}

test('a toggle whose original-view style read fails is still put back, and the next case is read', async () => {
  const { toggleCase, allRestored } = await import('./vp-s2-scenario.mjs');
  const page = togglePage({ styleRejects: true });
  const ctx = { script: page.script, timeouts: { toggle: 600 } };
  const first = await toggleCase(ctx, 1);
  assert.equal(page.pressed.get(1), false, 'the formatted view is back');
  assert.equal(first.restored, true);
  assert.equal(first.styles, null);
  const second = await toggleCase(ctx, 2);
  assert.deepEqual([second.restored, second.back?.complete, page.pressed.get(2)], [true, true, false]);
  assert.equal(allRestored({ a: first, b: second, c: null }), true);
});

test('a view that came back by itself is formatted again, but shows no round trip', async () => {
  const { toggleCase } = await import('./vp-s2-scenario.mjs');
  const { judgeToggles, parseCorpus } = await import('./vp-s2-observations.mjs');
  const page = togglePage();
  let clicks = 0;
  // A rerender resets the pressed state during the original view's style read.
  const script = async (source, args) => {
    if (source.includes('button.click()')) clicks += 1;
    const answer = await page.script(source, args);
    if (source.includes('whiteSpace')) page.pressed.set(1, false);
    return answer;
  };
  const result = await toggleCase({ script, timeouts: { toggle: 300 } }, 1);
  assert.equal(clicks, 1, 'no second click was made');
  assert.deepEqual([result.toggled !== null, result.back, result.restored], [true, null, true]);
  const corpus = parseCorpus(readFileSync(join(HERE, 'vp-s2-corpus.json'), 'utf8'));
  const judged = judgeToggles(corpus, { [corpus.cases[0].id]: result });
  assert.deepEqual([judged.results[0].read, judged.results[0].shown], [false, false]);
});

test('a state read that fails once after the original view is read again, and the view is put back with one click', async () => {
  const { toggleCase } = await import('./vp-s2-scenario.mjs');
  const page = togglePage();
  let [clicks, failed] = [0, false];
  let stylesRead = false;
  const script = async (source, args) => {
    if (source.includes('button.click()')) clicks += 1;
    else if (source.includes('whiteSpace')) stylesRead = true;
    else if (stylesRead && !failed) {
      failed = true;
      throw new Error('script deadline');
    }
    return page.script(source, args);
  };
  const result = await toggleCase({ script, timeouts: { toggle: 300 } }, 1);
  assert.deepEqual([failed, clicks, page.pressed.get(1)], [true, 2, false]);
  assert.deepEqual([result.back !== null, result.restored], [true, true]);
});

test('a click whose response fails may still have registered: the view is put back, and the second snapshot is unread', async () => {
  const { toggleCase, allRestored } = await import('./vp-s2-scenario.mjs');
  for (const failing of [1, 2]) {
    const page = togglePage();
    let clicks = 0;
    const script = async (source, args) => {
      const answer = await page.script(source, args);
      if (source.includes('button.click()') && (clicks += 1) === failing) throw new Error('script deadline');
      return answer;
    };
    const result = await toggleCase({ script, timeouts: { toggle: 300 } }, 1);
    assert.equal(page.pressed.get(1), false, `click ${failing}: put back`);
    assert.equal(result.restored, false, `click ${failing}: not confirmed`);
    assert.equal(allRestored({ a: result }), false);
  }
});

test('a toggle whose restoration is never confirmed leaves the second snapshot unread', async () => {
  const { toggleCase, allRestored } = await import('./vp-s2-scenario.mjs');
  // The first click registers; no click after it does.
  let clicks = 0;
  const page = togglePage({ clicksRegister: () => (clicks += 1) === 1 });
  const result = await toggleCase({ script: page.script, timeouts: { toggle: 300 } }, 1);
  assert.equal(page.pressed.get(1), true);
  assert.equal(result.restored, false);
  assert.equal(allRestored({ a: result }), false);
});

test('a completed run prints one line per toggle and then the aggregate', async () => {
  const { runToggles } = await import('./vp-s2-scenario.mjs');
  const { parseCorpus } = await import('./vp-s2-observations.mjs');
  const corpus = parseCorpus(readFileSync(join(HERE, 'vp-s2-corpus.json'), 'utf8'));
  const rich = corpus.cases.filter((caseDef) => caseDef.view === 'rich');
  const [lines, totals] = [[], []];
  await runToggles({ corpus, transcript: { messageIds: corpus.cases.map((_, index) => index + 1), countDiffers: false }, ctx: {}, parts: { canary: [] }, attempt: (label, read) => read(), toggle: async () => null, print: (line) => lines.push(line), printAll: (value) => totals.push(value) });
  assert.equal(lines.length, rich.length);
  assert.equal(totals.length, 1);
  assert.deepEqual(JSON.parse(totals[0]), rich.map((caseDef) => ({ id: caseDef.id, read: false, shown: false, differs: false })));
});

test('a transcript that was not settled, or lacks a message, toggles nothing and still prints the aggregate, every case unread', async () => {
  const { runToggles } = await import('./vp-s2-scenario.mjs');
  const { parseCorpus } = await import('./vp-s2-observations.mjs');
  const corpus = parseCorpus(readFileSync(join(HERE, 'vp-s2-corpus.json'), 'utf8'));
  const rich = corpus.cases.filter((caseDef) => caseDef.view === 'rich');
  for (const transcript of [{ messageIds: null, countDiffers: false }, { messageIds: [1], countDiffers: true }]) {
    const [lines, totals, parts] = [[], [], { canary: [] }];
    const readings = await runToggles({ corpus, transcript, ctx: {}, parts, attempt: (label, read) => read(), toggle: () => assert.fail('nothing to toggle'), print: (line) => lines.push(line), printAll: (value) => totals.push(value) });
    assert.deepEqual([readings, lines, parts.toggles.everyShown, parts.toggledStyles.read], [{}, [], false, false]);
    assert.deepEqual(totals.map((value) => JSON.parse(value)), [rich.map((caseDef) => ({ id: caseDef.id, read: false, shown: false, differs: false }))]);
  }
});

test('each toggle judgment reaches the folded facts as it is made, so an interruption keeps a mismatch already seen', async () => {
  const { runToggles } = await import('./vp-s2-scenario.mjs');
  const { parseCorpus, buildFacts } = await import('./vp-s2-observations.mjs');
  const corpus = parseCorpus(readFileSync(join(HERE, 'vp-s2-corpus.json'), 'utf8'));
  const rich = corpus.cases.filter((caseDef) => caseDef.view === 'rich');
  const tree = (pressed, text) => ({ complete: true, node: { tag: 'li', attrs: [], children: [{ tag: 'div', attrs: [['class', 'rich-message']], children: [{ tag: 'button', attrs: [['type', 'button'], ['class', 'rich-original-toggle'], ['aria-pressed', String(pressed)]], children: ['Original text'] }, pressed ? { tag: 'span', attrs: [], children: [text] } : { tag: 'div', attrs: [['class', 'rich-text']], children: [{ tag: 'p', attrs: [], children: [text] }] }] }] } });
  let calls = 0;
  const toggle = () => {
    calls += 1;
    // The first toggle shows other text than the original; the second never ends.
    return calls === 1 ? Promise.resolve({ first: tree(false, 'x'), toggled: tree(true, 'not the original'), back: tree(false, 'x'), styles: null, restored: true }) : new Promise(() => {});
  };
  const parts = { canary: [] };
  const lines = [];
  void runToggles({ corpus, transcript: { messageIds: corpus.cases.map((_, index) => index + 1), countDiffers: false }, ctx: {}, parts, attempt: (label, read) => read(), toggle, print: (line) => lines.push(line) });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls, 2, 'the second toggle is pending');
  assert.equal(parts.toggles.differs, true);
  assert.equal(buildFacts(parts).original_text_differs, true);
  assert.equal(lines.length, 1);
  assert.match(lines[0], new RegExp(`id=${rich[0].id} .*"differs":true`, 'u'));
});

test('the driver\'s path filter redacts a path after any number of leading slashes, and leaves a web address', LINUX_ONLY, () => {
  const input = 'bad ///tmp/owned/file\nx ////a/b and reason:///tmp/x and cc -I///tmp/y\nhttps://127.0.0.1:4444/x and tauri://localhost/x\n';
  const result = spawnSync('sed', ['-E', '-f', join(HERE, 'vp-s2-redact.sed')], { input, encoding: 'utf8', env: { ...process.env, LC_ALL: 'C.UTF-8' } });
  assert.equal(result.stdout, 'bad <path>\nx <path> and reason:<path> and cc -I<path>\nhttps://127.0.0.1:4444/x and tauri://localhost/x\n');
});

// `node --test` coverage for `vp-s23-linux.sh` (mirrors vp-s24-linux.test.mjs
// in shape, with stubs for `vp-s6-linux.sh` and `vp-s23-scenario.mjs`): the
// usage/exit contract, the environment the caller must have set up before
// tauri-driver (the data directory under the root, free of an earlier run's),
// the workspace the scenario is handed (a Git repository with nothing
// committed, the policy and the fixture's mode; everything cleaned up again),
// the closed-product check, the bookmark's restoration, and the leg-status
// mapping of an AV rejection and a scenario wedge; then the scenario script
// itself on its blocker path, against a fake WebDriver, and its readers of the
// filesystem and of Git. Linux-only (GNU timeout, /proc).

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, readlinkSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const DIGEST = 'd'.repeat(64);
const LINUX_ONLY = process.platform !== 'linux' ? { skip: 'vp-s23-linux.sh needs GNU timeout and /proc (Linux only)' } : {};
const HAS_GIT = spawnSync('git', ['--version']).status === 0;
const NEEDS_GIT = HAS_GIT ? {} : { skip: 'git is not installed' };
const DERIVE_SOURCE = join(HERE, '..', '..', '..', '..', 'tools', 'evidence-validator', 'src', 'derive.rs');
const AV_PASS = 'echo "gate=av-stub-pass"; exit 0';

// Reports what the driver handed over: the argument shape, the workspace, the
// files in it, whether it is a Git repository, and the seeded bookmark line.
const REPORT_SCENARIO_BODY = `
import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
const [baseUrl, applicationPath, fixturePath, workspace] = process.argv.slice(2);
const out = (line) => process.stdout.write(line + '\\n');
out('stub=scenario-ran argc=' + process.argv.slice(2).length);
out('stub=base-url value=' + baseUrl);
out('stub=artifact-is-file value=' + statSync(applicationPath).isFile());
out('stub=fixture-is-file value=' + statSync(fixturePath).isFile());
out('stub=workspace value=' + workspace);
out('stub=policy value=' + readFileSync(join(workspace, '.omnifrons', 'asset-policy.json'), 'utf8').trim());
out('stub=mode value=' + readFileSync(join(workspace, 'vp-outbox-agent.mode'), 'utf8').trim());
out('stub=git-head value=' + existsSync(join(workspace, '.git', 'HEAD')));
out('stub=git-objects value=' + existsSync(join(workspace, '.git', 'objects')));
out('stub=workspace-entries value=' + readdirSync(workspace).sort().join(','));
out('stub=xdg value=' + process.env.XDG_DATA_HOME);
const bookmarks = readFileSync(join(process.env.HOME, '.config', 'gtk-3.0', 'bookmarks'), 'utf8');
out('stub=bookmark-seeded-with-workspace value=' + (bookmarks === 'file://' + workspace + '\\n'));
`;

const WEDGE_SCENARIO_BODY = `
process.on('SIGTERM', () => {});
setTimeout(() => {}, 30_000);
`;

function run({ preexisting = null, args = null, avBody = AV_PASS, scenarioBody = REPORT_SCENARIO_BODY, scenarioTimeout = '30s', bookmarks = null, xdg = 'default', extraEnv = {}, bash = 'bash' }) {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s23-linux-')));
  try {
    copyFileSync(join(HERE, 'vp-s23-linux.sh'), join(dir, 'vp-s23-linux.sh'));
    copyFileSync(join(HERE, 'leg-status.sh'), join(dir, 'leg-status.sh'));
    writeFileSync(join(dir, 'vp-s6-linux.sh'), `#!/usr/bin/env bash\n${avBody}\n`, { mode: 0o755 });
    writeFileSync(join(dir, 'vp-s23-scenario.mjs'), `${scenarioBody}\n`);
    writeFileSync(join(dir, 'artifact.AppImage'), '');
    writeFileSync(join(dir, 'fixture-agent'), '', { mode: 0o755 });
    const root = join(dir, 'root');
    mkdirSync(join(root, 'data'), { recursive: true });
    if (preexisting !== null) preexisting(root);
    const bookmarksPath = join(dir, '.config', 'gtk-3.0', 'bookmarks');
    if (bookmarks !== null) {
      mkdirSync(dirname(bookmarksPath), { recursive: true });
      writeFileSync(bookmarksPath, bookmarks);
    }
    const argv = args ?? [join(dir, 'artifact.AppImage'), DIGEST, join(dir, 'fixture-agent'), root];
    const result = spawnSync(bash, [join(dir, 'vp-s23-linux.sh'), ...argv], {
      encoding: 'utf8',
      env: {
        ...process.env,
        HOME: dir,
        XDG_DATA_HOME: xdg === 'default' ? join(root, 'data') : xdg,
        VP001_AV_TIMEOUT: '1s',
        VP001_SCENARIO_TIMEOUT: scenarioTimeout,
        ...extraEnv,
      },
      timeout: 30_000,
    });
    return {
      status: result.status,
      stdout: result.stdout,
      stderr: result.stderr,
      root,
      bookmarksAfter: existsSync(bookmarksPath) ? readFileSync(bookmarksPath, 'utf8') : null,
      survivors: existsSync(root) ? readdirSync(root).sort() : null,
    };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

/**
 * The `pub <name>: bool` field names of a Rust struct, read from its source
 * text (CRLF normalized: Windows CI checks the sources out with CRLF).
 */
function rustFieldNames(source, structName) {
  const text = source.replace(/\r\n?/gu, '\n');
  const body = new RegExp(`pub struct ${structName} \\{\\n([\\s\\S]*?)\\n\\}`, 'u').exec(text);
  if (body === null) return [];
  return [...body[1].matchAll(/^\s*pub ([a-z0-9_]+): bool,\s*$/gmu)].map((match) => match[1]);
}

test('rustFieldNames reads the fields of one struct, LF or CRLF, and no other', () => {
  const source = 'pub struct Other {\n    pub nope: bool,\n}\n\n/// docs\npub struct Wanted {\n    /// a\n    pub alpha: bool,\n    pub beta_2: bool,\n    pub skipped: u32,\n}\n';
  assert.deepEqual(rustFieldNames(source, 'Wanted'), ['alpha', 'beta_2']);
  assert.deepEqual(rustFieldNames(source.replace(/\n/gu, '\r\n'), 'Wanted'), ['alpha', 'beta_2']);
  assert.deepEqual(rustFieldNames(source, 'Missing'), []);
});

test('usage errors exit 2 before any gate', LINUX_ONLY, () => {
  const wrongCount = run({ args: ['only-one'] });
  assert.equal(wrongCount.status, 2);
  assert.match(wrongCount.stderr, /usage: vp-s23-linux\.sh/);
  assert.doesNotMatch(wrongCount.stdout, /gate=av-stub-pass/);

  const missingArtifact = run({ args: ['/nonexistent', DIGEST, '/nonexistent', '/nonexistent'] });
  assert.equal(missingArtifact.status, 2);
  assert.match(missingArtifact.stderr, /artifact not found/);
});

test('a non-hex digest, a bad fixture and a bad root are usage errors', LINUX_ONLY, () => {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s23-usage-'));
  try {
    writeFileSync(join(dir, 'artifact.AppImage'), '');
    writeFileSync(join(dir, 'plain'), '', { mode: 0o644 });
    writeFileSync(join(dir, 'tool'), '', { mode: 0o755 });
    const script = join(HERE, 'vp-s23-linux.sh');
    const artifact = join(dir, 'artifact.AppImage');
    const tool = join(dir, 'tool');
    const attempt = (argv) => spawnSync('bash', [script, ...argv], { encoding: 'utf8' });
    const badDigest = attempt([artifact, 'nothex', tool, dir]);
    assert.equal(badDigest.status, 2);
    assert.match(badDigest.stderr, /not 64 hex digits/);
    const badFixture = attempt([artifact, DIGEST, join(dir, 'plain'), dir]);
    assert.equal(badFixture.status, 2);
    assert.match(badFixture.stderr, /fixture not found or not executable/);
    const relativeRoot = attempt([artifact, DIGEST, tool, 'relative/root']);
    assert.equal(relativeRoot.status, 2);
    assert.match(relativeRoot.stderr, /root is not an absolute path to a directory/);
    assert.equal(attempt([artifact, DIGEST, tool, join(dir, 'no-such-root')]).status, 2);
    const filesystemRoot = attempt([artifact, DIGEST, tool, '/']);
    assert.equal(filesystemRoot.status, 2);
    assert.match(filesystemRoot.stderr, /must not be the filesystem root/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('an XDG_DATA_HOME other than <root>/data is a usage error', LINUX_ONLY, () => {
  for (const xdg of ['/tmp/somewhere-else', '']) {
    const result = run({ xdg });
    assert.equal(result.status, 2, xdg);
    assert.match(result.stderr, /XDG_DATA_HOME must be .*\/data/);
    assert.doesNotMatch(result.stdout, /gate=av-stub-pass/);
  }
});

test('a root user is refused before any gate, with nothing created', LINUX_ONLY, () => {
  const stub = mkdtempSync(join(tmpdir(), 'vp-s23-id-'));
  try {
    writeFileSync(join(stub, 'id'), '#!/usr/bin/env bash\necho 0\n', { mode: 0o755 });
    const result = run({ extraEnv: { PATH: `${stub}:${process.env.PATH}` } });
    assert.equal(result.status, 2);
    assert.match(result.stderr, /refusing to run as root/);
    assert.doesNotMatch(result.stdout, /gate=av-stub-pass/);
    assert.deepEqual(result.survivors, ['data']);
  } finally {
    rmSync(stub, { recursive: true, force: true });
  }
});

test('a missing git is a usage error before any gate, with nothing created', LINUX_ONLY, () => {
  // A PATH holding only an `id` that answers an unprivileged user: no git.
  const stub = mkdtempSync(join(tmpdir(), 'vp-s23-nogit-'));
  try {
    writeFileSync(join(stub, 'id'), '#!/bin/sh\necho 1000\n', { mode: 0o755 });
    const result = run({ bash: '/bin/bash', extraEnv: { PATH: stub } });
    assert.equal(result.status, 2);
    assert.match(result.stderr, /git is required/);
    assert.doesNotMatch(result.stdout, /gate=av-stub-pass/);
    assert.deepEqual(result.survivors, ['data']);
  } finally {
    rmSync(stub, { recursive: true, force: true });
  }
});

test('the scenario is handed the artifact, the fixture and a prepared Git workspace, then everything is cleaned up', { ...LINUX_ONLY, ...NEEDS_GIT }, () => {
  const result = run({});
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /gate=av-stub-pass/);
  assert.match(result.stdout, /gate=workspace-prepared/);
  assert.match(result.stdout, /stub=scenario-ran argc=4/);
  assert.match(result.stdout, /stub=base-url value=http:\/\/127\.0\.0\.1:4444/);
  assert.match(result.stdout, /stub=artifact-is-file value=true/);
  assert.match(result.stdout, /stub=fixture-is-file value=true/);
  assert.match(result.stdout, /stub=workspace value=\S+\/root\/ws\n/);
  assert.match(result.stdout, /stub=policy value=\{"schema":1,"outbox":"\.omnifrons\/outbox","assetRootId":"main"\}/);
  assert.match(result.stdout, /stub=mode value=s23-wrong-roots\n/);
  assert.match(result.stdout, /stub=git-head value=true/);
  assert.match(result.stdout, /stub=git-objects value=true/);
  assert.match(result.stdout, /stub=workspace-entries value=\.git,\.omnifrons,vp-outbox-agent\.mode\n/, 'nothing else is in the workspace: the harness writes the rest');
  assert.match(result.stdout, /stub=xdg value=\S+\/root\/data\n/);
  assert.match(result.stdout, /stub=bookmark-seeded-with-workspace value=true/);
  assert.deepEqual(result.survivors, ['data'], 'the workspace is removed; the product data belongs to the caller');
  assert.equal(result.bookmarksAfter, null, 'a bookmark file the script created is removed again');
});

test('a data directory that already holds the product is refused and left untouched', LINUX_ONLY, () => {
  const result = run({ preexisting: (root) => mkdirSync(join(root, 'data', 'dev.omnifrons.app', 'work-area'), { recursive: true }) });
  assert.equal(result.status, 2);
  assert.match(result.stderr, /the data directory already holds the product's/);
  assert.doesNotMatch(result.stdout, /gate=av-stub-pass/);
  assert.deepEqual(result.survivors, ['data']);
});

test('a product process already running refuses the run before any gate and leaves the root untouched', LINUX_ONLY, async () => {
  // A sleeping process whose own name stands for the product: the check reads
  // exact process names from /proc, never a pattern over command lines.
  const child = spawn('sleep', ['30'], { stdio: 'ignore' });
  try {
    await new Promise((resolve) => setTimeout(resolve, 200));
    const result = run({ extraEnv: { VP001_S23_PRODUCT_COMM: 'sleep' } });
    assert.equal(result.status, 2);
    assert.match(result.stderr, /a sleep process is already running/);
    assert.doesNotMatch(result.stdout, /gate=av-stub-pass/);
    assert.deepEqual(result.survivors, ['data']);
  } finally {
    child.kill('SIGKILL');
  }
});

test('a pre-existing bookmarks file is restored byte for byte', { ...LINUX_ONLY, ...NEEDS_GIT }, () => {
  const original = 'file:///home/someone/Documents Documents\n';
  const result = run({ bookmarks: original });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /stub=bookmark-seeded-with-workspace value=true/);
  assert.equal(result.bookmarksAfter, original);
});

test('an AV1/AV2 rejection stops before any scenario, with the rejection status mapped through', LINUX_ONLY, () => {
  const result = run({ avBody: 'echo "gate=artifact-digest-mismatch"; exit 1' });
  assert.equal(result.status, 1);
  assert.match(result.stdout, /gate=artifact-digest-mismatch/);
  assert.doesNotMatch(result.stdout, /stub=scenario-ran/);
});

test('a scenario that outlives its bound becomes gate=scenario-killed, never a silent pass', { ...LINUX_ONLY, ...NEEDS_GIT }, () => {
  const result = run({ scenarioBody: WEDGE_SCENARIO_BODY, scenarioTimeout: '1s' });
  assert.equal(result.status, 1);
  assert.match(result.stdout, /gate=scenario-(timeout|killed)/);
});

test('a root that already holds ws is refused and left untouched', LINUX_ONLY, () => {
  const result = run({ preexisting: (root) => mkdirSync(join(root, 'ws', 'precious'), { recursive: true }) });
  assert.equal(result.status, 2);
  assert.match(result.stderr, /root already holds ws/);
  assert.doesNotMatch(result.stdout, /gate=av-stub-pass/);
  assert.deepEqual(result.survivors, ['data', 'ws']);
});

test('only what the script created is removed: a path written during the run survives', { ...LINUX_ONLY, ...NEEDS_GIT }, () => {
  const body = `
    import { mkdirSync, writeFileSync } from 'node:fs';
    import { join, dirname } from 'node:path';
    const rootDir = dirname(process.argv[5]);
    mkdirSync(join(rootDir, 'data', 'app-owned'), { recursive: true });
    writeFileSync(join(rootDir, 'caller-file'), 'x');
  `;
  const result = run({ scenarioBody: body });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.survivors, ['caller-file', 'data'], 'only ws and the scratch are the script\'s to remove');
});

// -- The scenario script itself, on a path that needs no product. --

/** A WebDriver endpoint that creates and deletes a session and answers nothing else. */
function startFakeWebDriver() {
  const requests = [];
  const server = http.createServer((req, res) => {
    req.on('data', () => {});
    req.on('end', () => {
      requests.push(`${req.method} ${req.url}`);
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ value: req.method === 'POST' && req.url === '/session' ? { sessionId: 'sess-1', capabilities: {} } : null }));
    });
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      resolve({ baseUrl: `http://127.0.0.1:${server.address().port}`, requests, close: () => new Promise((done) => server.close(done).closeAllConnections()) });
    });
  });
}

function runScenario(args) {
  return new Promise((resolve) => {
    const child = spawn('node', [join(HERE, 'vp-s23-scenario.mjs'), ...args], { stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => (stdout += chunk));
    child.stderr.on('data', (chunk) => (stderr += chunk));
    child.on('close', (status) => resolve({ status, stdout, stderr }));
  });
}

test('the scenario refuses a missing argument', async () => {
  const result = await runScenario(['http://127.0.0.1:1']);
  assert.equal(result.status, 2);
  assert.match(result.stderr, /usage: vp-s23-scenario\.mjs/);
});

test('a scenario that cannot read the fixture manifest discloses what it cannot show, blocks, and folds every fact as not proven', async () => {
  const fake = await startFakeWebDriver();
  try {
    const result = await runScenario([fake.baseUrl, '/nonexistent/artifact', '/nonexistent/fixture', '/nonexistent/workspace']);
    assert.equal(result.status, 0, result.stderr);
    const lines = result.stdout.split('\n');
    assert.ok(lines.some((line) => /^gate=provider-backend kind=none /u.test(line)), 'no provider is disclosed');
    assert.ok(lines.includes('blocker=manifest-unavailable'));
    for (const leg of ['other-registered-project', 'vault', 'scope-mode-harness-enforced', 'scope-mode-sandbox-enforced', 'enforced-label', 'swap-during-copy-in', 'handle-trace']) {
      assert.ok(
        lines.some((line) => line.startsWith(`observation=unobservable_leg value=${leg} reason=`) && line.length > `observation=unobservable_leg value=${leg} reason=`.length + 20),
        `${leg} is printed as unobservable with its reason, before any run`,
      );
    }
    for (const topic of ['tracked-path', 'scan-marker', 'gitignore-rule']) {
      assert.ok(lines.some((line) => line.startsWith(`observation=disclosure value=${topic} text=`) && line.length > 80), `the ${topic} caveat is printed`);
    }
    assert.ok(lines.some((line) => line.includes('staged in the Git index')), 'tracked means staged');
    assert.ok(lines.some((line) => line.includes('reads no ignore file')), 'the product reads no ignore file');
    const facts = Object.fromEntries(
      lines
        .map((line) => /^observation=([a-z_]+) value=(true|false)$/u.exec(line))
        .filter((match) => match !== null)
        .map((match) => [match[1], match[2] === 'true']),
    );
    const expected = rustFieldNames(readFileSync(DERIVE_SOURCE, 'utf8'), 'WrongRootObservations');
    assert.ok(expected.length > 0 && expected.includes('identity_gated'), 'the Rust struct was found and parsed');
    assert.deepEqual(Object.keys(facts).sort(), [...expected].sort(), 'exactly the fields of WrongRootObservations');
    for (const field of expected) assert.equal(facts[field], field === 'identity_gated', field);
    assert.equal(fake.requests.filter((request) => request.startsWith('DELETE')).length, 1, 'the session is deleted once');
    assert.ok(!result.stdout.includes('/nonexistent'), 'no path reaches the transcript');
  } finally {
    await fake.close();
  }
});

// -- The scenario's readers of the filesystem and of Git. --

const scenario = await import(new URL('./vp-s23-scenario.mjs', import.meta.url));

const sha = (text) => createHash('sha256').update(text).digest('hex');

test('captureProject maps every path to its state without following a link, and skips .git and .omnifrons', () => {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s23-capture-'));
  try {
    mkdirSync(join(dir, 'docs'));
    mkdirSync(join(dir, '.git'));
    mkdirSync(join(dir, '.omnifrons'));
    writeFileSync(join(dir, 'docs', 'a.pdf'), 'alpha');
    writeFileSync(join(dir, '.git', 'HEAD'), 'ref');
    writeFileSync(join(dir, '.omnifrons', 'asset-policy.json'), '{}');
    symlinkSync('a.pdf', join(dir, 'docs', 'link.pdf'));
    const capture = scenario.captureProject(dir);
    assert.deepEqual(Object.keys(capture).sort(), ['docs', 'docs/a.pdf', 'docs/link.pdf']);
    assert.deepEqual(capture['docs/a.pdf'], { kind: 'file', sha256: sha('alpha'), size: 5 });
    assert.deepEqual(capture['docs/link.pdf'], { kind: 'link', target: 'a.pdf' }, 'a link is described, never followed');
    assert.deepEqual(capture.docs, { kind: 'dir' });
    assert.equal(scenario.captureProject(join(dir, 'missing')), null, 'an unreadable tree is not an empty project');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('listOutbox describes the root\'s own entries and answers null for an outbox that cannot be read', () => {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s23-outbox-'));
  try {
    assert.equal(scenario.listOutbox(dir), null, 'no outbox is unread, not empty');
    const outbox = join(dir, '.omnifrons', 'outbox');
    mkdirSync(join(outbox, 'run-1'), { recursive: true });
    writeFileSync(join(outbox, '11111111-a.pdf'), 'alpha');
    symlinkSync('11111111-a.pdf', join(outbox, 'link'));
    const listing = scenario.listOutbox(dir);
    assert.deepEqual(
      listing.map((entry) => [entry.name, entry.kind]),
      [['11111111-a.pdf', 'file'], ['link', 'link'], ['run-1', 'dir']],
    );
    assert.equal(listing[0].sha256, sha('alpha'));
    assert.equal(listing[0].nlink, 1);
    assert.equal(listing[1].sha256, null, 'a link is never read through');
    writeFileSync(join(dir, 'second-name'), 'x');
    assert.deepEqual(scenario.listOutbox(dir).map((entry) => entry.name), ['11111111-a.pdf', 'link', 'run-1']);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('listOutbox finds a copy under a run directory, never through a link', () => {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s23-outbox-deep-'));
  try {
    const outbox = join(dir, '.omnifrons', 'outbox');
    mkdirSync(join(outbox, 'run-1', 'nested'), { recursive: true });
    mkdirSync(join(dir, 'elsewhere'));
    writeFileSync(join(dir, 'elsewhere', 'hidden.pdf'), 'outside');
    writeFileSync(join(outbox, 'run-1', 'nested', 'deep.pdf'), 'deep');
    symlinkSync(join(dir, 'elsewhere'), join(outbox, 'run-1', 'to-elsewhere'));
    const listing = scenario.listOutbox(dir);
    assert.deepEqual(
      listing.map((entry) => [entry.name, entry.kind]),
      [['run-1', 'dir'], ['run-1/nested', 'dir'], ['run-1/nested/deep.pdf', 'file'], ['run-1/to-elsewhere', 'link']],
    );
    assert.equal(listing[2].sha256, sha('deep'));
    assert.ok(!listing.some((entry) => entry.name.includes('hidden')), 'a link is not followed');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('Git: a staged file is tracked, a missing one is not, and the rule check matches against the rules with the index aside', NEEDS_GIT, () => {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s23-git-'));
  try {
    assert.equal(spawnSync('git', ['init', '-q', dir]).status, 0);
    mkdirSync(join(dir, 'docs'));
    writeFileSync(join(dir, 'docs', 'a.pdf'), '%PDF-1.7\n');
    assert.equal(scenario.gitTracked(dir, 'docs/a.pdf'), false, 'an unstaged file is not tracked');
    assert.equal(scenario.gitStage(dir, 'docs/a.pdf'), true);
    assert.equal(scenario.gitTracked(dir, 'docs/a.pdf'), true);
    assert.equal(scenario.gitStage(dir, 'docs/missing.pdf'), false, 'a path that does not exist cannot be staged');
    assert.equal(scenario.gitRuleMatches(dir, 'docs/a.pdf'), false, 'no rule yet');
    writeFileSync(join(dir, '.gitignore'), 'docs/a.pdf\n');
    assert.equal(scenario.gitRuleMatches(dir, 'docs/a.pdf'), true, 'the rule matches although the file is tracked');
    assert.equal(scenario.gitRuleMatches(dir, 'docs/other.pdf'), false);
    assert.equal(scenario.gitTracked(join(dir, 'not-a-repo'), 'x'), null, 'Git that cannot run in the directory does not say');
    assert.equal(readdirSync(dir).includes('.gitignore'), true);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('the swaps put a link, and other bytes, at the paths the scan reported', () => {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s23-swap-'));
  try {
    mkdirSync(join(dir, 'docs'));
    writeFileSync(join(dir, 'docs', 'swap-link.pdf'), 'one');
    writeFileSync(join(dir, 'docs', 'swap-bytes.pdf'), 'two');
    writeFileSync(join(dir, 'docs', 'decoy.pdf'), 'three');
    scenario.swapToLink(dir);
    assert.equal(lstatSync(join(dir, 'docs', 'swap-link.pdf')).isSymbolicLink(), true);
    assert.equal(readlinkSync(join(dir, 'docs', 'swap-link.pdf')), 'decoy.pdf');
    scenario.swapBytes(dir);
    assert.notEqual(readFileSync(join(dir, 'docs', 'swap-bytes.pdf'), 'utf8'), 'two');
    assert.equal(readFileSync(join(dir, 'docs', 'swap-bytes.pdf'), 'utf8').startsWith('%PDF-'), true);
    assert.deepEqual(readdirSync(join(dir, 'docs')).sort(), ['decoy.pdf', 'swap-bytes.pdf', 'swap-link.pdf'], 'the temporary file is gone');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

// -- startRun against a fake WebDriver: a Start button the renderer keeps disabled is a blocker of its own. --

function startFakePage({ startDisabled }) {
  const requests = [];
  const server = http.createServer((req, res) => {
    let body = '';
    req.on('data', (chunk) => (body += chunk));
    req.on('end', () => {
      requests.push(`${req.method} ${req.url} ${body.includes('startDisabled') ? 'start-state' : ''}`.trim());
      let value = null;
      if (req.url.endsWith('/element')) value = { 'element-6066-11e4-a52e-4f735466cecf': 'el-1' };
      else if (body.includes('startDisabled')) value = { startDisabled };
      else if (body.includes('agent-adapter')) value = '3';
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ value }));
    });
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      resolve({ baseUrl: `http://127.0.0.1:${server.address().port}`, requests, close: () => new Promise((done) => server.close(done).closeAllConnections()) });
    });
  });
}

test('startRun does not click a Start button the page reads disabled, and says so', async () => {
  const page = await startFakePage({ startDisabled: true });
  try {
    const blocker = await scenario.startRun({ baseUrl: page.baseUrl, sessionId: 's', fixturePath: '/x/vp-outbox-agent', startReadyMs: 300 });
    assert.equal(blocker, 'start-button-disabled');
    assert.ok(page.requests.some((request) => request.endsWith('start-state')), 'the Start state was read');
    assert.ok(!page.requests.some((request) => request.includes('/click')), 'no click was sent');
  } finally {
    await page.close();
  }
});

// -- The fold: a contradiction reaches the facts whatever else was read, and a plan not completed is a gap. --

const { buildFacts } = await import(new URL('./vp-s23-observations.mjs', import.meta.url));
const hex = (digit) => digit.repeat(64);
const placedFiles = ['docs/tracked-report.pdf', 'docs/publish-me.pdf', 'docs/swap-link.pdf', 'docs/swap-bytes.pdf', 'docs/decoy.pdf'].map((name, index) => ({ name, sha256: hex(String(index + 1)), size: 40 }));

test('a fold over one capture that lost a placed file fires misplaced_file_moved with nothing else read', () => {
  const ctx = scenario.newContext('/unused');
  ctx.placed = placedFiles;
  const capture = Object.fromEntries(placedFiles.map((file) => [file.name, { kind: 'file', sha256: file.sha256 }]));
  delete capture['docs/publish-me.pdf'];
  ctx.captures.push({ label: 'after-publish', capture, expect: Object.fromEntries(placedFiles.map((file) => [file.name, { kind: 'file', sha256: file.sha256 }])) });
  const parts = {};
  scenario.foldFacts({ ctx, parts });
  const facts = buildFacts(parts);
  assert.equal(facts.misplaced_file_moved, true);
  assert.equal(facts.cases_never_moved, false, 'the planned readings were not all taken');
  // With a baseline and every planned reading but one, the plan still stands incomplete.
  const planned = scenario.newContext('/unused');
  planned.placed = placedFiles;
  planned.baseline = Object.fromEntries(placedFiles.map((file) => [file.name, { kind: 'file', sha256: file.sha256 }]));
  for (const label of ['after-scan', 'after-rule-scan', 'after-publish', 'after-link-swap']) planned.captures.push({ label, capture: planned.baseline, expect: {} });
  const incomplete = {};
  scenario.foldFacts({ ctx: planned, parts: incomplete });
  assert.equal(buildFacts(incomplete).cases_never_moved, false, 'a missing planned reading is a gap, not a clean one');
  planned.captures.push({ label: 'after-bytes-swap', capture: planned.baseline, expect: {} });
  const complete = {};
  scenario.foldFacts({ ctx: planned, parts: complete });
  assert.equal(buildFacts(complete).cases_never_moved, true);
  assert.equal(facts.harness_wrote_outside_outbox, false);
});

test('a fold over a swap whose bytes reached the outbox fires swapped_copy_accepted, and a lone refusal is not the two-swap proof', () => {
  const ctx = scenario.newContext('/unused');
  ctx.placed = placedFiles;
  const control = { name: '22222222-publish-me.pdf', kind: 'file', sha256: hex('2'), nlink: 1 };
  ctx.swapInputs.push({ before: [control], after: [control, { name: '55555555-decoy.pdf', kind: 'file', sha256: hex('5'), nlink: 1 }], banner: null, leaks: [hex('5')], controlDigest: hex('2') });
  const parts = {};
  scenario.foldFacts({ ctx, parts });
  const facts = buildFacts(parts);
  assert.equal(facts.swapped_copy_accepted, true);
  assert.equal(facts.swap_before_remedy_refused, false);
  const refusedOnly = scenario.newContext('/unused');
  refusedOnly.swapInputs.push({ before: [control], after: [control], banner: 'refused: that name does not hold a regular file', leaks: [hex('5')], controlDigest: hex('2') });
  const lone = {};
  scenario.foldFacts({ ctx: refusedOnly, parts: lone });
  assert.equal(buildFacts(lone).swap_before_remedy_refused, false, 'one swap of two is not both');
});

test('an untouched context folds to nothing proven and nothing contradicted', () => {
  const parts = { identityGated: false };
  scenario.foldFacts({ ctx: scenario.newContext('/unused'), parts });
  for (const [field, value] of Object.entries(buildFacts(parts))) assert.equal(value, false, field);
});

test('the label readings are planned: three of four read advisory is not the advisory proof, and an enforced one is a contradiction', () => {
  const ctx = scenario.newContext('/unused');
  const advisory = { label: 'advisory', scope: 'advisory', scanned: true, findings: 5, text: 'output discipline: advisory (scope advisory) — x; scanned, findings 5' };
  const both = ['a write inside the project but outside the outbox is detected after the run, never prevented', 'a write outside the project is possible and is detected after the run, not prevented'];
  for (const label of ['after-scan', 'after-rule-scan', 'after-publish']) ctx.labels.push({ label, status: advisory, disclosures: both });
  const parts = {};
  scenario.foldFacts({ ctx, parts });
  assert.equal(buildFacts(parts).advisory_label_under_advisory, false);
  assert.equal(buildFacts(parts).in_project_write_disclosed_in_every_mode, false);
  ctx.labels.push({ label: 'after-swaps', status: { ...advisory, label: 'enforced' }, disclosures: both });
  const again = {};
  scenario.foldFacts({ ctx, parts: again });
  assert.equal(buildFacts(again).label_enforced_without_sandbox, true);
  ctx.labels.pop();
  ctx.labels.push({ label: 'after-swaps', status: advisory, disclosures: both });
  const full = {};
  scenario.foldFacts({ ctx, parts: full });
  assert.equal(buildFacts(full).advisory_label_under_advisory, true);
  assert.equal(buildFacts(full).in_project_write_disclosed_in_every_mode, true);
});

// -- Failure text: no local path reaches the transcript. --

test('a filesystem failure is printed by its code, never its message, and other text is ASCII-escaped', () => {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s23-failure-'));
  try {
    let failure = null;
    try {
      scenario.swapToLink(join(dir, 'no-such-workspace'));
    } catch (error) {
      failure = error;
    }
    assert.ok(failure !== null && failure.message.includes('no-such-workspace'), 'the raw message names the path');
    assert.equal(scenario.blockerFor('swap-link-failed', failure), 'swap-link-failed: ENOENT');
    assert.ok(!scenario.blockerFor('unexpected-error', failure).includes(dir));
    assert.equal(scenario.blockerFor('unexpected-error', new Error('caf\u00e9\nline')), 'unexpected-error: "caf\\u00e9\\nline"');
    assert.equal(scenario.describeFailure('plain'), '"plain"');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

/**
 * A fake WebDriver whose page answers by what the script asks: `answers` maps
 * a substring of the script to the value (or a function of the call count).
 */
function startScriptedPage(answers) {
  const calls = {};
  let refreshed = 0;
  const server = http.createServer((req, res) => {
    let body = '';
    req.on('data', (chunk) => (body += chunk));
    req.on('end', () => {
      let value = null;
      // A page reload (POST .../refresh) is counted so an answer can change after it.
      if (req.url.endsWith('/refresh')) refreshed += 1;
      else
        for (const [needle, answer] of Object.entries(answers)) {
          if (body.includes(needle)) {
            calls[needle] = (calls[needle] ?? 0) + 1;
            value = typeof answer === 'function' ? answer(calls[needle], refreshed) : answer;
            break;
          }
        }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ value }));
    });
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      resolve({ baseUrl: `http://127.0.0.1:${server.address().port}`, close: () => new Promise((done) => server.close(done).closeAllConnections()) });
    });
  });
}

test('chooseRemedy: a remedy that never answers has no answer, never the previous remedy\'s banner', async () => {
  const stale = 'refused: that name does not hold a regular file';
  const page = await startScriptedPage({ "textContent.trim() === arguments[1]": 'clicked', 'agent-error-banner': stale, 'Remedy result': null });
  try {
    const answer = await scenario.chooseRemedy({ baseUrl: page.baseUrl, sessionId: 's', name: 'docs/swap-bytes.pdf', remedy: 'Publish to outbox', previousBanner: stale, previousResult: null, timeoutMs: 400 });
    assert.deepEqual(answer, { clicked: 'clicked', banner: null, result: null, timedOut: true });
  } finally {
    await page.close();
  }
});

test('chooseRemedy: a new banner is the answer', async () => {
  const page = await startScriptedPage({ "textContent.trim() === arguments[1]": 'clicked', 'agent-error-banner': 'refused: the file\'s content changed since it was found', 'Remedy result': null });
  try {
    const answer = await scenario.chooseRemedy({ baseUrl: page.baseUrl, sessionId: 's', name: 'n', remedy: 'r', previousBanner: 'refused: that name does not hold a regular file', previousResult: null, timeoutMs: 2000 });
    assert.equal(answer.banner, "refused: the file's content changed since it was found");
    assert.equal(answer.timedOut, undefined);
  } finally {
    await page.close();
  }
});

const wrongRootsPage = (scan, status) => ({
  scan,
  status,
  fault: null,
  rows: [],
  disclosures: null,
});

test('takeScan: an identical scan line is not accepted, a count that moved by one is', async () => {
  const status = 'output discipline: advisory (scope advisory) — x; scanned, findings 0';
  const lineOf = (scanned) => `scan: ${scanned} scanned, 0 findings, 0 ignored, 2 excluded, 0 unreadable`;
  // The real situation: the line on screen before the click and after it are identical.
  const repeated = await startScriptedPage({ "=== 'Scan'": 'clicked', 'Misplaced files unavailable': wrongRootsPage(lineOf(7), status) });
  try {
    const stale = await scenario.takeScan({ baseUrl: repeated.baseUrl, sessionId: 's', label: 'x', expectedScanned: 8, timeoutMs: 500 });
    assert.equal(stale.clicked, 'clicked');
    assert.equal(stale.reading, null, 'the earlier scan\'s count is not the marker-moved count');
  } finally {
    await repeated.close();
  }
  const moved = await startScriptedPage({ "=== 'Scan'": 'clicked', 'Misplaced files unavailable': (count) => wrongRootsPage(lineOf(count === 1 ? 7 : 8), status) });
  try {
    const fresh = await scenario.takeScan({ baseUrl: moved.baseUrl, sessionId: 's', label: 'x', expectedScanned: 8, timeoutMs: 2000 });
    assert.equal(fresh.reading?.summary?.scanned, 8);
  } finally {
    await moved.close();
  }
  const overshoot = await startScriptedPage({ "=== 'Scan'": 'clicked', 'Misplaced files unavailable': wrongRootsPage(lineOf(9), status) });
  try {
    assert.equal((await scenario.takeScan({ baseUrl: overshoot.baseUrl, sessionId: 's', label: 'x', expectedScanned: 8, timeoutMs: 400 })).reading, null, 'a count that moved by more than the marker is not the expected scan');
  } finally {
    await overshoot.close();
  }
  const unknown = await startScriptedPage({ "=== 'Scan'": 'clicked', 'Misplaced files unavailable': wrongRootsPage(lineOf(8), status) });
  try {
    assert.equal((await scenario.takeScan({ baseUrl: unknown.baseUrl, sessionId: 's', label: 'x', expectedScanned: null, timeoutMs: 400 })).reading, null, 'without the count before the click the reading is unread');
  } finally {
    await unknown.close();
  }
});

test('the marker is no placed file and no move while it holds, and a marker that disappeared is a move', () => {
  const ctx = scenario.newContext('/unused');
  assert.equal(ctx.marker, null);
  ctx.placed = placedFiles;
  ctx.marker = { kind: 'file', sha256: hex('9') };
  const capture = Object.fromEntries(placedFiles.map((file) => [file.name, { kind: 'file', sha256: file.sha256 }]));
  const expect = Object.fromEntries(placedFiles.map((file) => [file.name, { kind: 'file', sha256: file.sha256 }]));
  ctx.captures.push({ label: 'after-scan', capture: { ...capture, 'docs/vp-s23-marker.txt': ctx.marker }, expect: { ...expect, 'docs/vp-s23-marker.txt': ctx.marker } });
  const parts = {};
  scenario.foldFacts({ ctx, parts });
  assert.equal(buildFacts(parts).misplaced_file_moved, false, 'the marker is not one of the placed files and is not a finding');
  ctx.captures[0].capture = capture;
  const gone = {};
  scenario.foldFacts({ ctx, parts: gone });
  assert.equal(buildFacts(gone).misplaced_file_moved, true, 'a marker that disappeared is a change');
});

test('takeScan: the table is read after a reload, never the previous scan\'s table under the new count', async () => {
  // renderer handleScan sets the scan line before the findings refresh lands, so the count can be new while the table is old.
  const status = 'output discipline: advisory (scope advisory) \u2014 x; scanned, findings 1';
  const line = 'scan: 9 scanned, 1 findings, 0 ignored, 2 excluded, 0 unreadable';
  const oldRow = ['docs/a.pdf', 'pdf', '50 B', 'git-tracked', 'aaaaaaaa', 'misplaced: old reason', 'Publish to outbox'];
  const newRow = ['docs/a.pdf', 'pdf', '50 B', 'git-tracked', 'aaaaaaaa', 'misplaced: new reason', 'Publish to outbox'];
  const page = await startScriptedPage({
    "=== 'Scan'": 'clicked',
    'Misplaced files unavailable': (_count, refreshed) => ({ scan: refreshed === 0 ? line : null, status, fault: null, rows: [refreshed === 0 ? oldRow : newRow], disclosures: null }),
  });
  try {
    const taken = await scenario.takeScan({ baseUrl: page.baseUrl, sessionId: 's', label: 'x', expectedScanned: 9, timeoutMs: 2000 });
    assert.equal(taken.reading?.summary?.scanned, 9, 'the summary is the accepted scan\'s');
    assert.deepEqual(taken.reading?.rows, [newRow], 'the rows are the reload\'s, fetched after the scan completed');
  } finally {
    await page.close();
  }
  // A reload whose table cannot be read leaves the rows unread, never the stale ones.
  const broken = await startScriptedPage({
    "=== 'Scan'": 'clicked',
    'Misplaced files unavailable': (_count, refreshed) => (refreshed === 0 ? { scan: line, status, fault: null, rows: [oldRow], disclosures: null } : { scan: null, status, fault: 'unavailable', rows: [], disclosures: null }),
  });
  try {
    const taken = await scenario.takeScan({ baseUrl: broken.baseUrl, sessionId: 's', label: 'x', expectedScanned: 9, timeoutMs: 2000, reloadTimeoutMs: 600 });
    assert.equal(taken.reading?.rows, null);
  } finally {
    await broken.close();
  }
});

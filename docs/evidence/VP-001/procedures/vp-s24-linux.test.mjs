// `node --test` coverage for `vp-s24-linux.sh` (mirrors vp-s25-linux.test.mjs
// in shape, with stubs for `vp-s6-linux.sh` and `vp-s24-scenario.mjs`): the
// usage/exit contract, the environment the caller must have set up before
// tauri-driver (the data directory under the root, free of an earlier run's),
// the workspace and the fake provider the scenario is handed (and everything
// cleaned up again), the closed-product check, the bookmark's restoration,
// and the leg-status mapping of an AV rejection and a scenario wedge; then
// the scenario script itself on its blocker path, against a fake WebDriver.
// Linux-only (GNU timeout, /proc).

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const DIGEST = 'd'.repeat(64);
// The driver refuses a root user, so these tests run as the unprivileged user CI uses.
const LINUX_ONLY = process.platform !== 'linux' ? { skip: 'vp-s24-linux.sh needs GNU timeout and /proc (Linux only)' } : process.getuid?.() === 0 ? { skip: 'vp-s24-linux.sh refuses a root user' } : {};
const DERIVE_SOURCE = join(HERE, '..', '..', '..', '..', 'tools', 'evidence-validator', 'src', 'derive.rs');
const AV_PASS = 'echo "gate=av-stub-pass"; exit 0';

// Reports what the driver handed over: the argument shape, the workspace, the
// files in it, and the seeded bookmark line.
const REPORT_SCENARIO_BODY = `
import { readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
const [baseUrl, applicationPath, fixturePath, providerPath, workspace] = process.argv.slice(2);
const out = (line) => process.stdout.write(line + '\\n');
out('stub=scenario-ran argc=' + process.argv.slice(2).length);
out('stub=base-url value=' + baseUrl);
out('stub=artifact-is-file value=' + statSync(applicationPath).isFile());
out('stub=fixture-is-file value=' + statSync(fixturePath).isFile());
out('stub=provider-is-file value=' + statSync(providerPath).isFile());
out('stub=workspace value=' + workspace);
out('stub=policy value=' + readFileSync(join(workspace, '.omnifrons', 'asset-policy.json'), 'utf8').trim());
out('stub=mode value=' + readFileSync(join(workspace, 'vp-outbox-agent.mode'), 'utf8').trim());
out('stub=xdg value=' + process.env.XDG_DATA_HOME);
const bookmarks = readFileSync(join(process.env.HOME, '.config', 'gtk-3.0', 'bookmarks'), 'utf8');
out('stub=bookmark-seeded-with-workspace value=' + (bookmarks === 'file://' + workspace + '\\n'));
`;

const WEDGE_SCENARIO_BODY = `
process.on('SIGTERM', () => {});
setTimeout(() => {}, 30_000);
`;

function run({ preexisting = null, args = null, avBody = AV_PASS, scenarioBody = REPORT_SCENARIO_BODY, scenarioTimeout = '30s', bookmarks = null, xdg = 'default', extraEnv = {}, providerMode = 0o755 }) {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s24-linux-')));
  try {
    copyFileSync(join(HERE, 'vp-s24-linux.sh'), join(dir, 'vp-s24-linux.sh'));
    copyFileSync(join(HERE, 'leg-status.sh'), join(dir, 'leg-status.sh'));
    writeFileSync(join(dir, 'vp-s6-linux.sh'), `#!/usr/bin/env bash\n${avBody}\n`, { mode: 0o755 });
    writeFileSync(join(dir, 'vp-s24-scenario.mjs'), `${scenarioBody}\n`);
    writeFileSync(join(dir, 'artifact.AppImage'), '');
    writeFileSync(join(dir, 'fixture-agent'), '', { mode: 0o755 });
    writeFileSync(join(dir, 'fake-provider'), '', { mode: providerMode });
    chmodSync(join(dir, 'fake-provider'), providerMode);
    const root = join(dir, 'root');
    mkdirSync(join(root, 'data'), { recursive: true });
    if (preexisting !== null) preexisting(root);
    const bookmarksPath = join(dir, '.config', 'gtk-3.0', 'bookmarks');
    if (bookmarks !== null) {
      mkdirSync(dirname(bookmarksPath), { recursive: true });
      writeFileSync(bookmarksPath, bookmarks);
    }
    const argv = args ?? [join(dir, 'artifact.AppImage'), DIGEST, join(dir, 'fixture-agent'), join(dir, 'fake-provider'), root];
    const result = spawnSync('bash', [join(dir, 'vp-s24-linux.sh'), ...argv], {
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
  assert.match(wrongCount.stderr, /usage: vp-s24-linux\.sh/);
  assert.doesNotMatch(wrongCount.stdout, /gate=av-stub-pass/);

  const missingArtifact = run({ args: ['/nonexistent', DIGEST, '/nonexistent', '/nonexistent', '/nonexistent'] });
  assert.equal(missingArtifact.status, 2);
  assert.match(missingArtifact.stderr, /artifact not found/);
});

test('a non-hex digest, a bad fixture or fake provider, and a bad root are usage errors', LINUX_ONLY, () => {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s24-usage-'));
  try {
    writeFileSync(join(dir, 'artifact.AppImage'), '');
    writeFileSync(join(dir, 'plain'), '', { mode: 0o644 });
    writeFileSync(join(dir, 'tool'), '', { mode: 0o755 });
    const script = join(HERE, 'vp-s24-linux.sh');
    const artifact = join(dir, 'artifact.AppImage');
    const tool = join(dir, 'tool');
    const attempt = (argv) => spawnSync('bash', [script, ...argv], { encoding: 'utf8' });
    const badDigest = attempt([artifact, 'nothex', tool, tool, dir]);
    assert.equal(badDigest.status, 2);
    assert.match(badDigest.stderr, /not 64 hex digits/);
    const badFixture = attempt([artifact, DIGEST, join(dir, 'plain'), tool, dir]);
    assert.equal(badFixture.status, 2);
    assert.match(badFixture.stderr, /fixture not found or not executable/);
    const badProvider = attempt([artifact, DIGEST, tool, join(dir, 'plain'), dir]);
    assert.equal(badProvider.status, 2);
    assert.match(badProvider.stderr, /fake provider not found or not executable/);
    const relativeRoot = attempt([artifact, DIGEST, tool, tool, 'relative/root']);
    assert.equal(relativeRoot.status, 2);
    assert.match(relativeRoot.stderr, /root is not an absolute path to a directory/);
    assert.equal(attempt([artifact, DIGEST, tool, tool, join(dir, 'no-such-root')]).status, 2);
    const filesystemRoot = attempt([artifact, DIGEST, tool, tool, '/']);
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

test('the scenario is handed the artifact, fixture, fake provider and a prepared workspace, then everything is cleaned up', LINUX_ONLY, () => {
  const result = run({});
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /gate=av-stub-pass/);
  assert.match(result.stdout, /gate=workspace-prepared/);
  assert.match(result.stdout, /stub=scenario-ran argc=5/);
  assert.match(result.stdout, /stub=base-url value=http:\/\/127\.0\.0\.1:4444/);
  assert.match(result.stdout, /stub=artifact-is-file value=true/);
  assert.match(result.stdout, /stub=fixture-is-file value=true/);
  assert.match(result.stdout, /stub=provider-is-file value=true/);
  assert.match(result.stdout, /stub=workspace value=\S+\/root\/ws\n/);
  assert.match(result.stdout, /stub=policy value=\{"schema":1,"outbox":"\.omnifrons\/outbox","assetRootId":"main"\}/);
  assert.match(result.stdout, /stub=mode value=s24-publish\n/);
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
    const result = run({ extraEnv: { VP001_S24_PRODUCT_COMM: 'sleep' } });
    assert.equal(result.status, 2);
    assert.match(result.stderr, /a sleep process is already running/);
    assert.doesNotMatch(result.stdout, /gate=av-stub-pass/);
    assert.deepEqual(result.survivors, ['data']);
  } finally {
    child.kill('SIGKILL');
  }
});

test('a pre-existing bookmarks file is restored byte for byte', LINUX_ONLY, () => {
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

test('a scenario that outlives its bound becomes gate=scenario-killed, never a silent pass', LINUX_ONLY, () => {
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

test('only what the script created is removed: a path written during the run survives', LINUX_ONLY, () => {
  const body = `
    import { mkdirSync, writeFileSync } from 'node:fs';
    import { join, dirname } from 'node:path';
    const rootDir = dirname(process.argv[6]);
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
    const child = spawn('node', [join(HERE, 'vp-s24-scenario.mjs'), ...args], { stdio: ['ignore', 'pipe', 'pipe'] });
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
  assert.match(result.stderr, /usage: vp-s24-scenario\.mjs/);
});

test('a scenario that cannot read the fixture manifest discloses the fake, blocks, and folds every fact as not proven', async () => {
  const fake = await startFakeWebDriver();
  try {
    const result = await runScenario([fake.baseUrl, '/nonexistent/artifact', '/nonexistent/fixture', '/nonexistent/provider', '/nonexistent/workspace']);
    assert.equal(result.status, 0, result.stderr);
    const lines = result.stdout.split('\n');
    assert.ok(lines.some((line) => /^gate=provider-backend kind=local-fake binary=fake-proton-drive /u.test(line)), 'the fake is disclosed');
    assert.ok(lines.includes('blocker=manifest-unavailable'));
    assert.ok(lines.some((line) => line.startsWith('observation=unobservable_leg value=kill-at-the-instant-between-published-local-and-registration reason=')), 'the instant between the two steps is disclosed as unreachable');
    assert.ok(lines.some((line) => line.startsWith('observation=leg_route value=kill-after-registration route=')));
    const facts = Object.fromEntries(
      lines
        .map((line) => /^observation=([a-z_]+) value=(true|false)$/u.exec(line))
        .filter((match) => match !== null)
        .map((match) => [match[1], match[2] === 'true']),
    );
    const expected = rustFieldNames(readFileSync(DERIVE_SOURCE, 'utf8'), 'InterruptedPublicationObservations');
    assert.ok(expected.length > 0 && expected.includes('identity_gated'), 'the Rust struct was found and parsed');
    assert.deepEqual(Object.keys(facts).sort(), [...expected].sort(), 'exactly the fields of InterruptedPublicationObservations');
    for (const field of expected) assert.equal(facts[field], field === 'identity_gated', field);
    assert.equal(fake.requests.filter((request) => request.startsWith('DELETE')).length, 1, 'the session is deleted once');
  } finally {
    await fake.close();
  }
});

test('a root user is refused before any gate, because a read-only Catalog file would not refuse its write', LINUX_ONLY, () => {
  const stub = mkdtempSync(join(tmpdir(), 'vp-s24-id-'));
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

// -- The scenario's readers of what the product, the fake and the filesystem hold. --

const { listFiles, matchingCount, recordCount } = await import(new URL('./vp-s24-scenario.mjs', import.meta.url));

test('recordCount counts the Catalog record lines of one content digest and reads nothing as nothing', () => {
  const record = (hex) => ({ event: 'record', record: { digest: { hex } } });
  assert.equal(recordCount([record('a'), { event: 'alias' }, { event: 'provider-state' }], 'a'), 1);
  assert.equal(recordCount([record('a'), record('a'), record('b')], 'a'), 2);
  assert.equal(recordCount([], 'a'), 0, 'an empty Catalog was read: no record');
  assert.equal(recordCount(null, 'a'), null, 'an unread Catalog is not an empty one');
});

test('listFiles walks a store and answers null for one that cannot be read; matchingCount counts content, never staging or names', () => {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s24-files-'));
  try {
    const bytes = '%PDF-1.7\nvp-s24\n';
    const sha = createHash('sha256').update(bytes).digest('hex');
    mkdirSync(join(dir, 'main'), { recursive: true });
    writeFileSync(join(dir, 'main', 'first'), bytes);
    writeFileSync(join(dir, 'main', 'other'), 'something else');
    const files = listFiles(dir);
    assert.equal(files.length, 2);
    assert.equal(matchingCount(files, sha), 1);
    // The same bytes under a second name are a second copy, whatever the name says.
    writeFileSync(join(dir, 'main', 'renamed'), bytes);
    assert.equal(matchingCount(listFiles(dir), sha), 2);
    assert.equal(matchingCount([], sha), 0);
    assert.equal(listFiles(join(dir, 'missing')), null, 'a missing store is unread, not empty');
    assert.equal(matchingCount(null, sha), null);
    // A file that cannot be read leaves one match unproven but cannot hide two.
    const unreadable = [...files, join(dir, 'main', 'vanished')];
    assert.equal(matchingCount(unreadable, sha), null);
    assert.equal(matchingCount([...unreadable, join(dir, 'main', 'renamed')], sha), 2);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

// -- startRun against a fake WebDriver: a Start button the renderer keeps disabled is a blocker of its own. --

const { startRun } = await import(new URL('./vp-s24-scenario.mjs', import.meta.url));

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
    const blocker = await startRun({ baseUrl: page.baseUrl, sessionId: 's', entry: { sha256: 'a'.repeat(64), name: 'heavy.pdf' }, startReadyMs: 300 });
    assert.equal(blocker, 'start-button-disabled');
    assert.ok(page.requests.some((request) => request.endsWith('start-state')), 'the Start state was read');
    assert.ok(!page.requests.some((request) => request.includes('/click')), 'no click was sent');
  } finally {
    await page.close();
  }
});

// -- The fold: a count above one reaches the facts whatever else was read. --

const { foldFacts, newContext } = await import(new URL('./vp-s24-scenario.mjs', import.meta.url));
const { buildFacts } = await import(new URL('./vp-s24-observations.mjs', import.meta.url));

test('a fold over a two-record reading fires multiple_records with nothing else read', () => {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s24-fold-'));
  try {
    const ctx = newContext(dir);
    // The reading a wait that timed out takes: nothing else of the run was read.
    ctx.readings.push({ label: 'first-restart-unresumed', restart: true, resumed: false, records: 2, copies: 1, objects: 0, objectsTotal: 0 });
    const parts = {};
    foldFacts({ ctx, parts });
    const facts = buildFacts(parts);
    assert.equal(facts.multiple_records, true);
    assert.equal(facts.one_record_after_every_restart, false);
    assert.equal(facts.counts_read_after_every_restart, false, 'the planned readings were not all taken');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

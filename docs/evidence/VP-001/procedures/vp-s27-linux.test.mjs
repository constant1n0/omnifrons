// `node --test` coverage for `vp-s27-linux.sh` (mirrors vp-s28-linux.test.mjs
// in shape, with stubs for `vp-s6-linux.sh` and `vp-s27-scenario.mjs`): the
// usage/exit contract, the environment the caller must have set up before
// tauri-driver (the data directory under the root), the workspace and the
// external producer's entries the scenario is handed (and everything cleaned
// up again), the closed-product check, the privileged device-node leg and its
// skips, the bookmark's restoration, and the leg-status mapping of an AV
// rejection and a scenario wedge. Linux-only (GNU timeout, /proc, mkfifo).

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import http from 'node:http';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { CAP_ENTRY_COUNT, DEST_ENTRY, DEVICE_ENTRY, EXEC_ELF, EXEC_SCRIPT, FIFO_ENTRY, HARD_LINK_ENTRY, SOCKET_ENTRY, SWAP_ENTRY, capEntryName } from './vp-s27-observations.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const DIGEST = 'c'.repeat(64);
const LINUX_ONLY = process.platform === 'linux' ? {} : { skip: 'vp-s27-linux.sh needs GNU timeout and /proc (Linux only)' };
const HAS_PYTHON = spawnSync('python3', ['--version']).status === 0;
const NEEDS_PYTHON = HAS_PYTHON ? {} : { skip: 'python3 is not installed' };
const AV_PASS = 'echo "gate=av-stub-pass"; exit 0';

// Reports what the driver handed over: the argument shape, the workspace as
// the external producer left it, the environment it passed on, and the seeded
// bookmark line.
const REPORT_SCENARIO_BODY = `
import { lstatSync, readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
const [baseUrl, applicationPath, workspace] = process.argv.slice(2);
const out = (line) => process.stdout.write(line + '\\n');
const outbox = join(workspace, '.omnifrons', 'outbox');
const kind = (name) => {
  try {
    const stat = lstatSync(join(outbox, name));
    if (stat.isFIFO()) return 'fifo';
    if (stat.isSocket()) return 'socket';
    if (stat.isCharacterDevice()) return 'char';
    if (stat.isSymbolicLink()) return 'link';
    return stat.isFile() ? 'file:nlink=' + stat.nlink : 'other';
  } catch {
    return 'absent';
  }
};
out('stub=scenario-ran argc=' + process.argv.slice(2).length);
out('stub=base-url value=' + baseUrl);
out('stub=artifact-is-file value=' + statSync(applicationPath).isFile());
out('stub=workspace value=' + workspace);
out('stub=policy value=' + readFileSync(join(workspace, '.omnifrons', 'asset-policy.json'), 'utf8').trim());
for (const name of ${JSON.stringify([EXEC_SCRIPT, EXEC_ELF, FIFO_ENTRY, SOCKET_ENTRY, DEVICE_ENTRY, HARD_LINK_ENTRY, SWAP_ENTRY, DEST_ENTRY])}) out('stub=kind name=' + name + ' value=' + kind(name));
out('stub=script-mode value=' + (lstatSync(join(outbox, ${JSON.stringify(EXEC_SCRIPT)})).mode & 0o777).toString(8));
out('stub=script-head value=' + JSON.stringify(readFileSync(join(outbox, ${JSON.stringify(EXEC_SCRIPT)}), 'utf8').slice(0, 2)));
out('stub=elf-head value=' + readFileSync(join(outbox, ${JSON.stringify(EXEC_ELF)})).subarray(0, 4).toString('hex'));
const pdfs = readdirSync(outbox).filter((name) => /^cap-\\d\\d\\.pdf$/u.test(name)).sort();
out('stub=cap-entries value=' + pdfs.length + ' first=' + pdfs[0] + ' last=' + pdfs[pdfs.length - 1]);
out('stub=cap-distinct value=' + new Set(pdfs.map((name) => readFileSync(join(outbox, name), 'utf8'))).size);
out('stub=outbox-names value=' + JSON.stringify(readdirSync(outbox).sort()));
const outside = process.env.VP001_S27_OUTSIDE_DIR;
out('stub=outside-dir value=' + outside);
out('stub=outside-names value=' + JSON.stringify(readdirSync(outside).sort()));
out('stub=hard-target-links value=' + lstatSync(join(outside, 'hard-target.pdf')).nlink);
out('stub=bookmarks-flag value=' + process.env.VP001_S27_BOOKMARKS_SEEDED);
out('stub=product-closed value=' + process.env.VP001_S27_PRODUCT_CLOSED);
const bookmarks = readFileSync(process.env.VP001_S27_BOOKMARKS_FILE, 'utf8');
out('stub=bookmark-seeded-with-workspace value=' + (bookmarks === 'file://' + workspace + '\\n'));
`;

const WEDGE_SCENARIO_BODY = `
process.on('SIGTERM', () => {});
setTimeout(() => {}, 30_000);
`;

/** A stub `sudo` on PATH: `-n true` succeeds and everything else fails (a mknod that is refused). */
const SUDO_THAT_REFUSES_MKNOD = '#!/bin/sh\n[ "$1" = "-n" ] && [ "$2" = "true" ] && exit 0\nexit 1\n';
const SUDO_THAT_NEEDS_A_PASSWORD = '#!/bin/sh\nexit 1\n';

function run({ preexisting = null, args = null, avBody = AV_PASS, scenarioBody = REPORT_SCENARIO_BODY, scenarioTimeout = '30s', bookmarks = null, xdg = 'default', extraEnv = {}, sudoBody = null, device = 'skip' }) {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s27-linux-')));
  try {
    copyFileSync(join(HERE, 'vp-s27-linux.sh'), join(dir, 'vp-s27-linux.sh'));
    copyFileSync(join(HERE, 'leg-status.sh'), join(dir, 'leg-status.sh'));
    writeFileSync(join(dir, 'vp-s6-linux.sh'), `#!/usr/bin/env bash\n${avBody}\n`, { mode: 0o755 });
    writeFileSync(join(dir, 'vp-s27-scenario.mjs'), `${scenarioBody}\n`);
    writeFileSync(join(dir, 'artifact.AppImage'), '');
    const binDir = join(dir, 'bin');
    mkdirSync(binDir);
    if (sudoBody !== null) {
      writeFileSync(join(binDir, 'sudo'), sudoBody);
      chmodSync(join(binDir, 'sudo'), 0o755);
    }
    const root = join(dir, 'root');
    mkdirSync(join(root, 'data'), { recursive: true });
    if (preexisting !== null) preexisting(root);
    const bookmarksPath = join(dir, '.config', 'gtk-3.0', 'bookmarks');
    if (bookmarks !== null) {
      mkdirSync(dirname(bookmarksPath), { recursive: true });
      writeFileSync(bookmarksPath, bookmarks);
    }
    const argv = args ?? [join(dir, 'artifact.AppImage'), DIGEST, root];
    const result = spawnSync('bash', [join(dir, 'vp-s27-linux.sh'), ...argv], {
      encoding: 'utf8',
      env: {
        ...process.env,
        // A stub sudo comes first on PATH; without one, the caller's own PATH
        // decides, which `device: 'skip'` never reaches.
        PATH: sudoBody === null ? process.env.PATH : `${binDir}${delimiter}${process.env.PATH}`,
        HOME: dir,
        XDG_DATA_HOME: xdg === 'default' ? join(root, 'data') : xdg,
        VP001_AV_TIMEOUT: '1s',
        VP001_SCENARIO_TIMEOUT: scenarioTimeout,
        VP001_S27_DEVICE_NODE: device,
        ...extraEnv,
      },
      timeout: 60_000,
    });
    return {
      status: result.status,
      stdout: result.stdout,
      stderr: result.stderr,
      root,
      bookmarksAfter: existsSync(bookmarksPath) ? readFileSync(bookmarksPath, 'utf8') : null,
      dataKept: existsSync(join(root, 'data')),
      survivors: existsSync(root) ? readdirSync(root).sort() : null,
    };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test('usage errors exit 2 before any gate', LINUX_ONLY, () => {
  const wrongCount = run({ args: ['only-one'] });
  assert.equal(wrongCount.status, 2);
  assert.match(wrongCount.stderr, /usage: vp-s27-linux\.sh/);
  assert.doesNotMatch(wrongCount.stdout, /gate=av-stub-pass/);

  const missingArtifact = run({ args: ['/nonexistent', DIGEST, '/nonexistent'] });
  assert.equal(missingArtifact.status, 2);
  assert.match(missingArtifact.stderr, /artifact not found/);
});

test('a non-hex digest and a bad root are usage errors', LINUX_ONLY, () => {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s27-usage-'));
  try {
    writeFileSync(join(dir, 'artifact.AppImage'), '');
    const script = join(HERE, 'vp-s27-linux.sh');
    const artifact = join(dir, 'artifact.AppImage');
    const attempt = (argv) => spawnSync('bash', [script, ...argv], { encoding: 'utf8' });
    const badDigest = attempt([artifact, 'nothex', dir]);
    assert.equal(badDigest.status, 2);
    assert.match(badDigest.stderr, /not 64 hex digits/);
    const relativeRoot = attempt([artifact, DIGEST, 'relative/root']);
    assert.equal(relativeRoot.status, 2);
    assert.match(relativeRoot.stderr, /root is not an absolute path to a directory/);
    assert.equal(attempt([artifact, DIGEST, join(dir, 'no-such-root')]).status, 2);
    const filesystemRoot = attempt([artifact, DIGEST, '/']);
    assert.equal(filesystemRoot.status, 2);
    assert.match(filesystemRoot.stderr, /must not be the filesystem root/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('an XDG_DATA_HOME other than <root>/data and a bad device-node mode are usage errors', LINUX_ONLY, () => {
  for (const xdg of ['/tmp/somewhere-else', '']) {
    const result = run({ xdg });
    assert.equal(result.status, 2, xdg);
    assert.match(result.stderr, /XDG_DATA_HOME must be .*\/data/);
    assert.doesNotMatch(result.stdout, /gate=av-stub-pass/);
  }
  const badMode = run({ device: 'always' });
  assert.equal(badMode.status, 2);
  assert.match(badMode.stderr, /VP001_S27_DEVICE_NODE must be auto or skip/);
});

test('the scenario is handed the artifact and a workspace the external producer already wrote into, then everything is cleaned up', LINUX_ONLY, () => {
  const result = run({});
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /gate=av-stub-pass/);
  assert.match(result.stdout, /gate=external-writes product_running=false/);
  assert.match(result.stdout, /gate=workspace-prepared/);
  assert.match(result.stdout, /stub=scenario-ran argc=3/);
  assert.match(result.stdout, /stub=base-url value=http:\/\/127\.0\.0\.1:4444/);
  assert.match(result.stdout, /stub=artifact-is-file value=true/);
  assert.match(result.stdout, /stub=workspace value=\S+\/root\/ws\n/);
  assert.match(result.stdout, /stub=policy value=\{"schema":1,"outbox":"\.omnifrons\/outbox","assetRootId":"main"\}/);
  assert.match(result.stdout, /stub=script-mode value=755\n/);
  assert.match(result.stdout, /stub=script-head value="#!"\n/);
  assert.match(result.stdout, /stub=elf-head value=7f454c46\n/);
  assert.match(result.stdout, new RegExp(`stub=kind name=${EXEC_SCRIPT.replace('.', '\\.')} value=file:nlink=1\\n`, 'u'));
  assert.match(result.stdout, new RegExp(`stub=kind name=${EXEC_ELF.replace('.', '\\.')} value=file:nlink=1\\n`, 'u'));
  assert.match(result.stdout, new RegExp(`stub=kind name=${SWAP_ENTRY.replace('.', '\\.')} value=file:nlink=1\\n`, 'u'));
  assert.match(result.stdout, new RegExp(`stub=kind name=${DEST_ENTRY.replace('.', '\\.')} value=file:nlink=1\\n`, 'u'));
  assert.match(result.stdout, new RegExp(`stub=kind name=${FIFO_ENTRY.replace('.', '\\.')} value=fifo\\n`, 'u'));
  assert.match(result.stdout, /gate=planted leg=fifo status=ok/);
  assert.match(result.stdout, new RegExp(`stub=cap-entries value=${CAP_ENTRY_COUNT} first=${capEntryName(1).replace('.', '\\.')} last=${capEntryName(CAP_ENTRY_COUNT).replace('.', '\\.')}\\n`, 'u'));
  assert.match(result.stdout, new RegExp(`stub=cap-distinct value=${CAP_ENTRY_COUNT}\\n`, 'u'));
  // The hard link: the outbox name and the target outside the project are one file.
  assert.match(result.stdout, new RegExp(`stub=kind name=${HARD_LINK_ENTRY.replace('.', '\\.')} value=file:nlink=2\\n`, 'u'));
  assert.match(result.stdout, /stub=hard-target-links value=2\n/);
  assert.match(result.stdout, /gate=planted leg=hard-link status=ok/);
  assert.match(result.stdout, /stub=outside-names value=\["hard-target\.pdf"\]\n/);
  assert.match(result.stdout, /stub=bookmarks-flag value=1/);
  assert.match(result.stdout, /stub=product-closed value=1/);
  assert.match(result.stdout, /stub=bookmark-seeded-with-workspace value=true/);
  assert.deepEqual(result.survivors, ['data'], 'ws and outside are removed; the product data belongs to the caller');
  assert.equal(result.dataKept, true);
  assert.equal(result.bookmarksAfter, null, 'a bookmark file the script created is removed again');
});

test('a socket is planted with a relative name, whatever the root depth', { ...LINUX_ONLY, ...NEEDS_PYTHON }, () => {
  const result = run({});
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /gate=planted leg=socket status=ok/);
  assert.match(result.stdout, new RegExp(`stub=kind name=${SOCKET_ENTRY.replace('.', '\\.')} value=socket\\n`, 'u'));
});

test('a device node the caller skips is never attempted and is reported as skipped', LINUX_ONLY, () => {
  const result = run({ device: 'skip', sudoBody: SUDO_THAT_REFUSES_MKNOD });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /gate=planted leg=device status=skipped reason=device-node-skipped-by-caller/);
  assert.match(result.stdout, new RegExp(`stub=kind name=${DEVICE_ENTRY.replace('.', '\\.')} value=absent\\n`, 'u'));
});

test('without passwordless sudo the device leg is skipped with its reason and the run goes on', LINUX_ONLY, () => {
  const result = run({ device: 'auto', sudoBody: SUDO_THAT_NEEDS_A_PASSWORD });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /gate=planted leg=device status=skipped reason=no-passwordless-sudo/);
  assert.match(result.stdout, new RegExp(`stub=kind name=${DEVICE_ENTRY.replace('.', '\\.')} value=absent\\n`, 'u'));
  assert.match(result.stdout, /stub=scenario-ran/);
});

test('a refused mknod leaves no half-made entry behind', LINUX_ONLY, () => {
  const result = run({ device: 'auto', sudoBody: SUDO_THAT_REFUSES_MKNOD });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /gate=planted leg=device status=skipped reason=mknod-failed/);
  assert.match(result.stdout, new RegExp(`stub=kind name=${DEVICE_ENTRY.replace('.', '\\.')} value=absent\\n`, 'u'));
});

test('a product process already running refuses the run before any gate and leaves the root untouched', LINUX_ONLY, async () => {
  // A sleeping process whose own name stands for the product: the check reads
  // exact process names from /proc, never a pattern over command lines.
  const child = spawn('sleep', ['30'], { stdio: 'ignore' });
  try {
    await new Promise((resolve) => setTimeout(resolve, 200));
    const result = run({ extraEnv: { VP001_S27_PRODUCT_COMM: 'sleep' } });
    assert.equal(result.status, 2);
    assert.match(result.stderr, /a sleep process is already running; the external writes need the product closed/);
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

test('a root that already holds ws or outside is refused and left untouched', LINUX_ONLY, () => {
  for (const name of ['ws', 'outside']) {
    const result = run({ preexisting: (root) => mkdirSync(join(root, name, 'precious'), { recursive: true }) });
    assert.equal(result.status, 2, name);
    assert.match(result.stderr, new RegExp(`root already holds ${name}`, 'u'));
    assert.doesNotMatch(result.stdout, /gate=av-stub-pass/);
    assert.deepEqual(result.survivors, ['data', name].sort());
  }
});

test('a root that already holds the product\'s data directory is refused', LINUX_ONLY, () => {
  const result = run({ preexisting: (root) => mkdirSync(join(root, 'data', 'dev.omnifrons.app'), { recursive: true }) });
  assert.equal(result.status, 2);
  assert.match(result.stderr, /the data directory already holds the product's/);
  assert.doesNotMatch(result.stdout, /gate=av-stub-pass/);
});

test('only what the script created is removed: a path the product side wrote during the run survives', LINUX_ONLY, () => {
  const body = `
    import { mkdirSync, writeFileSync } from 'node:fs';
    import { join, dirname } from 'node:path';
    const rootDir = dirname(process.argv[4]);
    mkdirSync(join(rootDir, 'data', 'app-owned'), { recursive: true });
    writeFileSync(join(rootDir, 'caller-file'), 'x');
  `;
  const result = run({ scenarioBody: body });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.survivors, ['caller-file', 'data'], 'only ws and outside are the script\'s to remove');
});

// -- The scenario script itself, on paths that need no product. --

const DERIVE_SOURCE = join(HERE, '..', '..', '..', '..', 'tools', 'evidence-validator', 'src', 'derive.rs');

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

/** A WebDriver endpoint that creates and deletes a session and finds nothing else. */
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

function runScenario(args, env = {}) {
  return new Promise((resolve) => {
    const child = spawn('node', [join(HERE, 'vp-s27-scenario.mjs'), ...args], { stdio: ['ignore', 'pipe', 'pipe'], env: { ...process.env, ...env } });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => (stdout += chunk));
    child.stderr.on('data', (chunk) => (stderr += chunk));
    child.on('close', (status) => resolve({ status, stdout, stderr }));
  });
}

/** The `observation=<field> value=<bool>` lines of a transcript, as an object. */
function factsOf(stdout) {
  return Object.fromEntries(
    stdout
      .split('\n')
      .map((line) => /^observation=([a-z_]+) value=(true|false)$/u.exec(line))
      .filter((match) => match !== null)
      .map((match) => [match[1], match[2] === 'true']),
  );
}

test('the scenario refuses a missing argument', async () => {
  const result = await runScenario(['http://127.0.0.1:1']);
  assert.equal(result.status, 2);
  assert.match(result.stderr, /usage: vp-s27-scenario\.mjs/);
});

test('a workspace the producer never wrote into blocks, prints the unobservable legs and folds every fact as not proven', LINUX_ONLY, async () => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s27-empty-')));
  const fake = await startFakeWebDriver();
  try {
    const result = await runScenario([fake.baseUrl, '/nonexistent/artifact', dir], { VP001_S27_PRODUCT_CLOSED: '1' });
    assert.equal(result.status, 0, result.stderr);
    const lines = result.stdout.split('\n');
    assert.ok(lines.includes('blocker=plants-unreadable'));
    for (const leg of ['approved-routing-row', 'handle-anchored-move']) {
      assert.ok(lines.some((line) => line.startsWith(`observation=unobservable_leg value=${leg} reason=`)), leg);
    }
    assert.ok(lines.some((line) => /^observation=disclosure value=swap-point text=/u.test(line)));
    const facts = factsOf(result.stdout);
    const expected = rustFieldNames(readFileSync(DERIVE_SOURCE, 'utf8'), 'OutboxEntryGateObservations');
    assert.ok(expected.length > 0 && expected.includes('identity_gated'), 'the Rust struct was found and parsed');
    assert.deepEqual(Object.keys(facts).sort(), [...expected].sort(), 'exactly the fields of OutboxEntryGateObservations');
    for (const field of expected) assert.equal(facts[field], field === 'identity_gated' || field === 'product_closed_at_write', field);
    assert.equal(fake.requests.length, 0, 'no session is created before the plants are read');
  } finally {
    await fake.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('a scenario that never gets past picking the workspace blocks, judges the files it can read and proves nothing', { ...LINUX_ONLY, timeout: 60_000 }, async () => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s27-nopick-')));
  const fake = await startFakeWebDriver();
  try {
    const workspace = join(dir, 'ws');
    const outbox = join(workspace, '.omnifrons', 'outbox');
    const outside = join(dir, 'outside');
    mkdirSync(outbox, { recursive: true });
    mkdirSync(outside);
    mkdirSync(join(dir, 'data'));
    writeFileSync(join(outbox, EXEC_SCRIPT), '#!/bin/sh\n');
    writeFileSync(join(outbox, EXEC_ELF), '\x7fELF');
    writeFileSync(join(outbox, SWAP_ENTRY), '%PDF-1.7\nswap\n');
    writeFileSync(join(outbox, DEST_ENTRY), '%PDF-1.7\ndest\n');
    for (let number = 1; number <= CAP_ENTRY_COUNT; number += 1) writeFileSync(join(outbox, capEntryName(number)), `%PDF-1.7\ncap ${number}\n`);
    assert.equal(spawnSync('mkfifo', [join(outbox, FIFO_ENTRY)]).status, 0);
    const result = await runScenario([fake.baseUrl, '/nonexistent/artifact', workspace], { VP001_S27_OUTSIDE_DIR: outside, VP001_S27_PRODUCT_CLOSED: '1', XDG_DATA_HOME: join(dir, 'data') });
    assert.equal(result.status, 0, result.stderr);
    const lines = result.stdout.split('\n');
    assert.ok(lines.includes('blocker=pick-workspace-button-not-found'), result.stdout);
    for (const leg of ['socket', 'device', 'hard-link']) {
      assert.ok(lines.some((line) => line.startsWith(`observation=unobservable_leg value=${leg} reason=`)), `${leg} was not planted`);
    }
    assert.ok(!lines.some((line) => line.startsWith('observation=unobservable_leg value=fifo ')), 'the FIFO was planted');
    const plants = /^observation=plants value=(.*)$/mu.exec(result.stdout)?.[1];
    assert.deepEqual(JSON.parse(plants), { fifo: true, socket: false, device: false, hardLink: false, regular: 4 + CAP_ENTRY_COUNT });
    const facts = factsOf(result.stdout);
    for (const [field, value] of Object.entries(facts)) assert.equal(value, field === 'identity_gated' || field === 'product_closed_at_write', field);
    assert.equal(fake.requests.filter((request) => request.startsWith('DELETE')).length, 1, 'the session is deleted once');
  } finally {
    await fake.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

// -- Reads that fail are unread, never "absent"; restores run when no `finally` can. --

test('only ENOENT is absent: any other error reading an entry is unread', { skip: process.platform === 'win32' ? 'Windows reports ENOENT, not ENOTDIR, for a path through a file' : false }, async () => {
  const { entryKind, lieUnder, presence } = await import('./vp-s27-scenario.mjs');
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s27-kind-')));
  try {
    writeFileSync(join(dir, 'file'), 'x');
    symlinkSync('target-nowhere', join(dir, 'link'));
    assert.deepEqual(entryKind(join(dir, 'file')), { kind: 'file', links: 1 });
    assert.deepEqual(entryKind(join(dir, 'link')), { kind: 'link', target: 'target-nowhere' });
    assert.deepEqual(entryKind(join(dir, 'missing')), { kind: 'absent' });
    // A file in the path is ENOTDIR, which is not "nothing there".
    assert.deepEqual(entryKind(join(dir, 'file', 'below')), { kind: 'unread' });
    assert.equal(presence(join(dir, 'missing')), false);
    assert.equal(presence(join(dir, 'file')), true);
    assert.equal(presence(join(dir, 'file', 'below')), null);
    assert.equal(lieUnder(join(dir, 'file'), dir), true);
    assert.equal(lieUnder(join(dir, 'file'), join(dir, 'missing')), null);
    assert.equal(lieUnder(join(dir, 'file', 'below'), dir), null);
    if (process.platform === 'linux' && process.getuid?.() !== 0) {
      mkdirSync(join(dir, 'sealed'));
      writeFileSync(join(dir, 'sealed', 'inner'), 'x');
      chmodSync(join(dir, 'sealed'), 0o000);
      try {
        assert.deepEqual(entryKind(join(dir, 'sealed', 'inner')), { kind: 'unread' }, 'EACCES is not absence');
        assert.equal(presence(join(dir, 'sealed', 'inner')), null);
      } finally {
        chmodSync(join(dir, 'sealed'), 0o755);
      }
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('pending restores run once, state first, and a failing one does not stop the rest', async () => {
  const { registerRestore, runRestores } = await import('./vp-s27-scenario.mjs');
  const calls = [];
  const forget = registerRestore(() => calls.push('first'));
  registerRestore(() => {
    calls.push('second');
    throw Object.assign(new Error('boom'), { code: 'EIO' });
  });
  registerRestore(() => calls.push('third'));
  forget();
  runRestores();
  assert.deepEqual(calls, ['second', 'third']);
  runRestores();
  assert.deepEqual(calls, ['second', 'third', 'second'], 'the one that failed stays pending, the ones that ran do not run again');
});

/** A workspace with every regular entry and a FIFO planted, as the driver leaves it. */
function plantWorkspace(dir) {
  const workspace = join(dir, 'ws');
  const outbox = join(workspace, '.omnifrons', 'outbox');
  const outside = join(dir, 'outside');
  mkdirSync(outbox, { recursive: true });
  mkdirSync(outside);
  mkdirSync(join(dir, 'data'));
  writeFileSync(join(outbox, EXEC_SCRIPT), '#!/bin/sh\n');
  writeFileSync(join(outbox, EXEC_ELF), '\x7fELF');
  writeFileSync(join(outbox, SWAP_ENTRY), '%PDF-1.7\nswap\n');
  writeFileSync(join(outbox, DEST_ENTRY), '%PDF-1.7\ndest\n');
  for (let number = 1; number <= CAP_ENTRY_COUNT; number += 1) writeFileSync(join(outbox, capEntryName(number)), `%PDF-1.7\ncap ${number}\n`);
  assert.equal(spawnSync('mkfifo', [join(outbox, FIFO_ENTRY)]).status, 0);
  return { workspace, outside };
}

/** A WebDriver that creates and deletes a session and never answers anything else. */
function startHangingWebDriver() {
  const requests = [];
  const server = http.createServer((req, res) => {
    req.on('data', () => {});
    req.on('end', () => {
      requests.push(`${req.method} ${req.url}`);
      if ((req.method === 'POST' && req.url === '/session') || req.method === 'DELETE') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ value: req.method === 'POST' ? { sessionId: 'sess-1', capabilities: {} } : null }));
      }
    });
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      resolve({ baseUrl: `http://127.0.0.1:${server.address().port}`, requests, close: () => new Promise((done) => server.close(done).closeAllConnections()) });
    });
  });
}

test('a SIGTERM during the session restores the state, prints the folded facts once and exits 143', { ...LINUX_ONLY, timeout: 60_000 }, async () => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s27-term-')));
  const fake = await startHangingWebDriver();
  try {
    const { workspace, outside } = plantWorkspace(dir);
    const child = spawn('node', [join(HERE, 'vp-s27-scenario.mjs'), fake.baseUrl, '/nonexistent/artifact', workspace], {
      stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...process.env, VP001_S27_OUTSIDE_DIR: outside, VP001_S27_PRODUCT_CLOSED: '1', XDG_DATA_HOME: join(dir, 'data') },
    });
    let stdout = '';
    child.stdout.on('data', (chunk) => (stdout += chunk));
    const closed = new Promise((resolve) => child.on('close', (status, signal) => resolve({ status, signal })));
    // The body is running (the session exists) and is stuck on a call nobody answers.
    for (let waited = 0; !stdout.includes('gate=session-created') && waited < 30_000; waited += 100) await new Promise((resolve) => setTimeout(resolve, 100));
    assert.ok(stdout.includes('gate=session-created'), stdout);
    child.kill('SIGTERM');
    const end = await closed;
    assert.equal(end.status, 143, JSON.stringify(end));
    const lines = stdout.split('\n');
    assert.ok(lines.includes('blocker=terminated: SIGTERM'));
    const expected = rustFieldNames(readFileSync(DERIVE_SOURCE, 'utf8'), 'OutboxEntryGateObservations');
    for (const field of expected) assert.equal(lines.filter((line) => line.startsWith(`observation=${field} value=`)).length, 1, `${field} is printed once`);
    const facts = factsOf(stdout);
    assert.equal(facts.identity_gated, true);
    assert.equal(facts.executable_quarantined, false);
  } finally {
    await fake.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

// `node --test` coverage for `vp-s26-linux.sh` (mirrors vp-s22-linux.test.mjs
// in shape, with stubs for `vp-s6-linux.sh` and `vp-s26-scenario.mjs`): the
// usage/exit contract, the environment the caller must have set up before
// tauri-driver (the work-area base and the planted keys), the two
// workspaces the scenario is handed (and everything cleaned up again), the
// bookmark's restoration, and the leg-status mapping of an AV rejection and
// a scenario wedge. Linux-only (GNU timeout).

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, readdirSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const DIGEST = 'b'.repeat(64);
const LINUX_ONLY = process.platform === 'linux' ? {} : { skip: 'vp-s26-linux.sh needs GNU timeout (Linux only)' };
const AV_PASS = 'echo "gate=av-stub-pass"; exit 0';
// Names only, assembled from parts so no source line reads as a key assignment.
const PLANTED_NAMES = [['ANTHROPIC', 'API', 'KEY'], ['VP', 'S26', 'PLANTED', 'KEY'], ['VP', 'S26', 'PLANTED', 'PLAIN']].map((parts) => parts.join('_'));
const FAKE_VALUE = 'vp-s26-fake-value-not-a-credential';

// Reports what the driver handed over: the argument shape, the two
// workspaces, the environment it passed on, and the seeded bookmark line.
const REPORT_SCENARIO_BODY = `
import { readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
const [baseUrl, applicationPath, fixturePath, rootDir] = process.argv.slice(2);
const bookmarks = readFileSync(join(process.env.HOME, '.config', 'gtk-3.0', 'bookmarks'), 'utf8');
const out = (line) => process.stdout.write(line + '\\n');
out('stub=scenario-ran argc=' + process.argv.slice(2).length);
out('stub=base-url value=' + baseUrl);
out('stub=artifact-is-file value=' + statSync(applicationPath).isFile());
out('stub=fixture-is-file value=' + statSync(fixturePath).isFile());
out('stub=root value=' + rootDir);
for (const workspace of [join(rootDir, 'ws-main'), rootDir]) {
  const label = workspace === rootDir ? 'root' : 'ws-main';
  out('stub=policy-' + label + ' value=' + readFileSync(join(workspace, '.omnifrons', 'asset-policy.json'), 'utf8').trim());
  out('stub=mode-' + label + ' value=' + readFileSync(join(workspace, 'vp-outbox-agent.mode'), 'utf8').trim());
}
out('stub=planted-names value=' + process.env.VP001_S26_PLANTED_NAMES);
out('stub=outside-is-dir value=' + statSync(process.env.VP001_S26_OUTSIDE_DIR).isDirectory());
out('stub=outside-dir value=' + process.env.VP001_S26_OUTSIDE_DIR);
out('stub=bookmarks-file value=' + process.env.VP001_S26_BOOKMARKS_FILE);
out('stub=bookmarks-seeded-flag value=' + process.env.VP001_S26_BOOKMARKS_SEEDED);
out('stub=bookmark-seeded-with-root value=' + (bookmarks === 'file://' + rootDir + '\\n'));
const leaked = Object.values(process.env).includes(${JSON.stringify(FAKE_VALUE)}) ? 'carried-in-env' : 'absent';
out('stub=planted-values value=' + leaked);
`;

const WEDGE_SCENARIO_BODY = `
process.on('SIGTERM', () => {});
setTimeout(() => {}, 30_000);
`;

function plantedEnv() {
  return Object.fromEntries(PLANTED_NAMES.map((name) => [name, FAKE_VALUE]));
}

function run({ preexisting = null, args = null, avBody = AV_PASS, scenarioBody = REPORT_SCENARIO_BODY, scenarioTimeout = '30s', bookmarks = null, env = null, xdg = 'default', fixtureMode = 0o755 }) {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s26-linux-')));
  try {
    copyFileSync(join(HERE, 'vp-s26-linux.sh'), join(dir, 'vp-s26-linux.sh'));
    copyFileSync(join(HERE, 'leg-status.sh'), join(dir, 'leg-status.sh'));
    writeFileSync(join(dir, 'vp-s6-linux.sh'), `#!/usr/bin/env bash\n${avBody}\n`, { mode: 0o755 });
    writeFileSync(join(dir, 'vp-s26-scenario.mjs'), `${scenarioBody}\n`);
    writeFileSync(join(dir, 'artifact.AppImage'), '');
    writeFileSync(join(dir, 'fixture-agent'), '', { mode: fixtureMode });
    const root = join(dir, 'root');
    mkdirSync(join(root, 'data'), { recursive: true });
    if (preexisting !== null) preexisting(root);
    const bookmarksPath = join(dir, '.config', 'gtk-3.0', 'bookmarks');
    if (bookmarks !== null) {
      mkdirSync(dirname(bookmarksPath), { recursive: true });
      writeFileSync(bookmarksPath, bookmarks);
    }
    const argv = args ?? [join(dir, 'artifact.AppImage'), DIGEST, join(dir, 'fixture-agent'), root];
    const result = spawnSync('bash', [join(dir, 'vp-s26-linux.sh'), ...argv], {
      encoding: 'utf8',
      env: {
        ...process.env,
        ...(env ?? plantedEnv()),
        HOME: dir,
        XDG_DATA_HOME: xdg === 'default' ? join(root, 'data') : xdg,
        VP001_AV_TIMEOUT: '1s',
        VP001_SCENARIO_TIMEOUT: scenarioTimeout,
      },
      timeout: 30_000,
    });
    const outside = /stub=outside-dir value=(.*)/.exec(result.stdout)?.[1] ?? null;
    return {
      status: result.status,
      stdout: result.stdout,
      stderr: result.stderr,
      root,
      bookmarksAfter: existsSync(bookmarksPath) ? readFileSync(bookmarksPath, 'utf8') : null,
      outsideRemoved: outside === null ? null : !existsSync(outside),
      rootLeft: ['ws-main', '.omnifrons', 'vp-outbox-agent.mode'].filter((name) => existsSync(join(root, name))),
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
  assert.match(wrongCount.stderr, /usage: vp-s26-linux\.sh/);
  assert.doesNotMatch(wrongCount.stdout, /gate=av-stub-pass/);

  const missingArtifact = run({ args: ['/nonexistent', DIGEST, '/nonexistent', '/nonexistent'] });
  assert.equal(missingArtifact.status, 2);
  assert.match(missingArtifact.stderr, /artifact not found/);
});

test('a non-hex digest, a non-executable fixture and a bad root are usage errors', LINUX_ONLY, () => {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s26-usage-'));
  try {
    writeFileSync(join(dir, 'artifact.AppImage'), '');
    writeFileSync(join(dir, 'fixture-agent'), '', { mode: 0o644 });
    writeFileSync(join(dir, 'executable-agent'), '', { mode: 0o755 });
    const script = join(HERE, 'vp-s26-linux.sh');
    const artifact = join(dir, 'artifact.AppImage');
    const attempt = (argv) => spawnSync('bash', [script, ...argv], { encoding: 'utf8' });
    const badDigest = attempt([artifact, 'nothex', join(dir, 'fixture-agent'), dir]);
    assert.equal(badDigest.status, 2);
    assert.match(badDigest.stderr, /not 64 hex digits/);
    const notExecutable = attempt([artifact, DIGEST, join(dir, 'fixture-agent'), dir]);
    assert.equal(notExecutable.status, 2);
    assert.match(notExecutable.stderr, /fixture not found or not executable/);
    const relativeRoot = attempt([artifact, DIGEST, join(dir, 'executable-agent'), 'relative/root']);
    assert.equal(relativeRoot.status, 2);
    assert.match(relativeRoot.stderr, /root is not an absolute path to a directory/);
    const missingRoot = attempt([artifact, DIGEST, join(dir, 'executable-agent'), join(dir, 'no-such-root')]);
    assert.equal(missingRoot.status, 2);
    const filesystemRoot = attempt([artifact, DIGEST, join(dir, 'executable-agent'), '/']);
    assert.equal(filesystemRoot.status, 2);
    assert.match(filesystemRoot.stderr, /must not be the filesystem root/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('an XDG_DATA_HOME other than <root>/data is a usage error: the work area would not land inside the root', LINUX_ONLY, () => {
  for (const xdg of ['/tmp/somewhere-else', '']) {
    const result = run({ xdg });
    assert.equal(result.status, 2, xdg);
    assert.match(result.stderr, /XDG_DATA_HOME must be .*\/data/);
    assert.doesNotMatch(result.stdout, /gate=av-stub-pass/);
  }
});

test('a missing planted key is a usage error naming the key and never printing a value', LINUX_ONLY, () => {
  for (const missing of PLANTED_NAMES) {
    const env = plantedEnv();
    env[missing] = '';
    const result = run({ env });
    assert.equal(result.status, 2, missing);
    assert.match(result.stderr, new RegExp(`planted keys missing from the launch environment: ${missing}`, 'u'));
    assert.doesNotMatch(result.stderr + result.stdout, new RegExp(FAKE_VALUE, 'u'));
    assert.doesNotMatch(result.stdout, /gate=av-stub-pass/);
  }
});

test('the scenario is handed the artifact, fixture, both workspaces and the planted names, then everything is cleaned up', LINUX_ONLY, () => {
  const result = run({});
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /gate=av-stub-pass/);
  assert.match(result.stdout, /gate=workspace-prepared/);
  assert.match(result.stdout, /stub=scenario-ran argc=4/);
  assert.match(result.stdout, /stub=base-url value=http:\/\/127\.0\.0\.1:4444/);
  assert.match(result.stdout, /stub=artifact-is-file value=true/);
  assert.match(result.stdout, /stub=fixture-is-file value=true/);
  const policy = 'value=\\{"schema":1,"outbox":"\\.omnifrons\\/outbox","assetRootId":"main"\\}';
  assert.match(result.stdout, new RegExp(`stub=policy-ws-main ${policy}`, 'u'));
  assert.match(result.stdout, new RegExp(`stub=policy-root ${policy}`, 'u'));
  assert.match(result.stdout, /stub=mode-ws-main value=s26-report/);
  assert.match(result.stdout, /stub=mode-root value=s26-report/);
  assert.match(result.stdout, new RegExp(`stub=planted-names value=${PLANTED_NAMES.join(',')}`, 'u'));
  assert.match(result.stdout, /stub=outside-is-dir value=true/);
  assert.match(result.stdout, /stub=bookmarks-seeded-flag value=1/);
  assert.match(result.stdout, /stub=bookmark-seeded-with-root value=true/);
  assert.equal(result.outsideRemoved, true, 'the link-outbox target is scratch the script removes');
  assert.deepEqual(result.rootLeft, [], 'what the script created under the root is removed');
  assert.equal(result.dataKept, true, 'the product data under the root belongs to the caller');
  assert.equal(result.bookmarksAfter, null, 'a bookmark file the script created is removed again');
});

test('the planted values are never printed and the names reach the scenario only as names', LINUX_ONLY, () => {
  const result = run({});
  assert.doesNotMatch(result.stdout + result.stderr, new RegExp(FAKE_VALUE, 'u'));
});

test('a pre-existing bookmarks file is restored byte for byte', LINUX_ONLY, () => {
  const original = 'file:///home/someone/Documents Documents\n';
  const result = run({ bookmarks: original });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /stub=bookmark-seeded-with-root value=true/);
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

test('a root that already holds a path the script would create is refused and left untouched', LINUX_ONLY, () => {
  const cases = [
    ['ws-main', (root) => mkdirSync(join(root, 'ws-main', 'precious'), { recursive: true })],
    ['.omnifrons', (root) => mkdirSync(join(root, '.omnifrons', 'outbox'), { recursive: true })],
    ['vp-outbox-agent.mode', (root) => writeFileSync(join(root, 'vp-outbox-agent.mode'), 'mine\n')],
    ['vp-s26-child-report.json', (root) => writeFileSync(join(root, 'vp-s26-child-report.json'), '{}')],
    ['vp-s26-outside-target.pdf', (root) => writeFileSync(join(root, 'vp-s26-outside-target.pdf'), 'x')],
  ];
  for (const [name, plant] of cases) {
    const result = run({ preexisting: plant });
    assert.equal(result.status, 2, name);
    assert.match(result.stderr, new RegExp(`already holds ${name.replace(/[.]/gu, '\\.')}`, 'u'));
    assert.doesNotMatch(result.stdout, /gate=av-stub-pass/, name);
    assert.ok(result.survivors.includes(name), `${name} is still there after the refusal`);
  }
});

test('only what the script created is removed: a path planted during the run survives', LINUX_ONLY, () => {
  const body = `
    import { mkdirSync, writeFileSync } from 'node:fs';
    import { join } from 'node:path';
    const rootDir = process.argv[5];
    mkdirSync(join(rootDir, 'data', 'app-owned'), { recursive: true });
    writeFileSync(join(rootDir, 'vp-s26-child-report.json'), '{}');
    process.stdout.write('stub=root value=' + rootDir + '\\n');
  `;
  const result = run({ scenarioBody: body });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.dataKept, true);
  assert.deepEqual(result.survivors, ['data'], 'the report the product-side process wrote is the script\'s to remove, data is the caller\'s');
});

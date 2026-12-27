// `node --test` coverage for `vp-s28-linux.sh` (mirrors vp-s26-linux.test.mjs
// in shape, with stubs for `vp-s6-linux.sh` and `vp-s28-scenario.mjs`): the
// usage/exit contract, the environment the caller must have set up before
// tauri-driver (the data directory under the root), the workspace and the
// external producer's files the scenario is handed (and everything cleaned
// up again), the closed-product check, the bookmark's restoration, and the
// leg-status mapping of an AV rejection and a scenario wedge. Linux-only
// (GNU timeout, /proc).

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { LINK_ENTRY, ROOT_ENTRY, SUBDIR, SUB_ENTRY, SWAP_ENTRY, TRACKED_PATH } from './vp-s28-observations.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const DIGEST = 'c'.repeat(64);
const LINUX_ONLY = process.platform === 'linux' ? {} : { skip: 'vp-s28-linux.sh needs GNU timeout and /proc (Linux only)' };
const AV_PASS = 'echo "gate=av-stub-pass"; exit 0';

// Reports what the driver handed over: the argument shape, the workspace as
// an external producer left it, the environment it passed on, and the seeded
// bookmark line.
const REPORT_SCENARIO_BODY = `
import { execFileSync } from 'node:child_process';
import { lstatSync, readFileSync, readlinkSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
const [baseUrl, applicationPath, workspace] = process.argv.slice(2);
const out = (line) => process.stdout.write(line + '\\n');
const git = (...args) => execFileSync('git', ['-C', workspace, ...args], { encoding: 'utf8' }).trim();
const magic = (path) => readFileSync(path).subarray(0, 5).toString();
const outbox = join(workspace, '.omnifrons', 'outbox');
out('stub=scenario-ran argc=' + process.argv.slice(2).length);
out('stub=base-url value=' + baseUrl);
out('stub=artifact-is-file value=' + statSync(applicationPath).isFile());
out('stub=workspace value=' + workspace);
out('stub=policy value=' + readFileSync(join(workspace, '.omnifrons', 'asset-policy.json'), 'utf8').trim());
out('stub=head-commits value=' + git('rev-list', '--count', 'HEAD'));
out('stub=remotes value=' + JSON.stringify(git('remote')));
out('stub=tracked-status value=' + git('status', '--porcelain', '--', 'docs/tracked.pdf'));
out('stub=tracked-is-pdf value=' + (magic(join(workspace, ${JSON.stringify(TRACKED_PATH)})) === '%PDF-'));
out('stub=root-entry-is-pdf value=' + (magic(join(outbox, ${JSON.stringify(ROOT_ENTRY)})) === '%PDF-'));
out('stub=sub-entry-is-pdf value=' + (magic(join(outbox, ${JSON.stringify(SUBDIR)}, ${JSON.stringify(SUB_ENTRY)})) === '%PDF-'));
out('stub=swap-entry-is-file value=' + lstatSync(join(outbox, ${JSON.stringify(SWAP_ENTRY)})).isFile());
const link = join(outbox, ${JSON.stringify(LINK_ENTRY)});
out('stub=link-is-link value=' + lstatSync(link).isSymbolicLink());
out('stub=link-target value=' + readlinkSync(link));
out('stub=link-target-is-pdf value=' + (magic(link) === '%PDF-'));
out('stub=outbox-names value=' + JSON.stringify(readdirSync(outbox).sort()));
out('stub=outside-dir value=' + process.env.VP001_S28_OUTSIDE_DIR);
out('stub=bookmarks-flag value=' + process.env.VP001_S28_BOOKMARKS_SEEDED);
out('stub=product-closed value=' + process.env.VP001_S28_PRODUCT_CLOSED);
const bookmarks = readFileSync(process.env.VP001_S28_BOOKMARKS_FILE, 'utf8');
out('stub=bookmark-seeded-with-workspace value=' + (bookmarks === 'file://' + workspace + '\\n'));
`;

const WEDGE_SCENARIO_BODY = `
process.on('SIGTERM', () => {});
setTimeout(() => {}, 30_000);
`;

function run({ preexisting = null, args = null, avBody = AV_PASS, scenarioBody = REPORT_SCENARIO_BODY, scenarioTimeout = '30s', bookmarks = null, xdg = 'default', extraEnv = {} }) {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'vp-s28-linux-')));
  try {
    copyFileSync(join(HERE, 'vp-s28-linux.sh'), join(dir, 'vp-s28-linux.sh'));
    copyFileSync(join(HERE, 'leg-status.sh'), join(dir, 'leg-status.sh'));
    writeFileSync(join(dir, 'vp-s6-linux.sh'), `#!/usr/bin/env bash\n${avBody}\n`, { mode: 0o755 });
    writeFileSync(join(dir, 'vp-s28-scenario.mjs'), `${scenarioBody}\n`);
    writeFileSync(join(dir, 'artifact.AppImage'), '');
    const root = join(dir, 'root');
    mkdirSync(join(root, 'data'), { recursive: true });
    if (preexisting !== null) preexisting(root);
    const bookmarksPath = join(dir, '.config', 'gtk-3.0', 'bookmarks');
    if (bookmarks !== null) {
      mkdirSync(dirname(bookmarksPath), { recursive: true });
      writeFileSync(bookmarksPath, bookmarks);
    }
    const argv = args ?? [join(dir, 'artifact.AppImage'), DIGEST, root];
    const result = spawnSync('bash', [join(dir, 'vp-s28-linux.sh'), ...argv], {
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
    const outside = /stub=outside-dir value=(.*)/.exec(result.stdout)?.[1] ?? null;
    return {
      status: result.status,
      stdout: result.stdout,
      stderr: result.stderr,
      root,
      bookmarksAfter: existsSync(bookmarksPath) ? readFileSync(bookmarksPath, 'utf8') : null,
      outsideRemoved: outside === null ? null : !existsSync(outside),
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
  assert.match(wrongCount.stderr, /usage: vp-s28-linux\.sh/);
  assert.doesNotMatch(wrongCount.stdout, /gate=av-stub-pass/);

  const missingArtifact = run({ args: ['/nonexistent', DIGEST, '/nonexistent'] });
  assert.equal(missingArtifact.status, 2);
  assert.match(missingArtifact.stderr, /artifact not found/);
});

test('a non-hex digest and a bad root are usage errors', LINUX_ONLY, () => {
  const dir = mkdtempSync(join(tmpdir(), 'vp-s28-usage-'));
  try {
    writeFileSync(join(dir, 'artifact.AppImage'), '');
    const script = join(HERE, 'vp-s28-linux.sh');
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

test('an XDG_DATA_HOME other than <root>/data is a usage error', LINUX_ONLY, () => {
  for (const xdg of ['/tmp/somewhere-else', '']) {
    const result = run({ xdg });
    assert.equal(result.status, 2, xdg);
    assert.match(result.stderr, /XDG_DATA_HOME must be .*\/data/);
    assert.doesNotMatch(result.stdout, /gate=av-stub-pass/);
  }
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
  assert.match(result.stdout, /stub=head-commits value=1\n/);
  assert.match(result.stdout, /stub=remotes value=""\n/);
  assert.match(result.stdout, /stub=tracked-status value=M docs\/tracked\.pdf\n/);
  for (const fact of ['tracked-is-pdf', 'root-entry-is-pdf', 'sub-entry-is-pdf', 'swap-entry-is-file', 'link-is-link', 'link-target-is-pdf']) {
    assert.match(result.stdout, new RegExp(`stub=${fact} value=true\\n`, 'u'), fact);
  }
  const target = /stub=link-target value=(.*)\n/.exec(result.stdout)?.[1];
  const outside = /stub=outside-dir value=(.*)\n/.exec(result.stdout)?.[1];
  assert.equal(target, `${outside}/outside-target.pdf`, 'the link points outside the project');
  assert.ok(!target.includes('/root/ws/'), 'and not into the workspace');
  const names = /stub=outbox-names value=(.*)\n/.exec(result.stdout)?.[1];
  assert.deepEqual(JSON.parse(names), [LINK_ENTRY, ROOT_ENTRY, SUBDIR, SWAP_ENTRY].sort());
  assert.match(result.stdout, /stub=bookmarks-flag value=1/);
  assert.match(result.stdout, /stub=product-closed value=1/);
  assert.match(result.stdout, /stub=bookmark-seeded-with-workspace value=true/);
  assert.equal(result.outsideRemoved, true, 'the link target is scratch the script removes');
  assert.deepEqual(result.survivors, ['data'], 'the workspace is removed; the product data belongs to the caller');
  assert.equal(result.dataKept, true);
  assert.equal(result.bookmarksAfter, null, 'a bookmark file the script created is removed again');
});

test('a product process already running refuses the run before any gate and leaves the root untouched', LINUX_ONLY, async () => {
  // A sleeping process whose own name stands for the product: the check reads
  // exact process names from /proc, never a pattern over command lines.
  const child = spawn('sleep', ['30'], { stdio: 'ignore' });
  try {
    await new Promise((resolve) => setTimeout(resolve, 200));
    const result = run({ extraEnv: { VP001_S28_PRODUCT_COMM: 'sleep' } });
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

test('a root that already holds ws is refused and left untouched', LINUX_ONLY, () => {
  const result = run({ preexisting: (root) => mkdirSync(join(root, 'ws', 'precious'), { recursive: true }) });
  assert.equal(result.status, 2);
  assert.match(result.stderr, /root already holds ws/);
  assert.doesNotMatch(result.stdout, /gate=av-stub-pass/);
  assert.deepEqual(result.survivors, ['data', 'ws']);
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
  assert.deepEqual(result.survivors, ['caller-file', 'data'], 'only ws and the scratch are the script\'s to remove');
});

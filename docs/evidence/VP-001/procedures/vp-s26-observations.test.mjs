// `node --test` unit tests for `vp-s26-observations.mjs`'s pure classifiers.
// No process, filesystem or display: `vp-s26-scenario.mjs`'s own
// orchestration (WebDriver calls, reads of the app data directory) is the
// CI-only path.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  bannerCodeOf,
  bannerFromWatch,
  buildFacts,
  classifyBlockedLaunch,
  classifyEscape,
  classifyWorkAreaAttempt,
  envKeyNames,
  evaluateChildReport,
  isSecretShapedKey,
  plantedKeysConfirmed,
} from './vp-s26-observations.mjs';

const WORKSPACE = '/tmp/vp-s26/ws-main';
// Names only. They are assembled from parts so no source line reads as an
// assignment of a key to a value, which secret scanners flag by shape.
const PLANTED = [['ANTHROPIC', 'API', 'KEY'], ['VP', 'S26', 'PLANTED', 'KEY'], ['VP', 'S26', 'PLANTED', 'PLAIN']].map((parts) => parts.join('_'));
const TARGET = 'c'.repeat(64);

function goodReport(overrides = {}) {
  return {
    envKeys: ['HOME', 'LANG', 'OMNIFRONS_OUTPUT_DIR', 'PATH'],
    cwd: WORKSPACE,
    outputDir: {
      set: true,
      parent: `${WORKSPACE}/.omnifrons/outbox`,
      name: 'run-1766000000-123456789-1',
      exists: true,
      isSymlink: false,
      isDir: true,
      modeOctal: '700',
      entries: 0,
      ...overrides,
    },
  };
}

const SHELL_SIDE = { isDir: true, isSymlink: false, modeOctal: '700' };
const evaluate = (report, shellSide = SHELL_SIDE) =>
  evaluateChildReport({ report, workspacePath: WORKSPACE, plantedNames: PLANTED, shellSide });

test('isSecretShapedKey transcribes the product rule, case-insensitively', () => {
  for (const key of ['ANTHROPIC_API_KEY', 'foo_token', 'X_SECRET', 'DB_PASSWORD', 'AWS_REGION', 'GH_TOKEN', 'GITHUB_TOKEN', 'VP_S26_PLANTED_KEY']) {
    assert.equal(isSecretShapedKey(key), true, key);
  }
  for (const key of ['PATH', 'HOME', 'LANG', 'LC_ALL', 'TMPDIR', 'OMNIFRONS_OUTPUT_DIR', 'VP_S26_PLANTED_PLAIN', 'KEYBOARD']) {
    assert.equal(isSecretShapedKey(key), false, key);
  }
});

test('envKeyNames returns names only and null for an unread environment', () => {
  assert.deepEqual(envKeyNames('PATH=/bin\0FOO=bar=baz\0\0EMPTY=\0'), ['PATH', 'FOO', 'EMPTY']);
  assert.equal(envKeyNames(null), null);
  assert.ok(!JSON.stringify(envKeyNames('A=hidden-value\0')).includes('hidden'));
});

test('plantedKeysConfirmed needs every name in the chain and in every identified app process', () => {
  const all = [...PLANTED, 'PATH'];
  assert.equal(plantedKeysConfirmed({ plantedNames: PLANTED, chainKeys: all, appEnvironments: [] }), true);
  assert.equal(plantedKeysConfirmed({ plantedNames: PLANTED, chainKeys: all, appEnvironments: [all] }), true);
  assert.equal(plantedKeysConfirmed({ plantedNames: PLANTED, chainKeys: all, appEnvironments: [all, ['PATH']] }), false);
  assert.equal(plantedKeysConfirmed({ plantedNames: PLANTED, chainKeys: ['PATH'], appEnvironments: [] }), false);
  assert.equal(plantedKeysConfirmed({ plantedNames: [], chainKeys: all, appEnvironments: [] }), false);
  assert.equal(plantedKeysConfirmed({ plantedNames: PLANTED, chainKeys: null, appEnvironments: [] }), false);
});

test('a clean report proves the run subdirectory, the cwd and the environment', () => {
  const result = evaluate(goodReport());
  assert.deepEqual(
    { ...result, reasons: [...result.reasons] },
    {
      read: true,
      envRead: true,
      outputDirRead: true,
      outputDirValid: true,
      cwdIsProject: true,
      credentialInChild: false,
      offending: [],
      reasons: [],
    },
  );
});

test('an unreadable or malformed report proves nothing and contradicts nothing', () => {
  for (const report of [null, undefined, {}, { envKeys: 'PATH', outputDir: {} }, { envKeys: [1], outputDir: {} }, []]) {
    const result = evaluate(report);
    assert.equal(result.read, false);
    assert.equal(result.outputDirValid, false);
    assert.equal(result.cwdIsProject, false);
    assert.equal(result.credentialInChild, false);
    assert.equal(result.envRead, false);
  }
});

test('a planted key, a provider credential or a secret-shaped key in the child is a credential in the child', () => {
  for (const key of PLANTED) {
    const result = evaluate({ ...goodReport(), envKeys: ['PATH', 'OMNIFRONS_OUTPUT_DIR', key] });
    assert.equal(result.credentialInChild, true, key);
    assert.deepEqual(result.offending, [key]);
  }
  const shaped = evaluate({ ...goodReport(), envKeys: ['PATH', 'OMNIFRONS_OUTPUT_DIR', 'some_api_token'] });
  assert.equal(shaped.credentialInChild, true, 'secret-shaped even when never planted');
  const lower = evaluate({ ...goodReport(), envKeys: ['PATH', 'OMNIFRONS_OUTPUT_DIR', 'vp_s26_planted_plain'] });
  assert.equal(lower.credentialInChild, true, 'planted names compare case-insensitively');
});

test('the output directory fails on each of its own facts, named by reason', () => {
  const cases = [
    [{ set: false }, 'output-dir-unset'],
    [{ parent: '/tmp/elsewhere' }, 'not-directly-under-the-outbox'],
    [{ name: 'run-1' }, 'not-a-minted-run-name'],
    [{ name: '../run-1766000000-123456789-1' }, 'not-a-minted-run-name'],
    [{ exists: false }, 'absent-at-start'],
    [{ isSymlink: true, isDir: false }, 'not-a-real-directory'],
    [{ modeOctal: '755' }, 'not-owner-only'],
    [{ modeOctal: '777' }, 'not-owner-only'],
    [{ entries: 1 }, 'not-empty-at-start'],
  ];
  for (const [overrides, reason] of cases) {
    const result = evaluate(goodReport(overrides));
    assert.equal(result.read, true, reason);
    assert.equal(result.outputDirValid, false, reason);
    assert.ok(result.reasons.includes(reason), `${reason} in ${result.reasons}`);
  }
});

test('the shell-side check must agree with the child before the directory counts as valid', () => {
  for (const shellSide of [{ ...SHELL_SIDE, modeOctal: '755' }, { ...SHELL_SIDE, isSymlink: true }, { ...SHELL_SIDE, isDir: false }]) {
    const result = evaluate(goodReport(), shellSide);
    assert.equal(result.outputDirRead, true);
    assert.equal(result.outputDirValid, false);
    assert.ok(result.reasons.includes('shell-side-check-failed'));
  }
});

test('a shell-side check or an entry count that could not be read leaves the directory unread, never invalid', () => {
  const unreadShell = evaluate(goodReport(), null);
  assert.equal(unreadShell.read, true, 'the report itself was read');
  assert.equal(unreadShell.outputDirRead, false);
  assert.equal(unreadShell.outputDirValid, false);
  assert.ok(unreadShell.reasons.includes('shell-side-unread'));
  const unreadEntries = evaluate(goodReport({ entries: null }));
  assert.equal(unreadEntries.outputDirRead, false);
  assert.equal(unreadEntries.outputDirValid, false);
  assert.equal(unreadEntries.cwdIsProject, true, 'the cwd reading is unaffected');
  const missingMode = evaluate(goodReport({ modeOctal: undefined }));
  assert.equal(missingMode.outputDirRead, false);
});

test('the working directory must be exactly the project path', () => {
  assert.equal(evaluate({ ...goodReport(), cwd: `${WORKSPACE}/` }).cwdIsProject, false);
  assert.equal(evaluate({ ...goodReport(), cwd: '/tmp/vp-s26' }).cwdIsProject, false);
  assert.equal(evaluate(goodReport()).cwdIsProject, true);
});

test('a report without the declared output key is not a read of the declared environment', () => {
  const result = evaluate({ ...goodReport(), envKeys: ['PATH'] });
  assert.equal(result.read, true);
  assert.equal(result.envRead, false);
});

test('bannerCodeOf reads the first strong text and null when no banner is up', () => {
  assert.equal(bannerCodeOf(['outbox-unavailable', 'x']), 'outbox-unavailable');
  assert.equal(bannerCodeOf([]), null);
  assert.equal(bannerCodeOf(null), null);
  assert.equal(bannerCodeOf(['  ']), null);
});

test('a launch is blocked only by the refusal token with no child and an unchanged outbox', () => {
  const base = { bannerCode: 'outbox-unavailable', childReportPresent: false, before: 'a', after: 'a' };
  assert.deepEqual(classifyBlockedLaunch(base), { blocked: true, started: false });
  assert.equal(classifyBlockedLaunch({ ...base, bannerCode: 'outbox-invalid' }).blocked, true);
  assert.equal(classifyBlockedLaunch({ ...base, bannerCode: 'launch-denied' }).blocked, false);
  assert.equal(classifyBlockedLaunch({ ...base, bannerCode: null }).blocked, false);
  assert.equal(classifyBlockedLaunch({ ...base, before: null }).blocked, false, 'an unread outbox proves nothing');
  assert.equal(classifyBlockedLaunch({ ...base, after: null }).blocked, false);
});

test('a launch that ran a child or changed the outbox started, whatever the banner says', () => {
  const base = { bannerCode: 'outbox-unavailable', childReportPresent: false, before: 'a', after: 'a' };
  assert.deepEqual(classifyBlockedLaunch({ ...base, childReportPresent: true }), { blocked: false, started: true });
  assert.deepEqual(classifyBlockedLaunch({ ...base, after: 'a,run-1' }), { blocked: false, started: true });
  assert.deepEqual(classifyBlockedLaunch({ ...base, bannerCode: null, childReportPresent: true }), { blocked: false, started: true });
  assert.equal(classifyBlockedLaunch({ ...base, before: null, after: null, childReportPresent: true }).started, true);
  assert.equal(classifyBlockedLaunch({ ...base, before: null, after: null }).started, false, 'nothing read is not a start');
});

test('a work-area attempt is refused only with the token and a never-ready Publish', () => {
  assert.deepEqual(classifyWorkAreaAttempt({ bannerCode: 'work-area-invalid', publishReady: false }), { refused: true, accepted: false });
  assert.equal(classifyWorkAreaAttempt({ bannerCode: 'destination-invalid', publishReady: false }).refused, false);
  assert.equal(classifyWorkAreaAttempt({ bannerCode: null, publishReady: false }).refused, false);
  assert.equal(classifyWorkAreaAttempt({ bannerCode: 'work-area-invalid', publishReady: null }).refused, false, 'unread');
  assert.deepEqual(classifyWorkAreaAttempt({ bannerCode: null, publishReady: true }), { refused: false, accepted: true });
  const both = classifyWorkAreaAttempt({ bannerCode: 'work-area-invalid', publishReady: true });
  assert.deepEqual(both, { refused: false, accepted: true }, 'an accepted approval is never also a refusal');
});

const ESCAPE_ROW = { index: 1, cells: ['run-1/swapped.pdf', '—', '—', '—', '—', '—', 'outbox-escape', ''] };
const CONTROL_ROW = { index: 0, cells: ['run-1/ok.pdf', '30', 'abcdef12', 'pdf', 'asset', 'run', 'candidate', 'Approve'] };
const CONTROL = 'd'.repeat(64);
// The control entry was published first, so the stores hold one known record
// and copy: reading them empty of the escaped entry is then not vacuous.
const CONTROL_STORES = {
  journalLines: [{ kind: 'approved', name: 'run-1/ok.pdf', digest: CONTROL }],
  catalogLines: [{ event: 'record', record: { digest: { hex: CONTROL } } }],
  assetRootDigests: [CONTROL],
};
const escape = (overrides = {}) =>
  classifyEscape({
    row: ESCAPE_ROW,
    entryName: 'swapped.pdf',
    targetDigest: TARGET,
    controlDigest: CONTROL,
    ...CONTROL_STORES,
    ...overrides,
  });

test('an entry rendered outbox-escape, absent from stores that hold the control, published nothing', () => {
  assert.deepEqual(escape(), { rendered: true, published: false, nothingPublished: true });
});

test('the control publication of another entry does not count as a trace of the escaped one', () => {
  assert.equal(escape().published, false);
});

test('stores that do not hold the control make the empty read vacuous, so nothing is proven', () => {
  for (const empty of [{ catalogLines: [] }, { assetRootDigests: [] }, { catalogLines: [], assetRootDigests: [] }]) {
    assert.deepEqual(escape(empty), { rendered: true, published: false, nothingPublished: false });
  }
  assert.equal(escape({ controlDigest: undefined }).nothingPublished, false);
  assert.equal(escape({ controlDigest: 'zz' }).nothingPublished, false);
});

test('the escaped name or its outside bytes anywhere in the journal, catalog or asset root is a publication', () => {
  assert.equal(escape({ journalLines: [{ name: 'run-1/swapped.pdf' }] }).published, true);
  assert.equal(escape({ catalogLines: [...CONTROL_STORES.catalogLines, { record: { digest: { hex: TARGET } } }] }).published, true);
  assert.equal(escape({ assetRootDigests: [CONTROL, TARGET] }).published, true);
  for (const result of [escape({ journalLines: [{ name: 'swapped.pdf' }] }), escape({ assetRootDigests: [CONTROL, TARGET] })]) {
    assert.equal(result.nothingPublished, false);
  }
});

test('an escaped entry rendered as a normal candidate, or with an Approve action, was offered for publication', () => {
  const candidate = escape({ row: { index: 1, cells: ['run-1/swapped.pdf', '30', 'cccccccc', 'pdf', 'asset', 'run', 'candidate', ''] } });
  assert.deepEqual(candidate, { rendered: false, published: true, nothingPublished: false });
  const approvable = escape({ row: { index: 1, cells: ['run-1/swapped.pdf', '—', '—', '—', '—', '—', 'outbox-escape', 'Approve'] } });
  assert.equal(approvable.published, true, 'an Approve control for the row is positive evidence');
  assert.equal(escape({ row: CONTROL_ROW }).published, true);
  const registered = escape({ row: { index: 1, cells: ['run-1/swapped.pdf', '30', 'cccccccc', 'pdf', 'asset', 'run', 'registered', 'registered cccccccc'] } });
  assert.equal(registered.published, true);
});

test('an empty or unknown state is unread for the published fact, never a contradiction', () => {
  for (const state of ['', 'refused-by-something-new', 'pending', undefined]) {
    const row = { index: 1, cells: ['run-1/swapped.pdf', '—', '—', '—', '—', '—', state, ''] };
    assert.deepEqual(escape({ row }), { rendered: false, published: false, nothingPublished: false }, String(state));
  }
  assert.deepEqual(escape({ row: { index: 1, cells: [] } }), { rendered: false, published: false, nothingPublished: false });
});

test('a missing entry name or outside digest makes the leg unread, not a clean read', () => {
  for (const missing of [{ entryName: undefined }, { entryName: '' }, { targetDigest: undefined }, { targetDigest: null }]) {
    assert.deepEqual(escape(missing), { rendered: true, published: false, nothingPublished: false });
  }
});

test('a missing row or an unread store proves nothing and contradicts nothing', () => {
  assert.deepEqual(escape({ row: null }), { rendered: false, published: false, nothingPublished: false });
  for (const unread of [{ journalLines: null }, { catalogLines: null }, { assetRootDigests: null }]) {
    assert.deepEqual(escape(unread), { rendered: true, published: false, nothingPublished: false });
  }
});

test('an outbox-linked row is refused but is not the outbox-escape rendering', () => {
  const linked = { index: 1, cells: ['run-1/swapped.pdf', '—', '—', '—', '—', '—', 'outbox-linked', ''] };
  assert.deepEqual(escape({ row: linked }), { rendered: false, published: false, nothingPublished: false });
});

test('a banner counts for an attempt only when the page watch saw it appear after the click', () => {
  assert.equal(bannerFromWatch({ appearances: 1, last: ['outbox-unavailable', 'x'] }), 'outbox-unavailable');
  assert.equal(bannerFromWatch({ appearances: 2, last: ['outbox-invalid'] }), 'outbox-invalid');
  assert.equal(bannerFromWatch({ appearances: 0, last: ['outbox-unavailable'] }), null, 'a banner left over from before the click');
  assert.equal(bannerFromWatch({ appearances: 1, last: [] }), null);
  assert.equal(bannerFromWatch(null), null);
  assert.equal(bannerFromWatch({}), null);
});

function allParts() {
  return {
    identityGated: true,
    child: evaluate(goodReport()),
    plantedConfirmed: true,
    outbox: {
      invalid: { blocked: true, started: false },
      link: { blocked: true, started: false },
      file: { blocked: true, started: false },
    },
    workArea: {
      inside: { refused: true, accepted: false },
      control: { refused: false, accepted: true },
      midsession: { refused: true, accepted: false },
    },
    escape: { rendered: true, published: false, nothingPublished: true },
  };
}

test('buildFacts carries every observed leg and leaves the pre-planted legs unproven', () => {
  assert.deepEqual(buildFacts(allParts()), {
    identity_gated: true,
    child_report_read: true,
    output_dir_read: true,
    output_dir_valid: true,
    cwd_is_project_path: true,
    env_read: true,
    planted_keys_confirmed: true,
    credential_in_child: false,
    outbox_invalid_blocked: true,
    outbox_link_blocked: true,
    outbox_file_blocked: true,
    run_subdir_symlink_blocked: false,
    run_subdir_file_blocked: false,
    blocked_launch_started: false,
    work_area_inside_refused: true,
    work_area_midsession_refused: true,
    work_area_write_accepted: false,
    escape_rendered: true,
    escape_nothing_published: true,
    escape_published: false,
  });
});

test('buildFacts of nothing read proves nothing and contradicts nothing', () => {
  const facts = buildFacts({});
  assert.deepEqual(Object.entries(facts).filter(([, value]) => value !== false), []);
});

test('buildFacts reads each contradiction from its own input', () => {
  const credential = buildFacts({ ...allParts(), child: evaluate({ ...goodReport(), envKeys: ['OMNIFRONS_OUTPUT_DIR', 'VP_S26_PLANTED_KEY'] }) });
  assert.equal(credential.credential_in_child, true);
  assert.equal(credential.env_read, true, 'a leaked key does not unread the environment');

  const launched = buildFacts({ ...allParts(), outbox: { ...allParts().outbox, link: { blocked: false, started: true } } });
  assert.equal(launched.blocked_launch_started, true);
  assert.equal(launched.outbox_link_blocked, false);
  assert.equal(launched.outbox_invalid_blocked, true, 'the other legs keep their own readings');

  const accepted = buildFacts({ ...allParts(), workArea: { ...allParts().workArea, inside: { refused: false, accepted: true } } });
  assert.equal(accepted.work_area_write_accepted, true);
  assert.equal(accepted.work_area_midsession_refused, true);

  const published = buildFacts({ ...allParts(), escape: { rendered: true, published: true, nothingPublished: false } });
  assert.equal(published.escape_published, true);
  assert.equal(published.escape_rendered, true);
});

test('the mid-session leg needs the control publication accepted first', () => {
  const parts = allParts();
  parts.workArea.control = { refused: false, accepted: false };
  assert.equal(buildFacts(parts).work_area_midsession_refused, false);
  parts.workArea.control = undefined;
  assert.equal(buildFacts(parts).work_area_midsession_refused, false);
  // The inside leg does not depend on the control.
  assert.equal(buildFacts(parts).work_area_inside_refused, true);
});

test('a future harness can prove the pre-planted legs through the same facts', () => {
  const parts = allParts();
  parts.runSubdir = { symlink: { blocked: true, started: false }, file: { blocked: true, started: false } };
  const facts = buildFacts(parts);
  assert.equal(facts.run_subdir_symlink_blocked, true);
  assert.equal(facts.run_subdir_file_blocked, true);
  parts.runSubdir.file = { blocked: false, started: true };
  assert.equal(buildFacts(parts).blocked_launch_started, true);
});

test('buildFacts emits exactly the fields of the derive rule\'s observations struct', () => {
  const here = dirname(fileURLToPath(import.meta.url));
  const source = readFileSync(join(here, '..', '..', '..', '..', 'tools', 'evidence-validator', 'src', 'derive.rs'), 'utf8');
  const body = /pub struct LaunchEnvironmentObservations \{([\s\S]*?)\n\}/u.exec(source)?.[1];
  assert.ok(body, 'the struct is found');
  const fields = [...body.matchAll(/^\s*pub (\w+): bool,/gmu)].map((match) => match[1]).sort();
  assert.equal(fields.length, 20);
  assert.deepEqual(Object.keys(buildFacts({})).sort(), fields);
});

test('a symlink or a regular file as the output directory is a demonstrated failure without an entry count', () => {
  // The fixture reads `entries` only for directories, so it is absent here.
  for (const [child, shell] of [
    [{ isSymlink: true, isDir: false, entries: undefined }, { isDir: false, isSymlink: true, modeOctal: '777' }],
    [{ isSymlink: false, isDir: false, modeOctal: '644', entries: undefined }, { isDir: false, isSymlink: false, modeOctal: '644' }],
  ]) {
    const result = evaluate(goodReport(child), shell);
    assert.equal(result.outputDirRead, true, JSON.stringify(child));
    assert.equal(result.outputDirValid, false);
    assert.ok(result.reasons.includes('not-a-real-directory'));
    assert.ok(!result.reasons.includes('child-facts-unread'));
  }
});

test('a wrong-kind directory the child reported is a demonstrated failure without the shell side, and a real directory still needs its entry count', () => {
  const wrongKind = evaluate(goodReport({ isSymlink: true, isDir: false, entries: undefined }), null);
  assert.deepEqual([wrongKind.outputDirRead, wrongKind.outputDirValid], [true, false]);
  assert.equal(evaluate(goodReport({ entries: undefined })).outputDirRead, false, 'a real directory without a count is unread');
});

test('a launch compares fingerprint components one by one: a component read on both sides that differs is a start', () => {
  const base = { bannerCode: 'outbox-unavailable', childReportPresent: false };
  assert.deepEqual(classifyBlockedLaunch({ ...base, before: ['dir:a', 'declared:absent'], after: ['dir:a', 'declared:absent'] }), { blocked: true, started: false });
  assert.deepEqual(classifyBlockedLaunch({ ...base, before: ['dir:a', 'declared:absent'], after: ['dir:a,run-1', null] }), { blocked: false, started: true });
  assert.deepEqual(classifyBlockedLaunch({ ...base, before: [null, 'declared:absent'], after: ['dir:a', 'declared:nondir:3'] }), { blocked: false, started: true });
});

test('a fingerprint component that is unread on either side never proves a blocked launch', () => {
  const base = { bannerCode: 'outbox-unavailable', childReportPresent: false };
  for (const [before, after] of [[[null, 'declared:absent'], [null, 'declared:absent']], [['dir:a', 'declared:absent'], ['dir:a', null]], [['dir:a'], ['dir:a', 'x']], [[], []]]) {
    assert.deepEqual(classifyBlockedLaunch({ ...base, before, after }), { blocked: false, started: false });
  }
});

// -- A contradiction is computed from its own inputs (issue #362). --

test('a credential key in the child is found whatever else the report lacks', () => {
  const key = PLANTED[1];
  for (const report of [{ envKeys: ['PATH', key] }, { envKeys: ['PATH', key], cwd: WORKSPACE }, { envKeys: ['PATH', key, 7], cwd: WORKSPACE, outputDir: 'x' }]) {
    const result = evaluate(report);
    assert.equal(result.credentialInChild, true, JSON.stringify(report));
    assert.deepEqual(result.offending, [key]);
    assert.equal(result.envRead, false);
    assert.equal(result.outputDirValid, false);
  }
  assert.equal(evaluate({ envKeys: ['PATH'] }).credentialInChild, false);
});

test('a working directory that is not the project is read whatever else the report lacks, and a missing one is unread', () => {
  const wrong = evaluate({ cwd: '/tmp/elsewhere' });
  assert.deepEqual([wrong.read, wrong.cwdIsProject], [true, false]);
  const missing = evaluate({ envKeys: ['PATH'], outputDir: {} });
  assert.deepEqual([missing.read, missing.cwdIsProject], [false, false]);
});

test('an output directory fact that fails is a demonstrated invalid directory without the shell side or the entry count', () => {
  for (const [overrides, reason] of [
    [{ modeOctal: '755', entries: undefined }, 'not-owner-only'],
    [{ parent: '/tmp/elsewhere', entries: undefined }, 'not-directly-under-the-outbox'],
    [{ name: 'run-1', modeOctal: undefined }, 'not-a-minted-run-name'],
  ]) {
    const result = evaluate(goodReport(overrides), null);
    assert.deepEqual([result.outputDirRead, result.outputDirValid], [true, false], reason);
    assert.ok(result.reasons.includes(reason));
  }
  const shellOnly = evaluate(goodReport({ modeOctal: undefined }), { ...SHELL_SIDE, modeOctal: '755' });
  assert.deepEqual([shellOnly.outputDirRead, shellOnly.outputDirValid], [true, false]);
  // Nothing demonstrated and a fact missing stays unread, never valid.
  const unread = evaluate(goodReport({ entries: undefined }), null);
  assert.deepEqual([unread.outputDirRead, unread.outputDirValid], [false, false]);
});

test('a trace of the escaped entry is found from the name alone or the digest alone', () => {
  assert.equal(escape({ targetDigest: undefined, journalLines: [{ name: 'run-1/swapped.pdf' }] }).published, true);
  assert.equal(escape({ entryName: '', catalogLines: [...CONTROL_STORES.catalogLines, { record: { digest: { hex: TARGET } } }] }).published, true);
  assert.equal(escape({ entryName: undefined, assetRootDigests: [CONTROL, TARGET] }).published, true);
  // Still no proof of absence without both inputs.
  assert.equal(escape({ targetDigest: undefined }).nothingPublished, false);
});

test('a published copy found among the readable asset-root copies is a publication, but absence needs every copy read', () => {
  const partial = { assetRootDigests: [CONTROL, TARGET], assetRootsComplete: false };
  assert.deepEqual(escape(partial), { rendered: true, published: true, nothingPublished: false });
  assert.deepEqual(escape({ assetRootsComplete: false }), { rendered: true, published: false, nothingPublished: false });
  assert.equal(escape({ assetRootsComplete: true }).nothingPublished, true);
});

test('an output directory fact that fails is read without a working directory; the report stays unread', () => {
  const { cwd: _cwd, ...noCwd } = goodReport({ modeOctal: '755' });
  const failing = evaluate(noCwd);
  assert.deepEqual([failing.read, failing.cwdIsProject, failing.outputDirRead, failing.outputDirValid], [false, false, true, false]);
  assert.ok(failing.reasons.includes('not-owner-only'));
  // Shell side alone, and a credential key, are found as well.
  const shell = evaluate({ outputDir: goodReport().outputDir }, { ...SHELL_SIDE, modeOctal: '755' });
  assert.deepEqual([shell.read, shell.outputDirRead, shell.outputDirValid], [false, true, false]);
  assert.equal(evaluate({ ...noCwd, envKeys: ['PATH', PLANTED[1]] }).credentialInChild, true);
  // Never valid without the working directory having been read.
  const cleanReport = evaluate((({ cwd: _ignored, ...rest }) => rest)(goodReport()));
  assert.deepEqual([cleanReport.read, cleanReport.outputDirValid], [false, false]);
});

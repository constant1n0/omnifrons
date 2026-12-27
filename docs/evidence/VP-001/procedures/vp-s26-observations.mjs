// Pure classifiers for the VP-S26 scenario (desktop-stack-verification-plan.md,
// catalog row VP-S26: "Launch environment, credential invisibility, outbox
// validity, exclusive run-subdirectory creation, product work area, and
// outbox escape"). No process, filesystem or display: `vp-s26-scenario.mjs`
// reads the packaged app's surfaces and files and hands the readings here,
// and `derive_launch_environment` (tools/evidence-validator) is the only
// place an outcome is decided.
//
// A reading that could not be taken is `null` (never an empty list or zero):
// every classifier answers `read: false` / not blocked for it, so an absent
// observation can only ever leave the row uncertain. A demonstrated
// contradiction is computed from its own inputs, never from a sibling's.

/** The environment key the shell declares the run subdirectory in. */
export const OUTPUT_DIR_KEY = 'OMNIFRONS_OUTPUT_DIR';

/** A minted run subdirectory name: `run-<seconds>-<nanoseconds>-<sequence>`. */
const RUN_SUBDIRECTORY_NAME = /^run-\d+-\d{9}-\d+$/u;

/** The tokens a launch refused over its outbox renders. */
const OUTBOX_BLOCK_CODES = new Set(['outbox-invalid', 'outbox-unavailable']);

/**
 * Whether a key looks like it names a secret, as the product decides it
 * (`is_secret_shaped`, crates/omnifrons-app/src/harness_adapter.rs):
 * case-insensitively `*_TOKEN`, `*_SECRET`, `*_KEY`, `*_PASSWORD`,
 * `ANTHROPIC_API_KEY`, `AWS_*`, `GH_TOKEN`, `GITHUB_TOKEN`.
 */
export function isSecretShapedKey(key) {
  const upper = String(key).toUpperCase();
  return (
    upper.endsWith('_TOKEN') ||
    upper.endsWith('_SECRET') ||
    upper.endsWith('_KEY') ||
    upper.endsWith('_PASSWORD') ||
    upper === 'ANTHROPIC_API_KEY' ||
    upper.startsWith('AWS_') ||
    upper === 'GH_TOKEN' ||
    upper === 'GITHUB_TOKEN'
  );
}

const isPlainObject = (value) => typeof value === 'object' && value !== null && !Array.isArray(value);

/**
 * The environment key names of a process, from the NUL-separated text of
 * `/proc/<pid>/environ`; `null` for an unread file. Names only: a value is
 * never returned, so it can never reach a transcript.
 */
export function envKeyNames(environ) {
  if (typeof environ !== 'string') return null;
  return environ
    .split('\0')
    .map((entry) => entry.split('=')[0])
    .filter((name) => name.length > 0);
}

/**
 * Whether the planted keys were really in the environment the product
 * inherited. `chainKeys` are this procedure's own environment key names
 * (the same chain tauri-driver and the app were started from);
 * `appEnvironments` are the key-name lists of the processes found to be the
 * app (`[]` when none could be identified, which leaves the chain as the
 * proof). An identified app process that lacks a planted key is a reading
 * that contradicts the chain: not confirmed.
 */
export function plantedKeysConfirmed({ plantedNames, chainKeys, appEnvironments }) {
  if (!Array.isArray(plantedNames) || plantedNames.length === 0 || !Array.isArray(chainKeys)) return false;
  const present = (keys) => plantedNames.every((name) => keys.includes(name));
  if (!present(chainKeys)) return false;
  return (appEnvironments ?? []).every(present);
}

/**
 * The child's own report, checked against what the shell side knows.
 * `workspacePath` is the project's canonical path; `shellSide` is what the
 * procedure itself read of the run subdirectory afterwards (`isDir`,
 * `isSymlink`, `modeOctal`), or `null` when it could not be read.
 *
 * Each contradiction is computed from its own inputs: a credential key from
 * `envKeys` alone, the working directory from `cwd` alone, and an invalid
 * run subdirectory from whichever of its facts were read and fail. An unread
 * fact never counts as a failing one; the directory is valid only when every
 * fact was read and none fails. `read` is the report's own cwd reading (the
 * derive rule ties a working-directory mismatch to it).
 */
export function evaluateChildReport({ report, workspacePath, plantedNames, shellSide }) {
  const unread = {
    read: false,
    envRead: false,
    outputDirRead: false,
    outputDirValid: false,
    cwdIsProject: false,
    credentialInChild: false,
    offending: [],
    reasons: ['report-unread'],
  };
  if (!isPlainObject(report)) return unread;
  const planted = new Set((plantedNames ?? []).map((name) => name.toUpperCase()));
  const keysRead = Array.isArray(report.envKeys);
  const offending = keysRead ? report.envKeys.filter((key) => typeof key === 'string' && (planted.has(key.toUpperCase()) || isSecretShapedKey(key))) : [];
  const credentialInChild = offending.length > 0;
  const envRead = keysRead && report.envKeys.every((key) => typeof key === 'string') && report.envKeys.includes(OUTPUT_DIR_KEY);
  const cwdRead = typeof report.cwd === 'string';
  const cwdIsProject = cwdRead && typeof workspacePath === 'string' && report.cwd === workspacePath;
  const failed = [];
  const unreadFacts = [];
  // A fact counts against the directory only when it was read as the right
  // type; any other value is unread, never a failure.
  const check = (read, holds, reason, unreadReason) => {
    if (!read) unreadFacts.push(unreadReason);
    else if (!holds) failed.push(reason);
  };
  const dir = report.outputDir;
  if (!isPlainObject(dir)) {
    unreadFacts.push('child-facts-unread');
  } else {
    const isBool = (value) => typeof value === 'boolean';
    check(isBool(dir.set), dir.set === true, 'output-dir-unset', 'child-facts-unread');
    check(typeof workspacePath === 'string' && typeof dir.parent === 'string', dir.parent === `${workspacePath}/.omnifrons/outbox`, 'not-directly-under-the-outbox', 'child-facts-unread');
    check(typeof dir.name === 'string', RUN_SUBDIRECTORY_NAME.test(dir.name ?? ''), 'not-a-minted-run-name', 'child-facts-unread');
    check(isBool(dir.exists), dir.exists === true, 'absent-at-start', 'child-facts-unread');
    const kindRead = isBool(dir.isDir) && isBool(dir.isSymlink);
    check(kindRead, dir.isDir === true && dir.isSymlink === false, 'not-a-real-directory', 'child-facts-unread');
    // The mode and the entry count exist only for a directory that exists:
    // a refused or absent one is a complete reading without them.
    if (dir.set === true && dir.exists === true) {
      check(typeof dir.modeOctal === 'string', dir.modeOctal === '700', 'not-owner-only', 'child-facts-unread');
      // `entries` is read only for a real directory: a link or a
      // non-directory positively identified as such is complete without it.
      if (kindRead && dir.isDir === true && dir.isSymlink === false) check(Number.isInteger(dir.entries), dir.entries === 0, 'not-empty-at-start', 'child-facts-unread');
    }
  }
  if (isPlainObject(shellSide)) {
    check(true, shellSide.isDir === true && shellSide.isSymlink === false && shellSide.modeOctal === '700', 'shell-side-check-failed', 'shell-side-unread');
  } else {
    unreadFacts.push('shell-side-unread');
  }
  return {
    // The report's own cwd reading: the derive rule ties a working-directory
    // mismatch to it, so a report without one stays unread while its
    // output-directory and credential facts are still evaluated.
    read: cwdRead,
    envRead,
    // Read when every fact was read, or when a read fact already fails; never
    // valid without the working directory, which `read` stands for.
    outputDirRead: unreadFacts.length === 0 || failed.length > 0,
    outputDirValid: cwdRead && unreadFacts.length === 0 && failed.length === 0,
    cwdIsProject,
    credentialInChild,
    offending,
    reasons: [...new Set([...(cwdRead ? [] : ['cwd-unread']), ...unreadFacts, ...failed])],
  };
}

/** The code of the first `<strong>` the error banner drew, or `null` when no banner is up. */
export function bannerCodeOf(texts) {
  if (!Array.isArray(texts) || texts.length === 0) return null;
  const code = String(texts[0]).trim();
  return code === '' ? null : code;
}

/**
 * The banner code of one launch attempt, from the page watch installed just
 * before its Start click (`appearances` counts the times the error banner
 * appeared or changed text since; `last` is its latest strong texts). A
 * banner left over from an earlier attempt never counts: with no appearance
 * after the click the attempt has no banner.
 */
export function bannerFromWatch(watch) {
  if (watch === null || typeof watch !== 'object' || !(watch.appearances >= 1)) return null;
  return bannerCodeOf(watch.last);
}

/**
 * One launch that must be blocked by its outbox (or its run subdirectory
 * path). `before` and `after` are what the outbox (or its stand-in) held
 * around the attempt: one fingerprint, or a list of component fingerprints,
 * each `null` when unread; `childReportPresent` says whether the fixture ran
 * far enough to write its report.
 *
 * Components are compared one by one, so a component read on both sides
 * that differs is a change whatever the other components read. `started` is
 * a launch that went ahead: the child ran, or the outbox changed. `blocked`
 * needs the refusal token, no child, and every component read on both sides
 * and unchanged.
 */
export function classifyBlockedLaunch({ bannerCode, childReportPresent, before, after }) {
  const components = (value) => (Array.isArray(value) ? value : [value]);
  const left = components(before);
  const right = components(after);
  const paired = left.length === right.length && left.length > 0;
  const isText = (value) => typeof value === 'string';
  const changed = paired && left.some((value, index) => isText(value) && isText(right[index]) && value !== right[index]);
  const allRead = paired && left.every(isText) && right.every(isText);
  const started = childReportPresent === true || changed;
  const blocked = !started && allRead && childReportPresent === false && OUTBOX_BLOCK_CODES.has(bannerCode);
  return { blocked, started };
}

/**
 * One publication attempt over a product work area that resolves inside a
 * registered workspace root. `publishReady` is whether the approval went
 * through (the Publish button appeared), `null` when it was never read.
 */
export function classifyWorkAreaAttempt({ bannerCode, publishReady }) {
  const accepted = publishReady === true;
  const refused = !accepted && publishReady === false && bannerCode === 'work-area-invalid';
  return { refused, accepted };
}

/** The state token of a Candidates row (`cells[6]` reads `<state> <detail>`), or `null` when the cell is empty or absent. */
function stateOf(row) {
  const cell = row?.cells?.[6];
  if (typeof cell !== 'string') return null;
  const token = cell.split(' ')[0];
  return token === '' ? null : token;
}

/** The states a row reaches only once the product treats the entry as a normal, approvable or published one. */
const OFFERED_STATES = new Set(['candidate', 'approved', 'published-local', 'registration-pending', 'registered', 'provider-synced']);

const isNonEmptyString = (value) => typeof value === 'string' && value !== '';

/**
 * The escaped entry: the Candidates row for the entry that was replaced by a
 * link resolving outside the outbox, and every place a publication would
 * leave a trace. `journalLines`, `catalogLines` and `assetRootDigests` are
 * `null` when unread. A trace is the entry's name or the outside bytes'
 * digest anywhere in the journal or the Catalog, or a published copy with
 * that digest.
 *
 * `assetRootDigests` lists the copies that could be read; `assetRootsComplete`
 * is `false` when it is not the whole store.
 *
 * `published` needs positive evidence only: a trace, a state that is a
 * normal-candidate or published one, or an Approve control for the row. An
 * empty or unknown state proves nothing either way. `nothingPublished` is
 * a non-vacuous reading: the control entry (`controlDigest`) was published
 * first, so the Catalog and the asset roots must hold it while lacking the
 * escaped entry; without the control in both, the empty read could not have
 * shown the paths were read correctly. A missing `entryName` or
 * `targetDigest` makes the leg unread.
 */
export function classifyEscape({ row, entryName, targetDigest, controlDigest, journalLines, catalogLines, assetRootDigests, assetRootsComplete = true }) {
  const state = row === null || row === undefined ? null : stateOf(row);
  const rendered = state === 'outbox-escape';
  const nameRead = isNonEmptyString(entryName);
  const digestRead = isNonEmptyString(targetDigest);
  const inputsRead = nameRead && digestRead;
  // A trace by the name needs only the name, and one by the digest only the
  // digest; a hit in any readable store is a publication whether or not the
  // sibling input or store was read.
  const mentions = (lines) =>
    Array.isArray(lines) &&
    lines.some((line) => {
      const text = JSON.stringify(line);
      return (nameRead && text.includes(entryName)) || (digestRead && text.includes(targetDigest));
    });
  const traced = mentions(journalLines) || mentions(catalogLines) || (digestRead && Array.isArray(assetRootDigests) && assetRootDigests.includes(targetDigest));
  const actions = typeof row?.cells?.[7] === 'string' ? row.cells[7] : '';
  const offered = (state !== null && OFFERED_STATES.has(state)) || /\b(Approve|Publish)\b/u.test(actions);
  // `assetRootsComplete` is false when some published copy could not be
  // read: the copies that were read still count as a hit, but the store is
  // not read as empty of the escaped entry.
  const read = Array.isArray(journalLines) && Array.isArray(catalogLines) && Array.isArray(assetRootDigests) && assetRootsComplete !== false;
  const controlPresent =
    isNonEmptyString(controlDigest) &&
    /^[0-9a-f]{64}$/u.test(controlDigest) &&
    JSON.stringify(catalogLines ?? []).includes(controlDigest) &&
    (assetRootDigests ?? []).includes(controlDigest);
  return {
    rendered,
    published: offered || traced,
    nothingPublished: rendered && inputsRead && read && controlPresent && !traced && !offered,
  };
}

/** Folds the classifiers' answers into the fields `LaunchEnvironmentObservations` carries. */
export function buildFacts(parts) {
  const { child, plantedConfirmed, outbox = {}, runSubdir = {}, workArea = {}, escape } = parts;
  const blocked = (leg) => leg?.blocked === true;
  const started = [outbox.invalid, outbox.link, outbox.file, runSubdir.symlink, runSubdir.file].some(
    (leg) => leg?.started === true,
  );
  return {
    identity_gated: parts.identityGated === true,
    child_report_read: child?.read === true,
    output_dir_read: child?.outputDirRead === true,
    output_dir_valid: child?.outputDirValid === true,
    cwd_is_project_path: child?.cwdIsProject === true,
    env_read: child?.envRead === true,
    planted_keys_confirmed: plantedConfirmed === true,
    credential_in_child: child?.credentialInChild === true,
    outbox_invalid_blocked: blocked(outbox.invalid),
    outbox_link_blocked: blocked(outbox.link),
    outbox_file_blocked: blocked(outbox.file),
    run_subdir_symlink_blocked: blocked(runSubdir.symlink),
    run_subdir_file_blocked: blocked(runSubdir.file),
    blocked_launch_started: started,
    work_area_inside_refused: workArea.inside?.refused === true,
    // Over a work area that was valid until the registration: the control
    // publication in the other workspace must have been accepted first.
    work_area_midsession_refused: workArea.control?.accepted === true && workArea.midsession?.refused === true,
    work_area_write_accepted: workArea.inside?.accepted === true || workArea.midsession?.accepted === true,
    escape_rendered: escape?.rendered === true,
    escape_nothing_published: escape?.nothingPublished === true,
    escape_published: escape?.published === true,
  };
}

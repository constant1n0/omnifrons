#!/usr/bin/env bash
#
# VP-S15 procedure driver (desktop-stack-verification-plan.md, catalog row
# VP-S15: "Drive high-rate stdout/stderr, kill/restart the renderer, inject
# malformed events, cancel mid-run" / "Bounded queues; degraded-with-replay
# rather than a silent gap; cancellation observed"). AV1/AV2 are reused from
# vp-s6-linux.sh --mode=feasibility-check, before anything else, as in
# vp-s2-linux.sh.
#
# It prepares one workspace, `<root>/ws`, and hands the packaged artifact,
# the fixture (tools/vp-outbox-agent) and that workspace to
# vp-s15-scenario.mjs, which drives the GUI through five legs and prints
# observations only; derive_stream_recovery (tools/evidence-validator) is
# the only place a result is decided.
#
# The workspace holds `.omnifrons/asset-policy.json` (schema 1, the default
# outbox, asset root `main`), which a launch needs; the scenario writes
# `vp-outbox-agent.mode` before each leg, and the fixture keeps its account
# in `vp-s15-status.json` beside it.
#
# The root must be outside every Git repository; the GTK3 places-sidebar
# bookmark the chooser needs is seeded and restored; a window manager must
# already be running on the target X display (the workflow step wraps this
# script in with-openbox.sh): all as vp-s2-linux.sh does. No printed line
# carries an absolute path or a file URI: everything printed after the
# argument count is checked goes through vp-s2-redact.sed, the VP-S2 path
# filter, used here as it is.
#
# Usage: vp-s15-linux.sh <artifact-path> <build-channel-digest> <fixture-path> <root-dir>
# Env: VP001_WEBDRIVER_BASE_URL (default: http://127.0.0.1:4444),
# VP001_AV_TIMEOUT (default: 120s), VP001_SCENARIO_TIMEOUT (default: 900s)
# Exit: 0, 1, or 2 (a usage error: a missing artifact, a non-64-hex digest, a
# fixture that is not an executable file, a root that is not an absolute
# directory, is `/`, sits inside a Git repository or already holds `ws`).
# Each `timeout`-wrapped leg's status is mapped through leg-status.sh's
# `map_leg_status`, for leg=av-feasibility-check/scenario. A scenario that
# observes `uncertain` or `fail` still exits 0: only the AV gate, a wedge
# and usage errors are fatal here.

set -euo pipefail

if [[ $# -ne 4 ]]; then
  echo "usage: vp-s15-linux.sh <artifact-path> <build-channel-digest> <fixture-path> <root-dir>" >&2
  exit 2
fi

# The path filter every later line goes through (see above), the VP-S2 one
# beside this script (vp-s2-redact.sed). It ignores TERM and INT so a signal
# to the whole process group never loses a line still on its way out. Without the
# filter file nothing runs: no line could be printed safely. The filter runs
# with LC_ALL=C.UTF-8, so it reads characters (a non-breaking space among
# them), not bytes.
redact_file="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/vp-s2-redact.sed"
if [[ ! -f "${redact_file}" ]]; then
  echo "vp-s15-linux.sh: the path filter is missing beside this script" >&2
  exit 2
fi
exec > >(trap '' TERM INT; LC_ALL=C.UTF-8 exec sed -u -E -f "${redact_file}")
exec 2> >(trap '' TERM INT; LC_ALL=C.UTF-8 exec sed -u -E -f "${redact_file}" >&2)

artifact_path="$1"
build_channel_digest="$2"
fixture_path="$3"
root_dir="$4"

if [[ ! -f "${artifact_path}" ]]; then
  echo "vp-s15-linux.sh: artifact not found" >&2
  exit 2
fi
if [[ ! "${build_channel_digest}" =~ ^[0-9a-f]{64}$ ]]; then
  echo "vp-s15-linux.sh: build-channel digest is not 64 hex digits" >&2
  exit 2
fi
if [[ ! -f "${fixture_path}" || ! -x "${fixture_path}" ]]; then
  echo "vp-s15-linux.sh: fixture not found or not executable" >&2
  exit 2
fi
if [[ "${root_dir}" != /* || ! -d "${root_dir}" ]]; then
  echo "vp-s15-linux.sh: root is not an absolute path to a directory" >&2
  exit 2
fi
# Canonical, so the scenario compares the path the product canonicalizes.
root_dir="$(cd "${root_dir}" && pwd -P)"
if [[ "${root_dir}" == "/" ]]; then
  echo "vp-s15-linux.sh: root must not be the filesystem root" >&2
  exit 2
fi
# Outside every repository: a `.git` entry (a directory, a worktree's file
# or a link) in the root or any directory above it refuses the run.
ancestor="${root_dir}"
while :; do
  if [[ -e "${ancestor}/.git" || -L "${ancestor}/.git" ]]; then
    echo "vp-s15-linux.sh: root is inside a Git repository; use a directory outside every repository" >&2
    exit 2
  fi
  [[ "${ancestor}" == "/" ]] && break
  ancestor="$(dirname "${ancestor}")"
done
workspace_dir="${root_dir}/ws"
# The EXIT trap removes the workspace, so the script only runs when it does
# not exist yet: whatever it removes, it created.
if [[ -e "${workspace_dir}" || -L "${workspace_dir}" ]]; then
  echo "vp-s15-linux.sh: root already holds ws; refusing to reuse or remove it" >&2
  exit 2
fi

SCENARIO_TIMEOUT="${VP001_SCENARIO_TIMEOUT:-900s}"
AV_TIMEOUT="${VP001_AV_TIMEOUT:-120s}"
webdriver_base_url="${VP001_WEBDRIVER_BASE_URL:-http://127.0.0.1:4444}"
procedures_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=SCRIPTDIR/leg-status.sh
source "${procedures_dir}/leg-status.sh"

status=0
timeout --kill-after=10s "${AV_TIMEOUT}" \
  "${procedures_dir}/vp-s6-linux.sh" --mode=feasibility-check "${artifact_path}" "${build_channel_digest}" \
  || status=$?
if [[ "${status}" -ne 0 ]]; then
  map_leg_status av-feasibility-check "${status}" || exit $?
fi

# The EXIT trap removes the workspace only once this script created it, with
# an exclusive, non-recursive mkdir after the AV gate (a `ws` that appeared
# meanwhile is refused and left as it is), and restores (or removes) the
# bookmark seeded below. Bash runs it on
# TERM and INT too; the two traps below only pin the exit status. The root
# is the caller's.
bookmarks_file="${HOME}/.config/gtk-3.0/bookmarks"
bookmarks_backup=""
bookmarks_seeded="0"
workspace_created="0"
cleanup() {
  set +e
  if [[ -n "${bookmarks_backup}" ]]; then
    mv -f "${bookmarks_backup}" "${bookmarks_file}"
  elif [[ "${bookmarks_seeded}" == "1" ]]; then
    rm -f "${bookmarks_file}"
  fi
  # `workspace_dir` is `<checked absolute root>/ws`, never a caller value.
  if [[ "${workspace_created}" == "1" ]]; then
    rm -rf "${workspace_dir}"
  fi
  return 0
}
trap cleanup EXIT
trap 'exit 143' TERM
trap 'exit 130' INT

if ! mkdir_error="$(mkdir "${workspace_dir}" 2>&1)"; then
  if [[ -e "${workspace_dir}" || -L "${workspace_dir}" ]]; then
    echo "vp-s15-linux.sh: ws appeared while the gate ran; refusing to reuse or remove it" >&2
  else
    echo "vp-s15-linux.sh: could not create ws: ${mkdir_error}" >&2
  fi
  exit 2
fi
workspace_created="1"
mkdir "${workspace_dir}/.omnifrons"
printf '%s\n' '{"schema":1,"outbox":".omnifrons/outbox","assetRootId":"main"}' > "${workspace_dir}/.omnifrons/asset-policy.json"

# `bookmarks_backup` is assigned only once `cp -p` has succeeded, so a
# failed backup never leaves the EXIT trap restoring a partial file.
mkdir -p "$(dirname "${bookmarks_file}")"
if [[ -L "${bookmarks_file}" ]]; then
  echo "gate=bookmark-seed-skipped reason=symlink"
elif [[ -f "${bookmarks_file}" ]]; then
  bookmarks_backup_candidate="$(mktemp "${bookmarks_file}.vp-s15-backup.XXXXXX")"
  if cp -p "${bookmarks_file}" "${bookmarks_backup_candidate}"; then
    bookmarks_backup="${bookmarks_backup_candidate}"
    printf 'file://%s\n' "${workspace_dir}" > "${bookmarks_file}"
    bookmarks_seeded="1"
  else
    rm -f "${bookmarks_backup_candidate}"
    echo "gate=bookmark-seed-skipped reason=backup-failed"
  fi
else
  printf 'file://%s\n' "${workspace_dir}" > "${bookmarks_file}"
  bookmarks_seeded="1"
fi

echo "gate=workspace-prepared"

status=0
VP001_S15_BOOKMARKS_FILE="${bookmarks_file}" \
VP001_S15_BOOKMARKS_SEEDED="${bookmarks_seeded}" \
  timeout --kill-after=10s "${SCENARIO_TIMEOUT}" \
  node "${procedures_dir}/vp-s15-scenario.mjs" "${webdriver_base_url}" "${artifact_path}" "${fixture_path}" "${workspace_dir}" \
  || status=$?

if [[ "${status}" -ne 0 ]]; then
  map_leg_status scenario "${status}" || exit $?
fi

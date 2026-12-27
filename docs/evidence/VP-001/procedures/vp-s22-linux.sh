#!/usr/bin/env bash
#
# VP-S22 procedure driver (desktop-stack-verification-plan.md, catalog row
# VP-S22: "Outbox publication end to end for a mediated run"). AV1/AV2 are
# reused from vp-s6-linux.sh --mode=feasibility-check, as in vp-s16-linux.sh.
# It then creates an empty scratch workspace, writes the two small files the
# scenario depends on (below), and hands the packaged artifact, the fixture
# (tools/vp-outbox-agent) and that workspace to vp-s22-scenario.mjs, which
# drives the GUI and prints observations only; derive_outbox_publication
# (tools/evidence-validator) is the only place a result is decided.
#
# The workspace carries:
# - `.omnifrons/asset-policy.json` (schema 1, the default outbox, and the
#   asset root `main`): without a declared asset root the product has no
#   publication destination and refuses every approval (HAP-001-R6). The
#   default policy rows route a PDF to the asset root.
# - `vp-outbox-agent.mode`: the stream-json adapter's argv is empty, so the
#   fixture takes its mode from this file in its working directory (the
#   workspace). `s22-publish` is also its default; it is written anyway so
#   the mode the run used is a fact of the procedure, not of a default.
#
# The GTK3 places-sidebar bookmark the chooser's bookmark-jump strategy needs
# (vp-s6-xdotool.mjs) is seeded and restored exactly as vp-s13-linux.sh does
# it: a caller's own bookmarks are their data and are left as found; a
# symlinked bookmarks path, or one this script fails to back up, is left
# untouched (gate=bookmark-seed-skipped) and the chooser falls back to typing
# the path. A window manager must already be running on the target X display
# (the workflow step wraps this script in with-openbox.sh) -- a bare
# `xvfb-run` is not equivalent, for the reason recorded in vp-s6-xdotool.mjs.
#
# Usage: vp-s22-linux.sh <artifact-path> <build-channel-digest> <fixture-path>
# Env: VP001_WEBDRIVER_BASE_URL (default: http://127.0.0.1:4444),
# VP001_AV_TIMEOUT (default: 120s), VP001_SCENARIO_TIMEOUT (default: 480s)
# Exit: 0, 1, or 2 (a usage error, including a non-64-hex digest or a
# fixture that is not an executable file). Each `timeout`-wrapped leg's
# status is mapped through leg-status.sh's `map_leg_status`, for
# leg=av-feasibility-check/scenario (vp-s3-linux.sh's own contract). A
# scenario that observes `uncertain` or `fail` still exits 0: only the AV
# gate, a wedge and usage errors are fatal here.

set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo "usage: vp-s22-linux.sh <artifact-path> <build-channel-digest> <fixture-path>" >&2
  exit 2
fi
artifact_path="$1"
build_channel_digest="$2"
fixture_path="$3"

if [[ ! -f "${artifact_path}" ]]; then
  echo "vp-s22-linux.sh: artifact not found: ${artifact_path}" >&2
  exit 2
fi
if [[ ! "${build_channel_digest}" =~ ^[0-9a-f]{64}$ ]]; then
  echo "vp-s22-linux.sh: build-channel digest is not 64 hex digits: '${build_channel_digest}'" >&2
  exit 2
fi
if [[ ! -f "${fixture_path}" || ! -x "${fixture_path}" ]]; then
  echo "vp-s22-linux.sh: fixture not found or not executable: ${fixture_path}" >&2
  exit 2
fi

# Wall-clock bounds, same rationale as vp-s3-linux.sh: a wedge fails here.
SCENARIO_TIMEOUT="${VP001_SCENARIO_TIMEOUT:-480s}"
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

# The EXIT trap removes the scratch workspace and restores (or removes) the
# bookmark seeded below. The fixture writes only under the workspace, so
# nothing it leaves there outlives this script (the published copy under the
# app data directory is the product's own and is not removed here).
scratch_root="$(mktemp -d)"
bookmarks_file="${HOME}/.config/gtk-3.0/bookmarks"
bookmarks_backup=""
bookmarks_seeded="0"
cleanup() {
  # The caller's bookmarks first, and nothing here may abort the rest: a
  # workspace that cannot be removed (a leftover process still writing in
  # it) must never leave the seeded bookmark in the caller's file.
  set +e
  if [[ -n "${bookmarks_backup}" ]]; then
    mv -f "${bookmarks_backup}" "${bookmarks_file}"
  elif [[ "${bookmarks_seeded}" == "1" ]]; then
    rm -f "${bookmarks_file}"
  fi
  # `scratch_root` is the `mktemp -d` result above, never a caller value.
  rm -rf "${scratch_root}"
  return 0
}
trap cleanup EXIT

workspace_dir="${scratch_root}/workspace"
mkdir -p "${workspace_dir}/.omnifrons"
printf '%s\n' '{"schema":1,"outbox":".omnifrons/outbox","assetRootId":"main"}' \
  > "${workspace_dir}/.omnifrons/asset-policy.json"
printf '%s\n' 's22-publish' > "${workspace_dir}/vp-outbox-agent.mode"

# `bookmarks_backup` is assigned only once `cp -p` has succeeded -- never
# from the bare `mktemp` result -- so a failed backup can never leave the
# EXIT trap restoring an empty or partial file over the caller's real one.
mkdir -p "$(dirname "${bookmarks_file}")"
if [[ -L "${bookmarks_file}" ]]; then
  echo "gate=bookmark-seed-skipped reason=symlink"
elif [[ -f "${bookmarks_file}" ]]; then
  bookmarks_backup_candidate="$(mktemp "${bookmarks_file}.vp-s22-backup.XXXXXX")"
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
timeout --kill-after=10s "${SCENARIO_TIMEOUT}" \
  node "${procedures_dir}/vp-s22-scenario.mjs" "${webdriver_base_url}" "${artifact_path}" "${fixture_path}" "${workspace_dir}" \
  || status=$?

if [[ "${status}" -ne 0 ]]; then
  map_leg_status scenario "${status}" || exit $?
fi

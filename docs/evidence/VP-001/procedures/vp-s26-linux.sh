#!/usr/bin/env bash
#
# VP-S26 procedure driver (desktop-stack-verification-plan.md, catalog row
# VP-S26: "Launch environment, credential invisibility, outbox validity,
# exclusive run-subdirectory creation, product work area, and outbox
# escape"). AV1/AV2 are reused from vp-s6-linux.sh --mode=feasibility-check,
# as in vp-s22-linux.sh. It then prepares two workspaces under the root the
# caller hands it and hands the packaged artifact, the fixture
# (tools/vp-outbox-agent) and that root to vp-s26-scenario.mjs, which drives
# the GUI and prints observations only; derive_launch_environment
# (tools/evidence-validator) is the only place a result is decided.
#
# The caller (the workflow step) owns two things that must exist before
# tauri-driver starts, because the packaged app inherits its environment
# from the driver:
# - `XDG_DATA_HOME=<root>/data`: the product work area is
#   `<app_local_data_dir>/work-area`, so this puts it under the root. The
#   scenario registers `ws-main` (a sibling of `data`, so the area is valid)
#   and the root itself (which holds the area, so it is not).
# - the planted keys named in `planted_names` below, set to obviously fake
#   values: the scenario checks that the child never sees those NAMES. This
#   script never prints a value, and refuses to run when one is missing,
#   because the child's clean environment would then prove nothing.
#
# The root carries, for each of the two workspaces (`<root>/ws-main` and
# `<root>` itself):
# - `.omnifrons/asset-policy.json` (schema 1, the default outbox, and the
#   asset root `main`), as vp-s22-linux.sh writes it;
# - `vp-outbox-agent.mode`: the fixture's argv is empty, so the scenario
#   rewrites this file in the workspace before each run.
#
# The GTK3 places-sidebar bookmark the chooser's bookmark-jump strategy needs
# (vp-s6-xdotool.mjs) is seeded and restored as vp-s13-linux.sh does it; the
# scenario re-points it before each of its workspace picks (it is told
# whether the seed took, VP001_S26_BOOKMARKS_SEEDED). A window manager must
# already be running on the target X display (the workflow step wraps this
# script in with-openbox.sh).
#
# Usage: vp-s26-linux.sh <artifact-path> <build-channel-digest> <fixture-path> <root-dir>
# Env: VP001_WEBDRIVER_BASE_URL (default: http://127.0.0.1:4444),
# VP001_AV_TIMEOUT (default: 120s), VP001_SCENARIO_TIMEOUT (default: 900s)
# Exit: 0, 1, or 2 (a usage error, including a non-64-hex digest, a fixture
# that is not an executable file, a root that is not a directory, an
# XDG_DATA_HOME other than <root>/data, a root that already holds a path the
# script would create, or a missing planted key). Each
# `timeout`-wrapped leg's status is mapped through leg-status.sh's
# `map_leg_status`, for leg=av-feasibility-check/scenario (vp-s3-linux.sh's
# own contract). A scenario that observes `uncertain` or `fail` still exits
# 0: only the AV gate, a wedge and usage errors are fatal here.

set -euo pipefail

if [[ $# -ne 4 ]]; then
  echo "usage: vp-s26-linux.sh <artifact-path> <build-channel-digest> <fixture-path> <root-dir>" >&2
  exit 2
fi
artifact_path="$1"
build_channel_digest="$2"
fixture_path="$3"
root_dir="$4"

if [[ ! -f "${artifact_path}" ]]; then
  echo "vp-s26-linux.sh: artifact not found: ${artifact_path}" >&2
  exit 2
fi
if [[ ! "${build_channel_digest}" =~ ^[0-9a-f]{64}$ ]]; then
  echo "vp-s26-linux.sh: build-channel digest is not 64 hex digits: '${build_channel_digest}'" >&2
  exit 2
fi
if [[ ! -f "${fixture_path}" || ! -x "${fixture_path}" ]]; then
  echo "vp-s26-linux.sh: fixture not found or not executable: ${fixture_path}" >&2
  exit 2
fi
if [[ "${root_dir}" != /* || ! -d "${root_dir}" ]]; then
  echo "vp-s26-linux.sh: root is not an absolute path to a directory: ${root_dir}" >&2
  exit 2
fi
# Canonical, so the scenario compares the paths the product canonicalizes.
root_dir="$(cd "${root_dir}" && pwd -P)"
if [[ "${root_dir}" == "/" ]]; then
  echo "vp-s26-linux.sh: root must not be the filesystem root" >&2
  exit 2
fi
if [[ "${XDG_DATA_HOME:-}" != "${root_dir}/data" ]]; then
  echo "vp-s26-linux.sh: XDG_DATA_HOME must be ${root_dir}/data, so the product work area lands inside the root" >&2
  exit 2
fi

# The EXIT trap removes these paths under the root, so the script only runs
# when none of them exists yet: whatever it removes, it created.
for created in ws-main .omnifrons vp-outbox-agent.mode vp-s26-child-report.json vp-s26-outside-target.pdf; do
  if [[ -e "${root_dir}/${created}" || -L "${root_dir}/${created}" ]]; then
    echo "vp-s26-linux.sh: root already holds ${created}; refusing to reuse or remove it: ${root_dir}" >&2
    exit 2
  fi
done

# The names of the keys the caller planted in the launch environment: a
# provider credential, a secret-shaped key and a key that is neither. Only
# names are ever read or printed here.
planted_names=(ANTHROPIC_API_KEY VP_S26_PLANTED_KEY VP_S26_PLANTED_PLAIN)
missing_names=()
for name in "${planted_names[@]}"; do
  if [[ -z "${!name:-}" ]]; then
    missing_names+=("${name}")
  fi
done
if [[ "${#missing_names[@]}" -ne 0 ]]; then
  echo "vp-s26-linux.sh: planted keys missing from the launch environment: ${missing_names[*]}" >&2
  exit 2
fi

# Wall-clock bounds, same rationale as vp-s3-linux.sh: a wedge fails here.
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

# The EXIT trap removes what this script created (the scratch directory for
# the link-outbox leg, the two workspaces' `.omnifrons` and mode files, and
# `ws-main`: all checked absent above, so all created here) and restores (or removes) the bookmark seeded below. The
# product's own data under `<root>/data` is not removed here, nor is the
# root: the caller owns both.
scratch_root="$(mktemp -d)"
bookmarks_file="${HOME}/.config/gtk-3.0/bookmarks"
bookmarks_backup=""
bookmarks_seeded="0"
cleanup() {
  # The caller's bookmarks first, and nothing here may abort the rest.
  set +e
  if [[ -n "${bookmarks_backup}" ]]; then
    mv -f "${bookmarks_backup}" "${bookmarks_file}"
  elif [[ "${bookmarks_seeded}" == "1" ]]; then
    rm -f "${bookmarks_file}"
  fi
  # `scratch_root` is the `mktemp -d` result above and `root_dir` a checked
  # absolute directory that is not `/`, never an unchecked caller value.
  rm -rf "${scratch_root}"
  rm -rf "${root_dir}/ws-main" "${root_dir}/.omnifrons"
  rm -f "${root_dir}/vp-outbox-agent.mode" "${root_dir}/vp-s26-child-report.json" "${root_dir}/vp-s26-outside-target.pdf"
  return 0
}
trap cleanup EXIT

policy='{"schema":1,"outbox":".omnifrons/outbox","assetRootId":"main"}'
for workspace_dir in "${root_dir}/ws-main" "${root_dir}"; do
  mkdir -p "${workspace_dir}/.omnifrons"
  printf '%s\n' "${policy}" > "${workspace_dir}/.omnifrons/asset-policy.json"
  printf '%s\n' 's26-report' > "${workspace_dir}/vp-outbox-agent.mode"
done
# Where the link-outbox leg points: outside every project.
outside_dir="${scratch_root}/outside-outbox"
mkdir -p "${outside_dir}"

# `bookmarks_backup` is assigned only once `cp -p` has succeeded -- never
# from the bare `mktemp` result -- so a failed backup can never leave the
# EXIT trap restoring an empty or partial file over the caller's real one.
# The first workspace the scenario picks is the root, so that is what is
# seeded; the scenario re-points the same file before each later pick.
mkdir -p "$(dirname "${bookmarks_file}")"
if [[ -L "${bookmarks_file}" ]]; then
  echo "gate=bookmark-seed-skipped reason=symlink"
elif [[ -f "${bookmarks_file}" ]]; then
  bookmarks_backup_candidate="$(mktemp "${bookmarks_file}.vp-s26-backup.XXXXXX")"
  if cp -p "${bookmarks_file}" "${bookmarks_backup_candidate}"; then
    bookmarks_backup="${bookmarks_backup_candidate}"
    printf 'file://%s\n' "${root_dir}" > "${bookmarks_file}"
    bookmarks_seeded="1"
  else
    rm -f "${bookmarks_backup_candidate}"
    echo "gate=bookmark-seed-skipped reason=backup-failed"
  fi
else
  printf 'file://%s\n' "${root_dir}" > "${bookmarks_file}"
  bookmarks_seeded="1"
fi

echo "gate=workspace-prepared"

# Names only, never values, are handed on.
planted_csv="$(IFS=,; echo "${planted_names[*]}")"

status=0
VP001_S26_PLANTED_NAMES="${planted_csv}" \
VP001_S26_OUTSIDE_DIR="${outside_dir}" \
VP001_S26_BOOKMARKS_FILE="${bookmarks_file}" \
VP001_S26_BOOKMARKS_SEEDED="${bookmarks_seeded}" \
  timeout --kill-after=10s "${SCENARIO_TIMEOUT}" \
  node "${procedures_dir}/vp-s26-scenario.mjs" "${webdriver_base_url}" "${artifact_path}" "${fixture_path}" "${root_dir}" \
  || status=$?

if [[ "${status}" -ne 0 ]]; then
  map_leg_status scenario "${status}" || exit $?
fi

#!/usr/bin/env bash
#
# VP-S23 procedure driver (desktop-stack-verification-plan.md, catalog row
# VP-S23: "Wrong-root detection, publish remedy, and output-discipline label
# per scope mode"). AV1/AV2 are reused from vp-s6-linux.sh
# --mode=feasibility-check, as in vp-s22-linux.sh and vp-s24-linux.sh. It then
# creates a scratch workspace under the caller's root, makes it a Git
# repository, writes the two small files the scenario depends on (below), and
# hands the packaged artifact, the fixture (tools/vp-outbox-agent) and that
# workspace to vp-s23-scenario.mjs, which drives the GUI and prints
# observations only. derive_wrong_root (tools/evidence-validator) is the only
# place a result is decided.
#
# No provider is involved: the publish remedy copies into the project's
# outbox and nothing is uploaded, so neither the fake provider CLI nor any
# credential, account or network is used here.
#
# The workspace is `<root>/ws` and carries:
# - `.git/` from `git init` (no commit, no identity, no hook): the scenario
#   stages one file in the index so one case sits in a tracked path. The
#   product does not consult Git for the wrong-root scan; the repository only
#   makes "tracked" a fact of the filesystem (`git ls-files`), and the scan
#   excludes `.git` itself;
# - `.omnifrons/asset-policy.json` (schema 1, the default outbox, and the
#   asset root `main`), as vp-s22-linux.sh writes it: the default policy rows
#   route a PDF to the asset root, which makes a PDF outside the outbox a
#   `misplaced` finding;
# - `vp-outbox-agent.mode` naming `s23-wrong-roots`: the stream-json
#   adapter's argv is empty, so the fixture takes its mode from this file in
#   its working directory. In that mode the fixture writes five PDFs below
#   `docs/` (outside the outbox) and proposes nothing.
#
# The caller (the workflow step) owns `XDG_DATA_HOME=<root>/data`, set before
# tauri-driver starts because the packaged app inherits its environment from
# the driver: the product's data directory (work area, ignore ledger,
# quarantine) then lies under the root, beside the workspace and outside it.
# The driver refuses a root whose data directory already holds the product's,
# so no earlier run's ignore decision can hide a finding in this one.
#
# The GTK3 places-sidebar bookmark the chooser's bookmark-jump strategy needs
# (vp-s6-xdotool.mjs) is seeded and restored as vp-s24-linux.sh does it. A
# window manager must already be running on the target X display (the
# workflow step wraps this script in with-openbox.sh).
#
# Usage: vp-s23-linux.sh <artifact-path> <build-channel-digest> <fixture-path> <root-dir>
# Env: VP001_WEBDRIVER_BASE_URL (default: http://127.0.0.1:4444),
# VP001_AV_TIMEOUT (default: 120s), VP001_SCENARIO_TIMEOUT (default: 600s),
# VP001_S23_PRODUCT_COMM (default: omnifrons-shell; the process name that
# means "the product is open").
# Exit: 0, 1, or 2 (a usage error, including a non-64-hex digest, a fixture
# that is not an executable file, a root user, a root that is not a directory, an
# XDG_DATA_HOME other than <root>/data, a root that already holds `ws` or the
# product's data directory, a missing `git`, or a product process already
# running). Each `timeout`-wrapped leg's status is mapped through
# leg-status.sh's `map_leg_status`, for leg=av-feasibility-check/scenario
# (vp-s3-linux.sh's own contract). A scenario that observes `uncertain` or
# `fail` still exits 0: only the AV gate, a wedge and usage errors are fatal
# here.

set -euo pipefail

if [[ $# -ne 4 ]]; then
  echo "usage: vp-s23-linux.sh <artifact-path> <build-channel-digest> <fixture-path> <root-dir>" >&2
  exit 2
fi
artifact_path="$1"
build_channel_digest="$2"
fixture_path="$3"
root_dir="$4"

if [[ "$(id -u)" -eq 0 ]]; then
  echo "vp-s23-linux.sh: refusing to run as root, as vp-s24-linux.sh does: the evidence is for an unprivileged user" >&2
  exit 2
fi
if [[ ! -f "${artifact_path}" ]]; then
  echo "vp-s23-linux.sh: artifact not found: ${artifact_path}" >&2
  exit 2
fi
if [[ ! "${build_channel_digest}" =~ ^[0-9a-f]{64}$ ]]; then
  echo "vp-s23-linux.sh: build-channel digest is not 64 hex digits: '${build_channel_digest}'" >&2
  exit 2
fi
if [[ ! -f "${fixture_path}" || ! -x "${fixture_path}" ]]; then
  echo "vp-s23-linux.sh: fixture not found or not executable: ${fixture_path}" >&2
  exit 2
fi
if [[ "${root_dir}" != /* || ! -d "${root_dir}" ]]; then
  echo "vp-s23-linux.sh: root is not an absolute path to a directory: ${root_dir}" >&2
  exit 2
fi
# Canonical, so the scenario compares the paths the product canonicalizes.
root_dir="$(cd "${root_dir}" && pwd -P)"
if [[ "${root_dir}" == "/" ]]; then
  echo "vp-s23-linux.sh: root must not be the filesystem root" >&2
  exit 2
fi
if [[ "${XDG_DATA_HOME:-}" != "${root_dir}/data" ]]; then
  echo "vp-s23-linux.sh: XDG_DATA_HOME must be ${root_dir}/data, so the product data directory lies under the root and outside the workspace" >&2
  exit 2
fi
if ! command -v git >/dev/null 2>&1; then
  echo "vp-s23-linux.sh: git is required: the scenario stages one file so one case sits in a tracked path" >&2
  exit 2
fi

# The EXIT trap removes `ws` under the root, so the script only runs when it
# does not exist yet: whatever it removes, it created. The product's own data
# directory is the caller's and is never removed here, so a leftover one is
# refused instead (its ignore ledger and work area would be read as this run's).
workspace_dir="${root_dir}/ws"
if [[ -e "${workspace_dir}" || -L "${workspace_dir}" ]]; then
  echo "vp-s23-linux.sh: root already holds ws; refusing to reuse or remove it: ${root_dir}" >&2
  exit 2
fi
if [[ -e "${XDG_DATA_HOME}/dev.omnifrons.app" || -L "${XDG_DATA_HOME}/dev.omnifrons.app" ]]; then
  echo "vp-s23-linux.sh: the data directory already holds the product's: ${XDG_DATA_HOME}/dev.omnifrons.app" >&2
  exit 2
fi

# "The product is closed": no process carries the product's name. Read from
# /proc by exact process name (never a pattern over command lines).
product_comm="${VP001_S23_PRODUCT_COMM:-omnifrons-shell}"
product_running() {
  local comm_file
  for comm_file in /proc/[0-9]*/comm; do
    if [[ -r "${comm_file}" && "$(cat "${comm_file}" 2>/dev/null || true)" == "${product_comm}" ]]; then
      return 0
    fi
  done
  return 1
}
if product_running; then
  echo "vp-s23-linux.sh: a ${product_comm} process is already running; the scenario needs its own product and data directory" >&2
  exit 2
fi

# Wall-clock bounds, same rationale as vp-s3-linux.sh: a wedge fails here.
SCENARIO_TIMEOUT="${VP001_SCENARIO_TIMEOUT:-600s}"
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

# The EXIT trap restores the caller's bookmarks first (nothing in it may abort
# the rest), then removes what this script created: its scratch directory and
# `ws`, checked absent above. The product's data under `<root>/data` is not
# removed here, nor is the root: the caller owns both.
scratch_root="$(mktemp -d)"
bookmarks_file="${HOME}/.config/gtk-3.0/bookmarks"
bookmarks_backup=""
bookmarks_seeded="0"
cleanup() {
  set +e
  if [[ -n "${bookmarks_backup}" ]]; then
    mv -f "${bookmarks_backup}" "${bookmarks_file}"
  elif [[ "${bookmarks_seeded}" == "1" ]]; then
    rm -f "${bookmarks_file}"
  fi
  # `scratch_root` is the `mktemp -d` result above and `workspace_dir` a
  # path under a checked absolute directory that is not `/`, never an
  # unchecked caller value.
  rm -rf "${scratch_root}"
  rm -rf "${workspace_dir}"
  return 0
}
trap cleanup EXIT

mkdir -p "${workspace_dir}/.omnifrons"
printf '%s\n' '{"schema":1,"outbox":".omnifrons/outbox","assetRootId":"main"}' \
  > "${workspace_dir}/.omnifrons/asset-policy.json"
printf '%s\n' 's23-wrong-roots' > "${workspace_dir}/vp-outbox-agent.mode"
# A repository with nothing committed: `git init` needs no identity, and the
# template hooks it copies are inert samples under `.git/hooks`.
git init -q "${workspace_dir}"

# `bookmarks_backup` is assigned only once `cp -p` has succeeded -- never
# from the bare `mktemp` result -- so a failed backup can never leave the
# EXIT trap restoring an empty or partial file over the caller's real one.
mkdir -p "$(dirname "${bookmarks_file}")"
if [[ -L "${bookmarks_file}" ]]; then
  echo "gate=bookmark-seed-skipped reason=symlink"
elif [[ -f "${bookmarks_file}" ]]; then
  bookmarks_backup_candidate="$(mktemp "${bookmarks_file}.vp-s23-backup.XXXXXX")"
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
  node "${procedures_dir}/vp-s23-scenario.mjs" "${webdriver_base_url}" "${artifact_path}" "${fixture_path}" "${workspace_dir}" \
  || status=$?

if [[ "${status}" -ne 0 ]]; then
  map_leg_status scenario "${status}" || exit $?
fi

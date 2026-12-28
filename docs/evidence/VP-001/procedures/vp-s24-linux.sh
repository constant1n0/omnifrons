#!/usr/bin/env bash
#
# VP-S24 procedure driver (desktop-stack-verification-plan.md, catalog row
# VP-S24: "Interrupted publication and idempotent retry"). AV1/AV2 are reused
# from vp-s6-linux.sh
# --mode=feasibility-check, as in vp-s22-linux.sh and vp-s28-linux.sh. It then
# creates a scratch workspace under the caller's root, writes the two small
# files the scenario depends on (below), and hands the packaged artifact, the
# fixture (tools/vp-outbox-agent), the fake provider CLI and that workspace to
# vp-s24-scenario.mjs, which drives the GUI, kills the product twice and
# restarts it through new WebDriver sessions, and prints observations only.
# derive_interrupted_publication (tools/evidence-validator) is the only place
# a result is decided.
#
# The scenario makes the Catalog file in the workspace read-only for one
# publication (the product's registration write then fails, which is how the
# publication is left at `published-local` for the first kill) and makes it
# writable again right after that kill. A read-only file does not stop a root
# user, so the driver refuses to run as root. The EXIT trap removes `ws`
# whatever mode the file was left in, and the scenario's own `finally`
# restores it first.
#
# THE PROVIDER IS A FAKE. <fake-provider-path> is `fake-proton-drive`
# (crates/omnifrons-test-fakes), a faithful local fake of the Proton Drive CLI
# that stands in for the real backend: the product's own adapter runs against
# it, and no real CLI, credential, account or network is involved. The
# scenario approves it as the provider through the product's chooser, and
# the evidence record must say so.
#
# The workspace is `<root>/ws` and carries:
# - `.omnifrons/asset-policy.json` (schema 1, the default outbox, and the
#   asset root `main`), as vp-s22-linux.sh writes it;
# - `vp-outbox-agent.mode` naming `s24-publish` (one PDF, `heavy.pdf`, the
#   same bytes in every run): the stream-json adapter's argv is empty, so the
#   fixture takes its mode from this file in its working directory.
#
# The caller (the workflow step) owns `XDG_DATA_HOME=<root>/data`, set before
# tauri-driver starts because the packaged app inherits its environment from
# the driver: the product's data directory (journal, asset roots, the
# provider's cache and the fake's mode file and calls log) then lies under
# the root, beside the workspace and outside it. The driver refuses a root
# whose data directory already holds the product's, so no earlier run's calls
# log or mode can leak into this one.
#
# The GTK3 places-sidebar bookmark the chooser's bookmark-jump strategy needs
# (vp-s6-xdotool.mjs) is seeded and restored as vp-s28-linux.sh does it. A
# window manager must already be running on the target X display (the
# workflow step wraps this script in with-openbox.sh).
#
# Usage: vp-s24-linux.sh <artifact-path> <build-channel-digest> <fixture-path> <fake-provider-path> <root-dir>
# Env: VP001_WEBDRIVER_BASE_URL (default: http://127.0.0.1:4444),
# VP001_AV_TIMEOUT (default: 120s), VP001_SCENARIO_TIMEOUT (default: 1500s),
# VP001_S24_PRODUCT_COMM (default: omnifrons-shell; the process name that
# means "the product is open").
# Exit: 0, 1, or 2 (a usage error, including a non-64-hex digest, a fixture or
# fake provider that is not an executable file, a root user, a root that is
# not a directory, an XDG_DATA_HOME other than <root>/data, a root that already
# holds `ws` or the product's data directory, or a product process already
# running). Each `timeout`-wrapped leg's status is mapped through
# leg-status.sh's `map_leg_status`, for leg=av-feasibility-check/scenario
# (vp-s3-linux.sh's own contract). A scenario that observes `uncertain` or
# `fail` still exits 0: only the AV gate, a wedge and usage errors are fatal
# here.

set -euo pipefail

if [[ $# -ne 5 ]]; then
  echo "usage: vp-s24-linux.sh <artifact-path> <build-channel-digest> <fixture-path> <fake-provider-path> <root-dir>" >&2
  exit 2
fi
artifact_path="$1"
build_channel_digest="$2"
fixture_path="$3"
provider_path="$4"
root_dir="$5"

if [[ "$(id -u)" -eq 0 ]]; then
  echo "vp-s24-linux.sh: refusing to run as root: a read-only Catalog file would not refuse root's write" >&2
  exit 2
fi
if [[ ! -f "${artifact_path}" ]]; then
  echo "vp-s24-linux.sh: artifact not found: ${artifact_path}" >&2
  exit 2
fi
if [[ ! "${build_channel_digest}" =~ ^[0-9a-f]{64}$ ]]; then
  echo "vp-s24-linux.sh: build-channel digest is not 64 hex digits: '${build_channel_digest}'" >&2
  exit 2
fi
if [[ ! -f "${fixture_path}" || ! -x "${fixture_path}" ]]; then
  echo "vp-s24-linux.sh: fixture not found or not executable: ${fixture_path}" >&2
  exit 2
fi
if [[ ! -f "${provider_path}" || ! -x "${provider_path}" ]]; then
  echo "vp-s24-linux.sh: fake provider not found or not executable: ${provider_path}" >&2
  exit 2
fi
if [[ "${root_dir}" != /* || ! -d "${root_dir}" ]]; then
  echo "vp-s24-linux.sh: root is not an absolute path to a directory: ${root_dir}" >&2
  exit 2
fi
# Canonical, so the scenario compares the paths the product canonicalizes.
root_dir="$(cd "${root_dir}" && pwd -P)"
if [[ "${root_dir}" == "/" ]]; then
  echo "vp-s24-linux.sh: root must not be the filesystem root" >&2
  exit 2
fi
if [[ "${XDG_DATA_HOME:-}" != "${root_dir}/data" ]]; then
  echo "vp-s24-linux.sh: XDG_DATA_HOME must be ${root_dir}/data, so the product data directory lies under the root and outside the workspace" >&2
  exit 2
fi

# The EXIT trap removes `ws` under the root, so the script only runs when it
# does not exist yet: whatever it removes, it created. The product's own data
# directory is the caller's and is never removed here, so a leftover one is
# refused instead (its calls log and mode file would be read as this run's).
workspace_dir="${root_dir}/ws"
if [[ -e "${workspace_dir}" || -L "${workspace_dir}" ]]; then
  echo "vp-s24-linux.sh: root already holds ws; refusing to reuse or remove it: ${root_dir}" >&2
  exit 2
fi
if [[ -e "${XDG_DATA_HOME}/dev.omnifrons.app" || -L "${XDG_DATA_HOME}/dev.omnifrons.app" ]]; then
  echo "vp-s24-linux.sh: the data directory already holds the product's: ${XDG_DATA_HOME}/dev.omnifrons.app" >&2
  exit 2
fi

# "The product is closed": no process carries the product's name. Read from
# /proc by exact process name (never a pattern over command lines).
product_comm="${VP001_S24_PRODUCT_COMM:-omnifrons-shell}"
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
  echo "vp-s24-linux.sh: a ${product_comm} process is already running; the scenario needs its own product and data directory" >&2
  exit 2
fi

# Wall-clock bounds, same rationale as vp-s3-linux.sh: a wedge fails here.
SCENARIO_TIMEOUT="${VP001_SCENARIO_TIMEOUT:-1500s}"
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
printf '%s\n' 's24-publish' > "${workspace_dir}/vp-outbox-agent.mode"

# `bookmarks_backup` is assigned only once `cp -p` has succeeded -- never
# from the bare `mktemp` result -- so a failed backup can never leave the
# EXIT trap restoring an empty or partial file over the caller's real one.
mkdir -p "$(dirname "${bookmarks_file}")"
if [[ -L "${bookmarks_file}" ]]; then
  echo "gate=bookmark-seed-skipped reason=symlink"
elif [[ -f "${bookmarks_file}" ]]; then
  bookmarks_backup_candidate="$(mktemp "${bookmarks_file}.vp-s24-backup.XXXXXX")"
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
  node "${procedures_dir}/vp-s24-scenario.mjs" "${webdriver_base_url}" "${artifact_path}" "${fixture_path}" "${provider_path}" "${workspace_dir}" \
  || status=$?

if [[ "${status}" -ne 0 ]]; then
  map_leg_status scenario "${status}" || exit $?
fi

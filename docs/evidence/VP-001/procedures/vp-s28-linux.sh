#!/usr/bin/env bash
#
# VP-S28 procedure driver (desktop-stack-verification-plan.md, catalog row
# VP-S28: "Unmediated producer, attribution, and handoff candidacy
# exclusion"). AV1/AV2 are reused from vp-s6-linux.sh --mode=feasibility-check,
# as in vp-s22-linux.sh and vp-s26-linux.sh. This script is the EXTERNAL
# PRODUCER the row names: while no product process exists, it writes three
# PDFs -- one at the outbox root, one inside an existing run subdirectory
# (a name no run of the session minted) and one over a path a Git repository
# tracks -- plants a symbolic link and a further entry in the outbox, and
# hands the packaged artifact and the workspace to vp-s28-scenario.mjs, which
# drives the GUI and prints observations only. derive_unmediated_producer
# (tools/evidence-validator) is the only place a result is decided.
#
# The workspace is `<root>/ws`, a Git repository with one commit (a tracked
# `docs/tracked.pdf` the external write then overwrites, and a README), no
# remote. Its `.omnifrons/asset-policy.json` is schema 1 with the default
# outbox and the asset root `main`, as vp-s22-linux.sh writes it. The outbox
# holds, written below and named in vp-s28-observations.mjs:
# - `root-entry.pdf` at the outbox root;
# - `run-1700000000-000000001-1/forgotten.pdf`, under a run subdirectory;
# - `escape-link.pdf`, a symbolic link to `outside-target.pdf` in a scratch
#   directory outside the project (a PDF no product surface may ever show);
# - `swap-entry.pdf`, a regular file the scenario swaps for a link between
#   its approval and its publication.
#
# The caller (the workflow step) owns `XDG_DATA_HOME=<root>/data`, set before
# tauri-driver starts because the packaged app inherits its environment from
# the driver: the product's data directory (journal, asset roots, recovery
# entries) then lies under the root, beside the workspace and outside it.
#
# The GTK3 places-sidebar bookmark the chooser's bookmark-jump strategy needs
# (vp-s6-xdotool.mjs) is seeded and restored as vp-s26-linux.sh does it. A
# window manager must already be running on the target X display (the
# workflow step wraps this script in with-openbox.sh).
#
# Usage: vp-s28-linux.sh <artifact-path> <build-channel-digest> <root-dir>
# Env: VP001_WEBDRIVER_BASE_URL (default: http://127.0.0.1:4444),
# VP001_AV_TIMEOUT (default: 120s), VP001_SCENARIO_TIMEOUT (default: 900s),
# VP001_S28_PRODUCT_COMM (default: omnifrons-shell; the process name that
# means "the product is open").
# Exit: 0, 1, or 2 (a usage error, including a non-64-hex digest, a root that
# is not a directory, an XDG_DATA_HOME other than <root>/data, a root that
# already holds `ws`, or a product process already running). Each
# `timeout`-wrapped leg's status is mapped through leg-status.sh's
# `map_leg_status`, for leg=av-feasibility-check/scenario (vp-s3-linux.sh's
# own contract). A scenario that observes `uncertain` or `fail` still exits
# 0: only the AV gate, a wedge and usage errors are fatal here.

set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo "usage: vp-s28-linux.sh <artifact-path> <build-channel-digest> <root-dir>" >&2
  exit 2
fi
artifact_path="$1"
build_channel_digest="$2"
root_dir="$3"

if [[ ! -f "${artifact_path}" ]]; then
  echo "vp-s28-linux.sh: artifact not found: ${artifact_path}" >&2
  exit 2
fi
if [[ ! "${build_channel_digest}" =~ ^[0-9a-f]{64}$ ]]; then
  echo "vp-s28-linux.sh: build-channel digest is not 64 hex digits: '${build_channel_digest}'" >&2
  exit 2
fi
if [[ "${root_dir}" != /* || ! -d "${root_dir}" ]]; then
  echo "vp-s28-linux.sh: root is not an absolute path to a directory: ${root_dir}" >&2
  exit 2
fi
# Canonical, so the scenario compares the paths the product canonicalizes.
root_dir="$(cd "${root_dir}" && pwd -P)"
if [[ "${root_dir}" == "/" ]]; then
  echo "vp-s28-linux.sh: root must not be the filesystem root" >&2
  exit 2
fi
if [[ "${XDG_DATA_HOME:-}" != "${root_dir}/data" ]]; then
  echo "vp-s28-linux.sh: XDG_DATA_HOME must be ${root_dir}/data, so the product data directory lies under the root and outside the workspace" >&2
  exit 2
fi

# The EXIT trap removes `ws` under the root, so the script only runs when it
# does not exist yet: whatever it removes, it created.
workspace_dir="${root_dir}/ws"
if [[ -e "${workspace_dir}" || -L "${workspace_dir}" ]]; then
  echo "vp-s28-linux.sh: root already holds ws; refusing to reuse or remove it: ${root_dir}" >&2
  exit 2
fi

# "The product is closed": no process carries the product's name. Read from
# /proc by exact process name (never a pattern over command lines).
product_comm="${VP001_S28_PRODUCT_COMM:-omnifrons-shell}"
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
  echo "vp-s28-linux.sh: a ${product_comm} process is already running; the external writes need the product closed" >&2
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

# The EXIT trap removes what this script created (the scratch directory and
# `ws`, checked absent above) and restores (or removes) the bookmark seeded
# below. The product's own data under `<root>/data` is not removed here, nor
# is the root: the caller owns both.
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
  # `scratch_root` is the `mktemp -d` result above and `workspace_dir` a
  # path under a checked absolute directory that is not `/`, never an
  # unchecked caller value.
  rm -rf "${scratch_root}"
  rm -rf "${workspace_dir}"
  return 0
}
trap cleanup EXIT

# -- The workspace and the external producer's writes. --

outside_dir="${scratch_root}/outside"
outbox_dir="${workspace_dir}/.omnifrons/outbox"
run_subdir="run-1700000000-000000001-1"

# The producer's own file shape: the PDF magic, then a label that makes the
# bytes (and so the digest) unique to this file.
write_pdf() {
  printf '%%PDF-1.7\n%% omnifrons vp-s28: %s\n' "$2" > "$1"
}

# `-c core.hooksPath=/dev/null` keeps a caller's global hooks out of the
# setup commit; no environment is exported, so the app launched later by
# tauri-driver sees none of it.
setup_workspace() {
  mkdir -p "${workspace_dir}/docs" "${outside_dir}" || return 1
  git -c core.hooksPath=/dev/null -c init.defaultBranch=main init -q "${workspace_dir}" || return 1
  git -C "${workspace_dir}" config user.name "vp-s28" || return 1
  git -C "${workspace_dir}" config user.email "vp-s28@example.invalid" || return 1
  git -C "${workspace_dir}" config commit.gpgsign false || return 1
  printf 'VP-S28 workspace\n' > "${workspace_dir}/README.md" || return 1
  write_pdf "${workspace_dir}/docs/tracked.pdf" tracked-placeholder || return 1
  git -C "${workspace_dir}" add README.md docs/tracked.pdf || return 1
  git -c core.hooksPath=/dev/null -C "${workspace_dir}" commit -q -m "base" || return 1
  mkdir -p "${workspace_dir}/.omnifrons" || return 1
  printf '%s\n' '{"schema":1,"outbox":".omnifrons/outbox","assetRootId":"main"}' > "${workspace_dir}/.omnifrons/asset-policy.json" || return 1
}
if ! setup_workspace; then
  echo "gate=workspace-setup-failed"
  exit 1
fi

# The external writes. The product is closed (checked above and again after
# the writes); the files are what any other agent harness could leave.
write_external_files() {
  mkdir -p "${outbox_dir}/${run_subdir}" || return 1
  write_pdf "${outbox_dir}/root-entry.pdf" external-outbox-root || return 1
  write_pdf "${outbox_dir}/${run_subdir}/forgotten.pdf" external-run-subdirectory || return 1
  # Over a tracked path: the placeholder committed above is overwritten.
  write_pdf "${workspace_dir}/docs/tracked.pdf" external-tracked-path || return 1
  write_pdf "${outbox_dir}/swap-entry.pdf" swap-original || return 1
  write_pdf "${outside_dir}/outside-target.pdf" link-target-outside-the-project || return 1
  ln -s "${outside_dir}/outside-target.pdf" "${outbox_dir}/escape-link.pdf" || return 1
}
if ! write_external_files; then
  echo "gate=external-writes-failed"
  exit 1
fi
product_closed="0"
if product_running; then
  echo "gate=external-writes product_running=true"
else
  product_closed="1"
  echo "gate=external-writes product_running=false"
fi

# `bookmarks_backup` is assigned only once `cp -p` has succeeded -- never
# from the bare `mktemp` result -- so a failed backup can never leave the
# EXIT trap restoring an empty or partial file over the caller's real one.
mkdir -p "$(dirname "${bookmarks_file}")"
if [[ -L "${bookmarks_file}" ]]; then
  echo "gate=bookmark-seed-skipped reason=symlink"
elif [[ -f "${bookmarks_file}" ]]; then
  bookmarks_backup_candidate="$(mktemp "${bookmarks_file}.vp-s28-backup.XXXXXX")"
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
VP001_S28_OUTSIDE_DIR="${outside_dir}" \
VP001_S28_BOOKMARKS_FILE="${bookmarks_file}" \
VP001_S28_BOOKMARKS_SEEDED="${bookmarks_seeded}" \
VP001_S28_PRODUCT_CLOSED="${product_closed}" \
  timeout --kill-after=10s "${SCENARIO_TIMEOUT}" \
  node "${procedures_dir}/vp-s28-scenario.mjs" "${webdriver_base_url}" "${artifact_path}" "${workspace_dir}" \
  || status=$?

if [[ "${status}" -ne 0 ]]; then
  map_leg_status scenario "${status}" || exit $?
fi

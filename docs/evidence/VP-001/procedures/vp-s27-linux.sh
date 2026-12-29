#!/usr/bin/env bash
#
# VP-S27 procedure driver (desktop-stack-verification-plan.md, catalog row
# VP-S27: "Executable routing gate, non-regular entries, hard-linked entry,
# handle substitution under both publish modes, handle cap, and destination
# re-check"). AV1/AV2 are reused from vp-s6-linux.sh --mode=feasibility-check,
# as in vp-s28-linux.sh. This script is the EXTERNAL PRODUCER the row names:
# while no product process exists it plants, in the project's outbox, every
# entry the scenario needs, and hands the packaged artifact and the workspace
# to vp-s27-scenario.mjs, which drives the GUI and prints observations only.
# derive_outbox_entry_gate (tools/evidence-validator) is the only place a
# result is decided.
#
# No provider is involved (the default local-directory provider copies into
# the product data directory) and no fixture agent: neither a fake provider
# CLI nor any credential, account or network is used here.
#
# The workspace is `<root>/ws`; its `.omnifrons/asset-policy.json` is schema 1
# with the default outbox and the asset root `main`, as vp-s28-linux.sh
# writes it. The outbox holds, written below and named in
# vp-s27-observations.mjs:
# - `tool.sh` (an executable by extension and by its `#!` line) and
#   `payload.bin` (an executable by its ELF magic bytes alone), with no
#   approved routing row anywhere: the policy declares none;
# - `pipe-entry.pdf`, a FIFO (`mkfifo`); `socket-entry.pdf`, a Unix domain
#   socket (python3, bound with a relative name so the length limit of a
#   socket path never applies); `device-entry.pdf`, a character device with
#   the null device's numbers (1, 3);
# - `linked-entry.pdf`, a hard link to `outside/hard-target.pdf`, a file
#   outside the project on the same filesystem;
# - `swap-entry.pdf` and `dest-entry.pdf`, regular files the scenario
#   approves and then swaps (the first) or publishes towards an invalid
#   destination (the second);
# - `cap-01.pdf` .. `cap-34.pdf`, regular files with distinct bytes: more
#   than the D22 cap of 32 held handles.
#
# A device node needs CAP_MKNOD. The product never runs privileged, and this
# script refuses to run as root; the one privileged act is a single
# `sudo -n mknod` of the null device's numbers, immediately `chown -h`ed to the
# running user so the unprivileged cleanup can remove it (the privileged calls
# are `sudo -n true` as the probe, `sudo -n mknod` and `sudo -n chown -h`). It is attempted only
# when passwordless sudo is available (a hosted runner has it) and disclosed
# on a `gate=planted` line either way; with `VP001_S27_DEVICE_NODE=skip` it is
# never attempted. A leg the script cannot plant (no python3, no sudo, a hard
# link across filesystems) is reported as `gate=planted ... status=skipped` and
# the scenario prints it as an unobservable leg.
#
# The caller (the workflow step) owns `XDG_DATA_HOME=<root>/data`, set before
# tauri-driver starts because the packaged app inherits its environment from
# the driver: the product's data directory (journal, asset roots, recovery
# entries) then lies under the root, beside the workspace and outside it.
#
# The GTK3 places-sidebar bookmark the chooser's bookmark-jump strategy needs
# (vp-s6-xdotool.mjs) is seeded and restored as vp-s28-linux.sh does it. A
# window manager must already be running on the target X display (the
# workflow step wraps this script in with-openbox.sh).
#
# Usage: vp-s27-linux.sh <artifact-path> <build-channel-digest> <root-dir>
# Env: VP001_WEBDRIVER_BASE_URL (default: http://127.0.0.1:4444),
# VP001_AV_TIMEOUT (default: 120s), VP001_SCENARIO_TIMEOUT (default: 1200s),
# VP001_S27_DEVICE_NODE (auto|skip; default auto),
# VP001_S27_PRODUCT_COMM (default: omnifrons-shell; the process name that
# means "the product is open").
# Exit: 0, 1, or 2 (a usage error, including a non-64-hex digest, a root user,
# a root that is not a directory, an XDG_DATA_HOME other than <root>/data, a
# root that already holds `ws`, `outside` or the product's data directory, or
# a product process already running). Each `timeout`-wrapped leg's status is
# mapped through leg-status.sh's `map_leg_status`, for
# leg=av-feasibility-check/scenario (vp-s3-linux.sh's own contract). A
# scenario that observes `uncertain` or `fail` still exits 0: only the AV
# gate, a wedge and usage errors are fatal here.

set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo "usage: vp-s27-linux.sh <artifact-path> <build-channel-digest> <root-dir>" >&2
  exit 2
fi
artifact_path="$1"
build_channel_digest="$2"
root_dir="$3"

if [[ "$(id -u)" -eq 0 ]]; then
  echo "vp-s27-linux.sh: refusing to run as root: the evidence is for an unprivileged product" >&2
  exit 2
fi
if [[ ! -f "${artifact_path}" ]]; then
  echo "vp-s27-linux.sh: artifact not found: ${artifact_path}" >&2
  exit 2
fi
if [[ ! "${build_channel_digest}" =~ ^[0-9a-f]{64}$ ]]; then
  echo "vp-s27-linux.sh: build-channel digest is not 64 hex digits: '${build_channel_digest}'" >&2
  exit 2
fi
if [[ "${root_dir}" != /* || ! -d "${root_dir}" ]]; then
  echo "vp-s27-linux.sh: root is not an absolute path to a directory: ${root_dir}" >&2
  exit 2
fi
# Canonical, so the scenario compares the paths the product canonicalizes.
root_dir="$(cd "${root_dir}" && pwd -P)"
if [[ "${root_dir}" == "/" ]]; then
  echo "vp-s27-linux.sh: root must not be the filesystem root" >&2
  exit 2
fi
if [[ "${XDG_DATA_HOME:-}" != "${root_dir}/data" ]]; then
  echo "vp-s27-linux.sh: XDG_DATA_HOME must be ${root_dir}/data, so the product data directory lies under the root and outside the workspace" >&2
  exit 2
fi
device_node_mode="${VP001_S27_DEVICE_NODE:-auto}"
if [[ "${device_node_mode}" != "auto" && "${device_node_mode}" != "skip" ]]; then
  echo "vp-s27-linux.sh: VP001_S27_DEVICE_NODE must be auto or skip: '${device_node_mode}'" >&2
  exit 2
fi

# The EXIT trap removes `ws` and `outside` under the root, so the script only
# runs when neither exists yet: whatever it removes, it created. The product's
# own data directory is the caller's and is never removed here, so a leftover
# one is refused instead (its journal and asset roots would be read as this
# run's).
workspace_dir="${root_dir}/ws"
outside_dir="${root_dir}/outside"
for path in "${workspace_dir}" "${outside_dir}"; do
  if [[ -e "${path}" || -L "${path}" ]]; then
    echo "vp-s27-linux.sh: root already holds $(basename "${path}"); refusing to reuse or remove it: ${root_dir}" >&2
    exit 2
  fi
done
if [[ -e "${XDG_DATA_HOME}/dev.omnifrons.app" || -L "${XDG_DATA_HOME}/dev.omnifrons.app" ]]; then
  echo "vp-s27-linux.sh: the data directory already holds the product's: ${XDG_DATA_HOME}/dev.omnifrons.app" >&2
  exit 2
fi

# "The product is closed": no process carries the product's name. Read from
# /proc by exact process name (never a pattern over command lines).
product_comm="${VP001_S27_PRODUCT_COMM:-omnifrons-shell}"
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
  echo "vp-s27-linux.sh: a ${product_comm} process is already running; the external writes need the product closed" >&2
  exit 2
fi

# Wall-clock bounds, same rationale as vp-s3-linux.sh: a wedge fails here.
SCENARIO_TIMEOUT="${VP001_SCENARIO_TIMEOUT:-1200s}"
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
  # `scratch_root` is the `mktemp -d` result above; `workspace_dir` and
  # `outside_dir` are paths under a checked absolute directory that is not
  # `/`, never an unchecked caller value.
  rm -rf "${scratch_root}"
  rm -rf "${workspace_dir}" "${outside_dir}"
  return 0
}
trap cleanup EXIT

outbox_dir="${workspace_dir}/.omnifrons/outbox"

write_pdf() {
  printf '%%PDF-1.7\n%% omnifrons vp-s27: %s\n' "$2" > "$1"
}

setup_workspace() {
  mkdir -p "${workspace_dir}/.omnifrons" "${outbox_dir}" "${outside_dir}" || return 1
  printf '%s\n' '{"schema":1,"outbox":".omnifrons/outbox","assetRootId":"main"}' > "${workspace_dir}/.omnifrons/asset-policy.json" || return 1
}
if ! setup_workspace; then
  echo "gate=workspace-setup-failed"
  exit 1
fi

# The plain entries and the two executables: a failure here is fatal, the
# scenario would have nothing to read.
write_plain_entries() {
  local number
  printf '#!/bin/sh\necho omnifrons vp-s27 executable stand-in\n' > "${outbox_dir}/tool.sh" || return 1
  chmod 755 "${outbox_dir}/tool.sh" || return 1
  # An executable by its magic bytes alone: no executable extension.
  printf '\177ELFomnifrons vp-s27 elf stand-in\n' > "${outbox_dir}/payload.bin" || return 1
  write_pdf "${outbox_dir}/swap-entry.pdf" swap-original || return 1
  write_pdf "${outbox_dir}/dest-entry.pdf" destination-entry || return 1
  for number in $(seq -w 1 34); do
    write_pdf "${outbox_dir}/cap-${number}.pdf" "cap-entry-${number}" || return 1
  done
}
if ! write_plain_entries; then
  echo "gate=external-writes-failed"
  exit 1
fi

# One `gate=planted` line per non-regular or linked leg: `status=ok` when the
# entry exists with the kind the row names, `status=skipped` with a reason
# when it could not be made. A skipped leg is unobservable, never a pass.
plant_fifo() {
  if mkfifo "${outbox_dir}/pipe-entry.pdf" 2>/dev/null && [[ -p "${outbox_dir}/pipe-entry.pdf" ]]; then
    echo "gate=planted leg=fifo status=ok"
  else
    echo "gate=planted leg=fifo status=skipped reason=mkfifo-failed"
  fi
}
plant_socket() {
  if ! command -v python3 >/dev/null 2>&1; then
    echo "gate=planted leg=socket status=skipped reason=python3-missing"
    return 0
  fi
  # A relative name from inside the outbox: the 108-byte limit of a socket
  # path then never depends on how deep the root is. The socket file outlives
  # the process that bound it.
  if (cd "${outbox_dir}" && python3 -c 'import socket; socket.socket(socket.AF_UNIX).bind("socket-entry.pdf")') 2>/dev/null && [[ -S "${outbox_dir}/socket-entry.pdf" ]]; then
    echo "gate=planted leg=socket status=ok"
  else
    echo "gate=planted leg=socket status=skipped reason=socket-bind-failed"
  fi
}
plant_device() {
  if [[ "${device_node_mode}" == "skip" ]]; then
    echo "gate=planted leg=device status=skipped reason=device-node-skipped-by-caller"
    return 0
  fi
  if ! command -v sudo >/dev/null 2>&1 || ! sudo -n true 2>/dev/null; then
    echo "gate=planted leg=device status=skipped reason=no-passwordless-sudo"
    return 0
  fi
  # The null device's numbers: harmless to open, and never read by the product
  # (a refused entry is never digested). Owned by the running user at once.
  if sudo -n mknod "${outbox_dir}/device-entry.pdf" c 1 3 2>/dev/null \
    && sudo -n chown -h "$(id -u):$(id -g)" "${outbox_dir}/device-entry.pdf" 2>/dev/null \
    && [[ -c "${outbox_dir}/device-entry.pdf" ]]; then
    echo "gate=planted leg=device status=ok privileged=mknod-and-chown-only"
  else
    rm -f "${outbox_dir}/device-entry.pdf" 2>/dev/null || true
    echo "gate=planted leg=device status=skipped reason=mknod-failed"
  fi
}
plant_hard_link() {
  write_pdf "${outside_dir}/hard-target.pdf" hard-link-target-outside-the-project || return 1
  if ln "${outside_dir}/hard-target.pdf" "${outbox_dir}/linked-entry.pdf" 2>/dev/null \
    && [[ "$(stat -c %h "${outbox_dir}/linked-entry.pdf")" == "2" ]]; then
    echo "gate=planted leg=hard-link status=ok"
  else
    rm -f "${outbox_dir}/linked-entry.pdf" 2>/dev/null || true
    echo "gate=planted leg=hard-link status=skipped reason=link-failed"
  fi
}
plant_fifo
plant_socket
plant_device
plant_hard_link || echo "gate=planted leg=hard-link status=skipped reason=target-write-failed"

product_closed="0"
if product_running; then
  echo "gate=external-writes product_running=true"
else
  product_closed="1"
  echo "gate=external-writes product_running=false"
fi

mkdir -p "$(dirname "${bookmarks_file}")"
if [[ -L "${bookmarks_file}" ]]; then
  echo "gate=bookmark-seed-skipped reason=symlink"
elif [[ -f "${bookmarks_file}" ]]; then
  bookmarks_backup_candidate="$(mktemp "${bookmarks_file}.vp-s27-backup.XXXXXX")"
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
VP001_S27_OUTSIDE_DIR="${outside_dir}" \
VP001_S27_BOOKMARKS_FILE="${bookmarks_file}" \
VP001_S27_BOOKMARKS_SEEDED="${bookmarks_seeded}" \
VP001_S27_PRODUCT_CLOSED="${product_closed}" \
  timeout --kill-after=10s "${SCENARIO_TIMEOUT}" \
  node "${procedures_dir}/vp-s27-scenario.mjs" "${webdriver_base_url}" "${artifact_path}" "${workspace_dir}" \
  || status=$?

if [[ "${status}" -ne 0 ]]; then
  map_leg_status scenario "${status}" || exit $?
fi

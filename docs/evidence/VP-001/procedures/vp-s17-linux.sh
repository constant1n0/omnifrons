#!/usr/bin/env bash
#
# VP-S17 procedure driver (desktop-stack-verification-plan.md, catalog row
# VP-S17: "Handoff interruption on each OS"). AV1/AV2 are reused from
# vp-s6-linux.sh --mode=feasibility-check, as in vp-s16-linux.sh. It then
# builds the fixture the interruptions need, inside this job and nowhere
# else:
#   - a bare repository (the remote), a sender clone with an upstream branch,
#     and a receiver clone of it;
#   - an ssh:// remote URL on both clones, reached through
#     vp-s17-standin.sh set as each clone's repo-level core.sshCommand (the
#     product allows only https/ssh remotes, no file remotes, and strips
#     GIT_SSH/GIT_SSH_COMMAND). The stand-in runs git-upload-pack and
#     git-receive-pack locally, logs what it did, and hangs before or after a
#     service while a marker file exists, so the scenario can kill the app
#     mid-step.
# It then hands the packaged artifact and the fixture to vp-s17-scenario.mjs,
# which drives the GUI and prints observations only; derive_handoff_interruption
# (tools/evidence-validator) is the only place a result is decided.
#
# The GTK3 places-sidebar bookmark the folder chooser's bookmark-jump strategy
# needs (vp-s6-xdotool.mjs) is seeded and restored as in vp-s16-linux.sh; the
# scenario rewrites it before each pick (two clones are picked, one at a time)
# through VP001_S17_BOOKMARKS_FILE, set only when the seed happened. A window
# manager must already be running on the target X display (the workflow step
# wraps this script in with-openbox.sh).
#
# Usage: vp-s17-linux.sh <artifact-path> <build-channel-digest> [<fake-engram-path>]
# The optional fake Engram (omnifrons-test-fakes' fake-engram, never a real
# `engram`) enables the import phase: with it and ENGRAM_DATA_DIR in the
# environment (the app must inherit that variable, so the workflow step sets
# it) the driver also builds a memory repository one commit behind its bare
# remote and hands the scenario VP001_S17_MEMORY_REPO, VP001_S17_MEMORY_REMOTE
# and VP001_S17_FAKE_ENGRAM. Without it the import phase prints
# `import_phase_skipped` and stays unobserved.
# Env: VP001_WEBDRIVER_BASE_URL (default: http://127.0.0.1:4444),
# VP001_AV_TIMEOUT (default: 120s), VP001_SCENARIO_TIMEOUT (default: 3000s)
# Exit: 0, 1, or 2 (a usage error, including a non-64-hex digest). Each
# `timeout`-wrapped leg's status is mapped through leg-status.sh's
# `map_leg_status`, for leg=av-feasibility-check/scenario. A scenario that
# observes any state still exits 0: only the AV gate, a wedge and usage
# errors are fatal here. A fixture that cannot be built is
# gate=fixture-setup-failed, exit 1.

set -euo pipefail

if [[ $# -ne 2 && $# -ne 3 ]]; then
  echo "usage: vp-s17-linux.sh <artifact-path> <build-channel-digest> [<fake-engram-path>]" >&2
  exit 2
fi
artifact_path="$1"
build_channel_digest="$2"
fake_engram_path="${3:-}"

if [[ ! -f "${artifact_path}" ]]; then
  echo "vp-s17-linux.sh: artifact not found: ${artifact_path}" >&2
  exit 2
fi
if [[ ! "${build_channel_digest}" =~ ^[0-9a-f]{64}$ ]]; then
  echo "vp-s17-linux.sh: build-channel digest is not 64 hex digits: '${build_channel_digest}'" >&2
  exit 2
fi

if [[ -n "${fake_engram_path}" && ! -x "${fake_engram_path}" ]]; then
  echo "vp-s17-linux.sh: fake engram not found or not executable: ${fake_engram_path}" >&2
  exit 2
fi

# Wall-clock bounds. The scenario launches the app eleven times and waits on
# real pushes, so its bound is longer than the single-session scenarios'.
SCENARIO_TIMEOUT="${VP001_SCENARIO_TIMEOUT:-3000s}"
AV_TIMEOUT="${VP001_AV_TIMEOUT:-120s}"

webdriver_base_url="${VP001_WEBDRIVER_BASE_URL:-http://127.0.0.1:4444}"
procedures_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=SCRIPTDIR/leg-status.sh
source "${procedures_dir}/leg-status.sh"

standin="${procedures_dir}/vp-s17-standin.sh"
if [[ ! -x "${standin}" ]]; then
  echo "vp-s17-linux.sh: stand-in transport not found or not executable: ${standin}" >&2
  exit 2
fi

status=0
timeout --kill-after=10s "${AV_TIMEOUT}" \
  "${procedures_dir}/vp-s6-linux.sh" --mode=feasibility-check "${artifact_path}" "${build_channel_digest}" \
  || status=$?
if [[ "${status}" -ne 0 ]]; then
  map_leg_status av-feasibility-check "${status}" || exit $?
fi

# The EXIT trap removes the scratch fixture and restores (or removes) the
# bookmark seeded below.
scratch_root="$(mktemp -d)"
bookmarks_file="${HOME}/.config/gtk-3.0/bookmarks"
bookmarks_backup=""
bookmarks_seeded="0"
cleanup() {
  # Only the mktemp directory this script made (its basename is `tmp.*`).
  if [[ -n "${scratch_root}" && -d "${scratch_root}" && "$(basename "${scratch_root}")" == tmp.* ]]; then
    rm -rf "${scratch_root}"
  fi
  if [[ -n "${bookmarks_backup}" ]]; then
    mv -f "${bookmarks_backup}" "${bookmarks_file}"
  elif [[ "${bookmarks_seeded}" == "1" ]]; then
    rm -f "${bookmarks_file}"
  fi
}
trap cleanup EXIT

scratch_root="$(cd "${scratch_root}" && pwd -P)"
marks_dir="${scratch_root}/marks"
bare_dir="${scratch_root}/remote.git"
sender_dir="${scratch_root}/sender"
receiver_dir="${scratch_root}/receiver"
ssh_url="ssh://example.invalid${bare_dir}"
mkdir -p "${marks_dir}"

# Fixture setup. `-c core.hooksPath=/dev/null` keeps a caller's global hooks
# out of the setup commits; no environment is exported, so the app launched
# later by tauri-driver sees none of it.
fixture_git() {
  git -c core.hooksPath=/dev/null -c init.defaultBranch=main "$@"
}
setup_fixture() {
  fixture_git init -q "${sender_dir}" || return 1
  git -C "${sender_dir}" config user.name "vp-s17" || return 1
  git -C "${sender_dir}" config user.email "vp-s17@example.invalid" || return 1
  git -C "${sender_dir}" config commit.gpgsign false || return 1
  printf 'a\n' > "${sender_dir}/a.txt" || return 1
  printf 'old\n' > "${sender_dir}/old.txt" || return 1
  printf '*.log\n' > "${sender_dir}/.gitignore" || return 1
  # 600 small tracked files the prepare phase rewrites to widen the window of
  # its candidate build (vp-s17-scenario.mjs writes them back to this content).
  mkdir -p "${sender_dir}/bulk" || return 1
  local n
  for n in $(seq 0 599); do
    printf 'bulk file %s\n' "${n}" > "${sender_dir}/bulk/$(printf 'f%03d' "${n}").txt" || return 1
  done
  git -C "${sender_dir}" add -A || return 1
  fixture_git -C "${sender_dir}" commit -q -m "base" || return 1
  fixture_git clone -q --bare "${sender_dir}" "${bare_dir}" || return 1
  fixture_git clone -q "${bare_dir}" "${receiver_dir}" || return 1
  for clone in "${sender_dir}" "${receiver_dir}"; do
    if git -C "${clone}" remote | grep -qx origin; then
      git -C "${clone}" remote set-url origin "${ssh_url}" || return 1
    else
      git -C "${clone}" remote add origin "${ssh_url}" || return 1
    fi
    git -C "${clone}" config core.sshCommand "${standin} ${marks_dir}" || return 1
    git -C "${clone}" config ssh.variant simple || return 1
    git -C "${clone}" config user.name "vp-s17" || return 1
    git -C "${clone}" config user.email "vp-s17@example.invalid" || return 1
    git -C "${clone}" config commit.gpgsign false || return 1
  done
  fixture_git -C "${sender_dir}" fetch -q origin || return 1
  git -C "${sender_dir}" branch -q --set-upstream-to=origin/main main || return 1
  # Start the scenario from an empty stand-in log: the setup fetch is not part of any phase.
  : > "${marks_dir}/standin.log" || return 1
  rm -f "${marks_dir}"/standin-*.pid || return 1
}
if ! setup_fixture; then
  echo "gate=fixture-setup-failed"
  exit 1
fi
echo "gate=fixture-prepared remote_url=${ssh_url}"

# The memory repository for the import phase: a local clone one commit behind
# its bare remote (another device pushed a manifest), so a receive fetches and
# fast-forwards before Engram's import runs. A plain local-path remote, as the
# product's own memory tests use; the stand-in is for the handoff remote only.
setup_memory_fixture() {
  local remote="${scratch_root}/memory-remote.git"
  local repo="${scratch_root}/memory"
  local other="${scratch_root}/memory-other"
  fixture_git init -q --bare -b main "${remote}" || return 1
  fixture_git init -q -b main "${repo}" || return 1
  for dir in "${repo}"; do
    git -C "${dir}" config user.name "vp-s17" || return 1
    git -C "${dir}" config user.email "vp-s17@example.invalid" || return 1
    git -C "${dir}" config commit.gpgsign false || return 1
  done
  printf 'memory\n' > "${repo}/README.md" || return 1
  git -C "${repo}" add -A || return 1
  fixture_git -C "${repo}" commit -q -m "initial" || return 1
  git -C "${repo}" remote add origin "${remote}" || return 1
  fixture_git -C "${repo}" push -q -u origin main || return 1
  fixture_git clone -q "${remote}" "${other}" || return 1
  git -C "${other}" config user.name "vp-s17-other" || return 1
  git -C "${other}" config user.email "vp-s17-other@example.invalid" || return 1
  git -C "${other}" config commit.gpgsign false || return 1
  mkdir -p "${other}/.engram" || return 1
  printf '{"version":1,"chunks":[{"id":"e5f6a7b8"}]}\n' > "${other}/.engram/manifest.json" || return 1
  git -C "${other}" add -A || return 1
  fixture_git -C "${other}" commit -q -m "another device" || return 1
  fixture_git -C "${other}" push -q origin main || return 1
  mkdir -p "${ENGRAM_DATA_DIR}/fake" || return 1
  rm -f "${ENGRAM_DATA_DIR}/fake/mode" "${ENGRAM_DATA_DIR}/fake/calls.jsonl" "${ENGRAM_DATA_DIR}/fake/imported" || return 1
  export VP001_S17_MEMORY_REPO="${repo}"
  export VP001_S17_MEMORY_REMOTE="${remote}"
  export VP001_S17_FAKE_ENGRAM="${fake_engram_path}"
}
if [[ -n "${fake_engram_path}" && -n "${ENGRAM_DATA_DIR:-}" ]]; then
  if setup_memory_fixture; then
    echo "gate=memory-fixture-prepared"
  else
    echo "gate=memory-fixture-setup-failed"
    exit 1
  fi
else
  echo "gate=memory-fixture-skipped reason=fake-engram-or-data-dir-missing"
fi

# `bookmarks_backup` is assigned only once `cp -p` has succeeded -- never
# from the bare `mktemp` result -- so a failed backup can never leave the
# EXIT trap restoring an empty or partial file over the caller's real one.
mkdir -p "$(dirname "${bookmarks_file}")"
if [[ -L "${bookmarks_file}" ]]; then
  echo "gate=bookmark-seed-skipped reason=symlink"
elif [[ -f "${bookmarks_file}" ]]; then
  bookmarks_backup_candidate="$(mktemp "${bookmarks_file}.vp-s17-backup.XXXXXX")"
  if cp -p "${bookmarks_file}" "${bookmarks_backup_candidate}"; then
    bookmarks_backup="${bookmarks_backup_candidate}"
    printf 'file://%s\n' "${sender_dir}" > "${bookmarks_file}"
    bookmarks_seeded="1"
  else
    rm -f "${bookmarks_backup_candidate}"
    echo "gate=bookmark-seed-skipped reason=backup-failed"
  fi
else
  printf 'file://%s\n' "${sender_dir}" > "${bookmarks_file}"
  bookmarks_seeded="1"
fi

echo "gate=workspace-prepared"

status=0
if [[ "${bookmarks_seeded}" == "1" ]]; then
  export VP001_S17_BOOKMARKS_FILE="${bookmarks_file}"
fi
timeout --kill-after=10s "${SCENARIO_TIMEOUT}" \
  node "${procedures_dir}/vp-s17-scenario.mjs" "${webdriver_base_url}" "${artifact_path}" \
  "${sender_dir}" "${receiver_dir}" "${bare_dir}" "${marks_dir}" \
  || status=$?

if [[ "${status}" -ne 0 ]]; then
  map_leg_status scenario "${status}" || exit $?
fi

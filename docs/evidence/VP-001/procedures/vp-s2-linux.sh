#!/usr/bin/env bash
#
# VP-S2 procedure driver (desktop-stack-verification-plan.md, catalog row
# VP-S2: "Sanitizer and CSP-delivery binding on the pinned stack": "Run the
# Markdown corpus through the shipped sanitizer; record the library
# id/version and delivery path"). AV1/AV2 are reused from vp-s6-linux.sh
# --mode=feasibility-check, before anything else, as in vp-s26-linux.sh.
#
# It then records the library from the Cargo.lock of the checkout this
# script sits in (the head the AppImage was built from in the same job),
# prepares one workspace, `<root>/ws`, and hands the packaged artifact, the
# fixture (tools/vp-outbox-agent) and that workspace to vp-s2-scenario.mjs,
# which drives the GUI and prints observations only;
# derive_markdown_sanitizer (tools/evidence-validator) is the only place a
# result is decided.
#
# The workspace holds:
# - `.omnifrons/asset-policy.json` (schema 1, the default outbox, asset root
#   `main`): a launch needs a loadable outbox declaration;
# - `vp-outbox-agent.mode` naming `s2-corpus`: the fixture's argv is empty;
# - `vp-s2-corpus.json`, a byte copy of this directory's corpus, the one
#   source of truth the fixture emits and the scenario judges against.
#
# The root must be outside every Git repository: this script refuses a root
# with a `.git` entry in it or in any directory above it. The GTK3
# places-sidebar bookmark the chooser's bookmark-jump strategy needs is
# seeded and restored as vp-s26-linux.sh does it. A window manager must
# already be running on the target X display (the workflow step wraps this
# script in with-openbox.sh).
#
# No printed line carries an absolute path or a file URI: errors name what
# is wrong, not where, and everything the procedure prints after the
# argument count is checked -- this script's own lines, the AV gate's, the
# scenario's, a tool's error or a crash's stack trace -- goes through one
# filter that replaces each absolute path and file URI with `<path>` (a web
# address such as `http://127.0.0.1:4444` is not a path and stays). The
# filter lives here rather than in the shared modules the scenario uses.
#
# Usage: vp-s2-linux.sh <artifact-path> <build-channel-digest> <fixture-path> <root-dir>
# Env: VP001_WEBDRIVER_BASE_URL (default: http://127.0.0.1:4444),
# VP001_AV_TIMEOUT (default: 120s), VP001_SCENARIO_TIMEOUT (default: 600s)
# Exit: 0, 1, or 2 (a usage error: a missing artifact, a non-64-hex digest, a
# fixture that is not an executable file, a root that is not an absolute
# directory, is `/`, sits inside a Git repository or already holds `ws`).
# Each `timeout`-wrapped leg's status is mapped through leg-status.sh's
# `map_leg_status`, for leg=av-feasibility-check/scenario. A scenario that
# observes `uncertain` or `fail` still exits 0: only the AV gate, a wedge
# and usage errors are fatal here.

set -euo pipefail

if [[ $# -ne 4 ]]; then
  echo "usage: vp-s2-linux.sh <artifact-path> <build-channel-digest> <fixture-path> <root-dir>" >&2
  exit 2
fi

# The path filter every later line goes through (see above), kept beside
# this script in vp-s2-redact.sed. It ignores TERM and INT so a signal to the
# whole process group never loses a line still on its way out. Without the
# filter file nothing runs: no line could be printed safely. The filter runs
# with LC_ALL=C.UTF-8, so it reads characters (a non-breaking space among
# them), not bytes.
redact_file="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/vp-s2-redact.sed"
if [[ ! -f "${redact_file}" ]]; then
  echo "vp-s2-linux.sh: the path filter is missing beside this script" >&2
  exit 2
fi
exec > >(trap '' TERM INT; LC_ALL=C.UTF-8 exec sed -u -E -f "${redact_file}")
exec 2> >(trap '' TERM INT; LC_ALL=C.UTF-8 exec sed -u -E -f "${redact_file}" >&2)

artifact_path="$1"
build_channel_digest="$2"
fixture_path="$3"
root_dir="$4"

if [[ ! -f "${artifact_path}" ]]; then
  echo "vp-s2-linux.sh: artifact not found" >&2
  exit 2
fi
if [[ ! "${build_channel_digest}" =~ ^[0-9a-f]{64}$ ]]; then
  echo "vp-s2-linux.sh: build-channel digest is not 64 hex digits" >&2
  exit 2
fi
if [[ ! -f "${fixture_path}" || ! -x "${fixture_path}" ]]; then
  echo "vp-s2-linux.sh: fixture not found or not executable" >&2
  exit 2
fi
if [[ "${root_dir}" != /* || ! -d "${root_dir}" ]]; then
  echo "vp-s2-linux.sh: root is not an absolute path to a directory" >&2
  exit 2
fi
# Canonical, so the scenario compares the path the product canonicalizes.
root_dir="$(cd "${root_dir}" && pwd -P)"
if [[ "${root_dir}" == "/" ]]; then
  echo "vp-s2-linux.sh: root must not be the filesystem root" >&2
  exit 2
fi
# Outside every repository: a `.git` entry (a directory, a worktree's file
# or a link) in the root or any directory above it refuses the run.
ancestor="${root_dir}"
while :; do
  if [[ -e "${ancestor}/.git" || -L "${ancestor}/.git" ]]; then
    echo "vp-s2-linux.sh: root is inside a Git repository; use a directory outside every repository" >&2
    exit 2
  fi
  [[ "${ancestor}" == "/" ]] && break
  ancestor="$(dirname "${ancestor}")"
done
workspace_dir="${root_dir}/ws"
# The EXIT trap removes the workspace, so the script only runs when it does
# not exist yet: whatever it removes, it created.
if [[ -e "${workspace_dir}" || -L "${workspace_dir}" ]]; then
  echo "vp-s2-linux.sh: root already holds ws; refusing to reuse or remove it" >&2
  exit 2
fi

SCENARIO_TIMEOUT="${VP001_SCENARIO_TIMEOUT:-600s}"
AV_TIMEOUT="${VP001_AV_TIMEOUT:-120s}"
webdriver_base_url="${VP001_WEBDRIVER_BASE_URL:-http://127.0.0.1:4444}"
procedures_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_dir="$(cd "${procedures_dir}/../../../.." && pwd)"
corpus_file="${procedures_dir}/vp-s2-corpus.json"
# shellcheck source=SCRIPTDIR/leg-status.sh
source "${procedures_dir}/leg-status.sh"

if [[ ! -f "${corpus_file}" ]]; then
  echo "vp-s2-linux.sh: the corpus is missing beside this script" >&2
  exit 2
fi

status=0
timeout --kill-after=10s "${AV_TIMEOUT}" \
  "${procedures_dir}/vp-s6-linux.sh" --mode=feasibility-check "${artifact_path}" "${build_channel_digest}" \
  || status=$?
if [[ "${status}" -ne 0 ]]; then
  map_leg_status av-feasibility-check "${status}" || exit $?
fi

# -- The library, from the head's lock file: names and versions only. --
library="pulldown-cmark"
lock_file="${repo_dir}/Cargo.lock"
library_versions=""
library_dependents=""
html_generator="unread"
if [[ -r "${lock_file}" ]]; then
  # One `[[package]]` stanza at a time: its name, its version, and the
  # names in its dependencies array.
  read_lock() {
    awk -v want="$1" -v mode="$2" '
      function flush() {
        if (mode == "versions" && name == want) print version
        if (mode == "dependents" && deps ~ ("\"" want "( [^\"]*)?\"")) print name
      }
      /^\[\[package\]\]/ { flush(); name = ""; version = ""; deps = ""; in_deps = 0; next }
      /^name = / { name = $3; gsub(/"/, "", name); next }
      /^version = / { version = $3; gsub(/"/, "", version); next }
      /^dependencies = \[/ { in_deps = 1; next }
      in_deps && /^\]/ { in_deps = 0; next }
      in_deps { deps = deps $0; next }
      END { flush() }
    ' "${lock_file}"
  }
  library_versions="$(read_lock "${library}" versions | tr '\n' ' ' | sed 's/ *$//')"
  library_dependents="$(read_lock "${library}" dependents | sort -u | tr '\n' ',' | sed 's/,$//')"
  # The library's HTML generator lives in its `html` feature, which pulls in
  # this package: its absence from the lock means the generator is not built.
  if grep -q '^name = "pulldown-cmark-escape"$' "${lock_file}"; then
    html_generator="present"
  else
    html_generator="absent"
  fi
fi
lock_head="$(git -C "${repo_dir}" rev-parse HEAD 2>/dev/null || echo unread)"
renderer_markdown="unread"
if [[ -r "${repo_dir}/renderer/package.json" ]]; then
  renderer_markdown="$(grep -oE '"(marked|markdown-it|remark[a-z-]*|micromark[a-z-]*|react-markdown|showdown|commonmark|dompurify|sanitize-html|rehype[a-z-]*)"' "${repo_dir}/renderer/package.json" | tr -d '"' | sort -u | tr '\n' ',' | sed 's/,$//' || true)"
  renderer_markdown="${renderer_markdown:-none}"
fi
echo "observation=library value=${library}"
echo "observation=library_versions value=$(echo "${library_versions:-unread}" | tr ' ' ',')"
echo "observation=library_dependents value=${library_dependents:-unread}"
echo "observation=library_html_generator_package value=${html_generator}"
echo "observation=lock_head value=${lock_head}"
echo "observation=renderer_markdown_packages value=${renderer_markdown}"
echo "observation=corpus_file_sha256 value=$(sha256sum "${corpus_file}" | cut -d' ' -f1)"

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
    echo "vp-s2-linux.sh: ws appeared while the gate ran; refusing to reuse or remove it" >&2
  else
    echo "vp-s2-linux.sh: could not create ws: ${mkdir_error}" >&2
  fi
  exit 2
fi
workspace_created="1"
mkdir "${workspace_dir}/.omnifrons"
printf '%s\n' '{"schema":1,"outbox":".omnifrons/outbox","assetRootId":"main"}' > "${workspace_dir}/.omnifrons/asset-policy.json"
printf '%s\n' 's2-corpus' > "${workspace_dir}/vp-outbox-agent.mode"
cp "${corpus_file}" "${workspace_dir}/vp-s2-corpus.json"

# `bookmarks_backup` is assigned only once `cp -p` has succeeded, so a
# failed backup never leaves the EXIT trap restoring a partial file.
mkdir -p "$(dirname "${bookmarks_file}")"
if [[ -L "${bookmarks_file}" ]]; then
  echo "gate=bookmark-seed-skipped reason=symlink"
elif [[ -f "${bookmarks_file}" ]]; then
  bookmarks_backup_candidate="$(mktemp "${bookmarks_file}.vp-s2-backup.XXXXXX")"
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
VP001_S2_LIBRARY_VERSIONS="${library_versions}" \
VP001_S2_BOOKMARKS_FILE="${bookmarks_file}" \
VP001_S2_BOOKMARKS_SEEDED="${bookmarks_seeded}" \
  timeout --kill-after=10s "${SCENARIO_TIMEOUT}" \
  node "${procedures_dir}/vp-s2-scenario.mjs" "${webdriver_base_url}" "${artifact_path}" "${fixture_path}" "${workspace_dir}" \
  || status=$?

if [[ "${status}" -ne 0 ]]; then
  map_leg_status scenario "${status}" || exit $?
fi

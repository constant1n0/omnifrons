#!/bin/sh
#
# VP-S17 stand-in SSH transport, set as a clone's repo-level core.sshCommand
# (the product allows only https/ssh remotes, so a local bare repository is
# reached through an ssh:// URL whose "ssh" is this script). Git calls it as
#   <this script> <marks-dir> [options] <host> "git-receive-pack '<path>'"
# (<marks-dir> is the one word vp-s17-linux.sh appends to core.sshCommand).
# It runs the named service locally, so the stand-in is only as faithful as
# a local repository is; it adds no behavior of its own beyond the marker
# files below and the log.
#
# Markers (files in <marks-dir>, created and removed by the scenario):
#   hang-before-<service>   log, then hang BEFORE the service runs: the
#                           remote is untouched when the app is killed.
#   hang-after-<service>    run the service to completion, log, then hang:
#                           the remote is updated but the answer never ends.
# <service> is receive-pack (a push or a ref delete) or upload-pack (a fetch
# or an ls-remote). A hang is `exec sleep`, so the process keeps this script's
# pid and the scenario can find it from standin-<pid>.pid and end it.
#
# Log: <marks-dir>/standin.log, one line per event:
#   <epoch-ms> pid=<pid> service=<service> event=<start|hang-before|done rc=<n>|hang-after>

marks="$1"
shift
for last_arg in "$@"; do :; done
case "${last_arg}" in
  git-receive-pack*) service=receive-pack ;;
  git-upload-pack*) service=upload-pack ;;
  *)
    echo "vp-s17-standin: refused: not a git service request" >&2
    exit 126
    ;;
esac

log() {
  printf '%s pid=%s service=%s event=%s\n' "$(date +%s%3N)" "$$" "${service}" "$1" >> "${marks}/standin.log"
}

echo "$$" > "${marks}/standin-$$.pid"
log start

if [ -e "${marks}/hang-before-${service}" ]; then
  log hang-before
  exec sleep 600
fi

sh -c "git ${last_arg#git-}"
rc=$?
log "done rc=${rc}"

if [ -e "${marks}/hang-after-${service}" ]; then
  log hang-after
  exec sleep 600
fi
rm -f "${marks}/standin-$$.pid"
exit "${rc}"

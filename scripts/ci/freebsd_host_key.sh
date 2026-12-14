#!/usr/bin/env bash
# vmactions sets UserKnownHostsFile=/dev/null on each connection. Pin the
# first key of this job's loopback guest across ssh, scp and rsync instead.
set -euo pipefail

if (( $# == 0 )); then
  : "${RUNNER_TEMP:?requires an isolated GitHub runner}"
  umask 077
  mkdir -p "$HOME/.ssh"
  cat >> "$HOME/.ssh/config" <<EOF
Host freebsd
  KnownHostsCommand /bin/bash "$RUNNER_TEMP/freebsd_host_key.sh" %I %H %t %K
Host *
EOF
  exit 0
fi

# ORDER precedes key exchange. Only HOSTNAME and ADDRESS carry the key.
[[ $1 != ORDER ]] || exit 0
[[ $2 =~ ^\[127\.0\.0\.1\]:[0-9]+$ ]] || exit 1
entry="$2 $3 $4"
known="${0%/*}/freebsd_known_host"
if [[ ! -f $known ]]; then
  (set -C; printf '%s\n' "$entry" > "$known")
fi
if [[ $(<"$known") != "$entry" ]]; then
  echo 'FreeBSD guest host key changed during the job' >&2
  exit 1
fi
cat "$known"

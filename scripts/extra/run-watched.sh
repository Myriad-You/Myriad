#!/usr/bin/env bash
# Runs a command in a session of its own, for at most a number of minutes.
# Past them it prints every process with its group, age and command line (the
# test binary still running names the hung test's crate; libtest's own
# "has been running for over 60 seconds" lines name the test), then ends the
# whole session, so that nothing left behind holds the step's output open.
#
#   scripts/extra/run-watched.sh <minutes> <command> [args...]
set -u

if [ "$#" -lt 2 ]; then
  echo "usage: $0 <minutes> <command> [args...]" >&2
  exit 2
fi
limit=$(( $1 * 60 ))
shift

# Session ids are read with `ps -o sid`, which procps has and macOS's ps does
# not: without it nothing here can be checked, so it refuses to run.
session_of() {
  ps -o sid= -p "$1" 2>/dev/null | tr -d ' \n'
}
case "$(session_of "$$")" in
  '' | *[!0-9]*)
    echo "::error::this ps cannot show session ids (ps -o sid, as on macOS); not watching '$*'" >&2
    exit 2
    ;;
esac

# setsid runs the command in place (exec, no fork) when it is not a process
# group leader. With job control off, a job started in the background is put
# in this shell's group, never its own, so setsid never forks here: the
# command's pid is its session's and its group's, and signalling that group
# reaches it and all it starts.
set +m
setsid "$@" &
pid=$!
# Cancelled (the step's or job's own limit, a cancel): the session is told too.
trap 'kill -TERM -- "-$pid" 2>/dev/null' TERM INT

# Until setsid has run in the started process, it is still in this shell's
# session. It is waited for as long as a loaded machine could take to start
# a process (a minute), and no longer than it takes: a healthy start passes
# as soon as setsid has run.
sid=""
for _ in $(seq 1 600); do
  sid=$(session_of "$pid")
  [ -z "$sid" ] || [ "$sid" = "$pid" ] && break
  sleep 0.1
done
if [ -n "$sid" ] && [ "$sid" != "$pid" ]; then
  echo "::error::'$*' (pid $pid) is not its session's leader (session $sid); ending it, not watching it" >&2
  kill -TERM "$pid" 2>/dev/null
  sleep 5
  kill -KILL "$pid" 2>/dev/null
  wait "$pid" 2>/dev/null
  exit 2
fi

waited=0
while kill -0 "$pid" 2>/dev/null; do
  if [ "$waited" -ge "$limit" ]; then
    echo "::error::'$*' ran past $(( limit / 60 )) minutes; processes:"
    ps -eo pid,pgid,etime,cmd --forest
    kill -TERM -- "-$pid" 2>/dev/null
    sleep 30
    kill -KILL -- "-$pid" 2>/dev/null
    wait "$pid" 2>/dev/null
    exit 124
  fi
  sleep 5
  waited=$(( waited + 5 ))
done
wait "$pid"

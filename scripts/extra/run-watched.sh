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

# Not a group leader when started in the background of a script, so setsid
# runs the command itself: its pid is its session's and its group's.
setsid "$@" &
pid=$!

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

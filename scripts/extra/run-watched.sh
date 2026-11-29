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

# This relies on setsid running the command in place (exec, no fork): it
# does so when it is not a process group leader, which a job started in the
# background of a non-interactive shell (job control off) never is, as on
# GitHub's Ubuntu runners. Its pid is then its session's and its group's;
# anything else is refused below rather than watched wrongly.
setsid "$@" &
pid=$!
# Cancelled (the step's or job's own limit, a cancel): the session is told too.
trap 'kill -TERM -- "-$pid" 2>/dev/null' TERM INT

sid=""
for _ in 1 2 3 4 5 6 7 8 9 10; do
  sid=$(ps -o sid= -p "$pid" 2>/dev/null | tr -d ' ')
  [ -n "$sid" ] && break
  sleep 0.1
done
if [ -n "$sid" ] && [ "$sid" != "$pid" ]; then
  echo "::error::'$*' (pid $pid) is not its session's leader (session $sid): setsid forked; not watching it" >&2
  kill -TERM "$pid" 2>/dev/null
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

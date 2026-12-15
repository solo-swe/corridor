#!/bin/sh
# Runs the test sshd (tests/sshd/Dockerfile) as the container's first process, and stops it while
# $FOLDER/sshd.stop exists, ending every session as `docker stop` does: tests/ssh.rs makes and removes that file
# (CORRIDOR_TEST_SSHD_STOP), since the client has no `docker`. Only sshd's own processes are killed: the container
# shares the client's process IDs.
set -u

flag=$FOLDER/sshd.stop
while :; do
    if [ ! -e "$flag" ]; then
        /usr/sbin/sshd -D -e &
        pid=$!
        while [ ! -e "$flag" ] && kill -0 "$pid" 2>/dev/null; do
            sleep 0.1
        done
        # The listener and each session's process, found by name: the image has no `pkill`.
        for process in /proc/[0-9]*; do
            if [ "$(cat "$process/comm" 2>/dev/null)" = sshd ]; then
                kill -KILL "${process#/proc/}" 2>/dev/null
            fi
        done
        wait "$pid"
    fi
    sleep 0.1
done

#!/bin/sh
# Makes the run's shared folder afresh, as root, before the servers start: the test sshd's host key and the client's
# key, authorized on both servers, the banner of the sshd's `approver` account, and the sshd's user's home. As
# tests/sshd/start.sh does for CI.
set -eu

folder=/corridor-sshd
find "$folder" -mindepth 1 -delete
mkdir -p "$folder/home" "$folder/keys"
ssh-keygen -q -t ed25519 -N '' -C corridor-test-host -f "$folder/keys/host_ed25519"
ssh-keygen -q -t ed25519 -N '' -C corridor-test -f "$folder/keys/client_ed25519"
cp "$folder/keys/client_ed25519.pub" "$folder/keys/authorized_keys"
printf '%s\n' '# Tailscale SSH requires an additional check.' \
    '# To authenticate, visit: https://login.example.com/a/approve-test' > "$folder/keys/banner"
chown -R tester:tester "$folder"
chmod 700 "$folder/keys"

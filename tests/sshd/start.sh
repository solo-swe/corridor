#!/bin/sh
# Starts the test sshd (the design's §10) for `tests/ssh.rs` and the scenarios over `SystemSsh`: OpenSSH's server in a
# container named `corridor-sshd`, on 127.0.0.1:2222, sharing this machine's network and process IDs, and `<folder>`
# at the same path. Its user is this one, with its home at `<folder>/home`, so a scenario's remote home is a folder on
# both sides, and the test binaries in `<target>` (mounted read-only) run on either.
#
# For CI's SSH job, or a throwaway Linux machine with Docker: it adds the hosts `corridor-test`, `corridor-test-new`,
# `corridor-test-password` and `corridor-test-approval` to ~/.ssh/config and the server's key to ~/.ssh/known_hosts. Then run the tests with
# CORRIDOR_TEST_SSH=<folder>.
#
#   tests/sshd/start.sh <folder> <target>
#
# With CORRIDOR_SSHD_VOLUME set, the container mounts that Docker volume at `<folder>` instead of the folder itself
# (when the tests themselves run in a container on that volume).
set -eu

folder=$1
target=$2
here=$(dirname "$0")

mkdir -p "$folder/home" "$folder/keys" "$HOME/.ssh"
chmod 700 "$folder/keys" "$HOME/.ssh"
rm -f "$folder/keys/host_ed25519" "$folder/keys/client_ed25519"
ssh-keygen -q -t ed25519 -N '' -C corridor-test-host -f "$folder/keys/host_ed25519"
ssh-keygen -q -t ed25519 -N '' -C corridor-test -f "$folder/keys/client_ed25519"
cp "$folder/keys/client_ed25519.pub" "$folder/keys/authorized_keys"
# The `approver` account's banner, worded as Tailscale's check mode's.
printf '%s\n' '# Tailscale SSH requires an additional check.' \
    '# To authenticate, visit: https://login.example.com/a/approve-test' > "$folder/keys/banner"

cat >> "$HOME/.ssh/config" <<EOF
Host corridor-test corridor-test-new corridor-test-password corridor-test-approval
    HostName 127.0.0.1
    Port 2222
    IdentityFile $folder/keys/client_ed25519
    IdentitiesOnly yes
Host corridor-test corridor-test-new
    User $(id -un)
Host corridor-test-new
    HostKeyAlias corridor-test-new
Host corridor-test-password
    User pat
Host corridor-test-approval
    User approver
EOF
echo "[127.0.0.1]:2222 $(cut -d ' ' -f 1,2 "$folder/keys/host_ed25519.pub")" >> "$HOME/.ssh/known_hosts"

docker build --quiet \
    --build-arg USER_NAME="$(id -un)" \
    --build-arg USER_ID="$(id -u)" \
    --build-arg FOLDER="$folder" \
    --tag corridor-sshd "$here"

set -- --volume "${CORRIDOR_SSHD_VOLUME:-$folder}:$folder"
case "$target" in
"$folder"/*) ;;
*) set -- "$@" --volume "$target:$target:ro" ;;
esac
docker rm --force corridor-sshd >/dev/null 2>&1 || true
docker run --detach --name corridor-sshd --network host --pid host "$@" corridor-sshd

for _ in $(seq 30); do
    if ssh -o BatchMode=yes -o ConnectTimeout=2 corridor-test true; then
        echo "the test sshd is up"
        exit 0
    fi
    sleep 1
done
docker logs corridor-sshd
echo "the test sshd didn't come up" >&2
exit 1

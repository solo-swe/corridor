# The test sshd (the design's §10): OpenSSH's server on Ubuntu 24.04, the CI runner's own release, so the test
# binaries built on the runner run in it. The base image is pinned by digest, and on amd64 its packages by a dated
# snapshot of Ubuntu's archive. `start.sh` builds and starts it; see there for the accounts and the keys.
FROM ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391

# Ubuntu's snapshots cover its main archive, amd64's (CI's); another architecture, from its ports archive, takes the
# current packages. The snapshots are served over HTTPS only, so the CA certificates come first, from the current
# archive (apt checks the archive's signatures either way).
RUN if [ "$(dpkg --print-architecture)" = amd64 ]; then snapshot='--snapshot 20261201T000000Z'; else snapshot=; fi \
    && apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && apt-get update $snapshot \
    && apt-get install $snapshot -y --no-install-recommends openssh-server \
    && rm -rf /var/lib/apt/lists/* \
    && mkdir -p /run/sshd

# The test user, with the runner user's name and ID so that the files on each side are the other's too, and its home
# in the shared folder (under the world-writable `/tmp`, hence no `StrictModes` below); `pat`, an account that takes
# only a password, which no test knows; and `approver`, the test user again (same ID and home) behind a login that
# stands in for Tailscale's check mode: a banner with a URL, and its commands held 2 s before they run.
ARG USER_NAME
ARG USER_ID
ARG FOLDER
RUN userdel --remove ubuntu 2>/dev/null; \
    useradd --no-create-home --home-dir "$FOLDER/home" --uid "$USER_ID" --shell /bin/sh "$USER_NAME" \
    && usermod --password '*' "$USER_NAME" \
    && useradd --non-unique --no-create-home --home-dir "$FOLDER/home" --uid "$USER_ID" --shell /bin/sh approver \
    && usermod --password '*' approver \
    && useradd --create-home --shell /bin/sh pat \
    && echo "pat:$(head -c 24 /dev/urandom | base64)" | chpasswd

RUN printf '%s\n' \
    'Port 2222' \
    'ListenAddress 127.0.0.1' \
    "HostKey $FOLDER/keys/host_ed25519" \
    "AuthorizedKeysFile $FOLDER/keys/authorized_keys" \
    'UsePAM no' \
    'StrictModes no' \
    'PermitRootLogin no' \
    'KbdInteractiveAuthentication no' \
    'PasswordAuthentication no' \
    'AuthenticationMethods publickey' \
    'Match User pat' \
    '    PasswordAuthentication yes' \
    '    AuthenticationMethods password' \
    'Match User approver' \
    "    Banner $FOLDER/keys/banner" \
    '    ForceCommand sleep 2; eval "$SSH_ORIGINAL_COMMAND"' \
    > /etc/ssh/sshd_config

CMD ["/usr/sbin/sshd", "-D", "-e"]

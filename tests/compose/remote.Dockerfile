# The acceptance run's remote (README.md here): a Linux server with OpenSSH's sshd on port 22, which the client
# reaches over a network of its own. The example apps' remote sides run on it, copied from the client's build. Its
# test user may do anything as root (regenerate the host keys, restart sshd, slow its link), and also logs in with a
# password, for chat-direct's first connection. `pat` takes only a password, which no test knows. Pinned as
# tests/sshd/Dockerfile is.
FROM ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391

RUN if [ "$(dpkg --print-architecture)" = amd64 ]; then snapshot='--snapshot 20261201T000000Z'; else snapshot=; fi \
    && apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && apt-get update $snapshot \
    && apt-get install $snapshot -y --no-install-recommends \
        fish iproute2 netcat-openbsd openssh-server procps python3 sudo \
    && rm -rf /var/lib/apt/lists/* \
    && mkdir -p /run/sshd

ARG USER_ID
RUN userdel --remove ubuntu 2>/dev/null; \
    useradd --create-home --uid "$USER_ID" --shell /bin/bash tester \
    && echo 'tester:tester-password' | chpasswd \
    && echo 'tester ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/tester \
    && useradd --create-home --shell /bin/sh pat \
    && echo "pat:$(head -c 24 /dev/urandom | base64)" | chpasswd

# The client's key, from the run's shared folder (mounted read-only), is authorized beside the user's own file.
RUN printf '%s\n' \
    'Port 22' \
    'UsePAM no' \
    'StrictModes no' \
    'PermitRootLogin no' \
    'KbdInteractiveAuthentication no' \
    'PasswordAuthentication yes' \
    'AuthorizedKeysFile .ssh/authorized_keys /corridor-sshd/keys/authorized_keys' \
    'Subsystem sftp /usr/lib/openssh/sftp-server' \
    'Match User pat' \
    '    AuthenticationMethods password' \
    > /etc/ssh/sshd_config

# New host keys on every start; sshd is the container's first process, so `kill -HUP 1` restarts it with keys made
# since.
CMD ["sh", "-c", "rm -f /etc/ssh/ssh_host_* && ssh-keygen -A && exec /usr/sbin/sshd -D -e"]

# The acceptance run's client (README.md here): the toolchain that builds corridor and runs its tests, the system's
# `ssh`, and `iptables` to cut its own link to the remote. Ubuntu 24.04, as the test sshd's, so the test binaries it
# builds run there too. The base image is pinned by digest, and on amd64 its packages by a dated snapshot of Ubuntu's
# archive, as in tests/sshd/Dockerfile.
FROM ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391

RUN if [ "$(dpkg --print-architecture)" = amd64 ]; then snapshot='--snapshot 20261201T000000Z'; else snapshot=; fi \
    && apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && apt-get update $snapshot \
    && apt-get install $snapshot -y --no-install-recommends \
        build-essential curl iproute2 iptables netcat-openbsd openssh-client procps sudo \
    && rm -rf /var/lib/apt/lists/*

# The test user, with the ID of the user who runs the test, so the report it writes is theirs. It may change the
# firewall and nothing else as root. The cache folders exist in the image, so the volumes mounted on them are its.
ARG USER_ID
RUN userdel --remove ubuntu 2>/dev/null; \
    useradd --create-home --uid "$USER_ID" --shell /bin/bash tester \
    && echo 'tester ALL=(root) NOPASSWD: /usr/sbin/iptables' > /etc/sudoers.d/tester \
    && mkdir -p /corridor-target /corridor-sshd \
    && chown tester:tester /corridor-target /corridor-sshd

USER tester
WORKDIR /home/tester

# The toolchain rust-toolchain.toml pins, which run.sh passes in.
ARG RUST_TOOLCHAIN
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
        | sh -s -- -y --no-modify-path --profile minimal --default-toolchain "$RUST_TOOLCHAIN" \
    && mkdir -p /home/tester/.cargo/registry
ENV PATH=/home/tester/.cargo/bin:$PATH

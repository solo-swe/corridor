#!/bin/sh
# The acceptance run (README.md here), as `cargo make acceptance` starts it: builds the containers, brings them up,
# runs inside.sh in the client, and takes them down again, even when a step fails. The report is written to
# target/acceptance/<UTC time>/report.md, and target/acceptance/latest names the last one. Needs Docker with Compose,
# and nothing else on this machine: its own ~/.ssh is never read or written.
#
# The environment of inside.sh passes through: CORRIDOR_ACCEPTANCE_ROUNDS, CORRIDOR_ACCEPTANCE_STRESS and
# CORRIDOR_ACCEPTANCE_PARTS.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
repository=$(cd "$here/../.." && pwd)
started=$(date -u +%Y-%m-%dT%H:%M:%SZ)
stamp=$(date -u +%Y%m%dT%H%M%SZ)
report=$repository/target/acceptance/$stamp
mkdir -p "$report"

CORRIDOR_USER_ID=$(id -u)
CORRIDOR_RUST_TOOLCHAIN=$(grep '^channel' "$repository/rust-toolchain.toml" | cut -d '"' -f 2)
CORRIDOR_REPOSITORY=$repository
CORRIDOR_REPORT=$report
export CORRIDOR_USER_ID CORRIDOR_RUST_TOOLCHAIN CORRIDOR_REPOSITORY CORRIDOR_REPORT

commit=$(git -C "$repository" rev-parse --short HEAD 2>/dev/null || echo unknown)
if [ -n "$(git -C "$repository" status --porcelain --untracked-files=no 2>/dev/null)" ]; then
    commit="$commit, with changes not committed"
fi

compose() {
    docker compose --file "$here/compose.yaml" "$@"
}
trap 'compose down --remove-orphans --timeout 1 > /dev/null 2>&1 || true' EXIT INT TERM

compose build --quiet
compose up --detach --force-recreate --quiet-pull
status=0
compose exec -T \
    -e CORRIDOR_COMMIT="$commit" \
    -e CORRIDOR_STARTED="$started" \
    -e CORRIDOR_ACCEPTANCE_ROUNDS="${CORRIDOR_ACCEPTANCE_ROUNDS:-3}" \
    -e CORRIDOR_ACCEPTANCE_STRESS="${CORRIDOR_ACCEPTANCE_STRESS:-20}" \
    -e CORRIDOR_ACCEPTANCE_PARTS="${CORRIDOR_ACCEPTANCE_PARTS:-1 2}" \
    client bash /compose/inside.sh || status=$?

ln -sfn "$stamp" "$repository/target/acceptance/latest"
echo "the report: target/acceptance/$stamp/report.md"
exit "$status"

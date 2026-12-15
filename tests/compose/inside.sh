#!/bin/bash
# Runs in the acceptance run's client (compose.yaml), as its test user: sets up `ssh` for the two servers, builds
# corridor, runs part 1 (the real-SSH suites) and part 2 (the acceptance scenarios), each test on its own and timed,
# then writes the report (report.sh). Exits 0 only when every run passed.
#
# CORRIDOR_ACCEPTANCE_ROUNDS (3) is how many times part 1 runs, CORRIDOR_ACCEPTANCE_STRESS (20) how many times its
# install tests run in all, where a missing bridge is found; CORRIDOR_ACCEPTANCE_PARTS ("1 2") which parts run.
set -u

rounds=${CORRIDOR_ACCEPTANCE_ROUNDS:-3}
stress=${CORRIDOR_ACCEPTANCE_STRESS:-20}
parts=${CORRIDOR_ACCEPTANCE_PARTS:-1 2}
report=/report
logs=$report/logs
results=$report/results.tsv
folder=/corridor-sshd
user=$(id -un)
remote=$user@remote

# The tests of part 1 whose every run installs the bridge on a fresh home, so starts with a bridge that is missing.
installs=(
    "scenario happy::a_missing_bridge_installed_from_the_embedded_build"
    "ssh the_bridge_is_installed_over_ssh"
    "ssh direct::the_bridge_is_installed"
)

mkdir -p "$logs"
: > "$results"
echo "rounds=$rounds stress=$stress parts=$parts" > "$report/settings.txt"

# `ssh` to both servers: the test sshd's hosts, as tests/sshd/start.sh writes them for CI, and the remote, its key
# known as a user who accepted it would have it.
mkdir -p ~/.ssh
chmod 700 ~/.ssh
cat > ~/.ssh/config <<EOF
Host corridor-test corridor-test-new corridor-test-password corridor-test-approval
    HostName 127.0.0.1
    Port 2222
    IdentityFile $folder/keys/client_ed25519
    IdentitiesOnly yes
Host corridor-test corridor-test-new
    User $user
Host corridor-test-new
    HostKeyAlias corridor-test-new
Host corridor-test-password
    User pat
Host corridor-test-approval
    User approver
Host remote
    IdentityFile $folder/keys/client_ed25519
    IdentitiesOnly yes
EOF
echo "[127.0.0.1]:2222 $(cut -d ' ' -f 1,2 "$folder/keys/host_ed25519.pub")" > ~/.ssh/known_hosts

up() {
    for _ in $(seq 60); do
        if "$@" >/dev/null 2>&1; then
            return 0
        fi
        sleep 1
    done
    return 1
}
if ! up ssh -o BatchMode=yes -o ConnectTimeout=2 corridor-test true; then
    echo "the test sshd didn't come up" >&2
    exit 1
fi
if ! up ssh-keyscan -t ed25519 remote; then
    echo "the remote didn't come up" >&2
    exit 1
fi
ssh-keyscan -t ed25519 remote 2>/dev/null >> ~/.ssh/known_hosts

# What ran, for the report's header.
{
    echo "corridor $(grep -m 1 '^version' /work/Cargo.toml | cut -d '"' -f 2)"
    rustc -V
    echo "client: $(. /etc/os-release && echo "$PRETTY_NAME"), $(ssh -V 2>&1)"
    # shellcheck disable=SC2016 # expanded on the remote
    echo "remote: $(ssh -o BatchMode=yes remote '. /etc/os-release && printf "%s, %s" "$PRETTY_NAME" "$(ssh -V 2>&1)"')"
} > "$report/versions.txt"

cd /work || exit 1
echo "building corridor, its tests and examples"
if ! { cargo build --locked --features direct-ssh -p corridor --tests --examples \
    && cargo build --locked -p corridor-example-chat-library; } > "$logs/build.log" 2>&1; then
    printf 'build\tthe build\t1\tfail\t0\tlogs/build.log\n' >> "$results"
    bash /compose/report.sh
    exit 1
fi
declare -A binary
while read -r path; do
    case $(basename "$path") in
    ssh-*) binary[ssh]=$path ;;
    scenarios-*) binary[scenario]=$path ;;
    acceptance-*) binary[acceptance]=$path ;;
    esac
done < <(cargo test --locked --features direct-ssh -p corridor --no-run --message-format=json \
    --test ssh --test scenarios --test acceptance 2>/dev/null | grep -o '"executable":"[^"]*"' | cut -d '"' -f 4)

# One line of results.tsv: the part, the test, the round, pass or fail, its time in ms, and its log.
record() {
    printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$4" "$5" "${6#"$report"/}" >> "$results"
}

log_of() {
    echo "$logs/$1-${2//[^A-Za-z0-9_.-]/-}-$3.log"
}

# Runs the libtest test `$3` of the binary `$2` alone, as round `$4` of part `$1`, with the environment after it.
run_test() {
    local part=$1 bin=$2 name=$3 round=$4 log began ms status
    shift 4
    log=$(log_of "$part" "$name" "$round")
    began=$(date +%s%N)
    env "$@" "$bin" --exact "$name" --nocapture --test-threads=1 > "$log" 2>&1
    ms=$((($(date +%s%N) - began) / 1000000))
    if grep -q '^test result: ok. 1 passed' "$log"; then status=pass; else status=fail; fi
    record "$part" "$name" "$round" "$status" "$ms" "$log"
}

# Runs the scenario `$2` over every transport, as round `$3`: a line of results for each transport.
run_scenario() {
    local name=$1 round=$2 log line label status time found=no
    log=$(log_of 1 "$name" "$round")
    "${binary[scenario]}" "$name" > "$log" 2>&1
    while IFS= read -r line; do
        case $line in
        "scenario "*" ... "*)
            label=${line#scenario }
            label=${label%% ... *}
            case $line in *" ... ok ("*) status=pass ;; *) status=fail ;; esac
            time=${line##*(}
            time=${time%s)}
            record 1 "$label" "$round" "$status" "$((${time%.*} * 1000 + 10#${time#*.} * 10))" "$log"
            found=yes
            ;;
        esac
    done < "$log"
    if [ "$found" = no ]; then
        record 1 "$name" "$round" fail 0 "$log"
    fi
}

ssh_tests=$("${binary[ssh]}" --list --format terse 2>/dev/null | sed -n 's/: test$//p')
acceptance_tests=$("${binary[acceptance]}" --list --format terse 2>/dev/null | sed -n 's/: test$//p')
scenarios=$(grep -oE '^        [a-z_]+::[a-z0-9_]+,$' tests/scenarios.rs | tr -d ' ,')

case " $parts " in *" 1 "*)
    for round in $(seq "$rounds"); do
        echo "part 1, round $round of $rounds"
        for name in $ssh_tests; do
            run_test 1 "${binary[ssh]}" "$name" "$round"
        done
        for name in $scenarios; do
            run_scenario "$name" "$round"
        done
    done
    for round in $(seq $((rounds + 1)) "$stress"); do
        echo "part 1, the install tests, round $round of $stress"
        for test in "${installs[@]}"; do
            kind=${test%% *}
            name=${test#* }
            if [ "$kind" = scenario ]; then
                run_scenario "$name" "$round"
            else
                run_test 1 "${binary[ssh]}" "$name" "$round"
            fi
        done
    done
    ;;
esac

case " $parts " in *" 2 "*)
    echo "part 2, the acceptance scenarios"
    for name in $acceptance_tests; do
        echo "  $name"
        run_test 2 "${binary[acceptance]}" "$name" 1 \
            CORRIDOR_ACCEPTANCE="$remote" \
            CORRIDOR_ACCEPTANCE_PASSWORD=tester-password \
            CORRIDOR_ACCEPTANCE_BUILT="$CARGO_TARGET_DIR/debug"
    done
    ;;
esac

bash /compose/report.sh
! grep -q "$(printf '\tfail\t')" "$results"

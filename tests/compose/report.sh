#!/bin/bash
# Writes the acceptance run's report, /report/report.md, from what inside.sh recorded: results.tsv (a line per run:
# the part, the test, the round, pass or fail, its time in ms, its log), versions.txt and settings.txt.
set -u

report=/report
results=$report/results.tsv
out=$report/report.md
tab=$'\t'

# ms as seconds, to the hundredth.
seconds() {
    printf '%d.%02d s' $(($1 / 1000)) $(($1 % 1000 / 10))
}

# Text for a table's cell.
cell() {
    local text=${1//|/\\|}
    printf '%s' "$text"
}

# A scenario's test name as its section and title: s2_1_a_fresh_linux_server is "2.1 A fresh linux server".
scenario_title() {
    local rest=${1#s} major minor title
    major=${rest%%_*}
    rest=${rest#*_}
    minor=${rest%%_*}
    title=${rest#*_}
    title=${title//_/ }
    printf '%s.%s %s' "$major" "$minor" "${title^}"
}

declare -A runs passed took notes
order=()
failures=()
while IFS=$tab read -r part name round status ms log; do
    key=$part$tab$name
    if [ -z "${runs[$key]+set}" ]; then
        runs[$key]=0
        passed[$key]=0
        took[$key]=0
        order+=("$key")
    fi
    runs[$key]=$((runs[$key] + 1))
    took[$key]=$((took[$key] + ms))
    if [ "$status" = pass ]; then
        passed[$key]=$((passed[$key] + 1))
    else
        failures+=("$part$tab$name$tab$round$tab$log")
    fi
    if [ "$part" = 2 ] && [ -f "$report/$log" ]; then
        notes[$key]=$(sed -n 's/^NOTE //p' "$report/$log" | paste -sd ';' | sed 's/;/; /g')
    fi
done < "$results"

# The totals of part `$1`: tests, runs, passed, failed, time.
totals() {
    local key tests=0 all=0 ok=0 time=0
    for key in "${order[@]}"; do
        [ "${key%%"$tab"*}" = "$1" ] || continue
        tests=$((tests + 1))
        all=$((all + runs[$key]))
        ok=$((ok + passed[$key]))
        time=$((time + took[$key]))
    done
    printf '%s | %s | %s | %s | %s' "$tests" "$all" "$ok" "$((all - ok))" "$(seconds "$time")"
}

{
    echo "# corridor acceptance run"
    echo
    echo "| | |"
    echo "|---|---|"
    echo "| Date | ${CORRIDOR_STARTED:-unknown} |"
    echo "| Commit | ${CORRIDOR_COMMIT:-unknown} |"
    while IFS= read -r line; do
        case $line in
        corridor\ *) echo "| corridor | ${line#corridor } |" ;;
        rustc\ *) echo "| Toolchain | $line |" ;;
        client:\ *) echo "| Client | $(cell "${line#client: }") |" ;;
        remote:\ *) echo "| Remote | $(cell "${line#remote: }") |" ;;
        esac
    done < "$report/versions.txt"
    echo "| Settings | $(cat "$report/settings.txt") |"
    echo
    if [ "${#failures[@]}" -eq 0 ]; then
        echo "**Result: every run passed.**"
    else
        echo "**Result: ${#failures[@]} runs failed** (see [Failures](#failures))."
    fi
    echo
    echo "## Summary"
    echo
    echo "| Part | Tests | Runs | Passed | Failed | Time |"
    echo "|---|---|---|---|---|---|"
    if grep -q "^build$tab" "$results"; then
        echo "| The build | 1 | 1 | 0 | 1 | |"
    fi
    echo "| 1. The real-SSH suites | $(totals 1) |"
    echo "| 2. The acceptance scenarios | $(totals 2) |"
    echo
    echo "## 1. The real-SSH suites"
    echo
    echo "\`tests/ssh.rs\` and the scenarios (\`tests/scenarios.rs\`, each over every transport: \`local\`, \`direct\`,"
    echo "\`ssh\` and \`direct-sshd\`), each test run on its own. The install tests, which start with a missing bridge,"
    echo "run more often than the rest."
    echo
    echo "| Test | Runs | Passed | Mean time |"
    echo "|---|---|---|---|"
    for key in "${order[@]}"; do
        [ "${key%%"$tab"*}" = 1 ] || continue
        result=${passed[$key]}
        if [ "${passed[$key]}" -ne "${runs[$key]}" ]; then
            result="**${passed[$key]}**"
        fi
        echo "| $(cell "${key#*"$tab"}") | ${runs[$key]} | $result | $(seconds $((took[$key] / runs[$key]))) |"
    done
    echo
    echo "## 2. The acceptance scenarios"
    echo
    echo "The scenarios of [docs/acceptance.md](../../../docs/acceptance.md) that run in containers, by their section."
    echo
    echo "| Scenario | Result | Time | Notes |"
    echo "|---|---|---|---|"
    for key in "${order[@]}"; do
        [ "${key%%"$tab"*}" = 2 ] || continue
        if [ "${passed[$key]}" -eq "${runs[$key]}" ]; then result=pass; else result="**fail**"; fi
        echo "| $(scenario_title "${key#*"$tab"}") | $result | $(seconds "${took[$key]}") | $(cell "${notes[$key]:-}") |"
    done
    echo
    echo "Not run here, as they need what containers don't have: a Mac (2.2, 2.4, 7.3's step 2), a remote that can't"
    echo "reach the release (2.3), the published crate (2.5), the user's own SSH setup (2.6), Tailscale (4), a phone (5),"
    echo "a laptop's Wi-Fi and lid (6.1's step 5, 6.3), a reboot (6.2's step 4), other versions (8.1, 8.2, 9.5), a"
    echo "cellular link (9.2), and the memory of 9.1."
    if [ "${#failures[@]}" -gt 0 ]; then
        echo
        echo "## Failures"
        for failure in "${failures[@]}"; do
            IFS=$tab read -r part name round log <<< "$failure"
            echo
            echo "### $name (part $part, round $round)"
            echo
            echo "The last lines of [its log]($log):"
            echo
            echo '```text'
            tail -n 80 "$report/$log" 2>/dev/null
            echo '```'
        done
    fi
} > "$out"
echo "the report: $out"

#!/bin/bash
set -euo pipefail
umask 077

check_site() {
    cd "$(dirname "$0")/.." || return 1
    export PATH="$PWD/.venv/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
    local log="$HOME/Library/Logs/lobsters-search-check.log"
    mkdir -p "$(dirname "$log")" || return 1

    echo "$(date -u) Starting site check" | tee -a "$log" || return 1
    if python3 -u tests/e2e.py 2>&1 | tee -a "$log"; then
        echo "$(date -u) Site check succeeded" | tee -a "$log"
    else
        echo "$(date -u) Site check failed. See $log" | tee -a "$log" >&2
        return 1
    fi
}

if [[ ${1:-} == --shortcut ]]; then
    # A nonzero exit stops Shortcuts before its If action can read stdout.
    if output=$(check_site 2>&1); then
        echo "OK"
    else
        reason=$(awk 'sub(/^Site check failed: /, "") { print; exit }' <<< "$output")
        printf 'FAIL: %s\n' "${reason:-Lobsters and Hacker News site check failed.}"
    fi
else
    check_site
fi

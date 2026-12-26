#!/bin/bash
set -euo pipefail
umask 077

cd "$(dirname "$0")/.."
export PATH="$PWD/.venv/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
log="$HOME/Library/Logs/lobsters-search-check.log"
mkdir -p "$(dirname "$log")"

echo "$(date -u) Starting site check" | tee -a "$log"
if python3 -u tests/e2e.py 2>&1 | tee -a "$log"; then
    echo "$(date -u) Site check succeeded" | tee -a "$log"
else
    echo "$(date -u) Site check failed. See $log" | tee -a "$log" >&2
    exit 1
fi

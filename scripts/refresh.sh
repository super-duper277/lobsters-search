#!/bin/bash
set -euo pipefail
umask 077

cd "$(dirname "$0")/.."
export PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"
source scripts/github.sh
if [[ ! -r "$GH_CONFIG_DIR/destination" ]]; then
    echo "Run bash scripts/install-macos.sh in Terminal before setting up Shortcuts." >&2
    exit 1
fi
read -r repo account < "$GH_CONFIG_DIR/destination"
if [[ $# -gt 1 || ${1:-$repo} != "$repo" ]]; then
    echo "This refresh is configured for $repo. Rerun setup to change it." >&2
    exit 1
fi
archive="$HOME/lobsters-search-data"
cli=./target/release/lobsters-search
exec > >(tee -a "$HOME/Library/Logs/lobsters-search.log") 2>&1
if command -v lockf >/dev/null; then
    exec 9>"$GH_CONFIG_DIR/refresh.lock"
    lockf -t 0 9 || { echo "Another refresh is running."; exit 1; }
fi

echo "$(date -u) Starting refresh for $repo"
trap 'status=$?; echo "$(date -u) Refresh exited with status $status"' EXIT

"$cli" ingest --data "$archive"
"$cli" index --data "$archive" --output dist/index.bin
test -s dist/index.bin
check_account "$account"

# A failed GitHub request is not evidence that the release is missing.
state=$(gh api --paginate "repos/$repo/releases" --jq '
    .[] | select(.tag_name == "current") |
    if .draft then "draft" elif .immutable then "immutable" else "published" end')
case "$state" in
    "")
        gh release create current dist/index.bin --repo "$repo" \
            --title "Current Lobsters index" --notes "Rolling search index for GitHub Pages."
        ;;
    published)
        gh release upload current dist/index.bin --repo "$repo" --clobber
        ;;
    *)
        echo "Release current is $state. A published, mutable release is required." >&2
        exit 1
        ;;
esac

# Dispatch from the default branch, not the commit the rolling tag first pointed at.
gh workflow run pages.yml --repo "$repo"
echo "Deployment requested: https://github.com/$repo/actions/workflows/pages.yml"

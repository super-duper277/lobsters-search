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
archive_repo="$account/lobsters-search-data"
cli=./target/release/lobsters-search
exec > >(tee -a "$HOME/Library/Logs/lobsters-search.log") 2>&1
if command -v lockf >/dev/null; then
    exec 9>"$GH_CONFIG_DIR/refresh.lock"
    lockf -t 0 9 || { echo "Another refresh is running."; exit 1; }
fi

commit_archive() (
    cd "$archive" || return 1
    if [[ ! -e .git ]]; then
        git init -q -b main || return 1
        git remote add origin "https://github.com/$archive_repo.git" || return 1
    fi

    # Keep the ranked feeds alongside the snapshots, excluding unrelated staged files.
    local snapshots=(':(glob)[0-9][0-9][0-9][0-9]/[0-9][0-9]/[0-9][0-9]/*.json')
    local feed
    for feed in .home-lobsters.json .home-hacker-news.json; do
        if [[ -f "$feed" ]]; then
            snapshots+=("$feed")
        fi
    done
    git add -A -- "${snapshots[@]}" || return 1
    if git diff --cached --quiet -- "${snapshots[@]}"; then
        return 0
    elif [[ $? -ne 1 ]]; then
        return 1
    fi
    git -c user.name="$account" -c user.email="$account@users.noreply.github.com" \
        commit --quiet --only -m "Lobsters archive $(date -u +%Y-%m-%dT%H:%M:%SZ)" -- "${snapshots[@]}"
)

push_archive() (
    cd "$archive" || return 1
    local origin
    origin=$(git remote get-url --push --all origin) || return 1
    origin=${origin%.git}
    if [[ $origin != "https://github.com/$archive_repo" && $origin != "https://$account@github.com/$archive_repo" ]]; then
        echo "Skipping archive push: the push URL for origin must point to $archive_repo over HTTPS." >&2
        return 1
    fi
    if [[ $(gh api "repos/$archive_repo" --jq .private) != true ]]; then
        echo "Could not confirm that $archive_repo is private." >&2
        return 1
    fi

    # Use only this job's verified gh login, not the Mac's default Git credentials.
    GIT_TERMINAL_PROMPT=0 git -c credential.helper= \
        -c 'credential.https://github.com.helper=!gh auth git-credential' push origin HEAD
)

echo "$(date -u) Starting refresh for $repo"
trap 'status=$?; echo "$(date -u) Refresh exited with status $status"' EXIT

"$cli" ingest --data "$archive"
archive_ready=true
if ! commit_archive; then
    archive_ready=false
    echo "Warning: could not commit the raw archive. Continuing with the index." >&2
fi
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

# Publish first. Retry pending commits even when this poll changed no snapshots.
if [[ $archive_ready == true ]] && ! push_archive; then
    echo "Warning: archive push failed. Local commits will be retried next refresh." >&2
fi

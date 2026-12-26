#!/bin/bash
set -euo pipefail
umask 077

repo=${1:-super-duper277/lobsters-search}
account=${2:-${repo%%/*}}
if [[ $# -gt 2 || ! $repo =~ ^[a-zA-Z0-9_.-]+/[a-zA-Z0-9_.-]+$ || ! $account =~ ^[a-zA-Z0-9-]+$ ]]; then
    echo "Usage: bash scripts/install-macos.sh [OWNER/REPO [GITHUB_LOGIN]]" >&2
    exit 1
fi
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
source scripts/github.sh

command -v gh >/dev/null || { echo "Install GitHub CLI (gh) first." >&2; exit 1; }
mkdir -p "$GH_CONFIG_DIR" "$HOME/Library/Logs" "$HOME/lobsters-search-data"
if ! check_account "$account" 2>/dev/null; then
    echo "Open https://github.com/login/device in the browser profile signed in as $account."
    GH_BROWSER=/bin/echo gh auth login --hostname github.com --web --clipboard
    check_account "$account"
fi
gh workflow view pages.yml --repo "$repo" --yaml >/dev/null
if [[ $(gh api "repos/$repo/pages" --jq .build_type) != workflow ]]; then
    echo "Select Settings > Pages > Source > GitHub Actions in $repo first." >&2
    exit 1
fi
cargo build --release --locked --bin lobsters-search --target-dir target
chmod +x scripts/refresh.sh
printf '%s %s\n' "$repo" "$account" > "$GH_CONFIG_DIR/destination"
echo "Ready for $repo as $account. Run this path from Shortcuts:"
echo "$PWD/scripts/refresh.sh"

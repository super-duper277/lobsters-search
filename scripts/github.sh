# Shared by interactive setup and unattended refresh. Never switch the user's default gh account.
unset GH_TOKEN GITHUB_TOKEN GH_REPO GH_DEBUG
export GH_CONFIG_DIR="$HOME/Library/Application Support/lobsters-search/gh"
export GH_HOST=github.com GH_PROMPT_DISABLED=1

check_account() {
    local expected=$1 stored actual
    stored=$(gh auth status --hostname github.com --active --json hosts --jq '
        .hosts["github.com"][]? | select(.state == "success" and .tokenSource == "keyring") | .login') || return 1
    if [[ $stored != "$expected" ]]; then
        echo "Expected a working Keychain login for $expected. Run scripts/install-macos.sh in Terminal." >&2
        return 1
    fi
    actual=$(gh api user --jq .login) || return 1
    if [[ $actual != "$expected" ]]; then
        echo "GitHub authenticated as $actual, not $expected. Refusing to publish." >&2
        return 1
    fi
}

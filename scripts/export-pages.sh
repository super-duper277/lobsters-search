#!/bin/bash
set -euo pipefail

# Only for a separate public Pages checkout. Never copy the archive or index into Git.
site="${1:?Usage: export-pages.sh /path/to/pages-checkout}"
case "$site" in
    /*) ;;
    *) site="$PWD/$site" ;;
esac
cd "$(dirname "$0")/.."
cargo run --locked -p build-web

mkdir -p "$site/dist" "$site/tests" "$site/.github/workflows"
cp dist/index.html dist/worker.js dist/search.js dist/search_bg.wasm "$site/dist/"
cp tests/wasm.mjs "$site/tests/"
cp .github/workflows/pages.yml "$site/.github/workflows/"
echo "Copied the public app and deployment workflow into $site"

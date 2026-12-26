# Lobsters & Hacker News Search

A static, English-language search engine for Lobsters discussions and Hacker News
best stories. A native Rust CLI builds one compressed index. The site loads it once and
searches it in a WebAssembly worker. No query API, database, or scheduled service
is required. Queries live in the URL fragment, not in requests to the host.

## Try it without collecting any data

Use stable Rust via rustup and the normal native C/C++ build tools for your platform
(MSVC Build Tools on Windows, Xcode command line tools on macOS, or a C compiler
on Linux). The web builder uses the workspace's locked wasm-bindgen version, not
a separately installed CLI.
This workspace defaults to one Cargo build job to limit peak memory use. On
machines with ample commit headroom, override it with `-j N` or `CARGO_BUILD_JOBS`.

```sh
rustup target add wasm32-unknown-unknown
cargo run --locked -- index --data tests
cargo run --locked -p build-web
python -m http.server 8000 --bind 127.0.0.1 --directory dist
```

Open http://127.0.0.1:8000/ (use `python3` where appropriate, or any static
HTTP server with Wasm support). Try `golang 1.29`, `blood.example`, `blodo`,
`bytecode`, `demo01`, or `https://news.ycombinator.com/item?id=900000001`.
The five test stories and IDs are fictional; their links are for
testing, not real discussions. Replace the sample index before publishing.

## Collect and index real discussions

Point `--data` at a separate archive checkout. The default `data` directory
is ignored by this project. Run each command once, in order, from the project root:

```sh
cargo run --release --locked -- ingest --data data
cargo run --release --locked -- index --data data
```

1. **Ingest** polls both sites in parallel. Each collector makes one request at
   a time and saves raw JSON under the story's UTC creation date.

   **Lobsters** combines `newest.json` and `hottest.json` and fetches
   `https://lobste.rs/s/<short_id>.json` once per distinct ID per poll. The
   response includes comments. Changed snapshots replace `YYYY/MM/DD/<short_id>.json`.
   Stories that leave both feeds stay in the archive but stop refreshing.

   **Hacker News** reads `https://hacker-news.firebaseio.com/v0/beststories.json`
   and requests `item/<id>.json` only for IDs not already in the archive.
   Keep the `YYYY/MM/DD/hn-<id>.json` filenames: they identify the source and
   let the collector skip known stories without a separate cache. Only live
   stories are saved. The index uses the title, story text, link, time, ID and
   first observed score. The collector never follows comment IDs.

   Missing items (404/410) are skipped. If one collector fails, `ingest` logs
   a warning and lets the refresh script rebuild from both new and previously
   saved stories. If both fail, it exits unsuccessfully before publication.

   Each successful collector also saves its feed order in `.home-lobsters.json`
   or `.home-hacker-news.json` at the archive root. A failed collector leaves
   its previous order intact. No extra network requests are needed.
2. **Index** is offline. It recursively reads non-hidden `.json` files, including
   historical snapshots in the same format, and atomically replaces `dist/index.bin`
   (or `--output PATH`). Empty archives, malformed stories, and duplicate IDs
   within one source fail without replacing a good index. The same article can
   have separate discussions on both sites.

   The homepage takes the first five distinct archived stories from Lobsters
   **hottest** and the first five from Hacker News **best**, then sorts the
   combined selection by creation time, newest first. An archive without a
   site's feed file falls back to that site's five newest stories. The full
   archive stays searchable. Click the lobster or the site name to return home.
3. **Build the site** with `cargo run --locked -p build-web`. This writes the page,
   worker, JavaScript bindings, and Wasm to `dist` without touching `index.bin`.
   Rebuild the site when the code changes, not for each data refresh.

For automation, build once with `cargo build --release --locked` and invoke the
`lobsters-search` executable in the release output directory. Use absolute paths
for `--data` and `--output` when your scheduler has a different working directory.
The CLI does not schedule itself or commit the archive. On macOS, Shortcuts
supplies the schedule and calls one script to refresh and publish.

### Request limits

The Lobsters feeds and story requests share one client. It waits **three
seconds after each response**, including after a skipped story. Two non-overlapping
25-story feeds take 52 requests, or about 2.5 minutes plus network time.
The [published per-IP limits](https://github.com/lobsters/lobsters/blob/main/config/initializers/rack_attack.rb)
are 4/second, 30/minute, 100/10 minutes and 400/hour. The client waits longer
if a single run would exceed either longer window. Don't overlap runs or run
other collectors on the same IP without accounting for their traffic.

The [Hacker News API](https://github.com/HackerNews/API) currently lists no rate
limit. Its separate client waits **one second after each response**, including
the best stories list.

HTTP 429 stops only the affected collector, with no automatic retry. The CLI
reports `Retry-After` and `RateLimit-Reset` when present. Wait for the server's
reset before starting another run.

## macOS Shortcuts and GitHub Pages

The Mac keeps the raw JSON in `$HOME/lobsters-search-data`. The installer creates
that directory if needed. To include earlier history, copy the existing year
directories into it before the first run. The refresh script backs up the raw
files to a separate private repository. The index and site are public even if
the source repository is private. The index includes titles, scores, normalized
links, tags, timestamps and searchable terms, not raw comment bodies or user profiles.

### 1. Prepare the Mac

Push this version, including `.github/workflows/pages.yml`, to the program
repository's default branch first. In Terminal, as the logged-in user (no sudo):

```sh
cd "$HOME/lobsters-search"
git pull --ff-only
xcode-select -p                    # If missing, run xcode-select --install
rustup show                        # Install Rust via https://rustup.rs if missing
brew install gh                    # Or brew upgrade gh for an existing install
```

The setup script below handles GitHub sign-in. You don't need to change the
active account for your other projects. Only setup and app builds need Cargo.

### 2. Choose one destination for both releases and Pages

**If the source is public or your plan supports private-source Pages**, use
`super-duper277/lobsters-search` directly. No separate site repo or local Wasm
toolchain is needed. Actions builds the app and caches it separately from the index.

**To keep the source private on GitHub Free**, create an empty public repository
named `super-duper277/lobsters-search-pages` using the intended GitHub account.
From the private checkout, run the following once, using a new directory and
your normal Git access to that account. The export copies only the prebuilt app,
workflow and Wasm smoke test.

```sh
rustup target add wasm32-unknown-unknown
site="$HOME/lobsters-search-pages"
mkdir "$site"
git -C "$site" init -b main
bash scripts/export-pages.sh "$site"
git -C "$site" add .github/workflows/pages.yml tests/wasm.mjs dist/index.html dist/worker.js dist/search.js dist/search_bg.wasm
git -C "$site" commit -m "Publish static Lobsters search app"
git -C "$site" remote add origin https://super-duper277@github.com/super-duper277/lobsters-search-pages.git
git -C "$site" push -u origin main
```

In the chosen destination, enable Actions and select **Settings > Pages > Build
and deployment > Source > GitHub Actions**. Use a repository that allows mutable
releases. Reserve the tag `current` for this job. No release needs to be created
by hand. Immutable releases cannot replace assets.

### 3. Authorize one GitHub account and build the CLI

From `$HOME/lobsters-search`, run **one** command for the destination you selected:

```sh
# Publish from the source repository (the default):
bash scripts/install-macos.sh super-duper277/lobsters-search super-duper277
# OR separate public site:
bash scripts/install-macos.sh super-duper277/lobsters-search-pages super-duper277
```

The last argument is the exact GitHub login, not the macOS username. It defaults
to the repository owner. The installer requests a one-time device code using
`gh auth login --web --clipboard` if a verified login isn't already available.
It prints and copies the code without launching the default browser. Open
https://github.com/login/device in the browser **profile** signed in to that
account, verify the username and GitHub CLI request, and enter the code there.
Keep Terminal open until setup finishes.

The installer checks the workflow and Pages settings, builds the CLI, and makes
`scripts/refresh.sh` executable. It does **not** start a poll or install a scheduler.
The account must be allowed to manage releases and run workflows. The job uses a
dedicated GitHub CLI config directory under
`~/Library/Application Support/lobsters-search/gh`. It ignores inherited
`GH_TOKEN` and `GITHUB_TOKEN`, requires Keychain-backed authentication, and checks
the account returned by GitHub before uploading. It never runs `gh auth switch`.

Shortcuts doesn't need a browser or a copy of the token. GitHub CLI refreshes
supported OAuth credentials automatically. If you used a personal access token
(PAT) instead, replace it when it expires. If `gh` warns that it fell back to a
plain text file, fix Keychain access before using the automation.

### 4. Prepare the private archive

Use your existing private `lobsters-search-data` checkout at
`$HOME/lobsters-search-data`. Keep its HTTPS `origin` with or without the login,
for example `https://super-duper277@github.com/super-duper277/lobsters-search-data.git`.
The script uses the same GitHub CLI login for the push. A fine-grained PAT needs
**Contents: Read and write** access to the archive as well as the program repo.

For a new archive, create an empty private `lobsters-search-data` repository
under the configured login. The script sets up Git and `origin` only if the
local directory isn't a checkout yet. If the remote has history, clone it first.

After each successful poll, `scripts/refresh.sh` commits changed `YYYY/MM/DD/*.json`
snapshots and feed order files with a UTC timestamp. After requesting deployment,
it pushes to `origin` only if the target is the expected private archive.

Archive failures are logged but don't block publication. Every successful
deployment request retries pending commits, even if the data hasn't changed.
There is no automatic pull or force push.

### 5. Create one Shortcut

Add **Run Shell Script** in macOS Shortcuts, select `/bin/bash`, and enter only:

```sh
/Users/user/lobsters-search/scripts/refresh.sh
```

Run the Shortcut once while signed in and approve any macOS permission prompts.
Set your time-of-day automations to run this same Shortcut at **00:00, 06:00,
12:00 and 18:00**. No Terminal session, browser, arguments, or shell profile are
needed. If you previously installed the old LaunchAgent, disable it first to
avoid double polling:

```sh
launchctl bootout "gui/$(id -u)/local.lobsters-search"
rm "$HOME/Library/LaunchAgents/local.lobsters-search.plist"
```

`scripts/refresh.sh` ingests, then rebuilds `dist/index.bin` from the entire archive.
It creates the `current` release once and replaces just its `index.bin` asset on
later runs. Replacing an asset does not fire a release publication event, so the
script explicitly dispatches **Publish search** on the default branch. The workflow
downloads the asset, loads it with Wasm, and deploys only `dist`. The browser fetches
everything from Pages, without a GitHub token or cross-origin requests.

### 6. Check refresh logs

After checking its configuration, `scripts/refresh.sh` appends output and errors
to `~/Library/Logs/lobsters-search.log`. Start and exit times are in UTC.

```sh
# Summarize recent runs
grep -E 'Starting refresh|Deployment requested|Warning:|Refresh exited|Another refresh' \
  "$HOME/Library/Logs/lobsters-search.log" | tail -n 40

# Read the last 100 lines, including error details
tail -n 100 "$HOME/Library/Logs/lobsters-search.log"

# Follow a run live (Ctrl+C to stop watching)
tail -f "$HOME/Library/Logs/lobsters-search.log"
```

- `Refresh exited with status 0` means the Mac requested deployment. Follow the
  `Deployment requested:` link to check whether **Publish search** succeeded.
- A nonzero exit status means the script failed. Look above the exit line for
  the error.
- `Warning:` can appear even on success. One site may have failed to refresh,
  or the archive commit or push may have failed. Check the message for details.
- `Another refresh is running.` means the script skipped an overlapping run.

If a scheduled run is missing, check the automation in Shortcuts. A Shortcut
that never starts or a script that exits before logging begins leaves no entry.

### 7. Check the published site

`tests/e2e.py` opens the [Hacker News best page](https://news.ycombinator.com/best)
and [Lobsters front page](https://lobste.rs/) in headless Chrome. For each
site it searches the [published app](https://super-duper277.github.io/lobsters-search/)
via `#q=<first story ID>` and checks that the source filter hides and restores
the exact discussion link. It returns home via the icon and title, verifies
that the filter resets to **Both sites**, and checks five distinct stories per site, newest
first, with at least one story from **each** site's current first page.
It does not read the private archive, use the feed APIs, or need GitHub credentials.

This is a strict freshness check: even a healthy deployment can fail if a new
story reaches first place after the poll. Compare the logged ID with the last
refresh time and the **Publish search** workflow before diagnosing an outage.

#### macOS Shortcut alerts

After deploying the new index and web app, make sure the Mac has **Google Chrome**
and **Python 3.9 or newer**. Set up Playwright once in Terminal:

```sh
cd "$HOME/lobsters-search"
python3 -m venv .venv
.venv/bin/python -m pip install -r tests/requirements.txt
/bin/bash scripts/check-site.sh
```

In a separate Shortcut, add **Run Shell Script** with:

```sh
/bin/bash "$HOME/lobsters-search/scripts/check-site.sh" --shortcut
```

Shortcuts automatically makes the script's standard output available as
**Shell Script Result**. No **Set Variable** action is needed.

1. Add **If** immediately after **Run Shell Script**. Choose **Shell Script Result**
   **contains** `FAIL`. If **contains** is missing, set the variable's type to **Text**.
2. Inside **If**, add **Show Notification** and optionally **Speak Text**. Use
   **Shell Script Result** as the text for both. Leave **Otherwise** empty.

With `--shortcut`, the script prints just `OK` or `FAIL: <reason>` and exits
successfully in both cases so the **If** action runs. Without the flag it prints
the full check and exits nonzero on failure.

For the schedule above, run the check at **01:00, 07:00, 13:00 and 19:00**.
It runs once per invocation and does not wait an hour itself.

Both modes append full diagnostics to the same log:

```sh
tail -n 80 "$HOME/Library/Logs/lobsters-search-check.log"
```

#### Daily GitHub Actions check

[Check published search](.github/workflows/check-site.yml) runs the same test
independently of the Mac, ingestion and deployment. Once on the default branch,
it is scheduled daily at **21:00 Seattle time** (`America/Los_Angeles`, including
daylight saving time). GitHub may delay the start when runners are busy.

To run it manually, select **Actions > Check published search > Run workflow**.
The workflow runs the Python test directly, so a failed check fails the job
and its diagnostics appear in the Actions log. It never republishes the site.

### 8. Troubleshoot and maintain

Check **Settings > Pages** for the live URL.
If both collectors fail or indexing fails, nothing is uploaded. GitHub CLI's `--clobber` removes
the old asset before uploading its replacement; a failed upload can leave the
release without an asset, but the previously deployed site stays live. Fix the
error and rerun the job. If only deployment failed, rerun **Publish search**
in Actions without polling again.

After changing code, pull on the Mac and rerun the installer. For a separate
public repo, rerun the export and commit and push the updated public files
**before** reinstalling, especially when the index format changes. The homepage
uses index format 4 and requires the matching Wasm module. Run the refresh
Shortcut once after reinstalling. Existing story JSON needs no migration.

To stop scheduled refreshes, disable the Shortcuts automations. This leaves
the local archive and previously deployed site untouched.

## Matching

The index maps a sorted finite-state dictionary to per-discussion posting lists.
The builder keeps the strongest field per word and discussion, using the latest
matching comment for comment-only hits. Deleted and moderated comments are skipped.

- Choose **Both sites** (default), **Lobsters**, or **Hacker News** above the
  results. The selection also filters the homepage. Shared searches keep the
  filter, e.g. `#q=blood&source=hacker_news`. Click the logo or site title to
  reset the query, source, and sort order.
- Enter a full story ID such as `uxh33q` or `51039205` to find it on either
  site. If both sites have the same ID, both discussions appear by default.
  A discussion URL restricts lookup to its own site, e.g. `https://lobste.rs/s/uxh33q`
  (with or without the title slug) or `https://news.ycombinator.com/item?id=51039205`.
- Paste an article link for normalized exact matches first, then parent or child paths,
  then the same host and related subdomains. Scheme, `www.`, trailing slashes,
  fragments, tracking parameters, and query parameter order are ignored.
  Other query parameters are retained.
- Words match titles, URL components, story text, and Lobsters tags and comments. Use
  `YYYY-MM-DD` for a UTC story or comment date. Alphabetic terms of four or more
  letters support prefixes. Unknown words of 4-24 letters also allow a single
  edit or transposition. Short names and version numbers stay exact.
- Best match weights fields, word rarity, and query coverage. A fresh match gets
  up to 3.5 times its base score; the bonus halves every three days. Comment hits
  use the matching comment's time. **Newest first** sorts by story creation time.
  Points show the last refresh for Lobsters and the first observation for
  Hacker News. They don't affect ranking. Stories without scores omit the
  points label. Each result names its source and opens that site's discussion,
  not the external article. Comment counts appear only for Lobsters.

The whole index must fit in the browser. The current format caps the decompressed
payload at 256 MiB. For a large archive, point the indexer at a smaller date subtree.
Rebuild both index and Wasm when the binary format changes.

## Development

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --lib --target wasm32-unknown-unknown -- -D warnings
cargo test --locked --workspace
```

CI runs the native checks on Windows, macOS, and Linux, and uses Node to exercise
the generated Wasm on Linux. Node is not required for collection, indexing, or
building the static site locally.

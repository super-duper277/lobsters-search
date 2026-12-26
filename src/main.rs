use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use lobsters_search::build::{Builder, Story, valid_id};
use serde::Deserialize;
use tempfile::NamedTempFile;
use ureq::{Agent, Body, http::Response};
use walkdir::WalkDir;

const REQUEST_GAP: Duration = Duration::from_secs(3);

#[derive(Parser)]
#[command(
    version,
    about = "Archive Lobsters discussions and build a static search index"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Refresh stories from the newest and hottest feeds once, including comments.
    Ingest {
        #[arg(long, default_value = "data")]
        data: PathBuf,
        /// Identifying user agent agreed with the site operator.
        #[arg(long, default_value = concat!("lobsters-search/", env!("CARGO_PKG_VERSION")))]
        user_agent: String,
    },
    /// Rebuild the index entirely offline, without modifying the archive.
    Index {
        #[arg(long, default_value = "data")]
        data: PathBuf,
        /// Destination file (default: dist/index.bin).
        #[arg(long)]
        output: Option<PathBuf>,
    },
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Ingest { data, user_agent } => {
            let total = ingest(&data, client(user_agent)).context("refreshing Lobsters")?;
            println!("Refreshed {total} discussions in {}", data.display());
        }
        Command::Index { data, output } => {
            let path = output.unwrap_or_else(|| Path::new("dist").join("index.bin"));
            let (count, size) = index(&data, &path)?;
            println!(
                "Indexed {count} discussions in {} ({size} bytes)",
                path.display()
            );
        }
    }
    Ok(())
}

fn client(user_agent: String) -> impl FnMut(&str) -> Result<Vec<u8>> {
    let agent: Agent = Agent::config_builder()
        .user_agent(user_agent)
        .https_only(true)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into();
    paced_client(
        move |path| {
            agent
                .get(format!("https://lobste.rs/{path}"))
                .header("Accept", "application/json")
                .call()
        },
        thread::sleep,
    )
}

fn request_delay(sent: &[Instant], now: Instant) -> Duration {
    if sent.is_empty() {
        return Duration::ZERO;
    }
    // Three seconds covers the per-second and per-minute limits. Larger feeds
    // must also leave room in Lobsters' ten-minute and hourly windows.
    let mut wait = REQUEST_GAP;
    for (limit, seconds) in [(100, 600), (400, 3600)] {
        if let Some(first) = sent.len().checked_sub(limit) {
            let elapsed = now.duration_since(sent[first]);
            wait = wait.max(Duration::from_secs(seconds).saturating_sub(elapsed));
        }
    }
    wait
}

fn paced_client(
    mut send: impl FnMut(&str) -> Result<Response<Body>, ureq::Error>,
    mut sleep: impl FnMut(Duration),
) -> impl FnMut(&str) -> Result<Vec<u8>> {
    let mut sent = Vec::new();
    move |path| {
        let wait = request_delay(&sent, Instant::now());
        if !wait.is_zero() {
            sleep(wait);
        }
        sent.push(Instant::now());
        let mut response = send(path)?;
        if response.status() == 429 {
            let mut hints = String::new();
            for name in ["Retry-After", "RateLimit-Reset"] {
                if let Some(value) = response.headers().get(name).and_then(|v| v.to_str().ok()) {
                    hints.push_str(&format!("; {name}: {value}"));
                }
            }
            bail!("Lobsters rate limit (HTTP 429); stopping without retrying{hints}");
        }
        ensure!(
            response.status().is_success(),
            ureq::Error::StatusCode(response.status().as_u16())
        );
        Ok(response
            .body_mut()
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_to_vec()?)
    }
}

#[derive(Deserialize)]
struct FeedEntry {
    short_id: String,
}

fn ingest(data: &Path, mut fetch: impl FnMut(&str) -> Result<Vec<u8>>) -> Result<usize> {
    let mut ids = BTreeSet::new();
    for feed in ["newest.json", "hottest.json"] {
        let bytes = fetch(feed).context(feed)?;
        let entries: Vec<FeedEntry> = serde_json::from_slice(&bytes).context(feed)?;
        for entry in entries {
            ensure!(valid_id(&entry.short_id), "invalid short_id in {feed}");
            ids.insert(entry.short_id);
        }
    }

    eprintln!(
        "Refreshing {} unique discussions, one at a time ({REQUEST_GAP:?} between requests)",
        ids.len()
    );
    let mut refreshed = 0;
    for id in ids {
        let endpoint = format!("s/{id}.json");
        let bytes = match fetch(&endpoint) {
            Ok(bytes) => bytes,
            Err(error)
                if matches!(
                    error.downcast_ref::<ureq::Error>(),
                    Some(ureq::Error::StatusCode(404 | 410))
                ) =>
            {
                eprintln!("{endpoint} no longer available; leaving archive unchanged");
                continue;
            }
            Err(error) => return Err(error.context(endpoint)),
        };
        let story = Story::parse(&bytes).with_context(|| endpoint.clone())?;
        ensure!(story.short_id == id, "unexpected short_id at {endpoint}");
        let path = data
            .join(story.created_at.format("%Y").to_string())
            .join(story.created_at.format("%m").to_string())
            .join(story.created_at.format("%d").to_string())
            .join(format!("{id}.json"));
        if !fs::read(&path).is_ok_and(|old| old == bytes) {
            replace(&path, &bytes)?;
        }
        refreshed += 1;
    }
    Ok(refreshed)
}

fn index(data: &Path, output: &Path) -> Result<(usize, usize)> {
    let mut builder = Builder::default();
    let mut count = 0;
    let entries = WalkDir::new(data)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| {
            entry.depth() == 0 || !entry.file_name().to_string_lossy().starts_with('.')
        });
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type().is_file() && path.extension().is_some_and(|ext| ext == "json") {
            let bytes = fs::read(path).with_context(|| path.display().to_string())?;
            Story::parse(&bytes)
                .and_then(|story| builder.add(story))
                .with_context(|| path.display().to_string())?;
            count += 1;
        }
    }
    let bytes = builder.finish()?;
    replace(output, &bytes)?;
    Ok((count, bytes.len()))
}

fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)
        .with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lobsters_search::Index;
    use tempfile::tempdir;

    const ONE: &[u8] = include_bytes!("../tests/fixtures/demo01.json");
    const TWO: &[u8] = include_bytes!("../tests/fixtures/demo02.json");

    #[test]
    fn feeds_and_stories_share_one_budget_and_throttling_ends_the_poll() {
        use std::cell::Cell;

        let dir = tempdir().unwrap();
        let elapsed = Cell::new(Duration::ZERO);
        let mut sent = Vec::new();
        let fetch = paced_client(
            |path| {
                sent.push((path.to_owned(), elapsed.get().as_secs()));
                let (status, body) = match path {
                    "newest.json" => (
                        200,
                        r#"[{"short_id":"a"},{"short_id":"b"},{"short_id":"c"}]"#,
                    ),
                    "hottest.json" => (200, "[]"),
                    "s/a.json" => (404, ""),
                    "s/b.json" => (429, ""),
                    _ => panic!("unexpected request after throttling: {path}"),
                };
                Ok(Response::builder()
                    .status(status)
                    .header("Retry-After", "60")
                    .header("RateLimit-Reset", "1798232400")
                    .body(Body::builder().data(body))
                    .unwrap())
            },
            |delay| elapsed.set(elapsed.get() + delay),
        );
        let error = ingest(dir.path(), fetch).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("HTTP 429"));
        assert!(message.contains("Retry-After: 60"));
        assert!(message.contains("RateLimit-Reset: 1798232400"));
        assert_eq!(
            sent.iter().map(|(_, time)| *time).collect::<Vec<_>>(),
            [0, 3, 6, 9]
        );
    }

    #[test]
    fn large_polls_wait_for_both_longer_rate_windows() {
        let start = Instant::now();
        let mut now = start;
        let mut sent = Vec::new();
        for _ in 0..405 {
            now += request_delay(&sent, now);
            sent.push(now);
        }
        assert_eq!(sent[99].duration_since(start).as_secs(), 297);
        assert_eq!(sent[100].duration_since(start).as_secs(), 600);
        assert_eq!(sent[400].duration_since(start).as_secs(), 3600);
    }

    #[test]
    fn poll_deduplicates_feeds_refreshes_in_place_and_retains_older_stories() -> Result<()> {
        let dir = tempdir()?;
        let archive = dir.path();
        let mut requests = Vec::new();
        ingest(archive, |path| {
            requests.push(path.to_owned());
            Ok(match path {
                "newest.json" => br#"[{"short_id":"demo01"}]"#.to_vec(),
                "hottest.json" => br#"[{"short_id":"demo02"},{"short_id":"demo01"}]"#.to_vec(),
                "s/demo01.json" => ONE.to_vec(),
                "s/demo02.json" => TWO.to_vec(),
                _ => panic!("unexpected request: {path}"),
            })
        })?;
        assert_eq!(
            requests,
            [
                "newest.json",
                "hottest.json",
                "s/demo01.json",
                "s/demo02.json"
            ]
        );
        let file = archive
            .join("2026")
            .join("12")
            .join("25")
            .join("demo01.json");
        assert_eq!(fs::read(&file)?, ONE);

        let mut update: serde_json::Value = serde_json::from_slice(ONE)?;
        update["comments"][0]["comment_plain"] = "A fresh observation".into();
        let bytes = serde_json::to_vec(&update)?;
        ingest(archive, |path| {
            Ok(if path == "s/demo01.json" {
                bytes.clone()
            } else {
                br#"[{"short_id":"demo01"}]"#.to_vec()
            })
        })?;
        assert_eq!(fs::read(&file)?, bytes);
        let output = archive.join("index.bin");
        let (total, _) = index(archive, &output)?;
        assert_eq!(total, 2);
        let data = fs::read(&output)?;
        let loaded = Index::load(&data).unwrap();
        assert_eq!(loaded.search("observation", 0, false, 10).total, 1);
        assert_eq!(loaded.search("continuations", 0, false, 10).total, 0);
        index(archive, &output)?;
        assert_eq!(fs::read(&output)?, data);
        Ok(())
    }

    #[test]
    fn invalid_responses_and_broken_archives_never_replace_good_files() -> Result<()> {
        let dir = tempdir()?;
        let archive = dir.path();
        let poll = |bytes: &[u8]| {
            ingest(archive, |path| {
                Ok(if path == "s/demo01.json" {
                    bytes.to_vec()
                } else {
                    br#"[{"short_id":"demo01"}]"#.to_vec()
                })
            })
        };
        poll(ONE)?;
        let file = archive
            .join("2026")
            .join("12")
            .join("25")
            .join("demo01.json");
        assert!(poll(TWO).is_err());
        assert!(poll(b"{}").is_err());
        assert_eq!(fs::read(file)?, ONE);
        let output = archive.join("index.bin");
        index(archive, &output)?;
        let original = fs::read(&output)?;
        fs::write(archive.join("bad.json"), b"not json")?;
        assert!(index(archive, &output).is_err());
        assert_eq!(fs::read(output)?, original);
        Ok(())
    }
}

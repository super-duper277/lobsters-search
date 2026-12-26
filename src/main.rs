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
use lobsters_search::{
    Source,
    build::{Builder, Story, valid_id},
};
use serde::Deserialize;
use tempfile::NamedTempFile;
use ureq::{Agent, Body, http::Response};
use walkdir::WalkDir;

const LOBSTERS_GAP: Duration = Duration::from_secs(3);
const HACKER_NEWS_GAP: Duration = Duration::from_secs(1);
const LOBSTERS_HOME: &str = ".home-lobsters.json";
const HACKER_NEWS_HOME: &str = ".home-hacker-news.json";

#[derive(Parser)]
#[command(
    version,
    about = "Archive Lobsters and Hacker News discussions and build a static search index"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Refresh Lobsters discussions and collect new Hacker News best stories.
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
            ingest(
                &data,
                client(Source::Lobsters, user_agent.clone()),
                client(Source::HackerNews, user_agent),
            )?;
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

fn client(source: Source, user_agent: String) -> impl FnMut(&str) -> Result<Vec<u8>> {
    let base = match source {
        Source::Lobsters => "https://lobste.rs/",
        Source::HackerNews => "https://hacker-news.firebaseio.com/v0/",
    };
    let agent: Agent = Agent::config_builder()
        .user_agent(user_agent)
        .https_only(true)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into();
    paced_client(
        source,
        move |path| {
            agent
                .get(format!("{base}{path}"))
                .header("Accept", "application/json")
                .call()
        },
        thread::sleep,
    )
}

fn request_delay(source: Source, sent: &[Instant], now: Instant) -> Duration {
    if sent.is_empty() {
        return Duration::ZERO;
    }
    if source == Source::HackerNews {
        return HACKER_NEWS_GAP;
    }
    // Three seconds covers the per-second and per-minute limits. Larger feeds
    // must also leave room in Lobsters' ten-minute and hourly windows.
    let mut wait = LOBSTERS_GAP;
    for (limit, seconds) in [(100, 600), (400, 3600)] {
        if let Some(first) = sent.len().checked_sub(limit) {
            let elapsed = now.duration_since(sent[first]);
            wait = wait.max(Duration::from_secs(seconds).saturating_sub(elapsed));
        }
    }
    wait
}

fn paced_client(
    source: Source,
    mut send: impl FnMut(&str) -> Result<Response<Body>, ureq::Error>,
    mut sleep: impl FnMut(Duration),
) -> impl FnMut(&str) -> Result<Vec<u8>> {
    let mut sent = Vec::new();
    move |path| {
        let wait = request_delay(source, &sent, Instant::now());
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
            bail!("rate limit (HTTP 429); stopping without retrying{hints}");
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

fn ingest(
    data: &Path,
    lobsters: impl FnMut(&str) -> Result<Vec<u8>> + Send,
    hacker_news: impl FnMut(&str) -> Result<Vec<u8>> + Send,
) -> Result<()> {
    fs::create_dir_all(data).with_context(|| data.display().to_string())?;
    thread::scope(|scope| {
        let lobsters = scope.spawn(|| ingest_lobsters(data, lobsters));
        let hacker_news = scope.spawn(|| ingest_hacker_news(data, hacker_news));
        let mut succeeded = false;
        for (name, job) in [("Lobsters", lobsters), ("Hacker News", hacker_news)] {
            match job.join() {
                Ok(Ok(count)) => {
                    println!("{name}: processed {count} stories in {}", data.display());
                    succeeded = true;
                }
                Ok(Err(error)) => eprintln!("Warning: {name} ingest failed: {error:#}"),
                Err(_) => eprintln!("Warning: {name} ingest worker panicked"),
            }
        }
        ensure!(succeeded, "both Lobsters and Hacker News ingestion failed");
        Ok(())
    })
}

fn fetch_item(
    fetch: &mut impl FnMut(&str) -> Result<Vec<u8>>,
    endpoint: &str,
) -> Result<Option<Vec<u8>>> {
    match fetch(endpoint) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error)
            if matches!(
                error.downcast_ref::<ureq::Error>(),
                Some(ureq::Error::StatusCode(404 | 410))
            ) =>
        {
            eprintln!("{endpoint} no longer available; leaving archive unchanged");
            Ok(None)
        }
        Err(error) => Err(error).with_context(|| endpoint.to_owned()),
    }
}

#[derive(Deserialize)]
struct FeedEntry {
    short_id: String,
}

fn ingest_lobsters(data: &Path, mut fetch: impl FnMut(&str) -> Result<Vec<u8>>) -> Result<usize> {
    let mut ids = BTreeSet::new();
    let mut hottest = Vec::new();
    for feed in ["newest.json", "hottest.json"] {
        let bytes = fetch(feed).context(feed)?;
        let entries: Vec<FeedEntry> = serde_json::from_slice(&bytes).context(feed)?;
        for entry in entries {
            ensure!(valid_id(&entry.short_id), "invalid short_id in {feed}");
            if feed == "hottest.json" {
                hottest.push(entry.short_id.clone());
            }
            ids.insert(entry.short_id);
        }
    }

    eprintln!(
        "Lobsters: refreshing {} discussions ({LOBSTERS_GAP:?} between requests)",
        ids.len()
    );
    let mut refreshed = 0;
    for id in ids {
        let endpoint = format!("s/{id}.json");
        let Some(bytes) = fetch_item(&mut fetch, &endpoint)? else {
            continue;
        };
        let story = Story::parse(&bytes).with_context(|| endpoint.clone())?;
        ensure!(story.short_id == id, "unexpected short_id at {endpoint}");
        save_story(data, &story, &bytes)?;
        refreshed += 1;
    }
    // Replace only this site's feed after its poll succeeds. A failed site keeps its last ranking.
    replace(&data.join(LOBSTERS_HOME), &serde_json::to_vec(&hottest)?)?;
    Ok(refreshed)
}

fn ingest_hacker_news(
    data: &Path,
    mut fetch: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<usize> {
    let feed = "beststories.json";
    let bytes = fetch(feed).context(feed)?;
    let best: Vec<u64> = serde_json::from_slice(&bytes).context(feed)?;
    let mut ids: BTreeSet<_> = best.iter().copied().collect();
    ensure!(!ids.contains(&0), "invalid item ID in {feed}");

    // The archive itself is the cache, including when restored from Git.
    visit_snapshots(data, |path| {
        if let Some(id) = hacker_news_id(path) {
            ids.remove(&id);
        }
        Ok(())
    })?;
    eprintln!(
        "Hacker News: fetching {} new items ({HACKER_NEWS_GAP:?} between requests)",
        ids.len()
    );
    let mut saved = 0;
    for id in ids {
        let endpoint = format!("item/{id}.json");
        let Some(bytes) = fetch_item(&mut fetch, &endpoint)? else {
            continue;
        };
        if let Some(story) = Story::parse_hacker_news(&bytes, id).context(endpoint)? {
            save_story(data, &story, &bytes)?;
            saved += 1;
        }
    }
    let ranked: Vec<_> = best.iter().map(u64::to_string).collect();
    replace(&data.join(HACKER_NEWS_HOME), &serde_json::to_vec(&ranked)?)?;
    Ok(saved)
}

fn save_story(data: &Path, story: &Story, bytes: &[u8]) -> Result<()> {
    let filename = match story.source {
        Source::Lobsters => format!("{}.json", story.short_id),
        Source::HackerNews => format!("hn-{}.json", story.short_id),
    };
    let path = data
        .join(story.created_at.format("%Y").to_string())
        .join(story.created_at.format("%m").to_string())
        .join(story.created_at.format("%d").to_string())
        .join(filename);
    if !fs::read(&path).is_ok_and(|old| old == bytes) {
        replace(&path, bytes)?;
    }
    Ok(())
}

fn hacker_news_id(path: &Path) -> Option<u64> {
    path.file_stem()?
        .to_str()?
        .strip_prefix("hn-")?
        .parse()
        .ok()
}

fn visit_snapshots(data: &Path, mut visit: impl FnMut(&Path) -> Result<()>) -> Result<()> {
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
            visit(path).with_context(|| path.display().to_string())?;
        }
    }
    Ok(())
}

fn index(data: &Path, output: &Path) -> Result<(usize, usize)> {
    let mut builder = Builder::default();
    for (source, name) in [
        (Source::Lobsters, LOBSTERS_HOME),
        (Source::HackerNews, HACKER_NEWS_HOME),
    ] {
        let path = data.join(name);
        if path.try_exists()? {
            let ids = serde_json::from_slice(&fs::read(&path)?)
                .with_context(|| path.display().to_string())?;
            builder.set_feed(source, ids);
        }
    }
    let mut count = 0;
    visit_snapshots(data, |path| {
        let bytes = fs::read(path)?;
        let story = match hacker_news_id(path) {
            Some(id) => {
                Story::parse_hacker_news(&bytes, id)?.context("not a live Hacker News story")?
            }
            None => Story::parse(&bytes)?,
        };
        builder.add(story)?;
        count += 1;
        Ok(())
    })?;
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
    const HN: &str = include_str!("../tests/fixtures/hn-900000001.json");

    #[test]
    fn feeds_and_stories_share_one_budget_and_throttling_ends_the_poll() {
        use std::cell::Cell;

        let dir = tempdir().unwrap();
        let elapsed = Cell::new(Duration::ZERO);
        let mut sent = Vec::new();
        let fetch = paced_client(
            Source::Lobsters,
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
        let error = ingest_lobsters(dir.path(), fetch).unwrap_err();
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
            now += request_delay(Source::Lobsters, &sent, now);
            sent.push(now);
        }
        assert_eq!(sent[99].duration_since(start).as_secs(), 297);
        assert_eq!(sent[100].duration_since(start).as_secs(), 600);
        assert_eq!(sent[400].duration_since(start).as_secs(), 3600);
        assert_eq!(
            request_delay(Source::HackerNews, &sent[..100], sent[99]),
            Duration::from_secs(1)
        );
    }

    #[test]
    fn hacker_news_fetches_only_unknown_stories_and_never_follows_kids() -> Result<()> {
        let dir = tempdir()?;
        let archive = dir.path();
        let mut waits = Vec::new();
        let fetch = paced_client(
            Source::HackerNews,
            |path| {
                let body = match path {
                    "beststories.json" => "[1,2,3,4,900000001,900000001]",
                    "item/1.json" => "null",
                    "item/2.json" => r#"{"id":2,"deleted":true}"#,
                    "item/3.json" => r#"{"id":3,"type":"story","dead":true}"#,
                    "item/4.json" => r#"{"id":4,"type":"comment","text":"Not a story"}"#,
                    "item/900000001.json" => HN,
                    _ => panic!("unexpected request: {path}"),
                };
                Ok(Response::builder()
                    .body(Body::builder().data(body))
                    .unwrap())
            },
            |delay| waits.push(delay),
        );
        assert_eq!(ingest_hacker_news(archive, fetch)?, 1);
        assert_eq!(waits, [Duration::from_secs(1); 5]);
        let file = archive
            .join("2026")
            .join("12")
            .join("25")
            .join("hn-900000001.json");
        assert_eq!(fs::read_to_string(&file)?, HN);

        let count = ingest_hacker_news(archive, |path| {
            assert_eq!(path, "beststories.json");
            Ok(b"[900000001]".to_vec())
        })?;
        assert_eq!(count, 0);
        assert_eq!(fs::read_to_string(file)?, HN);
        Ok(())
    }

    #[test]
    fn parallel_collectors_keep_threads_with_the_same_id_and_url_distinct() -> Result<()> {
        use std::sync::mpsc;

        let dir = tempdir()?;
        let archive = dir.path();
        let (lobsters, wait_for_lobsters) = mpsc::channel();
        let (hn, wait_for_hn) = mpsc::channel();
        let timeout = Duration::from_secs(5);
        ingest(
            archive,
            move |path| match path {
                "newest.json" => {
                    lobsters.send(())?;
                    wait_for_hn.recv_timeout(timeout)?;
                    Ok(br#"[{"short_id":"900000001"}]"#.to_vec())
                }
                "hottest.json" => Ok(b"[]".to_vec()),
                "s/900000001.json" => {
                    let mut story: serde_json::Value = serde_json::from_slice(ONE)?;
                    story["short_id"] = "900000001".into();
                    Ok(serde_json::to_vec(&story)?)
                }
                _ => panic!("unexpected Lobsters request: {path}"),
            },
            move |path| match path {
                "beststories.json" => {
                    hn.send(())?;
                    wait_for_lobsters.recv_timeout(timeout)?;
                    Ok(b"[900000001]".to_vec())
                }
                "item/900000001.json" => Ok(HN.as_bytes().to_vec()),
                _ => panic!("unexpected Hacker News request: {path}"),
            },
        )?;
        let output = archive.join("index.bin");
        assert_eq!(index(archive, &output)?.0, 2);
        let index = Index::load(&fs::read(output)?).unwrap();
        let results = index.search("blood.example/blog/1.0", 0, true, 10);
        assert_eq!(results.hits.len(), 2);
        let first = &results.hits[0];
        let second = &results.hits[1];
        assert_eq!(first.short_id, second.short_id);
        assert_eq!(first.source, Source::HackerNews);
        assert_eq!(first.title, "Blood & WebAssembly");
        assert_eq!(first.created_at, 1798171200);
        assert_eq!(first.score, Some(87));
        assert_eq!(first.comment_count, None);
        assert_eq!(second.source, Source::Lobsters);
        assert_eq!(second.comment_count, Some(1));
        let shared_id = index.search("900000001", 0, false, 1);
        assert_eq!(shared_id.total, 2);
        assert_eq!(shared_id.hits.len(), 1);
        for (url, source) in [
            ("https://lobste.rs/s/900000001", Source::Lobsters),
            (
                "https://news.ycombinator.com/item?id=900000001",
                Source::HackerNews,
            ),
        ] {
            let direct = index.search(url, 0, false, 10);
            assert_eq!(direct.total, 1);
            assert_eq!(direct.hits[0].source, source);
        }
        assert_eq!(
            index.search("wasi", 0, false, 1).hits[0].source,
            Source::HackerNews
        );
        Ok(())
    }

    #[test]
    fn home_selects_five_available_stories_per_feed_before_sorting_by_date() -> Result<()> {
        let dir = tempdir()?;
        let data = dir.path();
        ingest(
            data,
            |path| match path {
                "newest.json" => Ok(br#"[{"short_id":"l13"}]"#.to_vec()),
                "hottest.json" => Ok(
                    br#"[{"short_id":"l9"},{"short_id":"gone"},{"short_id":"l3"},
                    {"short_id":"l9"},{"short_id":"l7"},{"short_id":"l5"},{"short_id":"l1"},
                    {"short_id":"l11"}]"#
                        .to_vec(),
                ),
                "s/gone.json" => Err(ureq::Error::StatusCode(404).into()),
                _ => {
                    let id = path.trim_start_matches("s/").trim_end_matches(".json");
                    let hour: u32 = id.trim_start_matches('l').parse()?;
                    Ok(serde_json::to_vec(&serde_json::json!({
                        "short_id": id, "title": "Lobsters story", "comments": [],
                        "created_at": format!("1970-01-01T{hour:02}:00:00Z")
                    }))?)
                }
            },
            |path| {
                if path == "beststories.json" {
                    return Ok(b"[10,4,4,8,6,2,12]".to_vec());
                }
                let id: u64 = path
                    .trim_start_matches("item/")
                    .trim_end_matches(".json")
                    .parse()?;
                Ok(serde_json::to_vec(&serde_json::json!({
                    "id": id, "type": "story", "time": id * 3600, "title": "Hacker News story"
                }))?)
            },
        )?;
        let rebuild = || -> Result<Index> {
            let output = data.join("index.bin");
            assert_eq!(index(data, &output)?.0, 13);
            Ok(Index::load(&fs::read(output)?).unwrap())
        };
        let first = rebuild()?;
        let home = first.search("", 0, false, 25);
        assert_eq!(home.total, 10);
        assert_eq!(
            home.hits.iter().map(|hit| hit.short_id).collect::<Vec<_>>(),
            ["10", "l9", "8", "l7", "6", "l5", "4", "l3", "2", "l1"]
        );
        assert_eq!(first.search("l13", 0, false, 1).total, 1);
        assert_eq!(first.search("12", 0, false, 1).total, 1);

        // Reranking known HN items requires no item requests. Keep the failed site's old feed.
        ingest(
            data,
            |path| match path {
                "newest.json" => Ok(b"[]".to_vec()),
                "hottest.json" => Ok(br#"[{"short_id":"l13"}]"#.to_vec()),
                _ => bail!("Lobsters unavailable"),
            },
            |path| {
                assert_eq!(path, "beststories.json");
                Ok(b"[12,10,8,6,4,2]".to_vec())
            },
        )?;
        let second = rebuild()?;
        let top = second.search("  ", 0, true, 3);
        assert_eq!(top.total, 10);
        assert_eq!(
            top.hits.iter().map(|hit| hit.short_id).collect::<Vec<_>>(),
            ["12", "10", "l9"]
        );
        Ok(())
    }

    #[test]
    fn one_outage_still_allows_rebuilding_from_new_and_cached_stories() -> Result<()> {
        let dir = tempdir()?;
        let archive = dir.path().join("data");
        let output = dir.path().join("index.bin");
        let unavailable = |_: &str| Err(ureq::Error::StatusCode(500).into());

        ingest(&archive, unavailable, |path| {
            Ok(match path {
                "beststories.json" => b"[42]".to_vec(),
                "item/42.json" => br#"{"id":42,"type":"story","time":1798171200,
                    "title":"Ask HN: What are you building?","text":"<p>Any parsers?</p>"}"#
                    .to_vec(),
                _ => panic!("unexpected request: {path}"),
            })
        })?;
        assert_eq!(index(&archive, &output)?.0, 1);
        ingest(
            &archive,
            |path| {
                Ok(if path == "s/demo01.json" {
                    ONE.to_vec()
                } else {
                    br#"[{"short_id":"demo01"}]"#.to_vec()
                })
            },
            unavailable,
        )?;
        assert_eq!(index(&archive, &output)?.0, 2);
        let index = Index::load(&fs::read(output)?).unwrap();
        let cached = index.search("parsers", 0, false, 1);
        assert_eq!(cached.hits[0].source, Source::HackerNews);
        assert_eq!(cached.hits[0].domain, None);
        assert_eq!(
            index.search("continuations", 0, false, 1).hits[0].source,
            Source::Lobsters
        );
        assert!(ingest(&archive, unavailable, unavailable).is_err());
        Ok(())
    }

    #[test]
    fn poll_deduplicates_feeds_refreshes_in_place_and_retains_older_stories() -> Result<()> {
        let dir = tempdir()?;
        let archive = dir.path();
        let mut requests = Vec::new();
        ingest_lobsters(archive, |path| {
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
        ingest_lobsters(archive, |path| {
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
            ingest_lobsters(archive, |path| {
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

        for invalid in [HN, r#"{"id":7,"type":"story","title":"Missing time"}"#] {
            let result = ingest_hacker_news(archive, |path| match path {
                "beststories.json" => Ok(b"[7]".to_vec()),
                "item/7.json" => Ok(invalid.as_bytes().to_vec()),
                _ => panic!("unexpected request: {path}"),
            });
            assert!(result.is_err());
        }
        let output = archive.join("index.bin");
        assert_eq!(index(archive, &output)?.0, 1);
        let original = fs::read(&output)?;
        fs::write(archive.join("bad.json"), b"not json")?;
        assert!(index(archive, &output).is_err());
        assert_eq!(fs::read(output)?, original);
        Ok(())
    }
}

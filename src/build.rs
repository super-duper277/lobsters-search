//! Native-only parsing and index construction. No raw comment bodies go into the index.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap, hash_map::Entry},
};

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use fst::MapBuilder;
use serde::Deserialize;

use crate::{
    Discussion, Field, MAGIC, MAX_DECOMPRESSED, Posting, Source, StoredIndex,
    text::{Address, words},
};

#[derive(Deserialize)]
pub struct Story {
    #[serde(skip)]
    pub source: Source,
    pub short_id: String,
    pub created_at: DateTime<Utc>,
    title: String,
    score: Option<i32>,
    url: Option<String>,
    description: Option<String>,
    description_plain: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    comments: Vec<Comment>,
}

#[derive(Deserialize)]
struct HackerNewsItem {
    id: u64,
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    deleted: bool,
    #[serde(default)]
    dead: bool,
    time: Option<i64>,
    title: Option<String>,
    score: Option<i32>,
    url: Option<String>,
    text: Option<String>,
}

#[derive(Deserialize)]
struct Comment {
    created_at: DateTime<Utc>,
    comment: Option<String>,
    comment_plain: Option<String>,
    is_deleted: Option<bool>,
    is_moderated: Option<bool>,
}

pub fn valid_id(id: &str) -> bool {
    (1..=32).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

impl Story {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let story: Self = serde_json::from_slice(bytes)?;
        ensure!(valid_id(&story.short_id), "invalid Lobsters short_id");
        ensure!(!story.title.trim().is_empty(), "missing story title");
        Ok(story)
    }

    pub fn parse_hacker_news(bytes: &[u8], id: u64) -> Result<Option<Self>> {
        let Some(item) = serde_json::from_slice::<Option<HackerNewsItem>>(bytes)? else {
            return Ok(None);
        };
        ensure!(item.id == id && id > 0, "unexpected Hacker News item ID");
        if item.deleted || item.dead || item.kind.as_deref() != Some("story") {
            return Ok(None);
        }
        let title = body(None, item.title);
        ensure!(!title.trim().is_empty(), "missing story title");
        let created_at = item
            .time
            .and_then(|time| DateTime::from_timestamp(time, 0))
            .context("missing or invalid Hacker News timestamp")?;
        Ok(Some(Self {
            source: Source::HackerNews,
            short_id: id.to_string(),
            created_at,
            title,
            score: item.score,
            url: item.url,
            description: item.text,
            description_plain: None,
            tags: Vec::new(),
            comments: Vec::new(),
        }))
    }
}

fn body(plain: Option<String>, html: Option<String>) -> String {
    if let Some(text) = plain.filter(|text| !text.is_empty()) {
        return text;
    }
    let html = html.unwrap_or_default();
    let mut text = String::new();
    let mut tag = false;
    for ch in html.chars() {
        match ch {
            '<' => tag = true,
            '>' if tag => {
                tag = false;
                text.push(' ');
            }
            _ if !tag => text.push(ch),
            _ => {}
        }
    }
    html_escape::decode_html_entities(&text).into_owned()
}

#[derive(Default)]
pub struct Builder {
    ids: HashMap<(Source, String), u32>,
    feeds: BTreeMap<Source, Vec<String>>,
    discussions: Vec<Discussion>,
    terms: BTreeMap<String, Vec<Posting>>,
}

impl Builder {
    pub fn set_feed(&mut self, source: Source, ids: Vec<String>) {
        self.feeds.insert(source, ids);
    }

    pub fn add(&mut self, story: Story) -> Result<()> {
        let discussion = u32::try_from(self.discussions.len())?;
        let Entry::Vacant(entry) = self.ids.entry((story.source, story.short_id.clone())) else {
            bail!("duplicate {:?} story {}", story.source, story.short_id);
        };
        entry.insert(discussion);
        let mut add = |word: String, field: Field| {
            let list = self.terms.entry(word).or_default();
            match list.last_mut() {
                Some(p) if p.discussion == discussion => p.field = p.field.max(field),
                _ => list.push(Posting { discussion, field }),
            }
        };
        add(story.created_at.format("%Y-%m-%d").to_string(), Field::Date);
        for word in words(&story.title) {
            add(word, Field::Title);
        }
        for word in story.tags.iter().flat_map(|tag| words(tag)) {
            add(word, Field::Tag);
        }
        let address = story.url.as_deref().and_then(Address::parse);
        if let Some(link) = &address {
            for word in link.keywords() {
                add(word, Field::Url);
            }
        }
        for word in words(&body(story.description_plain, story.description)) {
            add(word, Field::Description);
        }
        let mut comment_count = 0;
        for comment in story.comments {
            if comment.is_deleted == Some(true) || comment.is_moderated == Some(true) {
                continue;
            }
            comment_count += 1;
            let field = Field::Comment(comment.created_at.timestamp());
            add(comment.created_at.format("%Y-%m-%d").to_string(), field);
            for word in words(&body(comment.comment_plain, comment.comment)) {
                add(word, field);
            }
        }
        self.discussions.push(Discussion {
            source: story.source,
            short_id: story.short_id,
            title: story.title,
            created_at: story.created_at.timestamp(),
            address,
            tags: story.tags,
            score: story.score,
            comment_count,
        });
        Ok(())
    }

    fn homepage(&mut self) -> Vec<u32> {
        const PER_SITE: usize = 5;
        let newest = |&i: &u32| Reverse(self.discussions[i as usize].created_at);
        let mut home = Vec::new();
        for source in [Source::Lobsters, Source::HackerNews] {
            if let Some(feed) = self.feeds.remove(&source) {
                // Consume each ID once, skipping repeats and unavailable stories.
                home.extend(
                    feed.into_iter()
                        .filter_map(|id| self.ids.remove(&(source, id)))
                        .take(PER_SITE),
                );
            } else {
                // Archives made before feed snapshots have no ranking information.
                let mut recent: Vec<_> = self
                    .discussions
                    .iter()
                    .enumerate()
                    .filter(|(_, doc)| doc.source == source)
                    .map(|(i, _)| i as u32)
                    .collect();
                recent.sort_by_key(newest);
                home.extend(recent.into_iter().take(PER_SITE));
            }
        }
        home.sort_by_key(newest);
        home
    }

    pub fn finish(mut self) -> Result<Vec<u8>> {
        ensure!(
            !self.discussions.is_empty(),
            "no stories found; refusing to replace the index"
        );
        let home = self.homepage();
        let mut map = MapBuilder::memory();
        let mut lists = Vec::with_capacity(self.terms.len());
        for (word, list) in self.terms {
            map.insert(word, lists.len() as u64)?;
            lists.push(list);
        }
        let stored = StoredIndex {
            discussions: self.discussions,
            home,
            dictionary: map.into_inner()?,
            lists,
        };
        let raw = postcard::to_allocvec(&stored)?;
        ensure!(
            raw.len() <= MAX_DECOMPRESSED,
            "index too large; reduce the indexed date range"
        );
        let mut output = MAGIC.to_vec();
        output.extend(miniz_oxide::deflate::compress_to_vec_zlib(&raw, 9));
        Ok(output)
    }
}

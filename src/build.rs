//! Native-only parsing and index construction. No raw comment bodies go into the index.

use std::collections::{BTreeMap, HashSet};

use anyhow::{Result, ensure};
use chrono::{DateTime, Utc};
use fst::MapBuilder;
use serde::Deserialize;

use crate::{
    Discussion, Field, MAGIC, MAX_DECOMPRESSED, Posting, StoredIndex,
    text::{Address, words},
};

#[derive(Deserialize)]
pub struct Story {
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
    ids: HashSet<String>,
    discussions: Vec<Discussion>,
    terms: BTreeMap<String, Vec<Posting>>,
}

impl Builder {
    pub fn add(&mut self, story: Story) -> Result<()> {
        ensure!(
            self.ids.insert(story.short_id.clone()),
            "duplicate story {}",
            story.short_id
        );
        let discussion = u32::try_from(self.discussions.len())?;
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

    pub fn finish(self) -> Result<Vec<u8>> {
        ensure!(
            !self.discussions.is_empty(),
            "no stories found; refusing to replace the index"
        );
        let mut map = MapBuilder::memory();
        let mut lists = Vec::with_capacity(self.terms.len());
        for (word, list) in self.terms {
            map.insert(word, lists.len() as u64)?;
            lists.push(list);
        }
        let stored = StoredIndex {
            discussions: self.discussions,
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

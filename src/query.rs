use std::cmp::Reverse;

use fst::{IntoStreamer, Streamer, automaton::Levenshtein};
use serde::Serialize;

use crate::{
    Discussion, Field, Index, Source,
    text::{Address, words},
};

#[derive(Serialize)]
pub struct Results<'a> {
    pub total: usize,
    pub hits: Vec<Hit<'a>>,
}

#[derive(Serialize)]
pub struct Hit<'a> {
    pub source: Source,
    pub short_id: &'a str,
    pub title: &'a str,
    pub created_at: i64,
    pub domain: Option<&'a str>,
    pub tags: &'a [String],
    pub score: Option<i32>,
    pub comment_count: Option<u32>,
    pub comment_match: Option<i64>,
}

impl Discussion {
    fn matches_source(&self, filter: Option<Source>) -> bool {
        filter.is_none_or(|source| self.source == source)
    }

    fn hit(&self, comment_match: Option<i64>) -> Hit<'_> {
        Hit {
            source: self.source,
            short_id: &self.short_id,
            title: &self.title,
            created_at: self.created_at,
            domain: self.address.as_ref().map(|a| a.host.as_str()),
            tags: &self.tags,
            score: self.score,
            comment_count: (self.source == Source::Lobsters).then_some(self.comment_count),
            comment_match,
        }
    }
}

impl<'a> Results<'a> {
    fn selected(
        docs: impl Iterator<Item = &'a Discussion>,
        limit: usize,
        filter: Option<Source>,
    ) -> Self {
        let mut docs = docs.filter(|doc| doc.matches_source(filter));
        let hits: Vec<_> = docs.by_ref().take(limit).map(|doc| doc.hit(None)).collect();
        Self {
            total: hits.len() + docs.count(),
            hits,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Match {
    score: f64,
    matched: usize,
    comment_at: Option<i64>,
}

struct Ranked<'a> {
    discussion: &'a Discussion,
    url_priority: u8,
    score: f64,
    comment_at: Option<i64>,
}

fn freshness(now: i64, created_at: i64) -> f64 {
    let days = now.saturating_sub(created_at).max(0) as f64 / 86_400.0;
    1.0 + 2.5 * (-days / 3.0).exp2()
}

impl Index {
    fn alternatives(&self, word: &str, mut visit: impl FnMut(u64, f64)) {
        let exact = self.dictionary.get(word);
        if let Some(id) = exact {
            visit(id, 1.0);
        }
        // Avoid turning short names (Go, C#, Zig) or release numbers into other words.
        if word.len() < 4 || !word.bytes().all(|c| c.is_ascii_alphabetic()) {
            return;
        }
        let mut prefixes = self.dictionary.range().ge(word).into_stream();
        for _ in 0..32 {
            let Some((term, id)) = prefixes.next() else {
                break;
            };
            if !term.starts_with(word.as_bytes()) {
                break;
            }
            if term.len() > word.len() {
                visit(id, 0.55);
            }
        }
        if exact.is_some() || word.len() > 24 {
            return;
        }
        if let Ok(automaton) = Levenshtein::new(word, 1) {
            let mut nearby = self.dictionary.search(automaton).into_stream();
            while let Some((_, id)) = nearby.next() {
                visit(id, 0.65);
            }
        }
        let mut swapped = word.as_bytes().to_vec();
        for i in 1..swapped.len() {
            swapped.swap(i - 1, i);
            if let Some(id) = self.dictionary.get(&swapped) {
                visit(id, 0.7);
            }
            swapped.swap(i - 1, i);
        }
    }

    fn score_words(&self, terms: &[String], now: i64) -> Vec<Match> {
        let count = self.discussions.len();
        let mut scores = vec![Match::default(); count];
        let mut best = vec![Match::default(); count];
        for term in terms {
            best.fill(Match::default());
            self.alternatives(term, |id, quality| {
                let Some(list) = self.lists.get(id as usize) else {
                    return;
                };
                let rarity = 1.0 + ((count + 1) as f64 / (list.len() + 1) as f64).ln() / 3.0;
                for posting in list {
                    let i = posting.discussion as usize;
                    let (weight, comment_at) = match posting.field {
                        Field::Title | Field::Date => (6.0, None),
                        Field::Tag => (5.0, None),
                        Field::Url => (4.0, None),
                        Field::Description => (2.5, None),
                        Field::Comment(at) => (1.5, Some(at)),
                    };
                    let at = comment_at.unwrap_or(self.discussions[i].created_at);
                    let score = weight * rarity * quality * freshness(now, at);
                    if score > best[i].score {
                        best[i] = Match {
                            score,
                            matched: 1,
                            comment_at,
                        };
                    }
                }
            });
            // A prefix and several spelling variants still count as just one query word.
            for (total, hit) in scores.iter_mut().zip(&best) {
                total.score += hit.score;
                total.matched += hit.matched;
                total.comment_at = total.comment_at.max(hit.comment_at);
            }
        }
        scores
    }

    pub fn search(&self, query: &str, now: i64, newest_first: bool, limit: usize) -> Results<'_> {
        self.search_filtered(query, now, newest_first, limit, None)
    }

    pub fn search_filtered(
        &self,
        query: &str,
        now: i64,
        newest_first: bool,
        limit: usize,
        filter: Option<Source>,
    ) -> Results<'_> {
        let query = query.trim();
        if query.is_empty() {
            let home = self.home.iter().map(|&i| &self.discussions[i as usize]);
            return Results::selected(home, limit, filter);
        }
        let address = Address::parse(query);
        if let Some((source, id)) = address.as_ref().and_then(Address::discussion) {
            let doc = self
                .discussions
                .iter()
                .find(|doc| doc.source == source && doc.short_id.eq_ignore_ascii_case(id));
            return Results::selected(doc.into_iter(), limit, filter);
        }
        // A bare ID may exist on both sites. Unknown IDs are still ordinary search terms.
        if query.len() <= 32 && query.bytes().all(|b| b.is_ascii_alphanumeric()) {
            let mut exact: Vec<_> = self
                .discussions
                .iter()
                .filter(|doc| doc.short_id.eq_ignore_ascii_case(query))
                .collect();
            if !exact.is_empty() {
                exact.sort_by_key(|doc| Reverse(doc.created_at));
                return Results::selected(exact.into_iter(), limit, filter);
            }
        }

        let mut terms = Vec::new();
        let tokens: Box<dyn Iterator<Item = String> + '_> = match &address {
            Some(link) => Box::new(link.keywords()),
            None => Box::new(words(query)),
        };
        for word in tokens {
            if !terms.contains(&word) {
                terms.push(word);
                if terms.len() == 16 {
                    break;
                }
            }
        }

        let scores = self.score_words(&terms, now);
        let mut ranked = Vec::new();
        for (discussion, hit) in self.discussions.iter().zip(scores) {
            if !discussion.matches_source(filter) {
                continue;
            }
            let url_priority = match (&address, &discussion.address) {
                (Some(a), Some(b)) => a.priority(b),
                _ => 0,
            };
            if url_priority == 0
                && (hit.matched == 0
                    || hit.matched * 3 < terms.len() * 2
                    || (address.is_some() && hit.matched < terms.len()))
            {
                continue;
            }
            let coverage = hit.matched as f64 / terms.len().max(1) as f64;
            let mut score = hit.score * coverage;
            if url_priority > 0 {
                score += 8.0 * freshness(now, discussion.created_at);
            }
            ranked.push(Ranked {
                discussion,
                url_priority,
                score,
                comment_at: hit.comment_at,
            });
        }
        ranked.sort_unstable_by(|a, b| {
            let newest = b.discussion.created_at.cmp(&a.discussion.created_at);
            if newest_first {
                newest
            } else {
                b.url_priority
                    .cmp(&a.url_priority)
                    .then_with(|| b.score.total_cmp(&a.score))
                    .then(newest)
            }
            .then_with(|| a.discussion.short_id.cmp(&b.discussion.short_id))
            .then_with(|| a.discussion.source.cmp(&b.discussion.source))
        });
        let total = ranked.len();
        let hits = ranked
            .into_iter()
            .take(limit)
            .map(|rank| rank.discussion.hit(rank.comment_at))
            .collect();
        Results { total, hits }
    }
}

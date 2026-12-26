use serde::{Deserialize, Serialize};
use url::{Url, form_urlencoded};

use crate::Source;

pub(crate) fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '+' | '#' | '.' | '-'))
        .map(|s| s.trim_matches(['.', '-']).trim_start_matches(['#', '+']))
        .flat_map(|s| {
            let date = s.len() == 10
                && s.as_bytes()[4] == b'-'
                && s.as_bytes()[7] == b'-'
                && s.bytes().all(|c| c.is_ascii_digit() || c == b'-');
            s.split(move |c| c == '-' && !date)
        })
        .flat_map(|s| {
            let version = s
                .as_bytes()
                .windows(3)
                .any(|w| w[0].is_ascii_digit() && w[1] == b'.' && w[2].is_ascii_digit());
            s.split(move |c| c == '.' && !version)
        })
        .flat_map(split_release)
        .filter(|s| !s.is_empty() && s.len() <= 64)
        .map(|s| {
            if s.eq_ignore_ascii_case("golang") {
                "go".to_owned()
            } else {
                s.to_ascii_lowercase()
            }
        })
        .filter(|s| {
            !matches!(
                s.as_str(),
                "a" | "an"
                    | "and"
                    | "at"
                    | "by"
                    | "for"
                    | "from"
                    | "in"
                    | "is"
                    | "of"
                    | "on"
                    | "or"
                    | "the"
                    | "to"
                    | "with"
                    | "http"
                    | "https"
                    | "www"
            )
        })
}

// Treat "go1.29", "Go 1.29" and "Go v1.29" alike without splitting names such as "sqlite3".
fn split_release(term: &str) -> [&str; 2] {
    if term.contains('.')
        && let Some(start) = term.find(|c: char| c.is_ascii_digit())
    {
        let (name, version) = term.split_at(start);
        if version.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            return [
                if name.eq_ignore_ascii_case("v") {
                    ""
                } else {
                    name
                },
                version,
            ];
        }
    }
    [term, ""]
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Address {
    pub host: String,
    pub resource: String,
}

impl Address {
    pub fn parse(input: &str) -> Option<Self> {
        if !input.contains('.') || input.contains(char::is_whitespace) {
            return None;
        }
        let url = if input.contains("://") {
            Url::parse(input)
        } else {
            Url::parse(&format!("https://{}", input.trim_start_matches('/')))
        }
        .ok()?;
        // URL parsers also accept version numbers like "1.29" as IPv4 addresses.
        let domain = url.domain()?.trim_end_matches('.');
        if !matches!(url.scheme(), "http" | "https") || !domain.contains('.') {
            return None;
        }
        let mut host = domain.strip_prefix("www.").unwrap_or(domain).to_owned();
        if let Some(port) = url.port() {
            host.push_str(&format!(":{port}"));
        }
        let mut resource = url.path().trim_end_matches('/').to_owned();
        let mut params: Vec<_> = url
            .query_pairs()
            .filter(|(key, _)| {
                let key = key.to_ascii_lowercase();
                !key.starts_with("utm_")
                    && !matches!(key.as_str(), "fbclid" | "gclid" | "mc_cid" | "mc_eid")
            })
            .collect();
        if !params.is_empty() {
            params.sort();
            resource.push('?');
            resource.push_str(
                &form_urlencoded::Serializer::new(String::new())
                    .extend_pairs(params)
                    .finish(),
            );
        }
        Some(Self { host, resource })
    }

    pub fn keywords(&self) -> impl Iterator<Item = String> + '_ {
        words(&self.host).chain(words(&self.resource))
    }

    pub fn discussion(&self) -> Option<(Source, &str)> {
        let (path, query) = self
            .resource
            .split_once('?')
            .unwrap_or((&self.resource, ""));
        match self.host.as_str() {
            "lobste.rs" => {
                let id = path.strip_prefix("/s/")?.split('/').next()?;
                (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
                    .then_some((Source::Lobsters, id))
            }
            "news.ycombinator.com" if path == "/item" => {
                let id = query.split('&').find_map(|pair| pair.strip_prefix("id="))?;
                (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
                    .then_some((Source::HackerNews, id))
            }
            _ => None,
        }
    }

    pub fn priority(&self, other: &Self) -> u8 {
        if self == other && !self.resource.is_empty() {
            return 3;
        }
        if self.host == other.host {
            // Prefer a repository and its release pages to unrelated links on the same host.
            let a = self.resource.split('?').next().unwrap_or_default();
            let b = other.resource.split('?').next().unwrap_or_default();
            let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
            if !short.is_empty()
                && long
                    .strip_prefix(short)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            {
                return 2;
            }
            return 1;
        }
        let subdomain = |a: &str, b: &str| a.strip_suffix(b).is_some_and(|s| s.ends_with('.'));
        u8::from(subdomain(&self.host, &other.host) || subdomain(&other.host, &self.host))
    }
}

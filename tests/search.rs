use chrono::DateTime;
use lobsters_search::{
    Index, Source,
    build::{Builder, Story},
};

fn corpus() -> Index {
    let mut builder = Builder::default();
    for file in [
        include_bytes!("fixtures/demo01.json").as_slice(),
        include_bytes!("fixtures/demo02.json"),
        include_bytes!("fixtures/demo03.json"),
        include_bytes!("fixtures/demo04.json"),
    ] {
        builder.add(Story::parse(file).unwrap()).unwrap();
    }
    Index::load(&builder.finish().unwrap()).unwrap()
}

fn at(date: &str) -> i64 {
    DateTime::parse_from_rfc3339(date).unwrap().timestamp()
}

fn ids<'a>(index: &'a Index, query: &str) -> Vec<&'a str> {
    index
        .search(query, at("2026-12-25T06:00:00Z"), false, 10)
        .hits
        .into_iter()
        .map(|hit| hit.short_id)
        .collect()
}

#[test]
fn discussion_ids_and_permalinks_find_the_thread_not_mentions_or_its_article() {
    let mut builder = Builder::default();
    for (id, title, url) in [
        (
            "uxh33q",
            "An appendix about LLMs",
            "https://grug.example/appendix",
        ),
        (
            "other",
            "A mention of uxh33q and 51039205",
            "https://news.ycombinator.com/news",
        ),
    ] {
        let bytes = serde_json::to_vec(&serde_json::json!({
            "short_id": id, "title": title, "url": url, "comments": [],
            "created_at": "2026-12-25T00:00:00Z"
        }))
        .unwrap();
        builder.add(Story::parse(&bytes).unwrap()).unwrap();
    }
    let hn = Story::parse_hacker_news(
        br#"{"id":51039205,"type":"story","time":1798171200,"title":"Ask HN: What are you reading?"}"#,
        51039205,
    ).unwrap().unwrap();
    builder.add(hn).unwrap();
    let index = Index::load(&builder.finish().unwrap()).unwrap();

    for (query, source, id) in [
        ("51039205", Source::HackerNews, "51039205"),
        (
            "https://news.ycombinator.com/item?id=51039205",
            Source::HackerNews,
            "51039205",
        ),
        (
            "news.ycombinator.com/item?p=2&id=51039205#comments",
            Source::HackerNews,
            "51039205",
        ),
        ("uxh33q", Source::Lobsters, "uxh33q"),
        ("  UXH33Q  ", Source::Lobsters, "uxh33q"),
        ("lobste.rs/s/uxh33q/", Source::Lobsters, "uxh33q"),
        (
            "https://lobste.rs/s/uxh33q/grug_brained_ai_developer_llm_appendix",
            Source::Lobsters,
            "uxh33q",
        ),
        (
            "https://lobste.rs/s/uxh33q/old_slug?utm_source=feed#c_123",
            Source::Lobsters,
            "uxh33q",
        ),
    ] {
        for newest in [false, true] {
            let results = index.search(query, 0, newest, 1);
            assert_eq!(results.total, 1, "{query}");
            let hit = &results.hits[0];
            assert_eq!((hit.source, hit.short_id), (source, id), "{query}");
        }
    }
    assert_eq!(ids(&index, "grug.example/appendix"), ["uxh33q"]);
    assert_eq!(ids(&index, "reading"), ["51039205"]);
    assert!(ids(&index, "https://news.ycombinator.com/item?id=51039206").is_empty());
    assert!(ids(&index, "https://lobste.rs/s/51039205").is_empty());
    assert!(ids(&index, "https://example.org/s/uxh33q").is_empty());
    assert!(ids(&index, "uxh33").is_empty());
}

#[test]
fn source_filter_applies_before_counts_and_limits_even_for_shared_ids() {
    let mut builder = Builder::default();
    let mut story = Story::parse(include_bytes!("fixtures/demo01.json")).unwrap();
    story.short_id = "900000001".into();
    builder.add(story).unwrap();
    builder
        .add(Story::parse(include_bytes!("fixtures/demo02.json")).unwrap())
        .unwrap();
    let hn = Story::parse_hacker_news(include_bytes!("fixtures/hn-900000001.json"), 900000001)
        .unwrap()
        .unwrap();
    builder.add(hn).unwrap();
    let index = Index::load(&builder.finish().unwrap()).unwrap();

    for (query, lobsters) in [
        ("", 2),
        ("blood", 2),
        ("blood.example", 2),
        ("900000001", 1),
    ] {
        let both = index.search(query, 0, true, 1);
        assert_eq!(both.total, lobsters + 1, "{query}");
        assert_eq!(both.hits[0].source, Source::HackerNews, "{query}");
        for (source, total) in [(Source::Lobsters, lobsters), (Source::HackerNews, 1)] {
            let results = index.search_filtered(query, 0, true, 1, Some(source));
            assert_eq!(results.total, total, "{query}");
            assert_eq!(results.hits.len(), 1, "{query}");
            assert_eq!(results.hits[0].source, source, "{query}");
        }
    }
    for query in ["demo02", "https://lobste.rs/s/900000001", "bytecode"] {
        let results = index.search_filtered(query, 0, false, 10, Some(Source::HackerNews));
        assert_eq!(results.total, 0, "{query}");
    }
}

#[test]
fn duplicate_story_cannot_redirect_the_homepage_to_an_invalid_entry() {
    let mut builder = Builder::default();
    let story = || Story::parse(include_bytes!("fixtures/demo01.json")).unwrap();
    builder.set_feed(Source::Lobsters, vec!["demo01".to_string()]);
    builder.add(story()).unwrap();
    assert!(builder.add(story()).is_err());
    let index = Index::load(&builder.finish().unwrap()).unwrap();
    assert_eq!(ids(&index, ""), ["demo01"]);
}

#[test]
fn canonical_links_win_over_fresh_domain_hits() {
    let index = corpus();
    assert_eq!(ids(&index, "blood.example"), ["demo01", "demo02"]);
    assert_eq!(
        ids(
            &index,
            "HTTPS://BLOOD.example/internals/?lang=en&branch=main#section"
        ),
        ["demo02", "demo01"]
    );
    assert_eq!(ids(&index, "doc"), ["demo04"]);
}

#[test]
fn shared_hosts_distinguish_link_parameters_and_repository_boundaries() {
    let mut builder = Builder::default();
    for (id, date, path) in [
        ("stable", "2026-10-01", "app?ref=stable"),
        ("edge", "2026-12-10", "app?ref=edge"),
        ("other", "2026-12-25", "apple"),
    ] {
        let bytes = serde_json::to_vec(&serde_json::json!({
            "short_id": id, "title": "Release notes", "comments": [],
            "created_at": format!("{date}T00:00:00Z"),
            "url": format!("https://code.example/team/{path}")
        }))
        .unwrap();
        builder.add(Story::parse(&bytes).unwrap()).unwrap();
    }
    let index = Index::load(&builder.finish().unwrap()).unwrap();
    assert_eq!(
        ids(&index, "code.example/team/app/?ref=stable"),
        ["stable", "edge", "other"]
    );
    assert_eq!(
        ids(&index, "code.example/team/app/releases"),
        ["edge", "stable", "other"]
    );
}

#[test]
fn versions_technical_names_and_typos_survive_the_round_trip() {
    let index = corpus();
    for query in ["golang 1.29", "Go v1.29", "go1.29", "go.dev/doc/go1.29/"] {
        assert_eq!(ids(&index, query), ["demo04"], "{query}");
    }
    for query in ["blood", "blod", "bloof", "blodo"] {
        assert_eq!(
            ids(&index, query),
            ["demo01", "demo02", "demo03"],
            "{query}"
        );
    }
    assert_eq!(ids(&index, "C++"), ["demo03"]);
    assert!(ids(&index, "Go 1.28").is_empty());
    assert!(ids(&index, "Go 3.29").is_empty());
    assert!(ids(&index, "Zig").is_empty());
}

#[test]
fn fields_comments_and_utc_dates_are_searchable_without_exposing_removed_text() {
    let index = corpus();
    assert_eq!(ids(&index, "algebraic effects"), ["demo01"]);
    assert_eq!(ids(&index, "side projects"), ["demo03"]);
    assert_eq!(ids(&index, "plt"), ["demo02"]);
    assert_eq!(ids(&index, "continuations"), ["demo01"]);
    assert_eq!(ids(&index, "2026-12-25"), ["demo01"]);
    assert_eq!(ids(&index, "2026-10-02"), ["demo02"]);
    assert!(ids(&index, "discarded").is_empty());
    assert!(ids(&index, "removed").is_empty());
    let results = index.search("bytecode", at("2026-12-25T06:00:00Z"), false, 1);
    assert_eq!(results.total, 2);
    assert_eq!(results.hits.len(), 1);
    let hit = &results.hits[0];
    assert_eq!(hit.short_id, "demo03");
    assert_eq!(hit.comment_match, Some(at("2026-12-24T08:00:00Z")));
    assert!(hit.domain.is_none());
}

#[test]
fn empty_search_and_explicit_newest_sort_by_story_creation() {
    let index = corpus();
    assert_eq!(ids(&index, " "), ["demo01", "demo04", "demo03", "demo02"]);
    let results = index.search("blood", at("2026-12-25T06:00:00Z"), true, 10);
    assert_eq!(results.hits[1].short_id, "demo03");
}

#[test]
fn story_scores_survive_indexing_and_do_not_replace_relevance_scores() {
    let index = corpus();
    let results = index.search("blood", at("2026-12-25T06:00:00Z"), false, 10);
    assert_eq!(
        results.hits.iter().map(|hit| hit.score).collect::<Vec<_>>(),
        [Some(42), Some(0), Some(-1)]
    );
    assert_eq!(index.search("go", 0, false, 1).hits[0].score, None);
}

#[test]
fn damaged_and_incompatible_files_fail_to_load() {
    assert!(Index::load(b"other format").is_err());
    let mut builder = Builder::default();
    builder
        .add(Story::parse(include_bytes!("fixtures/demo03.json")).unwrap())
        .unwrap();
    let mut bytes = builder.finish().unwrap();
    bytes.pop();
    assert!(Index::load(&bytes).is_err());
}

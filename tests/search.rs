use chrono::DateTime;
use lobsters_search::{
    Index,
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

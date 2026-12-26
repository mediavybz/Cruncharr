use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::test_support::{Answer, Seen, StandIn};

const VISITOR: &str = r#"{"access_token":"visitor","expires_in":300}"#;

/// Crunchyroll for a visitor who is not signed in.
fn crunchyroll(answer: impl Fn(&Seen) -> Answer + Send + Sync + 'static) -> StandIn {
    StandIn::new(move |request| match request.path.as_str() {
        "/auth/v1/token" => Answer::ok(VISITOR),
        _ => answer(request),
    })
}

fn ids(series: &[Series]) -> Vec<&str> {
    series.iter().map(|series| series.id.as_str()).collect()
}

fn page(total: usize, ids: &[&str]) -> Answer {
    let items: Vec<_> = ids
        .iter()
        .map(|id| format!(r#"{{"id":"{id}","title":"{id}"}}"#))
        .collect();
    Answer::ok(format!(
        r#"{{"total":{total},"data":[{}]}}"#,
        items.join(",")
    ))
}

#[tokio::test]
async fn visitors_can_open_a_series() {
    let service = crunchyroll(|request| match request.path.as_str() {
        "/content/v2/cms/series/GYZJ43JMR" => Answer::ok(
            r#"{"data":[{"id":"GYZJ43JMR","title":"Slime",
                "images":{"poster_tall":[[{"width":480,"source":"tall.jpg"}]]}}]}"#,
        ),
        "/content/v2/cms/series/GYZJ43JMR/seasons" => Answer::ok(
            r#"{"data":[{"id":"S2","title":"Slime Season 2","season_number":9},
                        {"id":"OVA","title":"Slime OVAs","season_number":3}]}"#,
        ),
        _ => Answer::missing(),
    });
    let found = service
        .catalog()
        .search("https://www.crunchyroll.com/series/GYZJ43JMR/slime")
        .await;
    let series = &found.unwrap()[0];
    assert_eq!(series.cover_art_url.as_deref(), Some("tall.jpg"));
    let numbers: Vec<_> = series
        .seasons
        .iter()
        .map(|season| season.season_number)
        .collect();
    assert_eq!(numbers, [2, 0]);
    let requests = service.seen();
    let catalog = requests
        .iter()
        .filter(|request| request.path.starts_with("/content"));
    for request in catalog {
        assert_eq!(request.method, "GET");
        assert_eq!(request.header("authorization"), "Bearer visitor");
        assert_eq!(request.query["preferred_audio_language"], "ja-JP");
    }
}

#[tokio::test]
async fn a_failure_is_not_shown_as_an_empty_result() {
    let service = crunchyroll(|_| Answer::new(500, ""));
    let catalog = service.catalog();
    assert!(catalog.search("example").await.is_err());
    assert!(catalog.browse(None).await.is_err());
    assert!(catalog.series_episodes("GYZJ43JMR").await.is_err());
    assert!(catalog.seasonal("fall", "2026", None).await.is_err());
}

#[tokio::test]
async fn a_link_to_a_missing_series_finds_nothing() {
    let service = crunchyroll(|_| Answer::missing());
    assert_eq!(service.catalog().search("GYZJ43JMR").await.unwrap(), []);
}

#[tokio::test]
async fn a_search_reads_on_until_the_exact_title_turns_up() {
    let service = crunchyroll(|request| {
        let title = if request.query["start"] == "400" {
            "Wanted"
        } else {
            "Other"
        };
        Answer::ok(format!(
            r#"{{"data":[{{"type":"series","count":5000,"items":[{{"id":"{}{title}","title":"{title}"}}]}}]}}"#,
            request.query["start"]
        ))
    });
    let found = service.catalog().search("wanted").await.unwrap();
    assert_eq!((found.len(), found[0].id.as_str()), (5, "400Wanted"));
}

#[tokio::test]
async fn the_whole_catalog_has_series_and_films_once() {
    let service = crunchyroll(|request| {
        // Crunchyroll may send fewer than it was asked for.
        match (
            request.query["type"].as_str(),
            request.query["start"].as_str(),
        ) {
            ("series", "0") => page(3, &["A", "B"]),
            ("series", "2") => page(3, &["C"]),
            ("movie_listing", "0") => page(2, &["B", "FILM"]),
            _ => Answer::missing(),
        }
    });
    let catalog = service.catalog();
    let (first, second) =
        tokio::join!(catalog.browse(Some("en-US")), catalog.browse(Some("en-US")));
    assert_eq!(ids(&first.unwrap()), ["A", "B", "C", "FILM"]);
    second.unwrap();
    let loads = |service: &StandIn| {
        service
            .paths()
            .iter()
            .filter(|path| path.ends_with("/browse"))
            .count()
    };
    assert_eq!(loads(&service), 3);
    catalog.browse(Some("de-DE")).await.unwrap();
    assert_eq!(loads(&service), 6);
}

#[tokio::test]
async fn a_part_of_the_catalog_is_not_taken_for_all_of_it() {
    let repeated = crunchyroll(|_| page(5, &["A", "B"]));
    assert!(repeated.catalog().browse(None).await.is_err());

    let failing = Arc::new(AtomicUsize::new(0));
    let requests = failing.clone();
    let service = crunchyroll(move |request| {
        let number = requests.fetch_add(1, Ordering::Relaxed);
        match request.query["start"].as_str() {
            "0" => page(2, &["A"]),
            _ if number == 1 => Answer::new(500, ""),
            _ => page(2, &["B"]),
        }
    });
    let catalog = service.catalog();
    assert!(catalog.browse(None).await.is_err());
    assert_eq!(ids(&catalog.browse(None).await.unwrap()), ["A", "B"]);
}

#[tokio::test]
async fn only_a_version_that_is_gone_is_left_out() {
    let service = crunchyroll(|request| match request.path.rsplit('/').next().unwrap() {
        "EPISODE" => Answer::ok(
            r#"{"data":[{"id":"EPISODE","versions":[
                {"guid":"JP","audio_locale":"ja-JP","original":true},
                {"guid":"GONE","audio_locale":"en-US"},
                {"guid":"GOOD","audio_locale":"en-US"},
                {"guid":"BUSY","audio_locale":"en-US"}]}]}"#,
        ),
        "GOOD" => page(1, &["GOOD"]),
        "BUSY" => Answer::new(503, ""),
        "JP" => panic!("a language that is listed once needs no check"),
        _ => Answer::missing(),
    });
    let episode = service.catalog().episode("EPISODE", None).await.unwrap();
    let versions = episode.versions.unwrap();
    let guids: Vec<_> = versions
        .iter()
        .map(|version| version.guid.as_str())
        .collect();
    assert_eq!(guids, ["JP", "GOOD", "BUSY"]);
}

#[tokio::test]
async fn releases_are_read_until_they_are_too_old() {
    let service = crunchyroll(|request| {
        let start: usize = request.query["start"].parse().unwrap();
        let day = if start == 0 {
            "2026-10-21"
        } else {
            "2026-10-01"
        };
        let items: Vec<_> = (0..100)
            .map(|n| {
                format!(
                    r#"{{"id":"{}","episode_metadata":{{"premium_available_date":"{day}T0{}:00:00Z"}}}}"#,
                    start + n,
                    n % 10
                )
            })
            .collect();
        Answer::ok(format!(r#"{{"total":9999,"data":[{}]}}"#, items.join(",")))
    });
    let since = "2026-10-19T00:00:00Z".parse().ok();
    let releases = service
        .catalog()
        .releases("en-us", 2000, since)
        .await
        .unwrap();
    assert_eq!(releases.len(), 400);
    assert_eq!(releases[0].id, "9");
    let requests = service.seen();
    let first = requests
        .iter()
        .find(|request| request.path.ends_with("/browse"))
        .unwrap();
    assert_eq!(first.query["force_locale"], "en-US");
}

#[tokio::test]
async fn a_season_is_listed_from_both_sources() {
    let service = crunchyroll(
        |request| match (request.host.as_str(), request.path.as_str()) {
            ("graphql.anilist.co", _) => Answer::ok(
                r#"{"data":{"Page":{"pageInfo":{"hasNextPage":false},"media":[
                {"id":1,"title":{"english":"Zebra"},"description":"<i>Stripes</i>","episodes":12,
                 "startDate":{"year":2026,"month":10,"day":4},
                 "externalLinks":[{"site":"Crunchyroll","url":"http://www.crunchyroll.com/zebra"}]},
                {"id":2,"title":{"romaji":"Apple"},
                 "externalLinks":[{"site":"Crunchyroll","url":"https://www.crunchyroll.com/series/APPLE/x"}]},
                {"id":3,"title":{"english":"Elsewhere"},"externalLinks":[]}]}}}"#,
            ),
            ("www.crunchyroll.com", "/zebra") => Answer::new(301, "")
                .with("location", "http://www.crunchyroll.com/series/ZEBRA/zebra"),
            ("www.crunchyroll.com", _) => Answer::ok(""),
            _ => {
                assert_eq!(request.query["seasonal_tag"], "fall-2026");
                page(2, &["ZEBRA", "Mango"])
            }
        },
    );
    let lineup = service
        .catalog()
        .seasonal("Fall", "2026", None)
        .await
        .unwrap();
    assert_eq!(ids(&lineup), ["APPLE", "Mango", "ZEBRA"]);
    let zebra = &lineup[2];
    assert_eq!(zebra.description.as_deref(), Some("Stripes"));
    assert_eq!(zebra.start_date.as_deref(), Some("2026-10-04"));
}

#[tokio::test]
async fn watching_is_reported_only_for_an_account() {
    let service = crunchyroll(|_| Answer::ok(""));
    assert!(service.catalog().mark_watched("EPISODE").await.is_err());
    assert!(!service
        .paths()
        .iter()
        .any(|path| path.contains("mark_as_watched")));
}

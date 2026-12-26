use serde_json::json;

use super::*;
use crate::test_support::crunchyroll::{season, FakeCrunchyroll, Show};
use crate::test_support::{Answer, StandIn};

const TITLE: &str = "We, Without Wings - under the innocent sky";
const FRIEND: (&str, &str) = ("E1", "A New Friend");
const JOURNEY: (&str, &str) = ("E2", "The Journey");

/// One show on Crunchyroll that has another title in Sonarr.
struct Fixture {
    service: StandIn,
    crunchyroll: FakeCrunchyroll,
    sonarr: Arc<Sonarr>,
    series: Arc<Vec<Series>>,
}

fn series(id: i32, tvdb_id: i32, title: &str) -> Series {
    Series {
        id,
        tvdb_id,
        title: title.into(),
        ..Series::default()
    }
}

/// The titles of the episodes in Sonarr are those of the series with the id 858.
fn fixture() -> Fixture {
    let show = Show::new("SHOW", TITLE, vec![season("S", 1, &[FRIEND, JOURNEY])]);
    let crunchyroll = FakeCrunchyroll::new(vec![show]);
    let shows = crunchyroll.clone();
    let service = StandIn::new(move |request| match request.path.as_str() {
        "/api/v3/series" => Answer::ok(
            r#"[{"id":858,"tvdbId":247971,"title":"We Without Wings"},
                {"id":859,"tvdbId":99999,"title":"We Without Wings (2026)"}]"#,
        ),
        "/api/v3/series/lookup" => Answer::ok("[]"),
        "/api/v3/episode" => {
            let titles = match request.query["seriesId"].as_str() {
                "858" => [FRIEND.1, JOURNEY.1],
                _ => ["Something", "Different"],
            };
            Answer::ok(
                json!([{"id": 1, "title": titles[0]}, {"id": 2, "title": titles[1]}]).to_string(),
            )
        }
        _ => shows.answer(request),
    });
    Fixture {
        sonarr: service.sonarr(),
        crunchyroll,
        service,
        series: Arc::new(vec![series(858, 247971, "We Without Wings")]),
    }
}

impl Fixture {
    fn path(&self) -> PathBuf {
        self.service.dir.path().join("identities.json")
    }

    /// The library after a restart of the app.
    fn open(&self) -> Arc<Library> {
        let catalog = self.service.catalog();
        let identities = Identities::new(self.sonarr.clone(), catalog.clone());
        let sonarr = self.sonarr.clone();
        Arc::new(Library::new(
            sonarr,
            Arc::new(identities),
            catalog,
            self.path(),
        ))
    }

    /// What is known before anything is checked.
    fn restored(&self) -> Verified {
        let library = self.open();
        library.known.lock().unwrap().checked = Some(Instant::now());
        library.verified(&self.series)
    }

    /// What is known after a check.
    async fn check(&self) -> Verified {
        let library = self.open();
        library.verified(&self.series);
        library.finished().await;
        library.verified(&self.series)
    }

    /// How often episodes were compared.
    fn comparisons(&self) -> usize {
        let paths = self.service.paths();
        paths
            .iter()
            .filter(|path| path.ends_with("/seasons/S/episodes"))
            .count()
    }

    fn change_known(&self, change: impl Fn(&mut serde_json::Value)) {
        let mut known = serde_json::from_slice(&std::fs::read(self.path()).unwrap()).unwrap();
        change(&mut known);
        std::fs::write(self.path(), known.to_string()).unwrap();
    }
}

#[tokio::test]
async fn a_result_is_known_after_a_restart() {
    let fixture = fixture();
    assert_eq!(fixture.check().await.matches["SHOW"], 858);
    let restored = fixture.restored();
    assert_eq!(restored.matches["SHOW"], 858);
    assert!(!restored.is_checking && restored.pending.is_empty());
    let saved = std::fs::read_to_string(fixture.path()).unwrap();
    let key = fixture.service.config.get().sonarr.api_key.clone().unwrap();
    assert!(!saved.contains(&format!("\"{key}\"")));

    fixture.check().await;
    assert_eq!(fixture.comparisons(), 1);
}

#[tokio::test]
async fn the_page_does_not_wait_for_a_check() {
    let fixture = fixture();
    let library = fixture.open();
    assert!(library.verified(&fixture.series).is_checking);
    assert!(library.verified(&fixture.series).is_checking);
    library.finished().await;
    let verified = library.verified(&fixture.series);
    assert!(!verified.is_checking);
    assert_eq!(verified.matches["SHOW"], 858);
    let browsed = fixture.service.seen().into_iter();
    let browsed =
        browsed.filter(|request| request.query.get("type").is_some_and(|t| t == "series"));
    assert_eq!(browsed.count(), 1, "only one check at a time");
}

#[tokio::test]
async fn another_sonarr_or_series_needs_a_new_check() {
    let mut fixture = fixture();
    fixture.check().await;
    let known = fixture.series.clone();
    for changed in [Vec::new(), vec![series(858, 1, "We Without Wings")]] {
        fixture.series = Arc::new(changed);
        assert!(fixture.restored().matches.is_empty());
    }
    fixture.series = known;
    let change = |config: &mut crate::config::Config| {
        config.sonarr.api_key = Some("different".into());
        Ok(())
    };
    fixture.service.config.update(change).unwrap();
    assert!(fixture.restored().matches.is_empty());
}

#[tokio::test]
async fn a_change_in_sonarr_keeps_a_match_until_it_was_checked_again() {
    let mut fixture = fixture();
    fixture.check().await;
    let remake = series(859, 99999, "We Without Wings (2026)");
    fixture.series = Arc::new(vec![fixture.series[0].clone(), remake]);
    let library = fixture.open();
    let carried_over = library.verified(&fixture.series);
    assert_eq!(carried_over.matches["SHOW"], 858);
    assert_eq!(carried_over.pending, ["SHOW"]);

    // Now the episodes are those of another show, so the match was wrong.
    let other = season("S", 1, &[("E1", "Neither"), ("E2", "Nor")]);
    fixture.crunchyroll.shows().list[0].seasons = vec![other];
    library.finished().await;
    let checked = library.verified(&fixture.series);
    assert!(checked.matches.is_empty() && checked.pending.is_empty());
    assert_eq!(fixture.comparisons(), 2);
    // The answer "no" is remembered too, until Sonarr has something new.
    fixture.check().await;
    assert_eq!(fixture.comparisons(), 2);
    fixture.series = Arc::new(fixture.series[..1].to_vec());
    fixture.check().await;
    assert_eq!(fixture.comparisons(), 3);
}

#[tokio::test]
async fn an_old_match_stays_visible_while_it_cannot_be_checked() {
    let fixture = fixture();
    fixture.check().await;
    fixture
        .change_known(|known| known["matches"]["SHOW"]["expires"] = json!("2000-01-01T00:00:00Z"));
    assert_eq!(fixture.restored().matches["SHOW"], 858);

    fixture.crunchyroll.shows().broken = vec!["/episodes".into()];
    let checked = fixture.check().await;
    assert_eq!(checked.matches["SHOW"], 858);
    assert_eq!(checked.pending, ["SHOW"]);
    assert!(checked.is_unavailable);
    assert_eq!(checked.failures[0].title, TITLE);
}

#[tokio::test]
async fn the_number_of_files_does_not_matter() {
    let mut fixture = fixture();
    fixture.check().await;
    let mut series = fixture.series[0].clone();
    series.statistics = Some(crate::sonarr::Statistics::default());
    fixture.series = Arc::new(vec![series]);
    let restored = fixture.restored();
    assert!(restored.matches.contains_key("SHOW") && restored.pending.is_empty());
}

#[tokio::test]
async fn a_missing_catalog_does_not_cost_any_match() {
    let fixture = fixture();
    fixture.check().await;
    fixture.crunchyroll.shows().broken = vec!["/browse".into()];
    let checked = fixture.check().await;
    assert!(checked.is_unavailable);
    assert_eq!(checked.matches["SHOW"], 858);

    fixture.crunchyroll.shows().broken.clear();
    fixture.crunchyroll.shows().list.clear();
    let checked = fixture.check().await;
    assert!(checked.is_unavailable);
    assert_eq!(checked.matches["SHOW"], 858);
}

#[tokio::test]
async fn one_show_that_cannot_be_checked_does_not_affect_the_others() {
    let fixture = fixture();
    let exact = Show::new("EXACT", "We Without Wings", vec![season("X", 1, &[FRIEND])]);
    fixture.crunchyroll.shows().list.push(exact);
    fixture.crunchyroll.shows().broken = vec!["/seasons/S/episodes".into()];
    let checked = fixture.check().await;
    assert_eq!(checked.matches, HashMap::from([("EXACT".to_owned(), 858)]));
    assert_eq!(checked.pending, ["SHOW"]);
    let failed: Vec<_> = checked
        .failures
        .iter()
        .map(|f| f.series_id.as_str())
        .collect();
    assert_eq!(failed, ["SHOW"]);
}

#[test]
fn what_the_earlier_app_saved_is_looked_for_again() {
    let earlier = r#"{"Version":3,"ConnectionKey":"a","LibraryKey":"b","Matches":{}}"#;
    let known: Known = serde_json::from_str(earlier).unwrap();
    assert!(known.connection.is_empty() && known.matches.is_empty());
}

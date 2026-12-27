use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use super::*;
use crate::test_support::crunchyroll::{season, FakeCrunchyroll, Show};
use crate::test_support::sonarr::{series, FakeSonarr};
use crate::test_support::{Answer, Seen, StandIn};

const EPISODE: &str = r#"[{"id":1,"seasonNumber":1,"episodeNumber":1,"title":null,
    "hasFile":true,"airDateUtc":"2026-01-02T03:04:05Z"}]"#;

/// Answers with the result of `answer` for the first request, the second and so on.
fn in_turn(answer: impl Fn(usize) -> Answer + Send + Sync + 'static) -> StandIn {
    let count = AtomicUsize::new(0);
    StandIn::new(move |_| answer(count.fetch_add(1, Ordering::Relaxed) + 1))
}

/// Lets time pass for everything that is kept.
fn age(sonarr: &Sonarr, time: Duration) {
    let mut kept = sonarr.kept.lock().unwrap();
    for fetched in kept.episodes.values_mut().flatten() {
        fetched.at -= time;
    }
}

#[test]
fn the_address_follows_the_settings() {
    let address = |use_ssl, url_base: &str| {
        Connection::new(&config::Sonarr {
            host: Some("sonarr.test".into()),
            port: 8989,
            use_ssl,
            url_base: Some(url_base.into()),
            ..config::Sonarr::default()
        })
        .address
    };
    assert_eq!(address(false, ""), "http://sonarr.test:8989/api/v3");
    assert_eq!(
        address(true, "/sonarr/"),
        "https://sonarr.test:8989/sonarr/api/v3"
    );
}

#[tokio::test]
async fn the_connection_test_says_what_is_wrong() {
    let service = StandIn::new(|request| match request.header("x-api-key") {
        "key" => Answer::ok(r#"{"version":"4.0.9"}"#),
        "other" => Answer::missing(),
        _ => Answer::new(401, ""),
    });
    let sonarr = service.sonarr();
    let test = async |key: &str, host: &str| {
        let mut settings = service.config.get().sonarr.clone();
        settings.api_key = Some(key.into());
        settings.host = Some(host.into());
        sonarr.test(&settings).await
    };
    let connected = test("key", "127.0.0.1").await;
    assert_eq!(connected.unwrap(), "Connected to Sonarr 4.0.9.");
    let wrong_key = test("wrong", "127.0.0.1").await;
    assert_eq!(
        wrong_key.unwrap_err(),
        "Invalid API key (401 Unauthorized)."
    );
    assert!(test("other", "127.0.0.1")
        .await
        .unwrap_err()
        .contains("URL Base"));
    assert_eq!(
        test("", "127.0.0.1").await.unwrap_err(),
        "API key is not configured."
    );
    assert_eq!(
        test("key", " ").await.unwrap_err(),
        "Host is not configured."
    );
}

#[tokio::test]
async fn requests_at_the_same_time_are_sent_once() {
    let service = StandIn::new(|_| Answer::ok(EPISODE));
    let sonarr = service.sonarr();
    let read = || sonarr.episodes(10, Age::Status);
    let (a, b, c) = tokio::join!(read(), read(), read());
    assert_eq!(a.unwrap()[0].id, 1);
    assert!(b.unwrap()[0].has_file);
    assert_eq!(c.unwrap()[0].title, "");
    assert_eq!(service.seen().len(), 1);
    let request = &service.seen()[0];
    assert_eq!(request.path, "/api/v3/episode");
    assert_eq!(request.query["seriesId"], "10");
    assert_eq!(request.header("x-api-key"), "key");
}

#[tokio::test]
async fn the_file_status_is_kept_for_two_minutes() {
    let service = StandIn::new(|_| Answer::ok(EPISODE));
    let sonarr = service.sonarr();
    let mut requests = Vec::new();
    for (wanted, minutes) in [
        (Age::Status, 0),
        (Age::Status, 1),
        (Age::Now, 0),
        (Age::Status, 3),
        (Age::Names, 9),
        (Age::Names, 11),
    ] {
        age(&sonarr, Duration::from_secs(minutes * 60));
        sonarr.episodes(7, wanted).await.unwrap();
        requests.push(service.seen().len());
    }
    assert_eq!(requests, [1, 1, 2, 3, 3, 4]);
    sonarr.forget();
    sonarr.episodes(7, Age::Names).await.unwrap();
    assert_eq!(service.seen().len(), 5);
}

#[tokio::test]
async fn a_short_failure_is_tried_again() {
    let service = in_turn(|count| match count {
        1 => Answer::new(502, ""),
        _ => Answer::ok(EPISODE),
    });
    let sonarr = service.sonarr();
    assert_eq!(sonarr.episodes(1, Age::Names).await.unwrap().len(), 1);
    assert_eq!(service.seen().len(), 2);
}

#[tokio::test]
async fn an_outage_is_reported_but_names_stay_known() {
    let service = in_turn(|count| match count {
        1 => Answer::ok(EPISODE),
        _ => Answer::new(503, ""),
    });
    let sonarr = service.sonarr();
    sonarr.episodes(10, Age::Status).await.unwrap();
    assert!(sonarr.episodes(10, Age::Now).await.is_err());
    let requests = service.seen().len();
    assert_eq!(requests, 1 + ATTEMPTS as usize);
    // The other series do not have to wait for Sonarr too.
    assert!(sonarr.episodes(11, Age::Status).await.is_err());
    assert!(sonarr.library().await.is_err());
    assert_eq!(service.seen().len(), requests);
    age(&sonarr, NAMES_LAST);
    assert_eq!(sonarr.episodes(10, Age::Names).await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_refused_key_is_not_an_empty_library() {
    let service = StandIn::new(|_| Answer::new(401, ""));
    let sonarr = service.sonarr();
    let failure = sonarr.library().await.unwrap_err();
    assert_eq!(failure.status, Some(StatusCode::UNAUTHORIZED));
    assert_eq!(service.seen().len(), 1);
}

#[tokio::test]
async fn another_sonarr_does_not_get_the_answers_of_the_first() {
    let service = StandIn::new(|_| Answer::ok(EPISODE));
    let sonarr = service.sonarr();
    sonarr.episodes(1, Age::Names).await.unwrap();
    let change = |config: &mut config::Config| {
        config.sonarr.api_key = Some("another".into());
        Ok(())
    };
    service.config.update(change).unwrap();
    sonarr.episodes(1, Age::Names).await.unwrap();
    assert_eq!(service.seen().len(), 2);
}

/// What the identity of a show turns out to be, if Sonarr answers like this. Each video lasts 93
/// minutes. The request for one of them does not say what it is about.
async fn resolve(
    (title, description): (&str, &str),
    episodes: &[(&str, &str)],
    answer: impl Fn(&Seen) -> Answer + Send + Sync + 'static,
) -> (Result<Option<i32>, Failure>, StandIn) {
    let mut season = season("S", 1, episodes);
    for episode in &mut season.episodes {
        episode["duration_ms"] = json!(93 * 60_000);
        episode["description"] = json!(description);
    }
    let shows = FakeCrunchyroll::new(vec![Show::new("CR", title, vec![season])]);
    let service = StandIn::new(move |request| match request.path.starts_with("/api/v3/") {
        true => answer(request),
        false => shows.answer(request),
    });
    let identities = Identities::new(service.sonarr(), service.catalog());
    let wanted = crate::catalog::Episode {
        id: episodes
            .first()
            .map_or_else(String::new, |(id, _)| (*id).into()),
        series_id: Some("CR".into()),
        series_title: title.into(),
        ..Default::default()
    };
    let resolve = || async {
        let found = identities.resolve_show_of(&wanted).await;
        found.map(|series| series.map(|series| series.id))
    };
    let (first, _, _) = tokio::join!(resolve(), resolve(), resolve());
    (first, service)
}

#[tokio::test]
async fn episodes_tell_two_editions_apart() {
    const WITCHBLADES: &str = r#"[{"id":1,"tvdbId":79072,"title":"Witchblade"},
                                  {"id":2,"tvdbId":79473,"title":"Witchblade (2006)"}]"#;
    for (are_equal, expected) in [(false, Some(2)), (true, None)] {
        let answer = move |request: &Seen| match request.path.as_str() {
            "/api/v3/episode" if are_equal || request.query["seriesId"] == "2" => {
                Answer::ok(r#"[{"id":1,"title":"Bewilderment"},{"id":2,"title":"Defiance"}]"#)
            }
            "/api/v3/episode" => {
                Answer::ok(r#"[{"id":3,"title":"Parallax"},{"id":4,"title":"Conundrum"}]"#)
            }
            _ => Answer::ok(WITCHBLADES),
        };
        let episodes = [("E1", "Bewilderment"), ("E2", "Defiance")];
        let (found, _) = resolve(("Witchblade", ""), &episodes, answer).await;
        assert_eq!(found.unwrap(), expected);
    }
}

#[tokio::test]
async fn a_film_is_confirmed_by_the_special_of_its_show() {
    for (special, runtime, expected) in [
        ("Movie: The Dark Hero", 93, Some(262)),
        ("The Dark Hero - Theater Manners", 2, None),
    ] {
        let answer = move |request: &Seen| match request.path.as_str() {
            "/api/v3/episode" => Answer::ok(
                json!([{"id": 1, "seasonNumber": 1, "title": "End and Beginning", "runtime": 24},
                       {"id": 11, "seasonNumber": 0, "title": special, "runtime": runtime}])
                .to_string(),
            ),
            _ => Answer::ok(r#"[{"id":262,"tvdbId":294002,"title":"Overlord"}]"#),
        };
        let film = "Overlord: The Dark Hero";
        let (found, _) = resolve((film, ""), &[("FILM", film)], answer).await;
        assert_eq!(found.unwrap(), expected);
    }
}

#[tokio::test]
async fn a_film_that_does_not_name_its_show_is_found_by_its_description() {
    // "Monster" is a series too, but Sonarr does not know its episodes yet.
    let about = "Before he was an inmate at Deadman Wonderland, Senji fought a monster.";
    let special = "Wielder of the Red Knife";
    for (description, special, expected) in [
        (about, special, Some(894)),
        (about, "Behind the Scenes", None),
        ("Senji was a police officer.", special, None),
    ] {
        let answer = move |request: &Seen| match request.path.as_str() {
            "/api/v3/episode" if request.query["seriesId"] == "492" => Answer::ok("[]"),
            "/api/v3/episode" => Answer::ok(
                json!([{"id": 1, "seasonNumber": 0, "title": special, "runtime": 90}]).to_string(),
            ),
            "/api/v3/series/lookup" => {
                Answer::ok(r#"[{"id":0,"tvdbId":251332,"title":"The Dark Red Eleven"}]"#)
            }
            _ => Answer::ok(
                r#"[{"id":894,"tvdbId":248482,"title":"Deadman Wonderland"},
                    {"id":492,"tvdbId":74599,"title":"Monster"}]"#,
            ),
        };
        let film = "The Red Knife Wielder";
        // Crunchyroll lists the dub as another version of it.
        let versions = [("JA", film), ("EN", "The Red Knife Wielder (English Dub)")];
        let (found, _) = resolve((film, description), &versions, answer).await;
        assert_eq!(found.unwrap(), expected, "{description} {special}");
    }
}

fn haganai(request: &Seen) -> Answer {
    Answer::ok(match request.path.as_str() {
        "/api/v3/episode" => r#"[{"id":1,"title":"A New Friend"},{"id":2,"title":"The Journey"}]"#,
        _ => r#"[{"id":312,"tvdbId":251908,"title":"Haganai: I Don't Have Many Friends"}]"#,
    })
}

#[tokio::test]
async fn episodes_are_compared_once_for_everybody_who_asks() {
    let episodes = [("E1", "A New Friend"), ("E2", "The Journey")];
    let (found, service) = resolve(("Haganai", ""), &episodes, haganai).await;
    assert_eq!(found.unwrap(), Some(312));
    let paths = service.paths();
    for path in [
        "/api/v3/series/lookup",
        "/api/v3/episode",
        "/content/v2/cms/seasons/S/episodes",
    ] {
        assert_eq!(
            paths.iter().filter(|seen| *seen == path).count(),
            1,
            "{path}"
        );
    }
}

#[tokio::test]
async fn a_similar_title_alone_is_not_enough() {
    let (found, _) = resolve(("Haganai", ""), &[("E1", "Orchestra Concert")], haganai).await;
    assert_eq!(found.unwrap(), None);
}

#[tokio::test]
async fn what_could_not_be_compared_is_not_known() {
    let answer = |request: &Seen| match request.path.as_str() {
        "/api/v3/episode" => Answer::new(401, ""),
        _ => haganai(request),
    };
    let episodes = [("E1", "A New Friend"), ("E2", "The Journey")];
    assert!(resolve(("Haganai", ""), &episodes, answer).await.0.is_err());
    assert!(resolve(("Haganai", ""), &[], haganai).await.0.is_err());
}

fn with_library(fake: &FakeSonarr) -> (StandIn, Arc<Sonarr>) {
    fake.state().library.push(series());
    let service = StandIn::with(&FakeCrunchyroll::default(), fake);
    let sonarr = service.sonarr();
    (service, sonarr)
}

#[tokio::test]
async fn a_search_whose_answer_got_lost_is_not_sent_twice() {
    let fake = FakeSonarr::default();
    let (_service, sonarr) = with_library(&fake);
    fake.state().loses_answer = true;
    assert!(sonarr.search(42, &[102]).await.is_err());
    sonarr.search(42, &[102]).await.unwrap();
    assert_eq!(fake.state().commands.len(), 1);
    sonarr.search(42, &[103]).await.unwrap();
    assert_eq!(fake.state().commands.len(), 2);
    // An old search says nothing about today.
    fake.state().commands[0]["queued"] = json!("2026-10-13T14:05:00Z");
    sonarr.search(42, &[102]).await.unwrap();
    assert_eq!(fake.state().commands.len(), 3);
}

#[tokio::test]
async fn a_file_in_the_folder_of_the_series_only_has_to_be_noticed() {
    let fake = FakeSonarr::default();
    let (_service, sonarr) = with_library(&fake);
    let path = "/library/The Example/Season 01/file.mkv";
    sonarr.import(path, 42, 101).await.unwrap();
    let expected = json!({"name": "RescanSeries", "seriesId": 42});
    assert_eq!(fake.state().written("POST command"), [&expected]);
}

#[tokio::test]
async fn the_progress_of_an_import() {
    let fake = FakeSonarr::default();
    let (_service, sonarr) = with_library(&fake);
    let command = sonarr.import("/incoming/file.mkv", 42, 101).await.unwrap();
    for (status, expected) in [
        ("started", Import::Running),
        ("completed", Import::Completed),
        ("aborted", Import::Failed),
    ] {
        fake.state().commands[0]["status"] = json!(status);
        assert_eq!(sonarr.import_progress(command).await.unwrap(), expected);
    }
    assert_eq!(sonarr.import_progress(999).await.unwrap(), Import::Failed);
}

#[tokio::test]
async fn a_new_series_takes_the_usual_profile_and_folder() {
    let fake = FakeSonarr::default();
    let (service, sonarr) = with_library(&fake);
    fake.state().found = vec![json!({"tvdbId": 200, "title": "Another", "id": 0,
                                     "seasons": [{"seasonNumber": 1, "monitored": true}]})];
    assert_eq!(sonarr.add_series(100).await.unwrap().id, 42);
    assert!(
        fake.state().writes.is_empty(),
        "the series is there already"
    );

    sonarr.add_series(200).await.unwrap();
    let added = fake.state().written("POST series")[0].clone();
    assert_eq!(added["qualityProfileId"], 9);
    assert_eq!(added["rootFolderPath"], "/library");
    assert_eq!(added["monitored"], false);
    assert_eq!(added["seasons"][0]["monitored"], false);
    assert_eq!(added["addOptions"]["monitor"], "none");
    assert_eq!(added["addOptions"]["searchForMissingEpisodes"], false);

    let choose = |config: &mut config::Config| {
        config.sonarr.quality_profile_id = 5;
        Ok(())
    };
    service.config.update(choose).unwrap();
    fake.state().library.clear();
    let failure = sonarr.add_series(200).await.unwrap_err();
    assert!(failure.to_string().contains("quality profile"), "{failure}");
}

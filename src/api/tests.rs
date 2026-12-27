//! Requests against the whole server, with stand-ins for Crunchyroll and Sonarr.

use axum::body::Body;
use axum::http::request::Builder;
use axum::http::Request;
use serde_json::{json, Value};
use tower::ServiceExt;

use super::*;
use crate::logs::LogStore;
use crate::server::assemble;
use crate::test_support::crunchyroll::{season, FakeCrunchyroll, Show};
use crate::test_support::sonarr::FakeSonarr;
use crate::test_support::StandIn;

const EPISODES: [(&str, &str); 2] = [
    ("GEPISODE1", "An Adventure with Character 1"),
    ("GEPISODE2", "An Adventure with Character 2"),
];

struct Fixture {
    service: StandIn,
    sonarr: FakeSonarr,
    state: AppState,
}

async fn fixture(has_premium: bool) -> Fixture {
    let show = Show::new(
        "GSHOW1",
        "The Example",
        vec![season("GSEASON1", 1, &EPISODES)],
    );
    let crunchyroll = FakeCrunchyroll::new(vec![show]);
    crunchyroll.shows().has_premium = has_premium;
    let sonarr = FakeSonarr::default();
    let service = StandIn::with(&crunchyroll, &sonarr);
    if has_premium {
        service.sign_in();
    }
    let state = assemble(service.config.clone(), LogStore::default()).unwrap();
    state.session.start().await;
    Fixture {
        service,
        sonarr,
        state,
    }
}

impl Fixture {
    async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.send(Request::get(path), Body::empty()).await
    }

    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.send(Request::post(path), Body::from(body.to_string()))
            .await
    }

    async fn send(&self, request: Builder, body: Body) -> (StatusCode, Value) {
        let request = request
            .header("host", "localhost")
            .header("content-type", "application/json")
            .body(body)
            .unwrap();
        let app = router(self.state.clone(), Guards::from_env());
        let answer = app.oneshot(request).await.unwrap();
        let status = answer.status();
        let content = axum::body::to_bytes(answer.into_body(), usize::MAX).await;
        (status, serde_json::from_slice(&content.unwrap()).unwrap())
    }

    fn uses_sonarr(&self, change: impl FnOnce(&mut crate::config::Sonarr)) {
        self.service.sonarr();
        let changed = self.service.config.update(|config| {
            change(&mut config.sonarr);
            Ok(())
        });
        changed.unwrap();
    }
}

#[tokio::test]
async fn the_number_of_an_episode_is_kept_as_it_is_shown() {
    let fixture = fixture(true).await;
    let wanted = json!({
        "episodeId": "GDECIMAL1", "episode": "24.9", "episodeNumber": 0, "seasonNumber": 2,
        "title": "Digression: Hinata Sakaguchi",
    });
    let (status, answer) = fixture.post("/api/v1/queue", wanted).await;
    assert_eq!((status, &answer["added"]), (StatusCode::OK, &json!(true)));
    let queued = &fixture.state.queue.view().items[0].episode;
    assert_eq!(queued.episode.as_deref(), Some("24.9"));
    assert_eq!((queued.episode_number, queued.season_number), (0, 2));
}

#[tokio::test]
async fn an_episode_that_waits_already_teaches_nothing_about_languages() {
    let fixture = fixture(true).await;
    let wanted =
        json!({"episodeId": "GEPISODE1", "selectedDubs": ["en-US"], "selectedSubs": ["en-US"]});
    let (_, first) = fixture.post("/api/v1/queue", wanted.clone()).await;
    let languages = fixture.state.languages.clone();
    let counts = || serde_json::to_value(languages.learned()).unwrap();
    let before = counts();
    let (_, second) = fixture.post("/api/v1/queue", wanted).await;
    assert_eq!(second["added"], false);
    assert_eq!(second["queueItemId"], first["queueItemId"]);
    assert_eq!(second["state"], "Queued");
    assert_eq!(counts(), before);
}

#[tokio::test]
async fn without_premium_sonarr_gets_the_request() {
    let fixture = fixture(false).await;
    let wanted = json!({"episodeId": "GEPISODE1"});
    let (status, _) = fixture.post("/api/v1/queue", wanted.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    fixture.uses_sonarr(|sonarr| sonarr.search_without_premium = true);
    let (_, answer) = fixture.post("/api/v1/queue", wanted).await;
    assert_eq!(answer["destination"], "sonarr");
    assert!(fixture.state.queue.view().items.is_empty());
}

#[tokio::test]
async fn sonarr_has_to_know_the_show_before_a_download() {
    let fixture = fixture(true).await;
    fixture.uses_sonarr(|sonarr| sonarr.auto_add_series = true);
    let (_, answer) = fixture
        .post("/api/v1/queue", json!({"episodeId": "GEPISODE1"}))
        .await;
    assert_eq!(answer["destination"], "cruncharr");
    assert_eq!(fixture.sonarr.state().library.len(), 1);

    fixture.sonarr.state().is_down = true;
    let (status, _) = fixture
        .post("/api/v1/queue", json!({"episodeId": "GEPISODE2"}))
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(fixture.state.queue.view().items.len(), 1);
}

#[tokio::test]
async fn the_user_is_asked_if_sonarr_does_not_know_the_show() {
    let fixture = fixture(true).await;
    fixture.uses_sonarr(|sonarr| sonarr.auto_add_series = true);
    fixture.sonarr.state().found.clear();
    let mut wanted = json!({"episodeId": "GEPISODE1"});
    let (status, question) = fixture.post("/api/v1/queue", wanted.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(question["candidates"], json!([]));
    assert!(question["seriesTitle"].is_string());
    assert!(fixture.state.queue.view().items.is_empty());

    wanted["withoutSonarr"] = json!(true);
    let (_, answer) = fixture.post("/api/v1/queue", wanted).await;
    assert_eq!(answer["message"], "Added to queue");
    assert!(fixture.sonarr.state().writes.is_empty());
}

#[tokio::test]
async fn a_file_in_sonarr_is_only_replaced_if_the_user_wants_that() {
    for replaces in [false, true] {
        let fixture = fixture(true).await;
        fixture.uses_sonarr(|sonarr| sonarr.auto_add_series = true);
        fixture.sonarr.state().with_file.insert(101);
        let set = fixture.service.config.update(|config| {
            config.download.replace_existing_files = replaces;
            Ok(())
        });
        set.unwrap();
        let (_, answer) = fixture
            .post("/api/v1/queue", json!({"episodeId": "GEPISODE1"}))
            .await;
        assert_eq!(answer["added"], replaces);
        assert_eq!(
            fixture.state.queue.view().items.len(),
            usize::from(replaces)
        );
        assert!(fixture.sonarr.state().written("POST command").is_empty());
    }
}

#[tokio::test]
async fn the_user_can_correct_a_match_with_sonarr() {
    let fixture = fixture(true).await;
    fixture.uses_sonarr(|sonarr| sonarr.auto_add_series = true);
    let (_, answer) = fixture
        .post("/api/v1/queue", json!({"episodeId": "GEPISODE1"}))
        .await;
    assert_eq!(answer["added"], true);
    let (_, series) = fixture.get("/api/v1/sonarr/series").await;
    assert_eq!(series[0]["title"], "The Example");
    let (_, episodes) = fixture.get("/api/v1/sonarr/series/42/episodes").await;
    assert_eq!(
        (&episodes[2]["id"], &episodes[2]["episodeNumber"]),
        (&json!(103), &json!(3))
    );

    let path = "/api/v1/history/episode/GSHOW1/GSEASON1/GEPISODE1/sonarr";
    let (status, _) = fixture.post(path, json!({"id": 103})).await;
    assert_eq!(status, StatusCode::OK);
    let show = || async { fixture.get("/api/v1/history/series/GSHOW1").await.1 };
    let episode = &show().await["seasons"][0]["episodes"][0];
    assert_eq!(
        (&episode["sonarrEpisodeId"], &episode["sonarrMatchChosen"]),
        (&json!("103"), &json!(true))
    );

    let path = "/api/v1/history/series/GSHOW1/sonarr";
    let (status, _) = fixture.post(path, json!({"id": 1})).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    fixture.post(path, json!({"id": null})).await;
    let changed = show().await;
    assert_eq!(
        (&changed["sonarrSeriesId"], &changed["sonarrMatchChosen"]),
        (&Value::Null, &json!(true))
    );
    fixture.post(path, json!({"automatic": true})).await;
    assert_eq!(show().await["sonarrSeriesId"], "42");
}

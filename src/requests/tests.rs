use serde_json::{json, Value};

use super::*;
use crate::config::Config;
use crate::history::Choice;
use crate::test_support::crunchyroll::{season, FakeCrunchyroll, Show};
use crate::test_support::sonarr::{series, FakeSonarr};
use crate::test_support::StandIn;

const EPISODES: [(&str, &str); 3] = [
    ("E1", "An Adventure with Character 1"),
    ("E2", "An Adventure with Character 2"),
    ("E3", "An Adventure with Character 3"),
];

struct Fixture {
    service: StandIn,
    crunchyroll: FakeCrunchyroll,
    fake: FakeSonarr,
    sonarr: Arc<Sonarr>,
    history: Arc<History>,
    requests: Requests,
}

fn fixture() -> Fixture {
    let show = Show::new("SHOW", "The Example", vec![season("S1", 1, &EPISODES)]);
    let crunchyroll = FakeCrunchyroll::new(vec![show]);
    let fake = FakeSonarr::default();
    let service = StandIn::with(&crunchyroll, &fake);
    let sonarr = service.sonarr();
    let catalog = service.catalog();
    let history = service.history_with(sonarr.clone(), catalog.clone());
    let output = service.dir.path().to_string_lossy().into_owned();
    let change = |config: &mut Config| {
        config.download.output_dir = output;
        config.sonarr.download_path = "/incoming".into();
        config.sonarr.unmonitor_premium_requests = true;
        Ok(())
    };
    service.config.update(change).unwrap();
    Fixture {
        requests: open(&service, &sonarr, &history),
        service,
        crunchyroll,
        fake,
        sonarr,
        history,
    }
}

fn open(service: &StandIn, sonarr: &Arc<Sonarr>, history: &Arc<History>) -> Requests {
    let catalog = service.catalog();
    let identities = Arc::new(Identities::new(sonarr.clone(), catalog.clone()));
    let config = service.config.clone();
    Requests::new(config, sonarr.clone(), identities, catalog, history.clone())
}

fn episode(id: &str) -> Episode {
    Episode {
        id: id.into(),
        ..Episode::default()
    }
}

impl Fixture {
    /// The requests after a restart of the app.
    fn reopened(&self) -> Requests {
        open(&self.service, &self.sonarr, &self.history)
    }

    fn holds(&self, release_after: i64, give_up_after: i64) -> Holds {
        let config = self.service.config.clone();
        let mut holds = Holds::new(config, self.sonarr.clone(), self.history.clone());
        let (release, give_up) = (release_after, give_up_after);
        holds.set_limits(TimeDelta::minutes(release), TimeDelta::minutes(give_up));
        holds
    }

    async fn prepare(&self, id: &str, premium: bool) -> Result<Prepared, Refused> {
        self.requests.prepare(&mut episode(id), premium, None).await
    }

    /// The show is in Sonarr, and its episodes are matched.
    async fn with_matched_show() -> Self {
        let fixture = fixture();
        fixture.fake.state().library.push(series());
        fixture.prepare("E1", true).await.unwrap();
        fixture.history.link_episodes("SHOW", false).await.unwrap();
        fixture
    }

    /// A finished download.
    async fn register(&self, episode: &str, file: &str) {
        let path = self.path(file);
        let registered = self.requests.register_import("SHOW", episode, &path).await;
        registered.unwrap();
    }

    fn path(&self, file: &str) -> PathBuf {
        self.service.dir.path().join("Example").join(file)
    }

    fn commands(&self) -> Vec<Value> {
        let state = self.fake.state();
        state.written("POST command").into_iter().cloned().collect()
    }

    async fn request(&self) -> Request {
        let mut requests = self.requests.status().await.unwrap();
        assert_eq!(requests.len(), 1);
        requests.remove(0)
    }

    fn has_file(&self, position: usize) -> bool {
        let show = self.history.show("SHOW").unwrap().unwrap();
        let has_file = show.episodes().nth(position).unwrap().sonarr_has_file;
        has_file
    }
}

fn ids(ids: &[&str]) -> HashSet<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

#[tokio::test]
async fn with_premium_the_show_is_added_but_never_searched() {
    let fixture = fixture();
    let mut wanted = episode("E1");
    let prepared = fixture
        .requests
        .prepare(&mut wanted, true, None)
        .await
        .unwrap();
    assert_eq!(prepared.status, "Waiting for Cruncharr downloads");
    assert!(!prepared.is_in_sonarr);
    assert_eq!(wanted.series_id.as_deref(), Some("SHOW"));
    assert_eq!(wanted.title, EPISODES[0].1);
    fixture.requests.synchronize().await.unwrap();

    assert_eq!(fixture.fake.state().written("POST series").len(), 1);
    assert_eq!(fixture.commands(), Vec::<Value>::new());
    assert_eq!(fixture.history.shows().unwrap()[0].sonarr_id, Some(42));
}

#[tokio::test]
async fn a_known_series_keeps_everything_but_its_monitoring() {
    for unmonitor in [true, false] {
        let fixture = fixture();
        fixture.fake.state().library.push(series());
        let change = |config: &mut Config| {
            config.sonarr.unmonitor_premium_requests = unmonitor;
            Ok(())
        };
        fixture.service.config.update(change).unwrap();
        fixture.prepare("E1", true).await.unwrap();
        let state = fixture.fake.state();
        assert!(state.written("POST series").is_empty());
        assert_eq!(state.library[0]["monitored"], !unmonitor);
        assert_eq!(state.library[0]["qualityProfileId"], 9);
        assert_eq!(state.library[0]["tags"], json!([7]));
    }
}

#[tokio::test]
async fn an_episode_that_sonarr_has_is_not_downloaded_again() {
    for replace in [false, true] {
        let fixture = fixture();
        fixture.fake.state().with_file.insert(101);
        let change = |config: &mut Config| {
            config.download.replace_existing_files = replace;
            Ok(())
        };
        fixture.service.config.update(change).unwrap();
        let prepared = fixture.prepare("E1", true).await.unwrap();
        assert_eq!(prepared.is_in_sonarr, !replace);
        assert!(!fixture.prepare("E2", true).await.unwrap().is_in_sonarr);
    }
}

#[tokio::test]
async fn without_premium_sonarr_searches_once_for_what_is_missing() {
    let fixture = fixture();
    fixture.fake.state().with_file.insert(101);
    fixture.prepare("E1", false).await.unwrap();
    fixture.prepare("E2", false).await.unwrap();
    assert_eq!(fixture.request().await.pending_episodes.len(), 2);
    fixture.requests.synchronize().await.unwrap();

    let expected = json!({"name": "EpisodeSearch", "episodeIds": [102]});
    assert_eq!(fixture.commands(), [expected]);
    assert!(fixture.has_file(0) && !fixture.has_file(1));

    let reopened = fixture.reopened();
    let prepared = reopened
        .prepare(&mut episode("E2"), false, None)
        .await
        .unwrap();
    assert_eq!(prepared.status, "Already requested in Sonarr");
    reopened.synchronize().await.unwrap();
    assert_eq!(fixture.commands().len(), 1);
    assert!(reopened.status().await.unwrap()[0]
        .pending_episodes
        .is_empty());
}

#[tokio::test]
async fn several_episodes_at_once_add_their_show_once() {
    let fixture = fixture();
    let (a, b, c) = tokio::join!(
        fixture.prepare("E1", false),
        fixture.prepare("E2", false),
        fixture.prepare("E3", false)
    );
    assert!(a.is_ok() && b.is_ok() && c.is_ok());
    assert_eq!(fixture.fake.state().written("POST series").len(), 1);
    assert_eq!(fixture.request().await.pending_episodes.len(), 3);
}

#[tokio::test]
async fn the_user_chooses_between_two_editions() {
    let fixture = fixture();
    let remake = json!({"tvdbId": 200, "title": "The Example (2006)", "year": 2006});
    fixture.fake.state().found.push(remake);
    let Err(Refused::Ambiguous(candidates)) = fixture.prepare("E1", true).await else {
        panic!("both editions could be meant");
    };
    let candidates: Vec<_> = candidates.iter().map(|c| (c.tvdb_id, c.year)).collect();
    assert_eq!(candidates, [(100, 2020), (200, 2006)]);
    assert!(fixture.fake.state().writes.is_empty());

    let chosen = fixture
        .requests
        .prepare(&mut episode("E1"), true, Some(200))
        .await;
    chosen.unwrap();
    assert_eq!(fixture.history.shows().unwrap()[0].tvdb_id, Some(200));
}

/// Sonarr has the show only under a name that says nothing about it.
fn with_another_name() -> Fixture {
    let fixture = fixture();
    let mut other = series();
    other["title"] = json!("Unrelated Words");
    let mut state = fixture.fake.state();
    state.library.push(other);
    state.found.clear();
    drop(state);
    fixture
}

#[tokio::test]
async fn the_user_tells_which_show_it_is_if_no_name_fits() {
    let fixture = with_another_name();
    let refused = fixture.prepare("E1", true).await;
    assert!(matches!(refused, Err(Refused::Unknown)), "{refused:?}");

    let mut wanted = episode("E1");
    let chosen = fixture.requests.prepare(&mut wanted, true, Some(100)).await;
    assert!(!chosen.unwrap().lacks_match);
    let sonarr_id = || fixture.history.show("SHOW").unwrap().unwrap().sonarr_id;
    assert_eq!(sonarr_id(), Some(42));
    // The choice also counts for the next episode, and after everything is matched again.
    fixture.prepare("E2", true).await.unwrap();
    fixture.history.link_shows(true).await.unwrap();
    assert_eq!(sonarr_id(), Some(42));
}

#[tokio::test]
async fn it_is_said_if_sonarr_has_the_show_but_not_the_episode() {
    let fixture = Fixture::with_matched_show().await;
    let special = json!({"id": "SPECIAL", "title": "Never seen in Sonarr", "episode_number": 9});
    fixture.crunchyroll.shows().list[0].seasons[0]
        .episodes
        .push(special);
    let requests = fixture.reopened();
    let lacks_match = async |id| {
        let prepared = requests.prepare(&mut episode(id), true, None).await;
        prepared.unwrap().lacks_match
    };
    fixture.history.refresh("SHOW", None).await.unwrap();
    assert!(lacks_match("SPECIAL").await);
    assert!(!lacks_match("E1").await);
}

#[tokio::test]
async fn a_show_that_sonarr_does_not_have_can_be_left_out() {
    let fixture = with_another_name();
    let mut wanted = episode("E1");
    fixture.requests.leave_out(&mut wanted).await.unwrap();
    assert_eq!(wanted.series_id.as_deref(), Some("SHOW"));
    assert!(fixture.history.is_kept_out_of_sonarr(&wanted).unwrap());
    assert!(fixture.fake.state().writes.is_empty());
}

#[tokio::test]
async fn a_series_is_never_added_twice() {
    // The answer to the first request got lost.
    let lost = fixture();
    lost.fake.state().loses_answer = true;
    lost.prepare("E1", true).await.unwrap();
    assert_eq!(lost.fake.state().library.len(), 1);

    // The user added the series after Sonarr was read.
    let late = fixture();
    assert!(late.sonarr.library().await.unwrap().is_empty());
    late.fake.state().library.push(series());
    late.prepare("E1", false).await.unwrap();
    assert!(late.fake.state().written("POST series").is_empty());
}

#[tokio::test]
async fn an_outage_refuses_the_request() {
    let fixture = fixture();
    fixture.fake.state().is_down = true;
    let refused = fixture.prepare("E1", true).await;
    assert!(matches!(refused, Err(Refused::Failed(_))));
    assert!(fixture.requests.status().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_finished_download_is_imported() {
    let fixture = fixture();
    fixture.prepare("E1", true).await.unwrap();
    fixture.register("E1", "episode.mkv").await;
    assert_eq!(fixture.requests.importing().await, Ok(ids(&["E1"])));
    fixture.requests.synchronize().await.unwrap();
    let command = &fixture.commands()[0];
    assert_eq!(command["name"], "ManualImport");
    assert_eq!(command["importMode"], "Copy");
    let file = &command["files"][0];
    assert_eq!(file["seriesId"], 42);
    assert_eq!(file["episodeIds"], json!([101]));
    assert_eq!(file["path"], "/incoming/Example/episode.mkv");
    assert_eq!(file["languages"][0]["name"], "Japanese");

    // The import goes on after a restart.
    fixture.fake.state().commands[0]["status"] = json!("completed");
    fixture.fake.state().with_file.insert(101);
    let reopened = fixture.reopened();
    reopened.synchronize().await.unwrap();
    assert_eq!(fixture.commands().len(), 1);
    let request = &reopened.status().await.unwrap()[0];
    assert!(request.pending_imports.is_empty());
    assert_eq!(request.episode_file_count, 1);
    assert!(fixture.has_file(0));
}

#[tokio::test]
async fn a_file_without_a_match_does_not_hold_back_the_others() {
    let fixture = Fixture::with_matched_show().await;
    fixture.register("UNLISTED", "special.mkv").await;
    fixture.register("E2", "episode.mkv").await;
    fixture.requests.synchronize().await.unwrap();
    assert_eq!(fixture.commands().len(), 1);
    assert_eq!(
        fixture.commands()[0]["files"][0]["episodeIds"],
        json!([102])
    );
    let request = fixture.request().await;
    assert_eq!(request.pending_imports.len(), 2);

    fixture.fake.state().commands[0]["status"] = json!("completed");
    fixture.requests.retry_now();
    fixture.requests.synchronize().await.unwrap();
    let waiting: Vec<_> = fixture
        .request()
        .await
        .pending_imports
        .into_keys()
        .collect();
    assert_eq!(waiting, [fixture.path("special.mkv").to_string_lossy()]);
}

#[tokio::test]
async fn it_is_said_what_a_file_waits_for() {
    let fixture = Fixture::with_matched_show().await;
    let unlisted = json!({"id": "UNLISTED", "title": "Never seen in Sonarr", "episode_number": 9});
    fixture.crunchyroll.shows().list[0].seasons[0]
        .episodes
        .push(unlisted);
    fixture.register("UNLISTED", "special.mkv").await;
    fixture.requests.synchronize().await.unwrap();
    let error = fixture.request().await.last_error.unwrap();
    assert!(error.starts_with("Waiting for a confirmed"), "{error}");
}

#[tokio::test]
async fn a_file_that_sonarr_has_already_is_finished() {
    let fixture = Fixture::with_matched_show().await;
    fixture.register("UNLISTED", "special.mkv").await;
    fixture.fake.state().file_paths = vec!["/incoming/Example/special.mkv".into()];
    fixture.requests.synchronize().await.unwrap();
    assert!(fixture.commands().is_empty());
    let request = fixture.request().await;
    assert!(request.pending_imports.is_empty() && request.last_error.is_none());
}

#[tokio::test]
async fn a_dub_is_imported_as_the_episode_in_history() {
    let fixture = Fixture::with_matched_show().await;
    let dub = json!({"id": "E1-EN", "title": "Dubbed", "episode_number": 1, "versions": [
        {"guid": "E1", "audio_locale": "ja-JP"}, {"guid": "E1-EN", "audio_locale": "en-US"}]});
    fixture.crunchyroll.shows().list[0].seasons[0]
        .episodes
        .push(dub);
    fixture.register("E1-EN", "dub.mkv").await;
    fixture.requests.synchronize().await.unwrap();
    assert_eq!(
        fixture.commands()[0]["files"][0]["episodeIds"],
        json!([101])
    );
    assert_eq!(fixture.request().await.last_error, None);
}

#[tokio::test]
async fn an_import_that_failed_is_tried_again_after_a_restart() {
    let fixture = fixture();
    fixture.prepare("E1", true).await.unwrap();
    fixture.register("E1", "episode.mkv").await;
    fixture.requests.synchronize().await.unwrap();
    fixture.fake.state().commands[0]["status"] = json!("failed");
    fixture.reopened().synchronize().await.unwrap();
    let request = &fixture.reopened().status().await.unwrap()[0];
    assert_eq!(
        request.pending_imports.values().collect::<Vec<_>>(),
        [&None]
    );
    let error = request.last_error.as_deref().unwrap();
    assert!(error.contains("could not import"), "{error}");
}

#[tokio::test]
async fn what_keeps_failing_is_tried_less_and_less() {
    let fixture = fixture();
    fixture.fake.state().rejects_import = true;
    fixture.prepare("E1", true).await.unwrap();
    fixture.register("E1", "episode.mkv").await;
    for expected in [1, 2, 4, 8] {
        fixture.requests.synchronize().await.unwrap();
        let request = fixture.request().await;
        let error = request.last_error.unwrap();
        assert!(error.contains("No audio tracks detected"), "{error}");
        let wait = request.retry_after_utc - Utc::now();
        assert_eq!((wait.num_seconds() as f64 / 60.0).round() as i64, expected);
        // As if the time had passed.
        let mut requests = fixture.requests.requests.lock().await;
        requests.as_mut().unwrap()[0].retry_after_utc = DateTime::UNIX_EPOCH;
    }
    fixture.requests.synchronize().await.unwrap();
    let attempts = || fixture.fake.state().written("POST manualimport").len();
    let before = attempts();
    fixture.requests.synchronize().await.unwrap();
    assert_eq!(attempts(), before, "it is not time yet");
    assert!(fixture.commands().is_empty());

    fixture.fake.state().rejects_import = false;
    fixture.requests.retry_now();
    fixture.requests.synchronize().await.unwrap();
    let request = fixture.request().await;
    assert_eq!(
        (request.last_error, request.consecutive_failures),
        (None, 0)
    );
}

#[test]
fn the_wait_doubles_up_to_an_hour() {
    let minutes: Vec<_> = (1..=8)
        .map(|failures| retry_delay(failures).num_minutes())
        .collect();
    assert_eq!(minutes, [1, 2, 4, 8, 16, 32, 60, 60]);
}

#[test]
fn sonarr_sees_only_files_of_the_download_folder() {
    let folder = std::path::absolute("downloads").unwrap();
    let map = |path: &str, sonarr: &str| path_in_sonarr(&folder.join(path), &folder, sonarr);
    assert_eq!(
        map("Show/1.mkv", "/incoming/"),
        Ok("/incoming/Show/1.mkv".into())
    );
    assert!(map("../elsewhere.mkv", "/incoming").is_err());
    let unmapped = folder.join("1.mkv").to_string_lossy().into_owned();
    assert_eq!(map("1.mkv", ""), Ok(unmapped));
}

#[tokio::test]
async fn a_series_that_was_removed_is_not_added_again_by_itself() {
    let fixture = Fixture::with_matched_show().await;
    fixture.register("E1", "episode.mkv").await;
    fixture.fake.state().library.clear();
    fixture.sonarr.forget();
    fixture.requests.synchronize().await.unwrap();
    let error = fixture.request().await.last_error.unwrap();
    assert!(error.contains("was removed from Sonarr"), "{error}");
    assert!(fixture.fake.state().written("POST series").is_empty());
}

#[tokio::test]
async fn history_is_only_saved_when_a_status_changed() {
    let fixture = Fixture::with_matched_show().await;
    let path = fixture.service.dir.path().join("history.json");
    fixture.history.refresh_file_status().await.unwrap();
    std::fs::remove_file(&path).unwrap();
    fixture.history.refresh_file_status().await.unwrap();
    assert!(!path.exists());
    fixture.fake.state().with_file.insert(101);
    fixture.history.refresh_file_status().await.unwrap();
    assert!(path.exists() && fixture.has_file(0));
}

#[tokio::test]
async fn damaged_requests_are_not_overwritten() {
    let fixture = fixture();
    let path = fixture.service.dir.path().join("sonarr-requests.json");
    for damaged in ["{broken", r#"[{"SeriesId":"SHOW"}]"#] {
        std::fs::write(&path, damaged).unwrap();
        let requests = fixture.reopened();
        assert!(requests
            .prepare(&mut episode("E1"), true, None)
            .await
            .is_err());
        assert!(requests.synchronize().await.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), damaged);
    }
}

#[tokio::test]
async fn a_queued_episode_is_left_alone_until_it_is_imported() {
    let fixture = Fixture::with_matched_show().await;
    let holds = fixture.holds(0, 24 * 60);
    holds.update(ids(&["E1"]), ids(&[])).await.unwrap();
    assert_eq!(fixture.fake.state().monitoring(false), [&json!([101])]);

    fixture.register("E1", "episode.mkv").await;
    let importing = async || fixture.requests.importing().await.unwrap();
    holds.update(ids(&[]), importing().await).await.unwrap();
    assert!(fixture.fake.state().monitoring(true).is_empty());

    fixture.requests.synchronize().await.unwrap();
    fixture.fake.state().commands[0]["status"] = json!("completed");
    fixture.requests.synchronize().await.unwrap();
    // A restart must not forget which episodes have to be monitored again.
    let holds = fixture.holds(0, 24 * 60);
    holds.update(ids(&[]), importing().await).await.unwrap();
    assert_eq!(fixture.fake.state().monitoring(true), [&json!([101])]);
    assert!(fixture.fake.state().unmonitored.is_empty());
    holds.update(ids(&[]), ids(&[])).await.unwrap();
    assert_eq!(fixture.fake.state().monitoring(true).len(), 1);
}

#[tokio::test]
async fn a_download_that_failed_is_released_after_a_while() {
    let fixture = Fixture::with_matched_show().await;
    let holds = fixture.holds(10, 24 * 60);
    holds.update(ids(&["E1"]), ids(&[])).await.unwrap();
    holds.update(ids(&[]), ids(&[])).await.unwrap();
    assert!(fixture.fake.state().monitoring(true).is_empty());
    let later = fixture.holds(0, 24 * 60);
    later.update(ids(&[]), ids(&[])).await.unwrap();
    assert_eq!(fixture.fake.state().monitoring(true).len(), 1);
}

#[tokio::test]
async fn an_import_that_never_ends_does_not_hold_for_ever() {
    let fixture = Fixture::with_matched_show().await;
    let holds = fixture.holds(0, 24 * 60);
    holds.update(ids(&["E1"]), ids(&[])).await.unwrap();
    holds.update(ids(&[]), ids(&["E1"])).await.unwrap();
    assert!(fixture.fake.state().monitoring(true).is_empty());
    let later = fixture.holds(0, 0);
    later.update(ids(&[]), ids(&["E1"])).await.unwrap();
    assert_eq!(fixture.fake.state().monitoring(true), [&json!([101])]);
}

#[tokio::test]
async fn what_the_user_does_not_monitor_stays_that_way() {
    let fixture = Fixture::with_matched_show().await;
    fixture.fake.state().unmonitored.insert(101);
    let holds = fixture.holds(0, 0);
    holds.update(ids(&["E1"]), ids(&[])).await.unwrap();
    holds.update(ids(&[]), ids(&[])).await.unwrap();
    assert!(fixture
        .fake
        .state()
        .written("PUT episode/monitor")
        .is_empty());
}

#[tokio::test]
async fn an_episode_that_is_gone_does_not_keep_the_others() {
    let fixture = Fixture::with_matched_show().await;
    let holds = fixture.holds(0, 0);
    holds.update(ids(&["E1", "E2"]), ids(&[])).await.unwrap();
    assert_eq!(fixture.fake.state().unmonitored, BTreeSet::from([101, 102]));
    fixture.fake.state().removed.insert(101);
    holds.update(ids(&[]), ids(&[])).await.unwrap();
    assert_eq!(fixture.fake.state().unmonitored, BTreeSet::from([101]));
    let writes = fixture.fake.state().writes.len();
    fixture
        .holds(0, 0)
        .update(ids(&[]), ids(&[]))
        .await
        .unwrap();
    assert_eq!(fixture.fake.state().writes.len(), writes);
}

#[tokio::test]
async fn an_episode_is_held_even_if_sonarr_does_not_answer_at_first() {
    let fixture = Fixture::with_matched_show().await;
    let holds = fixture.holds(0, 0);
    fixture.fake.state().rejects_monitoring = true;
    let queued = || ids(&["E1", "E2"]);
    assert!(holds.update(queued(), ids(&[])).await.is_err());
    fixture.fake.state().rejects_monitoring = false;
    fixture.fake.state().removed.insert(101);
    holds.update(queued(), ids(&[])).await.unwrap();
    assert_eq!(fixture.fake.state().unmonitored, BTreeSet::from([102]));

    let writes = fixture.fake.state().writes.len();
    holds.update(queued(), ids(&[])).await.unwrap();
    assert_eq!(fixture.fake.state().writes.len(), writes);
}

#[tokio::test]
async fn turning_the_setting_off_releases_everything() {
    let fixture = Fixture::with_matched_show().await;
    let holds = fixture.holds(0, 0);
    holds.update(ids(&["E1"]), ids(&[])).await.unwrap();
    let change = |config: &mut Config| {
        config.sonarr.unmonitor_premium_requests = false;
        Ok(())
    };
    fixture.service.config.update(change).unwrap();
    holds.update(ids(&["E1"]), ids(&[])).await.unwrap();
    assert!(fixture.fake.state().unmonitored.is_empty());
}

#[tokio::test]
async fn a_file_goes_to_the_series_that_the_user_chooses() {
    let fixture = Fixture::with_matched_show().await;
    let mut other = series();
    other["id"] = json!(43);
    other["tvdbId"] = json!(200);
    other["title"] = json!("Another Name");
    fixture.fake.state().library.push(other);
    fixture.sonarr.forget();
    fixture.register("E1", "episode.mkv").await;
    let choose = |choice| fixture.requests.choose_series("SHOW", choice);
    choose(Choice::This(43)).await.unwrap();
    fixture.requests.synchronize().await.unwrap();
    let file = &fixture.commands()[0]["files"][0];
    assert_eq!(
        (&file["seriesId"], &file["episodeIds"]),
        (&json!(43), &json!([101]))
    );

    // The next episode is requested in the same series.
    let show = || fixture.history.show("SHOW").unwrap().unwrap().sonarr_id;
    fixture.prepare("E2", true).await.unwrap();
    assert_eq!(
        (show(), fixture.request().await.sonarr_series_id),
        (Some(43), 43)
    );

    choose(Choice::Nothing).await.unwrap();
    assert!(fixture.requests.status().await.unwrap().is_empty());
    assert!(fixture.prepare("E2", false).await.is_err());
    assert_eq!(show(), None);
}

use chrono::TimeDelta;
use serde_json::{json, Value};

use super::missing::missing;
use super::*;
use crate::config::Config;
use crate::crunchyroll::{Release, ReleaseDetails};
use crate::downloads::{Downloader, MemoryBudget, Report, Work, Workload};
use crate::history::{Download, Languages, Overrides};
use crate::sonarr::Identities;
use crate::test_support::crunchyroll::{season, FakeCrunchyroll, Show};
use crate::test_support::sonarr::{series, FakeSonarr};
use crate::test_support::StandIn;
use crate::webhook::WebhookSender;

/// The queue never starts in these tests, so everything in it waits.
struct NoDownloads;

impl Downloader for NoDownloads {
    fn download(self: Arc<Self>, _: catalog::Episode, _: Report) -> Work {
        unreachable!("the queue is not running")
    }
}

struct Fixture {
    service: StandIn,
    crunchyroll: FakeCrunchyroll,
    sonarr: FakeSonarr,
    scheduler: Scheduler,
}

fn fixture() -> Fixture {
    let fixture = without_premium();
    fixture.crunchyroll.shows().has_premium = true;
    fixture.service.sign_in();
    fixture.restarted()
}

fn without_premium() -> Fixture {
    let show = Show::new("SHOW", "The Example", vec![season("S1", 1, &[])]);
    let crunchyroll = FakeCrunchyroll::new(vec![show]);
    let sonarr = FakeSonarr::default();
    let service = StandIn::with(&crunchyroll, &sonarr);
    service
        .config
        .update(|config| {
            config.history.lang = "en-US".into();
            Ok(())
        })
        .unwrap();
    let fixture = Fixture {
        scheduler: open(&service),
        service,
        crunchyroll,
        sonarr,
    };
    fixture.release("OLD", &["ja-JP"]);
    fixture
}

fn open(service: &StandIn) -> Scheduler {
    let config = service.config.clone();
    let session = service.session();
    let catalog = Arc::new(Catalog::new(service.http(), session.clone()));
    let sonarr = Arc::new(crate::sonarr::Sonarr::new(config.clone()).unwrap());
    let history = service.history_with(sonarr.clone(), catalog.clone());
    let identities = Arc::new(Identities::new(sonarr.clone(), catalog.clone()));
    let requests = Requests::new(
        config.clone(),
        sonarr,
        identities,
        catalog.clone(),
        history.clone(),
    );
    let notifier = Notifier::new(config.clone(), WebhookSender::new().unwrap());
    let notifier = Arc::new(notifier);
    let workload = Workload::new(config.clone(), MemoryBudget::default());
    let queue = Queue::open(
        config.clone(),
        Arc::new(NoDownloads),
        notifier.clone(),
        Arc::new(workload),
    );
    Scheduler::open(Services {
        config,
        session,
        catalog,
        history,
        queue: Arc::new(queue),
        requests: Arc::new(requests),
        notifier,
    })
}

impl Fixture {
    fn restarted(self) -> Self {
        Self {
            scheduler: open(&self.service),
            ..self
        }
    }

    fn set(&self, change: impl FnOnce(&mut Config)) {
        let update = |config: &mut Config| {
            change(config);
            Ok(())
        };
        self.service.config.update(update).unwrap();
    }

    /// Crunchyroll has another episode, or another dub of a known one.
    fn release(&self, id: &str, dubs: &[&str]) {
        let mut shows = self.crunchyroll.shows();
        let episodes = &mut shows.list[0].seasons[0].episodes;
        episodes.retain(|episode| episode["id"] != id);
        let number = episodes.len() + 1;
        let versions: Vec<_> = dubs.iter().zip(0..).map(|(dub, position)| {
            let guid = if position == 0 { id.to_owned() } else { format!("{id}-{dub}") };
            json!({"audio_locale": dub, "guid": guid, "original": position == 0, "season_guid": "S1"})
        }).collect();
        episodes.push(json!({
            "id": id, "title": format!("An Adventure with Character {number}"),
            "episode_number": number, "episode": number.to_string(),
            "audio_locale": dubs[0], "versions": versions, "subtitle_locales": ["en-US"],
        }));
    }

    async fn subscribe(&self) {
        self.session_starts().await;
        self.scheduler.subscribe("SHOW", true).await.unwrap();
    }

    async fn session_starts(&self) {
        self.scheduler.services.session.start().await;
    }

    async fn check(&self) -> ShowResult {
        self.session_starts().await;
        let mut summary = self.scheduler.check_now().await.unwrap();
        summary.shows.remove(0)
    }

    fn queued(&self) -> Vec<catalog::Episode> {
        let items = self.scheduler.services.queue.view().items;
        items.into_iter().map(|item| item.episode).collect()
    }

    fn queued_ids(&self) -> Vec<String> {
        self.queued()
            .into_iter()
            .map(|episode| episode.id)
            .collect()
    }

    fn status(&self) -> Value {
        serde_json::to_value(self.scheduler.status()).unwrap()
    }
}

#[tokio::test]
async fn only_episodes_after_the_subscription_are_queued_and_only_once() {
    let fixture = fixture();
    fixture.release("OLD", &["ja-JP"]);
    fixture.subscribe().await;
    let result = fixture.check().await;
    assert_eq!((result.added, result.missing_from_baseline), (0, 1));

    fixture.release("NEW", &["ja-JP"]);
    assert_eq!(fixture.check().await.added, 1);
    assert_eq!(fixture.queued_ids(), ["NEW"]);
    let fixture = fixture.restarted();
    fixture.scheduler.services.queue.clear();
    assert_eq!(fixture.check().await.missing_from_baseline, 2);
    assert!(fixture.queued().is_empty());
}

#[tokio::test]
async fn a_dub_that_comes_later_is_waited_for() {
    let fixture = fixture();
    fixture.set(|config| config.download.default_audio = "en-US".into());
    fixture.release("OLD", &["ja-JP"]);
    fixture.release("DUBBED", &["ja-JP", "en-US"]);
    fixture.subscribe().await;
    let result = fixture.check().await;
    assert_eq!(
        (result.waiting_for_language, result.missing_from_baseline),
        (1, 1)
    );

    fixture.release("OLD", &["ja-JP", "en-US"]);
    let fixture = fixture.restarted();
    fixture.check().await;
    fixture.check().await;
    let queued = fixture.queued();
    assert_eq!(fixture.queued_ids(), ["OLD"]);
    assert_eq!(queued[0].selected_dubs, Some(vec!["en-US".into()]));
}

#[tokio::test]
async fn languages_of_the_season_come_before_those_of_the_show() {
    let fixture = fixture();
    fixture.subscribe().await;
    fixture.release("NEW", &["ja-JP", "en-US"]);
    let history = fixture.scheduler.services.history.clone();
    history.refresh("SHOW", None).await.unwrap();
    let languages = |dub: &str, sub: &str| (vec![dub.to_owned()], vec![sub.to_owned()]);
    let (dubs, subs) = languages("fr-FR", "fr-FR");
    let show = Languages {
        dubs: &dubs,
        subs: &subs,
    };
    history
        .set_show_overrides("SHOW", show, String::new())
        .unwrap();
    let (dubs, subs) = languages("en-US", "es-419");
    let of_season = Languages {
        dubs: &dubs,
        subs: &subs,
    };
    history
        .set_season_overrides("S1", of_season, String::new())
        .unwrap();
    fixture.check().await;
    let episode = &fixture.queued()[0];
    assert_eq!(episode.selected_dubs.as_deref(), Some(&dubs[..]));
    assert_eq!(episode.selected_subs.as_deref(), Some(&subs[..]));
    assert_eq!(episode.season_id.as_deref(), Some("S1"));
    assert_eq!(episode.series_title, "The Example");
}

#[tokio::test]
async fn without_premium_nothing_is_queued_until_the_user_signs_in() {
    let fixture = without_premium();
    fixture.subscribe().await;
    fixture.release("NEW", &["ja-JP"]);
    let error = fixture.check().await.error.unwrap();
    assert!(error.contains("sign in with Premium"), "{error}");
    assert_eq!(fixture.status()["canDownload"], false);

    fixture.crunchyroll.shows().has_premium = true;
    fixture.service.sign_in();
    let fixture = fixture.restarted();
    assert_eq!(fixture.check().await.added, 1);
    assert_eq!(fixture.status()["destination"], "cruncharr");
}

#[tokio::test]
async fn without_premium_sonarr_is_asked_once() {
    let fixture = without_premium();
    fixture.service.sonarr();
    fixture.set(|config| config.sonarr.search_without_premium = true);
    fixture.sonarr.state().library = vec![series()];
    fixture.subscribe().await;
    fixture.release("NEW", &["ja-JP"]);
    assert_eq!(fixture.check().await.added, 1);
    assert_eq!(fixture.check().await.missing_from_baseline, 2);
    let requests = fixture.scheduler.services.requests.status().await.unwrap();
    assert!(requests[0].pending_episodes.contains("NEW"));
    assert!(fixture.queued().is_empty());
    assert_eq!(fixture.status()["destination"], "sonarr");
}

#[tokio::test]
async fn sonarr_is_not_asked_while_the_subscription_is_unknown() {
    let fixture = without_premium();
    fixture.crunchyroll.shows().has_premium = true;
    fixture.crunchyroll.shows().broken = vec!["/subscriptions/acct".into()];
    fixture.service.sign_in();
    let fixture = fixture.restarted();
    fixture.service.sonarr();
    fixture.set(|config| config.sonarr.search_without_premium = true);
    fixture.sonarr.state().library = vec![series()];
    fixture.subscribe().await;
    fixture.release("NEW", &["ja-JP"]);
    let error = fixture.check().await.error.unwrap();
    assert!(error.contains("did not confirm"), "{error}");
    let requests = fixture.scheduler.services.requests.status().await.unwrap();
    assert!(requests.is_empty() && fixture.queued().is_empty());

    fixture.crunchyroll.shows().broken.clear();
    assert_eq!(fixture.check().await.added, 1);
    assert_eq!(fixture.queued()[0].id, "NEW");
}

#[tokio::test]
async fn files_in_sonarr_are_not_downloaded_again() {
    let fixture = fixture();
    fixture.service.sonarr();
    fixture.sonarr.state().library = vec![series()];
    fixture.sonarr.state().with_file.insert(102);
    fixture.subscribe().await;
    fixture.release("ONE", &["ja-JP"]);
    assert_eq!(fixture.check().await.have_file, 1);
    assert!(fixture.queued().is_empty());

    fixture.release("TWO", &["ja-JP"]);
    fixture.sonarr.state().is_down = true;
    let error = fixture.check().await.error.unwrap();
    assert!(error.contains("Sonarr is unavailable"), "{error}");
    assert!(fixture.queued().is_empty());
    fixture.sonarr.state().is_down = false;
    // Sonarr is left alone for a while after a failure, but not after a restart.
    let fixture = fixture.restarted();
    let result = fixture.check().await;
    assert_eq!((result.added, result.error), (1, None));
    assert_eq!(fixture.queued_ids(), ["TWO"]);
}

#[tokio::test]
async fn a_queue_that_is_not_saved_does_not_count() {
    let fixture = fixture();
    fixture.subscribe().await;
    fixture.release("NEW", &["ja-JP"]);
    let blocked = fixture.service.dir.path().join("queue.json.tmp");
    std::fs::create_dir(&blocked).unwrap();
    let error = fixture.check().await.error.unwrap();
    assert!(error.contains("could not be saved"), "{error}");
    assert_eq!(fixture.status()["lastError"], error);

    std::fs::remove_dir(&blocked).unwrap();
    let fixture = fixture.restarted();
    assert_eq!(fixture.check().await.added, 1);
}

#[tokio::test]
async fn pausing_and_the_interval_are_kept() {
    let fixture = fixture();
    fixture.subscribe().await;
    fixture.release("NEW", &["ja-JP"]);
    let configure = |scheduler: &Scheduler, enabled, interval_minutes| {
        scheduler.configure(Settings {
            enabled: Some(enabled),
            interval_minutes: Some(interval_minutes),
            ..Settings::default()
        })
    };
    configure(&fixture.scheduler, false, 1).unwrap();
    fixture.scheduler.check_if_due().await.unwrap();
    assert!(fixture.queued().is_empty());

    let fixture = fixture.restarted();
    fixture.session_starts().await;
    assert_eq!(fixture.status()["enabled"], false);
    configure(&fixture.scheduler, true, 1).unwrap();
    fixture.scheduler.check_if_due().await.unwrap();
    assert_eq!(fixture.queued().len(), 1);
    fixture.release("NEXT", &["ja-JP"]);
    fixture.scheduler.check_if_due().await.unwrap();
    assert_eq!(fixture.queued().len(), 1);

    fixture.scheduler.subscribe("SHOW", false).await.unwrap();
    let summary = fixture.scheduler.check_now().await.unwrap();
    assert_eq!(summary.shows, []);
    for interval in [0, 1441] {
        let refused = configure(&fixture.scheduler, true, interval);
        assert!(matches!(refused, Err(Problem::Invalid(_))));
    }

    let only_subtitles = Settings {
        subtitles: Some(vec!["en-US".into()]),
        ..Settings::default()
    };
    fixture.scheduler.configure(only_subtitles).unwrap();
    assert_eq!(fixture.status()["enabled"], true);
    assert_eq!(fixture.status()["intervalMinutes"], 1);
}

#[tokio::test]
async fn a_show_that_cannot_be_loaded_is_not_subscribed() {
    let fixture = fixture();
    fixture.crunchyroll.shows().broken = vec!["seasons".into()];
    let refused = fixture.scheduler.subscribe("SHOW", true).await;
    assert!(matches!(refused, Err(Problem::Invalid(_))));
    assert_eq!(fixture.status()["subscriptions"], json!([]));

    fixture.crunchyroll.shows().broken.clear();
    fixture.release("OLD", &["ja-JP"]);
    fixture.subscribe().await;
    fixture.crunchyroll.shows().broken = vec!["seasons".into()];
    let summary = fixture.scheduler.check_now().await.unwrap();
    assert_eq!(summary.failed, 1);
    let error = summary.shows[0].error.as_ref().unwrap();
    assert!(error.contains("Could not refresh"), "{error}");
}

#[tokio::test]
async fn a_damaged_file_is_left_alone() {
    let fixture = fixture();
    let path = fixture.service.dir.path().join("subscriptions.json");
    std::fs::write(&path, "broken").unwrap();
    let fixture = fixture.restarted();
    fixture.scheduler.check_if_due().await.unwrap();
    assert!(fixture.scheduler.check_now().await.is_err());
    assert!(fixture.scheduler.subscribe("SHOW", true).await.is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "broken");
    let error = fixture.status()["lastError"].to_string();
    assert!(error.contains("subscriptions.json"), "{error}");
}

#[test]
fn the_file_of_the_csharp_app_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("subscriptions.json");
    let content = r#"{"Enabled":true,"IntervalMinutes":30,"LastRun":"2026-12-26T16:33:00.1234567+00:00",
        "LastError":null,"LastQueuedCount":1,"LastRunSummary":{"Backfill":false,
        "StartedAt":"2026-12-26T16:32:00+00:00","FinishedAt":"2026-12-26T16:33:00+00:00","Added":1,"Failed":0,
        "AutoAdded":[],"AutoAddError":null,"Shows":[{"SeriesId":"G1","Title":"A","Added":1,"Error":null}]},
        "AutoAddNewSeries":false,"AutoAddLanguages":[],"AutoAddSubtitles":[],"AutoAddSince":null,
        "AutoAddedSeriesIds":[],"Subscriptions":[{"SeriesId":"G1","Title":"A","Enabled":true,
        "CreatedAt":"2026-12-01T00:00:00+00:00","HandledEpisodeIds":["E1","E2"]}]}"#;
    std::fs::write(&path, content).unwrap();
    let state = State::read(&path).unwrap();
    assert_eq!(state.interval_minutes, 30);
    assert_eq!(state.last_run_summary.as_ref().unwrap().shows[0].added, 1);
    assert_eq!(state.subscriptions[0].handled_episode_ids.len(), 2);
    state.write(&path).unwrap();
    assert_eq!(State::read(&path).unwrap(), state);
}

#[tokio::test]
async fn a_backfill_queues_what_came_out_before() {
    let fixture = fixture();
    fixture.release("OLD", &["ja-JP"]);
    fixture.subscribe().await;
    let summary = fixture.scheduler.backfill("SHOW").await.unwrap();
    assert!(summary.backfill);
    assert_eq!(
        (summary.added, fixture.queued_ids()),
        (1, vec!["OLD".into()])
    );
    assert!(fixture.scheduler.backfill("OTHER").await.is_err());
}

fn release(id: &str, details: Value) -> Value {
    json!({"id": id, "title": id, "episode_metadata": details})
}

#[tokio::test]
async fn new_shows_in_a_chosen_language_are_added_once() {
    let fixture = fixture();
    fixture.session_starts().await;
    let configure = |languages: Option<Vec<String>>| {
        fixture.scheduler.configure(Settings {
            enabled: Some(true),
            interval_minutes: Some(15),
            adds_new_shows: Some(true),
            languages,
            subtitles: Some(vec!["fr-FR".into()]),
        })
    };
    let before = fixture.status();
    assert!(configure(None).is_err());
    assert_eq!(fixture.status(), before);
    configure(Some(vec!["en-US".into()])).unwrap();

    fixture.release("E1", &["ja-JP", "en-US"]);
    let premiere = |show: &str, audio: &str, season: i32, days_ago: i64| {
        let time = Utc::now() + TimeDelta::minutes(1) - TimeDelta::days(days_ago);
        let details = json!({
            "series_id": show, "series_title": show, "audio_locale": audio, "episode": "1",
            "season_number": season, "premium_available_date": time,
        });
        release(&format!("{show}-{audio}"), details)
    };
    fixture.crunchyroll.shows().releases = vec![
        premiere("SHOW", "en-US", 1, 0),
        premiere("OLD", "en-US", 1, 2),
        premiere("JAPANESE", "ja-JP", 1, 0),
        premiere("SEQUEL", "en-US", 2, 0),
    ];
    let summary = fixture.scheduler.check_now().await.unwrap();
    assert_eq!(summary.auto_added, ["The Example"]);
    assert_eq!(summary.auto_add_error, None);
    let queued = fixture.queued();
    assert_eq!(fixture.queued_ids(), ["E1"]);
    assert_eq!(queued[0].selected_dubs, Some(vec!["en-US".into()]));
    assert_eq!(queued[0].selected_subs, Some(vec!["fr-FR".into()]));

    fixture.scheduler.unsubscribe("SHOW").unwrap();
    let summary = fixture.scheduler.check_now().await.unwrap();
    assert!(summary.auto_added.is_empty());
}

#[tokio::test]
async fn only_shows_with_news_are_loaded() {
    let fixture = fixture();
    fixture.release("E1", &["ja-JP"]);
    let history = fixture.scheduler.services.history.clone();
    history.refresh("SHOW", None).await.unwrap();
    let known = json!({"series_id": "SHOW", "audio_locale": "ja-JP"});
    fixture.crunchyroll.shows().releases = vec![release("E1", known.clone())];
    let loads = || {
        let paths = fixture.service.paths();
        paths
            .iter()
            .filter(|path| path.ends_with("/SHOW/seasons"))
            .count()
    };
    let before = loads();
    fixture.scheduler.bring_up_to_date().await;
    assert_eq!(loads(), before);

    fixture.release("E1", &["ja-JP", "en-US"]);
    let dub = json!({"series_id": "SHOW", "audio_locale": "en-US",
                     "versions": [{"guid": "E1", "original": true, "audio_locale": "ja-JP"}]});
    // The second one never appears in the show. It is not looked for in every round.
    let lost = release("LOST", known);
    fixture.crunchyroll.shows().releases = vec![release("E1-en-US", dub), lost];
    fixture.scheduler.bring_up_to_date().await;
    let show = history.show("SHOW").unwrap().unwrap();
    assert_eq!(
        show.seasons[0].episodes[1].available_dubs,
        ["ja-JP", "en-US"]
    );
    let before = loads();
    fixture.scheduler.bring_up_to_date().await;
    assert_eq!(loads(), before);
}

#[tokio::test]
async fn the_time_of_the_last_check_decides_what_is_announced() {
    let fixture = fixture();
    fixture.release("E1", &["ja-JP"]);
    fixture
        .scheduler
        .services
        .history
        .refresh("SHOW", None)
        .await
        .unwrap();
    fixture.set(|config| config.notifications.notify_tracked_series_released = true);
    let checkpoint = || {
        fixture
            .service
            .config
            .get()
            .tracked_series_release_last_check_utc
    };
    // The first check only notes the time.
    fixture.scheduler.bring_up_to_date().await;
    let first = checkpoint().unwrap();
    fixture.scheduler.bring_up_to_date().await;
    assert!(checkpoint().unwrap() > first);

    // A failed check is made up for later.
    let failed = checkpoint();
    fixture.crunchyroll.shows().broken = vec!["browse".into()];
    fixture.scheduler.bring_up_to_date().await;
    assert_eq!(checkpoint(), failed);

    fixture.crunchyroll.shows().broken.clear();
    fixture.set(|config| config.notifications.notify_tracked_series_released = false);
    fixture.scheduler.bring_up_to_date().await;
    assert_eq!(checkpoint(), None);
}

#[test]
fn news_are_from_after_the_last_check_and_told_once() {
    let started = Utc::now();
    let release = |id: &str, show: &str, hours_ago: i64| Release {
        id: id.into(),
        details: ReleaseDetails {
            series_id: show.into(),
            premium_available_date: Some(started - TimeDelta::hours(hours_ago)),
            ..ReleaseDetails::default()
        },
        ..Release::default()
    };
    let releases = [
        release("NEW", "SHOW", 1),
        release("NEW", "SHOW", 1),
        release("OTHER", "UNKNOWN", 1),
        release("KNOWN", "SHOW", 5),
        release("LATER", "SHOW", -1),
        release("OLD", "SHOW", 100),
    ];
    let shows = [Series {
        id: "SHOW".into(),
        ..Series::default()
    }];
    let ids = |hours: i64| -> Vec<&str> {
        let checked = started - TimeDelta::hours(hours);
        let news = rounds::news(&releases, &shows, checked, started);
        news.iter()
            .map(|(_, release)| release.id.as_str())
            .collect()
    };
    assert_eq!(ids(4), ["NEW"]);
    // After a long time without the app, only the last days count.
    assert_eq!(ids(1000), ["NEW", "KNOWN"]);
}

#[tokio::test]
async fn missing_episodes_are_queued_with_all_details() {
    let fixture = fixture();
    fixture.session_starts().await;
    fixture.release("E1", &["ja-JP", "en-US"]);
    fixture.release("E2", &["ja-JP"]);
    let history = fixture.scheduler.services.history.clone();
    history.refresh("SHOW", None).await.unwrap();
    let subs = vec!["all".to_owned()];
    let languages = Languages {
        dubs: &["en-US".into()],
        subs: &subs,
    };
    history
        .set_season_overrides("S1", languages, String::new())
        .unwrap();
    fixture.set(|config| {
        config.history.auto_refresh_add_to_queue = true;
        config.history.count_missing = true;
    });
    fixture.scheduler.bring_up_to_date().await;
    fixture.scheduler.bring_up_to_date().await;
    let queued = fixture.queued();
    // The other one has no English dub yet.
    assert_eq!(fixture.queued_ids(), ["E1"]);
    assert_eq!(queued[0].audio_locale, "en-US");
    assert_eq!(queued[0].selected_subs, Some(vec!["en-US".into()]));
    assert_eq!(queued[0].cover_art_url.as_deref(), Some("SHOW.jpg"));

    // A file that is still there is not missing.
    let file = fixture.service.dir.path().join("one.mkv");
    std::fs::write(&file, "video").unwrap();
    let download = Download {
        episode_id: "E1".into(),
        output_path: file.to_string_lossy().into_owned(),
        ..Download::default()
    };
    history.add_download(download).unwrap();
    fixture.scheduler.services.queue.clear();
    fixture.scheduler.bring_up_to_date().await;
    assert!(fixture.queued().is_empty());
    std::fs::remove_file(&file).unwrap();
    fixture.scheduler.bring_up_to_date().await;
    assert_eq!(fixture.queued_ids(), ["E1"]);
}

#[test]
fn episodes_before_the_newest_file_are_not_missing() {
    let episode = |id: &str, is_special: bool| Episode {
        id: id.into(),
        is_special,
        available_dubs: vec!["ja-JP".into(), "en-US".into()],
        ..Episode::default()
    };
    let mut show = Series {
        service: "Crunchyroll".into(),
        seasons: vec![Season {
            episodes: vec![
                episode("1", false),
                episode("2", false),
                episode("OVA", true),
                episode("3", false),
            ],
            ..Season::default()
        }],
        ..Series::default()
    };
    let files = HashSet::from(["2".to_owned()]);
    let ids = |show: &Series, settings: &Config| -> Vec<String> {
        let missing = missing(show, settings, &files);
        missing
            .into_iter()
            .map(|(_, episode)| episode.id.clone())
            .collect()
    };
    let mut settings = Config::default();
    settings.history.add_specials = false;
    settings.history.count_missing = false;
    settings.history.check_partial_downloads = false;
    assert_eq!(ids(&show, &settings), ["3"]);
    settings.history.add_specials = true;
    assert_eq!(ids(&show, &settings), ["OVA", "3"]);
    settings.history.count_missing = true;
    assert_eq!(ids(&show, &settings), ["1", "OVA", "3"]);

    // A file without a dub that is wanted and there by now.
    settings.history.check_partial_downloads = true;
    settings.download.dub_languages = vec!["ja-JP".into(), "en-US".into(), "de-DE".into()];
    show.seasons[0].episodes[1].add_download(&["ja-JP".into()], &[]);
    assert_eq!(ids(&show, &settings), ["1", "2", "OVA", "3"]);
    show.seasons[0].episodes[1].add_download(&["en-US".into()], &[]);
    assert_eq!(ids(&show, &settings), ["1", "OVA", "3"]);

    // Sonarr decides, if the user wants that.
    settings.sonarr.enabled = true;
    settings.history.skip_unmonitored = true;
    settings.history.count_sonarr = true;
    show.sonarr_id = Some(42);
    for (episode, id) in show.seasons[0].episodes.iter_mut().zip(1..) {
        episode.sonarr_id = Some(id);
        episode.sonarr_is_monitored = id != 1;
    }
    assert_eq!(ids(&show, &settings), ["OVA", "3"]);
}

#[test]
fn available_languages_are_told_from_wanted_ones() {
    let mut episode = Episode {
        available_dubs: vec!["ja-JP".into()],
        ..Episode::default()
    };
    let wanted = Overrides {
        dubs: vec!["en-US".into()],
        ..Overrides::default()
    };
    episode.add_download(&["ja-JP".into()], &[]);
    assert!(episode.is_incomplete(&wanted) && !episode.lacks_available(&wanted));
    episode.available_dubs.push("en-US".into());
    assert!(episode.lacks_available(&wanted));
}

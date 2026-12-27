use chrono::{Days, TimeDelta};
use serde_json::json;

use super::*;
use crate::catalog::EpisodeVersion;
use crate::config::Config;
use crate::test_support::crunchyroll::{season, FakeCrunchyroll, Show};
use crate::test_support::sonarr::FakeSonarr;
use crate::test_support::{Answer, StandIn};

const PLACE: Place = Place {
    series: "SHOW",
    season: "S1",
    episode: "E1",
};

fn texts(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|text| (*text).to_owned()).collect()
}

fn episode(id: &str) -> catalog::Episode {
    catalog::Episode {
        id: id.into(),
        title: format!("Title of {id}"),
        series_id: Some("SHOW".into()),
        series_title: "Example".into(),
        season_id: Some("S1".into()),
        season_title: Some("Season 1".into()),
        season_number: 1,
        episode_number: 1,
        audio_locale: "ja-JP".into(),
        thumbnail_url: Some("screenshot.jpg".into()),
        ..catalog::Episode::default()
    }
}

/// History without any website.
fn offline() -> (StandIn, Arc<History>) {
    let service = StandIn::new(|_| Answer::missing());
    let history = service.history();
    (service, history)
}

fn first(history: &History) -> Episode {
    history.episode(PLACE).unwrap().0.unwrap()
}

fn episode_ids(history: &History) -> Vec<String> {
    let shows = history.shows().unwrap();
    let mut ids: Vec<_> = shows
        .iter()
        .flat_map(Series::episodes)
        .map(|episode| episode.id.clone())
        .collect();
    ids.sort();
    ids
}

#[tokio::test]
async fn a_download_shows_up_even_if_its_show_has_no_id() {
    let (_service, history) = offline();
    let episode = catalog::Episode {
        series_id: Some("Example".into()),
        season_id: Some("Example|S1".into()),
        ..episode("E1")
    };
    history.update(&[episode]).unwrap();
    let place = Place {
        series: "Example",
        season: "Example|S1",
        episode: "E1",
    };
    let languages = Languages {
        dubs: &texts(&["ja-JP"]),
        subs: &[],
    };
    history.mark_downloaded(place, Some(languages)).unwrap();
    let show = &history.shows().unwrap()[0];
    assert_eq!(show.title, "Example");
    assert_eq!((show.downloaded_episodes, show.total_episodes), (1, 1));
    assert!(show.episodes().next().unwrap().was_downloaded);
}

#[tokio::test]
async fn labels_that_say_more_than_the_number_are_kept() {
    let (_service, history) = offline();
    for (label, number, expected, is_special) in [
        ("5.5", 5, "5.5", true),
        ("24.9", 24, "24.9", true),
        ("65.5", 65, "65.5", true),
        ("11-12", 11, "11-12", false),
        ("OVA", 0, "OVA", true),
        ("FMI1", 1, "1", false),
        ("7", 7, "7", false),
    ] {
        let episode = catalog::Episode {
            episode: Some(label.into()),
            episode_number: number,
            ..episode("E1")
        };
        history.update(&[episode]).unwrap();
        let known = first(&history);
        assert_eq!(
            (known.label.as_str(), known.is_special),
            (expected, is_special)
        );
    }
}

#[tokio::test]
async fn an_episode_knows_the_languages_of_all_its_versions() {
    let (_service, history) = offline();
    let version = |locale: &str, roles: Option<Vec<String>>| EpisodeVersion {
        audio_locale: locale.into(),
        roles,
        ..EpisodeVersion::default()
    };
    let episode = catalog::Episode {
        versions: Some(vec![
            version("ja-JP", None),
            version("en-US", Some(texts(&["main"]))),
            version("en-US", Some(texts(&["description"]))),
        ]),
        subtitle_locales: texts(&["en-US", "de-DE"]),
        ..episode("E1")
    };
    history.update(&[episode]).unwrap();
    let known = first(&history);
    assert_eq!(known.available_dubs, ["ja-JP", "en-US", "en-US*"]);
    assert_eq!(known.available_subs, ["en-US", "de-DE"]);
}

#[tokio::test]
async fn the_user_can_say_that_nothing_is_missing() {
    let (_service, history) = offline();
    history.update(&[episode("E1")]).unwrap();
    let japanese = texts(&["ja-JP"]);
    let languages = Languages {
        dubs: &japanese,
        subs: &[],
    };
    history.mark_downloaded(PLACE, Some(languages)).unwrap();
    let dub = catalog::Episode {
        audio_locale: "en-US".into(),
        ..episode("E1")
    };
    history.update(&[dub]).unwrap();
    let wanted = Overrides {
        dubs: texts(&["JA-jp", "en-US"]),
        ..Overrides::default()
    };
    assert!(first(&history).is_incomplete(&wanted));
    history.mark_downloaded(PLACE, None).unwrap();
    assert!(!first(&history).is_incomplete(&wanted));
}

#[tokio::test]
async fn settings_of_a_season_come_before_those_of_the_show() {
    let (service, history) = offline();
    history.update(&[episode("E1")]).unwrap();
    let (english, french, german) = (texts(&["en-US"]), texts(&["fr-FR"]), texts(&["de-DE"]));
    let for_show = || Languages {
        dubs: &english,
        subs: &french,
    };
    let for_season = Languages {
        dubs: &german,
        subs: &[],
    };
    history
        .set_show_overrides("SHOW", for_show(), "720".into())
        .unwrap();
    history
        .set_season_overrides("S1", for_season, "1080".into())
        .unwrap();
    assert!(history
        .set_season_overrides("OTHER", for_show(), String::new())
        .is_err());

    let (_, settings) = service.history().episode(PLACE).unwrap();
    assert_eq!(settings.dubs, german);
    assert_eq!(settings.subs, french);
    assert_eq!(settings.quality, "1080");

    // Settings that cannot be saved do not apply either.
    std::fs::create_dir(service.dir.path().join("history.json.tmp")).unwrap();
    assert!(history
        .set_show_overrides("SHOW", for_show(), "480".into())
        .is_err());
    assert_eq!(history.shows().unwrap()[0].quality_override, "720");
}

#[tokio::test]
async fn a_download_counts_as_long_as_its_file_exists() {
    let (service, history) = offline();
    let path = service.dir.path().join("episode.mkv");
    std::fs::write(&path, "video").unwrap();
    let download = |language: &str| Download {
        episode_id: "E1".into(),
        series_id: "SHOW".into(),
        audio_language: language.into(),
        output_path: path.to_string_lossy().into_owned(),
        ..Download::default()
    };
    history.add_download(download("en-US")).unwrap();
    history.add_download(download("EN-us")).unwrap();
    history.add_download(download("ja-JP")).unwrap();
    assert_eq!(history.downloads(0, 10).unwrap().len(), 2);
    assert_eq!(history.downloads(1, 10).unwrap()[0].audio_language, "ja-JP");
    assert_eq!(history.is_downloaded("E1", "en-us").await, Ok(true));
    assert_eq!(history.is_downloaded("E1", "de-DE").await, Ok(false));
    std::fs::remove_file(&path).unwrap();
    assert_eq!(history.is_downloaded("E1", "en-US").await, Ok(false));
    assert!(history.local_files().unwrap().is_empty());

    assert_eq!(history.remove("SHOW"), Ok(false));
    assert!(history.downloads(0, 10).unwrap().is_empty());
}

#[tokio::test]
async fn shows_are_sorted_as_the_settings_say() {
    let (service, history) = offline();
    let today = Local::now().date_naive();
    let in_days = |days| (today + Days::new(days)).format("%d.%m.%Y").to_string();
    let show = |title: &str, next: String, age: i64| Series {
        id: title.into(),
        title: title.into(),
        next_air_date: next,
        added: Some(Utc::now() - TimeDelta::days(age)),
        ..Series::default()
    };
    let shows = vec![
        show("beta", in_days(3), 1),
        show("Alpha", "01.01.2020".into(), 3),
        show("gamma", "Today".into(), 2),
    ];
    history.shows.change(|list| *list = shows).unwrap();
    for (order, ascending, expected) in [
        (Sorting::SeriesTitle, false, ["Alpha", "beta", "gamma"]),
        (Sorting::SeriesTitle, true, ["gamma", "beta", "Alpha"]),
        (Sorting::NextAirDate, false, ["gamma", "beta", "Alpha"]),
        (Sorting::NextAirDate, true, ["beta", "gamma", "Alpha"]),
        (
            Sorting::HistorySeriesAddDate,
            false,
            ["Alpha", "gamma", "beta"],
        ),
        (
            Sorting::HistorySeriesAddDate,
            true,
            ["beta", "gamma", "Alpha"],
        ),
    ] {
        let choose = |config: &mut Config| {
            config.history_page_properties.selected_sorting = order;
            config.history_page_properties.ascending = ascending;
            Ok(())
        };
        service.config.update(choose).unwrap();
        history.sort().unwrap();
        let titles: Vec<_> = history
            .shows()
            .unwrap()
            .into_iter()
            .map(|s| s.title)
            .collect();
        assert_eq!(titles, expected, "{order:?} {ascending}");
    }
}

#[test]
fn episodes_are_in_the_order_of_their_numbers() {
    let labels = ["OVA", "10", "2", "11-12", "2.5", "1"];
    let mut season = Season {
        episodes: labels
            .map(|label| Episode {
                label: label.into(),
                ..Episode::default()
            })
            .into(),
        ..Season::default()
    };
    sort_episodes(&mut season);
    let labels: Vec<_> = season.episodes.iter().map(|e| e.label.as_str()).collect();
    assert_eq!(labels, ["1", "2", "2.5", "10", "11-12", "OVA"]);
}

fn crunchyroll() -> FakeCrunchyroll {
    FakeCrunchyroll::new(vec![Show::new(
        "SHOW",
        "The Example",
        vec![
            season("S1", 1, &[("E1", "An Adventure with Character 1")]),
            season("S2", 2, &[("E2", "Second")]),
        ],
    )])
}

/// A show that was loaded once.
async fn followed() -> (FakeCrunchyroll, StandIn, Arc<History>) {
    let crunchyroll = crunchyroll();
    let service = StandIn::with(&crunchyroll, &FakeSonarr::default());
    let history = service.history();
    assert_eq!(history.refresh("SHOW", None).await, Ok(true));
    assert_eq!(episode_ids(&history), ["E1", "E2"]);
    (crunchyroll, service, history)
}

#[tokio::test]
async fn a_refresh_also_loads_the_cover() {
    let (_service, history) = offline();
    history.update(&[episode("E1")]).unwrap();
    let show = &history.shows().unwrap()[0];
    assert_eq!(show.cover, "", "a screenshot is no cover");
    assert_eq!(show.episodes().next().unwrap().thumbnail, "screenshot.jpg");

    let (_crunchyroll, _service, history) = followed().await;
    let show = &history.shows().unwrap()[0];
    assert_eq!(show.cover, "SHOW.jpg");
    assert_eq!(show.description, "About The Example");
}

#[tokio::test]
async fn an_outage_removes_nothing() {
    for broken in ["/seasons/S2/episodes", "/series/SHOW/seasons"] {
        let (crunchyroll, service, history) = followed().await;
        crunchyroll.shows().broken = vec![broken.into()];
        assert_eq!(history.refresh("SHOW", None).await, Ok(false));
        assert_eq!(episode_ids(&history), ["E1", "E2"]);
        let shows = service.history().shows().unwrap();
        assert_eq!(shows[0].seasons.len(), 2);
        assert!(
            shows[0].episodes().all(|episode| episode.is_available),
            "{broken}"
        );
    }
}

#[tokio::test]
async fn only_what_crunchyroll_answered_for_can_be_removed() {
    let (crunchyroll, _service, history) = followed().await;
    crunchyroll.shows().list[0].seasons[0] = season("S1", 1, &[("E3", "Third")]);
    crunchyroll.shows().broken = vec!["/seasons/S2/episodes".into()];
    assert_eq!(history.refresh("SHOW", None).await, Ok(false));
    assert_eq!(episode_ids(&history), ["E2", "E3"]);

    crunchyroll.shows().broken.clear();
    crunchyroll.shows().list[0].seasons[1] = season("S2", 2, &[("E4", "Fourth")]);
    crunchyroll.shows().list[0].seasons[0] = season("S1", 1, &[("E5", "Fifth")]);
    assert_eq!(history.refresh("SHOW", Some("S2")).await, Ok(true));
    assert_eq!(
        episode_ids(&history),
        ["E3", "E4"],
        "season 1 was not asked for"
    );
    assert_eq!(history.refresh("SHOW", None).await, Ok(true));
    assert_eq!(episode_ids(&history), ["E4", "E5"]);
}

#[tokio::test]
async fn missing_episodes_can_be_kept() {
    let (crunchyroll, service, history) = followed().await;
    let keep = |config: &mut Config| {
        config.history.remove_missing_episodes = false;
        Ok(())
    };
    service.config.update(keep).unwrap();
    crunchyroll.shows().list[0].seasons.pop();
    assert_eq!(history.refresh("SHOW", None).await, Ok(true));
    assert_eq!(episode_ids(&history), ["E1", "E2"]);
    let show = &history.shows().unwrap()[0];
    let available: Vec<_> = show
        .episodes()
        .map(|episode| episode.is_available)
        .collect();
    assert_eq!(available, [true, false]);
    history.remove_unavailable().unwrap();
    assert_eq!(episode_ids(&history), ["E1"]);
}

#[tokio::test]
async fn a_season_that_was_added_later_takes_its_place() {
    let (crunchyroll, service, history) = followed().await;
    let keep = |config: &mut Config| {
        config.history.remove_missing_episodes = false;
        Ok(())
    };
    service.config.update(keep).unwrap();
    crunchyroll.shows().list[0].seasons[0] = season("S3", 3, &[("E3", "Third")]);
    assert_eq!(history.refresh("SHOW", None).await, Ok(true));
    let show = &history.shows().unwrap()[0];
    let seasons: Vec<_> = show.seasons.iter().map(|season| &season.id).collect();
    assert_eq!(seasons, ["S1", "S2", "S3"]);
    crunchyroll.shows().list[0].seasons[0] = season("S0", 0, &[("E0", "Special")]);
    assert_eq!(history.refresh("SHOW", None).await, Ok(true));
    let show = &history.shows().unwrap()[0];
    assert_eq!(show.seasons[0].id, "S0");
}

#[tokio::test]
async fn seasons_with_the_same_number_are_in_crunchyrolls_order() {
    let (crunchyroll, _service, history) = followed().await;
    let part = |id: &str, episode: &str, place| crate::test_support::crunchyroll::Season {
        place,
        ..season(id, 1, &[(episode, "Part")])
    };
    let order = || {
        let show = &history.shows().unwrap()[0];
        let seasons = show.seasons.iter().map(|season| season.id.clone());
        seasons.collect::<Vec<_>>()
    };
    crunchyroll.shows().list[0].seasons = vec![
        season("S2", 5, &[("E2", "Second")]),
        part("LATE", "E4", 4),
        season("S1", 1, &[("E1", "First")]),
    ];
    assert_eq!(history.refresh("SHOW", None).await, Ok(true));
    assert_eq!(order(), ["S1", "LATE", "S2"]);

    let middle = part("MIDDLE", "E3", 3);
    crunchyroll.shows().list[0].seasons.push(middle);
    assert_eq!(history.refresh("SHOW", Some("MIDDLE")).await, Ok(true));
    assert_eq!(order(), ["S1", "MIDDLE", "LATE", "S2"]);
}

#[tokio::test]
async fn an_old_entry_is_merged_into_the_real_show() {
    let crunchyroll = crunchyroll();
    let service = StandIn::with(&crunchyroll, &FakeSonarr::default());
    let history = service.history();
    let old = catalog::Episode {
        series_id: Some("The Example".into()),
        season_id: Some("The Example|S1".into()),
        ..episode("E1")
    };
    history.update(&[old]).unwrap();
    let place = Place {
        series: "The Example",
        season: "The Example|S1",
        episode: "E1",
    };
    let languages = Languages {
        dubs: &texts(&["ja-JP"]),
        subs: &[],
    };
    history.mark_downloaded(place, Some(languages)).unwrap();

    assert_eq!(history.refresh("The Example", None).await, Ok(true));
    let shows = history.shows().unwrap();
    assert_eq!(shows.len(), 1);
    assert_eq!(shows[0].id, "SHOW");
    let seasons: Vec<_> = shows[0]
        .seasons
        .iter()
        .map(|season| season.id.as_str())
        .collect();
    assert_eq!(seasons, ["S1", "S2"]);
    let known = first(&history);
    assert!(known.was_downloaded && known.is_available);
    assert_eq!(known.downloaded_dubs, ["ja-JP"]);
    assert_eq!(shows[0].downloaded_episodes, 1);
}

/// Shows with these titles, and a Sonarr that has `series`.
fn with_sonarr(titles: &[&str], series: serde_json::Value) -> (StandIn, Arc<History>, FakeSonarr) {
    let sonarr = FakeSonarr::default();
    sonarr.state().library = series.as_array().unwrap().clone();
    let shows = titles
        .iter()
        .map(|title| Show::new(title, title, Vec::new()));
    let crunchyroll = FakeCrunchyroll::new(shows.collect());
    let service = StandIn::with(&crunchyroll, &sonarr);
    let history = service.history_with(service.sonarr(), service.catalog());
    for title in titles {
        let episode = catalog::Episode {
            series_id: Some((*title).into()),
            series_title: (*title).into(),
            title: "An Adventure with Character 1".into(),
            ..episode("E1")
        };
        history.update(&[episode]).unwrap();
    }
    (service, history, sonarr)
}

#[tokio::test]
async fn shows_are_linked_by_any_of_their_titles() {
    let series = json!([
        {"id": 100, "title": "Attack on Titan", "tvdbId": 267440, "titleSlug": "titan"},
        {"id": 200, "title": "Sousou no Frieren", "tvdbId": 424536, "titleSlug": "frieren",
         "alternateTitles": [{"title": "Frieren: Beyond Journey's End"}]},
        {"id": 300, "title": "Haganai: I Don't Have Many Friends", "tvdbId": 251908},
    ]);
    let titles = [
        "Attack on Titan",
        "Frieren: Beyond Journey's End",
        "Overlord",
        // Only similar. Crunchyroll has no episodes that could be compared.
        "Haganai",
    ];
    let (service, history, _) = with_sonarr(&titles, series);
    let expected = SeriesMatches {
        shows: 4,
        matched: 2,
        in_sonarr: 3,
    };
    assert_eq!(history.link_shows(false).await, Ok(expected));
    let shows = service.history().shows().unwrap();
    let ids: Vec<_> = shows.iter().map(|show| show.sonarr_id).collect();
    assert_eq!(ids, [Some(100), Some(200), None, None]);
    assert_eq!(shows[1].tvdb_id, Some(424536));
    assert_eq!(shows[1].sonarr_slug, "frieren");
}

#[tokio::test]
async fn a_film_is_linked_to_the_show_that_its_description_names() {
    let title = "The Red Knife Wielder";
    let film = Show::new("FILM", title, vec![season("S1", 0, &[("E1", title)])]);
    let crunchyroll = FakeCrunchyroll::new(vec![film]);
    let service = StandIn::new(move |request| match request.path.as_str() {
        "/api/v3/series" => Answer::ok(r#"[{"id":894,"tvdbId":1,"title":"Deadman Wonderland"}]"#),
        "/api/v3/episode" => Answer::ok(
            r#"[{"id":7,"seasonNumber":0,"episodeNumber":1,"title":"Wielder of the Red Knife"}]"#,
        ),
        path if path.starts_with("/api/v3/") => Answer::ok("[]"),
        _ => crunchyroll.answer(request),
    });
    let history = service.history_with(service.sonarr(), service.catalog());
    let episode = catalog::Episode {
        series_id: Some("FILM".into()),
        series_title: title.into(),
        title: title.into(),
        description: Some("He was no inmate at Deadman Wonderland yet.".into()),
        ..episode("E1")
    };
    history.update(&[episode]).unwrap();
    history.link_shows(false).await.unwrap();
    history.link_episodes("FILM", false).await.unwrap();
    let show = history.show("FILM").unwrap().unwrap();
    assert_eq!(show.sonarr_id, Some(894));
    let special = show.episodes().next().unwrap();
    assert_eq!(special.sonarr_id, Some(7));
}

#[tokio::test]
async fn known_links_are_only_renewed_on_request() {
    let series = json!([{"id": 100, "title": "Another", "tvdbId": 2, "titleSlug": "new"},
                        {"id": 7, "title": "Attack on Titan", "tvdbId": 3}]);
    let (_service, history, sonarr) = with_sonarr(&["Attack on Titan", "An Artist"], series);
    let change = |shows: &mut Vec<Series>| {
        shows[0].sonarr_id = Some(100);
        shows[0].tvdb_id = Some(1);
        shows[1].kind = 3;
    };
    history.shows.change(change).unwrap();
    let ids = || {
        let shows = history.shows().unwrap();
        shows
            .iter()
            .map(|show| (show.sonarr_id, show.tvdb_id))
            .collect::<Vec<_>>()
    };
    history.link_shows(false).await.unwrap();
    assert_eq!(ids(), [(Some(100), Some(1)), (None, None)]);
    history.link_shows(true).await.unwrap();
    assert_eq!(ids(), [(Some(100), Some(2)), (None, None)]);

    sonarr.state().is_down = true;
    assert_eq!(
        history.link_shows(true).await.unwrap().in_sonarr,
        2,
        "names stay known"
    );
}

#[tokio::test]
async fn links_to_episodes_survive_an_outage() {
    let series = json!([{"id": 42, "title": "The Example", "tvdbId": 100}]);
    let (_service, history, sonarr) = with_sonarr(&["The Example"], series);
    history.link_episodes("The Example", false).await.unwrap();
    assert!(!sonarr.state().library.is_empty());
    assert_eq!(
        history.shows().unwrap()[0]
            .episodes()
            .next()
            .unwrap()
            .sonarr_id,
        None
    );

    history.link_shows(false).await.unwrap();
    history.link_episodes("The Example", false).await.unwrap();
    let linked = || {
        history.shows().unwrap()[0]
            .episodes()
            .next()
            .unwrap()
            .sonarr_id
    };
    assert_eq!(linked(), Some(101));
    sonarr.state().is_down = true;
    assert!(history.link_episodes("The Example", true).await.is_err());
    assert_eq!(linked(), Some(101));
}

#[tokio::test]
async fn what_sonarr_has_is_asked_when_it_matters() {
    let series = json!([{"id": 42, "title": "The Example", "tvdbId": 100}]);
    let (service, history, sonarr) = with_sonarr(&["The Example"], series);
    history.link_shows(false).await.unwrap();
    history.link_episodes("The Example", false).await.unwrap();
    assert_eq!(history.is_downloaded("E1", "en-US").await, Ok(false));
    sonarr.state().with_file.insert(101);
    assert_eq!(history.is_downloaded("E1", "en-US").await, Ok(true));

    let mut shows = history.shows().unwrap();
    let files = history.current_files(&mut shows, Age::Status).await;
    assert_eq!(files.episodes, HashSet::from(["E1".to_owned()]));
    assert!(shows[0].episodes().next().unwrap().sonarr_is_monitored);

    history.refresh_file_status().await.unwrap();
    assert!(
        service.history().shows().unwrap()[0]
            .episodes()
            .next()
            .unwrap()
            .sonarr_has_file
    );
    sonarr.state().is_down = true;
    history.refresh_file_status().await.unwrap();
    assert!(
        history.shows().unwrap()[0]
            .episodes()
            .next()
            .unwrap()
            .sonarr_has_file
    );
    assert!(history.is_downloaded("E1", "en-US").await.is_err());
    let files = history.current_files(&mut shows, Age::Now).await;
    assert!(files.episodes.is_empty() && files.unavailable.contains_key(&42));
}

#[tokio::test]
async fn matches_that_the_user_chose_are_kept() {
    let series = json!([{"id": 42, "title": "The Example", "tvdbId": 100},
                        {"id": 7, "title": "Something Else", "tvdbId": 200}]);
    let (service, history, _) = with_sonarr(&["The Example"], series);
    let library = service.sonarr().series().await.unwrap();
    let linked = || {
        let show = history.show("The Example").unwrap().unwrap();
        let episode = show.episodes().next().unwrap().sonarr_id;
        (show.sonarr_id, episode)
    };
    let match_again = || async {
        history.link_shows(true).await.unwrap();
        history.link_episodes("The Example", true).await.unwrap();
    };
    match_again().await;
    assert_eq!(linked(), (Some(42), Some(101)));

    let place = Place {
        series: "The Example",
        ..PLACE
    };
    let choose = |choice| history.choose_episode(place, choice);
    choose(Choice::This(103)).await.unwrap();
    match_again().await;
    assert_eq!(linked(), (Some(42), Some(103)));
    assert!(choose(Choice::This(999)).await.is_err());
    choose(Choice::Automatic).await.unwrap();
    assert_eq!(linked(), (Some(42), Some(101)));

    let choose = |choice| history.choose_series("The Example", choice).unwrap();
    choose(Choice::This(&library[1]));
    assert_eq!(linked(), (Some(7), None));
    history.link_shows(true).await.unwrap();
    assert_eq!(linked(), (Some(7), None));

    choose(Choice::Nothing);
    match_again().await;
    assert_eq!(linked(), (None, None));
    let queued = catalog::Episode {
        series_id: Some("The Example".into()),
        series_title: "The Example".into(),
        title: "An Adventure with Character 1".into(),
        ..episode("E1")
    };
    assert_eq!(history.find_in_sonarr(&queued).await, Ok((None, None)));
    assert_eq!(history.is_kept_out_of_sonarr(&queued), Ok(true));

    choose(Choice::Automatic);
    match_again().await;
    assert_eq!(linked(), (Some(42), Some(101)));
    assert_eq!(history.is_kept_out_of_sonarr(&queued), Ok(false));
}

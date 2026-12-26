use serde_json::json;

use super::super::answers::Version;
use super::*;
use crate::test_support::{Answer, StandIn};

fn version(guid: &str, season: &str, locale: &str, original: bool) -> Version {
    Version {
        guid: guid.into(),
        season_guid: season.into(),
        audio_locale: locale.into(),
        original,
        ..Version::default()
    }
}

fn detail(id: &str, label: &str, number: i32, season: &str, versions: &[Version]) -> EpisodeDetail {
    EpisodeDetail {
        id: id.into(),
        title: format!("Episode {label}"),
        episode: Some(label.into()),
        episode_number: Some(number),
        season_number: 1,
        season_id: Some(season.into()),
        season_title: Some(season.into()),
        series_title: "Example".into(),
        versions: Some(versions.to_vec()),
        duration_ms: 1_425_000,
        ..EpisodeDetail::default()
    }
}

fn season(id: &str, identifier: &str) -> SeasonDetail {
    SeasonDetail {
        id: id.into(),
        title: id.into(),
        identifier: Some(identifier.into()),
        ..SeasonDetail::default()
    }
}

fn keys(episodes: &Episodes) -> Vec<&str> {
    episodes.keys().map(String::as_str).collect()
}

#[test]
fn all_dubs_of_an_episode_are_listed_as_one() {
    let versions = [
        version("JP", "JPS", "ja-JP", true),
        version("EN", "ENS", "en-US", false),
    ];
    let (original, dubbed) = (season("JPS", "G|S1"), season("ENS", "G|S1"));
    let episodes = with_final_keys(group([
        (&original, vec![detail("JP", "1", 1, "JPS", &versions)]),
        (&dubbed, vec![detail("EN", "1", 1, "ENS", &versions)]),
    ]));
    assert_eq!(keys(&episodes), ["S1E1"]);
    let listed = describe("S1E1", &episodes["S1E1"], &HashMap::new()).unwrap();
    assert_eq!(listed.languages, ["ja-JP", "en-US"]);
    assert_eq!(
        (listed.number.as_str(), listed.length.as_str()),
        ("1", "23:45")
    );
    assert_eq!(listed.picture, "/notFound.jpg");
}

#[test]
fn specials_come_last_and_keep_apart() {
    let only = |guid| [version(guid, "S", "ja-JP", true)];
    let details = vec![
        detail("A", "OVA", 1, "S", &only("A")),
        detail("B", "OVA", 2, "S", &only("B")),
        detail("C", "13.5", 13, "S", &only("C")),
        detail("D", "13", 13, "S", &only("D")),
        detail("E", "SP", 0, "S", &only("E")),
        detail("F", "FMI1", 14, "S", &only("F")),
    ];
    let season = season("S", "G|S1");
    let episodes = with_final_keys(group([(&season, details)]));
    // "OVA" with a number counts as a regular episode, as Sonarr does.
    assert_eq!(
        keys(&episodes),
        ["S1E1", "S1E2", "S1E13", "S1E14", "SP1_13.5", "SP2_SP"]
    );
    let ids: Vec<_> = episodes
        .values()
        .map(|versions| versions.variants[0].item.id.as_str())
        .collect();
    assert_eq!(ids, ["A", "B", "D", "F", "C", "E"]);
    assert_eq!(number_in_key("SP1_13.5"), "SP1_13.5");
}

#[test]
fn a_dub_season_shared_by_several_originals_is_left_alone() {
    let original = |season| {
        let versions = [
            version("X", season, "ja-JP", true),
            version("Y", "DUB", "en-US", false),
        ];
        detail("X", "1", 1, season, &versions)
    };
    let (one, two) = (season("ONE", "G|S1"), season("TWO", "G|S2"));
    let episodes = group([(&one, vec![original("ONE")]), (&two, vec![original("TWO")])]);
    assert!(original_seasons(&episodes).is_empty());
    let certain = group([(&one, vec![original("ONE")])]);
    assert_eq!(original_seasons(&certain)["DUB"], "ONE");
}

/// Crunchyroll removed the Japanese episode 213 of Fairy Tail but kept its English dub.
#[tokio::test]
async fn an_episode_with_only_a_dub_stays_in_its_season() {
    let title = "Season 2 Part 1 (176-226)";
    let seasons = json!({"data": [
        {"id": "JPS", "title": title, "season_number": 7, "identifier": "G6DQDD3WR|S00363366"},
        {"id": "ENS", "title": title, "season_number": 7, "identifier": "G6DQDD3WR|S00363366"},
        {"id": "BROKEN", "title": "Broken", "season_number": 8, "identifier": "G6DQDD3WR|S9"},
    ]});
    let both = [
        version("JP214", "JPS", "ja-JP", true),
        version("EN214", "ENS", "en-US", false),
    ];
    let titled = |detail| EpisodeDetail {
        season_title: Some(title.into()),
        ..detail
    };
    let original = json!({"data": [titled(detail("JP214", "214", 214, "JPS", &both))]});
    let dubbed = json!({"data": [
        titled(detail("EN213", "213", 213, "ENS", &[version("EN213", "ENS", "en-US", false)])),
        titled(detail("EN214", "214", 214, "ENS", &both)),
    ]});
    let service = StandIn::new(move |request| {
        Answer::ok(match request.path.as_str() {
            "/auth/v1/token" => r#"{"access_token":"visitor","expires_in":300}"#.into(),
            path if path.ends_with("/seasons") => seasons.to_string(),
            path if path.contains("/JPS/") => original.to_string(),
            path if path.contains("/ENS/") => dubbed.to_string(),
            _ => return Answer::new(500, ""),
        })
    });
    let listing = service
        .catalog()
        .list("G6DQDD3WR", None, None)
        .await
        .unwrap();
    let mut numbers: Vec<_> = listing
        .list
        .iter()
        .map(|episode| episode.number.as_str())
        .collect();
    numbers.sort_unstable();
    assert_eq!(numbers, ["213", "214"]);
    assert!(listing
        .list
        .iter()
        .all(|e| e.season_id == "JPS" && e.edition.is_none()));

    // The list only shows it there. What is queued is still the dub.
    let only_dub = listing
        .list
        .iter()
        .find(|episode| episode.number == "213")
        .unwrap();
    assert_eq!(only_dub.languages, ["en-US"]);
    let chosen = select(&listing.data, &["en-US".into()], |key| key == only_dub.key);
    let selection = &chosen[&only_dub.key];
    assert_eq!(
        (
            selection.episode_id.as_str(),
            selection.season_id.as_deref()
        ),
        ("EN213", Some("ENS"))
    );
    assert!(select(&listing.data, &["de-DE".into()], |_| true).is_empty());
}

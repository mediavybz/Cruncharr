use super::*;
use crate::test_support::{Answer, Seen, StandIn};

fn entry(series_id: &str, title: &str) -> Entry {
    Entry {
        id: "E".into(),
        title: "Title".into(),
        series_title: title.into(),
        series_id: Some(series_id.into()),
        episode_number: "1".into(),
        air_date: Local::now(),
        is_premium_only: false,
        is_premiere: false,
        thumbnail_url: None,
        has_aired: true,
        is_upcoming: false,
        audio_locale: Some("ja-JP".into()),
    }
}

fn date(text: &str) -> NaiveDate {
    text.parse().unwrap()
}

fn calendar(service: &StandIn) -> Calendar {
    Calendar::new(service.config.clone(), service.http(), service.catalog())
}

/// Crunchyroll with one episode at noon on 21 October, and a schedule for another show.
fn websites(request: &Seen) -> Answer {
    let noon = Local.with_ymd_and_hms(2026, 10, 21, 12, 0, 0).unwrap();
    match (request.host.as_str(), request.path.as_str()) {
        (_, "/auth/v1/token") => Answer::ok(r#"{"access_token":"visitor","expires_in":300}"#),
        (_, "/content/v2/discover/browse") => Answer::ok(format!(
            r#"{{"total":2,"data":[
                {{"id":"SPECIAL","episode_metadata":{{"series_id":"S","episode_number":null,"episode_air_date":null}}}},
                {{"id":"E1","title":"First","episode_metadata":{{"series_id":"S","series_title":"Example",
                  "season_title":"Season 1","episode":"1","audio_locale":"en-US","premium_available_date":"{}"}}}}]}}"#,
            noon.to_rfc3339()
        )),
        ("graphql.anilist.co", _) => Answer::ok(format!(
            r#"{{"data":{{"Page":{{"pageInfo":{{"hasNextPage":false}},"airingSchedules":[
                {{"episode":2,"airingAt":{},"media":{{"title":{{"english":"Later"}},
                  "externalLinks":[{{"site":"Crunchyroll","url":"https://www.crunchyroll.com/series/LATER/x"}}]}}}},
                {{"episode":5,"airingAt":0,"media":{{"title":{{"english":"Elsewhere"}},"externalLinks":[]}}}}]}}}}}}"#,
            noon.timestamp()
        )),
        _ => Answer::missing(),
    }
}

fn titles(days: &[Day]) -> Vec<&str> {
    days.iter()
        .flat_map(|day| &day.entries)
        .map(|entry| entry.series_title.as_str())
        .collect()
}

#[test]
fn a_week_with_today_is_loaded_again_sooner() {
    for (last_day, expected) in [
        ("2026-11-08", CURRENT_WEEK_LASTS),
        ("2026-11-06", CURRENT_WEEK_LASTS),
        ("2026-11-12", CURRENT_WEEK_LASTS),
        ("2026-11-05", OTHER_WEEK_LASTS),
        ("2026-11-13", OTHER_WEEK_LASTS),
    ] {
        assert_eq!(
            lasts(date(last_day), date("2026-11-06")),
            expected,
            "{last_day}"
        );
    }
}

#[test]
fn a_released_show_replaces_its_announcement() {
    let same = |a: (&str, &str), b: (&str, &str)| is_same_show(&entry(a.0, a.1), &entry(b.0, b.1));
    assert!(same(
        ("G6DQDD3WR", "Fairy Tail"),
        ("g6dqdd3wr", "Fairy Tail (2018)")
    ));
    assert!(!same(("AAAA1", "Fairy Tail"), ("BBBB2", "Fairy Tail")));
    assert!(same(
        ("", "Saga of Tanya the Evil: Season 2"),
        ("", "Saga of Tanya the Evil Season 2")
    ));
    assert!(!same(("", "One Piece"), ("", "Detective Conan")));
    assert!(!same(("", ""), ("", "")));

    let announced = Entry {
        is_upcoming: true,
        ..entry("S", "Example")
    };
    let other = Entry {
        is_upcoming: true,
        ..entry("T", "Other")
    };
    let today = Local::now().date_naive();
    let day = day(today, &[entry("S", "Example")], &[other, announced]);
    assert_eq!(titles(&[day]), ["Example", "Other"]);
}

#[test]
fn episodes_of_a_day_are_in_order() {
    let at = |number: &str, title: &str| Entry {
        episode_number: number.into(),
        air_date: Local.with_ymd_and_hms(2026, 10, 21, 12, 0, 0).unwrap(),
        ..entry("S", title)
    };
    let day = day(
        date("2026-10-21"),
        &[at("10", "B"), at("9", "B"), at("SP", "B"), at("1", "A")],
        &[],
    );
    let numbers: Vec<_> = day
        .entries
        .iter()
        .map(|entry| entry.episode_number.as_str())
        .collect();
    assert_eq!(numbers, ["1", "SP", "9", "10"]);
}

#[test]
fn a_season_without_a_name_is_shown_with_its_series() {
    assert_eq!(season_title("Season 2", "Example"), "Example Season 2");
    assert_eq!(
        season_title("Example Season 2", "Example"),
        "Example Season 2"
    );
    assert_eq!(season_title("", "Example"), "Example");
}

#[test]
fn dubs_can_be_filtered_or_hidden() {
    let dub = Entry {
        audio_locale: Some("en-US".into()),
        ..entry("S", "Example (English Dub)")
    };
    assert!(is_shown(&dub, "none", false) && is_shown(&dub, "en-us", true));
    assert!(!is_shown(&dub, "ja-JP", false) && !is_shown(&dub, "", true));
    assert!(is_shown(
        &Entry {
            is_upcoming: true,
            ..dub
        },
        "ja-JP",
        true
    ));
}

#[tokio::test]
async fn announcements_are_added_only_when_they_are_wanted() {
    let service = StandIn::new(websites);
    let calendar = calendar(&service);
    let show = |upcoming| {
        let change = service.config.update(|config| {
            config.calendar.show_upcoming_episodes = upcoming;
            Ok(())
        });
        change.unwrap();
    };
    let last_day = date("2026-10-25");
    let week = calendar.week(last_day, "en-US", false).await.unwrap();
    assert_eq!((week.len(), week[0].date), (7, date("2026-10-19")));
    assert_eq!(titles(&week), ["Example Season 1"]);
    assert!(!service
        .seen()
        .iter()
        .any(|request| request.host == "graphql.anilist.co"));

    show(true);
    let week = calendar.week(last_day, "en-US", false).await.unwrap();
    assert_eq!(titles(&week), ["Example Season 1", "Later"]);
    show(false);
    let requests = service.seen().len();
    let week = calendar.week(last_day, "en-US", false).await.unwrap();
    assert_eq!(titles(&week), ["Example Season 1"]);
    assert_eq!(service.seen().len(), requests);
}

#[tokio::test]
async fn visitors_at_the_same_time_share_one_load() {
    let service = StandIn::new(websites);
    let calendar = calendar(&service);
    let load = || calendar.week(date("2026-10-25"), "en-US", false);
    let (first, second) = tokio::join!(load(), load());
    assert_eq!(first.unwrap(), second.unwrap());
    let loads = service
        .paths()
        .iter()
        .filter(|path| path.ends_with("/browse"))
        .count();
    assert_eq!(loads, 1);
}

#[tokio::test]
async fn a_failed_load_is_repeated_and_never_replaces_a_good_week() {
    let failing = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let is_failing = failing.clone();
    let service = StandIn::new(move |request| {
        let fails = is_failing.load(std::sync::atomic::Ordering::Relaxed);
        if fails && request.path.ends_with("/browse") {
            return Answer::new(500, "");
        }
        websites(request)
    });
    let calendar = calendar(&service);
    let load = |reload| calendar.week(date("2026-10-25"), "en-US", reload);
    assert!(load(false).await.is_err());
    failing.store(false, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(titles(&load(false).await.unwrap()), ["Example Season 1"]);
    failing.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(titles(&load(true).await.unwrap()), ["Example Season 1"]);
}

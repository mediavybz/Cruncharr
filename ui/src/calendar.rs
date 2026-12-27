//! The episodes of a week, day by day.

use std::collections::HashMap;

use dioxus::prelude::*;
use dioxus::web::WebEventExt;
use futures_util::future::join_all;
use serde::Deserialize;
use serde_json::json;
use wasm_bindgen::JsCast;
use web_sys::HtmlElement;

use crate::add_download::{open_show, Target};
use crate::app::{use_app, App};
use crate::browser::run;
use crate::dates::{self, Form};
use crate::icons::{self, icon};
use crate::languages::{self, LANGUAGES};
use crate::requests::{action_name, add_one, number};
use crate::widgets::{loading, title, Artwork, Empty, IconButton, LoadFailure};
use crate::{format, http};

const LONGEST_LOAD: u32 = 35_000;
const LONGEST_TITLE_LOAD: u32 = 10_000;
/// Stands for "all languages" in the settings.
const ALL: &str = "none";

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Week {
    days: Vec<Day>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Day {
    date: String,
    day_name: String,
    episodes: Vec<Episode>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Episode {
    id: String,
    title: String,
    series_title: String,
    series_id: String,
    season_name: String,
    episode_number: String,
    air_date: String,
    is_premium_only: bool,
    is_premiere: bool,
    thumbnail_url: String,
    has_aired: bool,
    is_upcoming: bool,
    audio_locale: String,
    is_in_history: bool,
    show_history_mark: bool,
    history_download_state: String,
    /// The languages of the entries that were joined.
    #[serde(skip)]
    languages: Vec<String>,
}

impl Episode {
    fn show(&self) -> &str {
        if self.series_title.is_empty() {
            &self.season_name
        } else {
            &self.series_title
        }
    }

    fn is_out(&self) -> bool {
        self.has_aired && !self.is_upcoming
    }

    /// Whether the name is one that many shows have, such as "Season 2".
    fn has_generic_name(&self) -> bool {
        let name = self.series_title.trim().to_lowercase();
        if name == "special" || name == "specials" {
            return true;
        }
        let Some(rest) = name.strip_prefix("season ") else {
            return false;
        };
        let rest = rest.trim_start_matches(|letter: char| letter.is_ascii_digit() || letter == ' ');
        rest.is_empty() || (rest.starts_with('(') && rest.find(')') == Some(rest.len() - 1))
    }
}

/// One entry per episode instead of one per language. The original language comes first.
fn join_languages(episodes: &[Episode]) -> Vec<Episode> {
    let mut joined: Vec<Episode> = Vec::new();
    let show = |episode: &Episode| {
        let id = if episode.series_id.is_empty() {
            episode.show()
        } else {
            &episode.series_id
        };
        id.to_owned()
    };
    for episode in episodes {
        let known = joined.iter().position(|known| {
            show(known) == show(episode) && known.episode_number == episode.episode_number
        });
        let place = known.unwrap_or_else(|| {
            joined.push(episode.clone());
            joined.len() - 1
        });
        let entry = &mut joined[place];
        if !episode.audio_locale.is_empty() && !entry.languages.contains(&episode.audio_locale) {
            entry.languages.push(episode.audio_locale.clone());
        }
        if entry.thumbnail_url.is_empty() {
            entry.thumbnail_url.clone_from(&episode.thumbnail_url);
        }
        if episode.is_in_history {
            entry.is_in_history = true;
            entry.show_history_mark = episode.show_history_mark;
            entry
                .history_download_state
                .clone_from(&episode.history_download_state);
        }
    }
    for entry in &mut joined {
        entry
            .languages
            .sort_by_key(|code| (code != "ja-JP", code.clone()));
    }
    joined
}

/// The language to ask for: the one of the filter, or else the preferred one if there is a dub.
fn dub(filter: &str, offered: &[String], preferred: &str) -> String {
    if filter != ALL {
        return languages::find(offered, filter)
            .map_or(filter, String::as_str)
            .to_owned();
    }
    let found = languages::find(offered, preferred).or(offered.first());
    found.cloned().unwrap_or_default()
}

/// Older versions saved other filters, which now mean "all languages".
fn checked_filter(saved: &str) -> &'static str {
    let known = LANGUAGES
        .iter()
        .find(|(code, _)| code.eq_ignore_ascii_case(saved));
    known.map_or(ALL, |(code, _)| code)
}

/// Weeks from now. Kept for as long as the page is open.
static AHEAD: GlobalSignal<i32> = Signal::global(|| 0);
/// The names of shows whose entries only name the season.
static TITLES: GlobalSignal<HashMap<String, String>> = Signal::global(HashMap::new);

#[component]
pub fn Calendar() -> Element {
    let mut app = use_app();
    let filter = use_memo(move || checked_filter(app.settings.read().text("calendar.dubFilter")));
    let language = use_memo(move || {
        let settings = app.settings.read();
        let language = settings.text("history.lang");
        if language.is_empty() {
            "en-US".to_owned()
        } else {
            language.to_owned()
        }
    });
    let mut is_forced = use_signal(|| false);
    let mut week = use_resource(move || {
        // The server sends the seven days that end with this one.
        let sunday = dates::iso_day(dates::week(AHEAD()).1);
        let mut path = format!(
            "/api/v1/calendar/custom?date={sunday}&language={}&dubFilter={}",
            http::part(&language.read()),
            filter()
        );
        if *is_forced.peek() {
            path += "&forceUpdate=true";
        }
        async move {
            let week = http::get_within::<Week>(&path, LONGEST_LOAD).await;
            is_forced.set(false);
            week
        }
    });
    // Missing names must not delay the calendar.
    use_resource(move || async move {
        let shows: Vec<_> = match &*week.read() {
            Some(Ok(week)) => {
                let episodes = week.days.iter().flat_map(|day| &day.episodes);
                let unnamed = episodes.filter(|episode| episode.has_generic_name());
                unnamed
                    .map(|episode| (episode.series_id.clone(), episode.audio_locale.clone()))
                    .collect()
            }
            _ => return,
        };
        let shows: HashMap<_, _> = shows.into_iter().filter(|(id, _)| !id.is_empty()).collect();
        load_titles(shows).await;
    });
    let (monday, sunday) = dates::week(AHEAD());
    let content = match &*week.read() {
        None => loading("Loading calendar..."),
        Some(Err(_)) => rsx! {
            LoadFailure { title: "Failed to load calendar", onretry: move |_| week.restart() }
        },
        Some(Ok(week)) if week.days.is_empty() => rsx! {
            Empty { symbol: icons::CALENDAR, title: "No calendar data" }
        },
        Some(Ok(week)) => {
            let mut days = week.days.clone();
            if filter() == ALL {
                for day in &mut days {
                    day.episodes = join_languages(&day.episodes);
                }
            }
            // All days share their rows, so cards beside each other end at the same height. The
            // first row has the names of the days.
            let longest = days.iter().map(|day| day.episodes.len()).max();
            let rows = 1 + longest.unwrap_or_default().max(1);
            rsx! {
                div { class: "calendar-grid", id: "calendar-grid", style: "--rows: {rows}",
                    for day in days {
                        DayColumn { key: "{day.date}", day, filter: filter() }
                    }
                }
            }
        }
    };
    rsx! {
        {title("Calendar", "Upcoming episode releases")}
        div { class: "calendar-controls",
            div { class: "calendar-week-nav",
                IconButton {
                    symbol: icons::CHEVRON_LEFT,
                    title: "Previous week",
                    onclick: move |_| *AHEAD.write() -= 1,
                }
                IconButton {
                    symbol: icons::CHEVRON_RIGHT,
                    title: "Next week",
                    onclick: move |_| *AHEAD.write() += 1,
                }
                span { class: "calendar-range", id: "calendar-range",
                    "{dates::day(monday)} – {dates::day(sunday)}"
                }
            }
            div { class: "calendar-center-controls",
                select {
                    class: "form-select",
                    id: "calendar-dub-filter",
                    title: "Filter by audio (dub) language",
                    "aria-label": "Audio language",
                    onchange: move |event| {
                        let filter = checked_filter(&event.value());
                        app.settings.write().set("calendar.dubFilter", json!(filter));
                        run(save_filter(app, filter));
                    },
                    option { value: ALL, selected: filter() == ALL, "All languages" }
                    for (code, name) in LANGUAGES {
                        option { value: code, selected: filter() == code, "{name}" }
                    }
                }
                button {
                    class: "header-btn",
                    onclick: move |_| {
                        is_forced.set(true);
                        week.restart();
                    },
                    {icon(icons::REFRESH)}
                    " Refresh"
                }
            }
        }
        {content}
    }
}

async fn save_filter(app: App, filter: &str) {
    let changes = json!({"calendar": {"dubFilter": filter}});
    if let Err(failure) = http::post("/api/v1/config", changes).await {
        app.fail_because("The filter was not saved", failure);
    }
}

async fn load_titles(shows: HashMap<String, String>) {
    #[derive(Default, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    struct Listed {
        series_title: String,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Listing {
        list: Vec<Listed>,
    }
    let unknown: Vec<_> = shows
        .into_iter()
        .filter(|(id, _)| !TITLES.peek().contains_key(id))
        .collect();
    let requests = unknown.into_iter().map(|(id, language)| async move {
        let path = format!(
            "/api/v1/series/{}/list?dubLang={}",
            http::part(&id),
            http::part(&language)
        );
        let listing = http::get_within::<Listing>(&path, LONGEST_TITLE_LOAD)
            .await
            .ok()?;
        let titles = listing.list.into_iter().map(|listed| listed.series_title);
        Some((id, titles.into_iter().find(|title| !title.is_empty())?))
    });
    let found: Vec<_> = join_all(requests).await.into_iter().flatten().collect();
    if !found.is_empty() {
        TITLES.write().extend(found);
    }
}

#[component]
fn DayColumn(day: Day, filter: &'static str) -> Element {
    let date = dates::moment(&day.date);
    let is_today = date.is_some_and(dates::is_today);
    rsx! {
        div {
            class: if is_today { "calendar-day today" } else { "calendar-day" },
            // Phones show the week in a row that scrolls sideways. It starts with today.
            onmounted: move |event| {
                let column = event.data().try_as_web_event().filter(|_| is_today);
                let column = column.and_then(|column| column.dyn_into::<HtmlElement>().ok());
                let grid = column.as_ref().and_then(|column| column.parent_element());
                let grid = grid.and_then(|grid| grid.dyn_into::<HtmlElement>().ok());
                if let (Some(column), Some(grid)) = (column, grid) {
                    grid.set_scroll_left(column.offset_left() - grid.offset_left());
                }
            },
            div { class: "calendar-day-header",
                div { class: "calendar-day-name", "{day.day_name}" }
                div { class: "calendar-day-date", {date.map(dates::day)} }
            }
            div { class: "calendar-day-content",
                if day.episodes.is_empty() {
                    div { class: "calendar-day-empty", "No episodes" }
                }
                for (place, episode) in day.episodes.into_iter().enumerate() {
                    Card { key: "{episode.id}{place}", episode, filter }
                }
            }
        }
    }
}

#[component]
fn Card(episode: Episode, filter: &'static str) -> Element {
    let app = use_app();
    let is_out = episode.is_out();
    let offered = match episode.languages.as_slice() {
        [] if episode.audio_locale.is_empty() => Vec::new(),
        [] => vec![episode.audio_locale.clone()],
        languages => languages.to_vec(),
    };
    let dub = {
        let (settings, account) = (app.settings.read(), app.account.read());
        let preferred = settings.text("download.defaultAudio");
        let preferred = if preferred.is_empty() {
            &account.preferred_audio_language
        } else {
            preferred
        };
        dub(filter, &offered, preferred)
    };
    let titles = TITLES.read();
    let show = titles
        .get(&episode.series_id)
        .filter(|_| episode.has_generic_name());
    let show = show.map_or(episode.show(), String::as_str).to_owned();
    let line = format::calendar_line(
        &episode.episode_number,
        &episode.title,
        &episode.series_title,
    );
    let time = dates::moment(&episode.air_date).map(|time| dates::written(time, Form::Time));
    let needs_premium =
        episode.is_premium_only && !episode.is_upcoming && !app.account.read().has_premium;
    let artwork = rsx! {
        Artwork { address: episode.thumbnail_url.clone() }
    };
    let action = action_name(app);
    rsx! {
        div {
            class: if episode.is_upcoming { "calendar-episode upcoming" } else { "calendar-episode" },
            if is_out && !episode.id.is_empty() && !episode.series_id.is_empty() {
                button {
                    r#type: "button",
                    class: "calendar-episode-thumb calendar-episode-open",
                    title: "Open series and select this episode",
                    "aria-label": "Open {show} episode {episode.episode_number} in Add Download",
                    onclick: {
                        let (series, id, audio) =
                            (episode.series_id.clone(), episode.id.clone(), dub.clone());
                        move |_| {
                            let target = Target { episode: id.clone(), audio: audio.clone() };
                            run(open_show(app, series.clone(), Some(target)));
                        }
                    },
                    {artwork}
                }
            } else {
                div {
                    class: "calendar-episode-thumb",
                    class: if episode.is_upcoming { "poster" },
                    {artwork}
                }
            }
            div { class: "calendar-episode-body",
                div { class: "calendar-episode-time",
                    if episode.is_in_history && episode.show_history_mark {
                        {history_mark(&episode.history_download_state)}
                    }
                    span { {time} }
                    if episode.is_premiere {
                        span { class: "badge badge-new", "Premiere" }
                    }
                    if episode.is_upcoming {
                        span { class: "badge", "Upcoming" }
                    }
                    if needs_premium {
                        span { class: "badge badge-premium", "Premium" }
                    }
                }
                div { class: "calendar-episode-title", "{show}" }
                if !line.is_empty() {
                    div { class: "calendar-episode-line", "{line}" }
                }
                if !episode.season_name.is_empty() && episode.season_name != episode.series_title {
                    div { class: "calendar-episode-season", "{episode.season_name}" }
                }
                if !offered.is_empty() {
                    div { class: "calendar-episode-langs",
                        for language in &offered {
                            span { key: "{language}", class: "cal-lang", "{language}" }
                        }
                    }
                }
                if is_out {
                    button {
                        class: "header-btn small",
                        title: action,
                        onclick: {
                            let (episode, show) = (episode.clone(), show.clone());
                            move |_| run(add(app, episode.clone(), show.clone(), dub.clone()))
                        },
                        {icon(icons::DOWNLOAD)}
                        if action == "Request in Sonarr" { " Request" } else { " Download" }
                    }
                }
            }
        }
    }
}

fn history_mark(state: &str) -> Element {
    let title = match state {
        "Downloaded" => "Downloaded",
        "PartlyDownloaded" => "Partly downloaded",
        "NotDownloaded" => "Not downloaded",
        _ => "",
    };
    let state = if state.is_empty() {
        "none".to_owned()
    } else {
        state.to_lowercase()
    };
    rsx! {
        span { class: "calendar-history-mark mark-{state}", title }
    }
}

/// The language is sent as a choice of the user: the server then looks up the stream that has it.
async fn add(app: App, episode: Episode, show: String, dub: String) {
    let mut wanted = number(&episode.episode_number);
    wanted["episodeId"] = json!(episode.id);
    wanted["title"] = if episode.episode_number.is_empty() {
        json!(show)
    } else {
        json!(format!("{show} — E{}", episode.episode_number))
    };
    wanted["seriesTitle"] = json!(show);
    wanted["thumbnailUrl"] = json!(episode.thumbnail_url);
    if !dub.is_empty() {
        wanted["selectedDubs"] = json!([dub]);
    }
    add_one(app, wanted).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn episode(series: &str, number: &str, language: &str) -> Episode {
        Episode {
            series_id: series.into(),
            episode_number: number.into(),
            audio_locale: language.into(),
            ..Episode::default()
        }
    }

    #[test]
    fn one_card_lists_all_languages_of_an_episode() {
        let mut downloaded = episode("S1", "1", "ja-JP");
        downloaded.is_in_history = true;
        downloaded.history_download_state = "Downloaded".into();
        let joined = join_languages(&[
            episode("S1", "1", "en-US"),
            episode("S1", "2", "de-DE"),
            downloaded,
            episode("S1", "1", "de-DE"),
        ]);
        assert_eq!(joined.len(), 2);
        assert_eq!(joined[0].languages, ["ja-JP", "de-DE", "en-US"]);
        assert_eq!(joined[0].history_download_state, "Downloaded");
        assert_eq!(joined[1].languages, ["de-DE"]);
    }

    #[test]
    fn the_language_asked_for_is_one_the_episode_has() {
        let offered = ["ja-JP".to_owned(), "de-DE".to_owned()];
        assert_eq!(dub(ALL, &offered, "de-de"), "de-DE");
        assert_eq!(dub(ALL, &offered, "fr-FR"), "ja-JP");
        assert_eq!(dub("de-DE", &offered, "ja-JP"), "de-DE");
        assert_eq!(dub(ALL, &[], "de-DE"), "");
    }

    #[test]
    fn older_filters_mean_all_languages() {
        assert_eq!(checked_filter("EN-us"), "en-US");
        assert_eq!(checked_filter("dubbed"), ALL);
        assert_eq!(checked_filter(""), ALL);
    }

    #[test]
    fn names_that_only_say_the_season_are_recognised() {
        let is_generic = |name: &str| {
            Episode {
                series_title: name.into(),
                ..Episode::default()
            }
            .has_generic_name()
        };
        assert!(["Season 2", "Specials", "season 1 (English Dub)"]
            .into_iter()
            .all(is_generic));
        assert!(!["Season of Love", "Frieren", "Special A", ""]
            .into_iter()
            .any(is_generic));
    }
}

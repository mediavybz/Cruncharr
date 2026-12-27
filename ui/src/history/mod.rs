//! The shows Cruncharr keeps track of.

mod details;
mod finished;
mod overrides;
mod page;
mod shows;
mod sonarr;

use std::rc::Rc;

use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};

pub use details::HistoryDialog;
pub use overrides::{OverridesDialog, OverridesOf};
pub use page::HistoryPage;
use shows::Show;
pub use sonarr::{MatchDialog, MatchOf};

use crate::app::App;
use crate::browser::{confirm, run};
use crate::http;
use crate::requests::{action_name, add_several, number};

#[derive(Default)]
pub struct History {
    /// `None` until they are loaded.
    shows: Option<Vec<Rc<Show>>>,
    /// The last attempt to load them did not work.
    has_failed: bool,
}

#[derive(Default)]
struct Loading {
    /// Counts up with each request. Answers to earlier ones are dropped.
    request: u32,
    is_running: bool,
    /// Shows are matched with Sonarr on their own once for each time the page is opened.
    has_matched: bool,
}

static LOADING: GlobalSignal<Loading> = Signal::global(Loading::default);

impl History {
    fn find(&self, id: &str) -> Option<&Rc<Show>> {
        self.shows.iter().flatten().find(|show| show.id == id)
    }
}

/// Asks for the shows again, unless an answer is on its way.
pub async fn poll(app: App) {
    if !LOADING.peek().is_running {
        load(app, "").await;
    }
}

/// Also asks Sonarr which files it has.
async fn load_anew(app: App) {
    load(app, "?forceRefresh=true").await;
}

async fn load(mut app: App, detail: &str) {
    let request = {
        let mut loading = LOADING.write();
        loading.request += 1;
        loading.is_running = true;
        loading.request
    };
    let answer = http::get::<Vec<Show>>(&format!("/api/v1/history/rich{detail}")).await;
    if LOADING.peek().request != request {
        return;
    }
    LOADING.write().is_running = false;
    match answer {
        Ok(shows) => {
            let shows: Vec<_> = shows.into_iter().map(Rc::new).collect();
            let is_same = {
                let history = app.history.peek();
                !history.has_failed && history.shows.as_ref() == Some(&shows)
            };
            // The page is only drawn again if something changed.
            if !is_same {
                let mut history = app.history.write();
                history.shows = Some(shows);
                history.has_failed = false;
            }
            match_once(app).await;
        }
        Err(_) if app.history.peek().has_failed => {}
        Err(_) => app.history.write().has_failed = true,
    }
}

/// Shows that have no series in Sonarr yet may have got one since.
async fn match_once(app: App) {
    let is_wanted = {
        let history = app.history.peek();
        let mut shows = history.shows.iter().flatten();
        !LOADING.peek().has_matched
            && app.settings.peek().is_on("sonarr.enabled")
            && shows.any(|show| !show.is_in_sonarr())
    };
    if !is_wanted {
        return;
    }
    LOADING.write().has_matched = true;
    // Failures stay quiet: the user did not ask for it, and can do so in the menu.
    let answer = http::act("/api/v1/history/sonarr/match-series")
        .await
        .unwrap_or_default();
    if answer["matched"].as_u64().unwrap_or_default() > 0 {
        Box::pin(load(app, "")).await;
    }
}

/// The show with the files there are right now.
async fn load_show(mut app: App, id: &str) {
    match http::get::<Show>(&format!("/api/v1/history/series/{}", http::part(id))).await {
        Ok(fresh) => {
            let is_same = app
                .history
                .peek()
                .find(id)
                .is_none_or(|known| **known == fresh);
            if !is_same {
                let mut history = app.history.write();
                let known = history
                    .shows
                    .iter_mut()
                    .flatten()
                    .find(|show| show.id == id);
                if let Some(known) = known {
                    *known = Rc::new(fresh);
                }
            }
        }
        Err(_) => {
            app.warn("Could not refresh episode status. Showing the last loaded history.");
        }
    }
}

/// Asks Crunchyroll for the show again.
async fn update(id: &str) -> Result<Value, http::Failure> {
    http::act(&format!("/api/v1/history/update-series/{}", http::part(id))).await
}

async fn refresh_show(app: App, id: String) {
    match update(&id).await {
        Ok(_) => {
            app.succeed("Series refreshed");
            load_anew(app).await;
        }
        Err(failure) => app.fail_because("Failed to refresh series", failure),
    }
}

/// One after the other, so that Crunchyroll does not refuse them.
async fn refresh_shows(app: App, shows: Vec<Rc<Show>>) {
    if shows.is_empty() {
        app.inform("No series to refresh");
        return;
    }
    app.inform(format!("Refreshing {} series...", shows.len()));
    let mut refreshed = 0;
    for show in &shows {
        refreshed += usize::from(update(&show.id).await.is_ok());
    }
    load(app, "").await;
    let text = format!("Refreshed {refreshed} of {} series", shows.len());
    if refreshed == shows.len() {
        app.succeed(text)
    } else {
        app.warn(text)
    }
}

/// Work on the whole History that the server does with one request.
async fn act(app: App, path: &str, during: &str, done: &str) {
    app.inform(during);
    match http::act(path).await {
        Ok(answer) => {
            let message = answer["message"].as_str().filter(|text| !text.is_empty());
            let text = message.unwrap_or(done);
            if answer["sonarrSeriesCount"] == 0 {
                app.fail(text)
            } else {
                app.succeed(text)
            }
            load_anew(app).await;
        }
        Err(failure) => app.fail_because("That did not work", failure),
    }
}

async fn match_shows(app: App) {
    let path = "/api/v1/history/sonarr/match-series";
    act(
        app,
        path,
        "Matching all series with Sonarr...",
        "Sonarr match completed",
    )
    .await;
}

async fn match_episodes(app: App, id: String) {
    let id = http::part(&id);
    let path = format!("/api/v1/history/sonarr/match-episodes/{id}?rematchAll=true");
    act(
        app,
        &path,
        "Matching episodes with Sonarr...",
        "Episodes matched successfully",
    )
    .await;
}

async fn remove_unavailable(app: App) {
    let path = "/api/v1/history/cleanup";
    act(
        app,
        path,
        "Cleaning up unavailable episodes...",
        "Cleanup completed",
    )
    .await;
}

async fn sort_saved(app: App) {
    act(
        app,
        "/api/v1/history/sort",
        "Sorting history...",
        "History sorted",
    )
    .await;
}

fn remove(app: App, show: &Show) {
    let question = format!(
        "Remove \"{}\" from history?\n\nThis only removes it from Cruncharr's history list — your \
         downloaded files are NOT deleted.",
        show.name()
    );
    if !confirm(&question) {
        return;
    }
    let path = format!("/api/v1/history/series/{}", http::part(&show.id));
    run(async move {
        match http::delete(&path).await {
            Ok(_) => {
                app.succeed("Removed from history");
                app.close_dialog();
                load(app, "").await;
            }
            Err(failure) => app.fail_because("Failed to remove from history", failure),
        }
    });
}

/// Requests every episode without a file, of all shows.
async fn add_missing(app: App) {
    let shows: Vec<Show> = match http::get("/api/v1/history/rich?forceRefresh=true").await {
        Ok(shows) => shows,
        Err(failure) => return app.fail_because("Failed to add missing episodes", failure),
    };
    if shows.iter().any(|show| show.sonarr_status_unavailable) {
        app.fail("Sonarr status is unavailable. Retry after the connection recovers.");
        return;
    }
    let mut wanted = Vec::new();
    for show in &shows {
        for season in &show.seasons {
            for episode in season
                .episodes
                .iter()
                .filter(|episode| episode.is_missing())
            {
                let mut request = show.request(episode);
                request["seasonNumber"] = json!(season.number.parse().unwrap_or(1));
                merge(&mut request, number(&episode.number));
                wanted.push(request);
            }
        }
    }
    if wanted.is_empty() {
        app.inform("No missing episodes found");
        return;
    }
    add_several(app, wanted).await;
}

fn merge(request: &mut Value, more: Value) {
    if let (Some(request), Value::Object(more)) = (request.as_object_mut(), more) {
        request.extend(more);
    }
}

/// An episode as Crunchyroll lists it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Listed {
    id: String,
    title: String,
    series_title: String,
    season_id: String,
    season_number: i32,
    episode: Option<String>,
    episode_number: Option<f64>,
    thumbnail_url: Option<String>,
    cover_art_url: Option<String>,
    description: Option<String>,
}

/// Requests all episodes that Crunchyroll has, of one season or the whole show.
fn add_all(app: App, show: Rc<Show>, season: Option<String>) {
    let what = if season.is_some() { "season" } else { "series" };
    if !confirm(&format!(
        "{}: request all episodes in this {what}?",
        action_name(app)
    )) {
        return;
    }
    run(async move {
        let path = format!("/api/v1/series/{}/episodes", http::part(&show.id));
        let listed: Vec<Listed> = match http::get(&path).await {
            Ok(listed) => listed,
            Err(failure) => {
                return app.fail_because(&format!("Failed to queue {what}"), failure);
            }
        };
        let is_wanted = |episode: &Listed| match &season {
            Some(id) => episode.season_id == *id || episode.season_number.to_string() == *id,
            None => true,
        };
        let requests = listed.into_iter().filter(is_wanted).map(|episode| {
            let label = episode
                .episode
                .or(episode.episode_number.map(|number| number.to_string()));
            let mut request = number(&label.unwrap_or_default());
            show.apply_overrides(&episode.id, &mut request);
            let details = json!({
                "episodeId": episode.id,
                "title": episode.title,
                "seriesTitle": episode.series_title,
                "seasonNumber": episode.season_number.max(1),
                "thumbnailUrl": episode.thumbnail_url,
                "coverArtUrl": episode.cover_art_url,
                "description": episode.description,
            });
            merge(&mut request, details);
            request
        });
        add_several(app, requests.collect()).await;
    });
}

/// What to say above the shows.
fn note(app: App) -> &'static str {
    let (history, settings) = (app.history.read(), app.settings.read());
    let Some(shows) = &history.shows else {
        return "";
    };
    if history.has_failed {
        return "History refresh failed. Showing the last loaded history; retrying automatically.";
    }
    if shows.iter().any(|show| show.sonarr_status_unavailable) {
        return "Sonarr file status is temporarily unavailable. Its files cannot be counted until \
                the connection recovers.";
    }
    if settings.is_on("sonarr.enabled") && settings.is_off("history.countSonarr") {
        return "Progress counts Cruncharr files. Sonarr files are shown separately; enable Count \
                Sonarr in Settings to include them.";
    }
    ""
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Order {
    Saved,
    Title,
    MissingFirst,
}

impl Order {
    fn sort(self, shows: &mut [Rc<Show>], rules: &shows::Rules) {
        match self {
            Self::Saved => {}
            Self::Title => shows.sort_by_cached_key(|show| show.title.to_lowercase()),
            Self::MissingFirst => shows.sort_by_cached_key(|show| match show.there(rules) {
                _ if show.is_complete(rules) => 2,
                0 => 0,
                _ => 1,
            }),
        }
    }
}

/// Which shows of the History are listed. Kept for as long as the page is open.
#[derive(Debug, Clone, Default, PartialEq)]
struct Filter {
    text: String,
    /// The code of a language, or empty.
    dub: String,
    progress: Progress,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Progress {
    #[default]
    Any,
    Missing,
    Complete,
    New,
    NotInSonarr,
    Unmatched,
    Awaited,
}

impl Progress {
    const ALL: [(Self, &'static str); 7] = [
        (Self::Any, "All series"),
        (Self::Missing, "Missing episodes"),
        (Self::Complete, "Complete"),
        (Self::New, "New episodes"),
        (Self::NotInSonarr, "Not in Sonarr"),
        (Self::Unmatched, "Unmatched episodes in Sonarr"),
        (Self::Awaited, "Missing, monitored in Sonarr"),
    ];

    fn needs_sonarr(self) -> bool {
        matches!(self, Self::NotInSonarr | Self::Unmatched | Self::Awaited)
    }
}

impl Filter {
    fn shows(&self, show: &Show, rules: &shows::Rules) -> bool {
        let is_wanted = match self.progress {
            Progress::Any => true,
            Progress::Missing => !show.is_complete(rules),
            Progress::Complete => show.is_complete(rules),
            Progress::New => show.has_new_episodes,
            Progress::NotInSonarr => !show.is_in_sonarr(),
            Progress::Unmatched => show.has_unmatched_episodes(),
            Progress::Awaited => show.is_awaited_by_sonarr(),
        };
        is_wanted && show.has_text(&self.text) && (self.dub.is_empty() || show.is_dubbed(&self.dub))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filter_looks_at_name_language_and_progress() {
        let show = json!({"seriesTitle": "Bokurano", "seasons": [{"episodes": [
            {"hasLocalArtifact": true, "availableDubLang": ["ja-JP", "en-US*"]},
            {"hasLocalArtifact": false, "availableDubLang": ["ja-JP"]},
        ]}]});
        let show: Show = serde_json::from_value(show).unwrap();
        let shows = |text: &str, dub: &str, progress| {
            let (text, dub) = (text.into(), dub.into());
            let filter = Filter {
                text,
                dub,
                progress,
            };
            filter.shows(&show, &shows::Rules::default())
        };
        assert!(shows("", "", Progress::Any) && shows("boku", "en-US", Progress::Missing));
        assert!(!shows("naruto", "", Progress::Any));
        assert!(!shows("", "de-DE", Progress::Any));
        assert!(!shows("", "", Progress::Complete) && !shows("", "", Progress::New));
        assert!(shows("", "", Progress::NotInSonarr));
    }

    #[test]
    fn the_filter_finds_what_is_open_in_sonarr() {
        let shows = |episode: Value, progress| {
            let show = json!({"sonarrSeriesId": "7", "seasons": [{"episodes": [episode]}]});
            let show: Show = serde_json::from_value(show).unwrap();
            let filter = Filter {
                progress,
                ..Filter::default()
            };
            filter.shows(&show, &shows::Rules::default())
        };
        let matched = json!({"episodeId": "G1", "sonarrEpisodeId": "5", "sonarrIsMonitored": true});
        assert!(!shows(matched.clone(), Progress::Unmatched));
        assert!(shows(matched, Progress::Awaited));
        assert!(shows(json!({"episodeId": "G1"}), Progress::Unmatched));
        assert!(!shows(json!({"episodeId": "G1"}), Progress::Awaited));
        let left_out = json!({"episodeId": "G1", "sonarrMatchChosen": true});
        assert!(!shows(left_out, Progress::Unmatched));
    }

    #[test]
    fn shows_with_missing_episodes_come_first_if_the_user_wants_so() {
        let show = |title: &str, files: &[bool]| {
            let episodes: Vec<_> = files
                .iter()
                .map(|there| json!({"hasLocalArtifact": there}))
                .collect();
            let value = json!({"seriesTitle": title, "seasons": [{"episodes": episodes}]});
            Rc::new(serde_json::from_value::<Show>(value).unwrap())
        };
        let mut shows = vec![
            show("b", &[true]),
            show("C", &[true, false]),
            show("a", &[false]),
        ];
        let titles = |shows: &[Rc<Show>]| -> String {
            shows.iter().map(|show| show.title.as_str()).collect()
        };
        let rules = shows::Rules::default();
        Order::Saved.sort(&mut shows, &rules);
        assert_eq!(titles(&shows), "bCa");
        Order::MissingFirst.sort(&mut shows, &rules);
        assert_eq!(titles(&shows), "aCb");
        Order::Title.sort(&mut shows, &rules);
        assert_eq!(titles(&shows), "abC");
    }
}

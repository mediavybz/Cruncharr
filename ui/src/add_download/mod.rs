//! The page where episodes of a show are chosen and added to the queue.

mod music;
mod selection;

use std::cmp::Ordering;

use dioxus::prelude::*;
use dioxus::web::WebEventExt;
use futures_util::future::{join, try_join_all};
use serde::Deserialize;
use serde_json::{json, Value};

pub use music::{Music, MusicDialog};
use selection::{Edition, Episode, Listing, Preferred, Show};

use crate::app::{use_app, App, Page};
use crate::browser::{self, run};
use crate::http::Failure;
use crate::icons::{self, icon};
use crate::requests::{action_name, number, report, submit};
use crate::schedule::ScheduleButton;
use crate::widgets::{loading, title, Artwork, Empty, LoadFailure};
use crate::{account, format, http, languages, suggestion};

/// An episode the user asked for by its link, name or place in the calendar.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub episode: String,
    pub audio: String,
}

#[derive(Default)]
enum Content {
    #[default]
    Nothing,
    Loading,
    Show(Show),
    /// The catalog has the show, but no episodes for this account or region.
    Unavailable,
    Failed {
        series: String,
        target: Option<Target>,
    },
}

#[derive(Default)]
pub struct Selection {
    content: Content,
    /// Counts up with each show that is opened. Answers for an earlier one are dropped.
    visit: u32,
    /// What the button says while episodes are added. That goes on when the user leaves.
    progress: Option<String>,
}

impl Selection {
    fn begin(&mut self, content: Content) -> u32 {
        self.content = content;
        self.visit += 1;
        self.visit
    }

    fn show(&self) -> Option<&Show> {
        match &self.content {
            Content::Show(show) => Some(show),
            _ => None,
        }
    }

    fn show_mut(&mut self) -> Option<&mut Show> {
        match &mut self.content {
            Content::Show(show) => Some(show),
            _ => None,
        }
    }
}

/// Starts the page without a show again.
pub fn forget(mut app: App) {
    app.selection.write().begin(Content::Nothing);
}

pub async fn open_show(mut app: App, series: String, target: Option<Target>) {
    if !app.leave_for(Page::AddDownload).await {
        return;
    }
    let visit = app.selection.write().begin(Content::Loading);
    let audio = target
        .as_ref()
        .map(|target| target.audio.as_str())
        .unwrap_or_default();
    let mut dubs = app.settings.peek().list("download.dubLanguages");
    if dubs.is_empty() {
        dubs.push("ja-JP".into());
    }
    if !audio.is_empty() && languages::find(&dubs, audio).is_none() {
        dubs.push(audio.to_owned());
    }
    let wanted: Vec<_> = dubs
        .iter()
        .map(|dub| format!("dubLang={}", http::part(dub)))
        .collect();
    let path = format!(
        "/api/v1/series/{}/list?{}",
        http::part(&series),
        wanted.join("&")
    );
    // The account is asked for as well, in case its language was changed on the website.
    let (listing, ()) = join(http::get::<Listing>(&path), account::load_anew(app)).await;
    if app.selection.peek().visit != visit {
        return;
    }
    let content = match listing {
        Ok(listing) => {
            let mut show = Show::new(series, listing, preferred(app, audio));
            if let Some(Err(reason)) = target.map(|target| show.choose(&target.episode)) {
                app.inform(reason);
            }
            if show.is_empty() {
                Content::Unavailable
            } else {
                Content::Show(show)
            }
        }
        Err(Failure { status: 404, .. }) => Content::Unavailable,
        Err(failure) => {
            app.fail_because("Failed to load series episodes", failure);
            Content::Failed { series, target }
        }
    };
    app.selection.write().content = content;
}

fn preferred(app: App, asked_for: &str) -> Preferred {
    let (account, settings) = (app.account.peek(), app.settings.peek());
    let choices = [
        (asked_for, "the episode you opened"),
        (
            &account.preferred_audio_language,
            "your Crunchyroll account",
        ),
        (
            settings.text("download.defaultAudio"),
            "Settings → Default Audio",
        ),
        ("ja-JP", "the app default"),
    ];
    let (code, source) = choices
        .into_iter()
        .find(|(code, _)| !code.is_empty())
        .unwrap_or_default();
    Preferred {
        code: code.to_owned(),
        source,
        is_required: !asked_for.is_empty(),
    }
}

/// An episode as the server describes it for the queue.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct QueueItem {
    episode_id: String,
    episode_title: String,
    series_title: String,
    season: String,
    episode_number: String,
    image: String,
    selected_dubs: Vec<String>,
    download_subs: Vec<String>,
    hslang: Option<String>,
    video_quality: Option<String>,
    data: Vec<QueueItemMedia>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct QueueItemMedia {
    media_id: String,
}

impl QueueItem {
    /// By season, then by number. Specials come after the numbered episodes.
    fn compare(&self, other: &Self) -> Ordering {
        let number = |text: &str| text.trim().parse::<f64>().unwrap_or(f64::INFINITY);
        let compare = |one: &str, other: &str| number(one).total_cmp(&number(other));
        compare(&self.season, &other.season)
            .then_with(|| compare(&self.episode_number, &other.episode_number))
    }

    /// Without the versions of the episode: they have the id of the original for every dub, and
    /// the server would load the original and call it the dub. It asks Crunchyroll itself.
    fn request(&self) -> Value {
        let mut wanted = number(&self.episode_number);
        wanted["episodeId"] = json!(self.episode_id);
        wanted["title"] = json!(self.episode_title);
        wanted["seriesTitle"] = json!(self.series_title);
        wanted["seasonNumber"] = json!(self.season.trim().parse().unwrap_or(1));
        wanted["thumbnailUrl"] = json!(self.image);
        wanted["selectedDubs"] = json!(self.selected_dubs);
        wanted["selectedSubs"] = json!(self.download_subs);
        wanted["hslang"] = json!(self.hslang.as_deref().unwrap_or("none"));
        wanted["videoQuality"] = json!(self.video_quality);
        wanted
    }
}

/// Everything that is chosen, in the order of release: the queue starts downloads in that order.
async fn queue_items(show: &Show) -> Result<Vec<QueueItem>, String> {
    let requests = show.groups().into_iter().map(|group| async move {
        let keys: Vec<_> = group.episodes.keys().cloned().collect();
        let wanted = json!({
            "episodes": group.episodes, "dubLang": group.dubs, "all": false, "e": keys,
        });
        http::post("/api/v1/series/item-select-multi-dub", wanted).await
    });
    let answers = try_join_all(requests)
        .await
        .map_err(|failure| failure.to_string())?;
    let mut items: Vec<_> = answers
        .iter()
        .filter_map(Value::as_object)
        .flatten()
        .filter_map(|(key, item)| Some((show.place(key), QueueItem::deserialize(item).ok()?)))
        .filter(|(_, item)| !item.episode_id.is_empty())
        .collect();
    items.sort_by(|(place, item), (other_place, other)| {
        item.compare(other).then(place.cmp(other_place))
    });
    if items.is_empty() {
        return Err(
            "No episodes matched the selection. Check the selected audio languages.".into(),
        );
    }
    Ok(items.into_iter().map(|(_, item)| item).collect())
}

/// Each episode is a request of its own, and with Sonarr each is registered there first. A season
/// takes a while, so the button shows how far it is.
async fn add_chosen(mut app: App) {
    let say = |mut app: App, text: String| app.selection.write().progress = Some(text);
    let (show, visit) = {
        let selection = app.selection.peek();
        let Some(show) = selection.show().filter(|_| selection.progress.is_none()) else {
            return;
        };
        (show.clone(), selection.visit)
    };
    say(app, "Preparing…".into());
    let mut added = 0;
    let result: Result<(), String> = async {
        let items = queue_items(&show).await?;
        for (place, item) in items.iter().enumerate() {
            say(app, format!("Adding {} of {}…", place + 1, items.len()));
            if submit(app, item.request()).await?.is_added {
                added += 1;
                mark_watched(app, item).await;
            }
        }
        Ok(())
    }
    .await;
    app.selection.write().progress = None;
    let is_done = result.is_ok();
    report(app, added, result);
    if !is_done {
        return;
    }
    let is_same = app.selection.peek().visit == visit;
    if let Some(show) = app.selection.write().show_mut().filter(|_| is_same) {
        show.choose_none();
    }
    suggestion::check(app).await;
}

async fn mark_watched(app: App, item: &QueueItem) {
    let Some(media) = item.data.first().filter(|media| !media.media_id.is_empty()) else {
        return;
    };
    if app.settings.peek().is_on("crunchyroll.markAsWatched") {
        let id = http::part(&media.media_id);
        // The episode is in the queue either way.
        let _ = http::act(&format!("/api/v1/series/episodes/{id}/mark-watched")).await;
    }
}

#[component]
pub fn AddDownload() -> Element {
    let mut app = use_app();
    let selection = app.selection.read();
    let show = selection.show();
    let detail = if app.account.read().can_download() {
        "Selected episodes download through Cruncharr"
    } else {
        "Sonarr finds selected episodes using its own sources and quality profile"
    };
    let is_adding = selection.progress.is_some();
    let content = match &selection.content {
        Content::Nothing => rsx! {
            Empty {
                symbol: icons::SEARCH,
                title: "Search for a series",
                detail: "Use the search bar at the top to find a series by name or paste a URL",
            }
        },
        Content::Loading => loading("Loading episodes..."),
        Content::Unavailable => rsx! {
            Empty {
                symbol: icons::INFO,
                title: "No episodes available",
                detail: "This Crunchyroll catalog entry has no episodes available for your \
                         account or region.",
            }
        },
        Content::Failed { series, target } => {
            let (series, target) = (series.clone(), target.clone());
            rsx! {
                LoadFailure {
                    title: "Failed to load episodes",
                    onretry: move |_| run(open_show(app, series.clone(), target.clone())),
                }
            }
        }
        Content::Show(show) => episodes(app, show),
    };
    rsx! {
        {title("Add Download", detail)}
        div { class: "season-selector",
            button {
                class: "header-btn primary",
                id: "add-btn",
                disabled: is_adding || !show.is_some_and(Show::has_choice),
                "aria-busy": is_adding.then_some("true"),
                onclick: move |_| run(add_chosen(app)),
                {selection.progress.clone().unwrap_or_else(|| action_name(app).to_owned())}
            }
            label { class: "checkbox-label",
                input {
                    r#type: "checkbox",
                    id: "add-all-checkbox",
                    checked: show.is_some_and(Show::is_all_chosen),
                    onchange: move |event| {
                        choose_all(app, event.checked());
                        let selection = app.selection.peek();
                        browser::check(&event, selection.show().is_some_and(Show::is_all_chosen));
                    },
                }
                " Select all"
            }
            if let Some(show) = show {
                ScheduleButton { key: "{show.id}", series: show.id.clone() }
                button {
                    class: "header-btn",
                    onclick: {
                        let series = show.id.clone();
                        move |_| run(music::open(app, series.clone()))
                    },
                    {icon(icons::MUSIC)}
                    " Music"
                }
            }
            div { class: "season-picker",
                select {
                    class: "form-select",
                    id: "season-dropdown",
                    "aria-label": "Season and edition",
                    onchange: move |event| {
                        if let Some(show) = app.selection.write().show_mut() {
                            show.show_season(event.value());
                        }
                    },
                    match show {
                        None => rsx! { option { "Select season" } },
                        Some(show) => rsx! {
                            for season in show.seasons() {
                                option {
                                    key: "{season.id}",
                                    value: "{season.id}",
                                    selected: season.id == show.season,
                                    "{season.name}"
                                }
                            }
                        },
                    }
                }
            }
        }
        if let Some(edition) = show.and_then(Show::edition) {
            div { class: "edition-note", "aria-live": "polite",
                {badge(edition)}
                " "
                span { "{edition.explanation}" }
                if let Some(source) = edition.source() {
                    " "
                    a { href: "{source}", target: "_blank", rel: "noopener noreferrer", "Source" }
                }
            }
        }
        if let Some(show) = show {
            div { class: "hint info-line", id: "add-default-hint",
                {icon(icons::INFO)}
                " "
                span {
                    "Audio pre-selected: "
                    strong { {languages::name(&show.preferred.code)} }
                    " (from {show.preferred.source}). Changes here only affect this download."
                }
            }
        }
        div { id: "add-episodes-list", {content} }
    }
}

fn choose_all(mut app: App, is_on: bool) {
    let mut selection = app.selection.write();
    let Some(show) = selection.show_mut() else {
        return;
    };
    if !is_on {
        show.choose_none();
        return;
    }
    let missing = show.choose_all();
    let language = languages::name(&show.preferred.code).to_owned();
    drop(selection);
    if missing > 0 {
        app.inform(format!(
            "{} without {language} audio",
            format::count(missing, "episode")
        ));
    }
}

fn badge(edition: &Edition) -> Element {
    rsx! {
        span {
            class: "edition-badge",
            class: if edition.is_unknown() { "edition-unknown" },
            title: "{edition.explanation}",
            "{edition.label}"
        }
    }
}

fn episodes(mut app: App, show: &Show) -> Element {
    let shared = show.shared_dubs();
    let has_several = show.visible().nth(1).is_some();
    rsx! {
        if has_several && !shared.is_empty() {
            div { class: "season-dub-bar",
                span { class: "season-dub-label", "Apply language to all episodes" }
                div { class: "season-dub-chips",
                    for (dub, is_on) in shared {
                        DubButton {
                            key: "{dub.code}",
                            name: dub.name,
                            is_on,
                            onclick: move |_| {
                                if let Some(show) = app.selection.write().show_mut() {
                                    show.set_dub_everywhere(&dub.code, !is_on);
                                }
                            },
                        }
                    }
                }
            }
        }
        for episode in show.visible() {
            EpisodeRow {
                key: "{episode.listed.key}",
                episode: episode.clone(),
                is_chosen: show.is_chosen(&episode.listed.key),
                is_wanted: show.wanted.as_ref() == Some(&episode.listed.key),
                dubs: show.dubs_of(&episode.listed.key),
            }
        }
    }
}

#[component]
fn DubButton(name: String, is_on: bool, onclick: EventHandler) -> Element {
    rsx! {
        button {
            r#type: "button",
            class: "dub-option",
            class: if is_on { "selected" },
            "aria-pressed": "{is_on}",
            onclick: move |event| {
                event.stop_propagation();
                onclick.call(());
            },
            "{name}"
        }
    }
}

#[component]
fn EpisodeRow(
    episode: Episode,
    is_chosen: bool,
    is_wanted: bool,
    dubs: std::collections::BTreeSet<String>,
) -> Element {
    let mut app = use_app();
    let listed = &episode.listed;
    let detail = format::listed_episode(
        &listed.series_title,
        &listed.season_title,
        &listed.episode_num,
        &listed.time,
    );
    let toggle = {
        let episode = episode.clone();
        move || {
            let mut selection = app.selection.write();
            let Some(show) = selection.show_mut() else {
                return;
            };
            if !show.toggle(&episode) {
                let language = languages::name(&show.preferred.code).to_owned();
                drop(selection);
                app.inform(format!(
                    "{language} audio is not available for this episode"
                ));
            }
        }
    };
    let mut toggle_by_row = toggle.clone();
    let mut toggle_by_box = toggle;
    rsx! {
        div {
            class: if is_chosen { "episode-multi-dub selected" } else { "episode-multi-dub" },
            onmounted: move |event| {
                if let Some(row) = event.data().try_as_web_event().filter(|_| is_wanted) {
                    browser::scroll_to(&row);
                }
            },
            onclick: move |_| {
                if !browser::is_marking_text() {
                    toggle_by_row();
                }
            },
            div { class: "episode-thumb", Artwork { address: listed.picture.clone() } }
            div { class: "episode-info",
                div { class: "episode-title",
                    if listed.name.is_empty() { "Unknown Episode" } else { "{listed.name}" }
                }
                div { class: "episode-meta",
                    "{detail} "
                    if let Some(edition) = &listed.edition {
                        {badge(edition)}
                    }
                }
                if !listed.description.is_empty() {
                    div { class: "episode-desc", "{listed.description}" }
                }
                div { class: "dub-selector",
                    span { class: "dub-section-label", "Audio" }
                    for dub in episode.dubs.iter().cloned() {
                        DubButton {
                            key: "{dub.code}",
                            name: dub.name,
                            is_on: dubs.contains(&dub.code),
                            onclick: {
                                let key = listed.key.clone();
                                move |_| {
                                    if let Some(show) = app.selection.write().show_mut() {
                                        show.toggle_dub(&key, &dub.code);
                                    }
                                }
                            },
                        }
                    }
                    if episode.dubs.is_empty() {
                        span { class: "hint", "No dubs available" }
                    }
                }
            }
            input {
                r#type: "checkbox",
                class: "episode-check",
                "aria-label": "Select episode",
                checked: is_chosen,
                onclick: move |event| event.stop_propagation(),
                onchange: {
                    let key = listed.key.clone();
                    move |event| {
                        toggle_by_box();
                        let selection = app.selection.peek();
                        let show = selection.show();
                        browser::check(&event, show.is_some_and(|show| show.is_chosen(&key)));
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(season: &str, number: &str) -> QueueItem {
        QueueItem {
            season: season.into(),
            episode_number: number.into(),
            ..QueueItem::default()
        }
    }

    #[test]
    fn episodes_are_queued_in_the_order_of_release() {
        let mut items = [
            item("2", "1"),
            item("1", "SP1"),
            item("1", "10"),
            item("1", "9.5"),
            item("1", "SP2"),
            item("1", "2"),
        ];
        items.sort_by(QueueItem::compare);
        let order: Vec<_> = items
            .iter()
            .map(|item| format!("{}x{}", item.season, item.episode_number))
            .collect();
        assert_eq!(order, ["1x2", "1x9.5", "1x10", "1xSP1", "1xSP2", "2x1"]);
    }

    #[test]
    fn requests_leave_out_the_versions() {
        let answer = json!({
            "episodeId": "G1", "season": "2", "episodeNumber": "3", "selectedDubs": ["en-US"],
            "data": [{"mediaId": "G1", "versions": []}],
        });
        let request = QueueItem::deserialize(&answer).unwrap().request();
        assert_eq!(request["seasonNumber"], 2);
        assert_eq!(request["episodeNumber"], 3);
        assert_eq!(request["selectedDubs"], json!(["en-US"]));
        assert_eq!(request["hslang"], "none");
        assert!(request.get("versions").is_none());
    }
}

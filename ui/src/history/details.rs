//! The dialog with the seasons and episodes of a show.

use std::rc::Rc;

use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use super::overrides::{open_for_season, open_for_show};
use super::shows::{plain_dubs, Episode, Rules, Season, Show, State};
use super::sonarr::{choose_for_episode, choose_for_show, ComingUp};
use super::{add_all, load_show, match_episodes, refresh_show, remove};
use crate::app::use_app;
use crate::browser::{run, use_work};
use crate::dialogs::Frame;
use crate::icons::{self, icon};
use crate::library::SonarrBadge;
use crate::requests::{add_one, submit};
use crate::schedule::ScheduleButton;
use crate::widgets::{loading, Artwork, CopyButton, Empty, IconButton};
use crate::{http, languages, suggestion};

#[component]
pub fn HistoryDialog(series: String) -> Element {
    let app = use_app();
    use_hook(|| {
        let series = series.clone();
        // Files may have been added or removed since the list was loaded.
        spawn(async move { load_show(app, &series).await });
    });
    let rules = use_memo(move || Rules::new(&app.settings.read()));
    let Some(show) = app.history.read().find(&series).cloned() else {
        return rsx! {};
    };
    let button = |symbol, name: &str, class: &str, work: Callback| {
        rsx! {
            button { class: "header-btn {class}", onclick: move |_| work.call(()),
                {icon(symbol)}
                " {name}"
            }
        }
    };
    let with_show = |work: fn(crate::app::App, &Show)| {
        let show = show.clone();
        Callback::new(move |()| work(app, &show))
    };
    let has_sonarr = app.settings.read().is_on("sonarr.enabled");
    let sonarr_match = match (show.is_in_sonarr(), show.sonarr_match_chosen) {
        (true, _) => format!("Sonarr: {}", show.sonarr_slug_title),
        (false, true) => "Left out of Sonarr".to_owned(),
        (false, false) => "Not matched in Sonarr".to_owned(),
    };
    let footer = rsx! {
        button { class: "header-btn desktop-only", onclick: move |_| app.close_dialog(), "Close" }
        {button(icons::REFRESH, "Refresh", "", with_show(|app, show| {
            run(refresh_show(app, show.id.clone()));
        }))}
        {button(icons::SLIDERS, "Settings", "", with_show(open_for_show))}
        if show.is_in_sonarr() {
            {button(icons::LINK, "Match episodes", "", with_show(|app, show| {
                run(match_episodes(app, show.id.clone()));
                app.close_dialog();
            }))}
        }
        {button(icons::TRASH, "Remove from history", "danger", with_show(remove))}
    };
    rsx! {
        Frame { title: show.name(), footer,
            div { class: "history-detail-header",
                div { class: "history-detail-poster", Artwork { address: show.picture.clone() } }
                div { class: "history-detail-info",
                    div { class: "history-detail-stats", role: "status",
                        span { {show.progress(&rules.read())} }
                        if show.has_new_episodes {
                            span { class: "badge badge-new", "New" }
                        }
                        CopyButton { text: show.name(), what: "Title" }
                    }
                    div { class: "history-detail-meta", "{show.description}" }
                    div { class: "history-detail-actions",
                        ScheduleButton { series: show.id.clone() }
                        if has_sonarr {
                            {button(icons::LINK, &sonarr_match, "", with_show(choose_for_show))}
                        }
                    }
                }
            }
            if has_sonarr && show.is_in_sonarr() {
                ComingUp { sonarr_series: show.sonarr_series_id.clone() }
            }
            for (place, season) in show.seasons.iter().enumerate() {
                SeasonPart { key: "{season.id}", show: show.clone(), place, rules }
            }
            if show.seasons.is_empty() {
                Empty { symbol: icons::INFO, title: "No seasons found" }
            }
        }
    }
}

/// A season that folds out.
#[component]
fn SeasonPart(show: Rc<Show>, place: usize, rules: Memo<Rules>) -> Element {
    let app = use_app();
    let mut is_open = use_signal(|| false);
    let season: &Season = &show.seasons[place];
    rsx! {
        div { class: if is_open() { "history-season open" } else { "history-season" },
            div { class: "history-season-header", onclick: move |_| is_open.toggle(),
                span { class: "season-chevron", {icon(icons::CHEVRON_RIGHT)} }
                span { class: "history-season-title", {season.name()} }
                span { class: "hint", {season.progress(&rules.read())} }
                div { class: "history-season-actions",
                    IconButton {
                        symbol: icons::SLIDERS,
                        title: "Season settings",
                        onclick: {
                            let show = show.clone();
                            move |event: MouseEvent| {
                                event.stop_propagation();
                                open_for_season(app, &show.seasons[place]);
                            }
                        },
                    }
                    IconButton {
                        symbol: icons::DOWNLOAD,
                        title: "Download whole season",
                        onclick: {
                            let show = show.clone();
                            move |event: MouseEvent| {
                                event.stop_propagation();
                                let season = show.seasons[place].id.clone();
                                add_all(app, show.clone(), Some(season));
                            }
                        },
                    }
                }
            }
            div { class: "history-season-body",
                if is_open() {
                    for episode in &season.episodes {
                        EpisodeRow {
                            key: "{episode.id}",
                            show: show.clone(),
                            season: season.id.clone(),
                            episode: episode.clone(),
                            rules,
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn EpisodeRow(show: Rc<Show>, season: String, episode: Episode, rules: Memo<Rules>) -> Element {
    let app = use_app();
    let mut has_options = use_signal(|| false);
    let is_sonarr_down = show.sonarr_status_unavailable;
    let state = episode.state(&rules.read());
    let class = match state {
        State::Missing => "status-none",
        State::Partial => "status-partial",
        State::Complete => "status-full",
    };
    let details = episode.details(&rules.read(), is_sonarr_down);
    rsx! {
        div { class: "history-episode",
            div { class: "history-episode-number", {episode.label()} }
            div { class: "history-episode-title",
                {episode.name()}
            }
            div { class: "history-episode-langs",
                if let Some(badge) = episode.sonarr_badge(is_sonarr_down) {
                    SonarrBadge { badge }
                }
                for dub in episode.downloaded_dubs() {
                    span { key: "{dub}", class: "lang-badge", "{dub}" }
                }
            }
            div { class: "tooltip-container", tabindex: 0, "aria-label": details.join("\n"),
                div { class: "status-icon {class}",
                    if state != State::Missing {
                        {icon(icons::CHECK)}
                    }
                }
                div { class: "tooltip-text",
                    for line in &details {
                        div { "{line}" }
                    }
                }
            }
            div { class: "history-episode-actions",
                if show.is_in_sonarr() {
                    IconButton {
                        symbol: icons::LINK,
                        title: episode.sonarr_match(),
                        class: if episode.is_unmatched() { "unmatched" } else { "" },
                        onclick: {
                            let (show, season, episode) = (show.clone(), season.clone(), episode.clone());
                            move |_| choose_for_episode(app, &show, &season, &episode)
                        },
                    }
                }
                if !episode.has_file() && !is_sonarr_down {
                    IconButton {
                        symbol: icons::SLIDERS,
                        title: "Choose dubs and subtitles",
                        onclick: move |_| has_options.toggle(),
                    }
                    IconButton {
                        symbol: icons::DOWNLOAD,
                        title: "Add to queue with the default dubs and subtitles",
                        onclick: {
                            let wanted = show.request(&episode);
                            move |_| run(add_one(app, wanted.clone()))
                        },
                    }
                }
            }
        }
        if has_options() {
            EpisodeOptions { show, season, episode, onadded: move |_| has_options.set(false) }
        }
    }
}

/// What an episode is offered with, and what is chosen for it to begin with.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Offer {
    episode: Offered,
    dub_list: Vec<String>,
    sub_list: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Offered {
    available_dub_lang: Vec<String>,
    available_soft_subs: Vec<String>,
}

#[component]
fn EpisodeOptions(
    show: Rc<Show>,
    season: String,
    episode: Episode,
    onadded: EventHandler,
) -> Element {
    let app = use_app();
    let work = use_work();
    let mut dubs = use_signal(Vec::<String>::new);
    let mut subs = use_signal(Vec::<String>::new);
    let offer = use_resource({
        let parts = [&show.id, &season, &episode.id]
            .map(|part| http::part(part))
            .join("/");
        move || {
            let path = format!("/api/v1/history/episode-with-dubs/{parts}");
            async move {
                let offer = http::get::<Offer>(&path).await.ok()?;
                let settings = app.settings.peek();
                let chosen = |own: &[String], path: &str| {
                    if own.is_empty() {
                        settings.list(path)
                    } else {
                        own.to_vec()
                    }
                };
                dubs.set(chosen(&offer.dub_list, "download.dubLanguages"));
                subs.set(chosen(&offer.sub_list, "download.softSubs"));
                Some(offer.episode)
            }
        }
    });
    let offer = offer.read();
    let content = match offer.as_ref() {
        None => loading("Loading options…"),
        Some(None) => rsx! {
            span { class: "text-error", "Failed to load options for this episode" }
        },
        Some(Some(offered)) => {
            let dubs_offered = plain_dubs(&offered.available_dub_lang);
            let subs_offered = offered.available_soft_subs.clone();
            let download = move |_| {
                let mut wanted = show.request(&episode);
                let chosen = |offered: &[String], chosen: &[String]| -> Vec<String> {
                    offered
                        .iter()
                        .filter(|code| chosen.contains(code))
                        .cloned()
                        .collect()
                };
                let lists = [
                    ("selectedDubs", chosen(&dubs_offered, &dubs.peek())),
                    ("selectedSubs", chosen(&subs_offered, &subs.peek())),
                ];
                for (name, languages) in lists {
                    wanted[name] = if languages.is_empty() {
                        json!(null)
                    } else {
                        json!(languages)
                    };
                }
                work.start(async move {
                    match submit(app, wanted).await {
                        Err(reason) => return app.fail(reason),
                        Ok(admission) if admission.is_added => {
                            app.succeed("Added to queue with selected dubs/subs");
                        }
                        Ok(_) => app.inform("Episode is already in the queue"),
                    }
                    // The user may have closed the dialog in the meantime.
                    if dubs.try_peek().is_ok() {
                        onadded.call(());
                    }
                    suggestion::check(app).await;
                });
            };
            rsx! {
                Choices { name: "Dubs", languages: plain_dubs(&offered.available_dub_lang), chosen: dubs }
                Choices {
                    name: "Subtitles",
                    languages: offered.available_soft_subs.clone(),
                    chosen: subs,
                }
                button { class: "header-btn", disabled: work.is_busy(), onclick: download,
                    {icon(icons::DOWNLOAD)}
                    " Download selected"
                }
            }
        }
    };
    rsx! {
        div { class: "episode-options-panel", {content} }
    }
}

#[component]
fn Choices(name: &'static str, languages: Vec<String>, chosen: Signal<Vec<String>>) -> Element {
    rsx! {
        div { class: "option-group",
            strong { "{name}" }
            for code in languages.iter().cloned() {
                label { key: "{code}", class: "checkbox-label",
                    input {
                        r#type: "checkbox",
                        checked: chosen.read().contains(&code),
                        onchange: {
                            let code = code.clone();
                            move |event: FormEvent| {
                                let mut chosen = chosen.write();
                                chosen.retain(|known| *known != code);
                                if event.checked() {
                                    chosen.push(code.clone());
                                }
                            }
                        },
                    }
                    " "
                    {languages::name(&code)}
                }
            }
            if languages.is_empty() {
                span { class: "hint", "None available" }
            }
        }
    }
}

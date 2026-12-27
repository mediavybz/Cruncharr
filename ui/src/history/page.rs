//! The shows of the History as posters or as a table.

use std::rc::Rc;

use dioxus::prelude::*;

use super::finished::FinishedList;
use super::overrides::open_for_show;
use super::shows::{Rules, Show};
use super::{
    add_all, add_missing, load_anew, match_episodes, match_shows, note, poll, refresh_show,
    refresh_shows, remove_unavailable, sort_saved, Filter, Order, Progress,
};
use crate::app::{use_app, App};
use crate::browser::{self, confirm, run};
use crate::dialogs::Dialog;
use crate::icons::{self, icon, Symbol};
use crate::languages::LANGUAGES;
use crate::menu::{Action, Menu};
use crate::widgets::{loading, title, Empty, IconButton, LoadFailure, Poster};

const SHOWN_IN_POPUP: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq)]
enum View {
    Posters,
    Table,
    Downloads,
}

// Kept for as long as the page is open.
static FILTER: GlobalSignal<Filter> = Signal::global(Filter::default);
static VIEW: GlobalSignal<View> = Signal::global(|| View::Posters);
static ORDER: GlobalSignal<Order> = Signal::global(|| Order::Saved);

fn open(mut app: App, show: &Show) {
    app.dialog.set(Some(Dialog::History(show.id.clone())));
}

#[component]
pub fn HistoryPage() -> Element {
    let app = use_app();
    use_hook(|| run(poll(app)));
    let rules = use_memo(move || Rules::new(&app.settings.read()));
    let shown = use_memo(move || {
        let history = app.history.read();
        let filter = FILTER.read();
        let shows = history.shows.iter().flatten();
        let mut shows: Vec<_> = shows
            .filter(|show| filter.shows(show, &rules.read()))
            .cloned()
            .collect();
        ORDER.read().sort(&mut shows, &rules.read());
        shows
    });
    // Everything that is listed, if a filter is set that is not all.
    let all = move || app.history.peek().shows.clone().unwrap_or_default();
    let sort = move |order: Order, name: &'static str| {
        move |()| {
            *ORDER.write() = order;
            app.succeed(format!("Sorted by {name}"));
        }
    };
    let action = |symbol, name, run| Action { symbol, name, run };
    let sonarr_actions = vec![
        action(
            icons::LINK,
            "Match all series",
            use_callback(move |()| run(match_shows(app))),
        ),
        action(
            icons::REFRESH,
            "Refresh Sonarr status",
            use_callback(move |()| run(load_anew(app))),
        ),
    ];
    let maintain_actions = vec![
        action(
            icons::REFRESH,
            "Refresh all series",
            use_callback(move |()| run(refresh_shows(app, all()))),
        ),
        action(
            icons::SORT,
            "Sort saved history",
            use_callback(move |()| {
                *ORDER.write() = Order::Saved;
                run(sort_saved(app));
            }),
        ),
        action(
            icons::TRASH,
            "Remove unavailable episodes",
            use_callback(move |()| {
                if confirm("Remove unavailable episodes from history?") {
                    run(remove_unavailable(app));
                }
            }),
        ),
    ];
    let sort_actions = vec![
        action(
            icons::SORT,
            "Title, A to Z",
            use_callback(sort(Order::Title, "title")),
        ),
        action(
            icons::DOWNLOAD,
            "Missing episodes first",
            use_callback(sort(Order::MissingFirst, "missing episodes")),
        ),
    ];
    let history = app.history.read();
    let lists_shows = VIEW() != View::Downloads;
    let content = match &history.shows {
        _ if !lists_shows => rsx! { FinishedList { filter: FILTER.read().clone() } },
        None if history.has_failed => rsx! {
            LoadFailure { title: "Failed to load history", onretry: move |_| run(poll(app)) }
        },
        None => loading("Loading history..."),
        Some(shows) if shows.is_empty() => rsx! {
            Empty {
                symbol: icons::LIBRARY,
                title: "No history yet",
                detail: "Completed downloads will appear here",
            }
        },
        Some(_) if shown.read().is_empty() => rsx! {
            Empty {
                symbol: icons::SEARCH,
                title: "No matches found",
                detail: "Try a different search term or filter",
            }
        },
        Some(_) if VIEW() == View::Posters => rsx! {
            div { class: "history-poster-grid",
                for show in shown.read().iter() {
                    ShowPoster { key: "{show.id}", show: show.clone(), rules }
                }
            }
        },
        Some(_) => rsx! {
            div { class: "history-table",
                table {
                    thead {
                        tr {
                            th { "Series" }
                            th { "Status" }
                            th { "Sonarr" }
                            th { "Progress" }
                            th { span { class: "visually-hidden", "Actions" } }
                        }
                    }
                    tbody {
                        for show in shown.read().iter() {
                            ShowRow { key: "{show.id}", show: show.clone(), rules }
                        }
                    }
                }
            }
        },
    };
    rsx! {
        {title("History", "Download history and tracked series")}
        div { class: "history-toolbar",
            Search {}
            Choices { has_progress: lists_shows }
            if lists_shows {
                button {
                    class: "header-btn",
                    title: "Check Crunchyroll again for the series shown below",
                    onclick: move |_| run(refresh_shows(app, shown.peek().clone())),
                    {icon(icons::REFRESH)}
                    " Refresh"
            }
            button {
                class: "header-btn",
                title: "Queue every missing episode across all series",
                onclick: move |_| {
                    let question = "This will add all missing episodes across all series to the \
                                    queue. Continue?";
                    if confirm(question) {
                        run(add_missing(app));
                    }
                },
                {icon(icons::DOWNLOAD)}
                " Add missing"
            }
            Menu { symbol: icons::LINK, name: "Sonarr", actions: sonarr_actions }
            Menu { symbol: icons::WRENCH, name: "Maintain", actions: maintain_actions }
            }
            div { class: "history-view-options",
                if lists_shows {
                    Menu { symbol: icons::SORT, name: "Sort", actions: sort_actions }
                }
                div { class: "segmented", role: "group", "aria-label": "History view",
                    {view_button(View::Posters, icons::GRID, "Posters")}
                    {view_button(View::Table, icons::LIST, "Table")}
                    {view_button(View::Downloads, icons::DOWNLOAD, "Downloads")}
                }
            }
        }
        if lists_shows {
            div { id: "history-status", class: "history-status", role: "status", {note(app)} }
        }
        div { id: "history-content", {content} }
    }
}

fn view_button(view: View, symbol: Symbol, name: &str) -> Element {
    let is_active = VIEW() == view;
    rsx! {
        button {
            class: if is_active { "active" },
            "aria-pressed": "{is_active}",
            onclick: move |_| *VIEW.write() = view,
            {icon(symbol)}
            " {name}"
        }
    }
}

#[component]
fn Choices(has_progress: bool) -> Element {
    let app = use_app();
    let offered = use_memo(move || {
        let history = app.history.read();
        let is_offered = |code: &str| {
            history
                .shows
                .iter()
                .flatten()
                .any(|show| show.is_dubbed(code))
        };
        let offered = LANGUAGES.into_iter().filter(|(code, _)| is_offered(code));
        offered.collect::<Vec<_>>()
    });
    let filter = FILTER.read();
    let has_sonarr = app.settings.read().is_on("sonarr.enabled");
    let progress = Progress::ALL
        .into_iter()
        .filter(|(progress, _)| has_sonarr || !progress.needs_sonarr());
    rsx! {
        if has_progress {
            select {
                class: "form-select",
                "aria-label": "Progress",
                onchange: move |event| {
                    let chosen = Progress::ALL.into_iter().find(|(_, name)| *name == event.value());
                    FILTER.write().progress = chosen.map(|(progress, _)| progress).unwrap_or_default();
                },
                for (progress, name) in progress {
                    option { value: name, selected: filter.progress == progress, "{name}" }
                }
            }
        }
        select {
            class: "form-select",
            "aria-label": "Dub language",
            onchange: move |event| FILTER.write().dub = event.value(),
            option { value: "", "Any dub" }
            for (code, name) in offered() {
                option { value: code, selected: filter.dub == code, "{name}" }
            }
        }
    }
}

/// Filters the page, and lists the first matches to open them at once.
#[component]
fn Search() -> Element {
    let app = use_app();
    let mut is_open = use_signal(|| false);
    browser::use_way_out(".history-filter", move || {
        if *is_open.peek() {
            is_open.set(false);
        }
    });
    let text = &FILTER.read().text;
    let history = app.history.read();
    let shows = history.shows.iter().flatten();
    let found: Vec<_> = shows
        .filter(|show| show.has_text(text))
        .take(SHOWN_IN_POPUP)
        .collect();
    rsx! {
        div { class: "history-filter",
            div { class: "search-field",
                {icon(icons::SEARCH)}
                input {
                    r#type: "text",
                    id: "history-search-input",
                    placeholder: "Filter history...",
                    "aria-label": "Filter history",
                    value: "{text}",
                    onfocus: move |_| is_open.set(true),
                    oninput: move |event| {
                        FILTER.write().text = event.value();
                        is_open.set(true);
                    },
                }
                if !text.is_empty() && !is_open() {
                    div { class: "search-active-dot" }
                }
            }
            if is_open() && VIEW() != View::Downloads {
                div { class: "search-popup", id: "history-search-popup",
                    for show in found.iter().copied() {
                        div {
                            key: "{show.id}",
                            class: "search-result-item",
                            onclick: {
                                let show = show.clone();
                                move |_| {
                                    is_open.set(false);
                                    open(app, &show);
                                }
                            },
                            div { class: "search-result-info",
                                div { class: "search-result-title", {show.name()} }
                                div { class: "search-result-desc", "{show.description}" }
                            }
                        }
                    }
                    if found.is_empty() {
                        div { class: "popup-note", "No matching series" }
                    }
                }
            }
        }
    }
}

#[component]
fn ShowPoster(show: Rc<Show>, rules: Memo<Rules>) -> Element {
    let app = use_app();
    rsx! {
        Poster {
            title: show.name(),
            picture: show.picture.clone(),
            flag: if show.has_new_episodes { "New" } else { "" },
            badge: show.sonarr_badge(),
            lines: vec![show.progress(&rules.read())],
            next_air: show.sonarr_next_air_date.clone(),
            onopen: move |_| open(app, &show),
        }
    }
}

#[component]
fn ShowRow(show: Rc<Show>, rules: Memo<Rules>) -> Element {
    let app = use_app();
    let (there, total) = (show.there(&rules.read()), show.total());
    let (class, state) = match (there, total) {
        (_, 0) => ("badge", "Empty"),
        (0, _) => ("badge", "None"),
        _ if there >= total => ("badge badge-done", "Complete"),
        _ => ("badge badge-downloading", "Partial"),
    };
    let sonarr = show.sonarr_text();
    let action = |symbol: Symbol, title: &'static str, work: fn(App, Rc<Show>)| {
        let show = show.clone();
        rsx! {
            IconButton {
                symbol,
                title,
                onclick: move |event: MouseEvent| {
                    event.stop_propagation();
                    work(app, show.clone());
                },
            }
        }
    };
    rsx! {
        tr {
            class: "clickable",
            onclick: {
                let show = show.clone();
                move |_| {
                    if !browser::is_marking_text() {
                        open(app, &show);
                    }
                }
            },
            td { "data-label": "Series",
                div { class: "table-title",
                    {show.name()}
                    if show.has_new_episodes {
                        " "
                        span { class: "badge badge-new", "New" }
                    }
                }
                if !show.description.is_empty() {
                    div { class: "table-desc", "{show.description}" }
                }
            }
            td { "data-label": "Status", span { class, "{state}" } }
            td { "data-label": "Sonarr", title: "{show.sonarr_slug_title}",
                if sonarr.is_empty() {
                    span { class: "hint",
                        if show.sonarr_match_chosen { "Left out" } else { "Not matched" }
                    }
                } else {
                    "{sonarr}"
                }
            }
            td { "data-label": "Progress", "{there} / {total}" }
            td { class: "table-actions",
                {action(icons::REFRESH, "Refresh from Crunchyroll", |app, show| {
                    run(refresh_show(app, show.id.clone()));
                })}
                {action(icons::DOWNLOAD, "Download all episodes", |app, show| {
                    add_all(app, show, None);
                })}
                if show.is_in_sonarr() {
                    {action(icons::LINK, "Match episodes with Sonarr again", |app, show| {
                        run(match_episodes(app, show.id.clone()));
                    })}
                }
                {action(icons::SLIDERS, "Series settings", |app, show| open_for_show(app, &show))}
            }
        }
    }
}

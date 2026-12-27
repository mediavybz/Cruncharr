//! The web page of Cruncharr. The server delivers it as WebAssembly.

mod account;
mod add_download;
mod app;
mod browse;
mod browser;
mod calendar;
mod candidates;
mod catalog;
mod dates;
mod dialogs;
mod downloads;
mod format;
mod history;
mod http;
mod icons;
mod languages;
mod library;
mod live;
mod menu;
mod messages;
mod requests;
mod schedule;
mod search;
mod seasonal;
mod seasons;
mod settings;
mod suggestion;
mod theme;
mod widgets;

use dioxus::prelude::*;
use web_sys::{Event, KeyboardEvent};

use app::{use_app, App, Page};
use browser::run;
use icons::{icon, Symbol};
use widgets::{Artwork, IconButton};

fn main() {
    dioxus::launch(Cruncharr);
}

#[component]
fn Cruncharr() -> Element {
    let mut app = use_context_provider(App::new);
    use_hook(|| start(app));
    browser::use_listener("resize", move |_: Event| {
        let is_narrow = browser::is_narrow();
        if *app.is_narrow.peek() != is_narrow {
            app.is_narrow.set(is_narrow);
        }
    });
    browser::use_listener("keydown", move |event: KeyboardEvent| {
        if event.key() == "Escape" {
            app.close_dialog();
            app.has_sheet.set(false);
        }
    });
    use_effect(move || theme::apply(&app.settings.read()));
    rsx! {
        theme::Background {}
        div { class: "app-container",
            Sidebar {}
            main { class: "main-content",
                TopBar {}
                Content {}
            }
        }
        dialogs::Dialogs {}
        MoreSheet {}
        suggestion::SuggestionCard {}
        messages::Messages {}
    }
}

fn start(app: App) {
    if let Some(splash) = browser::element("loading-splash") {
        // It fades out first.
        splash.set_class_name("hidden");
        run(async move {
            browser::pause(500).await;
            splash.remove();
        });
    }
    run(async move {
        settings::load(app).await;
    });
    run(app::load_version(app));
    run(suggestion::load(app));
    run(live::follow_queue(app));
    run(live::keep_up(app));
    run(catalog::prepare(app));
}

#[component]
fn Content() -> Element {
    let app = use_app();
    // Every page starts at the top.
    use_effect(move || {
        app.visit.read();
        if let Some(content) = browser::element("content") {
            content.set_scroll_top(0);
        }
    });
    rsx! {
        div { class: "content", id: "content",
            // Another key makes the page anew, also when it is opened once more.
            for visit in [*app.visit.read()] {
                OpenPage { key: "{visit}", page: *app.page.read() }
            }
        }
    }
}

#[component]
fn OpenPage(page: Page) -> Element {
    match page {
        Page::Downloads => rsx! { downloads::Downloads {} },
        Page::AddDownload => rsx! { add_download::AddDownload {} },
        Page::Calendar => rsx! { calendar::Calendar {} },
        Page::Seasons => rsx! { seasons::Seasons {} },
        Page::History => rsx! { history::HistoryPage {} },
        Page::Browse => rsx! { browse::Browse {} },
        Page::Seasonal => rsx! { seasonal::Seasonal {} },
        Page::Account => rsx! { account::AccountPage {} },
        Page::Settings => rsx! { settings::SettingsPage {} },
    }
}

struct Entry {
    page: Page,
    symbol: Symbol,
    /// Phones have room for the other pages only, and show these in the sheet.
    is_in_sheet: bool,
}

const fn entry(page: Page, symbol: Symbol, is_in_sheet: bool) -> Entry {
    Entry {
        page,
        symbol,
        is_in_sheet,
    }
}

const ENTRIES: [Entry; 7] = [
    entry(Page::Downloads, icons::NAV_DOWNLOADS, false),
    entry(Page::AddDownload, icons::NAV_ADD, false),
    entry(Page::Calendar, icons::CALENDAR, false),
    entry(Page::Seasons, icons::CLOCK, true),
    entry(Page::History, icons::LIBRARY, false),
    entry(Page::Browse, icons::NAV_BROWSE, true),
    entry(Page::Seasonal, icons::SUN, true),
];
const SYSTEM_ENTRIES: [Entry; 2] = [
    entry(Page::Account, icons::USER, true),
    entry(Page::Settings, icons::GEAR, true),
];

#[component]
fn Sidebar() -> Element {
    let mut app = use_app();
    let is_sheet_page = ENTRIES
        .iter()
        .chain(&SYSTEM_ENTRIES)
        .any(|entry| entry.is_in_sheet && entry.page == *app.page.read());
    let is_more_active = *app.is_narrow.read() && is_sheet_page;
    let has_sheet = *app.has_sheet.read();
    rsx! {
        aside { class: "sidebar",
            div { class: "sidebar-header",
                img { src: "/logo.png?v=2", alt: "Cruncharr", class: "sidebar-logo-img" }
                div { class: "sidebar-title", "CrunchArr" }
            }
            nav { class: "sidebar-nav",
                for entry in &ENTRIES {
                    NavLink { page: entry.page, symbol: entry.symbol, is_in_sheet: entry.is_in_sheet }
                }
            }
            div { class: "sidebar-system",
                div { class: "nav-section-title", "System" }
                for entry in &SYSTEM_ENTRIES {
                    NavLink { page: entry.page, symbol: entry.symbol, is_in_sheet: entry.is_in_sheet }
                }
                a {
                    href: "#",
                    class: if is_more_active { "nav-item nav-more active" } else { "nav-item nav-more" },
                    id: "mobile-more-nav",
                    "aria-controls": "more-sheet",
                    "aria-expanded": "{has_sheet}",
                    onclick: move |event| {
                        event.prevent_default();
                        app.has_sheet.toggle();
                    },
                    span { class: "nav-icon", {icon(icons::DOTS)} }
                    span { "More" }
                }
            }
            Footer {}
        }
    }
}

#[component]
fn NavLink(page: Page, symbol: Symbol, is_in_sheet: bool) -> Element {
    let app = use_app();
    let is_active = *app.page.read() == page && !(is_in_sheet && *app.is_narrow.read());
    rsx! {
        a {
            href: "#",
            class: "nav-item",
            class: if is_in_sheet { "nav-secondary" },
            class: if is_active { "active" },
            "data-page": page.id(),
            "aria-current": is_active.then_some("page"),
            onclick: move |event| {
                event.prevent_default();
                add_download::forget(app);
                app.open(page);
            },
            span { class: "nav-icon", {icon(symbol)} }
            span { "{page.name()}" }
        }
    }
}

#[component]
fn Footer() -> Element {
    let app = use_app();
    let (state, name) = match *app.is_connected.read() {
        Some(true) => ("ok", "Connected"),
        Some(false) => ("error", "Disconnected"),
        None => ("", "Connecting"),
    };
    let version = app.version.read();
    rsx! {
        div { class: "sidebar-footer",
            div { class: "version-pill", title: name,
                span { class: "status-dot {state}" }
                span {
                    if version.is_empty() { "Loading version…" } else { "v{version}" }
                }
            }
            {outside_link("https://github.com/mediavybz/Cruncharr", "View Cruncharr on GitHub", 16, icons::GITHUB)}
            {outside_link("https://codeberg.org/YomuLoad/CRD/releases", "Cruncharr on Codeberg", 24, icons::CODEBERG)}
            // There is no page for donations yet.
            a {
                class: "github-link",
                href: "#",
                title: "Buy me a coffee (coming soon)",
                "aria-label": "Buy me a coffee",
                onclick: |event| event.prevent_default(),
                {mark(24, icons::COFFEE)}
            }
        }
    }
}

fn outside_link(address: &str, name: &str, grid: u32, drawing: &'static str) -> Element {
    rsx! {
        a {
            class: "github-link",
            href: address,
            target: "_blank",
            rel: "noopener noreferrer",
            title: name,
            "aria-label": name,
            {mark(grid, drawing)}
        }
    }
}

fn mark(grid: u32, drawing: &'static str) -> Element {
    rsx! {
        svg {
            view_box: "0 0 {grid} {grid}",
            fill: "currentColor",
            "aria-hidden": "true",
            dangerous_inner_html: drawing,
        }
    }
}

#[component]
fn TopBar() -> Element {
    let app = use_app();
    let account = app.account.read();
    rsx! {
        header { class: "header",
            search::Search {}
            if account.is_authenticated {
                div {
                    class: "topbar-profile",
                    title: "Account",
                    onclick: move |_| app.open(Page::Account),
                    div { class: "topbar-profile-avatar",
                        Artwork { address: account.picture(), placeholder: icons::USER }
                    }
                    div { class: "topbar-profile-name", "{account.short_name()}" }
                }
            }
        }
    }
}

/// The pages for which the bar of a phone has no room.
#[component]
fn MoreSheet() -> Element {
    let mut app = use_app();
    let is_open = *app.has_sheet.read();
    let entries = ENTRIES
        .iter()
        .chain(&SYSTEM_ENTRIES)
        .filter(|entry| entry.is_in_sheet);
    rsx! {
        div {
            class: if is_open { "more-sheet-overlay open" } else { "more-sheet-overlay" },
            id: "more-sheet",
            "aria-hidden": "{!is_open}",
            onclick: move |_| app.has_sheet.set(false),
            div {
                class: "more-sheet",
                role: "menu",
                "aria-label": "More navigation",
                onclick: move |event| event.stop_propagation(),
                div { class: "more-sheet-handle" }
                div { class: "more-sheet-heading",
                    span { "More" }
                    IconButton {
                        symbol: icons::X,
                        title: "Close more navigation",
                        onclick: move |_| app.has_sheet.set(false),
                    }
                }
                for page in entries {
                    a {
                        href: "#",
                        class: "more-sheet-item",
                        onclick: {
                            let page = page.page;
                            move |event: MouseEvent| {
                                event.prevent_default();
                                app.open(page);
                            }
                        },
                        span { class: "nav-icon", {icon(page.symbol)} }
                        span { "{page.page.name()}" }
                    }
                }
            }
        }
    }
}

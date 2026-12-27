//! One set of line icons on a 24 by 24 grid. They take the text colour of the control they are in.

use dioxus::prelude::*;

/// The drawing of an icon.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Symbol(&'static str);

pub fn icon(symbol: Symbol) -> Element {
    rsx! {
        svg {
            class: "icon",
            view_box: "0 0 24 24",
            "aria-hidden": "true",
            dangerous_inner_html: symbol.0,
        }
    }
}

pub const ALERT: Symbol = Symbol(
    r#"<path d="M10.29 3.86 1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z"/><path d="M12 9v4M12 17h.01"/>"#,
);
pub const ARROW_UP: Symbol = Symbol(r#"<path d="M12 19V5M5 12l7-7 7 7"/>"#);
pub const CALENDAR: Symbol =
    Symbol(r#"<rect x="3" y="4" width="18" height="18" rx="2"/><path d="M16 2v4M8 2v4M3 10h18"/>"#);
pub const CHECK: Symbol = Symbol(r#"<path d="M20 6 9 17l-5-5"/>"#);
pub const CHEVRON_LEFT: Symbol = Symbol(r#"<path d="m15 18-6-6 6-6"/>"#);
pub const CHEVRON_RIGHT: Symbol = Symbol(r#"<path d="m9 18 6-6-6-6"/>"#);
pub const COPY: Symbol = Symbol(
    r#"<rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>"#,
);
pub const DOWNLOAD: Symbol =
    Symbol(r#"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M7 10l5 5 5-5M12 15V3"/>"#);
pub const ERROR: Symbol =
    Symbol(r#"<circle cx="12" cy="12" r="10"/><path d="m15 9-6 6M9 9l6 6"/>"#);
pub const EYE: Symbol = Symbol(
    r#"<path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8S1 12 1 12z"/><circle cx="12" cy="12" r="3"/>"#,
);
pub const EYE_OFF: Symbol = Symbol(
    r#"<path d="M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8a18.5 18.5 0 0 1-2.16 3.19M14.12 14.12a3 3 0 1 1-4.24-4.24M1 1l22 22"/>"#,
);
pub const FILM: Symbol = Symbol(
    r#"<rect x="2" y="3" width="20" height="18" rx="2"/><path d="M7 3v18M17 3v18M2 12h20M2 7.5h5M2 16.5h5M17 7.5h5M17 16.5h5"/>"#,
);
pub const GRID: Symbol =
    Symbol(r#"<path d="M3 3h7v7H3zM14 3h7v7h-7zM14 14h7v7h-7zM3 14h7v7H3z"/>"#);
pub const INFO: Symbol =
    Symbol(r#"<circle cx="12" cy="12" r="10"/><path d="M12 16v-4M12 8h.01"/>"#);
pub const LIBRARY: Symbol = Symbol(
    r#"<path d="M4 19.5A2.5 2.5 0 0 1 6.5 17H20"/><path d="M6.5 2H20v20H6.5A2.5 2.5 0 0 1 4 19.5v-15A2.5 2.5 0 0 1 6.5 2z"/>"#,
);
pub const LINK: Symbol = Symbol(
    r#"<path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/>"#,
);
pub const LIST: Symbol = Symbol(r#"<path d="M8 6h13M8 12h13M8 18h13M3 6h.01M3 12h.01M3 18h.01"/>"#);
pub const LOCK: Symbol = Symbol(
    r#"<rect x="3" y="11" width="18" height="11" rx="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/>"#,
);
pub const MUSIC: Symbol = Symbol(
    r#"<path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/>"#,
);
pub const PAUSE: Symbol = Symbol(r#"<path d="M7 4v16M17 4v16"/>"#);
pub const PLAY: Symbol = Symbol(r#"<path d="M6 4l14 8-14 8z"/>"#);
pub const PLUS: Symbol = Symbol(r#"<path d="M12 5v14M5 12h14"/>"#);
pub const REFRESH: Symbol = Symbol(
    r#"<path d="M23 4v6h-6M1 20v-6h6"/><path d="M3.51 9a9 9 0 0 1 14.85-3.36L23 10M1 14l4.64 4.36A9 9 0 0 0 20.49 15"/>"#,
);
pub const RETRY: Symbol =
    Symbol(r#"<path d="M23 4v6h-6"/><path d="M20.49 15a9 9 0 1 1-2.12-9.36L23 10"/>"#);
pub const SAVE: Symbol = Symbol(
    r#"<path d="M19 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11l5 5v11a2 2 0 0 1-2 2z"/><path d="M17 21v-8H7v8M7 3v5h8"/>"#,
);
pub const SEARCH: Symbol = Symbol(r#"<circle cx="11" cy="11" r="8"/><path d="m21 21-4.35-4.35"/>"#);
pub const SELECT: Symbol =
    Symbol(r#"<rect x="3" y="3" width="18" height="18" rx="2"/><path d="m8 12 3 3 5-6"/>"#);
pub const SLIDERS: Symbol =
    Symbol(r#"<path d="M4 21v-7M4 10V3M12 21v-9M12 8V3M20 21v-5M20 12V3M1 14h6M9 8h6M17 16h6"/>"#);
pub const SORT: Symbol = Symbol(r#"<path d="M7 20V4M3 8l4-4 4 4M17 4v16M21 16l-4 4-4-4"/>"#);
pub const TRASH: Symbol = Symbol(
    r#"<path d="M3 6h18M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6M10 11v6M14 11v6M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/>"#,
);
pub const USER: Symbol = Symbol(
    r#"<path d="M20 21v-2a4 4 0 0 0-4-4H8a4 4 0 0 0-4 4v2"/><circle cx="12" cy="7" r="4"/>"#,
);
pub const WRENCH: Symbol = Symbol(
    r#"<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z"/>"#,
);
pub const X: Symbol = Symbol(r#"<path d="M18 6 6 18M6 6l12 12"/>"#);
pub const ZAP: Symbol = Symbol(r#"<path d="M13 2 3 14h9l-1 8 10-12h-9z"/>"#);
pub const NAV_DOWNLOADS: Symbol = Symbol(
    r#"<path d="M12 15V3m0 12l-4-4m4 4l4-4M2 17l.621 2.485A2 2 0 0 0 4.561 21h14.878a2 2 0 0 0 1.94-1.515L22 17"/>"#,
);
pub const NAV_ADD: Symbol = Symbol(r#"<circle cx="12" cy="12" r="10"/><path d="M12 8v8m-4-4h8"/>"#);
pub const CLOCK: Symbol =
    Symbol(r#"<circle cx="12" cy="12" r="10"/><polyline points="12 6 12 12 16 14"/>"#);
pub const NAV_BROWSE: Symbol = Symbol(r#"<path d="M21 21l-6-6m2-5a7 7 0 11-14 0 7 7 0 0114 0z"/>"#);
pub const SUN: Symbol = Symbol(
    r#"<path d="M12 3v1m0 16v1m9-9h-1M4 12H3m15.364 6.364l-.707-.707M6.343 6.343l-.707-.707m12.728 0l-.707.707M6.343 17.657l-.707.707M16 12a4 4 0 11-8 0 4 4 0 018 0z"/>"#,
);
pub const GEAR: Symbol = Symbol(
    r#"<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1 0 2.83 2 2 0 0 1-2.83 0l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-2 2 2 2 0 0 1-2-2v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83 0 2 2 0 0 1 0-2.83l.06-.06A1.65 1.65 0 0 0 4.6 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1-2-2 2 2 0 0 1 2-2h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 0-2.83 2 2 0 0 1 2.83 0l.06.06A1.65 1.65 0 0 0 9 4.6a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 2-2 2 2 0 0 1 2 2v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 0 2 2 0 0 1 0 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 2 2 2 2 0 0 1-2 2h-.09a1.65 1.65 0 0 0-1.51 1z"/>"#,
);
pub const DOTS: Symbol = Symbol(
    r#"<circle cx="5" cy="12" r="1.6"/><circle cx="12" cy="12" r="1.6"/><circle cx="19" cy="12" r="1.6"/>"#,
);

/// Marks of other websites. They are filled, and GitHub's has a grid of its own.
pub const GITHUB: &str = r#"<path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013 8.013 0 0016 8c0-4.42-3.58-8-8-8z"/>"#;
pub const CODEBERG: &str = r#"<path d="M11.955.49A12 12 0 0 0 0 12.49a12 12 0 0 0 1.832 6.373L11.838 5.928a.187.14 0 0 1 .324 0l10.006 12.935A12 12 0 0 0 24 12.49a12 12 0 0 0-12-12 12 12 0 0 0-.045 0zm.375 8.912l4.157 12.481a12 12 0 0 0 3.755-2.271L12.4 9.402a.037.037 0 0 0-.07 0z"/>"#;
pub const COFFEE: &str = r#"<path d="M20 3H4v10c0 2.21 1.79 4 4 4h6c2.21 0 4-1.79 4-4v-3h2c1.11 0 2-.9 2-2V5c0-1.11-.89-2-2-2zm0 5h-2V5h2v3zM4 19h16v2H4z"/>"#;

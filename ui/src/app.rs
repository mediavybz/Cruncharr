//! What all parts of the page share, and how the user moves between its pages.

use std::fmt::Display;

use dioxus::prelude::*;
use serde_json::Value;

use crate::account::Account;
use crate::add_download::Selection;
use crate::browser::{self, run};
use crate::catalog::Catalog;
use crate::dialogs::Dialog;
use crate::downloads::{Item, Totals};
use crate::history::History;
use crate::library::Library;
use crate::messages::{Kind, Message};
use crate::requests::SonarrChoices;
use crate::schedule::Schedule;
use crate::settings::{self, Settings};
use crate::suggestion::Suggestion;
use crate::{account, http};

const LAST_PAGE: &str = "cruncharr_current_page";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Page {
    Downloads,
    AddDownload,
    Calendar,
    Seasons,
    History,
    Browse,
    Seasonal,
    Account,
    Settings,
}

impl Page {
    pub const ALL: [Self; 9] = [
        Self::Downloads,
        Self::AddDownload,
        Self::Calendar,
        Self::Seasons,
        Self::History,
        Self::Browse,
        Self::Seasonal,
        Self::Account,
        Self::Settings,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Downloads => "Downloads",
            Self::AddDownload => "Add Download",
            Self::Calendar => "Calendar",
            Self::Seasons => "Seasons",
            Self::History => "History",
            Self::Browse => "Browse",
            Self::Seasonal => "Seasonal",
            Self::Account => "Account",
            Self::Settings => "Settings",
        }
    }

    /// The name this browser remembers the page by.
    pub fn id(self) -> String {
        self.name().to_lowercase().replace(' ', "-")
    }
}

/// Every part is a signal: who reads it is drawn again when it changes.
#[derive(Clone, Copy, PartialEq)]
pub struct App {
    pub page: Signal<Page>,
    /// Counts up whenever a page is opened, so opening the same page again starts it anew.
    pub visit: Signal<u32>,
    pub is_narrow: Signal<bool>,
    /// The sheet that phones show for the pages without a place in the bar.
    pub has_sheet: Signal<bool>,
    pub version: Signal<String>,
    pub is_connected: Signal<Option<bool>>,
    pub settings: Signal<Settings>,
    pub account: Signal<Account>,
    pub queue: Signal<Option<Vec<Item>>>,
    pub totals: Signal<Option<Totals>>,
    pub schedule: Signal<Schedule>,
    pub selection: Signal<Selection>,
    pub catalog: Signal<Catalog>,
    pub library: Signal<Library>,
    pub history: Signal<History>,
    pub sonarr_choices: Signal<SonarrChoices>,
    pub suggestion: Signal<Suggestion>,
    pub dialog: Signal<Option<Dialog>>,
    pub messages: Signal<Vec<Message>>,
}

pub fn use_app() -> App {
    use_context()
}

impl App {
    /// Belongs to the outermost part of the page, so it is there for as long as the page is.
    pub fn new() -> Self {
        let last = browser::remembered(LAST_PAGE);
        let page = Page::ALL.into_iter().find(|page| Some(page.id()) == last);
        Self {
            page: Signal::new(page.unwrap_or(Page::Downloads)),
            visit: Signal::new(0),
            is_narrow: Signal::new(browser::is_narrow()),
            has_sheet: Signal::new(false),
            version: Signal::new(String::new()),
            is_connected: Signal::new(None),
            settings: Signal::default(),
            account: Signal::default(),
            queue: Signal::new(None),
            totals: Signal::new(None),
            schedule: Signal::default(),
            selection: Signal::default(),
            catalog: Signal::default(),
            library: Signal::default(),
            history: Signal::default(),
            sonarr_choices: Signal::default(),
            suggestion: Signal::default(),
            dialog: Signal::new(None),
            messages: Signal::default(),
        }
    }

    /// Opens a page. Settings that are not saved yet are saved first, and if that does not work the
    /// user stays with them at first.
    pub fn open(self, page: Page) {
        run(async move {
            self.leave_for(page).await;
        });
    }

    pub async fn leave_for(mut self, page: Page) -> bool {
        if *self.page.peek() == Page::Settings && !settings::save_before_leaving(self).await {
            return false;
        }
        browser::remember(LAST_PAGE, &page.id());
        self.has_sheet.set(false);
        self.page.set(page);
        self.visit += 1;
        run(account::load(self));
        true
    }

    pub fn close_dialog(mut self) {
        self.dialog.set(None);
    }

    fn say(self, kind: Kind, text: String) {
        Message::show(self.messages, kind, text);
    }

    pub fn succeed(self, text: impl Into<String>) {
        self.say(Kind::Success, text.into());
    }

    pub fn inform(self, text: impl Into<String>) {
        self.say(Kind::Info, text.into());
    }

    pub fn warn(self, text: impl Into<String>) {
        self.say(Kind::Warning, text.into());
    }

    pub fn fail(self, text: impl Into<String>) {
        self.say(Kind::Error, text.into());
    }

    /// Says what did not work, and why.
    pub fn fail_because(self, what: &str, reason: impl Display) {
        self.fail(format!("{what}: {reason}"));
    }
}

pub async fn load_version(mut app: App) {
    let Ok(health) = http::get::<Value>("/api/v1/health").await else {
        return;
    };
    let version = health["version"].as_str().unwrap_or_default();
    let short = version.split('+').next().unwrap_or_default();
    app.version.set(short.to_owned());
}

//! What came out on each day of a week, and what is about to.

mod marks;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Days, Local, NaiveDate, NaiveTime, TimeZone, Utc};
use rapidfuzz::distance::levenshtein;
use regex::Regex;
use serde::Serialize;

use crate::anilist;
use crate::config::ConfigStore;
use crate::crunchyroll::{Catalog, Release};
use crate::history::History;
use crate::http::{Failure, Http};
use marks::{Downloaded, Ids};
pub use marks::{Mark, Marks};

const DAYS: u64 = 7;
const MOST_RELEASES: usize = 2000;
/// A week that includes today gains episodes throughout the day.
const CURRENT_WEEK_LASTS: Duration = Duration::from_secs(5 * 60);
const OTHER_WEEK_LASTS: Duration = Duration::from_secs(30 * 60);
/// How long an old copy is kept in case Crunchyroll cannot be reached.
const KEPT: Duration = Duration::from_secs(24 * 60 * 60);

const UPCOMING_LASTS: Duration = Duration::from_secs(30 * 60);
const UPCOMING_RETRY: Duration = Duration::from_secs(2 * 60);
const ANILIST_BUDGET: Duration = Duration::from_secs(5);
const HISTORY_LASTS: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub title: String,
    /// The season, together with the series if its own title says too little.
    pub series_title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_id: Option<String>,
    pub episode_number: String,
    pub air_date: DateTime<Local>,
    pub is_premium_only: bool,
    pub is_premiere: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    pub has_aired: bool,
    /// Only announced. Such an entry has no episode to open yet.
    pub is_upcoming: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_locale: Option<String>,
    #[serde(skip)]
    ids: Ids,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Day {
    pub date: NaiveDate,
    pub entries: Vec<Entry>,
}

pub struct Calendar {
    config: Arc<ConfigStore>,
    http: Arc<Http>,
    catalog: Arc<Catalog>,
    history: Arc<History>,
    weeks: Mutex<HashMap<Key, Week>>,
    loading: tokio::sync::Mutex<()>,
    upcoming: tokio::sync::Mutex<Upcoming>,
    /// When the History of a show was last refreshed from here.
    refreshed: Mutex<HashMap<String, Instant>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    language: String,
    last_day: NaiveDate,
    with_upcoming: bool,
}

struct Week {
    loaded: Instant,
    days: Arc<Vec<Day>>,
}

#[derive(Default)]
struct Upcoming {
    next_load: Option<Instant>,
    entries: Arc<Vec<Entry>>,
}

impl Calendar {
    pub fn new(
        config: Arc<ConfigStore>,
        http: Arc<Http>,
        catalog: Arc<Catalog>,
        history: Arc<History>,
    ) -> Self {
        Self {
            config,
            http,
            catalog,
            history,
            weeks: Mutex::default(),
            loading: tokio::sync::Mutex::default(),
            upcoming: tokio::sync::Mutex::default(),
            refreshed: Mutex::default(),
        }
    }

    /// Which of the episodes the user has at this moment.
    pub fn marks(&self) -> Marks {
        let shows = self.history.shows().unwrap_or_else(|error| {
            tracing::warn!("The calendar is shown without History: {error}");
            Vec::new()
        });
        Marks::new(self.config.get(), shows)
    }

    /// Brings shows up to date whose released episodes seem to be missing.
    ///
    /// Only subscribed shows are refreshed otherwise, so an episode could be in Sonarr for days
    /// without History knowing. The next calendar has the result.
    pub fn refresh_history(&self, days: &[Day], marks: &Marks) {
        let config = self.config.get();
        if !config.sonarr.enabled || !config.history.count_sonarr {
            return;
        }
        let entries = days.iter().flat_map(|day| &day.entries);
        let missing = entries
            .filter(|entry| entry.has_aired && !entry.is_upcoming)
            .filter(|entry| marks.state(entry) == Downloaded::No);
        let mut shows: HashSet<_> = missing
            .filter_map(|entry| entry.series_id.clone())
            .collect();
        let mut refreshed = self.refreshed.lock().unwrap();
        refreshed.retain(|_, at| at.elapsed() < HISTORY_LASTS);
        shows.retain(|id| !refreshed.contains_key(id));
        refreshed.extend(shows.iter().map(|id| (id.clone(), Instant::now())));
        if shows.is_empty() {
            return;
        }
        let history = self.history.clone();
        tokio::spawn(async move {
            for id in shows {
                if let Err(error) = history.refresh(&id, None).await {
                    tracing::warn!("History of {id} could not be refreshed: {error}");
                }
            }
        });
    }

    /// The seven days that end with `last_day`.
    pub async fn week(
        &self,
        last_day: NaiveDate,
        language: &str,
        reload: bool,
    ) -> Result<Arc<Vec<Day>>, Failure> {
        let key = Key {
            language: language.to_owned(),
            last_day,
            with_upcoming: self.config.get().calendar.show_upcoming_episodes,
        };
        if let Some(days) = self.kept(&key).filter(|_| !reload) {
            return Ok(days);
        }
        let _turn = self.loading.lock().await;
        if let Some(days) = self.kept(&key).filter(|_| !reload) {
            return Ok(days);
        }
        match self.load(&key).await {
            Ok(days) => {
                let days = Arc::new(days);
                let mut weeks = self.weeks.lock().unwrap();
                weeks.retain(|_, week| week.loaded.elapsed() < KEPT);
                weeks.insert(
                    key,
                    Week {
                        loaded: Instant::now(),
                        days: days.clone(),
                    },
                );
                Ok(days)
            }
            Err(failure) => {
                let weeks = self.weeks.lock().unwrap();
                weeks.get(&key).map(|week| week.days.clone()).ok_or(failure)
            }
        }
    }

    fn kept(&self, key: &Key) -> Option<Arc<Vec<Day>>> {
        let weeks = self.weeks.lock().unwrap();
        let week = weeks.get(key)?;
        let is_fresh = week.loaded.elapsed() < lasts(key.last_day, Local::now().date_naive());
        is_fresh.then(|| week.days.clone())
    }

    async fn load(&self, key: &Key) -> Result<Vec<Day>, Failure> {
        let first_day = key.last_day - Days::new(DAYS - 1);
        let since = start_of(first_day);
        let releases = self
            .catalog
            .releases(&key.language, MOST_RELEASES, Some(since))
            .await?;
        let released: Vec<_> = releases.into_iter().filter_map(from_release).collect();
        let upcoming = match key.with_upcoming {
            true => self.announced().await,
            false => Arc::default(),
        };
        let days = first_day.iter_days().take(DAYS as usize);
        Ok(days.map(|date| day(date, &released, &upcoming)).collect())
    }

    /// What is announced for the next days and not out yet.
    pub async fn upcoming(&self) -> Vec<Entry> {
        let now = Local::now();
        let announced = self.announced().await;
        let to_come = announced.iter().filter(|entry| entry.air_date > now);
        let mut entries: Vec<_> = to_come.cloned().collect();
        entries.sort_by_key(|entry| entry.air_date);
        entries
    }

    /// Everything announced for the next days. The last known schedule if AniList cannot be
    /// reached.
    async fn announced(&self) -> Arc<Vec<Entry>> {
        let mut upcoming = self.upcoming.lock().await;
        if upcoming.next_load.is_some_and(|next| Instant::now() < next) {
            return upcoming.entries.clone();
        }
        let today = Utc::now().date_naive().and_time(NaiveTime::MIN).and_utc();
        let schedule = anilist::schedule(&self.http, today, today + Days::new(DAYS + 1));
        let result = tokio::time::timeout(ANILIST_BUDGET, schedule).await;
        let lasts = match result {
            Ok(Ok(scheduled)) => {
                upcoming.entries = Arc::new(scheduled.iter().filter_map(from_schedule).collect());
                UPCOMING_LASTS
            }
            Ok(Err(failure)) => {
                tracing::warn!("AniList's schedule could not be loaded: {failure}");
                UPCOMING_RETRY
            }
            Err(_) => {
                tracing::warn!("AniList took too long to send its schedule");
                UPCOMING_RETRY
            }
        };
        upcoming.next_load = Some(Instant::now() + lasts);
        upcoming.entries.clone()
    }
}

fn lasts(last_day: NaiveDate, today: NaiveDate) -> Duration {
    let first_day = last_day - Days::new(DAYS - 1);
    if (first_day..=last_day).contains(&today) {
        CURRENT_WEEK_LASTS
    } else {
        OTHER_WEEK_LASTS
    }
}

/// Midnight here. Some places skip it when daylight saving starts; the next hour is close enough.
fn start_of(day: NaiveDate) -> DateTime<Utc> {
    let hour = |hour| {
        Local
            .from_local_datetime(&day.and_hms_opt(hour, 0, 0)?)
            .earliest()
    };
    let start = hour(0).or_else(|| hour(1)).map(|start| start.to_utc());
    start.unwrap_or_else(|| day.and_time(NaiveTime::MIN).and_utc())
}

fn on(date: NaiveDate, entries: &[Entry]) -> impl Iterator<Item = &Entry> {
    entries
        .iter()
        .filter(move |entry| entry.air_date.date_naive() == date)
}

fn day(date: NaiveDate, released: &[Entry], announced: &[Entry]) -> Day {
    let mut entries: Vec<_> = on(date, released).cloned().collect();
    // An announcement is of no use once the show is out. Only the show is compared, because
    // AniList and Crunchyroll do not number episodes in the same way.
    let is_out = |announced: &Entry| entries.iter().any(|entry| is_same_show(entry, announced));
    let still_to_come: Vec<_> = on(date, announced)
        .filter(|a| !is_out(a))
        .cloned()
        .collect();
    entries.extend(still_to_come);
    entries.sort_by(|a, b| {
        let order = |entry: &Entry| {
            (
                entry.is_upcoming,
                entry.air_date,
                entry.series_title.clone(),
            )
        };
        let number = |entry: &Entry| entry.episode_number.parse().unwrap_or(f64::MIN);
        order(a)
            .cmp(&order(b))
            .then(number(a).total_cmp(&number(b)))
    });
    Day { date, entries }
}

fn from_release(release: Release) -> Option<Entry> {
    let available = release.available_from()?.with_timezone(&Local);
    let ids = Ids::of(&release);
    let details = release.details;
    let episode_number = if !details.episode.trim().is_empty() {
        details.episode
    } else if details.sequence_number > 0.0 {
        // At most two decimals.
        ((details.sequence_number * 100.0).round() / 100.0).to_string()
    } else if details.episode_number == Some(1) {
        "1".into()
    } else {
        String::new()
    };
    Some(Entry {
        id: release.id,
        title: release.title,
        series_title: season_title(&details.season_title, &details.series_title),
        series_id: Some(details.series_id),
        is_premiere: episode_number == "1",
        episode_number,
        air_date: available,
        is_premium_only: details.is_premium_only,
        thumbnail_url: release.images.small_and_large().map(|(small, _)| small),
        has_aired: available < Local::now(),
        is_upcoming: false,
        audio_locale: Some(details.audio_locale),
        ids,
    })
}

fn from_schedule(scheduled: &anilist::Scheduled) -> Option<Entry> {
    let link = scheduled.media.on_crunchyroll()?;
    let series_id = anilist::series_id(link);
    let title = scheduled.media.title();
    Some(Entry {
        id: series_id.clone().unwrap_or_default(),
        title: title.clone(),
        series_title: title,
        series_id,
        episode_number: scheduled.airing.episode.to_string(),
        air_date: scheduled.airing.airs.with_timezone(&Local),
        is_premium_only: true,
        is_premiere: scheduled.airing.episode == 1,
        thumbnail_url: scheduled.media.cover(),
        has_aired: false,
        is_upcoming: true,
        audio_locale: None,
        ids: Ids::default(),
    })
}

/// "Season 2" alone does not say of which show.
fn season_title(season: &str, series: &str) -> String {
    static ONLY_A_NUMBER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^\s*season\s+\d+\s*$").unwrap());
    if season.trim().is_empty() {
        series.to_owned()
    } else if ONLY_A_NUMBER.is_match(season) {
        format!("{series} {season}")
    } else {
        season.to_owned()
    }
}

/// By the id, or else by a title that is nearly the same.
fn is_same_show(a: &Entry, b: &Entry) -> bool {
    let id = |entry: &Entry| entry.series_id.clone().filter(|id| !id.is_empty());
    if let (Some(a), Some(b)) = (id(a), id(b)) {
        return a.eq_ignore_ascii_case(&b);
    }
    let letters = |entry: &Entry| {
        let title = entry.series_title.to_lowercase();
        title
            .chars()
            .filter(|letter| letter.is_alphanumeric())
            .collect::<String>()
    };
    let (a, b) = (letters(a), letters(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a.contains(&b)
        || b.contains(&a)
        || levenshtein::normalized_similarity(a.chars(), b.chars()) >= 0.8
}

/// Whether an entry is shown for the language and the setting to hide dubs.
pub fn is_shown(entry: &Entry, dub_filter: &str, hide_dubs: bool) -> bool {
    if entry.is_upcoming {
        return true;
    }
    if !dub_filter.is_empty() && !dub_filter.eq_ignore_ascii_case("none") {
        let locale = entry.audio_locale.as_deref().unwrap_or_default();
        return locale.eq_ignore_ascii_case(dub_filter);
    }
    let title = &entry.series_title;
    !hide_dubs || !(title.ends_with("Dub)") || title.ends_with("Audio)"))
}

#[cfg(test)]
mod tests;

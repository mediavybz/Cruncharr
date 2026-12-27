//! Talks to the user's Sonarr.

mod changes;
mod identity;
mod library;
mod naming;
pub mod titles;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use reqwest::StatusCode;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::Value;

use crate::config::{self, ConfigStore};
use crate::http::{send, Failure};
use crate::json;

pub use changes::{Import, SEARCH_LASTS};
pub use identity::Identities;
pub use library::{Library, Verified};
pub use naming::NamingRules;

const ATTEMPTS: u32 = 3;
/// Names decide where a finished file goes, so an outage must not change them. The last known
/// ones are used while Sonarr cannot be reached.
const NAMES_LAST: Duration = Duration::from_secs(10 * 60);
const STATUS_LASTS: Duration = Duration::from_secs(2 * 60);
const LOOKUP_LASTS: Duration = Duration::from_secs(24 * 60 * 60);
/// How long the user waits for an answer. The wait for earlier requests does not count.
const BUDGET: Duration = Duration::from_secs(8);
/// How long Sonarr is left alone after it did not answer.
const PAUSE: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Series {
    pub id: i32,
    pub tvdb_id: i32,
    pub title: String,
    pub clean_title: String,
    pub title_slug: String,
    pub alternate_titles: Vec<AlternateTitle>,
    pub year: i32,
    /// The folder of the series, as Sonarr sees it.
    pub path: String,
    pub statistics: Option<Statistics>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct AlternateTitle {
    pub title: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Statistics {
    pub episode_file_count: i32,
    pub episode_count: i32,
    pub total_episode_count: i32,
}

impl Series {
    /// Every name the series is known by.
    pub fn titles(&self) -> impl Iterator<Item = &str> {
        let alternates = self.alternate_titles.iter().map(|other| &other.title);
        [&self.title, &self.clean_title]
            .into_iter()
            .chain(alternates)
            .map(String::as_str)
            .filter(|title| !title.trim().is_empty())
    }

    /// Series that Sonarr only knows from a search have no id of its own yet.
    fn identity(&self) -> (i32, i32) {
        match self.tvdb_id {
            id if id > 0 => (id, 0),
            _ => (0, self.id),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Episode {
    pub id: i32,
    pub title: String,
    pub overview: String,
    pub season_number: i32,
    pub episode_number: i32,
    pub absolute_episode_number: Option<i32>,
    pub has_file: bool,
    pub monitored: bool,
    pub air_date_utc: Option<DateTime<Utc>>,
    /// Minutes, or 0 if TVDB does not know.
    pub runtime: i32,
}

/// How recent the answer has to be.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Age {
    /// Good enough for names and numbers. An old answer is better than none.
    Names,
    /// Good enough to show which files exist.
    Status,
    /// Asked for after this moment.
    Now,
}

/// The Sonarr that the settings name.
#[derive(Debug, Clone, PartialEq)]
struct Connection {
    address: String,
    api_key: String,
}

impl Connection {
    fn new(settings: &config::Sonarr) -> Self {
        let scheme = if settings.use_ssl { "https" } else { "http" };
        let host = settings.host.as_deref().unwrap_or_default().trim();
        let base = settings.url_base.as_deref().unwrap_or_default();
        let base = base.trim().trim_matches('/');
        let separator = if base.is_empty() { "" } else { "/" };
        Self {
            address: format!(
                "{scheme}://{host}:{}{separator}{base}/api/v3",
                settings.port
            ),
            api_key: settings.api_key.clone().unwrap_or_default(),
        }
    }
}

struct Fetched<T> {
    at: Instant,
    items: Arc<Vec<T>>,
}

/// What one Sonarr answered lately.
struct Kept {
    connection: Connection,
    series: Option<Fetched<Series>>,
    episodes: HashMap<i32, Option<Fetched<Episode>>>,
    lookups: HashMap<String, Fetched<Series>>,
    naming: Option<(Instant, NamingRules)>,
    paused_until: Option<Instant>,
}

impl Kept {
    fn new(connection: Connection) -> Self {
        Self {
            connection,
            series: None,
            episodes: HashMap::new(),
            lookups: HashMap::new(),
            naming: None,
            paused_until: None,
        }
    }
}

pub struct Sonarr {
    config: Arc<ConfigStore>,
    client: reqwest::Client,
    kept: Mutex<Kept>,
    /// One read at a time. A batch of downloads would otherwise ask for the same thing many times
    /// at once, which made Sonarr drop connections.
    reading: tokio::sync::Mutex<()>,
    looking_up: tokio::sync::Mutex<()>,
}

impl Sonarr {
    pub fn new(config: Arc<ConfigStore>) -> reqwest::Result<Self> {
        let connection = Connection::new(&config.get().sonarr);
        Ok(Self {
            config,
            // Sonarr runs in the user's own network, so the proxy is not used.
            client: reqwest::Client::builder().no_proxy().build()?,
            kept: Mutex::new(Kept::new(connection)),
            reading: tokio::sync::Mutex::default(),
            looking_up: tokio::sync::Mutex::default(),
        })
    }

    pub fn is_enabled(&self) -> bool {
        self.config.get().sonarr.enabled
    }

    /// Tries the given settings and says in words what came of it.
    pub async fn test(&self, settings: &config::Sonarr) -> Result<String, String> {
        let is_missing =
            |text: &Option<String>| text.as_deref().is_none_or(|t| t.trim().is_empty());
        if is_missing(&settings.host) {
            return Err("Host is not configured.".into());
        }
        if settings.port <= 0 {
            return Err("Port is not configured.".into());
        }
        if is_missing(&settings.api_key) {
            return Err("API key is not configured.".into());
        }
        let connection = Connection::new(settings);
        match send(self.request(&connection, "system/status")).await {
            Ok(reply) => {
                let status: Value = serde_json::from_str(&reply.text).unwrap_or_default();
                Ok(match status["version"].as_str() {
                    Some(version) => format!("Connected to Sonarr {version}."),
                    None => "Connected to Sonarr.".into(),
                })
            }
            Err(failure) => Err(match failure.status {
                Some(StatusCode::UNAUTHORIZED) => "Invalid API key (401 Unauthorized).".into(),
                Some(StatusCode::FORBIDDEN) => "API key rejected (403 Forbidden).".into(),
                Some(StatusCode::NOT_FOUND) => {
                    "Endpoint not found (404). Check the URL Base setting.".into()
                }
                Some(status) => format!("Sonarr returned HTTP {status}."),
                None => format!("Could not reach Sonarr: {failure}"),
            }),
        }
    }

    /// Every series in Sonarr, for their names.
    pub async fn series(&self) -> Result<Arc<Vec<Series>>, Failure> {
        self.list("series", Age::Names, |kept| &mut kept.series)
            .await
    }

    /// Every series in Sonarr as it is now.
    pub async fn library(&self) -> Result<Arc<Vec<Series>>, Failure> {
        self.list("series", Age::Status, |kept| &mut kept.series)
            .await
    }

    pub async fn episodes(&self, series_id: i32, age: Age) -> Result<Arc<Vec<Episode>>, Failure> {
        let resource = format!("episode?seriesId={series_id}");
        self.list(&resource, age, |kept| {
            kept.episodes.entry(series_id).or_default()
        })
        .await
    }

    async fn list<T: DeserializeOwned>(
        &self,
        resource: &str,
        age: Age,
        place: impl Fn(&mut Kept) -> &mut Option<Fetched<T>>,
    ) -> Result<Arc<Vec<T>>, Failure> {
        let asked = Instant::now();
        let connection = Connection::new(&self.config.get().sonarr);
        let recent = || {
            let mut kept = self.kept(&connection);
            let fetched = place(&mut kept).as_ref()?;
            let is_recent = match age {
                Age::Names => fetched.at.elapsed() < NAMES_LAST,
                Age::Status => fetched.at.elapsed() < STATUS_LASTS,
                Age::Now => fetched.at >= asked,
            };
            is_recent.then(|| fetched.items.clone())
        };
        if let Some(items) = recent() {
            return Ok(items);
        }
        let _turn = self.reading.lock().await;
        if let Some(items) = recent() {
            return Ok(items);
        }

        let result: Result<Vec<T>, _> = if age == Age::Names {
            self.read(&connection, resource).await
        } else if self.is_paused(&connection) {
            Err(Failure::new("Sonarr is temporarily unavailable."))
        } else {
            let read = self.read(&connection, resource);
            tokio::time::timeout(BUDGET, read)
                .await
                .unwrap_or_else(|_| Err(Failure::new("Sonarr took too long to answer.")))
                .inspect_err(|failure| self.pause_after(&connection, failure))
        };
        let mut kept = self.kept(&connection);
        match result {
            Ok(items) => {
                let items = Arc::new(items);
                *place(&mut kept) = Some(Fetched {
                    at: Instant::now(),
                    items: items.clone(),
                });
                kept.paused_until = None;
                Ok(items)
            }
            Err(failure) if age == Age::Names => {
                let known = place(&mut kept).as_ref();
                known.map(|known| known.items.clone()).ok_or(failure)
            }
            Err(failure) => Err(failure),
        }
    }

    /// What Sonarr finds for a title, including series that are not in the library.
    pub async fn look_up(&self, title: &str) -> Result<Arc<Vec<Series>>, Failure> {
        let connection = Connection::new(&self.config.get().sonarr);
        let _turn = self.looking_up.lock().await;
        if let Some(known) = self.kept(&connection).lookups.get(title) {
            if known.at.elapsed() < LOOKUP_LASTS {
                return Ok(known.items.clone());
            }
        }
        let term: String = url::form_urlencoded::byte_serialize(title.as_bytes()).collect();
        let resource = format!("series/lookup?term={term}");
        let read = self.read::<Vec<Series>>(&connection, &resource);
        let found = tokio::time::timeout(BUDGET, read).await;
        let found =
            found.unwrap_or_else(|_| Err(Failure::new("Sonarr took too long to search.")))?;
        let items = Arc::new(found);
        let fetched = Fetched {
            at: Instant::now(),
            items: items.clone(),
        };
        self.kept(&connection)
            .lookups
            .insert(title.to_owned(), fetched);
        Ok(items)
    }

    /// How Sonarr names files and folders. Without an answer its usual rules apply.
    pub async fn naming(&self) -> NamingRules {
        let connection = Connection::new(&self.config.get().sonarr);
        let known = self.kept(&connection).naming.clone();
        if let Some((_, rules)) = known.as_ref().filter(|(at, _)| at.elapsed() < NAMES_LAST) {
            return rules.clone();
        }
        match self.read::<NamingRules>(&connection, "config/naming").await {
            Ok(rules) => {
                self.kept(&connection).naming = Some((Instant::now(), rules.clone()));
                rules
            }
            Err(_) => known.map(|(_, rules)| rules).unwrap_or_default(),
        }
    }

    /// Forgets which files and episodes there are. Needed after every change.
    pub fn forget(&self) {
        let mut kept = self.kept.lock().unwrap();
        kept.series = None;
        kept.episodes.clear();
        kept.paused_until = None;
    }

    /// The answers of this Sonarr. Those of another one are thrown away.
    fn kept(&self, connection: &Connection) -> MutexGuard<'_, Kept> {
        let mut kept = self.kept.lock().unwrap();
        if kept.connection != *connection {
            *kept = Kept::new(connection.clone());
        }
        kept
    }

    fn is_paused(&self, connection: &Connection) -> bool {
        let until = self.kept(connection).paused_until;
        until.is_some_and(|until| Instant::now() < until)
    }

    /// Many series are read one after another. Once Sonarr is down, each of them would otherwise
    /// wait for its own timeout.
    fn pause_after(&self, connection: &Connection, failure: &Failure) {
        let is_refused = matches!(
            failure.status,
            Some(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
        );
        if failure.is_temporary() || is_refused {
            self.kept(connection).paused_until = Some(Instant::now() + PAUSE);
        }
    }

    fn request(&self, connection: &Connection, resource: &str) -> reqwest::RequestBuilder {
        self.client
            .get(format!("{}/{resource}", connection.address))
            .header("X-Api-Key", &connection.api_key)
    }

    /// Reads something, with a few more attempts if Sonarr is busy.
    async fn read<T: DeserializeOwned>(
        &self,
        connection: &Connection,
        resource: &str,
    ) -> Result<T, Failure> {
        let mut attempt = 1;
        loop {
            match send(self.request(connection, resource)).await {
                Ok(reply) => {
                    return json::from_answer(&reply.text).map_err(|error| {
                        Failure::new(format!("Sonarr's answer could not be read: {error}"))
                    })
                }
                Err(failure) if failure.is_temporary() && attempt < ATTEMPTS => {
                    tracing::warn!("Sonarr did not answer {resource}, trying again: {failure}");
                    tokio::time::sleep(Duration::from_millis(200) * attempt).await;
                    attempt += 1;
                }
                Err(failure) => {
                    tracing::warn!("Sonarr did not answer {resource}: {failure}");
                    let reason = format!("Sonarr could not be read: {failure}");
                    return Err(failure.because(reason));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;

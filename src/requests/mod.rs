//! Shows that were requested here, and what still has to be done for them in Sonarr: searches for
//! users without Premium, and imports of finished downloads.

mod file;
mod holds;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as SyncMutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeDelta, Utc};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::catalog::Episode;
use crate::config::{self, ConfigStore};
use crate::crunchyroll::Catalog;
use crate::history::{self, Choice, History};
use crate::moment;
use crate::sonarr::titles::TitleIndex;
use crate::sonarr::{Age, Identities, Import, Series, Sonarr, SEARCH_LASTS};

use file::StateFile;
pub use holds::Holds;

const EPISODES_LAST: TimeDelta = TimeDelta::minutes(10);
/// Reads the episodes of every matched show, so it must not run often.
const LIBRARY_LASTS: Duration = Duration::from_secs(10 * 60);
/// A show with one episode so far is also one video, but it is no film.
const SHORTEST_FILM_MS: i32 = 40 * 60_000;

/// A show, and what is still to be done for it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Request {
    pub series_id: String,
    pub title: String,
    pub sonarr_series_id: i32,
    tvdb_id: i32,
    /// The Sonarr this belongs to.
    server: String,
    /// Episodes that Sonarr still has to search for.
    pub pending_episodes: BTreeSet<String>,
    searched_episodes: BTreeMap<String, DateTime<Utc>>,
    /// Finished files, with the command that imports each of them.
    pub pending_imports: BTreeMap<String, Option<i32>>,
    /// The episode in each of those files.
    import_episode_ids: BTreeMap<String, String>,
    needs_episode_match: bool,
    #[serde(with = "moment")]
    provider_updated_utc: DateTime<Utc>,
    #[serde(with = "moment")]
    pub updated_utc: DateTime<Utc>,
    #[serde(with = "moment")]
    retry_after_utc: DateTime<Utc>,
    consecutive_failures: u32,
    pub status: String,
    pub last_error: Option<String>,
    pub episode_count: i32,
    pub episode_file_count: i32,
}

impl Default for Request {
    fn default() -> Self {
        Self {
            series_id: String::new(),
            title: String::new(),
            sonarr_series_id: 0,
            tvdb_id: 0,
            server: String::new(),
            pending_episodes: BTreeSet::new(),
            searched_episodes: BTreeMap::new(),
            pending_imports: BTreeMap::new(),
            import_episode_ids: BTreeMap::new(),
            needs_episode_match: true,
            provider_updated_utc: DateTime::UNIX_EPOCH,
            updated_utc: DateTime::UNIX_EPOCH,
            retry_after_utc: DateTime::UNIX_EPOCH,
            consecutive_failures: 0,
            status: "Waiting for Sonarr".into(),
            last_error: None,
            episode_count: 0,
            episode_file_count: 0,
        }
    }
}

impl Request {
    fn is_valid(&self) -> bool {
        !self.series_id.trim().is_empty() && self.tvdb_id > 0 && self.sonarr_series_id > 0
    }

    fn retry_soon(&mut self) {
        self.consecutive_failures = 0;
        self.retry_after_utc = DateTime::UNIX_EPOCH;
    }

    fn count_files(&mut self, series: &Series) {
        let statistics = series.statistics.clone().unwrap_or_default();
        self.episode_count = statistics.total_episode_count;
        self.episode_file_count = statistics.episode_file_count;
    }

    fn finish_import(&mut self, path: &str) {
        self.pending_imports.remove(path);
        self.import_episode_ids.remove(path);
        self.needs_episode_match = true;
        self.status = "Sonarr import scan completed".into();
        // The files that still wait do not have to wait as long now.
        self.consecutive_failures = 0;
    }
}

/// A series the user can choose.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub tvdb_id: i32,
    pub title: String,
    pub year: i32,
}

/// Why an episode was not requested.
#[derive(Debug)]
pub enum Refused {
    /// Several series could be meant, so the user has to choose.
    Ambiguous(Vec<Candidate>),
    /// No series has this name. A film may be a special of a show that only the user can tell.
    Unknown,
    Failed(String),
}

impl<T: Into<String>> From<T> for Refused {
    fn from(reason: T) -> Self {
        Self::Failed(reason.into())
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ambiguous(candidates) => {
                let titles: Vec<_> = candidates.iter().map(|c| c.title.as_str()).collect();
                write!(f, "several series could be meant: {}", titles.join(", "))
            }
            Self::Unknown => f.write_str(
                "Sonarr has no series with this name. Choose the right one in History, or when you \
                 add the episode again.",
            ),
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}

/// An episode whose show is in Sonarr now.
#[derive(Debug)]
pub struct Prepared {
    pub status: String,
    pub is_in_sonarr: bool,
    /// Sonarr has the show, but no episode that is this one.
    pub lacks_match: bool,
}

pub struct Requests {
    config: Arc<ConfigStore>,
    sonarr: Arc<Sonarr>,
    identities: Arc<Identities>,
    catalog: Arc<Catalog>,
    history: Arc<History>,
    file: StateFile<Request>,
    /// Read from the file when it is first needed.
    requests: Mutex<Option<Vec<Request>>>,
    retry_now: AtomicBool,
    library_refreshed: SyncMutex<Option<Instant>>,
}

/// Which Sonarr something belongs to, as the C# app wrote it.
fn server(settings: &config::Sonarr) -> String {
    format!(
        "{}|{}|{}|{}",
        if settings.use_ssl { "True" } else { "False" },
        settings.host.as_deref().unwrap_or_default(),
        settings.port,
        settings.url_base.as_deref().unwrap_or_default()
    )
}

impl Requests {
    pub fn new(
        config: Arc<ConfigStore>,
        sonarr: Arc<Sonarr>,
        identities: Arc<Identities>,
        catalog: Arc<Catalog>,
        history: Arc<History>,
    ) -> Self {
        Self {
            file: StateFile::new(config.dir().join("sonarr-requests.json")),
            config,
            sonarr,
            identities,
            catalog,
            history,
            requests: Mutex::default(),
            retry_now: AtomicBool::default(),
            library_refreshed: SyncMutex::default(),
        }
    }

    fn server(&self) -> String {
        server(&self.config.get().sonarr)
    }

    fn load<'a>(
        &self,
        requests: &'a mut Option<Vec<Request>>,
    ) -> Result<&'a mut Vec<Request>, String> {
        if requests.is_none() {
            let saved = self.file.read()?;
            if !saved.iter().all(Request::is_valid) {
                return Err("The saved Sonarr requests are damaged. Restore them first.".into());
            }
            *requests = Some(saved);
        }
        Ok(requests.get_or_insert_default())
    }

    /// The requests for the Sonarr in the settings.
    pub async fn status(&self) -> Result<Vec<Request>, String> {
        let server = self.server();
        let mut requests = self.requests.lock().await;
        let requests = self.load(&mut requests)?;
        let own = requests.iter().filter(|request| request.server == server);
        Ok(own.cloned().collect())
    }

    /// Episodes whose file still has to be imported.
    pub async fn importing(&self) -> Result<HashSet<String>, String> {
        let requests = self.status().await?;
        let episodes = requests
            .into_iter()
            .flat_map(|r| r.import_episode_ids.into_values());
        Ok(episodes.collect())
    }

    /// Lets everything that waits for another attempt continue now.
    pub fn retry_now(&self) {
        self.retry_now.store(true, Ordering::Relaxed);
    }

    /// Registers the show of an episode in Sonarr. With Premium, the episode is downloaded here.
    /// Without, Sonarr will search for it. `tvdb_id` is what the user chose if several series
    /// could be meant.
    pub async fn prepare(
        &self,
        episode: &mut Episode,
        premium: bool,
        tvdb_id: Option<i32>,
    ) -> Result<Prepared, Refused> {
        let settings = self.config.get();
        if !settings.sonarr.enabled || !premium && !settings.sonarr.search_without_premium {
            return Err(
                "Enable Sonarr requests in Settings / Sonarr, or sign in to Crunchyroll \
                        Premium."
                    .into(),
            );
        }
        self.complete(episode).await?;
        if self.history.is_kept_out_of_sonarr(episode)? {
            return Err("History says that this series is not in Sonarr.".into());
        }
        let series_id = episode.series_id.clone().unwrap_or_default();
        let server = self.server();
        let mut requests = self.requests.lock().await;
        let requests = self.load(&mut requests)?;
        let is_same = |r: &Request| r.server == server && r.series_id == series_id;
        let known = requests.iter().position(is_same);
        let mut request = known.map_or_else(
            || Request {
                series_id: series_id.clone(),
                server: server.clone(),
                ..Request::default()
            },
            |known| requests[known].clone(),
        );

        let show = self.history.show(&series_id)?;
        let show = show.filter(|show| show.sonarr_is_chosen);
        let tvdb_id = tvdb_id.or(show.and_then(|show| show.tvdb_id));
        let series = self.find_or_add(&request, episode, tvdb_id).await?;
        if premium && settings.sonarr.unmonitor_premium_requests {
            self.sonarr.set_series_monitored(series.id, false).await?;
        }
        // From here on the series is in Sonarr. That is kept even if a later step fails.
        request.needs_episode_match |= request.sonarr_series_id != series.id;
        request.sonarr_series_id = series.id;
        request.tvdb_id = series.tvdb_id;
        request.title = episode.series_title.clone();
        request.count_files(&series);
        request.last_error = None;
        request.retry_soon();
        request.updated_utc = Utc::now();
        let position = known.unwrap_or(requests.len());
        if known.is_none() {
            requests.push(request);
        } else {
            requests[position] = request;
        }
        let request = &mut requests[position];

        self.load_episodes(request).await?;
        self.history.set_sonarr_series(&series_id, &series)?;
        let mut is_in_sonarr = false;
        if premium {
            if !settings.download.replace_existing_files {
                is_in_sonarr = self.is_in_sonarr(request, &episode.id).await?;
            }
            // The show is downloaded here now, so Sonarr does not have to search any more.
            request.pending_episodes.clear();
            request.status = match is_in_sonarr {
                true => "Selected episode is already in Sonarr",
                false => "Waiting for Cruncharr downloads",
            }
            .into();
        } else {
            let last = request.searched_episodes.get(&episode.id);
            if last.is_none_or(|last| Utc::now() - *last > SEARCH_LASTS) {
                request.pending_episodes.insert(episode.id.clone());
            }
            request.status = match request.pending_episodes.is_empty() {
                true => "Already requested in Sonarr",
                false => "Waiting to search selected episodes",
            }
            .into();
        }
        let prepared = Prepared {
            status: request.status.clone(),
            is_in_sonarr,
            lacks_match: self.lacks_match(request, &episode.id)?,
        };
        self.file.write(requests)?;
        Ok(prepared)
    }

    /// Looks up the show of an episode that was requested by its id alone.
    async fn complete(&self, episode: &mut Episode) -> Result<(), String> {
        let is_missing = |text: &str| text.trim().is_empty();
        if is_missing(episode.series_id.as_deref().unwrap_or_default()) {
            let found = self.catalog.episode(&episode.id, None).await?;
            *episode = Episode {
                series_id: found.series_id,
                series_title: found.series_title,
                season_id: found.season_id,
                season_title: found.season_title,
                season_number: found.season_number,
                episode_number: found.episode_number,
                episode: found.episode,
                title: found.title,
                ..std::mem::take(episode)
            };
        }
        let series_id = episode.series_id.as_deref().unwrap_or_default();
        match is_missing(series_id) || is_missing(&episode.series_title) {
            true => Err("Crunchyroll does not say which series this episode belongs to.".into()),
            false => Ok(()),
        }
    }

    /// Lets the show of an episode be downloaded without Sonarr from now on.
    pub async fn leave_out(&self, episode: &mut Episode) -> Result<(), String> {
        self.complete(episode).await?;
        let series_id = episode.series_id.as_deref().unwrap_or_default();
        // The choice is kept in History.
        if self.history.show(series_id)?.is_none() {
            self.history.refresh(series_id, None).await?;
        }
        self.choose_series(series_id, Choice::Nothing).await
    }

    async fn find_or_add(
        &self,
        request: &Request,
        episode: &Episode,
        tvdb_id: Option<i32>,
    ) -> Result<Series, Refused> {
        let title = &episode.series_title;
        let library = self.sonarr.library().await?;
        let wanted = tvdb_id.unwrap_or(request.tvdb_id);
        let is_wanted = |series: &&Series| series.tvdb_id > 0 && series.tvdb_id == wanted;
        let known = match (library.iter().find(is_wanted).cloned(), tvdb_id) {
            (None, None) => self.identities.resolve_show_of(episode).await?,
            (known, _) => known,
        };
        if let Some(series) = known {
            return Ok(series);
        }

        let found = self.sonarr.look_up(title).await?;
        let index = TitleIndex::new(&found);
        let mut candidates = index.candidates(title);
        candidates.retain(|series| series.tvdb_id > 0);
        let selected = match tvdb_id {
            Some(chosen) => candidates.iter().find(|s| s.tvdb_id == chosen).copied(),
            None => index
                .find(title)
                .or_else(|| index.find_collection_parent(title)),
        };
        if let Some(series) = selected.filter(|series| series.tvdb_id > 0) {
            return Ok(self.sonarr.add_series(series.tvdb_id).await?);
        }
        if candidates.is_empty() {
            return Err(Refused::Unknown);
        }
        let candidates = candidates.into_iter().map(|series| Candidate {
            tvdb_id: series.tvdb_id,
            title: series.title.clone(),
            year: series.year,
        });
        Err(Refused::Ambiguous(candidates.collect()))
    }

    /// Links a show in History as the user says, together with the files that still have to be
    /// imported for it.
    pub async fn choose_series(&self, show_id: &str, choice: Choice<i32>) -> Result<(), String> {
        let library = self.sonarr.library().await?;
        let find = |id: Option<i32>| library.iter().find(|series| Some(series.id) == id);
        let choice = match choice {
            Choice::Automatic => Choice::Automatic,
            Choice::Nothing => Choice::Nothing,
            Choice::This(id) => {
                let series = find(Some(id));
                Choice::This(series.ok_or("Sonarr no longer has this series.")?)
            }
        };
        let mut requests = self.requests.lock().await;
        let requests = self.load(&mut requests)?;
        self.history.choose_series(show_id, choice)?;
        self.history.link_shows(false).await?;
        let show = self.history.show(show_id)?;

        let server = self.server();
        let is_same = |r: &Request| r.server == server && r.series_id == show_id;
        if show
            .as_ref()
            .is_some_and(|show| show.is_kept_out_of_sonarr())
        {
            requests.retain(|request| !is_same(request));
        } else if let Some(series) = find(show.and_then(|show| show.sonarr_id)) {
            for request in requests.iter_mut().filter(|request| is_same(request)) {
                request.sonarr_series_id = series.id;
                request.tvdb_id = series.tvdb_id;
                request.needs_episode_match = true;
                request.retry_soon();
            }
        }
        self.file.write(requests)?;
        self.history.link_episodes(show_id, true).await
    }

    /// Makes sure that History has the episodes of the show, which are compared with Sonarr's.
    async fn load_episodes(&self, request: &mut Request) -> Result<(), String> {
        if Utc::now() - request.provider_updated_utc <= EPISODES_LAST {
            return Ok(());
        }
        let episodes = self.catalog.series_episodes(&request.series_id).await?;
        if episodes.is_empty() {
            return Err(
                "The series is in Sonarr, but Crunchyroll lists no episodes for it yet. \
                        Please try again later."
                    .into(),
            );
        }
        let mut seasons: IndexMap<_, Vec<Episode>> = IndexMap::new();
        for episode in episodes {
            let season = seasons.entry(episode.season_id.clone()).or_default();
            season.push(episode);
        }
        for season in seasons.values() {
            self.history.update(season)?;
        }
        request.provider_updated_utc = Utc::now();
        request.needs_episode_match = true;
        Ok(())
    }

    async fn is_in_sonarr(&self, request: &mut Request, episode_id: &str) -> Result<bool, String> {
        let targets = self
            .sonarr
            .episodes(request.sonarr_series_id, Age::Now)
            .await?;
        // Sonarr loads the episodes of a new series in the background.
        if targets.is_empty() {
            return Ok(false);
        }
        self.match_episodes(request).await?;
        let show = self.history.show(&request.series_id)?;
        let mut episodes = show.iter().flat_map(history::Series::episodes);
        let linked = episodes
            .find(|episode| episode.id == episode_id)
            .and_then(|episode| episode.sonarr_id);
        Ok(targets
            .iter()
            .any(|target| Some(target.id) == linked && target.has_file))
    }

    /// Nothing is lacking as long as it was not looked for.
    fn lacks_match(&self, request: &Request, episode_id: &str) -> Result<bool, String> {
        if request.needs_episode_match {
            return Ok(false);
        }
        let show = self.history.show(&request.series_id)?;
        let mut episodes = show.iter().flat_map(history::Series::episodes);
        Ok(episodes.any(|episode| episode.id == episode_id && episode.sonarr_id.is_none()))
    }

    async fn match_episodes(&self, request: &mut Request) -> Result<(), String> {
        if request.needs_episode_match {
            self.history
                .link_episodes(&request.series_id, false)
                .await?;
            request.needs_episode_match = false;
        }
        Ok(())
    }

    /// Notes a finished download that Sonarr has to import.
    pub async fn register_import(
        &self,
        series_id: &str,
        episode_id: &str,
        path: &Path,
    ) -> Result<(), String> {
        let path = std::path::absolute(path).map_err(|error| error.to_string())?;
        let path = path.to_string_lossy().into_owned();
        let server = self.server();
        let mut requests = self.requests.lock().await;
        let requests = self.load(&mut requests)?;
        let request = requests
            .iter_mut()
            .find(|request| request.server == server && request.series_id == series_id)
            .ok_or("This download has no registered Sonarr series.")?;
        request.pending_imports.entry(path.clone()).or_default();
        request
            .import_episode_ids
            .insert(path, episode_id.to_owned());
        request.needs_episode_match = true;
        request.status = "Waiting for Sonarr import".into();
        request.retry_soon();
        self.file.write(requests)
    }

    /// Does what is due: searches, imports, and now and then a look at the whole library.
    pub async fn synchronize(&self) -> Result<(), String> {
        if !self.sonarr.is_enabled() {
            return Ok(());
        }
        // Somebody is adding an episode right now. The next round is soon.
        let Ok(mut requests) = self.requests.try_lock() else {
            return Ok(());
        };
        self.work_on(self.load(&mut requests)?).await?;
        drop(requests);

        let is_due = {
            let mut refreshed = self.library_refreshed.lock().unwrap();
            let is_due = refreshed.is_none_or(|at| at.elapsed() > LIBRARY_LASTS);
            if is_due {
                *refreshed = Some(Instant::now());
            }
            is_due
        };
        if is_due {
            self.history.link_shows(false).await?;
            self.history.refresh_file_status().await?;
        }
        Ok(())
    }

    async fn work_on(&self, requests: &mut [Request]) -> Result<(), String> {
        if self.retry_now.swap(false, Ordering::Relaxed) {
            requests.iter_mut().for_each(Request::retry_soon);
        }
        let server = self.server();
        let library = self.sonarr.library().await?;
        let find = |library: &[Series], request: &Request| {
            let mut series = library.iter();
            series
                .find(|series| series.tvdb_id == request.tvdb_id)
                .cloned()
        };
        for position in 0..requests.len() {
            let request = &mut requests[position];
            if request.server != server {
                continue;
            }
            let Some(series) = find(&library, request) else {
                let error = "The registered series was removed from Sonarr. Submit a new request \
                             to add it again.";
                request.last_error = Some(error.into());
                continue;
            };
            if series.id != request.sonarr_series_id {
                // It was removed and added again.
                request.sonarr_series_id = series.id;
                request.needs_episode_match = true;
                request.retry_after_utc = DateTime::UNIX_EPOCH;
                self.history
                    .set_sonarr_series(&request.series_id, &series)?;
            }
            if request.retry_after_utc > Utc::now() {
                continue;
            }
            let result = self.advance(requests, position).await;
            let request = &mut requests[position];
            match result {
                Ok(()) => {
                    request.last_error = None;
                    request.consecutive_failures = 0;
                    request.updated_utc = Utc::now();
                }
                Err(error) => {
                    // Something that keeps failing is tried less and less often. Sonarr reads
                    // every waiting video again on each attempt, which slows the whole server.
                    request.consecutive_failures += 1;
                    let delay = retry_delay(request.consecutive_failures);
                    request.retry_after_utc = Utc::now() + delay;
                    let (title, minutes) = (&request.title, delay.num_minutes());
                    tracing::warn!("Sonarr request for {title} waits {minutes} min: {error}");
                    request.last_error = Some(error);
                }
            }
            self.file.write(requests)?;
        }

        let library = self.sonarr.library().await?;
        for request in requests
            .iter_mut()
            .filter(|request| request.server == server)
        {
            if let Some(series) = find(&library, request) {
                request.count_files(&series);
            }
        }
        self.file.write(requests)
    }

    async fn advance(&self, requests: &mut [Request], position: usize) -> Result<(), String> {
        let request = &mut requests[position];
        if !request.pending_episodes.is_empty()
            && self.config.get().sonarr.search_without_premium
            && !self.search(request).await?
        {
            return Ok(());
        }
        if !request.pending_imports.is_empty() {
            self.match_episodes(request).await?;
            self.import(requests, position).await?;
        }
        let request = &mut requests[position];
        if request.needs_episode_match && request.pending_episodes.is_empty() {
            let episodes = self
                .sonarr
                .episodes(request.sonarr_series_id, Age::Status)
                .await?;
            if !episodes.is_empty() {
                self.match_episodes(request).await?;
            }
        }
        Ok(())
    }

    /// Lets Sonarr search for the episodes that are not there yet. Returns false if Sonarr is
    /// still loading the series.
    async fn search(&self, request: &mut Request) -> Result<bool, String> {
        let soon = Utc::now() + TimeDelta::minutes(1);
        let targets = self
            .sonarr
            .episodes(request.sonarr_series_id, Age::Now)
            .await?;
        if targets.is_empty() {
            request.status = "Waiting for Sonarr episode metadata".into();
            request.retry_after_utc = soon;
            return Ok(false);
        }
        self.match_episodes(request).await?;
        let show = self.history.show(&request.series_id)?;
        let episodes = show.iter().flat_map(history::Series::episodes);
        let found: Vec<_> = episodes
            .filter(|episode| request.pending_episodes.contains(&episode.id))
            .filter_map(|episode| Some((episode.id.clone(), episode.sonarr_id?)))
            .collect();
        let has_file = |id: &i32| targets.iter().any(|t| t.id == *id && t.has_file);
        let missing: BTreeSet<_> = found
            .iter()
            .map(|(_, id)| *id)
            .filter(|id| !has_file(id))
            .collect();
        let missing: Vec<_> = missing.into_iter().collect();
        if !missing.is_empty() {
            self.sonarr
                .search(request.sonarr_series_id, &missing)
                .await?;
        }
        for (episode, _) in found {
            request.pending_episodes.remove(&episode);
            request.searched_episodes.insert(episode, Utc::now());
        }
        request.status = if !request.pending_episodes.is_empty() {
            request.needs_episode_match = true;
            request.retry_after_utc = soon;
            "Waiting for unmatched episode metadata"
        } else if missing.is_empty() {
            "Selected episodes are already in Sonarr"
        } else {
            "Search sent to Sonarr"
        }
        .into();
        Ok(true)
    }

    /// Hands over the finished files. Each one on its own, so that a file Sonarr does not know
    /// what to do with never holds back the others. Returns the first error.
    async fn import(&self, requests: &mut [Request], position: usize) -> Result<(), String> {
        let request = &requests[position];
        let show = self.history.show(&request.series_id)?;
        let is_new = |command: &Option<i32>| command.is_none();
        let in_sonarr = match request.pending_imports.values().any(is_new) {
            // Sonarr also finds files by itself that were saved straight into its library.
            true => self.sonarr.file_paths(request.sonarr_series_id).await?,
            false => HashSet::new(),
        };
        let mut result = Ok(());
        let paths: Vec<_> = request.pending_imports.keys().cloned().collect();
        for path in paths {
            let imported = self
                .import_file(requests, position, &path, show.as_ref(), &in_sonarr)
                .await;
            result = result.and(imported);
        }
        result
    }

    async fn import_file(
        &self,
        requests: &mut [Request],
        position: usize,
        path: &str,
        show: Option<&history::Series>,
        in_sonarr: &HashSet<String>,
    ) -> Result<(), String> {
        let request = &mut requests[position];
        let command = match request.pending_imports.get(path).copied().flatten() {
            Some(command) => command,
            None => {
                let settings = self.config.get();
                let sonarr_path = path_in_sonarr(
                    Path::new(path),
                    Path::new(&settings.download.output_dir),
                    &settings.sonarr.download_path,
                )?;
                if in_sonarr.contains(&sonarr_path) {
                    request.finish_import(path);
                    self.sonarr.forget();
                    return Ok(());
                }
                let episode = self.confirmed_episode(request, path, show).await?;
                let series = request.sonarr_series_id;
                let command = self.sonarr.import(&sonarr_path, series, episode).await?;
                request
                    .pending_imports
                    .insert(path.to_owned(), Some(command));
                request.consecutive_failures = 0;
                // Saved at once, so that a restart does not import the file a second time.
                self.file.write(requests)?;
                command
            }
        };
        let progress = self.sonarr.import_progress(command).await?;
        let request = &mut requests[position];
        match progress {
            Import::Running => Ok(()),
            Import::Completed => {
                request.finish_import(path);
                self.sonarr.forget();
                Ok(())
            }
            Import::Failed => {
                request.pending_imports.insert(path.to_owned(), None);
                Err(
                    "Sonarr could not import the download. Check the download path mapping and \
                     Sonarr logs."
                        .into(),
                )
            }
        }
    }

    /// The episode in Sonarr that a file belongs to.
    async fn confirmed_episode(
        &self,
        request: &mut Request,
        path: &str,
        show: Option<&history::Series>,
    ) -> Result<i32, String> {
        let find = |ids: &[&str]| {
            let mut episodes = show.iter().flat_map(|show| show.episodes());
            episodes.find(|episode| ids.contains(&episode.id.as_str()))
        };
        let known = request.import_episode_ids.get(path).cloned();
        let known = known.unwrap_or_default();
        let mut episode = find(&[&known]);
        if episode.is_none() && !known.is_empty() {
            // It was queued under the id of a dub, while History has the original.
            let versions = self.catalog.episode(&known, None).await?.versions;
            let versions = versions.unwrap_or_default();
            let ids: Vec<_> = versions.iter().map(|v| v.guid.as_str()).collect();
            episode = find(&ids);
            if let Some(episode) = episode {
                request
                    .import_episode_ids
                    .insert(path.to_owned(), episode.id.clone());
            }
        }
        if let Some(id) = episode.and_then(|episode| episode.sonarr_id) {
            return Ok(id);
        }
        request.needs_episode_match = true;
        let is_film = show.is_some_and(history::is_film)
            && episode.is_some_and(|episode| episode.duration_ms >= SHORTEST_FILM_MS);
        Err(match is_film {
            true => {
                "TVDB does not list this film as a special of the Sonarr series yet. The file \
                 stays in the download folder and is imported once TVDB adds it, or once you \
                 choose a special in History."
            }
            false => "Waiting for a confirmed Sonarr episode match before importing.",
        }
        .into())
    }
}

/// 1, 2, 4, 8, 16, 32 and then 60 minutes.
fn retry_delay(failures: u32) -> TimeDelta {
    let minutes = 1 << (failures.clamp(1, 7) - 1);
    TimeDelta::minutes(60.min(minutes))
}

/// Where Sonarr sees a file that was saved here.
fn path_in_sonarr(path: &Path, downloads: &Path, sonarr_folder: &str) -> Result<String, String> {
    if sonarr_folder.trim().is_empty() {
        return Ok(path.to_string_lossy().into_owned());
    }
    let downloads = std::path::absolute(downloads).unwrap_or_else(|_| PathBuf::from(downloads));
    let inside = path.strip_prefix(&downloads).ok();
    let inside = inside.filter(|path| !path.components().any(|c| c == Component::ParentDir));
    let inside =
        inside.ok_or("The completed download is outside the configured download folder.")?;
    let inside = inside.to_string_lossy().replace('\\', "/");
    Ok(format!(
        "{}/{inside}",
        sonarr_folder.trim_end_matches(['/', '\\'])
    ))
}

#[cfg(test)]
mod tests;

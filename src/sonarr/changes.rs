//! Requests that change something in Sonarr. They are not repeated blindly: an answer that got
//! lost does not mean that nothing happened.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{Age, Connection, Series, Sonarr};
use crate::http::{send, Failure};
use crate::json;

const BUDGET: Duration = Duration::from_secs(20);
/// A search that was sent this recently is not sent again.
pub const SEARCH_LASTS: TimeDelta = TimeDelta::minutes(30);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub id: i32,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RootFolder {
    pub id: i32,
    #[serde(default)]
    pub path: String,
}

/// What a new series can be set up with.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    pub quality_profiles: Vec<Profile>,
    pub root_folders: Vec<RootFolder>,
}

/// How far an import is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Import {
    Running,
    Completed,
    Failed,
}

fn read_as<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Failure> {
    let mut value = value;
    json::remove_nulls(&mut value);
    serde_json::from_value(value)
        .map_err(|error| Failure::new(format!("Sonarr's answer could not be read: {error}")))
}

fn id_of(command: &Value) -> Result<i32, Failure> {
    let id = command["id"].as_i64().and_then(|id| id.try_into().ok());
    id.ok_or_else(|| Failure::new("Sonarr did not confirm the command."))
}

fn forward_slashes(path: &str) -> String {
    path.replace('\\', "/")
}

impl Sonarr {
    async fn ask(
        &self,
        method: Method,
        resource: &str,
        body: Option<&Value>,
    ) -> Result<Value, Failure> {
        let connection = Connection::new(&self.config.get().sonarr);
        let mut request = self
            .client
            .request(method.clone(), format!("{}/{resource}", connection.address))
            .header("X-Api-Key", &connection.api_key);
        if let Some(body) = body {
            request = request.json(body);
        }
        let name = resource.split('?').next().unwrap_or_default();
        let answer = tokio::time::timeout(BUDGET, send(request)).await;
        let answer = answer.unwrap_or_else(|_| Err(Failure::new("it took too long to answer")));
        let reply = answer.map_err(|failure| {
            let reason = match failure.status {
                Some(status) => {
                    format!("Sonarr {method} {name} returned HTTP {}.", status.as_u16())
                }
                None => format!("Sonarr could not be reached: {failure}"),
            };
            failure.because(reason)
        })?;
        if reply.text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&reply.text)
            .map_err(|error| Failure::new(format!("Sonarr's answer could not be read: {error}")))
    }

    async fn get(&self, resource: &str) -> Result<Value, Failure> {
        self.ask(Method::GET, resource, None).await
    }

    async fn command(&self, body: Value) -> Result<i32, Failure> {
        id_of(&self.ask(Method::POST, "command", Some(&body)).await?)
    }

    pub async fn options(&self) -> Result<Options, Failure> {
        let (profiles, folders) =
            tokio::try_join!(self.get("qualityprofile"), self.get("rootfolder"))?;
        Ok(Options {
            quality_profiles: read_as(profiles)?,
            root_folders: read_as(folders)?,
        })
    }

    /// Adds a series without monitoring anything, or returns it if Sonarr already has it.
    pub async fn add_series(&self, tvdb_id: i32) -> Result<Series, Failure> {
        let wanted = |series: &&Value| series["tvdbId"].as_i64() == Some(tvdb_id.into());
        let find = |list: &Value| list.as_array()?.iter().find(wanted).cloned();

        let library = self.get("series").await?;
        if let Some(existing) = find(&library) {
            return read_as(existing);
        }
        let found = self
            .get(&format!("series/lookup?term=tvdb:{tvdb_id}"))
            .await?;
        let mut series = find(&found)
            .ok_or_else(|| Failure::new("Sonarr could not find the selected TVDB series."))?;
        let options = self.options().await?;
        let settings = self.config.get().sonarr.clone();
        let library = library.as_array().map(Vec::as_slice).unwrap_or_default();
        let profile = choose_profile(
            settings.quality_profile_id,
            &options.quality_profiles,
            library,
        )
        .ok_or_else(|| Failure::new("Choose a Sonarr quality profile in Settings / Sonarr."))?;
        let folder = choose_folder(&settings.root_folder_path, &options.root_folders, library)
            .ok_or_else(|| Failure::new("Choose a Sonarr root folder in Settings / Sonarr."))?;

        if let Some(fields) = series.as_object_mut() {
            fields.remove("id");
            fields.remove("path");
        }
        series["rootFolderPath"] = json!(folder);
        series["qualityProfileId"] = json!(profile);
        series["seasonFolder"] = json!(true);
        series["monitored"] = json!(false);
        series["monitorNewItems"] = json!("none");
        series["addOptions"] = json!({
            "monitor": "none",
            "searchForMissingEpisodes": false,
            "searchForCutoffUnmetEpisodes": false,
        });
        for season in series["seasons"].as_array_mut().into_iter().flatten() {
            season["monitored"] = json!(false);
        }
        let added = match self.ask(Method::POST, "series", Some(&series)).await {
            Ok(added) => added,
            // The series may have been added even though the answer got lost.
            Err(failure) => find(&self.get("series").await?).ok_or(failure)?,
        };
        self.forget();
        read_as(added)
    }

    pub async fn set_series_monitored(
        &self,
        series_id: i32,
        monitored: bool,
    ) -> Result<(), Failure> {
        let resource = format!("series/{series_id}");
        // Sonarr replaces the whole series, so everything else is sent back as it is.
        let mut series = self.get(&resource).await?;
        if series["monitored"].as_bool() == Some(monitored) {
            return Ok(());
        }
        series["monitored"] = json!(monitored);
        self.ask(Method::PUT, &resource, Some(&series)).await?;
        self.forget();
        Ok(())
    }

    pub async fn set_episodes_monitored(
        &self,
        episode_ids: &[i32],
        monitored: bool,
    ) -> Result<(), Failure> {
        if episode_ids.is_empty() {
            return Ok(());
        }
        let body = json!({"episodeIds": episode_ids, "monitored": monitored});
        self.ask(Method::PUT, "episode/monitor", Some(&body))
            .await?;
        self.forget();
        Ok(())
    }

    /// Lets Sonarr search for episodes. They have to be monitored for that.
    pub async fn search(&self, series_id: i32, episode_ids: &[i32]) -> Result<(), Failure> {
        self.set_series_monitored(series_id, true).await?;
        self.set_episodes_monitored(episode_ids, true).await?;
        // Sonarr may have accepted the same search earlier without its answer arriving here.
        let recent = self.get("command").await?;
        let is_same = |command: &Value| is_search_for(command, episode_ids);
        if !recent.as_array().into_iter().flatten().any(is_same) {
            self.command(json!({"name": "EpisodeSearch", "episodeIds": episode_ids}))
                .await?;
        }
        Ok(())
    }

    /// The video files of a series, with the paths Sonarr uses.
    pub async fn file_paths(&self, series_id: i32) -> Result<HashSet<String>, Failure> {
        let files = self
            .get(&format!("episodefile?seriesId={series_id}"))
            .await?;
        let paths = files.as_array().into_iter().flatten();
        Ok(paths
            .filter_map(|file| file["path"].as_str())
            .map(forward_slashes)
            .collect())
    }

    /// Hands a finished file over. Returns the command that can be followed with
    /// [`Sonarr::import_progress`].
    pub async fn import(
        &self,
        path: &str,
        series_id: i32,
        episode_id: i32,
    ) -> Result<i32, Failure> {
        let series = self.get(&format!("series/{series_id}")).await?;
        let folder = forward_slashes(series["path"].as_str().unwrap_or_default());
        let folder = folder.trim_end_matches('/');
        if !folder.is_empty() && forward_slashes(path).starts_with(&format!("{folder}/")) {
            return self
                .command(json!({"name": "RescanSeries", "seriesId": series_id}))
                .await;
        }

        let episodes = self.episodes(series_id, Age::Now).await?;
        let episode = episodes
            .iter()
            .find(|episode| episode.id == episode_id)
            .ok_or_else(|| Failure::new("The confirmed episode is no longer in Sonarr."))?;
        let folder: String = url::form_urlencoded::byte_serialize(path.as_bytes()).collect();
        let files = self
            .get(&format!(
                "manualimport?folder={folder}&filterExistingFiles=false"
            ))
            .await?;
        let mut files = files.as_array().into_iter().flatten();
        let mut file = files
            .find(|file| file["path"].as_str() == Some(path))
            .cloned()
            .ok_or_else(|| {
                Failure::new(
                    "Sonarr cannot read the completed video. Check its download folder mapping.",
                )
            })?;
        file["seriesId"] = json!(series_id);
        file["episodeIds"] = json!([episode_id]);
        file["seasonNumber"] = json!(episode.season_number);
        // Checked once more with the right episode. Sonarr's own objections still count.
        let checked = self
            .ask(Method::POST, "manualimport", Some(&json!([file])))
            .await?;
        let checked = &checked[0];
        let objections = checked["rejections"].as_array().into_iter().flatten();
        let objections: Vec<_> = objections
            .filter_map(|objection| objection["reason"].as_str())
            .filter(|reason| !reason.is_empty())
            .collect();
        if !objections.is_empty() {
            let reason = format!("Sonarr import: {}", objections.join("; "));
            return Err(Failure::new(reason));
        }
        self.command(json!({
            "name": "ManualImport",
            "importMode": "Copy",
            "files": [{
                "path": path,
                "seriesId": series_id,
                "episodeIds": [episode_id],
                "quality": checked["quality"],
                "languages": checked["languages"],
                "releaseGroup": checked["releaseGroup"],
                "indexerFlags": checked["indexerFlags"],
                "releaseType": checked["releaseType"],
            }],
        }))
        .await
    }

    pub async fn import_progress(&self, command_id: i32) -> Result<Import, Failure> {
        let command = match self.get(&format!("command/{command_id}")).await {
            // Sonarr forgets its commands after a while.
            Err(failure) if failure.status == Some(StatusCode::NOT_FOUND) => {
                return Ok(Import::Failed)
            }
            result => result?,
        };
        Ok(match command["status"].as_str() {
            Some("completed") => Import::Completed,
            Some("failed" | "aborted" | "cancelled") => Import::Failed,
            _ => Import::Running,
        })
    }
}

/// The profile from the settings, or else the one most series use.
fn choose_profile(chosen: i32, profiles: &[Profile], library: &[Value]) -> Option<i32> {
    let exists = |id: i32| profiles.iter().any(|profile| profile.id == id);
    if chosen != 0 {
        return exists(chosen).then_some(chosen);
    }
    let mut uses: HashMap<i32, usize> = HashMap::new();
    for series in library {
        let id = series["qualityProfileId"].as_i64().unwrap_or_default();
        *uses.entry(id as i32).or_default() += 1;
    }
    let used = uses.into_iter().filter(|(id, _)| exists(*id));
    match (used.max_by_key(|(id, uses)| (*uses, -id)), profiles) {
        (Some((id, _)), _) => Some(id),
        (None, [only]) => Some(only.id),
        _ => None,
    }
}

/// The folder from the settings, or else the one that holds the most series.
fn choose_folder(chosen: &str, folders: &[RootFolder], library: &[Value]) -> Option<String> {
    if !chosen.trim().is_empty() {
        let exists = folders.iter().any(|folder| folder.path == chosen);
        return exists.then(|| chosen.to_owned());
    }
    let holds = |folder: &RootFolder| {
        let start = forward_slashes(&folder.path).to_lowercase();
        let start = format!("{}/", start.trim_end_matches('/'));
        let paths = library.iter().filter_map(|series| series["path"].as_str());
        paths
            .filter(|path| forward_slashes(path).to_lowercase().starts_with(&start))
            .count()
    };
    let best = folders
        .iter()
        .max_by_key(|folder| (holds(folder), -folder.id))?;
    Some(best.path.clone())
}

fn is_search_for(command: &Value, episode_ids: &[i32]) -> bool {
    let ids = command["body"]["episodeIds"]
        .as_array()
        .into_iter()
        .flatten();
    let ids: HashSet<_> = ids.filter_map(Value::as_i64).collect();
    let queued = command["queued"]
        .as_str()
        .and_then(|time| time.parse::<DateTime<Utc>>().ok());
    command["name"] == "EpisodeSearch"
        && command["status"] != "failed"
        && ids == episode_ids.iter().map(|id| i64::from(*id)).collect()
        && queued.is_some_and(|queued| Utc::now() - queued < SEARCH_LASTS)
}

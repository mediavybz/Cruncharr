//! History as the page shows it.

use std::collections::HashSet;

use axum::extract::{Path, Query, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{ApiError, AppState, Body};
use crate::history::{
    Choice, CurrentFiles, Download, Episode, Languages, Overrides, Place, Season, Series,
};
use crate::sonarr::Age;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/history", get(downloads).post(add_download))
        .route("/api/v1/history/rich", get(shows))
        .route("/api/v1/history/series/{series}", get(show))
        .route("/api/v1/history/series/{series}", delete(remove))
        .route("/api/v1/history/series/{series}/settings", post(set_show))
        .route("/api/v1/history/season/{season}/settings", post(set_season))
        .route("/api/v1/history/check/{episode}/{language}", get(check))
        .route(
            "/api/v1/history/downloaded/{series}/{season}/{episode}",
            post(mark_downloaded),
        )
        .route(
            "/api/v1/history/episode-with-dubs/{series}/{season}/{episode}",
            get(episode),
        )
        .route(
            "/api/v1/history/episode-with-dir/{series}/{season}/{episode}",
            get(episode),
        )
        .route("/api/v1/history/dubs/{series}/{season}", get(dubs))
        .route("/api/v1/history/subs/{series}/{season}", get(subs))
        .route("/api/v1/history/cleanup", post(clean_up))
        .route("/api/v1/history/sort", post(sort))
        .route("/api/v1/history/update-series/{series}", post(refresh))
        .route("/api/v1/history/sonarr/match-series", post(match_shows))
        .route(
            "/api/v1/history/sonarr/match-episodes/{series}",
            post(match_episodes),
        )
        .route(
            "/api/v1/history/series/{series}/sonarr",
            post(choose_series),
        )
        .route(
            "/api/v1/history/episode/{series}/{season}/{episode}/sonarr",
            post(choose_episode),
        )
}

type Answer = Result<Json<Value>, ApiError>;

fn done(message: &str) -> Answer {
    Ok(Json(json!({ "message": message })))
}

/// Old entries have the title of the show as their id, so more is allowed than Crunchyroll's own
/// ids need.
fn checked(ids: &[&str]) -> Result<(), ApiError> {
    let is_bad = |id: &&str| id.trim().is_empty() || id.contains("..") || id.contains(['/', '\\']);
    match ids.iter().any(is_bad) {
        true => Err(ApiError::bad_request("This is not a valid id.")),
        false => Ok(()),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShowView {
    settings_override: OverridesView,
    series_id: String,
    series_title: String,
    series_description: String,
    thumbnail_image_url: String,
    has_new_episodes: bool,
    downloaded_episodes: usize,
    total_episodes: usize,
    seasons: Vec<SeasonView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sonarr_series_id: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    sonarr_match_chosen: bool,
    sonarr_status_unavailable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    sonarr_tv_db_id: Option<String>,
    sonarr_slug_title: String,
    sonarr_next_air_date: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SeasonView {
    settings_override: OverridesView,
    season_id: String,
    season_title: String,
    season_num: String,
    special_season: bool,
    downloaded_episodes: usize,
    episodes: Vec<EpisodeView>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EpisodeView {
    episode_id: String,
    episode_title: String,
    episode_description: String,
    episode: String,
    episode_season_num: String,
    special_episode: bool,
    was_downloaded: bool,
    has_local_artifact: bool,
    has_completed_artifact: bool,
    is_episode_available_on_streaming_service: bool,
    thumbnail_image_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    sonarr_episode_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sonarr_episode_number: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    sonarr_match_chosen: bool,
    sonarr_has_file: bool,
    sonarr_is_monitored: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    sonarr_absolut_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sonarr_season_number: Option<String>,
    sonarr_season_episode_text: String,
    downloaded_dub_lang: Vec<String>,
    downloaded_soft_subs: Vec<String>,
    available_dub_lang: Vec<String>,
    available_soft_subs: Vec<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct OverridesView {
    video_quality: Option<String>,
    dub_languages: Option<Vec<String>>,
    soft_subs: Option<Vec<String>>,
}

impl From<Overrides> for OverridesView {
    fn from(overrides: Overrides) -> Self {
        Self {
            video_quality: Some(overrides.quality),
            dub_languages: Some(overrides.dubs),
            soft_subs: Some(overrides.subs),
        }
    }
}

/// Which files there are.
struct Files {
    local: HashSet<String>,
    sonarr: CurrentFiles,
}

impl Files {
    async fn find(state: &AppState, shows: &mut [Series], age: Age) -> Result<Self, ApiError> {
        let local = state.history.local_files().map_err(ApiError::internal)?;
        let sonarr = state.history.current_files(shows, age).await;
        Ok(Self { local, sonarr })
    }

    fn show(&self, show: Series) -> ShowView {
        let is_unavailable = |id| self.sonarr.unavailable.contains_key(&id);
        ShowView {
            settings_override: show.overrides().into(),
            series_id: show.id,
            series_title: show.title,
            series_description: show.description,
            thumbnail_image_url: show.cover,
            has_new_episodes: show.has_new_episodes,
            downloaded_episodes: show.downloaded_episodes,
            total_episodes: show.total_episodes,
            seasons: show.seasons.into_iter().map(|s| self.season(s)).collect(),
            sonarr_series_id: show.sonarr_id.map(|id| id.to_string()),
            sonarr_match_chosen: show.sonarr_is_chosen,
            sonarr_status_unavailable: show.sonarr_id.is_some_and(is_unavailable),
            sonarr_tv_db_id: show.tvdb_id.map(|id| id.to_string()),
            sonarr_slug_title: show.sonarr_slug,
            sonarr_next_air_date: show.next_air_date,
        }
    }

    fn season(&self, season: Season) -> SeasonView {
        SeasonView {
            settings_override: season.overrides().into(),
            season_id: season.id,
            season_title: season.title,
            season_num: season.number,
            special_season: season.is_special,
            downloaded_episodes: season.downloaded_episodes,
            episodes: season
                .episodes
                .into_iter()
                .map(|e| self.episode(e))
                .collect(),
        }
    }

    fn episode(&self, episode: Episode) -> EpisodeView {
        let is_local = self.local.contains(&episode.id);
        let is_in_sonarr = self.sonarr.episodes.contains(&episode.id);
        let text = |number: Option<i32>| number.map(|number| number.to_string());
        EpisodeView {
            sonarr_season_episode_text: episode.sonarr_label().unwrap_or_else(|| "SE".into()),
            episode_id: episode.id,
            episode_title: episode.title,
            episode_description: episode.description,
            episode: episode.label,
            episode_season_num: episode.season_number,
            special_episode: episode.is_special,
            was_downloaded: episode.was_downloaded,
            has_local_artifact: is_local,
            has_completed_artifact: is_local || is_in_sonarr,
            is_episode_available_on_streaming_service: episode.is_available,
            thumbnail_image_url: episode.thumbnail,
            sonarr_episode_id: text(episode.sonarr_id),
            sonarr_episode_number: text(episode.sonarr_number),
            sonarr_match_chosen: episode.sonarr_is_chosen,
            sonarr_has_file: is_in_sonarr,
            sonarr_is_monitored: episode.sonarr_is_monitored,
            sonarr_absolut_number: text(episode.sonarr_absolute_number),
            sonarr_season_number: text(episode.sonarr_season),
            downloaded_dub_lang: episode.downloaded_dubs,
            downloaded_soft_subs: episode.downloaded_subs,
            available_dub_lang: episode.available_dubs,
            available_soft_subs: episode.available_subs,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ShowsQuery {
    force_refresh: bool,
}

async fn shows(
    State(state): State<AppState>,
    Query(query): Query<ShowsQuery>,
) -> Result<Json<Vec<ShowView>>, ApiError> {
    let age = if query.force_refresh {
        Age::Now
    } else {
        Age::Status
    };
    let mut shows = state.history.shows().map_err(ApiError::internal)?;
    let files = Files::find(&state, &mut shows, age).await?;
    Ok(Json(
        shows.into_iter().map(|show| files.show(show)).collect(),
    ))
}

async fn show(
    State(state): State<AppState>,
    Path(series): Path<String>,
) -> Result<Json<ShowView>, ApiError> {
    checked(&[&series])?;
    let show = state.history.show(&series).map_err(ApiError::internal)?;
    let mut show = show.ok_or_else(|| ApiError::not_found("This series is not in History."))?;
    let files = Files::find(&state, std::slice::from_mut(&mut show), Age::Status).await?;
    Ok(Json(files.show(show)))
}

async fn remove(State(state): State<AppState>, Path(series): Path<String>) -> Answer {
    checked(&[&series])?;
    let is_removed = state.history.remove(&series).map_err(ApiError::internal)?;
    Ok(Json(json!({ "removed": is_removed })))
}

async fn set_show(
    State(state): State<AppState>,
    Path(series): Path<String>,
    Body(overrides): Body<OverridesView>,
) -> Answer {
    checked(&[&series])?;
    let quality = overrides.video_quality.clone().unwrap_or_default();
    let result = state
        .history
        .set_show_overrides(&series, overrides.languages(), quality);
    result.map_err(ApiError::internal)?;
    done("Series settings updated")
}

async fn set_season(
    State(state): State<AppState>,
    Path(season): Path<String>,
    Body(overrides): Body<OverridesView>,
) -> Answer {
    checked(&[&season])?;
    let quality = overrides.video_quality.clone().unwrap_or_default();
    let result = state
        .history
        .set_season_overrides(&season, overrides.languages(), quality);
    result.map_err(ApiError::internal)?;
    done("Season settings updated")
}

impl OverridesView {
    fn languages(&self) -> Languages<'_> {
        Languages {
            dubs: self.dub_languages.as_deref().unwrap_or_default(),
            subs: self.soft_subs.as_deref().unwrap_or_default(),
        }
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct Slice {
    offset: usize,
    limit: usize,
}

impl Default for Slice {
    fn default() -> Self {
        Self {
            offset: 0,
            limit: 100,
        }
    }
}

async fn downloads(State(state): State<AppState>, Query(slice): Query<Slice>) -> Answer {
    let downloads = state.history.downloads(slice.offset, slice.limit);
    let downloads = downloads.map_err(ApiError::internal)?;
    let view = |download: &Download| {
        json!({
            "episodeId": download.episode_id,
            "seriesId": download.series_id,
            "seriesTitle": download.series_title,
            "episodeTitle": download.episode_title,
            "seasonNumber": download.season_number,
            "episodeNumber": download.episode_number,
            "episode": download.episode,
            "audioLanguage": download.audio_language,
            "audioLanguages": download.audio_languages,
            "subtitleLanguages": download.subtitle_languages,
            "downloadedAt": download.downloaded_at,
            "outputPath": download.output_path,
            "fileSizeBytes": download.file_size_bytes,
        })
    };
    Ok(Json(downloads.iter().map(view).collect()))
}

async fn add_download(State(state): State<AppState>, Body(download): Body<Download>) -> Answer {
    let result = state.history.add_download(download);
    result.map_err(ApiError::internal)?;
    done("Added to history")
}

async fn check(
    State(state): State<AppState>,
    Path((episode, language)): Path<(String, String)>,
) -> Answer {
    checked(&[&episode])?;
    let exists = state.history.is_downloaded(&episode, &language).await;
    let exists = exists.map_err(ApiError::internal)?;
    Ok(Json(json!({
        "episodeId": episode,
        "audioLanguage": language,
        "exists": exists,
    })))
}

type EpisodePath = Path<(String, String, String)>;

async fn mark_downloaded(
    State(state): State<AppState>,
    Path((series, season, episode)): EpisodePath,
) -> Answer {
    checked(&[&series, &season, &episode])?;
    let place = Place {
        series: &series,
        season: &season,
        episode: &episode,
    };
    let result = state.history.mark_downloaded(place, None);
    result.map_err(ApiError::internal)?;
    done("Marked as downloaded")
}

/// An episode with the settings that apply to it.
async fn episode(
    State(state): State<AppState>,
    Path((series, season, episode)): EpisodePath,
) -> Answer {
    checked(&[&series, &season, &episode])?;
    let (found, overrides) = settings_for(&state, &series, &season, &episode)?;
    let found = found.ok_or_else(|| ApiError::not_found("This episode is not in History."))?;
    Ok(Json(json!({
        "episode": {
            "episodeId": found.id,
            "episodeTitle": found.title,
            "episode": found.label,
            "wasDownloaded": found.was_downloaded,
            "availableDubLang": found.available_dubs,
            "availableSoftSubs": found.available_subs,
            "downloadedDubLang": found.downloaded_dubs,
            "downloadedSoftSubs": found.downloaded_subs,
        },
        "dubList": overrides.dubs,
        "subList": overrides.subs,
        "downloadDir": overrides.folder,
        "videoQuality": overrides.quality,
    })))
}

fn settings_for(
    state: &AppState,
    series: &str,
    season: &str,
    episode: &str,
) -> Result<(Option<Episode>, Overrides), ApiError> {
    let place = Place {
        series,
        season,
        episode,
    };
    state.history.episode(place).map_err(ApiError::internal)
}

async fn dubs(
    State(state): State<AppState>,
    Path((series, season)): Path<(String, String)>,
) -> Answer {
    checked(&[&series, &season])?;
    let (_, overrides) = settings_for(&state, &series, &season, "")?;
    Ok(Json(json!(overrides.dubs)))
}

async fn subs(
    State(state): State<AppState>,
    Path((series, season)): Path<(String, String)>,
) -> Answer {
    checked(&[&series, &season])?;
    let (_, overrides) = settings_for(&state, &series, &season, "")?;
    Ok(Json(json!({
        "subList": overrides.subs,
        "videoQuality": overrides.quality,
    })))
}

async fn clean_up(State(state): State<AppState>) -> Answer {
    let result = state.history.remove_unavailable();
    result.map_err(ApiError::internal)?;
    done("Cleaned up unavailable episodes")
}

async fn sort(State(state): State<AppState>) -> Answer {
    state.history.sort().map_err(ApiError::internal)?;
    done("History sorted")
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RefreshQuery {
    season_id: Option<String>,
}

async fn refresh(
    State(state): State<AppState>,
    Path(series): Path<String>,
    Query(query): Query<RefreshQuery>,
) -> Answer {
    checked(&[&series])?;
    let season = query.season_id.as_deref();
    checked(season.as_slice())?;
    let is_complete = state.history.refresh(&series, season).await;
    let is_complete = is_complete.map_err(ApiError::internal)?;
    Ok(Json(json!({ "success": is_complete })))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct MatchQuery {
    update_all: bool,
    rematch_all: bool,
}

async fn match_shows(State(state): State<AppState>, Query(query): Query<MatchQuery>) -> Answer {
    let result = state.history.link_shows(query.update_all).await;
    let result = result.map_err(ApiError::internal)?;
    let (shows, matched, in_sonarr) = (result.shows, result.matched, result.in_sonarr);
    let message = if in_sonarr == 0 {
        "No series returned from Sonarr - check the connection (Settings > Sonarr > Test \
         Connection)."
            .into()
    } else if shows == 0 {
        "No history series to match yet.".into()
    } else {
        format!("Matched {matched} of {shows} series ({in_sonarr} in Sonarr).")
    };
    Ok(Json(json!({
        "message": message,
        "historyTotal": shows,
        "matched": matched,
        "sonarrSeriesCount": in_sonarr,
    })))
}

async fn match_episodes(
    State(state): State<AppState>,
    Path(series): Path<String>,
    Query(query): Query<MatchQuery>,
) -> Answer {
    checked(&[&series])?;
    let result = state.history.link_episodes(&series, query.rematch_all);
    result.await.map_err(ApiError::internal)?;
    done("Episode matching completed")
}

/// The match with this id, the one that is found without the user, or none.
#[derive(Deserialize)]
struct WantedMatch {
    #[serde(default)]
    automatic: bool,
    id: Option<i32>,
}

impl From<WantedMatch> for Choice<i32> {
    fn from(wanted: WantedMatch) -> Self {
        match wanted {
            WantedMatch {
                automatic: true, ..
            } => Self::Automatic,
            WantedMatch { id: Some(id), .. } => Self::This(id),
            WantedMatch { id: None, .. } => Self::Nothing,
        }
    }
}

async fn choose_series(
    State(state): State<AppState>,
    Path(series): Path<String>,
    Body(wanted): Body<WantedMatch>,
) -> Answer {
    checked(&[&series])?;
    let result = state.requests.choose_series(&series, wanted.into()).await;
    result.map_err(ApiError::internal)?;
    done("Sonarr match changed")
}

async fn choose_episode(
    State(state): State<AppState>,
    Path((series, season, episode)): EpisodePath,
    Body(wanted): Body<WantedMatch>,
) -> Answer {
    checked(&[&series, &season, &episode])?;
    let place = Place {
        series: &series,
        season: &season,
        episode: &episode,
    };
    let result = state.history.choose_episode(place, wanted.into()).await;
    result.map_err(ApiError::internal)?;
    // A finished file may have waited for this.
    state.requests.retry_now();
    done("Sonarr match changed")
}

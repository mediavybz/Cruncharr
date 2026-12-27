//! The download queue.

use std::convert::Infallible;
use std::path::{Component, Path as FilePath, PathBuf};
use std::time::Duration;

use axum::extract::{Path, Request, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_stream::wrappers::WatchStream;
use tokio_stream::StreamExt;
use tower_http::services::ServeFile;

use super::series::checked;
use super::{ApiError, AppState, Body};
use crate::catalog::{Episode, EpisodeVersion};
use crate::language_prefs::Track;
use crate::languages;
use crate::queue::{Item, State as Stage, View};
use crate::requests::{Candidate, Refused};

/// A download reports its progress far more often than anyone can read it.
const BETWEEN_UPDATES: Duration = Duration::from_millis(250);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/queue", get(show).post(add).delete(clear))
        .route("/api/v1/queue/sse", get(updates))
        .route("/api/v1/queue/stats", get(stats))
        .route("/api/v1/queue/pause", post(pause_all))
        .route("/api/v1/queue/resume", post(resume_all))
        .route("/api/v1/queue/retry-failed", post(retry_failed))
        .route("/api/v1/queue/finished", delete(clear_finished))
        .route("/api/v1/queue/replace", post(replace))
        .route("/api/v1/queue/{id}", delete(remove))
        .route(
            "/api/v1/queue/{id}/file",
            get(send_file).delete(delete_file),
        )
        .route("/api/v1/queue/{id}/retry", post(retry))
        .route("/api/v1/queue/{id}/pause", post(pause))
        .route("/api/v1/queue/{id}/resume", post(resume))
        .route("/api/v1/queue/{id}/start", post(start))
        .route("/api/v1/queue/{id}/first", post(put_first))
}

type Answer = Result<Json<Value>, ApiError>;

async fn show(State(state): State<AppState>) -> Json<View> {
    Json(state.queue.view())
}

/// The whole queue, now and after every change.
async fn updates(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let changes = WatchStream::new(state.queue.changes());
    let views = changes.map(move |()| {
        let view = serde_json::to_string(&state.queue.view()).unwrap_or_default();
        Ok(Event::default().data(view))
    });
    Sse::new(views.throttle(BETWEEN_UPDATES)).keep_alive(KeepAlive::default())
}

async fn stats(State(state): State<AppState>) -> Json<Value> {
    let queue = state.queue.view();
    let count = |is_counted: fn(&Item) -> bool| {
        let counted = queue.items.iter().filter(|item| is_counted(item));
        counted.count()
    };
    Json(json!({
        "total": queue.items.len(),
        "active": count(|item| item.progress.state.is_running()),
        "queued": count(|item| item.progress.state == Stage::Queued),
        "completed": count(|item| item.progress.state == Stage::Done),
        "failed": count(|item| item.progress.state == Stage::Error),
        "waitingForRetry": count(|item| item.progress.waits_for_retry()),
        "isGloballyPaused": queue.is_paused,
    }))
}

/// An episode to download. All but its id may be missing and is looked up later.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Wanted {
    episode_id: String,
    is_music_video: bool,
    /// The series the user chose if several in Sonarr could be meant.
    sonarr_tvdb_id: Option<i32>,
    /// The user said that Sonarr does not have the series.
    without_sonarr: bool,
    video_quality: Option<String>,
    title: Option<String>,
    series_title: Option<String>,
    season_number: Option<i32>,
    episode_number: Option<i32>,
    episode: Option<String>,
    locale: Option<String>,
    audio_locale: Option<String>,
    thumbnail_url: Option<String>,
    cover_art_url: Option<String>,
    description: Option<String>,
    selected_dubs: Option<Vec<String>>,
    selected_subs: Option<Vec<String>>,
    versions: Option<Vec<EpisodeVersion>>,
}

impl Wanted {
    fn into_episode(self) -> Result<Episode, ApiError> {
        let id = checked(self.episode_id)?;
        let locale = self.locale.unwrap_or_else(|| "ja-JP".into());
        Ok(Episode {
            is_music_video: self.is_music_video,
            video_quality: self.video_quality,
            title: self.title.unwrap_or_else(|| format!("Episode {id}")),
            series_title: self.series_title.unwrap_or_else(|| "Unknown".into()),
            // 0 means that the download has to find out.
            season_number: self.season_number.unwrap_or(0),
            episode_number: self.episode_number.unwrap_or(0),
            episode: self.episode,
            audio_locale: self.audio_locale.unwrap_or_else(|| locale.clone()),
            locale,
            thumbnail_url: self.thumbnail_url,
            cover_art_url: self.cover_art_url,
            description: self.description,
            selected_dubs: self.selected_dubs,
            selected_subs: self.selected_subs,
            versions: self.versions,
            id,
            ..Episode::default()
        })
    }
}

async fn add(
    State(state): State<AppState>,
    Body(wanted): Body<Wanted>,
) -> Result<Response, ApiError> {
    // Loads what is not known yet, such as right after the start.
    state.session.account().await;
    let status = state.session.status();
    let Some(has_premium) = status.premium else {
        let reason = status.error.unwrap_or_else(|| {
            "Crunchyroll did not confirm your subscription. Try again in a moment.".into()
        });
        return Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, reason));
    };
    let sonarr = state.config.get().sonarr.clone();
    let is_for_sonarr = sonarr.enabled && !wanted.is_music_video;
    if !has_premium && !(is_for_sonarr && sonarr.search_without_premium) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Log in to a Crunchyroll Premium account to download. Browsing and search are \
             available without an account.",
        ));
    }
    let (tvdb_id, without_sonarr) = (wanted.sonarr_tvdb_id, wanted.without_sonarr);
    let mut episode = wanted.into_episode()?;
    let episode_id = episode.id.clone();

    if without_sonarr {
        let left_out = state.requests.leave_out(&mut episode).await;
        left_out.map_err(ApiError::internal)?;
    }
    let mut lacks_match = false;
    let is_kept_out = || state.history.is_kept_out_of_sonarr(&episode);
    let adds_series = is_for_sonarr && sonarr.auto_add_series;
    if is_for_sonarr && !has_premium || adds_series && !is_kept_out().map_err(ApiError::internal)? {
        let prepared = state.requests.prepare(&mut episode, has_premium, tvdb_id);
        let prepared = match prepared.await {
            Ok(prepared) => prepared,
            Err(Refused::Ambiguous(candidates)) => {
                return Ok(ask_for_series(&episode, &candidates))
            }
            Err(Refused::Unknown) => return Ok(ask_for_series(&episode, &[])),
            Err(Refused::Failed(reason)) => return Err(ApiError::internal(reason)),
        };
        lacks_match = prepared.lacks_match;
        if prepared.is_in_sonarr || !has_premium {
            let answer = json!({
                "added": !prepared.is_in_sonarr,
                "destination": "sonarr",
                "message": prepared.status,
                "episodeId": episode_id,
            });
            return Ok(Json(answer).into_response());
        }
    }

    let first = |languages: &Option<Vec<String>>| languages.as_ref()?.first().cloned();
    let (dub, sub) = (first(&episode.selected_dubs), first(&episode.selected_subs));
    let added = state.queue.add(episode);
    if added.is_new {
        let record = |track, language: Option<String>| {
            state
                .languages
                .record_pick(track, &language.unwrap_or_default());
        };
        record(Track::Audio, dub);
        record(Track::Sub, sub);
    }
    let message = match (added.is_saved, added.is_new) {
        (false, _) => {
            "Queued, but the queue file could not be saved. This download will be lost if \
             Cruncharr restarts before it finishes; check the queue path and disk space."
        }
        (true, true) if lacks_match => {
            "Added to queue, but Sonarr has no matching episode or special yet. You can choose \
             one in History."
        }
        (true, true) => "Added to queue",
        (true, false) => "Episode is already in the queue",
    };
    let answer = json!({
        "added": added.is_new,
        "destination": "cruncharr",
        "message": message,
        "persisted": added.is_saved,
        "episodeId": episode_id,
        "queueItemId": added.item.id,
        "state": added.item.progress.state,
    });
    Ok(Json(answer).into_response())
}

/// The user has to say which series is meant. Without candidates, none has a similar name.
fn ask_for_series(episode: &Episode, candidates: &[Candidate]) -> Response {
    let question = json!({
        "message": "Choose the matching Sonarr series before continuing.",
        "seriesId": episode.series_id,
        "seriesTitle": episode.series_title,
        "candidates": candidates,
    });
    (StatusCode::CONFLICT, Json(question)).into_response()
}

async fn clear(State(state): State<AppState>) -> StatusCode {
    state.queue.clear();
    StatusCode::NO_CONTENT
}

async fn clear_finished(State(state): State<AppState>) -> StatusCode {
    state.queue.clear_finished();
    StatusCode::NO_CONTENT
}

async fn replace(State(state): State<AppState>, Body(items): Body<Vec<Item>>) -> Json<Value> {
    let count = items.len();
    state.queue.replace(items);
    Json(json!({"message": "Queue replaced", "count": count}))
}

async fn pause_all(State(state): State<AppState>) -> Json<Value> {
    state.queue.pause_all(true);
    Json(json!({"message": "Queue paused globally"}))
}

async fn resume_all(State(state): State<AppState>) -> Json<Value> {
    state.queue.pause_all(false);
    Json(json!({"message": "Queue resumed globally"}))
}

async fn retry_failed(State(state): State<AppState>) -> Json<Value> {
    state.queue.retry_failed();
    Json(json!({"message": "Retrying failed downloads"}))
}

fn not_in_queue() -> ApiError {
    ApiError::not_found("Item not found in queue")
}

async fn remove(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    match state.queue.remove(&id) {
        true => Ok(StatusCode::NO_CONTENT),
        false => Err(not_in_queue()),
    }
}

fn done(was_found: bool, message: &str, id: String) -> Answer {
    match was_found {
        true => Ok(Json(json!({"message": message, "id": id}))),
        false => Err(not_in_queue()),
    }
}

async fn retry(State(state): State<AppState>, Path(id): Path<String>) -> Answer {
    done(state.queue.retry(&id), "Retrying item", id)
}

async fn pause(State(state): State<AppState>, Path(id): Path<String>) -> Answer {
    done(state.queue.pause(&id), "Paused item", id)
}

async fn resume(State(state): State<AppState>, Path(id): Path<String>) -> Answer {
    done(state.queue.resume(&id), "Resumed item", id)
}

async fn start(State(state): State<AppState>, Path(id): Path<String>) -> Answer {
    done(state.queue.start(&id), "Started item", id)
}

async fn put_first(State(state): State<AppState>, Path(id): Path<String>) -> Answer {
    done(state.queue.put_first(&id), "Item starts next", id)
}

/// Sends a finished file to the browser, for users who view the page on another computer.
async fn send_file(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiError> {
    let missing = "File not found - it may have been deleted, moved, or not finished.";
    let path = file_of(&state, &id)?.filter(|path| path.is_file());
    let path = path.ok_or_else(|| ApiError::not_found(missing))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name: String = url::form_urlencoded::byte_serialize(name.as_bytes()).collect();
    let name = name.replace('+', "%20");
    let disposition = format!("attachment; filename*=UTF-8''{name}");

    let sent = ServeFile::new(&path).try_call(request).await;
    let sent = sent.map_err(|error| ApiError::internal(error.to_string()))?;
    let kind = [
        (CONTENT_TYPE, "application/octet-stream".to_owned()),
        (CONTENT_DISPOSITION, disposition),
    ];
    Ok((kind, sent).into_response())
}

/// Deletes a finished file from the server, and its item from the queue.
async fn delete_file(State(state): State<AppState>, Path(id): Path<String>) -> Answer {
    let is_known = state.queue.view().items.iter().any(|item| item.id == id);
    if !is_known {
        return Err(not_in_queue());
    }
    if let Some(path) = file_of(&state, &id)?.filter(|path| path.is_file()) {
        std::fs::remove_file(&path)
            .map_err(|error| ApiError::internal(format!("The file was not deleted: {error}")))?;
        tracing::info!("Deleted {}", path.display());
    }
    state.queue.remove(&id);
    Ok(Json(json!({"deleted": true})))
}

/// Where the history says an episode of the queue was saved. Only files in the output folder
/// may be sent or deleted.
fn file_of(state: &AppState, id: &str) -> Result<Option<PathBuf>, ApiError> {
    let items = state.queue.view().items;
    let Some(item) = items.into_iter().find(|item| item.id == id) else {
        return Ok(None);
    };
    let downloads = state.history.downloads(0, usize::MAX);
    let downloads = downloads.map_err(ApiError::internal)?;
    let of = |is_match: fn(&str, &str) -> bool| {
        let mut newest_first = downloads.iter().rev();
        newest_first.find(|download| is_match(&download.episode_id, &item.episode.id))
    };
    let download = of(|saved, wanted| saved == wanted).or_else(|| of(is_older_id));
    let folder = &state.config.get().download.output_dir;
    Ok(download.and_then(|download| inside(folder, &download.output_path)))
}

/// Old entries have the language behind the id of the episode, such as `GJWU2W0NMJAJP`.
fn is_older_id(saved: &str, id: &str) -> bool {
    let language = saved.strip_prefix(id).unwrap_or_default();
    let is_match = |known: &str| known.replace('-', "").eq_ignore_ascii_case(language);
    languages::ALL.iter().any(|known| is_match(known.cr_locale))
}

fn inside(folder: &str, path: &str) -> Option<PathBuf> {
    let (folder, path) = (FilePath::new(folder), FilePath::new(path));
    let (folder, path) = (
        std::path::absolute(folder).ok()?,
        std::path::absolute(path).ok()?,
    );
    let goes_up = path.components().any(|part| part == Component::ParentDir);
    let is_inside = path.starts_with(folder) && !goes_up;
    is_inside.then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_added_episode_keeps_its_label_beside_its_number() {
        let wanted = json!({"episodeId": "GDECIMAL01", "episode": "24.9", "seasonNumber": 2});
        let wanted: Wanted = crate::json::from_value(wanted).unwrap();
        let episode = wanted.into_episode().ok().unwrap();
        assert_eq!(episode.episode.as_deref(), Some("24.9"));
        assert_eq!((episode.season_number, episode.episode_number), (2, 0));
        assert_eq!(episode.title, "Episode GDECIMAL01");
    }

    #[test]
    fn only_files_in_the_output_folder_are_touched() {
        assert!(inside("/downloads", "/downloads/Show/One.mkv").is_some());
        assert!(inside("/downloads", "/downloads/../config/token.json").is_none());
        assert!(inside("/downloads", "/downloads-old/One.mkv").is_none());
        assert!(inside("/downloads", "/config/token.json").is_none());
    }

    #[test]
    fn older_history_ids_are_recognized() {
        assert!(is_older_id("GJWU2W0NMJAJP", "GJWU2W0NM"));
        assert!(!is_older_id("GJWU2W0NM", "GJWU2W0NM"));
        assert!(!is_older_id("GJWU2W0NMX", "GJWU2W0NM"));
    }
}

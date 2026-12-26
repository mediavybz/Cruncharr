use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use super::{ApiError, AppState, Body};
use crate::encoding::{self, Preset};

pub fn read_routes() -> Router<AppState> {
    Router::new().route("/api/v1/encoding/preview", post(preview))
}

pub fn write_routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/encoding/presets", get(names).post(save))
        .route("/api/v1/encoding/presets/all", get(all))
        .route(
            "/api/v1/encoding/presets/{name}",
            get(show).merge(delete(remove)),
        )
}

async fn names(State(state): State<AppState>) -> Json<Vec<String>> {
    Json(
        state
            .presets
            .all()
            .into_iter()
            .map(|preset| preset.preset_name)
            .collect(),
    )
}

async fn all(State(state): State<AppState>) -> Json<Vec<Value>> {
    let presets = state.presets.all().into_iter().map(|preset| {
        let built_in = state.presets.is_built_in(&preset.preset_name);
        let mut shown = json!(preset);
        shown["builtIn"] = built_in.into();
        shown
    });
    Json(presets.collect())
}

async fn show(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Preset>, ApiError> {
    state
        .presets
        .get(&name)
        .map(Json)
        .ok_or_else(|| ApiError::not_found("Preset not found"))
}

/// The FFmpeg command a preset leads to, for the preset editor.
async fn preview(Body(preset): Body<Preset>) -> Result<Json<Value>, ApiError> {
    let arguments = encoding::build(&preset, "input.mkv", "output.mkv");
    Ok(Json(
        json!({"arguments": arguments.map_err(ApiError::bad_request)?}),
    ))
}

async fn save(
    State(state): State<AppState>,
    Body(preset): Body<Preset>,
) -> Result<Json<Value>, ApiError> {
    encoding::validate(&preset).map_err(ApiError::bad_request)?;
    if state.presets.is_built_in(&preset.preset_name) {
        return Err(ApiError::bad_request("Cannot overwrite a built-in preset"));
    }
    let name = preset.preset_name.clone();
    state.presets.save(preset).map_err(ApiError::internal)?;
    Ok(Json(json!({"message": "Preset saved", "presetName": name})))
}

async fn remove(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<StatusCode, ApiError> {
    if state.presets.is_built_in(&name) {
        return Err(ApiError::bad_request("Built-in presets cannot be deleted"));
    }
    if state.config.get().download.encoding_preset.as_deref() == Some(&name) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Choose another encoding preset in Settings before deleting this one.",
        ));
    }
    match state.presets.remove(&name) {
        Ok(true) => Ok(StatusCode::NO_CONTENT),
        Ok(false) => Err(ApiError::not_found("Custom preset not found")),
        Err(error) => Err(ApiError::internal(format!(
            "Failed to delete the preset: {error}"
        ))),
    }
}

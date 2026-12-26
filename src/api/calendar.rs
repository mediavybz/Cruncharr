//! The calendar of releases.

use std::time::Duration;

use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{Local, NaiveDate, NaiveTime};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::series::within;
use super::{ApiError, AppState};
use crate::calendar::{is_shown, Entry, Mark};

const BUDGET: Duration = Duration::from_secs(30);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/calendar", get(week))
        .route("/api/v1/calendar/custom", get(week))
        .route("/api/v1/calendar/upcoming", get(upcoming))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct WeekQuery {
    /// The last day to show.
    date: Option<String>,
    language: Option<String>,
    force_update: bool,
    dub_filter: Option<String>,
}

#[derive(Serialize)]
struct Marked<'a> {
    #[serde(flatten)]
    entry: &'a Entry,
    #[serde(flatten)]
    mark: Mark,
}

async fn week(
    State(state): State<AppState>,
    Query(query): Query<WeekQuery>,
) -> Result<Json<Value>, ApiError> {
    let last_day = match query.date.as_deref().filter(|date| !date.is_empty()) {
        None => Local::now().date_naive(),
        Some(date) => NaiveDate::parse_from_str(date, "%Y-%m-%d")
            .map_err(|_| ApiError::bad_request("Date must be in yyyy-MM-dd format"))?,
    };
    let language = query.language.as_deref().unwrap_or("en-us");
    let days = state.calendar.week(last_day, language, query.force_update);
    let days = within(BUDGET, days).await?;

    let marks = state.calendar.marks();
    state.calendar.refresh_history(&days, &marks);
    let settings = state.config.get().calendar.clone();
    let dub_filter = query.dub_filter.unwrap_or(settings.dub_filter);
    let shown = |entry: &&Entry| is_shown(entry, &dub_filter, settings.hide_dubs);
    let midnight = |date: NaiveDate| date.and_time(NaiveTime::MIN);
    let days_shown: Vec<_> = days
        .iter()
        .map(|day| {
            json!({
                "date": midnight(day.date),
                "dayName": day.date.format("%A").to_string(),
                "episodes": day
                    .entries
                    .iter()
                    .filter(shown)
                    .map(|entry| Marked { entry, mark: marks.of(entry) })
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(Json(
        json!({"startDate": days.first().map(|day| midnight(day.date)), "days": days_shown}),
    ))
}

async fn upcoming(State(state): State<AppState>) -> Json<Vec<Entry>> {
    Json(state.calendar.upcoming_today().await)
}

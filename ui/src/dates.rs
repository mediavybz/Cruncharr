//! Dates and times, written as is usual where the user lives.

use js_sys::{Date, Object, Reflect};
use wasm_bindgen::JsValue;

const DAY: f64 = 86_400_000.0;

/// Milliseconds since 1970, like every time here.
pub fn now() -> f64 {
    Date::now()
}

/// A moment as the server writes it. Without a time zone it is meant where the user lives.
pub fn moment(text: &str) -> Option<f64> {
    if text.is_empty() {
        return None;
    }
    Some(Date::new(&text.into()).get_time()).filter(|time| !time.is_nan())
}

#[derive(Clone, Copy)]
pub enum Form {
    /// "3:05 PM"
    Time,
    /// "3:05:12 PM"
    ExactTime,
    /// "Dec 24"
    Day,
    /// "Dec 24, 2026"
    Date,
    /// "Thu"
    Weekday,
    /// "12/24/2026"
    Short,
    /// "12/24/2026, 3:05:12 PM"
    Full,
}

pub fn written(time: f64, form: Form) -> String {
    let parts: &[(&str, &str)] = match form {
        Form::Time => &[("hour", "numeric"), ("minute", "2-digit")],
        Form::ExactTime => &[
            ("hour", "numeric"),
            ("minute", "2-digit"),
            ("second", "2-digit"),
        ],
        Form::Day => &[("month", "short"), ("day", "numeric")],
        Form::Date => &[("month", "short"), ("day", "numeric"), ("year", "numeric")],
        Form::Weekday => &[("weekday", "short")],
        Form::Short => &[
            ("month", "numeric"),
            ("day", "numeric"),
            ("year", "numeric"),
        ],
        Form::Full => &[],
    };
    let options = Object::new();
    for (name, value) in parts {
        let _ = Reflect::set(&options, &(*name).into(), &(*value).into());
    }
    date(time).to_locale_string("default", &options).into()
}

fn date(time: f64) -> Date {
    Date::new(&JsValue::from_f64(time))
}

/// The start of the day, where the user lives.
fn midnight(time: f64) -> f64 {
    let date = date(time);
    date.set_hours(0);
    date.set_minutes(0);
    date.set_seconds(0);
    date.set_milliseconds(0)
}

pub fn is_today(time: f64) -> bool {
    midnight(time) == midnight(now())
}

/// The year only matters once the month alone could mean another year.
pub fn day(time: f64) -> String {
    let is_far = (time - now()).abs() > 180.0 * DAY;
    written(time, if is_far { Form::Date } else { Form::Day })
}

/// "Today 3:30 AM", "Tomorrow 3:30 AM", "Wed 3:30 AM", or the date when it is further away.
pub fn air_time(text: &str) -> String {
    let Some(time) = moment(text) else {
        return String::new();
    };
    // Rounded, because a day has 23 or 25 hours when the clocks change.
    let days = ((midnight(time) - midnight(now())) / DAY).round() as i64;
    let day = match days {
        0 => "Today".to_owned(),
        1 => "Tomorrow".to_owned(),
        2..7 => written(time, Form::Weekday),
        _ => day(time),
    };
    format!("{day} {}", written(time, Form::Time))
}

/// "Starts Jan 4" or "Started Oct 3" for a day such as `2026-10-03`.
pub fn start(text: &str) -> String {
    let Some(time) = moment(&format!("{text}T00:00:00")).filter(|_| !text.is_empty()) else {
        return String::new();
    };
    let verb = if time > now() { "Starts" } else { "Started" };
    format!("{verb} {}", day(time))
}

/// Monday and Sunday of a week. 0 is this week, 1 the next one.
pub fn week(weeks_ahead: i32) -> (f64, f64) {
    let today = date(now());
    let monday = today.get_date() as i32 - (today.get_day() as i32 + 6) % 7 + weeks_ahead * 7;
    // A day before the first or after the last of a month is in the month beside it.
    let day = |ahead: i32| {
        let month = today.get_month() as i32;
        Date::new_with_year_month_day(today.get_full_year(), month, monday + ahead).get_time()
    };
    (day(0), day(6))
}

/// As `2026-12-27`.
pub fn iso_day(time: f64) -> String {
    let date = date(time);
    format!(
        "{}-{:02}-{:02}",
        date.get_full_year(),
        date.get_month() + 1,
        date.get_date()
    )
}

pub fn year() -> u32 {
    date(now()).get_full_year()
}

/// 0 for January.
pub fn month() -> u32 {
    date(now()).get_month()
}

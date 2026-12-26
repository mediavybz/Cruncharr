//! Keeps recent log entries in memory for the diagnostics API, and in a file when asked to.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::fs::File;
use std::io::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use serde::Serialize;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer};

const CAPACITY: usize = 2000;
const LEVELS: [&str; 6] = [
    "Trace",
    "Debug",
    "Information",
    "Warning",
    "Error",
    "Critical",
];

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub timestamp: DateTime<Utc>,
    pub level: &'static str,
    pub category: String,
    pub message: String,
}

#[derive(Default)]
pub struct LogFilter<'a> {
    /// The lowest level to return.
    pub level: Option<&'a str>,
    pub category: Option<&'a str>,
    pub contains: Option<&'a str>,
    pub limit: usize,
}

#[derive(Clone, Default)]
pub struct LogStore {
    entries: Arc<Mutex<VecDeque<LogEntry>>>,
    file: Arc<Mutex<Option<File>>>,
}

impl LogStore {
    fn add(&self, entry: LogEntry) {
        if let Some(file) = self.file.lock().unwrap().as_mut() {
            // Logging a failure to log would never end.
            let _ = writeln!(
                file,
                "[{}] {}: {} {}",
                entry.timestamp.format("%Y-%m-%d %H:%M:%S"),
                entry.level,
                entry.category,
                entry.message
            );
        }
        let mut entries = self.entries.lock().unwrap();
        if entries.len() == CAPACITY {
            entries.pop_front();
        }
        entries.push_back(entry);
    }

    /// Matching entries, newest first.
    pub fn query(&self, filter: &LogFilter) -> Vec<LogEntry> {
        let rank = |level: &str| LEVELS.iter().position(|known| *known == level);
        let lowest = filter.level.and_then(rank);
        let has = |text: &str, part: Option<&str>| {
            part.is_none_or(|part| text.to_lowercase().contains(&part.trim().to_lowercase()))
        };
        let limit = if filter.limit == 0 { 200 } else { filter.limit };
        let entries = self.entries.lock().unwrap();
        entries
            .iter()
            .rev()
            .filter(|entry| lowest.is_none_or(|lowest| rank(entry.level) >= Some(lowest)))
            .filter(|entry| has(&entry.category, filter.category))
            .filter(|entry| has(&entry.message, filter.contains))
            .take(limit)
            .cloned()
            .collect()
    }

    pub fn clear(&self) {
        self.entries.lock().unwrap().clear();
    }

    /// Starts or stops copying the log to `logfile.txt` in the settings folder.
    pub fn write_to_file(&self, enabled: bool, folder: &Path) {
        let mut file = self.file.lock().unwrap();
        if !enabled {
            *file = None;
        } else if file.is_none() {
            let path = folder.join("logfile.txt");
            match File::options().append(true).create(true).open(&path) {
                Ok(opened) => *file = Some(opened),
                Err(error) => eprintln!("Cannot write the log to {}: {error}", path.display()),
            }
        }
    }
}

impl<S: Subscriber> Layer<S> for LogStore {
    fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
        let level = match *event.metadata().level() {
            Level::ERROR => "Error",
            Level::WARN => "Warning",
            Level::INFO => "Information",
            Level::DEBUG => "Debug",
            Level::TRACE => "Trace",
        };
        let mut message = Message::default();
        event.record(&mut message);
        self.add(LogEntry {
            timestamp: Utc::now(),
            level,
            category: event.metadata().target().to_owned(),
            message: message.0,
        });
    }
}

/// An event's text, followed by its other fields.
#[derive(Default)]
struct Message(String);

impl Visit for Message {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}{}", self.0);
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::layer::SubscriberExt;

    #[test]
    fn entries_are_filtered_and_returned_newest_first() {
        let store = LogStore::default();
        tracing::subscriber::with_default(
            tracing_subscriber::registry().with(store.clone()),
            || {
                tracing::info!(target: "cruncharr::queue", "started");
                tracing::warn!(target: "cruncharr::download", code = 404, "Segment missing");
                tracing::error!(target: "cruncharr::download", "gave up");
            },
        );
        let messages = |filter: LogFilter| {
            store
                .query(&filter)
                .into_iter()
                .map(|entry| entry.message)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            messages(LogFilter::default()),
            ["gave up", "Segment missing code=404", "started"]
        );
        assert_eq!(
            messages(LogFilter {
                level: Some("Error"),
                ..Default::default()
            }),
            ["gave up"]
        );
        assert_eq!(
            messages(LogFilter {
                contains: Some("SEGMENT"),
                ..Default::default()
            })
            .len(),
            1
        );
        assert_eq!(
            messages(LogFilter {
                category: Some("download"),
                limit: 1,
                ..Default::default()
            }),
            ["gave up"]
        );
        store.clear();
        assert!(messages(LogFilter::default()).is_empty());
    }
}

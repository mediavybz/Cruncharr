//! A Sonarr that keeps what it is told.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::Utc;
use serde_json::{json, Value};

use super::{Answer, Seen};

#[derive(Clone)]
pub struct FakeSonarr(Arc<Mutex<State>>);

/// The one show it knows, which has three episodes with the ids 101 to 103.
pub struct State {
    pub library: Vec<Value>,
    pub found: Vec<Value>,
    pub commands: Vec<Value>,
    pub with_file: BTreeSet<i64>,
    pub unmonitored: BTreeSet<i64>,
    pub file_paths: Vec<String>,
    /// Episodes that can no longer be changed.
    pub removed: BTreeSet<i64>,
    pub is_down: bool,
    /// The next series or command is accepted, but the answer is an error.
    pub loses_answer: bool,
    pub rejects_import: bool,
    pub rejects_monitoring: bool,
    /// Every request that changes something, with its path and content.
    pub writes: Vec<(String, Value)>,
}

pub fn series() -> Value {
    json!({
        "id": 42,
        "tvdbId": 100,
        "title": "The Example",
        "path": "/library/The Example",
        "qualityProfileId": 9,
        "monitored": true,
        "tags": [7],
    })
}

impl State {
    pub fn written(&self, path: &str) -> Vec<&Value> {
        let writes = self.writes.iter().filter(|(written, _)| written == path);
        writes.map(|(_, body)| body).collect()
    }

    /// The episodes that were set to be monitored, or not to be.
    pub fn monitoring(&self, monitored: bool) -> Vec<&Value> {
        let writes = self.written("PUT episode/monitor").into_iter();
        writes
            .filter(|body| body["monitored"] == monitored)
            .map(|body| &body["episodeIds"])
            .collect()
    }

    fn episodes(&self) -> Value {
        let episode = |number: i64| {
            json!({
                "id": 100 + number,
                "seriesId": 42,
                "seasonNumber": 1,
                "episodeNumber": number,
                "absoluteEpisodeNumber": number,
                "title": format!("An Adventure with Character {number}"),
                "hasFile": self.with_file.contains(&(100 + number)),
                "monitored": !self.unmonitored.contains(&(100 + number)),
            })
        };
        (1..=3).map(episode).collect()
    }

    fn library(&self) -> Value {
        let mut library = self.library.clone();
        for series in &mut library {
            let files = self.with_file.len();
            series["statistics"] =
                json!({"totalEpisodeCount": 3, "episodeCount": 3, "episodeFileCount": files});
        }
        library.into()
    }

    fn accept(&mut self, answer: Value) -> Answer {
        match std::mem::take(&mut self.loses_answer) {
            true => Answer::new(500, ""),
            false => Answer::ok(answer.to_string()),
        }
    }
}

impl Default for FakeSonarr {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(State {
            library: Vec::new(),
            found: vec![json!({
                "tvdbId": 100,
                "title": "The Example",
                "year": 2020,
                "seasons": [{"seasonNumber": 1}],
            })],
            commands: Vec::new(),
            with_file: BTreeSet::new(),
            unmonitored: BTreeSet::new(),
            file_paths: Vec::new(),
            removed: BTreeSet::new(),
            is_down: false,
            loses_answer: false,
            rejects_import: false,
            rejects_monitoring: false,
            writes: Vec::new(),
        })))
    }
}

impl FakeSonarr {
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    pub fn answer(&self, request: &Seen) -> Answer {
        let mut state = self.state();
        let path = request.path.trim_start_matches("/api/v3/");
        let body: Value = serde_json::from_str(&request.body).unwrap_or_default();
        if request.method != "GET" {
            let written = format!("{} {path}", request.method);
            state.writes.push((written, body.clone()));
        } else if state.is_down {
            return Answer::new(503, "");
        }
        let answer = match (request.method.as_str(), path) {
            ("GET", "system/status") => json!({"version": "4.0"}),
            ("GET", "series") => state.library(),
            ("POST", "series") => {
                let mut added = body;
                added["id"] = json!(42);
                added["path"] = json!("/library/The Example");
                state.library.push(added.clone());
                return state.accept(added);
            }
            ("GET", "series/lookup") => state.found.clone().into(),
            (method, path) if path.starts_with("series/") => {
                let id: i64 = path.trim_start_matches("series/").parse().unwrap();
                let mut library = state.library.iter_mut();
                let series = library.find(|series| series["id"] == id).unwrap();
                if method == "PUT" {
                    *series = body;
                }
                series.clone()
            }
            ("GET", "qualityprofile") => json!([{"id": 9, "name": "Anime"}]),
            ("GET", "rootfolder") => json!([{"id": 1, "path": "/library"}]),
            ("GET", "episode") => state.episodes(),
            ("GET", "episodefile") => {
                let files = state.file_paths.iter();
                files.map(|path| json!({"path": path})).collect()
            }
            ("PUT", "episode/monitor") if state.rejects_monitoring => {
                return Answer::new(503, "");
            }
            ("PUT", "episode/monitor") => {
                let ids = body["episodeIds"].as_array().into_iter().flatten();
                let ids: BTreeSet<_> = ids.filter_map(Value::as_i64).collect();
                if !state.removed.is_disjoint(&ids) {
                    return Answer::missing();
                }
                if body["monitored"] == true {
                    state.unmonitored.retain(|id| !ids.contains(id));
                } else {
                    state.unmonitored.extend(ids);
                }
                json!([])
            }
            ("GET", "manualimport") => json!([{
                "path": request.query["folder"],
                "quality": {"quality": {"id": 5}, "revision": {"version": 1}},
                "languages": [{"id": 8, "name": "Japanese"}],
            }]),
            ("POST", "manualimport") => {
                let mut checked = body;
                checked[0]["rejections"] = match state.rejects_import {
                    true => json!([{"reason": "No audio tracks detected"}]),
                    false => json!([]),
                };
                checked
            }
            ("GET", "command") => state.commands.clone().into(),
            ("POST", "command") => {
                let command = json!({
                    "id": 200 + state.commands.len(),
                    "name": body["name"],
                    "status": "queued",
                    "queued": Utc::now(),
                    "body": body,
                });
                state.commands.push(command.clone());
                return state.accept(command);
            }
            ("GET", path) if path.starts_with("command/") => {
                let id = path.trim_start_matches("command/");
                let id: i64 = id.parse().unwrap();
                let is_wanted = |command: &&Value| command["id"] == id;
                match state.commands.iter().find(is_wanted) {
                    Some(command) => command.clone(),
                    None => return Answer::missing(),
                }
            }
            _ => panic!("Unexpected request to Sonarr: {} {path}", request.method),
        };
        Answer::ok(answer.to_string())
    }
}

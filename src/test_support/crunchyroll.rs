//! A Crunchyroll with the shows of a test, for visitors and for the user of [`StandIn::sign_in`].
//!
//! [`StandIn::sign_in`]: super::StandIn::sign_in

use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::{json, Value};

use super::{Answer, Seen};

#[derive(Clone, Default)]
pub struct FakeCrunchyroll(Arc<Mutex<Shows>>);

#[derive(Default)]
pub struct Shows {
    pub list: Vec<Show>,
    /// Requests for a path that ends like this fail.
    pub broken: Vec<String>,
    pub has_premium: bool,
    /// What was added lately, as Crunchyroll answers.
    pub releases: Vec<Value>,
}

pub struct Show {
    pub id: String,
    pub title: String,
    pub seasons: Vec<Season>,
}

pub struct Season {
    pub id: String,
    pub title: String,
    pub number: i32,
    /// Where it belongs in the show, whatever its number.
    pub place: i32,
    /// As Crunchyroll answers, without what the show and the season tell already.
    pub episodes: Vec<Value>,
}

impl Show {
    pub fn new(id: &str, title: &str, seasons: Vec<Season>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            seasons,
        }
    }

    fn episodes(&self) -> impl Iterator<Item = Value> + '_ {
        self.seasons
            .iter()
            .flat_map(|season| self.episodes_of(season))
    }

    fn episodes_of(&self, season: &Season) -> Vec<Value> {
        let complete = |episode: &Value| {
            let mut episode = episode.clone();
            episode["series_id"] = json!(self.id);
            episode["series_title"] = json!(self.title);
            episode["season_id"] = json!(season.id);
            episode["season_title"] = json!(season.title);
            episode["season_number"] = json!(season.number);
            episode
        };
        season.episodes.iter().map(complete).collect()
    }
}

/// A season whose episodes are numbered from 1.
pub fn season(id: &str, number: i32, episodes: &[(&str, &str)]) -> Season {
    let episodes = episodes.iter().zip(1..).map(|((id, title), number)| {
        json!({"id": id, "title": title, "episode_number": number, "episode": number.to_string(),
               "audio_locale": "ja-JP"})
    });
    Season {
        id: id.into(),
        title: format!("Season {number}"),
        number,
        place: number,
        episodes: episodes.collect(),
    }
}

impl FakeCrunchyroll {
    pub fn new(shows: Vec<Show>) -> Self {
        let fake = Self::default();
        fake.shows().list = shows;
        fake
    }

    pub fn shows(&self) -> MutexGuard<'_, Shows> {
        self.0.lock().unwrap()
    }

    pub fn answer(&self, request: &Seen) -> Answer {
        let shows = self.shows();
        if shows.broken.iter().any(|path| request.path.ends_with(path)) {
            return Answer::new(500, "");
        }
        let path = request.path.trim_start_matches("/content/v2/");
        let found: Vec<Value> = match path.split('/').collect::<Vec<_>>()[..] {
            ["", "auth", "v1", "token"] => {
                return Answer::ok(r#"{"access_token":"visitor","expires_in":300}"#)
            }
            ["", "accounts", "v1", "me", "multiprofile"] => {
                let profile =
                    json!({"username": "viewer", "profile_id": "p1", "is_selected": true});
                return Answer::ok(json!({"profiles": [profile]}).to_string());
            }
            ["", "subs", "v3", "subscriptions", _] => {
                let products: &[Value] = if shows.has_premium {
                    &[json!({"tier": "fan"})]
                } else {
                    &[]
                };
                return Answer::ok(json!({"subscription_products": products}).to_string());
            }
            ["cms", "series", id] => {
                let show = shows.list.iter().filter(|show| show.id == id);
                show.map(entry).collect()
            }
            ["cms", "series", id, "seasons"] => {
                let show = shows.list.iter().filter(|show| show.id == id);
                let seasons = show.flat_map(|show| &show.seasons);
                seasons
                    .map(|s| {
                        json!({"id": s.id, "title": s.title, "season_number": s.number,
                               "season_sequence_number": s.place})
                    })
                    .collect()
            }
            ["cms", "seasons", id, "episodes"] => {
                let seasons = shows
                    .list
                    .iter()
                    .flat_map(|show| show.seasons.iter().map(move |season| (show, season)));
                let season = seasons.filter(|(_, season)| season.id == id);
                season
                    .flat_map(|(show, season)| show.episodes_of(season))
                    .collect()
            }
            ["cms", "episodes", id] => {
                let episodes = shows.list.iter().flat_map(Show::episodes);
                episodes.filter(|episode| episode["id"] == id).collect()
            }
            ["discover", "browse"] if request.query["type"] == "series" => {
                shows.list.iter().map(entry).collect()
            }
            ["discover", "browse"] if request.query["start"] == "0" => shows.releases.clone(),
            _ => Vec::new(),
        };
        if found.is_empty() && path.starts_with("cms/") {
            return Answer::missing();
        }
        Answer::ok(json!({"total": found.len(), "data": found}).to_string())
    }
}

fn entry(show: &Show) -> Value {
    json!({
        "id": show.id,
        "title": show.title,
        "description": format!("About {}", show.title),
        "images": {"poster_tall": [[{"width": 480, "source": format!("{}.jpg", show.id)}]]},
        "series_metadata": {"episode_count": show.episodes().count()},
    })
}

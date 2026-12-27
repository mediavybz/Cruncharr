//! The episodes of the show that is open, and what is chosen of them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Deref;
use std::rc::Rc;

use serde::Deserialize;
use serde_json::Value;

use crate::languages;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Listed {
    /// Names the episode in this list, and in the request that adds it.
    #[serde(rename = "e")]
    pub key: String,
    #[serde(rename = "id")]
    pub season_id: String,
    pub name: String,
    pub season: String,
    pub season_title: String,
    pub series_title: String,
    pub episode_num: String,
    #[serde(rename = "img")]
    pub picture: String,
    pub description: String,
    pub time: String,
    pub edition: Option<Edition>,
}

/// How this version of a season differs from others, such as "Uncensored".
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Edition {
    pub label: String,
    pub explanation: String,
    source_url: Option<String>,
}

impl Edition {
    pub fn is_unknown(&self) -> bool {
        self.label == "Edition unknown"
    }

    pub fn source(&self) -> Option<&str> {
        let address = self.source_url.as_deref()?;
        let is_page = address.starts_with("https://") || address.starts_with("http://");
        is_page.then_some(address)
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Listing {
    pub list: Vec<Listed>,
    /// What Crunchyroll knows about each episode. The server wants it back.
    pub data: HashMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Dub {
    pub code: String,
    pub name: String,
}

#[derive(Debug)]
pub struct Content {
    pub listed: Listed,
    pub dubs: Vec<Dub>,
    data: Value,
}

/// An episode that many parts of the page share. It never changes, so the same one is equal.
#[derive(Debug, Clone)]
pub struct Episode(Rc<Content>);

impl PartialEq for Episode {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Deref for Episode {
    type Target = Content;

    fn deref(&self) -> &Content {
        &self.0
    }
}

impl Episode {
    fn new(listed: Listed, data: Value) -> Self {
        let dubs = dubs(&data);
        Self(Rc::new(Content { listed, dubs, data }))
    }

    /// Whether the id belongs to the episode in any of its languages.
    fn has_id(&self, id: &str) -> bool {
        let is_id = |value: &Value| {
            value
                .as_str()
                .is_some_and(|known| known.eq_ignore_ascii_case(id))
        };
        variants(&self.data).any(|variant| {
            let item = &variant["item"];
            let mut versions = item["versions"].as_array().into_iter().flatten();
            is_id(&item["id"])
                || versions.any(|version| is_id(&version["guid"]) || is_id(&version["media_guid"]))
        })
    }

    /// The preferred language, or the first one if the episode does not have it and any will do.
    fn default_dubs(&self, preferred: &Preferred) -> BTreeSet<String> {
        let codes = || self.dubs.iter().map(|dub| &dub.code);
        let first = codes().next().filter(|_| !preferred.is_required);
        languages::find(codes(), &preferred.code)
            .or(first)
            .cloned()
            .into_iter()
            .collect()
    }
}

fn variants(data: &Value) -> impl Iterator<Item = &Value> {
    data["variants"].as_array().into_iter().flatten()
}

fn dubs(data: &Value) -> Vec<Dub> {
    let mut dubs: Vec<Dub> = Vec::new();
    for variant in variants(data) {
        let (language, item) = (&variant["lang"], &variant["item"]);
        let text = |value: &Value| {
            value
                .as_str()
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        let Some(code) = text(&language["crLocale"]).or(text(&item["audio_locale"])) else {
            continue;
        };
        if dubs.iter().any(|dub| dub.code == code) {
            continue;
        }
        // Crunchyroll sends "und" when it has not set the language of an episode.
        let name = text(&language["name"]).unwrap_or_else(|| code.clone());
        let name = if name == "und" {
            "Unknown".into()
        } else {
            name
        };
        dubs.push(Dub { code, name });
    }
    dubs
}

/// The language that is chosen to begin with.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Preferred {
    pub code: String,
    /// Where it comes from, for the note about it.
    pub source: &'static str,
    /// The user opened an episode in this language, so no other one takes its place.
    pub is_required: bool,
}

pub struct Season<'a> {
    pub id: &'a str,
    pub name: String,
}

/// Episodes with the same languages, for one request.
#[derive(Debug, PartialEq)]
pub struct Group {
    pub dubs: Vec<String>,
    pub episodes: BTreeMap<String, Value>,
}

/// An open show.
#[derive(Debug, Clone, Default)]
pub struct Show {
    pub id: String,
    pub preferred: Preferred,
    episodes: Vec<Episode>,
    /// The season that is shown. The buttons only act on it.
    pub season: String,
    chosen: HashSet<String>,
    dubs: HashMap<String, BTreeSet<String>>,
    /// The episode the user asked for.
    pub wanted: Option<String>,
}

impl Show {
    pub fn new(id: String, listing: Listing, preferred: Preferred) -> Self {
        let Listing { list, mut data } = listing;
        let with_data = |listed: Listed| {
            let data = data.remove(&listed.key).unwrap_or_default();
            Episode::new(listed, data)
        };
        let episodes: Vec<_> = list.into_iter().map(with_data).collect();
        let season = episodes.iter().map(|episode| &episode.listed.season_id);
        let mut show = Self {
            id,
            season: season
                .into_iter()
                .find(|id| !id.is_empty())
                .cloned()
                .unwrap_or_default(),
            preferred,
            episodes,
            ..Self::default()
        };
        for episode in &show.episodes {
            let dubs = episode.default_dubs(&show.preferred);
            if !dubs.is_empty() {
                show.dubs.insert(episode.listed.key.clone(), dubs);
            }
        }
        show
    }

    pub fn is_empty(&self) -> bool {
        self.episodes.is_empty()
    }

    /// Chooses the episode with this id. Says why if that does not work.
    pub fn choose(&mut self, id: &str) -> Result<(), String> {
        let Some(episode) = self
            .episodes
            .iter()
            .find(|episode| episode.has_id(id))
            .cloned()
        else {
            return Err("Opened the series, but it does not list that episode".into());
        };
        let key = &episode.listed.key;
        self.season.clone_from(&episode.listed.season_id);
        self.wanted = Some(key.clone());
        if self.preferred.is_required && !self.dubs.contains_key(key) {
            let name = languages::name(&self.preferred.code);
            return Err(format!("{name} audio is not available for this episode"));
        }
        self.chosen.insert(key.clone());
        Ok(())
    }

    pub fn seasons(&self) -> Vec<Season<'_>> {
        let mut seasons: Vec<Season> = Vec::new();
        for listed in self.episodes.iter().map(|episode| &episode.listed) {
            let id = listed.season_id.as_str();
            if id.is_empty() || seasons.iter().any(|season| season.id == id) {
                continue;
            }
            let title = if listed.season_title.is_empty() {
                "Untitled season"
            } else {
                &listed.season_title
            };
            let edition = listed
                .edition
                .as_ref()
                .map(|edition| format!(" — {}", edition.label));
            let name = format!(
                "Season {} · {title}{}",
                listed.season,
                edition.unwrap_or_default()
            );
            seasons.push(Season { id, name });
        }
        seasons
    }

    /// The episodes of the season that is shown.
    pub fn visible(&self) -> impl Iterator<Item = &Episode> {
        let is_shown =
            |episode: &&Episode| self.season.is_empty() || episode.listed.season_id == self.season;
        self.episodes.iter().filter(is_shown)
    }

    pub fn edition(&self) -> Option<&Edition> {
        self.visible().next()?.listed.edition.as_ref()
    }

    pub fn show_season(&mut self, id: String) {
        self.season = id;
        self.chosen.clear();
    }

    pub fn is_chosen(&self, key: &str) -> bool {
        self.chosen.contains(key)
    }

    pub fn has_choice(&self) -> bool {
        !self.chosen.is_empty()
    }

    pub fn dubs_of(&self, key: &str) -> BTreeSet<String> {
        self.dubs.get(key).cloned().unwrap_or_default()
    }

    /// Whether all shown episodes are chosen.
    pub fn is_all_chosen(&self) -> bool {
        self.visible().next().is_some()
            && self
                .visible()
                .all(|episode| self.is_chosen(&episode.listed.key))
    }

    /// Chooses an episode with its languages. `false` if it does not have the required one.
    fn add(&mut self, episode: &Episode) -> bool {
        let key = &episode.listed.key;
        if !self.dubs.contains_key(key) {
            let dubs = episode.default_dubs(&self.preferred);
            if dubs.is_empty() && self.preferred.is_required {
                return false;
            }
            if !dubs.is_empty() {
                self.dubs.insert(key.clone(), dubs);
            }
        }
        self.chosen.insert(key.clone());
        true
    }

    /// `false` if the episode does not have the required language.
    pub fn toggle(&mut self, episode: &Episode) -> bool {
        self.chosen.remove(&episode.listed.key) || self.add(episode)
    }

    /// Returns how many episodes do not have the required language.
    pub fn choose_all(&mut self) -> usize {
        let episodes: Vec<_> = self.visible().cloned().collect();
        episodes.iter().filter(|episode| !self.add(episode)).count()
    }

    pub fn choose_none(&mut self) {
        self.chosen.clear();
        self.dubs.clear();
    }

    /// An episode is chosen as long as it has a language.
    fn set_dub(&mut self, key: &str, code: &str, is_on: bool) {
        let dubs = self.dubs.entry(key.to_owned()).or_default();
        if is_on {
            dubs.insert(code.to_owned());
            self.chosen.insert(key.to_owned());
            return;
        }
        dubs.remove(code);
        if dubs.is_empty() {
            self.dubs.remove(key);
            self.chosen.remove(key);
        }
    }

    pub fn toggle_dub(&mut self, key: &str, code: &str) {
        let is_on = self.dubs.get(key).is_some_and(|dubs| dubs.contains(code));
        self.set_dub(key, code, !is_on);
    }

    /// The languages of the shown episodes, and whether each is on wherever there is one.
    pub fn shared_dubs(&self) -> Vec<(Dub, bool)> {
        let mut found: Vec<(Dub, bool)> = Vec::new();
        for episode in self.visible() {
            let chosen = self.dubs.get(&episode.listed.key);
            for dub in &episode.dubs {
                let is_on = chosen.is_some_and(|chosen| chosen.contains(&dub.code));
                match found.iter_mut().find(|(known, _)| known.code == dub.code) {
                    Some((_, is_everywhere)) => *is_everywhere &= is_on,
                    None => found.push((dub.clone(), is_on)),
                }
            }
        }
        found
    }

    /// Switches a language for every shown episode that has it.
    pub fn set_dub_everywhere(&mut self, code: &str, is_on: bool) {
        let has_it = |episode: &&Episode| episode.dubs.iter().any(|dub| dub.code == code);
        let keys: Vec<_> = self
            .visible()
            .filter(has_it)
            .map(|episode| episode.listed.key.clone())
            .collect();
        for key in keys {
            self.set_dub(&key, code, is_on);
        }
    }

    /// What is chosen. The server applies one list of languages to all episodes of a request.
    pub fn groups(&self) -> Vec<Group> {
        let mut groups: Vec<Group> = Vec::new();
        let chosen = self
            .episodes
            .iter()
            .filter(|episode| self.is_chosen(&episode.listed.key));
        for episode in chosen.filter(|episode| !episode.data.is_null()) {
            let key = &episode.listed.key;
            let mut dubs: Vec<_> = self.dubs_of(key).into_iter().collect();
            if dubs.is_empty() {
                dubs.push("ja-JP".into());
            }
            let known = groups.iter().position(|group| group.dubs == dubs);
            let place = known.unwrap_or_else(|| {
                groups.push(Group {
                    dubs,
                    episodes: BTreeMap::new(),
                });
                groups.len() - 1
            });
            groups[place]
                .episodes
                .insert(key.clone(), episode.data.clone());
        }
        groups
    }

    /// The place of an episode in the list.
    pub fn place(&self, key: &str) -> usize {
        let place = self
            .episodes
            .iter()
            .position(|episode| episode.listed.key == key);
        place.unwrap_or(usize::MAX)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn listing() -> Listing {
        let variant = |id: &str, code: &str, name: &str| {
            json!({
                "item": {"id": id, "versions": [{"guid": format!("{id}{code}")}]},
                "lang": {"crLocale": code, "name": name},
            })
        };
        let listed = |key: &str, season: &str| json!({"e": key, "id": season, "season": "1"});
        serde_json::from_value(json!({
            "list": [listed("E1", "S1"), listed("E2", "S1"), listed("E1b", "S2")],
            "data": {
                "E1": {"variants": [variant("G1", "ja-JP", "Japanese"), variant("G1", "en-US", "English")]},
                "E2": {"variants": [variant("G2", "ja-JP", "und")]},
                "E1b": {"variants": [variant("G3", "en-US", "English")]},
            },
        }))
        .unwrap()
    }

    fn show(code: &str, is_required: bool) -> Show {
        let preferred = Preferred {
            code: code.into(),
            is_required,
            ..Preferred::default()
        };
        Show::new("SHOW".into(), listing(), preferred)
    }

    fn codes(show: &Show, key: &str) -> Vec<String> {
        show.dubs_of(key).into_iter().collect()
    }

    #[test]
    fn episodes_begin_with_the_preferred_language_or_the_first_one() {
        let show = show("EN-us", false);
        assert_eq!(codes(&show, "E1"), ["en-US"]);
        assert_eq!(codes(&show, "E2"), ["ja-JP"]);
        assert!(!show.has_choice());
    }

    #[test]
    fn a_required_language_is_not_replaced_by_another() {
        let mut show = show("en-US", true);
        assert_eq!(
            show.choose_all(),
            1,
            "the second episode has no English dub"
        );
        assert!(show.is_chosen("E1") && !show.is_chosen("E2"));
        assert!(show
            .choose("G2ja-JP")
            .unwrap_err()
            .starts_with("English audio"));
    }

    #[test]
    fn an_episode_is_found_by_the_id_of_any_of_its_dubs() {
        let mut show = show("en-US", true);
        show.choose("g3EN-us").unwrap();
        assert_eq!(show.season, "S2");
        assert!(show.is_chosen("E1b"));
        assert!(show.choose("GX").is_err());
    }

    #[test]
    fn choosing_all_leaves_other_seasons_alone() {
        let mut show = show("ja-JP", false);
        assert_eq!(show.choose_all(), 0);
        assert!(show.is_all_chosen());
        assert!(!show.is_chosen("E1b"));
        show.show_season("S2".into());
        assert!(!show.has_choice());
    }

    #[test]
    fn an_episode_without_a_language_is_not_chosen() {
        let mut show = show("ja-JP", false);
        show.toggle_dub("E2", "ja-JP");
        assert!(codes(&show, "E2").is_empty() && !show.is_chosen("E2"));
        show.toggle_dub("E2", "ja-JP");
        assert!(show.is_chosen("E2"));
    }

    #[test]
    fn a_language_is_switched_where_there_is_one() {
        let mut show = show("ja-JP", false);
        let state = |show: &Show| {
            show.shared_dubs()
                .into_iter()
                .map(|(dub, is_on)| (dub.name, is_on))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            state(&show),
            [("Japanese".to_owned(), true), ("English".to_owned(), false)]
        );
        show.set_dub_everywhere("en-US", true);
        assert_eq!(codes(&show, "E1"), ["en-US", "ja-JP"]);
        assert_eq!(codes(&show, "E2"), ["ja-JP"]);
        assert!(!show.is_chosen("E2"));
        show.set_dub_everywhere("ja-JP", false);
        assert_eq!(codes(&show, "E1"), ["en-US"]);
    }

    #[test]
    fn episodes_with_the_same_languages_share_a_request() {
        let mut show = show("ja-JP", false);
        show.choose_all();
        assert_eq!(show.groups().len(), 1);
        show.toggle_dub("E1", "en-US");
        let groups = show.groups();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].dubs, ["en-US", "ja-JP"]);
        assert_eq!(groups[1].episodes.keys().collect::<Vec<_>>(), ["E2"]);
    }

    #[test]
    fn only_web_pages_are_linked_as_a_source() {
        let source = |address: &str| {
            let edition = Edition {
                source_url: Some(address.into()),
                ..Edition::default()
            };
            edition.source().is_some()
        };
        assert!(source("https://example.com/a"));
        assert!(!source("javascript:alert(1)"));
    }
}

//! The shows in the History, and which of their episodes there is a file for.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::format;
use crate::library::Badge;
use crate::settings::Settings;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Show {
    #[serde(rename = "seriesId")]
    pub id: String,
    #[serde(rename = "seriesTitle")]
    pub title: String,
    #[serde(rename = "seriesDescription")]
    pub description: String,
    #[serde(rename = "thumbnailImageUrl")]
    pub picture: String,
    pub has_new_episodes: bool,
    total_episodes: usize,
    pub seasons: Vec<Season>,
    #[serde(rename = "settingsOverride")]
    pub overrides: Overrides,
    pub sonarr_series_id: String,
    /// The user chose the series in Sonarr, or that there is none.
    pub sonarr_match_chosen: bool,
    /// The name of the series in Sonarr.
    pub sonarr_slug_title: String,
    pub sonarr_next_air_date: String,
    /// Sonarr did not answer, so nobody knows which files it has.
    pub sonarr_status_unavailable: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Season {
    #[serde(rename = "seasonId")]
    pub id: String,
    #[serde(rename = "seasonTitle")]
    title: String,
    #[serde(rename = "seasonNum")]
    pub number: String,
    #[serde(rename = "settingsOverride")]
    pub overrides: Overrides,
    pub episodes: Vec<Episode>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Episode {
    #[serde(rename = "episodeId")]
    pub id: String,
    #[serde(rename = "episodeTitle")]
    title: String,
    #[serde(rename = "episode")]
    pub number: String,
    pub special_episode: bool,
    #[serde(rename = "thumbnailImageUrl")]
    pub picture: String,
    /// A download was completed once. The file may be gone since.
    was_downloaded: bool,
    has_local_artifact: bool,
    /// There is a file of Cruncharr or Sonarr.
    has_completed_artifact: bool,
    #[serde(rename = "isEpisodeAvailableOnStreamingService")]
    is_available: Option<bool>,
    pub sonarr_episode_id: String,
    /// The user chose the episode in Sonarr, or that there is none.
    pub sonarr_match_chosen: bool,
    sonarr_has_file: bool,
    sonarr_is_monitored: bool,
    /// Such as `S01E05`.
    sonarr_season_episode_text: String,
    #[serde(rename = "downloadedDubLang")]
    downloaded_dubs: Vec<String>,
    #[serde(rename = "downloadedSoftSubs")]
    downloaded_subs: Vec<String>,
    #[serde(rename = "availableDubLang")]
    available_dubs: Vec<String>,
    #[serde(rename = "availableSoftSubs")]
    available_subs: Vec<String>,
}

/// Settings of a show or season. Empty ones leave the choice to the level above.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Overrides {
    pub video_quality: String,
    #[serde(rename = "dubLanguages")]
    pub dubs: Vec<String>,
    #[serde(rename = "softSubs")]
    pub subs: Vec<String>,
}

/// What the settings say about counting files.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rules {
    counts_sonarr: bool,
    checks_languages: bool,
    dubs: Vec<String>,
    subs: Vec<String>,
}

impl Rules {
    pub fn new(settings: &Settings) -> Self {
        Self {
            counts_sonarr: !settings.is_off("history.countSonarr"),
            checks_languages: !settings.is_off("history.checkPartialDownloads"),
            dubs: settings.list("download.dubLanguages"),
            subs: settings.list("download.softSubs"),
        }
    }
}

/// The History marks a dub with an audio description as `en-US*`. It is the same dub.
pub fn plain_dubs(dubs: &[String]) -> Vec<String> {
    let mut plain: Vec<String> = Vec::new();
    for dub in dubs.iter().map(|dub| dub.strip_suffix('*').unwrap_or(dub)) {
        if plain.iter().all(|known| known != dub) {
            plain.push(dub.to_owned());
        }
    }
    plain
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    Missing,
    /// There is a file, but without all languages.
    Partial,
    Complete,
}

impl Episode {
    pub fn name(&self) -> &str {
        if self.title.is_empty() {
            "Unknown Episode"
        } else {
            &self.title
        }
    }

    /// The number, with the one in Sonarr for specials.
    pub fn label(&self) -> String {
        let number = if self.number.is_empty() {
            "?"
        } else {
            &self.number
        };
        if self.special_episode && !self.sonarr_episode_id.is_empty() {
            return format!("{} · CR {number}", self.sonarr_season_episode_text);
        }
        number.to_owned()
    }

    pub fn downloaded_dubs(&self) -> Vec<String> {
        plain_dubs(&self.downloaded_dubs)
    }

    fn is_there(&self, rules: &Rules) -> bool {
        self.has_local_artifact || (rules.counts_sonarr && self.sonarr_has_file)
    }

    /// Whether the episode has no file, and Crunchyroll still offers it.
    pub fn is_missing(&self) -> bool {
        !self.has_completed_artifact && self.is_available != Some(false) && !self.id.is_empty()
    }

    pub fn has_file(&self) -> bool {
        self.has_completed_artifact
    }

    /// Whether the languages in the file are known. Those of a file that only Sonarr has are not.
    fn knows_languages(&self) -> bool {
        self.was_downloaded && !(self.downloaded_dubs.is_empty() && self.downloaded_subs.is_empty())
    }

    /// The dubs and the subtitles that were asked for and are offered, but not in the file.
    fn missing_languages(&self, rules: &Rules) -> [Vec<String>; 2] {
        if !self.knows_languages() {
            return Default::default();
        }
        let missing = |wanted: &[String], offered: &[String], there: &[String]| -> Vec<String> {
            let is_missing = |code: &&String| offered.contains(code) && !there.contains(code);
            wanted.iter().filter(is_missing).cloned().collect()
        };
        let offered_dubs = plain_dubs(&self.available_dubs);
        [
            missing(&rules.dubs, &offered_dubs, &self.downloaded_dubs()),
            missing(&rules.subs, &self.available_subs, &self.downloaded_subs),
        ]
    }

    pub fn state(&self, rules: &Rules) -> State {
        if !self.is_there(rules) {
            return State::Missing;
        }
        let lacks_languages = || !self.missing_languages(rules).concat().is_empty();
        if rules.checks_languages && lacks_languages() {
            State::Partial
        } else {
            State::Complete
        }
    }

    /// The state in words, one line for each part.
    pub fn details(&self, rules: &Rules, is_sonarr_down: bool) -> Vec<String> {
        let one = |text: &str| vec![text.to_owned()];
        if is_sonarr_down && !self.has_local_artifact {
            return one("Sonarr file status is temporarily unavailable");
        }
        if !self.has_completed_artifact && self.was_downloaded {
            return one(
                "Previously downloaded, but the completed file is missing — available to \
                 re-download",
            );
        }
        if !self.has_completed_artifact {
            return one("Not downloaded");
        }
        let [missing_dubs, missing_subs] = self.missing_languages(rules);
        let parts = [
            ("Downloaded dubs", self.downloaded_dubs()),
            ("Downloaded subs", self.downloaded_subs.clone()),
            ("Available subs", self.available_subs.clone()),
            ("Dubs available but missing", missing_dubs),
            ("Subs available but missing", missing_subs),
        ];
        let given = parts.iter().filter(|(_, languages)| !languages.is_empty());
        let lines: Vec<_> = given
            .map(|(name, languages)| format!("{name}: {}", languages.join(", ")))
            .collect();
        match lines.is_empty() {
            false => lines,
            true if self.sonarr_has_file => one("File present in Sonarr (re-download suppressed)"),
            true => one("Not downloaded"),
        }
    }

    /// Whether Sonarr may have the episode, but nobody knows which one it is.
    pub fn is_unmatched(&self) -> bool {
        self.sonarr_episode_id.is_empty() && !self.sonarr_match_chosen
    }

    /// What the button that changes the match says.
    pub fn sonarr_match(&self) -> String {
        match self {
            _ if self.is_unmatched() => "No match in Sonarr. Choose one".to_owned(),
            _ if self.sonarr_episode_id.is_empty() => "Left out of Sonarr. Change".to_owned(),
            _ => format!("Sonarr: {}. Change", self.sonarr_season_episode_text),
        }
    }

    pub fn sonarr_badge(&self, is_sonarr_down: bool) -> Option<Badge> {
        if self.sonarr_episode_id.is_empty() {
            return None;
        }
        let state = match self {
            _ if is_sonarr_down => "Sonarr status unavailable",
            Self {
                sonarr_has_file: true,
                ..
            } => "File in Sonarr",
            Self {
                sonarr_is_monitored: true,
                ..
            } => "Monitored in Sonarr, no file yet",
            _ => "In Sonarr, not monitored",
        };
        let detail = match self.sonarr_season_episode_text.as_str() {
            number if !is_sonarr_down && !number.is_empty() => format!("{state} ({number})"),
            _ => state.to_owned(),
        };
        let has_files = self.sonarr_has_file && !is_sonarr_down;
        Some(Badge {
            text: "Sonarr",
            detail,
            has_files,
        })
    }
}

impl Season {
    pub fn name(&self) -> String {
        if !self.title.is_empty() {
            return self.title.clone();
        }
        format!(
            "Season {}",
            if self.number.is_empty() {
                "1"
            } else {
                &self.number
            }
        )
    }

    /// Such as "3 of 12 episodes · 1 of 2 specials". A season of specials has no episodes to name.
    pub fn progress(&self, rules: &Rules) -> String {
        let part = |is_special: bool, noun: &str| {
            let episodes = self
                .episodes
                .iter()
                .filter(|one| one.special_episode == is_special);
            let (mut there, mut all) = (0, 0);
            for episode in episodes {
                all += 1;
                there += usize::from(episode.is_there(rules));
            }
            (all, format!("{there} of {}", format::count(all, noun)))
        };
        match (part(false, "episode"), part(true, "special")) {
            ((_, episodes), (0, _)) => episodes,
            ((0, _), (_, specials)) => specials,
            ((_, episodes), (_, specials)) => format!("{episodes} · {specials}"),
        }
    }
}

impl Show {
    pub fn name(&self) -> &str {
        if self.title.is_empty() {
            "Unknown"
        } else {
            &self.title
        }
    }

    fn episodes(&self) -> impl Iterator<Item = &Episode> {
        self.seasons.iter().flat_map(|season| &season.episodes)
    }

    pub fn is_in_sonarr(&self) -> bool {
        !self.sonarr_series_id.is_empty()
    }

    /// Whether some episode has no match in Sonarr that the user did not leave out.
    pub fn has_unmatched_episodes(&self) -> bool {
        self.is_in_sonarr() && self.episodes().any(Episode::is_unmatched)
    }

    /// Whether Sonarr waits for an episode that could be downloaded.
    pub fn is_awaited_by_sonarr(&self) -> bool {
        let is_awaited = |one: &Episode| one.sonarr_is_monitored && one.is_missing();
        self.episodes().any(is_awaited)
    }

    /// How many episodes there is a file for.
    pub fn there(&self, rules: &Rules) -> usize {
        self.episodes()
            .filter(|episode| episode.is_there(rules))
            .count()
    }

    pub fn total(&self) -> usize {
        let listed = self.episodes().count();
        if listed == 0 {
            self.total_episodes
        } else {
            listed
        }
    }

    fn sonarr_files(&self) -> usize {
        self.episodes()
            .filter(|episode| episode.sonarr_has_file)
            .count()
    }

    /// Empty if the show has no series in Sonarr.
    pub fn sonarr_text(&self) -> String {
        match self {
            _ if !self.is_in_sonarr() => String::new(),
            Self {
                sonarr_status_unavailable: true,
                ..
            } => "Sonarr status unavailable".into(),
            _ => format!("{} in Sonarr", self.sonarr_files()),
        }
    }

    pub fn sonarr_badge(&self) -> Option<Badge> {
        let has_files = self.sonarr_files() > 0;
        let text = if has_files {
            "In Sonarr"
        } else {
            "Tracked in Sonarr"
        };
        self.is_in_sonarr().then(|| Badge {
            text,
            detail: self.sonarr_text(),
            has_files,
        })
    }

    /// Files of Sonarr are part of the count, unless the settings say otherwise.
    pub fn progress(&self, rules: &Rules) -> String {
        let count = format!(
            "{} of {}",
            self.there(rules),
            format::count(self.total(), "episode")
        );
        let is_separate = !rules.counts_sonarr || self.sonarr_status_unavailable;
        let sonarr = if is_separate {
            self.sonarr_text()
        } else {
            String::new()
        };
        format::joined(&[&count, &sonarr], " · ")
    }

    /// Whether an episode is offered in the language.
    pub fn is_dubbed(&self, language: &str) -> bool {
        let dubs = self.episodes().flat_map(|one| &one.available_dubs);
        dubs.map(|dub| dub.strip_suffix('*').unwrap_or(dub))
            .any(|dub| dub == language)
    }

    pub fn is_complete(&self, rules: &Rules) -> bool {
        self.total() > 0 && self.there(rules) >= self.total()
    }

    pub fn has_text(&self, wanted: &str) -> bool {
        let wanted = wanted.to_lowercase();
        let texts = [&self.title, &self.description, &self.sonarr_slug_title];
        texts
            .iter()
            .any(|text| text.to_lowercase().contains(&wanted))
    }

    fn season_of(&self, episode: &str) -> Option<&Season> {
        self.seasons
            .iter()
            .find(|season| season.episodes.iter().any(|one| one.id == episode))
    }

    /// Writes the languages chosen for the season or the show into a request.
    pub fn apply_overrides(&self, episode: &str, wanted: &mut Value) {
        let Some(season) = self.season_of(episode) else {
            return;
        };
        let levels = [&season.overrides, &self.overrides];
        if let Some(level) = levels.iter().find(|level| !level.dubs.is_empty()) {
            wanted["selectedDubs"] = json!(level.dubs);
        }
        if let Some(level) = levels.iter().find(|level| !level.subs.is_empty()) {
            wanted["selectedSubs"] = json!(level.subs);
        }
    }

    /// The request for an episode of the show.
    pub fn request(&self, episode: &Episode) -> Value {
        let mut wanted = json!({
            "episodeId": episode.id,
            "title": episode.name(),
            "seriesTitle": self.name(),
            "thumbnailUrl": episode.picture,
        });
        self.apply_overrides(&episode.id, &mut wanted);
        wanted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Rules {
        Rules {
            counts_sonarr: true,
            checks_languages: true,
            dubs: vec!["ja-JP".into(), "en-US".into()],
            subs: vec!["en-US".into()],
        }
    }

    fn episode(value: Value) -> Episode {
        serde_json::from_value(value).unwrap()
    }

    fn show(value: Value) -> Show {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_file_without_an_offered_language_is_partial() {
        let mut file = episode(json!({
            "wasDownloaded": true, "hasLocalArtifact": true, "hasCompletedArtifact": true,
            "downloadedDubLang": ["ja-JP"], "downloadedSoftSubs": ["en-US"],
            "availableDubLang": ["ja-JP", "en-US*"], "availableSoftSubs": ["en-US"],
        }));
        assert_eq!(file.state(&rules()), State::Partial);
        assert_eq!(
            file.details(&rules(), false).last().unwrap(),
            "Dubs available but missing: en-US"
        );
        assert_eq!(
            file.state(&Rules {
                checks_languages: false,
                ..rules()
            }),
            State::Complete
        );
        file.available_dubs = vec!["ja-JP".into()];
        assert_eq!(
            file.state(&rules()),
            State::Complete,
            "Crunchyroll never had this dub"
        );
    }

    #[test]
    fn nothing_is_said_to_be_missing_from_a_file_that_only_sonarr_knows() {
        let file = episode(json!({
            "sonarrHasFile": true, "hasCompletedArtifact": true,
            "availableDubLang": ["ja-JP", "en-US*"], "availableSoftSubs": ["en-US"],
        }));
        assert_eq!(file.state(&rules()), State::Complete);
        assert_eq!(file.details(&rules(), false), ["Available subs: en-US"]);
    }

    #[test]
    fn a_download_whose_file_is_gone_can_be_repeated() {
        let gone = episode(json!({"episodeId": "G1", "wasDownloaded": true}));
        assert_eq!(gone.state(&rules()), State::Missing);
        assert!(gone.is_missing());
        assert!(gone.details(&rules(), false)[0].starts_with("Previously downloaded"));
        let removed = json!({"episodeId": "G1", "isEpisodeAvailableOnStreamingService": false});
        assert!(!episode(removed).is_missing());
    }

    #[test]
    fn files_of_sonarr_stay_visible_when_they_are_not_counted() {
        let mut series = show(json!({
            "sonarrSeriesId": "7",
            "seasons": [{"episodes": [
                {"sonarrHasFile": true, "hasCompletedArtifact": true},
                {"sonarrHasFile": false},
            ]}],
        }));
        assert_eq!(series.progress(&rules()), "1 of 2 episodes");
        let alone = Rules {
            counts_sonarr: false,
            ..rules()
        };
        assert_eq!(series.progress(&alone), "0 of 2 episodes · 1 in Sonarr");
        series.sonarr_status_unavailable = true;
        assert!(series
            .progress(&rules())
            .ends_with("Sonarr status unavailable"));
        let missing = &series.seasons[0].episodes[1];
        assert_eq!(
            missing.details(&rules(), true),
            ["Sonarr file status is temporarily unavailable"]
        );
    }

    #[test]
    fn a_season_of_specials_does_not_claim_zero_episodes() {
        let season = |episodes: Value| -> Season {
            serde_json::from_value(json!({"episodes": episodes})).unwrap()
        };
        let (episode, special) = (
            json!({"hasLocalArtifact": true}),
            json!({"specialEpisode": true}),
        );
        assert_eq!(
            season(json!([special])).progress(&rules()),
            "0 of 1 special"
        );
        assert_eq!(
            season(json!([episode, special])).progress(&rules()),
            "1 of 1 episode · 0 of 1 special"
        );
        assert_eq!(season(json!([])).progress(&rules()), "0 of 0 episodes");
    }

    #[test]
    fn languages_of_the_season_win_over_those_of_the_show() {
        let series = show(json!({
            "settingsOverride": {"dubLanguages": ["de-DE"], "softSubs": ["de-DE"]},
            "seasons": [
                {"settingsOverride": {"dubLanguages": ["en-US"]}, "episodes": [{"episodeId": "G1"}]},
                {"episodes": [{"episodeId": "G2"}]},
            ],
        }));
        let request = |season: usize| series.request(&series.seasons[season].episodes[0]);
        assert_eq!(request(0)["selectedDubs"], json!(["en-US"]));
        assert_eq!(request(0)["selectedSubs"], json!(["de-DE"]));
        assert_eq!(request(1)["selectedDubs"], json!(["de-DE"]));
        assert!(show(json!({}))
            .request(&Episode::default())
            .get("selectedDubs")
            .is_none());
    }

    #[test]
    fn specials_show_their_number_in_sonarr() {
        let special = json!({
            "episode": "SP1", "specialEpisode": true, "sonarrEpisodeId": "7",
            "sonarrSeasonEpisodeText": "S00E03",
        });
        assert_eq!(episode(special).label(), "S00E03 · CR SP1");
        let unknown = json!({
            "episode": "6.5", "specialEpisode": true, "sonarrSeasonEpisodeText": "SE",
        });
        assert_eq!(episode(unknown).label(), "6.5");
        assert_eq!(episode(json!({"episode": "3"})).label(), "3");
        assert_eq!(episode(json!({})).label(), "?");
    }
}

//! Lists the episodes of a series for choosing: every episode once, with all its languages.
//!
//! Crunchyroll keeps each dub in a season of its own, so the seasons have to be put together.

use std::collections::{HashMap, HashSet};

use futures_util::{stream, StreamExt};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use super::answers::{EpisodeDetail, SeasonDetail};
use super::catalog::{Catalog, TextLanguage, AT_ONCE};
use super::editions::{add_editions, Edition};
use super::numbering::{
    common_title, group_label, is_regular_number, is_special, season_in_identifier,
    without_dub_suffix,
};
use crate::http::Failure;
use crate::languages::{self, Language};

const NO_PICTURE: &str = "/notFound.jpg";

/// Episodes by a key such as `S1E5` or `SP1_OVA`.
pub type Episodes = IndexMap<String, Versions>;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Versions {
    pub variants: Vec<Variant>,
}

/// An episode in one language.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Variant {
    pub item: EpisodeDetail,
    pub lang: Language,
}

#[derive(Debug, Serialize)]
pub struct Listing {
    pub list: Vec<ListedEpisode>,
    pub data: Episodes,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedEpisode {
    #[serde(rename = "e")]
    pub key: String,
    #[serde(rename = "lang")]
    pub languages: Vec<&'static str>,
    pub name: String,
    pub season: String,
    pub season_title: String,
    pub series_title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition: Option<Edition>,
    #[serde(rename = "episodeNum")]
    pub number: String,
    #[serde(rename = "id")]
    pub season_id: String,
    #[serde(rename = "img")]
    pub picture: String,
    pub description: String,
    #[serde(rename = "time")]
    pub length: String,
}

impl Catalog {
    pub async fn list(
        &self,
        series_id: &str,
        language: Option<TextLanguage<'_>>,
        only_season: Option<&str>,
    ) -> Result<Listing, Failure> {
        let seasons = self.seasons(series_id, language).await?;
        if seasons.is_empty() {
            return Err(Failure::new("Crunchyroll has no seasons for this series"));
        }
        // Titles stay in Crunchyroll's own language unless another one was forced.
        let forced = language.filter(|language| language.only);
        let wanted: Vec<_> = seasons
            .iter()
            .filter(|season| only_season.is_none_or(|id| season.id == id))
            .collect();
        let loads = wanted
            .iter()
            .map(|season| self.season_details(&season.id, forced));
        let episodes: Vec<_> = stream::iter(loads.collect::<Vec<_>>())
            .buffered(AT_ONCE)
            // One season that fails is logged and left out, so the others can still be chosen.
            .map(Result::unwrap_or_default)
            .collect()
            .await;
        let data = with_final_keys(group(wanted.into_iter().zip(episodes)));
        let originals = original_seasons(&data);
        let mut list: Vec<_> = data
            .iter()
            .filter_map(|(key, versions)| describe(key, versions, &originals))
            .collect();
        add_editions(series_id, &seasons, &mut list);
        Ok(Listing { list, data })
    }
}

/// Puts the languages of each episode together.
fn group<'a>(
    seasons: impl IntoIterator<Item = (&'a SeasonDetail, Vec<EpisodeDetail>)>,
) -> Episodes {
    let mut episodes = Episodes::new();
    for (season, details) in seasons {
        let mut unnamed = 0;
        for detail in details {
            let label = group_label(detail.episode.as_deref(), detail.episode_number);
            let label = label.unwrap_or_else(|| {
                unnamed += 1;
                format!("F{}", unnamed - 1)
            });
            let in_identifier = season
                .identifier
                .as_deref()
                .and_then(|id| id.split('|').nth(1));
            let season = in_identifier.map(String::from);
            let season = season.unwrap_or_else(|| format!("S{}", detail.season_number));
            let versions = episodes.entry(format!("{season}E{label}")).or_default();
            versions.add(detail);
        }
    }
    episodes
}

impl Versions {
    fn add(&mut self, detail: EpisodeDetail) {
        let locales = match &detail.versions {
            Some(versions) => versions.iter().map(|v| v.audio_locale.clone()).collect(),
            None => vec![detail.audio_locale.clone().unwrap_or_default()],
        };
        for locale in locales {
            let lang = languages::find(&locale);
            if !self.variants.iter().any(|variant| variant.lang == lang) {
                self.variants.push(Variant {
                    item: detail.clone(),
                    lang,
                });
            }
        }
    }
}

/// Gives the episodes the keys they are shown with, specials last.
fn with_final_keys(episodes: Episodes) -> Episodes {
    let mut used: HashSet<String> = episodes.keys().cloned().collect();
    let (mut regular, mut specials) = (Episodes::new(), Episodes::new());
    for (key, versions) in episodes {
        let Some(first) = versions.variants.first() else {
            continue;
        };
        let (label, number) = (first.item.episode.as_deref(), first.item.episode_number);
        let is_special = is_special(label, number);
        let wanted = if is_special {
            format!("SP{}_{}", specials.len() + 1, label.unwrap_or_default())
        } else {
            // A saga code such as "FMI1" is no number, but the episode has one.
            let label = label
                .filter(|label| is_regular_number(label))
                .map(String::from);
            let number = number
                .filter(|number| *number > 0)
                .map(|number| number.to_string());
            let label = label
                .or(number)
                .unwrap_or_else(|| (regular.len() + 1).to_string());
            let season = key.rsplit_once('E').map_or("", |(season, _)| season);
            format!("{season}E{label}")
        };
        used.remove(&key);
        let numbered = (1..).map(|count| format!("{wanted}_{count}"));
        let mut candidates = std::iter::once(wanted.clone()).chain(numbered);
        let key = candidates.find(|key| !used.contains(key)).unwrap_or(key);
        used.insert(key.clone());
        let group = if is_special {
            &mut specials
        } else {
            &mut regular
        };
        group.insert(key, versions);
    }
    regular.extend(specials);
    regular
}

/// The season of the original language for each season of a dub, as far as it is certain.
///
/// When Crunchyroll drops an original episode but keeps its dub, the season of the dub is listed
/// too and would look like a second edition of the same season.
fn original_seasons(episodes: &Episodes) -> HashMap<String, String> {
    let mut originals: HashMap<&str, HashSet<&str>> = HashMap::new();
    for variant in episodes.values().flat_map(|versions| &versions.variants) {
        let season = variant.item.season_id.as_deref().unwrap_or_default();
        let versions = variant.item.versions.as_deref().unwrap_or_default();
        if !versions
            .iter()
            .any(|version| version.original && version.season_guid == season)
        {
            continue;
        }
        for dub in versions.iter().filter(|version| !version.original) {
            if !dub.season_guid.is_empty() && dub.season_guid != season {
                originals
                    .entry(&dub.season_guid)
                    .or_default()
                    .insert(season);
            }
        }
    }
    // A dub season shared by several original seasons does not say which one an episode is from.
    let certain = originals
        .into_iter()
        .filter(|(_, seasons)| seasons.len() == 1);
    certain
        .flat_map(|(dub, seasons)| seasons.into_iter().map(move |s| (dub.into(), s.into())))
        .collect()
}

fn season_label(item: &EpisodeDetail) -> String {
    season_in_identifier(item.identifier.as_deref())
        .unwrap_or(item.season_number)
        .to_string()
}

/// The part of a key that names the episode.
fn number_in_key(key: &str) -> &str {
    match key.rsplit_once('E') {
        Some((_, number)) if !key.starts_with("SP") && !number.is_empty() => number,
        _ => key,
    }
}

fn describe(
    key: &str,
    versions: &Versions,
    originals: &HashMap<String, String>,
) -> Option<ListedEpisode> {
    let item = &versions.variants.first()?.item;
    let mut locales: Vec<_> = versions
        .variants
        .iter()
        .map(|variant| variant.lang.cr_locale)
        .collect();
    locales.sort_by_key(|locale| languages::position(locale));
    let season_id = item.season_id.clone().unwrap_or_default();
    let seconds = item.duration_ms / 1000;
    Some(ListedEpisode {
        key: key.to_owned(),
        languages: locales,
        name: item.title.clone(),
        season: season_label(item),
        season_title: without_dub_suffix(item.season_title.as_deref().unwrap_or_default()),
        series_title: without_dub_suffix(&item.series_title),
        edition: None,
        number: number_in_key(key).to_owned(),
        season_id: originals.get(&season_id).cloned().unwrap_or(season_id),
        picture: item
            .images
            .small_and_large()
            .map_or(NO_PICTURE.into(), |(small, _)| small),
        description: item.description.clone(),
        length: format!("{}:{:02}", seconds / 60, seconds % 60),
    })
}

/// An episode the user chose, ready to be queued.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Selection {
    pub data: Vec<SelectedVersion>,
    pub series_title: String,
    pub season_title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode_number: Option<String>,
    pub episode_title: String,
    pub description: String,
    pub episode_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season_id: Option<String>,
    pub season: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_id: Option<String>,
    pub image: String,
    pub image_big: String,
    pub selected_dubs: Vec<String>,
    pub available_subs: Vec<String>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectedVersion {
    pub media_id: String,
    pub lang: Language,
}

/// The chosen episodes that exist in at least one of the languages.
pub fn select(
    episodes: &Episodes,
    dubs: &[String],
    is_chosen: impl Fn(&str) -> bool,
) -> IndexMap<String, Selection> {
    let chosen = episodes.iter().filter(|(key, _)| is_chosen(key));
    chosen
        .filter_map(|(key, versions)| {
            let is_wanted = |variant: &&Variant| dubs.iter().any(|d| d == variant.lang.cr_locale);
            let wanted: Vec<_> = versions.variants.iter().filter(is_wanted).collect();
            Some((key.clone(), selection(versions, &wanted, dubs)?))
        })
        .collect()
}

fn selection(versions: &Versions, wanted: &[&Variant], dubs: &[String]) -> Option<Selection> {
    let item = &wanted.first()?.item;
    let all = versions.variants.iter().map(|variant| &variant.item);
    let series_title = common_title(all.clone().map(|item| item.series_title.as_str()));
    let season_titles = all.map(|item| match item.season_title.as_deref() {
        Some(title) if !title.is_empty() => title,
        _ => item.series_title.as_str(),
    });
    let no_picture = || (NO_PICTURE.to_owned(), NO_PICTURE.to_owned());
    let (image, image_big) = item.images.small_and_large().unwrap_or_else(no_picture);
    let exists = |dub: &&String| wanted.iter().any(|variant| variant.lang.cr_locale == **dub);
    Some(Selection {
        data: wanted
            .iter()
            .map(|variant| SelectedVersion {
                media_id: variant.item.id.clone(),
                lang: variant.lang,
            })
            .collect(),
        series_title,
        season_title: common_title(season_titles),
        episode_number: item.episode.clone(),
        episode_title: item.title.clone(),
        description: item.description.clone(),
        episode_id: item.id.clone(),
        season_id: item.season_id.clone(),
        season: season_label(item),
        series_id: item.series_id.clone(),
        image,
        image_big,
        selected_dubs: dubs.iter().filter(exists).cloned().collect(),
        available_subs: item.subtitle_locales.clone(),
    })
}

#[cfg(test)]
mod tests;

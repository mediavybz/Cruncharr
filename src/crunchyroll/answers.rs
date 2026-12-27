//! The answers of Crunchyroll's catalog.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use chrono::{DateTime, Utc};

use super::numbering;
use crate::catalog::{Episode, EpisodeVersion, Series};
use crate::json::remove_nulls;
use crate::languages;

/// Grids show artwork about 150 to 300 pixels wide. This stays sharp on screens with double
/// resolution at half the size of the largest picture.
const IMAGE_WIDTH: u64 = 480;

pub struct Page<T> {
    /// How many results there are on all pages together.
    pub total: usize,
    /// How many arrived with this page, including those that could not be read.
    pub received: usize,
    pub items: Vec<T>,
}

/// Reads a list of results. An entry that makes no sense is left out instead of losing the rest,
/// and a field without a value counts as missing.
pub fn read_page<T: DeserializeOwned>(text: &str) -> Result<Page<T>, String> {
    let mut answer: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let total = answer["total"].as_u64().unwrap_or_default() as usize;
    let Value::Array(items) = answer["data"].take() else {
        return Err("no list of results".into());
    };
    let read = |mut item: Value| {
        remove_nulls(&mut item);
        let id = item["id"].as_str().unwrap_or_default().to_owned();
        serde_json::from_value(item)
            .map_err(|error| tracing::warn!("Crunchyroll's entry {id} was skipped: {error}"))
            .ok()
    };
    Ok(Page {
        total,
        received: items.len(),
        items: items.into_iter().filter_map(read).collect(),
    })
}

/// Pictures by kind, each in several sizes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "Value")]
pub struct Images(Map<String, Value>);

impl From<Value> for Images {
    fn from(value: Value) -> Self {
        match value {
            Value::Object(kinds) => Self(kinds),
            _ => Self::default(),
        }
    }
}

impl Images {
    /// The pictures of a kind, each as its sizes. Music has a plain list with one size each.
    fn of(&self, kind: &str) -> impl Iterator<Item = &[Value]> {
        let pictures = self
            .0
            .get(kind)
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        pictures.map(|picture| match picture {
            Value::Array(sizes) => sizes.as_slice(),
            single => std::slice::from_ref(single),
        })
    }

    /// One address for each picture.
    pub fn all(&self) -> Vec<String> {
        let first = |sizes: &[Value]| Some(source(sizes.first()?)?.to_owned());
        self.0
            .keys()
            .flat_map(|kind| self.of(kind).filter_map(first))
            .collect()
    }

    /// The smallest picture of a kind that is sharp enough, or else the largest.
    pub fn best(&self, kind: &str) -> Option<String> {
        let sizes: Vec<_> = self
            .of(kind)
            .flatten()
            .filter_map(|size| Some((size["width"].as_u64().unwrap_or(0), source(size)?)))
            .collect();
        let sharp = sizes.iter().filter(|(width, _)| *width >= IMAGE_WIDTH);
        let best = sharp.min_by_key(|(width, _)| *width);
        let (_, source) = best.or_else(|| sizes.iter().rev().max_by_key(|(width, _)| *width))?;
        Some((*source).to_owned())
    }

    /// The smallest and the largest picture of an episode.
    pub fn small_and_large(&self) -> Option<(String, String)> {
        let sizes = self.of("thumbnail").next()?;
        let small = source(sizes.first()?)?;
        let large = sizes.last().and_then(source).unwrap_or(small);
        Some((small.to_owned(), large.to_owned()))
    }
}

fn source(size: &Value) -> Option<&str> {
    size.as_str()
        .or_else(|| size["source"].as_str())
        .filter(|source| !source.is_empty())
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SearchGroup {
    #[serde(rename = "type")]
    pub kind: String,
    pub count: usize,
    pub items: Vec<CatalogEntry>,
}

/// A series, film or episode in a list.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CatalogEntry {
    pub id: String,
    pub title: String,
    pub description: String,
    pub images: Images,
    pub series_metadata: SeriesMetadata,
    pub episode_metadata: EpisodeMetadata,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SeriesMetadata {
    pub episode_count: Option<i32>,
    pub audio_locales: Vec<String>,
    pub maturity_ratings: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct EpisodeMetadata {
    pub series_id: String,
    pub series_title: String,
    pub audio_locale: String,
}

impl CatalogEntry {
    pub fn into_series(self, content_type: &str) -> Series {
        Series {
            content_type: content_type.to_owned(),
            images: self.images.all(),
            cover_art_url: self.images.best("poster_tall"),
            thumbnail_url: self.images.best("poster_wide"),
            id: self.id,
            title: self.title,
            description: Some(self.description),
            episode_count: self.series_metadata.episode_count,
            audio_locales: self.series_metadata.audio_locales,
            maturity_ratings: self.series_metadata.maturity_ratings,
            ..Series::default()
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SeasonDetail {
    pub id: String,
    pub title: String,
    pub season_number: i32,
    /// Its place in the series. Several seasons can have the same number.
    pub season_sequence_number: f64,
    pub identifier: Option<String>,
}

/// An episode as Crunchyroll describes it. The page sends these back when episodes are chosen.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EpisodeDetail {
    pub id: String,
    pub title: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode_number: Option<i32>,
    pub season_number: i32,
    pub series_title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_locale: Option<String>,
    pub is_premium_only: bool,
    pub is_dubbed: bool,
    pub is_subbed: bool,
    pub subtitle_locales: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<String>,
    pub duration_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub versions: Option<Vec<Version>>,
    pub images: Images,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Version {
    pub audio_locale: String,
    pub guid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_guid: Option<String>,
    pub original: bool,
    pub season_guid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roles: Option<Vec<String>>,
}

impl From<Version> for EpisodeVersion {
    fn from(version: Version) -> Self {
        Self {
            audio_locale: languages::usual_code(version.audio_locale),
            guid: version.guid,
            media_guid: version.media_guid,
            original: version.original,
            season_guid: version.season_guid,
            roles: version.roles,
        }
    }
}

impl From<EpisodeDetail> for Episode {
    fn from(detail: EpisodeDetail) -> Self {
        let original = detail
            .versions
            .iter()
            .flatten()
            .find(|version| version.original);
        let audio_locale = detail.audio_locale.unwrap_or_else(|| "ja-JP".into());
        let audio_locale = languages::usual_code(audio_locale);
        let subtitle_locales = detail.subtitle_locales.into_iter();
        let images = &detail.images;
        Self {
            guid: original.map_or(&detail.id, |version| &version.guid).clone(),
            season_number: numbering::season_number(
                detail.season_number,
                detail.season_title.as_deref(),
                Some(&detail.series_title),
                detail.identifier.as_deref(),
            ),
            thumbnail_url: images
                .best("thumbnail")
                .or_else(|| images.best("episode_thumbnail")),
            cover_art_url: images.best("poster_tall"),
            images: images.all(),
            id: detail.id,
            title: detail.title,
            episode: detail.episode,
            episode_number: detail.episode_number.unwrap_or_default(),
            description: Some(detail.description),
            series_title: detail.series_title,
            series_id: detail.series_id,
            season_id: detail.season_id,
            season_title: detail.season_title,
            locale: audio_locale.clone(),
            audio_locale,
            is_premium: detail.is_premium_only,
            versions: detail
                .versions
                .map(|versions| versions.into_iter().map(EpisodeVersion::from).collect()),
            duration_ms: detail.duration_ms,
            subtitle_locales: subtitle_locales.map(languages::usual_code).collect(),
            ..Self::default()
        }
    }
}

/// An episode in the list of recently added ones.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Release {
    pub id: String,
    pub title: String,
    pub images: Images,
    #[serde(rename = "episode_metadata")]
    pub details: ReleaseDetails,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ReleaseDetails {
    pub series_id: String,
    pub series_title: String,
    pub season_id: String,
    pub season_title: String,
    pub season_number: f64,
    pub identifier: Option<String>,
    pub episode: String,
    pub episode_number: Option<i32>,
    pub sequence_number: f64,
    pub audio_locale: String,
    pub is_premium_only: bool,
    pub is_clip: bool,
    pub versions: Vec<Version>,
    pub episode_air_date: Option<DateTime<Utc>>,
    pub premium_available_date: Option<DateTime<Utc>>,
    pub free_available_date: Option<DateTime<Utc>>,
}

impl Release {
    /// When the episode can be watched. A date more than a year away stands for "never with a
    /// subscription"; the other dates are used then.
    pub fn available_from(&self) -> Option<DateTime<Utc>> {
        let in_a_year = Utc::now() + chrono::Months::new(12);
        let is_real = |date: &DateTime<Utc>| *date < in_a_year;
        let details = &self.details;
        details
            .premium_available_date
            .filter(is_real)
            .or(details.free_available_date.filter(is_real))
            .or(details.episode_air_date)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_without_a_value_do_not_lose_the_page() {
        let page: Page<EpisodeDetail> = read_page(
            r#"{"total":3,"data":[
                {"id":"A","episode_number":null,"duration_ms":null,"season_number":null,"versions":null},
                {"id":"B","episode_number":"none"},
                {"id":"C","episode_number":2,"versions":[{"guid":"C","roles":null,"original":true}]}]}"#,
        )
        .unwrap();
        let ids: Vec<_> = page.items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!((page.total, ids), (3, vec!["A", "C"]));
        assert!(read_page::<EpisodeDetail>(r#"{"error":"x"}"#).is_err());
    }

    #[test]
    fn the_smallest_sharp_picture_is_used() {
        let images = |text| serde_json::from_str::<Images>(text).unwrap();
        let sizes = images(
            r#"{"poster_tall":[[{"width":120,"source":"s"},{"width":480,"source":"m"},{"width":720,"source":"l"}]],
                "poster_wide":[[{"width":120,"source":"s"},{"width":320,"source":"m"}]],
                "thumbnail":[{"width":480,"source":"flat"}]}"#,
        );
        assert_eq!(sizes.best("poster_tall").as_deref(), Some("m"));
        assert_eq!(sizes.best("poster_wide").as_deref(), Some("m"));
        assert_eq!(sizes.best("thumbnail").as_deref(), Some("flat"));
        assert_eq!(sizes.best("other"), None);
        assert_eq!(sizes.all(), ["s", "s", "flat"]);
    }

    #[test]
    fn an_episode_knows_its_original_version() {
        let detail = EpisodeDetail {
            id: "DUB".into(),
            versions: Some(vec![Version {
                guid: "JP".into(),
                original: true,
                ..Version::default()
            }]),
            ..EpisodeDetail::default()
        };
        assert_eq!(Episode::from(detail.clone()).guid, "JP");
        assert_eq!(
            Episode::from(EpisodeDetail {
                versions: None,
                ..detail
            })
            .guid,
            "DUB"
        );
    }
}

//! Music videos, concerts, artists and films.

use serde::{Deserialize, Serialize};

use super::answers::Images;
use super::catalog::{Catalog, TextLanguage};
use crate::http::Failure;

const CONCERT: &str = "Concert";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MusicVideo {
    pub id: String,
    pub title: String,
    pub episode_type: String,
    pub sequence_number: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub images: Images,
}

impl Default for MusicVideo {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            episode_type: "Music Video".into(),
            sequence_number: 0,
            description: None,
            images: Images::default(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Artist {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub images: Images,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Movie {
    pub id: String,
    pub title: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_locale: Option<String>,
    pub is_subbed: bool,
    pub is_dubbed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_art_url: Option<String>,
}

type Language<'a> = Option<TextLanguage<'a>>;

impl Catalog {
    pub async fn music_video(&self, id: &str, text: Language<'_>) -> Result<MusicVideo, Failure> {
        first(self.videos(&format!("music_videos/{id}"), text).await?)
    }

    pub async fn concert(&self, id: &str, text: Language<'_>) -> Result<MusicVideo, Failure> {
        first(as_concerts(
            self.videos(&format!("concerts/{id}"), text).await?,
        ))
    }

    pub async fn artist(&self, id: &str, text: Language<'_>) -> Result<Artist, Failure> {
        first(self.load_music(&format!("artists/{id}"), text).await?)
    }

    pub async fn artist_videos(
        &self,
        id: &str,
        text: Language<'_>,
    ) -> Result<Vec<MusicVideo>, Failure> {
        let videos = format!("artists/{id}/music_videos");
        let concerts = format!("artists/{id}/concerts");
        let (mut videos, concerts) =
            tokio::try_join!(self.videos(&videos, text), self.videos(&concerts, text))?;
        videos.extend(as_concerts(concerts));
        Ok(videos)
    }

    /// The openings, endings and other music that belong to a series.
    pub async fn featured_music(
        &self,
        series_id: &str,
        text: Language<'_>,
    ) -> Result<Vec<MusicVideo>, Failure> {
        self.videos(&format!("featured/{series_id}"), text).await
    }

    async fn videos(&self, path: &str, text: Language<'_>) -> Result<Vec<MusicVideo>, Failure> {
        self.load_music(path, text).await
    }

    async fn load_music<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        text: Language<'_>,
    ) -> Result<Vec<T>, Failure> {
        let path = format!("/content/v2/music/{path}");
        Ok(self
            .load(&path, &super::catalog::text_query(text))
            .await?
            .items)
    }

    pub async fn movie(&self, id: &str, text: Language<'_>) -> Result<Movie, Failure> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Details {
            id: String,
            title: String,
            description: String,
            #[serde(rename = "type")]
            kind: String,
            audio_locale: Option<String>,
            is_subbed: bool,
            is_dubbed: bool,
            images: Images,
        }
        let path = format!("/content/v2/cms/objects/{id}");
        let query = super::catalog::text_query(text);
        let details: Details = first(self.load(&path, &query).await?.items)?;
        if details.kind != "movie" {
            return Err(Failure::new("this is not a film"));
        }
        let (small, large) = details.images.small_and_large().unzip();
        Ok(Movie {
            id: details.id,
            title: details.title,
            description: details.description,
            audio_locale: details.audio_locale,
            is_subbed: details.is_subbed,
            is_dubbed: details.is_dubbed,
            thumbnail_url: small,
            cover_art_url: large,
        })
    }
}

fn first<T>(found: Vec<T>) -> Result<T, Failure> {
    found
        .into_iter()
        .next()
        .ok_or_else(|| Failure::new("Crunchyroll does not have this"))
}

fn as_concerts(videos: Vec<MusicVideo>) -> Vec<MusicVideo> {
    videos
        .into_iter()
        .map(|video| MusicVideo {
            episode_type: CONCERT.into(),
            ..video
        })
        .collect()
}

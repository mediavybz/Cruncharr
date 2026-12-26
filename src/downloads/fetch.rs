//! Where the tracks of an episode come from. Each streaming service has its own way.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use serde::{Deserialize, Serialize};

use super::mux::{AudioFile, VideoFile};
use super::subtitles::Subtitle;
use super::{Failed, Report};
use crate::catalog::Episode;
use crate::config::Download;

/// Loads tracks that can be played. Dropping the work stops it.
pub trait Fetcher: Send + Sync {
    fn fetch(&self, order: Order, report: Report) -> Fetching<'_>;
}

pub type Fetching<'a> = Pin<Box<dyn Future<Output = Result<Tracks, Failed>> + Send + 'a>>;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Order {
    pub episode: Episode,
    /// The version that the video comes from.
    pub version_id: String,
    /// Dubs to load besides that of the version.
    pub further_dubs: Vec<String>,
    pub subtitles: Vec<String>,
    /// With what is set for this show.
    pub settings: Download,
    /// Where the files go. Everything in it is removed after the download.
    pub folder: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Tracks {
    pub videos: Vec<VideoFile>,
    pub audio: Vec<AudioFile>,
    /// All that the loaded versions have. They are not downloaded yet.
    pub subtitles: Vec<Subtitle>,
    /// Small videos of other dubs by language, to find out how far they are shifted.
    pub comparisons: BTreeMap<String, PathBuf>,
}

/// For an app without a way to load tracks.
pub struct NoFetcher;

impl Fetcher for NoFetcher {
    fn fetch(&self, _: Order, _: Report) -> Fetching<'_> {
        Box::pin(async {
            Err(Failed::for_good(
                "This installation cannot load videos from Crunchyroll.",
            ))
        })
    }
}

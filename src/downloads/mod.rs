//! Turns an episode of a streaming service into a finished file.

mod chapters;
mod choice;
mod encode;
mod existing;
mod fetch;
mod fetch_program;
mod flow;
mod folder;
mod fonts;
mod making;
mod memory;
mod mux;
mod naming;
mod subtitles;
mod sync;
mod tools;
mod workload;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use serde::Deserialize;

use crate::catalog::Episode;
use crate::config;
use crate::http::Failure;
pub use fetch::{Fetcher, Fetching, NoFetcher, Order, Tracks};
pub use fetch_program::FetchProgram;
pub use flow::Downloads;
pub use memory::{memory_of_process, MemoryBudget};
pub use workload::{Lane, Slot, Workload};

/// Downloads and processes episodes. Dropping the work stops it and removes what it left behind.
pub trait Downloader: Send + Sync {
    fn download(self: Arc<Self>, episode: Episode, report: Report) -> Work;
}

pub type Work = Pin<Box<dyn Future<Output = Result<Finished, Failed>> + Send>>;

#[derive(Debug, Clone, PartialEq)]
pub struct Finished {
    /// With what became known about it on the way.
    pub episode: Episode,
    /// Missing if Sonarr has the episode and nothing was downloaded.
    pub path: Option<PathBuf>,
    /// What Crunchyroll did not give although it is wanted, such as `German audio`.
    pub missing: Option<String>,
    /// The file was there before.
    pub is_old: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Failed {
    pub reason: String,
    /// False if another attempt would end in the same way.
    pub may_work_later: bool,
}

impl Failed {
    pub fn for_good(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            may_work_later: false,
        }
    }

    pub fn for_now(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            may_work_later: true,
        }
    }
}

impl From<Failure> for Failed {
    fn from(failure: Failure) -> Self {
        Self::for_now(failure.to_string())
    }
}

/// Removes what downloads left behind when the app was killed. Must not be called while any run.
pub fn remove_leftovers(settings: &config::Download) {
    if !settings.no_cleanup {
        folder::remove_leftovers(Path::new(&settings.temp_dir));
        folder::remove_leftovers(Path::new(&settings.output_dir));
    }
}

/// What a download is doing right now.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Step {
    pub percent: f64,
    pub doing: String,
    pub bytes_per_second: u64,
    pub seconds_left: f64,
}

/// Where a download tells how far it is.
#[derive(Clone)]
pub struct Report(Arc<dyn Fn(News) + Send + Sync>);

pub enum News {
    Step(Step),
    /// Where the unfinished files are.
    WorksIn(PathBuf),
    /// Everything is downloaded. The rest is work for this computer, so the next download may
    /// start.
    Downloaded,
}

impl Report {
    pub fn new(tell: impl Fn(News) + Send + Sync + 'static) -> Self {
        Self(Arc::new(tell))
    }

    pub fn doing(&self, percent: f64, doing: impl Into<String>) {
        self.step(Step {
            percent,
            doing: doing.into(),
            ..Step::default()
        });
    }

    pub fn step(&self, step: Step) {
        (self.0)(News::Step(step));
    }

    pub fn works_in(&self, folder: &Path) {
        (self.0)(News::WorksIn(folder.to_owned()));
    }

    pub fn downloaded(&self) {
        (self.0)(News::Downloaded);
    }
}

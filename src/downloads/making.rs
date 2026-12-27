//! Makes the file of an episode: loads its tracks, puts them together and moves the result to its
//! place.

use std::path::{Path, PathBuf};

use super::fetch::{Order, Tracks};
use super::folder::{deliver, WorkFolder, PATIENCE};
use super::memory::size_of_folder;
use super::mux::{AudioFile, Mux, Parts, VideoFile};
use super::naming::{InSonarr, Naming};
use super::{chapters, choice, encode, fonts, subtitles, sync, tools};
use super::{Downloads, Failed, Report};
use crate::catalog::Episode;
use crate::config::Config;
use crate::crunchyroll::TextLanguage;
use crate::encoding::Preset;
use crate::http::outside;

/// Everything that is known about a file before it is made.
pub struct Making<'a> {
    pub app: &'a Downloads,
    pub episode: &'a Episode,
    pub version_id: &'a str,
    pub in_sonarr: &'a InSonarr,
    pub settings: &'a Config,
    pub preset: Option<&'a Preset>,
    pub report: &'a Report,
}

/// A finished file, and what is in it.
pub struct Made {
    pub path: PathBuf,
    pub dubs: Vec<String>,
    pub subs: Vec<String>,
}

/// One of the files of a download. There are several if each dub gets its own.
struct Output {
    /// Follows the name, such as `en-US`.
    mark: String,
    first_dub: String,
    parts: Parts,
}

impl Making<'_> {
    pub async fn make(&self) -> Result<Made, Failed> {
        let settings = &self.settings.download;
        self.free_target(&settings.quality_video)?;
        let place = match settings.use_temp_folder {
            true => &settings.temp_dir,
            false => &settings.output_dir,
        };
        let folder = WorkFolder::create(Path::new(place), settings.no_cleanup);
        let mut folder = folder.map_err(|error| {
            Failed::for_good(format!("The folder {place} cannot be used: {error}"))
        })?;
        self.report.works_in(folder.path());
        let order = Order {
            episode: self.episode.clone(),
            version_id: self.version_id.to_owned(),
            further_dubs: choice::further_dubs(self.episode, settings),
            subtitles: choice::subtitles_to_load(self.episode, settings),
            settings: settings.clone(),
            folder: folder.path().to_owned(),
        };
        let subtitles = order.subtitles.clone();
        let tracks = self.app.fetcher.fetch(order, self.report.clone()).await?;
        if tracks.videos.is_empty() && tracks.audio.is_empty() {
            return Err(Failed::for_now("Crunchyroll sent no video and no audio."));
        }
        let quality = self.quality(&tracks).await;
        let target = self.free_target(&quality)?;
        let mut parts = self.collect(tracks, &subtitles, folder.path()).await;
        parts.sort(settings);
        self.report.downloaded();

        self.report.doing(88.0, "Waiting for processing slot...");
        let _slot = self.app.workload.processing.enter().await;
        let dubs = choice::distinct(parts.audio.iter().map(|file| &file.locale));
        let subs = choice::distinct(parts.subtitles.iter().map(|file| &file.locale));
        let path = match settings.skip_muxing {
            true => self.deliver_tracks(&parts, &target).await?,
            false => self.process(parts, &target, &mut folder).await?,
        };
        Ok(Made { path, dubs, subs })
    }

    /// The path of the finished file, if it may be written.
    fn free_target(&self, quality: &str) -> Result<PathBuf, Failed> {
        let settings = &self.settings.download;
        let naming = Naming {
            episode: self.episode,
            sonarr: self.in_sonarr,
            settings: self.settings,
        };
        let extension = match settings {
            s if s.no_video && s.mux_audio_only_to_mp3 => ".mp3",
            s if s.mux_mp4 => ".mp4",
            _ => ".mkv",
        };
        let path = Path::new(&settings.output_dir).join(naming.path(quality));
        let path = with_ending(&path, extension);
        if path.exists() && !settings.replace_existing_files {
            return Err(Failed::for_good(format!(
                "Output already exists at '{}', but history does not prove it contains every \
                 requested audio/subtitle track.",
                path.display()
            )));
        }
        Ok(path)
    }

    /// The real quality of the video. Until now only the wish was known, such as `best`.
    async fn quality(&self, tracks: &Tracks) -> String {
        let wanted = &self.settings.download.quality_video;
        let Some(video) = tracks.videos.first() else {
            return wanted.clone();
        };
        self.report.doing(79.0, "Probing video resolution...");
        match tools::probe(&video.path).await {
            Ok(probe) if probe.height > 0 => probe.quality().to_string(),
            Ok(_) => wanted.clone(),
            Err(reason) => {
                tracing::warn!("The quality of the video is not known: {reason}");
                wanted.clone()
            }
        }
    }

    /// Adds everything besides video and audio. None of it is worth failing for.
    async fn collect(&self, tracks: Tracks, languages: &[String], folder: &Path) -> Parts {
        let settings = &self.settings.download;
        let http = &self.app.http;
        let mut parts = Parts {
            videos: tracks.videos,
            audio: tracks.audio,
            ..Parts::default()
        };
        if !languages.is_empty() {
            self.report.doing(80.0, "Downloading subtitles...");
            let available = &tracks.subtitles;
            parts.subtitles = subtitles::load(http, available, languages, settings, folder).await;
        }
        if settings.skip_muxing {
            return parts;
        }
        if settings.mux_fonts {
            self.report.doing(81.0, "Extracting fonts...");
            parts.fonts = fonts_for(&parts, settings.mux_typesetting_fonts);
        }
        if settings.include_chapters {
            self.report.doing(82.0, "Fetching chapters...");
            parts.chapters = chapters::load(http, &self.episode.id).await;
        }
        if settings.mux_cover {
            self.report.doing(83.0, "Downloading cover art...");
            parts.cover = self.cover(folder).await;
        }
        if settings.include_video_description {
            parts.description = self.description().await;
        }
        if settings.mux_sync_dubs && !tracks.comparisons.is_empty() {
            self.report.doing(86.0, "Syncing dub timings...");
            for (locale, video) in &tracks.comparisons {
                self.sync(&mut parts, locale, video).await;
            }
        }
        parts
    }

    async fn cover(&self, folder: &Path) -> Option<PathBuf> {
        let address = self.episode.cover_art_url.as_deref();
        let address = address.filter(|address| !address.is_empty())?;
        let load = async {
            let reply = self.app.http.get(&outside(address)).send().await?;
            reply.error_for_status()?.bytes().await
        };
        let path = folder.join("cover.png");
        let saved = match load.await {
            Ok(image) => tokio::fs::write(&path, image)
                .await
                .map_err(|e| e.to_string()),
            Err(error) => Err(error.to_string()),
        };
        match saved {
            Ok(()) => Some(path),
            Err(reason) => {
                tracing::warn!("The cover is left out: {reason}");
                None
            }
        }
    }

    async fn description(&self) -> Option<String> {
        let language = TextLanguage {
            locale: &self.settings.download.description_lang,
            only: false,
        };
        let found = self.app.catalog.episode(self.version_id, Some(language));
        let found = found.await.ok().and_then(|episode| episode.description);
        let known = || self.episode.description.clone();
        let is_text = |text: &String| !text.is_empty();
        found.filter(is_text).or_else(known).filter(is_text)
    }

    async fn sync(&self, parts: &mut Parts, locale: &str, video: &Path) {
        let Some(base) = parts.videos.first() else {
            return;
        };
        let accelerator = self.settings.download.mux_sync_hwaccel.as_deref();
        match sync::offset(&base.path, video, accelerator).await {
            Ok(seconds) => {
                let audio = parts.audio.iter_mut();
                for file in audio.filter(|file| file.locale.eq_ignore_ascii_case(locale)) {
                    file.delay_ms = (seconds * 1000.0).round() as i64;
                }
            }
            Err(reason) => tracing::warn!("The dub {locale} is not shifted: {reason}"),
        }
    }

    /// Moves the tracks as they are, for users who want to mux them on their own.
    async fn deliver_tracks(&self, parts: &Parts, target: &Path) -> Result<PathBuf, Failed> {
        let videos = parts.videos.iter().map(|file| &file.path);
        let audio = parts.audio.iter().map(|file| &file.path);
        let subtitles = parts.subtitles.iter().map(|file| &file.path);
        let mut first = None;
        for file in videos.chain(audio).chain(subtitles) {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            let target = with_ending(&target.with_extension(""), &format!(".{name}"));
            let replaces = self.settings.download.replace_existing_files;
            deliver(file, &target, replaces, PATIENCE).await?;
            first.get_or_insert(target);
        }
        first.ok_or_else(|| Failed::for_good("There is nothing to save."))
    }

    /// Muxes and encodes. Returns the first file, which stands for the whole download.
    async fn process(
        &self,
        parts: Parts,
        target: &Path,
        folder: &mut WorkFolder,
    ) -> Result<PathBuf, Failed> {
        let settings = &self.settings.download;
        let outputs = self.outputs(parts);
        let mut first = None;
        for (number, output) in outputs.iter().enumerate() {
            let label = match output.mark.as_str() {
                "" => String::new(),
                mark => format!(" {mark}"),
            };
            let target = marked(target, &output.mark);
            let made = folder.path().join(target.file_name().unwrap_or_default());
            self.report.doing(90.0, format!("Muxing{label}..."));
            let mux = Mux {
                parts: &output.parts,
                first_dub: &output.first_dub,
                settings,
                folder: folder.path(),
            };
            let muxed = mux.write(&made).await;
            muxed.map_err(|reason| Failed::for_now(format!("Muxing failed{label}: {reason}")))?;
            // The tracks and the file made of them are what a download needs at most.
            let size = size_of_folder(folder.path());
            self.app.workload.memory.saw_episode(size);
            if !settings.no_cleanup {
                remove_tracks(&output.parts, &outputs[number + 1..]).await;
            }

            if let Some(preset) = self.preset {
                let workload = &self.app.workload;
                let encoded = encode::encode(&made, preset, &label, workload, self.report).await;
                if let Err(reason) = encoded {
                    return Err(kept(folder, &made, &reason));
                }
            }
            self.report
                .doing(99.0, format!("Moving{label} to output..."));
            let replaces = settings.replace_existing_files;
            if let Err(failed) = deliver(&made, &target, replaces, PATIENCE).await {
                return Err(kept(folder, &made, &failed.reason));
            }
            first.get_or_insert(target);
        }
        first.ok_or_else(|| Failed::for_good("There is nothing to save."))
    }

    fn outputs(&self, parts: Parts) -> Vec<Output> {
        let settings = &self.settings.download;
        let is_separate = settings.keep_dubs_separate && !settings.dl_video_once;
        if !is_separate || parts.audio.is_empty() {
            return vec![Output {
                mark: String::new(),
                first_dub: choice::first_dub(self.episode, settings),
                parts,
            }];
        }
        separate(parts, settings.keep_audio_descriptions_separate)
    }
}

/// The failure of a download whose file took so much work that it is kept.
fn kept(folder: &mut WorkFolder, file: &Path, reason: &str) -> Failed {
    let path = folder.keep().join(file.file_name().unwrap_or_default());
    let path = path.display();
    Failed::for_good(format!("{reason}. The file is preserved at {path}"))
}

/// Divides the audio by language. Everything else goes into each file.
fn separate(mut parts: Parts, keeps_descriptions_apart: bool) -> Vec<Output> {
    let mut outputs: Vec<Output> = Vec::new();
    let audio: Vec<AudioFile> = std::mem::take(&mut parts.audio);
    for file in audio {
        let mut mark = file.locale.clone();
        if keeps_descriptions_apart && file.is_description {
            mark += ".AD";
        }
        if let Some(output) = outputs.iter_mut().find(|output| output.mark == mark) {
            output.parts.audio.push(file);
            continue;
        }
        let mut own = parts.clone();
        let is_own = |video: &VideoFile| video.locale == file.locale;
        match own.videos.iter().position(is_own) {
            Some(position) => own.videos = vec![own.videos.swap_remove(position)],
            None => own.videos.truncate(1),
        }
        outputs.push(Output {
            mark,
            first_dub: file.locale.clone(),
            parts: Parts {
                audio: vec![file],
                ..own
            },
        });
    }
    outputs
}

/// Removes tracks that are in a finished file, unless another file needs them too.
async fn remove_tracks(parts: &Parts, others: &[Output]) {
    let is_needed = |video: &&VideoFile| {
        let mut others = others.iter();
        others.any(|other| other.parts.videos.contains(video))
    };
    let videos = parts.videos.iter().filter(|video| !is_needed(video));
    let audio = parts.audio.iter().map(|file| &file.path);
    for path in videos.map(|file| &file.path).chain(audio) {
        if let Err(error) = tokio::fs::remove_file(path).await {
            tracing::warn!("{} could not be removed: {error}", path.display());
        }
    }
}

fn fonts_for(parts: &Parts, with_typesetting: bool) -> Vec<fonts::Font> {
    let styled = parts.subtitles.iter().map(|file| &file.path);
    let styled = styled.filter(|path| path.extension().is_some_and(|end| end == "ass"));
    let texts = styled.filter_map(|path| std::fs::read_to_string(path).ok());
    let names = texts.flat_map(|text| fonts::names_in(&text, with_typesetting));
    fonts::find(&names.collect(), &fonts::folders())
}

/// A name may contain dots, so what follows the last one is not always an extension.
fn with_ending(path: &Path, ending: &str) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(ending);
    path.into()
}

/// `Episode.mkv` with the mark `en-US` becomes `Episode.en-US.mkv`.
fn marked(path: &Path, mark: &str) -> PathBuf {
    if mark.is_empty() {
        return path.to_owned();
    }
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    with_ending(&path.with_extension(""), &format!(".{mark}.{extension}"))
}

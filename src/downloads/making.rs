//! Makes the file of an episode: loads its tracks, puts them together and moves the result to its
//! place.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::sync::mpsc::unbounded_channel;

use super::existing::{in_words, without, Contents};
use super::fetch::{Order, Tracks};
use super::folder::{deliver, WorkFolder, PATIENCE};
use super::memory::size_of_folder;
use super::mux::{AudioFile, Mux, Parts, VideoFile};
use super::naming::{InSonarr, Naming};
use super::sync::Sound;
use super::{chapters, choice, encode, fonts, subtitles, sync, tools};
use super::{Downloads, Failed, Report};
use crate::catalog::Episode;
use crate::config::Config;
use crate::crunchyroll::TextLanguage;
use crate::encoding::Preset;
use crate::http::outside;
use crate::languages;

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
    /// What Crunchyroll did not give although it is wanted, in words.
    pub missing: Option<String>,
    /// The file was there before.
    pub is_old: bool,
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
        if let Some(old) = self.existing(&settings.quality_video).await? {
            return Ok(old);
        }
        let place = match settings.use_temp_folder {
            true => &settings.temp_dir,
            false => &settings.output_dir,
        };
        let folder = WorkFolder::create(Path::new(place), settings.no_cleanup);
        let mut folder = folder.map_err(|error| {
            Failed::for_good(format!("The folder {place} cannot be used: {error}"))
        })?;
        self.report.works_in(folder.path());
        let (chosen, mut videos) = unbounded_channel();
        let order = Order {
            episode: self.episode.clone(),
            version_id: self.version_id.to_owned(),
            further_dubs: choice::further_dubs(self.episode, settings),
            subtitles: choice::subtitles_to_load(self.episode, settings),
            settings: settings.clone(),
            folder: folder.path().to_owned(),
            chosen,
        };
        let (further_dubs, subtitles) = (order.further_dubs.clone(), order.subtitles.clone());
        let mut loading = self.app.fetcher.fetch(order, self.report.clone());
        let tracks = loop {
            tokio::select! {
                tracks = &mut loading => break tracks?,
                // The name of the file is known now, and nothing is loaded yet.
                Some(video) = videos.recv() => {
                    if let Some(old) = self.existing(&video.quality().to_string()).await? {
                        return Ok(old);
                    }
                }
            }
        };
        self.check(&tracks).await?;
        let quality = self.quality(&tracks).await;
        if let Some(old) = self.existing(&quality).await? {
            return Ok(old);
        }
        let target = self.target(&quality);
        let missing_dubs = without(&further_dubs, &spoken(&tracks.audio));
        let (mut parts, missing_subs) = self.collect(tracks, &subtitles, folder.path()).await?;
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
        Ok(Made {
            path,
            dubs,
            subs,
            missing: in_words(&missing_dubs, &missing_subs),
            is_old: false,
        })
    }

    /// The path of the finished file.
    fn target(&self, quality: &str) -> PathBuf {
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
        with_ending(&path, extension)
    }

    /// A file with the name of this episode, if it may stay because everything that is wanted is
    /// in it. History does not know it, or it would not have come to this.
    async fn existing(&self, quality: &str) -> Result<Option<Made>, Failed> {
        let settings = &self.settings.download;
        let path = self.target(quality);
        if settings.replace_existing_files || !path.exists() {
            return Ok(None);
        }
        let refused = |reason: String| {
            Failed::for_good(format!(
                "Output already exists at '{}', but {reason}. Remove the file, or turn on Replace \
                 Existing Files in the settings.",
                path.display()
            ))
        };
        let mut dubs = choice::further_dubs(self.episode, settings);
        if !settings.no_audio {
            dubs.insert(0, self.episode.audio_locale.clone());
        }
        let Some((_, mut subs)) = choice::expected(self.episode, settings) else {
            return Err(refused("the subtitles of the episode are not known".into()));
        };
        if settings.mux_skip_subs {
            subs.clear();
        }
        let contents = Contents::of(&path).await;
        let contents =
            contents.map_err(|reason| refused(format!("it cannot be read ({reason})")))?;
        if let Some(missing) = contents.lacks(&dubs, &subs) {
            return Err(refused(format!("it has no {missing}")));
        }
        tracing::info!("{} is there already: {}", self.episode.id, path.display());
        Ok(Some(Made {
            path,
            dubs: contents.dubs,
            subs: contents.subs,
            missing: None,
            is_old: true,
        }))
    }

    /// Refuses tracks that would become a file nobody can watch.
    async fn check(&self, tracks: &Tracks) -> Result<(), Failed> {
        let settings = &self.settings.download;
        let missing = |what: &str| Err(Failed::for_now(format!("Crunchyroll sent no {what}.")));
        if tracks.videos.is_empty() && (tracks.audio.is_empty() || !settings.no_video) {
            return missing("video");
        }
        let dub = &self.episode.audio_locale;
        if !settings.no_audio && !choice::contains(&spoken(&tracks.audio), dub) {
            return missing(&format!("{} audio", languages::find(dub).name));
        }
        self.report.doing(79.0, "Checking video and audio...");
        let videos = tracks.videos.iter().map(|file| &file.path);
        for track in videos.chain(tracks.audio.iter().map(|file| &file.path)) {
            match tools::is_playable(track).await {
                Ok(true) => {}
                Ok(false) => {
                    let name = track.file_name().unwrap_or_default().to_string_lossy();
                    return Err(Failed::for_now(format!(
                        "Crunchyroll sent a track that cannot be played ({name})."
                    )));
                }
                Err(reason) => tracing::warn!("The tracks are not checked: {reason}"),
            }
        }
        Ok(())
    }

    /// The real quality of the video. Until now only the wish was known, such as `best`.
    async fn quality(&self, tracks: &Tracks) -> String {
        let wanted = &self.settings.download.quality_video;
        let Some(video) = tracks.videos.first() else {
            return wanted.clone();
        };
        match tools::probe(&video.path).await {
            Ok(probe) if probe.height > 0 => probe.quality().to_string(),
            Ok(_) => wanted.clone(),
            Err(reason) => {
                tracing::warn!("The quality of the video is not known: {reason}");
                wanted.clone()
            }
        }
    }

    /// Adds everything besides video and audio, and tells which subtitles Crunchyroll does not
    /// have. Only subtitles are worth failing for.
    async fn collect(
        &self,
        tracks: Tracks,
        languages: &[String],
        folder: &Path,
    ) -> Result<(Parts, Vec<String>), Failed> {
        let settings = &self.settings.download;
        let http = &self.app.http;
        let mut missing = Vec::new();
        let mut parts = Parts {
            videos: tracks.videos,
            audio: tracks.audio,
            ..Parts::default()
        };
        if !languages.is_empty() {
            self.report.doing(80.0, "Downloading subtitles...");
            let available = &tracks.subtitles;
            let loaded = subtitles::load(http, available, languages, settings, folder).await;
            let loaded = loaded.map_err(Failed::for_now)?;
            (parts.subtitles, missing) = (loaded.files, loaded.missing);
        }
        if settings.skip_muxing {
            return Ok((parts, missing));
        }
        if settings.mux_fonts {
            self.report.doing(81.0, "Extracting fonts...");
            parts.fonts = fonts_for(&parts, settings.mux_typesetting_fonts);
        }
        if settings.include_chapters && !self.episode.is_music_video {
            self.report.doing(82.0, "Fetching chapters...");
            let mut versions = vec![self.version_id, &self.episode.guid, &self.episode.id];
            versions.retain(|id| !id.is_empty());
            versions.dedup();
            parts.chapters = chapters::load(http, &versions).await;
        }
        if settings.mux_cover {
            self.report.doing(83.0, "Downloading cover art...");
            parts.cover = self.cover(folder).await;
        }
        if settings.include_video_description {
            parts.description = self.description().await;
        }
        if settings.mux_sync_dubs && parts.audio.len() > 1 {
            self.report.doing(86.0, "Syncing dub timings...");
            if let Err(reason) = sync_dubs(&mut parts).await {
                tracing::warn!("The dubs are not compared: {reason}");
            }
        }
        Ok((parts, missing))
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

/// The languages of the dubs. A narrator who describes the picture does not replace one.
fn spoken(audio: &[AudioFile]) -> Vec<String> {
    let dubs = audio.iter().filter(|file| !file.is_description);
    choice::distinct(dubs.map(|file| &file.locale))
}

/// Moves every dub so that it fits the video, which belongs to one of them.
async fn sync_dubs(parts: &mut Parts) -> Result<(), String> {
    let videos: Vec<_> = parts.videos.iter().map(|video| &video.locale).collect();
    let has_video = |file: &AudioFile| videos.contains(&&file.locale);
    let base = parts.audio.iter().find(|file| has_video(file));
    let base = base.ok_or("The video belongs to none of them.")?;
    let base = Arc::new(Sound::of(&base.path).await?);
    for file in parts.audio.iter_mut().filter(|file| !has_video(file)) {
        let found = match Sound::of(&file.path).await {
            Ok(sound) => sync::offset(base.clone(), sound).await,
            Err(reason) => Err(reason),
        };
        let locale = &file.locale;
        match found {
            Ok(seconds) => {
                tracing::info!("The dub {locale} is moved by {seconds:.3} s");
                file.delay_ms = (seconds * 1000.0).round() as i64;
            }
            Err(reason) => tracing::warn!("The dub {locale} is not moved: {reason}"),
        }
    }
    Ok(())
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

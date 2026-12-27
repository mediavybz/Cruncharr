use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use serde_json::json;

use super::super::fetch::{Fetching, Order, Tracks};
use super::super::mux::{AudioFile, VideoFile};
use super::super::subtitles::Subtitle;
use super::super::{tools, MemoryBudget, News};
use super::*;
use crate::catalog::EpisodeVersion;
use crate::config::Config;
use crate::history::Choice;
use crate::sonarr::Identities;
use crate::test_support::crunchyroll::{season, FakeCrunchyroll, Show};
use crate::test_support::sonarr::{series, FakeSonarr};
use crate::test_support::StandIn;

const EPISODES: [(&str, &str); 2] = [
    ("E1", "An Adventure with Character 1"),
    ("E2", "An Adventure with Character 2"),
];

type Trouble = fn(&mut Tracks);

/// Gives one video and a dub in each language, made by FFmpeg if there is one.
struct FakeFetcher {
    has_ffmpeg: bool,
    orders: Arc<Mutex<Vec<Order>>>,
    loaded: Arc<AtomicUsize>,
    /// What goes wrong with the tracks.
    trouble: Arc<Mutex<Trouble>>,
}

/// One second that every version of FFmpeg can read: grey pictures or silence.
fn plain_track(name: &str) -> Vec<u8> {
    if name.starts_with("video") {
        let picture = [b"FRAME\n".as_slice(), &[128; 64 * 36 * 3 / 2]].concat();
        let header = b"YUV4MPEG2 W64 H36 F10:1 Ip A1:1 C420jpeg\n".to_vec();
        return [header, picture.repeat(10)].concat();
    }
    const RATE: u32 = 8000;
    let data = [128].repeat(RATE as usize);
    let format = [1u16, 1].map(u16::to_le_bytes).concat();
    let speed = [RATE, RATE].map(u32::to_le_bytes).concat();
    let sample = [1u16, 8].map(u16::to_le_bytes).concat();
    let size = (36 + RATE).to_le_bytes();
    let chunks: [&[u8]; 9] = [
        b"RIFF",
        &size,
        b"WAVEfmt ",
        &16u32.to_le_bytes(),
        &format,
        &speed,
        &sample,
        b"data",
        &RATE.to_le_bytes(),
    ];
    [chunks.concat(), data].concat()
}

impl Fetcher for FakeFetcher {
    fn fetch(&self, order: Order, _: Report) -> Fetching<'_> {
        self.orders.lock().unwrap().push(order.clone());
        Box::pin(async move {
            let video = tools::Probe {
                width: 64,
                height: 36,
                ..tools::Probe::default()
            };
            order.chosen.send(video).unwrap();
            tokio::time::sleep(Duration::from_millis(5)).await;
            self.loaded.fetch_add(1, Relaxed);
            let make = async |name: &str, source: &str| {
                let path = order.folder.join(name);
                if !self.has_ffmpeg {
                    std::fs::write(&path, plain_track(name)).unwrap();
                    return path;
                }
                let path_text = tools::text(&path);
                let args = ["-y", "-f", "lavfi", "-i", source, "-t", "1", &path_text];
                tools::run("ffmpeg", &args.map(String::from)).await.unwrap();
                path
            };
            let mut audio = Vec::new();
            let first = [order.episode.audio_locale.clone()];
            for locale in [first.as_slice(), &order.further_dubs].concat() {
                audio.push(AudioFile {
                    path: make(&format!("audio_{locale}.m4a"), "sine=440").await,
                    locale,
                    ..AudioFile::default()
                });
            }
            let video = make("video.mp4", "testsrc=size=64x36:rate=10").await;
            let mut tracks = Tracks {
                videos: vec![VideoFile {
                    path: video,
                    locale: "ja-JP".into(),
                }],
                audio,
                subtitles: vec![Subtitle {
                    locale: "en-US".into(),
                    address: "https://www.crunchyroll.com/subtitles".into(),
                    format: "ass".into(),
                    audio_locale: Some("ja-JP".into()),
                    ..Subtitle::default()
                }],
            };
            self.trouble.lock().unwrap()(&mut tracks);
            Ok(tracks)
        })
    }
}

struct Fixture {
    service: StandIn,
    crunchyroll: FakeCrunchyroll,
    sonarr: FakeSonarr,
    orders: Arc<Mutex<Vec<Order>>>,
    loaded: Arc<AtomicUsize>,
    trouble: Arc<Mutex<Trouble>>,
    app: Arc<Downloads>,
}

const SUBTITLES: &str =
    "[Script Info]\nScriptType: v4.00+\n\n[V4+ Styles]\nFormat: Name, Fontname\n\
    Style: Default,Arial\n\n[Events]\n\
    Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
    Dialogue: 0,0:00:00.10,0:00:00.90,Default,,0,0,0,,Hello\n";

/// Downloads into a folder of the test, without muxing, so that FFmpeg is not needed.
fn fixture(change: impl FnOnce(&mut Config)) -> Fixture {
    open(false, change)
}

fn open(has_ffmpeg: bool, change: impl FnOnce(&mut Config)) -> Fixture {
    let show = Show::new("SHOW", "The Example", vec![season("S1", 1, &EPISODES)]);
    let crunchyroll = FakeCrunchyroll::new(vec![show]);
    {
        let mut shows = crunchyroll.shows();
        shows.has_premium = true;
        for episode in &mut shows.list[0].seasons[0].episodes {
            episode["subtitle_locales"] = json!(["en-US"]);
            episode["versions"] = json!([
                {"audio_locale": "ja-JP", "guid": episode["id"], "original": true},
                {"audio_locale": "en-US", "guid": "DUB"},
            ]);
        }
    }
    let sonarr = FakeSonarr::default();
    let (first, second) = (crunchyroll.clone(), sonarr.clone());
    let service = StandIn::new(move |request| {
        if request.path == "/subtitles" {
            crate::test_support::Answer::ok(SUBTITLES)
        } else if request.path == "/gone" {
            crate::test_support::Answer::missing()
        } else if request.path.starts_with("/api/v3/") {
            second.answer(request)
        } else {
            first.answer(request)
        }
    });
    service.sign_in();
    service.sonarr();
    let output = service.dir.path().join("output");
    std::fs::create_dir(&output).unwrap();
    let settings = |config: &mut Config| {
        config.sonarr.enabled = false;
        config.download.output_dir = output.to_string_lossy().into_owned();
        config.download.skip_muxing = !has_ffmpeg;
        config.download.include_chapters = false;
        change(config);
        Ok(())
    };
    service.config.update(settings).unwrap();
    let config = service.config.clone();
    let session = service.session();
    let catalog = Arc::new(Catalog::new(service.http(), session.clone()));
    let known = Arc::new(Sonarr::new(config.clone()).unwrap());
    let history = service.history_with(known.clone(), catalog.clone());
    let identities = Arc::new(Identities::new(known.clone(), catalog.clone()));
    let requests = Requests::new(
        config.clone(),
        known.clone(),
        identities,
        catalog.clone(),
        history.clone(),
    );
    let orders = Arc::new(Mutex::new(Vec::new()));
    let loaded = Arc::new(AtomicUsize::new(0));
    let trouble: Arc<Mutex<Trouble>> = Arc::new(Mutex::new(|_| {}));
    let app = Downloads {
        http: service.http(),
        session,
        catalog,
        history,
        sonarr: known,
        requests: Arc::new(requests),
        presets: Arc::new(Presets::open(service.dir.path().join("presets"))),
        workload: Arc::new(Workload::new(config.clone(), MemoryBudget::default())),
        fetcher: Box::new(FakeFetcher {
            has_ffmpeg,
            orders: orders.clone(),
            loaded: loaded.clone(),
            trouble: trouble.clone(),
        }),
        refreshed: Mutex::default(),
        config,
    };
    Fixture {
        service,
        crunchyroll,
        sonarr,
        orders,
        loaded,
        trouble,
        app: Arc::new(app),
    }
}

async fn has_ffmpeg() -> bool {
    let found = tools::run("ffmpeg", &["-version".to_owned()]).await.is_ok();
    if !found {
        eprintln!("FFmpeg is not installed, so this is not checked");
    }
    found
}

fn queued(id: &str) -> Episode {
    Episode {
        id: id.into(),
        title: format!("An Adventure with Character {}", &id[1..]),
        series_title: "Unknown".into(),
        ..Episode::default()
    }
}

impl Fixture {
    async fn download(&self, episode: Episode) -> Result<Finished, Failed> {
        self.app
            .clone()
            .download(episode, Report::new(|_| {}))
            .await
    }

    /// The files in the output folder, with their folders.
    fn files(&self) -> Vec<String> {
        fn list(folder: &Path, files: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                match entry.path() {
                    path if path.is_dir() => list(&path, files),
                    path => files.push(path),
                }
            }
        }
        let output = self.service.dir.path().join("output");
        let mut files = Vec::new();
        list(&output, &mut files);
        let names = files.iter().map(|file| {
            let name = file.strip_prefix(&output).unwrap().to_string_lossy();
            name.replace('\\', "/")
        });
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    }

    fn fetched(&self) -> usize {
        self.orders.lock().unwrap().len()
    }

    fn save_download(&self, path: &Path, dubs: &[&str], subs: &[&str]) {
        let list = |locales: &[&str]| locales.iter().map(|l| l.to_string()).collect();
        let download = history::Download {
            episode_id: "E1".into(),
            series_id: "SHOW".into(),
            series_title: "The Example".into(),
            season_number: 1,
            episode_number: 1,
            audio_language: dubs[0].into(),
            audio_languages: list(dubs),
            subtitle_languages: list(subs),
            output_path: path.to_string_lossy().into_owned(),
            ..history::Download::default()
        };
        self.app.history.add_download(download).unwrap();
    }
}

const NAME: &str = "The Example/Season 01/The Example - S01E01";

#[tokio::test]
async fn an_episode_becomes_a_file_that_history_and_sonarr_know() {
    if !has_ffmpeg().await {
        return;
    }
    let fixture = open(true, |config| {
        config.sonarr.enabled = true;
        config.sonarr.use_sonarr_numbering = false;
        config.crunchyroll.mark_as_watched = true;
        config.download.soft_subs = vec!["en-US".into()];
    });
    fixture.sonarr.state().library = vec![series()];
    let steps = Arc::new(Mutex::new(Vec::new()));
    let heard = steps.clone();
    let report = Report::new(move |news| {
        heard.lock().unwrap().push(match news {
            News::Step(step) => step.doing,
            News::WorksIn(folder) => {
                assert!(folder.is_dir());
                "works in its folder".into()
            }
            News::Downloaded => "downloaded".into(),
        });
    });
    let finished = fixture.app.clone().download(queued("E1"), report).await;
    let finished = finished.unwrap();
    assert!(!finished.is_old);
    assert_eq!(finished.episode.series_title, "The Example");

    let files = fixture.files();
    assert_eq!(files.len(), 1, "nothing unfinished is left: {files:?}");
    assert!(
        files[0].starts_with(NAME) && files[0].ends_with("[36p].mkv"),
        "{files:?}"
    );
    let path = finished.path.unwrap();
    assert_eq!(tools::probe(&path).await.unwrap().height, 36);

    let downloads = fixture.app.history.downloads(0, 9).unwrap();
    assert_eq!(downloads[0].audio_languages, ["ja-JP"]);
    assert_eq!(downloads[0].subtitle_languages, ["en-US"]);
    assert_eq!(downloads[0].output_path, path.to_string_lossy());
    assert!(downloads[0].file_size_bytes > 0);
    let show = fixture.app.history.show("SHOW").unwrap().unwrap();
    assert!(show
        .episodes()
        .any(|episode| episode.id == "E1" && episode.was_downloaded));
    let requests = fixture.app.requests.status().await.unwrap();
    assert_eq!(requests[0].pending_imports.len(), 1);
    let watched = "/content/v2/discover/acct/mark_as_watched/E1".to_owned();
    assert!(fixture.service.paths().contains(&watched));

    let steps = steps.lock().unwrap();
    let position = |doing: &str| steps.iter().position(|step| step == doing).unwrap();
    assert!(position("downloaded") < position("Waiting for processing slot..."));
    assert_eq!(steps.last().unwrap(), "Complete");
}

#[tokio::test]
async fn every_dub_can_get_its_own_file() {
    if !has_ffmpeg().await {
        return;
    }
    let fixture = open(true, |config| {
        config.download.keep_dubs_separate = true;
        config.download.dl_video_once = false;
        config.download.mux_mp4 = true;
    });
    let episode = Episode {
        selected_dubs: Some(vec!["ja-JP".into(), "en-US".into()]),
        ..queued("E1")
    };
    let finished = fixture.download(episode).await.unwrap();
    let files = fixture.files();
    assert_eq!(files.len(), 2);
    assert!(files[0].ends_with("[36p].en-US.mp4") && files[1].ends_with("[36p].ja-JP.mp4"));
    // Both can be played, and the first stands for the download.
    let first = finished.path.unwrap();
    assert!(tools::probe(&first).await.unwrap().height == 36 && first.is_file());
    let recorded = fixture.app.history.downloads(0, 9).unwrap();
    assert_eq!(recorded[0].audio_languages.len(), 2);
}

#[tokio::test]
async fn a_file_that_cannot_be_encoded_is_kept() {
    if !has_ffmpeg().await {
        return;
    }
    let fixture = open(true, |config| {
        config.download.encode_enabled = true;
        config.download.encoding_preset = Some("Broken".into());
    });
    let missing = fixture.download(queued("E1")).await.unwrap_err();
    assert!(missing.reason.contains("preset is missing"));
    assert_eq!(fixture.fetched(), 0);

    let broken = Preset {
        preset_name: "Broken".into(),
        codec: "no_such_codec".into(),
        resolution: String::new(),
        frame_rate: String::new(),
        crf: -1,
        additional_parameters: Vec::new(),
    };
    fixture.app.presets.save(broken).unwrap();
    let failed = fixture.download(queued("E1")).await.unwrap_err();
    assert!(
        !failed.may_work_later && failed.reason.contains("with Broken:"),
        "{failed:?}"
    );
    let (_, kept) = failed.reason.split_once("preserved at ").unwrap();
    assert_eq!(tools::probe(Path::new(kept)).await.unwrap().height, 36);
    assert!(fixture.app.history.downloads(0, 9).unwrap().is_empty());
}

#[tokio::test]
async fn tracks_can_be_kept_as_they_are() {
    let fixture = fixture(|config| config.download.soft_subs = vec!["en-US".into()]);
    let finished = fixture.download(queued("E1")).await.unwrap();
    let files = fixture.files();
    let ends = [".audio_ja-JP.m4a", ".sub_en-US.ass", ".video.mp4"];
    assert_eq!(files.len(), ends.len());
    for (file, end) in files.iter().zip(ends) {
        assert!(file.starts_with(NAME) && file.ends_with(end), "{file}");
    }
    assert!(finished.path.unwrap().is_file());
}

#[tokio::test]
async fn only_the_user_of_a_premium_account_can_download() {
    let guest = fixture(|_| {});
    std::fs::remove_file(guest.service.dir.path().join("token_tv.json")).unwrap();
    // The session was opened before the file was removed, so it has to be ended too.
    guest.app.session.sign_out().await;
    let failed = guest.download(queued("E1")).await.unwrap_err();
    assert!(failed.reason.contains("Please log in") && !failed.may_work_later);

    let member = fixture(|_| {});
    member.crunchyroll.shows().has_premium = false;
    let failed = member.download(queued("E1")).await.unwrap_err();
    assert!(failed.reason.contains("Premium account is required") && !failed.may_work_later);
    assert_eq!(guest.fetched() + member.fetched(), 0);
}

#[tokio::test]
async fn a_sign_in_that_cannot_be_renewed_now_is_tried_again() {
    let fixture = fixture(|_| {});
    fixture.crunchyroll.shows().broken = vec!["/auth/v1/token".into()];
    fixture.app.session.renew(true).await;
    let failed = fixture.download(queued("E1")).await.unwrap_err();
    assert!(failed.may_work_later, "{failed:?}");
    assert!(failed.reason.contains("temporarily unavailable"));
}

#[tokio::test]
async fn a_missing_answer_about_the_account_does_not_mean_that_nobody_is_signed_in() {
    let fixture = fixture(|_| {});
    let answers = [&["/multiprofile", "/profile"][..], &["/subscriptions/acct"]];
    for missing in answers {
        fixture.crunchyroll.shows().broken = missing.iter().map(|&path| path.into()).collect();
        let failed = fixture.download(queued("E1")).await.unwrap_err();
        assert!(failed.may_work_later, "{failed:?}");
    }
    fixture.crunchyroll.shows().broken.clear();
    fixture.download(queued("E1")).await.unwrap();
}

#[tokio::test]
async fn a_download_that_is_there_already_is_not_repeated() {
    let fixture = fixture(|config| {
        config.download.soft_subs = vec!["en-US".into(), "de-DE".into()];
    });
    let path = fixture.service.dir.path().join("earlier.mkv");
    std::fs::write(&path, "video").unwrap();
    // There are no German subtitles, so they cannot be missing.
    fixture.save_download(&path, &["ja-JP"], &["en-US"]);
    let finished = fixture.download(queued("E1")).await.unwrap();
    assert!(finished.is_old);
    assert_eq!(finished.path, Some(path.clone()));
    assert_eq!(fixture.fetched(), 0);
    let show = fixture.app.history.show("SHOW").unwrap().unwrap();
    assert!(show
        .episodes()
        .any(|episode| episode.id == "E1" && episode.was_downloaded));

    let with_dub = Episode {
        selected_dubs: Some(vec!["en-US".into()]),
        ..queued("E1")
    };
    assert!(!fixture.download(with_dub).await.unwrap().is_old);
    std::fs::remove_file(&path).unwrap();
    assert!(!fixture.download(queued("E2")).await.unwrap().is_old);
    assert_eq!(fixture.fetched(), 2);
}

#[tokio::test]
async fn a_dub_is_noted_at_the_episode_that_history_lists() {
    let version = |guid: &str, original| EpisodeVersion {
        guid: guid.into(),
        original,
        season_guid: format!("SEASON-{guid}"),
        ..EpisodeVersion::default()
    };
    let dub = Episode {
        series_id: Some("SHOW".into()),
        season_id: Some("SEASON-DUB".into()),
        versions: Some(vec![version("DUB", false), version("episode:E1", true)]),
        ..queued("DUB")
    };
    let known = async |is_loaded: bool| {
        let fixture = fixture(|_| {});
        let history = &fixture.app.history;
        if is_loaded {
            history.refresh("SHOW", None).await.unwrap();
        }
        let languages = Languages {
            dubs: &["en-US".to_owned()],
            subs: &[],
        };
        let noted = fixture.app.note_in_history(&mut dub.clone(), languages);
        noted.unwrap();
        let show = history.show("SHOW").unwrap().unwrap();
        let seasons = show.seasons.iter().flat_map(|season| {
            let episodes = season.episodes.iter();
            episodes.map(|e| (season.id.clone(), e.id.clone(), e.was_downloaded))
        });
        seasons.collect::<Vec<_>>()
    };
    let listed = |season: &str, id: &str, is_there| (season.to_owned(), id.to_owned(), is_there);
    assert_eq!(
        known(true).await,
        [listed("S1", "E1", true), listed("S1", "E2", false)]
    );
    assert_eq!(
        known(false).await,
        [listed("SEASON-episode:E1", "E1", true)]
    );
}

#[tokio::test]
async fn an_unknown_file_is_never_overwritten() {
    let fixture = open(false, |config| {
        config.download.skip_muxing = false;
        config.download.filename = "${seriesTitle} ${episode}".into();
    });
    let folder = fixture
        .service
        .dir
        .path()
        .join("output/The Example/Season 01");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("The Example 01.mkv"), "mine").unwrap();
    let failed = fixture.download(queued("E1")).await.unwrap_err();
    assert!(
        failed.reason.starts_with("Output already exists at"),
        "{failed:?}"
    );
    assert!(!failed.may_work_later);
    assert_eq!(fixture.fetched(), 0);
    assert_eq!(fixture.files().len(), 1);
}

#[tokio::test]
async fn a_file_that_only_history_does_not_know_is_accepted_before_anything_is_loaded() {
    if !has_ffmpeg().await {
        return;
    }
    let fixture = open(true, |config| {
        config.download.soft_subs = vec!["en-US".into()];
        config.crunchyroll.mark_as_watched = true;
    });
    let path = fixture.download(queued("E1")).await.unwrap().path;
    fixture.app.history.remove("SHOW").unwrap();
    let watched = |path: &String| path.contains("mark_as_watched");
    let watched = || {
        fixture
            .service
            .paths()
            .iter()
            .filter(|path| watched(path))
            .count()
    };
    assert_eq!((fixture.loaded.load(Relaxed), watched()), (1, 1));

    let again = fixture.download(queued("E1")).await.unwrap();
    assert!(again.is_old && again.path == path);
    assert_eq!((fixture.loaded.load(Relaxed), watched()), (1, 1));
    let downloads = fixture.app.history.downloads(0, 9).unwrap();
    assert_eq!(downloads[0].audio_languages, ["ja-JP"]);
    assert_eq!(downloads[0].subtitle_languages, ["en-US"]);
    let show = fixture.app.history.show("SHOW").unwrap().unwrap();
    assert!(show.episodes().any(|e| e.id == "E1" && e.was_downloaded));

    let with_dub = Episode {
        selected_dubs: Some(vec!["ja-JP".into(), "en-US".into()]),
        ..queued("E1")
    };
    let failed = fixture.download(with_dub).await.unwrap_err();
    assert!(
        failed.reason.contains("it has no English audio."),
        "{failed:?}"
    );
    assert!(!failed.may_work_later);
    assert_eq!(fixture.loaded.load(Relaxed), 1);
}

#[tokio::test]
async fn tracks_that_nobody_can_watch_do_not_become_a_file() {
    let fixture = fixture(|_| {});
    let troubles: [(Trouble, &str); 4] = [
        (|tracks| tracks.videos.clear(), "sent no video"),
        (|tracks| tracks.audio.clear(), "sent no Japanese audio"),
        (
            |tracks| tracks.audio[0].locale = "en-US".into(),
            "sent no Japanese audio",
        ),
        (
            |tracks| tracks.audio[0].is_description = true,
            "sent no Japanese audio",
        ),
    ];
    for (trouble, reason) in troubles {
        *fixture.trouble.lock().unwrap() = trouble;
        let failed = fixture.download(queued("E1")).await.unwrap_err();
        assert!(failed.reason.contains(reason), "{failed:?}");
        assert!(failed.may_work_later);
    }
    if has_ffmpeg().await {
        *fixture.trouble.lock().unwrap() =
            |tracks| std::fs::write(&tracks.videos[0].path, "still encrypted").unwrap();
        let failed = fixture.download(queued("E1")).await.unwrap_err();
        assert!(failed.reason.contains("cannot be played"), "{failed:?}");
    }
    assert!(fixture.files().is_empty());
}

#[tokio::test]
async fn a_download_tells_which_languages_crunchyroll_did_not_give() {
    let fixture = fixture(|config| {
        config.download.soft_subs = vec!["en-US".into(), "de-DE".into()];
    });
    *fixture.trouble.lock().unwrap() = |tracks| {
        tracks.audio.retain(|file| file.locale == "ja-JP");
        tracks.subtitles.push(Subtitle {
            locale: "de-DE".into(),
            address: "https://www.crunchyroll.com/gone".into(),
            ..tracks.subtitles[0].clone()
        });
    };
    let episode = Episode {
        selected_dubs: Some(vec!["ja-JP".into(), "en-US".into()]),
        ..queued("E1")
    };
    let finished = fixture.download(episode).await.unwrap();
    let missing = finished.missing.unwrap();
    assert_eq!(missing, "English audio and German subtitles");
    let downloads = fixture.app.history.downloads(0, 9).unwrap();
    assert_eq!(downloads[0].audio_languages, ["ja-JP"]);
    assert_eq!(downloads[0].subtitle_languages, ["en-US"]);
}

#[tokio::test]
async fn an_episode_is_downloaded_with_what_is_known_if_there_are_no_newer_details() {
    let fixture = fixture(|_| {});
    let known = Episode {
        series_id: Some("SHOW".into()),
        subtitle_locales: vec!["en-US".into()],
        versions: Some(vec![EpisodeVersion {
            guid: "E1".into(),
            audio_locale: "ja-JP".into(),
            original: true,
            ..EpisodeVersion::default()
        }]),
        ..queued("E1")
    };
    fixture.crunchyroll.shows().broken = vec!["/episodes/E1".into()];
    let failed = fixture.download(queued("E1")).await.unwrap_err();
    assert!(failed.may_work_later, "{failed:?}");
    assert_eq!(fixture.fetched(), 0);

    fixture.download(known).await.unwrap();
    assert_eq!(fixture.fetched(), 1);
}

#[tokio::test]
async fn an_episode_can_be_downloaded_without_its_sound() {
    let fixture = fixture(|config| config.download.no_audio = true);
    *fixture.trouble.lock().unwrap() = |tracks| tracks.audio.clear();
    assert!(!fixture.download(queued("E1")).await.unwrap().is_old);
    let downloads = fixture.app.history.downloads(0, 9).unwrap();
    assert_eq!(downloads[0].audio_language, "ja-JP");
    assert!(downloads[0].audio_languages.is_empty());
    assert!(fixture.download(queued("E1")).await.unwrap().is_old);
}

#[tokio::test]
async fn a_download_that_is_stopped_while_it_is_muxed_leaves_nothing() {
    if !has_ffmpeg().await {
        return;
    }
    let fixture = open(true, |_| {});
    let muxes = Arc::new(tokio::sync::Notify::new());
    let seen = muxes.clone();
    let report = Report::new(move |news| {
        if matches!(news, News::Step(step) if step.doing.starts_with("Muxing")) {
            seen.notify_one();
        }
    });
    tokio::select! {
        result = fixture.app.clone().download(queued("E1"), report) => panic!("{result:?}"),
        () = muxes.notified() => {}
    }
    assert!(fixture.files().is_empty());
    assert!(fixture.app.history.downloads(0, 9).unwrap().is_empty());
}

#[tokio::test]
async fn an_episode_that_sonarr_has_is_not_downloaded() {
    let fixture = fixture(|config| config.sonarr.enabled = true);
    fixture.sonarr.state().library = vec![series()];
    fixture.sonarr.state().with_file.insert(101);
    let finished = fixture.download(queued("E1")).await.unwrap();
    assert!(finished.is_old && finished.path.is_none());
    assert_eq!(fixture.fetched(), 0);
}

#[tokio::test]
async fn an_episode_waits_until_sonarr_can_be_told_about_it() {
    let fixture = fixture(|config| {
        config.sonarr.enabled = true;
        config.sonarr.auto_add_series = true;
    });
    fixture.sonarr.state().library = vec![series()];
    fixture.sonarr.state().is_down = true;
    let failed = fixture.download(queued("E1")).await.unwrap_err();
    assert!(failed.may_work_later, "{failed:?}");
    assert_eq!(fixture.fetched(), 0);

    fixture.sonarr.state().is_down = false;
    fixture.app.sonarr.forget();
    fixture.download(queued("E1")).await.unwrap();
}

#[tokio::test]
async fn an_episode_waits_until_sonarr_can_tell_its_name() {
    let fixture = fixture(|config| {
        config.sonarr.enabled = true;
        config.sonarr.auto_add_series = false;
        config.sonarr.use_sonarr_numbering = true;
    });
    fixture.sonarr.state().library = vec![series()];
    fixture.app.history.refresh("SHOW", None).await.unwrap();
    let show = fixture.app.history.show("SHOW").unwrap().unwrap();
    assert!(show.episodes().all(|episode| episode.sonarr_id.is_some()));

    fixture.sonarr.state().is_down = true;
    fixture.app.sonarr.forget();
    let failed = fixture.download(queued("E1")).await.unwrap_err();
    assert!(failed.may_work_later, "{failed:?}");
    assert_eq!(fixture.fetched(), 0);

    fixture.sonarr.state().is_down = false;
    fixture.download(queued("E1")).await.unwrap();
}

#[tokio::test]
async fn an_episode_without_all_languages_can_be_refused() {
    let fixture = fixture(|config| {
        config.download.download_only_with_all_selected_dubsub = true;
        config.download.soft_subs = vec!["fr-FR".into()];
        config.download.dub_languages = vec!["ja-JP".into()];
    });
    let failed = fixture.download(queued("E1")).await.unwrap_err();
    assert!(
        failed.reason.ends_with("(missing subs: fr-FR)"),
        "{failed:?}"
    );
    assert_eq!(fixture.fetched(), 0);
}

#[tokio::test]
async fn a_show_that_the_user_keeps_out_of_sonarr_is_only_downloaded() {
    let fixture = fixture(|config| {
        config.sonarr.enabled = true;
        config.sonarr.auto_add_series = true;
    });
    fixture.sonarr.state().library = vec![series()];
    let history = &fixture.app.history;
    history.refresh("SHOW", None).await.unwrap();
    history.choose_series("SHOW", Choice::Nothing).unwrap();
    let finished = fixture.download(queued("E1")).await.unwrap();
    assert!(!finished.is_old);
    assert!(fixture.sonarr.state().writes.is_empty());
}

use super::*;

fn audio(name: &str, locale: &str, is_description: bool) -> AudioFile {
    AudioFile {
        path: name.into(),
        locale: locale.into(),
        is_description,
        delay_ms: 0,
    }
}

fn subtitle(name: &str, locale: &str, is_closed_caption: bool, is_signs: bool) -> SubtitleFile {
    SubtitleFile {
        path: name.into(),
        locale: locale.into(),
        is_closed_caption,
        is_signs,
    }
}

fn parts() -> Parts {
    Parts {
        videos: vec![VideoFile {
            path: "video.mp4".into(),
            locale: "ja-JP".into(),
        }],
        audio: vec![
            audio("ad.m4a", "en-US", true),
            audio("en.m4a", "en-US", false),
            audio("ja.m4a", "ja-JP", false),
        ],
        subtitles: vec![
            subtitle("cc.ass", "en-US", true, false),
            subtitle("signs.ass", "en-US", false, true),
            subtitle("es.ass", "es-419", false, false),
            subtitle("en.ass", "en-US", false, false),
        ],
        ..Parts::default()
    }
}

fn settings() -> Download {
    let list = |locales: [&str; 2]| locales.map(String::from).to_vec();
    Download {
        dub_languages: list(["ja-JP", "en-US"]),
        soft_subs: list(["en-US", "es-419"]),
        ..Download::default()
    }
}

/// The options for each file that mkvmerge gets.
fn by_file(settings: &Download, parts: &Parts) -> Vec<(String, String)> {
    let folder = tempfile::tempdir().unwrap();
    let mut parts = parts.clone();
    parts.sort(settings);
    let mux = Mux {
        parts: &parts,
        first_dub: "en-US",
        settings,
        folder: folder.path(),
    };
    let args = mux.mkvmerge_arguments(Path::new("out.mkv")).unwrap();
    let mut files = Vec::new();
    let mut options = Vec::new();
    for arg in &args[2..] {
        let is_file = [".mp4", ".m4a", ".ass"]
            .iter()
            .any(|end| arg.ends_with(end));
        match is_file {
            true => files.push((arg.clone(), std::mem::take(&mut options).join(" "))),
            false => options.push(arg.as_str()),
        }
    }
    files
}

fn options<'a>(files: &'a [(String, String)], name: &str) -> &'a str {
    &files.iter().find(|(file, _)| file == name).unwrap().1
}

#[test]
fn tracks_follow_the_order_in_the_settings() {
    let files = by_file(&settings(), &parts());
    let names: Vec<_> = files.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "video.mp4",
            "ja.m4a",
            "en.m4a",
            "ad.m4a",
            "en.ass",
            "signs.ass",
            "cc.ass",
            "es.ass"
        ]
    );
}

#[test]
fn a_description_is_marked_and_never_the_first_choice() {
    let files = by_file(&settings(), &parts());
    assert_eq!(
        options(&files, "ad.m4a"),
        "--audio-tracks 0 --no-video --track-name 0:English [AD] --language 0:eng \
         --default-track 0:no --visual-impaired-flag 0:yes"
    );
    assert!(options(&files, "en.m4a").contains("--default-track 0:yes"));
    assert!(options(&files, "ja.m4a").contains("--default-track 0:no"));
}

#[test]
fn one_subtitle_is_shown_without_being_asked() {
    let shown = |settings: &Download, parts: &Parts| {
        let files = by_file(settings, parts);
        let shown = files.iter().filter(|(name, options)| {
            name.ends_with(".ass") && options.contains("--default-track 0:yes")
        });
        shown.map(|(name, _)| name.clone()).collect::<Vec<_>>()
    };
    assert_eq!(shown(&settings(), &parts()), ["en.ass"]);
    let signs = Download {
        mux_default_sub_signs: true,
        ..settings()
    };
    assert_eq!(shown(&signs, &parts()), ["signs.ass"]);
    let mut without_signs = parts();
    without_signs.subtitles.retain(|file| !file.is_signs);
    assert_eq!(shown(&signs, &without_signs), ["en.ass"]);
}

#[test]
fn subtitles_are_named_and_marked_by_their_kind() {
    let settings = Download {
        cc_subs_muxing_flag: true,
        signs_subs_as_forced: true,
        ..settings()
    };
    let files = by_file(&settings, &parts());
    let is_like = |name, title: &str, flag: &str| {
        let options = options(&files, name);
        assert!(options.contains(&format!("--track-name 0:{title} --language")));
        assert!(options.ends_with(flag), "{options}");
    };
    is_like("cc.ass", "English CC", "--hearing-impaired-flag 0:yes");
    is_like("signs.ass", "English Signs", "--forced-display-flag 0:yes");
    is_like("es.ass", "Latin American Spanish", "--default-track 0:no");

    let without = Download {
        mux_skip_subs: true,
        ..settings
    };
    let files = by_file(&without, &parts());
    assert!(files.iter().all(|(name, _)| !name.ends_with(".ass")));
}

#[test]
fn text_with_quotes_stays_in_one_argument() {
    let folder = tempfile::tempdir().unwrap();
    let settings = Download {
        video_title: Some(r#"The "Best" Show"#.into()),
        mux_mkvmerge: vec!["--engage 'keep last'".into()],
        mux_ffmpeg: vec!["-movflags +faststart".into()],
        ..settings()
    };
    let parts = Parts {
        description: Some("Cats & <dogs>".into()),
        ..parts()
    };
    let mux = Mux {
        parts: &parts,
        first_dub: "ja-JP",
        settings: &settings,
        folder: folder.path(),
    };
    let args = mux.mkvmerge_arguments(Path::new("out.mkv")).unwrap();
    let has = |args: &[String], wanted: [&str; 2]| args.windows(2).any(|pair| *pair == wanted);
    assert!(has(&args, ["--title", r#"The "Best" Show"#]));
    assert!(has(&args, ["--engage", "keep last"]));
    let tags = std::fs::read_to_string(folder.path().join("description.xml")).unwrap();
    assert!(tags.contains("<String>Cats &amp; &lt;dogs&gt;</String>"));

    let args = mux.ffmpeg_arguments(Path::new("out.mp4")).unwrap();
    assert!(has(&args, ["-metadata", r#"title=The "Best" Show"#]));
    assert!(has(&args, ["-metadata", "comment=Cats & <dogs>"]));
    assert_eq!(
        args[args.len() - 3..],
        ["-movflags", "+faststart", "out.mp4"]
    );
}

/// Needs FFmpeg, which the image contains.
#[tokio::test]
async fn the_real_programs_make_files_with_all_tracks() {
    let folder = tempfile::tempdir().unwrap();
    let at = |name: &str| folder.path().join(name);
    let make = async |source: &str, name: &str| {
        let args = [
            "-y",
            "-f",
            "lavfi",
            "-i",
            source,
            "-t",
            "1",
            &text(&at(name)),
        ];
        tools::run("ffmpeg", &args.map(String::from)).await
    };
    if make("testsrc=size=64x36:rate=10", "video.mp4")
        .await
        .is_err()
    {
        eprintln!("FFmpeg is not installed, so this is not checked");
        return;
    }
    make("sine=440", "en.m4a").await.unwrap();
    make("sine=880", "ad.m4a").await.unwrap();
    let subtitle_text =
        "[Script Info]\nScriptType: v4.00+\n\n[V4+ Styles]\nFormat: Name, Fontname\n\
        Style: Default,Arial\n\n[Events]\n\
        Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
        Dialogue: 0,0:00:00.10,0:00:00.90,Default,,0,0,0,,Hello\n";
    std::fs::write(at("en.ass"), subtitle_text).unwrap();
    let parts = Parts {
        videos: vec![VideoFile {
            path: at("video.mp4"),
            locale: "ja-JP".into(),
        }],
        audio: vec![
            AudioFile {
                delay_ms: 200,
                ..audio(&text(&at("en.m4a")), "en-US", false)
            },
            audio(&text(&at("ad.m4a")), "en-US", true),
        ],
        subtitles: vec![subtitle(&text(&at("en.ass")), "en-US", false, false)],
        chapters: vec![Chapter {
            start_ms: 0,
            title: "Episode".into(),
        }],
        description: Some("Tea & <cakes>".into()),
        ..Parts::default()
    };
    let settings = settings();
    let mux = Mux {
        parts: &parts,
        first_dub: "en-US",
        settings: &settings,
        folder: folder.path(),
    };
    let by_ffmpeg = mux.ffmpeg_arguments(&at("ffmpeg.mkv")).unwrap();
    tools::run("ffmpeg", &by_ffmpeg).await.unwrap();
    mux.write(&at("out.mp4")).await.unwrap();
    let mut names = vec!["ffmpeg.mkv", "out.mp4"];
    match tools::run("mkvmerge", &["--version".to_owned()]).await {
        Ok(_) => {
            mux.with_mkvmerge(&at("mkvmerge.mkv")).await.unwrap();
            names.push("mkvmerge.mkv");
        }
        Err(_) => eprintln!("MKVToolNix is not installed, so this is not checked"),
    }
    for name in names {
        let args = [
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type:stream_tags=title,language:format_tags:chapter_tags=title",
            "-show_chapters",
            "-of",
            "compact",
            &text(&at(name)),
        ];
        let shown = tools::run("ffprobe", &args.map(String::from))
            .await
            .unwrap();
        let shown = String::from_utf8(shown.stdout).unwrap();
        let count = |kind: &str| shown.matches(&format!("codec_type={kind}")).count();
        assert_eq!(count("video"), 1, "{shown}");
        assert_eq!(count("audio"), 2, "{shown}");
        assert_eq!(count("subtitle"), 1, "{shown}");
        assert!(shown.contains("title=Episode"), "{shown}");
        assert!(shown.contains("language=eng"), "{shown}");
        assert!(shown.contains("Tea & <cakes>"), "{shown}");
    }
    mux.write(&at("out.mp3")).await.unwrap();
    assert!(tools::probe(&at("out.mp3")).await.unwrap().seconds > 0.9);
}

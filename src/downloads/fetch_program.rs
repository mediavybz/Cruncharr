//! Lets a program of its own load the tracks from Crunchyroll: `cruncharr-fetcher`, started once
//! per download. Both sides send one JSON object per line. The program has no sign-in; it asks
//! for a token whenever it is about to use one.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::UnboundedSender;

use super::tools::{self, Priority, Probe};
use super::{Failed, Fetcher, Fetching, Order, Report, Step, Tracks};
use crate::config::{Config, ConfigStore};
use crate::crunchyroll::Session;

pub struct FetchProgram {
    program: PathBuf,
    config: Arc<ConfigStore>,
    session: Arc<Session>,
}

/// What the program says. Every line has exactly one of these.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Message {
    Step(Step),
    Video(Probe),
    NeedsToken(serde::de::IgnoredAny),
    Tracks(Tracks),
    Failed(Failed),
}

impl FetchProgram {
    /// Looks in the folder `fetcher` beside this app, or where `CRUNCHARR_FETCHER` says.
    pub fn find(config: Arc<ConfigStore>, session: Arc<Session>) -> Option<Self> {
        let given = std::env::var_os("CRUNCHARR_FETCHER").map(PathBuf::from);
        let program = given.or_else(|| {
            let name = format!("cruncharr-fetcher{}", std::env::consts::EXE_SUFFIX);
            let app = std::env::current_exe().ok()?;
            Some(app.parent()?.join("fetcher").join(name))
        })?;
        program.is_file().then_some(Self {
            program,
            config,
            session,
        })
    }

    async fn run(&self, order: Order, report: Report) -> Result<Tracks, Failed> {
        let broken = |error| Failed::for_now(format!("Videos cannot be loaded: {error}"));
        let mut command = tools::command(&tools::text(&self.program), &[], Priority::Low);
        #[cfg(unix)]
        command.process_group(0);
        let mut process = command.stdin(Stdio::piped()).spawn().map_err(broken)?;
        #[cfg(unix)]
        let _group = tools::Group::of(&process);
        let channels = (
            process.stdin.take(),
            process.stdout.take(),
            process.stderr.take(),
        );
        let (Some(input), Some(output), Some(log)) = channels else {
            unreachable!("all three were asked for");
        };
        tokio::spawn(pass_on(BufReader::new(log)));
        let chosen = order.chosen.clone();
        let order = self.describe(order).map_err(Failed::for_good)?;
        self.converse(order, BufReader::new(output), input, &report, &chosen)
            .await
            .map_err(broken)?
    }

    /// The program gets no settings that it does not need, above all no other passwords.
    fn describe(&self, order: Order) -> Result<Value, String> {
        let now = self.config.get();
        let settings = Config {
            download: order.settings,
            proxy: now.proxy.clone(),
            flare_solverr: now.flare_solverr.clone(),
            ..Config::default()
        };
        Ok(json!({
            "episode": order.episode,
            "versionId": order.version_id,
            "furtherDubs": order.further_dubs,
            "subtitles": order.subtitles,
            "settings": settings.to_yaml()?,
            "folder": order.folder,
        }))
    }

    async fn converse(
        &self,
        order: Value,
        output: impl AsyncBufRead + Unpin,
        mut input: impl AsyncWrite + Unpin,
        report: &Report,
        chosen: &UnboundedSender<Probe>,
    ) -> std::io::Result<Result<Tracks, Failed>> {
        send(&mut input, &order).await?;
        let mut lines = output.lines();
        while let Some(line) = lines.next_line().await? {
            match serde_json::from_str(&line)? {
                Message::Step(step) => report.step(step),
                // Nobody listens once the download is stopped.
                Message::Video(probe) => _ = chosen.send(probe),
                Message::NeedsToken(_) => send(&mut input, &self.access().await).await?,
                Message::Tracks(tracks) => return Ok(Ok(tracks)),
                Message::Failed(failed) => return Ok(Err(failed)),
            }
        }
        Err(std::io::Error::other("the program ended without a result"))
    }

    async fn access(&self) -> Value {
        match self.session.account().await {
            Some(account) => json!({
                "accessToken": account.access_token,
                "accountId": account.account_id,
                "endpoint": account.client.endpoint,
                "userAgent": account.client.user_agent,
            }),
            None => json!({}),
        }
    }
}

impl Fetcher for FetchProgram {
    fn fetch(&self, order: Order, report: Report) -> Fetching<'_> {
        Box::pin(self.run(order, report))
    }
}

async fn send(input: &mut (impl AsyncWrite + Unpin), message: &Value) -> std::io::Result<()> {
    input.write_all(format!("{message}\n").as_bytes()).await?;
    input.flush().await
}

/// Writes what the program logs into the log of this app.
async fn pass_on(log: impl AsyncBufRead + Unpin) {
    let mut lines = log.lines();
    while let Ok(Some(line)) = lines.next_line().await {
        match line.split_once(": ") {
            Some(("Debug", text)) => tracing::debug!("{text}"),
            Some(("Information", text)) => tracing::info!("{text}"),
            Some(("Warning", text)) => tracing::warn!("{text}"),
            Some(("Error" | "Critical", text)) => tracing::error!("{text}"),
            _ => tracing::error!("{line}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use tokio::sync::mpsc::unbounded_channel;

    use super::super::mux::AudioFile;
    use super::super::News;
    use super::*;
    use crate::config::Download;
    use crate::test_support::crunchyroll::FakeCrunchyroll;
    use crate::test_support::sonarr::FakeSonarr;
    use crate::test_support::StandIn;

    fn program(service: &StandIn) -> FetchProgram {
        FetchProgram {
            program: PathBuf::new(),
            config: service.config.clone(),
            session: service.session(),
        }
    }

    fn service() -> StandIn {
        StandIn::with(&FakeCrunchyroll::new(Vec::new()), &FakeSonarr::default())
    }

    /// Lets the program say these lines, and returns the result, all steps and what it was sent.
    async fn talk(
        service: &StandIn,
        lines: &[&str],
    ) -> (
        std::io::Result<Result<Tracks, Failed>>,
        Vec<Step>,
        Vec<Value>,
    ) {
        let steps = Arc::new(Mutex::new(Vec::new()));
        let seen = steps.clone();
        let report = Report::new(move |news| {
            if let News::Step(step) = news {
                seen.lock().unwrap().push(step);
            }
        });
        let said = lines.join("\n");
        let mut sent = Vec::new();
        let (chosen, mut videos) = unbounded_channel();
        let result = program(service)
            .converse(
                json!({"versionId": "E1"}),
                said.as_bytes(),
                &mut sent,
                &report,
                &chosen,
            )
            .await;
        if said.contains("video\":") {
            assert_eq!(videos.recv().await.unwrap().quality(), 1080);
        }
        let sent = String::from_utf8(sent).unwrap();
        let sent = sent.lines().map(|line| serde_json::from_str(line).unwrap());
        let steps = steps.lock().unwrap().clone();
        (result, steps, sent.collect())
    }

    #[tokio::test]
    async fn the_program_gets_a_token_and_gives_tracks() {
        let service = service();
        service.sign_in();
        let (result, steps, sent) = talk(
            &service,
            &[
                r#"{"needsToken":true}"#,
                r#"{"video":{"width":1920,"height":816}}"#,
                r#"{"step":{"percent":40.5,"doing":"Loading","bytesPerSecond":1000,"secondsLeft":3.5}}"#,
                r#"{"tracks":{"videos":[],"audio":[{"path":"a.m4a","locale":"ja-JP","isDescription":true}],"subtitles":[{"locale":"en-US","address":"https://x","format":"ass","isClosedCaption":false,"audioLocale":null}]}}"#,
            ],
        )
        .await;
        let tracks = result.unwrap().unwrap();
        assert_eq!(
            tracks.audio,
            [AudioFile {
                path: "a.m4a".into(),
                locale: "ja-JP".into(),
                is_description: true,
                delay_ms: 0,
            }]
        );
        assert_eq!(tracks.subtitles[0].address, "https://x");
        assert_eq!(steps.len(), 1);
        assert_eq!((steps[0].percent, steps[0].bytes_per_second), (40.5, 1000));
        assert_eq!(sent[0], json!({"versionId": "E1"}));
        assert_eq!(sent[1]["accountId"], "acct");
        assert!(sent[1]["accessToken"].is_string());
        assert!(sent[1]["endpoint"].is_string());
    }

    #[tokio::test]
    async fn without_a_sign_in_the_program_is_told_so() {
        let (_, _, sent) = talk(&service(), &[r#"{"needsToken":true}"#]).await;
        assert_eq!(sent[1], json!({}));
    }

    #[tokio::test]
    async fn failures_keep_their_reason() {
        let service = service();
        let line = r#"{"failed":{"reason":"Too many streams","mayWorkLater":true}}"#;
        let (result, ..) = talk(&service, &[line]).await;
        assert_eq!(result.unwrap(), Err(Failed::for_now("Too many streams")));
        let (result, ..) = talk(&service, &[]).await;
        assert!(result.is_err());
        let (result, ..) = talk(&service, &["Something else"]).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn the_program_does_not_learn_other_secrets() {
        let service = service();
        let change = |config: &mut Config| {
            config.crunchyroll.password = "secret word".into();
            config.sonarr.api_key = Some("secret key".into());
            config.proxy.host = Some("proxy.example".into());
            Ok(())
        };
        service.config.update(change).unwrap();
        let order = Order {
            episode: Default::default(),
            version_id: "E1".into(),
            further_dubs: Vec::new(),
            subtitles: Vec::new(),
            settings: Download {
                quality_video: "720".into(),
                ..Download::default()
            },
            folder: "work".into(),
            chosen: unbounded_channel().0,
        };
        let told = program(&service).describe(order).unwrap().to_string();
        assert!(!told.contains("secret"));
        assert!(told.contains("proxy.example") && told.contains("720"));
    }

    /// The real program against a proxy that does not exist, so nothing leaves this computer.
    #[tokio::test]
    #[ignore = "needs CRUNCHARR_FETCHER, the path of cruncharr-fetcher"]
    async fn the_real_program_understands_an_order() {
        let service = service();
        service.sign_in();
        let session = service.session();
        assert!(session.account().await.is_some());
        let change = |config: &mut Config| {
            config.proxy.enabled = true;
            config.proxy.host = Some("127.0.0.1".into());
            config.proxy.port = 9;
            Ok(())
        };
        service.config.update(change).unwrap();
        let program = FetchProgram::find(service.config.clone(), session);
        let steps = Arc::new(Mutex::new(Vec::new()));
        let seen = steps.clone();
        let report = Report::new(move |news| {
            if let News::Step(step) = news {
                seen.lock().unwrap().push(step.doing);
            }
        });
        let order = Order {
            episode: crate::catalog::Episode {
                id: "E1".into(),
                audio_locale: "ja-JP".into(),
                ..Default::default()
            },
            version_id: "E1".into(),
            further_dubs: Vec::new(),
            subtitles: vec!["en-US".into()],
            settings: Download::default(),
            folder: service.dir.path().join("work"),
            chosen: unbounded_channel().0,
        };
        let failed = program.unwrap().fetch(order, report).await.unwrap_err();
        assert!(failed.may_work_later, "{failed:?}");
        let steps = steps.lock().unwrap();
        assert!(
            steps.iter().any(|step| step.contains("playback")),
            "{steps:?} {failed:?}"
        );
    }
}

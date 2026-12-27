use std::future::IntoFuture;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use cruncharr::api::{self, AppState, Guards, LegacyApp};
use cruncharr::calendar::Calendar;
use cruncharr::config::{self, ConfigStore};
use cruncharr::crunchyroll::{Catalog, Session};
use cruncharr::downloads::{Downloads, FetchProgram, Fetcher, MemoryBudget, NoFetcher, Workload};
use cruncharr::encoding::Presets;
use cruncharr::history::History;
use cruncharr::http::Http;
use cruncharr::images::ImageCache;
use cruncharr::language_prefs::LanguagePrefs;
use cruncharr::logs::LogStore;
use cruncharr::notifications::Notifier;
use cruncharr::queue::Queue;
use cruncharr::requests::{Holds, Requests};
use cruncharr::scheduler::{Scheduler, Services};
use cruncharr::sonarr::{Identities, Library, Sonarr};
use cruncharr::updates::{Updates, CURRENT_VERSION};
use cruncharr::webhook::WebhookSender;
use tokio::time::MissedTickBehavior;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

/// How long requests may take once the app was told to stop.
const LAST_ANSWERS: Duration = Duration::from_secs(3);
const BETWEEN_ROUNDS: Duration = Duration::from_secs(10);

#[tokio::main]
async fn main() {
    let logs = LogStore::default();
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with(tracing_subscriber::fmt::layer())
        .with(logs.clone())
        .init();
    if let Err(error) = run(logs).await {
        tracing::error!("Cruncharr cannot start: {error}");
        std::process::exit(1);
    }
}

async fn run(logs: LogStore) -> Result<(), Box<dyn std::error::Error>> {
    let config = Arc::new(ConfigStore::open(config::default_path()));
    if let Some(error) = config.load_error() {
        tracing::error!("{error}");
    }
    let folder = config.dir().to_owned();
    std::fs::create_dir_all(&folder)?;
    follow_log_setting(config.clone(), logs.clone());

    let webhooks = WebhookSender::new()?;
    let notifier = Arc::new(Notifier::new(config.clone(), webhooks.clone()));
    let http = Arc::new(Http::new(config.clone())?);
    let session = Arc::new(Session::open(
        config.clone(),
        http.clone(),
        notifier.clone(),
    ));
    let catalog = Arc::new(Catalog::new(http.clone(), session.clone()));

    let sonarr = Arc::new(Sonarr::new(config.clone())?);
    let identities = Arc::new(Identities::new(sonarr.clone(), catalog.clone()));
    let history = Arc::new(History::new(
        config.clone(),
        sonarr.clone(),
        identities.clone(),
        catalog.clone(),
    ));
    let requests = Arc::new(Requests::new(
        config.clone(),
        sonarr.clone(),
        identities.clone(),
        catalog.clone(),
        history.clone(),
    ));

    let presets = Arc::new(Presets::open(folder.join("encoding-presets")));
    let workload = Arc::new(Workload::new(config.clone(), MemoryBudget::default()));
    let fetcher: Box<dyn Fetcher> = match FetchProgram::find(config.clone(), session.clone()) {
        Some(program) => Box::new(program),
        None => {
            tracing::warn!("Videos cannot be loaded: the program for it is missing");
            Box::new(NoFetcher)
        }
    };
    let downloads = Arc::new(Downloads {
        config: config.clone(),
        http: http.clone(),
        session: session.clone(),
        catalog: catalog.clone(),
        history: history.clone(),
        sonarr: sonarr.clone(),
        requests: requests.clone(),
        presets: presets.clone(),
        workload: workload.clone(),
        fetcher,
        refreshed: Default::default(),
    });
    let queue = Arc::new(Queue::open(
        config.clone(),
        downloads,
        notifier.clone(),
        workload.clone(),
    ));
    let holds = Holds::new(config.clone(), sonarr.clone(), history.clone());
    let updates = Arc::new(Updates::default());
    let scheduler = Arc::new(Scheduler::open(Services {
        config: config.clone(),
        session: session.clone(),
        catalog: catalog.clone(),
        history: history.clone(),
        queue: queue.clone(),
        requests: requests.clone(),
        notifier: notifier.clone(),
    }));

    let state = AppState {
        logs,
        languages: Arc::new(LanguagePrefs::open(folder.join("language_prefs.json"))),
        presets,
        images: Arc::new(ImageCache::new(folder.join("imgcache"))?),
        webhooks,
        session: session.clone(),
        calendar: Arc::new(Calendar::new(
            config.clone(),
            http,
            catalog.clone(),
            history.clone(),
        )),
        library: Arc::new(Library::new(
            sonarr.clone(),
            identities,
            catalog.clone(),
            folder.join("sonarr-library-identities.json"),
        )),
        history,
        sonarr,
        requests: requests.clone(),
        queue: queue.clone(),
        scheduler: scheduler.clone(),
        workload,
        updates: updates.clone(),
        catalog,
        config: config.clone(),
    };
    let guards = Guards::from_env();
    if !guards.has_api_key() {
        tracing::warn!(
            "CRUNCHARR_API_KEY is not set: anyone who can reach this port can read and change \
             settings. Set it (and AllowedHosts) if the app is reachable beyond a trusted network."
        );
    }

    let legacy = LegacyApp::from_env();
    if legacy.is_none() {
        tokio::spawn(async move { updates.keep_checking(config, notifier).await });
        tokio::spawn(async move {
            // The first check needs to know who is signed in.
            session.start().await;
            scheduler.keep_up().await;
        });
        tokio::spawn(queue.clone().run());
        tokio::spawn(keep_sonarr_informed(queue, holds, requests));
    }
    let app = api::router(state, guards, legacy);
    let listener = tokio::net::TcpListener::bind(listen_address()?).await?;
    tracing::info!(
        "Cruncharr {} listening on {}",
        CURRENT_VERSION,
        listener.local_addr()?
    );
    let (stopping, stopped) = tokio::sync::oneshot::channel();
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        stop_requested().await;
        let _ = stopping.send(());
    });
    tokio::select! {
        result = server.into_future() => result?,
        // A page that follows the queue keeps its connection open for good.
        () = async {
            let _ = stopped.await;
            tokio::time::sleep(LAST_ANSWERS).await;
        } => {}
    }
    Ok(())
}

/// Keeps Sonarr from fetching what is downloaded here, and hands over what is finished.
async fn keep_sonarr_informed(queue: Arc<Queue>, holds: Holds, requests: Arc<Requests>) {
    let mut rounds = tokio::time::interval(BETWEEN_ROUNDS);
    rounds.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        rounds.tick().await;
        let held = match requests.importing().await {
            Ok(importing) => holds.update(queue.expected(), importing).await,
            Err(error) => Err(error),
        };
        if let Err(error) = held {
            tracing::warn!("Episodes in Sonarr will be held or released later: {error}");
        }
        if let Err(error) = requests.synchronize().await {
            tracing::warn!("Sonarr requests will be tried again: {error}");
        }
    }
}

/// Copies the log to a file for as long as that setting is on.
fn follow_log_setting(config: Arc<ConfigStore>, logs: LogStore) {
    let mut changes = config.subscribe();
    logs.write_to_file(config.get().log_mode, config.dir());
    tokio::spawn(async move {
        while changes.changed().await.is_ok() {
            logs.write_to_file(config.get().log_mode, config.dir());
        }
    });
}

/// `WEB_HOST` and `WEB_PORT`, or the port in the address that earlier containers were given.
fn listen_address() -> Result<String, String> {
    let given = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
    };
    let host = given("WEB_HOST").unwrap_or_else(|| {
        if cfg!(windows) {
            "127.0.0.1"
        } else {
            "0.0.0.0"
        }
        .into()
    });
    let earlier = given("ASPNETCORE_URLS")
        .and_then(|address| Some(address.trim_end_matches('/').rsplit_once(':')?.1.to_owned()));
    let port = given("WEB_PORT")
        .or(earlier)
        .unwrap_or_else(|| "8585".into());
    let port: u16 = port
        .trim()
        .parse()
        .map_err(|_| format!("{port} is not a valid port number"))?;
    Ok(format!("{host}:{port}"))
}

async fn stop_requested() {
    let interrupted = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut terminated) => tokio::select! {
                _ = interrupted => {}
                _ = terminated.recv() => {}
            },
            Err(_) => interrupted.await,
        }
    }
    #[cfg(not(unix))]
    interrupted.await;
    tracing::info!("Stopping");
}

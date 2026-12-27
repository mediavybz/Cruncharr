//! The web server and everything that runs beside it.

use std::error::Error;
use std::future::IntoFuture;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::time::MissedTickBehavior;

use crate::api::{self, AppState, Guards};
use crate::calendar::Calendar;
use crate::config::{self, ConfigStore};
use crate::downloads::remove_leftovers;
use crate::images::ImageCache;
use crate::language_prefs::LanguagePrefs;
use crate::logs::LogStore;
use crate::parts::Parts;
use crate::queue::Queue;
use crate::requests::Holds;
use crate::scheduler::{Scheduler, Services};
use crate::sonarr::Library;
use crate::updates::CURRENT_VERSION;

/// How long requests may take once the app was told to stop.
const LAST_ANSWERS: Duration = Duration::from_secs(3);
const BETWEEN_ROUNDS: Duration = Duration::from_secs(10);
/// How long Sonarr may take to import the last files before the app stops on its own. Held
/// episodes are only released after ten minutes.
const LAST_IMPORTS: Duration = Duration::from_secs(15 * 60);

pub async fn run(logs: LogStore) -> Result<(), Box<dyn Error>> {
    let config = Arc::new(ConfigStore::open(config::default_path()));
    if let Some(error) = config.load_error() {
        tracing::error!("{error}");
    }
    std::fs::create_dir_all(config.dir())?;
    follow_log_setting(config.clone(), logs.clone());

    let state = assemble(config.clone(), logs)?;
    let guards = Guards::from_env();
    if !guards.has_api_key() {
        tracing::warn!(
            "CRUNCHARR_API_KEY is not set: anyone who can reach this port can read and change \
             settings. Set it (and AllowedHosts) if the app is reachable beyond a trusted network."
        );
    }

    let AppState {
        updates, notifier, ..
    } = state.clone();
    let settings = config.clone();
    tokio::spawn(async move { updates.keep_checking(settings, notifier).await });
    let AppState {
        session,
        scheduler,
        queue,
        ..
    } = state.clone();
    tokio::spawn(async move {
        // Downloads and the first check need to know who is signed in.
        let settings = config.get();
        let cleaned = tokio::task::spawn_blocking(move || remove_leftovers(&settings.download));
        let _ = tokio::join!(session.start(), cleaned);
        tokio::spawn(queue.run());
        scheduler.keep_up().await;
    });
    let holds = Arc::new(Holds::new(
        state.config.clone(),
        state.sonarr.clone(),
        state.history.clone(),
    ));
    tokio::spawn(keep_sonarr_informed(state.clone(), holds.clone()));

    let session = state.session.clone();
    let last_download = last_download(state.clone(), holds);
    let app = api::router(state, guards);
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
        tokio::select! {
            () = stop_requested() => {}
            () = last_download => {}
        }
        tracing::info!("Stopping");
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
    session.settle().await;
    Ok(())
}

/// Everything the server consists of. Nothing runs yet.
pub fn assemble(config: Arc<ConfigStore>, logs: LogStore) -> Result<AppState, Box<dyn Error>> {
    let folder = config.dir().to_owned();
    let Parts {
        webhooks,
        notifier,
        http,
        session,
        catalog,
        sonarr,
        identities,
        history,
        requests,
        presets,
        workload,
        downloads,
    } = Parts::new(config.clone())?;
    let queue = Arc::new(Queue::open(
        config.clone(),
        downloads,
        notifier.clone(),
        workload.clone(),
    ));
    let scheduler = Arc::new(Scheduler::open(Services {
        config: config.clone(),
        session: session.clone(),
        catalog: catalog.clone(),
        history: history.clone(),
        queue: queue.clone(),
        requests: requests.clone(),
        notifier: notifier.clone(),
    }));

    Ok(AppState {
        logs,
        languages: Arc::new(LanguagePrefs::open(folder.join("language_prefs.json"))),
        presets,
        images: Arc::new(ImageCache::new(folder.join("imgcache"))?),
        webhooks,
        session,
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
        requests,
        queue,
        scheduler,
        workload,
        updates: Arc::default(),
        catalog,
        config,
        notifier,
    })
}

/// Keeps Sonarr from fetching what is downloaded here, and hands over what is finished.
async fn keep_sonarr_informed(state: AppState, holds: Arc<Holds>) {
    let AppState {
        queue, requests, ..
    } = &state;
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

/// Waits until the queue is finished while it is set that the app stops then. That holds for one
/// queue only, so that the next start is an ordinary one.
async fn last_download(state: AppState, holds: Arc<Holds>) {
    let AppState {
        config,
        queue,
        requests,
        ..
    } = &state;
    let has_to_stop =
        || config.get().queue.shutdown_when_queue_empty && queue.expected().is_empty();
    loop {
        queue.finished().await;
        if !has_to_stop() {
            continue;
        }
        tracing::info!("The queue is finished. Cruncharr stops once Sonarr has the files");
        let imported = async {
            while !requests.importing().await.is_ok_and(|left| left.is_empty())
                || !holds.is_empty().await
            {
                tokio::time::sleep(BETWEEN_ROUNDS).await;
            }
        };
        if tokio::time::timeout(LAST_IMPORTS, imported).await.is_err() {
            tracing::warn!("Sonarr does not have all files yet. It gets them after the next start");
        }
        // Something may have been added in the meantime.
        if has_to_stop() {
            break;
        }
    }
    let saved = config.update(|config| {
        config.queue.shutdown_when_queue_empty = false;
        Ok(())
    });
    if let Err(error) = saved {
        tracing::warn!("Cruncharr will also stop after the next queue: {error:?}");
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Episode;
    use crate::test_support::crunchyroll::FakeCrunchyroll;
    use crate::test_support::sonarr::FakeSonarr;
    use crate::test_support::StandIn;

    #[tokio::test]
    async fn the_app_stops_after_the_last_download_only_if_that_is_set() {
        let service = StandIn::with(&FakeCrunchyroll::new(Vec::new()), &FakeSonarr::default());
        let stops = |stops: bool| {
            let changed = service.config.update(|config| {
                config.queue.auto_download = true;
                config.queue.shutdown_when_queue_empty = stops;
                Ok(())
            });
            changed.unwrap();
        };
        stops(false);
        let state = assemble(service.config.clone(), LogStore::default()).unwrap();
        let holds = Holds::new(
            state.config.clone(),
            state.sonarr.clone(),
            state.history.clone(),
        );
        // Nobody is signed in, so every download ends at once.
        let download = |id: &str| {
            state.queue.add(Episode {
                id: id.into(),
                ..Episode::default()
            })
        };
        tokio::spawn(state.queue.clone().run());
        let mut stopped = std::pin::pin!(last_download(state.clone(), Arc::new(holds)));

        download("E1");
        let soon = Duration::from_millis(300);
        let result = tokio::time::timeout(soon, &mut stopped).await;
        assert!(result.is_err(), "stopped although that is not set");
        assert!(state.queue.expected().is_empty());

        stops(true);
        download("E2");
        let long = Duration::from_secs(20);
        let result = tokio::time::timeout(long, &mut stopped).await;
        result.expect("the queue is finished");
        // The next start is an ordinary one.
        assert!(!service.config.get().queue.shutdown_when_queue_empty);
    }
}

use clap::Parser;
use cruncharr::commands::{self, Arguments};
use cruncharr::logs::LogStore;
use cruncharr::server;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    let level =
        |usual: &str| EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(usual));
    let result = match Arguments::parse().command() {
        None => {
            let logs = LogStore::default();
            tracing_subscriber::registry()
                .with(level("info"))
                .with(tracing_subscriber::fmt::layer())
                .with(logs.clone())
                .init();
            let served = server::run(logs).await;
            served.map_err(|error| format!("Cruncharr cannot start: {error}"))
        }
        Some(command) => {
            // The answer goes to the usual output, so that scripts can read it.
            tracing_subscriber::registry()
                .with(level("warn"))
                .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
                .init();
            commands::run(command).await
        }
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

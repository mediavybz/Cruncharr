//! What can be done from the command line, without the web page.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde_json::{json, Value};

use crate::catalog::{Episode, Series};
use crate::config::{self, ConfigStore, UpdateError};
use crate::crunchyroll::{id_from_link, Catalog, CodeSignIn, CodeState};
use crate::downloads::{Downloader, Failed, Finished, News, Report};
use crate::http::Failure;
use crate::parts::Parts;

/// Downloads from Crunchyroll, with a web page and Sonarr support.
///
/// Without a command, the web server starts.
#[derive(Parser)]
#[command(version)]
pub struct Arguments {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Start the web server, which also works through the queue
    #[command(alias = "daemon")]
    Serve {
        /// Containers made for the C# app may still give it. The queue no longer has to wait.
        #[arg(long, short, hide = true)]
        interval: Option<u32>,
    },
    /// Sign in to Crunchyroll and save the sign-in
    Login {
        /// Without it, Crunchyroll gives a code to confirm on its website
        #[arg(long)]
        email: Option<String>,
        /// Asked for if it is left out
        #[arg(long, requires = "email")]
        password: Option<String>,
    },
    /// Sign out and forget the saved email address and password
    Logout,
    /// Search for shows
    Search {
        query: String,
        #[command(flatten)]
        output: Output,
    },
    /// Show the seasons of a show
    Series {
        /// Its id or link
        id: String,
        /// Also download all of its episodes
        #[arg(long)]
        download: bool,
        #[command(flatten)]
        output: Output,
    },
    /// Download an episode, or all episodes of a show
    Download {
        /// The link, or the id of an episode
        link: String,
        /// Use this folder instead of the one in the settings
        #[arg(long)]
        output: Option<String>,
        /// Print only errors. The exit code tells whether it worked
        #[arg(long)]
        quiet: bool,
        #[command(flatten)]
        format: Output,
    },
    /// Read or change the settings
    #[command(subcommand)]
    Config(Setting),
}

#[derive(Subcommand)]
pub enum Setting {
    /// Print a setting, such as download.output_dir
    Get { name: String },
    /// Change a setting. A running server has to be restarted to use it
    Set {
        name: String,
        /// Separate the items of a list with commas
        value: String,
    },
}

#[derive(Args)]
pub struct Output {
    #[arg(long, value_enum, default_value = "human")]
    format: Format,
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum Format {
    Human,
    Json,
}

impl Arguments {
    /// Nothing if the server is to be started.
    pub fn command(self) -> Option<Command> {
        self.command
            .filter(|command| !matches!(command, Command::Serve { .. }))
    }
}

pub async fn run(command: Command) -> Result<(), String> {
    match command {
        Command::Serve { .. } => Err("The server is not started this way.".into()),
        Command::Config(Setting::Get { name }) => {
            println!("{}", config::read_setting(&config::default_path(), &name)?);
            Ok(())
        }
        Command::Config(Setting::Set { name, value }) => {
            config::change_setting(&config::default_path(), &name, &value)?;
            println!("{name} was changed");
            Ok(())
        }
        Command::Login {
            email: Some(email),
            password,
        } => sign_in(&email, password).await,
        Command::Login { .. } => sign_in_with_code().await,
        Command::Logout => sign_out().await,
        Command::Search { query, output } => {
            let found = open()?.1.catalog.search(&query).await.map_err(text)?;
            match output.format {
                Format::Json => println!("{}", json!(found)),
                Format::Human => found
                    .iter()
                    .for_each(|series| println!("{}: {}", series.id, series.title)),
            }
            Ok(())
        }
        Command::Series {
            id,
            download,
            output,
        } => {
            let (config, parts) = open()?;
            let series = with_episodes(&parts.catalog, &id).await.map_err(text)?;
            match output.format {
                Format::Json => println!("{}", json!(series)),
                Format::Human => describe(&series),
            }
            if download {
                let episodes = every_episode(&parts.catalog, &series.id).await?;
                return download_all(&config, &parts, episodes, Some(output.format)).await;
            }
            Ok(())
        }
        Command::Download {
            link,
            output,
            quiet,
            format,
        } => {
            let (config, parts) = open()?;
            if let Some(folder) = output {
                config.change_for_now(|config| config.download.output_dir = folder);
            }
            let episodes = match link.contains("/series/") {
                true => every_episode(&parts.catalog, &id_from_link(&link)).await?,
                false => vec![parts.catalog.episode(&link, None).await.map_err(text)?],
            };
            let format = (!quiet).then_some(format.format);
            download_all(&config, &parts, episodes, format).await
        }
    }
}

fn open() -> Result<(Arc<ConfigStore>, Parts), String> {
    let config = Arc::new(ConfigStore::open(config::default_path()));
    if let Some(error) = config.load_error() {
        return Err(error.to_owned());
    }
    let parts = Parts::new(config.clone()).map_err(|error| error.to_string())?;
    Ok((config, parts))
}

fn text(failure: Failure) -> String {
    failure.to_string()
}

async fn sign_in(email: &str, password: Option<String>) -> Result<(), String> {
    let password = match password {
        Some(password) => password,
        None => {
            eprint!("Password: ");
            let mut line = String::new();
            let read = std::io::stdin().read_line(&mut line);
            read.map_err(|error| error.to_string())?;
            line.trim_end_matches(['\r', '\n']).to_owned()
        }
    };
    let (config, parts) = open()?;
    let signed_in = parts.session.sign_in(email, &password).await;
    signed_in.map_err(|error| format!("Login failed: {error}"))?;
    save_account(&config, email, &password)?;
    println!("Login successful");
    Ok(())
}

async fn sign_in_with_code() -> Result<(), String> {
    let (_, parts) = open()?;
    let CodeSignIn { code, address, .. } = parts.session.sign_in_with_code().await?;
    println!("Open {address} and enter this code: {code}");
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        match parts.session.code_sign_in() {
            Some(last) if last.state == CodeState::Waiting => {}
            Some(CodeSignIn {
                error: Some(reason),
                ..
            }) => return Err(format!("Login failed: {reason}")),
            _ => break,
        }
    }
    println!("Login successful");
    Ok(())
}

async fn sign_out() -> Result<(), String> {
    let (config, parts) = open()?;
    parts.session.sign_out().await;
    save_account(&config, "", "")?;
    println!("Logged out");
    Ok(())
}

fn save_account(config: &ConfigStore, email: &str, password: &str) -> Result<(), String> {
    let saved = config.update(|config| {
        config.crunchyroll.email = email.to_owned();
        config.crunchyroll.password = password.to_owned();
        Ok(())
    });
    match saved {
        Ok(_) => Ok(()),
        Err(UpdateError::Invalid(reason) | UpdateError::NotSaved(reason)) => Err(reason),
    }
}

async fn with_episodes(catalog: &Catalog, id: &str) -> Result<Series, Failure> {
    let mut series = catalog.series(id, None).await?;
    for season in &mut series.seasons {
        season.episodes = catalog.season_episodes(&season.id, None).await?;
    }
    Ok(series)
}

fn describe(series: &Series) {
    println!("Series: {}", series.title);
    println!("ID: {}", series.id);
    println!("Seasons: {}", series.seasons.len());
    for season in &series.seasons {
        let (number, count) = (season.season_number, season.episodes.len());
        println!("  Season {number}: {} ({count} episodes)", season.title);
    }
}

/// Each episode once. Crunchyroll has a season for every dub, and a download picks the languages
/// from the settings anyway.
async fn every_episode(catalog: &Catalog, id: &str) -> Result<Vec<Episode>, String> {
    let listing = catalog.list(id, None, None).await.map_err(text)?;
    let first = listing.data.into_values().filter_map(|versions| {
        let first = versions.variants.into_iter().next();
        first.map(|variant| variant.item.into())
    });
    Ok(first.collect())
}

async fn download_all(
    config: &ConfigStore,
    parts: &Parts,
    episodes: Vec<Episode>,
    format: Option<Format>,
) -> Result<(), String> {
    // Only the server follows an import in Sonarr to its end.
    config.change_for_now(|config| config.sonarr.auto_add_series = false);
    parts.session.start().await;
    let count = episodes.len();
    let mut failed = 0;
    for episode in episodes {
        let title = episode.title.clone();
        let work = parts.downloads.clone().download(episode, report(format));
        let result = tokio::select! {
            result = work => result,
            // The work is dropped, and that removes what is not finished.
            _ = tokio::signal::ctrl_c() => {
                parts.session.settle().await;
                return Err("Stopped".into());
            }
        };
        failed += usize::from(result.is_err());
        match format {
            Some(Format::Human) => println!("{title}: {}", outcome(&result)),
            Some(Format::Json) => println!("{}", as_json(&result)),
            None => {}
        }
    }
    match failed {
        0 => Ok(()),
        _ => Err(format!("{failed} of {count} downloads failed")),
    }
}

/// Prints how far a download is, but not every small step.
fn report(format: Option<Format>) -> Report {
    let last = Mutex::new(None);
    Report::new(move |news| {
        let (News::Step(step), Some(Format::Human)) = (news, format) else {
            return;
        };
        let now = Some((step.percent as i64, step.doing));
        let mut last = last.lock().unwrap();
        if *last != now {
            *last = now;
            if let Some((percent, doing)) = &*last {
                println!("{percent:>3}% {doing}");
            }
        }
    })
}

fn outcome(result: &Result<Finished, Failed>) -> String {
    match result {
        Ok(Finished {
            path: Some(path),
            missing,
            is_old,
            ..
        }) => {
            let path = path.display();
            match (missing, is_old) {
                (Some(missing), _) => format!("download complete, but without {missing}: {path}"),
                (None, true) => format!("was already downloaded: {path}"),
                (None, false) => format!("download complete: {path}"),
            }
        }
        Ok(_) => "Sonarr already has it".into(),
        Err(failed) => format!("download failed: {}", failed.reason),
    }
}

fn as_json(result: &Result<Finished, Failed>) -> Value {
    match result {
        Ok(finished) => json!({"success": true, "outputPath": finished.path}),
        Err(failed) => json!({"success": false, "errorMessage": failed.reason}),
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn commands_are_understood() {
        <Arguments as CommandFactory>::command().debug_assert();
        let read = |line: &str| Arguments::try_parse_from(line.split(' '));
        let is_server = |line: &str| read(line).unwrap().command().is_none();
        assert!(is_server("cruncharr") && is_server("cruncharr serve"));
        assert!(is_server("cruncharr daemon --interval 300"));
        assert!(!is_server(
            "cruncharr download GEPISODE --quiet --output /media"
        ));
        assert!(!is_server(
            "cruncharr series GSERIES --format json --download"
        ));
        assert!(!is_server("cruncharr config set LogMode true"));
        assert!(read("cruncharr nonsense").is_err());
        assert!(!is_server("cruncharr login"));
        assert!(read("cruncharr login --password x").is_err());
    }
}

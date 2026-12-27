//! Finds the episodes in History that the user does not have.

use std::collections::HashSet;

use crate::config::Config;
use crate::history::{Episode, Overrides, Season, Series};

/// The episodes to download, oldest first. Usually those after the newest one that has a file:
/// somebody who begins with episode 50 does not want the first 49.
pub fn missing<'a>(
    show: &'a Series,
    settings: &Config,
    files: &HashSet<String>,
) -> Vec<(&'a Season, &'a Episode)> {
    let history = &settings.history;
    let is_linked = settings.sonarr.enabled && show.sonarr_id.is_some() && !show.is_artist();
    let mut missing = Vec::new();
    let mut has_newer_file = false;
    let seasons = show.seasons.iter().rev();
    for (season, episode) in seasons.flat_map(|s| s.episodes.iter().rev().map(move |e| (s, e))) {
        let is_special = season.is_special || episode.is_special;
        let is_ignored = is_linked && history.skip_unmonitored && !episode.sonarr_is_monitored;
        if is_ignored || is_special && !history.add_specials {
            continue;
        }
        let has_file = files.contains(&episode.id);
        let is_wanted = if is_linked && history.count_sonarr {
            episode.sonarr_id.is_some() && !has_file
        } else {
            let is_old = has_newer_file && !is_special && !history.count_missing;
            let lacks_language = history.check_partial_downloads
                && episode.lacks_available(&wanted(show, season, episode, settings));
            lacks_language || !has_file && !is_old
        };
        if is_wanted {
            missing.push((season, episode));
        } else if has_file && !is_special {
            has_newer_file = true;
        }
    }
    missing.reverse();
    missing
}

/// The languages that are set for an episode.
pub fn wanted(show: &Series, season: &Season, episode: &Episode, settings: &Config) -> Overrides {
    let mut wanted = season.overrides().or(&show.overrides());
    // The general settings are those for Crunchyroll.
    if show.service.eq_ignore_ascii_case("Crunchyroll") {
        wanted = wanted.or(&Overrides {
            dubs: settings.download.dub_languages.clone(),
            subs: settings.download.soft_subs.clone(),
            ..Overrides::default()
        });
    }
    let is_real = |language: &String| !language.eq_ignore_ascii_case("none");
    wanted.dubs = super::tidy(wanted.dubs);
    wanted.dubs.retain(is_real);
    wanted.subs = match super::contains(&wanted.subs, "all") {
        true => episode.available_subs.clone(),
        false => super::tidy(wanted.subs),
    };
    wanted.subs.retain(is_real);
    wanted
}

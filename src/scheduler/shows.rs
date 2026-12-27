//! Checks the subscribed shows, and subscribes to new ones.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::state::{ShowResult, Subscription, Summary};
use super::{contains, is_released, queued, Scheduler, Way};
use crate::config::Config;
use crate::crunchyroll::Release;
use crate::history::{has_language, Episode, Languages, Season, Series};
use crate::sonarr::Age;

const NEWEST_RELEASES: usize = 200;
const NO_WAY: &str = "sign in with Premium or enable Sonarr requests.";

#[derive(Debug, PartialEq)]
enum Verdict {
    NotReleased,
    Excluded,
    HasFile,
    WaitsForLanguage,
    /// Released before the subscription, or queued already.
    Handled,
    Wanted {
        dubs: Vec<String>,
        subs: Vec<String>,
    },
}

/// What the verdict about an episode depends on.
struct Rules<'a> {
    settings: &'a Config,
    way: Way,
    files: &'a HashSet<String>,
    handled: &'a BTreeSet<String>,
    is_backfill: bool,
}

impl Rules<'_> {
    fn judge(&self, show: &Series, season: &Season, episode: &Episode) -> Verdict {
        let Config {
            history,
            sonarr,
            download,
            ..
        } = self.settings;
        if !is_released(episode) {
            return Verdict::NotReleased;
        }
        // If the app adds shows to Sonarr itself, it also decides what is monitored there.
        let follows_sonarr = history.skip_unmonitored && sonarr.enabled && !sonarr.auto_add_series;
        let is_unmonitored = episode.sonarr_id.is_some() && !episode.sonarr_is_monitored;
        let is_special = season.is_special || episode.is_special;
        if is_special && !history.add_specials || follows_sonarr && is_unmonitored {
            return Verdict::Excluded;
        }
        if self.files.contains(&episode.id) {
            return Verdict::HasFile;
        }

        let own = season.overrides().or(&show.overrides());
        let usual_dubs = match download.download_multiple_dubs {
            true => &download.dub_languages,
            false => std::slice::from_ref(&download.default_audio),
        };
        let mut dubs = super::tidy(match own.dubs.is_empty() {
            true => usual_dubs.to_vec(),
            false => own.dubs,
        });
        dubs.retain(|dub| !dub.eq_ignore_ascii_case("none"));
        let subs = match own.subs.is_empty() {
            true => download.soft_subs.clone(),
            false => own.subs,
        };
        // All wanted dubs have to be there. An episode that was downloaded in another language
        // would never be looked at again.
        let is_out = |dub: &String| has_language(&episode.available_dubs, dub);
        let lacks_dub = dubs.is_empty() || !dubs.iter().all(is_out);
        let needs_subs = !download.skip_subs && download.download_only_with_all_selected_dubsub;
        let is_missing = |sub: &String| {
            !matches!(sub.as_str(), "all" | "none") && !contains(&episode.available_subs, sub)
        };
        let lacks_sub = needs_subs && subs.iter().any(is_missing);
        if self.way == Way::Download && (lacks_dub || lacks_sub) {
            return Verdict::WaitsForLanguage;
        }
        if !self.is_backfill && self.handled.contains(&episode.id) {
            return Verdict::Handled;
        }
        Verdict::Wanted { dubs, subs }
    }
}

impl Scheduler {
    /// Returns what happened, and which episodes are handled now.
    pub(super) async fn check_show(
        &self,
        subscription: &Subscription,
        is_backfill: bool,
    ) -> (ShowResult, BTreeSet<String>) {
        let mut result = ShowResult {
            series_id: subscription.series_id.clone(),
            title: subscription.title.clone(),
            ..ShowResult::default()
        };
        let mut handled = subscription.handled_episode_ids.clone();
        let checked = self.check_episodes(&mut handled, &mut result, is_backfill);
        if let Err(reason) = checked.await {
            tracing::warn!("{reason}");
            result.error = Some(reason);
        }
        (result, handled)
    }

    async fn check_episodes(
        &self,
        handled: &mut BTreeSet<String>,
        result: &mut ShowResult,
        is_backfill: bool,
    ) -> Result<(), String> {
        let title = &result.title;
        let services = &self.services;
        let mut show = self.load(&result.series_id).await.map_err(|error| {
            tracing::warn!("{title} could not be loaded: {error}");
            format!("Could not refresh {title}; will retry.")
        })?;
        let way = self.way();
        let way = way.ok_or_else(|| format!("{title} was not checked: {NO_WAY}"))?;
        let mut files = services.history.local_files()?;
        let in_sonarr = std::slice::from_mut(&mut show);
        let in_sonarr = services.history.current_files(in_sonarr, Age::Now).await;
        if !in_sonarr.unavailable.is_empty() {
            return Err(format!(
                "Sonarr is unavailable for {title}; will retry without downloading duplicates."
            ));
        }
        files.extend(in_sonarr.episodes);

        let settings = services.config.get();
        let known = handled.clone();
        let rules = Rules {
            settings: &settings,
            way,
            files: &files,
            handled: &known,
            is_backfill,
        };
        let seasons = show.seasons.iter();
        let episodes = seasons.flat_map(|s| s.episodes.iter().map(move |e| (s, e)));
        let judged: Vec<_> = episodes
            .map(|(season, episode)| (season, episode, rules.judge(&show, season, episode)))
            .collect();
        for (season, episode, verdict) in judged {
            let id = &episode.id;
            let (dubs, subs) = match verdict {
                Verdict::NotReleased => {
                    result.not_released += 1;
                    continue;
                }
                Verdict::Excluded => {
                    result.excluded += 1;
                    continue;
                }
                Verdict::HasFile => {
                    handled.insert(id.clone());
                    result.have_file += 1;
                    continue;
                }
                Verdict::WaitsForLanguage => {
                    // For the subscription, the episode is new once the language is there.
                    handled.remove(id);
                    result.waiting_for_language += 1;
                    continue;
                }
                Verdict::Handled => {
                    result.missing_from_baseline += 1;
                    continue;
                }
                Verdict::Wanted { dubs, subs } => (dubs, subs),
            };
            let place = (&show, season, episode);
            let mut wanted = queued(place, dubs, subs, &settings.history.lang);
            if way == Way::Sonarr {
                let request = services.requests.prepare(&mut wanted, false, None).await;
                request.map_err(|refused| refused.to_string())?;
                result.added += 1;
            } else {
                let queued = services.queue.add(wanted);
                match queued.is_new {
                    true => result.added += 1,
                    false => result.already_queued += 1,
                }
                if !queued.is_saved {
                    // A restart would lose the episode, so the next check looks at it again.
                    result.error = Some(format!(
                        "The download queue could not be saved; {} will be re-checked on the \
                         next run.",
                        result.title
                    ));
                    continue;
                }
            }
            handled.insert(id.clone());
        }
        Ok(())
    }

    /// Subscribes to shows whose first episode came out in one of the chosen languages since the
    /// user asked for that. The check that follows queues what is out already.
    pub(super) async fn add_new_shows(&self, summary: &mut Summary) -> Result<(), String> {
        let state = self.state.lock().unwrap().clone()?;
        let Some(since) = state.auto_add_since else {
            return Ok(());
        };
        if self.way().is_none() {
            return Err(format!("New shows were not checked: {NO_WAY}"));
        }
        let services = &self.services;
        let releases = services.catalog.releases("en-US", NEWEST_RELEASES, None);
        let releases = releases.await.map_err(|error| error.to_string())?;
        let mut premieres: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for release in releases.iter().filter(|release| is_premiere(release)) {
            let details = &release.details;
            let is_new = release.available_from() >= Some(since);
            let id = &details.series_id;
            let is_known = state.auto_added_series_ids.contains(id)
                || state.subscriptions.iter().any(|s| s.series_id == *id);
            if is_new && !is_known && contains(&state.auto_add_languages, &details.audio_locale) {
                let languages = premieres.entry(id).or_default();
                languages.push(details.audio_locale.clone());
            }
        }

        let mut problem = None;
        for (id, languages) in premieres {
            let languages = super::tidy(languages);
            match self
                .add_new_show(id, languages, &state.auto_add_subtitles)
                .await
            {
                Ok(title) => summary.auto_added.push(title),
                Err(error) => {
                    problem = Some(format!("A new show ({id}) will be tried again: {error}."))
                }
            }
        }
        problem.map_or(Ok(()), Err)
    }

    async fn add_new_show(
        &self,
        id: &str,
        dubs: Vec<String>,
        subtitles: &[String],
    ) -> Result<String, String> {
        let show = self.load(id).await?;
        let subs = match subtitles.is_empty() {
            true => &show.subs_override,
            false => subtitles,
        };
        let languages = Languages { dubs: &dubs, subs };
        let quality = show.quality_override.clone();
        self.services
            .history
            .set_show_overrides(id, languages, quality)?;
        let added = self.change(|state| {
            state.auto_added_series_ids.insert(id.to_owned());
            state.subscriptions.push(Subscription::new(id, &show.title));
        });
        match added {
            Ok(()) => Ok(show.title),
            Err(problem) => Err(problem.to_string()),
        }
    }
}

fn is_premiere(release: &Release) -> bool {
    let details = &release.details;
    let is_first = details.episode.trim() == "1" || details.episode_number == Some(1);
    is_first && !details.is_clip && details.season_number == 1.0 && !details.series_id.is_empty()
}

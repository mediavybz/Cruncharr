//! Brings a show in History up to date with Crunchyroll.

use std::collections::{HashMap, HashSet};

use super::{add_season, model, remove_unavailable, History, Season, Series};
use crate::catalog::Episode;
use crate::crunchyroll::{SeasonDetail, TextLanguage};

/// What Crunchyroll has of a show.
struct Fetched {
    series_id: String,
    seasons: Vec<(String, Vec<Episode>)>,
    /// The ids of all seasons, also of those that were not loaded, in Crunchyroll's order.
    order: Vec<String>,
    /// False if some season could not be loaded.
    is_complete: bool,
    /// Title, description and cover.
    details: Option<crate::catalog::Series>,
}

const ORIGINAL: TextLanguage = TextLanguage {
    locale: "ja-JP",
    only: true,
};

impl History {
    /// Loads a show, or one season of it, and matches it with Sonarr.
    ///
    /// Returns false if Crunchyroll did not give everything. What could not be loaded stays as it
    /// was, and the caller may try again.
    pub async fn refresh(&self, series_id: &str, season_id: Option<&str>) -> Result<bool, String> {
        let season_id = season_id.filter(|id| !id.is_empty());
        // Everything is loaded before anything is changed. A failure must not look like episodes
        // that were taken down.
        let Some(fetched) = self.fetch(series_id, season_id).await? else {
            tracing::error!("Crunchyroll shows no seasons of {series_id}");
            return Ok(false);
        };
        let removes_missing = self.config.get().history.remove_missing_episodes;
        self.shows
            .change(|shows| apply(shows, series_id, season_id, &fetched, removes_missing))?;
        self.link_shows(false).await?;
        self.link_episodes(&fetched.series_id, false).await?;
        Ok(fetched.is_complete)
    }

    async fn fetch(
        &self,
        series_id: &str,
        season_id: Option<&str>,
    ) -> Result<Option<Fetched>, String> {
        let mut series_id = series_id.to_owned();
        let mut seasons = self.seasons_of(&series_id).await;
        if seasons.is_empty() {
            // Old downloads were filed under the title of the show. One of its episodes tells
            // which show it is.
            if let Some(id) = self.id_by_episode(&series_id).await? {
                seasons = self.seasons_of(&id).await;
                series_id = id;
            }
        }
        if seasons.is_empty() {
            return Ok(None);
        }

        let locale = self.config.get().history.lang.clone();
        let locale = if locale.is_empty() { "en-US" } else { &locale };
        let language = Some(TextLanguage { locale, only: true });
        let details = self.catalog.series(&series_id, language).await;
        let details = details
            .inspect_err(|error| tracing::warn!("{series_id} could not be loaded: {error}"))
            .ok();
        let place = |season: &SeasonDetail| season.season_sequence_number;
        seasons.sort_by(|a, b| place(a).total_cmp(&place(b)));
        let mut fetched = Fetched {
            series_id,
            order: seasons.iter().map(|season| season.id.clone()).collect(),
            seasons: Vec::new(),
            is_complete: true,
            details,
        };
        let is_wanted = |season: &SeasonDetail| {
            season_id.is_none_or(|wanted| season.id.eq_ignore_ascii_case(wanted))
        };
        for season in seasons.into_iter().filter(is_wanted) {
            match self.catalog.season_episodes(&season.id, language).await {
                Ok(episodes) if !episodes.is_empty() => {
                    fetched.seasons.push((season.id, episodes));
                    continue;
                }
                Ok(_) => tracing::warn!("Season {} has no episodes", season.id),
                Err(error) => tracing::warn!("Season {} could not be loaded: {error}", season.id),
            }
            fetched.is_complete = false;
        }
        Ok(Some(fetched))
    }

    async fn seasons_of(&self, series_id: &str) -> Vec<SeasonDetail> {
        let seasons = self.catalog.seasons(series_id, Some(ORIGINAL)).await;
        seasons
            .inspect_err(|error| {
                tracing::warn!("The seasons of {series_id} could not be loaded: {error}")
            })
            .unwrap_or_default()
    }

    async fn id_by_episode(&self, series_id: &str) -> Result<Option<String>, String> {
        let show = self.show(series_id)?;
        let episode = show.iter().flat_map(Series::episodes);
        let Some(episode) = episode.map(|episode| &episode.id).find(|id| !id.is_empty()) else {
            return Ok(None);
        };
        let found = self.catalog.episode(episode, None).await;
        let found = found
            .inspect_err(|error| tracing::warn!("Episode {episode} could not be loaded: {error}"));
        let id = found.ok().and_then(|episode| episode.series_id);
        Ok(id.filter(|id| !id.is_empty() && id != series_id))
    }
}

fn apply(
    shows: &mut Vec<Series>,
    known_id: &str,
    season_id: Option<&str>,
    fetched: &Fetched,
    removes_missing: bool,
) {
    let id = &fetched.series_id;
    if known_id != id && shows.iter().all(|show| show.id != *id) {
        if let Some(show) = shows.iter_mut().find(|show| show.id == known_id) {
            show.id = id.clone();
        }
    }
    let loaded: HashSet<_> = fetched
        .seasons
        .iter()
        .map(|(id, _)| id.to_lowercase())
        .collect();
    // A complete answer proves which episodes are gone. Otherwise only the loaded seasons do.
    let is_verified = |season: &Season| match fetched.is_complete {
        true => season_id.is_none_or(|wanted| wanted == season.id),
        false => loaded.contains(&season.id.to_lowercase()),
    };
    for show in shows.iter_mut().filter(|show| show.id == *id) {
        let seasons = show.seasons.iter_mut().filter(|season| is_verified(season));
        for episode in seasons.flat_map(|season| &mut season.episodes) {
            episode.is_available = false;
        }
    }
    for (_, episodes) in &fetched.seasons {
        add_season(shows, episodes);
    }

    let Some(show) = shows.iter_mut().find(|show| show.id == *id) else {
        return;
    };
    if let Some(details) = &fetched.details {
        show.title = details.title.clone();
        show.description = details.description.clone().unwrap_or_default();
        show.cover = details.cover_art_url.clone().unwrap_or_default();
    }
    merge_repeated(show);
    if removes_missing {
        remove_unavailable(show);
    }
    // A season that Crunchyroll added later may belong before the known ones. Parts of a season
    // often share its number.
    let number = |season: &Season| season.number.trim().parse().unwrap_or(f64::MAX);
    let place = |season: &Season| {
        let mut order = fetched.order.iter();
        let place = order.position(|id| id.eq_ignore_ascii_case(&season.id));
        place.unwrap_or(usize::MAX)
    };
    show.seasons.sort_by(|a, b| {
        let by_number = number(a).total_cmp(&number(b));
        by_number.then_with(|| place(a).cmp(&place(b)))
    });
    shows.retain(|show| show.id != *id || !show.seasons.is_empty());
}

/// An old season that was filed by title can hold the same episodes as the real one. Each episode
/// stays where Crunchyroll has it, together with what is known about its downloads.
fn merge_repeated(show: &mut Series) {
    let mut places: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
    for (season, item) in show.seasons.iter().enumerate() {
        for (position, episode) in item.episodes.iter().enumerate() {
            if !episode.id.is_empty() {
                let known = places.entry(episode.id.clone()).or_default();
                known.push((season, position));
            }
        }
    }
    let mut repeated = HashSet::new();
    for copies in places.into_values().filter(|copies| copies.len() > 1) {
        let episode = |(season, position): (usize, usize)| &show.seasons[season].episodes[position];
        let available = copies.iter().find(|place| episode(**place).is_available);
        let kept = *available.unwrap_or(&copies[0]);
        let was_downloaded = copies.iter().any(|place| episode(*place).was_downloaded);
        let (mut dubs, mut subs) = (Vec::new(), Vec::new());
        for copy in &copies {
            model::add_new(&mut dubs, &episode(*copy).downloaded_dubs);
            model::add_new(&mut subs, &episode(*copy).downloaded_subs);
        }
        let episode = &mut show.seasons[kept.0].episodes[kept.1];
        episode.was_downloaded = was_downloaded;
        episode.downloaded_dubs = dubs;
        episode.downloaded_subs = subs;
        repeated.extend(copies.into_iter().filter(|copy| *copy != kept));
    }
    for (season, item) in show.seasons.iter_mut().enumerate() {
        let mut position = 0..;
        item.episodes
            .retain(|_| !repeated.contains(&(season, position.next().unwrap_or_default())));
    }
    show.seasons.retain(|season| !season.episodes.is_empty());
    show.count();
}

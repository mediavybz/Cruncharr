//! Finds out which episode in Sonarr is which episode on Crunchyroll.
//!
//! The two count differently: seasons are split in other places, recaps and films are specials in
//! one and episodes in the other, and titles are translated twice. What is written about an
//! episode therefore comes first. A number alone counts only where other episodes of the same
//! season prove that both count in the same way. An episode without good evidence stays unmatched,
//! because a wrong match puts the wrong file into the library.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use super::evidence::{is_generic, Text, Words};
use super::model::{Episode, Season, Series};
use crate::catalog;
use crate::crunchyroll::numbering;
use crate::sonarr;
use crate::sonarr::titles::{find_film, normalize, without_dub};

/// Titles and descriptions this similar belong to the same episode.
const SAME: f64 = 0.8;
/// Enough to support a match that other episodes already suggest.
const SUPPORTS: f64 = 0.45;

pub fn is_special_season_title(title: &str) -> bool {
    static SPECIAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\bSpecials\b|(?:^|[:\-–—]\s*)Special(?:\s+\d+)?$|^Season\s+0$").unwrap()
    });
    SPECIAL.is_match(title)
}

fn is_special_season(season: &Season) -> bool {
    match season.title.trim() {
        "" => season.is_special,
        title => is_special_season_title(title),
    }
}

/// True for a show that is one video, however many dubs of it are listed.
pub fn is_film(series: &Series) -> bool {
    let title = |episode: &Episode| normalize(without_dub(&episode.title));
    let mut titles = series.episodes().map(title);
    match titles.next() {
        Some(first) => !first.is_empty() && titles.all(|title| title == first),
        None => false,
    }
}

/// The number of an episode or season, if it is a plain one.
fn plain_number(text: &str) -> Option<i32> {
    let number: i32 = text.trim().parse().ok()?;
    (number.to_string() == text.trim()).then_some(number)
}

/// The place of an episode in its season. Labels that are not a number come last.
fn place(label: &str) -> f64 {
    label.trim().parse().unwrap_or(f64::MAX)
}

/// Links the episodes of a show to those of its Sonarr series. Links that are still plausible are
/// kept, unless everything is to be matched anew.
pub fn match_episodes(
    series: &mut Series,
    targets: &[sonarr::Episode],
    sonarr_title: &str,
    anew: bool,
) {
    for episode in series.episodes_mut() {
        // What the user chose may be gone. The episode is then looked for like any other.
        let is_there = |id| targets.iter().any(|target| target.id == id);
        episode.sonarr_is_chosen &= episode.sonarr_id.is_none_or(is_there);
    }
    let links = Matching::new(series, targets).run(sonarr_title, anew);
    for (episode, link) in series.episodes_mut().zip(links) {
        match link {
            Some(target) => episode.link(&targets[target]),
            None => episode.unlink(),
        }
    }
}

/// An episode on Crunchyroll.
struct Source<'a> {
    episode: &'a Episode,
    text: Text,
    season: usize,
    number: Option<i32>,
    season_number: Option<i32>,
    is_special: bool,
}

/// Episodes are referred to by their position in `sources` and `targets`.
struct Matching<'a> {
    series: &'a Series,
    sources: Vec<Source<'a>>,
    seasons: Vec<Range<usize>>,
    targets: &'a [sonarr::Episode],
    texts: Vec<Text>,
    links: Vec<Option<usize>>,
    /// Targets that are taken. Several dubs of an episode may still share one.
    taken: HashSet<usize>,
}

struct Candidate {
    source: usize,
    target: usize,
    score: f64,
}

fn best_first(a: &Candidate, b: &Candidate) -> Ordering {
    b.score.total_cmp(&a.score)
}

impl<'a> Matching<'a> {
    fn new(series: &'a Series, targets: &'a [sonarr::Episode]) -> Self {
        let mut words = Words::default();
        let mut sources = Vec::new();
        let mut seasons = Vec::new();
        for (position, season) in series.seasons.iter().enumerate() {
            let start = sources.len();
            let in_special_season = is_special_season(season);
            sources.extend(season.episodes.iter().map(|episode| Source {
                episode,
                text: words.text(&episode.title, &episode.description),
                season: position,
                number: plain_number(&episode.label),
                season_number: plain_number(&episode.season_number),
                is_special: episode.is_special || in_special_season,
            }));
            seasons.push(start..sources.len());
        }
        Self {
            series,
            links: vec![None; sources.len()],
            sources,
            seasons,
            texts: targets
                .iter()
                .map(|target| words.text(&target.title, &target.overview))
                .collect(),
            targets,
            taken: HashSet::new(),
        }
    }

    fn run(mut self, sonarr_title: &str, anew: bool) -> Vec<Option<usize>> {
        self.keep_choices();
        if !anew {
            self.keep_links();
        }
        self.match_film(sonarr_title);
        let candidates = self.candidates();
        for season in 0..self.seasons.len() {
            self.match_by_common_numbering(season, &candidates);
        }
        for candidate in &candidates {
            self.link_if_free(candidate.source, candidate.target);
        }
        self.match_by_season_number();
        self.match_specials_by_order();
        self.match_by_absolute_number();
        self.copy_from_other_versions();
        self.links
    }

    fn score(&self, source: usize, target: usize) -> f64 {
        self.sources[source].text.similarity(&self.texts[target])
    }

    /// Whether an episode still has to be found. The user may have said that there is none.
    fn is_open(&self, source: usize) -> bool {
        self.links[source].is_none() && !self.sources[source].episode.sonarr_is_chosen
    }

    fn unmatched(&self) -> Vec<usize> {
        let all = 0..self.sources.len();
        all.filter(|source| self.is_open(*source)).collect()
    }

    fn link(&mut self, source: usize, target: usize) {
        self.links[source] = Some(target);
        self.taken.insert(target);
        self.sources[source].is_special |= self.targets[target].season_number == 0;
    }

    fn link_if_free(&mut self, source: usize, target: usize) -> bool {
        let is_free = self.is_open(source) && !self.taken.contains(&target);
        if is_free {
            self.link(source, target);
        }
        is_free
    }

    fn keep_choices(&mut self) {
        for source in 0..self.sources.len() {
            let episode = self.sources[source].episode;
            let chosen = episode.sonarr_id.filter(|_| episode.sonarr_is_chosen);
            let target = self.targets.iter().position(|t| Some(t.id) == chosen);
            if let Some(target) = target {
                self.link(source, target);
            }
        }
    }

    fn keep_links(&mut self) {
        let positions: HashMap<_, _> = self
            .targets
            .iter()
            .map(|target| target.id)
            .zip(0..)
            .collect();
        for source in 0..self.sources.len() {
            let known = self.sources[source].episode.sonarr_id;
            let Some(&target) = known.and_then(|id| positions.get(&id)) else {
                continue;
            };
            if self.is_still_plausible(source, target) {
                self.link_if_free(source, target);
            }
        }
    }

    fn is_still_plausible(&self, source: usize, target: usize) -> bool {
        let Source {
            episode,
            is_special,
            ..
        } = &self.sources[source];
        // Better no match than a special that is filed as a regular episode.
        if *is_special && self.targets[target].season_number != 0 {
            return false;
        }
        if episode.title.trim().is_empty() && episode.description.trim().is_empty() {
            return true;
        }
        let score = self.score(source, target);
        if score < SAME {
            return false;
        }
        // Only a far better candidate replaces a link, so titles that change a little do not make
        // episodes jump around.
        let clearly_better = score + 0.15;
        clearly_better >= 1.0
            || (0..self.targets.len())
                .filter(|other| !is_special || self.targets[*other].season_number == 0)
                .all(|other| self.score(source, other) <= clearly_better)
    }

    /// Crunchyroll lists a film on its own, while TVDB has it as a special. Every dub is the same
    /// video.
    fn match_film(&mut self, sonarr_title: &str) {
        let unmatched = self.unmatched();
        let Some(&first) = unmatched.first().filter(|_| is_film(self.series)) else {
            return;
        };
        let longest = self.sources.iter().map(|source| source.episode.duration_ms);
        let minutes = longest.max().unwrap_or_default() / 60_000;
        let title = &self.sources[first].episode.title;
        let Some(film) = find_film(title, minutes, sonarr_title, self.targets) else {
            return;
        };
        let target = self.targets.iter().position(|target| target.id == film.id);
        for source in unmatched {
            self.links[source] = target;
            self.sources[source].is_special = true;
        }
    }

    /// Every pair that is the same by title or description, the best first.
    fn candidates(&self) -> Vec<Candidate> {
        let free: Vec<_> = (0..self.targets.len())
            .filter(|target| !self.taken.contains(target))
            .collect();
        let mut candidates = Vec::new();
        for source in self.unmatched() {
            let is_special = self.sources[source].is_special;
            for &target in &free {
                if is_special && self.targets[target].season_number != 0 {
                    continue;
                }
                let score = self.score(source, target);
                if score >= SAME {
                    candidates.push(Candidate {
                        source,
                        target,
                        score,
                    });
                }
            }
        }
        candidates.sort_by(|a, b| {
            let ids = |c: &Candidate| {
                (
                    &self.sources[c.source].episode.id,
                    self.targets[c.target].id,
                )
            };
            best_first(a, b).then_with(|| ids(a).cmp(&ids(b)))
        });
        candidates
    }

    /// If most episodes of a season are the same distance from their number in Sonarr, the others
    /// are too. This keeps an episode with a vaguely similar title from taking another's place.
    fn match_by_common_numbering(&mut self, season: usize, candidates: &[Candidate]) {
        let numbered: Vec<_> = self.seasons[season]
            .clone()
            .filter(|source| !self.sources[*source].is_special)
            .filter_map(|source| Some((source, self.sources[source].number.filter(|n| *n > 0)?)))
            .collect();
        if numbered.len() < 3 {
            return;
        }
        let linked = numbered.iter().filter_map(|(source, _)| {
            let target = self.links[*source]?;
            let score = self.score(*source, target);
            Some((*source, target, score))
        });
        let mut anchors: Vec<_> = candidates
            .iter()
            .map(|candidate| (candidate.source, candidate.target, candidate.score))
            .chain(linked)
            .filter(|(_, target, score)| *score >= SAME && self.targets[*target].season_number > 0)
            .collect();
        anchors.sort_by(|a, b| b.2.total_cmp(&a.2));

        // The Sonarr season and the distance between the numbers, by how many episodes agree.
        let mut agreeing: Vec<((i32, i32), usize)> = Vec::new();
        let mut counted = HashSet::new();
        for (source, target, _) in anchors {
            let Some((_, number)) = numbered.iter().find(|(other, _)| *other == source) else {
                continue;
            };
            if !counted.insert(source) {
                continue;
            }
            let target = &self.targets[target];
            let numbering = (target.season_number, target.episode_number - number);
            match agreeing.iter_mut().find(|(other, _)| *other == numbering) {
                Some((_, count)) => *count += 1,
                None => agreeing.push((numbering, 1)),
            }
        }
        // The first of several with the same count.
        let most = agreeing.iter().rev().max_by_key(|(_, count)| *count);
        let Some(&((sonarr_season, distance), count)) = most else {
            return;
        };
        if count < 3 || (count as f64) < numbered.len() as f64 * 0.6 {
            return;
        }

        let mut used: HashSet<_> = self.seasons[season]
            .clone()
            .filter_map(|source| self.links[source])
            .collect();
        for &(source, number) in &numbered {
            // A recap can repeat the number of an episode. Such numbers prove nothing.
            let is_repeated = numbered.iter().filter(|(_, n)| *n == number).count() > 1;
            if is_repeated || !self.is_open(source) {
                continue;
            }
            let has_number = |target: &sonarr::Episode| {
                target.season_number == sonarr_season && target.episode_number == number + distance
            };
            let Some(target) = self.targets.iter().position(has_number) else {
                continue;
            };
            if used.contains(&target) || self.is_clearly_another(source, target, candidates) {
                continue;
            }
            used.insert(target);
            self.link(source, target);
        }
    }

    /// Whether the title belongs to another episode than the one the number points to. A recap that
    /// Sonarr has as a special moves all later numbers by one.
    fn is_clearly_another(&self, source: usize, target: usize, candidates: &[Candidate]) -> bool {
        let best = candidates
            .iter()
            .find(|candidate| candidate.source == source);
        best.filter(|best| best.target != target)
            .is_some_and(|best| {
                let score = self.score(source, target);
                best.score >= 0.95 && score + 0.15 < best.score
                    || best.score >= SAME && score + 0.3 < best.score
            })
    }

    /// Whether at least two other episodes of the season show that its numbers mean the same in
    /// Sonarr. Otherwise the season may be another cut or arc.
    fn numbers_are_proven(&self, source: usize, agrees: impl Fn(&Source, usize) -> bool) -> bool {
        let Source {
            episode, season, ..
        } = &self.sources[source];
        if episode.title.trim().is_empty() && episode.description.trim().is_empty() {
            return true;
        }
        let mut proven = HashSet::new();
        for other in self.seasons[*season].clone() {
            let Source {
                is_special: false,
                number: Some(number),
                ..
            } = &self.sources[other]
            else {
                continue;
            };
            let is_proof = |target: &usize| {
                self.targets[*target].season_number > 0
                    && agrees(&self.sources[other], *target)
                    && self.score(other, *target) >= 0.6
            };
            if (0..self.targets.len()).any(|target| is_proof(&target)) {
                proven.insert(*number);
            }
        }
        proven.len() >= 2
    }

    fn match_by_season_number(&mut self) {
        let mut proven = HashMap::new();
        for source in self.unmatched() {
            let Source {
                is_special: false,
                number: Some(number),
                season_number: Some(season_number @ 1..),
                season,
                ..
            } = self.sources[source]
            else {
                continue;
            };
            let has_number = |source: &Source, target: usize| {
                let target = &self.targets[target];
                source.season_number == Some(target.season_number)
                    && source.number == Some(target.episode_number)
                    && target.season_number == season_number
            };
            let target = (0..self.targets.len()).find(|target| {
                !self.taken.contains(target)
                    && self.targets[*target].episode_number == number
                    && self.targets[*target].season_number == season_number
            });
            let Some(target) = target else { continue };
            let is_proven = *proven
                .entry((season, season_number, self.has_no_text(source)))
                .or_insert_with(|| self.numbers_are_proven(source, has_number));
            if is_proven {
                self.link(source, target);
            }
        }
    }

    /// Some shows are numbered through all seasons.
    fn match_by_absolute_number(&mut self) {
        let mut proven = HashMap::new();
        for source in self.unmatched() {
            let Source {
                is_special: false,
                number: Some(number),
                season,
                ..
            } = self.sources[source]
            else {
                continue;
            };
            let has_number = |source: &Source, target: usize| {
                source.number.is_some()
                    && source.number == self.targets[target].absolute_episode_number
            };
            let target = (0..self.targets.len()).find(|target| {
                !self.taken.contains(target)
                    && self.targets[*target].season_number != 0
                    && self.targets[*target].absolute_episode_number == Some(number)
            });
            let Some(target) = target else { continue };
            let is_proven = *proven
                .entry((season, self.has_no_text(source)))
                .or_insert_with(|| self.numbers_are_proven(source, has_number));
            if is_proven {
                self.link(source, target);
            }
        }
    }

    fn has_no_text(&self, source: usize) -> bool {
        let episode = self.sources[source].episode;
        episode.title.trim().is_empty() && episode.description.trim().is_empty()
    }

    /// Specials are translated freely and numbered by each service in its own way, but they came
    /// out in the same order. A group of them is therefore compared as a whole.
    fn match_specials_by_order(&mut self) {
        // Films, OVAs and side stories can look like ordinary seasons on Crunchyroll. They are
        // specials in Sonarr if none of their episodes was found in a regular season.
        let is_regular = |season: &Range<usize>| {
            let mut links = season.clone().filter_map(|source| self.links[source]);
            links.any(|target| self.targets[target].season_number > 0)
        };
        let groups: Vec<Vec<usize>> = self
            .seasons
            .iter()
            .map(|season| {
                let is_regular = is_regular(season);
                let may_be_special = |source: &usize| {
                    self.is_open(*source) && (self.sources[*source].is_special || !is_regular)
                };
                let mut group: Vec<_> = season.clone().filter(may_be_special).collect();
                group.sort_by(|a, b| self.compare_places(*a, *b));
                group
            })
            .collect();

        // A collection lists every film as a season of its own. Other shows have unrelated specials
        // as seasons too, and comparing those by order would pair the wrong ones.
        let is_collection = groups.len() > 1 && self.seasons.iter().all(|season| season.len() == 1);
        if is_collection {
            let mut films: Vec<_> = groups.iter().flatten().copied().collect();
            let season = |film: usize| place(&self.sources[film].episode.season_number);
            films.sort_by(|a, b| season(*a).total_cmp(&season(*b)));
            self.match_group(&films, films.len() > 1);
        } else {
            for group in &groups {
                self.match_group(group, false);
            }
        }
        for group in &groups {
            for &source in group {
                self.match_between_neighbours(source);
            }
        }
    }

    fn compare_places(&self, a: usize, b: usize) -> Ordering {
        let place = |source: usize| place(&self.sources[source].episode.label);
        place(a).total_cmp(&place(b))
    }

    /// Matches a group of specials, in this order, to the specials in Sonarr.
    fn match_group(&mut self, group: &[usize], only_best: bool) {
        let mut specials: Vec<_> = (0..self.targets.len())
            .filter(|target| self.targets[*target].season_number == 0)
            .filter(|target| !self.taken.contains(target))
            .collect();
        specials.sort_by_key(|target| self.targets[*target].episode_number);
        if group.is_empty() || specials.len() < group.len() {
            return;
        }
        let scores: Vec<Vec<f64>> = group
            .iter()
            .map(|source| specials.iter().map(|s| self.score(*source, *s)).collect())
            .collect();
        let pairs = best_in_order(&scores);
        let found: Vec<_> = pairs
            .iter()
            .zip(&scores)
            .map(|(pair, row)| row[*pair])
            .collect();
        let is_enough = match found.as_slice() {
            [only] => *only >= SAME,
            several => {
                several.iter().filter(|score| **score >= SUPPORTS).count() >= 2
                    && several.iter().sum::<f64>() / several.len() as f64 >= 0.25
            }
        };
        if !is_enough {
            return;
        }
        for ((&source, pair), row) in group.iter().zip(pairs).zip(&scores) {
            let is_best = row
                .iter()
                .position(|score| row.iter().all(|other| score >= other));
            if !only_best || is_best == Some(pair) {
                self.link_if_free(source, specials[pair]);
            }
        }
    }

    /// Two words such as "First Guardian" are too few to go by. They are enough if the episodes
    /// before and after leave exactly one special for this one.
    fn match_between_neighbours(&mut self, source: usize) {
        if !self.is_open(source) {
            return;
        }
        let mut season: Vec<_> = self.seasons[self.sources[source].season].clone().collect();
        season.sort_by(|a, b| self.compare_places(*a, *b));
        let special_number = |neighbour: Option<usize>| {
            let target = &self.targets[self.links[neighbour?]?];
            (target.season_number == 0).then_some(target.episode_number)
        };
        let position = season
            .iter()
            .position(|other| *other == source)
            .unwrap_or_default();
        let before = position.checked_sub(1).map(|before| season[before]);
        let after = season.get(position + 1).copied();
        let (Some(before), Some(after)) = (special_number(before), special_number(after)) else {
            return;
        };
        if after - before != 2 {
            return;
        }
        let between = |target: &sonarr::Episode| {
            target.season_number == 0 && target.episode_number == before + 1
        };
        let target = (0..self.targets.len())
            .find(|target| between(&self.targets[*target]) && !self.taken.contains(target));
        if let Some(target) = target.filter(|target| self.score(source, *target) >= SUPPORTS) {
            self.link(source, target);
        }
    }

    /// Dubs and other cuts of an episode are the same episode in Sonarr.
    fn copy_from_other_versions(&mut self) {
        for source in self.unmatched() {
            let this = &self.sources[source];
            let title = normalize(&this.episode.title);
            let says_something = !title.is_empty() && !is_generic(&this.episode.title);
            let mut targets = HashSet::new();
            for (other, link) in self.sources.iter().zip(&self.links) {
                let Some(target) = *link else { continue };
                let same_season = other.episode.season_number == this.episode.season_number
                    || other.season_number == Some(0)
                    || this.season_number == Some(0);
                let same_number = other.season != this.season
                    && other.episode.label == this.episode.label
                    && same_season
                    && other.is_special == this.is_special;
                if same_number
                    && (says_something && normalize(&other.episode.title) == title
                        || self.score(source, target) >= SAME)
                {
                    targets.insert(target);
                }
            }
            if let (1, Some(target)) = (targets.len(), targets.into_iter().next()) {
                self.link(source, target);
            }
        }
    }
}

/// Finds a single episode, without the help of the others of its show. A number is no more than a
/// last resort here, and none at all for a special, which often repeats that of another episode.
pub fn guess_episode<'a>(
    episode: &catalog::Episode,
    targets: &'a [sonarr::Episode],
) -> Option<&'a sonarr::Episode> {
    let (season, number) = (episode.season_number, episode.episode_number);
    let season_title = episode.season_title.as_deref().unwrap_or_default();
    let is_special = season == 0
        || is_special_season_title(season_title)
        || numbering::is_special(episode.episode.as_deref(), Some(number));
    let mut words = Words::default();
    let text = words.text(
        &episode.title,
        episode.description.as_deref().unwrap_or_default(),
    );
    let possible = targets
        .iter()
        .filter(|target| !is_special || target.season_number == 0);
    let mut scored: Vec<_> = possible
        .map(|target| {
            let score = text.similarity(&words.text(&target.title, &target.overview));
            (score, target)
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));

    let same_number = scored.iter().find(|(_, target)| {
        !is_special && (target.season_number, target.episode_number) == (season, number)
    });
    if let Some((best, found)) = scored.first() {
        let next = scored.get(1).map_or(0.0, |(score, _)| *score);
        let speaks_for_number =
            same_number.is_some_and(|(score, same)| same.id != found.id && *score >= SUPPORTS);
        if *best >= SAME && best - next >= 0.05 && !speaks_for_number {
            return Some(found);
        }
    }
    let same_absolute_number = || {
        let mut regular = targets.iter().filter(|_| !is_special && number > 0);
        regular.find(|target| target.absolute_episode_number == Some(number))
    };
    same_number
        .map(|(_, target)| *target)
        .or_else(same_absolute_number)
}

/// Assigns every row a column so that the columns are in order and the sum is as high as possible.
fn best_in_order(scores: &[Vec<f64>]) -> Vec<usize> {
    let (rows, columns) = (scores.len(), scores[0].len());
    // The best sum for the first rows and columns, and whether the last of each belong together.
    let mut best = vec![vec![(0.0, false); columns + 1]; rows + 1];
    for row in 1..=rows {
        best[row][0].0 = f64::NEG_INFINITY;
        for column in 1..=columns {
            let without = best[row][column - 1].0;
            let with = best[row - 1][column - 1].0 + scores[row - 1][column - 1];
            best[row][column] = if with > without {
                (with, true)
            } else {
                (without, false)
            };
        }
    }
    let mut assigned = vec![0; rows];
    let (mut row, mut column) = (rows, columns);
    while row > 0 {
        if best[row][column].1 {
            row -= 1;
            assigned[row] = column - 1;
        }
        column -= 1;
    }
    assigned
}

#[cfg(test)]
mod tests;

//! Decides which languages of an episode to download, and which version of it to start from.

use crate::catalog::{Episode, EpisodeVersion};
use crate::config::Download;
use crate::history::Overrides;

/// The languages in a list, without gaps and repetitions.
pub fn distinct<'a>(locales: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for locale in locales {
        let locale = locale.trim();
        if !locale.is_empty() && !contains(&found, locale) {
            found.push(locale.to_owned());
        }
    }
    found
}

pub fn contains(locales: &[String], locale: &str) -> bool {
    locales.iter().any(|l| l.eq_ignore_ascii_case(locale))
}

/// The languages chosen for this episode. Empty if the settings decide.
fn chosen(locales: &Option<Vec<String>>) -> Vec<String> {
    distinct(locales.iter().flatten())
}

/// What is set for a show in History applies unless something else was chosen for the episode.
/// The output folder and the quality become part of the settings for this download.
pub fn apply_overrides(episode: &mut Episode, settings: &mut Download, own: Overrides) {
    let fill = |chosen: &mut Option<Vec<String>>, own: Vec<String>| {
        if chosen.as_ref().is_none_or(Vec::is_empty) && !own.is_empty() {
            *chosen = Some(own);
        }
    };
    fill(&mut episode.selected_dubs, own.dubs);
    fill(&mut episode.selected_subs, own.subs);
    let quality = episode.video_quality.clone().unwrap_or_default();
    let mut qualities = [quality, own.quality].into_iter();
    if let Some(quality) = qualities.find(|quality| !quality.trim().is_empty()) {
        settings.quality_video = quality;
    }
    if !own.folder.trim().is_empty() {
        settings.output_dir = own.folder;
    }
}

/// The language players start with, unless the download has none of it.
pub fn first_dub(episode: &Episode, settings: &Download) -> String {
    let mut chosen = chosen(&episode.selected_dubs).into_iter();
    chosen
        .next()
        .unwrap_or_else(|| settings.default_audio.clone())
}

/// The dubs that a finished file has to contain.
pub fn requested_dubs(episode: &Episode, settings: &Download) -> Vec<String> {
    let mut dubs = chosen(&episode.selected_dubs);
    if dubs.is_empty() && settings.download_multiple_dubs {
        dubs = distinct(&settings.dub_languages);
    }
    if dubs.is_empty() {
        dubs = vec![settings.default_audio.clone()];
    }
    dubs
}

/// The subtitles that a finished file has to contain. `all` stands for every language.
pub fn requested_subtitles(episode: &Episode, settings: &Download) -> Vec<String> {
    if settings.skip_subs {
        return Vec::new();
    }
    let mut subtitles = chosen(&episode.selected_subs);
    if subtitles.is_empty() {
        subtitles = distinct(&settings.soft_subs);
    }
    subtitles.retain(|locale| !locale.eq_ignore_ascii_case("none"));
    subtitles
}

/// The subtitles to load, if there are any in these languages.
pub fn subtitles_to_load(episode: &Episode, settings: &Download) -> Vec<String> {
    let nothing_is_chosen = chosen(&episode.selected_subs).is_empty();
    match nothing_is_chosen && settings.soft_subs.is_empty() && !settings.skip_subs {
        true => distinct(&settings.subtitle_languages),
        false => requested_subtitles(episode, settings),
    }
}

/// The dubs and subtitles that a file made now would contain. Languages that Crunchyroll does not
/// have are left out once it is known which it has. Nothing is returned if that has to be known.
pub fn expected(episode: &Episode, settings: &Download) -> Option<(Vec<String>, Vec<String>)> {
    let versions = episode.versions.iter().flatten();
    let versions = distinct(versions.map(|version| &version.audio_locale));
    let mut dubs = requested_dubs(episode, settings);
    if dubs.iter().any(|dub| contains(&versions, dub)) {
        dubs.retain(|dub| contains(&versions, dub));
        if settings.download_first_available_dub {
            dubs.truncate(1);
        }
    }
    if settings.no_audio {
        dubs.clear();
    }
    let available = &episode.subtitle_locales;
    let mut subtitles = requested_subtitles(episode, settings);
    if contains(&subtitles, "all") {
        subtitles = available.clone();
        if subtitles.is_empty() {
            return None;
        }
    } else if !available.is_empty() {
        subtitles.retain(|locale| contains(available, locale));
    }
    Some((dubs, subtitles))
}

/// The dubs to load besides that of the chosen version, in the order of the settings.
pub fn further_dubs(episode: &Episode, settings: &Download) -> Vec<String> {
    let mut dubs = chosen(&episode.selected_dubs);
    let is_wanted = settings.download_multiple_dubs || dubs.len() > 1;
    if settings.no_audio || settings.download_first_available_dub || !is_wanted {
        return Vec::new();
    }
    if dubs.is_empty() {
        dubs = distinct(&settings.dub_languages);
    }
    let versions = episode.versions.as_deref().unwrap_or_default();
    dubs.retain(|dub| {
        !dub.eq_ignore_ascii_case(&episode.audio_locale) && version_in(versions, dub).is_some()
    });
    dubs
}

/// Whether the episode cannot be downloaded without the details that Crunchyroll has.
pub fn needs_details(episode: &Episode, settings: &Download) -> bool {
    let is_missing = |text: &str| text.trim().is_empty();
    let needs_subtitles =
        episode.subtitle_locales.is_empty() && !requested_subtitles(episode, settings).is_empty();
    needs_versions(episode, settings)
        || is_missing(episode.series_id.as_deref().unwrap_or_default())
        || is_missing(&episode.series_title)
        || needs_subtitles
}

/// The versions that came with a request may be old or incomplete, which only matters if a
/// certain one is wanted.
fn needs_versions(episode: &Episode, settings: &Download) -> bool {
    let versions = episode.versions.as_deref().unwrap_or_default();
    let has_roles = versions.iter().any(|version| version.roles.is_some());
    versions.is_empty()
        || settings.download_description_audio && !has_roles
        || !chosen(&episode.selected_dubs).is_empty()
}

/// Completes an episode with what Crunchyroll says about it, which also corrects old ids of its
/// versions.
pub fn take_details(episode: &mut Episode, found: Episode, settings: &Download) {
    let has_versions = found.versions.as_ref().is_some_and(|v| !v.is_empty());
    if has_versions || needs_versions(episode, settings) {
        episode.versions = found.versions;
        episode.audio_locale = found.audio_locale;
    }
    episode.subtitle_locales = distinct(&found.subtitle_locales);

    let has_text = |text: &Option<String>| text.as_ref().is_some_and(|text| !text.is_empty());
    let replace = |known: &mut Option<String>, found: Option<String>| {
        if has_text(&found) {
            *known = found;
        }
    };
    replace(&mut episode.series_id, found.series_id);
    replace(&mut episode.season_id, found.season_id);
    replace(&mut episode.season_title, found.season_title);
    replace(&mut episode.episode, found.episode);
    if !found.guid.is_empty() {
        episode.guid = found.guid;
    }
    if !found.series_title.is_empty() {
        episode.series_title = found.series_title;
    }
    // An episode can be queued by its id alone, for example from History.
    if episode.season_number <= 0 {
        episode.season_number = found.season_number;
    }
    if episode.episode_number <= 0 {
        episode.episode_number = found.episode_number;
    }
    if !has_text(&episode.thumbnail_url) {
        episode.thumbnail_url = found.thumbnail_url;
    }
    if !has_text(&episode.cover_art_url) {
        episode.cover_art_url = found.cover_art_url;
    }
    if episode.images.is_empty() {
        episode.images = found.images;
    }
}

/// Why an episode without all wanted languages is not downloaded.
pub fn missing_languages(episode: &Episode, settings: &Download) -> Option<String> {
    let versions = episode.versions.iter().flatten();
    let dubs = distinct(versions.map(|version| &version.audio_locale));
    let mut missing_dubs = chosen(&episode.selected_dubs);
    if missing_dubs.is_empty() {
        missing_dubs = distinct(&settings.dub_languages);
    }
    let has_any = missing_dubs.iter().any(|dub| contains(&dubs, dub));
    if settings.download_first_available_dub && has_any {
        missing_dubs.clear();
    }
    missing_dubs.retain(|dub| !contains(&dubs, dub));

    let mut missing_subs = requested_subtitles(episode, settings);
    if contains(&missing_subs, "all") {
        missing_subs.clear();
    }
    missing_subs.retain(|locale| !contains(&episode.subtitle_locales, locale));

    let kinds = [("dubs", missing_dubs), ("subs", missing_subs)];
    let missing = kinds.iter().filter(|(_, locales)| !locales.is_empty());
    let reasons: Vec<_> = missing
        .map(|(kind, locales)| format!("missing {kind}: {}", locales.join(", ")))
        .collect();
    (!reasons.is_empty()).then(|| {
        format!(
            "Skipping download - episode does not have all selected languages ({})",
            reasons.join("; ")
        )
    })
}

/// Chooses the version whose video is downloaded. Returns its id, and notes its language in the
/// episode.
pub fn choose_version(episode: &mut Episode, settings: &Download) -> String {
    let version = version(episode, settings).cloned();
    let id = match version {
        Some(version) => {
            episode.audio_locale = version.audio_locale.clone();
            episode.locale = version.audio_locale;
            version.guid
        }
        None => String::new(),
    };
    match without_prefix(&id) {
        "" => without_prefix(&episode.id).to_owned(),
        id => id.to_owned(),
    }
}

fn version<'a>(episode: &'a Episode, settings: &Download) -> Option<&'a EpisodeVersion> {
    let versions = episode.versions.as_deref().unwrap_or_default();
    let mut dubs = versions.iter().filter(|version| !version.is_description());
    let mut wanted = chosen(&episode.selected_dubs);
    if wanted.is_empty() {
        wanted = distinct(&settings.dub_languages);
    }
    let own = version_in(versions, &episode.audio_locale);
    let is_wanted = wanted.is_empty() || contains(&wanted, &episode.audio_locale);
    let own_first = own.filter(|_| is_wanted && !settings.download_first_available_dub);
    own_first
        .or_else(|| wanted.iter().find_map(|dub| version_in(versions, dub)))
        .or(own)
        .or_else(|| version_in(versions, &settings.default_audio))
        .or_else(|| dubs.clone().find(|version| version.original))
        .or_else(|| dubs.next())
}

fn version_in<'a>(versions: &'a [EpisodeVersion], locale: &str) -> Option<&'a EpisodeVersion> {
    let mut versions = versions.iter();
    versions.find(|version| {
        !version.is_description() && version.audio_locale.eq_ignore_ascii_case(locale)
    })
}

/// Some lists give ids such as `episode:GEXAMPLE1`.
pub fn without_prefix(id: &str) -> &str {
    id.split(':').nth(1).unwrap_or(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(locales: &[&str]) -> Vec<String> {
        locales.iter().map(|locale| locale.to_string()).collect()
    }

    fn version(locale: &str, original: bool) -> EpisodeVersion {
        EpisodeVersion {
            audio_locale: locale.into(),
            guid: format!("episode:{locale}"),
            original,
            ..EpisodeVersion::default()
        }
    }

    /// An episode in Japanese and English, for which the user chose dubs.
    fn episode(dubs: &[&str]) -> Episode {
        Episode {
            id: "E1".into(),
            series_id: Some("SHOW".into()),
            series_title: "The Example".into(),
            versions: Some(vec![version("ja-JP", true), version("en-US", false)]),
            subtitle_locales: list(&["en-US", "es-419"]),
            selected_dubs: Some(list(dubs)),
            ..Episode::default()
        }
    }

    fn settings(dubs: &[&str], subs: &[&str]) -> Download {
        Download {
            dub_languages: list(dubs),
            soft_subs: list(subs),
            ..Download::default()
        }
    }

    #[test]
    fn what_is_set_for_a_show_applies_unless_the_episode_says_otherwise() {
        let own = Overrides {
            dubs: list(&["en-US"]),
            quality: "480".into(),
            folder: "/shows".into(),
            ..Overrides::default()
        };
        let mut plain = episode(&[]);
        let mut changed = settings(&["ja-JP"], &[]);
        apply_overrides(&mut plain, &mut changed, own.clone());
        assert_eq!(plain.selected_dubs, Some(list(&["en-US"])));
        assert_eq!(changed.quality_video, "480");
        assert_eq!(changed.output_dir, "/shows");
        assert_eq!(changed.dub_languages, list(&["ja-JP"]));

        let mut chosen = Episode {
            video_quality: Some("1080".into()),
            ..episode(&["ja-JP"])
        };
        apply_overrides(&mut chosen, &mut changed, own);
        assert_eq!(chosen.selected_dubs, Some(list(&["ja-JP"])));
        assert_eq!(changed.quality_video, "1080");
    }

    #[test]
    fn a_file_is_expected_to_have_what_crunchyroll_has() {
        let several = Download {
            download_multiple_dubs: true,
            ..settings(&["de-DE", "en-US", "ja-JP"], &["en-US", "de-DE"])
        };
        let known = (list(&["en-US", "ja-JP"]), list(&["en-US"]));
        assert_eq!(expected(&episode(&[]), &several), Some(known));
        let unknown = Episode::default();
        let wanted = (
            list(&["de-DE", "en-US", "ja-JP"]),
            list(&["en-US", "de-DE"]),
        );
        assert_eq!(expected(&unknown, &several), Some(wanted));

        let first = Download {
            download_first_available_dub: true,
            ..settings(&[], &["all"])
        };
        let one = (list(&["en-US"]), list(&["en-US", "es-419"]));
        assert_eq!(expected(&episode(&["en-US", "ja-JP"]), &first), Some(one));
        assert_eq!(expected(&unknown, &first), None);
    }

    #[test]
    fn details_are_loaded_when_the_request_cannot_be_trusted() {
        let settings = settings(&["ja-JP"], &["en-US"]);
        assert!(!needs_details(&episode(&[" "]), &settings));
        assert!(needs_details(&episode(&["en-US"]), &settings));
        let without = |change: fn(&mut Episode)| {
            let mut episode = episode(&[]);
            change(&mut episode);
            needs_details(&episode, &settings)
        };
        assert!(without(|episode| episode.versions = None));
        assert!(without(|episode| episode.series_id = None));
        assert!(without(|episode| episode.subtitle_locales.clear()));
        let descriptions = Download {
            download_description_audio: true,
            ..settings.clone()
        };
        assert!(needs_details(&episode(&[]), &descriptions));
    }

    #[test]
    fn details_fill_gaps_and_correct_what_was_queued() {
        let mut queued = Episode {
            season_number: 3,
            thumbnail_url: Some("own".into()),
            subtitle_locales: Vec::new(),
            ..episode(&["en-US"])
        };
        let found = Episode {
            series_title: "The Real Title".into(),
            season_number: 1,
            episode_number: 7,
            thumbnail_url: Some("other".into()),
            cover_art_url: Some("cover".into()),
            versions: Some(vec![version("de-DE", false)]),
            ..episode(&[])
        };
        take_details(&mut queued, found, &Download::default());
        assert_eq!(queued.series_title, "The Real Title");
        assert_eq!((queued.season_number, queued.episode_number), (3, 7));
        assert_eq!(queued.thumbnail_url.as_deref(), Some("own"));
        assert_eq!(queued.cover_art_url.as_deref(), Some("cover"));
        assert_eq!(queued.subtitle_locales, list(&["en-US", "es-419"]));
        assert_eq!(queued.versions.unwrap()[0].audio_locale, "de-DE");
    }

    #[test]
    fn known_versions_are_corrected_but_never_lost() {
        let settings = Download::default();
        let mut known = episode(&[]);
        let mut found = episode(&[]);
        found.versions.as_mut().unwrap()[0].guid = "current".into();
        take_details(&mut known, found, &settings);
        assert_eq!(known.versions.as_ref().unwrap()[0].guid, "current");

        let unknown = Episode {
            versions: Some(Vec::new()),
            ..episode(&[])
        };
        take_details(&mut known, unknown, &settings);
        assert_eq!(known.versions.unwrap()[0].guid, "current");
    }

    #[test]
    fn an_episode_without_all_wanted_languages_is_recognized() {
        let missing = |episode: &Episode, settings: &Download| missing_languages(episode, settings);
        let usual = settings(&["ja-JP"], &["en-US"]);
        assert_eq!(missing(&episode(&["en-us"]), &usual), None);
        let german = missing(&episode(&["de-DE", "en-US"]), &settings(&[], &["fr-FR"]));
        assert_eq!(
            german.unwrap(),
            "Skipping download - episode does not have all selected languages \
             (missing dubs: de-DE; missing subs: fr-FR)"
        );
        // One of the dubs is enough if only the first one is wanted.
        let first = Download {
            download_first_available_dub: true,
            ..usual.clone()
        };
        assert_eq!(missing(&episode(&["de-DE", "en-US"]), &first), None);
        assert!(missing(&episode(&["de-DE"]), &first).is_some());
        for word in ["all", "none"] {
            assert_eq!(missing(&episode(&[]), &settings(&["ja-JP"], &[word])), None);
        }
        let without = Download {
            skip_subs: true,
            ..settings(&["ja-JP"], &["fr-FR"])
        };
        assert_eq!(missing(&episode(&[]), &without), None);
    }

    #[test]
    fn the_version_follows_the_wanted_languages() {
        let chosen = |dubs: &[&str], settings: &Download| {
            let mut episode = episode(dubs);
            let id = choose_version(&mut episode, settings);
            assert_eq!(id, episode.audio_locale);
            assert_eq!(id, episode.locale);
            id
        };
        assert_eq!(chosen(&[], &settings(&["en-US", "ja-JP"], &[])), "ja-JP");
        assert_eq!(chosen(&["en-US", "ja-JP"], &settings(&[], &[])), "ja-JP");
        assert_eq!(chosen(&["en-US"], &settings(&["ja-JP"], &[])), "en-US");
        assert_eq!(chosen(&["de-DE"], &settings(&["ja-JP"], &[])), "ja-JP");
        let first = Download {
            download_first_available_dub: true,
            ..Download::default()
        };
        assert_eq!(chosen(&["de-DE", "en-US", "ja-JP"], &first), "en-US");

        let mut plain = Episode {
            versions: None,
            ..episode(&[])
        };
        assert_eq!(choose_version(&mut plain, &first), "E1");
    }

    #[test]
    fn a_described_version_is_not_taken_for_a_dub() {
        let described = |locale: &str| EpisodeVersion {
            guid: "described".into(),
            roles: Some(list(&["description"])),
            ..version(locale, false)
        };
        let mut several = episode(&["ja-JP", "en-US"]);
        let versions = several.versions.as_mut().unwrap();
        versions.insert(0, described("en-US"));
        versions.push(described("de-DE"));
        let further = |dubs: &[&str]| {
            let mut episode = several.clone();
            episode.selected_dubs = Some(list(dubs));
            episode.audio_locale = "ja-JP".into();
            further_dubs(&episode, &settings(&[], &[]))
        };
        assert_eq!(further(&["ja-JP", "en-US", "de-DE"]), ["en-US"]);

        let mut chosen = |dubs: &[&str]| {
            several.selected_dubs = Some(list(dubs));
            choose_version(&mut several.clone(), &settings(&[], &[]))
        };
        assert_eq!(chosen(&["en-US"]), "en-US");
        assert_eq!(chosen(&["de-DE"]), "ja-JP");
    }

    #[test]
    fn several_dubs_are_loaded_if_several_are_chosen() {
        let further = |dubs: &[&str], settings: &Download| further_dubs(&episode(dubs), settings);
        let one = settings(&["ja-JP", "en-US"], &[]);
        assert!(further(&[], &one).is_empty());
        assert_eq!(further(&["ja-JP", "en-US", "de-DE"], &one), ["en-US"]);
        let several = Download {
            download_multiple_dubs: true,
            ..one
        };
        assert_eq!(further(&[], &several), ["en-US"]);
        let first = Download {
            download_first_available_dub: true,
            ..several
        };
        assert!(further(&["ja-JP", "en-US"], &first).is_empty());
    }
}

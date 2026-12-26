//! Names finished files and the folders they go into.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::catalog::Episode;
use crate::config::{self, Config};
use crate::sonarr::{self, NamingRules};

/// File systems accept 255 bytes. The rest is for the extension and for names of unfinished files.
const LONGEST_NAME: usize = 220;

/// What Sonarr knows about an episode.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InSonarr {
    pub series: Option<sonarr::Series>,
    pub episode: Option<sonarr::Episode>,
    pub rules: NamingRules,
}

pub struct Naming<'a> {
    pub episode: &'a Episode,
    pub sonarr: &'a InSonarr,
    pub settings: &'a Config,
}

enum Value {
    /// Text from a title, which may hold characters that no file name can have.
    Title(String),
    Code(String),
    Number(f64),
}

impl Naming<'_> {
    /// Where the file belongs in the output folder, without its extension. The quality is a
    /// height such as `1080`, or `best` as long as it is not known.
    pub fn path(&self, quality: &str) -> PathBuf {
        let mut path = self.folder();
        let template = self.template().replace('\\', "/");
        let (folders, name) = template.rsplit_once('/').unwrap_or(("", &template));
        let title = self.title();
        for folder in folders.split('/') {
            path.push(self.fill(folder, quality, &title));
        }
        path.push(self.name(name, quality, title));
        path
    }

    fn template(&self) -> &str {
        let download = &self.settings.download;
        let usual = config::Download::default().filename_template;
        // The older setting counts as long as the newer one was never changed.
        match download.filename_template.as_str() {
            template if template.is_empty() || template == usual => &download.filename,
            template => template,
        }
    }

    /// `<series>/Season 01`, with the names Sonarr uses if it has the series.
    fn folder(&self) -> PathBuf {
        let series_title = &self.episode.series_title;
        if !self.settings.download.organize_into_folders || series_title.trim().is_empty() {
            return PathBuf::new();
        }
        let series = self.sonarr.series.as_ref();
        let own_folder = series.map_or("", |series| {
            let path = series.path.trim_end_matches(['/', '\\']);
            path.rsplit(['/', '\\']).next().unwrap_or_default()
        });
        let title = series.map_or("", |series| &series.title);
        let names = [own_folder, title, series_title];
        let name = names.into_iter().find(|name| !name.trim().is_empty());
        let name = name.map(safe_folder).unwrap_or_default();
        if name.is_empty() {
            return PathBuf::new();
        }
        let season = match self.numbered_as() {
            Some(episode) => episode.season_number,
            None => self.episode.season_number,
        };
        let season = safe_folder(&self.sonarr.rules.season_folder(season));
        Path::new(&name).join(season)
    }

    /// The episode in Sonarr whose number and title the file gets.
    fn numbered_as(&self) -> Option<&sonarr::Episode> {
        let is_wanted = self.settings.sonarr.use_sonarr_numbering;
        self.sonarr.episode.as_ref().filter(|_| is_wanted)
    }

    fn title(&self) -> String {
        match self.numbered_as() {
            Some(episode) if !episode.title.is_empty() => self.sonarr.rules.clean(&episode.title),
            _ => self.episode.title.clone(),
        }
    }

    fn name(&self, template: &str, quality: &str, title: String) -> String {
        let name = self.fill(template, quality, &title);
        if name.is_empty() {
            return self.episode.id.clone();
        }
        let excess = name.len().saturating_sub(LONGEST_NAME);
        if excess == 0 {
            return name;
        }
        // The title is what can be missed first. The numbers and the quality stay.
        let shorter = cut(&title, title.len().saturating_sub(excess)).trim_end();
        let name = self.fill(template, quality, shorter);
        let name = cut(&name, LONGEST_NAME).trim_end().to_owned();
        tracing::warn!("The file name is too long and was shortened to {name}");
        name
    }

    /// Replaces `${name}`, `{Name}` and `{name:00}`.
    fn fill(&self, template: &str, quality: &str, title: &str) -> String {
        static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\$\{([A-Za-z0-9]+)\}|\{([A-Za-z0-9 ]+?)(?::([^}]+))?\}").unwrap()
        });
        let download = &self.settings.download;
        let filled = TOKEN.replace_all(template, |found: &Captures| {
            let is_older_form = found.get(1).is_some();
            let name = found
                .get(1)
                .or(found.get(2))
                .map_or("", |name| name.as_str());
            let Some(value) = self.value(name, quality, title) else {
                return match is_older_form {
                    true => String::new(),
                    false => found[0].to_owned(),
                };
            };
            match value {
                Value::Title(text) => match download.filename_whitespace_substitute.as_str() {
                    "" => safe(&text),
                    substitute => safe(&text).replace(' ', substitute),
                },
                Value::Code(text) => safe(&text),
                Value::Number(number) => {
                    let digits = match found.get(3) {
                        Some(format) => digits_of(format.as_str()),
                        None if is_older_form => usize::try_from(download.leading_numbers).ok(),
                        None => None,
                    };
                    padded(number, digits.unwrap_or_default())
                }
            }
        });
        safe(&filled)
    }

    fn value(&self, name: &str, quality: &str, title: &str) -> Option<Value> {
        let episode = self.episode;
        let sonarr = self.sonarr;
        let numbered_as = self.numbered_as();
        let code = |text: &str| Some(Value::Code(text.to_owned()));
        let optional = |text: &Option<String>| Some(Value::Code(text.clone().unwrap_or_default()));
        let own_title = |text: &str| Some(Value::Title(text.to_owned()));
        let sonarr_title = |title: &str| Some(Value::Title(sonarr.rules.clean(title)));
        let height: Option<u32> = quality.trim().trim_end_matches('p').parse().ok();
        let named = |prefix: &str| {
            Some(Value::Code(match height {
                Some(height) => format!("{prefix}{height}p"),
                None => quality.to_owned(),
            }))
        };

        let name = name.replace(' ', "").to_lowercase();
        match name.as_str() {
            "title" | "episodetitle" => own_title(title),
            "crtitle" | "crepisodetitle" => own_title(&episode.title),
            "seriestitle" => match &sonarr.series {
                Some(series)
                    if self.settings.sonarr.use_sonarr_numbering && !series.title.is_empty() =>
                {
                    sonarr_title(&series.title)
                }
                _ => own_title(&episode.series_title),
            },
            "crseriestitle" => own_title(&episode.series_title),
            "sonarrseriestitle" => sonarr_title(&sonarr.series.as_ref()?.title),
            "sonarrseriesreleaseyear" => code(&sonarr.series.as_ref()?.year.to_string()),
            "sonarrepisodetitle" => sonarr_title(&sonarr.episode.as_ref()?.title),
            "episode" => Some(Value::Number(match numbered_as {
                Some(target) => target.episode_number.into(),
                None => number_of(episode),
            })),
            "season" => Some(Value::Number(match numbered_as {
                Some(target) => target.season_number.into(),
                None => episode.season_number.into(),
            })),
            "seasontitle" => own_title(episode.season_title.as_deref().unwrap_or_default()),
            "dubs" => {
                let chosen = episode
                    .selected_dubs
                    .as_ref()
                    .filter(|dubs| !dubs.is_empty());
                let dubs = chosen.unwrap_or(&self.settings.download.dub_languages);
                own_title(&dubs.join(", "))
            }
            "height" => Some(Value::Number(height.unwrap_or_default().into())),
            "width" => {
                let height = f64::from(height.unwrap_or_default());
                Some(Value::Number((height * 16.0 / 9.0).round()))
            }
            "quality" => named(""),
            // Sonarr calls everything from a streaming service WEBDL.
            "qualityfull" | "qualitytitle" => named("WEBDL-"),
            "audiolang" | "audiolanguage" => {
                let chosen = episode.selected_dubs.iter().flatten();
                let chosen = chosen.map(|dub| dub.trim()).find(|dub| !dub.is_empty());
                code(chosen.unwrap_or(&self.settings.download.default_audio))
            }
            "id" | "episodeid" => code(&episode.id),
            "guid" => code(&episode.guid),
            "seriesid" => optional(&episode.series_id),
            "seasonid" => optional(&episode.season_id),
            _ => None,
        }
    }
}

/// The number of an episode, which may be one between two others, such as `12.5`.
fn number_of(episode: &Episode) -> f64 {
    let label = episode.episode.as_deref().unwrap_or_default().trim();
    let number: Option<f64> = label.parse().ok();
    match number.filter(|number| number.is_finite()) {
        Some(number) => (number * 10.0).round() / 10.0,
        None => episode.episode_number.into(),
    }
}

/// `00`, `D2` and `2` all ask for two digits.
fn digits_of(format: &str) -> Option<usize> {
    if format.chars().all(|digit| digit == '0') {
        return Some(format.len());
    }
    let digits: usize = format.trim_start_matches(['D', 'd']).parse().ok()?;
    (digits <= 9).then_some(digits)
}

/// Pads the part before the point.
fn padded(number: f64, digits: usize) -> String {
    let text = number.to_string();
    let (whole, _) = text.split_once('.').unwrap_or((&text, ""));
    let missing = digits.saturating_sub(whole.len());
    "0".repeat(missing) + &text
}

/// A name without anything that some system does not allow in the name of a file.
pub fn safe(name: &str) -> String {
    let is_allowed = |c: &char| !c.is_control() && !r#"/?<>\:*|""#.contains(*c);
    let name: String = name.chars().filter(is_allowed).collect();
    let name = name.trim_end_matches(['.', ' ']);
    match is_reserved(name) {
        true => String::new(),
        false => name.to_owned(),
    }
}

/// Windows keeps some names for devices, with any extension.
fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().to_lowercase();
    if matches!(stem.as_str(), "con" | "prn" | "aux" | "nul") {
        return true;
    }
    let port = stem.strip_prefix("com").or(stem.strip_prefix("lpt"));
    port.is_some_and(|port| port.len() == 1 && port.as_bytes()[0].is_ascii_digit())
}

fn safe_folder(name: &str) -> String {
    let words: Vec<_> = name.split_whitespace().collect();
    safe(&words.join(" "))
}

/// The start of a text, with at most this many bytes.
fn cut(text: &str, most: usize) -> &str {
    let mut end = most.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str =
        "{Series Title} - S{season:00}E{episode:00} - {Episode Title} {Quality Full}";

    fn episode() -> Episode {
        Episode {
            id: "GEP".into(),
            title: "The Title".into(),
            series_title: "My Show".into(),
            season_number: 2,
            episode_number: 5,
            episode: Some("5".into()),
            ..Episode::default()
        }
    }

    fn in_sonarr(series: &str, season_number: i32, episode_number: i32, title: &str) -> InSonarr {
        InSonarr {
            series: Some(sonarr::Series {
                title: series.into(),
                ..sonarr::Series::default()
            }),
            episode: Some(sonarr::Episode {
                season_number,
                episode_number,
                title: title.into(),
                ..sonarr::Episode::default()
            }),
            ..InSonarr::default()
        }
    }

    fn settings(template: &str) -> Config {
        let mut settings = Config::default();
        settings.download.filename_template = template.into();
        settings.download.organize_into_folders = false;
        settings.sonarr.use_sonarr_numbering = true;
        settings
    }

    fn name(template: &str, episode: &Episode, sonarr: &InSonarr) -> String {
        name_with(&settings(template), episode, sonarr)
    }

    fn name_with(settings: &Config, episode: &Episode, sonarr: &InSonarr) -> String {
        let naming = Naming {
            episode,
            sonarr,
            settings,
        };
        let path = naming.path("1080").to_string_lossy().into_owned();
        path.replace('\\', "/")
    }

    #[test]
    fn without_sonarr_the_names_of_crunchyroll_are_used() {
        let nothing = InSonarr::default();
        assert_eq!(
            name(FULL, &episode(), &nothing),
            "My Show - S02E05 - The Title WEBDL-1080p"
        );
        let special = Episode {
            episode: Some("12.5".into()),
            ..episode()
        };
        assert_eq!(
            name("S${season}E${episode}", &special, &nothing),
            "S02E12.5"
        );
        assert_eq!(
            name("{EPISODE:000} {quality}", &special, &nothing),
            "012.5 1080p"
        );
        assert_eq!(
            name("${nothing}{Nothing} a", &episode(), &nothing),
            "{Nothing} a"
        );
    }

    #[test]
    fn sonarr_gives_the_number_and_both_titles() {
        let sonarr = in_sonarr("Canonical: Series", 3, 7, "Canonical: Episode");
        assert_eq!(
            name(FULL, &episode(), &sonarr),
            "Canonical - Series - S03E07 - Canonical - Episode WEBDL-1080p"
        );
        let original = "{crSeriesTitle} {crEpisodeTitle}";
        assert_eq!(name(original, &episode(), &sonarr), "My Show The Title");

        let mut settings = settings("S{season:00}E{episode:00} {title} {sonarrEpisodeTitle}");
        settings.sonarr.use_sonarr_numbering = false;
        assert_eq!(
            name_with(&settings, &episode(), &sonarr),
            "S02E05 The Title Canonical - Episode"
        );
    }

    #[test]
    fn a_title_never_makes_a_folder() {
        let nothing = InSonarr::default();
        let episode = Episode {
            title: "Part 1/2: What?".into(),
            series_title: "..".into(),
            ..episode()
        };
        assert_eq!(name("{title}", &episode, &nothing), "Part 12 What");
        assert_eq!(name("${title}", &episode, &nothing), "Part 12 What");
        // A series without a usable name must not lead out of the output folder.
        assert_eq!(
            name("{seriesTitle}/{title}", &episode, &nothing),
            "Part 12 What"
        );
        assert_eq!(name("{seriesTitle}", &episode, &nothing), "GEP");
    }

    #[test]
    fn spaces_can_be_replaced() {
        let mut settings = settings("{Series Title} {title}");
        settings.download.filename_whitespace_substitute = "_".into();
        let name = name_with(&settings, &episode(), &InSonarr::default());
        assert_eq!(name, "My_Show The_Title");
    }

    #[test]
    fn a_long_name_loses_the_end_of_its_title() {
        let title = "The Klutzy Health Representative and the Schoolgirl Who Slips Often / Taking \
                     More Supplementary Lessons With the Klutz on the Day Her Little Sister Is \
                     Touring the Klutz's School";
        let episode = Episode {
            series_title: "The Klutzy Class Monitor and the Girl with the Short Skirt".into(),
            ..episode()
        };
        let mut sonarr = in_sonarr("", 1, 5, title);
        let short = name(FULL, &episode, &sonarr);
        assert!((210..=LONGEST_NAME).contains(&short.len()), "{short}");
        assert!(short.contains(" - S01E05 - The Klutzy Health"), "{short}");
        assert!(short.ends_with(" WEBDL-1080p"), "{short}");

        sonarr.episode.as_mut().unwrap().title = "不器用な保健委員".repeat(20);
        let short = name(FULL, &episode, &sonarr);
        assert!(short.len() <= LONGEST_NAME && short.ends_with(" WEBDL-1080p"));
    }

    #[test]
    fn a_series_folder_is_the_one_sonarr_uses() {
        let mut settings = settings("{title}");
        settings.download.organize_into_folders = true;
        let mut sonarr = in_sonarr("Display: Title", 0, 5, "Title");
        let name = |sonarr: &InSonarr| name_with(&settings, &episode(), sonarr);
        assert_eq!(name(&sonarr), "Display Title/Specials/Title");
        sonarr.series.as_mut().unwrap().path = "/tv/My Show (2026)/".into();
        assert_eq!(name(&sonarr), "My Show (2026)/Specials/Title");
        assert_eq!(name(&InSonarr::default()), "My Show/Season 02/The Title");
    }

    #[test]
    fn names_that_some_system_does_not_allow_are_changed() {
        assert_eq!(safe("Wistoria: Wand and Sword"), "Wistoria Wand and Sword");
        assert_eq!(safe("What...  "), "What");
        assert_eq!(safe("Con.txt"), "");
        assert_eq!(safe("Console"), "Console");
        assert_eq!(safe(".."), "");
    }
}

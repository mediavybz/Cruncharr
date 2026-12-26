//! The rules by which Sonarr turns titles into file and folder names.

use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NamingRules {
    pub replace_illegal_characters: bool,
    /// What becomes of a colon, by the numbers Sonarr uses.
    pub colon_replacement_format: i32,
    pub custom_colon_replacement_format: String,
    pub season_folder_format: String,
    pub specials_folder_format: String,
}

const DELETE: i32 = 0;
const DASH: i32 = 1;
const SPACE_DASH: i32 = 2;
const SPACE_DASH_SPACE: i32 = 3;
const SMART: i32 = 4;
const CUSTOM: i32 = 5;

impl Default for NamingRules {
    fn default() -> Self {
        Self {
            replace_illegal_characters: true,
            colon_replacement_format: SMART,
            custom_colon_replacement_format: String::new(),
            season_folder_format: "Season {season:00}".into(),
            specials_folder_format: "Specials".into(),
        }
    }
}

impl NamingRules {
    /// The title as Sonarr writes it in a file name.
    pub fn clean(&self, title: &str) -> String {
        let mut text = match self.colon_replacement_format {
            _ if !self.replace_illegal_characters => title.replace(':', ""),
            DELETE => title.replace(':', ""),
            DASH => title.replace(':', "-"),
            SPACE_DASH => title.replace(':', " -"),
            SPACE_DASH_SPACE => title.replace(':', " - "),
            SMART => title.replace(": ", " - ").replace(':', "-"),
            CUSTOM => title.replace(':', &self.custom_colon_replacement_format),
            // A newer Sonarr may add others.
            _ => title.replace(':', ""),
        };
        const ILLEGAL: [(char, &str); 8] = [
            ('\\', "+"),
            ('/', "+"),
            ('<', ""),
            ('>', ""),
            ('?', "!"),
            ('*', "-"),
            ('|', ""),
            ('"', ""),
        ];
        for (character, replacement) in ILLEGAL {
            let replacement = match self.replace_illegal_characters {
                true => replacement,
                false => "",
            };
            text = text.replace(character, replacement);
        }
        without_repeated_separators(&text)
            .trim_start_matches([' ', '.'])
            .trim_end_matches(' ')
            .to_owned()
    }

    pub fn season_folder(&self, season: i32) -> String {
        static NUMBER: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)\{season(?::(0+))?\}").unwrap());
        let (format, usual) = match season {
            0 => (&self.specials_folder_format, "Specials".to_owned()),
            _ => (&self.season_folder_format, format!("Season {season:02}")),
        };
        let name = NUMBER.replace_all(format, |found: &Captures| {
            let width = found.get(1).map_or(0, |zeros| zeros.len());
            format!("{season:0width$}")
        });
        let name = self.clean(&name);
        match name.trim().is_empty() {
            true => usual,
            false => name,
        }
    }
}

fn without_repeated_separators(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut last = None;
    for character in text.chars() {
        let is_separator = matches!(character, '-' | ' ' | '.' | '_');
        if !(is_separator && last == Some(character)) {
            result.push(character);
        }
        last = Some(character);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_colon_becomes_what_sonarr_is_set_to() {
        let written = [
            (SMART, "CSI - Vegas"),
            (DASH, "CSI- Vegas"),
            (DELETE, "CSI Vegas"),
            (SPACE_DASH, "CSI - Vegas"),
            (SPACE_DASH_SPACE, "CSI - Vegas"),
            (CUSTOM, "CSI~ Vegas"),
        ];
        for (colon_replacement_format, expected) in written {
            let rules = NamingRules {
                colon_replacement_format,
                custom_colon_replacement_format: "~".into(),
                ..NamingRules::default()
            };
            assert_eq!(rules.clean("CSI: Vegas"), expected);
        }
    }

    #[test]
    fn illegal_characters_and_repeated_separators_are_replaced() {
        let written = [
            (
                "Part One / Part Two: Finale?",
                "Part One + Part Two - Finale!",
            ),
            ("---- Is All You Need", "- Is All You Need"),
            ("A....B", "A.B"),
            ("A__B", "A_B"),
        ];
        for (title, expected) in written {
            assert_eq!(NamingRules::default().clean(title), expected);
        }
        let rules = NamingRules {
            replace_illegal_characters: false,
            ..NamingRules::default()
        };
        assert_eq!(rules.clean("What? A/B: C"), "What AB C");
    }

    #[test]
    fn a_season_folder_follows_the_format_in_sonarr() {
        let rules = NamingRules::default();
        assert_eq!(rules.season_folder(0), "Specials");
        assert_eq!(rules.season_folder(1), "Season 01");
        assert_eq!(rules.season_folder(12), "Season 12");
        let rules = NamingRules {
            season_folder_format: "S{Season}".into(),
            specials_folder_format: String::new(),
            ..NamingRules::default()
        };
        assert_eq!(rules.season_folder(3), "S3");
        assert_eq!(rules.season_folder(0), "Specials");
    }
}

//! Which season and episode something is. Crunchyroll's own numbers cannot always be trusted.

use std::sync::LazyLock;

use regex::Regex;

macro_rules! pattern {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
    };
}

pattern!(REGULAR, r"^\d+(\.\d+)?(\s*-\s*\d+(\.\d+)?)?$");
pattern!(FRACTION, r"^\d+\.\d*[1-9]\d*$");
pattern!(SEASON_IN_IDENTIFIER, r"\|S(\d+)");
pattern!(SEASON_IN_TITLE, r"(?i)\bSeason\s+(\d+)\b");
pattern!(SPECIALS, r"(?i)\b(OVAs?|Specials?|Extras?)\b");
pattern!(DUB_SUFFIX, r"\(\w+ Dub\)");

/// True for `5`, `13.5` and `11-12`, but not for `OVA` or `FMI1`.
pub fn is_regular_number(label: &str) -> bool {
    REGULAR.is_match(label)
}

fn is_fractional_number(label: &str) -> bool {
    let parts: Vec<_> = label.split('-').map(str::trim).collect();
    parts.len() <= 2 && parts.iter().any(|part| FRACTION.is_match(part))
}

/// An inserted recap such as `13.5`, or an OVA. Sonarr keeps these in season 0.
///
/// `number` alone is no proof: a recap often repeats the number of the episode before it. A label
/// such as `FMI1` with a number is a regular episode of a saga.
pub fn is_special(label: Option<&str>, number: Option<i32>) -> bool {
    let Some(label) = label.filter(|label| !label.is_empty()) else {
        return false;
    };
    is_fractional_number(label)
        || !is_regular_number(label) && !number.is_some_and(|number| number > 0)
}

/// What the dubs of one episode have in common, to list them as one.
///
/// Several episodes of a season can be called `OVA`, so such a label counts only together with
/// the number.
pub fn group_label(label: Option<&str>, number: Option<i32>) -> Option<String> {
    match (label.filter(|label| !label.is_empty()), number) {
        (Some(label), Some(number)) if !is_regular_number(label) => {
            Some(format!("{label}#{number}"))
        }
        (Some(label), _) => Some(label.to_owned()),
        (None, number) => number.map(|number| number.to_string()),
    }
}

/// The season number in an identifier such as `GXXXXXXXX|S5|E10`. Newer ones have an id in that
/// place, `GZJH3DJ8E|S00364555|E4`, which is far longer.
pub fn season_in_identifier(identifier: Option<&str>) -> Option<i32> {
    let number = &SEASON_IN_IDENTIFIER.captures(identifier?)?[1];
    number.parse().ok().filter(|_| number.len() <= 2)
}

/// The season as Sonarr counts it: 0 for specials, then what the title says, then the identifier.
pub fn season_number(
    given: i32,
    season_title: Option<&str>,
    series_title: Option<&str>,
    identifier: Option<&str>,
) -> i32 {
    if is_special_season(season_title.unwrap_or_default(), series_title, identifier) {
        return 0;
    }
    let in_title = SEASON_IN_TITLE.captures(season_title.unwrap_or_default());
    in_title
        .and_then(|found| found[1].parse().ok())
        .or_else(|| season_in_identifier(identifier))
        .unwrap_or(given)
}

fn is_special_season(title: &str, series: Option<&str>, identifier: Option<&str>) -> bool {
    // A series may itself be called "Special ...".
    let series = series.unwrap_or_default();
    let title = match title.get(..series.len()) {
        Some(start) if start.eq_ignore_ascii_case(series) => &title[series.len()..],
        _ => title,
    };
    let has_no_season =
        |identifier: &str| !identifier.is_empty() && !SEASON_IN_IDENTIFIER.is_match(identifier);
    SPECIALS.is_match(title) || identifier.is_some_and(has_no_season)
}

pub fn without_dub_suffix(title: &str) -> String {
    DUB_SUFFIX.replace_all(title, "").trim_end().to_owned()
}

/// One title for all versions of an episode: the first that does not name a dub.
pub fn common_title<'a>(titles: impl Iterator<Item = &'a str> + Clone) -> String {
    let without_dub = titles.clone().find(|title| !DUB_SUFFIX.is_match(title));
    match without_dub.filter(|title| !title.trim().is_empty()) {
        Some(title) => title.to_owned(),
        None => without_dub_suffix(titles.clone().next().unwrap_or_default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specials_are_told_from_regular_episodes() {
        for (label, number, expected) in [
            ("1", Some(1), false),
            ("13.5", Some(13), true),
            (" 24.5 ", Some(24), true),
            ("24.0", Some(24), false),
            ("11.5-12", Some(11), true),
            ("11 - 12.5", Some(11), true),
            ("11-12", Some(11), false),
            ("FMI1", Some(1), false),
            ("OVA", Some(0), true),
            ("SP", None, true),
            ("", Some(0), false),
        ] {
            assert_eq!(
                is_special(Some(label), number),
                expected,
                "{label} {number:?}"
            );
        }
        assert!(!is_special(None, None));
    }

    #[test]
    fn a_shared_label_counts_only_with_its_number() {
        let group = |label, number| group_label(label, number);
        assert_eq!(group(Some("OVA"), Some(2)).as_deref(), Some("OVA#2"));
        assert_eq!(group(Some("12"), Some(12)).as_deref(), Some("12"));
        assert_eq!(group(Some("11-12"), Some(11)).as_deref(), Some("11-12"));
        assert_eq!(group(Some("SP"), None).as_deref(), Some("SP"));
        assert_eq!(group(Some(""), Some(5)).as_deref(), Some("5"));
        assert_eq!(group(None, None), None);
    }

    #[test]
    fn an_id_in_the_identifier_is_not_a_season() {
        assert_eq!(season_in_identifier(Some("GZJH3DJ8E|S00364555|E4")), None);
        assert_eq!(season_in_identifier(Some("GXXXXXXXX|S12|E1")), Some(12));
        assert_eq!(season_in_identifier(Some("GXXXXXXXX|S0|E1")), Some(0));
        assert_eq!(season_in_identifier(Some("no-season-here")), None);
        assert_eq!(season_in_identifier(None), None);
    }

    #[test]
    fn the_season_comes_from_the_title_before_the_identifier() {
        let season = |given, title, series, identifier| {
            season_number(given, Some(title), Some(series), Some(identifier))
        };
        assert_eq!(season(9, "Example Season 3", "Example", "G|S2|E1"), 3);
        assert_eq!(season(9, "Example", "Example", "G|S2|E1"), 2);
        assert_eq!(season(9, "Example", "Example", "G|S00364555|E1"), 9);
        assert_eq!(season(9, "Example OVAs", "Example", "G|S2|E1"), 0);
        assert_eq!(
            season(9, "Special Agent Season 2", "Special Agent", "G|S1|E1"),
            2
        );
        assert_eq!(season(9, "Example", "Example", "G|M1"), 0);
        assert_eq!(season_number(4, None, None, None), 4);
    }

    #[test]
    fn a_title_without_a_dub_is_preferred() {
        let titles = ["Example (English Dub)", "Example"];
        assert_eq!(common_title(titles.into_iter()), "Example");
        assert_eq!(common_title(titles.into_iter().take(1)), "Example");
        assert_eq!(common_title(std::iter::empty()), "");
    }
}

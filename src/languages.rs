//! The languages Crunchyroll offers, and the codes other programs use for them.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Language {
    /// The code Crunchyroll uses.
    pub cr_locale: &'static str,
    /// The code used in file names.
    pub locale: &'static str,
    /// The code used for tracks in a video file.
    pub code: &'static str,
    pub name: &'static str,
    /// The name of the track, where it differs from `name`.
    pub language: &'static str,
}

const fn named(
    cr_locale: &'static str,
    locale: &'static str,
    code: &'static str,
    name: &'static str,
    language: &'static str,
) -> Language {
    Language {
        cr_locale,
        locale,
        code,
        name,
        language,
    }
}

/// In the order they are shown.
pub const ALL: [Language; 27] = [
    named("ja-JP", "ja", "jpn", "Japanese", ""),
    named("de-DE", "de", "deu", "German", ""),
    named("en-US", "en", "eng", "English", ""),
    named("en-IN", "en-IN", "eng", "English (India)", ""),
    named(
        "es-419",
        "es-419",
        "spa-419",
        "Spanish",
        "Latin American Spanish",
    ),
    named("es-ES", "es-ES", "spa-ES", "Castilian", "European Spanish"),
    named(
        "pt-BR",
        "pt-BR",
        "por",
        "Portuguese",
        "Brazilian Portuguese",
    ),
    named(
        "pt-PT",
        "pt-PT",
        "por",
        "Portuguese (Portugal)",
        "Portugues (Portugal)",
    ),
    named("fr-FR", "fr", "fra", "French", ""),
    named("it-IT", "it", "ita", "Italian", ""),
    named("pl-PL", "pl-PL", "pol", "Polish", ""),
    named("id-ID", "id-ID", "ind", "Indonesian", "Bahasa Indonesia"),
    named("ms-MY", "ms-MY", "may", "Malay (Malaysia)", "Bahasa Melayu"),
    named("ca-ES", "ca-ES", "cat", "Catalan", ""),
    named("vi-VN", "vi-VN", "vie", "Vietnamese", "Tiếng Việt"),
    named("tr-TR", "tr", "tur", "Turkish", ""),
    named("ru-RU", "ru", "rus", "Russian", ""),
    named("ar-SA", "ar-SA", "ara", "Arabic", ""),
    named("hi-IN", "hi", "hin", "Hindi", ""),
    named("ta-IN", "ta-IN", "tam", "Tamil (India)", "தமிழ்"),
    named("te-IN", "te-IN", "tel", "Telugu (India)", "తెలుగు"),
    named("zh-CN", "zh-CN", "zho", "Chinese (Mainland China)", ""),
    named("zh-HK", "zh-HK", "zho-HK", "Chinese (Hong Kong)", ""),
    named("zh-TW", "zh-TW", "chi", "Chinese (Taiwan)", ""),
    named("ko-KR", "ko", "kor", "Korean", ""),
    named("th-TH", "th-TH", "tha", "Thai", "ไทย"),
    named("tl-PH", "tl-PH", "fil", "Filipino", ""),
];

pub const UNKNOWN: Language = named("und", "un", "und", "", "");

/// Crunchyroll has two codes for Latin American Spanish. Everything here uses the first.
const SAME: (&str, &str) = ("es-419", "es-LA");

/// The code that a language has here.
pub fn usual_code(cr_locale: String) -> String {
    match cr_locale.eq_ignore_ascii_case(SAME.1) {
        true => SAME.0.into(),
        false => cr_locale,
    }
}

/// Reads a code as [`usual_code`] gives it.
pub fn code<'de, D: serde::Deserializer<'de>>(source: D) -> Result<String, D::Error> {
    String::deserialize(source).map(usual_code)
}

/// The language with a code as Crunchyroll writes it, in any case.
pub fn find(cr_locale: &str) -> Language {
    let cr_locale = usual_code(cr_locale.to_owned());
    let is_match = |language: &&Language| language.cr_locale.eq_ignore_ascii_case(&cr_locale);
    ALL.iter().find(is_match).copied().unwrap_or(UNKNOWN)
}

/// The language of a track in a video file. The file has a code such as `spa` or `es-419`, and
/// often a title that tells which kind of Spanish it is.
pub fn of_track(code: &str, title: &str) -> Option<&'static Language> {
    // Some languages have two codes of three letters.
    const OTHER_CODES: [(&str, &str); 5] = [
        ("ger", "deu"),
        ("fre", "fra"),
        ("chi", "zho"),
        ("msa", "may"),
        ("tgl", "fil"),
    ];
    let general = |code: &str| {
        let general = code.split(['-', '_']).next().unwrap_or_default();
        let general = general.to_ascii_lowercase();
        let other = OTHER_CODES.iter().find(|(other, _)| *other == general);
        other.map_or(general, |(_, usual)| usual.to_string())
    };
    let wanted = general(code);
    let is_candidate = |language: &&Language| {
        general(language.code) == wanted || general(language.cr_locale) == wanted
    };
    let is_exact = |language: &&Language| {
        let has_region = code.contains(['-', '_']);
        let names = [language.cr_locale, language.code];
        has_region && names.iter().any(|name| name.eq_ignore_ascii_case(code))
    };
    let title = title.to_lowercase();
    let named_in_title = |language: &&Language| {
        let names = [language.name, language.language].map(str::to_lowercase);
        let found = names.iter().filter(|name| title.contains(name.as_str()));
        found.map(String::len).max().unwrap_or(0)
    };
    let candidates = || ALL.iter().filter(is_candidate);
    let best = |best: &'static Language, next: &'static Language| match named_in_title(&next)
        > named_in_title(&best)
    {
        true => next,
        false => best,
    };
    candidates()
        .find(is_exact)
        .or_else(|| candidates().reduce(best))
}

/// Where a language belongs in a list. Unknown ones come last, by their code.
pub fn position(cr_locale: &str) -> (usize, &str) {
    let is_match = |language: &Language| language.cr_locale.eq_ignore_ascii_case(cr_locale);
    match ALL.iter().position(is_match) {
        Some(position) => (position, ""),
        None => (ALL.len(), cr_locale),
    }
}

impl<'de> Deserialize<'de> for Language {
    fn deserialize<D: serde::Deserializer<'de>>(source: D) -> Result<Self, D::Error> {
        #[derive(Default, Deserialize)]
        #[serde(rename_all = "camelCase", default)]
        struct Named {
            cr_locale: String,
        }
        Ok(find(&Named::deserialize(source)?.cr_locale))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_track_tells_its_language_by_code_and_title() {
        let of = |code, title| of_track(code, title).map(|language| language.cr_locale);
        assert_eq!(of("jpn", ""), Some("ja-JP"));
        assert_eq!(of("ger", "Deutsch"), Some("de-DE"));
        assert_eq!(of("eng", "English (Full Subtitle)"), Some("en-US"));
        assert_eq!(of("eng", "English (India)"), Some("en-IN"));
        assert_eq!(of("spa", ""), Some("es-419"));
        assert_eq!(of("spa", "European Spanish"), Some("es-ES"));
        assert_eq!(of("es-ES", "Spanish"), Some("es-ES"));
        assert_eq!(of("chi", "Chinese (Taiwan)"), Some("zh-TW"));
        assert_eq!(of("fil", ""), Some("tl-PH"));
        assert_eq!(of("und", "English"), None);
        assert_eq!(of("", ""), None);
        // What this app writes itself is read in the same way.
        for language in &ALL {
            assert_eq!(of(language.code, language.name), Some(language.cr_locale));
        }
    }

    #[test]
    fn latin_american_spanish_has_one_code() {
        assert_eq!(usual_code("es-LA".into()), "es-419");
        assert_eq!(find("es-LA").cr_locale, "es-419");
        assert_eq!(usual_code("es-ES".into()), "es-ES");
    }
}

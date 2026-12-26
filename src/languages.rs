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
pub const ALL: [Language; 26] = [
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
];

pub const UNKNOWN: Language = named("und", "un", "und", "", "");

/// The language with a code as Crunchyroll writes it, in any case.
pub fn find(cr_locale: &str) -> Language {
    let is_match = |language: &&Language| language.cr_locale.eq_ignore_ascii_case(cr_locale);
    ALL.iter().find(is_match).copied().unwrap_or(UNKNOWN)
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

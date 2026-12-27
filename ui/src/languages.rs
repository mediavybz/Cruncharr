//! The languages of Crunchyroll, as the settings and filters name them.

pub const LANGUAGES: [(&str, &str); 27] = [
    ("ja-JP", "Japanese"),
    ("en-US", "English"),
    ("en-IN", "English (India)"),
    ("de-DE", "German"),
    ("es-ES", "Spanish (Spain)"),
    ("es-419", "Spanish (Latin America)"),
    ("fr-FR", "French"),
    ("it-IT", "Italian"),
    ("pt-BR", "Portuguese (Brazil)"),
    ("pt-PT", "Portuguese (Portugal)"),
    ("ru-RU", "Russian"),
    ("hi-IN", "Hindi"),
    ("ar-SA", "Arabic"),
    ("zh-CN", "Chinese (Mainland China)"),
    ("zh-HK", "Chinese (Hong Kong)"),
    ("zh-TW", "Chinese (Taiwan)"),
    ("ko-KR", "Korean"),
    ("pl-PL", "Polish"),
    ("tr-TR", "Turkish"),
    ("th-TH", "Thai"),
    ("vi-VN", "Vietnamese"),
    ("id-ID", "Indonesian"),
    ("ms-MY", "Malay"),
    ("ca-ES", "Catalan"),
    ("ta-IN", "Tamil"),
    ("te-IN", "Telugu"),
    ("tl-PH", "Filipino"),
];

/// The languages the calendar on the website of Crunchyroll can be shown in.
pub const CALENDAR_LANGUAGES: [(&str, &str); 11] = [
    ("en-us", "English (US)"),
    ("es", "Spanish"),
    ("es-es", "Spanish (Spain)"),
    ("pt-br", "Portuguese (Brazil)"),
    ("pt-pt", "Portuguese (Portugal)"),
    ("fr", "French"),
    ("de", "German"),
    ("it", "Italian"),
    ("ru", "Russian"),
    ("ar", "Arabic"),
    ("hi", "Hindi"),
];

/// Languages without a name here are shown by their code.
pub fn name(code: &str) -> &str {
    let known = LANGUAGES.iter().find(|(known, _)| *known == code);
    known.map_or(code, |(_, name)| name)
}

/// The language as the list writes it.
pub fn find<'a>(
    languages: impl IntoIterator<Item = &'a String>,
    wanted: &str,
) -> Option<&'a String> {
    languages
        .into_iter()
        .find(|language| language.eq_ignore_ascii_case(wanted))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_languages_have_a_name() {
        assert_eq!(name("es-419"), "Spanish (Latin America)");
        assert_eq!(name("xx-XX"), "xx-XX");
    }

    #[test]
    fn case_does_not_matter_when_looking_for_a_language() {
        let offered = ["ja-JP".to_owned(), "en-US".to_owned()];
        assert_eq!(find(&offered, "EN-us").map(String::as_str), Some("en-US"));
        assert_eq!(find(&offered, "de-DE"), None);
    }
}

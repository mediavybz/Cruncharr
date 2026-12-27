//! The list of all files that Cruncharr made.

use dioxus::prelude::*;
use serde::Deserialize;

use super::Filter;
use crate::app::use_app;
use crate::dates::{self, Form};
use crate::dialogs::Dialog;
use crate::icons;
use crate::widgets::{loading, CopyButton, Empty, LoadFailure};
use crate::{browser, format, http};

const SHOWN_AT_ONCE: usize = 100;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Finished {
    episode_id: String,
    series_id: String,
    series_title: String,
    episode_title: String,
    season_number: i32,
    episode_number: i32,
    episode: Option<String>,
    audio_language: String,
    audio_languages: Vec<String>,
    subtitle_languages: Vec<String>,
    downloaded_at: String,
    output_path: String,
    file_size_bytes: f64,
}

impl Finished {
    /// Such as "Season 2 · Episode 5 · Title".
    fn name(&self) -> String {
        let label = self.episode.clone().filter(|label| !label.is_empty());
        let label = label.unwrap_or(self.episode_number.to_string());
        let season = match self.season_number {
            1.. => format!("Season {}", self.season_number),
            _ => String::new(),
        };
        let parts = [&season, &format::episode(&label), &self.episode_title];
        format::joined(&parts.map(String::as_str), " · ")
    }

    /// Older downloads only note the one language they were asked for.
    fn dubs(&self) -> &[String] {
        match self.audio_languages.is_empty() {
            true => std::slice::from_ref(&self.audio_language),
            false => &self.audio_languages,
        }
    }

    fn fits(&self, filter: &Filter) -> bool {
        let text = format!("{} {} {}", self.series_title, self.name(), self.output_path);
        let is_dubbed = |dub: &String| dub.eq_ignore_ascii_case(&filter.dub);
        text.to_lowercase().contains(&filter.text.to_lowercase())
            && (filter.dub.is_empty() || self.dubs().iter().any(is_dubbed))
    }
}

#[component]
pub fn FinishedList(filter: Filter) -> Element {
    let mut app = use_app();
    let mut shown_at_most = use_signal(|| SHOWN_AT_ONCE);
    let mut finished = use_resource(|| async {
        let path = format!("/api/v1/history?limit={}", i32::MAX);
        let mut finished: Vec<Finished> = http::get(&path).await?;
        let time = |one: &Finished| dates::moment(&one.downloaded_at).unwrap_or_default();
        finished.sort_by(|a, b| time(b).total_cmp(&time(a)));
        Ok::<_, http::Failure>(finished)
    });
    let is_listed = move |series: &str| app.history.read().find(series).is_some();
    let list = finished.read();
    let list = match &*list {
        None => return loading("Loading downloads..."),
        Some(Err(_)) => {
            return rsx! {
                LoadFailure {
                    title: "Failed to load downloads",
                    onretry: move |_| finished.restart(),
                }
            };
        }
        Some(Ok(list)) => list,
    };
    let found: Vec<_> = list.iter().filter(|one| one.fits(&filter)).collect();
    if found.is_empty() {
        let (symbol, title) = match list.is_empty() {
            true => (icons::DOWNLOAD, "No downloads yet"),
            false => (icons::SEARCH, "No matches found"),
        };
        return rsx! { Empty { symbol, title } };
    }
    let size: f64 = found.iter().map(|one| one.file_size_bytes).sum();
    let left = found.len().saturating_sub(shown_at_most());
    rsx! {
        div { class: "history-status", role: "status",
            {format::joined(&[&format::count(found.len(), "download"), &format::size(size)], " · ")}
        }
        div { class: "history-table finished-table",
            table {
                thead {
                    tr {
                        th { "Episode" }
                        th { "Dubs" }
                        th { "Subtitles" }
                        th { "Size" }
                        th { "Downloaded" }
                        th { span { class: "visually-hidden", "Actions" } }
                    }
                }
                tbody {
                    for one in found.iter().take(shown_at_most()).copied() {
                        tr {
                            key: "{one.episode_id} {one.audio_language}",
                            class: if is_listed(&one.series_id) { "clickable" },
                            onclick: {
                                let series = one.series_id.clone();
                                move |_| {
                                    if is_listed(&series) && !browser::is_marking_text() {
                                        app.dialog.set(Some(Dialog::History(series.clone())));
                                    }
                                }
                            },
                            td { "data-label": "Episode",
                                div { class: "table-title", "{one.series_title}" }
                                div { {one.name()} }
                                div { class: "hint finished-path", "{one.output_path}" }
                            }
                            td { "data-label": "Dubs", {languages(one.dubs())} }
                            td { "data-label": "Subtitles", {languages(&one.subtitle_languages)} }
                            td { "data-label": "Size", {format::size(one.file_size_bytes)} }
                            td { "data-label": "Downloaded", title: written(one, Form::Full),
                                {written(one, Form::Date)}
                            }
                            td { class: "table-actions",
                                CopyButton { text: one.output_path.clone(), what: "Path" }
                            }
                        }
                    }
                }
            }
        }
        if left > 0 {
            div { class: "show-more",
                button {
                    class: "header-btn",
                    onclick: move |_| shown_at_most += SHOWN_AT_ONCE,
                    "Show more ({left} left)"
                }
            }
        }
    }
}

fn written(one: &Finished, form: Form) -> String {
    let time = dates::moment(&one.downloaded_at);
    time.map_or_else(String::new, |time| dates::written(time, form))
}

fn languages(codes: &[String]) -> Element {
    rsx! {
        div { class: "finished-languages",
            for code in codes.iter().filter(|code| !code.is_empty()) {
                span { key: "{code}", class: "lang-badge", "{code}" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_download_is_found_by_its_names_path_and_dubs() {
        let finished: Finished = serde_json::from_value(json!({
            "seriesTitle": "Fairy Tail", "episodeTitle": "Because of Love", "seasonNumber": 2,
            "episodeNumber": 0, "episode": "5.5", "audioLanguage": "ja-JP",
            "audioLanguages": ["ja-JP", "en-US"], "outputPath": "/downloads/Fairy Tail.mkv",
        }))
        .unwrap();
        assert_eq!(finished.name(), "Season 2 · Episode 5.5 · Because of Love");
        let fits = |text: &str, dub: &str| {
            finished.fits(&Filter {
                text: text.into(),
                dub: dub.into(),
                ..Filter::default()
            })
        };
        assert!(fits("", "") && fits("LOVE", "en-US") && fits("tail.mkv", ""));
        assert!(!fits("naruto", "") && !fits("", "de-DE"));
    }
}

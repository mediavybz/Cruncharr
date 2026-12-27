//! Music videos that belong to a show.

use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::app::{use_app, App};
use crate::browser::run;
use crate::dialogs::{Dialog, Frame};
use crate::http;
use crate::icons::{self, icon};
use crate::requests::add_one;
use crate::widgets::Artwork;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Music {
    id: String,
    title: String,
    episode_type: String,
    images: Value,
}

impl Music {
    /// Some answers have a list of sizes, others a list of such lists.
    fn picture(&self) -> String {
        let first = &self.images["thumbnail"][0];
        let source = first["source"]
            .as_str()
            .or_else(|| first[0]["source"].as_str());
        source.unwrap_or_default().to_owned()
    }
}

pub async fn open(mut app: App, series: String) {
    let path = format!("/api/v1/music/featured/{}", http::part(&series));
    match http::get::<Vec<Music>>(&path).await {
        Ok(videos) if videos.is_empty() => {
            app.inform("No featured music videos found for this series");
        }
        Ok(videos) => app.dialog.set(Some(Dialog::Music(videos))),
        Err(failure) => app.fail_because("Failed to load featured music videos", failure),
    }
}

#[component]
pub fn MusicDialog(videos: Vec<Music>) -> Element {
    let app = use_app();
    let footer = rsx! {
        button { class: "header-btn", onclick: move |_| app.close_dialog(), "Close" }
    };
    let add = move |video: &Music| {
        let title = if video.title.is_empty() {
            "Music Video"
        } else {
            &video.title
        };
        let wanted = json!({
            "episodeId": video.id,
            "isMusicVideo": true,
            "title": title,
            "seriesTitle": "Music Video",
            "episodeNumber": 1,
            "seasonNumber": 1,
            "locale": "ja-JP",
        });
        run(add_one(app, wanted));
    };
    rsx! {
        Frame { title: "Featured Music Videos", footer,
            div { class: "row-list",
                for video in videos {
                    div { key: "{video.id}", class: "row-item",
                        div { class: "row-thumb",
                            Artwork { address: video.picture(), placeholder: icons::MUSIC }
                        }
                        div { class: "row-text",
                            div { class: "row-title", "{video.title}" }
                            div { class: "hint",
                                if video.episode_type.is_empty() {
                                    "Music Video"
                                } else {
                                    "{video.episode_type}"
                                }
                            }
                        }
                        button {
                            class: "header-btn",
                            onclick: move |_| add(&video),
                            {icon(icons::PLUS)}
                            " Add"
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_found_in_both_forms() {
        let music = |images| Music {
            images,
            ..Music::default()
        };
        assert_eq!(
            music(json!({"thumbnail": [{"source": "a"}]})).picture(),
            "a"
        );
        assert_eq!(
            music(json!({"thumbnail": [[{"source": "b"}]]})).picture(),
            "b"
        );
        assert_eq!(music(Value::Null).picture(), "");
    }
}

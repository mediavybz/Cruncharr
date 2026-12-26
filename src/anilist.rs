//! Asks AniList what airs when. Crunchyroll itself only lists what is already out.

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use std::sync::LazyLock;

use crate::http::{outside, send, Failure, Http};

const ADDRESS: &str = "https://graphql.anilist.co";

const SEASON: &str = "query($season: MediaSeason, $year: Int, $page: Int){ Page(page:$page){ \
    pageInfo{ hasNextPage } \
    media(season:$season, seasonYear:$year, type:ANIME, isAdult:false, sort:TITLE_ENGLISH){ \
    id title{ romaji english native } episodes description coverImage{ extraLarge } \
    startDate{ year month day } nextAiringEpisode{ episode airingAt } \
    externalLinks{ site url } } } }";

const SCHEDULE: &str = "query($from: Int, $until: Int, $page: Int){ Page(page:$page){ \
    pageInfo{ hasNextPage } \
    airingSchedules(airingAt_greater:$from, airingAt_lesser:$until){ episode airingAt \
    media{ title{ romaji english native } coverImage{ extraLarge } externalLinks{ site url } } } } }";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Show {
    pub id: i64,
    title: Title,
    pub episodes: Option<i32>,
    pub description: Option<String>,
    #[serde(deserialize_with = "or_default")]
    cover_image: Cover,
    #[serde(deserialize_with = "or_default")]
    start_date: StartDate,
    pub next_airing_episode: Option<Airing>,
    #[serde(deserialize_with = "or_default")]
    external_links: Vec<Link>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Title {
    romaji: Option<String>,
    english: Option<String>,
    native: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Cover {
    extra_large: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct StartDate {
    year: Option<i32>,
    month: Option<u32>,
    day: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Link {
    site: Option<String>,
    url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Airing {
    pub episode: i32,
    #[serde(rename = "airingAt", with = "chrono::serde::ts_seconds")]
    pub airs: DateTime<Utc>,
}

/// An episode that has a date but is not out yet.
#[derive(Debug, Clone, Deserialize)]
pub struct Scheduled {
    #[serde(flatten)]
    pub airing: Airing,
    #[serde(deserialize_with = "or_default")]
    pub media: Show,
}

fn or_default<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(
    source: D,
) -> Result<T, D::Error> {
    Ok(Option::deserialize(source)?.unwrap_or_default())
}

impl Show {
    pub fn title(&self) -> String {
        let titles = [&self.title.english, &self.title.romaji, &self.title.native];
        let title = titles.into_iter().flatten().find(|title| !title.is_empty());
        title.cloned().unwrap_or_default()
    }

    pub fn cover(&self) -> Option<String> {
        self.cover_image.extra_large.clone()
    }

    pub fn starts(&self) -> Option<String> {
        let StartDate { year, month, day } = self.start_date;
        Some(format!(
            "{:04}-{:02}-{:02}",
            year?,
            month.unwrap_or(1),
            day.unwrap_or(1)
        ))
    }

    /// The address of the show on Crunchyroll, if it is there.
    pub fn on_crunchyroll(&self) -> Option<&str> {
        let is_crunchyroll = |link: &&Link| {
            link.site
                .as_deref()
                .is_some_and(|site| site.eq_ignore_ascii_case("crunchyroll"))
        };
        let link = self.external_links.iter().find(is_crunchyroll)?;
        link.url.as_deref().filter(|address| !address.is_empty())
    }
}

/// The id in an address such as `https://www.crunchyroll.com/series/GYZJ43JMR/title`.
pub fn series_id(address: &str) -> Option<String> {
    static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"series/([^/?#]+)").unwrap());
    Some(ID.captures(address)?[1].to_owned())
}

/// One page of the shows that start in a season, and whether there is another page.
pub async fn season(
    http: &Http,
    season: &str,
    year: i32,
    page: usize,
) -> Result<(Vec<Show>, bool), Failure> {
    let variables = json!({"season": season.to_uppercase(), "year": year, "page": page});
    ask(http, SEASON, variables, "media").await
}

/// Everything that airs between two moments.
pub async fn schedule(
    http: &Http,
    from: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Result<Vec<Scheduled>, Failure> {
    const MOST_PAGES: usize = 20;
    let mut scheduled = Vec::new();
    for page in 1..MOST_PAGES {
        let variables = json!({"from": from.timestamp(), "until": until.timestamp(), "page": page});
        let (found, has_more) = ask(http, SCHEDULE, variables, "airingSchedules").await?;
        scheduled.extend(found);
        if !has_more {
            break;
        }
    }
    Ok(scheduled)
}

async fn ask<T: serde::de::DeserializeOwned>(
    http: &Http,
    query: &str,
    variables: Value,
    list: &str,
) -> Result<(Vec<T>, bool), Failure> {
    let request = http.client().post(outside(ADDRESS));
    let reply = send(request.json(&json!({"query": query, "variables": variables}))).await?;
    let unreadable = |error: serde_json::Error| Failure::new(format!("unreadable answer: {error}"));
    let mut answer: Value = serde_json::from_str(&reply.text).map_err(unreadable)?;
    let mut page = answer["data"]["Page"].take();
    let has_more = page["pageInfo"]["hasNextPage"].as_bool().unwrap_or(false);
    Ok((
        serde_json::from_value(page[list].take()).map_err(unreadable)?,
        has_more,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_details_do_not_lose_a_show() {
        let show: Show = serde_json::from_value(json!({
            "id": 1, "title": {"english": null, "romaji": "Name"}, "episodes": null,
            "coverImage": null, "startDate": {"year": 2026, "month": 10, "day": null},
            "nextAiringEpisode": null, "externalLinks": null,
        }))
        .unwrap();
        assert_eq!(show.title(), "Name");
        assert_eq!(show.starts().as_deref(), Some("2026-10-01"));
        assert_eq!((show.cover(), show.on_crunchyroll()), (None, None));
    }
}

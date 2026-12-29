//! The provider for Anilist source.
//!
//! This is incomplete and only made to support what Showtimes needed.

use std::{collections::HashMap, sync::Mutex};

use reqwest::{StatusCode, header::HeaderMap};
use serde_json::json;
use tokio::{
    sync::Semaphore,
    time::{Duration, Instant},
};

use crate::{
    errors::{DetailedSerdeError, MetadataResult},
    models::{
        AnilistAiringSchedulePaged, AnilistCoverImage, AnilistError, AnilistGraphQLResponseError,
        AnilistMedia, AnilistMediaAndPage, AnilistPagedData, AnilistResponse,
    },
};

const ANILIST_GRAPHQL_URL: &str = "https://graphql.anilist.co/";
/// Anilist only limits the requests for each minute, but it also refuses short bursts of many.
/// It does not say how many that is.
const MAX_PARALLEL: usize = 5;
/// The limit is for each minute, so there is never a reason to wait longer
const MAX_WAIT: Duration = Duration::from_secs(60);

/// The main client that provide data from Anilist
///
/// Requests run at the same time, and all of them wait once the rate limit is reached.
#[derive(Debug)]
pub struct AnilistProvider {
    client: reqwest::Client,
    url: String,
    slots: Semaphore,
    /// The rate limit is used up until then
    paused_until: Mutex<Option<Instant>>,
}

impl Default for AnilistProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AnilistProvider {
    /// Create a new Anilist provider
    pub fn new() -> Self {
        let ua_bind = reqwest::header::HeaderValue::from_str(&format!(
            "showtimes-rs-metadata/{} (+https://github.com/naoTimesdev/showtimes-rs)",
            env!("CARGO_PKG_VERSION")
        ))
        .expect("Failed to build the User-Agent header for Anilist API");
        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::ACCEPT,
            reqwest::header::HeaderValue::from_static("application/json"),
        );
        headers.insert(reqwest::header::USER_AGENT, ua_bind);

        let client = reqwest::ClientBuilder::new()
            .http2_adaptive_window(true)
            .default_headers(headers)
            // One that never answers would keep its slot
            .timeout(Duration::from_secs(20))
            .build()
            .expect("Failed to build reqwest client for Anilist API");

        AnilistProvider {
            client,
            url: ANILIST_GRAPHQL_URL.to_string(),
            slots: Semaphore::new(MAX_PARALLEL),
            paused_until: Mutex::new(None),
        }
    }

    /// Use another server than the one from Anilist, for tests
    pub fn with_url(mut self, url: impl Into<String>) -> Self {
        self.url = url.into();
        self
    }

    /// Wait until the rate limit allows more requests
    async fn wait(&self) {
        loop {
            let paused_until = *self.paused_until.lock().unwrap();
            match paused_until {
                // Another answer can make this longer in the meantime
                Some(until) if until > Instant::now() => tokio::time::sleep_until(until).await,
                _ => return,
            }
        }
    }

    /// Pause everything if this answer says that the rate limit is used up
    fn note_limit(&self, status: StatusCode, headers: &HeaderMap) {
        let number = |name| headers.get(name)?.to_str().ok()?.parse::<u64>().ok();
        if status != StatusCode::TOO_MANY_REQUESTS && number("x-ratelimit-remaining") != Some(0) {
            return;
        }
        // Only a refused request says for how long
        let wait = number("retry-after").map_or(MAX_WAIT, Duration::from_secs);
        let until = Instant::now() + wait.min(MAX_WAIT);
        let mut paused_until = self.paused_until.lock().unwrap();
        *paused_until = (*paused_until).max(Some(until));
    }

    /// Do a GraphQL query
    ///
    /// * `query` - The query to send
    /// * `variables` - The variables to send
    async fn query<T>(
        &self,
        query: &str,
        variables: &serde_json::Value,
    ) -> MetadataResult<AnilistResponse<T>>
    where
        T: serde::de::DeserializeOwned,
    {
        let json_data = json!({
            "query": query,
            "variables": variables,
        });

        let _slot = self.slots.acquire().await.expect("this is never closed");
        let mut is_retry = false;
        let res = loop {
            self.wait().await;
            let res = self
                .client
                .post(&self.url)
                .json(&json_data)
                .send()
                .await
                .map_err(AnilistError::Request)?;
            self.note_limit(res.status(), res.headers());

            // Those that were on their way at the same time can still go over the limit
            if res.status() != StatusCode::TOO_MANY_REQUESTS || is_retry {
                break res;
            }
            is_retry = true;
        };

        let status = res.status();
        let headers = res.headers().clone();
        let url = res.url().clone();
        let raw_text = res.text().await.map_err(AnilistError::Request)?;

        // Try parsing as errors
        if let Ok(error) = serde_json::from_str::<AnilistGraphQLResponseError>(&raw_text) {
            return Err(AnilistError::GraphQL(error).into());
        }

        let json_data: AnilistResponse<T> = serde_json::from_str(&raw_text).map_err(|e| {
            AnilistError::Serde(Box::new(DetailedSerdeError::new(
                e, status, &headers, &url, raw_text,
            )))
        })?;

        Ok(json_data)
    }

    /// Search for a media by title
    pub async fn search(&self, title: impl Into<String>) -> MetadataResult<Vec<AnilistMedia>> {
        let queries = r#"query mediaSearch($search:String) {
            Page (page:1,perPage:25) {
                media(search:$search,sort:[SEARCH_MATCH]) {
                    id
                    idMal
                    format
                    type
                    season
                    seasonYear
                    episodes
                    chapters
                    volumes
                    description(asHtml:false)
                    status(version:2)
                    isAdult
                    startDate {
                        year
                        month
                        day
                    }
                    title {
                        romaji
                        native
                        english
                    }
                    synonyms
                    coverImage {
                        medium
                        large
                        extraLarge
                    }
                }
                pageInfo {
                    total
                    perPage
                    currentPage
                    hasNextPage
                }
            }
        }"#;

        let variables = json!({
            "search": title.into(),
        });

        let res = self.query::<AnilistPagedData>(queries, &variables).await?;
        Ok(res
            .data
            .page
            .nodes
            .media()
            .map(|media| media.to_vec())
            .unwrap_or(Vec::new()))
    }

    /// Get specific media information, with the first page of its airing schedules
    ///
    /// Both are in one request, since the rate limit only counts those.
    ///
    /// * `id` - The ID of the media
    pub async fn get_media(
        &self,
        id: i32,
    ) -> MetadataResult<(AnilistMedia, AnilistAiringSchedulePaged)> {
        let queries = r#"query mediaInfo($id:Int) {
            Media(id:$id) {
                id
                idMal
                format
                type
                season
                seasonYear
                episodes
                chapters
                volumes
                isAdult
                startDate {
                    year
                    month
                    day
                }
                title {
                    romaji
                    native
                    english
                }
                coverImage {
                    medium
                    large
                    extraLarge
                }
            }
            Page (page:1,perPage:50) {
                airingSchedules(mediaId:$id,sort:[EPISODE]) {
                    id
                    episode
                    airingAt
                    mediaId
                }
                pageInfo {
                    total
                    perPage
                    currentPage
                    lastPage
                    hasNextPage
                }
            }
        }"#;

        let variables = json!({
            "id": id,
        });

        let res = self
            .query::<AnilistMediaAndPage>(queries, &variables)
            .await?;

        Ok((res.data.media, res.data.page.into()))
    }

    /// Get the address of the largest cover of up to 50 media, without the ones that are not there
    ///
    /// * `ids` - The IDs of the media
    pub async fn get_covers(&self, ids: &[i32]) -> MetadataResult<HashMap<i32, String>> {
        #[derive(serde::Deserialize)]
        struct Media {
            id: i32,
            #[serde(rename = "coverImage")]
            cover_image: Option<AnilistCoverImage>,
        }
        #[derive(serde::Deserialize)]
        struct Page {
            media: Vec<Media>,
        }
        #[derive(serde::Deserialize)]
        struct Data {
            #[serde(rename = "Page")]
            page: Page,
        }

        let queries = r#"query mediaCovers($ids:[Int]) {
            Page (page:1,perPage:50) {
                media(id_in:$ids) {
                    id
                    coverImage {
                        medium
                        large
                        extraLarge
                    }
                }
            }
        }"#;

        let res = self.query::<Data>(queries, &json!({ "ids": ids })).await?;
        let covers = res.data.page.media.into_iter();
        Ok(covers
            .filter_map(|media| Some((media.id, media.cover_image?.get_image()?)))
            .collect())
    }

    /// Get the airing schedules for a media
    ///
    /// * `id` - The ID of the media
    /// * `page` - The page number
    pub async fn get_airing_schedules(
        &self,
        id: i32,
        page: Option<u32>,
    ) -> MetadataResult<AnilistAiringSchedulePaged> {
        let queries = r#"query mediaSchedule($id:Int,$page:Int!) {
            Page (page:$page,perPage:50) {
                airingSchedules(mediaId:$id,sort:[EPISODE]) {
                    id
                    episode
                    airingAt
                    mediaId
                }
                pageInfo {
                    total
                    perPage
                    currentPage
                    lastPage
                    hasNextPage
                }
            }
        }"#;

        let act_page = match page {
            Some(p) => {
                // If page is less than 1, set it to 1
                if p < 1 { 1 } else { p }
            }
            None => 1,
        };

        let variables = json!({
            "id": id,
            "page": act_page,
        });

        let res = self.query::<AnilistPagedData>(queries, &variables).await?;

        Ok(res.data.page.into())
    }
}

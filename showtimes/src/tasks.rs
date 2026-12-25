use std::time::Duration;

use futures_util::{StreamExt, stream};
use reqwest::header::{HeaderMap, HeaderValue, IF_MODIFIED_SINCE, IF_NONE_MATCH};
use showtimes_db::{m::RSSFeed, rss};
use showtimes_events::m::RSSEvent;
use showtimes_rss::{FeedEntry, manager::make_entry_key};
use tokio::time::MissedTickBehavior;

use crate::state::{SharedShowtimesState, ShowtimesState};

/// How many feeds are fetched at the same time
const CONCURRENT_FEEDS: usize = 16;

/// Fetch the feeds over and over, until the task is stopped
pub async fn run_rss(state: SharedShowtimesState, is_premium: bool, every: Duration) {
    let mut timer = tokio::time::interval(every);
    timer.set_missed_tick_behavior(MissedTickBehavior::Delay);

    loop {
        timer.tick().await;
        if let Err(err) = fetch_feeds(&state, is_premium).await {
            tracing::error!("Failed to get the RSS feeds (is_premium? {is_premium}): {err}");
        }
    }
}

async fn fetch_feeds(state: &ShowtimesState, is_premium: bool) -> color_eyre::Result<()> {
    let limit = if is_premium {
        state.config.rss.premium_limit.unwrap_or(5)
    } else {
        state.config.rss.standard_limit.unwrap_or(2)
    };
    let feeds = rss::find_active(&state.db, is_premium, limit).await?;

    tracing::debug!("Fetching {} RSS feeds", feeds.len());
    stream::iter(feeds)
        .for_each_concurrent(CONCURRENT_FEEDS, |feed| async move {
            if let Err(err) = fetch_feed(state, &feed).await {
                tracing::error!("Error processing RSS feed `{}`: {err}", feed.url);
            }
        })
        .await;

    Ok(())
}

async fn fetch_feed(state: &ShowtimesState, feed: &RSSFeed) -> color_eyre::Result<()> {
    let is_known = state.rss_manager.has_feed(feed.id).await?;

    let mut headers = HeaderMap::new();
    if is_known {
        if let Some(last_mod) = &feed.last_mod {
            headers.insert(IF_MODIFIED_SINCE, HeaderValue::from_str(last_mod)?);
        }
        if let Some(etag) = &feed.etag {
            headers.insert(IF_NONE_MATCH, HeaderValue::from_str(etag)?);
        }
    }

    let Some(parsed) = showtimes_rss::parse_feed(feed.url.as_str(), Some(headers)).await? else {
        return Ok(());
    };

    let known_keys = state
        .rss_manager
        .keys_exist(feed.id, &parsed.entries)
        .await?;
    let new_entries: Vec<FeedEntry<'_>> = parsed
        .entries
        .into_iter()
        .filter(|entry| known_keys.get(&make_entry_key(entry)) != Some(&true))
        .collect();

    // Everything in a feed that was just added is old news, so only remember it
    if is_known && !new_entries.is_empty() {
        tracing::debug!("Got {} new entries from {}", new_entries.len(), feed.url);
        let events: Vec<RSSEvent> = new_entries
            .iter()
            .map(|entry| RSSEvent::from_entry(feed.id, feed.creator, entry))
            .collect();
        showtimes_events::save_rss(&state.db, &events).await?;
    }
    state
        .rss_manager
        .push_entries(feed.id, &new_entries)
        .await?;

    rss::set_fetched(
        &state.db,
        feed.id,
        parsed.last_modified.as_deref(),
        parsed.etag.as_deref(),
    )
    .await?;

    Ok(())
}

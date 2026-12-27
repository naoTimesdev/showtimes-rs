use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use futures_util::{StreamExt, stream};
use reqwest::header::{HeaderMap, HeaderValue, IF_MODIFIED_SINCE, IF_NONE_MATCH};
use showtimes_db::{m::RSSFeed, rss};
use showtimes_events::m::RSSEvent;
use showtimes_predictor::{ReleaseModel, SharedPredictor};
use showtimes_rss::{FeedEntry, manager::make_entry_key};
use tokio::time::MissedTickBehavior;

use crate::state::{SharedShowtimesState, ShowtimesState};

type FileSig = (Option<SystemTime>, u64);

async fn read_sig(path: &Path) -> Option<FileSig> {
    let meta = tokio::fs::metadata(path).await.ok()?;
    Some((meta.modified().ok(), meta.len()))
}

/// Load a model file once into `predictor`, returning its file signature on success.
pub async fn load_predictor(predictor: &SharedPredictor, path: &Path) -> Option<FileSig> {
    let sig = read_sig(path).await;
    let Some(sig) = sig else {
        tracing::warn!(
            "Predictor model file not found at `{}`; waiting for it to appear",
            path.display()
        );
        predictor.set(None);
        return None;
    };
    match tokio::fs::read(path).await {
        Ok(bytes) => match ReleaseModel::from_stmp(&bytes) {
            Ok(model) => {
                tracing::info!(
                    "Loaded predictor model `{}` ({} samples, {} projects)",
                    path.display(),
                    model.sample_count(),
                    model.project_count()
                );
                predictor.set(Some(model));
                Some(sig)
            }
            Err(err) => {
                tracing::warn!(
                    "Failed to parse predictor model `{}`: {err} (keeping previous model)",
                    path.display()
                );
                Some(sig)
            }
        },
        Err(err) => {
            tracing::warn!(
                "Failed to read predictor model `{}`: {err} (keeping previous model)",
                path.display()
            );
            None
        }
    }
}

/// Watch the predictor model file and reload it atomically whenever it changes.
pub async fn watch_predictor(
    predictor: SharedPredictor,
    path: PathBuf,
    every: Duration,
    mut last_sig: Option<FileSig>,
) {
    let mut timer = tokio::time::interval(every);
    timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // Skip the immediate first tick since startup already attempted to load it
    timer.tick().await;

    loop {
        timer.tick().await;
        let current = read_sig(&path).await;
        if current == last_sig {
            continue;
        }
        match current {
            None => {
                tracing::info!(
                    "Predictor model `{}` was removed; clearing active model",
                    path.display()
                );
                predictor.set(None);
                last_sig = None;
            }
            Some(_) => {
                last_sig = load_predictor(&predictor, &path).await;
            }
        }
    }
}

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

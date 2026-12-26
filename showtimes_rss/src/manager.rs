//! The manager for RSS data, powered via Redis/Valkey

use std::sync::Arc;

use redis::AsyncCommands;
use redis::RedisResult;
use std::collections::HashMap;

use crate::FeedEntry;
use crate::FeedEntryCloned;
use crate::FeedValue;

/// The shared [`RSSManager`] instance for the showtimes service.
///
/// Can be used between threads safely.
pub type SharedRSSManager = Arc<RSSManager>;
const RSS_MANAGER_BASE: &str = "showtimes:rss";

/// Redis-managed RSS state for the showtimes service.
#[derive(Debug, Clone)]
pub struct RSSManager {
    connection: redis::aio::ConnectionManager,
}

impl RSSManager {
    /// Create a new RSS manager.
    pub async fn new(client: &Arc<redis::Client>) -> RedisResult<Self> {
        // Connects right away, and again by itself whenever the connection is lost
        let connection = client.get_connection_manager().await?;

        Ok(Self { connection })
    }

    /// Remember that these entries are known.
    ///
    /// The feed itself is remembered too, even when it has no entries yet.
    pub async fn push_entries(
        &self,
        feed: impl Into<String>,
        entries: &[FeedEntry<'_>],
    ) -> RedisResult<()> {
        let keys = entries.iter().map(make_entry_key).collect();
        self.push_keys(feed, keys).await
    }

    /// Remember entries by their key: the ID, or the link
    pub async fn push_keys(
        &self,
        feed: impl Into<String>,
        mut keys: Vec<String>,
    ) -> RedisResult<()> {
        keys.push(String::new());
        let rss_key = format!("{}:{}", RSS_MANAGER_BASE, feed.into());

        self.connection.clone().sadd(rss_key, keys).await
    }

    /// Check if this feed was fetched before
    pub async fn has_feed(&self, feed: impl Into<String>) -> RedisResult<bool> {
        let rss_key = format!("{}:{}", RSS_MANAGER_BASE, feed.into());

        self.connection.clone().exists(rss_key).await
    }

    /// Flush all entries
    pub async fn flush_entries(&self, feed: impl Into<String>) -> RedisResult<()> {
        let rss_key = format!("{}:{}", RSS_MANAGER_BASE, feed.into());

        self.connection.clone().del(rss_key).await
    }

    /// Check which entries are known, the result is by [`make_entry_key`].
    ///
    /// The link counts too: the old bot only remembered those.
    pub async fn keys_exist(
        &self,
        feed: impl Into<String>,
        entries: &[FeedEntry<'_>],
    ) -> RedisResult<HashMap<String, bool>> {
        let rss_key = format!("{}:{}", RSS_MANAGER_BASE, feed.into());

        if entries.is_empty() {
            return Ok(HashMap::new());
        }

        let mut keys: Vec<String> = Vec::with_capacity(entries.len() * 2);
        for entry in entries {
            let key = make_entry_key(entry);
            let link = match entry.get("link") {
                Some(FeedValue::String(link)) => link.to_string(),
                _ => key.clone(),
            };
            keys.extend([key, link]);
        }
        let results: Vec<bool> = self.connection.clone().smismember(rss_key, &keys).await?;

        Ok(keys
            .chunks(2)
            .zip(results.chunks(2))
            .map(|(keys, known)| (keys[0].clone(), known.contains(&true)))
            .collect())
    }
}

/// Create a new entry key from a [`FeedEntry`].
///
/// This will be either `id` or `link`, two of them are guaranteed to exist.
pub fn make_entry_key(feed: &FeedEntry<'_>) -> String {
    // This is a guarantee!
    let id = feed.get("id");
    let url = feed.get("link");

    match (id, url) {
        (Some(FeedValue::String(id)), _) => id.to_string(),
        (_, Some(FeedValue::String(url))) => url.to_string(),
        _ => unreachable!("Should never happen"),
    }
}

/// Create a new entry key from a [`FeedEntryCloned`].
///
/// Similar to [`make_entry_key`], this is a guarantee.
pub fn make_entry_key_cloned(feed: &FeedEntryCloned) -> String {
    // This is a guarantee!
    let id = feed.get("id");
    let url = feed.get("link");

    match (id, url) {
        (Some(FeedValue::String(id)), _) => id.to_string(),
        (_, Some(FeedValue::String(url))) => url.to_string(),
        _ => unreachable!("Should never happen"),
    }
}

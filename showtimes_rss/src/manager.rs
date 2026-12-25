//! The manager for RSS data, powered via Redis/Valkey

use std::sync::Arc;

use redis::AsyncCommands;
use redis::RedisResult;
use redis::cmd;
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
    connection: redis::aio::MultiplexedConnection,
}

impl RSSManager {
    /// Create a new RSS manager.
    pub async fn new(client: &Arc<redis::Client>) -> RedisResult<Self> {
        let client_name = format!("showtimes-rs/{}", env!("CARGO_PKG_VERSION"));

        let mut con = client.get_multiplexed_async_connection().await?;
        // Test the connection
        cmd("PING").exec_async(&mut con).await?;

        // Set the client name
        cmd("CLIENT")
            .arg("SETNAME")
            .arg(client_name)
            .exec_async(&mut con)
            .await?;

        Ok(Self { connection: con })
    }

    /// Remember that these entries are known.
    ///
    /// The feed itself is remembered too, even when it has no entries yet.
    pub async fn push_entries(
        &self,
        feed: impl Into<String>,
        entries: &[FeedEntry<'_>],
    ) -> RedisResult<()> {
        let mut entry_keys = vec![String::new()];
        entry_keys.extend(entries.iter().map(make_entry_key));
        let rss_key = format!("{}:{}", RSS_MANAGER_BASE, feed.into());

        self.connection.clone().sadd(rss_key, entry_keys).await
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

    /// Check if the following keys exist or not.
    pub async fn keys_exist(
        &self,
        feed: impl Into<String>,
        entries: &[FeedEntry<'_>],
    ) -> RedisResult<HashMap<String, bool>> {
        let rss_key = format!("{}:{}", RSS_MANAGER_BASE, feed.into());

        let entries_keys = entries.iter().map(make_entry_key).collect::<Vec<String>>();

        let results: Vec<bool> = self
            .connection
            .clone()
            .smismember(rss_key, entries_keys.clone())
            .await?;

        let mapped_results: HashMap<String, bool> = entries_keys
            .iter()
            .zip(results)
            .map(|(k, v)| (k.to_string(), v))
            .collect();

        Ok(mapped_results)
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

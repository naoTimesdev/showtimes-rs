//! A collection of RSS events model
//!
//! This is custom made and not related to the other events model.

use serde::Serialize;
use serde_json::{Map, Value, json};
use showtimes_db::m::RSSFeed;
use showtimes_rss::{FeedEntry, FeedEntryCloned, FeedValue, transform_to_cloned_feed};

/// The event structure that is broadcasted and stored
#[derive(Clone, Debug)]
pub struct RSSEvent {
    /// The ID of the event, this is randomly generated
    pub(crate) id: showtimes_shared::ulid::Ulid,
    /// The Feed ID associated with this event
    pub(crate) feed_id: showtimes_shared::ulid::Ulid,
    /// The Server ID associated with this event
    pub(crate) server_id: showtimes_shared::ulid::Ulid,
    /// The hash ID of the entry
    ///
    /// This is not the actual hash, but rather the ID or URL of the entry.
    pub(crate) hash: String,
    /// The event data itself
    pub(crate) entries: FeedEntryCloned,
    /// The timestamp of the event
    pub(crate) timestamp: jiff::Timestamp,
}

impl RSSEvent {
    /// Create a new `RSSEvent` from a single [`FeedEntry`]
    ///
    /// The `published_at` field of the [`FeedEntry`] is used to determine the
    /// timestamp of the event. If the field is not found, the current time is used.
    /// The `FeedEntry` is cloned and the [`FeedEntry`]s are converted to [`FeedEntryCloned`].
    pub fn from_entry(
        feed: showtimes_shared::ulid::Ulid,
        server: showtimes_shared::ulid::Ulid,
        entry: &FeedEntry,
    ) -> Self {
        let default_time = jiff::Timestamp::now();
        let published_at = if let Some(FeedValue::Timestamp(published_at)) =
            entry.get("published").or_else(|| entry.get("updated"))
        {
            *published_at
        } else {
            default_time
        };

        let clone_entry = transform_to_cloned_feed(entry);
        let hash_id = showtimes_rss::manager::make_entry_key_cloned(&clone_entry);

        Self {
            id: showtimes_shared::ulid_serializer::default(),
            feed_id: feed,
            server_id: server,
            hash: hash_id,
            entries: clone_entry,
            timestamp: published_at,
        }
    }

    /// Get the ID of the event
    pub fn id(&self) -> showtimes_shared::ulid::Ulid {
        self.id
    }

    /// Get the feed ID of the event
    pub fn feed_id(&self) -> showtimes_shared::ulid::Ulid {
        self.feed_id
    }

    /// Get the server ID of the event
    pub fn server_id(&self) -> showtimes_shared::ulid::Ulid {
        self.server_id
    }

    /// Get the hash ID of the event
    pub fn hash_key(&self) -> &str {
        &self.hash
    }

    /// Get the data/entry of the event
    pub fn entry(&self) -> &FeedEntryCloned {
        &self.entries
    }

    /// Get the timestamp of the event
    pub fn timestamp(&self) -> jiff::Timestamp {
        self.timestamp
    }
}

/// An RSS feed was added, changed or removed
#[derive(Debug, Clone, Serialize)]
pub struct FeedEvent {
    /// The feed ID
    #[serde(with = "showtimes_shared::ulid_serializer")]
    id: showtimes_shared::ulid::Ulid,
    /// The address, without what is after the `?`
    url: String,
    /// The settings that are different now, only if it was changed
    #[serde(skip_serializing_if = "Map::is_empty")]
    before: Map<String, Value>,
    /// What these settings are now
    #[serde(skip_serializing_if = "Map::is_empty")]
    after: Map<String, Value>,
}

impl FeedEvent {
    /// The feed was added or removed
    pub fn new(feed: &RSSFeed) -> Self {
        Self {
            id: feed.id,
            url: public_url(feed),
            before: Map::new(),
            after: Map::new(),
        }
    }

    /// The feed was changed, `None` if it still is the same
    pub fn changed(old: &RSSFeed, new: &RSSFeed) -> Option<Self> {
        let (mut before, mut after) = (settings(old), settings(new));
        before.retain(|key, value| after[key] != *value);
        after.retain(|key, _| before.contains_key(key));
        (!before.is_empty() || old.url != new.url).then(|| Self {
            before,
            after,
            ..Self::new(new)
        })
    }
}

/// Private feeds often have a key after the `?`, or a login: that must not be in an event
fn public_url(feed: &RSSFeed) -> String {
    let url = &feed.url;
    let port = url.port().map(|port| format!(":{port}"));
    format!(
        "{}://{}{}{}{}",
        url.scheme(),
        url.host_str().unwrap_or_default(),
        port.unwrap_or_default(),
        url.path(),
        if url.query().is_some() { "?…" } else { "" }
    )
}

fn settings(feed: &RSSFeed) -> Map<String, Value> {
    [
        ("url", json!(public_url(feed))),
        ("enabled", json!(feed.enabled)),
        ("integrations", json!(feed.integrations)),
        ("message", json!(feed.display.message)),
        ("embed", json!(feed.display.embed)),
    ]
    .map(|(key, value)| (key.to_string(), value))
    .into_iter()
    .collect()
}

//! A collection of news events model

use serde::Serialize;
use serde_json::{Map, Value, json};
use showtimes_db::m::News;

use super::only_different;

/// News were written, changed or deleted
#[derive(Debug, Clone, Serialize)]
pub struct NewsEvent {
    /// The news ID
    #[serde(with = "showtimes_shared::ulid_serializer")]
    id: showtimes_shared::ulid::Ulid,
    /// The title that it has now, or had when it was deleted
    title: String,
    /// What is different now, only if it was changed
    #[serde(skip_serializing_if = "Map::is_empty")]
    before: Map<String, Value>,
    /// What this is now
    #[serde(skip_serializing_if = "Map::is_empty")]
    after: Map<String, Value>,
}

impl NewsEvent {
    /// The news were written or deleted
    pub fn new(news: &News) -> Self {
        Self {
            id: news.id,
            title: news.title.clone(),
            before: Map::new(),
            after: Map::new(),
        }
    }

    /// The news were changed, `None` if they still are the same
    pub fn changed(old: &News, new: &News) -> Option<Self> {
        let (before, after) = only_different(content(old), content(new));
        (!before.is_empty()).then(|| Self {
            before,
            after,
            ..Self::new(new)
        })
    }
}

fn content(news: &News) -> Map<String, Value> {
    [
        ("title", json!(news.title)),
        ("body", json!(news.body)),
        ("link", json!(news.link)),
        ("published_at", json!(news.published_at)),
    ]
    .map(|(key, value)| (key.to_string(), value))
    .into_iter()
    .collect()
}

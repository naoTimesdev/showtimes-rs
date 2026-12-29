//! The models for the events module

pub mod collabs;
pub mod common;
pub mod news;
pub mod projects;
pub mod rss;
pub mod servers;
pub mod users;

pub use collabs::*;
pub use common::*;
pub use news::*;
pub use projects::*;
pub use rss::*;
pub use servers::*;
pub use users::*;

use serde_json::{Map, Value};

/// Leave out what is the same in both, they need to have the same keys
fn only_different(
    mut before: Map<String, Value>,
    mut after: Map<String, Value>,
) -> (Map<String, Value>, Map<String, Value>) {
    before.retain(|key, value| after[key] != *value);
    after.retain(|key, _| before.contains_key(key));
    (before, after)
}

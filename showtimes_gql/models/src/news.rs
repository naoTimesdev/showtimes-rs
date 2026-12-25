//! A news models list

use async_graphql::SimpleObject;
use showtimes_db::m::News;
use showtimes_gql_common::{DateTimeGQL, UlidGQL};

/// Something that everyone who uses the dashboard should know
#[derive(SimpleObject)]
#[graphql(name = "NewsGQL")]
pub struct NewsGQL {
    /// The ID, newer ones sort after older ones
    id: UlidGQL,
    /// What happened
    message: String,
    /// Where to read more
    link: Option<String>,
    /// When it was written
    created: DateTimeGQL,
    /// When it was changed last
    updated: DateTimeGQL,
}

impl From<News> for NewsGQL {
    fn from(news: News) -> Self {
        Self {
            id: news.id.into(),
            message: news.message,
            link: news.link,
            created: news.created.into(),
            updated: news.updated.into(),
        }
    }
}

//! A news models list

use async_graphql::SimpleObject;
use showtimes_db::m::News;
use showtimes_gql_common::{DateTimeGQL, UlidGQL};

/// Something that everyone who uses the dashboard should know
#[derive(SimpleObject)]
#[graphql(name = "NewsGQL")]
pub struct NewsGQL {
    /// The ID
    id: UlidGQL,
    /// The title
    title: String,
    /// The text, in Markdown. It can be empty.
    body: String,
    /// Where to read more
    link: Option<String>,
    /// The release date, only admins can see it before this
    published_at: DateTimeGQL,
    /// When it was written
    created: DateTimeGQL,
    /// When it was changed last
    updated: DateTimeGQL,
}

impl From<News> for NewsGQL {
    fn from(news: News) -> Self {
        Self {
            id: news.id.into(),
            title: news.title,
            body: news.body,
            link: news.link,
            published_at: news.published_at.into(),
            created: news.created.into(),
            updated: news.updated.into(),
        }
    }
}

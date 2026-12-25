//! Writing news, the guards only let admins do it

use async_graphql::InputObject;
use showtimes_db::{DatabaseShared, m::News, news};
use showtimes_gql_common::{
    DateTimeGQL, DbErrorExt, GQLErrorCode, OkResponse, UlidGQL, errors::GQLError,
};
use showtimes_gql_models::news::NewsGQL;

use crate::ValidateLink;

/// The content of news
#[derive(InputObject)]
#[graphql(name = "NewsInputGQL")]
pub struct NewsInputGQL {
    /// The title
    #[graphql(validator(min_length = 1, chars_max_length = 150))]
    title: String,
    /// The text, in Markdown
    #[graphql(default, validator(chars_max_length = 10000))]
    body: String,
    /// Where to read more
    #[graphql(validator(custom = "ValidateLink"))]
    link: Option<String>,
    /// The release date, now if there is none. Nobody but admins can see it before this.
    published_at: Option<DateTimeGQL>,
}

impl NewsInputGQL {
    /// Without the space around everything
    fn clean(mut self) -> async_graphql::Result<Self> {
        self.title = self.title.trim().to_string();
        self.body = self.body.trim().to_string();
        self.link = self
            .link
            .and_then(|link| url::Url::parse(link.trim()).ok())
            .map(String::from);
        if self.title.is_empty() {
            return GQLError::new("The title is empty", GQLErrorCode::NewsEmpty).into();
        }
        Ok(self)
    }
}

fn not_found(id: UlidGQL) -> GQLError {
    GQLError::new("News not found", GQLErrorCode::NewsNotFound)
        .extend(|e| e.set("id", id.to_string()))
}

pub async fn mutate_news_create(
    ctx: &async_graphql::Context<'_>,
    input: NewsInputGQL,
) -> async_graphql::Result<NewsGQL> {
    let input = input.clean()?;
    let mut created = News::new(input.title);
    created.body = input.body;
    created.link = input.link;
    if let Some(date) = input.published_at {
        created.published_at = *date;
    }
    news::insert(ctx.data_unchecked::<DatabaseShared>(), &created)
        .await
        .db_error(GQLErrorCode::NewsCreateError)?;
    Ok(created.into())
}

pub async fn mutate_news_update(
    ctx: &async_graphql::Context<'_>,
    id: UlidGQL,
    input: NewsInputGQL,
) -> async_graphql::Result<NewsGQL> {
    let input = input.clean()?;
    let updated = news::update(
        ctx.data_unchecked::<DatabaseShared>(),
        *id,
        &input.title,
        &input.body,
        input.link.as_deref(),
        input.published_at.map(|date| *date),
    )
    .await
    .db_error(GQLErrorCode::NewsUpdateError)?
    .ok_or_else(|| not_found(id))?;
    Ok(updated.into())
}

pub async fn mutate_news_delete(
    ctx: &async_graphql::Context<'_>,
    id: UlidGQL,
) -> async_graphql::Result<OkResponse> {
    let is_deleted = news::delete(ctx.data_unchecked::<DatabaseShared>(), *id)
        .await
        .db_error(GQLErrorCode::NewsDeleteError)?;
    if !is_deleted {
        return Err(not_found(id).into());
    }
    Ok(OkResponse::ok("News deleted"))
}

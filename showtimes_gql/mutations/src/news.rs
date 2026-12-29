//! Writing news, the guards only let admins do it

use async_graphql::InputObject;
use showtimes_db::{
    m::{News, User},
    news,
};
use showtimes_events::m::{EventKind, NewsEvent};
use showtimes_gql_common::{
    DateTimeGQL, DbErrorExt, GQLErrorCode, OkResponse, UlidGQL, errors::GQLError,
};
use showtimes_gql_models::news::NewsGQL;

use crate::{ValidateLink, begin, events_by};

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
    user: &User,
    input: NewsInputGQL,
) -> async_graphql::Result<NewsGQL> {
    let input = input.clean()?;
    let mut created = News::new(input.title);
    created.body = input.body;
    created.link = input.link;
    if let Some(date) = input.published_at {
        created.published_at = *date;
    }
    let mut tx = begin(ctx).await?;
    news::insert(&mut *tx, &created)
        .await
        .db_error(GQLErrorCode::NewsCreateError)?;
    let mut events = events_by(ctx, user);
    events.push(EventKind::NewsCreated, NewsEvent::new(&created));
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::NewsCreateError)?;
    Ok(created.into())
}

pub async fn mutate_news_update(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
    input: NewsInputGQL,
) -> async_graphql::Result<NewsGQL> {
    let input = input.clean()?;
    let mut tx = begin(ctx).await?;
    let old = news::find_for_update(&mut *tx, *id)
        .await
        .db_error(GQLErrorCode::NewsUpdateError)?
        .ok_or_else(|| not_found(id))?;
    let updated = news::update(
        &mut *tx,
        *id,
        &input.title,
        &input.body,
        input.link.as_deref(),
        input.published_at.map(|date| *date),
    )
    .await
    .db_error(GQLErrorCode::NewsUpdateError)?
    .ok_or_else(|| not_found(id))?;
    let mut events = events_by(ctx, user);
    if let Some(event) = NewsEvent::changed(&old, &updated) {
        events.push(EventKind::NewsUpdated, event);
    }
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::NewsUpdateError)?;
    Ok(updated.into())
}

pub async fn mutate_news_delete(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
) -> async_graphql::Result<OkResponse> {
    let mut tx = begin(ctx).await?;
    let deleted = news::find_for_update(&mut *tx, *id)
        .await
        .db_error(GQLErrorCode::NewsDeleteError)?
        .ok_or_else(|| not_found(id))?;
    news::delete(&mut *tx, *id)
        .await
        .db_error(GQLErrorCode::NewsDeleteError)?;
    let mut events = events_by(ctx, user);
    events.push(EventKind::NewsDeleted, NewsEvent::new(&deleted));
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::NewsDeleteError)?;
    Ok(OkResponse::ok("News deleted"))
}

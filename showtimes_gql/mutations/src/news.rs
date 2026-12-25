//! Writing news, the guards only let admins do it

use showtimes_db::{DatabaseShared, m::News, news};
use showtimes_gql_common::{DbErrorExt, GQLErrorCode, OkResponse, UlidGQL, errors::GQLError};
use showtimes_gql_models::news::NewsGQL;

/// Without the space around it, and `None` if nothing is left
fn clean(link: Option<String>) -> Option<String> {
    url::Url::parse(link?.trim()).ok().map(String::from)
}

fn check(message: &str) -> async_graphql::Result<&str> {
    let message = message.trim();
    if message.is_empty() {
        return GQLError::new("The message is empty", GQLErrorCode::NewsEmpty).into();
    }
    Ok(message)
}

fn not_found(id: UlidGQL) -> GQLError {
    GQLError::new("News not found", GQLErrorCode::NewsNotFound)
        .extend(|e| e.set("id", id.to_string()))
}

pub async fn mutate_news_create(
    ctx: &async_graphql::Context<'_>,
    message: String,
    link: Option<String>,
) -> async_graphql::Result<NewsGQL> {
    let created = News::new(check(&message)?, clean(link));
    news::insert(ctx.data_unchecked::<DatabaseShared>(), &created)
        .await
        .db_error(GQLErrorCode::NewsCreateError)?;
    Ok(created.into())
}

pub async fn mutate_news_update(
    ctx: &async_graphql::Context<'_>,
    id: UlidGQL,
    message: String,
    link: Option<String>,
) -> async_graphql::Result<NewsGQL> {
    let db = ctx.data_unchecked::<DatabaseShared>();
    let updated = news::update(db, *id, check(&message)?, clean(link).as_deref())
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

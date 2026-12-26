//! A collection of event executor functions for querying saved events

use async_graphql::OutputType;
use serde::de::DeserializeOwned;
use showtimes_db::DatabaseShared;
use showtimes_gql_common::{DbErrorExt, GQLErrorCode, UlidGQL, queries::ServerQueryUser};

use showtimes_gql_events_models::{
    prelude::{EventGQL, QueryNew},
    rss::RSSEventGQL,
};

async fn query<O, T>(
    ctx: &async_graphql::Context<'_>,
    id: UlidGQL,
    kind: showtimes_events::m::EventKind,
    convert: impl Fn(&O) -> T,
) -> async_graphql::Result<Vec<EventGQL<T>>>
where
    O: DeserializeOwned,
    T: OutputType,
{
    let db = ctx.data_unchecked::<DatabaseShared>();
    let events = showtimes_events::find_after::<O>(db, kind, *id, None)
        .await
        .db_error(GQLErrorCode::EventAdvanceFailure)?;

    Ok(events
        .iter()
        .map(|event| EventGQL::from_event(event, convert(event.data())))
        .collect())
}

pub(crate) async fn query_events<O, T>(
    ctx: &async_graphql::Context<'_>,
    id: UlidGQL,
    kind: showtimes_events::m::EventKind,
) -> async_graphql::Result<Vec<EventGQL<T>>>
where
    O: DeserializeOwned,
    T: for<'target> From<&'target O> + OutputType,
{
    query(ctx, id, kind, |data: &O| T::from(data)).await
}

pub(crate) async fn query_events_with_user<O, T>(
    ctx: &async_graphql::Context<'_>,
    id: UlidGQL,
    kind: showtimes_events::m::EventKind,
) -> async_graphql::Result<Vec<EventGQL<T>>>
where
    O: DeserializeOwned,
    T: QueryNew<O> + OutputType,
{
    let user = ServerQueryUser::from(ctx.data_unchecked::<showtimes_db::m::User>());
    query(ctx, id, kind, |data: &O| T::new(data, user)).await
}

pub(crate) async fn query_rss_events(
    ctx: &async_graphql::Context<'_>,
    feed_id: UlidGQL,
    id: UlidGQL,
) -> async_graphql::Result<Vec<RSSEventGQL>> {
    let db = ctx.data_unchecked::<DatabaseShared>();
    let events = showtimes_events::find_rss_after(db, Some(*feed_id), *id, None)
        .await
        .db_error(GQLErrorCode::EventRSSAdvanceFailure)?;

    Ok(events.into_iter().map(RSSEventGQL::from).collect())
}

use async_graphql::OutputType;
use futures_util::{Stream, StreamExt};
use serde::de::DeserializeOwned;
use showtimes_db::DatabaseShared;
use showtimes_gql_common::{UlidGQL, queries::ServerQueryUser};
use showtimes_gql_events_models::{
    prelude::{EventGQL, QueryNew},
    rss::RSSEventGQL,
};

pub(crate) fn stream_events<O, T>(
    ctx: &async_graphql::Context<'_>,
    id: Option<UlidGQL>,
    kind: showtimes_events::m::EventKind,
) -> impl Stream<Item = EventGQL<T>> + use<O, T>
where
    O: DeserializeOwned + Clone + Send + Sync + 'static,
    T: for<'target> From<&'target O> + OutputType,
{
    let db = ctx.data_unchecked::<DatabaseShared>();
    showtimes_events::watch::<O>(db, kind, id.map(|id| *id))
        .map(|event| EventGQL::from_event(&event, T::from(event.data())))
}

pub(crate) fn stream_events_with_user<O, T>(
    ctx: &async_graphql::Context<'_>,
    id: Option<UlidGQL>,
    kind: showtimes_events::m::EventKind,
    user: ServerQueryUser,
) -> impl Stream<Item = EventGQL<T>> + use<O, T>
where
    O: DeserializeOwned + Clone + Send + Sync + 'static,
    T: QueryNew<O> + OutputType,
{
    let db = ctx.data_unchecked::<DatabaseShared>();
    showtimes_events::watch::<O>(db, kind, id.map(|id| *id))
        .map(move |event| EventGQL::from_event(&event, T::new(event.data(), user)))
}

pub(crate) fn stream_rss_events(
    ctx: &async_graphql::Context<'_>,
    feed_id: Option<UlidGQL>,
    id: Option<UlidGQL>,
) -> impl Stream<Item = RSSEventGQL> + use<> {
    let db = ctx.data_unchecked::<DatabaseShared>();
    showtimes_events::watch_rss(db, feed_id.map(|id| *id), id.map(|id| *id)).map(RSSEventGQL::from)
}

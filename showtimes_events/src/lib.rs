#![warn(missing_docs, clippy::empty_docs, rustdoc::broken_intra_doc_links)]
#![doc = include_str!("../README.md")]

use std::collections::HashSet;

use futures_util::{Stream, StreamExt, future::ready, stream};
use serde::{Serialize, de::DeserializeOwned};
use showtimes_db::{DatabaseShared, page::Page};
use showtimes_shared::{ulid::Ulid, ulid_to_uuid, uuid_to_ulid};
use sqlx::{
    PgConnection, PgExecutor, Postgres, QueryBuilder, Row, Transaction, postgres::PgRow,
    types::Json,
};

mod brokers;
pub mod models;
pub use models as m;

/// How many events are read at once when catching up
const BATCH: u32 = 100;

/// An event of any type, waiting to be saved and published
trait PendingEvent: Send + Sync {
    /// The event with the data as JSON, ready to be saved
    fn to_json(&self) -> serde_json::Result<m::SHEvent<serde_json::Value>>;
    fn publish(&self);
}

impl<T: Serialize + Clone + Send + Sync + 'static> PendingEvent for m::SHEvent<T> {
    fn to_json(&self) -> serde_json::Result<m::SHEvent<serde_json::Value>> {
        Ok(m::SHEvent {
            id: self.id,
            kind: self.kind,
            data: serde_json::to_value(&self.data)?,
            actor: self.actor.clone(),
            timestamp: self.timestamp,
        })
    }

    fn publish(&self) {
        brokers::publish(self);
    }
}

/// The events caused by one change.
///
/// They are saved in the transaction of that change, and only published once it is committed.
/// Nobody hears about something that was rolled back, and nothing happens unrecorded.
pub struct Events {
    actor: Option<String>,
    orchestrated: bool,
    pending: Vec<(Box<dyn PendingEvent>, Option<Place>)>,
}

/// The server, and maybe the project in it, whose log an event belongs to
#[derive(Clone, Copy)]
struct Place {
    server: Ulid,
    project: Option<Ulid>,
}

impl Events {
    /// Start collecting events
    ///
    /// # Arguments
    /// * `actor` - Who makes the change, `None` for the system and the master key
    pub fn new(actor: Option<String>) -> Self {
        Self {
            actor,
            orchestrated: false,
            pending: Vec::new(),
        }
    }

    /// Set if a service with the master key makes the change, for the actor or by itself
    pub fn orchestrated(self, orchestrated: bool) -> Self {
        Self {
            orchestrated,
            ..self
        }
    }

    /// Add an event, except when it has the same `before` and `after`: then nothing happened
    pub fn push<T>(&mut self, kind: m::EventKind, data: T)
    where
        T: Serialize + Clone + Send + Sync + 'static,
    {
        // Data that cannot be saved is an error later
        let json = serde_json::to_value(&data).unwrap_or_default();
        if json.get("before").is_some() && json.get("before") == json.get("after") {
            return;
        }
        let event = m::SHEvent::new(kind, data, self.actor.clone());
        self.pending.push((Box::new(event), None));
    }

    /// Add an event whose data does not say which server it belongs to.
    ///
    /// The admins of `server` can read it in their log, so with two servers this is the one that acted.
    pub fn push_in<T>(&mut self, server: Ulid, project: Option<Ulid>, kind: m::EventKind, data: T)
    where
        T: Serialize + Clone + Send + Sync + 'static,
    {
        let event = m::SHEvent::new(kind, data, self.actor.clone());
        let place = Place { server, project };
        self.pending.push((Box::new(event), Some(place)));
    }

    /// Save the events, commit the transaction, then publish the events
    pub async fn commit(self, mut tx: Transaction<'_, Postgres>) -> sqlx::Result<()> {
        for (event, place) in &self.pending {
            let event = event
                .to_json()
                .map_err(|err| sqlx::Error::Encode(err.into()))?;
            insert_event(&mut tx, event, *place, self.orchestrated).await?;
        }
        tx.commit().await?;

        self.pending.iter().for_each(|(event, _)| event.publish());
        Ok(())
    }
}

async fn insert_event(
    db: &mut PgConnection,
    event: m::SHEvent<serde_json::Value>,
    place: Option<Place>,
    orchestrated: bool,
) -> sqlx::Result<()> {
    let str_field = |name: &str| {
        event
            .data
            .get(name)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let uuid_field = |name: &str| {
        event
            .data
            .get(name)
            .and_then(serde_json::Value::as_str)
            .and_then(|s| Ulid::from_string(s).ok())
            .map(ulid_to_uuid)
    };
    let change_type = if event.kind == m::EventKind::ProjectChanged {
        str_field("type")
    } else {
        None
    };
    let project_id = uuid_field("project").or_else(|| {
        matches!(
            event.kind,
            m::EventKind::ProjectCreated | m::EventKind::ProjectDeleted
        )
        .then(|| uuid_field("id"))
        .flatten()
    });
    let server_id = uuid_field("server").or_else(|| {
        matches!(
            event.kind,
            m::EventKind::ServerCreated
                | m::EventKind::ServerUpdated
                | m::EventKind::ServerDeleted
                | m::EventKind::ServerPremiumChanged
        )
        .then(|| uuid_field("id"))
        .flatten()
    });
    let (server_id, project_id) = match place {
        Some(place) => (
            Some(ulid_to_uuid(place.server)),
            place.project.map(ulid_to_uuid),
        ),
        None => (server_id, project_id),
    };
    let batch_id = uuid_field("batch");

    sqlx::query(
        "INSERT INTO events (id, kind, change_type, project_id, server_id, batch_id, data, actor, timestamp, orchestrated)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(ulid_to_uuid(event.id))
    .bind(event.kind.to_name())
    .bind(change_type)
    .bind(project_id)
    .bind(server_id)
    .bind(batch_id)
    .bind(event.data)
    .bind(event.actor)
    .bind(jiff_sqlx::Timestamp::from(event.timestamp))
    .bind(orchestrated)
    .execute(db)
    .await?;
    Ok(())
}

/// Save new RSS entries, then publish them
pub async fn save_rss(db: &DatabaseShared, events: &[m::RSSEvent]) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    for event in events {
        sqlx::query(
            "INSERT INTO rss_entries (id, feed_id, server_id, hash, entries, timestamp)
            VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(ulid_to_uuid(event.id))
        .bind(ulid_to_uuid(event.feed_id))
        .bind(ulid_to_uuid(event.server_id))
        .bind(&event.hash)
        .bind(Json(&event.entries))
        .bind(jiff_sqlx::Timestamp::from(event.timestamp))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    events.iter().for_each(brokers::publish);
    Ok(())
}

/// Read saved events that are newer than `after`, oldest first
pub async fn find_after<T: DeserializeOwned>(
    db: impl PgExecutor<'_>,
    kind: m::EventKind,
    after: Ulid,
    limit: Option<u32>,
) -> sqlx::Result<Vec<m::SHEvent<T>>> {
    let rows = sqlx::query(
        "SELECT id, data, actor, timestamp FROM events WHERE kind = $1 AND id > $2
        ORDER BY id LIMIT $3",
    )
    .bind(kind.to_name())
    .bind(ulid_to_uuid(after))
    .bind(limit.map(i64::from))
    .fetch_all(db)
    .await?;

    rows.iter()
        .map(|row| {
            Ok(m::SHEvent {
                id: uuid_to_ulid(row.try_get("id")?),
                kind,
                data: json(row, "data")?,
                actor: row.try_get("actor")?,
                timestamp: timestamp(row)?,
            })
        })
        .collect()
}

/// A saved event of any kind, and what it is about
#[derive(Clone, Debug)]
pub struct LogEntry {
    /// The event, with the data as it was saved
    pub event: m::SHEvent<serde_json::Value>,
    /// The project that it is about
    pub project_id: Option<Ulid>,
    /// The server that it is about
    pub server_id: Option<Ulid>,
    /// If a service with the master key did it, like the bot
    pub orchestrated: bool,
}

/// Read a page of the saved events and count them all, of every kind if there is no `kind`.
///
/// With a `server`, only those that belong to that one. Without it, all of them: only for admins of Showtimes.
///
/// With a `user`, only what they did and what is about their account.
///
/// Always the newest first, `page` only says where to start and how many.
pub async fn log(
    db: &DatabaseShared,
    server: Option<Ulid>,
    user: Option<Ulid>,
    kind: Option<m::EventKind>,
    page: &Page,
) -> sqlx::Result<(Vec<LogEntry>, u64)> {
    let mut query = QueryBuilder::new(
        "SELECT id, kind, project_id, server_id, data, actor, timestamp, orchestrated FROM events WHERE true",
    );
    let mut count = QueryBuilder::new("SELECT count(*) FROM events WHERE true");
    if let Some(server) = server.map(ulid_to_uuid) {
        query.push(" AND server_id = ").push_bind(server);
        count.push(" AND server_id = ").push_bind(server);
    }
    if let Some(user) = user.map(|user| user.to_string()) {
        for query in [&mut query, &mut count] {
            query
                .push(" AND (actor = ")
                .push_bind(user.clone())
                .push(" OR (kind LIKE 'user\\_%' AND data->>'id' = ")
                .push_bind(user.clone())
                .push("))");
        }
    }
    if let Some(kind) = kind {
        query.push(" AND kind = ").push_bind(kind.to_name());
        count.push(" AND kind = ").push_bind(kind.to_name());
    }
    if let Some(cursor) = page.cursor {
        query.push(" AND id <= ").push_bind(ulid_to_uuid(cursor));
    }
    query.push(" ORDER BY id DESC LIMIT ");
    query.push_bind(page.limit.map(i64::from));

    let (rows, total) = futures_util::try_join!(
        query.build().fetch_all(db),
        count.build_query_scalar::<i64>().fetch_one(db)
    )?;
    let entries = rows
        .iter()
        .map(|row| {
            let kind: String = row.try_get("kind")?;
            Ok(LogEntry {
                event: m::SHEvent {
                    id: uuid_to_ulid(row.try_get("id")?),
                    kind: from_json(kind.into(), "kind")?,
                    data: row.try_get("data")?,
                    actor: row.try_get("actor")?,
                    timestamp: timestamp(row)?,
                },
                project_id: row.try_get::<Option<_>, _>("project_id")?.map(uuid_to_ulid),
                server_id: row.try_get::<Option<_>, _>("server_id")?.map(uuid_to_ulid),
                orchestrated: row.try_get("orchestrated")?,
            })
        })
        .collect::<sqlx::Result<_>>()?;
    Ok((entries, total as u64))
}

/// Read saved RSS entries that are newer than `after`, oldest first.
///
/// From every feed if there is no `feed`.
pub async fn find_rss_after(
    db: impl PgExecutor<'_>,
    feed: Option<Ulid>,
    after: Ulid,
    limit: Option<u32>,
) -> sqlx::Result<Vec<m::RSSEvent>> {
    let mut query = QueryBuilder::new("SELECT * FROM rss_entries WHERE id > ");
    query.push_bind(ulid_to_uuid(after));
    if let Some(feed) = feed {
        query.push(" AND feed_id = ").push_bind(ulid_to_uuid(feed));
    }
    query.push(" ORDER BY id LIMIT ");
    query.push_bind(limit.map(i64::from));

    let rows = query.build().fetch_all(db).await?;
    rows.iter().map(rss_event).collect()
}

/// Get the latest RSS entry of a feed
pub async fn find_latest_rss(
    db: impl PgExecutor<'_>,
    feed: Ulid,
) -> sqlx::Result<Option<m::RSSEvent>> {
    sqlx::query("SELECT * FROM rss_entries WHERE feed_id = $1 ORDER BY id DESC LIMIT 1")
        .bind(ulid_to_uuid(feed))
        .fetch_optional(db)
        .await?
        .map(|row| rss_event(&row))
        .transpose()
}

fn rss_event(row: &PgRow) -> sqlx::Result<m::RSSEvent> {
    Ok(m::RSSEvent {
        id: uuid_to_ulid(row.try_get("id")?),
        feed_id: uuid_to_ulid(row.try_get("feed_id")?),
        server_id: uuid_to_ulid(row.try_get("server_id")?),
        hash: row.try_get("hash")?,
        entries: json(row, "entries")?,
        timestamp: timestamp(row)?,
    })
}

fn json<T: DeserializeOwned>(row: &PgRow, column: &str) -> sqlx::Result<T> {
    from_json(row.try_get(column)?, column)
}

fn from_json<T: DeserializeOwned>(value: serde_json::Value, column: &str) -> sqlx::Result<T> {
    serde_json::from_value(value).map_err(|err| sqlx::Error::ColumnDecode {
        index: column.to_string(),
        source: err.into(),
    })
}

fn timestamp(row: &PgRow) -> sqlx::Result<jiff::Timestamp> {
    row.try_get::<jiff_sqlx::Timestamp, _>("timestamp")
        .map(|ts| ts.to_jiff())
}

/// Listen for new events, after first catching up with the saved ones newer than `after`
pub fn watch<T>(
    db: &DatabaseShared,
    kind: m::EventKind,
    after: Option<Ulid>,
) -> impl Stream<Item = m::SHEvent<T>> + use<T>
where
    T: DeserializeOwned + Clone + Send + Sync + 'static,
{
    // Subscribe before catching up, so nothing gets lost in between
    let live = brokers::subscribe();
    let db = db.clone();
    let saved = catch_up(after, m::SHEvent::id, move |after| {
        let db = db.clone();
        async move { find_after(&db, kind, after, Some(BATCH)).await }
    });
    without_repeats(saved, live, m::SHEvent::id)
}

/// Listen for new RSS entries, after first catching up with the saved ones newer than `after`.
///
/// From every feed if there is no `feed`.
pub fn watch_rss(
    db: &DatabaseShared,
    feed: Option<Ulid>,
    after: Option<Ulid>,
) -> impl Stream<Item = m::RSSEvent> + use<> {
    let live = brokers::subscribe::<m::RSSEvent>()
        .filter(move |event| ready(feed.is_none_or(|feed| feed == event.feed_id)));
    let db = db.clone();
    let saved = catch_up(after, m::RSSEvent::id, move |after| {
        let db = db.clone();
        async move { find_rss_after(&db, feed, after, Some(BATCH)).await }
    });
    without_repeats(saved, live, m::RSSEvent::id)
}

/// Read batches until there is nothing left
fn catch_up<E, F, Fut>(after: Option<Ulid>, id: fn(&E) -> Ulid, fetch: F) -> impl Stream<Item = E>
where
    F: Fn(Ulid) -> Fut,
    Fut: Future<Output = sqlx::Result<Vec<E>>>,
{
    stream::unfold((after, fetch), move |(after, fetch)| async move {
        let batch = match fetch(after?).await {
            Ok(batch) => batch,
            Err(err) => {
                tracing::error!("Failed to catch up with saved events: {err}");
                return None;
            }
        };
        let is_full = batch.len() == BATCH as usize;
        let next = batch.last().filter(|_| is_full).map(id);
        Some((stream::iter(batch), (next, fetch)))
    })
    .flatten()
}

/// Everything from `saved`, then `live` except for what was already in `saved`
fn without_repeats<E>(
    saved: impl Stream<Item = E>,
    live: impl Stream<Item = E>,
    id: fn(&E) -> Ulid,
) -> impl Stream<Item = E> {
    let mut seen = HashSet::new();
    let saved = saved.map(|event| (true, event));
    let live = live.map(|event| (false, event));
    saved.chain(live).filter_map(move |(is_saved, event)| {
        let keep = if is_saved {
            seen.insert(id(&event))
        } else {
            !seen.remove(&id(&event))
        };
        ready(keep.then_some(event))
    })
}

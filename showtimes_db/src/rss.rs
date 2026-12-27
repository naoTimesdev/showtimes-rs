//! Queries for RSS feeds

use showtimes_shared::{ulid::Ulid, ulid_to_uuid};
use sqlx::{FromRow, PgConnection, PgExecutor, Row, postgres::PgRow, types::Json};

use crate::{
    convert::{RowExt, to_uuids},
    integrations::{IntegrationOwner, replace_for_owner},
    m::RSSFeed,
};

impl FromRow<'_, PgRow> for RSSFeed {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        let url: String = row.try_get("url")?;

        Ok(RSSFeed {
            id: row.ulid("id")?,
            url: url.parse().map_err(|err| sqlx::Error::ColumnDecode {
                index: "url".to_string(),
                source: Box::<url::ParseError>::new(err),
            })?,
            integrations: row.json("integrations")?,
            enabled: row.try_get("enabled")?,
            display: row.json("display")?,
            last_mod: row.try_get("last_mod")?,
            etag: row.try_get("etag")?,
            creator: row.ulid("server_id")?,
            created: row.timestamp("created")?,
            updated: row.timestamp("updated")?,
        })
    }
}

pub async fn find_by_ids(db: impl PgExecutor<'_>, ids: &[Ulid]) -> sqlx::Result<Vec<RSSFeed>> {
    sqlx::query_as(
        "SELECT f.*, coalesce((
            SELECT jsonb_agg(jsonb_build_object('id', i.external_id, 'kind', i.kind) ORDER BY i.kind, i.external_id)
            FROM rss_feed_integrations fi JOIN integrations i ON i.id = fi.integration_id WHERE fi.feed_id = f.id
        ), '[]') AS integrations FROM rss_feeds f WHERE f.id = ANY($1)",
    )
    .bind(to_uuids(ids))
    .fetch_all(db)
    .await
}

pub async fn find_by_servers(
    db: impl PgExecutor<'_>,
    servers: &[Ulid],
) -> sqlx::Result<Vec<RSSFeed>> {
    sqlx::query_as(
        "SELECT f.*, coalesce((
            SELECT jsonb_agg(jsonb_build_object('id', i.external_id, 'kind', i.kind) ORDER BY i.kind, i.external_id)
            FROM rss_feed_integrations fi JOIN integrations i ON i.id = fi.integration_id WHERE fi.feed_id = f.id
        ), '[]') AS integrations FROM rss_feeds f WHERE f.server_id = ANY($1) ORDER BY f.id",
    )
    .bind(to_uuids(servers))
    .fetch_all(db)
    .await
}

/// The feeds to fetch: the oldest enabled ones of each server, up to `limit` per server.
///
/// `premium` selects the servers that do, or do not, have premium right now.
pub async fn find_active(
    db: impl PgExecutor<'_>,
    premium: bool,
    limit: u32,
) -> sqlx::Result<Vec<RSSFeed>> {
    sqlx::query_as(
        "SELECT f.*, coalesce((
            SELECT jsonb_agg(jsonb_build_object('id', i.external_id, 'kind', i.kind) ORDER BY i.kind, i.external_id)
            FROM rss_feed_integrations fi JOIN integrations i ON i.id = fi.integration_id WHERE fi.feed_id = f.id
        ), '[]') AS integrations
        FROM (
            SELECT f.*, row_number() OVER (PARTITION BY f.server_id ORDER BY f.created, f.id) AS rank
            FROM rss_feeds f WHERE f.enabled AND $1 = EXISTS (
                SELECT 1 FROM server_premiums p
                WHERE p.server_id = f.server_id AND p.ends_at >= now()
            )
        ) f WHERE f.rank <= $2",
    )
    .bind(premium)
    .bind(i64::from(limit))
    .fetch_all(db)
    .await
}

pub async fn save(db: &mut PgConnection, feed: &mut RSSFeed) -> sqlx::Result<()> {
    feed.updated = jiff::Timestamp::now();
    let id = ulid_to_uuid(feed.id);
    sqlx::query(
        "INSERT INTO rss_feeds (
            id, server_id, url, enabled, display, last_mod, etag, created, updated
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        ON CONFLICT (id) DO UPDATE SET
            url = excluded.url,
            enabled = excluded.enabled,
            display = excluded.display,
            last_mod = excluded.last_mod,
            etag = excluded.etag,
            updated = excluded.updated",
    )
    .bind(id)
    .bind(ulid_to_uuid(feed.creator))
    .bind(feed.url.as_str())
    .bind(feed.enabled)
    .bind(Json(&feed.display))
    .bind(&feed.last_mod)
    .bind(&feed.etag)
    .bind(jiff_sqlx::Timestamp::from(feed.created))
    .bind(jiff_sqlx::Timestamp::from(feed.updated))
    .execute(&mut *db)
    .await?;
    replace_for_owner(db, IntegrationOwner::RssFeed, id, &feed.integrations).await?;
    Ok(())
}

/// Remember the caching headers of the last fetch, without touching what users may be editing
pub async fn set_fetched(
    db: impl PgExecutor<'_>,
    id: Ulid,
    last_mod: Option<&str>,
    etag: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE rss_feeds SET last_mod = $2, etag = $3 WHERE id = $1")
        .bind(ulid_to_uuid(id))
        .bind(last_mod)
        .bind(etag)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn delete(db: &mut PgConnection, id: Ulid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM rss_feeds WHERE id = $1")
        .bind(ulid_to_uuid(id))
        .execute(&mut *db)
        .await?;
    crate::integrations::delete_lonely(db).await?;
    Ok(())
}

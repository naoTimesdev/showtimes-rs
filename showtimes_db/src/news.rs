//! Queries for the news

use showtimes_shared::{ulid::Ulid, ulid_to_uuid};
use sqlx::{FromRow, PgExecutor, Row, postgres::PgRow};

use crate::{convert::RowExt, m::News};

impl FromRow<'_, PgRow> for News {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(News {
            id: row.ulid("id")?,
            title: row.try_get("title")?,
            body: row.try_get("body")?,
            link: row.try_get("link")?,
            published_at: row.timestamp("published_at")?,
            created: row.timestamp("created")?,
            updated: row.timestamp("updated")?,
        })
    }
}

/// The newest first, `upcoming` adds those that are not published yet
pub async fn latest(
    db: impl PgExecutor<'_>,
    limit: u32,
    upcoming: bool,
) -> sqlx::Result<Vec<News>> {
    sqlx::query_as(
        "SELECT * FROM news WHERE $2 OR published_at <= now()
        ORDER BY published_at DESC, id DESC LIMIT $1",
    )
    .bind(i64::from(limit))
    .bind(upcoming)
    .fetch_all(db)
    .await
}

/// Get news and lock them until the transaction ends
pub async fn find_for_update(db: impl PgExecutor<'_>, id: Ulid) -> sqlx::Result<Option<News>> {
    sqlx::query_as("SELECT * FROM news WHERE id = $1 FOR UPDATE")
        .bind(ulid_to_uuid(id))
        .fetch_optional(db)
        .await
}

pub async fn insert(db: impl PgExecutor<'_>, news: &News) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO news (id, title, body, link, published_at, created, updated)
        VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(ulid_to_uuid(news.id))
    .bind(&news.title)
    .bind(&news.body)
    .bind(&news.link)
    .bind(jiff_sqlx::Timestamp::from(news.published_at))
    .bind(jiff_sqlx::Timestamp::from(news.created))
    .bind(jiff_sqlx::Timestamp::from(news.updated))
    .execute(db)
    .await?;
    Ok(())
}

/// Replace everything but the date, which only changes if there is one. `None` if there is no such
/// news.
pub async fn update(
    db: impl PgExecutor<'_>,
    id: Ulid,
    title: &str,
    body: &str,
    link: Option<&str>,
    published_at: Option<jiff::Timestamp>,
) -> sqlx::Result<Option<News>> {
    sqlx::query_as(
        "UPDATE news SET title = $2, body = $3, link = $4,
            published_at = coalesce($5, published_at), updated = now()
        WHERE id = $1 RETURNING *",
    )
    .bind(ulid_to_uuid(id))
    .bind(title)
    .bind(body)
    .bind(link)
    .bind(published_at.map(jiff_sqlx::Timestamp::from))
    .fetch_optional(db)
    .await
}

/// Returns if there was such news
pub async fn delete(db: impl PgExecutor<'_>, id: Ulid) -> sqlx::Result<bool> {
    let result = sqlx::query("DELETE FROM news WHERE id = $1")
        .bind(ulid_to_uuid(id))
        .execute(db)
        .await?;
    Ok(result.rows_affected() > 0)
}

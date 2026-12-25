//! Queries for the news

use showtimes_shared::{ulid::Ulid, ulid_to_uuid};
use sqlx::{FromRow, PgExecutor, Row, postgres::PgRow};

use crate::{convert::RowExt, m::News};

impl FromRow<'_, PgRow> for News {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(News {
            id: row.ulid("id")?,
            message: row.try_get("message")?,
            link: row.try_get("link")?,
            created: row.timestamp("created")?,
            updated: row.timestamp("updated")?,
        })
    }
}

/// The newest first
pub async fn latest(db: impl PgExecutor<'_>, limit: u32) -> sqlx::Result<Vec<News>> {
    sqlx::query_as("SELECT * FROM news ORDER BY id DESC LIMIT $1")
        .bind(i64::from(limit))
        .fetch_all(db)
        .await
}

pub async fn insert(db: impl PgExecutor<'_>, news: &News) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO news (id, message, link, created, updated) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(ulid_to_uuid(news.id))
    .bind(&news.message)
    .bind(&news.link)
    .bind(jiff_sqlx::Timestamp::from(news.created))
    .bind(jiff_sqlx::Timestamp::from(news.updated))
    .execute(db)
    .await?;
    Ok(())
}

/// Replace the text and the link, `None` if there is no such news
pub async fn update(
    db: impl PgExecutor<'_>,
    id: Ulid,
    message: &str,
    link: Option<&str>,
) -> sqlx::Result<Option<News>> {
    sqlx::query_as(
        "UPDATE news SET message = $2, link = $3, updated = now() WHERE id = $1 RETURNING *",
    )
    .bind(ulid_to_uuid(id))
    .bind(message)
    .bind(link)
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

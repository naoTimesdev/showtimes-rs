//! Queries for the premium periods of a server

use showtimes_shared::{ulid::Ulid, ulid_to_uuid};
use sqlx::{FromRow, PgExecutor, postgres::PgRow};

use crate::{
    convert::{RowExt, to_uuids},
    m::ServerPremium,
};

impl FromRow<'_, PgRow> for ServerPremium {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(ServerPremium {
            id: row.ulid("id")?,
            target: row.ulid("server_id")?,
            ends_at: row.timestamp("ends_at")?,
            created: row.timestamp("created")?,
            updated: row.timestamp("updated")?,
        })
    }
}

pub async fn find_by_ids(
    db: impl PgExecutor<'_>,
    ids: &[Ulid],
) -> sqlx::Result<Vec<ServerPremium>> {
    sqlx::query_as("SELECT * FROM server_premiums WHERE id = ANY($1)")
        .bind(to_uuids(ids))
        .fetch_all(db)
        .await
}

pub async fn find_by_servers(
    db: impl PgExecutor<'_>,
    servers: &[Ulid],
) -> sqlx::Result<Vec<ServerPremium>> {
    sqlx::query_as("SELECT * FROM server_premiums WHERE server_id = ANY($1) ORDER BY id")
        .bind(to_uuids(servers))
        .fetch_all(db)
        .await
}

pub async fn save(db: impl PgExecutor<'_>, premium: &mut ServerPremium) -> sqlx::Result<()> {
    premium.updated = jiff::Timestamp::now();
    sqlx::query(
        "INSERT INTO server_premiums (id, server_id, ends_at, created, updated)
        VALUES ($1, $2, $3, $4, $5)
        ON CONFLICT (id) DO UPDATE SET ends_at = excluded.ends_at, updated = excluded.updated",
    )
    .bind(ulid_to_uuid(premium.id))
    .bind(ulid_to_uuid(premium.target))
    .bind(jiff_sqlx::Timestamp::from(premium.ends_at))
    .bind(jiff_sqlx::Timestamp::from(premium.created))
    .bind(jiff_sqlx::Timestamp::from(premium.updated))
    .execute(db)
    .await?;
    Ok(())
}

pub async fn delete(db: impl PgExecutor<'_>, id: Ulid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM server_premiums WHERE id = $1")
        .bind(ulid_to_uuid(id))
        .execute(db)
        .await?;
    Ok(())
}

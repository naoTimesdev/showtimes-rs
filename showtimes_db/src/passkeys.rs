//! Queries for the passkeys of users

use showtimes_shared::{ulid::Ulid, ulid_to_uuid};
use sqlx::{FromRow, PgExecutor, Row, postgres::PgRow};

use crate::{convert::RowExt, m::Passkey};

impl FromRow<'_, PgRow> for Passkey {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(Passkey {
            id: row.ulid("id")?,
            user: row.ulid("user_id")?,
            name: row.try_get("name")?,
            credential_id: row.try_get("credential_id")?,
            public_key: row.try_get("public_key")?,
            counter: row.try_get::<i64, _>("counter")? as u32,
            created: row.timestamp("created")?,
            last_used: row
                .try_get::<Option<jiff_sqlx::Timestamp>, _>("last_used")?
                .map(|at| at.to_jiff()),
        })
    }
}

/// The passkeys of a user, oldest first
pub async fn find_by_user(db: impl PgExecutor<'_>, user: Ulid) -> sqlx::Result<Vec<Passkey>> {
    sqlx::query_as("SELECT * FROM user_passkeys WHERE user_id = $1 ORDER BY id")
        .bind(ulid_to_uuid(user))
        .fetch_all(db)
        .await
}

/// Find a passkey to log in with, nobody else can use it until the transaction ends
pub async fn find_for_update(
    db: impl PgExecutor<'_>,
    credential_id: &[u8],
) -> sqlx::Result<Option<Passkey>> {
    sqlx::query_as("SELECT * FROM user_passkeys WHERE credential_id = $1 FOR UPDATE")
        .bind(credential_id)
        .fetch_optional(db)
        .await
}

/// Insert or update a passkey
pub async fn save(db: impl PgExecutor<'_>, passkey: &Passkey) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO user_passkeys (id, user_id, name, credential_id, public_key, counter, created, last_used)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        ON CONFLICT (id) DO UPDATE SET
            name = excluded.name, counter = excluded.counter, last_used = excluded.last_used",
    )
    .bind(ulid_to_uuid(passkey.id))
    .bind(ulid_to_uuid(passkey.user))
    .bind(&passkey.name)
    .bind(&passkey.credential_id)
    .bind(&passkey.public_key)
    .bind(i64::from(passkey.counter))
    .bind(jiff_sqlx::Timestamp::from(passkey.created))
    .bind(passkey.last_used.map(jiff_sqlx::Timestamp::from))
    .execute(db)
    .await?;
    Ok(())
}

/// Delete a passkey of this user, returns false if there is none
pub async fn delete(db: impl PgExecutor<'_>, user: Ulid, id: Ulid) -> sqlx::Result<bool> {
    sqlx::query("DELETE FROM user_passkeys WHERE id = $1 AND user_id = $2")
        .bind(ulid_to_uuid(id))
        .bind(ulid_to_uuid(user))
        .execute(db)
        .await
        .map(|result| result.rows_affected() == 1)
}

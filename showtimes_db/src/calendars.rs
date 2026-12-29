//! Queries for the addresses of calendars, every user can have one

use showtimes_shared::{APIKey, ulid::Ulid, ulid_to_uuid, uuid_to_ulid};
use sqlx::{PgExecutor, types::Uuid};

use crate::m::APIKeyHashed;

fn hash(key: APIKey) -> sqlx::Result<String> {
    let hash = APIKeyHashed::from(key).hash();
    hash.map_err(|err| sqlx::Error::Encode(err.into()))
}

/// Give the user this key, one that they had before stops working
pub async fn save(db: impl PgExecutor<'_>, user: Ulid, key: APIKey) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO user_calendars (user_id, key_hash) VALUES ($1, $2)
        ON CONFLICT (user_id) DO UPDATE SET key_hash = excluded.key_hash, created = now()",
    )
    .bind(ulid_to_uuid(user))
    .bind(hash(key)?)
    .execute(db)
    .await?;
    Ok(())
}

/// Whose calendar this is the key of
pub async fn find_user(db: impl PgExecutor<'_>, key: APIKey) -> sqlx::Result<Option<Ulid>> {
    let user: Option<Uuid> =
        sqlx::query_scalar("SELECT user_id FROM user_calendars WHERE key_hash = $1")
            .bind(hash(key)?)
            .fetch_optional(db)
            .await?;
    Ok(user.map(uuid_to_ulid))
}

pub async fn exists(db: impl PgExecutor<'_>, user: Ulid) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM user_calendars WHERE user_id = $1)")
        .bind(ulid_to_uuid(user))
        .fetch_one(db)
        .await
}

pub async fn delete(db: impl PgExecutor<'_>, user: Ulid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM user_calendars WHERE user_id = $1")
        .bind(ulid_to_uuid(user))
        .execute(db)
        .await?;
    Ok(())
}

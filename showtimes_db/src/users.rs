//! Queries for users and their API keys

use showtimes_shared::{ulid::Ulid, ulid_to_uuid};
use sqlx::{
    FromRow, PgConnection, PgExecutor, Postgres, QueryBuilder, Row, postgres::PgRow, types::Json,
};

use crate::{
    convert::{RowExt, enum_text, to_uuids},
    m::{APIKeyHashed, DiscordUser, User},
    page::Page,
};

const SELECT: &str = "SELECT t.*, coalesce((
    SELECT jsonb_agg(jsonb_build_object('key', k.key_hash, 'capabilities', to_jsonb(k.capabilities)) ORDER BY k.key_hash)
    FROM user_api_keys k WHERE k.user_id = t.id
), '[]') AS api_keys FROM users t WHERE ";

impl FromRow<'_, PgRow> for User {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        let discord_meta = match row.try_get::<Option<String>, _>("discord_id")? {
            Some(id) => Some(DiscordUser {
                id,
                username: row.try_get("discord_username")?,
                avatar: row.try_get("discord_avatar")?,
                access_token: row.try_get("discord_access_token")?,
                refresh_token: row.try_get("discord_refresh_token")?,
                expires_at: row.try_get("discord_expires_at")?,
            }),
            None => None,
        };

        Ok(User {
            id: row.ulid("id")?,
            username: row.try_get("username")?,
            avatar: row
                .try_get::<Option<Json<_>>, _>("avatar")?
                .map(|Json(avatar)| avatar),
            api_key: row.json("api_keys")?,
            kind: row.enumeration("kind")?,
            discord_meta,
            registered: row.try_get("registered")?,
            created: row.timestamp("created")?,
            updated: row.timestamp("updated")?,
        })
    }
}

/// Which users to list, empty means everyone
#[derive(Debug, Clone, Default)]
pub struct UserFilter {
    pub ids: Option<Vec<Ulid>>,
}

impl UserFilter {
    fn push_to(&self, query: &mut QueryBuilder<Postgres>) {
        query.push("true");
        if let Some(ids) = &self.ids {
            query
                .push(" AND t.id = ANY(")
                .push_bind(to_uuids(ids))
                .push(")");
        }
    }
}

/// List users, one page at a time
pub async fn list(
    db: impl PgExecutor<'_>,
    filter: &UserFilter,
    page: &Page,
) -> sqlx::Result<Vec<User>> {
    let mut query = QueryBuilder::new(SELECT);
    filter.push_to(&mut query);
    page.push_to(&mut query, "users", "username");
    page.check(query.build_query_as().fetch_all(db).await?)
}

/// Count the users matching a filter
pub async fn count(db: impl PgExecutor<'_>, filter: &UserFilter) -> sqlx::Result<u64> {
    let mut query = QueryBuilder::new("SELECT count(*) FROM users t WHERE ");
    filter.push_to(&mut query);
    let count: i64 = query.build_query_scalar().fetch_one(db).await?;
    Ok(count as u64)
}

pub async fn find_by_ids(db: impl PgExecutor<'_>, ids: &[Ulid]) -> sqlx::Result<Vec<User>> {
    QueryBuilder::new(SELECT)
        .push("t.id = ANY(")
        .push_bind(to_uuids(ids))
        .push(")")
        .build_query_as()
        .fetch_all(db)
        .await
}

pub async fn find_by_discord_ids(
    db: impl PgExecutor<'_>,
    ids: &[String],
) -> sqlx::Result<Vec<User>> {
    QueryBuilder::new(SELECT)
        .push("t.discord_id = ANY(")
        .push_bind(ids)
        .push(")")
        .build_query_as()
        .fetch_all(db)
        .await
}

pub async fn find_by_api_keys(
    db: impl PgExecutor<'_>,
    keys: &[showtimes_shared::APIKey],
) -> sqlx::Result<Vec<User>> {
    let hashes = keys
        .iter()
        .map(|key| APIKeyHashed::from(*key).hash())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| sqlx::Error::Encode(err.into()))?;

    QueryBuilder::new(SELECT)
        .push("t.id IN (SELECT user_id FROM user_api_keys WHERE key_hash = ANY(")
        .push_bind(hashes)
        .push("))")
        .build_query_as()
        .fetch_all(db)
        .await
}

/// Load users to change them, nobody else can change them until the transaction ends
pub async fn find_for_update(db: &mut PgConnection, ids: &[Ulid]) -> sqlx::Result<Vec<User>> {
    sqlx::query("SELECT id FROM users WHERE id = ANY($1) ORDER BY id FOR UPDATE")
        .bind(to_uuids(ids))
        .execute(&mut *db)
        .await?;
    find_by_ids(db, ids).await
}

/// Insert or update a user together with the API keys
pub async fn save(db: &mut PgConnection, user: &mut User) -> sqlx::Result<()> {
    user.updated = jiff::Timestamp::now();
    let discord = user.discord_meta.as_ref();

    sqlx::query(
        "INSERT INTO users (
            id, username, avatar, kind, registered, discord_id, discord_username, discord_avatar,
            discord_access_token, discord_refresh_token, discord_expires_at, created, updated
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
        ON CONFLICT (id) DO UPDATE SET
            username = excluded.username,
            avatar = excluded.avatar,
            kind = excluded.kind,
            registered = excluded.registered,
            discord_id = excluded.discord_id,
            discord_username = excluded.discord_username,
            discord_avatar = excluded.discord_avatar,
            discord_access_token = excluded.discord_access_token,
            discord_refresh_token = excluded.discord_refresh_token,
            discord_expires_at = excluded.discord_expires_at,
            updated = excluded.updated",
    )
    .bind(ulid_to_uuid(user.id))
    .bind(&user.username)
    .bind(user.avatar.as_ref().map(Json))
    .bind(enum_text(&user.kind)?)
    .bind(user.registered)
    .bind(discord.map(|d| &d.id))
    .bind(discord.map(|d| &d.username))
    .bind(discord.and_then(|d| d.avatar.as_ref()))
    .bind(discord.and_then(|d| d.access_token.as_ref()))
    .bind(discord.and_then(|d| d.refresh_token.as_ref()))
    .bind(discord.and_then(|d| d.expires_at))
    .bind(jiff_sqlx::Timestamp::from(user.created))
    .bind(jiff_sqlx::Timestamp::from(user.updated))
    .execute(&mut *db)
    .await?;

    sqlx::query("DELETE FROM user_api_keys WHERE user_id = $1")
        .bind(ulid_to_uuid(user.id))
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "INSERT INTO user_api_keys (key_hash, user_id, capabilities)
        SELECT k.key, $1, k.capabilities
        FROM jsonb_to_recordset($2) AS k (key text, capabilities text[])",
    )
    .bind(ulid_to_uuid(user.id))
    .bind(Json(&user.api_key))
    .execute(db)
    .await?;

    Ok(())
}

/// Delete users, together with their memberships and API keys
pub async fn delete(db: impl PgExecutor<'_>, ids: &[Ulid]) -> sqlx::Result<u64> {
    sqlx::query("DELETE FROM users WHERE id = ANY($1)")
        .bind(to_uuids(ids))
        .execute(db)
        .await
        .map(|result| result.rows_affected())
}

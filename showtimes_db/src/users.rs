//! Queries for users and their API keys

use serde::{Deserialize, Serialize};
use showtimes_shared::{ulid::Ulid, ulid_to_uuid, uuid_to_ulid};
use sqlx::{
    FromRow, PgConnection, PgExecutor, Postgres, QueryBuilder, Row, postgres::PgRow, types::Json,
};
use uuid::Uuid;

use crate::{
    convert::{RowExt, enum_text, optional_image, to_uuids},
    m::{APIKey, APIKeyCapability, APIKeyHashed, DiscordUser, ImageMetadata, User},
    page::Page,
};

const SELECT: &str = "SELECT t.*, coalesce((
    SELECT jsonb_agg(to_jsonb(k) - 'user_id' ORDER BY k.created, k.id)
    FROM user_api_keys k WHERE k.user_id = t.id
), '[]') AS api_keys FROM users t WHERE ";

/// The model has the ID as an ULID
#[derive(Serialize, Deserialize)]
struct KeyRow {
    id: Uuid,
    name: String,
    created: jiff::Timestamp,
    key_hash: APIKeyHashed,
    capabilities: Vec<APIKeyCapability>,
}

impl KeyRow {
    fn into_model(self) -> APIKey {
        APIKey {
            id: uuid_to_ulid(self.id),
            name: self.name,
            created: self.created,
            key: self.key_hash,
            capabilities: self.capabilities,
        }
    }

    fn from_model(key: &APIKey) -> Self {
        Self {
            id: ulid_to_uuid(key.id),
            name: key.name.clone(),
            created: key.created,
            key_hash: key.key.clone(),
            capabilities: key.capabilities.clone(),
        }
    }
}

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
                scopes: row.try_get("discord_scopes")?,
            }),
            None => None,
        };

        let keys: Vec<KeyRow> = row.json("api_keys")?;
        Ok(User {
            id: row.ulid("id")?,
            username: row.try_get("username")?,
            avatar: optional_image(row, "avatar")?,
            api_key: keys.into_iter().map(KeyRow::into_model).collect(),
            kind: row.enumeration("kind")?,
            discord_meta,
            email: row.try_get("email")?,
            email_verified_at: row
                .try_get::<Option<jiff_sqlx::Timestamp>, _>("email_verified_at")?
                .map(|at| at.to_jiff()),
            password_hash: row.try_get("password_hash")?,
            registered: row.try_get("registered")?,
            last_active: row
                .try_get::<Option<jiff_sqlx::Timestamp>, _>("last_active")?
                .map(|at| at.to_jiff()),
            created: row.timestamp("created")?,
            updated: row.timestamp("updated")?,
        })
    }
}

/// Which users to list, empty means everyone
#[derive(Debug, Clone, Default)]
pub struct UserFilter {
    pub ids: Option<Vec<Ulid>>,
    /// A part of the name, or a whole Discord ID
    pub search: Option<String>,
    /// Only those who logged in before, or only those who never did
    pub registered: Option<bool>,
    /// Only those who are more than a normal user, or only normal users
    pub admin: Option<bool>,
    /// Only those who never logged in and have nothing to do with any server or project
    pub unused: bool,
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
        if let Some(search) = self.search.as_deref().map(str::trim)
            && !search.is_empty()
        {
            // It escapes wildcards, and there is nothing in it that is only for projects
            query
                .push(" AND (project_search_normalize(t.username) ILIKE project_search_pattern(")
                .push_bind(search.to_string())
                .push(") OR t.discord_id = ")
                .push_bind(search.to_string())
                .push(")");
        }
        if let Some(registered) = self.registered {
            query.push(" AND t.registered = ").push_bind(registered);
        }
        if let Some(admin) = self.admin {
            query.push(" AND (t.kind <> 'user') = ").push_bind(admin);
        }
        if self.unused {
            // Someone who was just added gets their role in the next request
            query.push(
                " AND NOT t.registered AND t.kind = 'user' AND t.created < now() - interval '1 day'
                AND NOT EXISTS (SELECT 1 FROM server_members m WHERE m.user_id = t.id)
                AND NOT EXISTS (SELECT 1 FROM project_roles r WHERE r.assignee_id = t.id)
                AND NOT EXISTS (SELECT 1 FROM project_progress_statuses s WHERE s.substitute_id = t.id)",
            );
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

/// Replace the avatar if it is still `old`, returns if it was. This does not count as an update.
pub async fn set_avatar(
    db: impl PgExecutor<'_>,
    id: Ulid,
    old: Option<&ImageMetadata>,
    new: &ImageMetadata,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        "UPDATE users SET avatar_kind = $4, avatar_key = $5, avatar_filename = $6,
            avatar_format = $7, avatar_parent = $8
        WHERE id = $1 AND avatar_key IS NOT DISTINCT FROM $2
            AND avatar_filename IS NOT DISTINCT FROM $3",
    )
    .bind(ulid_to_uuid(id))
    .bind(old.map(|image| image.key.as_str()))
    .bind(old.map(|image| image.filename.as_str()))
    .bind(&new.kind)
    .bind(&new.key)
    .bind(&new.filename)
    .bind(&new.format)
    .bind(new.parent.as_deref())
    .execute(db)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Remember that the user is active now, unless that is known for today already
pub async fn set_active(db: impl PgExecutor<'_>, user: &User) -> sqlx::Result<()> {
    let day = jiff::SignedDuration::from_hours(24);
    let now = jiff::Timestamp::now();
    if user.last_active.is_some_and(|last| now - day < last) {
        return Ok(());
    }
    sqlx::query("UPDATE users SET last_active = $2 WHERE id = $1")
        .bind(ulid_to_uuid(user.id))
        .bind(jiff_sqlx::Timestamp::from(now))
        .execute(db)
        .await?;
    Ok(())
}

/// In how many servers someone is, and in how many projects they have a role
pub async fn count_work(db: impl PgExecutor<'_>, id: Ulid) -> sqlx::Result<(u64, u64)> {
    let (servers, projects): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM server_members WHERE user_id = $1),
            (SELECT count(*) FROM (
                SELECT project_id FROM project_roles WHERE assignee_id = $1
                UNION SELECT project_id FROM project_progress_statuses WHERE substitute_id = $1
            ) work)",
    )
    .bind(ulid_to_uuid(id))
    .fetch_one(db)
    .await?;
    Ok((servers as u64, projects as u64))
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

/// Everyone who works on something in this server: its members, and who has a role in its projects
pub async fn find_by_server(db: impl PgExecutor<'_>, server: Ulid) -> sqlx::Result<Vec<User>> {
    let server = ulid_to_uuid(server);
    QueryBuilder::new(SELECT)
        .push("t.id IN (SELECT user_id FROM server_members WHERE server_id = ")
        .push_bind(server)
        .push(
            " UNION SELECT r.assignee_id FROM project_roles r
            JOIN projects p ON p.id = r.project_id WHERE p.server_id = ",
        )
        .push_bind(server)
        .push(
            " UNION SELECT s.substitute_id FROM project_progress_statuses s
            JOIN projects p ON p.id = s.project_id WHERE s.substitute_id IS NOT NULL AND p.server_id = ",
        )
        .push_bind(server)
        .push(") ORDER BY lower(t.username), t.id")
        .build_query_as()
        .fetch_all(db)
        .await
}

/// If the user is the owner of any server
pub async fn owns_server(db: impl PgExecutor<'_>, id: Ulid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM server_members WHERE user_id = $1 AND privilege = 'owner')",
    )
    .bind(ulid_to_uuid(id))
    .fetch_one(db)
    .await
}

/// Find the user that logs in with this email
pub async fn find_by_email(db: impl PgExecutor<'_>, email: &str) -> sqlx::Result<Option<User>> {
    QueryBuilder::new(SELECT)
        .push("lower(t.email) = lower(")
        .push_bind(email)
        .push(")")
        .build_query_as()
        .fetch_optional(db)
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
            id, username,
            avatar_kind, avatar_key, avatar_filename, avatar_format, avatar_parent,
            kind, registered, discord_id, discord_username, discord_avatar,
            discord_access_token, discord_refresh_token, discord_expires_at, created, updated,
            email, email_verified_at, password_hash, discord_scopes
        ) VALUES (
            $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
            $18, $19, $20, $21
        )
        ON CONFLICT (id) DO UPDATE SET
            username = excluded.username,
            avatar_kind = excluded.avatar_kind,
            avatar_key = excluded.avatar_key,
            avatar_filename = excluded.avatar_filename,
            avatar_format = excluded.avatar_format,
            avatar_parent = excluded.avatar_parent,
            kind = excluded.kind,
            registered = excluded.registered,
            discord_id = excluded.discord_id,
            discord_username = excluded.discord_username,
            discord_avatar = excluded.discord_avatar,
            discord_access_token = excluded.discord_access_token,
            discord_refresh_token = excluded.discord_refresh_token,
            discord_expires_at = excluded.discord_expires_at,
            email = excluded.email,
            email_verified_at = excluded.email_verified_at,
            password_hash = excluded.password_hash,
            discord_scopes = excluded.discord_scopes,
            updated = excluded.updated",
    )
    .bind(ulid_to_uuid(user.id))
    .bind(&user.username)
    .bind(user.avatar.as_ref().map(|a| a.kind.as_str()))
    .bind(user.avatar.as_ref().map(|a| a.key.as_str()))
    .bind(user.avatar.as_ref().map(|a| a.filename.as_str()))
    .bind(user.avatar.as_ref().map(|a| a.format.as_str()))
    .bind(user.avatar.as_ref().and_then(|a| a.parent.as_deref()))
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
    .bind(&user.email)
    .bind(user.email_verified_at.map(jiff_sqlx::Timestamp::from))
    .bind(&user.password_hash)
    .bind(discord.map_or(&[][..], |d| &d.scopes))
    .execute(&mut *db)
    .await?;

    let keys: Vec<KeyRow> = user.api_key.iter().map(KeyRow::from_model).collect();
    sqlx::query("DELETE FROM user_api_keys WHERE user_id = $1")
        .bind(ulid_to_uuid(user.id))
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "INSERT INTO user_api_keys (id, name, created, key_hash, user_id, capabilities)
        SELECT k.id, k.name, k.created, k.key_hash, $1, k.capabilities
        FROM jsonb_to_recordset($2) AS k (
            id uuid, name text, created timestamptz, key_hash text, capabilities text[]
        )",
    )
    .bind(ulid_to_uuid(user.id))
    .bind(Json(keys))
    .execute(db)
    .await?;

    Ok(())
}

/// Insert someone who never logged in, unless that Discord ID is known already.
///
/// Returns if there is a new user. Two of these at the same time do not make two users.
pub async fn insert_placeholder(db: impl PgExecutor<'_>, user: &User) -> sqlx::Result<bool> {
    let discord = user.discord_meta.as_ref();
    sqlx::query(
        "INSERT INTO users (id, username, registered, discord_id, discord_username, created, updated)
        VALUES ($1, $2, false, $3, $4, $5, $6) ON CONFLICT (discord_id) DO NOTHING",
    )
    .bind(ulid_to_uuid(user.id))
    .bind(&user.username)
    .bind(discord.map(|d| &d.id))
    .bind(discord.map(|d| &d.username))
    .bind(jiff_sqlx::Timestamp::from(user.created))
    .bind(jiff_sqlx::Timestamp::from(user.updated))
    .execute(db)
    .await
    .map(|result| result.rows_affected() == 1)
}

/// Move the memberships, roles and passkeys of one user to another, then delete the first one.
///
/// The rest of the user (API keys, Discord, ...) is part of [`User`]: change and save `keep` after
/// this. Both have to be locked with [`find_for_update`].
pub async fn merge(db: &mut PgConnection, keep: Ulid, gone: Ulid) -> sqlx::Result<()> {
    let (keep, gone) = (ulid_to_uuid(keep), ulid_to_uuid(gone));

    // Someone who changes these at the same time would save the old members or roles again
    for table in [
        "servers t WHERE EXISTS (SELECT 1 FROM server_members m WHERE m.server_id = t.id AND m.user_id = $1)",
        "projects t WHERE EXISTS (SELECT 1 FROM project_roles r WHERE r.project_id = t.id AND r.assignee_id = $1)
            OR EXISTS (SELECT 1 FROM project_progress_statuses s WHERE s.project_id = t.id AND s.substitute_id = $1)",
    ] {
        QueryBuilder::<Postgres>::new("SELECT 1 FROM ")
            .push(table)
            .push(" ORDER BY t.id FOR UPDATE")
            .build()
            .bind(gone)
            .execute(&mut *db)
            .await?;
    }

    // In both: the higher privilege, and the projects of both
    sqlx::query(
        "INSERT INTO server_members AS m (server_id, user_id, privilege, position)
        SELECT server_id, $1, privilege, position FROM server_members WHERE user_id = $2
        ON CONFLICT (server_id, user_id) DO UPDATE SET
            privilege = (
                SELECT p FROM unnest(ARRAY['owner', 'admin', 'manager', 'project_manager'])
                    WITH ORDINALITY AS ranked (p, rank)
                WHERE p IN (m.privilege, excluded.privilege) ORDER BY rank LIMIT 1
            )",
    )
    .bind(keep)
    .bind(gone)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO server_member_projects (server_id, user_id, project_id)
        SELECT server_id, $1, project_id FROM server_member_projects WHERE user_id = $2
        ON CONFLICT DO NOTHING",
    )
    .bind(keep)
    .bind(gone)
    .execute(&mut *db)
    .await?;
    sqlx::query("UPDATE project_roles SET assignee_id = $1 WHERE assignee_id = $2")
        .bind(keep)
        .bind(gone)
        .execute(&mut *db)
        .await?;
    sqlx::query("UPDATE project_progress_statuses SET substitute_id = $1 WHERE substitute_id = $2")
        .bind(keep)
        .bind(gone)
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "UPDATE users SET last_active = greatest(
            last_active, (SELECT g.last_active FROM users g WHERE g.id = $2)
        ) WHERE id = $1",
    )
    .bind(keep)
    .bind(gone)
    .execute(&mut *db)
    .await?;
    sqlx::query("UPDATE user_passkeys SET user_id = $1 WHERE user_id = $2")
        .bind(keep)
        .bind(gone)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(gone)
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

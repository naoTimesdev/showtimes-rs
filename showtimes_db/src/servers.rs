//! Queries for servers and their members

use serde::Deserialize;
use showtimes_shared::{ulid::Ulid, ulid_to_uuid, uuid_to_ulid};
use sqlx::{FromRow, PgConnection, PgExecutor, Postgres, QueryBuilder, Row, postgres::PgRow};
use uuid::Uuid;

use crate::{
    convert::{RowExt, enum_text, optional_image, to_ulids, to_uuids},
    integrations::{IntegrationOwner, replace_for_owner},
    m::{ImageMetadata, IntegrationId, IntegrationType, Server, ServerUser, UserPrivilege},
    page::Page,
};

const SELECT: &str = "SELECT t.*, coalesce((
    SELECT jsonb_agg(jsonb_build_object(
        'id', s.user_id,
        'privilege', s.privilege,
        'extras', coalesce((
            SELECT jsonb_agg(smp.project_id ORDER BY smp.project_id)
            FROM server_member_projects smp
            WHERE smp.server_id = s.server_id AND smp.user_id = s.user_id
        ), '[]')
    ) ORDER BY s.position)
    FROM server_members s WHERE s.server_id = t.id
), '[]') AS members, coalesce((
    SELECT jsonb_agg(jsonb_build_object('id', i.external_id, 'kind', i.kind) ORDER BY i.kind, i.external_id)
    FROM server_integrations si JOIN integrations i ON i.id = si.integration_id WHERE si.server_id = t.id
), '[]') AS integrations FROM servers t WHERE ";

#[derive(Deserialize)]
struct MemberRow {
    id: Uuid,
    privilege: UserPrivilege,
    extras: Vec<Uuid>,
}

impl FromRow<'_, PgRow> for Server {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        let members: Vec<MemberRow> = row.json("members")?;

        Ok(Server {
            id: row.ulid("id")?,
            name: row.try_get("name")?,
            integrations: row.json("integrations")?,
            owners: members
                .into_iter()
                .map(|member| ServerUser {
                    id: uuid_to_ulid(member.id),
                    privilege: member.privilege,
                    extras: to_ulids(member.extras),
                })
                .collect(),
            avatar: optional_image(row, "avatar")?,
            created: row.timestamp("created")?,
            updated: row.timestamp("updated")?,
        })
    }
}

/// Which servers to list, conditions are combined and empty means everything
#[derive(Debug, Clone, Default)]
pub struct ServerFilter {
    pub ids: Option<Vec<Ulid>>,
    /// Only servers this user is a member of
    pub member: Option<Ulid>,
    /// Only servers with this integration
    pub integration: Option<IntegrationId>,
    /// A part of the name, or the whole ID of the server or its Discord server
    pub search: Option<String>,
}

impl ServerFilter {
    fn push_to(&self, query: &mut QueryBuilder<Postgres>) {
        query.push("true");
        if let Some(ids) = &self.ids {
            query
                .push(" AND t.id = ANY(")
                .push_bind(to_uuids(ids))
                .push(")");
        }
        if let Some(member) = self.member {
            query
                .push(" AND t.id IN (SELECT server_id FROM server_members WHERE user_id = ")
                .push_bind(ulid_to_uuid(member))
                .push(")");
        }
        if let Some(integration) = &self.integration {
            let kind = enum_text(integration.kind()).unwrap_or_default();
            query
                .push(" AND EXISTS (SELECT 1 FROM server_integrations si JOIN integrations i ON i.id = si.integration_id WHERE si.server_id = t.id AND i.kind = ")
                .push_bind(kind)
                .push(" AND i.external_id = ")
                .push_bind(integration.id().to_string())
                .push(")");
        }
        if let Some(search) = &self.search {
            query
                // It escapes wildcards, and there is nothing in it that is only for projects
                .push(" AND (project_search_normalize(t.name) ILIKE project_search_pattern(")
                .push_bind(search.clone())
                .push(") OR t.id = ")
                .push_bind(Ulid::from_string(search).ok().map(ulid_to_uuid))
                .push(" OR EXISTS (SELECT 1 FROM server_integrations si JOIN integrations i ON i.id = si.integration_id WHERE si.server_id = t.id AND i.kind = ")
                .push_bind(enum_text(&IntegrationType::DiscordGuild).unwrap_or_default())
                .push(" AND i.external_id = ")
                .push_bind(search.clone())
                .push("))");
        }
    }
}

/// List servers, one page at a time
pub async fn list(
    db: impl PgExecutor<'_>,
    filter: &ServerFilter,
    page: &Page,
) -> sqlx::Result<Vec<Server>> {
    let mut query = QueryBuilder::new(SELECT);
    filter.push_to(&mut query);
    page.push_to(&mut query, "servers", "name");
    page.check(query.build_query_as().fetch_all(db).await?)
}

/// Count the servers matching a filter
pub async fn count(db: impl PgExecutor<'_>, filter: &ServerFilter) -> sqlx::Result<u64> {
    let mut query = QueryBuilder::new("SELECT count(*) FROM servers t WHERE ");
    filter.push_to(&mut query);
    let count: i64 = query.build_query_scalar().fetch_one(db).await?;
    Ok(count as u64)
}

pub async fn find_by_ids(db: impl PgExecutor<'_>, ids: &[Ulid]) -> sqlx::Result<Vec<Server>> {
    QueryBuilder::new(SELECT)
        .push("t.id = ANY(")
        .push_bind(to_uuids(ids))
        .push(")")
        .build_query_as()
        .fetch_all(db)
        .await
}

/// Find every server that has any of these users as a member
pub async fn find_by_members(db: impl PgExecutor<'_>, users: &[Ulid]) -> sqlx::Result<Vec<Server>> {
    QueryBuilder::new(SELECT)
        .push("t.id IN (SELECT server_id FROM server_members WHERE user_id = ANY(")
        .push_bind(to_uuids(users))
        .push(")) ORDER BY t.id")
        .build_query_as()
        .fetch_all(db)
        .await
}

/// Which of these Discord servers have a server here
pub async fn known_guilds(db: impl PgExecutor<'_>, guilds: &[String]) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT i.external_id
        FROM integrations i
        WHERE i.kind = 'discord_guild'
          AND i.external_id = ANY($1)
          AND EXISTS (SELECT 1 FROM server_integrations si WHERE si.integration_id = i.id)",
    )
    .bind(guilds)
    .fetch_all(db)
    .await
}

/// Load servers to change them, nobody else can change them until the transaction ends
pub async fn find_for_update(db: &mut PgConnection, ids: &[Ulid]) -> sqlx::Result<Vec<Server>> {
    sqlx::query("SELECT id FROM servers WHERE id = ANY($1) ORDER BY id FOR UPDATE")
        .bind(to_uuids(ids))
        .execute(&mut *db)
        .await?;
    find_by_ids(db, ids).await
}

/// Insert or update a server together with the members
/// Replace the avatar if it is still `old`, returns if it was. This does not count as an update.
pub async fn set_avatar(
    db: impl PgExecutor<'_>,
    id: Ulid,
    old: Option<&ImageMetadata>,
    new: &ImageMetadata,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        "UPDATE servers SET avatar_kind = $4, avatar_key = $5, avatar_filename = $6,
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

pub async fn save(db: &mut PgConnection, server: &mut Server) -> sqlx::Result<()> {
    server.updated = jiff::Timestamp::now();
    let id = ulid_to_uuid(server.id);

    sqlx::query(
        "INSERT INTO servers (
            id, name,
            avatar_kind, avatar_key, avatar_filename, avatar_format, avatar_parent,
            created, updated
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        ON CONFLICT (id) DO UPDATE SET
            name = excluded.name,
            avatar_kind = excluded.avatar_kind,
            avatar_key = excluded.avatar_key,
            avatar_filename = excluded.avatar_filename,
            avatar_format = excluded.avatar_format,
            avatar_parent = excluded.avatar_parent,
            updated = excluded.updated",
    )
    .bind(id)
    .bind(&server.name)
    .bind(server.avatar.as_ref().map(|a| a.kind.as_str()))
    .bind(server.avatar.as_ref().map(|a| a.key.as_str()))
    .bind(server.avatar.as_ref().map(|a| a.filename.as_str()))
    .bind(server.avatar.as_ref().map(|a| a.format.as_str()))
    .bind(server.avatar.as_ref().and_then(|a| a.parent.as_deref()))
    .bind(jiff_sqlx::Timestamp::from(server.created))
    .bind(jiff_sqlx::Timestamp::from(server.updated))
    .execute(&mut *db)
    .await?;

    replace_for_owner(db, IntegrationOwner::Server, id, &server.integrations).await?;

    sqlx::query("DELETE FROM server_members WHERE server_id = $1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    for (position, member) in server.owners.iter().enumerate() {
        let user_id = ulid_to_uuid(member.id);
        sqlx::query(
            "INSERT INTO server_members (server_id, user_id, privilege, position)
            VALUES ($1, $2, $3, $4)",
        )
        .bind(id)
        .bind(user_id)
        .bind(enum_text(&member.privilege)?)
        .bind(position as i32)
        .execute(&mut *db)
        .await?;
        if !member.extras.is_empty() {
            sqlx::query(
                "INSERT INTO server_member_projects (server_id, user_id, project_id)
                SELECT $1, $2, unnest($3::uuid[])
                ON CONFLICT DO NOTHING",
            )
            .bind(id)
            .bind(user_id)
            .bind(to_uuids(&member.extras))
            .execute(&mut *db)
            .await?;
        }
    }

    Ok(())
}

/// Delete servers, together with everything that belongs to them
pub async fn delete(db: &mut PgConnection, ids: &[Ulid]) -> sqlx::Result<u64> {
    let result = sqlx::query("DELETE FROM servers WHERE id = ANY($1)")
        .bind(to_uuids(ids))
        .execute(&mut *db)
        .await?;
    crate::collabs::delete_lonely_syncs(&mut *db).await?;
    crate::integrations::delete_lonely(db).await?;
    Ok(result.rows_affected())
}

//! Queries for servers and their members

use serde::Deserialize;
use showtimes_shared::{ulid::Ulid, ulid_to_uuid, uuid_to_ulid};
use sqlx::{
    FromRow, PgConnection, PgExecutor, Postgres, QueryBuilder, Row, postgres::PgRow, types::Json,
};
use uuid::Uuid;

use crate::{
    convert::{RowExt, enum_text, to_ulids, to_uuids},
    m::{IntegrationId, IntegrationType, Server, ServerUser, UserPrivilege},
    page::Page,
};

const SELECT: &str = "SELECT t.*, coalesce((
    SELECT jsonb_agg(jsonb_build_object('id', s.user_id, 'privilege', s.privilege, 'extras', to_jsonb(s.extras)) ORDER BY s.position)
    FROM server_members s WHERE s.server_id = t.id
), '[]') AS members FROM servers t WHERE ";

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
            avatar: row
                .try_get::<Option<Json<_>>, _>("avatar")?
                .map(|Json(avatar)| avatar),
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
            query
                .push(" AND t.integrations @> ")
                .push_bind(Json([integration.clone()]));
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

/// Find servers by a part of their name, their own ID, or the one of their Discord server
pub async fn search(db: impl PgExecutor<'_>, query: &str, limit: i64) -> sqlx::Result<Vec<Server>> {
    if query.is_empty() {
        return Ok(vec![]);
    }
    let guild = IntegrationId::new(query.to_string(), IntegrationType::DiscordGuild);
    QueryBuilder::new(SELECT)
        // It escapes wildcards, and there is nothing in it that is only for projects
        .push("(t.name ILIKE project_search_pattern(")
        .push_bind(query)
        .push(") OR t.id = ")
        .push_bind(Ulid::from_string(query).ok().map(ulid_to_uuid))
        .push(" OR t.integrations @> ")
        .push_bind(Json([guild]))
        .push(") ORDER BY lower(t.name), t.id LIMIT ")
        .push_bind(limit)
        .build_query_as()
        .fetch_all(db)
        .await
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
    // The same form as in `ServerFilter`, so that it uses the index
    sqlx::query_scalar(
        "SELECT g.id FROM unnest($1::text[]) AS g (id) WHERE EXISTS (
            SELECT 1 FROM servers t WHERE t.integrations
                @> jsonb_build_array(jsonb_build_object('id', g.id, 'kind', 'DISCORD_GUILD'))
        )",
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
pub async fn save(db: &mut PgConnection, server: &mut Server) -> sqlx::Result<()> {
    server.updated = jiff::Timestamp::now();
    let id = ulid_to_uuid(server.id);

    sqlx::query(
        "INSERT INTO servers (id, name, avatar, integrations, created, updated)
        VALUES ($1, $2, $3, $4, $5, $6)
        ON CONFLICT (id) DO UPDATE SET
            name = excluded.name,
            avatar = excluded.avatar,
            integrations = excluded.integrations,
            updated = excluded.updated",
    )
    .bind(id)
    .bind(&server.name)
    .bind(server.avatar.as_ref().map(Json))
    .bind(Json(&server.integrations))
    .bind(jiff_sqlx::Timestamp::from(server.created))
    .bind(jiff_sqlx::Timestamp::from(server.updated))
    .execute(&mut *db)
    .await?;

    sqlx::query("DELETE FROM server_members WHERE server_id = $1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    for (position, member) in server.owners.iter().enumerate() {
        sqlx::query(
            "INSERT INTO server_members (server_id, user_id, privilege, extras, position)
            VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(id)
        .bind(ulid_to_uuid(member.id))
        .bind(enum_text(&member.privilege)?)
        .bind(to_uuids(&member.extras))
        .bind(position as i32)
        .execute(&mut *db)
        .await?;
    }

    Ok(())
}

/// Delete servers, together with everything that belongs to them
pub async fn delete(db: &mut PgConnection, ids: &[Ulid]) -> sqlx::Result<u64> {
    let result = sqlx::query("DELETE FROM servers WHERE id = ANY($1)")
        .bind(to_uuids(ids))
        .execute(&mut *db)
        .await?;
    crate::collabs::delete_lonely_syncs(db).await?;
    Ok(result.rows_affected())
}

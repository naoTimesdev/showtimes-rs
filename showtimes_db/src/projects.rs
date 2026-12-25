//! Queries for projects, with their roles and episodes

use serde::{Deserialize, Serialize};
use showtimes_shared::{ulid::Ulid, ulid_to_uuid, uuid_to_ulid};
use sqlx::{
    FromRow, PgConnection, PgExecutor, Postgres, QueryBuilder, Row, postgres::PgRow, types::Json,
};
use uuid::Uuid;

use crate::{
    convert::{RowExt, enum_text, to_uuids},
    m::{Project, ProjectStatus, Role, RoleAssignee},
    page::Page,
};

const SELECT: &str = "SELECT t.*, coalesce((
    SELECT jsonb_agg(to_jsonb(r) - 'project_id' ORDER BY r.position, r.key)
    FROM project_roles r WHERE r.project_id = t.id
), '[]') AS roles, coalesce((
    SELECT jsonb_agg(to_jsonb(e) - 'project_id' ORDER BY e.number)
    FROM project_episodes e WHERE e.project_id = t.id
), '[]') AS progress FROM projects t WHERE ";

/// A role and who does it, the model keeps those in two lists
#[derive(Serialize, Deserialize)]
struct RoleRow {
    key: String,
    name: String,
    position: i32,
    assignee_id: Option<Uuid>,
}

impl FromRow<'_, PgRow> for Project {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        let role_rows: Vec<RoleRow> = row.json("roles")?;
        let invalid_role = |err: crate::errors::Error| sqlx::Error::ColumnDecode {
            index: "roles".to_string(),
            source: err.into(),
        };

        let mut roles = Vec::with_capacity(role_rows.len());
        let mut assignees = Vec::with_capacity(role_rows.len());
        for role in role_rows {
            assignees.push(
                RoleAssignee::new(role.key.clone(), role.assignee_id.map(uuid_to_ulid))
                    .map_err(invalid_role)?,
            );
            roles.push(
                Role::new(role.key, role.name)
                    .map_err(invalid_role)?
                    .with_order(role.position),
            );
        }

        Ok(Project {
            id: row.ulid("id")?,
            title: row.try_get("title")?,
            poster: row.json("poster")?,
            roles,
            assignees,
            progress: row.json("progress")?,
            aliases: row.try_get("aliases")?,
            integrations: row.json("integrations")?,
            creator: row.ulid("server_id")?,
            status: row.enumeration("status")?,
            kind: row.enumeration("kind")?,
            created: row.timestamp("created")?,
            updated: row.timestamp("updated")?,
        })
    }
}

/// Which projects to list, conditions are combined and empty means everything
#[derive(Debug, Clone, Default)]
pub struct ProjectFilter {
    pub ids: Option<Vec<Ulid>>,
    pub servers: Option<Vec<Ulid>>,
    /// Only projects this user may see: everything in their servers, just the
    /// managed projects where they are a project manager, and where they have a role.
    pub member: Option<Ulid>,
    /// Only projects with this text in the title or in an alias
    pub search: Option<String>,
    pub status: Option<ProjectStatus>,
}

impl ProjectFilter {
    fn push_to(&self, query: &mut QueryBuilder<Postgres>) -> sqlx::Result<()> {
        query.push("true");
        if let Some(ids) = &self.ids {
            query
                .push(" AND t.id = ANY(")
                .push_bind(to_uuids(ids))
                .push(")");
        }
        if let Some(servers) = &self.servers {
            query
                .push(" AND t.server_id = ANY(")
                .push_bind(to_uuids(servers))
                .push(")");
        }
        if let Some(member) = self.member {
            query
                .push(" AND (EXISTS (SELECT 1 FROM server_members s WHERE s.server_id = t.server_id AND (s.privilege <> 'ProjectManager' OR t.id = ANY(s.extras)) AND s.user_id = ")
                .push_bind(ulid_to_uuid(member))
                .push(") OR EXISTS (SELECT 1 FROM project_roles r WHERE r.project_id = t.id AND r.assignee_id = ")
                .push_bind(ulid_to_uuid(member))
                .push("))");
        }
        if let Some(search) = &self.search {
            query
                .push(" AND t.search_text ILIKE project_search_pattern(")
                .push_bind(search)
                .push(")");
        }
        if let Some(status) = &self.status {
            query.push(" AND t.status = ").push_bind(enum_text(status)?);
        }
        Ok(())
    }
}

/// Find the project of a server for the same series, by its ID on Anilist, TMDB or VNDB
pub async fn find_same(
    db: impl PgExecutor<'_>,
    server: Ulid,
    project: &Project,
) -> sqlx::Result<Option<Ulid>> {
    let mut providers = project.integrations.clone();
    providers.retain(|integration| integration.kind().is_provider());
    sqlx::query_scalar(
        "SELECT t.id FROM projects t
        WHERE t.server_id = $1 AND EXISTS (
            SELECT 1 FROM jsonb_array_elements($2) AS i (item)
            WHERE t.integrations @> jsonb_build_array(i.item)
        )
        ORDER BY t.id DESC LIMIT 1",
    )
    .bind(ulid_to_uuid(server))
    .bind(Json(providers))
    .fetch_optional(db)
    .await
    .map(|id| id.map(uuid_to_ulid))
}

/// List projects, one page at a time
pub async fn list(
    db: impl PgExecutor<'_>,
    filter: &ProjectFilter,
    page: &Page,
) -> sqlx::Result<Vec<Project>> {
    let mut query = QueryBuilder::new(SELECT);
    filter.push_to(&mut query)?;
    page.push_to(&mut query, "projects", "title");
    page.check(query.build_query_as().fetch_all(db).await?)
}

/// Count the projects matching a filter
pub async fn count(db: impl PgExecutor<'_>, filter: &ProjectFilter) -> sqlx::Result<u64> {
    let mut query = QueryBuilder::new("SELECT count(*) FROM projects t WHERE ");
    filter.push_to(&mut query)?;
    let count: i64 = query.build_query_scalar().fetch_one(db).await?;
    Ok(count as u64)
}

pub async fn find_by_ids(db: impl PgExecutor<'_>, ids: &[Ulid]) -> sqlx::Result<Vec<Project>> {
    QueryBuilder::new(SELECT)
        .push("t.id = ANY(")
        .push_bind(to_uuids(ids))
        .push(")")
        .build_query_as()
        .fetch_all(db)
        .await
}

pub async fn find_by_servers(
    db: impl PgExecutor<'_>,
    servers: &[Ulid],
) -> sqlx::Result<Vec<Project>> {
    QueryBuilder::new(SELECT)
        .push("t.server_id = ANY(")
        .push_bind(to_uuids(servers))
        .push(") ORDER BY t.id")
        .build_query_as()
        .fetch_all(db)
        .await
}

/// Load projects to change them, nobody else can change them until the transaction ends
pub async fn find_for_update(db: &mut PgConnection, ids: &[Ulid]) -> sqlx::Result<Vec<Project>> {
    sqlx::query("SELECT id FROM projects WHERE id = ANY($1) ORDER BY id FOR UPDATE")
        .bind(to_uuids(ids))
        .execute(&mut *db)
        .await?;
    // A second query, because the first one would still see the roles and
    // episodes from before it waited for the lock.
    find_by_ids(db, ids).await
}

/// Insert or update a project, only the roles and episodes that changed are written
pub async fn save(db: &mut PgConnection, project: &mut Project) -> sqlx::Result<()> {
    project.updated = jiff::Timestamp::now();
    let id = ulid_to_uuid(project.id);

    sqlx::query(
        "INSERT INTO projects (
            id, server_id, title, kind, status, poster, aliases, integrations, created, updated
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
        ON CONFLICT (id) DO UPDATE SET
            title = excluded.title,
            kind = excluded.kind,
            status = excluded.status,
            poster = excluded.poster,
            aliases = excluded.aliases,
            integrations = excluded.integrations,
            updated = excluded.updated",
    )
    .bind(id)
    .bind(ulid_to_uuid(project.creator))
    .bind(&project.title)
    .bind(enum_text(&project.kind)?)
    .bind(enum_text(&project.status)?)
    .bind(Json(&project.poster))
    .bind(&project.aliases)
    .bind(Json(&project.integrations))
    .bind(jiff_sqlx::Timestamp::from(project.created))
    .bind(jiff_sqlx::Timestamp::from(project.updated))
    .execute(&mut *db)
    .await?;

    let roles: Vec<RoleRow> = project
        .roles
        .iter()
        .map(|role| RoleRow {
            key: role.key().to_string(),
            name: role.name().to_string(),
            position: role.order(),
            assignee_id: project
                .assignees
                .iter()
                .find(|assignee| assignee.key() == role.key())
                .and_then(|assignee| assignee.actor())
                .map(ulid_to_uuid),
        })
        .collect();
    sqlx::query(
        "DELETE FROM project_roles WHERE project_id = $1
        AND key NOT IN (SELECT r.key FROM jsonb_to_recordset($2) AS r (key text))",
    )
    .bind(id)
    .bind(Json(&roles))
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO project_roles AS old (project_id, key, name, position, assignee_id)
        SELECT $1, r.key, r.name, r.position, r.assignee_id
        FROM jsonb_to_recordset($2) AS r (key text, name text, position integer, assignee_id uuid)
        ON CONFLICT (project_id, key) DO UPDATE SET
            name = excluded.name,
            position = excluded.position,
            assignee_id = excluded.assignee_id
        WHERE old IS DISTINCT FROM excluded",
    )
    .bind(id)
    .bind(Json(&roles))
    .execute(&mut *db)
    .await?;

    sqlx::query(
        "DELETE FROM project_episodes WHERE project_id = $1
        AND number NOT IN (SELECT e.number FROM jsonb_to_recordset($2) AS e (number bigint))",
    )
    .bind(id)
    .bind(Json(&project.progress))
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO project_episodes AS old
            (project_id, number, finished, aired, delay_reason, statuses, title, release_url)
        SELECT $1, e.number, e.finished, e.aired, e.delay_reason, e.statuses, e.title,
            e.release_url
        FROM jsonb_to_recordset($2) AS e
            (
                number bigint, finished boolean, aired timestamptz, delay_reason text,
                statuses jsonb, title text, release_url text
            )
        ON CONFLICT (project_id, number) DO UPDATE SET
            finished = excluded.finished,
            aired = excluded.aired,
            delay_reason = excluded.delay_reason,
            statuses = excluded.statuses,
            title = excluded.title,
            release_url = excluded.release_url
        WHERE old IS DISTINCT FROM excluded",
    )
    .bind(id)
    .bind(Json(&project.progress))
    .execute(db)
    .await?;

    Ok(())
}

/// Delete projects, together with everything that belongs to them
pub async fn delete(db: &mut PgConnection, ids: &[Ulid]) -> sqlx::Result<u64> {
    let ids = to_uuids(ids);
    let result = sqlx::query("DELETE FROM projects WHERE id = ANY($1)")
        .bind(&ids)
        .execute(&mut *db)
        .await?;
    // Project managers keep a list of their projects
    sqlx::query(
        "UPDATE server_members SET extras = ARRAY(
            SELECT extra FROM unnest(extras) WITH ORDINALITY AS e (extra, position)
            WHERE extra <> ALL($1) ORDER BY position
        ) WHERE extras && $1",
    )
    .bind(&ids)
    .execute(&mut *db)
    .await?;
    crate::collabs::delete_lonely_syncs(db).await?;
    Ok(result.rows_affected())
}

/// The numbers of some projects
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromRow)]
pub struct ProjectStats {
    pub total: i64,
    /// With every episode released
    pub finished: i64,
    /// Active, and not finished
    pub ongoing: i64,
    pub released_episodes: i64,
    /// Episodes of active projects that aired, but are not released
    pub waiting_episodes: i64,
}

pub async fn stats(db: impl PgExecutor<'_>, filter: &ProjectFilter) -> sqlx::Result<ProjectStats> {
    let mut query = QueryBuilder::new(
        "SELECT count(*) AS total,
            count(*) FILTER (WHERE e.open = 0) AS finished,
            count(*) FILTER (WHERE e.open > 0 AND t.status = 'ACTIVE') AS ongoing,
            coalesce(sum(e.released), 0)::bigint AS released_episodes,
            coalesce(sum(e.waiting) FILTER (WHERE t.status = 'ACTIVE'), 0)::bigint AS waiting_episodes
        FROM projects t CROSS JOIN LATERAL (
            SELECT count(*) FILTER (WHERE finished) AS released,
                count(*) FILTER (WHERE NOT finished) AS open,
                count(*) FILTER (WHERE NOT finished AND aired <= now()) AS waiting
            FROM project_episodes WHERE project_id = t.id
        ) e WHERE ",
    );
    filter.push_to(&mut query)?;
    query.build_query_as().fetch_one(db).await
}

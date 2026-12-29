//! Queries for projects, with their roles, integrations, and progress items

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use showtimes_shared::{ulid::Ulid, ulid_to_uuid, uuid_to_ulid};
use sqlx::{
    FromRow, PgConnection, PgExecutor, Postgres, QueryBuilder, Row, postgres::PgRow, types::Json,
};
use uuid::Uuid;

use crate::{
    convert::{RowExt, enum_text, required_image, to_uuids},
    integrations::{IntegrationOwner, replace_for_owner},
    m::{
        ImageMetadata, IntegrationId, Poster, Project, ProjectProgress, ProjectStatus, Role,
        RoleAssignee, RoleStatus,
    },
    page::{Page, SortBy},
};

const SELECT: &str = "SELECT t.*, coalesce((
    SELECT jsonb_agg(jsonb_build_object(
        'key', r.key,
        'name', r.name,
        'position', r.position,
        'assignee_id', r.assignee_id,
        'translations', coalesce((
            SELECT jsonb_object_agg(rt.locale, rt.name)
            FROM project_role_translations rt
            WHERE rt.project_id = r.project_id AND rt.role_key = r.key
        ), '{}')
    ) ORDER BY r.position, r.key)
    FROM project_roles r WHERE r.project_id = t.id
), '[]') AS roles, coalesce((
    SELECT jsonb_agg(jsonb_build_object('id', i.external_id, 'kind', i.kind) ORDER BY i.kind, i.external_id)
    FROM project_integrations pi JOIN integrations i ON i.id = pi.integration_id WHERE pi.project_id = t.id
), '[]') AS integrations, coalesce((
    SELECT jsonb_agg(jsonb_build_object(
        'number', p.number,
        'finished', p.finished,
        'scheduled_at', p.scheduled_at,
        'scheduled_manually', p.scheduled_manually,
        'delay_reason', p.delay_reason,
        'title', p.title,
        'release_url', p.release_url,
        'statuses', coalesce((
            SELECT jsonb_agg(jsonb_build_object('key', s.role_key, 'finished', s.finished, 'substitute_id', s.substitute_id) ORDER BY r.position, s.role_key)
            FROM project_progress_statuses s
            JOIN project_roles r ON r.project_id = s.project_id AND r.key = s.role_key
            WHERE s.project_id = p.project_id AND s.number = p.number
        ), '[]')
    ) ORDER BY p.number)
    FROM project_progress p WHERE p.project_id = t.id
), '[]') AS progress FROM projects t WHERE ";

/// A role and who does it, the model keeps those in two lists
#[derive(Serialize, Deserialize)]
struct RoleRow {
    key: String,
    name: String,
    position: i32,
    assignee_id: Option<Uuid>,
    #[serde(default)]
    translations: BTreeMap<String, String>,
}

/// One row of `project_role_translations` when writing
#[derive(Serialize)]
struct RoleTranslationRow<'a> {
    role_key: &'a str,
    locale: &'a str,
    name: &'a str,
}

/// One row of `project_progress` when writing
#[derive(Serialize)]
struct ProgressRow<'a> {
    number: u64,
    finished: bool,
    scheduled_at: Option<jiff::Timestamp>,
    scheduled_manually: bool,
    delay_reason: Option<&'a str>,
    title: Option<&'a str>,
    release_url: Option<&'a str>,
}

/// One row of `project_progress_statuses` when writing
#[derive(Serialize)]
struct ProgressStatusRow<'a> {
    number: u64,
    role_key: &'a str,
    finished: bool,
    substitute_id: Option<Uuid>,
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
                    .with_order(role.position)
                    .with_translations(role.translations),
            );
        }

        let poster_color: Option<i32> = row.try_get("poster_color")?;
        let poster = Poster {
            image: required_image(row, "poster")?,
            color: poster_color.map(|c| c as u32),
        };

        #[derive(Deserialize)]
        struct RawStatus {
            key: String,
            finished: bool,
            substitute_id: Option<Uuid>,
        }
        #[derive(Deserialize)]
        struct RawProgress {
            number: u64,
            finished: bool,
            scheduled_at: Option<jiff::Timestamp>,
            scheduled_manually: bool,
            delay_reason: Option<String>,
            title: Option<String>,
            release_url: Option<String>,
            statuses: Vec<RawStatus>,
        }
        let raw_progress: Vec<RawProgress> = row.json("progress")?;
        let invalid_status = |err: crate::errors::Error| sqlx::Error::ColumnDecode {
            index: "progress".to_string(),
            source: err.into(),
        };
        let mut progress = Vec::with_capacity(raw_progress.len());
        for item in raw_progress {
            let statuses = item
                .statuses
                .into_iter()
                .map(|s| {
                    let mut status = RoleStatus::new(s.key, s.finished).map_err(invalid_status)?;
                    status.substitute = s.substitute_id.map(uuid_to_ulid);
                    Ok(status)
                })
                .collect::<sqlx::Result<Vec<_>>>()?;
            progress.push(ProjectProgress {
                number: item.number,
                finished: item.finished,
                scheduled_at: item.scheduled_at,
                scheduled_manually: item.scheduled_manually,
                statuses,
                delay_reason: item.delay_reason,
                title: item.title,
                release_url: item.release_url,
            });
        }

        Ok(Project {
            id: row.ulid("id")?,
            title: row.try_get("title")?,
            poster,
            roles,
            assignees,
            progress,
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

/// What still has to be done for the current item of a project: the first one that is not released
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectTodo {
    /// This user has a role in it that is not done
    By(Ulid),
    /// Every role is done, so it can be released
    Release,
    /// Nothing happens with the current item. It was scheduled more than 3 days ago, nothing in the
    /// project changed for 2 weeks, or there is a role that nobody does.
    Stuck,
}

/// The first item that is not released
const CURRENT_ITEM: &str =
    "(SELECT min(p.number) FROM project_progress p WHERE p.project_id = t.id AND NOT p.finished)";

impl ProjectTodo {
    /// Only if this has to be done for the item with the number, that is an expression
    fn push_to(self, query: &mut QueryBuilder<Postgres>, number: &'static str) {
        if self == Self::Stuck {
            // shortcut: any change of the project counts as progress, look at its events if that hides too much
            query
                .push(
                    "EXISTS (SELECT 1 FROM project_progress c WHERE c.project_id = t.id AND c.number = ",
                )
                .push(number)
                .push(" AND c.number = ")
                .push(CURRENT_ITEM)
                .push(
                    " AND (c.scheduled_at < now() - interval '3 days'
                    OR (t.updated < now() - interval '14 days'
                        AND (c.scheduled_at IS NULL OR c.scheduled_at < now()))
                    OR EXISTS (
                        SELECT 1 FROM project_progress_statuses s
                        JOIN project_roles r ON r.project_id = s.project_id AND r.key = s.role_key
                        WHERE s.project_id = t.id AND s.number = c.number AND NOT s.finished
                        AND coalesce(s.substitute_id, r.assignee_id) IS NULL
                    )))",
                );
            return;
        }
        query.push("(SELECT bool_");
        match self {
            Self::By(user) => query
                .push("or(NOT s.finished AND coalesce(s.substitute_id, r.assignee_id) = ")
                .push_bind(ulid_to_uuid(user))
                .push(")"),
            Self::Release | Self::Stuck => query.push("and(s.finished)"),
        };
        query
            .push(
                " FROM project_progress_statuses s
                JOIN project_roles r ON r.project_id = s.project_id AND r.key = s.role_key
                WHERE s.project_id = t.id AND s.number = ",
            )
            .push(number)
            .push(")");
    }
}

/// Everyone who has a role in the project, or does one in a single item
fn push_staff(query: &mut QueryBuilder<Postgres>, user: Ulid) {
    query
        .push("(EXISTS (SELECT 1 FROM project_roles r WHERE r.project_id = t.id AND r.assignee_id = ")
        .push_bind(ulid_to_uuid(user))
        .push(") OR EXISTS (SELECT 1 FROM project_progress_statuses s WHERE s.project_id = t.id AND s.substitute_id = ")
        .push_bind(ulid_to_uuid(user))
        .push("))");
}

/// Which progress items to list, conditions are combined with AND
#[derive(Debug, Clone, Default)]
pub struct ItemFilter {
    /// This has to be done for the item, and it is not released
    pub todo: Option<ProjectTodo>,
    pub released: Option<bool>,
    /// Scheduled at this time or later
    pub from: Option<jiff::Timestamp>,
    /// Scheduled before this time
    pub until: Option<jiff::Timestamp>,
    /// Also those without a date, although `from` or `until` is set
    pub unscheduled: bool,
}

/// List the numbers of progress items with their project, and count them all.
///
/// Of a paused or archived project only what was released, the rest may never come out.
///
/// The oldest first, and those without a date last.
pub async fn list_items(
    db: impl PgExecutor<'_>,
    projects: &ProjectFilter,
    items: &ItemFilter,
    limit: u32,
) -> sqlx::Result<(Vec<(Ulid, u64)>, u64)> {
    let mut query = QueryBuilder::new(
        "SELECT t.id, i.number, count(*) OVER () FROM project_progress i
        JOIN projects t ON t.id = i.project_id WHERE ",
    );
    projects.push_to(&mut query)?;
    query.push(" AND (t.status = 'active' OR i.finished)");
    if let Some(todo) = items.todo {
        query.push(" AND NOT i.finished AND ");
        todo.push_to(&mut query, "i.number");
    }
    if let Some(released) = items.released {
        query.push(" AND i.finished = ").push_bind(released);
    }
    if items.from.is_some() || items.until.is_some() {
        query.push(" AND ((i.scheduled_at IS NOT NULL");
        for (compare, date) in [(" >= ", items.from), (" < ", items.until)] {
            if let Some(date) = date {
                query
                    .push(" AND i.scheduled_at")
                    .push(compare)
                    .push_bind(jiff_sqlx::Timestamp::from(date));
            }
        }
        query.push(") OR (i.scheduled_at IS NULL AND ");
        query.push_bind(items.unscheduled).push("))");
    }
    query
        .push(" ORDER BY i.scheduled_at NULLS LAST, t.id, i.number LIMIT ")
        .push_bind(i64::from(limit));

    let rows: Vec<(Uuid, i64, i64)> = query.build_query_as().fetch_all(db).await?;
    let total = rows.first().map_or(0, |(_, _, total)| *total as u64);
    let items = rows.iter();
    let items = items.map(|(id, number, _)| (uuid_to_ulid(*id), *number as u64));
    Ok((items.collect(), total))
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
    /// Only projects where this user has a role
    pub staff: Option<Ulid>,
    /// Without archived projects, those cannot change
    pub todo: Option<ProjectTodo>,
    /// Only projects with one of these integrations
    pub integrations: Option<Vec<IntegrationId>>,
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
                .push(" AND (EXISTS (SELECT 1 FROM server_members s WHERE s.server_id = t.server_id AND (s.privilege <> 'project_manager' OR EXISTS (SELECT 1 FROM server_member_projects smp WHERE smp.server_id = s.server_id AND smp.user_id = s.user_id AND smp.project_id = t.id)) AND s.user_id = ")
                .push_bind(ulid_to_uuid(member))
                .push(") OR ");
            push_staff(query, member);
            query.push(")");
        }
        if let Some(search) = &self.search {
            query
                .push(" AND (t.search_text ILIKE project_search_pattern(")
                .push_bind(search)
                .push(") OR (project_search_normalize(")
                .push_bind(search)
                .push(") !~ '[\\\\\\%_]' AND project_search_normalize(")
                .push_bind(search)
                .push(") <% t.search_text))");
        }
        if let Some(status) = &self.status {
            query.push(" AND t.status = ").push_bind(enum_text(status)?);
        }
        if let Some(staff) = self.staff {
            query.push(" AND ");
            push_staff(query, staff);
        }
        if let Some(todo) = self.todo {
            // The parts of a movie are worked on at the same time, everything else in order
            query
                .push(
                    " AND t.status <> 'archived' AND EXISTS (SELECT 1 FROM project_progress i
                    WHERE i.project_id = t.id AND NOT i.finished AND (t.kind = 'movies' OR i.number = ",
                )
                .push(CURRENT_ITEM)
                .push(") AND ");
            todo.push_to(query, "i.number");
            query.push(")");
        }
        if let Some(integrations) = &self.integrations {
            let kinds = integrations.iter().map(|i| enum_text(i.kind()));
            let external_ids = integrations.iter().map(|i| i.id().to_string());
            query
                .push(" AND EXISTS (SELECT 1 FROM project_integrations pi JOIN integrations i ON i.id = pi.integration_id JOIN unnest(")
                .push_bind(kinds.collect::<sqlx::Result<Vec<_>>>()?)
                .push("::text[], ")
                .push_bind(external_ids.collect::<Vec<_>>())
                .push("::text[]) AS wanted (kind, external_id) ON i.kind = wanted.kind AND i.external_id = wanted.external_id WHERE pi.project_id = t.id)");
        }
        Ok(())
    }
}

/// Find the project of a server for the same work, by its ID on Anilist, TMDB or VNDB
pub async fn find_same(
    db: impl PgExecutor<'_>,
    server: Ulid,
    project: &Project,
) -> sqlx::Result<Option<Ulid>> {
    let mut kinds = Vec::new();
    let mut external_ids = Vec::new();
    for integration in &project.integrations {
        if integration.kind().is_provider() {
            kinds.push(enum_text(integration.kind())?);
            external_ids.push(integration.id().to_string());
        }
    }
    if kinds.is_empty() {
        return Ok(None);
    }
    sqlx::query_scalar(
        "SELECT t.id
        FROM projects t
        JOIN project_integrations pi ON pi.project_id = t.id
        JOIN integrations i ON i.id = pi.integration_id
        JOIN unnest($2::text[], $3::text[]) AS wanted (kind, external_id)
            ON i.kind = wanted.kind AND i.external_id = wanted.external_id
        WHERE t.server_id = $1
        ORDER BY t.id DESC LIMIT 1",
    )
    .bind(ulid_to_uuid(server))
    .bind(&kinds)
    .bind(&external_ids)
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
    if let Some(search) = &filter.search
        && page.sort == SortBy::Id
        && !page.descending
    {
        if let Some(cursor) = page.cursor {
            let cursor_uuid = ulid_to_uuid(cursor);
            query
                .push(" AND (word_similarity(project_search_normalize(")
                .push_bind(search)
                .push("), t.search_text) < (SELECT word_similarity(project_search_normalize(")
                .push_bind(search)
                .push("), c.search_text) FROM projects c WHERE c.id = ")
                .push_bind(cursor_uuid)
                .push(") OR (word_similarity(project_search_normalize(")
                .push_bind(search)
                .push("), t.search_text) = (SELECT word_similarity(project_search_normalize(")
                .push_bind(search)
                .push("), c.search_text) FROM projects c WHERE c.id = ")
                .push_bind(cursor_uuid)
                .push(") AND t.id >= ")
                .push_bind(cursor_uuid)
                .push("))");
        }
        query
            .push(" ORDER BY word_similarity(project_search_normalize(")
            .push_bind(search)
            .push("), t.search_text) DESC, t.id ASC");
        if let Some(limit) = page.limit {
            query.push(" LIMIT ").push_bind(i64::from(limit));
        }
    } else {
        page.push_to(&mut query, "projects", "title");
    }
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
    // progress from before it waited for the lock.
    find_by_ids(db, ids).await
}

/// Replace the poster if it is still `old`, returns if it was. This does not count as an update.
pub async fn set_poster(
    db: impl PgExecutor<'_>,
    id: Ulid,
    old: &ImageMetadata,
    new: &Poster,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        "UPDATE projects SET poster_kind = $4, poster_key = $5, poster_filename = $6,
            poster_format = $7, poster_parent = $8, poster_color = $9
        WHERE id = $1 AND poster_key = $2 AND poster_filename = $3",
    )
    .bind(ulid_to_uuid(id))
    .bind(&old.key)
    .bind(&old.filename)
    .bind(&new.image.kind)
    .bind(&new.image.key)
    .bind(&new.image.filename)
    .bind(&new.image.format)
    .bind(new.image.parent.as_deref())
    .bind(new.color.map(|color| color as i32))
    .execute(db)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Insert or update a project, only the roles, progress items, and statuses that changed are written
pub async fn save(db: &mut PgConnection, project: &mut Project) -> sqlx::Result<()> {
    project.updated = jiff::Timestamp::now();
    let id = ulid_to_uuid(project.id);
    let poster = &project.poster;
    let poster_color = poster.color.map(|c| c as i32);

    sqlx::query(
        "INSERT INTO projects (
            id, server_id, title, kind, status,
            poster_kind, poster_key, poster_filename, poster_format, poster_parent, poster_color,
            aliases, created, updated
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
        ON CONFLICT (id) DO UPDATE SET
            title = excluded.title,
            kind = excluded.kind,
            status = excluded.status,
            poster_kind = excluded.poster_kind,
            poster_key = excluded.poster_key,
            poster_filename = excluded.poster_filename,
            poster_format = excluded.poster_format,
            poster_parent = excluded.poster_parent,
            poster_color = excluded.poster_color,
            aliases = excluded.aliases,
            updated = excluded.updated",
    )
    .bind(id)
    .bind(ulid_to_uuid(project.creator))
    .bind(&project.title)
    .bind(enum_text(&project.kind)?)
    .bind(enum_text(&project.status)?)
    .bind(&poster.image.kind)
    .bind(&poster.image.key)
    .bind(&poster.image.filename)
    .bind(&poster.image.format)
    .bind(poster.image.parent.as_deref())
    .bind(poster_color)
    .bind(&project.aliases)
    .bind(jiff_sqlx::Timestamp::from(project.created))
    .bind(jiff_sqlx::Timestamp::from(project.updated))
    .execute(&mut *db)
    .await?;

    replace_for_owner(db, IntegrationOwner::Project, id, &project.integrations).await?;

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
            translations: role.translations().clone(),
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

    let translation_rows: Vec<RoleTranslationRow<'_>> = project
        .roles
        .iter()
        .flat_map(|role| {
            role.translations()
                .iter()
                .map(move |(locale, name)| RoleTranslationRow {
                    role_key: role.key(),
                    locale,
                    name,
                })
        })
        .collect();
    sqlx::query(
        "DELETE FROM project_role_translations old WHERE old.project_id = $1
        AND NOT EXISTS (
            SELECT 1 FROM jsonb_to_recordset($2) AS t (role_key text, locale text)
            WHERE t.role_key = old.role_key AND t.locale = old.locale
        )",
    )
    .bind(id)
    .bind(Json(&translation_rows))
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO project_role_translations AS old (project_id, role_key, locale, name)
        SELECT $1, t.role_key, t.locale, t.name
        FROM jsonb_to_recordset($2) AS t (role_key text, locale text, name text)
        ON CONFLICT (project_id, role_key, locale) DO UPDATE SET
            name = excluded.name
        WHERE old IS DISTINCT FROM excluded",
    )
    .bind(id)
    .bind(Json(&translation_rows))
    .execute(&mut *db)
    .await?;

    let progress_rows: Vec<ProgressRow<'_>> = project
        .progress
        .iter()
        .map(|item| ProgressRow {
            number: item.number,
            finished: item.finished,
            scheduled_at: item.scheduled_at,
            scheduled_manually: item.scheduled_manually,
            delay_reason: item.delay_reason.as_deref(),
            title: item.title.as_deref(),
            release_url: item.release_url.as_deref(),
        })
        .collect();
    sqlx::query(
        "DELETE FROM project_progress WHERE project_id = $1
        AND number NOT IN (SELECT p.number FROM jsonb_to_recordset($2) AS p (number bigint))",
    )
    .bind(id)
    .bind(Json(&progress_rows))
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO project_progress AS old
            (
                project_id, number, finished, scheduled_at, delay_reason, title, release_url,
                scheduled_manually
            )
        SELECT $1, p.number, p.finished, p.scheduled_at, p.delay_reason, p.title, p.release_url,
            p.scheduled_manually
        FROM jsonb_to_recordset($2) AS p
            (
                number bigint, finished boolean, scheduled_at timestamptz,
                delay_reason text, title text, release_url text, scheduled_manually boolean
            )
        ON CONFLICT (project_id, number) DO UPDATE SET
            finished = excluded.finished,
            scheduled_at = excluded.scheduled_at,
            delay_reason = excluded.delay_reason,
            title = excluded.title,
            release_url = excluded.release_url,
            scheduled_manually = excluded.scheduled_manually
        WHERE old IS DISTINCT FROM excluded",
    )
    .bind(id)
    .bind(Json(&progress_rows))
    .execute(&mut *db)
    .await?;

    let status_rows: Vec<ProgressStatusRow<'_>> = project
        .progress
        .iter()
        .flat_map(|item| {
            item.statuses.iter().map(move |status| ProgressStatusRow {
                number: item.number,
                role_key: status.key(),
                finished: status.finished(),
                substitute_id: status.substitute.map(ulid_to_uuid),
            })
        })
        .collect();
    sqlx::query(
        "DELETE FROM project_progress_statuses old WHERE old.project_id = $1
        AND NOT EXISTS (
            SELECT 1 FROM jsonb_to_recordset($2) AS s (number bigint, role_key text)
            WHERE s.number = old.number AND s.role_key = old.role_key
        )",
    )
    .bind(id)
    .bind(Json(&status_rows))
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO project_progress_statuses AS old
            (project_id, number, role_key, finished, substitute_id)
        SELECT $1, s.number, s.role_key, s.finished, s.substitute_id
        FROM jsonb_to_recordset($2) AS s
            (number bigint, role_key text, finished boolean, substitute_id uuid)
        ON CONFLICT (project_id, number, role_key) DO UPDATE SET
            finished = excluded.finished,
            substitute_id = excluded.substitute_id
        WHERE old IS DISTINCT FROM excluded",
    )
    .bind(id)
    .bind(Json(&status_rows))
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
    crate::collabs::delete_lonely_syncs(&mut *db).await?;
    crate::integrations::delete_lonely(db).await?;
    Ok(result.rows_affected())
}

/// The numbers of some projects
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromRow)]
pub struct ProjectStats {
    pub total: i64,
    /// With every progress item released
    pub finished: i64,
    /// Active, and not finished
    pub ongoing: i64,
    pub released_items: i64,
    /// Progress items of active projects whose scheduled date has passed, but are not released
    pub waiting_items: i64,
}

pub async fn stats(db: impl PgExecutor<'_>, filter: &ProjectFilter) -> sqlx::Result<ProjectStats> {
    let mut query = QueryBuilder::new(
        "SELECT count(*) AS total,
            count(*) FILTER (WHERE p.open = 0) AS finished,
            count(*) FILTER (WHERE p.open > 0 AND t.status = 'active') AS ongoing,
            coalesce(sum(p.released), 0)::bigint AS released_items,
            coalesce(sum(p.waiting) FILTER (WHERE t.status = 'active'), 0)::bigint AS waiting_items
        FROM projects t CROSS JOIN LATERAL (
            SELECT count(*) FILTER (WHERE finished) AS released,
                count(*) FILTER (WHERE NOT finished) AS open,
                count(*) FILTER (WHERE NOT finished AND scheduled_at <= now()) AS waiting
            FROM project_progress WHERE project_id = t.id
        ) p WHERE ",
    );
    filter.push_to(&mut query)?;
    query.build_query_as().fetch_one(db).await
}

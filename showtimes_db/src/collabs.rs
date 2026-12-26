//! Queries for collaborations: projects that are kept in sync, and the invites for those

use showtimes_shared::{ulid::Ulid, ulid_to_uuid, uuid_to_ulid};
use sqlx::{FromRow, PgConnection, PgExecutor, QueryBuilder, Row, postgres::PgRow};
use uuid::Uuid;

use crate::{
    convert::{RowExt, to_uuids},
    m::{
        ServerCollaborationInvite, ServerCollaborationInviteSource,
        ServerCollaborationInviteTarget, ServerCollaborationSync, ServerCollaborationSyncTarget,
    },
};

const SELECT_SYNC: &str = "SELECT t.*, coalesce((
    SELECT jsonb_agg(jsonb_build_array(p.server_id, p.id) ORDER BY p.id)
    FROM collab_sync_projects c JOIN projects p ON p.id = c.project_id WHERE c.sync_id = t.id
), '[]') AS projects FROM collab_syncs t WHERE ";

const SELECT_INVITE: &str = "SELECT t.*, p.server_id AS source_server_id
    FROM collab_invites t JOIN projects p ON p.id = t.source_project_id WHERE ";

impl FromRow<'_, PgRow> for ServerCollaborationSync {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        let projects: Vec<(Uuid, Uuid)> = row.json("projects")?;

        Ok(ServerCollaborationSync {
            id: row.ulid("id")?,
            projects: projects
                .into_iter()
                .map(|(server, project)| {
                    ServerCollaborationSyncTarget::new(uuid_to_ulid(server), uuid_to_ulid(project))
                })
                .collect(),
            created: row.timestamp("created")?,
            updated: row.timestamp("updated")?,
        })
    }
}

impl FromRow<'_, PgRow> for ServerCollaborationInvite {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(ServerCollaborationInvite {
            id: row.ulid("id")?,
            source: ServerCollaborationInviteSource::new(
                row.ulid("source_server_id")?,
                row.ulid("source_project_id")?,
            ),
            target: ServerCollaborationInviteTarget {
                server: row.ulid("target_server_id")?,
                project: row
                    .try_get::<Option<Uuid>, _>("target_project_id")?
                    .map(uuid_to_ulid),
            },
            created: row.timestamp("created")?,
            updated: row.timestamp("updated")?,
        })
    }
}

pub async fn find_syncs_by_ids(
    db: impl PgExecutor<'_>,
    ids: &[Ulid],
) -> sqlx::Result<Vec<ServerCollaborationSync>> {
    QueryBuilder::new(SELECT_SYNC)
        .push("t.id = ANY(")
        .push_bind(to_uuids(ids))
        .push(")")
        .build_query_as()
        .fetch_all(db)
        .await
}

pub async fn find_syncs_by_projects(
    db: impl PgExecutor<'_>,
    projects: &[Ulid],
) -> sqlx::Result<Vec<ServerCollaborationSync>> {
    QueryBuilder::new(SELECT_SYNC)
        .push("t.id IN (SELECT sync_id FROM collab_sync_projects WHERE project_id = ANY(")
        .push_bind(to_uuids(projects))
        .push(")) ORDER BY t.id")
        .build_query_as()
        .fetch_all(db)
        .await
}

pub async fn find_syncs_by_servers(
    db: impl PgExecutor<'_>,
    servers: &[Ulid],
) -> sqlx::Result<Vec<ServerCollaborationSync>> {
    QueryBuilder::new(SELECT_SYNC)
        .push(
            "t.id IN (SELECT c.sync_id FROM collab_sync_projects c
            JOIN projects p ON p.id = c.project_id WHERE p.server_id = ANY(",
        )
        .push_bind(to_uuids(servers))
        .push(")) ORDER BY t.id")
        .build_query_as()
        .fetch_all(db)
        .await
}

/// Insert or update a collaboration together with its list of projects.
///
/// Fails if one of the projects is already part of another collaboration.
pub async fn save_sync(
    db: &mut PgConnection,
    sync: &mut ServerCollaborationSync,
) -> sqlx::Result<()> {
    sync.updated = jiff::Timestamp::now();
    let id = ulid_to_uuid(sync.id);
    let projects: Vec<Uuid> = sync
        .projects
        .iter()
        .map(|target| ulid_to_uuid(target.project))
        .collect();

    sqlx::query(
        "INSERT INTO collab_syncs (id, created, updated) VALUES ($1, $2, $3)
        ON CONFLICT (id) DO UPDATE SET updated = excluded.updated",
    )
    .bind(id)
    .bind(jiff_sqlx::Timestamp::from(sync.created))
    .bind(jiff_sqlx::Timestamp::from(sync.updated))
    .execute(&mut *db)
    .await?;
    sqlx::query("DELETE FROM collab_sync_projects WHERE sync_id = $1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "INSERT INTO collab_sync_projects (sync_id, project_id) SELECT $1, unnest($2::uuid[])",
    )
    .bind(id)
    .bind(projects)
    .execute(db)
    .await?;

    Ok(())
}

pub async fn delete_sync(db: impl PgExecutor<'_>, id: Ulid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM collab_syncs WHERE id = $1")
        .bind(ulid_to_uuid(id))
        .execute(db)
        .await?;
    Ok(())
}

/// Delete collaborations that lost so many projects that there is nothing left to sync
pub(crate) async fn delete_lonely_syncs(db: impl PgExecutor<'_>) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM collab_syncs s
        WHERE (SELECT count(*) FROM collab_sync_projects c WHERE c.sync_id = s.id) < 2",
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn find_invites_by_ids(
    db: impl PgExecutor<'_>,
    ids: &[Ulid],
) -> sqlx::Result<Vec<ServerCollaborationInvite>> {
    QueryBuilder::new(SELECT_INVITE)
        .push("t.id = ANY(")
        .push_bind(to_uuids(ids))
        .push(")")
        .build_query_as()
        .fetch_all(db)
        .await
}

/// Invites from or to any of these projects
pub async fn find_invites_by_projects(
    db: impl PgExecutor<'_>,
    projects: &[Ulid],
) -> sqlx::Result<Vec<ServerCollaborationInvite>> {
    let ids = to_uuids(projects);
    QueryBuilder::new(SELECT_INVITE)
        .push("t.source_project_id = ANY(")
        .push_bind(ids.clone())
        .push(") OR t.target_project_id = ANY(")
        .push_bind(ids)
        .push(") ORDER BY t.id")
        .build_query_as()
        .fetch_all(db)
        .await
}

/// Invites from or to any of these servers
pub async fn find_invites_by_servers(
    db: impl PgExecutor<'_>,
    servers: &[Ulid],
) -> sqlx::Result<Vec<ServerCollaborationInvite>> {
    let ids = to_uuids(servers);
    QueryBuilder::new(SELECT_INVITE)
        .push("p.server_id = ANY(")
        .push_bind(ids.clone())
        .push(") OR t.target_server_id = ANY(")
        .push_bind(ids)
        .push(") ORDER BY t.id")
        .build_query_as()
        .fetch_all(db)
        .await
}

pub async fn insert_invite(
    db: impl PgExecutor<'_>,
    invite: &ServerCollaborationInvite,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO collab_invites
            (id, source_project_id, target_server_id, target_project_id, created, updated)
        VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(ulid_to_uuid(invite.id))
    .bind(ulid_to_uuid(invite.source.project))
    .bind(ulid_to_uuid(invite.target.server))
    .bind(invite.target.project.map(ulid_to_uuid))
    .bind(jiff_sqlx::Timestamp::from(invite.created))
    .bind(jiff_sqlx::Timestamp::from(invite.updated))
    .execute(db)
    .await?;
    Ok(())
}

/// Delete an invite, returns false if someone else already answered it
pub async fn delete_invite(db: impl PgExecutor<'_>, id: Ulid) -> sqlx::Result<bool> {
    sqlx::query("DELETE FROM collab_invites WHERE id = $1")
        .bind(ulid_to_uuid(id))
        .execute(db)
        .await
        .map(|result| result.rows_affected() > 0)
}

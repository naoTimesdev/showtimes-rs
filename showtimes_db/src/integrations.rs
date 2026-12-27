//! Shared helpers for the `integrations` table and its junction tables

use showtimes_shared::ulid_to_uuid;
use sqlx::{PgConnection, PgExecutor};
use uuid::Uuid;

use crate::{convert::enum_text, m::IntegrationId};

/// Which table owns a link to `integrations`
#[derive(Debug, Clone, Copy)]
pub(crate) enum IntegrationOwner {
    Server,
    Project,
    RssFeed,
}

impl IntegrationOwner {
    fn delete_sql(self) -> &'static str {
        match self {
            Self::Server => "DELETE FROM server_integrations WHERE server_id = $1",
            Self::Project => "DELETE FROM project_integrations WHERE project_id = $1",
            Self::RssFeed => "DELETE FROM rss_feed_integrations WHERE feed_id = $1",
        }
    }

    fn insert_sql(self) -> &'static str {
        match self {
            Self::Server => {
                "INSERT INTO server_integrations (server_id, integration_id)
                SELECT $1, unnest($2::uuid[]) ON CONFLICT DO NOTHING"
            }
            Self::Project => {
                "INSERT INTO project_integrations (project_id, integration_id)
                SELECT $1, unnest($2::uuid[]) ON CONFLICT DO NOTHING"
            }
            Self::RssFeed => {
                "INSERT INTO rss_feed_integrations (feed_id, integration_id)
                SELECT $1, unnest($2::uuid[]) ON CONFLICT DO NOTHING"
            }
        }
    }
}

/// Replace all integration links of an owner inside its junction table.
///
/// Existing rows in `integrations` are left untouched so shared `metadata` is preserved.
pub(crate) async fn replace_for_owner(
    db: &mut PgConnection,
    owner: IntegrationOwner,
    owner_id: Uuid,
    integrations: &[IntegrationId],
) -> sqlx::Result<()> {
    sqlx::query(owner.delete_sql())
        .bind(owner_id)
        .execute(&mut *db)
        .await?;

    if integrations.is_empty() {
        return Ok(());
    }

    let now = jiff_sqlx::Timestamp::from(jiff::Timestamp::now());
    let mut kinds = Vec::with_capacity(integrations.len());
    let mut external_ids = Vec::with_capacity(integrations.len());
    let mut new_ids = Vec::with_capacity(integrations.len());
    for integration in integrations {
        kinds.push(enum_text(integration.kind())?);
        external_ids.push(integration.id().to_string());
        new_ids.push(ulid_to_uuid(showtimes_shared::ulid_serializer::default()));
    }

    sqlx::query(
        "INSERT INTO integrations (id, kind, external_id, created, updated)
        SELECT id, kind, external_id, $4, $4
        FROM unnest($1::uuid[], $2::text[], $3::text[]) AS t (id, kind, external_id)
        ON CONFLICT (kind, external_id) DO NOTHING",
    )
    .bind(&new_ids)
    .bind(&kinds)
    .bind(&external_ids)
    .bind(now)
    .execute(&mut *db)
    .await?;

    let integration_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT i.id
        FROM integrations i
        JOIN unnest($1::text[], $2::text[]) AS t (kind, external_id)
            ON i.kind = t.kind AND i.external_id = t.external_id",
    )
    .bind(&kinds)
    .bind(&external_ids)
    .fetch_all(&mut *db)
    .await?;

    sqlx::query(owner.insert_sql())
        .bind(owner_id)
        .bind(&integration_ids)
        .execute(&mut *db)
        .await?;

    Ok(())
}

/// Delete integrations that are no longer referenced by any server, project, or RSS feed
pub async fn delete_lonely(db: impl PgExecutor<'_>) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM integrations i
        WHERE NOT EXISTS (SELECT 1 FROM server_integrations s WHERE s.integration_id = i.id)
          AND NOT EXISTS (SELECT 1 FROM project_integrations p WHERE p.integration_id = i.id)
          AND NOT EXISTS (SELECT 1 FROM rss_feed_integrations r WHERE r.integration_id = i.id)",
    )
    .execute(db)
    .await?;
    Ok(())
}

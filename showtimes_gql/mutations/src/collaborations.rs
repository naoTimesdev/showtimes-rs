use async_graphql::{InputObject, dataloader::DataLoader};
use showtimes_db::{
    DatabaseShared, collabs,
    m::{
        Project, ServerCollaborationInvite, ServerCollaborationInviteSource,
        ServerCollaborationInviteTarget, ServerCollaborationSync, ServerCollaborationSyncTarget,
        User, UserPrivilege,
    },
    projects,
};
use showtimes_events::m::{
    CollabAcceptedEvent, CollabCreatedEvent, CollabRejectedEvent, CollabRetractedEvent, EventKind,
    ProjectCreatedEvent,
};
use showtimes_gql_common::{
    DbErrorExt, GQLErrorCode, OkResponse, UlidGQL,
    data_loader::{ProjectDataLoader, ServerDataLoader, ServerInviteLoader, ServerSyncLoader},
    errors::GQLError,
};
use showtimes_gql_models::collaborations::{CollaborationInviteGQL, CollaborationSyncGQL};
use showtimes_shared::ulid::Ulid;

use crate::{begin, events_by, push_collab_left, server_with_privilege};

/// The input to start a collaboration
#[derive(InputObject)]
#[graphql(name = "CollaborationRequestInputGQL")]
pub struct CollaborationRequestInputGQL {
    /// The original project request
    project: UlidGQL,
    /// The target project request
    ///
    /// If not provided, this is the one for the same series. Without any, accepting
    /// this will duplicate the original project information into the target server
    #[graphql(name = "targetProject")]
    target_project: Option<UlidGQL>,
    /// The target server request
    #[graphql(name = "targetServer")]
    target_server: UlidGQL,
}

fn project_not_found(id: Ulid) -> GQLError {
    GQLError::new("Project not found", GQLErrorCode::ProjectNotFound)
        .extend(|e| e.set("id", id.to_string()))
}

fn invite_not_found(id: Ulid) -> GQLError {
    GQLError::new(
        "Collaboration invite not found",
        GQLErrorCode::ServerInviteNotFound,
    )
    .extend(|e| e.set("id", id.to_string()))
}

fn sync_not_found(id: Ulid) -> GQLError {
    GQLError::new(
        "Collaboration sync not found",
        GQLErrorCode::ServerSyncNotFound,
    )
    .extend(|e| e.set("id", id.to_string()))
}

pub async fn mutate_collaborations_initiate(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    input: CollaborationRequestInputGQL,
) -> async_graphql::Result<CollaborationInviteGQL> {
    let loader = ctx.data_unchecked::<DataLoader<ProjectDataLoader>>();
    let project = loader
        .load_one(*input.project)
        .await?
        .ok_or_else(|| project_not_found(*input.project))?;

    server_with_privilege(ctx, user, project.creator, UserPrivilege::Manager).await?;

    let target = match input.target_project {
        Some(target) => {
            let target_project = loader
                .load_one(*target)
                .await?
                .ok_or_else(|| project_not_found(*target))?;
            if target_project.creator != *input.target_server {
                return GQLError::new(
                    "Target project has invalid owner",
                    GQLErrorCode::ProjectInvalidOwner,
                )
                .extend(|e| {
                    e.set("id", target.to_string());
                    e.set("server", input.target_server.to_string());
                })
                .into();
            }
            ServerCollaborationInviteTarget::new_with_project(*input.target_server, *target)
        }
        None => {
            let servers = ctx.data_unchecked::<DataLoader<ServerDataLoader>>();
            if servers.load_one(*input.target_server).await?.is_none() {
                return GQLError::new("Target server not found", GQLErrorCode::ServerNotFound)
                    .extend(|e| e.set("id", input.target_server.to_string()))
                    .into();
            }
            let db = ctx.data_unchecked::<DatabaseShared>();
            match projects::find_same(db, *input.target_server, &project)
                .await
                .db_error(GQLErrorCode::ProjectRequestFails)?
            {
                Some(same) => {
                    ServerCollaborationInviteTarget::new_with_project(*input.target_server, same)
                }
                None => ServerCollaborationInviteTarget::new(*input.target_server),
            }
        }
    };

    let mut tx = begin(ctx).await?;
    // Two invites at the same time have to see each other
    projects::find_for_update(&mut tx, &[project.id])
        .await
        .db_error(GQLErrorCode::ProjectRequestFails)?;
    let mut ids = vec![project.id];
    ids.extend(target.project);
    let syncs = collabs::find_syncs_by_projects(&mut *tx, &ids)
        .await
        .db_error(GQLErrorCode::ServerSyncRequestFails)?;
    let mut linked = syncs.iter().flat_map(|sync| &sync.projects);
    if target.server == project.creator
        || linked.any(|p| p.server == target.server || Some(p.project) == target.project)
    {
        return GQLError::new(
            "Target server already works on this in a collaboration",
            GQLErrorCode::ServerSyncAlreadyExists,
        )
        .extend(|e| e.set("id", target.server.to_string()))
        .into();
    }
    let invites = collabs::find_invites_by_projects(&mut *tx, &[project.id])
        .await
        .db_error(GQLErrorCode::ServerInviteRequestFails)?;
    if invites
        .iter()
        .any(|i| i.source.project == project.id && i.target.server == target.server)
    {
        return GQLError::new(
            "Target server is invited already",
            GQLErrorCode::ServerInviteAlreadyExists,
        )
        .extend(|e| e.set("id", target.server.to_string()))
        .into();
    }

    let source = ServerCollaborationInviteSource::new(project.creator, project.id);
    let invite = ServerCollaborationInvite::new(source, target);
    collabs::insert_invite(&mut *tx, &invite)
        .await
        .db_error(GQLErrorCode::ServerInviteCreateError)?;
    let mut events = events_by(ctx, user);
    events.push_in(
        invite.source.server,
        Some(invite.source.project),
        EventKind::CollaborationCreated,
        CollabCreatedEvent::new(&invite, invite.source.server),
    );
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ServerInviteCreateError)?;

    Ok(invite.into())
}

pub async fn mutate_collaborations_accept(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    invite: UlidGQL,
) -> async_graphql::Result<CollaborationSyncGQL> {
    let invite = ctx
        .data_unchecked::<DataLoader<ServerInviteLoader>>()
        .load_one(*invite)
        .await?
        .ok_or_else(|| invite_not_found(*invite))?;

    server_with_privilege(ctx, user, invite.target.server, UserPrivilege::Manager).await?;

    let mut tx = begin(ctx).await?;
    // Only one answer to an invite can win, the other one finds nothing left to delete
    let is_open = collabs::delete_invite(&mut *tx, invite.id)
        .await
        .db_error(GQLErrorCode::ServerInviteDeleteError)?;
    if !is_open {
        return Err(invite_not_found(invite.id).into());
    }

    let mut ids = vec![invite.source.project];
    ids.extend(invite.target.project);
    let locked = projects::find_for_update(&mut tx, &ids)
        .await
        .db_error(GQLErrorCode::ProjectRequestFails)?;
    let find = |id: Ulid| {
        let found: Option<&Project> = locked.iter().find(|p| p.id == id);
        found.cloned().ok_or_else(|| project_not_found(id))
    };

    let mut events = events_by(ctx, user);
    let source = find(invite.source.project)?;
    let target = match invite.target.project {
        Some(target) => find(target)?,
        None => {
            let mut copy = source.duplicate(invite.target.server);
            projects::save(&mut tx, &mut copy)
                .await
                .db_error(GQLErrorCode::ProjectCreateError)?;
            events.push_in(
                copy.creator,
                Some(copy.id),
                EventKind::ProjectCreated,
                ProjectCreatedEvent::from(&copy),
            );
            copy
        }
    };

    let mut syncs = collabs::find_syncs_by_projects(&mut *tx, &[source.id, target.id])
        .await
        .db_error(GQLErrorCode::ServerSyncRequestFails)?;
    if syncs
        .iter()
        .any(|sync| sync.projects.iter().any(|p| p.project == target.id))
    {
        return GQLError::new(
            "Target project already is in a collaboration",
            GQLErrorCode::ServerSyncAlreadyExists,
        )
        .extend(|e| e.set("id", target.id.to_string()))
        .into();
    }

    let target = ServerCollaborationSyncTarget::from(target);
    let mut sync = match syncs.pop() {
        Some(mut sync) => {
            sync.projects.push(target);
            sync
        }
        None => ServerCollaborationSync::new(vec![source.into(), target]),
    };
    collabs::save_sync(&mut tx, &mut sync)
        .await
        .db_error(GQLErrorCode::ServerSyncCreateError)?;

    events.push_in(
        target.server,
        Some(target.project),
        EventKind::CollaborationAccepted,
        CollabAcceptedEvent::new(invite.id, &sync, target.server),
    );
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ServerSyncCreateError)?;

    Ok(sync.into())
}

pub async fn mutate_collaborations_cancel(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    invite: UlidGQL,
    is_deny: bool,
) -> async_graphql::Result<OkResponse> {
    let invite = ctx
        .data_unchecked::<DataLoader<ServerInviteLoader>>()
        .load_one(*invite)
        .await?
        .ok_or_else(|| invite_not_found(*invite))?;

    // The target denies, the source retracts
    let server = if is_deny {
        invite.target.server
    } else {
        invite.source.server
    };
    server_with_privilege(ctx, user, server, UserPrivilege::Manager).await?;

    let mut tx = begin(ctx).await?;
    let is_open = collabs::delete_invite(&mut *tx, invite.id)
        .await
        .db_error(GQLErrorCode::ServerInviteDeleteError)?;
    if !is_open {
        return Err(invite_not_found(invite.id).into());
    }

    let mut events = events_by(ctx, user);
    if is_deny {
        events.push_in(
            server,
            invite.target.project,
            EventKind::CollaborationRejected,
            CollabRejectedEvent::new(&invite, server),
        );
    } else {
        events.push_in(
            server,
            Some(invite.source.project),
            EventKind::CollaborationRetracted,
            CollabRetractedEvent::new(&invite, server),
        );
    }
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ServerInviteDeleteError)?;

    Ok(OkResponse::ok(if is_deny {
        "Invite denied"
    } else {
        "Invite retracted"
    }))
}

pub async fn mutate_collaborations_unlink(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    sync_id: UlidGQL,
    project: UlidGQL,
) -> async_graphql::Result<OkResponse> {
    let not_in_sync = || {
        GQLError::new(
            "Project not found in collaboration data",
            GQLErrorCode::ProjectNotFound,
        )
        .extend(|e| {
            e.set("id", project.to_string());
            e.set("collab_id", sync_id.to_string());
        })
    };

    let sync = ctx
        .data_unchecked::<DataLoader<ServerSyncLoader>>()
        .load_one(*sync_id)
        .await?
        .ok_or_else(|| sync_not_found(*sync_id))?;
    let target = sync
        .projects
        .iter()
        .find(|p| p.project == *project)
        .ok_or_else(not_in_sync)?;
    server_with_privilege(ctx, user, target.server, UserPrivilege::Manager).await?;

    let mut tx = begin(ctx).await?;
    // Changes to a collaboration lock its projects, then read it again
    let ids: Vec<Ulid> = sync.projects.iter().map(|p| p.project).collect();
    projects::find_for_update(&mut tx, &ids)
        .await
        .db_error(GQLErrorCode::ProjectRequestFails)?;
    let syncs = collabs::find_syncs_by_ids(&mut *tx, &[*sync_id])
        .await
        .db_error(GQLErrorCode::ServerSyncRequestFails)?;

    let mut events = events_by(ctx, user);
    push_collab_left(&mut events, &syncs, |p| p.project == *project);

    let mut sync = syncs
        .into_iter()
        .next()
        .ok_or_else(|| sync_not_found(*sync_id))?;
    sync.get_and_remove(*project).ok_or_else(not_in_sync)?;
    if sync.length() < 2 {
        collabs::delete_sync(&mut *tx, sync.id).await
    } else {
        collabs::save_sync(&mut tx, &mut sync).await
    }
    .db_error(GQLErrorCode::ServerSyncUpdateError)?;

    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ServerSyncUpdateError)?;

    Ok(OkResponse::ok("Collaboration deleted or unlinked"))
}

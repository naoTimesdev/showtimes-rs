use std::sync::Arc;

use async_graphql::{InputObject, Upload, dataloader::DataLoader};
use showtimes_db::{
    collabs,
    m::{ImageMetadata, Server, ServerPremium, ServerUser, User, UserKind, UserPrivilege},
    premiums, projects, rss, servers,
};
use showtimes_events::m::{
    CollabRetractedEvent, EventKind, ProjectDeletedEvent, ServerCreatedEvent, ServerDeletedEvent,
    ServerUpdatedDataEvent, ServerUpdatedEvent,
};
use showtimes_fs::{FsFileKind, FsPool};
use showtimes_gql_common::{
    DateTimeGQL, DbErrorExt, GQLErrorCode, OkResponse, UlidGQL, data_loader::ServerPremiumLoader,
    errors::GQLError,
};
use showtimes_gql_models::servers::{ServerGQL, ServerPremiumGQL};
use showtimes_shared::ulid::Ulid;

use crate::{
    IntegrationActionGQL, IntegrationInputGQL, IntegrationValidator, begin, events_by,
    is_string_set, is_vec_set, push_collab_left, server_with_privilege, store_image,
    update_integrations,
};

/// The server input object for creating a new server
#[derive(InputObject)]
pub struct ServerCreateInputGQL {
    /// The server name
    #[graphql(validator(min_length = 5, max_length = 128))]
    name: String,
    /// The list of integration to add, update, or remove
    #[graphql(validator(
        custom = "IntegrationValidator::with_limit(vec![IntegrationActionGQL::Add])"
    ))]
    integrations: Option<Vec<IntegrationInputGQL>>,
    /// The server avatar
    avatar: Option<Upload>,
}

/// The server input object on what to update
///
/// All fields are optional
#[derive(InputObject)]
pub struct ServerUpdateInputGQL {
    /// The server name
    #[graphql(validator(min_length = 3, max_length = 128))]
    name: Option<String>,
    /// The list of integration to add, update, or remove
    #[graphql(validator(custom = "IntegrationValidator::new()"))]
    integrations: Option<Vec<IntegrationInputGQL>>,
    /// The server avatar
    avatar: Option<Upload>,
}

impl ServerUpdateInputGQL {
    /// Check if any field is set
    fn is_any_set(&self) -> bool {
        is_string_set(&self.name) || is_vec_set(&self.integrations) || self.avatar.is_some()
    }
}

fn server_not_found(id: Ulid) -> GQLError {
    GQLError::new("Server not found", GQLErrorCode::ServerNotFound)
        .extend(|e| e.set("id", id.to_string()))
}

pub async fn mutate_servers_create(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    input: ServerCreateInputGQL,
) -> async_graphql::Result<ServerGQL> {
    if user.kind == UserKind::Owner {
        // Fails, Owner is not a real user that could own a server
        return GQLError::new(
            "This account cannot create a server",
            GQLErrorCode::UserSuperuserMode,
        )
        .extend(|e| e.set("id", user.id.to_string()))
        .into();
    }

    let owner = ServerUser::new(user.id, UserPrivilege::Owner);
    let mut server = Server::new(&input.name, vec![owner]);
    update_integrations(
        &mut server.integrations,
        input.integrations.as_deref().unwrap_or_default(),
    )?;

    server.avatar = Some(match input.avatar {
        Some(upload) => store_image(ctx, upload, server.id, "avatar", None).await?.0,
        None => ImageMetadata::new(
            FsFileKind::Invalids.to_name(),
            "server",
            "default.png",
            "png",
            None::<String>,
        ),
    });

    let mut tx = begin(ctx).await?;
    servers::save(&mut tx, &mut server)
        .await
        .db_error(GQLErrorCode::ServerCreateError)?;
    let mut events = events_by(user);
    events.push(EventKind::ServerCreated, ServerCreatedEvent::from(&server));
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ServerCreateError)?;

    Ok(server.into())
}

pub async fn mutate_servers_update(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
    input: ServerUpdateInputGQL,
) -> async_graphql::Result<ServerGQL> {
    if !input.is_any_set() {
        return GQLError::new("No fields to update", GQLErrorCode::MissingModification).into();
    }

    server_with_privilege(ctx, user, *id, UserPrivilege::Admin).await?;
    let avatar = match input.avatar {
        Some(upload) => Some(store_image(ctx, upload, *id, "avatar", None).await?.0),
        None => None,
    };

    let mut tx = begin(ctx).await?;
    let mut server = servers::find_for_update(&mut tx, &[*id])
        .await
        .db_error(GQLErrorCode::ServerRequestFails)?
        .pop()
        .ok_or_else(|| server_not_found(*id))?;

    let mut before = ServerUpdatedDataEvent::default();
    let mut after = ServerUpdatedDataEvent::default();

    if let Some(name) = &input.name {
        before.set_name(&server.name);
        server.name = name.to_string();
        after.set_name(&server.name);
    }

    let old_integrations = server.integrations.clone();
    if update_integrations(
        &mut server.integrations,
        input.integrations.as_deref().unwrap_or_default(),
    )? {
        before.set_integrations(&old_integrations);
        after.set_integrations(&server.integrations);
    }

    if let Some(avatar) = avatar {
        if let Some(old_avatar) = &server.avatar {
            before.set_avatar(old_avatar);
        }
        after.set_avatar(&avatar);
        server.avatar = Some(avatar);
    }

    servers::save(&mut tx, &mut server)
        .await
        .db_error(GQLErrorCode::ServerUpdateError)?;
    let mut events = events_by(user);
    events.push(
        EventKind::ServerUpdated,
        ServerUpdatedEvent::new(server.id, before, after),
    );
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ServerUpdateError)?;

    Ok(ServerGQL::from(server).with_current_user(user.id))
}

pub async fn mutate_servers_delete(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
) -> async_graphql::Result<OkResponse> {
    server_with_privilege(ctx, user, *id, UserPrivilege::Owner).await?;

    let mut tx = begin(ctx).await?;
    // Nothing can be added to the server from here on
    servers::find_for_update(&mut tx, &[*id])
        .await
        .db_error(GQLErrorCode::ServerRequestFails)?;

    let mut events = events_by(user);
    let syncs = collabs::find_syncs_by_servers(&mut *tx, &[*id])
        .await
        .db_error(GQLErrorCode::ServerSyncRequestFails)?;
    push_collab_left(&mut events, &syncs, |p| p.server == *id);
    let invites = collabs::find_invites_by_servers(&mut *tx, &[*id])
        .await
        .db_error(GQLErrorCode::ServerInviteRequestFails)?;
    for invite in &invites {
        events.push(
            EventKind::CollaborationRetracted,
            CollabRetractedEvent::from(invite),
        );
    }
    let server_projects = projects::find_by_servers(&mut *tx, &[*id])
        .await
        .db_error(GQLErrorCode::ProjectRequestFails)?;
    for project in &server_projects {
        events.push(
            EventKind::ProjectDeleted,
            ProjectDeletedEvent::new(project.id),
        );
    }

    // This takes everything that belongs to the server with it
    let deleted = servers::delete(&mut tx, &[*id])
        .await
        .db_error(GQLErrorCode::ServerDeleteError)?;
    if deleted == 0 {
        return Err(server_not_found(*id).into());
    }
    events.push(EventKind::ServerDeleted, ServerDeletedEvent::new(*id));
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ServerDeleteError)?;

    // The server is gone already, so leftover images are no reason to fail
    let storage = ctx.data_unchecked::<Arc<FsPool>>();
    if let Err(err) = storage
        .directory_delete(*id, None, Some(FsFileKind::Images))
        .await
    {
        tracing::warn!("Failed to delete the images of server {}: {err}", *id);
    }

    Ok(OkResponse::ok("Server deleted"))
}

pub async fn mutate_servers_premium_create(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
    ends_at: DateTimeGQL,
) -> async_graphql::Result<ServerPremiumGQL> {
    let now = jiff::Timestamp::now();
    if now > *ends_at {
        return GQLError::new(
            "Ends at time is in the past",
            GQLErrorCode::ServerPremiumInvalidEndTime,
        )
        .extend(|e| {
            e.set("id", id.to_string());
            e.set("ends_at", ends_at.to_string());
            e.set("current_time", now.to_string());
        })
        .into();
    }

    let mut tx = begin(ctx).await?;
    if servers::find_for_update(&mut tx, &[*id])
        .await
        .db_error(GQLErrorCode::ServerRequestFails)?
        .is_empty()
    {
        return Err(server_not_found(*id).into());
    }

    let active = premiums::find_by_servers(&mut *tx, &[*id])
        .await
        .db_error(GQLErrorCode::ServerPremiumRequestFails)?
        .into_iter()
        .filter(|p| p.ends_at >= now)
        .max_by_key(|p| p.ends_at);
    let mut premium = match active {
        // The new date is earlier than what they have, so it is time on top of it
        Some(premium) if *ends_at < premium.ends_at => {
            premium.extend_by(ends_at.duration_since(now))
        }
        Some(premium) => premium.extend_at(*ends_at),
        None => ServerPremium::new(*id, *ends_at),
    };

    premiums::save(&mut *tx, &mut premium)
        .await
        .db_error(GQLErrorCode::ServerPremiumCreateError)?;
    tx.commit()
        .await
        .db_error(GQLErrorCode::ServerPremiumCreateError)?;

    Ok(ServerPremiumGQL::from(premium).with_current_user(user.id))
}

pub async fn mutate_servers_premium_delete(
    ctx: &async_graphql::Context<'_>,
    id: UlidGQL,
) -> async_graphql::Result<OkResponse> {
    let premium = ctx
        .data_unchecked::<DataLoader<ServerPremiumLoader>>()
        .load_one(*id)
        .await?
        .ok_or_else(|| {
            GQLError::new(
                "Premium status not found",
                GQLErrorCode::ServerPremiumNotFound,
            )
            .extend(|e| e.set("id", id.to_string()))
        })?;

    let mut tx = begin(ctx).await?;
    servers::find_for_update(&mut tx, &[premium.target])
        .await
        .db_error(GQLErrorCode::ServerRequestFails)?;
    premiums::delete(&mut *tx, premium.id)
        .await
        .db_error(GQLErrorCode::ServerPremiumDeleteError)?;

    // Without premium, only the oldest feeds stay enabled
    let has_premium = premiums::find_by_servers(&mut *tx, &[premium.target])
        .await
        .db_error(GQLErrorCode::ServerPremiumRequestFails)?
        .iter()
        .any(|p| p.ends_at >= jiff::Timestamp::now());
    if !has_premium {
        let config = ctx.data_unchecked::<Arc<showtimes_shared::Config>>();
        let limit = config.rss.standard_limit.unwrap_or(2) as usize;
        let mut feeds = rss::find_by_servers(&mut *tx, &[premium.target])
            .await
            .db_error(GQLErrorCode::RSSFeedRequestFails)?;
        feeds.sort_by_key(|feed| feed.created);
        for feed in feeds.iter_mut().filter(|f| f.enabled).skip(limit) {
            feed.enabled = false;
            rss::save(&mut *tx, feed)
                .await
                .db_error(GQLErrorCode::RSSFeedUpdateError)?;
        }
    }

    tx.commit()
        .await
        .db_error(GQLErrorCode::ServerPremiumDeleteError)?;

    Ok(OkResponse::ok("Server premium deleted"))
}

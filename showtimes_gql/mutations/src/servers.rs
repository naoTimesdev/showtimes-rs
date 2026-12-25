use std::sync::Arc;

use async_graphql::{InputObject, Upload, dataloader::DataLoader};
use showtimes_db::{
    collabs,
    m::{
        ImageMetadata, IntegrationType, Server, ServerPremium, ServerUser, User, UserKind,
        UserPrivilege,
    },
    page::Page,
    premiums, projects, rss,
    servers::{self, ServerFilter},
    sqlx::PgConnection,
    users,
};
use showtimes_events::m::{
    CollabRetractedEvent, EventKind, ProjectDeletedEvent, ServerCreatedEvent, ServerDeletedEvent,
    ServerPremiumChangedEvent, ServerUpdatedDataEvent, ServerUpdatedEvent,
};
use showtimes_fs::{FsFileKind, FsPool};
use showtimes_gql_common::{
    DbErrorExt, GQLErrorCode, IntegrationTypeGQL, OkResponse, UlidGQL,
    data_loader::{ServerPremiumLoader, UserDataLoader},
    errors::GQLError,
};
use showtimes_gql_models::servers::{ServerGQL, ServerPremiumGQL, UserPrivilegeGQL};
use showtimes_session::oauth2::discord::DiscordClient;
use showtimes_shared::ulid::Ulid;

use crate::{
    IntegrationActionGQL, IntegrationInputGQL, IntegrationValidator, begin, events_by,
    is_string_set, is_vec_set, push_collab_left, server_with_privilege, store_image,
    update_integrations, users::user_not_found,
};

/// The server input object for creating a new server
#[derive(InputObject)]
#[graphql(name = "ServerCreateInputGQL")]
pub struct ServerCreateInputGQL {
    /// The server name
    #[graphql(validator(chars_min_length = 2, chars_max_length = 128))]
    name: String,
    /// The list of integration to add, update, or remove
    #[graphql(validator(
        custom = "IntegrationValidator::with_limit(vec![IntegrationActionGQL::Add])"
    ))]
    integrations: Option<Vec<IntegrationInputGQL>>,
    /// The server avatar
    avatar: Option<Upload>,
    /// Who will own the server, only admins can create one for someone else
    owner: Option<UlidGQL>,
}

/// The server input object on what to update
///
/// All fields are optional
#[derive(InputObject)]
#[graphql(name = "ServerUpdateInputGQL")]
pub struct ServerUpdateInputGQL {
    /// The server name
    #[graphql(validator(chars_min_length = 2, chars_max_length = 128))]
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

/// Only the owner of a Discord server may link it, the bot does what that server says there.
///
/// Admins may link any, the bot checks who the owner is by itself.
async fn check_guild_owner(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    integrations: &[IntegrationInputGQL],
) -> async_graphql::Result<()> {
    let mut guilds: Vec<&str> = Vec::new();
    for change in integrations {
        if change.kind == IntegrationTypeGQL::DiscordGuild
            && change.action != IntegrationActionGQL::Remove
        {
            guilds.push(&change.id);
        }
    }
    if user.kind != UserKind::User || guilds.is_empty() {
        return Ok(());
    }

    // shortcut: an expired token is not refreshed, do that if signing in again is too much to ask
    let discord = ctx.data_unchecked::<Arc<DiscordClient>>();
    let token = user.discord_meta.as_ref();
    let token = token.and_then(|meta| meta.access_token.as_deref());
    let owned = match token {
        Some(token) => discord.get_guilds(token).await.ok(),
        None => None,
    };
    let owned = owned.ok_or_else(|| {
        GQLError::new(
            "Sign in with Discord again to link a Discord server",
            GQLErrorCode::UserInsufficientPrivilege,
        )
        .extend(|e| e.set("reason", "discord_login_needed"))
    })?;

    for guild in guilds {
        if !owned.iter().any(|g| g.owner && g.id == guild) {
            return GQLError::new(
                "Only the owner of a Discord server can link it",
                GQLErrorCode::UserInsufficientPrivilege,
            )
            .extend(|e| {
                e.set("id", guild);
                e.set("reason", "not_discord_owner");
            })
            .into();
        }
    }
    Ok(())
}

/// The bot looks up a server by its Discord server, so there can only be one
async fn check_guild_is_free(tx: &mut PgConnection, server: &Server) -> async_graphql::Result<()> {
    let guilds = server.integrations.iter();
    for guild in guilds.filter(|i| *i.kind() == IntegrationType::DiscordGuild) {
        let filter = ServerFilter {
            integration: Some(guild.clone()),
            ..Default::default()
        };
        let found = servers::list(&mut *tx, &filter, &Page::default())
            .await
            .db_error(GQLErrorCode::ServerRequestFails)?;
        if found.iter().any(|other| other.id != server.id) {
            return GQLError::new(
                "This Discord server already has a server",
                GQLErrorCode::ServerAlreadyExists,
            )
            .extend(|e| e.set("id", guild.id()))
            .into();
        }
    }
    Ok(())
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
    let owner = match input.owner {
        Some(owner) if user.kind != UserKind::User => {
            let loader = ctx.data_unchecked::<DataLoader<UserDataLoader>>();
            let found = loader.load_one(*owner).await?;
            found.ok_or_else(|| user_not_found(*owner))?.id
        }
        _ => user.id,
    };
    if owner == user.id && user.kind == UserKind::Owner {
        // Fails, Owner is not a real user that could own a server
        return GQLError::new(
            "This account cannot create a server",
            GQLErrorCode::UserSuperuserMode,
        )
        .extend(|e| e.set("id", user.id.to_string()))
        .into();
    }

    let integrations = input.integrations.as_deref().unwrap_or_default();
    check_guild_owner(ctx, user, integrations).await?;

    let owner = ServerUser::new(owner, UserPrivilege::Owner);
    let mut server = Server::new(&input.name, vec![owner]);
    update_integrations(user, &mut server.integrations, integrations)?;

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
    check_guild_is_free(&mut tx, &server).await?;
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
    let integrations = input.integrations.as_deref().unwrap_or_default();
    check_guild_owner(ctx, user, integrations).await?;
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
    if update_integrations(user, &mut server.integrations, integrations)? {
        check_guild_is_free(&mut tx, &server).await?;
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

/// Change what a member of a server may do, add them, or remove them when `privilege` is `None`
///
/// A member can only change others that are below them, and only to something below them. Leaving is
/// always possible. A server has one owner, who can pass that on and becomes an admin.
pub async fn mutate_servers_member(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
    member: Ulid,
    privilege: Option<UserPrivilegeGQL>,
    managed: Vec<Ulid>,
) -> async_graphql::Result<ServerGQL> {
    let privilege = privilege.map(UserPrivilege::from);
    if !managed.is_empty() && privilege != Some(UserPrivilege::ProjectManager) {
        return GQLError::new(
            "Only project managers have a list of projects, others manage all of them",
            GQLErrorCode::InvalidRequest,
        )
        .into();
    }

    let mut tx = begin(ctx).await?;
    let mut server = servers::find_for_update(&mut tx, &[*id])
        .await
        .db_error(GQLErrorCode::ServerRequestFails)?
        .pop()
        .ok_or_else(|| server_not_found(*id))?;

    let privilege_of = |id: Ulid| {
        server
            .owners
            .iter()
            .find(|o| o.id == id)
            .map(|o| o.privilege)
    };
    let (own, current) = (privilege_of(user.id), privilege_of(member));
    let is_leaving = member == user.id && current.is_some() && privilege.is_none();
    let is_above = own >= Some(UserPrivilege::Admin)
        && current < own
        && (privilege < own || own == Some(UserPrivilege::Owner));
    if user.kind == UserKind::User && !is_leaving && !is_above {
        return GQLError::new(
            "User does not have permission to change this member",
            GQLErrorCode::UserInsufficientPrivilege,
        )
        .extend(|e| {
            e.set("id", id.to_string());
            e.set("member", member.to_string());
        })
        .into();
    }
    if current.is_none() && privilege.is_none() {
        return GQLError::new(
            "User is not a member of this server",
            GQLErrorCode::UserNotFound,
        )
        .extend(|e| e.set("id", member.to_string()))
        .into();
    }
    if privilege.is_some()
        && users::find_by_ids(&mut *tx, &[member])
            .await
            .db_error(GQLErrorCode::UserRequestFails)?
            .is_empty()
    {
        return GQLError::new("User not found", GQLErrorCode::UserNotFound)
            .extend(|e| e.set("id", member.to_string()))
            .into();
    }
    let found = projects::find_by_ids(&mut *tx, &managed)
        .await
        .db_error(GQLErrorCode::ProjectRequestFails)?;
    let is_here = |id: &Ulid| found.iter().any(|p| p.id == *id && p.creator == server.id);
    if let Some(missing) = managed.iter().find(|id| !is_here(id)) {
        return GQLError::new(
            "Project not found in this server",
            GQLErrorCode::ProjectNotFound,
        )
        .extend(|e| e.set("id", missing.to_string()))
        .into();
    }

    let mut before = ServerUpdatedDataEvent::default();
    let mut after = ServerUpdatedDataEvent::default();
    before.set_owners(&server.owners);
    match privilege {
        Some(privilege) => {
            if privilege == UserPrivilege::Owner {
                let owners = server.owners.iter_mut();
                owners
                    .filter(|o| o.privilege == UserPrivilege::Owner)
                    .for_each(|o| o.privilege = UserPrivilege::Admin);
            }
            let mut changed = ServerUser::new(member, privilege);
            changed.extras = managed;
            match server.owners.iter_mut().find(|o| o.id == member) {
                Some(existing) => *existing = changed,
                None => server.add_owner(changed),
            }
        }
        None => server.owners.retain(|o| o.id != member),
    }
    let mut owners = server.owners.iter();
    if !owners.any(|o| o.privilege == UserPrivilege::Owner) {
        return GQLError::new(
            "A server needs an owner, choose another one first",
            GQLErrorCode::InvalidRequest,
        )
        .into();
    }
    after.set_owners(&server.owners);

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
            ProjectDeletedEvent::from(project),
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

pub async fn mutate_servers_premium_add(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
    seconds: i64,
) -> async_graphql::Result<ServerPremiumGQL> {
    let mut tx = begin(ctx).await?;
    if servers::find_for_update(&mut tx, &[*id])
        .await
        .db_error(GQLErrorCode::ServerRequestFails)?
        .is_empty()
    {
        return Err(server_not_found(*id).into());
    }

    let now = jiff::Timestamp::now();
    let mut premium = premiums::find_by_servers(&mut *tx, &[*id])
        .await
        .db_error(GQLErrorCode::ServerPremiumRequestFails)?
        .into_iter()
        .filter(|p| p.ends_at >= now)
        .max_by_key(|p| p.ends_at)
        .unwrap_or_else(|| ServerPremium::new(*id, now))
        .extend_by(jiff::SignedDuration::from_secs(seconds));

    premiums::save(&mut *tx, &mut premium)
        .await
        .db_error(GQLErrorCode::ServerPremiumCreateError)?;
    let mut events = events_by(user);
    events.push(
        EventKind::ServerPremiumChanged,
        ServerPremiumChangedEvent {
            id: *id,
            premium: premium.id,
            added_seconds: Some(seconds),
            ends_at: Some(premium.ends_at),
        },
    );
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ServerPremiumCreateError)?;

    Ok(ServerPremiumGQL::from(premium).with_current_user(user.id))
}

pub async fn mutate_servers_premium_delete(
    ctx: &async_graphql::Context<'_>,
    user: &User,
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

    let mut events = events_by(user);
    events.push(
        EventKind::ServerPremiumChanged,
        ServerPremiumChangedEvent {
            id: premium.target,
            premium: premium.id,
            added_seconds: None,
            ends_at: None,
        },
    );
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ServerPremiumDeleteError)?;

    Ok(OkResponse::ok("Server premium deleted"))
}

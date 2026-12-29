//! Replace pictures that are missing with the ones from Anilist and Discord

use std::sync::Arc;

use async_graphql::{Enum, SimpleObject};
use showtimes_db::{
    DatabaseShared,
    m::{ImageMetadata, IntegrationType, Poster, Project, Server, User},
    page::Page,
    projects::{self, ProjectFilter},
    servers::{self, ServerFilter},
    users::{self, UserFilter},
};
use showtimes_events::m::{
    EventKind, ProjectChange, ProjectChangedEvent, ServerUpdatedDataEvent, ServerUpdatedEvent,
    UserUpdatedDataEvent, UserUpdatedEvent,
};
use showtimes_fs::{FsFileKind, FsPool};
use showtimes_gql_common::{
    DbErrorExt, GQLErrorCode, UlidGQL, errors::GQLError, image::detect_format,
};
use showtimes_metadata::AnilistProvider;
use showtimes_session::oauth2::discord::DiscordClient;
use showtimes_shared::{ulid::Ulid, ulid_serializer};

use crate::{
    begin, events_by,
    projects::{dominant_color, download_cover},
    store_image_content,
};

/// How many entries one request goes through, more could take longer than a proxy waits
const BATCH: usize = 10;

/// Why a missing picture could not be replaced
#[derive(Enum, Debug, Copy, Clone, Eq, PartialEq)]
#[graphql(name = "ImageRefreshReasonGQL", rename_items = "SCREAMING_SNAKE_CASE")]
pub enum ImageRefreshReasonGQL {
    /// It is not linked to Anilist or Discord
    NotLinked,
    /// There is no picture on the other side, or the bot is not in that Discord server
    NotFound,
    /// Getting or storing it failed, this can work later
    Failed,
}

/// A missing picture that could not be replaced
#[derive(SimpleObject)]
#[graphql(name = "ImageRefreshFailureGQL")]
pub struct ImageRefreshFailureGQL {
    /// The ID of the project, server or user
    id: UlidGQL,
    /// The title of the project, or the name of the server or user
    name: String,
    /// Why it was not replaced
    reason: ImageRefreshReasonGQL,
}

/// What happened to a few of the pictures
#[derive(SimpleObject)]
#[graphql(name = "ImageRefreshGQL")]
pub struct ImageRefreshGQL {
    /// How many projects, servers or users were looked at
    checked: usize,
    /// How many of them have a new picture
    updated: usize,
    /// The ones that still have none
    failed: Vec<ImageRefreshFailureGQL>,
    /// Where to continue, `null` after the last one
    #[graphql(name = "nextCursor")]
    next_cursor: Option<UlidGQL>,
}

impl ImageRefreshGQL {
    /// `found` can have one more than a batch, the next one starts with that
    fn start<T>(found: &mut Vec<T>, id: fn(&T) -> Ulid) -> Self {
        let next_cursor = found.get(BATCH).map(|next| id(next).into());
        found.truncate(BATCH);
        Self {
            checked: found.len(),
            updated: 0,
            failed: Vec::new(),
            next_cursor,
        }
    }

    fn fail(&mut self, id: Ulid, name: &str, reason: ImageRefreshReasonGQL) {
        self.failed.push(ImageRefreshFailureGQL {
            id: id.into(),
            name: name.to_string(),
            reason,
        });
    }
}

fn page(cursor: Option<UlidGQL>) -> Page {
    Page {
        cursor: cursor.map(|id| *id),
        limit: Some(BATCH as u32 + 1),
        ..Default::default()
    }
}

/// If this is the default picture, or its file is gone. Not being able to tell is an error.
async fn is_missing(
    ctx: &async_graphql::Context<'_>,
    image: &ImageMetadata,
) -> async_graphql::Result<bool> {
    if image.kind == FsFileKind::Invalids.to_name() {
        return Ok(true);
    }
    let exists = ctx
        .data_unchecked::<Arc<FsPool>>()
        .file_exists(
            &image.key,
            &image.filename,
            image.parent.as_deref(),
            Some(FsFileKind::Images),
        )
        .await
        .map_err(|err| {
            tracing::error!("Failed to look for the image {}: {err}", image.as_url());
            GQLError::new("Failed to read the storage", GQLErrorCode::IOError)
        })?;
    Ok(!exists)
}

async fn store(
    ctx: &async_graphql::Context<'_>,
    content: Vec<u8>,
    id: Ulid,
    name: &str,
    parent: Option<Ulid>,
) -> async_graphql::Result<ImageMetadata> {
    let format = detect_format(&content).ok_or("This is not an image")?;
    store_image_content(ctx, content, id, name, format.as_extension(), parent).await
}

/// Give projects without a cover the one from Anilist
pub async fn mutate_refresh_covers(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    cursor: Option<UlidGQL>,
) -> async_graphql::Result<ImageRefreshGQL> {
    let db = ctx.data_unchecked::<DatabaseShared>();
    let mut found = projects::list(db, &ProjectFilter::default(), &page(cursor))
        .await
        .db_error(GQLErrorCode::ProjectRequestFails)?;
    let mut result = ImageRefreshGQL::start(&mut found, |project| project.id);

    let mut missing = Vec::new();
    for project in found {
        if !is_missing(ctx, &project.poster.image).await? {
            continue;
        }
        let mut links = project.integrations.iter();
        let anilist = links.find(|i| *i.kind() == IntegrationType::ProviderAnilist);
        match anilist.and_then(|i| i.id().parse::<i32>().ok()) {
            Some(id) => missing.push((id, project)),
            None => result.fail(project.id, &project.title, ImageRefreshReasonGQL::NotLinked),
        }
    }
    if missing.is_empty() {
        return Ok(result);
    }

    let ids: Vec<i32> = missing.iter().map(|(id, _)| *id).collect();
    let covers = ctx
        .data_unchecked::<Arc<AnilistProvider>>()
        .get_covers(&ids)
        .await
        .map_err(|err| {
            GQLError::new(err.to_string(), GQLErrorCode::MetadataAnilistRequestError)
                .extend(|e| e.set("source", "anilist"))
        })?;
    for (id, project) in missing {
        let Some(url) = covers.get(&id) else {
            result.fail(project.id, &project.title, ImageRefreshReasonGQL::NotFound);
            continue;
        };
        match replace_cover(ctx, user, &project, url).await {
            Ok(is_updated) => result.updated += usize::from(is_updated),
            Err(err) => {
                tracing::warn!("Failed to replace the cover of {}: {err:?}", project.id);
                result.fail(project.id, &project.title, ImageRefreshReasonGQL::Failed);
            }
        }
    }
    Ok(result)
}

/// Returns `false` if someone changed the cover in the meantime, theirs stays
async fn replace_cover(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    project: &Project,
    url: &str,
) -> async_graphql::Result<bool> {
    let content = download_cover(url).await?;
    let image = store(
        ctx,
        content.clone(),
        project.id,
        "cover",
        Some(project.creator),
    )
    .await?;
    let poster = Poster {
        image,
        color: dominant_color(content).await?.or(project.poster.color),
    };

    let mut tx = begin(ctx).await?;
    let is_updated = projects::set_poster(&mut *tx, project.id, &project.poster.image, &poster)
        .await
        .db_error(GQLErrorCode::ProjectUpdateError)?;
    if !is_updated {
        return Ok(false);
    }
    let mut events = events_by(ctx, user);
    let change = ProjectChange::PosterChanged { poster };
    events.push(
        EventKind::ProjectChanged,
        ProjectChangedEvent::new(project, ulid_serializer::default(), true, change),
    );
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ProjectUpdateError)?;
    Ok(true)
}

fn discord_with_bot<'a>(
    ctx: &async_graphql::Context<'a>,
) -> async_graphql::Result<&'a DiscordClient> {
    let discord = ctx.data_unchecked::<Arc<DiscordClient>>();
    if !discord.has_bot_token() {
        return GQLError::new(
            "This needs the `bot_token` of Discord in the config of the API",
            GQLErrorCode::InvalidRequest,
        )
        .into();
    }
    Ok(discord)
}

/// Give servers without a picture the one of their Discord server
pub async fn mutate_refresh_server_avatars(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    cursor: Option<UlidGQL>,
) -> async_graphql::Result<ImageRefreshGQL> {
    let discord = discord_with_bot(ctx)?;
    let db = ctx.data_unchecked::<DatabaseShared>();
    let mut found = servers::list(db, &ServerFilter::default(), &page(cursor))
        .await
        .db_error(GQLErrorCode::ServerRequestFails)?;
    let mut result = ImageRefreshGQL::start(&mut found, |server| server.id);

    for server in found {
        if let Some(avatar) = &server.avatar
            && !is_missing(ctx, avatar).await?
        {
            continue;
        }
        let mut links = server.integrations.iter();
        let Some(guild) = links.find(|i| *i.kind() == IntegrationType::DiscordGuild) else {
            result.fail(server.id, &server.name, ImageRefreshReasonGQL::NotLinked);
            continue;
        };
        let content = match discord.get_guild_icon(guild.id()).await {
            Ok(Some(content)) => content,
            Ok(None) => {
                result.fail(server.id, &server.name, ImageRefreshReasonGQL::NotFound);
                continue;
            }
            Err(err) => {
                tracing::warn!("Failed to get the Discord icon of {}: {err}", server.id);
                result.fail(server.id, &server.name, ImageRefreshReasonGQL::Failed);
                continue;
            }
        };
        match replace_avatar(ctx, user, &server, content).await {
            Ok(is_updated) => result.updated += usize::from(is_updated),
            Err(err) => {
                tracing::warn!("Failed to replace the picture of {}: {err:?}", server.id);
                result.fail(server.id, &server.name, ImageRefreshReasonGQL::Failed);
            }
        }
    }
    Ok(result)
}

/// Returns `false` if someone changed the picture in the meantime, theirs stays
async fn replace_avatar(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    server: &Server,
    content: Vec<u8>,
) -> async_graphql::Result<bool> {
    let avatar = store(ctx, content, server.id, "avatar", None).await?;

    let mut tx = begin(ctx).await?;
    let is_updated = servers::set_avatar(&mut *tx, server.id, server.avatar.as_ref(), &avatar)
        .await
        .db_error(GQLErrorCode::ServerUpdateError)?;
    if !is_updated {
        return Ok(false);
    }
    let mut before = ServerUpdatedDataEvent::default();
    let mut after = ServerUpdatedDataEvent::default();
    if let Some(old) = &server.avatar {
        before.set_avatar(old);
    }
    after.set_avatar(&avatar);
    let mut events = events_by(ctx, user);
    events.push(
        EventKind::ServerUpdated,
        ServerUpdatedEvent::new(server.id, before, after),
    );
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ServerUpdateError)?;
    Ok(true)
}

/// Give users without a picture the one that they have on Discord
pub async fn mutate_refresh_user_avatars(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    cursor: Option<UlidGQL>,
) -> async_graphql::Result<ImageRefreshGQL> {
    let discord = discord_with_bot(ctx)?;
    let db = ctx.data_unchecked::<DatabaseShared>();
    let mut found = users::list(db, &UserFilter::default(), &page(cursor))
        .await
        .db_error(GQLErrorCode::UserRequestFails)?;
    let mut result = ImageRefreshGQL::start(&mut found, |user| user.id);

    for target in found {
        if let Some(avatar) = &target.avatar
            && !is_missing(ctx, avatar).await?
        {
            continue;
        }
        let Some(linked) = &target.discord_meta else {
            result.fail(
                target.id,
                &target.username,
                ImageRefreshReasonGQL::NotLinked,
            );
            continue;
        };
        // The hash that we have is from the last login, and could be gone
        let content = match discord.get_user_avatar(&linked.id).await {
            Ok(Some(content)) => content,
            Ok(None) => {
                result.fail(target.id, &target.username, ImageRefreshReasonGQL::NotFound);
                continue;
            }
            Err(err) => {
                tracing::warn!("Failed to get the Discord avatar of {}: {err}", target.id);
                result.fail(target.id, &target.username, ImageRefreshReasonGQL::Failed);
                continue;
            }
        };
        match replace_user_avatar(ctx, user, &target, content).await {
            Ok(avatar) => result.updated += usize::from(avatar.is_some()),
            Err(err) => {
                tracing::warn!("Failed to replace the picture of {}: {err:?}", target.id);
                result.fail(target.id, &target.username, ImageRefreshReasonGQL::Failed);
            }
        }
    }
    Ok(result)
}

/// After a login with Discord, use the picture from there if the user has none. It is not worth
/// failing the login for.
pub(crate) async fn add_discord_avatar(ctx: &async_graphql::Context<'_>, user: &mut User) {
    if user.avatar.is_some() {
        return;
    }
    let Some(linked) = &user.discord_meta else {
        return;
    };
    let Some(hash) = &linked.avatar else {
        return;
    };
    let discord = ctx.data_unchecked::<Arc<DiscordClient>>();
    let content = match discord.download_avatar(&linked.id, hash).await {
        Ok(content) => content,
        Err(err) => {
            tracing::warn!("Failed to get the Discord avatar of {}: {err}", user.id);
            return;
        }
    };
    match replace_user_avatar(ctx, user, user, content).await {
        Ok(Some(avatar)) => user.avatar = Some(avatar),
        Ok(None) => {}
        Err(err) => tracing::warn!("Failed to set the picture of {}: {err:?}", user.id),
    }
}

/// Returns the new picture, or `None` if someone changed it in the meantime
async fn replace_user_avatar(
    ctx: &async_graphql::Context<'_>,
    actor: &User,
    target: &User,
    content: Vec<u8>,
) -> async_graphql::Result<Option<ImageMetadata>> {
    let avatar = store(ctx, content, target.id, "avatar", None).await?;

    let mut tx = begin(ctx).await?;
    let is_updated = users::set_avatar(&mut *tx, target.id, target.avatar.as_ref(), &avatar)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;
    if !is_updated {
        return Ok(None);
    }
    let mut before = UserUpdatedDataEvent::default();
    let mut after = UserUpdatedDataEvent::default();
    if let Some(old) = &target.avatar {
        before.set_avatar(old);
    }
    after.set_avatar(&avatar);
    let mut events = events_by(ctx, actor);
    events.push(
        EventKind::UserUpdated,
        UserUpdatedEvent::new(target.id, before, after),
    );
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;
    Ok(Some(avatar))
}

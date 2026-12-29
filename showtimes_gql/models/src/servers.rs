//! A server models list

use std::sync::Arc;

use async_graphql::{Enum, Object, SimpleObject, dataloader::DataLoader};
use errors::GQLError;
use showtimes_db::{
    encryption::{Cipher, Secret},
    m::{APIKeyCapability, IntegrationType, ServerUser, User, UserKind, UserPrivilege},
    page::{Page, SortBy},
    projects::ProjectFilter,
    servers::ServerFilter,
};
use showtimes_gql_common::{
    data_loader::{
        ProjectDataLoader, RSSFeedLoader, RSSFeedServer, ServerDataLoader, ServerPremiumLoader,
        ServerPremiumServer, UserDataLoader,
    },
    *,
};
use showtimes_session::oauth2::discord::{
    DiscordChannel, DiscordClient, DiscordMember, DiscordPartialGuild,
};

use crate::common::PaginatedGQL;

use super::{
    collaborations::CollaborationInviteGQL, projects::ProjectGQL, rss::RSSFeedGQL, users::UserGQL,
};

/// What everyone may know about a server, to invite it
#[derive(SimpleObject)]
#[graphql(name = "ServerPreviewGQL")]
pub struct ServerPreviewGQL {
    /// The server's ID
    id: UlidGQL,
    /// The server's name
    name: String,
    /// The server's avatar
    avatar: Option<ImageMetadataGQL>,
}

impl ServerPreviewGQL {
    /// Find servers by a part of their name, their own ID, or the one of their Discord server
    pub async fn search(
        ctx: &async_graphql::Context<'_>,
        query: String,
    ) -> async_graphql::Result<Vec<Self>> {
        let db = ctx.data_unchecked::<showtimes_db::DatabaseShared>();
        let query = query.trim();
        if query.is_empty() {
            return Ok(vec![]);
        }
        let filter = ServerFilter {
            search: Some(query.to_string()),
            ..Default::default()
        };
        let page = Page {
            sort: SortBy::Name,
            limit: Some(10),
            ..Default::default()
        };
        let found = showtimes_db::servers::list(db, &filter, &page)
            .await
            .db_error(GQLErrorCode::ServerRequestFails)?;
        let servers = found.into_iter().map(|server| Self {
            id: server.id.into(),
            name: server.name,
            avatar: server.avatar.map(ImageMetadataGQL::from),
        });
        Ok(servers.collect())
    }
}

/// A Discord server that the user owns
#[derive(SimpleObject)]
#[graphql(name = "DiscordGuildGQL")]
pub struct DiscordGuildGQL {
    /// The ID of the Discord server
    id: String,
    /// The name of the Discord server
    name: String,
    /// The address of the icon
    icon: Option<String>,
    /// If it has a server here already
    registered: bool,
}

impl DiscordGuildGQL {
    /// Every Discord server that the user owns, by name
    pub async fn owned_by(
        ctx: &async_graphql::Context<'_>,
        user: &User,
    ) -> async_graphql::Result<Vec<Self>> {
        let mut guilds = owned_guilds(ctx, user).await?;
        guilds.sort_by_cached_key(|guild| guild.name.to_lowercase());

        let ids: Vec<String> = guilds.iter().map(|guild| guild.id.clone()).collect();
        let db = ctx.data_unchecked::<showtimes_db::DatabaseShared>();
        let known = showtimes_db::servers::known_guilds(db, &ids)
            .await
            .db_error(GQLErrorCode::ServerRequestFails)?;

        let guilds = guilds
            .into_iter()
            .map(|DiscordPartialGuild { id, name, icon, .. }| Self {
                registered: known.contains(&id),
                icon: icon.map(|icon| {
                    format!("https://cdn.discordapp.com/icons/{id}/{icon}.webp?size=80")
                }),
                id,
                name,
            });
        Ok(guilds.collect())
    }
}

/// A text channel on Discord
#[derive(SimpleObject)]
#[graphql(name = "DiscordChannelGQL")]
pub struct DiscordChannelGQL {
    /// The ID of the channel
    id: String,
    /// The name of the channel, without the `#`
    name: String,
    /// The name of the category that it is in
    category: Option<String>,
}

impl From<DiscordChannel> for DiscordChannelGQL {
    fn from(DiscordChannel { id, name, category }: DiscordChannel) -> Self {
        Self { id, name, category }
    }
}

/// Someone in a Discord server
#[derive(SimpleObject)]
#[graphql(name = "DiscordMemberGQL")]
pub struct DiscordMemberGQL {
    /// Their ID on Discord
    id: String,
    /// The name of their account
    username: String,
    /// What they are called in the Discord server, if it is something else
    nickname: Option<String>,
    /// The address of their avatar
    avatar: Option<String>,
}

impl From<DiscordMember> for DiscordMemberGQL {
    fn from(member: DiscordMember) -> Self {
        let avatar = member.avatar.map(|avatar| {
            format!(
                "https://cdn.discordapp.com/avatars/{}/{avatar}.webp?size=80",
                member.id
            )
        });
        Self {
            id: member.id,
            username: member.username,
            nickname: member.nickname,
            avatar,
        }
    }
}

/// Ask Discord which servers the user owns
pub async fn owned_guilds(
    ctx: &async_graphql::Context<'_>,
    user: &User,
) -> async_graphql::Result<Vec<DiscordPartialGuild>> {
    // shortcut: an expired token is not refreshed, do that if signing in again is too much to ask
    let login_needed = || {
        GQLError::new(
            "Sign in with Discord again to use your Discord servers",
            GQLErrorCode::UserDiscordLoginNeeded,
        )
    };
    let discord = user.discord_meta.as_ref();
    let (id, token) = discord
        .and_then(|meta| Some((&meta.id, meta.access_token.as_ref()?)))
        .ok_or_else(login_needed)?;
    let token = ctx
        .data_unchecked::<Cipher>()
        .decrypt(Secret::DiscordAccessToken(id), token)
        .map_err(|err| {
            tracing::warn!("The Discord token of {}: {err}", user.id);
            login_needed()
        })?;

    let discord = ctx.data_unchecked::<Arc<DiscordClient>>();
    match discord.get_guilds(&token).await {
        Ok(mut guilds) => {
            guilds.retain(|guild| guild.owner);
            Ok(guilds)
        }
        // The scopes can be missing too, both are fixed by signing in again
        Err(err)
            if err
                .status()
                .is_some_and(|status| matches!(status.as_u16(), 401 | 403)) =>
        {
            login_needed().into()
        }
        Err(_) => GQLError::new(
            "Discord did not answer, try again in a moment",
            GQLErrorCode::UserRequestFails,
        )
        .into(),
    }
}

/// Enum to hold user privileges on a server.
///
/// There is no "normal" user, as all users are considered normal.
#[derive(Enum, Debug, Copy, Clone, Eq, PartialEq, PartialOrd, Ord)]
#[graphql(name = "UserPrivilegeGQL", remote = "showtimes_db::m::UserPrivilege")]
pub enum UserPrivilegeGQL {
    /// A project manager on a server
    ///
    /// This user can:
    /// - Manage single or multiple projects
    ProjectManager,
    /// A manager of the server
    ///
    /// In addition to project manager, this user can:
    /// - Add and remove project
    /// - Manage all project
    Manager,
    /// A user with all the special privileges
    ///
    /// In addition to manager, this user can:
    /// - Add and remove users
    /// - Manage the server settings
    Admin,
    /// A user with complete control over the server
    ///
    /// In addition to admin, this user can:
    /// - Delete the server
    /// - Add or remove admins
    ///
    /// Only one user can have this privilege
    Owner,
}

/// Owner information in the server
pub struct ServerUserGQL {
    /// The associated user ID
    id: showtimes_shared::ulid::Ulid,
    /// The user's privilege
    privilege: showtimes_db::m::UserPrivilege,
    /// The extra associated data with the user
    ///
    /// Used to store extra data like what projects the user is managing
    extras: Vec<showtimes_shared::ulid::Ulid>,
    top_server: showtimes_shared::ulid::Ulid,
}

#[Object(name = "ServerUserGQL")]
impl ServerUserGQL {
    /// The complete user information
    async fn user(&self, ctx: &async_graphql::Context<'_>) -> async_graphql::Result<UserGQL> {
        let loader = ctx.data_unchecked::<DataLoader<UserDataLoader>>();
        let user = loader.load_one(self.id).await?.ok_or_else(|| {
            GQLError::new(
                format!("User {} not found", self.id),
                GQLErrorCode::UserNotFound,
            )
            .extend(|e| {
                e.set("id", self.id.to_string());
                e.set("server_id", self.top_server.to_string());
            })
        })?;

        let user_gql: UserGQL = user.into();
        Ok(user_gql.with_disable_server_fetch())
    }

    /// The user's privilege
    async fn privilege(&self) -> UserPrivilegeGQL {
        self.privilege.into()
    }

    /// The extra associated data with the user
    ///
    /// Used to store extra data like what projects the user is managing
    async fn extras(&self) -> Vec<String> {
        self.extras.iter().map(|id| id.to_string()).collect()
    }
}

impl ServerUserGQL {
    /// Create a new server user
    pub fn from_shared(user: &ServerUser, top_server: showtimes_shared::ulid::Ulid) -> Self {
        ServerUserGQL {
            id: user.id,
            privilege: user.privilege,
            extras: user.extras.clone(),
            top_server,
        }
    }
}

/// A model to hold server information
///
/// The original account is called "server" as a caddy over from the original
/// project. This is a server in the sense of a project server, not a physical
pub struct ServerGQL {
    id: showtimes_shared::ulid::Ulid,
    name: String,
    owners: Vec<ServerUser>,
    integrations: Vec<showtimes_db::m::IntegrationId>,
    avatar: Option<showtimes_db::m::ImageMetadata>,
    created: jiff::Timestamp,
    updated: jiff::Timestamp,
    current_user: Option<showtimes_shared::ulid::Ulid>,
    disable_projects: bool,
}

#[Object(name = "ServerGQL")]
impl ServerGQL {
    /// The server's ID
    async fn id(&self) -> UlidGQL {
        self.id.into()
    }

    /// The server's name
    async fn name(&self) -> String {
        self.name.clone()
    }

    /// The server's owners
    async fn owners(&self) -> Vec<ServerUserGQL> {
        self.owners
            .iter()
            .map(|o| ServerUserGQL::from_shared(o, self.id))
            .collect()
    }

    /// The members and everyone who has a role in a project of the server, only for its members
    async fn people(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Vec<UserGQL>> {
        self.require_privilege(ctx, UserPrivilege::ProjectManager)?;
        let db = ctx.data_unchecked::<showtimes_db::DatabaseShared>();
        let people = showtimes_db::users::find_by_server(db, self.id)
            .await
            .db_error(GQLErrorCode::UserRequestFails)?;
        let people = people.into_iter().map(UserGQL::from);
        Ok(people.map(UserGQL::with_disable_server_fetch).collect())
    }

    /// The server's avatar
    async fn avatar(&self) -> Option<ImageMetadataGQL> {
        self.avatar.clone().map(|a| a.into())
    }

    /// The server integrations information.
    ///
    /// Can be used to link to other services like Discord or FansubDB.
    async fn integrations(&self) -> Vec<IntegrationIdGQL> {
        self.integrations.iter().map(|i| i.into()).collect()
    }

    /// The server's creation date
    async fn created(&self) -> DateTimeGQL {
        self.created.into()
    }

    /// The server's last update date
    async fn updated(&self) -> DateTimeGQL {
        self.updated.into()
    }

    /// The list of server projects
    #[graphql(
        guard = "guard::AuthAPIKeyMinimumGuard::new(guard::APIKeyVerify::Specific(APIKeyCapability::QueryProjects))"
    )]
    async fn projects(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "Specify project IDs to query")] ids: Option<Vec<UlidGQL>>,
        #[graphql(
            name = "perPage",
            desc = "The number of projects to return, default to 20",
            validator(minimum = 2, maximum = 100)
        )]
        per_page: Option<u32>,
        #[graphql(desc = "The cursor to start from")] cursor: Option<UlidGQL>,
        #[graphql(desc = "Sort order, default to ID_ASC")] sort: Option<SortOrderGQL>,
    ) -> async_graphql::Result<PaginatedGQL<ProjectGQL>> {
        if self.disable_projects {
            return GQLError::new(
                "Projects fetch from this context is disabled to avoid looping",
                GQLErrorCode::ProjectFetchDisabled,
            )
            .extend(|e| {
                e.set("id", self.id.to_string());
                e.set("root", "server");
            })
            .into();
        }

        let user = ctx.data::<showtimes_db::m::User>()?;
        let filter = ProjectFilter {
            ids: ids.map(|ids| ids.into_iter().map(|id| *id).collect()),
            servers: Some(vec![self.id]),
            member: (user.kind == UserKind::User).then_some(user.id),
            ..Default::default()
        };
        let page = sort.unwrap_or_default().into_page(cursor, per_page);

        PaginatedGQL::projects(ctx, &filter, &page).await
    }

    /// The RSS feeds of the server, only for its admins
    #[graphql(
        name = "rssFeeds",
        guard = "guard::AuthAPIKeyMinimumGuard::new(guard::APIKeyVerify::Specific(APIKeyCapability::ManageRSS))"
    )]
    async fn rss_feeds(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Vec<RSSFeedGQL>> {
        self.require_privilege(ctx, UserPrivilege::Admin)?;
        let loader = ctx.data_unchecked::<DataLoader<RSSFeedLoader>>();
        let feeds = loader.load_one(RSSFeedServer::new(self.id)).await?;
        Ok(feeds.iter().flatten().map(RSSFeedGQL::from).collect())
    }

    /// The text channels of the linked Discord server, only for admins of this server
    ///
    /// `null` if they cannot be looked up, mostly because the bot is not in there
    #[graphql(
        name = "discordChannels",
        guard = "guard::AuthAPIKeyMinimumGuard::new(guard::APIKeyVerify::Any(&[APIKeyCapability::ManageServers, APIKeyCapability::ManageRSS]))"
    )]
    async fn discord_channels(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Option<Vec<DiscordChannelGQL>>> {
        self.require_privilege(ctx, UserPrivilege::Admin)?;
        let Some(guild) = self.discord_guild() else {
            return Ok(None);
        };
        let discord = ctx.data_unchecked::<Arc<DiscordClient>>();
        let channels = discord.get_text_channels(guild).await;
        let channels = channels.unwrap_or_else(|err| {
            tracing::warn!("Failed to get the Discord channels of {}: {err}", self.id);
            None
        });
        Ok(channels.map(|found| found.into_iter().map(DiscordChannelGQL::from).collect()))
    }

    /// Find people in the linked Discord server by the start of their name, only for members of this
    /// server. At most 20, without bots.
    ///
    /// `null` if they cannot be looked up, mostly because the bot is not in there
    #[graphql(
        name = "discordMembers",
        guard = "guard::AuthAPIKeyMinimumGuard::new(guard::APIKeyVerify::Any(&[APIKeyCapability::ManageServers, APIKeyCapability::ManageProjects]))"
    )]
    async fn discord_members(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(
            desc = "The start of the username or the nickname",
            validator(min_length = 1, chars_max_length = 32)
        )]
        search: String,
    ) -> async_graphql::Result<Option<Vec<DiscordMemberGQL>>> {
        // The lowest one, everyone who can add people here
        self.require_privilege(ctx, UserPrivilege::ProjectManager)?;
        let Some(guild) = self.discord_guild() else {
            return Ok(None);
        };
        let discord = ctx.data_unchecked::<Arc<DiscordClient>>();
        let members = discord.search_members(guild, search.trim()).await;
        let members = members.unwrap_or_else(|err| {
            // Not the whole error, the address in it has what someone typed
            let err = err.without_url();
            tracing::warn!("Failed to search the Discord members of {}: {err}", self.id);
            None
        });
        Ok(members.map(|found| found.into_iter().map(DiscordMemberGQL::from).collect()))
    }

    /// The collaborations that wait for an answer, from and to this server, only for its managers
    #[graphql(
        name = "collaborationInvites",
        guard = "guard::AuthAPIKeyMinimumGuard::new(guard::APIKeyVerify::Specific(APIKeyCapability::ManageCollaboration))"
    )]
    async fn collaboration_invites(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Vec<CollaborationInviteGQL>> {
        self.require_privilege(ctx, UserPrivilege::Manager)?;
        let db = ctx.data_unchecked::<showtimes_db::DatabaseShared>();
        let invites = showtimes_db::collabs::find_invites_by_servers(db, &[self.id])
            .await
            .db_error(GQLErrorCode::ServerInviteRequestFails)?;
        let invites = invites.into_iter();
        Ok(invites.map(CollaborationInviteGQL::from).collect())
    }

    /// The projects of this server that it makes together with others, only for its managers
    #[graphql(
        name = "collaboratingProjects",
        guard = "guard::AuthAPIKeyMinimumGuard::new(guard::APIKeyVerify::Specific(APIKeyCapability::ManageCollaboration))"
    )]
    async fn collaborating_projects(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Vec<ProjectGQL>> {
        self.require_privilege(ctx, UserPrivilege::Manager)?;
        let db = ctx.data_unchecked::<showtimes_db::DatabaseShared>();
        let syncs = showtimes_db::collabs::find_syncs_by_servers(db, &[self.id])
            .await
            .db_error(GQLErrorCode::ServerSyncRequestFails)?;
        let targets = syncs.iter().flat_map(|sync| &sync.projects);
        let own = targets.filter(|target| target.server == self.id);

        let loader = ctx.data_unchecked::<DataLoader<ProjectDataLoader>>();
        let found = loader.load_many(own.map(|target| target.project)).await?;
        let mut projects: Vec<_> = found.into_values().collect();
        projects.sort_by(|a, b| a.title.cmp(&b.title));
        Ok(projects.into_iter().map(ProjectGQL::from).collect())
    }

    /// The list of server premium information
    async fn premiums(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "Only return currently active premium, default to true")]
        active_only: Option<bool>,
    ) -> async_graphql::Result<Vec<ServerPremiumGQL>> {
        let active_only = active_only.unwrap_or(true);

        let loader = ctx.data_unchecked::<DataLoader<ServerPremiumLoader>>();

        let current_time = jiff::Timestamp::now();
        let results = loader
            .load_one(ServerPremiumServer::new(self.id))
            .await?
            .unwrap_or_default();

        Ok(results
            .iter()
            .filter_map(|p| {
                if active_only && p.ends_at < current_time {
                    None
                } else {
                    let premi = ServerPremiumGQL::from(p).with_server_disabled();
                    if let Some(user) = self.current_user {
                        Some(premi.with_current_user(user))
                    } else {
                        Some(premi)
                    }
                }
            })
            .collect())
    }
}

impl ServerGQL {
    /// The ID of the linked Discord server
    fn discord_guild(&self) -> Option<&str> {
        let mut guilds = self.integrations.iter();
        let guild = guilds.find(|i| *i.kind() == IntegrationType::DiscordGuild)?;
        Some(guild.id())
    }

    /// Refuse someone who is not at least this on the server
    pub fn require_privilege(
        &self,
        ctx: &async_graphql::Context<'_>,
        minimum: UserPrivilege,
    ) -> async_graphql::Result<()> {
        let user = ctx.data::<User>()?;
        let mut owners = self.owners.iter();
        if user.kind != UserKind::User || owners.any(|o| o.id == user.id && o.privilege >= minimum)
        {
            return Ok(());
        }
        GQLError::new(
            "User does not have permission to see this",
            GQLErrorCode::UserInsufficientPrivilege,
        )
        .extend(|e| e.set("id", self.id.to_string()))
        .into()
    }
}

/// Implementation of Premium metadata for [`ServerQQL`]
pub struct ServerPremiumGQL {
    id: showtimes_shared::ulid::Ulid,
    target: showtimes_shared::ulid::Ulid,
    ends_at: jiff::Timestamp,
    created: jiff::Timestamp,
    updated: jiff::Timestamp,
    disable_server: bool,
    current_user: Option<showtimes_shared::ulid::Ulid>,
}

#[Object(name = "ServerPremiumGQL")]
impl ServerPremiumGQL {
    /// The server premium ID instance
    async fn id(&self) -> UlidGQL {
        self.id.into()
    }

    /// The server premium target
    ///
    /// You will be unable to fetch the server if you're already
    /// requesting this premium information from a server query
    async fn server(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Option<ServerGQL>> {
        if self.disable_server {
            return GQLError::new(
                "Server fetch from this context is disabled to avoid looping",
                GQLErrorCode::ServerFetchDisabled,
            )
            .extend(|e| {
                e.set("id", self.target.to_string());
                e.set("root", "premium");
            })
            .into();
        }

        let loader = ctx.data_unchecked::<DataLoader<ServerDataLoader>>();

        let result = loader.load_one(self.target).await?;

        Ok(result.map(|ok| {
            let srv = ServerGQL::from(ok);
            if let Some(user) = self.current_user {
                srv.with_current_user(user)
            } else {
                srv
            }
        }))
    }

    /// The server premium ends at
    async fn ends_at(&self) -> DateTimeGQL {
        self.ends_at.into()
    }

    /// The server premium created at
    async fn created(&self) -> DateTimeGQL {
        self.created.into()
    }

    /// The server premium updated at
    async fn updated(&self) -> DateTimeGQL {
        self.updated.into()
    }
}

impl From<showtimes_db::m::ServerPremium> for ServerPremiumGQL {
    fn from(premium: showtimes_db::m::ServerPremium) -> Self {
        ServerPremiumGQL {
            id: premium.id,
            target: premium.target,
            ends_at: premium.ends_at,
            created: premium.created,
            updated: premium.updated,
            disable_server: false,
            current_user: None,
        }
    }
}

impl From<&showtimes_db::m::ServerPremium> for ServerPremiumGQL {
    fn from(premium: &showtimes_db::m::ServerPremium) -> Self {
        ServerPremiumGQL {
            id: premium.id,
            target: premium.target,
            ends_at: premium.ends_at,
            created: premium.created,
            updated: premium.updated,
            disable_server: false,
            current_user: None,
        }
    }
}

impl From<showtimes_db::m::Server> for ServerGQL {
    fn from(server: showtimes_db::m::Server) -> Self {
        ServerGQL {
            id: server.id,
            name: server.name,
            owners: server.owners,
            integrations: server.integrations,
            avatar: server.avatar,
            created: server.created,
            updated: server.updated,
            current_user: None,
            disable_projects: false,
        }
    }
}

impl From<&showtimes_db::m::Server> for ServerGQL {
    fn from(server: &showtimes_db::m::Server) -> Self {
        ServerGQL {
            id: server.id,
            name: server.name.clone(),
            owners: server.owners.clone(),
            avatar: server.avatar.clone(),
            integrations: server.integrations.clone(),
            created: server.created,
            updated: server.updated,
            current_user: None,
            disable_projects: false,
        }
    }
}

impl ServerGQL {
    /// Add the current user to the server guard
    pub fn with_current_user(mut self, user_id: showtimes_shared::ulid::Ulid) -> Self {
        self.current_user = Some(user_id);
        self
    }

    /// Disable project fetch
    pub fn with_projects_disabled(mut self) -> Self {
        self.disable_projects = true;
        self
    }
}

impl ServerPremiumGQL {
    /// Add the current user to the server guard
    pub fn with_current_user(mut self, user_id: showtimes_shared::ulid::Ulid) -> Self {
        self.current_user = Some(user_id);
        self
    }

    /// Disable server fetch
    pub fn with_server_disabled(mut self) -> Self {
        self.disable_server = true;
        self
    }
}

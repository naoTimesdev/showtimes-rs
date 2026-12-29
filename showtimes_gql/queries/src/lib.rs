#![warn(missing_docs, clippy::empty_docs, rustdoc::broken_intra_doc_links)]
#![doc = include_str!("../../README.md")]

use std::sync::Arc;

use async_graphql::{Context, Object, dataloader::DataLoader};

use showtimes_db::{
    DatabaseShared,
    m::{APIKeyCapability, IntegrationId, UserKind},
    projects::{ItemFilter, ProjectFilter},
    servers::ServerFilter,
    users::UserFilter,
};
use showtimes_gql_common::{
    DbErrorExt, GQLErrorCode, ServerInfoGQL, UserKindGQL,
    cookies::LoginCookies,
    data_loader::{ServerAndOwnerId, ServerDataLoader},
    errors::GQLError,
    guard::{APIKeyVerify, AuthUserAndAPIKeyGuard, AuthUserMinimumGuard, visible_minimum_admin},
};
use showtimes_gql_events::QueryEventsRoot;
use showtimes_gql_events_models::{log::EventLogPaginatedGQL, prelude::EventKindGQL};
use showtimes_gql_models::{
    common::PaginatedGQL,
    news::NewsGQL,
    projects::{PredictorInfoGQL, ProjectGQL, ProjectItemsGQL, ProjectStatusGQL, ProjectTodoGQL},
    search::QuerySearchRoot,
    servers::{DiscordGuildGQL, ServerGQL, ServerPreviewGQL},
    stats::{StatsGQL, StatsProjectsGQL},
    users::{UserGQL, UserSessionGQL},
};
use showtimes_session::ShowtimesUserSession;

/// The main Query Root type for the GraphQL schema. This is where all the queries are defined.
pub struct QueryRoot;

/// The main Query Root type for the GraphQL schema. This is where all the queries are defined.
#[Object]
impl QueryRoot {
    /// Get current authenticated user
    #[graphql(guard = "AuthUserMinimumGuard::new(UserKindGQL::User)")]
    async fn current(&self, ctx: &Context<'_>) -> async_graphql::Result<UserSessionGQL> {
        let user_session = ctx.data_unchecked::<ShowtimesUserSession>();
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        let is_ui = ctx.data_opt::<LoginCookies>().is_some();
        let token = (!is_ui).then(|| user_session.get_token());
        Ok(UserSessionGQL::new(user, token))
    }

    /// The Discord servers that the authenticated user owns, these can be added here
    #[graphql(guard = "AuthUserMinimumGuard::new(UserKindGQL::User)")]
    async fn discord_guilds(
        &self,
        ctx: &Context<'_>,
    ) -> async_graphql::Result<Vec<DiscordGuildGQL>> {
        DiscordGuildGQL::owned_by(ctx, ctx.data_unchecked::<showtimes_db::m::User>()).await
    }

    /// Find any server, to invite it to a collaboration. At most 10, sorted by name.
    #[graphql(
        name = "searchServers",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::QueryServers))"
    )]
    async fn search_servers(
        &self,
        ctx: &Context<'_>,
        #[graphql(
            desc = "A part of the name, or a whole ID of the server or its Discord server",
            validator(min_length = 1, chars_max_length = 128)
        )]
        query: String,
    ) -> async_graphql::Result<Vec<ServerPreviewGQL>> {
        ServerPreviewGQL::search(ctx, query).await
    }

    /// Get authenticated user associated servers
    #[graphql(
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::QueryServers))"
    )]
    #[allow(clippy::too_many_arguments)]
    async fn servers(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "Specify server IDs to query")] ids: Option<
            Vec<showtimes_gql_common::UlidGQL>,
        >,
        #[graphql(desc = "Only servers with this integration")] integration: Option<
            showtimes_gql_common::IntegrationFilterGQL,
        >,
        #[graphql(
            desc = "A part of the name, or a whole ID of the server or its Discord server",
            validator(chars_max_length = 128)
        )]
        search: Option<String>,
        #[graphql(desc = "Only servers of this member, only admins can ask for someone else")]
        member: Option<showtimes_gql_common::UlidGQL>,
        #[graphql(
            name = "perPage",
            desc = "The number of servers to return, default to 20",
            validator(minimum = 2, maximum = 100)
        )]
        per_page: Option<u32>,
        #[graphql(desc = "The cursor to start from")] cursor: Option<showtimes_gql_common::UlidGQL>,
        #[graphql(desc = "Sort order, default to ID_ASC")] sort: Option<
            showtimes_gql_common::SortOrderGQL,
        >,
    ) -> async_graphql::Result<PaginatedGQL<ServerGQL>> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        let filter = ServerFilter {
            ids: ids.map(|ids| ids.into_iter().map(|id| *id).collect()),
            // Others only see their own servers, also when they ask for the ones of someone else
            member: match user.kind {
                UserKind::User => Some(user.id),
                _ => member.map(|id| *id),
            },
            integration: integration.map(|i| IntegrationId::new(i.id, i.kind.into())),
            search: search
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        };
        let page = sort.unwrap_or_default().into_page(cursor, per_page);

        PaginatedGQL::servers(ctx, &filter, &page, user.id).await
    }

    /// Get authenticated user associated projects
    #[graphql(
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::QueryProjects))"
    )]
    #[allow(clippy::too_many_arguments)]
    async fn projects(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "Specify project IDs to query")] ids: Option<
            Vec<showtimes_gql_common::UlidGQL>,
        >,
        #[graphql(name = "serverIds", desc = "Limit projects to specific server IDs")]
        server_ids: Option<Vec<showtimes_gql_common::UlidGQL>>,
        #[graphql(
            name = "perPage",
            desc = "The number of project to return, default to 20",
            validator(minimum = 2, maximum = 100)
        )]
        per_page: Option<u32>,
        #[graphql(desc = "The cursor to start from")] cursor: Option<showtimes_gql_common::UlidGQL>,
        #[graphql(desc = "Sort order, default to ID_ASC")] sort: Option<
            showtimes_gql_common::SortOrderGQL,
        >,
        #[graphql(desc = "Only projects with this text in the title or an alias")] search: Option<
            String,
        >,
        #[graphql(desc = "Only projects with this status")] status: Option<ProjectStatusGQL>,
        #[graphql(
            desc = "Only projects where this still has to be done for the current episode, never archived ones"
        )]
        todo: Option<ProjectTodoGQL>,
        #[graphql(desc = "Only projects where this user has a role")] staff: Option<
            showtimes_gql_common::UlidGQL,
        >,
        #[graphql(
            desc = "Only projects with one of these integrations, like an ID on Anilist",
            validator(max_items = 100)
        )]
        integrations: Option<Vec<showtimes_gql_common::IntegrationFilterGQL>>,
        #[graphql(
            desc = "Remove pagination limit, this only works if you're an Admin",
            default
        )]
        unpaged: bool,
    ) -> async_graphql::Result<PaginatedGQL<ProjectGQL>> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        let is_user = user.kind == UserKind::User;

        let filter = ProjectFilter {
            ids: ids.map(|ids| ids.into_iter().map(|id| *id).collect()),
            servers: server_ids.map(|ids| ids.into_iter().map(|id| *id).collect()),
            member: is_user.then_some(user.id),
            search,
            status: status.map(Into::into),
            staff: staff.map(|id| *id),
            integrations: integrations.map(|list| {
                let list = list.into_iter();
                list.map(|i| IntegrationId::new(i.id, i.kind.into()))
                    .collect()
            }),
            todo: todo.map(|todo| todo.into_filter(user.id)),
        };
        let mut page = sort.unwrap_or_default().into_page(cursor, per_page);
        if unpaged && !is_user {
            page.cursor = None;
            page.limit = None;
        }

        PaginatedGQL::projects(ctx, &filter, &page).await
    }

    /// Get all available users, you need a minimum of admin role to access this
    #[graphql(
        guard = "AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "visible_minimum_admin"
    )]
    #[allow(clippy::too_many_arguments)]
    async fn users(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "Specify user IDs to query")] ids: Option<
            Vec<showtimes_gql_common::UlidGQL>,
        >,
        #[graphql(desc = "Only users with this text in the name, or with this Discord ID")]
        search: Option<String>,
        #[graphql(desc = "Only users who logged in before, or only those who never did")]
        registered: Option<bool>,
        #[graphql(desc = "Only users who are more than a normal one, or only normal ones")]
        admin: Option<bool>,
        #[graphql(
            desc = "Only users who never logged in and are in no server or project, added more than a day ago",
            default
        )]
        unused: bool,
        #[graphql(
            name = "perPage",
            desc = "The number of users to return, default to 20",
            validator(minimum = 2, maximum = 100)
        )]
        per_page: Option<u32>,
        #[graphql(desc = "The cursor to start from")] cursor: Option<showtimes_gql_common::UlidGQL>,
        #[graphql(desc = "Sort order, default to ID_ASC")] sort: Option<
            showtimes_gql_common::SortOrderGQL,
        >,
    ) -> async_graphql::Result<PaginatedGQL<UserGQL>> {
        let filter = UserFilter {
            ids: ids.map(|ids| ids.into_iter().map(|id| *id).collect()),
            search,
            registered,
            admin,
            unused,
        };
        let page = sort.unwrap_or_default().into_page(cursor, per_page);

        PaginatedGQL::users(ctx, &filter, &page).await
    }

    /// Progress items of every project that you can see, the oldest first
    ///
    /// Paused and archived projects only have the items that were released.
    #[graphql(
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::QueryProjects))"
    )]
    #[allow(clippy::too_many_arguments)]
    async fn episodes(
        &self,
        ctx: &Context<'_>,
        #[graphql(name = "serverIds", desc = "Limit projects to specific server IDs")]
        server_ids: Option<Vec<showtimes_gql_common::UlidGQL>>,
        #[graphql(desc = "Only those where this still has to be done")] todo: Option<
            ProjectTodoGQL,
        >,
        #[graphql(desc = "Only those that are released, or only those that are not")]
        released: Option<bool>,
        #[graphql(desc = "Only those that are scheduled at this time or later")] from: Option<
            showtimes_gql_common::DateTimeGQL,
        >,
        #[graphql(desc = "Only those that are scheduled before this time")] until: Option<
            showtimes_gql_common::DateTimeGQL,
        >,
        #[graphql(
            desc = "Also those without a date, when there is a `from` or `until`",
            default
        )]
        unscheduled: bool,
        #[graphql(
            desc = "The number of items to return",
            default = 100,
            validator(minimum = 1, maximum = 500)
        )]
        limit: u32,
    ) -> async_graphql::Result<ProjectItemsGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();
        let projects = ProjectFilter {
            servers: server_ids.map(|ids| ids.into_iter().map(|id| *id).collect()),
            member: (user.kind == UserKind::User).then_some(user.id),
            ..Default::default()
        };
        let items = ItemFilter {
            todo: todo.map(|todo| todo.into_filter(user.id)),
            released,
            from: from.map(|date| *date),
            until: until.map(|date| *date),
            unscheduled,
        };
        ProjectItemsGQL::query(ctx, &projects, &items, limit).await
    }

    /// Get server statistics
    #[graphql(
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::QueryStats))"
    )]
    async fn stats(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "Specify server ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<StatsGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();
        let projector = ctx.data_unchecked::<DataLoader<ServerDataLoader>>();
        let server = match user.kind {
            showtimes_db::m::UserKind::User => {
                projector
                    .load_one(ServerAndOwnerId::new(*id, user.id))
                    .await?
            }
            _ => projector.load_one(*id).await?,
        }
        .ok_or_else(|| {
            GQLError::new("Server not found", GQLErrorCode::ServerNotFound)
                .extend(|e| e.set("id", id.to_string()))
        })?;

        Ok(StatsGQL::new(server))
    }

    /// The numbers of every project that `projects` would find
    #[graphql(
        name = "projectStats",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::QueryStats))"
    )]
    async fn project_stats(
        &self,
        ctx: &Context<'_>,
        #[graphql(name = "serverIds", desc = "Limit projects to specific server IDs")]
        server_ids: Option<Vec<showtimes_gql_common::UlidGQL>>,
    ) -> async_graphql::Result<StatsProjectsGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();
        let filter = ProjectFilter {
            servers: server_ids.map(|ids| ids.into_iter().map(|id| *id).collect()),
            member: (user.kind == UserKind::User).then_some(user.id),
            ..Default::default()
        };

        StatsProjectsGQL::count(ctx, &filter).await
    }

    /// The latest news for people who use the dashboard, the newest first
    #[graphql(guard = "AuthUserMinimumGuard::new(UserKindGQL::User)")]
    async fn news(
        &self,
        ctx: &Context<'_>,
        #[graphql(
            desc = "The number of news to return",
            default = 20,
            validator(minimum = 1, maximum = 100)
        )]
        limit: u32,
        #[graphql(
            desc = "Also those that are not released yet, this only works if you're an Admin",
            default
        )]
        upcoming: bool,
    ) -> async_graphql::Result<Vec<NewsGQL>> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();
        let upcoming = upcoming && user.kind != UserKind::User;
        let db = ctx.data_unchecked::<DatabaseShared>();
        let news = showtimes_db::news::latest(db, limit, upcoming)
            .await
            .db_error(GQLErrorCode::NewsRequestFails)?;
        Ok(news.into_iter().map(NewsGQL::from).collect())
    }

    /// The key for the widget of Cloudflare Turnstile, `null` if this server has no captcha
    #[graphql(name = "turnstileSiteKey")]
    async fn turnstile_site_key(&self, ctx: &Context<'_>) -> Option<String> {
        let config = ctx.data_unchecked::<Arc<showtimes_shared::Config>>();
        Some(config.turnstile.as_ref()?.site_key.clone())
    }

    /// Version and startup information for the running server (admins only)
    #[graphql(
        name = "serverInfo",
        guard = "AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "visible_minimum_admin"
    )]
    async fn server_info(&self, ctx: &Context<'_>) -> ServerInfoGQL {
        ctx.data_opt::<ServerInfoGQL>()
            .cloned()
            .unwrap_or_else(|| ServerInfoGQL::fallback(env!("CARGO_PKG_VERSION")))
    }

    /// Status of the active release-time prediction model (admins only)
    #[graphql(
        name = "predictorInfo",
        guard = "AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "visible_minimum_admin"
    )]
    async fn predictor_info(&self, ctx: &Context<'_>) -> PredictorInfoGQL {
        match ctx
            .data_opt::<showtimes_predictor::SharedPredictor>()
            .and_then(|h| h.get())
        {
            Some(model) => PredictorInfoGQL {
                loaded: true,
                sample_count: model.sample_count(),
                project_count: model.project_count() as u32,
            },
            None => PredictorInfoGQL {
                loaded: false,
                sample_count: 0,
                project_count: 0,
            },
        }
    }

    /// Do a external searvice metadata search
    #[graphql(
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::QuerySearch))"
    )]
    async fn search(&self) -> QuerySearchRoot {
        // This is just an empty root which has dynamic fields
        QuerySearchRoot
    }

    /// What happened in one server, the newest first, only for its admins.
    ///
    /// Only what belongs to that server, and without who did it if they are not in there.
    #[graphql(
        name = "serverEvents",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::NotAllowed)"
    )]
    async fn server_events(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The server ID")] id: showtimes_gql_common::UlidGQL,
        #[graphql(desc = "Only events of this kind")] kind: Option<EventKindGQL>,
        #[graphql(
            name = "perPage",
            desc = "The number of events to return, default to 20",
            validator(minimum = 2, maximum = 100)
        )]
        per_page: Option<u32>,
        #[graphql(desc = "The cursor to start from")] cursor: Option<showtimes_gql_common::UlidGQL>,
    ) -> async_graphql::Result<EventLogPaginatedGQL> {
        let page = showtimes_gql_common::SortOrderGQL::IdDesc.into_page(cursor, per_page);
        EventLogPaginatedGQL::query_server(ctx, id, kind, &page).await
    }

    /// Query events updates from specific IDs
    ///
    /// Warning: This branch of query will return all updates from your provided IDs. It's recommended
    /// to use the equivalent subscription instead for real-time updates. This is mainly used to get
    /// older updates that is not yet processed by the client connecting to the subscription.
    #[graphql(
        guard = "AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "visible_minimum_admin"
    )]
    async fn events(&self) -> QueryEventsRoot {
        // This is just an empty root which has dynamic fields
        QueryEventsRoot
    }
}

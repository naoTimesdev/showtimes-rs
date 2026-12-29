#![warn(missing_docs, clippy::empty_docs, rustdoc::broken_intra_doc_links)]
#![doc = include_str!("../../README.md")]

use async_graphql::{Context, Object, dataloader::DataLoader};

mod accounts;
mod collaborations;
mod common;
mod images;
mod news;
mod projects;
mod rss;
mod servers;
mod users;

pub(crate) use common::*;

use showtimes_db::m::APIKeyCapability;
use showtimes_gql_common::{
    APIKeyCapabilityGQL, GQLErrorCode, GQLErrorExt, OkResponse, UserKindGQL,
    cookies::LoginCookies,
    data_loader::UserDataLoader,
    errors::GQLError,
    guard::{APIKeyVerify, AuthUserAndAPIKeyGuard, AuthUserMinimumGuard},
};
use showtimes_gql_events_models::rss::RSSFeedRenderedGQL;
use showtimes_gql_models::{
    collaborations::{CollaborationInviteGQL, CollaborationSyncGQL},
    news::NewsGQL,
    projects::ProjectGQL,
    rss::RSSFeedGQL,
    servers::{ServerGQL, ServerPremiumGQL, UserPrivilegeGQL},
    users::{
        APIKeyDataGQL, ConnectDiscordGQL, PasskeyChallengeGQL, PasskeyGQL, UserGQL, UserSessionGQL,
    },
};
use showtimes_session::{ShowtimesUserSession, manager::SharedSessionManager};

/// The main Mutation Root type for the GraphQL schema. This is where all the mutation are defined.
pub struct MutationRoot;

/// The main Mutation Root type for the GraphQL schema. This is where all the mutation are defined.
#[Object]
impl MutationRoot {
    /// Authorize Discord OAuth2 token and state that was returned from the OAuth2 redirect
    async fn auth(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The OAuth2 token/code returned from Discord")] token: String,
        #[graphql(desc = "The OAuth2 state")] state: String,
    ) -> async_graphql::Result<UserSessionGQL> {
        accounts::login_discord(ctx, token, state).await
    }

    /// Create an account with an email and a password, and log in
    #[graphql(name = "registerUser")]
    async fn register_user(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The account to create")] input: accounts::UserRegisterInputGQL,
    ) -> async_graphql::Result<UserSessionGQL> {
        accounts::register(ctx, input).await
    }

    /// Log in with an email and a password
    #[graphql(name = "loginWithPassword")]
    async fn login_with_password(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The email address", validator(max_length = 254))] email: String,
        #[graphql(desc = "The password", validator(chars_max_length = 128))] password: String,
    ) -> async_graphql::Result<UserSessionGQL> {
        accounts::login(ctx, email, password).await
    }

    /// Set or change the password, and the email address to log in with
    ///
    /// This ends every other session, use the returned one from now on.
    #[graphql(
        name = "setPassword",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::NotAllowed)"
    )]
    async fn set_password(
        &self,
        ctx: &Context<'_>,
        #[graphql(
            desc = "The new password, at least 10 characters",
            validator(chars_min_length = 10, chars_max_length = 128)
        )]
        password: String,
        #[graphql(
            desc = "The email address, needed if there is none yet",
            validator(max_length = 254)
        )]
        email: Option<String>,
        #[graphql(
            name = "currentPassword",
            desc = "The current password, needed if there is one",
            validator(chars_max_length = 128)
        )]
        current_password: Option<String>,
    ) -> async_graphql::Result<UserSessionGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        accounts::set_password(ctx, user, password, email, current_password).await
    }

    /// Send the email to verify the address again
    #[graphql(
        name = "requestEmailVerification",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::NotAllowed)"
    )]
    async fn request_email_verification(
        &self,
        ctx: &Context<'_>,
        #[graphql(
            desc = "Optional locale for the email (defaults to Indonesian)",
            validator(max_length = 32)
        )]
        locale: Option<String>,
    ) -> async_graphql::Result<OkResponse> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        accounts::request_verification(ctx, user, locale).await
    }

    /// Verify an email address with the token from the email
    #[graphql(name = "verifyEmail")]
    async fn verify_email(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The token from the email")] token: String,
    ) -> async_graphql::Result<OkResponse> {
        accounts::verify_email(ctx, token).await
    }

    /// Send an email to choose a new password
    ///
    /// The answer is the same when there is no account with this address.
    #[graphql(name = "requestPasswordReset")]
    async fn request_password_reset(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The email address of the account", validator(max_length = 254))]
        email: String,
        #[graphql(
            desc = "Optional locale for the email (defaults to Indonesian)",
            validator(max_length = 32)
        )]
        locale: Option<String>,
        #[graphql(
            desc = "The token from the Turnstile widget, needed if there is a `turnstileSiteKey`",
            validator(max_length = 2048)
        )]
        captcha: Option<String>,
    ) -> async_graphql::Result<OkResponse> {
        accounts::request_password_reset(ctx, email, locale, captcha).await
    }

    /// Choose a new password with the token from the email, and log in
    ///
    /// This ends every other session.
    #[graphql(name = "resetPassword")]
    async fn reset_password(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The token from the email")] token: String,
        #[graphql(
            desc = "The new password, at least 10 characters",
            validator(chars_min_length = 10, chars_max_length = 128)
        )]
        password: String,
    ) -> async_graphql::Result<UserSessionGQL> {
        accounts::reset_password(ctx, token, password).await
    }

    /// Create the address for a calendar app, with every episode that you can see
    ///
    /// Returns the path on this server. Anyone who knows it can read the calendar, and this is the
    /// only time that it is shown. The one from before stops working.
    #[graphql(
        name = "createCalendar",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::NotAllowed)"
    )]
    async fn create_calendar(&self, ctx: &Context<'_>) -> async_graphql::Result<String> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        accounts::create_calendar(ctx, user).await
    }

    /// Delete the address for a calendar app, it stops working right away
    #[graphql(
        name = "deleteCalendar",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::NotAllowed)"
    )]
    async fn delete_calendar(&self, ctx: &Context<'_>) -> async_graphql::Result<OkResponse> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        accounts::delete_calendar(ctx, user).await
    }

    /// Start to add a passkey to this account
    #[graphql(
        name = "startPasskeyRegistration",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::NotAllowed)"
    )]
    async fn start_passkey_registration(
        &self,
        ctx: &Context<'_>,
        #[graphql(
            name = "currentPassword",
            desc = "The current password, needed if there is one",
            validator(chars_max_length = 128)
        )]
        current_password: Option<String>,
    ) -> async_graphql::Result<PasskeyChallengeGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        accounts::start_passkey_registration(ctx, user, current_password).await
    }

    /// Add the passkey that the browser created
    #[graphql(
        name = "finishPasskeyRegistration",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::NotAllowed)"
    )]
    async fn finish_passkey_registration(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The token from `startPasskeyRegistration`")] token: String,
        #[graphql(desc = "The answer of the browser, from `credential.toJSON()`")]
        credential: async_graphql::Json<serde_json::Value>,
        #[graphql(
            desc = "A name to recognize it later",
            validator(min_length = 1, chars_max_length = 64)
        )]
        name: String,
    ) -> async_graphql::Result<PasskeyGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        accounts::finish_passkey_registration(ctx, user, token, credential.0, name).await
    }

    /// Remove a passkey from this account
    #[graphql(
        name = "removePasskey",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::NotAllowed)"
    )]
    async fn remove_passkey(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The passkey ID")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<OkResponse> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        accounts::remove_passkey(ctx, user, *id).await
    }

    /// Start creating an account with a passkey only
    #[graphql(name = "startPasskeySignup")]
    async fn start_passkey_signup(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The account to create")] input: accounts::PasskeySignupInputGQL,
    ) -> async_graphql::Result<PasskeyChallengeGQL> {
        accounts::start_passkey_signup(ctx, input).await
    }

    /// Finish creating an account with the passkey that the browser created, and log in
    #[graphql(name = "finishPasskeySignup")]
    async fn finish_passkey_signup(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The token from `startPasskeySignup`")] token: String,
        #[graphql(desc = "The answer of the browser, from `credential.toJSON()`")]
        credential: async_graphql::Json<serde_json::Value>,
        #[graphql(
            desc = "A name to recognize it later",
            validator(min_length = 1, chars_max_length = 64)
        )]
        name: String,
    ) -> async_graphql::Result<UserSessionGQL> {
        accounts::finish_passkey_signup(ctx, token, credential.0, name).await
    }

    /// Start to log in with a passkey, there is no need to ask who it is
    #[graphql(name = "startPasskeyLogin")]
    async fn start_passkey_login(
        &self,
        ctx: &Context<'_>,
    ) -> async_graphql::Result<PasskeyChallengeGQL> {
        accounts::start_passkey_login(ctx).await
    }

    /// Log in with a passkey
    #[graphql(name = "loginWithPasskey")]
    async fn login_with_passkey(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The token from `startPasskeyLogin`")] token: String,
        #[graphql(desc = "The answer of the browser, from `credential.toJSON()`")]
        credential: async_graphql::Json<serde_json::Value>,
    ) -> async_graphql::Result<UserSessionGQL> {
        accounts::login_passkey(ctx, token, credential.0).await
    }

    /// Get the page of Discord to connect a Discord user to this account
    ///
    /// It returns to the same page as a login, use `connectDiscord` there instead of `auth`.
    #[graphql(
        name = "discordConnectUrl",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::NotAllowed)"
    )]
    async fn discord_connect_url(&self, ctx: &Context<'_>) -> async_graphql::Result<String> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        accounts::discord_connect_url(ctx, user)
    }

    /// Connect a Discord user to this account
    ///
    /// If that Discord user has an account already, nothing changes yet and `merge` is set.
    /// Confirm it with `confirmAccountMerge`.
    #[graphql(
        name = "connectDiscord",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::NotAllowed)"
    )]
    async fn connect_discord(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The OAuth2 token/code returned from Discord")] token: String,
        #[graphql(desc = "The OAuth2 state")] state: String,
    ) -> async_graphql::Result<ConnectDiscordGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        accounts::connect_discord(ctx, user, token, state).await
    }

    /// Merge the other account into this one, the other account is deleted
    #[graphql(
        name = "confirmAccountMerge",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::NotAllowed)"
    )]
    async fn confirm_account_merge(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The token from `connectDiscord`")] token: String,
    ) -> async_graphql::Result<UserGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        accounts::confirm_merge(ctx, user, token).await
    }

    /// Disconnect Discord from this account
    ///
    /// This needs an email and a password, otherwise nobody could log in anymore.
    #[graphql(
        name = "disconnectDiscord",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::NotAllowed)"
    )]
    async fn disconnect_discord(&self, ctx: &Context<'_>) -> async_graphql::Result<UserGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        accounts::disconnect_discord(ctx, user).await
    }

    /// Delete an account, this cannot be undone
    ///
    /// Someone who owns a server has to give it away or delete it first.
    #[graphql(
        name = "deleteUser",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::NotAllowed)"
    )]
    async fn delete_user(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "Someone else, only for admins")] id: Option<
            showtimes_gql_common::UlidGQL,
        >,
        #[graphql(
            name = "currentPassword",
            desc = "Needed for your own account, if it has a password"
        )]
        current_password: Option<String>,
    ) -> async_graphql::Result<OkResponse> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        accounts::delete_user(ctx, user, id.map(|id| *id), current_password).await
    }

    /// Delete everyone who never logged in and is in no server or project, this cannot be undone
    ///
    /// The same ones as `users(unused: true)`, and the answer is how many.
    #[graphql(
        name = "deleteUnusedUsers",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::Admin, APIKeyVerify::NotAllowed)"
    )]
    async fn delete_unused_users(&self, ctx: &Context<'_>) -> async_graphql::Result<u64> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        accounts::delete_unused_users(ctx, user).await
    }

    /// Disconnect/logout from Showtimes, this can also be used to revoke OAuth2 token
    #[graphql(guard = "AuthUserMinimumGuard::new(UserKindGQL::User)")]
    async fn disconnect(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "Revoke specific token, this only works for Owner auth")] token: Option<
            String,
        >,
    ) -> async_graphql::Result<OkResponse> {
        let jwt = ctx.data_unchecked::<ShowtimesUserSession>();
        let sessions = ctx.data_unchecked::<SharedSessionManager>();

        match (token, jwt.get_claims().get_audience()) {
            (_, showtimes_session::ShowtimesAudience::User) => {
                sessions
                    .remove_session(jwt.get_token())
                    .await
                    .extend_error(GQLErrorCode::SessionDeleteError, |_| {})?;
                if let Some(cookies) = ctx.data_opt::<LoginCookies>() {
                    if let Some(refresh) = &cookies.refresh {
                        sessions
                            .remove_refresh_session(refresh)
                            .await
                            .extend_error(GQLErrorCode::SessionDeleteError, |_| {})?;
                    }
                    for cookie in cookies.clear() {
                        ctx.append_http_header("set-cookie", cookie);
                    }
                }

                Ok(OkResponse::ok("Successfully logged out"))
            }
            (Some(token), showtimes_session::ShowtimesAudience::MasterKey) => {
                sessions
                    .remove_session(&token)
                    .await
                    .extend_error(GQLErrorCode::SessionDeleteError, |_| {})?;

                Ok(OkResponse::ok("Successfully revoked token"))
            }
            _ => {
                // Just stub for now
                Ok(OkResponse::ok("Successfully disconnected"))
            }
        }
    }

    /// Create a new server in Showtimes
    #[graphql(
        name = "createServer",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageServers))"
    )]
    async fn create_server(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The server information to be created")]
        input: servers::ServerCreateInputGQL,
    ) -> async_graphql::Result<ServerGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        servers::mutate_servers_create(ctx, user, input).await
    }

    /// Create a new project in Showtimes
    #[graphql(
        name = "createProject",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageProjects))"
    )]
    async fn create_project(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The server ID for the project")] id: showtimes_gql_common::UlidGQL,
        #[graphql(desc = "The project information to be created")]
        input: projects::ProjectCreateInputGQL,
    ) -> async_graphql::Result<ProjectGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        projects::mutate_projects_create(ctx, user, id, input).await
    }

    /// Create a new RSS feed on Showtimes
    #[graphql(
        name = "createRssFeed",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageRSS))"
    )]
    async fn create_rss_feed(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The input to create the RSS feed")] input: rss::RSSFeedCreateInputGQL,
    ) -> async_graphql::Result<RSSFeedGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        rss::mutate_rss_feed_create(ctx, user, input).await
    }

    /// Update user information
    #[graphql(
        name = "updateUser",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageUsers))"
    )]
    async fn update_user(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The user ID to update, when NOT provided will use the current user")] id: Option<showtimes_gql_common::UlidGQL>,
        #[graphql(desc = "The user information to update")] input: users::UserInputGQL,
    ) -> async_graphql::Result<UserGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        users::mutate_users_update(ctx, user, id.map(|id| *id), input).await
    }

    /// Create a new API key for the user
    ///
    /// This is the only time that the key is shown. An API key cannot make another one.
    #[graphql(
        name = "createAPIKey",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::NotAllowed)"
    )]
    async fn create_api_key(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The user ID to update, when NOT provided will use the current user")] id: Option<showtimes_gql_common::UlidGQL>,
        #[graphql(
            desc = "What to call it, to recognize it later",
            validator(chars_min_length = 1, chars_max_length = 64)
        )]
        name: String,
        #[graphql(desc = "The API key capabilities")] input: Option<Vec<APIKeyCapabilityGQL>>,
    ) -> async_graphql::Result<APIKeyDataGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        users::mutate_users_create_api_key(ctx, user, id.map(|id| *id), name, input).await
    }

    /// Delete an API key, it stops working right away
    #[graphql(
        name = "deleteAPIKey",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::NotAllowed)"
    )]
    async fn delete_api_key(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The ID of the API key")] id: showtimes_gql_common::UlidGQL,
        #[graphql(
            name = "userId",
            desc = "Whose key it is, when NOT provided will use the current user"
        )]
        user_id: Option<showtimes_gql_common::UlidGQL>,
    ) -> async_graphql::Result<OkResponse> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        users::mutate_users_delete_api_key(ctx, user, *id, user_id.map(|id| *id)).await
    }

    /// Update server information
    #[graphql(
        name = "updateServer",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageServers))"
    )]
    async fn update_server(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The server ID to update")] id: showtimes_gql_common::UlidGQL,
        #[graphql(desc = "The server information to update")] input: servers::ServerUpdateInputGQL,
    ) -> async_graphql::Result<ServerGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        servers::mutate_servers_update(ctx, user, id, input).await
    }

    /// Add a member to a server, or change what a member may do
    ///
    /// You need to be an admin of the server, and can only change members below you. The owner can
    /// make someone else the owner, and becomes an admin.
    #[graphql(
        name = "setServerMember",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageServers))"
    )]
    async fn set_server_member(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The server ID to update")] id: showtimes_gql_common::UlidGQL,
        #[graphql(name = "userId", desc = "The user to add or change")]
        user_id: showtimes_gql_common::UlidGQL,
        #[graphql(desc = "What the member may do")] privilege: UserPrivilegeGQL,
        #[graphql(
            name = "projectIds",
            desc = "The projects that a project manager may manage, this replaces the current list",
            default
        )]
        project_ids: Vec<showtimes_gql_common::UlidGQL>,
    ) -> async_graphql::Result<ServerGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();
        let managed = project_ids.into_iter().map(|id| *id).collect();

        servers::mutate_servers_member(ctx, user, id, *user_id, Some(privilege), managed).await
    }

    /// Remove a member from a server, or leave it yourself
    #[graphql(
        name = "removeServerMember",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageServers))"
    )]
    async fn remove_server_member(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The server ID to update")] id: showtimes_gql_common::UlidGQL,
        #[graphql(name = "userId", desc = "The member to remove")]
        user_id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<ServerGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        servers::mutate_servers_member(ctx, user, id, *user_id, None, vec![]).await
    }

    /// Get the account of a Discord user, or create one that waits for them to log in
    ///
    /// People who never logged in can get a role in a project this way.
    #[graphql(
        name = "ensureDiscordUser",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::NotAllowed)"
    )]
    async fn ensure_discord_user(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The Discord ID", validator(max_length = 20))] id: String,
        #[graphql(
            desc = "The username on Discord",
            validator(min_length = 1, chars_max_length = 128)
        )]
        username: String,
        #[graphql(
            name = "serverId",
            desc = "The server that they will work for, everyone but the bot has to be a member of it"
        )]
        server_id: Option<showtimes_gql_common::UlidGQL>,
    ) -> async_graphql::Result<UserGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        users::mutate_users_ensure_discord(ctx, user, id, username, server_id.map(|id| *id)).await
    }

    /// Update project information
    #[graphql(
        name = "updateProject",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageProjects))"
    )]
    async fn update_project(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The project ID to update")] id: showtimes_gql_common::UlidGQL,
        #[graphql(desc = "The project information to update")]
        input: projects::ProjectUpdateInputGQL,
    ) -> async_graphql::Result<ProjectGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        projects::mutate_projects_update(ctx, user, id, input).await
    }

    /// Add new progress items automatically to a project
    ///
    /// This will use the last progress item as the base for the new items
    #[graphql(
        name = "updateProjectProgressAddAuto",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageProjects))"
    )]
    async fn update_project_progress_auto_add(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The project ID to update")] id: showtimes_gql_common::UlidGQL,
        #[graphql(
            desc = "The total number of items to add, minimum of 1 and maximum of 100",
            validator(minimum = 1, maximum = 100)
        )]
        total: u32,
    ) -> async_graphql::Result<ProjectGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        projects::mutate_projects_progress_add_auto(ctx, user, id, total.into()).await
    }

    /// Add new progress items manually to a project
    ///
    /// You will need to provide each item's information
    #[graphql(
        name = "updateProjectProgressAdd",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageProjects))"
    )]
    async fn update_project_progress_add(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The project ID to update")] id: showtimes_gql_common::UlidGQL,
        #[graphql(
            desc = "The new progress items to be added, minimum of 1 and maximum of 100",
            validator(min_items = 1, max_items = 100)
        )]
        items: Vec<projects::ProgressCreateInputGQL>,
    ) -> async_graphql::Result<ProjectGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        projects::mutate_projects_progress_add_manual(ctx, user, id, &items).await
    }

    /// Remove progress items from a project
    #[graphql(
        name = "updateProjectProgressRemove",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageProjects))"
    )]
    async fn update_project_progress_remove(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The project ID to update")] id: showtimes_gql_common::UlidGQL,
        #[graphql(
            desc = "The item numbers to delete, minimum of 1 and maximum of 100",
            validator(min_items = 1, max_items = 100)
        )]
        numbers: Vec<u64>,
    ) -> async_graphql::Result<ProjectGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        projects::mutate_projects_progress_remove(ctx, user, id, &numbers).await
    }

    /// Update a RSS feed on Showtimes
    #[graphql(
        name = "updateRssFeed",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageRSS))"
    )]
    async fn update_rss_feed(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The RSS feed ID to update")] id: showtimes_gql_common::UlidGQL,
        #[graphql(desc = "The input to update the RSS feed")] input: rss::RSSFeedUpdateInputGQL,
    ) -> async_graphql::Result<RSSFeedGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        rss::mutate_rss_feed_update(ctx, user, id, input).await
    }

    /// Initiate a collaboration between projects
    #[graphql(
        name = "collaborateProjects",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageCollaboration))"
    )]
    async fn collaborate_projects(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The collaboration information to be created")]
        input: collaborations::CollaborationRequestInputGQL,
    ) -> async_graphql::Result<CollaborationInviteGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        collaborations::mutate_collaborations_initiate(ctx, user, input).await
    }

    /// Accept a collaboration request between projects
    #[graphql(
        name = "collaborateAccept",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageCollaboration))"
    )]
    async fn collaborate_accept(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The collaboration ID to accept")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<CollaborationSyncGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        collaborations::mutate_collaborations_accept(ctx, user, id).await
    }

    /// Deny a collaboration request between projects
    #[graphql(
        name = "collaborateDeny",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageCollaboration))"
    )]
    async fn collaborate_deny(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The collaboration ID to deny")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<OkResponse> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        collaborations::mutate_collaborations_cancel(ctx, user, id, true).await
    }

    /// Retract a collaboration request between projects
    #[graphql(
        name = "collaborateRetract",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageCollaboration))"
    )]
    async fn collaborate_retract(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The collaboration ID to retract")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<OkResponse> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        collaborations::mutate_collaborations_cancel(ctx, user, id, false).await
    }

    /// Delete or unlink a collaboration between projects
    #[graphql(
        name = "collaborateDelete",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageCollaboration))"
    )]
    async fn collaborate_delete(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The collaboration ID target")] id: showtimes_gql_common::UlidGQL,
        #[graphql(desc = "The target project to delete or remove")]
        target: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<OkResponse> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        collaborations::mutate_collaborations_unlink(ctx, user, id, target).await
    }

    /// Delete a project from Showtimes
    #[graphql(
        name = "deleteProject",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::DeleteProjects))"
    )]
    async fn delete_project(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The project ID to delete")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<OkResponse> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        projects::mutate_projects_delete(ctx, user, id).await
    }

    /// Delete a server from Showtimes
    #[graphql(
        name = "deleteServer",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::DeleteServers))"
    )]
    async fn delete_server(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The server ID to delete")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<OkResponse> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        servers::mutate_servers_delete(ctx, user, id).await
    }

    /// Delete a RSS feed on Showtimes
    #[graphql(
        name = "deleteRssFeed",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageRSS))"
    )]
    async fn delete_rss_feed(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The RSS feed ID to delete")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<OkResponse> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        rss::mutate_rss_feed_delete(ctx, user, id).await
    }

    /// Create a session for another user.
    ///
    /// This is mainly used by other services to orchestrate Showtimes on behalf of the user.
    ///
    /// Only available for Admin users.
    #[graphql(
        name = "createSession",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::Admin, APIKeyVerify::NotAllowed)"
    )]
    async fn create_session(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The user ID to create session for")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<UserSessionGQL> {
        let loader = ctx.data_unchecked::<DataLoader<UserDataLoader>>();
        let user = loader.load_one(*id).await?.ok_or_else(|| {
            GQLError::new("User not found", GQLErrorCode::UserNotFound)
                .extend(|e| e.set("id", id.to_string()))
        })?;

        // Whoever orchestrates this asks for a new one instead of refreshing it
        accounts::create_session(ctx, &user).await
    }

    /// Add premium time to a server, on top of what it has left.
    #[graphql(
        name = "addServerPremium",
        guard = "AuthUserMinimumGuard::new(UserKindGQL::Admin)"
    )]
    async fn add_server_premium(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The server ID to give the time to")] id: showtimes_gql_common::UlidGQL,
        #[graphql(
            desc = "How much time to add. It never ends if this goes past the year 9999",
            validator(minimum = 1)
        )]
        seconds: i64,
    ) -> async_graphql::Result<ServerPremiumGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        servers::mutate_servers_premium_add(ctx, user, id, seconds).await
    }

    /// Delete a server premium status.
    #[graphql(
        name = "deleteServerPremium",
        guard = "AuthUserMinimumGuard::new(UserKindGQL::Admin)"
    )]
    async fn delete_server_premium(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The premium ID to delete")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<OkResponse> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        servers::mutate_servers_premium_delete(ctx, user, id).await
    }

    /// Give projects without a cover, or where its file is gone, the one from Anilist.
    ///
    /// Each request goes through a few projects, continue with `nextCursor` until it is `null`.
    #[graphql(
        name = "refreshCovers",
        guard = "AuthUserMinimumGuard::new(UserKindGQL::Admin)"
    )]
    async fn refresh_covers(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "Where to continue")] cursor: Option<showtimes_gql_common::UlidGQL>,
    ) -> async_graphql::Result<images::ImageRefreshGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        images::mutate_refresh_covers(ctx, user, cursor).await
    }

    /// Give servers without a picture, or where its file is gone, the one of their Discord server.
    ///
    /// Each request goes through a few servers, continue with `nextCursor` until it is `null`.
    #[graphql(
        name = "refreshServerAvatars",
        guard = "AuthUserMinimumGuard::new(UserKindGQL::Admin)"
    )]
    async fn refresh_server_avatars(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "Where to continue")] cursor: Option<showtimes_gql_common::UlidGQL>,
    ) -> async_graphql::Result<images::ImageRefreshGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        images::mutate_refresh_server_avatars(ctx, user, cursor).await
    }

    /// Give users without a picture, or where its file is gone, the one that they have on Discord.
    ///
    /// Each request goes through a few users, continue with `nextCursor` until it is `null`.
    #[graphql(
        name = "refreshUserAvatars",
        guard = "AuthUserMinimumGuard::new(UserKindGQL::Admin)"
    )]
    async fn refresh_user_avatars(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "Where to continue")] cursor: Option<showtimes_gql_common::UlidGQL>,
    ) -> async_graphql::Result<images::ImageRefreshGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        images::mutate_refresh_user_avatars(ctx, user, cursor).await
    }

    /// Tell everyone who uses the dashboard something
    #[graphql(
        name = "createNews",
        guard = "AuthUserMinimumGuard::new(UserKindGQL::Admin)"
    )]
    async fn create_news(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The news")] input: news::NewsInputGQL,
    ) -> async_graphql::Result<NewsGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();
        news::mutate_news_create(ctx, user, input).await
    }

    /// Replace news, without a link it has none afterwards. The date stays if there is no new one.
    #[graphql(
        name = "updateNews",
        guard = "AuthUserMinimumGuard::new(UserKindGQL::Admin)"
    )]
    async fn update_news(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The news ID to change")] id: showtimes_gql_common::UlidGQL,
        #[graphql(desc = "The news")] input: news::NewsInputGQL,
    ) -> async_graphql::Result<NewsGQL> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();
        news::mutate_news_update(ctx, user, id, input).await
    }

    /// Delete news
    #[graphql(
        name = "deleteNews",
        guard = "AuthUserMinimumGuard::new(UserKindGQL::Admin)"
    )]
    async fn delete_news(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The news ID to delete")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<OkResponse> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();
        news::mutate_news_delete(ctx, user, id).await
    }

    /// Preview RSS feed template or display.
    ///
    /// This uses the newest post that the server saw, or gets the feed if there is none yet. The
    /// result is `null` if the feed is empty.
    #[graphql(
        name = "previewRssFeed",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::AllowAny)"
    )]
    async fn preview_rss_feed(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The RSS feed ID to preview")] id: showtimes_gql_common::UlidGQL,
        #[graphql(desc = "What to preview, the saved display if this is left out")] input: Option<
            rss::RSSFeedDisplayPreviewInputGQL,
        >,
    ) -> async_graphql::Result<Option<RSSFeedRenderedGQL>> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        rss::mutate_rss_feed_preview(ctx, user, id, input).await
    }

    /// Preview an RSS feed that is not added yet, with the message that new feeds have.
    ///
    /// The result is `null` if the feed is empty.
    #[graphql(
        name = "previewRssUrl",
        guard = "AuthUserAndAPIKeyGuard::new(UserKindGQL::User, APIKeyVerify::Specific(APIKeyCapability::ManageRSS))"
    )]
    async fn preview_rss_url(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The server ID it would be added to")]
        server: showtimes_gql_common::UlidGQL,
        #[graphql(desc = "The RSS URL")] url: String,
    ) -> async_graphql::Result<Option<RSSFeedRenderedGQL>> {
        let user = ctx.data_unchecked::<showtimes_db::m::User>();

        rss::mutate_rss_url_preview(ctx, user, server, url).await
    }
}

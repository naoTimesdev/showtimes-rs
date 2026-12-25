//! A users models list

use async_graphql::{Object, SimpleObject};
use errors::GQLError;
use showtimes_db::m::{APIKeyCapability, UserKind};
use showtimes_db::servers::ServerFilter;
use showtimes_gql_common::{queries::ServerQueryUser, *};

use crate::common::PaginatedGQL;

use super::servers::ServerGQL;

/// The main user object
pub struct UserGQL {
    id: showtimes_shared::ulid::Ulid,
    username: String,
    kind: showtimes_db::m::UserKind,
    api_key: Vec<showtimes_db::m::APIKey>,
    registered: bool,
    email: Option<String>,
    email_verified: bool,
    has_password: bool,
    discord: Option<showtimes_db::m::DiscordUser>,
    avatar: Option<showtimes_db::m::ImageMetadata>,
    created: jiff::Timestamp,
    updated: jiff::Timestamp,
    disallow_server_fetch: bool,
    requester: Option<ServerQueryUser>,
}

/// The API key and the capabilities associated with it
#[derive(SimpleObject)]
#[graphql(name = "APIKeyDataGQL")]
pub struct APIKeyDataGQL {
    /// The API key, when you just reset or create a new API key
    ///
    /// This will be available.
    api_key: Option<APIKeyGQL>,
    /// The capabilities associated with the API key
    capabilities: Vec<APIKeyCapabilityGQL>,
}

#[Object(name = "UserGQL")]
impl UserGQL {
    /// The user's ID
    async fn id(&self) -> UlidGQL {
        self.id.into()
    }

    /// The user's username
    async fn username(&self) -> String {
        self.username.clone()
    }

    /// The user's kind
    async fn kind(&self) -> UserKindGQL {
        self.kind.into()
    }

    /// The user's API key, this will be `null` if you're not *this* user.
    async fn api_key(&self) -> Option<Vec<APIKeyDataGQL>> {
        self.is_private_visible()
            .then(|| self.api_key.iter().map(APIKeyDataGQL::from).collect())
    }

    /// The email address to log in with, this will be `null` if you're not *this* user.
    async fn email(&self) -> Option<&str> {
        self.email.as_deref().filter(|_| self.is_private_visible())
    }

    /// If the email address is verified, this will be `null` if you're not *this* user.
    async fn email_verified(&self) -> Option<bool> {
        self.is_private_visible().then_some(self.email_verified)
    }

    /// If there is a password to log in with, this will be `null` if you're not *this* user.
    async fn has_password(&self) -> Option<bool> {
        self.is_private_visible().then_some(self.has_password)
    }

    /// The connected Discord user, this will be `null` if you're not *this* user.
    async fn discord(&self, ctx: &async_graphql::Context<'_>) -> Option<DiscordUserGQL> {
        // The bot needs this for everyone, also inside of a server or project
        let is_staff = ctx
            .data_opt::<showtimes_db::m::User>()
            .is_some_and(|user| user.kind != UserKind::User);
        self.discord
            .as_ref()
            .filter(|_| is_staff || self.is_private_visible())
            .map(|discord| DiscordUserGQL {
                id: discord.id.clone(),
                username: discord.username.clone(),
                avatar: discord.avatar.clone(),
            })
    }

    /// Check if the user is registered
    async fn registered(&self) -> bool {
        self.registered
    }

    /// The passkeys to log in with, this will be `null` if you're not *this* user.
    async fn passkeys(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Option<Vec<PasskeyGQL>>> {
        if !self.is_private_visible() {
            return Ok(None);
        }
        let db = ctx.data_unchecked::<showtimes_db::DatabaseShared>();
        let passkeys = showtimes_db::passkeys::find_by_user(db, self.id)
            .await
            .db_error(GQLErrorCode::UserRequestFails)?;
        Ok(Some(passkeys.into_iter().map(PasskeyGQL::from).collect()))
    }

    /// The user's avatar
    async fn avatar(&self) -> Option<ImageMetadataGQL> {
        self.avatar.clone().map(|a| a.into())
    }

    /// The user's creation date
    async fn created(&self) -> DateTimeGQL {
        self.created.into()
    }

    /// The user's last update date
    async fn updated(&self) -> DateTimeGQL {
        self.updated.into()
    }

    /// Get the server associated with the user
    #[graphql(
        guard = "guard::AuthAPIKeyMinimumGuard::new(guard::APIKeyVerify::Specific(APIKeyCapability::QueryServers))"
    )]
    async fn servers(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "Specify server IDs to query")] ids: Option<Vec<UlidGQL>>,
        #[graphql(
            name = "perPage",
            desc = "The number of servers to return, default to 20",
            validator(minimum = 2, maximum = 100)
        )]
        per_page: Option<u32>,
        #[graphql(desc = "The cursor to start from")] cursor: Option<UlidGQL>,
        #[graphql(desc = "Sort order, default to ID_ASC")] sort: Option<SortOrderGQL>,
    ) -> async_graphql::Result<PaginatedGQL<ServerGQL>> {
        if self.disallow_server_fetch {
            return GQLError::new(
                "Servers fetch from this context is disabled to avoid looping",
                GQLErrorCode::ServerFetchDisabled,
            )
            .extend(|e| {
                e.set("id", self.id.to_string());
                e.set("root", "user");
            })
            .into();
        }

        let filter = ServerFilter {
            ids: ids.map(|ids| ids.into_iter().map(|id| *id).collect()),
            member: (self.kind == UserKind::User).then_some(self.id),
            integration: None,
        };
        let page = sort.unwrap_or_default().into_page(cursor, per_page);

        PaginatedGQL::servers(ctx, &filter, &page, self.id).await
    }
}

impl From<showtimes_db::m::User> for UserGQL {
    fn from(user: showtimes_db::m::User) -> Self {
        Self::from(&user)
    }
}

impl From<&showtimes_db::m::User> for UserGQL {
    fn from(user: &showtimes_db::m::User) -> Self {
        UserGQL {
            id: user.id,
            username: user.username.clone(),
            kind: user.kind,
            api_key: user.api_key.clone(),
            registered: user.registered,
            email: user.email.clone(),
            email_verified: user.email_verified_at.is_some(),
            has_password: user.password_hash.is_some(),
            discord: user.discord_meta.clone(),
            avatar: user.avatar.clone(),
            created: user.created,
            updated: user.updated,
            disallow_server_fetch: false,
            requester: None,
        }
    }
}

impl APIKeyDataGQL {
    /// Create a new API key data object
    pub fn new(
        api_key: showtimes_shared::APIKey,
        capabilities: Vec<showtimes_db::m::APIKeyCapability>,
    ) -> Self {
        APIKeyDataGQL {
            api_key: Some(api_key.into()),
            capabilities: capabilities.iter().map(|&c| c.into()).collect(),
        }
    }
}

impl From<showtimes_db::m::APIKey> for APIKeyDataGQL {
    fn from(key: showtimes_db::m::APIKey) -> Self {
        APIKeyDataGQL {
            api_key: match key.key {
                showtimes_db::m::APIKeyHashed::Unhashed(api_key) => Some(APIKeyGQL::from(api_key)),
                _ => None,
            },
            capabilities: key.capabilities.iter().map(|&c| c.into()).collect(),
        }
    }
}

impl From<&showtimes_db::m::APIKey> for APIKeyDataGQL {
    fn from(key: &showtimes_db::m::APIKey) -> Self {
        APIKeyDataGQL {
            api_key: match key.key {
                showtimes_db::m::APIKeyHashed::Unhashed(api_key) => Some(APIKeyGQL::from(api_key)),
                _ => None,
            },
            capabilities: key.capabilities.iter().map(|&c| c.into()).collect(),
        }
    }
}

impl UserGQL {
    /// Only the user, or someone who is more than a normal user
    fn is_private_visible(&self) -> bool {
        self.requester.is_some_and(|requester| {
            requester.id() == self.id || requester.kind() != showtimes_db::m::UserKind::User
        })
    }

    /// A GQL context for user with server fetch disabled
    pub fn with_disable_server_fetch(mut self) -> Self {
        self.disallow_server_fetch = true;
        self
    }

    /// Set the requester
    pub fn with_requester(mut self, requester: ServerQueryUser) -> Self {
        self.requester = Some(requester);
        self
    }
}

/// A user session object
#[derive(SimpleObject)]
#[graphql(name = "UserSessionGQL")]
pub struct UserSessionGQL {
    /// The user object
    user: UserGQL,
    /// The user's session token
    token: String,
    /// Refresh token for the current user session
    ///
    /// This will be available when you login or if you provide
    /// `x-refresh-token` header when you are requesting user information.
    #[graphql(name = "refreshToken")]
    refresh_token: Option<String>,
}

impl UserSessionGQL {
    /// Create a new user session
    pub fn new(user: &showtimes_db::m::User, token: impl Into<String>) -> Self {
        let gql_user = UserGQL::from(user).with_requester(user.into());

        UserSessionGQL {
            user: gql_user,
            token: token.into(),
            refresh_token: None,
        }
    }

    /// Create a new user session with refresh token
    pub fn with_refresh_token(mut self, token: impl Into<String>) -> Self {
        self.refresh_token = Some(token.into());
        self
    }
}

/// A Discord user that is connected to an account
#[derive(SimpleObject)]
#[graphql(name = "DiscordUserGQL")]
pub struct DiscordUserGQL {
    /// The Discord ID
    id: String,
    /// The username on Discord
    username: String,
    /// The hash of the avatar on Discord
    avatar: Option<String>,
}

/// Another account that will be merged, once it is confirmed
#[derive(SimpleObject)]
#[graphql(name = "AccountMergeGQL")]
pub struct AccountMergeGQL {
    /// The token for `confirmAccountMerge`, it works for 10 minutes
    token: String,
    /// The account that will be deleted. Its servers, roles and API keys move to this one
    user: UserGQL,
}

impl AccountMergeGQL {
    /// Create a new merge that waits to be confirmed
    pub fn new(token: String, user: &showtimes_db::m::User) -> Self {
        // They just logged in to it with Discord
        let user = UserGQL::from(user).with_requester(user.into());
        Self { token, user }
    }
}

/// The result of connecting a Discord user
#[derive(SimpleObject)]
#[graphql(name = "ConnectDiscordGQL")]
pub struct ConnectDiscordGQL {
    /// The current user
    user: UserGQL,
    /// Set if the Discord user has another account: nothing is connected until this is confirmed
    merge: Option<AccountMergeGQL>,
}

impl ConnectDiscordGQL {
    /// Create a new result
    pub fn new(user: UserGQL, merge: Option<AccountMergeGQL>) -> Self {
        Self { user, merge }
    }
}

/// A passkey to log in with
#[derive(SimpleObject)]
#[graphql(name = "PasskeyGQL")]
pub struct PasskeyGQL {
    /// The ID, to remove it
    id: UlidGQL,
    /// The name that the user gave it
    name: String,
    /// When it was added
    created: DateTimeGQL,
    /// When it was used to log in the last time
    #[graphql(name = "lastUsed")]
    last_used: Option<DateTimeGQL>,
}

impl From<showtimes_db::m::Passkey> for PasskeyGQL {
    fn from(passkey: showtimes_db::m::Passkey) -> Self {
        Self {
            id: passkey.id.into(),
            name: passkey.name,
            created: passkey.created.into(),
            last_used: passkey.last_used.map(DateTimeGQL::from),
        }
    }
}

/// A challenge for the passkey of a user
#[derive(SimpleObject)]
#[graphql(name = "PasskeyChallengeGQL")]
pub struct PasskeyChallengeGQL {
    /// Send this back together with the answer of the browser, it works once and for 5 minutes
    pub token: String,
    /// The options for `PublicKeyCredential.parseCreationOptionsFromJSON` or
    /// `parseRequestOptionsFromJSON` in the browser
    pub options: async_graphql::Json<serde_json::Value>,
}

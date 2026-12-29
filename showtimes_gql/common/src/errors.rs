//! A collection of errors mainly used in the GraphQL schema to return as code.

#[allow(
    clippy::disallowed_types,
    reason = "Allow import since this is used to extend it again later in here."
)]
use async_graphql::{Error, ErrorExtensions};

/// A trait for extending GraphQL errors with additional information.
///
/// This trait provides a method to enhance error reporting in GraphQL responses
/// by adding custom error codes and extension values.
///
/// # Type Parameters
///
/// * `T`: The success type of the result.
/// * `E`: The error type, which must implement [`std::fmt::Display`] and [`std::error::Error`].
pub trait GQLErrorExt<T, E> {
    /// Extends the error with a custom error code and additional extension values.
    ///
    /// # Arguments
    ///
    /// * `code`: The custom [`GQLError`] code to be associated with this error.
    /// * `f`: A closure that modifies the error extension values.
    ///
    /// # Returns
    ///
    /// An [`async_graphql::Result`] with the extended error information.
    ///
    /// # Type Constraints
    ///
    /// * `F`: A closure that takes a mutable reference to [`async_graphql::ErrorExtensionValues`].
    /// * `E`: Must implement [`std::fmt::Display`] and [`std::error::Error`].
    fn extend_error<F>(self, code: GQLErrorCode, f: F) -> async_graphql::Result<T>
    where
        F: FnOnce(&mut async_graphql::ErrorExtensionValues),
        E: std::fmt::Display;
}

impl<T, E> GQLErrorExt<T, E> for Result<T, E>
where
    E: std::fmt::Display + std::error::Error,
{
    fn extend_error<F>(self, code: GQLErrorCode, f: F) -> async_graphql::Result<T>
    where
        F: FnOnce(&mut async_graphql::ErrorExtensionValues),
        E: std::fmt::Display,
    {
        self.map_err(|err| {
            err.extend_with(|_, e| {
                f(e);
                e.set("reason", code);
                e.set("code", code.code());
            })
        })
    }
}

/// The trait to turn a database error into something safe to show.
///
/// The details only go to the log, since they can contain names and values from the database.
pub trait DbErrorExt<T> {
    /// Use this error code, and hide what went wrong
    fn db_error(self, code: GQLErrorCode) -> async_graphql::Result<T>;
}

impl<T> DbErrorExt<T> for showtimes_db::sqlx::Result<T> {
    fn db_error(self, code: GQLErrorCode) -> async_graphql::Result<T> {
        self.map_err(|err| {
            tracing::error!("Database error ({}): {err}", code.to_name());
            GQLError::new("The database could not complete this request", code).build()
        })
    }
}

/// A collection of errors code that can be used in the GraphQL schema
#[derive(Debug, Clone, Copy, showtimes_derive::EnumName)]
#[enum_name(rename_all = "snake_case")]
#[repr(u32)]
pub enum GQLErrorCode {
    // --> Common error
    /// An unknown error occurred
    UnknownError = 100,
    /// An unauthorized user
    Unauthorized = 101,
    /// An invalid request
    InvalidRequest = 102,
    /// Missing required field
    MissingRequiredField = 103,
    /// No modification to be done because of missing field
    MissingModification = 104,
    /// Too many attempts in a short time
    TooManyRequests = 105,
    /// The captcha is missing, wrong, expired or was used already
    CaptchaFailed = 106,
    /// The captcha cannot be checked right now
    CaptchaUnavailable = 107,
    /// I/O error
    IOError = 110,
    /// Image upload error
    ImageUploadError = 120,
    /// Image delete error
    ImageDeleteError = 121,
    /// Image folder delete error
    ImageBulkDeleteError = 122,
    /// Invalid token provided
    InvalidToken = 130,
    /// Expired token provided
    ExpiredToken = 131,
    /// API key cannot be found or matched in the user list
    APIKeyNotFound = 132,
    /// API key cannot be used because of missing capability
    APIKeyMissingCapability = 133,
    /// API key is not allowed to be used
    APIKeyNotAllowed = 134,
    /// Internal server error
    InternalServerError = 140,

    // --> Event related
    /// Failed to advance or request next batch of events
    EventAdvanceFailure = 200,
    /// Failed to advance or request next batch of RSS events
    EventRSSAdvanceFailure = 201,

    // --> Task scheduler related
    /// Failed when requesting task scheduler
    TaskSchedulerError = 300,

    // --> Integration related
    /// Common integration error
    IntegrationError = 400,
    /// Integration not found
    IntegrationNotFound = 401,
    /// Integration already exists
    IntegrationAlreadyExists = 402,
    /// Integration is disabled for this action
    IntegrationDisabled = 403,
    /// Integration requires the original ID for updating
    IntegrationMissingOriginal = 404,

    // --> Parse related
    /// A common parsing error
    ParseError = 500,
    /// Failed to parse ULID
    ParseUlidError = 501,
    /// Failed to parse API key
    ParseAPIKeyError = 502,

    // --> Other sesison related handling
    /// Common error related to Session
    SessionError = 600,
    /// Failed to create new session
    SessionCreateError = 601,
    /// Failed to delete session
    SessionDeleteError = 602,
    /// Failed to exchange login token with Discord
    SessionExchangeError = 610,
    /// Failed to get user info from Discord
    SessionUserInfoError = 611,
    /// Failed to store session to database
    SessionStoreError = 620,
    /// Failed to store refresh session to database
    SessionRefreshStoreError = 621,

    // --> User related
    /// Failed when requesting user
    UserRequestFails = 1000,
    /// User not found in database
    UserNotFound = 1001,
    /// User already exists
    UserAlreadyExists = 1002,
    /// Invalid user audience when authenticating
    UserInvalidAudience = 1003,
    /// Unauthorized action is attempted
    UserUnauthorized = 1004,
    /// Insufficient privilege for user
    UserInsufficientPrivilege = 1005,
    /// User is owner and cannot be modified or do anything "user"-like
    UserSuperuserMode = 1006,
    /// Invalid signature when authenticating
    UserInvalidSignature = 1007,
    /// Failed to create user
    UserCreateError = 1010,
    /// Failed to update user
    UserUpdateError = 1012,
    /// Failed to delete user
    UserDeleteError = 1014,
    /// Failed to create event and store it to database
    UserEventCreateError = 1016,
    /// The email or the password is wrong
    UserWrongCredentials = 1020,
    /// Discord login with the email of another account: log in there, then connect Discord
    UserConnectDiscordFirst = 1021,
    /// Another Discord user is connected to this account
    UserDiscordConnected = 1022,
    /// The Discord user belongs to an account with a password
    UserDiscordTaken = 1023,
    /// The server has no configuration to send emails
    EmailNotAvailable = 1024,
    /// The server has no configuration for passkeys
    PasskeyNotAvailable = 1025,
    /// The passkey is unknown or was refused
    PasskeyRefused = 1026,
    /// Discord has to be connected, or signed in with again, to ask it something
    UserDiscordLoginNeeded = 1027,
    /// Only the owner of a Discord server can do this
    UserNotDiscordOwner = 1028,
    /// The user still owns a server, which would be left without an owner
    UserOwnsServer = 1029,

    // --> Server related
    /// Failed when requesting server
    ServerRequestFails = 2000,
    /// Server not found in database
    ServerNotFound = 2001,
    /// Server already exists
    ServerAlreadyExists = 2002,
    /// Failed to create server
    ServerCreateError = 2010,
    /// Failed to update server
    ServerUpdateError = 2012,
    /// Failed to delete server
    ServerDeleteError = 2014,
    /// Server fetch disabled
    ServerFetchDisabled = 2020,

    /// Failed when requesting server premium info
    ServerPremiumRequestFails = 2100,
    /// Server premium not found in database
    ServerPremiumNotFound = 2101,
    /// Server premium already exists
    ServerPremiumAlreadyExists = 2102,
    /// Failed to create server premium data
    ServerPremiumCreateError = 2110,
    /// Failed to update server premium data
    ServerPremiumUpdateError = 2111,
    /// Failed to delete server premium data
    ServerPremiumDeleteError = 2112,

    // --> Project related
    /// Failed when requesting project
    ProjectRequestFails = 3000,
    /// Project not found in database
    ProjectNotFound = 3001,
    /// Project already exists
    ProjectAlreadyExists = 3002,
    /// Project has invalid owner
    ProjectInvalidOwner = 3003,
    /// Project is archived, (almost) no action can be done.
    ProjectArchived = 3004,
    /// Project role does not exist
    ProjectRoleNotFound = 3005,
    /// Project progress is empty
    ProjectEmptyProgress = 3006,
    /// Project has a role with this key already
    ProjectRoleExists = 3007,
    /// Failed to create project
    ProjectCreateError = 3010,
    /// Failed to update project
    ProjectUpdateError = 3012,
    /// Failed to delete project
    ProjectDeleteError = 3014,
    /// Project fetch disabled
    ProjectFetchDisabled = 3020,
    /// Project init failed
    ProjectInitError = 3021,

    // --> Server collab sync related
    /// Failed when requesting server collab
    ServerSyncRequestFails = 4000,
    /// Server collab not found in database
    ServerSyncNotFound = 4001,
    /// Server collab already exists
    ServerSyncAlreadyExists = 4002,
    /// Failed to create server collab
    ServerSyncCreateError = 4010,
    /// Failed to update server collab
    ServerSyncUpdateError = 4012,
    /// Failed to delete server collab
    ServerSyncDeleteError = 4014,

    // --> Server collab ivite related
    /// Failed when requesting server collab invite
    ServerInviteRequestFails = 5000,
    /// Server collab invite not found in database
    ServerInviteNotFound = 5001,
    /// Server collab invite already exists
    ServerInviteAlreadyExists = 5002,
    /// Failed to update create collab invite
    ServerInviteCreateError = 5010,
    /// Failed to update server collab invite
    ServerInviteUpdateError = 5012,
    /// Failed to delete server collab invite
    ServerInviteDeleteError = 5014,

    // -> Metadata related
    /// Generic metadata error
    MetadataError = 6000,
    /// Unknown metadata source/provider
    MetadataUnknownSource = 6001,
    /// Failed to build client for metadata
    MetadataClientError = 6002,
    /// Failed to fetch poster from metadata
    MetadataPosterError = 6003,
    /// Failed when requesting metadata for Anilist
    MetadataAnilistRequestError = 6010,
    /// Failed when requesting metadata for TMDb
    #[enum_name(rename = "metadata_tmdb_request_error")]
    MetadataTMDbRequestError = 6011,
    /// Failed when requesting metadata for VNDB
    #[enum_name(rename = "metadata_vndb_request_error")]
    MetadataVNDBRequestError = 6012,
    /// Invalid ID for Anilist metadata
    MetadataAnilistInvalidId = 6020,
    /// Invalid ID for TMDb metadata
    #[enum_name(rename = "metadata_tmdb_invalid_id")]
    MetadataTMDbInvalidId = 6021,
    /// Invalid ID for VNDB metadata
    #[enum_name(rename = "metadata_vndb_invalid_id")]
    MetadataVNDBInvalidId = 6022,
    /// Metadata no episodes found
    MetadataNoEpisodesFound = 6030,
    /// Metadata unable to parse date/fuzzy date
    MetadataUnableToParseDate = 6031,
    /// Metadata no start date
    MetadataNoStartDate = 6032,

    // -> RSS related
    /// Failed when requesting RSS feed
    RSSFeedRequestFails = 7000,
    /// RSS feed not found in database
    RSSFeedNotFound = 7001,
    /// RSS feed already exists
    RSSFeedAlreadyExists = 7002,
    /// Failed when requesting RSS latest entries
    RSSFeedLatestRequestFails = 7003,
    /// Failed to create RSS feed
    RSSFeedCreateError = 7010,
    /// Failed to update RSS feed
    RSSFeedUpdateError = 7012,
    /// Failed to delete RSS feed
    RSSFeedDeleteError = 7014,
    /// Failed to render RSS feed message
    RSSFeedRenderError = 7020,
    /// Failed to fetch RSS feed
    RSSFeedFetchError = 7021,
    /// RSS feed is not a valid RSS feed
    RSSFeedInvalidFeed = 7022,
    /// RSS feed URL is invalid
    RSSFeedInvalidURL = 7023,
    /// RSS feed limit reached
    RSSFeedLimitReached = 7024,

    // -> News related
    /// Failed when requesting news
    NewsRequestFails = 8000,
    /// News not found in database
    NewsNotFound = 8001,
    /// News without a title
    NewsEmpty = 8003,
    /// Failed to create news
    NewsCreateError = 8010,
    /// Failed to update news
    NewsUpdateError = 8012,
    /// Failed to delete news
    NewsDeleteError = 8014,
}

impl GQLErrorCode {
    /// Get the error code
    pub fn code(&self) -> u32 {
        *self as u32
    }
}

impl From<GQLErrorCode> for async_graphql::Value {
    fn from(value: GQLErrorCode) -> Self {
        async_graphql::Value::String(value.to_name().to_string())
    }
}

/// The error wrapping [`Error`]
///
/// This is a builder to help make a proper error extension result for the API.
#[derive(Clone)]
pub struct GQLError {
    message: String,
    code: GQLErrorCode,
    extensions: async_graphql::ErrorExtensionValues,
}

impl GQLError {
    /// Create a new [`GQLError`]
    pub fn new(message: impl Into<String>, code: GQLErrorCode) -> Self {
        Self {
            message: message.into(),
            code,
            extensions: async_graphql::ErrorExtensionValues::default(),
        }
    }

    /// Set the error code
    pub fn code(mut self, code: GQLErrorCode) -> Self {
        self.code = code;
        self
    }

    /// Extend the extensions with a closure
    ///
    /// You can set anything you want in the [`async_graphql::ErrorExtensionValues`].
    ///
    /// # Note
    /// * You will be unable to replace `code` and `reason` fields.
    pub fn extend(mut self, f: impl FnOnce(&mut async_graphql::ErrorExtensionValues)) -> Self {
        f(&mut self.extensions);
        self
    }

    /// Build the [`Error`]
    pub fn build(mut self) -> Error {
        let mut errors = Error::new(self.message);
        self.extensions.set("code", self.code.code());
        self.extensions.set("reason", self.code);
        errors.extensions = Some(self.extensions);
        errors
    }
}

impl From<GQLError> for Error {
    fn from(value: GQLError) -> Self {
        value.build()
    }
}

impl<T> From<GQLError> for async_graphql::Result<T> {
    fn from(value: GQLError) -> Self {
        Err(value.build())
    }
}

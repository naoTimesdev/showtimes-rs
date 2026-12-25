use std::sync::Arc;

pub type StorageShared = Arc<showtimes_fs::FsPool>;
pub type SharedShowtimesState = Arc<ShowtimesState>;

pub struct ShowtimesState {
    /// The `showtimes_db` database
    pub db: showtimes_db::DatabaseShared,
    /// Storage handler
    pub storage: StorageShared,
    /// Configuration
    pub config: Arc<showtimes_shared::Config>,
    /// The GraphQL request schema
    pub schema: crate::routes::graphql::ShowtimesGQLSchema,
    /// The redis session handler
    pub session: showtimes_session::manager::SharedSessionManager,
    /// Where the UI is, only it may use the login cookies
    pub ui_origin: axum::http::HeaderValue,
    /// The JWT session key encoder/decoder
    pub jwt: showtimes_session::SharedSigner,
    /// The Discord client for logins
    pub discord: Arc<showtimes_session::oauth2::discord::DiscordClient>,
    /// The redis RSS manager handler
    pub rss_manager: showtimes_rss::manager::SharedRSSManager,
}

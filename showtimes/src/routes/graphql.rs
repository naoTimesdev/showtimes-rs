use std::{
    net::{IpAddr, Ipv6Addr, SocketAddr},
    sync::{Arc, OnceLock},
};

use async_graphql_axum::{GraphQLProtocol, GraphQLRequest, GraphQLResponse, GraphQLWebSocket};
use aws_lc_rs::{
    constant_time::verify_slices_are_equal,
    digest::{SHA256, digest},
};
use axum::{
    extract::{ConnectInfo, State, WebSocketUpgrade},
    http::{
        HeaderMap, HeaderValue,
        header::{COOKIE, ORIGIN, SET_COOKIE},
    },
    response::{Html, IntoResponse, Response},
};
use showtimes_db::{DatabaseShared, m::User, users};
use showtimes_gql_common::{
    ALL_WEBSOCKET_PROTOCOLS, ClientIp, Data as GQLData, DbErrorExt, Error, GQLErrorCode,
    GQLErrorExt, GQLResponse, Result as GQLResult, SchemaBuilder, cookies::LoginCookies,
    data_loader, errors::GQLError,
};
use showtimes_gql_mutations::MutationRoot;
use showtimes_gql_queries::QueryRoot;
use showtimes_gql_subscriptions::SubscriptionRoot;
use showtimes_session::{
    ShowtimesAudience, ShowtimesUserSession,
    manager::{SessionError, SessionKind},
};
use showtimes_shared::{Config, ulid::Ulid};

use crate::state::{SharedShowtimesState, ShowtimesState};

/// The main schema for our GraphQL server.
///
/// Wraps [`QueryRoot`], [`MutationRoot`], and [`SubscriptionRoot`] types.
pub type ShowtimesGQLSchema =
    showtimes_gql_common::Schema<QueryRoot, MutationRoot, SubscriptionRoot>;
pub const GRAPHQL_ROUTE: &str = "/graphql";
pub const GRAPHQL_WS_ROUTE: &str = "/graphql/ws";

static STUBBED_OWNER: OnceLock<User> = OnceLock::new();
static GRAPHQL_SDL: OnceLock<String> = OnceLock::new();

/// Start building the GraphQL schema.
///
/// Everything that is the same for each request belongs in here.
pub fn create_schema(
    db_pool: &DatabaseShared,
) -> SchemaBuilder<QueryRoot, MutationRoot, SubscriptionRoot> {
    showtimes_gql_common::Schema::build(QueryRoot, MutationRoot, SubscriptionRoot)
        .data(db_pool.clone())
        .data(data_loader::start(data_loader::UserDataLoader::new(
            db_pool,
        )))
        .data(data_loader::start(data_loader::ProjectDataLoader::new(
            db_pool,
        )))
        .data(data_loader::start(data_loader::ServerDataLoader::new(
            db_pool,
        )))
        .data(data_loader::start(data_loader::ServerSyncLoader::new(
            db_pool,
        )))
        .data(data_loader::start(data_loader::ServerInviteLoader::new(
            db_pool,
        )))
        .data(data_loader::start(data_loader::RSSFeedLoader::new(db_pool)))
        .data(data_loader::start(data_loader::ServerPremiumLoader::new(
            db_pool,
        )))
}

pub async fn graphql_sdl(State(state): State<SharedShowtimesState>) -> impl IntoResponse {
    // Cache the SDL since it only change between compilation
    let sdl_data = GRAPHQL_SDL.get_or_init(|| state.schema.sdl());

    // Return the SDL as plain text
    let mut headers = HeaderMap::new();
    headers.insert("Content-Type", "text/plain".parse().unwrap());
    (headers, sdl_data.clone())
}

pub async fn graphql_playground() -> impl IntoResponse {
    Html(include_str!("../../assets/graphiql.html"))
}

/// Check for the master key, in the same time for every wrong token
fn is_master_key(token: &str, config: &Config) -> bool {
    // The comparison returns early for another length, hashes always have the same one
    let [token, expected] = [token, &config.master_key].map(|key| digest(&SHA256, key.as_bytes()));
    verify_slices_are_equal(token.as_ref(), expected.as_ref()).is_ok()
}

fn get_token_or_bearer(headers: &HeaderMap, config: &Config) -> Option<(SessionKind, String)> {
    headers.get("Authorization").and_then(|value| {
        value.to_str().ok().and_then(|value| {
            if value.starts_with("Bearer ") {
                value
                    .strip_prefix("Bearer ")
                    .map(|token| (SessionKind::Bearer, token.to_string()))
            } else if value.starts_with("Token ") {
                value.strip_prefix("Token ").map(|token| {
                    if is_master_key(token, config) {
                        (SessionKind::MasterKey, token.to_string())
                    } else {
                        (SessionKind::APIKey, token.to_string())
                    }
                })
            } else {
                None
            }
        })
    })
}

/// Remember that this user is active, nobody has to know if that fails
async fn seen(db: &DatabaseShared, user: User) -> User {
    if let Err(err) = users::set_active(db, &user).await {
        tracing::warn!("Failed to save when {} was active: {err}", user.id);
    }
    user
}

/// Get the user that a service with the master key acts for.
///
/// The header is either `ID <ULID>` or `Discord <Discord ID>`. Someone unknown is a user without
/// any access, and a header that makes no sense is refused: it must never fall back to the Owner.
async fn load_orchestrated_user(db: &DatabaseShared, header: &HeaderValue) -> GQLResult<User> {
    let header = header.to_str().ok().and_then(|h| h.split_once(' '));
    match header {
        Some(("ID", id)) => {
            let id = Ulid::from_string(id).extend_error(GQLErrorCode::ParseUlidError, |_| {})?;
            let user = users::find_by_ids(db, &[id])
                .await
                .db_error(GQLErrorCode::UserRequestFails)?
                .pop();
            Ok(match user {
                Some(user) => seen(db, user).await,
                None => User::stub_with_id(id),
            })
        }
        Some(("Discord", id)) if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) => {
            let user = users::find_by_discord_ids(db, &[id.to_string()])
                .await
                .db_error(GQLErrorCode::UserRequestFails)?
                .pop();
            Ok(match user {
                Some(user) => seen(db, user).await,
                None => User::stub_with_discord_id(id),
            })
        }
        _ => GQLError::new(
            "Invalid X-Orchestrator header",
            GQLErrorCode::InvalidRequest,
        )
        .into(),
    }
}

/// Get the user behind a session
async fn load_user(state: &ShowtimesState, session: &ShowtimesUserSession) -> GQLResult<User> {
    let metadata = session.get_claims().get_metadata();
    let user = match session.get_claims().get_audience() {
        ShowtimesAudience::User => {
            let id =
                Ulid::from_string(metadata).extend_error(GQLErrorCode::ParseUlidError, |_| {})?;
            users::find_by_ids(&state.db, &[id]).await
        }
        ShowtimesAudience::APIKey => {
            let key = showtimes_shared::APIKey::from_string(metadata)
                .extend_error(GQLErrorCode::ParseAPIKeyError, |_| {})?;
            users::find_by_api_keys(&state.db, &[key]).await
        }
        ShowtimesAudience::MasterKey => {
            return Ok(STUBBED_OWNER.get_or_init(User::stub_owner).clone());
        }
        _ => {
            return GQLError::new(
                "Invalid audience type for this session",
                GQLErrorCode::UserInvalidAudience,
            )
            .into();
        }
    };

    match user.db_error(GQLErrorCode::UserRequestFails)?.pop() {
        Some(user) => Ok(seen(&state.db, user).await),
        None => GQLError::new("User not found", GQLErrorCode::UserNotFound).into(),
    }
}

/// Get the user that makes this request
async fn load_request_user(
    state: &ShowtimesState,
    session: &ShowtimesUserSession,
    headers: &HeaderMap,
) -> GQLResult<User> {
    match headers.get("x-orchestrator") {
        None => load_user(state, session).await,
        Some(header) if session.get_claims().get_audience() == ShowtimesAudience::MasterKey => {
            load_orchestrated_user(&state.db, header).await
        }
        Some(_) => GQLError::new(
            "X-Orchestrator needs the master key",
            GQLErrorCode::UserInsufficientPrivilege,
        )
        .into(),
    }
}

/// The address to limit login attempts by
fn client_ip(peer: SocketAddr, headers: &HeaderMap, trusted_proxy: bool) -> ClientIp {
    // Clients can send this header too, only the last entry is from our proxy
    let forwarded = headers
        .get_all("x-forwarded-for")
        .iter()
        .next_back()
        .filter(|_| trusted_proxy)
        .and_then(|value| value.to_str().ok()?.rsplit(',').next()?.trim().parse().ok());
    let ip: IpAddr = forwarded.unwrap_or(peer.ip()).to_canonical();
    ClientIp(match ip {
        IpAddr::V4(ip) => ip.to_string(),
        // One person has a whole /64 of these
        IpAddr::V6(ip) => Ipv6Addr::from_bits(ip.to_bits() >> 64 << 64).to_string(),
    })
}

/// The main GraphQL handler
///
/// This handler will handle all GraphQL requests, it will also handle the authentication
pub async fn graphql_handler(
    State(state): State<SharedShowtimesState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    req: GraphQLRequest,
) -> GraphQLResponse {
    let ip = client_ip(peer, &headers, state.config.trusted_proxy);
    let mut req = req.into_inner().data(ip);

    let mut refreshed = None;
    if let Some((kind, token)) = get_token_or_bearer(&headers, &state.config) {
        match state.session.get_session(token, kind).await {
            Ok(session) => match load_request_user(&state, &session, &headers).await {
                Ok(user) => req = req.data(session).data(user),
                Err(err) => return error_response(err),
            },
            Err(err) => {
                tracing::error!("Error getting session: {err}");
            }
        }
    } else if let Some(cookies) = login_cookies(&headers, &state.ui_origin) {
        let session = match &cookies.session {
            Some(token) => state.session.get_session(token, SessionKind::Bearer).await,
            None => Err(SessionError::SessionNotFound),
        };
        let session = match (session, &cookies.refresh) {
            (Ok(session), _) => Some(session),
            (Err(_), Some(refresh_token)) => {
                let session = refresh_session(&state, refresh_token).await;
                refreshed = session
                    .as_ref()
                    .map(|s| cookies.save_session(s.get_token()));
                session
            }
            (Err(_), None) => None,
        };
        if let Some(session) = session {
            match load_user(&state, &session).await {
                Ok(user) => req = req.data(session).data(user),
                // Nobody can remove these cookies by hand, so the user has to be able to log in again
                Err(err) => tracing::warn!("Ignored a login cookie: {}", err.message),
            }
        }
        req = req.data(cookies);
    }

    let mut resp = state.schema.execute(req).await;
    // A login or logout in this request sets its own cookies
    if let Some(cookie) = refreshed
        && !resp.http_headers.contains_key(SET_COOKIE)
        && let Ok(cookie) = HeaderValue::from_str(&cookie)
    {
        resp.http_headers.append(SET_COOKIE, cookie);
    }

    resp.into()
}

/// The login cookies, if the UI made this request.
///
/// Browsers also send them along with requests of other sites, but they always tell where a POST
/// request comes from.
fn login_cookies(headers: &HeaderMap, ui_origin: &HeaderValue) -> Option<LoginCookies> {
    let secure = ui_origin.as_bytes().starts_with(b"https:");
    let cookies = headers.get_all(COOKIE).iter();
    (headers.get(ORIGIN) == Some(ui_origin))
        .then(|| LoginCookies::new(cookies.filter_map(|value| value.to_str().ok()), secure))
}

/// Replace the session that belongs to this refresh token with a new one
async fn refresh_session(
    state: &ShowtimesState,
    refresh_token: &str,
) -> Option<ShowtimesUserSession> {
    let refresh = async {
        state.session.get_refresh_session(refresh_token).await?;
        let session = showtimes_session::refresh_session(
            refresh_token,
            &state.jwt,
            state.config.jwt.get_expiration() as i64,
        )?;
        let token = session.get_token();
        state
            .session
            .set_session(token, session.get_claims())
            .await?;
        state
            .session
            .set_refresh_session(refresh_token, token)
            .await?;
        color_eyre::Result::<_>::Ok(session)
    };
    refresh
        .await
        .inspect_err(|err| tracing::warn!("A session was not refreshed: {err}"))
        .ok()
}

/// Websocket handler for GraphQL
///
/// This Websocket handler use both `graphql-ws` and `graphql-transport-ws` protocols.
/// The handler will always need a token/session since all request is authenticated only.
pub async fn graphql_ws_handler(
    State(state): State<SharedShowtimesState>,
    headers: HeaderMap,
    protocol: GraphQLProtocol,
    websocket: WebSocketUpgrade,
) -> Response {
    websocket
        .protocols(ALL_WEBSOCKET_PROTOCOLS)
        .on_upgrade(move |stream| {
            GraphQLWebSocket::new(stream, state.schema.clone(), protocol)
                .on_connection_init(move |value| on_ws_init(Arc::clone(&state), headers, value))
                .serve()
        })
}

async fn on_ws_init(
    state: SharedShowtimesState,
    headers: HeaderMap,
    value: serde_json::Value,
) -> GQLResult<GQLData> {
    // Browsers cannot set headers on a websocket, so the token can also be in the payload
    let from_payload = value.get("token").and_then(|token| token.as_str());
    let credentials = match from_payload {
        Some(token) if is_master_key(token, &state.config) => {
            Some((SessionKind::MasterKey, token.to_string()))
        }
        Some(token) if showtimes_shared::APIKey::from_string(token).is_ok() => {
            Some((SessionKind::APIKey, token.to_string()))
        }
        Some(token) => Some((SessionKind::Bearer, token.to_string())),
        None => get_token_or_bearer(&headers, &state.config),
    };
    let Some((kind, token)) = credentials else {
        // Close/deny the connection
        return GQLError::new(
            "No token found in payload or header",
            GQLErrorCode::Unauthorized,
        )
        .into();
    };

    let session = state
        .session
        .get_session(token, kind)
        .await
        .extend_error(GQLErrorCode::InvalidToken, |_| {})?;
    let user = load_request_user(&state, &session, &headers).await?;

    let mut data = GQLData::default();
    data.insert(session);
    data.insert(user);
    Ok(data)
}

fn error_response(error: Error) -> GraphQLResponse {
    GQLResponse::from_errors(vec![error.into_server_error(Default::default())]).into()
}

#[cfg(test)]
mod tests {
    use axum::http::header::AUTHORIZATION;

    use super::*;

    #[test]
    fn only_the_whole_master_key_is_accepted() {
        let example = include_str!("../../../config.toml.example");
        let config: Config = toml::from_str(example).unwrap();
        let kind = |value: &str| {
            let headers = HeaderMap::from_iter([(AUTHORIZATION, value.parse().unwrap())]);
            get_token_or_bearer(&headers, &config).map(|(kind, _)| kind)
        };
        assert!(matches!(
            kind("Token masterkey"),
            Some(SessionKind::MasterKey)
        ));
        for wrong in ["", "masterke", "masterkez", "masterkey1", "Masterkey"] {
            let found = kind(&format!("Token {wrong}"));
            assert!(matches!(found, Some(SessionKind::APIKey)), "{wrong}");
        }
        assert!(matches!(
            kind("Bearer masterkey"),
            Some(SessionKind::Bearer)
        ));
    }

    #[test]
    fn only_the_ui_can_use_the_login_cookies() {
        let ui = HeaderValue::from_static("https://panel.example.com");
        let mut headers = HeaderMap::new();
        headers.insert(COOKIE, "__Host-naotimes-session=abc".parse().unwrap());
        // Something that is not a browser, or an old one
        assert!(login_cookies(&headers, &ui).is_none());
        for other in [
            "https://evil.example.com",
            "https://panel.example.com.evil.test",
            "http://panel.example.com",
            "https://panel.example.com:8443",
            "null",
        ] {
            headers.insert(ORIGIN, other.parse().unwrap());
            assert!(login_cookies(&headers, &ui).is_none(), "{other}");
        }
        headers.insert(ORIGIN, ui.clone());
        let cookies = login_cookies(&headers, &ui).unwrap();
        assert_eq!(cookies.session.as_deref(), Some("abc"));
    }

    #[test]
    fn test_client_ip() {
        let mut headers = HeaderMap::new();
        let peer = "10.0.0.1:1234".parse().unwrap();
        assert_eq!(client_ip(peer, &headers, true).0, "10.0.0.1");
        headers.append("x-forwarded-for", "1.1.1.1, 2.2.2.2".parse().unwrap());
        assert_eq!(client_ip(peer, &headers, true).0, "2.2.2.2");
        assert_eq!(client_ip(peer, &headers, false).0, "10.0.0.1");
        headers.append("x-forwarded-for", "2001:db8::1:2:3:4".parse().unwrap());
        assert_eq!(client_ip(peer, &headers, true).0, "2001:db8::");
        headers.append("x-forwarded-for", "nonsense".parse().unwrap());
        assert_eq!(client_ip(peer, &headers, true).0, "10.0.0.1");
    }

    #[tokio::test]
    async fn type_names_are_written_out() {
        let db = showtimes_db::sqlx::PgPool::connect_lazy("postgres://localhost").unwrap();
        let schema = super::create_schema(&db).finish().sdl();
        assert!(schema.contains("scalar UlidGQL"));
        // The library makes this from a name with GQL, so the type needs `name = "..."`
        let wrong: Vec<_> = schema.lines().filter(|l| l.contains("Gql")).collect();
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}

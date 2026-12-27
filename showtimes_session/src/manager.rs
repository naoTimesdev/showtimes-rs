//! The manager for session, powered via Redis/Valkey

use std::sync::Arc;

use base64::{Engine, prelude::BASE64_STANDARD};
use redis::AsyncCommands;
use redis::RedisResult;
use serde::{Serialize, de::DeserializeOwned};
use showtimes_shared::ulid::Ulid;

use super::{
    SessionErrorKind, ShowtimesAudience, ShowtimesRefreshSession, ShowtimesUserClaims,
    ShowtimesUserSession, verify_refresh_session, verify_session,
};

/// The shared [`SessionManager`] instance for the showtimes service.
///
/// Can be used between threads safely.
pub type SharedSessionManager = Arc<SessionManager>;
// Tokens are only stored as a hash, so nobody can log in with what is in Valkey
const SESSION_MANAGER: &str = "showtimes:session:hashed";
const SESSION_REFRESH_MANAGER: &str = "showtimes:session:refresh:hashed";
/// From before that, with the tokens themselves
const OLD_SESSIONS: [&str; 2] = ["showtimes:session", "showtimes:session:refresh"];
const SESSION_ENDED: &str = "showtimes:session:ended";

/// The form that a token is stored in. The tokens are random or signed, so they cannot be guessed
/// from this.
fn hash_token(token: &str) -> String {
    let hash = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, token.as_bytes());
    format!("sha256:{}", BASE64_STANDARD.encode(hash))
}

/// What a single-use token is for
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    /// Prove that an email address belongs to the user
    VerifyEmail,
    /// Choose a new password
    ResetPassword,
    /// Merge another account into this one
    MergeAccount,
    /// Create a passkey, with the challenge that was sent
    AddPasskey,
    /// Create a new account with a passkey only
    SignupPasskey,
    /// Log in with a passkey. Nobody knows yet who it is, so this is for a random ID
    LoginPasskey,
}

impl TokenKind {
    fn key(&self, user: Ulid) -> String {
        let name = match self {
            Self::VerifyEmail => "verify-email",
            Self::ResetPassword => "reset-password",
            Self::MergeAccount => "merge-account",
            Self::AddPasskey => "add-passkey",
            Self::SignupPasskey => "signup-passkey",
            Self::LoginPasskey => "login-passkey",
        };
        format!("showtimes:token:{name}:{user}")
    }

    fn lifetime(&self) -> u64 {
        match self {
            Self::VerifyEmail => 24 * 60 * 60,
            Self::ResetPassword => 60 * 60,
            Self::MergeAccount => 10 * 60,
            Self::AddPasskey | Self::SignupPasskey | Self::LoginPasskey => 5 * 60,
        }
    }
}

/// Redis-managed session state for the showtimes service.
#[derive(Clone)]
pub struct SessionManager {
    connection: redis::aio::ConnectionManager,
    signer: Arc<crate::signer::Signer>,
}

/// The kind of session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    /// Bearer type, a.k.a using OAuth2 token
    Bearer,
    /// API key authentication
    APIKey,
    /// Master key authentication, set via config file
    MasterKey,
}

/// Error type for session manager.
#[derive(Debug)]
pub enum SessionError {
    /// The session is invalid.
    InvalidSession,
    /// The session has invalid signature.
    InvalidSignature,
    /// The session has invalid format
    InvalidSessionFormat,
    /// The session is expired.
    ExpiredSession,
    /// Session not found
    SessionNotFound,
    /// An error from redis
    RedisError(redis::RedisError),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSession => write!(f, "Invalid session"),
            Self::InvalidSignature => write!(f, "Invalid signature"),
            Self::InvalidSessionFormat => write!(f, "Invalid session format"),
            Self::ExpiredSession => write!(f, "Expired session"),
            Self::SessionNotFound => write!(f, "Session not found"),
            Self::RedisError(e) => write!(f, "Redis error: {e}"),
        }
    }
}

impl std::error::Error for SessionError {}

impl From<SessionKind> for ShowtimesAudience {
    fn from(value: SessionKind) -> Self {
        match value {
            SessionKind::Bearer => ShowtimesAudience::User,
            SessionKind::APIKey => ShowtimesAudience::APIKey,
            SessionKind::MasterKey => ShowtimesAudience::MasterKey,
        }
    }
}

impl SessionManager {
    /// Create a new session manager.
    pub async fn new(
        client: &Arc<redis::Client>,
        signer: &Arc<crate::signer::Signer>,
    ) -> RedisResult<Self> {
        // Connects right away, and again by itself whenever the connection is lost
        let mut connection = client.get_connection_manager().await?;
        let () = connection.del(&OLD_SESSIONS).await?;

        Ok(Self {
            connection,
            signer: signer.clone(),
        })
    }

    /// Get reference to the internal [`crate::signer::Signer`]
    pub fn get_signer(&self) -> &Arc<crate::signer::Signer> {
        &self.signer
    }

    /// End every session that this user has until now.
    ///
    /// Sessions only know the second they started in, so one that started in this same second
    /// stays. Otherwise a new session could not start right after this.
    pub async fn end_sessions(&self, user: Ulid) -> RedisResult<()> {
        let now = jiff::Timestamp::now().as_second();
        self.connection
            .clone()
            .hset(SESSION_ENDED, user.to_string(), now)
            .await
    }

    async fn is_ended(&self, user: &str, started: jiff::Timestamp) -> Result<bool, SessionError> {
        let ended: Option<i64> = self
            .connection
            .clone()
            .hget(SESSION_ENDED, user)
            .await
            .map_err(SessionError::RedisError)?;
        Ok(ended.is_some_and(|ended| started.as_second() < ended))
    }

    /// Create a token that works once, to send to the user or to confirm something.
    ///
    /// A user has only one of each kind, a new one replaces it.
    pub async fn create_token(
        &self,
        kind: TokenKind,
        user: Ulid,
        data: &impl Serialize,
    ) -> RedisResult<String> {
        let mut secret = [0; 32];
        aws_lc_rs::rand::fill(&mut secret)
            .map_err(|_| std::io::Error::other("no random numbers"))?;
        let secret: String = secret.iter().map(|byte| format!("{byte:02x}")).collect();
        let value =
            serde_json::to_string(&(hash_token(&secret), data)).map_err(std::io::Error::other)?;

        let () = self
            .connection
            .clone()
            .set_ex(kind.key(user), value, kind.lifetime())
            .await?;
        Ok(format!("{user}.{secret}"))
    }

    /// Use a token, this returns the user and the data it was created with.
    ///
    /// It is `None` for a token that is wrong, expired or used already.
    pub async fn take_token<T: DeserializeOwned>(
        &self,
        kind: TokenKind,
        token: &str,
    ) -> RedisResult<Option<(Ulid, T)>> {
        let Some((user, secret)) = token.split_once('.') else {
            return Ok(None);
        };
        let Ok(user) = Ulid::from_string(user) else {
            return Ok(None);
        };

        let mut connection = self.connection.clone();
        let saved: Option<String> = connection.get(kind.key(user)).await?;
        let Some((expected, data)) =
            saved.and_then(|saved| serde_json::from_str::<(String, T)>(&saved).ok())
        else {
            return Ok(None);
        };
        let is_same = aws_lc_rs::constant_time::verify_slices_are_equal(
            expected.as_bytes(),
            hash_token(secret).as_bytes(),
        );
        if is_same.is_err() {
            return Ok(None);
        }

        // Of two requests at the same time, only one deletes it
        let deleted: u32 = connection.del(kind.key(user)).await?;
        Ok((deleted == 1).then_some((user, data)))
    }

    /// Count an attempt, and check if there were too many within this many seconds.
    pub async fn is_limited(
        &self,
        action: &str,
        who: &str,
        max: u32,
        seconds: i64,
    ) -> RedisResult<bool> {
        let key = format!("showtimes:limit:{action}:{who}");
        // Both or nothing, a counter without an end would lock someone out forever
        let (count,): (u32,) = redis::pipe()
            .atomic()
            .incr(&key, 1)
            .expire(&key, seconds)
            .arg("NX")
            .ignore()
            .query_async(&mut self.connection.clone())
            .await?;
        Ok(count > max)
    }

    /// Delete a session from the session manager.
    pub async fn remove_session(&self, token: impl Into<String>) -> RedisResult<()> {
        self.connection
            .clone()
            .hdel(SESSION_MANAGER, hash_token(&token.into()))
            .await
    }

    /// Delete a refresh session from the session manager.
    pub async fn remove_refresh_session(&self, token: impl Into<String>) -> RedisResult<()> {
        self.connection
            .clone()
            .hdel(SESSION_REFRESH_MANAGER, hash_token(&token.into()))
            .await
    }

    /// Get a session from the session manager.
    ///
    /// Then, verify the session.
    pub async fn get_session(
        &self,
        token: impl Into<String>,
        kind: SessionKind,
    ) -> Result<ShowtimesUserSession, SessionError> {
        let token: String = token.into();

        match kind {
            SessionKind::APIKey | SessionKind::MasterKey => {
                let session = ShowtimesUserClaims::new_api(token.clone(), kind.into());

                Ok(ShowtimesUserSession::new(token, session))
            }
            SessionKind::Bearer => {
                // We use hashmaps to store the session data
                let session_exp: Option<i64> = self
                    .connection
                    .clone()
                    .hget(SESSION_MANAGER, hash_token(&token))
                    .await
                    .map_err(|e| {
                        tracing::error!("Failed to get session: {:?}", e);
                        SessionError::RedisError(e)
                    })?;

                match session_exp {
                    None => Err(SessionError::SessionNotFound),
                    Some(session_exp) => {
                        if session_exp != -1 && session_exp < jiff::Timestamp::now().as_second() {
                            // Delete the session
                            self.remove_session(&token).await.map_err(|e| {
                                tracing::error!("Failed to remove session: {:?}", e);
                                SessionError::RedisError(e)
                            })?;
                            return Err(SessionError::ExpiredSession);
                        }

                        let session_res = verify_session(&token, &self.signer, kind.into())
                            .map_err(|e| {
                                tracing::error!("Failed to verify session: {:?}", e);
                                match e.kind() {
                                    SessionErrorKind::ExpiredSignature => {
                                        SessionError::ExpiredSession
                                    }
                                    SessionErrorKind::InvalidSignature => {
                                        SessionError::InvalidSignature
                                    }
                                    _ => SessionError::InvalidSession,
                                }
                            });

                        match session_res {
                            Ok(session)
                                if self
                                    .is_ended(session.get_metadata(), session.get_issued_at())
                                    .await? =>
                            {
                                Err(SessionError::ExpiredSession)
                            }
                            Ok(session) => Ok(ShowtimesUserSession::new(token, session)),
                            Err(SessionError::ExpiredSession) => {
                                // Delete the session
                                self.remove_session(&token).await.map_err(|e| {
                                    tracing::error!("Failed to remove session: {:?}", e);
                                    SessionError::RedisError(e)
                                })?;
                                Err(SessionError::ExpiredSession)
                            }
                            Err(e) => Err(e),
                        }
                    }
                }
            }
        }
    }

    /// Set a session to the session manager.
    pub async fn set_session(
        &self,
        token: impl Into<String>,
        session: &ShowtimesUserClaims,
    ) -> RedisResult<()> {
        let token: String = token.into();
        let session_exp = session.exp;

        self.connection
            .clone()
            .hset(SESSION_MANAGER, hash_token(&token), session_exp.to_string())
            .await
    }

    /// Get a refresh token information
    pub async fn get_refresh_session(
        &self,
        token: impl Into<String>,
    ) -> Result<ShowtimesRefreshSession, SessionError> {
        let token: String = token.into();

        let is_saved: bool = self
            .connection
            .clone()
            .hexists(SESSION_REFRESH_MANAGER, hash_token(&token))
            .await
            .map_err(|e| {
                tracing::error!("Failed to get refresh session: {:?}", e);
                SessionError::RedisError(e)
            })?;

        match is_saved {
            false => Err(SessionError::SessionNotFound),
            true => {
                let refresh_res = verify_refresh_session(&token, &self.signer).map_err(|e| {
                    tracing::error!("Failed to verify refresh session: {:?}", e);
                    match e.kind() {
                        SessionErrorKind::ExpiredSignature => SessionError::ExpiredSession,
                        SessionErrorKind::InvalidSignature => SessionError::InvalidSignature,
                        _ => SessionError::InvalidSession,
                    }
                });

                match refresh_res {
                    Ok(session)
                        if self
                            .is_ended(&session.get_user().to_string(), session.get_issued_at())
                            .await? =>
                    {
                        Err(SessionError::ExpiredSession)
                    }
                    Ok(refresh_res) => Ok(ShowtimesRefreshSession::new(&token, refresh_res)),
                    Err(SessionError::ExpiredSession) => {
                        // Delete the session
                        self.remove_refresh_session(&token).await.map_err(|e| {
                            tracing::error!("Failed to remove refreshsession: {:?}", e);
                            SessionError::RedisError(e)
                        })?;
                        Err(SessionError::ExpiredSession)
                    }
                    Err(e) => Err(e),
                }
            }
        }
    }

    /// Set a refresh session to the session manager.
    pub async fn set_refresh_session(
        &self,
        refresh_token: impl Into<String>,
        session_token: impl Into<String>,
    ) -> RedisResult<()> {
        let refresh_token = hash_token(&refresh_token.into());
        let session_token = hash_token(&session_token.into());
        let mut connection = self.connection.clone();

        let old_session: Option<String> = connection
            .hget(SESSION_REFRESH_MANAGER, &refresh_token)
            .await?;

        // Logging in twice within a second gives the same tokens, that one has to stay
        if let Some(old_session) = old_session
            && old_session != session_token
        {
            let () = connection.hdel(SESSION_MANAGER, old_session).await?;
        }

        connection
            .hset(SESSION_REFRESH_MANAGER, refresh_token, session_token)
            .await
    }
}

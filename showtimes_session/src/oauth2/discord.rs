//! Discord OAuth2 support for Showtimes.
//!
//! This intergrates with Discord for authentication purposes
//! and used as the main login feature for Showtimes.
use std::sync::Arc;

use serde::{Deserialize, Serialize};

const BASE_URL: &str = "https://discord.com/api/v10";
/// What we ask for. After adding one here, everyone is asked to connect Discord again.
const SCOPES: &str = "identify email guilds guilds.members.read";

/// If a user allowed everything that we ask for now
pub fn has_every_scope(granted: &[String]) -> bool {
    SCOPES
        .split(' ')
        .all(|scope| granted.iter().any(|granted| granted == scope))
}

/// The Discord token received when exchanging code
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordToken {
    /// Access token
    pub access_token: String,
    /// Token type, usually bearer
    pub token_type: String,
    /// When the token expires, in seconds
    pub expires_in: u64,
    /// Refresh token, used to get a new access token
    pub refresh_token: Option<String>,
    /// The scope of the token
    pub scope: String,
}

/// A minimal representation of a Discord user
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordUser {
    /// The discord ID
    pub id: String,
    /// Discord username
    pub username: String,
    /// Discord discriminator, this is unused
    pub discriminator: String,
    /// The avatar of the user
    pub avatar: Option<String>,
    /// Is the user a bot?
    pub bot: Option<bool>,
    /// Is the user a system?
    pub system: Option<bool>,
    /// Do user has MFA enabled?
    pub mfa_enabled: Option<bool>,
    /// The selected locale for the user
    pub locale: Option<String>,
    /// Is the user has verified account?
    pub verified: Option<bool>,
    /// The email associated, only available with proper scopes
    pub email: Option<String>,
    /// The flags of the user, bitflags
    pub flags: Option<u64>,
    /// Premium type of the user, bitflags
    pub premium_type: Option<u64>,
    /// The public flags of the user, bitflags
    pub public_flags: Option<u64>,
}

/// A minimal representation of a Discord guild
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordPartialGuild {
    /// The ID of the guild
    pub id: String,
    /// The name of the guild
    pub name: String,
    /// The icon of the guild
    pub icon: Option<String>,
    /// Is the current authenticated user the owner?
    pub owner: bool,
    /// Permissions available for the user
    pub permissions: String,
    /// Features enabled in the server
    pub features: Vec<String>,
}

/// The main Discord client for OAuth2 purpose
#[derive(Clone)]
pub struct DiscordClient {
    client_id: String,
    client_secret: String,
    base_url: String,
    client: Arc<reqwest::Client>,
}

impl std::fmt::Debug for DiscordClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscrodClient")
            .field("client_id", &self.client_id)
            .finish()
    }
}

/// A discord client Error
#[derive(Debug)]
pub enum DiscordClientError {
    /// An error occurred when requesting
    Reqwest(reqwest::Error),
    /// An error occurred when deserializing data
    Serde(serde_json::Error),
}

impl std::fmt::Display for DiscordClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DiscordClientError::Reqwest(e) => write!(f, "Reqwest error: {e}"),
            DiscordClientError::Serde(e) => write!(f, "Serde error: {e}"),
        }
    }
}

impl DiscordClient {
    /// Initiate a new client for OAuth2 via Discord
    pub fn new(client_id: impl Into<String>, client_secret: impl Into<String>) -> Self {
        let client = reqwest::ClientBuilder::new()
            .user_agent(format!(
                "showtimes-rs-session/{} (+https://github.com/naoTimesdev/showtimes-rs)",
                env!("CARGO_PKG_VERSION")
            ))
            .http2_adaptive_window(true)
            .build()
            .expect("Failed to build reqwest client for Discord OAuth2");

        Self {
            client: Arc::new(client),
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            base_url: BASE_URL.to_string(),
        }
    }

    /// Use another server instead of Discord, for tests
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    /// The page of Discord where a user allows us to know who they are
    pub fn authorize_url(&self, redirect_uri: &str, state: &str) -> String {
        let query = [
            ("client_id", self.client_id.as_str()),
            ("redirect_uri", redirect_uri),
            ("response_type", "code"),
            ("scope", SCOPES),
            ("state", state),
            ("prompt", "consent"),
        ];
        reqwest::Url::parse_with_params("https://discord.com/oauth2/authorize", query)
            .expect("the address is valid")
            .into()
    }

    /// Exchange code received from callback with proper OAuth2 token
    pub async fn exchange_code(
        &self,
        code: impl Into<String>,
        redirect_uri: impl Into<String>,
    ) -> Result<DiscordToken, DiscordClientError> {
        let res = self
            .client
            .post(format!("{}/oauth2/token", self.base_url))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .form(&[
                ("client_id", &self.client_id),
                ("client_secret", &self.client_secret),
                ("grant_type", &"authorization_code".to_string()),
                ("code", &code.into()),
                ("redirect_uri", &redirect_uri.into()),
            ])
            .send()
            .await
            .map_err(DiscordClientError::Reqwest)?;

        let raw_resp = res.text().await.map_err(DiscordClientError::Reqwest)?;

        serde_json::from_str(&raw_resp).map_err(DiscordClientError::Serde)
    }

    /// Refresh the access token with a new one via refresh token grant type
    pub async fn refresh_token(
        &self,
        refresh_token: impl Into<String>,
    ) -> Result<DiscordToken, reqwest::Error> {
        let res = self
            .client
            .post(format!("{}/oauth2/token", self.base_url))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .form(&[
                ("client_id", &self.client_id),
                ("client_secret", &self.client_secret),
                ("grant_type", &"refresh_token".to_string()),
                ("refresh_token", &refresh_token.into()),
            ])
            .send()
            .await?;

        res.json().await
    }

    /// Get user information of the current user.
    pub async fn get_user(&self, token: impl Into<String>) -> Result<DiscordUser, reqwest::Error> {
        let res = self
            .client
            .get(format!("{}/users/@me", self.base_url))
            .header("Authorization", format!("Bearer {}", token.into()))
            .send()
            .await?;

        res.json().await
    }

    /// Get guilds list of the current user.
    pub async fn get_guilds(
        &self,
        token: impl Into<String>,
    ) -> Result<Vec<DiscordPartialGuild>, reqwest::Error> {
        let res = self
            .client
            .get(format!("{}/users/@me/guilds", self.base_url))
            .header("Authorization", format!("Bearer {}", token.into()))
            .send()
            .await?
            .error_for_status()?;

        res.json().await
    }
}

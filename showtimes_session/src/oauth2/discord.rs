//! Discord OAuth2 support for Showtimes.
//!
//! This intergrates with Discord for authentication purposes
//! and used as the main login feature for Showtimes.
use std::sync::Arc;

use serde::{Deserialize, Serialize};

const BASE_URL: &str = "https://discord.com/api/v10";
const CDN_URL: &str = "https://cdn.discordapp.com";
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

/// A text channel of a guild
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordChannel {
    /// The ID of the channel
    pub id: String,
    /// The name, without the `#`
    pub name: String,
    /// The category that it is in
    pub category: Option<String>,
}

/// Someone in a guild
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordMember {
    /// The ID of the user
    pub id: String,
    /// The name of the account
    pub username: String,
    /// What they are called in the guild, if it is something else
    pub nickname: Option<String>,
    /// The avatar of the user
    pub avatar: Option<String>,
}

/// The main Discord client for OAuth2 purpose
#[derive(Clone)]
pub struct DiscordClient {
    client_id: String,
    client_secret: String,
    bot_token: Option<String>,
    base_url: String,
    cdn_url: String,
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
            bot_token: None,
            base_url: BASE_URL.to_string(),
            cdn_url: CDN_URL.to_string(),
        }
    }

    /// The bot can see and do more in a guild than a user can through us
    pub fn with_bot_token(mut self, token: Option<String>) -> Self {
        self.bot_token = token.filter(|token| !token.is_empty());
        self
    }

    /// If anything can be asked as the bot
    pub fn has_bot_token(&self) -> bool {
        self.bot_token.is_some()
    }

    /// Use another server instead of Discord, for tests
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self.cdn_url.clone_from(&self.base_url);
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

    /// Ask something about one of the `guilds` or `users` as the bot, `None` without a bot token
    fn as_bot(
        &self,
        method: reqwest::Method,
        kind: &str,
        id: &str,
        what: &str,
    ) -> Option<reqwest::RequestBuilder> {
        let token = self.bot_token.as_ref()?;
        // It becomes a part of the address
        let id: u64 = id.parse().ok()?;
        let url = format!("{}/{kind}/{id}{what}", self.base_url);
        let request = self.client.request(method, url);
        Some(
            request
                .header("Authorization", format!("Bot {token}"))
                .timeout(std::time::Duration::from_secs(10)),
        )
    }

    /// Download the picture of a guild. `None` if it has none, the bot is not in there, or there is
    /// no bot token.
    pub async fn get_guild_icon(&self, guild: &str) -> Result<Option<Vec<u8>>, reqwest::Error> {
        self.get_picture("guilds", guild, "icons").await
    }

    /// Download the picture that a user has now. `None` if there is none, or no bot token.
    pub async fn get_user_avatar(&self, user: &str) -> Result<Option<Vec<u8>>, reqwest::Error> {
        self.get_picture("users", user, "avatars").await
    }

    async fn get_picture(
        &self,
        kind: &str,
        id: &str,
        folder: &str,
    ) -> Result<Option<Vec<u8>>, reqwest::Error> {
        #[derive(Deserialize)]
        struct Owner {
            #[serde(alias = "avatar")]
            icon: Option<String>,
        }

        let mut has_waited = false;
        let response = loop {
            let Some(request) = self.as_bot(reqwest::Method::GET, kind, id, "") else {
                return Ok(None);
            };
            let response = request.send().await?;
            if has_waited || response.status() != reqwest::StatusCode::TOO_MANY_REQUESTS {
                break response;
            }
            has_waited = true;
            let seconds = response.headers().get("retry-after");
            let seconds = seconds.and_then(|value| value.to_str().ok()?.parse().ok());
            // Someone waits for the answer
            let seconds = seconds.unwrap_or(1).min(10);
            tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
        };
        if matches!(
            response.status(),
            reqwest::StatusCode::FORBIDDEN | reqwest::StatusCode::NOT_FOUND
        ) {
            return Ok(None);
        }
        let owner: Owner = response.error_for_status()?.json().await?;
        match owner.icon {
            Some(hash) => self.download(folder, id, &hash).await.map(Some),
            None => Ok(None),
        }
    }

    /// Download the picture of a user by its hash, this needs no bot token
    pub async fn download_avatar(&self, user: &str, hash: &str) -> Result<Vec<u8>, reqwest::Error> {
        self.download("avatars", user, hash).await
    }

    async fn download(
        &self,
        folder: &str,
        id: &str,
        hash: &str,
    ) -> Result<Vec<u8>, reqwest::Error> {
        let url = format!("{}/{folder}/{id}/{hash}.png?size=512", self.cdn_url);
        let request = self.client.get(url);
        let response = request
            .timeout(std::time::Duration::from_secs(10))
            .send()
            .await?;
        Ok(response.error_for_status()?.bytes().await?.to_vec())
    }

    /// The channels that the bot can write in, in the order of Discord. `None` without a bot token.
    pub async fn get_text_channels(
        &self,
        guild: &str,
    ) -> Result<Option<Vec<DiscordChannel>>, reqwest::Error> {
        #[derive(Deserialize)]
        struct Channel {
            id: String,
            #[serde(rename = "type")]
            kind: u8,
            name: String,
            #[serde(default)]
            position: i64,
            parent_id: Option<String>,
        }

        let Some(request) = self.as_bot(reqwest::Method::GET, "guilds", guild, "/channels") else {
            return Ok(None);
        };
        let channels: Vec<Channel> = request.send().await?.error_for_status()?.json().await?;
        let mut found: Vec<_> = channels
            .iter()
            // Text and announcements
            .filter(|channel| matches!(channel.kind, 0 | 5))
            .map(|channel| {
                let parent = channel.parent_id.as_ref();
                let category = parent.and_then(|id| channels.iter().find(|c| c.id == *id));
                (category, channel)
            })
            .collect();
        // Those without a category come first
        found.sort_by_key(|(category, channel)| (category.map(|c| c.position), channel.position));

        let found = found.into_iter().map(|(category, channel)| DiscordChannel {
            id: channel.id.clone(),
            name: channel.name.clone(),
            category: category.map(|category| category.name.clone()),
        });
        Ok(Some(found.collect()))
    }

    /// People whose username or nickname starts with this, without bots. `None` without a bot token.
    ///
    /// Unlike listing all of them, Discord allows this without the members intent.
    pub async fn search_members(
        &self,
        guild: &str,
        name: &str,
    ) -> Result<Option<Vec<DiscordMember>>, reqwest::Error> {
        #[derive(Deserialize)]
        struct User {
            id: String,
            username: String,
            global_name: Option<String>,
            avatar: Option<String>,
            #[serde(default)]
            bot: bool,
        }
        #[derive(Deserialize)]
        struct Member {
            user: User,
            nick: Option<String>,
        }

        let Some(request) = self.as_bot(reqwest::Method::GET, "guilds", guild, "/members/search")
        else {
            return Ok(None);
        };
        let request = request.query(&[("query", name), ("limit", "20")]);
        let members: Vec<Member> = request.send().await?.error_for_status()?.json().await?;
        let found =
            members
                .into_iter()
                .filter(|member| !member.user.bot)
                .map(|Member { user, nick }| DiscordMember {
                    nickname: nick
                        .or(user.global_name)
                        .filter(|name| *name != user.username),
                    id: user.id,
                    username: user.username,
                    avatar: user.avatar,
                });
        Ok(Some(found.collect()))
    }

    /// Create a role that everyone can mention and get its ID. `None` without a bot token.
    pub async fn create_role(
        &self,
        guild: &str,
        name: &str,
        color: u32,
    ) -> Result<Option<String>, reqwest::Error> {
        #[derive(Deserialize)]
        struct Role {
            id: String,
        }

        let Some(request) = self.as_bot(reqwest::Method::POST, "guilds", guild, "/roles") else {
            return Ok(None);
        };
        // Without `permissions` it would get those that everyone has
        let role = serde_json::json!({
            "name": name.chars().take(100).collect::<String>(),
            "color": color,
            "mentionable": true,
            "permissions": "0",
        });
        let response = request.json(&role).send().await?.error_for_status()?;
        Ok(Some(response.json::<Role>().await?.id))
    }
}

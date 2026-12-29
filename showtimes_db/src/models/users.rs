use serde::{Deserialize, Serialize};
use showtimes_derive::EnumName;
use showtimes_shared::ulid_serializer;

use super::ImageMetadata;
use crate::encryption::Encrypted;

/// Enum to hold user kinds
#[derive(
    Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, PartialOrd, Eq, Ord, EnumName,
)]
#[serde(rename_all = "snake_case")]
#[enum_name(rename_all = "snake_case")]
pub enum UserKind {
    /// A normal user
    #[default]
    User,
    /// An admin user, can see all users and manage all servers
    Admin,
    /// "Owner" user, basically can do anything
    ///
    /// This is a non-existent role but used internally
    /// to mark that this is request made by master key
    /// which can do anything.
    Owner,
}

/// Enum that say how the API key should be used (or the limitation)
///
/// This API key is still locked to the user kind and the user itself
/// so if you create API key with specific or greater user case, it will
/// not be able to do anything.
#[derive(
    Debug, Clone, Copy, Serialize, Deserialize, PartialEq, PartialOrd, Eq, Ord, Hash, EnumName,
)]
#[serde(rename_all = "snake_case")]
#[enum_name(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum APIKeyCapability {
    /// A combination of create and update for servers
    ManageServers,
    /// A combination of create and update for projects
    ManageProjects,
    /// A combination of create, update, and delete for RSS feeds
    #[serde(rename = "manage_rss")]
    #[enum_name(rename = "MANAGE_RSS")]
    ManageRSS,
    /// A combination of update for users
    ManageUsers,
    /// A delete capability for servers
    DeleteServers,
    /// A delete capability for projects
    DeleteProjects,
    /// Manage collaboration of a project
    ///
    /// This can do everything of collaboration thing does
    ManageCollaboration,
    /// Query for servers
    QueryServers,
    /// Query for projects
    QueryProjects,
    /// Query for stats
    QueryStats,
    /// Query for search data
    QuerySearch,
}

impl APIKeyCapability {
    /// Get all capabilities
    pub fn all() -> &'static [APIKeyCapability] {
        &[
            APIKeyCapability::ManageServers,
            APIKeyCapability::ManageProjects,
            APIKeyCapability::ManageRSS,
            APIKeyCapability::ManageUsers,
            APIKeyCapability::DeleteServers,
            APIKeyCapability::DeleteProjects,
            APIKeyCapability::ManageCollaboration,
            APIKeyCapability::QueryServers,
            APIKeyCapability::QueryProjects,
            APIKeyCapability::QueryStats,
            APIKeyCapability::QuerySearch,
        ]
    }

    /// Get all capabilities for query only operation
    pub fn queries() -> &'static [APIKeyCapability] {
        &[
            APIKeyCapability::QueryServers,
            APIKeyCapability::QueryProjects,
            APIKeyCapability::QueryStats,
            APIKeyCapability::QuerySearch,
        ]
    }

    /// Get all capabilities for management operation
    pub fn manages() -> &'static [APIKeyCapability] {
        &[
            APIKeyCapability::ManageServers,
            APIKeyCapability::ManageProjects,
            APIKeyCapability::ManageRSS,
            APIKeyCapability::ManageUsers,
        ]
    }

    /// Get all capabilities for deletion operation
    pub fn deletes() -> &'static [APIKeyCapability] {
        &[
            APIKeyCapability::DeleteServers,
            APIKeyCapability::DeleteProjects,
        ]
    }

    /// Get all operation related to projects
    pub fn projects() -> &'static [APIKeyCapability] {
        &[
            APIKeyCapability::ManageProjects,
            APIKeyCapability::DeleteProjects,
            APIKeyCapability::QueryProjects,
        ]
    }

    /// Get all operation related to servers
    pub fn servers() -> &'static [APIKeyCapability] {
        &[
            APIKeyCapability::ManageServers,
            APIKeyCapability::DeleteServers,
            APIKeyCapability::QueryServers,
        ]
    }

    /// Get all operation related to RSS feeds
    pub fn rss() -> &'static [APIKeyCapability] {
        &[APIKeyCapability::ManageRSS]
    }

    /// Get all operation related to users
    pub fn users() -> &'static [APIKeyCapability] {
        &[APIKeyCapability::ManageUsers]
    }
}

/// A model to hold API key information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct APIKey {
    /// To refer to a key without knowing it. Events from before this was added have none.
    #[serde(default = "ulid_serializer::default", with = "ulid_serializer")]
    pub id: showtimes_shared::ulid::Ulid,
    /// What the user calls it
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub created: jiff::Timestamp,
    /// The API key itself
    pub key: APIKeyHashed,
    /// The API key capabilities
    pub capabilities: Vec<APIKeyCapability>,
}

impl APIKey {
    /// Create a new API key with the given key and capabilities
    ///
    /// The provided capabilities should be a subset of the capabilities
    /// returned by `APIKeyCapability::all()`.
    pub fn new(
        name: impl Into<String>,
        key: showtimes_shared::APIKey,
        capabilities: Vec<APIKeyCapability>,
    ) -> Self {
        APIKey {
            id: ulid_serializer::default(),
            name: name.into(),
            created: jiff::Timestamp::now(),
            key: key.into(),
            capabilities,
        }
    }

    /// Check if API key has specific capability
    pub fn can(&self, capability: APIKeyCapability) -> bool {
        self.capabilities.contains(&capability)
    }

    /// Check if API key has the following capabilities
    pub fn can_all(&self, capabilities: &[APIKeyCapability]) -> bool {
        capabilities.iter().all(|c| self.can(*c))
    }

    /// Check if API key has any of the following capabilities
    pub fn can_any(&self, capabilities: &[APIKeyCapability]) -> bool {
        capabilities.iter().any(|c| self.can(*c))
    }
}

/// A model to hold discord user information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordUser {
    /// The user's ID
    pub id: String,
    /// The user's username
    pub username: String,
    /// The user's avatar
    pub avatar: Option<String>,
    /// The user access token, missing if the user never logged in.
    ///
    /// Tokens are never serialized, so they cannot end up in events or answers.
    #[serde(skip)]
    pub access_token: Option<Encrypted>,
    /// The user refresh token
    #[serde(skip)]
    pub refresh_token: Option<Encrypted>,
    /// When the access token expires, as an UNIX timestamp
    #[serde(skip)]
    pub expires_at: Option<i64>,
    /// What the user allowed when they logged in, empty if that is not known
    #[serde(skip)]
    pub scopes: Vec<String>,
}

impl DiscordUser {
    /// A Discord user that never logged in, so there is no token yet
    pub fn new(id: impl Into<String>, username: impl Into<String>) -> Self {
        DiscordUser {
            id: id.into(),
            username: username.into(),
            avatar: None,
            access_token: None,
            refresh_token: None,
            expires_at: None,
            scopes: Vec::new(),
        }
    }
}

/// A model to hold user authentication information
///
/// A user can log in with Discord, or with an email and password, or both.
#[derive(Debug, Clone)]
pub struct User {
    /// The user's ID
    pub id: showtimes_shared::ulid::Ulid,
    /// The user's username
    ///
    /// This can be changed by the user.
    pub username: String,
    /// The user's avatar
    ///
    /// This can be changed by the user.
    pub avatar: Option<ImageMetadata>,
    /// The user API key
    pub api_key: Vec<APIKey>,
    /// The user kind
    pub kind: UserKind,
    /// The user discord information, if connected
    pub discord_meta: Option<DiscordUser>,
    /// The email address to log in with
    pub email: Option<String>,
    /// When the user proved that the email address is theirs
    pub email_verified_at: Option<jiff::Timestamp>,
    /// The hash of the password, only possible together with an email
    pub password_hash: Option<String>,
    /// False for a placeholder: someone known from an import or from
    /// the bot, that never logged in.
    pub registered: bool,
    /// When they used Showtimes the last time, about a day exact. Only [`crate::users::set_active`] changes it.
    pub last_active: Option<jiff::Timestamp>,
    pub created: jiff::Timestamp,
    pub updated: jiff::Timestamp,
}

impl User {
    /// Create a new user
    pub fn new(username: String, discord_meta: Option<DiscordUser>) -> Self {
        let now = jiff::Timestamp::now();

        Self {
            id: ulid_serializer::default(),
            username,
            avatar: None,
            api_key: Vec::new(),
            kind: UserKind::User,
            registered: true,
            discord_meta,
            email: None,
            email_verified_at: None,
            password_hash: None,
            last_active: None,
            created: now,
            updated: now,
        }
    }

    /// Stub a owner user, this is the user behind the master key. There is no account of it, so the ID is empty
    pub fn stub_owner() -> Self {
        Self {
            id: showtimes_shared::ulid::Ulid::nil(),
            kind: UserKind::Owner,
            ..Self::new("Showtimes Administrator".to_string(), None)
        }
    }

    /// Stub a user
    pub fn stub() -> Self {
        Self::new("Showtimes User".to_string(), None)
    }

    /// Stub a user with specific ID
    pub fn stub_with_id(id: showtimes_shared::ulid::Ulid) -> Self {
        Self { id, ..Self::stub() }
    }

    /// Stub a user with specific Discord ID
    pub fn stub_with_discord_id(id: impl Into<String>) -> Self {
        Self {
            discord_meta: Some(DiscordUser::new(id, "")),
            ..Self::stub()
        }
    }

    /// Create with unregistered status
    pub fn with_unregistered(&self) -> Self {
        Self {
            registered: false,
            ..self.clone()
        }
    }
}

/// A passkey that a user can log in with
#[derive(Debug, Clone)]
pub struct Passkey {
    pub id: showtimes_shared::ulid::Ulid,
    pub user: showtimes_shared::ulid::Ulid,
    /// The name that the user gave it
    pub name: String,
    /// The ID that the device gave it
    pub credential_id: Vec<u8>,
    /// The public key, as the COSE key that the device made
    pub public_key: Vec<u8>,
    /// How often it was used, always 0 for the ones that are synced between devices
    pub counter: u32,
    pub created: jiff::Timestamp,
    pub last_used: Option<jiff::Timestamp>,
}

#[derive(Debug, Clone)]
pub enum APIKeyHashed {
    Unhashed(showtimes_shared::APIKey),
    MaybeHashed(String),
}

impl APIKeyHashed {
    /// The hash of this key, the only form that is stored
    pub fn hash(&self) -> Result<String, jsonwebtoken::errors::Error> {
        match self {
            APIKeyHashed::Unhashed(key) => hash_api_key(key),
            APIKeyHashed::MaybeHashed(hash) => Ok(hash.clone()),
        }
    }
}

impl Serialize for APIKeyHashed {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.hash().map_err(serde::ser::Error::custom)?)
    }
}

impl From<showtimes_shared::APIKey> for APIKeyHashed {
    fn from(key: showtimes_shared::APIKey) -> Self {
        APIKeyHashed::Unhashed(key)
    }
}

impl<'de> Deserialize<'de> for APIKeyHashed {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let key = String::deserialize(deserializer)?;
        // check if startswith nsh_
        if key.starts_with("nsh_") {
            // try parsing as UUID
            let api_key =
                showtimes_shared::APIKey::from_string(key).map_err(serde::de::Error::custom)?;
            Ok(APIKeyHashed::Unhashed(api_key))
        } else {
            // if not, just return the string as is
            Ok(APIKeyHashed::MaybeHashed(key))
        }
    }
}

impl PartialEq<showtimes_shared::APIKey> for APIKeyHashed {
    fn eq(&self, other: &showtimes_shared::APIKey) -> bool {
        match self {
            APIKeyHashed::Unhashed(key) => key == other,
            APIKeyHashed::MaybeHashed(key) => {
                let hashed_key = hash_api_key(other).unwrap_or_default();
                hashed_key == *key
            }
        }
    }
}

/// Hash the API key using SHA-384 with HMAC
///
/// The HMAC key is derived from the API key (a.k.a the UUID)
/// then both the `nsh_[uuid]` will get hashed with SHA-384
pub(crate) fn hash_api_key(
    api_key: &showtimes_shared::APIKey,
) -> Result<String, jsonwebtoken::errors::Error> {
    let key = jsonwebtoken::EncodingKey::from_secret(&api_key.as_uuid().to_bytes_le())?;

    jsonwebtoken::crypto::sign(
        api_key.as_api_key().as_bytes(),
        &key,
        jsonwebtoken::Algorithm::HS384,
    )
}

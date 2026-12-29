//! A collection of users events model

use serde::{Deserialize, Serialize};
use showtimes_derive::EventModel;

/// A user created event
#[derive(Debug, Clone, Serialize, Deserialize, EventModel)]
pub struct UserCreatedEvent {
    #[serde(with = "showtimes_shared::ulid_serializer")]
    #[event_copy]
    id: showtimes_shared::ulid::Ulid,
    username: String,
    /// How they log in: `password`, `discord`, `passkey`, or `placeholder` if they never did. Not in
    /// events from before this was added
    #[serde(default, skip_serializing_if = "Option::is_none")]
    login: Option<String>,
}

impl From<&showtimes_db::m::User> for UserCreatedEvent {
    fn from(user: &showtimes_db::m::User) -> Self {
        let login = if !user.registered {
            "placeholder"
        } else if user.password_hash.is_some() {
            "password"
        } else if user.discord_meta.is_some() {
            "discord"
        } else {
            "passkey"
        };
        Self {
            id: user.id,
            username: user.username.clone(),
            login: Some(login.to_string()),
        }
    }
}

/// A user updated data event
///
/// Used in conjuction with the [`UserUpdatedEvent`]
#[derive(Debug, Clone, Serialize, Deserialize, Default, EventModel)]
pub struct UserUpdatedDataEvent {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    api_key: Option<Vec<showtimes_db::m::APIKey>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[event_copy]
    kind: Option<showtimes_db::m::UserKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar: Option<showtimes_db::m::ImageMetadata>,
    #[serde(skip_serializing_if = "Option::is_none")]
    discord_meta: Option<showtimes_db::m::DiscordUser>,
}

/// A user updated event
#[derive(Debug, Clone, Serialize, Deserialize, EventModel)]
pub struct UserUpdatedEvent {
    #[serde(with = "showtimes_shared::ulid_serializer")]
    #[event_copy]
    id: showtimes_shared::ulid::Ulid,
    before: UserUpdatedDataEvent,
    after: UserUpdatedDataEvent,
}

impl UserUpdatedEvent {
    /// Create a new user updated event
    pub fn new(
        id: showtimes_shared::ulid::Ulid,
        before: UserUpdatedDataEvent,
        after: UserUpdatedDataEvent,
    ) -> Self {
        Self { id, before, after }
    }
}

/// A user deleted event
#[derive(Debug, Clone, Serialize, Deserialize, EventModel)]
pub struct UserDeletedEvent {
    #[serde(with = "showtimes_shared::ulid_serializer")]
    #[event_copy]
    id: showtimes_shared::ulid::Ulid,
    /// Nobody can look it up anymore. Not in events from before this was added
    #[serde(default, skip_serializing_if = "Option::is_none")]
    username: Option<String>,
}

impl From<&showtimes_db::m::User> for UserDeletedEvent {
    fn from(user: &showtimes_db::m::User) -> Self {
        Self {
            id: user.id,
            username: Some(user.username.clone()),
        }
    }
}

/// Two accounts of the same person became one
///
/// Older events still have the ID of the account that is gone.
#[derive(Debug, Clone, Serialize, Deserialize, EventModel)]
pub struct UserMergedEvent {
    /// The account that stays
    #[serde(with = "showtimes_shared::ulid_serializer")]
    #[event_copy]
    id: showtimes_shared::ulid::Ulid,
    /// The account that is gone
    #[serde(with = "showtimes_shared::ulid_serializer")]
    #[event_copy]
    merged: showtimes_shared::ulid::Ulid,
    /// The name of the account that is gone, not in events from before this was added
    #[serde(default, skip_serializing_if = "Option::is_none")]
    merged_username: Option<String>,
}

impl UserMergedEvent {
    /// Create a new user merged event
    pub fn new(id: showtimes_shared::ulid::Ulid, gone: &showtimes_db::m::User) -> Self {
        Self {
            id,
            merged: gone.id,
            merged_username: Some(gone.username.clone()),
        }
    }
}

/// How someone logs in changed. Only says what, never the password or the email address.
#[derive(Debug, Clone, Serialize)]
pub struct UserSecurityChangedEvent {
    /// The account
    #[serde(with = "showtimes_shared::ulid_serializer")]
    pub id: showtimes_shared::ulid::Ulid,
    /// What changed
    #[serde(flatten)]
    pub change: UserSecurityChange,
}

/// See [`UserSecurityChangedEvent`]
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UserSecurityChange {
    /// There was no password before
    PasswordSet,
    /// They knew the old password
    PasswordChanged,
    /// With the link in an email
    PasswordReset,
    /// There is another email address, or a first one
    EmailChanged,
    /// The email address is theirs
    EmailVerified,
    /// They can log in with another passkey
    PasskeyAdded {
        /// What they called it
        name: String,
    },
    /// They cannot log in with a passkey anymore
    PasskeyRemoved {
        /// What they called it
        name: String,
    },
}

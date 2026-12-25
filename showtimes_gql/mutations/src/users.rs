use std::sync::Arc;

use async_graphql::{InputObject, Upload, dataloader::DataLoader};
use showtimes_db::{
    m::{APIKey, APIKeyCapability, APIKeyHashed, DiscordUser, User, UserKind},
    sqlx::PgConnection,
    users,
};
use showtimes_events::m::{EventKind, UserCreatedEvent, UserUpdatedDataEvent, UserUpdatedEvent};
use showtimes_gql_common::{
    APIKeyCapabilityGQL, APIKeyGQL, DbErrorExt, GQLErrorCode, GQLErrorExt, UserKindGQL,
    data_loader::UserDataLoader, errors::GQLError,
};
use showtimes_gql_models::users::{APIKeyDataGQL, UserGQL, UserSessionGQL};
use showtimes_session::{manager::SharedSessionManager, oauth2::discord::DiscordClient};
use showtimes_shared::ulid::Ulid;

use crate::{begin, events_by, is_string_set, store_image};

/// The input information of an API key
#[derive(InputObject)]
pub struct UserAPIKeyInputGQL {
    /// The current API key to be reset or match with
    ///
    /// If not provided, we're assuming we're creating a new key
    /// so make sure to set `capabilities`
    key: Option<APIKeyGQL>,
    /// Reset the API key
    reset: Option<bool>,
    /// Remove the API key
    remove: Option<bool>,
    /// The privilege level of the API key
    #[graphql(validator(min_items = 1))]
    capabilities: Option<Vec<APIKeyCapabilityGQL>>,
}

impl UserAPIKeyInputGQL {
    /// Check if any field is set
    fn is_any_set(&self) -> bool {
        self.reset.is_some_and(|d| d)
            || self.capabilities.is_some()
            || self.key.is_some()
            || self.remove.is_some_and(|d| d)
    }

    fn capabilities(&self) -> Option<Vec<showtimes_db::m::APIKeyCapability>> {
        self.capabilities.as_ref().map(|capabilities| {
            capabilities
                .iter()
                .map(|d| (*d).into())
                .collect::<Vec<showtimes_db::m::APIKeyCapability>>()
        })
    }
}

/// The user input object on what to update
///
/// All fields are optional
#[derive(InputObject)]
pub struct UserInputGQL {
    /// The user's username
    #[graphql(validator(min_length = 3, max_length = 128))]
    username: Option<String>,
    /// The user's kind
    ///
    /// This could only work if you're an Admin or Owner
    ///
    /// The following restriction is applied:
    /// - User -> Admin, with user auth: No
    /// - Admin -> User, with user auth: Yes
    /// - Any -> Owner, with any auth: No
    /// - Owner -> Any, with any auth: Yes
    kind: Option<UserKindGQL>,
    /// The user's avatar
    avatar: Option<Upload>,
    /// Modify the user's API keys
    api_keys: Option<Vec<UserAPIKeyInputGQL>>,
}

impl UserInputGQL {
    /// Check if any field is set
    fn is_any_set(&self) -> bool {
        let is_api_set = self
            .api_keys
            .as_ref()
            .is_some_and(|d| d.iter().any(|d| d.is_any_set()));
        is_string_set(&self.username) || self.kind.is_some() || self.avatar.is_some() || is_api_set
    }
}

fn user_not_found(id: Ulid) -> GQLError {
    GQLError::new("User not found", GQLErrorCode::UserNotFound)
        .extend(|e| e.set("id", id.to_string()))
}

/// Get the user to change, but only if the requester may change them
async fn load_target(
    ctx: &async_graphql::Context<'_>,
    requester: &User,
    id: Option<Ulid>,
) -> async_graphql::Result<User> {
    if requester.kind == UserKind::User && id.is_some_and(|id| id != requester.id) {
        return GQLError::new(
            "Unable to update user information",
            GQLErrorCode::UserUnauthorized,
        )
        .extend(|e| e.set("requester", requester.id.to_string()))
        .into();
    }

    let target = match id.filter(|id| *id != requester.id) {
        Some(id) => {
            let loader = ctx.data_unchecked::<DataLoader<UserDataLoader>>();
            loader
                .load_one(id)
                .await?
                .ok_or_else(|| user_not_found(id))?
        }
        None => requester.clone(),
    };
    if target.kind == UserKind::Owner {
        return GQLError::new(
            "Unable to update owner information",
            GQLErrorCode::UserSuperuserMode,
        )
        .extend(|e| e.set("id", target.id.to_string()))
        .into();
    }

    Ok(target)
}

async fn lock_user(tx: &mut PgConnection, id: Ulid) -> async_graphql::Result<User> {
    Ok(users::find_for_update(tx, &[id])
        .await
        .db_error(GQLErrorCode::UserRequestFails)?
        .pop()
        .ok_or_else(|| user_not_found(id))?)
}

/// Events are published as they are, so they may only have the hash of a new key
fn hash_keys(keys: &[APIKey]) -> async_graphql::Result<Vec<APIKey>> {
    keys.iter()
        .map(|key| {
            let hash = key.key.hash().map_err(|_| {
                GQLError::new("Failed to hash the API key", GQLErrorCode::UserUpdateError)
            })?;
            Ok(APIKey {
                key: APIKeyHashed::MaybeHashed(hash),
                capabilities: key.capabilities.clone(),
            })
        })
        .collect()
}

fn update_api_keys(keys: &mut Vec<APIKey>, changes: &[UserAPIKeyInputGQL]) -> bool {
    let mut any_changes = false;

    for change in changes {
        let Some(key) = &change.key else {
            let capabilities = change
                .capabilities()
                .unwrap_or_else(|| APIKeyCapability::all().to_vec());
            keys.push(APIKey::new(showtimes_shared::APIKey::new(), capabilities));
            any_changes = true;
            continue;
        };

        let Some(index) = keys.iter().position(|k| k.key == **key) else {
            continue;
        };
        if change.remove == Some(true) {
            keys.remove(index);
            any_changes = true;
            continue;
        }
        if change.reset == Some(true) {
            keys[index].update_key(showtimes_shared::APIKey::new());
            any_changes = true;
        }
        if let Some(capabilities) = change.capabilities() {
            keys[index].capabilities = capabilities;
            any_changes = true;
        }
    }

    any_changes
}

pub async fn mutate_users_update(
    ctx: &async_graphql::Context<'_>,
    requester: &User,
    id: Option<Ulid>,
    input: UserInputGQL,
) -> async_graphql::Result<UserGQL> {
    if !input.is_any_set() {
        return GQLError::new("No fields to update", GQLErrorCode::MissingModification).into();
    }

    let target = load_target(ctx, requester, id).await?;
    let new_kind = input.kind.map(UserKind::from);
    // Only the Owner can change the kind of someone, and nobody can become Owner
    if let Some(kind) = new_kind
        && kind != target.kind
        && (requester.kind != UserKind::Owner || kind == UserKind::Owner)
    {
        return GQLError::new(
            "Insufficient privilege to update user privilege/kind",
            GQLErrorCode::UserInsufficientPrivilege,
        )
        .extend(|e| {
            e.set("id", target.id.to_string());
            e.set("from", target.kind.to_name());
            e.set("to", kind.to_name());
        })
        .into();
    }

    let avatar = match input.avatar {
        Some(upload) => Some(store_image(ctx, upload, target.id, "avatar", None).await?.0),
        None => None,
    };

    let mut tx = begin(ctx).await?;
    let mut user = lock_user(&mut tx, target.id).await?;
    let mut before = UserUpdatedDataEvent::default();
    let mut after = UserUpdatedDataEvent::default();

    if let Some(username) = &input.username {
        before.set_name(&user.username);
        user.username = username.to_string();
        after.set_name(&user.username);
    }

    if let Some(kind) = new_kind
        && kind != target.kind
    {
        before.set_kind(user.kind);
        user.kind = kind;
        after.set_kind(user.kind);
    }

    let old_keys = user.api_key.clone();
    if update_api_keys(
        &mut user.api_key,
        input.api_keys.as_deref().unwrap_or_default(),
    ) {
        before.set_api_key(&old_keys);
        after.set_api_key(&hash_keys(&user.api_key)?);
    }

    if let Some(avatar) = avatar {
        if let Some(old_avatar) = &user.avatar {
            before.set_avatar(old_avatar);
        }
        after.set_avatar(&avatar);
        user.avatar = Some(avatar);
    }

    users::save(&mut tx, &mut user)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;
    let mut events = events_by(requester);
    events.push(
        EventKind::UserUpdated,
        UserUpdatedEvent::new(user.id, before, after),
    );
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;

    Ok(UserGQL::from(user).with_requester(requester.into()))
}

pub async fn mutate_users_create_api_key(
    ctx: &async_graphql::Context<'_>,
    requester: &User,
    id: Option<Ulid>,
    capabilities: Option<Vec<APIKeyCapabilityGQL>>,
) -> async_graphql::Result<APIKeyDataGQL> {
    let capabilities: Vec<APIKeyCapability> = match capabilities {
        Some(capabilities) if capabilities.is_empty() => {
            return GQLError::new("Capabilities cannot be empty", GQLErrorCode::InvalidRequest)
                .into();
        }
        Some(capabilities) => capabilities.into_iter().map(|c| c.into()).collect(),
        None => APIKeyCapability::queries().to_vec(),
    };

    let target = load_target(ctx, requester, id).await?;

    let mut tx = begin(ctx).await?;
    let mut user = lock_user(&mut tx, target.id).await?;
    let mut before = UserUpdatedDataEvent::default();
    let mut after = UserUpdatedDataEvent::default();

    let new_key = showtimes_shared::APIKey::new();
    before.set_api_key(&user.api_key);
    user.api_key
        .push(APIKey::new(new_key, capabilities.clone()));
    after.set_api_key(&hash_keys(&user.api_key)?);

    users::save(&mut tx, &mut user)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;
    let mut events = events_by(requester);
    events.push(
        EventKind::UserUpdated,
        UserUpdatedEvent::new(user.id, before, after),
    );
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;

    Ok(APIKeyDataGQL::new(new_key, capabilities))
}

/// Log a user in
pub async fn start_session(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    with_refresh: bool,
) -> async_graphql::Result<UserSessionGQL> {
    let config = ctx.data_unchecked::<Arc<showtimes_shared::Config>>();
    let manager = ctx.data_unchecked::<SharedSessionManager>();
    let signer = ctx.data_unchecked::<showtimes_session::SharedSigner>();

    let (session, refresh_token) =
        showtimes_session::create_session(user.id, config.jwt.get_expiration() as i64, signer)
            .extend_error(GQLErrorCode::SessionCreateError, |e| {
                e.set("id", user.id.to_string())
            })?;

    manager
        .set_session(session.get_token(), session.get_claims())
        .await
        .extend_error(GQLErrorCode::SessionStoreError, |e| {
            e.set("id", user.id.to_string())
        })?;
    let session_gql = UserSessionGQL::new(user, session.get_token());
    if !with_refresh {
        return Ok(session_gql);
    }

    manager
        .set_refresh_session(&refresh_token, session.get_token())
        .await
        .extend_error(GQLErrorCode::SessionRefreshStoreError, |e| {
            e.set("id", user.id.to_string())
        })?;
    Ok(session_gql.with_refresh_token(&refresh_token))
}

pub async fn mutate_users_authenticate(
    ctx: &async_graphql::Context<'_>,
    token: String,
    state: String,
) -> async_graphql::Result<UserSessionGQL> {
    let config = ctx.data_unchecked::<Arc<showtimes_shared::Config>>();
    let signer = ctx.data_unchecked::<showtimes_session::SharedSigner>();
    let discord = ctx.data_unchecked::<Arc<DiscordClient>>();

    showtimes_session::verify_session(
        &state,
        signer,
        showtimes_session::ShowtimesAudience::DiscordAuth,
    )
    .map_err(|err| {
        let code = match err.kind() {
            showtimes_session::SessionErrorKind::ExpiredSignature => GQLErrorCode::ExpiredToken,
            showtimes_session::SessionErrorKind::InvalidAudience => {
                GQLErrorCode::UserInvalidAudience
            }
            showtimes_session::SessionErrorKind::InvalidSignature => {
                GQLErrorCode::UserInvalidSignature
            }
            _ => GQLErrorCode::InvalidToken,
        };
        GQLError::new(err.to_string(), code)
    })?;

    let exchanged = discord
        .exchange_code(&token, &config.discord.redirect_url)
        .await
        .map_err(|err| GQLError::new(err.to_string(), GQLErrorCode::SessionExchangeError))?;
    let profile = discord
        .get_user(&exchanged.access_token)
        .await
        .map_err(|err| GQLError::new(err.to_string(), GQLErrorCode::SessionUserInfoError))?;

    let expires_in = jiff::SignedDuration::from_secs(exchanged.expires_in as i64);
    let expires_at = jiff::Timestamp::now()
        .checked_add(expires_in)
        .unwrap_or(jiff::Timestamp::MAX);
    let discord_user = DiscordUser {
        id: profile.id.clone(),
        username: profile.username.clone(),
        avatar: profile.avatar,
        access_token: Some(exchanged.access_token),
        refresh_token: exchanged.refresh_token,
        expires_at: Some(expires_at.as_second()),
    };

    let mut tx = begin(ctx).await?;
    let known = users::find_by_discord_ids(&mut *tx, &[profile.id])
        .await
        .db_error(GQLErrorCode::UserRequestFails)?
        .pop();

    let (user, events) = match known {
        Some(known) => {
            let mut user = lock_user(&mut tx, known.id).await?;
            let mut before = UserUpdatedDataEvent::default();
            let mut after = UserUpdatedDataEvent::default();

            if let Some(old) = &user.discord_meta {
                before.set_discord_meta(old);
            }
            after.set_discord_meta(&discord_user);
            user.discord_meta = Some(discord_user);

            // This account was made for them, until now
            if !user.registered {
                before.set_name(&user.username);
                user.username = profile.username;
                after.set_name(&user.username);
                user.registered = true;
            }

            users::save(&mut tx, &mut user)
                .await
                .db_error(GQLErrorCode::UserUpdateError)?;
            let event = UserUpdatedEvent::new(user.id, before, after);
            let mut events = events_by(&user);
            events.push(EventKind::UserUpdated, event);
            (user, events)
        }
        None => {
            let mut user = User::new(profile.username, Some(discord_user));
            users::save(&mut tx, &mut user)
                .await
                .db_error(GQLErrorCode::UserCreateError)?;
            let mut events = events_by(&user);
            events.push(EventKind::UserCreated, UserCreatedEvent::from(&user));
            (user, events)
        }
    };
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;

    start_session(ctx, &user, true).await
}

//! Logging in, and connecting Discord to an account. The rules are in `docs/09`.

use std::sync::Arc;

use async_graphql::{Context, InputObject, Json};
use showtimes_db::{
    DatabaseShared, calendars,
    encryption::{Cipher, Secret},
    m::{DiscordUser, Passkey, User, UserKind},
    page::Page,
    passkeys,
    sqlx::{Postgres, Transaction},
    users::{self, UserFilter},
};
use showtimes_events::{
    Events,
    m::{
        EventKind, UserCreatedEvent, UserDeletedEvent, UserMergedEvent, UserSecurityChange,
        UserSecurityChangedEvent, UserUpdatedDataEvent, UserUpdatedEvent,
    },
};
use showtimes_fs::{FsFileKind, FsPool};
use showtimes_gql_common::{
    ClientIp, DbErrorExt, GQLErrorCode, GQLErrorExt, OkResponse, cookies::LoginCookies,
    errors::GQLError,
};
use showtimes_gql_models::users::{
    AccountMergeGQL, ConnectDiscordGQL, PasskeyChallengeGQL, PasskeyGQL, UserGQL, UserSessionGQL,
};
use showtimes_session::{
    ShowtimesAudience, ShowtimesUserClaims, ShowtimesUserSession,
    mail::{Mailer, parse_address},
    manager::{SharedSessionManager, TokenKind},
    oauth2::discord::{DiscordClient, DiscordUser as DiscordProfile},
    passkey::{self, Passkeys},
    password,
    turnstile::Turnstile,
};
use showtimes_shared::{APIKey, ulid::Ulid, ulid_serializer, ulid_to_uuid};

use crate::{begin, events_by, images::add_discord_avatar, users::lock_user};

const MINUTE: i64 = 60;
pub(crate) const HOUR: i64 = 60 * MINUTE;

/// The input to create an account
#[derive(InputObject)]
#[graphql(name = "UserRegisterInputGQL")]
pub struct UserRegisterInputGQL {
    /// The name that others see
    #[graphql(validator(min_length = 3, max_length = 128))]
    username: String,
    /// The email address to log in with
    #[graphql(validator(max_length = 254))]
    email: String,
    /// The password, at least 10 characters
    #[graphql(validator(chars_min_length = 10, chars_max_length = 128))]
    password: String,
    /// Optional locale for account emails (defaults to Indonesian)
    #[graphql(validator(max_length = 32))]
    locale: Option<String>,
    /// The token from the Turnstile widget, needed if there is a `turnstileSiteKey`
    #[graphql(validator(max_length = 2048))]
    captcha: Option<String>,
}

/// The input to start creating an account with a passkey only
#[derive(InputObject)]
#[graphql(name = "PasskeySignupInputGQL")]
pub struct PasskeySignupInputGQL {
    /// The name that others see
    #[graphql(validator(min_length = 3, max_length = 128))]
    username: String,
    /// Optional email address for account recovery and notifications
    #[graphql(validator(max_length = 254))]
    email: Option<String>,
    /// Optional locale for account emails (defaults to Indonesian)
    #[graphql(validator(max_length = 32))]
    locale: Option<String>,
    /// The token from the Turnstile widget, needed if there is a `turnstileSiteKey`
    #[graphql(validator(max_length = 2048))]
    captcha: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PendingPasskeySignup {
    username: String,
    email: Option<String>,
    locale: Option<String>,
    challenge: String,
}

fn sessions<'a>(ctx: &Context<'a>) -> &'a SharedSessionManager {
    ctx.data_unchecked()
}

/// Count an attempt, and refuse it when there were too many
pub(crate) async fn limit(
    ctx: &Context<'_>,
    action: &str,
    who: &str,
    max: u32,
    seconds: i64,
) -> async_graphql::Result<()> {
    let is_limited = sessions(ctx)
        .is_limited(action, who, max, seconds)
        .await
        .extend_error(GQLErrorCode::SessionError, |_| {})?;
    if is_limited {
        return GQLError::new(
            "Too many attempts, try again later",
            GQLErrorCode::TooManyRequests,
        )
        .into();
    }
    Ok(())
}

async fn limit_ip(ctx: &Context<'_>, action: &str, max: u32) -> async_graphql::Result<()> {
    let ip = ctx.data_opt::<ClientIp>().map_or("unknown", |ip| &ip.0);
    limit(ctx, &format!("{action}:ip"), ip, max, 15 * MINUTE).await
}

/// Refuse bots, if there is something to tell them by
async fn check_captcha(ctx: &Context<'_>, token: Option<String>) -> async_graphql::Result<()> {
    let Some(turnstile) = ctx.data_opt::<Turnstile>() else {
        return Ok(());
    };
    let is_person = match token.as_deref() {
        None | Some("") => false,
        Some(token) => turnstile.check(token).await.map_err(|err| {
            tracing::error!("Failed to check a captcha: {err}");
            GQLError::new(
                "The captcha cannot be checked right now, try again later",
                GQLErrorCode::CaptchaUnavailable,
            )
        })?,
    };
    if !is_person {
        return GQLError::new(
            "The captcha is missing, wrong or expired",
            GQLErrorCode::CaptchaFailed,
        )
        .into();
    }
    Ok(())
}

fn check_email(email: &str) -> async_graphql::Result<String> {
    Ok(parse_address(email).ok_or_else(|| {
        GQLError::new(
            "This is not a valid email address",
            GQLErrorCode::InvalidRequest,
        )
    })?)
}

async fn hash_password(password: String) -> async_graphql::Result<String> {
    password::hash(password)
        .await
        .extend_error(GQLErrorCode::InternalServerError, |_| {})
}

fn email_taken() -> GQLError {
    GQLError::new(
        "There is an account with this email address already",
        GQLErrorCode::UserAlreadyExists,
    )
}

/// Save a user whose email changed, someone else may have that email
async fn save_email(
    tx: &mut Transaction<'_, Postgres>,
    user: &mut User,
) -> async_graphql::Result<()> {
    match users::save(tx, user).await {
        Err(err)
            if err
                .as_database_error()
                .is_some_and(|err| err.constraint() == Some("users_email_key")) =>
        {
            email_taken().into()
        }
        result => result.db_error(GQLErrorCode::UserUpdateError),
    }
}

/// Send an email while the request goes on, so it takes the same time with and without one
fn send_verification(ctx: &Context<'_>, user: &User, locale: Option<String>) {
    let (Some(mailer), Some(email)) = (ctx.data_opt::<Mailer>().cloned(), user.email.clone())
    else {
        return;
    };
    let (sessions, id) = (sessions(ctx).clone(), user.id);
    tokio::spawn(async move {
        let sending = async {
            let token = sessions
                .create_token(TokenKind::VerifyEmail, id, &email)
                .await?;
            mailer
                .send_verification(&email, &token, locale.as_deref())
                .await
        };
        if let Err(err) = sending.await {
            tracing::error!("Failed to send the verification email of user {id}: {err}");
        }
    });
}

/// Create a session, and the token to refresh it with
async fn new_session(
    ctx: &Context<'_>,
    user: &User,
) -> async_graphql::Result<(ShowtimesUserSession, String)> {
    let config = ctx.data_unchecked::<Arc<showtimes_shared::Config>>();
    let manager = sessions(ctx);
    let signer = manager.get_signer();

    let created =
        showtimes_session::create_session(user.id, config.jwt.get_expiration() as i64, signer)
            .extend_error(GQLErrorCode::SessionCreateError, |e| {
                e.set("id", user.id.to_string())
            })?;

    manager
        .set_session(created.0.get_token(), created.0.get_claims())
        .await
        .extend_error(GQLErrorCode::SessionStoreError, |e| {
            e.set("id", user.id.to_string())
        })?;
    Ok(created)
}

/// Create a session for someone else to use, this never changes who is logged in
pub async fn create_session(
    ctx: &Context<'_>,
    user: &User,
) -> async_graphql::Result<UserSessionGQL> {
    let (session, _) = new_session(ctx, user).await?;
    Ok(UserSessionGQL::new(user, Some(session.get_token())))
}

/// Log a user in
async fn start_session(ctx: &Context<'_>, user: &User) -> async_graphql::Result<UserSessionGQL> {
    let Some(cookies) = ctx.data_opt::<LoginCookies>() else {
        return create_session(ctx, user).await;
    };

    let (session, refresh_token) = new_session(ctx, user).await?;
    sessions(ctx)
        .set_refresh_session(&refresh_token, session.get_token())
        .await
        .extend_error(GQLErrorCode::SessionRefreshStoreError, |e| {
            e.set("id", user.id.to_string())
        })?;
    ctx.append_http_header("set-cookie", cookies.save_session(session.get_token()));
    ctx.append_http_header("set-cookie", cookies.save_refresh(&refresh_token));
    Ok(UserSessionGQL::new(user, None))
}

fn push_security(events: &mut Events, user: &User, change: UserSecurityChange) {
    let event = UserSecurityChangedEvent {
        id: user.id,
        change,
    };
    events.push(EventKind::UserSecurityChanged, event);
}

/// Log out everywhere, then log in again
async fn restart_session(ctx: &Context<'_>, user: &User) -> async_graphql::Result<UserSessionGQL> {
    sessions(ctx)
        .end_sessions(user.id)
        .await
        .extend_error(GQLErrorCode::SessionDeleteError, |_| {})?;
    start_session(ctx, user).await
}

pub async fn register(
    ctx: &Context<'_>,
    input: UserRegisterInputGQL,
) -> async_graphql::Result<UserSessionGQL> {
    limit_ip(ctx, "register", 10).await?;
    check_captcha(ctx, input.captcha).await?;
    let mut user = User::new(input.username, None);
    user.email = Some(check_email(&input.email)?);
    user.password_hash = Some(hash_password(input.password).await?);

    let mut tx = begin(ctx).await?;
    save_email(&mut tx, &mut user).await?;
    let mut events = events_by(ctx, &user);
    events.push(EventKind::UserCreated, UserCreatedEvent::from(&user));
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::UserCreateError)?;

    send_verification(ctx, &user, input.locale);
    start_session(ctx, &user).await
}

pub async fn login(
    ctx: &Context<'_>,
    email: String,
    password: String,
) -> async_graphql::Result<UserSessionGQL> {
    let email = email.trim();
    limit_ip(ctx, "login", 50).await?;
    limit(ctx, "login:email", &email.to_lowercase(), 10, 15 * MINUTE).await?;

    let db = ctx.data_unchecked::<showtimes_db::DatabaseShared>();
    let user = users::find_by_email(db, email)
        .await
        .db_error(GQLErrorCode::UserRequestFails)?;
    let hash = user.as_ref().and_then(|user| user.password_hash.clone());
    match (password::verify(password, hash).await, user) {
        (true, Some(user)) => start_session(ctx, &user).await,
        _ => GQLError::new(
            "Wrong email or password",
            GQLErrorCode::UserWrongCredentials,
        )
        .into(),
    }
}

/// Someone who took over a session must not be able to stay, so changing how to log in needs the
/// password if there is one
async fn check_current_password(user: &User, current: Option<String>) -> async_graphql::Result<()> {
    if user.password_hash.is_some()
        && !password::verify(current.unwrap_or_default(), user.password_hash.clone()).await
    {
        return GQLError::new(
            "The current password is wrong",
            GQLErrorCode::UserWrongCredentials,
        )
        .into();
    }
    Ok(())
}

pub async fn set_password(
    ctx: &Context<'_>,
    requester: &User,
    new_password: String,
    email: Option<String>,
    current: Option<String>,
) -> async_graphql::Result<UserSessionGQL> {
    let id = requester.id.to_string();
    limit(ctx, "password", &id, 10, 15 * MINUTE).await?;
    let email = email.as_deref().map(check_email).transpose()?;
    let hash = hash_password(new_password).await?;

    let mut tx = begin(ctx).await?;
    let mut user = lock_user(&mut tx, requester.id).await?;
    check_current_password(&user, current).await?;
    let is_new_email = email.is_some() && email != user.email;
    if is_new_email {
        user.email = email;
        user.email_verified_at = None;
    }
    if user.email.is_none() {
        return GQLError::new(
            "An email address is needed together with the password",
            GQLErrorCode::MissingRequiredField,
        )
        .into();
    }
    let change = match user.password_hash.replace(hash) {
        Some(_) => UserSecurityChange::PasswordChanged,
        None => UserSecurityChange::PasswordSet,
    };
    save_email(&mut tx, &mut user).await?;
    let mut events = events_by(ctx, &user);
    push_security(&mut events, &user, change);
    if is_new_email {
        push_security(&mut events, &user, UserSecurityChange::EmailChanged);
    }
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;

    if is_new_email {
        send_verification(ctx, &user, None);
    }
    restart_session(ctx, &user).await
}

fn need_mailer<'a>(ctx: &Context<'a>) -> async_graphql::Result<&'a Mailer> {
    Ok(ctx.data_opt::<Mailer>().ok_or_else(|| {
        GQLError::new(
            "This server cannot send emails",
            GQLErrorCode::EmailNotAvailable,
        )
    })?)
}

async fn take_token<T: serde::de::DeserializeOwned>(
    ctx: &Context<'_>,
    kind: TokenKind,
    token: &str,
) -> async_graphql::Result<(Ulid, T)> {
    Ok(sessions(ctx)
        .take_token(kind, token)
        .await
        .extend_error(GQLErrorCode::SessionError, |_| {})?
        .ok_or_else(invalid_token)?)
}

fn invalid_token() -> GQLError {
    GQLError::new(
        "This token is wrong, expired or used already",
        GQLErrorCode::InvalidToken,
    )
}

pub async fn request_verification(
    ctx: &Context<'_>,
    user: &User,
    locale: Option<String>,
) -> async_graphql::Result<OkResponse> {
    need_mailer(ctx)?;
    limit(ctx, "verify-email", &user.id.to_string(), 5, HOUR).await?;
    if user.email_verified_at.is_none() {
        send_verification(ctx, user, locale);
    }
    Ok(OkResponse::ok("The email is on its way"))
}

pub async fn verify_email(ctx: &Context<'_>, token: String) -> async_graphql::Result<OkResponse> {
    let (id, email) = take_token::<String>(ctx, TokenKind::VerifyEmail, &token).await?;

    let mut tx = begin(ctx).await?;
    let mut user = lock_user(&mut tx, id).await?;
    // The address could have changed since
    if user.email != Some(email) {
        return invalid_token().into();
    }
    user.email_verified_at = Some(jiff::Timestamp::now());
    users::save(&mut tx, &mut user)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;
    let mut events = events_by(ctx, &user);
    push_security(&mut events, &user, UserSecurityChange::EmailVerified);
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;
    Ok(OkResponse::ok("The email address is verified"))
}

/// Whoever reads the emails may take over the account.
///
/// Someone could have registered with the address of another person and connected their own Discord,
/// or added a passkey or an API key. Those would still work after the reset, so that needs a
/// verified address.
async fn can_reset_password(
    db: impl showtimes_db::sqlx::PgExecutor<'_>,
    user: &User,
) -> showtimes_db::sqlx::Result<bool> {
    if user.email_verified_at.is_some() {
        return Ok(true);
    }
    Ok(user.discord_meta.is_none()
        && user.api_key.is_empty()
        && passkeys::find_by_user(db, user.id).await?.is_empty())
}

pub async fn request_password_reset(
    ctx: &Context<'_>,
    email: String,
    locale: Option<String>,
    captcha: Option<String>,
) -> async_graphql::Result<OkResponse> {
    let mailer = need_mailer(ctx)?.clone();
    let email = check_email(&email)?;
    limit_ip(ctx, "reset", 20).await?;
    // Before the limit for the address, otherwise bots could use that up for someone
    check_captcha(ctx, captcha).await?;
    limit(ctx, "reset:email", &email.to_lowercase(), 3, HOUR).await?;

    // The answer is the same and takes the same time, whether there is an account or not
    let sessions = sessions(ctx).clone();
    let db = ctx.data_unchecked::<showtimes_db::DatabaseShared>().clone();
    tokio::spawn(async move {
        let sending = async {
            let user = users::find_by_email(&db, &email).await?;
            if let Some(user) = user
                && let Some(email) = &user.email
                && can_reset_password(&db, &user).await?
            {
                let token = sessions
                    .create_token(TokenKind::ResetPassword, user.id, email)
                    .await?;
                mailer
                    .send_password_reset(email, &token, locale.as_deref())
                    .await?;
            }
            Ok::<_, showtimes_session::mail::MailError>(())
        };
        if let Err(err) = sending.await {
            tracing::error!("Failed to send a password reset: {err}");
        }
    });
    Ok(OkResponse::ok(
        "If there is an account with this address, the email is on its way",
    ))
}

pub async fn reset_password(
    ctx: &Context<'_>,
    token: String,
    new_password: String,
) -> async_graphql::Result<UserSessionGQL> {
    let (id, email) = take_token::<String>(ctx, TokenKind::ResetPassword, &token).await?;
    let hash = hash_password(new_password).await?;

    let mut tx = begin(ctx).await?;
    let mut user = lock_user(&mut tx, id).await?;
    // Both could have changed since
    if user.email != Some(email)
        || !can_reset_password(&mut *tx, &user)
            .await
            .db_error(GQLErrorCode::UserRequestFails)?
    {
        return invalid_token().into();
    }
    user.password_hash = Some(hash);
    // They got the email, so the address is theirs
    user.email_verified_at
        .get_or_insert_with(jiff::Timestamp::now);
    users::save(&mut tx, &mut user)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;
    let mut events = events_by(ctx, &user);
    push_security(&mut events, &user, UserSecurityChange::PasswordReset);
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;

    restart_session(ctx, &user).await
}

fn check_state(
    ctx: &Context<'_>,
    state: &str,
    audience: ShowtimesAudience,
) -> async_graphql::Result<ShowtimesUserClaims> {
    use showtimes_session::SessionErrorKind;

    Ok(
        showtimes_session::verify_session(state, sessions(ctx).get_signer(), audience).map_err(
            |err| {
                let code = match err.kind() {
                    SessionErrorKind::ExpiredSignature => GQLErrorCode::ExpiredToken,
                    SessionErrorKind::InvalidAudience => GQLErrorCode::UserInvalidAudience,
                    SessionErrorKind::InvalidSignature => GQLErrorCode::UserInvalidSignature,
                    _ => GQLErrorCode::InvalidToken,
                };
                GQLError::new(err.to_string(), code)
            },
        )?,
    )
}

/// Ask Discord who this is
async fn load_discord(
    ctx: &Context<'_>,
    code: &str,
) -> async_graphql::Result<(DiscordProfile, DiscordUser)> {
    let config = ctx.data_unchecked::<Arc<showtimes_shared::Config>>();
    let discord = ctx.data_unchecked::<Arc<DiscordClient>>();

    let exchanged = discord
        .exchange_code(code, &config.discord.redirect_url)
        .await
        .map_err(|err| GQLError::new(err.to_string(), GQLErrorCode::SessionExchangeError))?;
    let profile = discord
        .get_user(&exchanged.access_token)
        .await
        .map_err(|err| GQLError::new(err.to_string(), GQLErrorCode::SessionUserInfoError))?;

    let cipher = ctx.data_unchecked::<Cipher>();
    let encrypt = |secret, token: &str| {
        cipher
            .encrypt(secret, token)
            .map_err(|err| GQLError::new(err, GQLErrorCode::SessionExchangeError))
    };
    let access_token = encrypt(
        Secret::DiscordAccessToken(&profile.id),
        &exchanged.access_token,
    )?;
    let refresh_token = exchanged
        .refresh_token
        .map(|token| encrypt(Secret::DiscordRefreshToken(&profile.id), &token))
        .transpose()?;

    let expires_in = jiff::SignedDuration::from_secs(exchanged.expires_in as i64);
    let expires_at = jiff::Timestamp::now()
        .checked_add(expires_in)
        .unwrap_or(jiff::Timestamp::MAX);
    let discord_user = DiscordUser {
        id: profile.id.clone(),
        username: profile.username.clone(),
        avatar: profile.avatar.clone(),
        access_token: Some(access_token),
        refresh_token,
        expires_at: Some(expires_at.as_second()),
        scopes: exchanged.scope.split_whitespace().map(Into::into).collect(),
    };
    Ok((profile, discord_user))
}

/// Set the Discord user of an account, and what changed
fn set_discord(user: &mut User, discord: DiscordUser) -> UserUpdatedEvent {
    let mut before = UserUpdatedDataEvent::default();
    let mut after = UserUpdatedDataEvent::default();
    if let Some(old) = &user.discord_meta {
        before.set_discord_meta(old);
    }
    after.set_discord_meta(&discord);

    // This account was made for them, until now
    if !user.registered {
        before.set_name(&user.username);
        user.username = discord.username.clone();
        after.set_name(&user.username);
        user.registered = true;
    }
    user.discord_meta = Some(discord);
    UserUpdatedEvent::new(user.id, before, after)
}

/// Use the address that Discord has checked, if the user has none and nobody else has it
async fn add_discord_email(
    tx: &mut Transaction<'_, Postgres>,
    user: &mut User,
    profile: &DiscordProfile,
) -> async_graphql::Result<()> {
    if user.email.is_none()
        && profile.verified == Some(true)
        && let Some(email) = profile.email.as_deref().and_then(parse_address)
        && users::find_by_email(&mut **tx, &email)
            .await
            .db_error(GQLErrorCode::UserRequestFails)?
            .is_none()
    {
        user.email = Some(email);
        user.email_verified_at = Some(jiff::Timestamp::now());
    }
    Ok(())
}

pub async fn login_discord(
    ctx: &Context<'_>,
    code: String,
    state: String,
) -> async_graphql::Result<UserSessionGQL> {
    check_state(ctx, &state, ShowtimesAudience::DiscordAuth)?;
    let (profile, discord) = load_discord(ctx, &code).await?;

    let mut tx = begin(ctx).await?;
    let known = users::find_by_discord_ids(&mut *tx, std::slice::from_ref(&discord.id))
        .await
        .db_error(GQLErrorCode::UserRequestFails)?
        .pop();

    let (mut user, events) = if let Some(known) = known {
        let mut user = lock_user(&mut tx, known.id).await?;
        let event = set_discord(&mut user, discord);
        let had_email = user.email.is_some();
        add_discord_email(&mut tx, &mut user, &profile).await?;
        users::save(&mut tx, &mut user)
            .await
            .db_error(GQLErrorCode::UserUpdateError)?;
        let mut events = events_by(ctx, &user);
        events.push(EventKind::UserUpdated, event);
        if !had_email && user.email.is_some() {
            push_security(&mut events, &user, UserSecurityChange::EmailChanged);
        }
        (user, events)
    } else {
        // Having the same email does not prove that it is the same person, the password does
        if let (Some(email), Some(true)) = (&profile.email, profile.verified)
            && let Some(user) = users::find_by_email(&mut *tx, email)
                .await
                .db_error(GQLErrorCode::UserRequestFails)?
            && user.email_verified_at.is_some()
            && user.password_hash.is_some()
        {
            return GQLError::new(
                "There is an account with the email address of this Discord user. Log in with the password, then connect Discord",
                GQLErrorCode::UserConnectDiscordFirst,
            )
            .into();
        }

        let mut user = User::new(profile.username.clone(), Some(discord));
        add_discord_email(&mut tx, &mut user, &profile).await?;
        users::save(&mut tx, &mut user)
            .await
            .db_error(GQLErrorCode::UserCreateError)?;
        let mut events = events_by(ctx, &user);
        events.push(EventKind::UserCreated, UserCreatedEvent::from(&user));
        (user, events)
    };
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;
    add_discord_avatar(ctx, &mut user).await;

    start_session(ctx, &user).await
}

pub fn discord_connect_url(ctx: &Context<'_>, requester: &User) -> async_graphql::Result<String> {
    let config = ctx.data_unchecked::<Arc<showtimes_shared::Config>>();
    let discord = ctx.data_unchecked::<Arc<DiscordClient>>();
    let state =
        showtimes_session::create_discord_connect_state(requester.id, sessions(ctx).get_signer())
            .extend_error(GQLErrorCode::SessionCreateError, |_| {})?;
    Ok(discord.authorize_url(&config.discord.redirect_url, &state))
}

/// Lock this user and the other one with this Discord ID, if there is one
async fn lock_both(
    tx: &mut Transaction<'_, Postgres>,
    id: Ulid,
    discord_id: &str,
) -> async_graphql::Result<(User, Option<User>)> {
    let known = users::find_by_discord_ids(&mut **tx, &[discord_id.to_string()])
        .await
        .db_error(GQLErrorCode::UserRequestFails)?;
    let ids: Vec<Ulid> = known.iter().map(|user| user.id).chain([id]).collect();

    let mut user = None;
    let mut other = None;
    for locked in users::find_for_update(tx, &ids)
        .await
        .db_error(GQLErrorCode::UserRequestFails)?
    {
        let discord = locked.discord_meta.as_ref();
        if locked.id == id {
            user = Some(locked);
        } else if discord.is_some_and(|discord| discord.id == discord_id) {
            other = Some(locked);
        }
    }

    let user = user.ok_or_else(|| GQLError::new("User not found", GQLErrorCode::UserNotFound))?;
    if let Some(current) = &user.discord_meta
        && current.id != discord_id
    {
        return GQLError::new(
            "Another Discord user is connected, disconnect that one first",
            GQLErrorCode::UserDiscordConnected,
        )
        .into();
    }
    // Not the email: accounts that only use Discord can have the one from there
    if other
        .as_ref()
        .is_some_and(|other| other.password_hash.is_some())
    {
        return GQLError::new(
            "This Discord user is connected to an account with its own password. Log in to that one and disconnect Discord first",
            GQLErrorCode::UserDiscordTaken,
        )
        .into();
    }
    Ok((user, other))
}

/// Move everything from `gone` into `user`, and delete `gone`
async fn merge(
    ctx: &Context<'_>,
    mut tx: Transaction<'_, Postgres>,
    mut user: User,
    gone: User,
    discord: DiscordUser,
) -> async_graphql::Result<User> {
    users::merge(&mut tx, user.id, gone.id)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;
    let event = set_discord(&mut user, discord);
    let merged = UserMergedEvent::new(user.id, &gone);
    user.kind = user.kind.max(gone.kind);
    user.api_key.extend(gone.api_key);
    user.avatar = user.avatar.or(gone.avatar);
    users::save(&mut tx, &mut user)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;

    let mut events = events_by(ctx, &user);
    events.push(EventKind::UserMerged, merged);
    events.push(EventKind::UserUpdated, event);
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;

    // Their sessions stopped working together with the account, this is for the refresh tokens
    if let Err(err) = sessions(ctx).end_sessions(gone.id).await {
        tracing::error!(
            "Failed to end the sessions of merged user {}: {err}",
            gone.id
        );
    }
    Ok(user)
}

pub async fn connect_discord(
    ctx: &Context<'_>,
    requester: &User,
    code: String,
    state: String,
) -> async_graphql::Result<ConnectDiscordGQL> {
    let claims = check_state(ctx, &state, ShowtimesAudience::DiscordConnect)?;
    if claims.get_metadata() != requester.id.to_string() {
        return GQLError::new(
            "This was started by another account",
            GQLErrorCode::UserInvalidAudience,
        )
        .into();
    }
    let (_, discord) = load_discord(ctx, &code).await?;

    let mut tx = begin(ctx).await?;
    let (mut user, other) = lock_both(&mut tx, requester.id, &discord.id).await?;
    let mut waiting = None;
    match other {
        Some(other) if other.registered => {
            let token = sessions(ctx)
                .create_token(
                    TokenKind::MergeAccount,
                    user.id,
                    &(other.id.to_string(), &discord.id),
                )
                .await
                .extend_error(GQLErrorCode::SessionError, |_| {})?;
            waiting = Some(AccountMergeGQL::new(token, &other));
        }
        Some(placeholder) => user = merge(ctx, tx, user, placeholder, discord).await?,
        None => {
            let event = set_discord(&mut user, discord);
            users::save(&mut tx, &mut user)
                .await
                .db_error(GQLErrorCode::UserUpdateError)?;
            let mut events = events_by(ctx, &user);
            events.push(EventKind::UserUpdated, event);
            events
                .commit(tx)
                .await
                .db_error(GQLErrorCode::UserUpdateError)?;
        }
    }
    add_discord_avatar(ctx, &mut user).await;
    let requester = (&user).into();
    Ok(ConnectDiscordGQL::new(
        UserGQL::from(user).with_requester(requester),
        waiting,
    ))
}

pub async fn confirm_merge(
    ctx: &Context<'_>,
    requester: &User,
    token: String,
) -> async_graphql::Result<UserGQL> {
    let (id, (other_id, discord_id)) =
        take_token::<(String, String)>(ctx, TokenKind::MergeAccount, &token).await?;
    if id != requester.id {
        return invalid_token().into();
    }

    let mut tx = begin(ctx).await?;
    let (user, other) = lock_both(&mut tx, id, &discord_id).await?;
    let Some((other, discord)) = other
        .filter(|other| other.id.to_string() == other_id)
        .and_then(|other| other.discord_meta.clone().map(|discord| (other, discord)))
    else {
        return invalid_token().into();
    };
    let mut user = merge(ctx, tx, user, other, discord).await?;
    add_discord_avatar(ctx, &mut user).await;
    let requester = (&user).into();
    Ok(UserGQL::from(user).with_requester(requester))
}

pub async fn disconnect_discord(
    ctx: &Context<'_>,
    requester: &User,
) -> async_graphql::Result<UserGQL> {
    let mut tx = begin(ctx).await?;
    let mut user = lock_user(&mut tx, requester.id).await?;
    let has_passkey = !passkeys::find_by_user(&mut *tx, requester.id)
        .await
        .db_error(GQLErrorCode::UserRequestFails)?
        .is_empty();
    if user.password_hash.is_none() && !has_passkey {
        return GQLError::new(
            "Set an email address and a password, or add a passkey first, there is no other way to log in",
            GQLErrorCode::MissingRequiredField,
        )
        .into();
    }

    if let Some(discord) = user.discord_meta.take() {
        let mut before = UserUpdatedDataEvent::default();
        before.set_discord_meta(&discord);
        users::save(&mut tx, &mut user)
            .await
            .db_error(GQLErrorCode::UserUpdateError)?;
        let mut events = events_by(ctx, &user);
        events.push(
            EventKind::UserUpdated,
            UserUpdatedEvent::new(user.id, before, UserUpdatedDataEvent::default()),
        );
        events
            .commit(tx)
            .await
            .db_error(GQLErrorCode::UserUpdateError)?;
    }
    let requester = (&user).into();
    Ok(UserGQL::from(user).with_requester(requester))
}

/// Delete an account with its memberships, roles and ways to log in. Admins can delete others too.
pub async fn delete_user(
    ctx: &Context<'_>,
    requester: &User,
    id: Option<Ulid>,
    current: Option<String>,
) -> async_graphql::Result<OkResponse> {
    let id = id.unwrap_or(requester.id);
    let is_own = id == requester.id;
    limit(ctx, "password", &requester.id.to_string(), 10, 15 * MINUTE).await?;

    let mut tx = begin(ctx).await?;
    let refused = || {
        GQLError::new(
            "User does not have permission to delete this user",
            GQLErrorCode::UserInsufficientPrivilege,
        )
    };
    // Before anything else, so that nobody can find out which IDs exist
    if !is_own && requester.kind == UserKind::User {
        return refused().into();
    }
    let user = lock_user(&mut tx, id).await?;
    if is_own {
        check_current_password(&user, current).await?;
    } else if user.kind != UserKind::User && requester.kind != UserKind::Owner {
        return refused().into();
    }
    if users::owns_server(&mut *tx, id)
        .await
        .db_error(GQLErrorCode::UserRequestFails)?
    {
        return GQLError::new(
            "This user owns a server, delete it or choose another owner first",
            GQLErrorCode::UserOwnsServer,
        )
        .into();
    }

    users::delete(&mut *tx, &[id])
        .await
        .db_error(GQLErrorCode::UserDeleteError)?;
    let mut events = events_by(ctx, requester);
    events.push(EventKind::UserDeleted, UserDeletedEvent::from(&user));
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::UserDeleteError)?;

    // The account is gone already, so none of this is a reason to fail
    if let Err(err) = sessions(ctx).end_sessions(id).await {
        tracing::error!("Failed to end the sessions of deleted user {id}: {err}");
    }
    delete_images(ctx, &user).await;
    if is_own && let Some(cookies) = ctx.data_opt::<LoginCookies>() {
        for cookie in cookies.clear() {
            ctx.append_http_header("set-cookie", cookie);
        }
    }
    Ok(OkResponse::ok("User deleted"))
}

/// The user is gone already, so this is no reason to fail
async fn delete_images(ctx: &Context<'_>, user: &User) {
    let storage = ctx.data_unchecked::<Arc<FsPool>>();
    if user.avatar.is_some()
        && let Err(err) = storage
            .directory_delete(user.id, None, Some(FsFileKind::Images))
            .await
    {
        tracing::warn!("Failed to delete the images of user {}: {err}", user.id);
    }
}

/// Delete the placeholders that nothing needs anymore
pub async fn delete_unused_users(
    ctx: &Context<'_>,
    requester: &User,
) -> async_graphql::Result<u64> {
    let mut tx = begin(ctx).await?;
    let mut filter = UserFilter {
        unused: true,
        ..Default::default()
    };
    let found = users::list(&mut *tx, &filter, &Page::default())
        .await
        .db_error(GQLErrorCode::UserRequestFails)?;
    let ids: Vec<Ulid> = found.iter().map(|user| user.id).collect();
    // Nobody can give them a role from here on, so look again who still has none
    users::find_for_update(&mut tx, &ids)
        .await
        .db_error(GQLErrorCode::UserRequestFails)?;
    filter.ids = Some(ids);
    let unused = users::list(&mut *tx, &filter, &Page::default())
        .await
        .db_error(GQLErrorCode::UserRequestFails)?;

    let ids: Vec<Ulid> = unused.iter().map(|user| user.id).collect();
    let deleted = users::delete(&mut *tx, &ids)
        .await
        .db_error(GQLErrorCode::UserDeleteError)?;
    let mut events = events_by(ctx, requester);
    for user in &unused {
        events.push(EventKind::UserDeleted, UserDeletedEvent::from(user));
    }
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::UserDeleteError)?;
    for user in &unused {
        delete_images(ctx, user).await;
    }
    Ok(deleted)
}

fn need_passkeys<'a>(ctx: &Context<'a>) -> async_graphql::Result<&'a Passkeys> {
    Ok(ctx.data_opt::<Passkeys>().ok_or_else(|| {
        GQLError::new(
            "This server has no passkeys",
            GQLErrorCode::PasskeyNotAvailable,
        )
    })?)
}

fn passkey_refused() -> GQLError {
    GQLError::new(
        "This passkey is unknown or was refused",
        GQLErrorCode::PasskeyRefused,
    )
}

pub async fn start_passkey_registration(
    ctx: &Context<'_>,
    requester: &User,
    current: Option<String>,
) -> async_graphql::Result<PasskeyChallengeGQL> {
    let checker = need_passkeys(ctx)?;
    let id = requester.id.to_string();
    limit(ctx, "password", &id, 10, 15 * MINUTE).await?;

    let db = ctx.data_unchecked::<showtimes_db::DatabaseShared>();
    // Not the user of the request: that can be one that does not exist, for the master key
    let user = users::find_by_ids(db, &[requester.id])
        .await
        .db_error(GQLErrorCode::UserRequestFails)?
        .pop()
        .ok_or_else(|| GQLError::new("User not found", GQLErrorCode::UserNotFound))?;
    check_current_password(&user, current).await?;
    let known = passkeys::find_by_user(db, user.id)
        .await
        .db_error(GQLErrorCode::UserRequestFails)?;
    if known.len() >= 20 {
        return GQLError::new(
            "Too many passkeys, remove one first",
            GQLErrorCode::InvalidRequest,
        )
        .into();
    }

    let known: Vec<_> = known.iter().map(|p| p.credential_id.as_slice()).collect();
    let (options, challenge) = checker
        .start_registration(ulid_to_uuid(user.id).as_bytes(), &user.username, &known)
        .map_err(|err| GQLError::new(err.to_string(), GQLErrorCode::InternalServerError))?;
    let token = sessions(ctx)
        .create_token(TokenKind::AddPasskey, user.id, &challenge)
        .await
        .extend_error(GQLErrorCode::SessionError, |_| {})?;
    Ok(PasskeyChallengeGQL {
        token,
        options: Json(options),
    })
}

pub async fn finish_passkey_registration(
    ctx: &Context<'_>,
    requester: &User,
    token: String,
    credential: serde_json::Value,
    name: String,
) -> async_graphql::Result<PasskeyGQL> {
    let checker = need_passkeys(ctx)?;
    let (id, challenge) = take_token::<String>(ctx, TokenKind::AddPasskey, &token).await?;
    if id != requester.id {
        return invalid_token().into();
    }
    let new = checker
        .finish_registration(&credential, &challenge)
        .map_err(|err| {
            tracing::warn!("New passkey of user {id} was refused: {err}");
            passkey_refused()
        })?;

    let passkey = Passkey {
        id: ulid_serializer::default(),
        user: id,
        name,
        credential_id: new.credential_id,
        public_key: new.public_key,
        counter: new.counter,
        created: jiff::Timestamp::now(),
        last_used: None,
    };
    let mut tx = begin(ctx).await?;
    passkeys::save(&mut *tx, &passkey)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;
    let mut events = events_by(ctx, requester);
    let name = passkey.name.clone();
    push_security(
        &mut events,
        requester,
        UserSecurityChange::PasskeyAdded { name },
    );
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;
    Ok(passkey.into())
}

pub async fn start_passkey_login(ctx: &Context<'_>) -> async_graphql::Result<PasskeyChallengeGQL> {
    let checker = need_passkeys(ctx)?;
    // More than the others, a login page can ask for one before anyone wants to log in
    limit_ip(ctx, "passkey-start", 200).await?;
    let (options, challenge) = checker
        .start_login()
        .map_err(|err| GQLError::new(err.to_string(), GQLErrorCode::InternalServerError))?;
    let token = sessions(ctx)
        .create_token(
            TokenKind::LoginPasskey,
            ulid_serializer::default(),
            &challenge,
        )
        .await
        .extend_error(GQLErrorCode::SessionError, |_| {})?;
    Ok(PasskeyChallengeGQL {
        token,
        options: Json(options),
    })
}

pub async fn login_passkey(
    ctx: &Context<'_>,
    token: String,
    credential: serde_json::Value,
) -> async_graphql::Result<UserSessionGQL> {
    let checker = need_passkeys(ctx)?;
    limit_ip(ctx, "passkey", 50).await?;
    let (_, challenge) = take_token::<String>(ctx, TokenKind::LoginPasskey, &token).await?;
    let credential_id = passkey::credential_id(&credential).ok_or_else(passkey_refused)?;

    let mut tx = begin(ctx).await?;
    let mut saved = passkeys::find_for_update(&mut *tx, &credential_id)
        .await
        .db_error(GQLErrorCode::UserRequestFails)?
        .ok_or_else(passkey_refused)?;
    saved.counter = checker
        .finish_login(&credential, &challenge, &saved.public_key, saved.counter)
        .map_err(|err| {
            tracing::warn!("Passkey {} was refused: {err}", saved.id);
            passkey_refused()
        })?;
    saved.last_used = Some(jiff::Timestamp::now());
    passkeys::save(&mut *tx, &saved)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;
    let user = users::find_by_ids(&mut *tx, &[saved.user])
        .await
        .db_error(GQLErrorCode::UserRequestFails)?
        .pop()
        .ok_or_else(passkey_refused)?;
    tx.commit().await.db_error(GQLErrorCode::UserUpdateError)?;

    start_session(ctx, &user).await
}

pub async fn start_passkey_signup(
    ctx: &Context<'_>,
    input: PasskeySignupInputGQL,
) -> async_graphql::Result<PasskeyChallengeGQL> {
    let checker = need_passkeys(ctx)?;
    limit_ip(ctx, "register", 10).await?;
    check_captcha(ctx, input.captcha).await?;

    let email = input.email.as_deref().map(check_email).transpose()?;
    if let Some(email) = &email {
        let db = ctx.data_unchecked::<showtimes_db::DatabaseShared>();
        if users::find_by_email(db, email)
            .await
            .db_error(GQLErrorCode::UserRequestFails)?
            .is_some()
        {
            return email_taken().into();
        }
    }

    let user_id = ulid_serializer::default();
    let (options, challenge) = checker
        .start_registration(ulid_to_uuid(user_id).as_bytes(), &input.username, &[])
        .map_err(|err| GQLError::new(err.to_string(), GQLErrorCode::InternalServerError))?;
    let pending = PendingPasskeySignup {
        username: input.username,
        email,
        locale: input.locale,
        challenge,
    };
    let token = sessions(ctx)
        .create_token(TokenKind::SignupPasskey, user_id, &pending)
        .await
        .extend_error(GQLErrorCode::SessionError, |_| {})?;
    Ok(PasskeyChallengeGQL {
        token,
        options: Json(options),
    })
}

pub async fn finish_passkey_signup(
    ctx: &Context<'_>,
    token: String,
    credential: serde_json::Value,
    name: String,
) -> async_graphql::Result<UserSessionGQL> {
    let checker = need_passkeys(ctx)?;
    limit_ip(ctx, "register", 10).await?;
    let (id, pending) =
        take_token::<PendingPasskeySignup>(ctx, TokenKind::SignupPasskey, &token).await?;
    let new = checker
        .finish_registration(&credential, &pending.challenge)
        .map_err(|err| {
            tracing::warn!("New passkey signup for user {id} was refused: {err}");
            passkey_refused()
        })?;

    let mut user = User::new(pending.username, None);
    user.id = id;
    user.email = pending.email;
    let passkey = Passkey {
        id: ulid_serializer::default(),
        user: id,
        name,
        credential_id: new.credential_id,
        public_key: new.public_key,
        counter: new.counter,
        created: jiff::Timestamp::now(),
        last_used: None,
    };

    let mut tx = begin(ctx).await?;
    save_email(&mut tx, &mut user).await?;
    passkeys::save(&mut *tx, &passkey)
        .await
        .db_error(GQLErrorCode::UserCreateError)?;
    let mut events = events_by(ctx, &user);
    events.push(EventKind::UserCreated, UserCreatedEvent::from(&user));
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::UserCreateError)?;

    send_verification(ctx, &user, pending.locale);
    start_session(ctx, &user).await
}

pub async fn create_calendar(ctx: &Context<'_>, user: &User) -> async_graphql::Result<String> {
    let key = APIKey::new();
    calendars::save(ctx.data_unchecked::<DatabaseShared>(), user.id, key)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;
    Ok(format!("/calendar/{}.ics", key.as_uuid().simple()))
}

pub async fn delete_calendar(ctx: &Context<'_>, user: &User) -> async_graphql::Result<OkResponse> {
    calendars::delete(ctx.data_unchecked::<DatabaseShared>(), user.id)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;
    Ok(OkResponse::ok("Calendar deleted"))
}

pub async fn remove_passkey(
    ctx: &Context<'_>,
    requester: &User,
    id: Ulid,
) -> async_graphql::Result<OkResponse> {
    let mut tx = begin(ctx).await?;
    let user = lock_user(&mut tx, requester.id).await?;
    let known = passkeys::find_by_user(&mut *tx, user.id)
        .await
        .db_error(GQLErrorCode::UserRequestFails)?;
    if user.password_hash.is_none()
        && user.discord_meta.is_none()
        && known.len() <= 1
        && known.iter().any(|p| p.id == id)
    {
        return GQLError::new(
            "Add a password, connect Discord, or add another passkey first, there is no other way to log in",
            GQLErrorCode::MissingRequiredField,
        )
        .into();
    }
    let Some(passkey) = known.into_iter().find(|p| p.id == id) else {
        return Err(passkey_refused().into());
    };
    passkeys::delete(&mut *tx, requester.id, id)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;
    let mut events = events_by(ctx, requester);
    let name = passkey.name;
    push_security(
        &mut events,
        requester,
        UserSecurityChange::PasskeyRemoved { name },
    );
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::UserUpdateError)?;
    Ok(OkResponse::ok("The passkey is removed"))
}

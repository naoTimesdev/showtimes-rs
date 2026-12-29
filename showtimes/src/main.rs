#![doc = include_str!("../README.md")]

use std::{sync::Arc, time::Duration};

use axum::{Router, http::HeaderValue, response::IntoResponse, routing::get};
use color_eyre::eyre::{OptionExt, bail, eyre};
use routes::graphql::{GRAPHQL_ROUTE, GRAPHQL_WS_ROUTE};
use serde_json::json;
use showtimes_fs::{FsFileKind, FsPool, s3::S3FsCredentials};
use showtimes_session::oauth2::discord::DiscordClient;
use showtimes_shared::Config;
use tokio::{net::TcpListener, task::JoinSet};
use tower_http::{cors::CorsLayer, limit::RequestBodyLimitLayer, trace::TraceLayer};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

mod import;
mod routes;
mod state;
mod tasks;

/// The biggest image that can be uploaded, and 2 MiB for the query itself
const MAX_REQUEST_SIZE: usize = showtimes_gql_common::MAX_IMAGE_SIZE as usize + 2 * 1024 * 1024;
const ASSET_ICON: &[u8] = include_bytes!("../assets/icon.ico");

/// The images for servers and projects without their own, by their key in the storage
const DEFAULT_IMAGES: [(&str, &[u8]); 2] = [
    ("server", include_bytes!("../assets/default-server.png")),
    ("project", include_bytes!("../assets/default-project.png")),
];

/// The API gives out links to these, so they have to be in the storage
async fn store_default_images(fs: &FsPool) -> color_eyre::Result<()> {
    for (key, bytes) in DEFAULT_IMAGES {
        let kind = Some(FsFileKind::Invalids);
        if !fs
            .file_exists(key, "default.png", None, kind.clone())
            .await?
        {
            fs.file_stream_upload(key, "default.png", std::io::Cursor::new(bytes), None, kind)
                .await?;
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> color_eyre::Result<()> {
    color_eyre::install()?;

    // get current working directory
    let cwd = std::env::current_dir().unwrap();

    let commit_hash = env!("GIT_COMMIT");
    let commit_short = commit_hash.get(..8).unwrap_or(commit_hash);

    // load the configuration file
    let config = match Config::async_load(cwd.join("config.toml")).await {
        Ok(config) => config,
        Err(e) => {
            eprintln!("Failed to load configuration: {e}");
            bail!("Failed to load configuration");
        }
    };

    let log_dir = match &config.log_directory {
        Some(log_dir) => {
            // Create the directory if not exists
            tokio::fs::create_dir_all(log_dir).await?;

            log_dir.clone()
        }
        None => {
            // Use cwd/logs
            let log_dir = cwd.join("logs");

            // Create the directory if not exists
            tokio::fs::create_dir_all(&log_dir).await?;

            log_dir.to_str().unwrap().to_string()
        }
    };
    let log_file = tracing_appender::rolling::daily(log_dir, "showtimes.log");
    let (non_blocking, _guard) = tracing_appender::non_blocking(log_file);

    let merged_env_trace = "showtimes=debug,showtimes_events=debug,tower_http=debug,axum::rejection=trace,async_graphql::graphql=debug";

    // Initialize tracing logger
    tracing_subscriber::registry()
        .with(tracing_error::ErrorLayer::default())
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .map(|filter| {
                    let split_filter = merged_env_trace.split(',').collect::<Vec<&str>>();
                    split_filter
                        .iter()
                        .fold(filter, |acc, &x| acc.add_directive(x.parse().unwrap()))
                })
                .unwrap_or_else(|_| merged_env_trace.parse().unwrap()),
        )
        .with(tracing_subscriber::fmt::layer())
        .with(tracing_subscriber::fmt::layer().with_writer(non_blocking))
        .init();

    let version = env!("CARGO_PKG_VERSION");
    tracing::info!("💭 Starting showtimes v{}+g{}", version, commit_short);

    // Verify config
    tracing::info!("🔍 Verifying configuration...");
    match config.verify() {
        Ok(_) => {
            tracing::info!("🔍✅ Configuration verified");
        }
        Err(e) => {
            tracing::error!("🔍⚠️ Configuration verification failed: {}", e);
            bail!("Configuration verification failed");
        }
    }

    // Initialize JWT session
    tracing::info!("🔌🔑 Initializing JWT keys...");
    let jwt_key = load_jwt_signer(&config.jwt).await?;

    // Test JWT encode/decode process
    tracing::info!("🔌🔑🔒 Testing JWT keys...");
    if let Err(e) = jwt_key.self_test() {
        tracing::error!("🔌🔑🔒⚠️ JWT key test failed: {}", e);
        bail!("JWT key test failed");
    }

    let arc_jwt = Arc::new(jwt_key);

    // Start loading database, storage, and other services
    tracing::info!("🔌 Loading services...");
    tracing::info!("🔌📒 Loading Redis cache...");
    let redis_conn = Arc::new(redis::Client::open(config.database.redis.clone())?);
    tracing::info!("🔌🔒 Loading session manager...");
    let session_manager =
        showtimes_session::manager::SessionManager::new(&redis_conn, &arc_jwt).await?;
    tracing::info!("🔌📰 Loading RSS manager...");
    let rss_manager = showtimes_rss::manager::RSSManager::new(&redis_conn).await?;

    tracing::info!("🔌📅 Loading database...");
    let cipher = showtimes_db::encryption::Cipher::new(&config.encryption_key)
        .map_err(|err| eyre!("encryption_key is wrong: {err}"))?;
    let db = showtimes_db::create_connection(&config.database.postgres, &cipher).await?;

    // Initialize the filesystem
    tracing::info!("🔌📁 Loading filesystem...");
    let fs = match (&config.storages.s3, &config.storages.local) {
        (Some(s3), _) => {
            tracing::info!("🔌📁🚀 Using S3 filesystem");

            let s3_credentials = S3FsCredentials::new(&s3.access_key, &s3.secret_key);
            let s3_path_style = match s3.path_style {
                showtimes_shared::config::StorageS3PathStyle::Path => {
                    showtimes_fs::s3::S3PathStyle::Path
                }
                showtimes_shared::config::StorageS3PathStyle::Virtual => {
                    showtimes_fs::s3::S3PathStyle::VirtualHost
                }
            };

            let s3_bucket = showtimes_fs::s3::S3Fs::make_bucket(
                &s3.bucket,
                &s3.endpoint_url,
                &s3.region,
                Some(s3_path_style),
            )?;

            let s3_fs = showtimes_fs::s3::S3Fs::new(s3_bucket, s3_credentials)?;

            showtimes_fs::FsPool::S3Fs(s3_fs)
        }
        (_, Some(local)) => {
            tracing::info!("🔌📁🚀 Using local filesystem");
            let dir_path = std::path::PathBuf::from(&local.path);

            if !dir_path.exists() {
                bail!("Local directory does not exist: {}", local.path);
            }

            let local_fs = showtimes_fs::local::LocalFs::new(dir_path);
            showtimes_fs::FsPool::LocalFs(local_fs)
        }
        _ => {
            bail!("No storage configuration found");
        }
    };
    fs.init().await?;
    store_default_images(&fs).await?;

    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(sub) = args.first().map(String::as_str) {
        if sub == "set-kind" {
            return set_user_kind(&args[1..], &db).await;
        }
        return import::run(&args, &db, &fs, &rss_manager).await;
    }

    tracing::info!("🔌🐍 Loading external metadata services...");
    let anilist_provider = showtimes_metadata::AnilistProvider::new();
    let tmdb_provider = config
        .external
        .tmdb
        .as_ref()
        .map(|api_key| Arc::new(showtimes_metadata::TMDbProvider::new(api_key)));
    let vndb_provider = config
        .external
        .vndb
        .as_ref()
        .map(|api_key| Arc::new(showtimes_metadata::VndbProvider::new(api_key)));

    tracing::info!("🔌🚀 Loading GraphQL schema...");
    let storage: state::StorageShared = Arc::new(fs);
    let config = Arc::new(config);
    let session = Arc::new(session_manager);
    let discord = DiscordClient::new(&config.discord.client_id, &config.discord.client_secret)
        .with_bot_token(config.discord.bot_token.clone());
    let discord = Arc::new(discord);

    let predictor: showtimes_predictor::SharedPredictor = Arc::default();
    let server_info = showtimes_gql_common::ServerInfoGQL::new(
        env!("CARGO_PKG_VERSION"),
        env!("GIT_COMMIT"),
        jiff::Timestamp::now(),
    );
    let initial_predictor_sig = match &config.predictor {
        Some(pred) => {
            let path = std::path::PathBuf::from(&pred.model_path);
            Some((
                path.clone(),
                Duration::from_secs(pred.watch_interval.unwrap_or(30).max(1)),
                tasks::load_predictor(&predictor, &path).await,
            ))
        }
        None => None,
    };

    let passkeys = showtimes_session::passkey::Passkeys::new(&config.ui_url)
        .map_err(|err| eyre!("ui_url is wrong: {err}"))?;
    let ui_origin = HeaderValue::from_str(passkeys.origin())?;
    let mut schema = routes::graphql::create_schema(&db)
        .data(passkeys)
        .data(cipher)
        .data(storage.clone())
        .data(config.clone())
        .data(session.clone())
        .data(discord.clone())
        .data(predictor.clone())
        .data(server_info)
        .data(Arc::new(anilist_provider));
    if let Some(email) = &config.email {
        let mailer = showtimes_session::mail::Mailer::new(email, &config.ui_url)
            .map_err(|err| eyre!("The [email] configuration is wrong: {err}"))?;
        schema = schema.data(mailer);
    }
    if let Some(turnstile) = &config.turnstile {
        schema = schema.data(showtimes_session::turnstile::Turnstile::new(turnstile));
    }
    if let Some(tmdb_provider) = tmdb_provider {
        schema = schema.data(tmdb_provider);
    }
    if let Some(vndb_provider) = vndb_provider {
        schema = schema.data(vndb_provider);
    }

    tracing::info!("🔌 Initializing state...");
    let shared_state = Arc::new(state::ShowtimesState {
        db,
        storage,
        config: config.clone(),
        schema: schema.finish(),
        session,
        ui_origin: ui_origin.clone(),
        jwt: arc_jwt,
        discord,
        rss_manager: Arc::new(rss_manager),
    });

    tracing::info!("🚀 Starting server...");
    let app = Router::new()
        .route("/", get(index))
        .route("/favicon.ico", get(index_favicons))
        .route(
            GRAPHQL_ROUTE,
            get(routes::graphql::graphql_playground)
                .post(routes::graphql::graphql_handler)
                .layer(RequestBodyLimitLayer::new(MAX_REQUEST_SIZE)),
        )
        .route(GRAPHQL_WS_ROUTE, get(routes::graphql::graphql_ws_handler))
        .route("/_/schema.graphql", get(routes::graphql::graphql_sdl))
        .route("/_/health", get(|| async { "OK" }))
        .route("/images/{id}/{filename}", get(routes::image::image_by_id))
        .route(
            "/invalids/{id}/{filename}",
            get(routes::image::default_image),
        )
        .route(
            "/images/{parent_id}/{id}/{filename}",
            get(routes::image::image_by_id),
        )
        .route("/og/{id}", get(routes::og::server_preview))
        .route(
            "/oauth2/discord/authorize",
            get(routes::oauth2::oauth2_discord_authorize),
        )
        .layer(TraceLayer::new_for_http())
        // After the layer above, so that the key in the address is not in the logs
        .route("/calendar/{file}", get(routes::calendar::user_calendar))
        .layer(
            CorsLayer::new()
                .allow_origin(ui_origin)
                .allow_credentials(true)
                .allow_methods(vec![
                    // GET/POST for GraphQL stuff
                    axum::http::Method::GET,
                    axum::http::Method::POST,
                    // HEAD for additional metadata
                    axum::http::Method::HEAD,
                    // OPTIONS for CORS preflight
                    axum::http::Method::OPTIONS,
                    // CONNECT for other stuff
                    axum::http::Method::CONNECT,
                ])
                .allow_headers([axum::http::header::CONTENT_TYPE]),
        )
        .with_state(Arc::clone(&shared_state));

    tracing::info!("🌐 Creating HTTP listener...");
    let listener = TcpListener::bind(format!(
        "{}:{}",
        config.host.clone().unwrap_or("127.0.0.1".to_string()),
        config.port.unwrap_or(5560),
    ))
    .await?;

    // Start tasks
    let mut background = JoinSet::new();
    if config.rss.enabled {
        tracing::info!("⚡ Starting RSS tasks...");
        let standard = Duration::from_secs(config.rss.standard.unwrap_or(60 * 5).into());
        let premium = Duration::from_secs(config.rss.premium.unwrap_or(60 * 2).into());
        background.spawn(tasks::run_rss(shared_state.clone(), false, standard));
        background.spawn(tasks::run_rss(shared_state.clone(), true, premium));
    }
    if let Some((path, every, last_sig)) = initial_predictor_sig {
        tracing::info!(
            "🔮 Watching predictor model `{}` every {}s",
            path.display(),
            every.as_secs()
        );
        background.spawn(tasks::watch_predictor(predictor, path, every, last_sig));
    }

    // Spawn the axum server
    let local_addr = listener.local_addr()?;
    tracing::info!("🌍 Fast serving at http://{}", local_addr);
    tracing::info!(
        "🌍 GraphQL playground: http://{}{}",
        local_addr,
        GRAPHQL_ROUTE
    );

    let app = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .unwrap();

    // Stop tasks
    tracing::info!("🔕 Stopping background tasks...");
    background.shutdown().await;

    Ok(())
}

async fn set_user_kind(
    args: &[String],
    db: &showtimes_db::DatabaseShared,
) -> color_eyre::Result<()> {
    use showtimes_db::{m::UserKind, users};
    use showtimes_events::{
        Events,
        m::{EventKind, UserUpdatedDataEvent, UserUpdatedEvent},
    };
    use showtimes_shared::ulid::Ulid;

    let [target, kind_arg] = args else {
        bail!("Usage: showtimes set-kind <ulid|email|discord-id> <user|admin|owner>");
    };
    let new_kind = match kind_arg.to_ascii_lowercase().as_str() {
        "user" => UserKind::User,
        "admin" => UserKind::Admin,
        "owner" => UserKind::Owner,
        other => bail!("Unknown kind `{other}`, expected one of: user, admin, owner"),
    };

    let found = if let Ok(id) = Ulid::from_string(target) {
        users::find_by_ids(db, &[id]).await?.into_iter().next()
    } else if target.contains('@') {
        users::find_by_email(db, target).await?
    } else {
        users::find_by_discord_ids(db, std::slice::from_ref(target))
            .await?
            .into_iter()
            .next()
    };
    let Some(found) = found else {
        bail!("User `{target}` not found");
    };

    let mut tx = db.begin().await?;
    let mut locked = users::find_for_update(&mut tx, &[found.id]).await?;
    let Some(user) = locked.first_mut() else {
        bail!("User `{target}` not found");
    };
    let old_kind = user.kind;
    if old_kind == new_kind {
        println!(
            "{} ({}) is already `{}`",
            user.username,
            user.id,
            old_kind.to_name()
        );
        return Ok(());
    }

    let mut before = UserUpdatedDataEvent::default();
    let mut after = UserUpdatedDataEvent::default();
    before.set_kind(old_kind);
    user.kind = new_kind;
    after.set_kind(new_kind);
    users::save(&mut tx, user).await?;

    let mut events = Events::new(None);
    events.push(
        EventKind::UserUpdated,
        UserUpdatedEvent::new(user.id, before, after),
    );
    events.commit(tx).await?;

    println!(
        "Updated {} ({}): {} -> {}",
        user.username,
        user.id,
        old_kind.to_name(),
        new_kind.to_name()
    );
    if new_kind == UserKind::Owner {
        println!(
            "Note: owner accounts cannot be modified via the GraphQL API; use this CLI to change them back."
        );
    }
    Ok(())
}

async fn load_jwt_signer(
    config: &showtimes_shared::config::JwtSession,
) -> color_eyre::Result<showtimes_session::signer::Signer> {
    use showtimes_session::Algorithm;
    use showtimes_shared::config::{JWTMode, JWTSHAMode};

    let variant = config.variant.unwrap_or_default();
    let algorithm = match (&config.mode, variant) {
        (JWTMode::HMAC, JWTSHAMode::SHA256) => Algorithm::HS256,
        (JWTMode::HMAC, JWTSHAMode::SHA384) => Algorithm::HS384,
        (JWTMode::HMAC, JWTSHAMode::SHA512) => Algorithm::HS512,
        (JWTMode::RSA, JWTSHAMode::SHA256) => Algorithm::RS256,
        (JWTMode::RSA, JWTSHAMode::SHA384) => Algorithm::RS384,
        (JWTMode::RSA, JWTSHAMode::SHA512) => Algorithm::RS512,
        (JWTMode::RSAPSS, JWTSHAMode::SHA256) => Algorithm::PS256,
        (JWTMode::RSAPSS, JWTSHAMode::SHA384) => Algorithm::PS384,
        (JWTMode::RSAPSS, JWTSHAMode::SHA512) => Algorithm::PS512,
        (JWTMode::ECDSA, JWTSHAMode::SHA256) => Algorithm::ES256,
        // ES512 is not supported, as documented in the config
        (JWTMode::ECDSA, JWTSHAMode::SHA384 | JWTSHAMode::SHA512) => Algorithm::ES384,
        (JWTMode::EDDSA, _) => Algorithm::EdDSA,
    };

    if matches!(config.mode, JWTMode::HMAC) {
        let secret = config.secret.as_ref().ok_or_eyre("JWT secret is missing")?;
        return Ok(showtimes_session::signer::Signer::from_secret(
            algorithm,
            secret.as_bytes(),
        )?);
    }

    let private_key = config.private_key.as_ref();
    let private_key = private_key.ok_or_eyre("JWT private key is missing")?;
    let public_key = config.public_key.as_ref();
    let public_key = public_key.ok_or_eyre("JWT public key is missing")?;

    Ok(showtimes_session::signer::Signer::from_pem(
        algorithm,
        &tokio::fs::read(private_key).await?,
        &tokio::fs::read(public_key).await?,
    )?)
}

async fn index() -> impl IntoResponse {
    // json response saying "success": true and current version
    axum::Json(
        json!({ "success": true, "version": env!("CARGO_PKG_VERSION"), "commit": env!("GIT_COMMIT") }),
    )
}

async fn index_favicons() -> impl IntoResponse {
    let etag = format!("sh-favicons-{}", env!("CARGO_PKG_VERSION"));

    axum::http::Response::builder()
        .status(axum::http::StatusCode::OK)
        .header(axum::http::header::CONTENT_TYPE, "image/x-icon")
        .header(
            axum::http::header::CACHE_CONTROL,
            "public, max-age=604800, immutable",
        )
        .header(axum::http::header::ETAG, etag)
        .body(axum::body::Body::from(ASSET_ICON))
        .unwrap()
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {
            tracing::info!("Received Ctrl-C, shutting down...");
        }
        _ = terminate => {
            tracing::info!("Received SIGTERM, shutting down...");
        }
    }
}

#[cfg(test)]
mod tests {
    use showtimes_db::{
        DatabaseShared, MIGRATOR,
        m::{DiscordUser, User, UserKind},
        sqlx, users,
    };

    #[sqlx::test(migrator = "MIGRATOR")]
    async fn set_user_kind_by_ulid_email_and_discord(db: DatabaseShared) {
        let mut user = User::new(
            "alice".into(),
            Some(DiscordUser::new("1234567890", "alice")),
        );
        user.email = Some("alice@example.com".into());
        let mut conn = db.acquire().await.unwrap();
        users::save(&mut conn, &mut user).await.unwrap();

        let run = |target: &str, kind: &str| {
            let args = [target.to_string(), kind.to_string()];
            let db = &db;
            async move { super::set_user_kind(&args, db).await }
        };
        let kind = || async {
            users::find_by_ids(&db, &[user.id])
                .await
                .unwrap()
                .remove(0)
                .kind
        };

        assert!(run("unknown@example.com", "admin").await.is_err());
        assert!(run(&user.id.to_string(), "super").await.is_err());

        run("alice@example.com", "admin").await.unwrap();
        assert_eq!(kind().await, UserKind::Admin);
        run("1234567890", "OWNER").await.unwrap();
        assert_eq!(kind().await, UserKind::Owner);
        // No duplicate event when unchanged
        run(&user.id.to_string(), "owner").await.unwrap();
        run(&user.id.to_string(), "user").await.unwrap();
        assert_eq!(kind().await, UserKind::User);

        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM events WHERE kind = 'user_updated'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(count, 3);
    }
}

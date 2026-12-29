#![doc = include_str!("../README.md")]

pub mod calendars;
pub mod collabs;
mod convert;
pub mod encryption;
pub mod errors;
pub mod integrations;
pub mod models;
pub mod news;
pub mod page;
pub mod passkeys;
pub mod premiums;
pub mod projects;
pub mod rss;
pub mod servers;
pub mod users;

/// A shorthand for the models module
pub use models as m;
/// Re-export the sqlx crate
pub use sqlx;

/// The shared connection pool, cloning it is cheap
pub type DatabaseShared = sqlx::PgPool;

/// The database migrations, `#[sqlx::test]` needs them too
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!();

/// Connect to PostgreSQL and bring the schema up to date, and encrypt what is not encrypted yet
///
/// # Arguments
/// - `url` - The connection URL, formatted as `postgres://<user>:<password>@<host>:<port>/<database>`
/// - `cipher` - For the secrets in the database
pub async fn create_connection(
    url: &str,
    cipher: &encryption::Cipher,
) -> sqlx::Result<DatabaseShared> {
    let options: sqlx::postgres::PgConnectOptions = url.parse()?;
    let options = options.application_name(concat!("showtimes-rs/", env!("CARGO_PKG_VERSION")));

    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_with(options)
        .await?;
    MIGRATOR.run(&pool).await?;
    encryption::encrypt_old(&pool, cipher).await?;

    Ok(pool)
}

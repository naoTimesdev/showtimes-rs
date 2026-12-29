//! Shared config handler for Showtimes

use serde::Deserialize;

const DEFAULT_SECRET: &str = "super-duper-secret-jwt-key";
const DEFAULT_MASTER_KEY: &str = "masterkey";
const DEFAULT_ENCRYPTION_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
const EXPIRY_DEFAULT: u64 = 7 * 24 * 60 * 60;

/// JWT mode
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JWTMode {
    /// HMAC mode
    HMAC,
    /// RSA v1.5 mode
    RSA,
    /// RSA-PSS v2.1 mode
    #[serde(rename = "rsa-pss")]
    RSAPSS,
    /// ECDSA mode in PKCS#8 format
    ECDSA,
    /// EdDSA mode in x25519 format (PKCS#8)
    EDDSA,
}

/// JWT SHA encoding mode
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(try_from = "u16")]
pub enum JWTSHAMode {
    /// SHA-256
    SHA256,
    /// SHA-384 (default)
    #[default]
    SHA384,
    /// SHA-512
    SHA512,
}

impl TryFrom<u16> for JWTSHAMode {
    type Error = String;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        match value {
            256 => Ok(Self::SHA256),
            384 => Ok(Self::SHA384),
            512 => Ok(Self::SHA512),
            _ => Err(format!("unknown SHA variant {value}, use 256, 384 or 512")),
        }
    }
}

/// JWT session configuration
#[derive(Debug, Clone, Deserialize)]
pub struct JwtSession {
    /// The mode for the JWT session
    pub mode: JWTMode,
    /// The variant for the JWT session
    ///
    /// SHA512 is not available for ECDSA which will automatically fallback to SHA384
    pub variant: Option<JWTSHAMode>,
    /// The secret key for the JWT session
    pub secret: Option<String>,
    /// The expiration time for the JWT session
    ///
    /// By default, it is set to 7 days.
    /// Set to 0 to disable expiration.
    #[serde(default)]
    pub expiration: Option<u64>,
    /// The path to the public key PEM for the JWT session
    pub public_key: Option<String>,
    /// The path to the private key PEM for the JWT session
    pub private_key: Option<String>,
}

impl JwtSession {
    /// Get the expiration time for a JWT session, or return the default value
    pub fn get_expiration(&self) -> u64 {
        self.expiration.unwrap_or(EXPIRY_DEFAULT)
    }
}

/// Database connection configuration
#[derive(Debug, Clone, Deserialize)]
pub struct Database {
    /// The URL of the PostgreSQL server
    pub postgres: String,
    /// The URL of the Redis server
    pub redis: String,
}

/// Discord OAuth2 configuration
#[derive(Debug, Clone, Deserialize)]
pub struct DiscordOAuth2 {
    /// The client ID of the Discord OAuth2 application
    pub client_id: String,
    /// The client secret of the Discord OAuth2 application
    pub client_secret: String,
    /// The redirect URL for the Discord OAuth2 application
    pub redirect_url: String,
    /// The token of the bot, to look up channels and to create roles
    pub bot_token: Option<String>,
}

/// Sending emails, to verify addresses and to reset passwords
#[derive(Clone, Deserialize)]
pub struct Email {
    /// The SMTP server with the login, this is `smtps://user:password@host`
    pub smtp_url: String,
    /// Who the emails are from
    pub from: String,
}

// The URL has a password
impl std::fmt::Debug for Email {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Email")
            .field("from", &self.from)
            .finish_non_exhaustive()
    }
}

/// Cloudflare Turnstile, to keep bots from creating accounts and sending emails
#[derive(Clone, Deserialize)]
pub struct Turnstile {
    /// The key for the widget, everyone can see this one
    pub site_key: String,
    /// The key to check the answers with
    pub secret_key: String,
}

impl std::fmt::Debug for Turnstile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Turnstile")
            .field("site_key", &self.site_key)
            .finish_non_exhaustive()
    }
}

/// The external or metadata services API key
#[derive(Debug, Clone, Deserialize)]
pub struct ExternalServices {
    /// The TMDb API key
    #[serde(default)]
    pub tmdb: Option<String>,
    /// The VNDB API key
    #[serde(default)]
    pub vndb: Option<String>,
}

/// Storage configuration
#[derive(Debug, Clone, Deserialize)]
pub struct Storages {
    /// Local storage configuration
    #[serde(default)]
    pub local: Option<StorageLocal>,
    /// S3 storage configuration
    #[serde(default)]
    pub s3: Option<StorageS3>,
    /// Enable or disable the image proxy feature
    #[serde(default)]
    pub disable_proxy: Option<bool>,
}

impl Storages {
    /// Check if any storage is available
    pub fn is_available(&self) -> bool {
        self.local.is_some() || self.s3.is_some()
    }
}

/// Local storage configuration
#[derive(Debug, Clone, Deserialize)]
pub struct StorageLocal {
    /// The path for the local storage
    pub path: String,
}

/// The path style used for S3 bucket
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum StorageS3PathStyle {
    /// Virtual host path style ({bucket}.s3.{region}.amazonaws.com)
    #[default]
    Virtual,
    /// Path style (s3.{region}.amazonaws.com/{bucket})
    Path,
}

/// S3 storage configuration
#[derive(Debug, Clone, Deserialize)]
pub struct StorageS3 {
    /// The bucket name for the S3 storage
    pub bucket: String,
    /// The region for the S3 storage
    pub region: String,
    /// The access key for the S3 storage
    pub access_key: String,
    /// The secret key for the S3 storage
    pub secret_key: String,
    /// The endpoint URL for the S3 storage
    pub endpoint_url: String,
    /// Path style for the bucket in S3 storage
    #[serde(default)]
    pub path_style: StorageS3PathStyle,
}

/// RSS configuration
#[derive(Debug, Clone, Deserialize)]
pub struct RSS {
    /// Enabled the rss feature
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// The interval of the standard fetcher in seconds
    #[serde(default)]
    pub standard: Option<u32>,
    /// The interval of the premium fetcher in seconds
    #[serde(default)]
    pub premium: Option<u32>,
    /// The limit of the standard feed that can be stored in the database
    #[serde(default)]
    pub standard_limit: Option<u32>,
    /// The limit of the premium feed that can be stored in the database
    #[serde(default)]
    pub premium_limit: Option<u32>,
}

/// Release-time and per-role duration predictor configuration
#[derive(Debug, Clone, Deserialize)]
pub struct Predictor {
    /// Path to a packed model file, watched for changes and reloaded automatically
    pub model_path: String,
    /// How often to check the model file for changes, in seconds (default: 30)
    #[serde(default)]
    pub watch_interval: Option<u64>,
}

/// The full configuration for Showtimes
#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    /// The host to bind the server
    ///
    /// Default to `None` which will bind to `localhost`
    #[serde(default)]
    pub host: Option<String>,
    /// The port to bind the server
    ///
    /// Default to `5560`
    #[serde(default)]
    pub port: Option<u16>,
    /// The port to bind the metrics/tokio-console server
    ///
    /// Default to `5562`
    #[serde(rename = "tokio-port", default)]
    pub tokio_port: Option<u16>,
    /// Take the address of a client from the last entry of `X-Forwarded-For`
    ///
    /// Only for a server behind a reverse proxy, otherwise clients can make up their address.
    #[serde(default)]
    pub trusted_proxy: bool,
    /// The master key for the server
    pub master_key: String,
    /// The key for the secrets in the database, 32 bytes in base64
    pub encryption_key: String,
    /// The log directory for the server
    #[serde(rename = "log-directory", default)]
    pub log_directory: Option<String>,
    /// The database connection configuration
    pub database: Database,
    /// The Discord OAuth2 configuration
    pub discord: DiscordOAuth2,
    /// The address of the UI, for logins, passkeys and the links in emails
    pub ui_url: String,
    /// Sending emails, optional
    #[serde(default)]
    pub email: Option<Email>,
    /// Keeping bots out, optional
    #[serde(default)]
    pub turnstile: Option<Turnstile>,
    /// The external or metadata services API key
    pub external: ExternalServices,
    /// The storage configuration
    pub storages: Storages,
    /// The JWT session configuration
    pub jwt: JwtSession,
    /// RSS configuration
    pub rss: RSS,
    /// Optional release-time predictor configuration
    #[serde(default)]
    pub predictor: Option<Predictor>,
}

/// This macro wraps [`ConfigVerifyError`] and the error item &str into a String
macro_rules! bail_verify {
    ($variant:ident, $item:expr_2021) => {{
        return Err(ConfigVerifyError::$variant($item.to_string()).into());
    }};
}

impl Config {
    /// Replace the addresses with the ones from the environment, compose.yaml sets them
    fn with_env(&mut self, env: impl Fn(&str) -> Option<String>) -> ConfigResult<()> {
        if let Some(host) = env("SHOWTIMES_HOST") {
            self.host = Some(host);
        }
        if let Some(port) = env("SHOWTIMES_PORT") {
            let port = port
                .parse()
                .map_err(|_| ConfigVerifyError::Invalid("SHOWTIMES_PORT".to_string()))?;
            self.port = Some(port);
        }
        if let Some(postgres) = env("SHOWTIMES_POSTGRES") {
            self.database.postgres = postgres;
        }
        if let Some(redis) = env("SHOWTIMES_REDIS") {
            self.database.redis = redis;
        }
        Ok(())
    }

    fn with_defaults(&mut self) {
        if self.host.is_none() {
            self.host = Some("127.0.0.1".to_string());
        }

        if self.port.is_none() {
            self.port = Some(5560);
        }

        if self.tokio_port.is_none() {
            self.tokio_port = Some(5562);
        }

        if self.jwt.expiration.is_none() {
            self.jwt.expiration = Some(EXPIRY_DEFAULT);
        }

        if let Some(log_dir) = &self.log_directory {
            // Check if not empty
            if log_dir.is_empty() {
                self.log_directory = None;
                return;
            }

            // Check if a directory
            let path = std::path::Path::new(log_dir);
            if !path.is_dir() {
                self.log_directory = None;
            }
        }
    }

    /// Load the configuration from the file path
    pub fn load(path: impl AsRef<std::path::Path>) -> ConfigResult<Self> {
        let buffer = std::fs::read_to_string(path)?;

        let mut config: Self = toml::from_str(&buffer)?;
        config.with_env(|name| std::env::var(name).ok())?;
        config.with_defaults();

        Ok(config)
    }

    /// Load the configuration from the file path in async context
    pub async fn async_load(path: impl AsRef<std::path::Path>) -> ConfigResult<Self> {
        let buffer = tokio::fs::read_to_string(path).await?;

        let mut config: Self = toml::from_str(&buffer)?;
        config.with_env(|name| std::env::var(name).ok())?;
        config.with_defaults();

        Ok(config)
    }

    /// Verify provided config if it's fullfill some of the preferred requirements
    pub fn verify(&self) -> ConfigResult<()> {
        // Verify master key
        if self.master_key.is_empty() {
            bail_verify!(Required, "Master key")
        }
        if self.master_key == DEFAULT_MASTER_KEY {
            bail_verify!(NoDefault, "Master key")
        }

        if self.encryption_key.is_empty() {
            bail_verify!(Required, "Encryption key (encryption_key)")
        }
        if self.encryption_key == DEFAULT_ENCRYPTION_KEY {
            bail_verify!(NoDefault, "Encryption key (encryption_key)")
        }

        // Verify JWT
        match self.jwt.mode {
            JWTMode::HMAC => {
                if let Some(secret) = &self.jwt.secret {
                    if secret.is_empty() {
                        bail_verify!(Required, "JWT secret")
                    }
                    if secret == DEFAULT_SECRET {
                        bail_verify!(NoDefault, "JWT secret")
                    }
                } else {
                    bail_verify!(Required, "JWT secret")
                }
            }
            JWTMode::ECDSA | JWTMode::RSA | JWTMode::RSAPSS | JWTMode::EDDSA => {
                if let Some(public_key) = &self.jwt.public_key {
                    // Test read
                    match std::fs::exists(public_key) {
                        Ok(true) => (),
                        Ok(false) => bail_verify!(MissingFile, "JWT public key"),
                        Err(err) => {
                            if err.kind() == std::io::ErrorKind::NotFound {
                                bail_verify!(MissingFile, "JWT public key")
                            } else {
                                return Err(ConfigError::VerifyError(ConfigVerifyError::IOError(
                                    "JWT public key".to_string(),
                                    err,
                                )));
                            }
                        }
                    }
                } else {
                    bail_verify!(Required, "JWT public key")
                }

                if let Some(private_key) = &self.jwt.private_key {
                    // Test read
                    match std::fs::exists(private_key) {
                        Ok(true) => (),
                        Ok(false) => bail_verify!(MissingFile, "JWT private key"),
                        Err(err) => {
                            if err.kind() == std::io::ErrorKind::NotFound {
                                bail_verify!(MissingFile, "JWT private key")
                            } else {
                                return Err(ConfigError::VerifyError(ConfigVerifyError::IOError(
                                    "JWT private key".to_string(),
                                    err,
                                )));
                            }
                        }
                    }
                } else {
                    bail_verify!(Required, "JWT private key")
                }
            }
        }

        if self.ui_url.contains("your.naotimes.ui") {
            bail_verify!(NoDefault, "UI address (ui_url)")
        }

        if let Some(turnstile) = &self.turnstile {
            if turnstile.site_key.is_empty() {
                bail_verify!(Required, "Turnstile site key")
            }
            if turnstile.secret_key.is_empty() {
                bail_verify!(Required, "Turnstile secret key")
            }
        }

        // --> Database will be verified when loading the connection

        // Verify Discord OAuth2
        if self.discord.client_id.is_empty() {
            bail_verify!(Required, "Discord OAuth2 client ID")
        }
        if self.discord.client_secret.is_empty() {
            bail_verify!(Required, "Discord OAuth2 client secret")
        }
        if self.discord.redirect_url.is_empty() {
            bail_verify!(Required, "Discord OAuth2 redirect URL")
        }

        if self.discord.client_id == "00000000000000000000" {
            bail_verify!(NoDefault, "Discord OAuth2 client ID")
        }
        if self.discord.client_secret == "supersecretdiscordclientsecret" {
            bail_verify!(NoDefault, "Discord OAuth2 client secret")
        }
        if self.discord.redirect_url.contains("your.naotimes.ui") {
            bail_verify!(NoDefault, "Discord OAuth2 redirect URL")
        }

        // Verify external services
        if let Some(tmdb) = &self.external.tmdb {
            if tmdb.is_empty() {
                bail_verify!(NoDefaultOrNull, "TMDb API key")
            }

            if tmdb == "your-valid-access-token-for-tmdb" {
                bail_verify!(NoDefaultOrNull, "TMDb API key")
            }
        }

        if let Some(vndb) = &self.external.vndb {
            if vndb.is_empty() {
                bail_verify!(NoDefaultOrNull, "VNDB API key")
            }

            if vndb == "your-valid-token-for-vndb" {
                bail_verify!(NoDefaultOrNull, "VNDB API key")
            }
        }

        // Verify storage
        if !self.storages.is_available() {
            bail_verify!(Required, "Storage")
        }

        // Verify RSS
        if self.rss.enabled {
            if let Some(standard) = self.rss.standard
                && standard < 30
            {
                return Err(
                    ConfigVerifyError::MinimumAmount("Standard RSS".to_string(), 30).into(),
                );
            }

            if let Some(premium) = self.rss.premium
                && premium < 30
            {
                return Err(ConfigVerifyError::MinimumAmount("Premium RSS".to_string(), 30).into());
            }

            if let Some(standard_limit) = self.rss.standard_limit
                && standard_limit < 1
            {
                return Err(
                    ConfigVerifyError::MinimumAmount("Standard RSS limit".to_string(), 1).into(),
                );
            }

            if let Some(premium_limit) = self.rss.premium_limit
                && premium_limit < 1
            {
                return Err(
                    ConfigVerifyError::MinimumAmount("Premium RSS limit".to_string(), 1).into(),
                );
            }
        }

        if let Some(predictor) = &self.predictor {
            if predictor.model_path.trim().is_empty() {
                bail_verify!(Required, "Predictor model_path");
            }
            if let Some(interval) = predictor.watch_interval
                && interval < 1
            {
                return Err(ConfigVerifyError::MinimumAmount(
                    "Predictor watch_interval".to_string(),
                    1,
                )
                .into());
            }
        }

        Ok(())
    }
}

/// A wrapper result for config and [`ConfigError`] type.
pub type ConfigResult<T> = Result<T, ConfigError>;

/// A collection of error when loading config or verifying config
#[derive(Debug)]
pub enum ConfigError {
    /// Error when loading config
    LoadError(std::io::Error),
    /// Error when parsing config
    ParseError(toml::de::Error),
    /// Error when verifying config
    VerifyError(ConfigVerifyError),
}

/// A collection of error when verifying config
#[derive(Debug)]
pub enum ConfigVerifyError {
    /// Required field is not set
    Required(String),
    /// Field is not changed from default, we need to change it
    NoDefault(String),
    /// Field is not changed from default, we need to change it or set it to null to disable.
    NoDefaultOrNull(String),
    /// Minimum amount is not satisfied
    MinimumAmount(String, usize),
    /// The value cannot be used
    Invalid(String),
    /// File does not exist
    MissingFile(String),
    /// IO error
    IOError(String, std::io::Error),
}

impl From<toml::de::Error> for ConfigError {
    fn from(value: toml::de::Error) -> Self {
        ConfigError::ParseError(value)
    }
}

impl From<std::io::Error> for ConfigError {
    fn from(value: std::io::Error) -> Self {
        ConfigError::LoadError(value)
    }
}

impl From<ConfigVerifyError> for ConfigError {
    fn from(value: ConfigVerifyError) -> Self {
        ConfigError::VerifyError(value)
    }
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::LoadError(e) => write!(f, "Failed to load config: {e}"),
            ConfigError::ParseError(e) => write!(f, "Failed to parse config: {e}"),
            ConfigError::VerifyError(e) => write!(f, "Failed to verify config: {e}"),
        }
    }
}

impl std::fmt::Display for ConfigVerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigVerifyError::Required(item) => write!(f, "{item} is required and not set!"),
            ConfigVerifyError::NoDefault(item) => {
                write!(f, "{item} is not changed from default, please change it!")
            }
            ConfigVerifyError::NoDefaultOrNull(item) => write!(
                f,
                "{item} is not changed from default, please change it or set to `null` if not used!"
            ),
            ConfigVerifyError::MinimumAmount(item, amount) => write!(
                f,
                "Minimum amount of '{item}' {amount} is not satisfied, please change it!"
            ),
            ConfigVerifyError::Invalid(item) => write!(f, "{item} is not valid, please change it!"),
            ConfigVerifyError::MissingFile(item) => {
                write!(f, "File `{item}` does not exist, please ensure it exists!")
            }
            ConfigVerifyError::IOError(item, e) => {
                write!(f, "IO error occurred for {item}: {e}")
            }
        }
    }
}

impl std::error::Error for ConfigError {}
impl std::error::Error for ConfigVerifyError {}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_config_is_complete() {
        let example = include_str!("../../config.toml.example");
        let config: Config = toml::from_str(example).unwrap();

        // It has placeholders that must be replaced before it can be used
        assert!(config.verify().is_err());
    }

    #[test]
    fn every_placeholder_is_refused() {
        let placeholders = [
            r#"master_key = "masterkey"#,
            DEFAULT_ENCRYPTION_KEY,
            DEFAULT_SECRET,
            r#"ui_url = "https://your.naotimes.ui.instance"#,
            "00000000000000000000",
            "supersecretdiscordclientsecret",
            r#"redirect_url = "https://your.naotimes.ui.instance"#,
            "your-valid-token-for-vndb",
            "your-valid-access-token-for-tmdb",
        ];
        let verify = |kept: Option<&str>| {
            let mut text = include_str!("../../config.toml.example").to_string();
            for placeholder in placeholders.into_iter().filter(|p| Some(*p) != kept) {
                assert!(text.contains(placeholder), "{placeholder}");
                let real = match placeholder.split_once(" = ") {
                    Some((key, _)) => format!(r#"{key} = "https://example.com"#),
                    None => "real".to_string(),
                };
                text = text.replace(placeholder, &real);
            }
            toml::from_str::<Config>(&text).unwrap().verify()
        };
        assert!(verify(None).is_ok());
        for placeholder in placeholders {
            assert!(verify(Some(placeholder)).is_err(), "{placeholder}");
        }
    }

    #[test]
    fn the_environment_replaces_addresses() {
        let example = include_str!("../../config.toml.example");
        let mut config: Config = toml::from_str(example).unwrap();
        let redis = config.database.redis.clone();

        let env = |name: &str| match name {
            "SHOWTIMES_PORT" => Some("1234".to_string()),
            "SHOWTIMES_POSTGRES" => Some("postgres://other".to_string()),
            _ => None,
        };
        config.with_env(env).unwrap();
        assert_eq!(config.port, Some(1234));
        assert_eq!(config.database.postgres, "postgres://other");
        assert_eq!(config.database.redis, redis);

        let wrong = |name: &str| (name == "SHOWTIMES_PORT").then(|| "a".to_string());
        assert!(config.with_env(wrong).is_err());
    }
}

//! Encryption for secrets that have to be read again, stored in columns of the type `encrypted_text`

use aws_lc_rs::aead::{AES_256_GCM, Aad, NONCE_LEN, Nonce, RandomizedNonceKey};
use base64::{Engine, prelude::BASE64_STANDARD};
use sqlx::PgPool;

/// How an encrypted text starts, a new way to encrypt needs a new version
const PREFIX: &str = "enc:v1:";

/// A text that is encrypted, only [`Cipher`] can make and read one
#[derive(Debug, Clone, PartialEq, Eq, sqlx::Type)]
#[sqlx(transparent)]
pub struct Encrypted(String);

/// Where an encrypted text belongs. It cannot be read anywhere else, so nobody can copy the secret
/// of someone else into their own row.
#[derive(Debug, Clone, Copy)]
pub enum Secret<'a> {
    /// The access token of the user with this Discord ID
    DiscordAccessToken(&'a str),
    /// The refresh token of the user with this Discord ID
    DiscordRefreshToken(&'a str),
}

impl Secret<'_> {
    /// Changing these makes everything that is already encrypted unreadable
    fn aad(&self) -> Aad<Vec<u8>> {
        let (name, id) = match self {
            Self::DiscordAccessToken(id) => ("discord_access_token", id),
            Self::DiscordRefreshToken(id) => ("discord_refresh_token", id),
        };
        Aad::from(format!("{name}:{id}").into_bytes())
    }
}

/// Encrypts with AES-256-GCM and a random nonce
pub struct Cipher(RandomizedNonceKey);

impl Cipher {
    /// Use a key of 32 bytes, written as base64
    pub fn new(key: &str) -> Result<Self, &'static str> {
        BASE64_STANDARD
            .decode(key)
            .ok()
            .and_then(|key| RandomizedNonceKey::new(&AES_256_GCM, &key).ok())
            .map(Self)
            .ok_or("it has to be 32 bytes in base64, make one with: openssl rand -base64 32")
    }

    pub fn encrypt(&self, secret: Secret, text: &str) -> Result<Encrypted, &'static str> {
        let mut sealed = text.as_bytes().to_vec();
        let nonce = self
            .0
            .seal_in_place_append_tag(secret.aad(), &mut sealed)
            .map_err(|_| "could not encrypt")?;
        let sealed = [nonce.as_ref().as_slice(), &sealed].concat();
        Ok(Encrypted(
            PREFIX.to_string() + &BASE64_STANDARD.encode(sealed),
        ))
    }

    /// Read an encrypted text. It fails if the key is another one, or the text belongs elsewhere.
    pub fn decrypt(&self, secret: Secret, text: &Encrypted) -> Result<String, &'static str> {
        let open = || {
            let sealed = BASE64_STANDARD.decode(text.0.strip_prefix(PREFIX)?).ok()?;
            let (nonce, sealed) = sealed.split_at_checked(NONCE_LEN)?;
            let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
            let mut sealed = sealed.to_vec();
            let text = self
                .0
                .open_in_place(nonce, secret.aad(), &mut sealed)
                .ok()?;
            String::from_utf8(text.to_vec()).ok()
        };
        open().ok_or("could not decrypt, was encryption_key changed?")
    }
}

/// Encrypt what was saved before there was encryption, this does nothing once that is done
pub async fn encrypt_old(db: &PgPool, cipher: &Cipher) -> sqlx::Result<()> {
    let is_done: bool = sqlx::query_scalar(
        "SELECT convalidated FROM pg_constraint WHERE conname = 'encrypted_text_check'",
    )
    .fetch_one(db)
    .await?;
    if is_done {
        return Ok(());
    }

    let mut tx = db.begin().await?;
    let users: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT discord_id, discord_access_token, discord_refresh_token FROM users
        WHERE discord_id IS NOT NULL FOR UPDATE",
    )
    .fetch_all(&mut *tx)
    .await?;
    for (id, access, refresh) in &users {
        // New ones can be there already, if the server stopped before it got here
        let encrypt = |secret, text: &Option<String>| match text {
            Some(text) if !text.starts_with(PREFIX) => cipher.encrypt(secret, text).map(Some),
            text => Ok(text.clone().map(Encrypted)),
        };
        let access = encrypt(Secret::DiscordAccessToken(id), access);
        let refresh = encrypt(Secret::DiscordRefreshToken(id), refresh);
        sqlx::query(
            "UPDATE users SET discord_access_token = $2, discord_refresh_token = $3
            WHERE discord_id = $1",
        )
        .bind(id)
        .bind(access.map_err(|err| sqlx::Error::Encode(err.into()))?)
        .bind(refresh.map_err(|err| sqlx::Error::Encode(err.into()))?)
        .execute(&mut *tx)
        .await?;
    }
    // Tokens without a Discord user belong to nobody
    sqlx::query(
        "UPDATE users SET discord_access_token = NULL, discord_refresh_token = NULL
        WHERE discord_id IS NULL",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("ALTER DOMAIN encrypted_text VALIDATE CONSTRAINT encrypted_text_check")
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_same_key_and_place_can_read_it() {
        let cipher = |byte| Cipher::new(&BASE64_STANDARD.encode([byte; 32])).unwrap();
        let place = Secret::DiscordAccessToken("1");
        let encrypted = cipher(1).encrypt(place, "token").unwrap();
        assert!(encrypted.0.starts_with(PREFIX));
        assert_eq!(cipher(1).decrypt(place, &encrypted).unwrap(), "token");
        assert_ne!(cipher(1).encrypt(place, "token").unwrap(), encrypted);

        assert!(cipher(2).decrypt(place, &encrypted).is_err());
        for other in [
            Secret::DiscordAccessToken("2"),
            Secret::DiscordRefreshToken("1"),
        ] {
            assert!(cipher(1).decrypt(other, &encrypted).is_err());
        }
        for broken in ["token", "enc:v1:", "enc:v1:AAAA", "enc:v1:?"] {
            assert!(cipher(1).decrypt(place, &Encrypted(broken.into())).is_err());
        }
    }

    #[test]
    fn keys_have_32_bytes() {
        for key in ["", "password", &BASE64_STANDARD.encode([1; 16])] {
            assert!(Cipher::new(key).is_err());
        }
    }
}

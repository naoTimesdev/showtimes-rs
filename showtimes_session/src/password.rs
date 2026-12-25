//! Hashing and checking passwords

use std::sync::LazyLock;

use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use tokio::sync::Semaphore;

/// How many passwords are hashed at once, each one takes 19 MiB of memory
static HASHING: Semaphore = Semaphore::const_new(8);

/// Compared with when there is no password, so that takes just as long
static NO_PASSWORD: LazyLock<String> =
    LazyLock::new(|| hash_blocking("no password").expect("the default settings are valid"));

fn hash_blocking(password: &str) -> Result<String, argon2::password_hash::Error> {
    // The default is Argon2id with the settings that OWASP recommends
    Ok(Argon2::default()
        .hash_password(password.as_bytes())?
        .to_string())
}

async fn run<T: Send + 'static>(hashing: impl FnOnce() -> T + Send + 'static) -> T {
    let _permit = HASHING.acquire().await.expect("never closed");
    tokio::task::spawn_blocking(hashing)
        .await
        .expect("hashing does not panic")
}

/// Hash a password, the salt and the settings are part of the result
pub async fn hash(password: String) -> Result<String, argon2::password_hash::Error> {
    run(move || hash_blocking(&password)).await
}

/// Check a password
///
/// Without a hash this is always false, but takes the same time. That way nobody can find out who
/// has an account.
pub async fn verify(password: String, hash: Option<String>) -> bool {
    run(move || {
        let known = hash.is_some();
        let hash = hash.as_ref().unwrap_or(&NO_PASSWORD);
        let matches = PasswordHash::new(hash).is_ok_and(|hash| {
            Argon2::default()
                .verify_password(password.as_bytes(), &hash)
                .is_ok()
        });
        matches && known
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_password() {
        let hashed = hash("correct horse".into()).await.unwrap();
        assert!(hashed.starts_with("$argon2id$"));
        assert!(verify("correct horse".into(), Some(hashed.clone())).await);
        assert!(!verify("wrong horse".into(), Some(hashed)).await);
        assert!(!verify("correct horse".into(), Some("broken".into())).await);
        assert!(!verify("no password".into(), None).await);
    }
}

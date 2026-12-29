//! Ask Cloudflare Turnstile if a request comes from a person

use std::{sync::Arc, time::Duration};

use serde::Deserialize;
use showtimes_shared::config;

const VERIFY_URL: &str = "https://challenges.cloudflare.com/turnstile/v0/siteverify";

/// The check could not be done, this says nothing about who sent the request
#[derive(Debug)]
pub enum TurnstileError {
    /// Cloudflare cannot be reached, or did not answer properly
    Reqwest(reqwest::Error),
    /// Cloudflare refused the configuration, or had a problem itself
    Refused(Vec<String>),
}

impl std::fmt::Display for TurnstileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Reqwest(err) => write!(f, "Reqwest error: {err}"),
            Self::Refused(codes) => write!(f, "Refused with {}", codes.join(", ")),
        }
    }
}

impl std::error::Error for TurnstileError {}

impl From<reqwest::Error> for TurnstileError {
    fn from(err: reqwest::Error) -> Self {
        Self::Reqwest(err)
    }
}

/// Checks the tokens that the widget on the UI gives out
#[derive(Clone)]
pub struct Turnstile {
    client: reqwest::Client,
    secret_key: Arc<str>,
    url: Arc<str>,
}

impl Turnstile {
    /// Create a new checker, this does not connect yet
    pub fn new(config: &config::Turnstile) -> Self {
        Self {
            client: reqwest::Client::new(),
            secret_key: config.secret_key.as_str().into(),
            url: VERIFY_URL.into(),
        }
    }

    /// Use another server instead of Cloudflare, for tests
    pub fn with_url(mut self, url: &str) -> Self {
        self.url = url.into();
        self
    }

    /// If this token is from a person. Each one only works once.
    pub async fn check(&self, token: &str) -> Result<bool, TurnstileError> {
        #[derive(Deserialize)]
        struct Answer {
            success: bool,
            #[serde(rename = "error-codes", default)]
            error_codes: Vec<String>,
        }

        // Without the address of the visitor: we only keep a part of IPv6 ones, which would not match
        let form = [("secret", &*self.secret_key), ("response", token)];
        let request = self.client.post(&*self.url).form(&form);
        let response = request.timeout(Duration::from_secs(10)).send().await?;
        let answer: Answer = response.json().await?;

        // Everything else is about the token
        let is_our_problem = |code: &String| code.ends_with("-secret") || code == "internal-error";
        if !answer.success && answer.error_codes.iter().any(is_our_problem) {
            return Err(TurnstileError::Refused(answer.error_codes));
        }
        Ok(answer.success)
    }
}

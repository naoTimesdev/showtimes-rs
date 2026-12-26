//! The key used to sign and verify our tokens

// Selecting its `fips` feature is all we need from this crate, see the workspace `Cargo.toml`
use aws_lc_rs as _;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::SessionError;

/// A signing algorithm with the matching keys
pub struct Signer {
    header: Header,
    encoding: EncodingKey,
    decoding: DecodingKey,
}

impl Signer {
    /// Create a signer from a shared secret, for the `HS*` algorithms
    pub fn from_secret(algorithm: Algorithm, secret: &[u8]) -> Result<Self, SessionError> {
        Ok(Self {
            header: Header::new(algorithm),
            encoding: EncodingKey::from_secret(secret)?,
            decoding: DecodingKey::from_secret(secret)?,
        })
    }

    /// Create a signer from a PEM key pair, for every other algorithm
    pub fn from_pem(
        algorithm: Algorithm,
        private_key: &[u8],
        public_key: &[u8],
    ) -> Result<Self, SessionError> {
        let (encoding, decoding) = match algorithm {
            Algorithm::ES256 | Algorithm::ES384 => (
                EncodingKey::from_ec_pem(private_key)?,
                DecodingKey::from_ec_pem(public_key)?,
            ),
            Algorithm::EdDSA => (
                EncodingKey::from_ed_pem(private_key)?,
                DecodingKey::from_ed_pem(public_key)?,
            ),
            _ => (
                EncodingKey::from_rsa_pem(private_key)?,
                DecodingKey::from_rsa_pem(public_key)?,
            ),
        };

        Ok(Self {
            header: Header::new(algorithm),
            encoding,
            decoding,
        })
    }

    pub(crate) fn encode<T: Serialize>(&self, claims: &T) -> Result<String, SessionError> {
        jsonwebtoken::encode(&self.header, claims, &self.encoding)
    }

    /// Verify the signature, issuer, audience and expiry of a token, then return the claims.
    ///
    /// `leeway` is in seconds.
    pub(crate) fn decode<T: DeserializeOwned>(
        &self,
        token: &str,
        issuer: &str,
        audience: &str,
        leeway: u64,
    ) -> Result<T, SessionError> {
        let mut validation = Validation::new(self.header.alg);
        validation.leeway = leeway;
        validation.set_required_spec_claims(&["exp", "iss", "aud"]);
        validation.set_issuer(&[issuer]);
        validation.set_audience(&[audience]);

        jsonwebtoken::decode(token, &self.decoding, &validation).map(|data| data.claims)
    }

    /// Sign and verify a throwaway token, to catch a mismatched key pair at startup
    pub fn self_test(&self) -> Result<(), SessionError> {
        #[derive(Serialize, Deserialize)]
        struct TestClaims {
            iss: String,
            aud: String,
            exp: i64,
        }

        let token = self.encode(&TestClaims {
            iss: "self-test".to_string(),
            aud: "self-test".to_string(),
            exp: jiff::Timestamp::now().as_second() + 60,
        })?;
        self.decode::<TestClaims>(&token, "self-test", "self-test", 0)
            .map(|_| ())
    }
}

//! Logging in with passkeys.
//!
//! This is the part of <https://www.w3.org/TR/webauthn-3/> that logging in needs. It does not check
//! which brand of device made a passkey (attestation), and never asks for that.

use aws_lc_rs::{
    digest::{SHA256, digest},
    signature::{
        ECDSA_P256_SHA256_ASN1, ED25519, ParsedPublicKey, RSA_PKCS1_2048_8192_SHA256,
        VerificationAlgorithm,
    },
};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD as BASE64};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Value, json};

/// Why a passkey was refused
pub type PasskeyError = Box<dyn std::error::Error + Send + Sync>;

/// How long the browser waits for the user, in milliseconds
const TIMEOUT: u32 = 5 * 60 * 1000;

/// Checks the passkeys of users, for the address of one UI
pub struct Passkeys {
    origin: String,
    domain: String,
}

/// A passkey that was just created
pub struct NewPasskey {
    /// The ID that the device gave it
    pub credential_id: Vec<u8>,
    /// The public key, as a DER `SubjectPublicKeyInfo`
    pub public_key: Vec<u8>,
    /// How often it was used, always 0 for the ones that are synced between devices
    pub counter: u32,
}

/// The JSON of a `PublicKeyCredential` in the browser
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Credential {
    raw_id: String,
    response: Response,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Response {
    #[serde(rename = "clientDataJSON")]
    client_data: String,
    authenticator_data: String,
    /// Only when creating one
    public_key: Option<String>,
    /// Only when logging in
    signature: Option<String>,
}

/// What the browser says about the request
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientData {
    r#type: String,
    challenge: String,
    origin: String,
    #[serde(default)]
    cross_origin: bool,
}

/// The checked parts of an answer
struct Checked {
    client_data: Vec<u8>,
    auth_data: Vec<u8>,
    counter: u32,
}

impl Passkeys {
    /// Passkeys only work on the site they were made for, so changing the domain of the UI makes
    /// all of them useless.
    pub fn new(ui_url: &str) -> Result<Self, PasskeyError> {
        let url = Url::parse(ui_url)?;
        let domain = url.domain().ok_or("the address of the UI needs a domain")?;
        Ok(Self {
            origin: url.origin().ascii_serialization(),
            domain: domain.to_string(),
        })
    }

    /// Start to create a passkey, `known` has the IDs of the passkeys that the user has already.
    ///
    /// Returns the options for the browser and the challenge in it.
    pub fn start_registration(
        &self,
        user: &[u8; 16],
        username: &str,
        known: &[&[u8]],
    ) -> Result<(Value, String), PasskeyError> {
        let challenge = new_challenge()?;
        let known: Vec<_> = known
            .iter()
            .map(|id| json!({ "type": "public-key", "id": BASE64.encode(id) }))
            .collect();
        let options = json!({
            "rp": { "id": self.domain, "name": "naoTimes" },
            "user": { "id": BASE64.encode(user), "name": username, "displayName": username },
            "challenge": challenge,
            // The same as ALGORITHMS
            "pubKeyCredParams": [
                { "type": "public-key", "alg": -7 },
                { "type": "public-key", "alg": -8 },
                { "type": "public-key", "alg": -257 },
            ],
            "timeout": TIMEOUT,
            "excludeCredentials": known,
            "authenticatorSelection": {
                // The device has to remember who it is for, since we do not ask for a name to log in
                "residentKey": "required",
                "requireResidentKey": true,
                "userVerification": "required",
            },
            "attestation": "none",
        });
        Ok((options, challenge))
    }

    /// Check a new passkey
    pub fn finish_registration(
        &self,
        answer: &Value,
        challenge: &str,
    ) -> Result<NewPasskey, PasskeyError> {
        let response = Credential::deserialize(answer)?.response;
        let checked = self.check(&response, "webauthn.create", challenge)?;
        // After the hash, flags and counter: the model of the device, the length of the ID, the ID
        let length = checked.auth_data.get(53..55).ok_or("no passkey")?;
        let length = usize::from(u16::from_be_bytes([length[0], length[1]]));
        let credential_id = checked.auth_data.get(55..55 + length);
        let credential_id = credential_id.ok_or("the ID is cut off")?.to_vec();
        if !(1..=1023).contains(&length) {
            return Err("the ID has a wrong length".into());
        }

        // Also in `authenticatorData`, but the browser has it in a format that needs no parser
        let public_key = BASE64.decode(response.public_key.ok_or("no public key")?)?;
        parse_key(&public_key).ok_or("this kind of key is not supported")?;
        Ok(NewPasskey {
            credential_id,
            public_key,
            counter: checked.counter,
        })
    }

    /// Start to log in with any passkey for this site.
    ///
    /// Returns the options for the browser and the challenge in it.
    pub fn start_login(&self) -> Result<(Value, String), PasskeyError> {
        let challenge = new_challenge()?;
        let options = json!({
            "rpId": self.domain, "challenge": challenge, "timeout": TIMEOUT,
            "userVerification": "required",
        });
        Ok((options, challenge))
    }

    /// Check a login with the saved passkey that has the [`credential_id`] of the answer.
    ///
    /// Returns the new counter to save.
    pub fn finish_login(
        &self,
        answer: &Value,
        challenge: &str,
        public_key: &[u8],
        counter: u32,
    ) -> Result<u32, PasskeyError> {
        let response = Credential::deserialize(answer)?.response;
        let checked = self.check(&response, "webauthn.get", challenge)?;

        let signature = BASE64.decode(response.signature.ok_or("no signature")?)?;
        let mut message = checked.auth_data;
        message.extend(digest(&SHA256, &checked.client_data).as_ref());
        parse_key(public_key)
            .ok_or("the saved key is broken")?
            .verify_sig(&message, &signature)
            .map_err(|_| "wrong signature")?;

        if (checked.counter > 0 || counter > 0) && checked.counter <= counter {
            return Err("the counter went back, this could be a copy".into());
        }
        Ok(checked.counter)
    }

    /// The checks that are the same for creating a passkey and logging in
    fn check(
        &self,
        response: &Response,
        kind: &str,
        challenge: &str,
    ) -> Result<Checked, PasskeyError> {
        let client_data = BASE64.decode(&response.client_data)?;
        let data: ClientData = serde_json::from_slice(&client_data)?;
        if data.r#type != kind || data.challenge != challenge {
            return Err("this answers something else".into());
        }
        if data.origin != self.origin || data.cross_origin {
            return Err("this is from another site".into());
        }

        // The hash of the domain, flags and the counter
        let auth_data = BASE64.decode(&response.authenticator_data)?;
        let head = auth_data
            .first_chunk::<37>()
            .ok_or("authenticatorData is cut off")?;
        if head[..32] != *digest(&SHA256, self.domain.as_bytes()).as_ref() {
            return Err("this is for another site".into());
        }
        // The user was there, and the device checked who it is
        if head[32] & 0b101 != 0b101 {
            return Err("the device did not check the user".into());
        }
        let counter = u32::from_be_bytes([head[33], head[34], head[35], head[36]]);
        Ok(Checked {
            client_data,
            auth_data,
            counter,
        })
    }
}

/// Get the ID of the passkey that a browser used to log in
pub fn credential_id(answer: &Value) -> Option<Vec<u8>> {
    let answer = Credential::deserialize(answer).ok()?;
    BASE64.decode(answer.raw_id).ok()
}

fn new_challenge() -> Result<String, PasskeyError> {
    let mut challenge = [0; 32];
    aws_lc_rs::rand::fill(&mut challenge).map_err(|_| "no random numbers")?;
    Ok(BASE64.encode(challenge))
}

/// ES256, EdDSA and RS256: every device has at least one of them
static ALGORITHMS: [&dyn VerificationAlgorithm; 3] = [
    &ECDSA_P256_SHA256_ASN1,
    &ED25519,
    &RSA_PKCS1_2048_8192_SHA256,
];

/// The key says itself which kind it is, so only one of them accepts it
fn parse_key(key: &[u8]) -> Option<ParsedPublicKey> {
    ALGORITHMS
        .iter()
        .find_map(|algorithm| ParsedPublicKey::new(*algorithm, key).ok())
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::{
        encoding::AsDer,
        rand::SystemRandom,
        rsa::KeySize,
        signature::{
            ECDSA_P256_SHA256_ASN1_SIGNING, ECDSA_P384_SHA384_ASN1_SIGNING, EcdsaKeyPair,
            Ed25519KeyPair, KeyPair, RSA_PKCS1_SHA256, RsaKeyPair,
        },
    };

    use super::*;

    #[test]
    fn every_offered_algorithm_works() {
        let random = SystemRandom::new();
        let check = |key: &[u8], signature: &[u8]| {
            let key = parse_key(key).unwrap();
            key.verify_sig(b"hello", signature).unwrap();
            key.verify_sig(b"other", signature).unwrap_err();
        };

        let key = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING).unwrap();
        let signature = key.sign(&random, b"hello").unwrap();
        check(
            key.public_key().as_der().unwrap().as_ref(),
            signature.as_ref(),
        );

        let key = Ed25519KeyPair::generate().unwrap();
        check(
            key.public_key().as_der().unwrap().as_ref(),
            key.sign(b"hello").as_ref(),
        );

        let key = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
        let mut signature = vec![0; key.public_modulus_len()];
        key.sign(&RSA_PKCS1_SHA256, &random, b"hello", &mut signature)
            .unwrap();
        check(key.public_key().as_der().unwrap().as_ref(), &signature);

        // Not offered
        let key = EcdsaKeyPair::generate(&ECDSA_P384_SHA384_ASN1_SIGNING).unwrap();
        assert!(parse_key(key.public_key().as_der().unwrap().as_ref()).is_none());
    }
}

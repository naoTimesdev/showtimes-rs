//! Logging in with passkeys.
//!
//! This is the part of <https://www.w3.org/TR/webauthn-3/> that logging in needs. It does not check
//! which brand of device made a passkey (attestation), and never asks for that.

use aws_lc_rs::{
    digest::{SHA256, digest},
    signature::{
        ECDSA_P256_SHA256_ASN1, ECDSA_P384_SHA384_ASN1, ECDSA_P521_SHA512_ASN1, ED25519, ML_DSA_44,
        ML_DSA_65, ML_DSA_87, ParsedPublicKey, VerificationAlgorithm,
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
    /// The public key, as the COSE key that the device made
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

    /// Where the UI is, in the form of the `Origin` header
    pub fn origin(&self) -> &str {
        &self.origin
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
        let algorithms: Vec<_> = ALGORITHMS
            .iter()
            .map(|(id, _)| json!({ "type": "public-key", "alg": id }))
            .collect();
        let options = json!({
            "rp": { "id": self.domain, "name": "naoTimes" },
            "user": { "id": BASE64.encode(user), "name": username, "displayName": username },
            "challenge": challenge,
            "pubKeyCredParams": algorithms,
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

        // The key comes next, and there can be extensions after it
        let rest = &checked.auth_data[55 + length..];
        let mut after = rest;
        read_key(&mut after).ok_or("the key cannot be read")?;
        let public_key = rest[..rest.len() - after.len()].to_vec();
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

/// The kinds of keys with their COSE number. The device takes the first one that it supports, so the
/// strongest are first: safe from quantum computers, then 256, 192 and 128 bits.
///
/// ES256 is the only one that many devices have. There is no RSA on purpose: nobody can ask a device
/// for a size, and they make 2048 bits.
static ALGORITHMS: [(i64, &dyn VerificationAlgorithm); 11] = [
    (-50, &ML_DSA_87),
    (-49, &ML_DSA_65),
    (-48, &ML_DSA_44),
    (-36, &ECDSA_P521_SHA512_ASN1),
    (-52, &ECDSA_P521_SHA512_ASN1),
    (-35, &ECDSA_P384_SHA384_ASN1),
    (-51, &ECDSA_P384_SHA384_ASN1),
    (-8, &ED25519),
    (-19, &ED25519),
    (-7, &ECDSA_P256_SHA256_ASN1),
    (-9, &ECDSA_P256_SHA256_ASN1),
];

fn parse_key(mut cose: &[u8]) -> Option<ParsedPublicKey> {
    let (id, key) = read_key(&mut cose)?;
    let (_, algorithm) = ALGORITHMS.iter().find(|(known, _)| *known == id)?;
    // This also checks that the key has the right size and curve
    ParsedPublicKey::new(*algorithm, key).ok()
}

/// Read a COSE key: the number of the algorithm and the key in the form that AWS-LC takes.
///
/// It is a CBOR map with numbers as keys, and numbers or bytes as values.
fn read_key(input: &mut &[u8]) -> Option<(i64, Vec<u8>)> {
    let (5, entries @ 0..=8) = read_head(input)? else {
        return None;
    };
    let (mut algorithm, mut key, mut y) = (None, None, None);
    for _ in 0..entries {
        let name = read_number(read_head(input)?)?;
        let (kind, value) = read_head(input)?;
        if kind == 2 {
            let (bytes, rest) = input.split_at_checked(usize::try_from(value).ok()?)?;
            *input = rest;
            match name {
                // The key of ML-DSA, or x of a curve
                -1 | -2 => key = Some(bytes),
                -3 => y = Some(bytes),
                _ => {}
            }
        } else {
            let value = read_number((kind, value))?;
            if name == 3 {
                algorithm = Some(value);
            }
        }
    }
    let key = match (key?, y) {
        (key, None) => key.to_vec(),
        // An uncompressed point
        (x, Some(y)) if x.len() == y.len() => [&[4], x, y].concat(),
        _ => return None,
    };
    Some((algorithm?, key))
}

/// Read the start of a CBOR value: the kind, and the number or length
fn read_head(input: &mut &[u8]) -> Option<(u8, u64)> {
    let (first, rest) = input.split_first()?;
    let size = match first & 31 {
        value @ 0..=23 => {
            *input = rest;
            return Some((first >> 5, value.into()));
        }
        size @ 24..=27 => 1 << (size - 24),
        _ => return None,
    };
    let (value, rest) = rest.split_at_checked(size)?;
    *input = rest;
    let value = value.iter().fold(0, |n, byte| (n << 8) | u64::from(*byte));
    Some((first >> 5, value))
}

fn read_number((kind, value): (u8, u64)) -> Option<i64> {
    let value = i64::try_from(value).ok()?;
    match kind {
        0 => Some(value),
        1 => Some(-1 - value),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::{
        rand::SystemRandom,
        signature::{
            ECDSA_P256_SHA256_ASN1_SIGNING, ECDSA_P384_SHA384_ASN1_SIGNING,
            ECDSA_P521_SHA512_ASN1_SIGNING, EcdsaKeyPair, Ed25519KeyPair, KeyPair,
            ML_DSA_44_SIGNING, ML_DSA_65_SIGNING, ML_DSA_87_SIGNING, PqdsaKeyPair,
        },
    };

    use super::*;

    /// Write a CBOR number or length
    fn head(kind: u8, value: usize) -> Vec<u8> {
        match value {
            0..=23 => vec![kind << 5 | value as u8],
            24..=255 => vec![kind << 5 | 24, value as u8],
            _ => vec![kind << 5 | 25, (value >> 8) as u8, value as u8],
        }
    }

    /// Write a COSE key: the type, the algorithm, the curve if there is one, and the parts of the key
    fn cose(kind: usize, algorithm: i64, curve: Option<usize>, parts: &[&[u8]]) -> Vec<u8> {
        let count = 2 + usize::from(curve.is_some()) + parts.len();
        let mut key = [head(5, count), head(0, 1), head(0, kind), head(0, 3)].concat();
        key.extend(head(1, (-1 - algorithm) as usize));
        if let Some(curve) = curve {
            key.extend([head(1, 0), head(0, curve)].concat());
        }
        for (i, part) in parts.iter().enumerate() {
            key.extend(head(1, i + usize::from(curve.is_some())));
            key.extend(head(2, part.len()));
            key.extend(*part);
        }
        key
    }

    #[test]
    fn every_offered_algorithm_works() {
        let random = SystemRandom::new();
        let mut tested = Vec::new();
        let mut check = |id: i64, key: Vec<u8>, signature: &[u8]| {
            let parsed = parse_key(&key).unwrap_or_else(|| panic!("{id}"));
            parsed.verify_sig(b"hello", signature).unwrap();
            parsed.verify_sig(b"other", signature).unwrap_err();
            // Never crash on half a key
            for length in 0..key.len() {
                assert!(parse_key(&key[..length]).is_none());
            }
            tested.push(id);
        };

        for (id, algorithm) in [
            (-50, &ML_DSA_87_SIGNING),
            (-49, &ML_DSA_65_SIGNING),
            (-48, &ML_DSA_44_SIGNING),
        ] {
            let key = PqdsaKeyPair::generate(algorithm).unwrap();
            let mut signature = vec![0; algorithm.signature_len()];
            key.sign(b"hello", &mut signature).unwrap();
            check(
                id,
                cose(7, id, None, &[key.public_key().as_ref()]),
                &signature,
            );
        }
        for (ids, curve, algorithm) in [
            ([-36, -52], 3, &ECDSA_P521_SHA512_ASN1_SIGNING),
            ([-35, -51], 2, &ECDSA_P384_SHA384_ASN1_SIGNING),
            ([-7, -9], 1, &ECDSA_P256_SHA256_ASN1_SIGNING),
        ] {
            let key = EcdsaKeyPair::generate(algorithm).unwrap();
            let signature = key.sign(&random, b"hello").unwrap();
            let point = &key.public_key().as_ref()[1..];
            let (x, y) = point.split_at(point.len() / 2);
            for id in ids {
                check(id, cose(2, id, Some(curve), &[x, y]), signature.as_ref());
            }
            // A key of another size than the algorithm says
            let other = if curve == 3 { -7 } else { -36 };
            assert!(parse_key(&cose(2, other, Some(curve), &[x, y])).is_none());
        }
        let key = Ed25519KeyPair::generate().unwrap();
        for id in [-8, -19] {
            let public_key = cose(1, id, Some(6), &[key.public_key().as_ref()]);
            check(id, public_key, key.sign(b"hello").as_ref());
        }

        let mut offered: Vec<_> = ALGORITHMS.iter().map(|(id, _)| *id).collect();
        offered.sort();
        tested.sort();
        assert_eq!(tested, offered);
        // RS256 and PS256
        assert!(!offered.contains(&-257) && !offered.contains(&-37));
    }
}

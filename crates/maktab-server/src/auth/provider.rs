//! Signing in with the provider that an organization has itself.
//!
//! Unlike ours it may keep its endpoints and keys anywhere, sign with RS256 as most do, and
//! know its people by addresses. What is asked of it is the same: the metadata has to name
//! the very issuer that was configured, every address is `https`, and nothing in a token is
//! read before one of the provider's own keys has verified it.

use crate::http::{BackChannel, OutboundRequest, TransportError};
use maktab_crypto::jose::Es256PublicKey;
use maktab_crypto::{base64url_decode, constant_time_eq, sha256};
use serde_json::Value;

/// A token may be this much older or newer than our clock says.
const SKEW: u64 = 30;
/// A token that is older was not made for this sign-in.
const FRESH: u64 = 600;
const MAX_TOKEN: usize = 48 * 1024;
const MAX_DOCUMENT: usize = 256 * 1024;
const MAX_KEYS: usize = 64;
const MAX_SUBJECT: usize = 255;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// What came is not right.
    Denied,
    /// It could not be checked just now.
    Unavailable,
}
use Refusal::{Denied, Unavailable};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Provider {
    pub issuer: String,
    pub client_id: String,
    /// Of the addresses of its people. Without any, everybody it knows is one of them.
    pub domains: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Endpoints {
    pub authorization: String,
    pub token: String,
    pub keys: String,
    /// It promises to name itself on the way back (RFC 9207).
    pub names_itself: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Person {
    pub subject: String,
    pub sid: Option<String>,
    pub mfa: bool,
    pub auth_time: u64,
}

fn document(channel: &dyn BackChannel, url: &str) -> Result<Value, Refusal> {
    let request = OutboundRequest::get(url, MAX_DOCUMENT);
    let response = channel
        .send(&request)
        .map_err(|_: TransportError| Unavailable)?;
    if response.status != 200 {
        return Err(Unavailable);
    }
    serde_json::from_slice(&response.body).map_err(|_| Unavailable)
}

fn https(value: &Value) -> Option<String> {
    let url = value.as_str()?;
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?']).next()?;
    let plain = rest.bytes().all(|b| b.is_ascii_graphic()) && !rest.contains(['#', '\\']);
    (plain && !host.is_empty() && !host.contains('@')).then(|| url.to_owned())
}

/// Where the provider has everything, as it says itself.
pub fn discover(channel: &dyn BackChannel, issuer: &str) -> Result<Endpoints, Refusal> {
    let address = format!("{issuer}/.well-known/openid-configuration");
    let info = document(channel, &address)?;
    // Anybody can copy what somebody else publishes. It has to be about this issuer.
    if info["issuer"].as_str() != Some(issuer) {
        return Err(Unavailable);
    }
    let endpoint = |key: &str| https(&info[key]).ok_or(Unavailable);
    Ok(Endpoints {
        authorization: endpoint("authorization_endpoint")?,
        token: endpoint("token_endpoint")?,
        keys: endpoint("jwks_uri")?,
        names_itself: info["authorization_response_iss_parameter_supported"] == true,
    })
}

/// A DER `INTEGER`, or anything else that has a length in front.
fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = content.len();
    if len < 128 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let from = bytes.iter().position(|b| *b != 0).unwrap_or(0);
        out.push(0x80 | (bytes.len() - from) as u8);
        out.extend_from_slice(&bytes[from..]);
    }
    out.extend_from_slice(content);
    out
}
fn integer(value: &Value) -> Option<Vec<u8>> {
    let bytes = base64url_decode(value.as_str()?).ok()?;
    let from = bytes.iter().position(|b| *b != 0)?;
    let mut number = Vec::new();
    if bytes[from] >= 0x80 {
        number.push(0);
    }
    number.extend_from_slice(&bytes[from..]);
    Some(der(2, &number))
}

fn rs256(key: &Value, message: &[u8], signature: &[u8]) -> bool {
    let (Some(n), Some(e)) = (integer(&key["n"]), integer(&key["e"])) else {
        return false;
    };
    let public = der(0x30, &[n, e].concat());
    let algorithms =
        rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms;
    // Keys of 2048 to 8192 bits. The first one of a scheme is the usual form of it.
    algorithms
        .mapping
        .iter()
        .find(|(scheme, _)| *scheme == rustls::SignatureScheme::RSA_PKCS1_SHA256)
        .and_then(|(_, found)| found.first())
        .is_some_and(|rsa| rsa.verify_signature(&public, message, signature).is_ok())
}

fn es256(key: &Value, message: &[u8], signature: &[u8]) -> bool {
    let mut key = key.clone();
    if key["kid"].is_null() {
        // With one key there is no need to name it.
        key["kid"] = "only".into();
    }
    Es256PublicKey::from_jwk(&key)
        .is_ok_and(|key| key.verify_signing_input(message, signature).is_ok())
}

fn part(text: &str) -> Result<Value, Refusal> {
    let bytes = base64url_decode(text).map_err(|_| Denied)?;
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .filter(Value::is_object)
        .ok_or(Denied)
}

impl Provider {
    /// Who a token is about. `keys` is where the provider publishes them, `nonce` the hash of
    /// what this sign-in began with and `now` in seconds.
    pub fn verify(
        &self,
        channel: &dyn BackChannel,
        keys: &str,
        token: &str,
        nonce: &[u8; 32],
        now: u64,
    ) -> Result<Person, Refusal> {
        if token.len() > MAX_TOKEN {
            return Err(Denied);
        }
        let (message, signature) = token.rsplit_once('.').ok_or(Denied)?;
        let (head, body) = message.split_once('.').ok_or(Denied)?;
        let signature = base64url_decode(signature).map_err(|_| Denied)?;
        let head = part(head)?;
        // Something in it that has to be understood and is not.
        if !head["crit"].is_null() || !head["b64"].is_null() {
            return Err(Denied);
        }
        type Check = fn(&Value, &[u8], &[u8]) -> bool;
        let (alg, kind, check): (_, _, Check) = match head["alg"].as_str() {
            Some("RS256") => ("RS256", "RSA", rs256),
            Some("ES256") => ("ES256", "EC", es256),
            _ => return Err(Denied),
        };
        let set = document(channel, keys)?;
        let fits = |key: &&Value| {
            let or_none = |name: &str, wanted: &str| {
                key[name].is_null() || key[name].as_str() == Some(wanted)
            };
            key["kty"] == kind
                && or_none("alg", alg)
                && or_none("use", "sig")
                && (head["kid"].is_null() || key["kid"] == head["kid"])
        };
        let signed = set["keys"]
            .as_array()
            .ok_or(Unavailable)?
            .iter()
            .take(MAX_KEYS)
            .filter(fits)
            .any(|key| check(key, message.as_bytes(), &signature));
        if !signed {
            return Err(Denied);
        }
        self.claims(&part(body)?, nonce, now).ok_or(Denied)
    }

    fn claims(&self, claims: &Value, nonce: &[u8; 32], now: u64) -> Option<Person> {
        let client = self.client_id.as_str();
        let (named, several) = match &claims["aud"] {
            Value::String(one) => (one == client, false),
            Value::Array(all) => (all.iter().any(|aud| aud == client), all.len() > 1),
            _ => (false, false),
        };
        let party = match &claims["azp"] {
            Value::Null => !several,
            azp => azp == client,
        };
        let (issued, ends) = (claims["iat"].as_f64()?, claims["exp"].as_f64()?);
        let begins = match &claims["nbf"] {
            Value::Null => issued,
            nbf => nbf.as_f64()?,
        };
        let (clock, skew) = (now as f64, SKEW as f64);
        let timely = ends > clock - skew
            && begins <= clock + skew
            && issued <= clock + skew
            && issued >= clock - skew - FRESH as f64;
        let ours = constant_time_eq(&sha256(claims["nonce"].as_str()?.as_bytes()), nonce);
        let subject = claims["sub"].as_str()?;
        let known = !subject.is_empty()
            && subject.len() <= MAX_SUBJECT
            && !subject.chars().any(char::is_control);
        if claims["iss"].as_str() != Some(self.issuer.as_str())
            || !(named && party && timely && ours && known && self.belongs(claims))
        {
            return None;
        }
        let mut methods = claims["amr"].as_array().into_iter().flatten();
        let when = claims["auth_time"].as_f64().unwrap_or(issued);
        Some(Person {
            subject: subject.to_owned(),
            sid: claims["sid"].as_str().map(str::to_owned),
            mfa: methods.any(|method| method == "mfa"),
            auth_time: when.clamp(0.0, clock) as u64,
        })
    }

    /// Which address somebody has decides nothing unless their provider has checked it.
    fn belongs(&self, claims: &Value) -> bool {
        if self.domains.is_empty() {
            return true;
        }
        let domain = claims["email"]
            .as_str()
            .filter(|_| claims["email_verified"] == true)
            .and_then(|email| email.split_once('@'))
            .filter(|(name, domain)| !name.is_empty() && !domain.contains(['@', ' ']))
            .map(|(_, domain)| domain);
        domain.is_some_and(|domain| {
            self.domains
                .iter()
                .any(|own| own.eq_ignore_ascii_case(domain))
        })
    }
}

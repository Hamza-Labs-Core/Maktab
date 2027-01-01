//! Verify one regional Hamza password exchange (issuer 410eff9c, OpenAuth 1.7.1).
//! The only external dependency is the pinned discovery cache. No account
//! lookup, regional admission, persistence or session creation takes place here.

use super::discovery::{DiscoveryCache, KeyLookupError};
use super::hamza::{is_opaque_id, opaque_id, Object};
use crate::http::{origin::RegionalSite, RequestHead};
use maktab_crypto::jose::{parse_compact_jwt, verify_half_hash, CompactJws};
use maktab_crypto::{constant_time_eq, sha256, SecretString};
use maktab_protocol::auth::{
    registered_client, AuthEnvironment, Issuer, RegisteredClient, Subject, UnixTime, UpstreamSid,
};
use maktab_protocol::HomeRegion;
use serde::{de::DeserializeOwned, Deserialize, Deserializer};
use std::{fmt, sync::Arc};

const MAX_ID_TOKEN_AGE_SECS: u64 = 5 * 60;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VerificationError {
    WrongHost,
    KeyLookup(KeyLookupError),
    InvalidToken,
}

use VerificationError::InvalidToken;

/// Evidence for a single exchange within this registration. The OIDC subject
/// can change. Only the Auth user ID corresponds to an account SET's sub_id.sub.
#[non_exhaustive]
pub struct VerifiedRegionalIdentity {
    registration: RegisteredClient,
    subject: Subject,
    auth_user_id: SecretString,
    verified_at: UnixTime,
    expires_at: UnixTime,
}

// A consumer must not be able to substitute identifiers after verification.
impl VerifiedRegionalIdentity {
    pub fn registration(&self) -> RegisteredClient {
        self.registration
    }

    pub fn subject(&self) -> &Subject {
        &self.subject
    }

    pub fn auth_user_id(&self) -> &SecretString {
        &self.auth_user_id
    }

    pub fn current_at(&self, now: UnixTime) -> bool {
        self.verified_at <= now && now < self.expires_at
    }
}

impl fmt::Debug for VerifiedRegionalIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifiedRegionalIdentity")
            .finish_non_exhaustive()
    }
}

pub struct RegionalIdentityVerifier {
    registration: RegisteredClient,
    site: RegionalSite,
    discovery: Arc<DiscoveryCache>,
}

impl RegionalIdentityVerifier {
    /// Select the deployment from trusted settings, never from a token or Host.
    pub fn registered(
        environment: AuthEnvironment,
        region: HomeRegion,
        discovery: Arc<DiscoveryCache>,
    ) -> Option<Self> {
        Some(Self {
            registration: registered_client(environment, region)?,
            site: RegionalSite::new(environment, region)?,
            discovery,
        })
    }

    /// Supply the transaction's SHA-256 nonce digest and the exact tokens
    /// returned by the code exchange. Neither token is retained.
    pub fn verify(
        &self,
        head: &RequestHead,
        nonce_hash: [u8; 32],
        id_token: &SecretString,
        access_token: &SecretString,
        now: UnixTime,
    ) -> Result<VerifiedRegionalIdentity, VerificationError> {
        self.site
            .verify_host(head)
            .map_err(|_| VerificationError::WrongHost)?;
        let id_jws = parse_compact_jwt(id_token.expose()).map_err(|_| InvalidToken)?;
        let access_jws = parse_compact_jwt(access_token.expose()).map_err(|_| InvalidToken)?;

        let registration = self.registration;
        let id: IdClaims = self.verified_claims(&id_jws)?;
        if id.iss != registration.issuer
            || id.aud != registration.client_id
            || id.azp != registration.client_id
            || !is_opaque_id(&id.sub)
            || id.exp <= now
            || id.nbf > now
            || id.iat > now
            || id.iat < now.minus(MAX_ID_TOKEN_AGE_SECS)
            || id.auth_time.secs() == 0
            || id.auth_time > id.iat
            || !id.amr.iter().any(|method| method == "pwd")
            || id.sid.trim().is_empty()
            || UpstreamSid::new(&id.sid).is_err()
            || id.nonce.trim().is_empty()
            || !constant_time_eq(&sha256(id.nonce.as_bytes()), &nonce_hash)
            || !verify_half_hash(&id.at_hash, access_token.expose())
        {
            return Err(InvalidToken);
        }
        let subject = Subject::new(&id.sub).map_err(|_| InvalidToken)?;

        let access: AccessClaims = self.verified_claims(&access_jws)?;
        let user_id = access.properties.0.id;
        if access.iss != registration.issuer
            || access.aud != registration.client_id
            || access.client_id != registration.client_id
            || access.exp <= now
            || access.nbf > now
            || access.iat > now
            || access.mode != "access"
            || access.kind != "user"
            || access.sub != id.sub
            || user_id == id.sub
        {
            return Err(InvalidToken);
        }
        Ok(VerifiedRegionalIdentity {
            registration,
            subject,
            auth_user_id: opaque_id(user_id).ok_or(InvalidToken)?,
            verified_at: now,
            expires_at: id
                .exp
                .min(access.exp)
                .min(id.iat.plus(MAX_ID_TOKEN_AGE_SECS + 1)),
        })
    }

    fn verified_claims<T: DeserializeOwned>(
        &self,
        jws: &CompactJws<'_>,
    ) -> Result<T, VerificationError> {
        let environment = self.registration.environment;
        let key = self
            .discovery
            .signing_key(environment, &Issuer::registered(environment), jws.kid())
            .map_err(VerificationError::KeyLookup)?;
        let payload = key.verify(jws).map_err(|_| InvalidToken)?;
        serde_json::from_slice(&payload).map_err(|_| InvalidToken)
    }
}

// Both tokens have the same protected type. Require distinct signed profiles,
// rejecting mixed purposes even for null claims. Ignore unrelated extensions
// without collecting arbitrary properties (such as email) into a Value map.
fn reject_claim<'de, D: Deserializer<'de>>(_: D) -> Result<(), D::Error> {
    Err(serde::de::Error::custom("unexpected claim"))
}

#[derive(Deserialize)]
struct IdClaims {
    iss: String,
    aud: String,
    azp: String,
    sub: String,
    exp: UnixTime,
    iat: UnixTime,
    #[serde(default)]
    nbf: UnixTime,
    auth_time: UnixTime,
    amr: Vec<String>,
    sid: String,
    nonce: String,
    at_hash: String,
    #[serde(
        default,
        deserialize_with = "reject_claim",
        rename = "mode",
        alias = "type",
        alias = "client_id",
        alias = "properties",
        alias = "events",
        alias = "sub_id",
        alias = "email"
    )]
    _unexpected: (),
}

#[derive(Deserialize)]
struct AccessClaims {
    iss: String,
    aud: String,
    sub: String,
    exp: UnixTime,
    #[serde(default)]
    nbf: UnixTime,
    #[serde(default)]
    iat: UnixTime,
    mode: String,
    #[serde(rename = "type")]
    kind: String,
    client_id: String,
    properties: Object<Properties>,
    #[serde(
        default,
        deserialize_with = "reject_claim",
        rename = "nonce",
        alias = "azp",
        alias = "at_hash",
        alias = "events",
        alias = "sub_id"
    )]
    _unexpected: (),
}

#[derive(Deserialize)]
struct Properties {
    id: String,
}

//! Verification only for Hamza Auth account SETs. No delivery endpoint, replay
//! state, identity lookup or account action lives here.

use super::discovery::{DiscoveryCache, KeyLookupError};
use maktab_crypto::{jose::parse_compact_set, SecretString};
use maktab_protocol::auth::{
    registered_client, AuthEnvironment, Issuer, RegisteredClient, UnixTime, MAX_CLOCK_SKEW_SECS,
};
use maktab_protocol::HomeRegion;
use serde::de::{value::MapAccessDeserializer, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::{fmt, marker::PhantomData, sync::Arc};
use uuid::{Uuid, Variant};

/// Auth signs each delivery attempt anew, including retries.
pub const MAX_SET_AGE_SECS: u64 = 5 * 60;
/// The issuer reads the database sequence into a JavaScript number.
const MAX_SAFE_SEQUENCE: u64 = (1 << 53) - 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VerificationError {
    KeyLookup(KeyLookupError),
    InvalidToken,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisableReason {
    Age,
    Deleted,
}

/// `auth_user_id` is Auth's `properties.id`. It is distinct from an OIDC
/// subject and carries no assertion of local identity or regional membership.
#[derive(Debug, Eq, PartialEq)]
pub enum AccountEvent {
    Disabled {
        auth_user_id: SecretString,
        reason: DisableReason,
    },
    Enabled {
        auth_user_id: SecretString,
    },
    Purged {
        auth_user_id: SecretString,
    },
    ExportRequested {
        auth_user_id: SecretString,
        export_id: SecretString,
    },
    Verification,
}

/// A signature and claims check alone cannot establish replay or ordering.
#[non_exhaustive]
pub struct VerifiedAccountEvent {
    pub registration: RegisteredClient,
    pub issued_at: UnixTime,
    pub occurred_at: UnixTime,
    pub jti: SecretString,
    pub seq: u64,
    pub event: AccountEvent,
}

impl fmt::Debug for VerifiedAccountEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifiedAccountEvent")
            .finish_non_exhaustive()
    }
}

pub struct AccountEventVerifier {
    registration: RegisteredClient,
    discovery: Arc<DiscoveryCache>,
}

impl AccountEventVerifier {
    /// Select the registration from trusted deployment settings before reading a SET.
    pub fn registered(
        environment: AuthEnvironment,
        region: HomeRegion,
        discovery: Arc<DiscoveryCache>,
    ) -> Option<Self> {
        Some(Self {
            registration: registered_client(environment, region)?,
            discovery,
        })
    }

    pub fn verify(
        &self,
        token: &SecretString,
        now: UnixTime,
    ) -> Result<VerifiedAccountEvent, VerificationError> {
        use VerificationError::InvalidToken;

        let jws = parse_compact_set(token.expose()).map_err(|_| InvalidToken)?;
        let registration = self.registration;
        let environment = registration.environment;
        let key = self
            .discovery
            .signing_key(environment, &Issuer::registered(environment), jws.kid())
            .map_err(VerificationError::KeyLookup)?;
        let payload = key.verify(&jws).map_err(|_| InvalidToken)?;
        let claims: Claims = serde_json::from_slice(&payload).map_err(|_| InvalidToken)?;

        if claims.iss != registration.issuer
            || claims.aud != registration.client_id
            || claims.iat > now.plus(MAX_CLOCK_SKEW_SECS)
            || claims.iat < now.minus(MAX_SET_AGE_SECS)
            || claims.toe.secs() == 0
            || claims.toe > claims.iat
            || !(1..=MAX_SAFE_SEQUENCE).contains(&claims.seq)
        {
            return Err(InvalidToken);
        }
        // record.ts assigns crypto.randomUUID() once per client delivery.
        let id = Uuid::try_parse(&claims.jti).map_err(|_| InvalidToken)?;
        if id.get_version_num() != 4
            || id.get_variant() != Variant::RFC4122
            || id.to_string() != claims.jti
        {
            return Err(InvalidToken);
        }

        Ok(VerifiedAccountEvent {
            registration,
            issued_at: claims.iat,
            occurred_at: claims.toe,
            jti: SecretString::new(claims.jti),
            seq: claims.seq,
            event: claims.events.validate(claims.sub_id.0, registration)?,
        })
    }
}

// Deserialize directly from the signed bytes. Struct fields reject duplicates,
// and an externally tagged enum requires exactly one URI in the events object.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claims {
    iss: String,
    aud: String,
    iat: UnixTime,
    toe: UnixTime,
    jti: String,
    seq: u64,
    sub_id: Object<SubjectId>,
    events: Event,
}

#[derive(Deserialize)]
#[serde(tag = "format", rename_all = "snake_case", deny_unknown_fields)]
enum SubjectId {
    IssSub { iss: String, sub: String },
    Opaque { id: String },
}

#[derive(Deserialize)]
enum Event {
    #[serde(rename = "https://schemas.openid.net/secevent/risc/event-type/account-disabled")]
    Disabled(Object<Disabled>),
    #[serde(rename = "https://schemas.openid.net/secevent/risc/event-type/account-enabled")]
    Enabled(Object<Empty>),
    #[serde(rename = "https://schemas.openid.net/secevent/risc/event-type/account-purged")]
    Purged(Object<Empty>),
    #[serde(rename = "https://alummahnow.dev/events/account-export-requested")]
    ExportRequested(Object<Export>),
    #[serde(rename = "https://schemas.openid.net/secevent/ssf/event-type/verification")]
    Verification(Object<Empty>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Disabled {
    reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Export {
    export_id: String,
}

fn opaque_id(value: String) -> Result<SecretString, VerificationError> {
    if !(1..=255).contains(&value.len())
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b'@')
    {
        return Err(VerificationError::InvalidToken);
    }
    Ok(SecretString::new(value))
}

impl Event {
    fn validate(
        self,
        subject: SubjectId,
        registration: RegisteredClient,
    ) -> Result<AccountEvent, VerificationError> {
        use VerificationError::InvalidToken;

        let auth_user_id = match subject {
            SubjectId::Opaque { id }
                if id == registration.client_id && matches!(self, Self::Verification(_)) =>
            {
                return Ok(AccountEvent::Verification);
            }
            SubjectId::IssSub { iss, sub } if iss == registration.issuer => opaque_id(sub)?,
            _ => return Err(InvalidToken),
        };
        Ok(match self {
            Self::Disabled(Object(body)) => AccountEvent::Disabled {
                auth_user_id,
                reason: match body.reason.as_str() {
                    "age" => DisableReason::Age,
                    "deleted" => DisableReason::Deleted,
                    _ => return Err(InvalidToken),
                },
            },
            Self::Enabled(_) => AccountEvent::Enabled { auth_user_id },
            Self::Purged(_) => AccountEvent::Purged { auth_user_id },
            Self::ExportRequested(Object(body)) => AccountEvent::ExportRequested {
                auth_user_id,
                export_id: opaque_id(body.export_id)?,
            },
            Self::Verification(_) => return Err(InvalidToken),
        })
    }
}

// Serde also accepts positional arrays for structs. Require JSON objects for
// nested records without collecting a Value map that would erase duplicates.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}

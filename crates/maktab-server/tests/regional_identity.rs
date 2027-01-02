//! Synthetic password code exchanges matching hamza-labs-auth's
//! maktab-oidc.test.ts for issuer 410eff9c and OpenAuth 1.7.1.
#![cfg(not(target_arch = "wasm32"))]

mod support;

use maktab_crypto::p256::ecdsa::SigningKey;
use maktab_crypto::{base64url_encode, sha256, SecretString};
use maktab_protocol::auth::{
    registered_client, AuthEnvironment, Issuer, RegisteredClient, UnixTime,
    REGISTERED_MAKTAB_WEB_CLIENTS,
};
use maktab_protocol::HomeRegion;
use maktab_server::auth::account_events::{AccountEvent, AccountEventVerifier, DisableReason};
use maktab_server::auth::discovery::{DiscoveryCache, KeyLookupError, DISCOVERY_PATH, JWKS_PATH};
use maktab_server::auth::regional_identity::{
    RegionalIdentityVerifier, VerificationError, VerifiedRegionalIdentity,
};
use maktab_server::clock::ManualClock;
use maktab_server::http::{Method, RequestHead};
use serde_json::{json, Value};
use std::sync::Arc;
use support::{public_jwk, sign_compact, sign_raw_compact, signing_key, FakeIdp, START_TIME};

const KID: &str = "synthetic-regional";
const NONCE: &str = "synthetic-nonce";
const SUBJECT: &str = "user:CaseSensitive";
const USER: &str = "usr_maktab_regional";
const EMAIL: &str = "synthetic@example.invalid";
const SID: &str = "synthetic-session";
const NOW: UnixTime = UnixTime(START_TIME);

fn header() -> Value {
    json!({"alg": "ES256", "kid": KID, "typ": "JWT"})
}

fn callback() -> RequestHead {
    RequestHead::new(Method::Get, "/v1/live/callback")
}

struct Fixture {
    registration: RegisteredClient,
    idp: Arc<FakeIdp>,
    discovery: Arc<DiscoveryCache>,
    verifier: RegionalIdentityVerifier,
    key: SigningKey,
    head: RequestHead,
}

impl Fixture {
    fn new() -> Self {
        Self::regional(registered_client(AuthEnvironment::Qa, HomeRegion::Eu).unwrap())
    }

    fn regional(registration: RegisteredClient) -> Self {
        let environment = registration.environment;
        let region = registration.region;
        let clock = Arc::new(ManualClock::new(NOW));
        let idp = Arc::new(FakeIdp::new(environment, region, clock.clone(), "unused"));
        let key = signing_key();
        idp.publish_raw(public_jwk(&key, KID));
        let discovery = Arc::new(DiscoveryCache::new(idp.clone(), clock));
        let verifier =
            RegionalIdentityVerifier::registered(environment, region, discovery.clone()).unwrap();
        let head = callback().with_header("host", environment.regional_host(region).unwrap());
        Self {
            registration,
            idp,
            discovery,
            verifier,
            key,
            head,
        }
    }

    fn access(&self) -> Value {
        json!({
            "iss": self.registration.issuer, "aud": self.registration.client_id,
            "sub": SUBJECT, "exp": START_TIME + 900,
            "mode": "access", "type": "user", "client_id": self.registration.client_id,
            "properties": {"id": USER, "email": EMAIL, "roles": ["member"]},
        })
    }

    fn id(&self, access: &SecretString) -> Value {
        json!({
            "iss": self.registration.issuer, "aud": self.registration.client_id,
            "sub": SUBJECT, "exp": START_TIME + 300, "iat": START_TIME,
            "auth_time": START_TIME - 360, "amr": ["pwd"], "sid": SID,
            "azp": self.registration.client_id, "nonce": NONCE,
            "at_hash": base64url_encode(&sha256(access.expose().as_bytes())[..16]),
        })
    }

    fn sign(&self, claims: &Value) -> SecretString {
        SecretString::new(sign_compact(&self.key, &header(), claims))
    }

    fn verify(
        &self,
        id: &SecretString,
        access: &SecretString,
    ) -> Result<VerifiedRegionalIdentity, VerificationError> {
        self.verifier
            .verify(&self.head, sha256(NONCE.as_bytes()), id, access, NOW)
    }

    fn invalid(&self, id: &SecretString, access: &SecretString) {
        assert_eq!(
            self.verify(id, access).unwrap_err(),
            VerificationError::InvalidToken
        );
    }

    // Bind even malformed access tokens correctly to isolate their own checks.
    fn invalid_access(&self, access: &SecretString) {
        self.invalid(&self.sign(&self.id(access)), access);
    }
}

#[test]
fn regional_pairs_are_scoped_to_one_host_issuer_and_client() {
    for registration in REGISTERED_MAKTAB_WEB_CLIENTS {
        let f = Fixture::regional(registration);
        let access = f.sign(&f.access());
        let id = f.sign(&f.id(&access));
        for other in REGISTERED_MAKTAB_WEB_CLIENTS {
            if other == registration {
                continue;
            }
            let host = other.environment.regional_host(other.region).unwrap();
            let head = callback().with_header("host", host);
            assert_eq!(
                f.verifier
                    .verify(&head, sha256(NONCE.as_bytes()), &id, &access, NOW)
                    .unwrap_err(),
                VerificationError::WrongHost
            );
        }
        assert_eq!(f.idp.request_count(), 0);
        let identity = f.verify(&id, &access).unwrap();
        assert!(identity.current_at(NOW));
        assert!(!identity.current_at(NOW.minus(1)));
        assert!(!identity.current_at(NOW.plus(300)));
        assert_eq!(identity.registration(), registration);
        assert_eq!(identity.subject().as_str(), SUBJECT);
        assert_eq!(identity.auth_user_id().expose(), USER);
        let debug = format!(
            "{identity:?} {:?} {:?}",
            identity.subject(),
            identity.auth_user_id()
        );
        for value in [
            SUBJECT,
            USER,
            EMAIL,
            SID,
            NONCE,
            registration.client_id,
            access.expose(),
            id.expose(),
        ] {
            assert!(!debug.contains(value));
        }
        assert_eq!(
            f.idp.urls(),
            [
                format!("{}{DISCOVERY_PATH}", registration.issuer),
                format!("{}{JWKS_PATH}", registration.issuer),
            ]
        );

        // Same issuer and key. A sibling client must fail on either side,
        // including when both tokens are internally consistent for that sibling.
        for other in REGISTERED_MAKTAB_WEB_CLIENTS {
            if other == registration || other.environment != registration.environment {
                continue;
            }
            let mut wrong_access = f.access();
            wrong_access["aud"] = json!(other.client_id);
            wrong_access["client_id"] = json!(other.client_id);
            let wrong_access = f.sign(&wrong_access);
            f.invalid_access(&wrong_access);
            for bearer in [&access, &wrong_access] {
                let mut wrong_id = f.id(bearer);
                wrong_id["aud"] = json!(other.client_id);
                wrong_id["azp"] = json!(other.client_id);
                f.invalid(&f.sign(&wrong_id), bearer);
            }
        }
    }
}

#[test]
fn unregistered_or_ambiguous_host_fails_before_discovery() {
    let f = Fixture::new();
    assert!(RegionalIdentityVerifier::registered(
        AuthEnvironment::Qa,
        HomeRegion::Ae,
        f.discovery.clone()
    )
    .is_none());
    let host = f
        .registration
        .environment
        .regional_host(f.registration.region)
        .unwrap();
    let access = f.sign(&f.access());
    let id = f.sign(&f.id(&access));
    for head in [
        callback(),
        callback().with_header("x-forwarded-host", host),
        callback().with_header("host", format!("{host}:443")),
        f.head.clone().with_header("Host", host),
    ] {
        assert_eq!(
            f.verifier
                .verify(&head, sha256(NONCE.as_bytes()), &id, &access, NOW)
                .unwrap_err(),
            VerificationError::WrongHost
        );
    }
    assert_eq!(f.idp.request_count(), 0);
}

#[test]
fn both_profiles_require_their_own_claims_and_single_string_audience() {
    let f = Fixture::new();
    let access = f.sign(&f.access());
    let id = f.id(&access);
    for key in id.as_object().unwrap().keys() {
        let mut bad = id.clone();
        bad.as_object_mut().unwrap().remove(key);
        f.invalid(&f.sign(&bad), &access);
    }
    for key in f.access().as_object().unwrap().keys() {
        let mut bad = f.access();
        bad.as_object_mut().unwrap().remove(key);
        f.invalid_access(&f.sign(&bad));
    }
    let client = f.registration.client_id;
    for (key, value) in [
        ("iss", json!(AuthEnvironment::Stage.issuer_url())),
        ("iss", json!(format!("{}/", f.registration.issuer))),
        ("aud", json!("other")),
        ("aud", json!([client])),
        ("aud", json!([client, "other"])),
        ("exp", json!(START_TIME)),
        ("exp", json!(START_TIME - 1)),
        ("nbf", json!(START_TIME + 1)),
        ("iat", json!(START_TIME + 1)),
        ("nbf", Value::Null),
        ("iat", Value::Null),
        ("events", json!({})),
        ("sub_id", Value::Null),
    ] {
        let mut bad = id.clone();
        bad[key] = value.clone();
        f.invalid(&f.sign(&bad), &access);
        let mut bad = f.access();
        bad[key] = value;
        f.invalid_access(&f.sign(&bad));
    }
}

#[test]
fn only_a_fresh_password_id_token_bound_to_this_nonce_and_exact_bearer_matches() {
    let f = Fixture::new();
    let access = f.sign(&f.access());
    let mut id = f.id(&access);
    id["iat"] = json!(START_TIME - 300);
    let signed = f.sign(&id);
    assert!(f.verify(&signed, &access).is_ok());
    let mut other = f.access();
    other["exp"] = json!(START_TIME + 901);
    let other = f.sign(&other);
    assert!(f.verify(&f.sign(&f.id(&other)), &other).is_ok());
    f.invalid(&signed, &other);
    f.invalid(&access, &signed);
    f.invalid_access(&signed);
    for (key, value) in [
        ("azp", json!("another")),
        ("nonce", json!("another")),
        ("at_hash", json!("")),
        (
            "at_hash",
            json!(format!("{}=", id["at_hash"].as_str().unwrap())),
        ),
        ("iat", json!(START_TIME - 301)),
        ("auth_time", json!(START_TIME + 1)),
        ("auth_time", json!(0)),
        ("sid", json!(" ")),
        ("sid", json!("x".repeat(256))),
        ("amr", json!([])),
        ("amr", json!(["otp"])),
        ("amr", json!("pwd")),
        ("email", json!(EMAIL)),
        ("mode", json!("access")),
        ("type", json!("user")),
        ("properties", json!({"id": USER})),
        ("client_id", json!(f.registration.client_id)),
    ] {
        let mut bad = id.clone();
        bad[key] = value;
        f.invalid(&f.sign(&bad), &access);
    }
    id["nonce"] = json!("");
    assert_eq!(
        f.verifier
            .verify(&f.head, sha256(b""), &f.sign(&id), &access, NOW)
            .unwrap_err(),
        VerificationError::InvalidToken
    );
}

#[test]
fn user_access_claims_bind_the_subject_and_a_separate_opaque_account_id() {
    let f = Fixture::new();
    for (key, value) in [
        ("client_id", json!("other")),
        ("mode", json!("refresh")),
        ("type", json!("service")),
        ("sub", json!(SUBJECT.to_lowercase())),
        ("properties", json!({})),
        ("properties", json!([USER])),
        ("properties", json!({"email": EMAIL})),
        ("properties", json!({"id": 1})),
        ("properties", json!({"id": SUBJECT})),
        ("azp", json!(f.registration.client_id)),
        ("nonce", json!(NONCE)),
        ("at_hash", Value::Null),
    ] {
        let mut bad = f.access();
        bad[key] = value;
        f.invalid_access(&f.sign(&bad));
    }
    for value in ["", " ", "a b", "bad\n", EMAIL, &"x".repeat(256)] {
        let mut bad = f.access();
        bad["properties"]["id"] = json!(value);
        f.invalid_access(&f.sign(&bad));
        let mut access = f.access();
        access["sub"] = json!(value);
        let access = f.sign(&access);
        let mut id = f.id(&access);
        id["sub"] = json!(value);
        f.invalid(&f.sign(&id), &access);
    }
}

#[test]
fn both_protected_headers_must_be_exact_before_discovery() {
    let f = Fixture::new();
    let access = f.sign(&f.access());
    let id = f.id(&access);
    let mut headers = vec![
        json!({"alg":"ES256","kid":KID}),
        json!({"alg":"ES256","typ":"JWT"}),
        json!({"alg":"ES384","typ":"JWT","kid":KID}),
        json!({"alg":"ES256","typ":"JWT","kid":KID,"jku":null}),
    ];
    for typ in [
        json!("jwt"),
        json!("application/JWT"),
        json!("at+jwt"),
        json!("secevent+jwt"),
        Value::Null,
    ] {
        headers.push(json!({"alg":"ES256","kid":KID,"typ":typ}));
    }
    for header in headers {
        let sign = |claims: &Value| SecretString::new(sign_compact(&f.key, &header, claims));
        f.invalid(&sign(&id), &access);
        f.invalid_access(&sign(&f.access()));
    }
    let duplicate = format!(r#"{{"typ":"jwt","typ":"JWT","kid":"{KID}","alg":"ES256"}}"#);
    let sign = |claims: Value| {
        SecretString::new(sign_raw_compact(&f.key, &duplicate, &claims.to_string()))
    };
    f.invalid(&sign(id), &access);
    f.invalid_access(&sign(f.access()));
    assert_eq!(f.idp.request_count(), 0);
}

#[test]
fn duplicate_signed_claims_never_override_each_other() {
    let f = Fixture::new();
    let access = f.sign(&f.access());
    let sign = |claims: Value, field: &str, duplicate: &str| {
        let payload = claims.to_string();
        let raw = payload.replace(field, duplicate);
        assert_ne!(payload, raw);
        SecretString::new(sign_raw_compact(&f.key, &header().to_string(), &raw))
    };
    f.invalid(
        &sign(f.id(&access), r#""nonce":"#, r#""nonce":"wrong","nonce":"#),
        &access,
    );
    f.invalid_access(&sign(f.access(), r#""id":"#, r#""id":"other","id":"#));
    f.invalid_access(&sign(f.access(), r#""aud":"#, r#""aud":"other","aud":"#));
}

#[test]
fn each_signature_must_verify_with_its_own_pinned_key() {
    let f = Fixture::new();
    let second = signing_key();
    let kid = "rotated";
    f.idp.publish_raw(public_jwk(&second, kid));
    let access = f.sign(&f.access());
    let id = f.id(&access);
    let wrong = signing_key();
    f.invalid(
        &SecretString::new(sign_compact(&wrong, &header(), &id)),
        &access,
    );
    f.invalid_access(&SecretString::new(sign_compact(
        &wrong,
        &header(),
        &f.access(),
    )));
    let rotated = json!({"alg":"ES256", "typ":"JWT", "kid":kid});
    let access = SecretString::new(sign_compact(&second, &rotated, &f.access()));
    let id = f.sign(&f.id(&access));
    assert!(f.verify(&id, &access).is_ok());
    let environment = f.registration.environment;
    f.discovery
        .deny_kid(environment, &Issuer::registered(environment), kid);
    assert_eq!(
        f.verify(&id, &access).unwrap_err(),
        VerificationError::KeyLookup(KeyLookupError::Denied)
    );

    let f = Fixture::new();
    f.idp
        .patch_discovery("jwks_uri", json!("https://other.invalid/keys"));
    let access = f.sign(&f.access());
    assert_eq!(
        f.verify(&f.sign(&f.id(&access)), &access).unwrap_err(),
        VerificationError::KeyLookup(KeyLookupError::Unavailable)
    );
    assert_eq!(f.idp.jwks_fetches(), 0);
}

#[test]
fn independent_account_event_matches_the_auth_user_id_only() {
    for region in [HomeRegion::MeKsa, HomeRegion::Eu, HomeRegion::Us] {
        let environment = AuthEnvironment::Qa;
        let f = Fixture::regional(registered_client(environment, region).unwrap());
        let access = f.sign(&f.access());
        let id = f.sign(&f.id(&access));
        let identity = f.verify(&id, &access).unwrap();
        let events =
            AccountEventVerifier::registered(environment, region, f.discovery.clone()).unwrap();
        let claims = json!({
            "iss": f.registration.issuer, "aud": f.registration.client_id,
            "iat": START_TIME, "toe": START_TIME, "seq": 1, "jti": "8919830e-e8fc-4db2-a292-0eab493f1339",
            "sub_id": {"format": "iss_sub", "iss": f.registration.issuer, "sub": USER},
            "events": {"https://schemas.openid.net/secevent/risc/event-type/account-disabled": {"reason": "deleted"}},
        });
        let header = json!({"alg":"ES256", "kid": KID, "typ": "secevent+jwt"});
        let set = SecretString::new(sign_compact(&f.key, &header, &claims));
        let event = events.verify(&set, NOW).unwrap();
        assert_eq!(event.registration, identity.registration());
        assert_ne!(
            identity.subject().as_str(),
            identity.auth_user_id().expose()
        );
        assert_eq!(
            event.event,
            AccountEvent::Disabled {
                auth_user_id: SecretString::new(identity.auth_user_id().expose()),
                reason: DisableReason::Deleted
            }
        );
        assert!(events.verify(&access, NOW).is_err());
        assert!(events.verify(&id, NOW).is_err());
        f.invalid(&set, &access);
        f.invalid_access(&set);
    }
}

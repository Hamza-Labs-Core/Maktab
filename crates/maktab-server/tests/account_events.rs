//! Synthetic Hamza Auth SETs matching account-events/set.ts at 410eff9c.
//! The fake issuer serves discovery and JWKS entirely in process.
#![cfg(not(target_arch = "wasm32"))]

mod support;

use maktab_crypto::jose::{parse_compact, MAX_COMPACT_JWS_BYTES};
use maktab_crypto::p256::ecdsa::SigningKey;
use maktab_crypto::SecretString;
use maktab_protocol::auth::{
    AuthEnvironment, OrgIdentityMode, UnixTime, MAX_CLOCK_SKEW_SECS, REGISTERED_MAKTAB_WEB_CLIENTS,
};
use maktab_protocol::HomeRegion;
use maktab_server::auth::account_events::{
    AccountEvent, AccountEventVerifier, DisableReason, VerificationError, VerifiedAccountEvent,
    MAX_SET_AGE_SECS,
};
use maktab_server::auth::discovery::{KeyLookupError, DISCOVERY_PATH, JWKS_PATH};
use maktab_server::auth::oidc::TokenBinding;
use serde_json::{json, Value};
use support::{public_jwk, sign_compact, sign_raw_compact, signing_key, Harness, START_TIME};

const KID: &str = "synthetic-event-key";
const JTI: &str = "8919830e-e8fc-4db2-a292-0eab493f1339";
const USER: &str = "usr_synthetic";
const DISABLED: &str = "https://schemas.openid.net/secevent/risc/event-type/account-disabled";
const ENABLED: &str = "https://schemas.openid.net/secevent/risc/event-type/account-enabled";
const PURGED: &str = "https://schemas.openid.net/secevent/risc/event-type/account-purged";
const EXPORT: &str = "https://alummahnow.dev/events/account-export-requested";
const VERIFICATION: &str = "https://schemas.openid.net/secevent/ssf/event-type/verification";

fn header() -> Value {
    json!({"alg": "ES256", "kid": KID, "typ": "secevent+jwt"})
}

struct Fixture {
    h: Harness,
    key: SigningKey,
    verifier: AccountEventVerifier,
}

impl Fixture {
    fn new() -> Self {
        Self::regional(AuthEnvironment::Qa, HomeRegion::Eu)
    }

    fn regional(environment: AuthEnvironment, region: HomeRegion) -> Self {
        let h = Harness::with(environment, region, OrgIdentityMode::DefaultHamzaSso);
        let key = signing_key();
        h.idp.publish_raw(public_jwk(&key, KID));
        let verifier =
            AccountEventVerifier::registered(environment, region, h.discovery.clone()).unwrap();
        Self { h, key, verifier }
    }

    fn claims(&self) -> Value {
        json!({
            "iss": self.h.idp.issuer(), "aud": self.h.rp.config().client_id.as_str(),
            "iat": START_TIME, "toe": START_TIME - 86400, "jti": JTI, "seq": 17,
            "sub_id": {"format": "iss_sub", "iss": self.h.idp.issuer(), "sub": USER},
            "events": {(DISABLED): {"reason": "deleted"}},
        })
    }

    fn verify(&self, claims: &Value) -> Result<VerifiedAccountEvent, VerificationError> {
        let token = SecretString::new(sign_compact(&self.key, &header(), claims));
        self.verifier.verify(&token, self.h.now())
    }

    fn invalid(&self, claims: &Value) {
        assert_eq!(
            self.verify(claims).unwrap_err(),
            VerificationError::InvalidToken
        );
    }
}

#[test]
fn only_the_registered_issuer_and_single_regional_client_match() {
    for registration in REGISTERED_MAKTAB_WEB_CLIENTS {
        let f = Fixture::regional(registration.environment, registration.region);
        let mut claims = f.claims();
        let verified = f.verify(&claims).unwrap();
        assert_eq!(verified.registration, registration);
        assert_eq!(verified.jti.expose(), JTI);
        assert_eq!(verified.seq, 17);
        assert_eq!(verified.issued_at, f.h.now());
        assert_eq!(verified.occurred_at, UnixTime(START_TIME - 86400));
        assert_eq!(
            verified.event,
            AccountEvent::Disabled {
                auth_user_id: SecretString::new(USER),
                reason: DisableReason::Deleted,
            }
        );
        assert_ne!(f.h.subject, USER);
        let debug = format!("{verified:?} {:?}", verified.event);
        for value in [JTI, USER, registration.client_id] {
            assert!(!debug.contains(value));
        }
        assert_eq!(
            f.h.idp.urls(),
            [
                format!("{}{DISCOVERY_PATH}", registration.issuer),
                format!("{}{JWKS_PATH}", registration.issuer),
            ]
        );
        for other in REGISTERED_MAKTAB_WEB_CLIENTS {
            if other != registration {
                claims["aud"] = json!(other.client_id);
                f.invalid(&claims);
            }
        }
        claims["aud"] = json!([registration.client_id]);
        f.invalid(&claims);
        claims["aud"] = json!([registration.client_id, "other"]);
        f.invalid(&claims);
        claims["aud"] = json!(registration.client_id);
        claims["iss"] = json!(format!("{}/", registration.issuer));
        f.invalid(&claims);
        claims["sub_id"]["iss"] = claims["iss"].clone();
        f.invalid(&claims);
        assert!(AccountEventVerifier::registered(
            registration.environment,
            HomeRegion::Ae,
            f.h.discovery.clone()
        )
        .is_none());
    }
}

#[test]
fn event_bodies_and_subjects_are_typed() {
    let f = Fixture::new();
    let mut claims = f.claims();
    let user = || SecretString::new(USER);
    for (events, expected) in [
        (
            json!({(DISABLED): {"reason": "age"}}),
            AccountEvent::Disabled {
                auth_user_id: user(),
                reason: DisableReason::Age,
            },
        ),
        (
            json!({(ENABLED): {}}),
            AccountEvent::Enabled {
                auth_user_id: user(),
            },
        ),
        (
            json!({(PURGED): {}}),
            AccountEvent::Purged {
                auth_user_id: user(),
            },
        ),
        (
            json!({(EXPORT): {"export_id": "export-synthetic"}}),
            AccountEvent::ExportRequested {
                auth_user_id: user(),
                export_id: SecretString::new("export-synthetic"),
            },
        ),
    ] {
        claims["events"] = events;
        assert_eq!(f.verify(&claims).unwrap().event, expected);
    }
    claims["events"] = json!({(VERIFICATION): {}});
    f.invalid(&claims);
    claims["sub_id"] = json!({"format": "opaque", "id": "other"});
    f.invalid(&claims);
    claims["sub_id"]["id"] = claims["aud"].clone();
    assert_eq!(f.verify(&claims).unwrap().event, AccountEvent::Verification);
    claims["events"] = json!({(ENABLED): {}});
    f.invalid(&claims);
}

#[test]
fn issuance_time_bounds_apply_to_attempts_and_not_original_event_age() {
    let f = Fixture::new();
    let mut claims = f.claims();
    for iat in [
        START_TIME - MAX_SET_AGE_SECS,
        START_TIME + MAX_CLOCK_SKEW_SECS,
    ] {
        claims["iat"] = json!(iat);
        assert!(f.verify(&claims).is_ok());
    }
    for iat in [
        START_TIME - MAX_SET_AGE_SECS - 1,
        START_TIME + MAX_CLOCK_SKEW_SECS + 1,
    ] {
        claims["iat"] = json!(iat);
        f.invalid(&claims);
    }
}

#[test]
fn reject_missing_mixed_or_malformed_claims() {
    let f = Fixture::new();
    let original = f.claims();
    let mut mixed = original.clone();
    mixed["sub"] = json!(f.h.subject);
    mixed["exp"] = json!(START_TIME + 300);
    mixed["mode"] = json!("access");
    mixed["type"] = json!("user");
    mixed["properties"] = json!({"id": USER});
    f.invalid(&mixed);
    for key in original.as_object().unwrap().keys() {
        let mut claims = original.clone();
        claims.as_object_mut().unwrap().remove(key);
        f.invalid(&claims);
    }
    for key in [
        "sub",
        "exp",
        "mode",
        "type",
        "properties",
        "client_id",
        "nonce",
        "azp",
        "email",
    ] {
        let mut claims = original.clone();
        claims[key] = Value::Null;
        f.invalid(&claims);
    }
    for (key, values) in [
        ("iat", vec![json!(0), json!("1"), json!(1.5)]),
        (
            "toe",
            vec![json!(0), json!(-1), json!(START_TIME + 1), json!(1.5)],
        ),
        (
            "jti",
            vec![
                json!(""),
                json!(" "),
                json!("not-a-uuid"),
                json!(0),
                json!("00000000-0000-0000-0000-000000000000"),
            ],
        ),
        (
            "seq",
            vec![
                json!(0),
                json!(-1),
                json!(1.5),
                json!("1"),
                json!(1_u64 << 53),
            ],
        ),
        (
            "events",
            vec![
                json!({}),
                json!({"unknown": {}}),
                json!({(DISABLED): {"reason":"age"}, (PURGED): {}}),
                json!({(DISABLED): {}}),
                json!({(DISABLED): {"reason": "other"}}),
                json!({(DISABLED): ["deleted"]}),
                json!({(ENABLED): []}),
                json!({(PURGED): {"reason": "age"}}),
                json!({(EXPORT): {}}),
                json!({(EXPORT): {"export_id": ""}}),
                json!({(EXPORT): {"export_id": "x", "other": 1}}),
            ],
        ),
        (
            "sub_id",
            vec![
                json!({"format": "iss_sub", "iss": "https://other.example", "sub": USER}),
                json!({"format": "other", "iss": f.h.idp.issuer(), "sub": USER}),
                json!({"format": "iss_sub", "iss": f.h.idp.issuer(), "sub": USER, "id": "other"}),
                json!(["iss_sub", f.h.idp.issuer(), USER]),
            ],
        ),
    ] {
        for value in values {
            let mut claims = original.clone();
            claims[key] = value;
            f.invalid(&claims);
        }
    }
    for value in ["", " ", "a\nb", "user@example.invalid", &"x".repeat(256)] {
        let mut claims = original.clone();
        claims["sub_id"]["sub"] = json!(value);
        f.invalid(&claims);
    }
}

#[test]
fn duplicate_json_members_are_rejected_even_with_a_valid_signature() {
    let f = Fixture::new();
    let payload = f.claims().to_string();
    for (field, duplicate) in [
        (r#""seq":17"#, r#""seq":17,"seq":17"#),
        (
            r#""sub":"usr_synthetic""#,
            r#""sub":"other","sub":"usr_synthetic""#,
        ),
        (
            r#""reason":"deleted""#,
            r#""reason":"age","reason":"deleted""#,
        ),
        (
            r#""events":{"#,
            r#""events":{"https://schemas.openid.net/secevent/risc/event-type/account-disabled":{"reason":"age"},"#,
        ),
    ] {
        let raw = payload.replace(field, duplicate);
        assert_ne!(raw, payload);
        let token = SecretString::new(sign_raw_compact(&f.key, &header().to_string(), &raw));
        assert_eq!(
            f.verifier.verify(&token, f.h.now()).unwrap_err(),
            VerificationError::InvalidToken
        );
    }
}

#[test]
fn same_key_does_not_make_id_tokens_and_sets_interchangeable() {
    let f = Fixture::new();
    let config = f.h.rp.config();
    let id_claims = json!({
        "iss": f.h.idp.issuer(), "aud": config.client_id.as_str(), "sub": f.h.subject,
        "iat": START_TIME, "exp": START_TIME + 300, "auth_time": START_TIME,
        "sid": "synthetic-session", "amr": ["pwd"],
    });
    let id_verify = |token: &SecretString| {
        f.h.rp.verifier().verify_for_client(
            token,
            &config.issuer,
            &config.client_id,
            None,
            f.h.now(),
            TokenBinding::default(),
        )
    };
    for id_header in [
        json!({"alg": "ES256", "kid": KID}),
        json!({"alg": "ES256", "kid": KID, "typ": "JWT"}),
    ] {
        let id = SecretString::new(sign_compact(&f.key, &id_header, &id_claims));
        assert!(id_verify(&id).is_ok());
        assert!(f.verifier.verify(&id, f.h.now()).is_err());
        let wrong_type = SecretString::new(sign_compact(&f.key, &id_header, &f.claims()));
        assert!(f.verifier.verify(&wrong_type, f.h.now()).is_err());
    }
    let event = sign_compact(&f.key, &header(), &f.claims());
    assert!(parse_compact(&event).is_err());
    let wrong_type = SecretString::new(sign_compact(&f.key, &header(), &id_claims));
    assert!(id_verify(&wrong_type).is_err());
    assert!(f.verifier.verify(&wrong_type, f.h.now()).is_err());
}

#[test]
fn invalid_compact_or_protected_header_never_triggers_discovery() {
    let f = Fixture::new();
    let claims = f.claims();
    let reject = |token: String| {
        assert_eq!(
            f.verifier
                .verify(&SecretString::new(token), f.h.now())
                .unwrap_err(),
            VerificationError::InvalidToken
        );
    };
    let token = sign_compact(&f.key, &header(), &claims);
    reject(format!("{token}.extra"));
    reject(format!("{token}="));
    reject(format!(" {token}"));
    reject("a".repeat(MAX_COMPACT_JWS_BYTES + 1));
    reject(sign_raw_compact(
        &f.key,
        r#"{"alg":"ES256","kid":"synthetic-event-key","typ":"JWT","typ":"secevent+jwt"}"#,
        &claims.to_string(),
    ));
    for (name, value) in [
        ("alg", json!("ES384")),
        ("typ", json!("SECEVENT+JWT")),
        ("typ", json!(null)),
        ("kid", json!(" ")),
        ("kid", json!("a".repeat(257))),
        ("jku", json!("https://other.example/keys")),
        ("jwk", json!({})),
        ("crit", json!([])),
        ("b64", json!(true)),
        ("x5u", Value::Null),
    ] {
        let mut h = header();
        h[name] = value;
        reject(sign_compact(&f.key, &h, &claims));
    }
    assert_eq!(f.h.idp.request_count(), 0);
}

#[test]
fn signatures_require_a_trusted_unambiguous_key() {
    let f = Fixture::new();
    let token = SecretString::new(sign_compact(&signing_key(), &header(), &f.claims()));
    assert_eq!(
        f.verifier.verify(&token, f.h.now()).unwrap_err(),
        VerificationError::InvalidToken
    );
    f.h.discovery.deny_kid(f.h.environment, &f.h.issuer(), KID);
    assert_eq!(
        f.verify(&f.claims()).unwrap_err(),
        VerificationError::KeyLookup(KeyLookupError::Denied)
    );

    let f = Fixture::new();
    f.h.idp.publish_raw(public_jwk(&signing_key(), KID));
    assert_eq!(
        f.verify(&f.claims()).unwrap_err(),
        VerificationError::KeyLookup(KeyLookupError::Ambiguous)
    );

    let f = Fixture::new();
    f.h.idp
        .patch_discovery("jwks_uri", json!("https://other.example/keys"));
    assert_eq!(
        f.verify(&f.claims()).unwrap_err(),
        VerificationError::KeyLookup(KeyLookupError::Unavailable)
    );
    assert_eq!(f.h.idp.jwks_fetches(), 0);
}

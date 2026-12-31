//! Signing in with the provider of an organization: what is asked of its metadata and tokens.

#![cfg(not(target_arch = "wasm32"))]

mod support;

use maktab_crypto::p256::ecdsa::SigningKey;
use maktab_crypto::sha256;
use maktab_server::auth::provider::{discover, Person, Provider, Refusal};
use maktab_server::http::{BackChannel, OutboundRequest, OutboundResponse, TransportError};
use serde_json::{json, Value};
use support::{public_jwk, sign_compact, signing_key};

const ISSUER: &str = "https://login.example.org/tenant";
const KEYS: &str = "https://keys.example.net/jwks";
const NONCE: &str = "the-nonce-of-this-sign-in";
const NOW: u64 = 1_900_000_010;

/// One document at one address; nothing else answers.
struct Site(&'static str, u16, Value);
impl BackChannel for Site {
    fn send(&self, request: &OutboundRequest) -> Result<OutboundResponse, TransportError> {
        assert_eq!(request.url, self.0);
        Ok(OutboundResponse {
            status: self.1,
            headers: vec![("content-type".to_owned(), "application/json".to_owned())],
            body: self.2.to_string().into_bytes(),
        })
    }
}

fn keys(all: Vec<Value>) -> Site {
    Site(KEYS, 200, json!({ "keys": all }))
}

fn provider(domains: &[&str]) -> Provider {
    Provider {
        issuer: ISSUER.to_owned(),
        client_id: "maktab-web".to_owned(),
        domains: domains.iter().map(|domain| (*domain).to_owned()).collect(),
    }
}

fn verify(who: &Provider, site: &Site, token: &str) -> Result<Person, Refusal> {
    who.verify(site, KEYS, token, &sha256(NONCE.as_bytes()), NOW)
}

fn claims() -> Value {
    json!({
        "iss": ISSUER,
        "aud": "maktab-web",
        "sub": "person-1",
        "nonce": NONCE,
        "iat": NOW - 5,
        "exp": NOW + 300,
        "email": "alice@example.org",
        "email_verified": true,
    })
}

fn token(key: &SigningKey, changes: &[(&str, Value)]) -> String {
    let mut claims = claims();
    for (name, value) in changes {
        claims[*name] = value.clone();
    }
    sign_compact(key, &json!({ "alg": "ES256", "kid": "one" }), &claims)
}

#[test]
fn a_token_signed_with_rs256_is_read() {
    let made: Value =
        serde_json::from_str(include_str!("fixtures/organization_rs256.json")).expect("fixture");
    let token = made["token"].as_str().unwrap();
    let site = Site(KEYS, 200, made.clone());
    // Domains are the same however they are written.
    let person = verify(&provider(&["EXAMPLE.ORG"]), &site, token).expect("signed in");
    assert_eq!(
        person,
        Person {
            subject: "000101".to_owned(),
            sid: Some("s-1".to_owned()),
            mfa: true,
            auth_time: 1_899_999_990,
        }
    );

    // One changed letter in the claims, a cut signature, and another key of the same name.
    let (message, signature) = token.rsplit_once('.').unwrap();
    let (head, body) = message.split_once('.').unwrap();
    let other = body.replacen('J', "K", 1);
    for wrong in [
        format!("{head}.{other}.{signature}"),
        format!("{message}.{}", &signature[..signature.len() - 4]),
        format!("{message}."),
    ] {
        assert_eq!(verify(&provider(&[]), &site, &wrong), Err(Refusal::Denied));
    }
    let mut key = made["keys"][0].clone();
    key["n"] = json!(key["n"].as_str().unwrap().replacen('A', "B", 1));
    assert_eq!(
        verify(&provider(&[]), &keys(vec![key]), token),
        Err(Refusal::Denied)
    );
}

#[test]
fn every_claim_has_to_be_right() {
    let key = signing_key();
    let site = keys(vec![public_jwk(&key, "one")]);
    let anybody = provider(&[]);
    let person = verify(&anybody, &site, &token(&key, &[])).expect("signed in");
    assert_eq!(person.subject, "person-1");
    assert_eq!((person.mfa, person.auth_time), (false, NOW - 5));

    let refused: [&[(&str, Value)]; 19] = [
        &[("iss", json!("https://login.example.org"))],
        &[("iss", json!("https://login.example.org/tenant/"))],
        &[("iss", Value::Null)],
        &[("aud", json!("another-client"))],
        &[("aud", json!([]))],
        &[("aud", json!(["maktab-web", "another-client"]))],
        &[
            ("aud", json!(["maktab-web", "another-client"])),
            ("azp", json!("another-client")),
        ],
        &[("azp", json!("another-client"))],
        &[("nonce", json!("of another sign-in"))],
        &[("nonce", Value::Null)],
        &[("sub", json!(""))],
        &[("sub", Value::Null)],
        &[("sub", json!(7))],
        &[("sub", json!("a\nb"))],
        &[("sub", json!("x".repeat(256)))],
        &[("exp", json!(NOW - 31))],
        &[("iat", json!(NOW + 31))],
        &[("iat", json!(NOW - 700))],
        &[("nbf", json!(NOW + 31))],
    ];
    for changes in refused {
        let refused = verify(&anybody, &site, &token(&key, changes));
        assert_eq!(refused, Err(Refusal::Denied), "{changes:?}");
    }
    // Clocks are never quite the same, and a token may be for others as well.
    let accepted: [&[(&str, Value)]; 3] = [
        &[("exp", json!(NOW - 5)), ("iat", json!(NOW - 300))],
        &[("iat", json!(NOW + 5))],
        &[
            ("aud", json!(["maktab-web", "another-client"])),
            ("azp", json!("maktab-web")),
        ],
    ];
    for changes in accepted {
        verify(&anybody, &site, &token(&key, changes)).expect("signed in");
    }
}

#[test]
fn only_checked_addresses_of_the_organization_belong_to_it() {
    let key = signing_key();
    let site = keys(vec![public_jwk(&key, "one")]);
    let theirs = provider(&["other.example", "Example.org"]);
    verify(&theirs, &site, &token(&key, &[])).expect("signed in");
    for (name, value) in [
        ("email", json!("alice@example.org.evil.example")),
        ("email", json!("alice@sub.example.org")),
        ("email", json!("alice@evil.example@example.org")),
        ("email", json!("@example.org")),
        ("email", json!("example.org")),
        ("email", Value::Null),
        ("email_verified", json!(false)),
        ("email_verified", json!("true")),
        ("email_verified", Value::Null),
    ] {
        let refused = verify(&theirs, &site, &token(&key, &[(name, value.clone())]));
        assert_eq!(refused, Err(Refusal::Denied), "{name} {value}");
    }
}

#[test]
fn only_a_key_the_provider_publishes_for_this_counts() {
    let (key, stranger) = (signing_key(), signing_key());
    let anybody = provider(&[]);
    let good = token(&key, &[]);
    let own = public_jwk(&key, "one");
    // The key is found among others, also when none of them has a name.
    let site = keys(vec![public_jwk(&stranger, "two"), own.clone()]);
    verify(&anybody, &site, &good).expect("signed in");
    let mut unnamed = own.clone();
    unnamed["kid"] = Value::Null;
    let plain = sign_compact(&key, &json!({ "alg": "ES256" }), &claims());
    verify(&anybody, &keys(vec![unnamed]), &plain).expect("signed in");

    let changed = |name: &str, value: Value| {
        let mut key = own.clone();
        key[name] = value;
        keys(vec![key])
    };
    for site in [
        keys(vec![]),
        keys(vec![public_jwk(&stranger, "one")]),
        changed("kid", json!("two")),
        changed("use", json!("enc")),
        changed("alg", json!("RS256")),
        changed("kty", json!("RSA")),
    ] {
        assert_eq!(
            verify(&anybody, &site, &good),
            Err(Refusal::Denied),
            "{}",
            site.2
        );
    }

    let site = keys(vec![own.clone()]);
    for head in [
        json!({ "alg": "none", "kid": "one" }),
        json!({ "alg": "HS256", "kid": "one" }),
        json!({ "alg": "RS256", "kid": "one" }),
        json!({ "kid": "one" }),
        json!({ "alg": "ES256", "kid": "one", "crit": ["exp"] }),
        json!({ "alg": "ES256", "kid": "one", "b64": false }),
    ] {
        let wrong = sign_compact(&key, &head, &claims());
        assert_eq!(
            verify(&anybody, &site, &wrong),
            Err(Refusal::Denied),
            "{head}"
        );
    }
    for wrong in ["", "a.b", "a.b.c", "..", &"a".repeat(50_000)] {
        assert_eq!(verify(&anybody, &site, wrong), Err(Refusal::Denied));
    }

    // Without the keys nobody can say whether it is right.
    for site in [
        Site(KEYS, 500, json!({ "keys": [own] })),
        Site(KEYS, 200, json!({})),
    ] {
        assert_eq!(verify(&anybody, &site, &good), Err(Refusal::Unavailable));
    }
}

#[test]
fn metadata_has_to_be_about_the_configured_issuer() {
    const PLACE: &str = "https://login.example.org/tenant/.well-known/openid-configuration";
    let good = json!({
        "issuer": ISSUER,
        "authorization_endpoint": "https://login.example.org/authorize",
        "token_endpoint": "https://token.example.net/token?v=2",
        "jwks_uri": KEYS,
    });
    let found = discover(&Site(PLACE, 200, good.clone()), ISSUER).expect("found");
    assert_eq!(found.authorization, "https://login.example.org/authorize");
    assert_eq!(found.token, "https://token.example.net/token?v=2");
    assert_eq!((found.keys.as_str(), found.names_itself), (KEYS, false));

    let changed = |name: &str, value: Value| {
        let mut info = good.clone();
        info[name] = value;
        discover(&Site(PLACE, 200, info), ISSUER)
    };
    let promise = "authorization_response_iss_parameter_supported";
    assert!(changed(promise, json!(true)).unwrap().names_itself);
    for (name, value) in [
        ("issuer", json!("https://login.example.org")),
        ("issuer", Value::Null),
        (
            "authorization_endpoint",
            json!("http://login.example.org/a"),
        ),
        ("token_endpoint", json!("https://user@login.example.org/t")),
        ("token_endpoint", json!("https://")),
        ("jwks_uri", json!("https://keys.example.net/ jwks")),
        ("jwks_uri", Value::Null),
    ] {
        assert_eq!(
            changed(name, value.clone()),
            Err(Refusal::Unavailable),
            "{name} {value}"
        );
    }
    assert!(discover(&Site(PLACE, 404, good), ISSUER).is_err());
}

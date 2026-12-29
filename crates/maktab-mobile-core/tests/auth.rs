//! A sign-in accepts one answer, from the right place, once.

use maktab_crypto::dpop::{random_jti, verify_proof, ProofCheck};
use maktab_crypto::p256::ecdsa::signature::Signer;
use maktab_crypto::p256::ecdsa::{Signature, SigningKey};
use maktab_crypto::{pkce_s256_challenge, OsRandom};
use maktab_mobile::auth::{finish_proof, proof_input, SignInAttempt};
use maktab_mobile::MobileError;
use serde_json::{json, Value};
use std::sync::Arc;

const NOW: u64 = 1_800_000_000;
const ISSUER: &str = "https://auth.hamzalabs.dev";

fn attempt(region: &str) -> Arc<SignInAttempt> {
    SignInAttempt::new(region.into(), "hamza-labs".into()).unwrap()
}

fn sent(attempt: &SignInAttempt) -> Value {
    serde_json::from_slice(&attempt.start_request().body).unwrap()
}

fn answer(url: &str, expires: u64) -> Vec<u8> {
    let answer = json!({
        "tx": "0b0f3a52-64f3-4a43-9f3f-5a4a7f1f0001",
        "authorization_url": url,
        "expires_at": expires,
        "iss_required": true,
    });
    answer.to_string().into_bytes()
}

fn started(region: &str) -> (Arc<SignInAttempt>, String) {
    let attempt = attempt(region);
    let state = sent(&attempt)["state"].as_str().unwrap().to_owned();
    let url = format!("{ISSUER}/authorize?x=1");
    assert_eq!(attempt.accept_start(answer(&url, NOW + 300), NOW), Ok(url));
    (attempt, state)
}

fn callback(attempt: &SignInAttempt, state: &str) -> String {
    let issuer = "https%3A%2F%2Fauth.hamzalabs.dev";
    format!(
        "{}?code=abc&state={state}&iss={issuer}",
        attempt.redirect_uri()
    )
}

#[test]
fn saudi_accounts_come_back_to_their_own_region() {
    let home = attempt("me-ksa");
    assert_eq!(
        home.redirect_uri(),
        "https://me.maktab.hamzalabs.dev/app/auth/callback"
    );
    assert!(home
        .start_request()
        .url
        .starts_with("https://me.maktab.hamzalabs.dev/"));
    let other = attempt("eu");
    assert_eq!(
        other.redirect_uri(),
        "https://maktab.hamzalabs.dev/app/auth/callback"
    );
    assert!(other
        .start_request()
        .url
        .starts_with("https://eu.maktab.hamzalabs.dev/"));
    // No host is registered there, and there is no second choice.
    assert!(SignInAttempt::new("ae".into(), "hamza-labs".into()).is_err());
    for name in ["", "Hamza Labs", "a/b", &"a".repeat(65)] {
        assert!(SignInAttempt::new("eu".into(), name.into()).is_err());
    }
}

#[test]
fn the_exchange_carries_the_verifier_of_the_challenge() {
    let (attempt, state) = started("me-ksa");
    let challenge = sent(&attempt)["code_challenge"].clone();
    let request = attempt
        .accept_callback(callback(&attempt, &state), NOW + 60)
        .unwrap();
    assert!(request.proof);
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["code"], "abc");
    assert_eq!(
        challenge,
        pkce_s256_challenge(body["code_verifier"].as_str().unwrap())
    );
    // The same callback again.
    let again = attempt.accept_callback(callback(&attempt, &state), NOW + 60);
    assert!(again.is_err());
}

#[test]
fn a_wrong_callback_ends_the_attempt() {
    let replace =
        |from: &'static str, to: &'static str| move |good: String| good.replacen(from, to, 1);
    let changes: [Box<dyn Fn(String) -> String>; 5] = [
        Box::new(replace("state=", "state=x")),
        Box::new(replace("code=abc", "code=abc&code=def")),
        Box::new(replace("auth.hamzalabs", "auth.example")),
        Box::new(replace("code=abc", "")),
        Box::new(replace("code=abc", "error=access_denied")),
    ];
    for change in changes {
        let (attempt, state) = started("eu");
        let good = callback(&attempt, &state);
        assert!(attempt.accept_callback(change(good.clone()), NOW).is_err());
        assert!(attempt.accept_callback(good, NOW).is_err());
    }
    // Links of others do not even reach the attempt.
    let (attempt, state) = started("eu");
    let good = callback(&attempt, &state);
    for other in [
        good.replacen("https://", "maktab://", 1),
        good.replacen("callback", "callback/x", 1),
        good.replacen("maktab.hamzalabs", "maktab.example", 1),
        format!("{good}#code=1"),
    ] {
        assert_eq!(
            attempt.accept_callback(other, NOW).err(),
            Some(MobileError::Unsupported)
        );
    }
    assert!(attempt.accept_callback(good, NOW).is_ok());
}

#[test]
fn only_the_identity_service_is_opened_and_only_in_time() {
    for url in [
        "https://auth.example/authorize",
        "https://auth.hamzalabs.dev.example/authorize",
        "http://auth.hamzalabs.dev/authorize",
        "https://auth.hamzalabs.dev/a#b",
    ] {
        let attempt = attempt("eu");
        assert!(attempt.accept_start(answer(url, NOW + 300), NOW).is_err());
    }
    let attempt = attempt("eu");
    let good = callback(&attempt, "x");
    assert!(attempt.accept_callback(good, NOW).is_err());
    let (attempt, state) = started("eu");
    let late = attempt.accept_callback(callback(&attempt, &state), NOW + 300);
    assert_eq!(late.err(), Some(MobileError::Stale));
}

#[test]
fn a_proof_made_in_two_steps_is_one_the_server_accepts() {
    let key = loop {
        let bytes = random_jti(&OsRandom).unwrap();
        if let Ok(key) = SigningKey::from_slice(&bytes.as_bytes()[..32]) {
            break key;
        }
    };
    let point = key.verifying_key().to_encoded_point(false);
    let url = "https://eu.maktab.hamzalabs.dev/auth/native/exchange";
    let input = proof_input(
        url.into(),
        point.as_bytes().to_vec(),
        Some("nonce-1".into()),
        NOW,
    )
    .unwrap();
    let signature: Signature = key.sign(&input);
    let proof = finish_proof(input.clone(), signature.to_der().as_bytes().to_vec()).unwrap();
    let check = ProofCheck {
        method: "POST",
        uri: url,
        now: NOW,
        access_token: None,
    };
    let verified = verify_proof(&proof, &check).unwrap();
    assert_eq!(verified.nonce.as_deref(), Some("nonce-1"));
    assert!(finish_proof(input, vec![1, 2, 3]).is_err());
    assert!(proof_input(url.into(), vec![4; 65], None, NOW).is_err());
}

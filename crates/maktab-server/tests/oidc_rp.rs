//! Relying party abuse suite: discovery and JWKS pinning, ID token verification, login
//! transactions, callback races and organization binding checks.

#![cfg(not(target_arch = "wasm32"))]

mod support;

use maktab_crypto::{pkce_s256_challenge, sha256, SecretString};
use maktab_protocol::auth::{
    AuthEnvironment, Issuer, LoginContext, LoginError, OrgIdentityMode, ReturnRoute, Subject,
};
use maktab_protocol::{ActorId, HomeRegion};
use maktab_server::auth::discovery::{KeyLookupError, UNKNOWN_KID_REFRESH_INTERVAL_SECS};
use maktab_server::auth::oidc::{
    IdTokenVerifier, OidcRelyingParty, StartRequest, TokenBinding, START_PATH,
};
use maktab_server::auth::{OrgBinding, OrgHandle};
use maktab_server::http::form_encode;
use maktab_server::http::origin::{validate_set_cookie, LOGIN_COOKIE, SESSION_COOKIE};
use serde_json::{json, Value};
use support::{contains_bytes, random_token, set_cookie_value, Harness, START_TIME};
use uuid::Uuid;

fn assert_auth_headers(response: &maktab_server::http::ResponseHead) {
    assert_eq!(response.get("cache-control"), Some("private, no-store"));
    assert_eq!(response.get("referrer-policy"), Some("no-referrer"));
    assert_eq!(
        response.get("content-security-policy"),
        Some("default-src 'self'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'")
    );
    for cookie in response.get_all("set-cookie") {
        assert_eq!(validate_set_cookie(cookie), Ok(()), "{cookie}");
        assert!(!cookie.to_ascii_lowercase().contains("domain"));
    }
}

/// Run a login whose ID token was altered by `setup` and return the error.
fn login_error(harness: &Harness, setup: impl FnOnce(&Harness)) -> LoginError {
    harness.idp.clear_overrides();
    setup(harness);
    let result = harness.login(ReturnRoute::Home);
    harness.idp.clear_overrides();
    match result {
        Ok(_) => panic!("login unexpectedly succeeded"),
        Err(error) => error,
    }
}

#[test]
fn golden_s256_vector_and_registered_authorization_request() {
    assert_eq!(
        pkce_s256_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
    let harness = Harness::new();
    let started = harness.start(ReturnRoute::Drive).unwrap();
    let issuer = AuthEnvironment::Qa.issuer_url();
    assert!(started
        .location
        .starts_with(&format!("{issuer}/authorize?")));
    assert_eq!(started.param("response_type"), "code");
    assert_eq!(
        started.param("client_id"),
        "f1f371d7-6894-41f8-b7b9-5e37d1eaa26a"
    );
    assert_eq!(
        started.param("redirect_uri"),
        "https://eu.maktab.qa.hamzalabs.dev/auth/callback"
    );
    assert_eq!(started.param("scope"), "openid");
    assert_eq!(started.param("code_challenge_method"), "S256");
    for name in ["state", "nonce", "code_challenge"] {
        assert_eq!(started.param(name).len(), 43, "{name}");
    }
    assert_ne!(started.param("state"), started.param("nonce"));
    assert_ne!(started.param("state"), started.login_cookie);
    assert!(!started.location.contains("return"));

    // Only digests and a sealed verifier are stored.
    let records = harness.store.login_transactions();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.expires_at.secs(), START_TIME + 300);
    assert_eq!(record.return_route, ReturnRoute::Drive);
    assert_eq!(
        record.nonce_hash.as_bytes(),
        &sha256(started.param("nonce").as_bytes())
    );
    for secret in [started.param("state"), started.login_cookie.clone()] {
        assert!(!contains_bytes(
            record.verifier_box.as_bytes(),
            secret.as_bytes()
        ));
    }
}

#[test]
fn full_login_identifies_by_exact_issuer_and_subject() {
    let harness = Harness::new();
    let logged_in = harness.login(ReturnRoute::Drive).unwrap();
    let response = &logged_in.response;
    assert_eq!(response.status, 303);
    assert_eq!(response.get("location"), Some("/drive"));
    assert_auth_headers(response);
    let cookies: Vec<&str> = response.get_all("set-cookie").collect();
    assert_eq!(cookies.len(), 2);
    assert!(cookies[0].starts_with(&format!("{LOGIN_COOKIE}=;")));
    assert!(cookies[0].ends_with("Max-Age=0"));
    assert!(cookies[1].starts_with(&format!("{SESSION_COOKIE}=")));
    assert_eq!(logged_in.session_cookie.len(), 43);
    assert_eq!(harness.idp.exchanges(), 1);

    let sessions = harness.store.sessions();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].actor_id, harness.actor);
    assert_eq!(sessions[0].tenant_id, harness.tenant);
    assert_eq!(sessions[0].issuer, harness.issuer());

    // The retained upstream grant is sealed, never stored in the clear.
    let issued = harness.idp.issued();
    let refresh = issued[0].refresh_token.clone().unwrap();
    let sealed = sessions[0].upstream_box.as_ref().unwrap();
    assert!(!contains_bytes(sealed.as_bytes(), refresh.as_bytes()));
    assert!(!contains_bytes(
        sealed.as_bytes(),
        issued[0].access_token.as_bytes()
    ));
}

#[test]
fn same_subject_from_another_issuer_or_case_never_maps() {
    let harness = Harness::new();
    // The same `sub` registered under the stage issuer belongs to someone else.
    let stranger = ActorId(Uuid::from_u128(0xbad));
    harness.store.put_identity(
        Issuer::registered(AuthEnvironment::Stage),
        Subject::new("stage-only-user").unwrap(),
        stranger,
    );
    assert_eq!(
        harness
            .login_as(ReturnRoute::Home, "stage-only-user", None)
            .err(),
        Some(LoginError::InvalidClaims)
    );
    // Subjects are case-sensitive.
    let upper = harness.subject.to_ascii_uppercase();
    assert_eq!(
        harness.login_as(ReturnRoute::Home, &upper, None).err(),
        Some(LoginError::InvalidClaims)
    );
    assert!(harness.store.sessions().is_empty());
    assert!(harness.login(ReturnRoute::Home).is_ok());
}

#[test]
fn rotated_keys_overlap_and_removed_keys_fail() {
    let harness = Harness::new();
    let first = harness.idp.active_kid();
    harness.login(ReturnRoute::Home).unwrap();

    // New key published and used while the old one is still cached and published.
    harness.idp.add_key("synthetic-key-2");
    harness.idp.activate("synthetic-key-2");
    harness.login(ReturnRoute::Home).unwrap();
    harness.idp.activate(&first);
    harness.login(ReturnRoute::Home).unwrap();
    let issuer = harness.issuer();
    let cached = harness.discovery.cached_kids(AuthEnvironment::Qa, &issuer);
    assert!(cached.contains(&first) && cached.contains(&String::from("synthetic-key-2")));

    // Withdrawn: once the cache is refreshed, tokens under the old kid are rejected.
    harness.idp.withdraw(&first);
    harness.clock.advance(301);
    assert_eq!(
        harness.login(ReturnRoute::Home).err(),
        Some(LoginError::InvalidClaims)
    );
    assert!(!harness
        .discovery
        .cached_kids(AuthEnvironment::Qa, &issuer)
        .contains(&first));
    harness.idp.activate("synthetic-key-2");
    harness.login(ReturnRoute::Home).unwrap();
}

#[test]
fn cold_outage_and_stale_cache_fail_closed() {
    let harness = Harness::new();
    harness.idp.set_jwks_outage(true);
    assert_eq!(
        harness.login(ReturnRoute::Home).err(),
        Some(LoginError::Unavailable)
    );
    harness.idp.set_jwks_outage(false);
    harness.login(ReturnRoute::Home).unwrap();

    // Cached keys past their freshness are not used during an outage.
    harness.idp.set_jwks_outage(true);
    harness.clock.advance(301);
    assert_eq!(
        harness.login(ReturnRoute::Home).err(),
        Some(LoginError::Unavailable)
    );
    assert!(harness
        .discovery
        .cached_kids(AuthEnvironment::Qa, &harness.issuer())
        .is_empty());

    // Whole-issuer outage blocks start before any transaction is created.
    harness.idp.set_jwks_outage(false);
    harness.idp.set_outage(true);
    harness.clock.advance(301);
    let before = harness.store.login_transactions().len();
    assert_eq!(
        harness.start(ReturnRoute::Home).err(),
        Some(LoginError::Unavailable)
    );
    assert_eq!(harness.store.login_transactions().len(), before);
}

#[test]
fn unknown_kid_burst_refreshes_once_per_window() {
    let harness = Harness::new();
    harness.login(ReturnRoute::Home).unwrap();
    let issuer = harness.issuer();
    let fetches = harness.idp.jwks_fetches();
    assert_eq!(
        harness
            .discovery
            .signing_key(AuthEnvironment::Qa, &issuer, "unknown-kid")
            .err(),
        Some(KeyLookupError::UnknownKey)
    );
    for _ in 0..20 {
        assert_eq!(
            harness
                .discovery
                .signing_key(AuthEnvironment::Qa, &issuer, "unknown-kid")
                .err(),
            Some(KeyLookupError::RateLimited)
        );
    }
    assert_eq!(harness.idp.jwks_fetches(), fetches + 1);
    // Known keys keep working during the window.
    assert!(harness
        .discovery
        .signing_key(AuthEnvironment::Qa, &issuer, &harness.idp.active_kid())
        .is_ok());
    harness.clock.advance(UNKNOWN_KID_REFRESH_INTERVAL_SECS);
    harness.idp.add_key("late-key");
    assert!(harness
        .discovery
        .signing_key(AuthEnvironment::Qa, &issuer, "late-key")
        .is_ok());
    assert_eq!(harness.idp.jwks_fetches(), fetches + 2);
}

#[test]
fn cache_respects_no_store_and_revalidates_with_etag() {
    let harness = Harness::new();
    harness.idp.set_jwks_cache_control("max-age=60");
    harness.login(ReturnRoute::Home).unwrap();
    assert_eq!(harness.idp.jwks_fetches(), 1);
    harness.login(ReturnRoute::Home).unwrap();
    assert_eq!(harness.idp.jwks_fetches(), 1);
    harness.clock.advance(61);
    harness.login(ReturnRoute::Home).unwrap();
    assert_eq!(harness.idp.jwks_fetches(), 2);
    assert_eq!(harness.idp.jwks_not_modified(), 1);

    harness.idp.set_jwks_cache_control("no-store");
    harness.clock.advance(61);
    harness.login(ReturnRoute::Home).unwrap();
    harness.login(ReturnRoute::Home).unwrap();
    assert_eq!(harness.idp.jwks_fetches(), 4);

    // An uncapped max-age is capped at 15 minutes.
    harness.idp.set_jwks_cache_control("max-age=86400");
    harness.login(ReturnRoute::Home).unwrap();
    let fetches = harness.idp.jwks_fetches();
    harness.clock.advance(15 * 60);
    harness.login(ReturnRoute::Home).unwrap();
    assert_eq!(harness.idp.jwks_fetches(), fetches + 1);
}

#[test]
fn emergency_denylist_applies_immediately() {
    let harness = Harness::new();
    harness.login(ReturnRoute::Home).unwrap();
    let kid = harness.idp.active_kid();
    harness
        .discovery
        .deny_kid(AuthEnvironment::Qa, &harness.issuer(), &kid);
    assert_eq!(
        harness.login(ReturnRoute::Home).err(),
        Some(LoginError::InvalidClaims)
    );
    // Even after the issuer republishes it.
    harness.clock.advance(301);
    assert_eq!(
        harness.login(ReturnRoute::Home).err(),
        Some(LoginError::InvalidClaims)
    );
}

#[test]
fn rejects_wrong_algorithms_curves_embedded_keys_and_ambiguous_kids() {
    let harness = Harness::new();
    harness.login(ReturnRoute::Home).unwrap();
    let headers: [(&str, Value); 8] = [
        ("alg", Value::from("none")),
        ("alg", Value::from("HS256")),
        ("alg", Value::from("ES384")),
        ("alg", Value::from("RS256")),
        ("jku", Value::from("https://evil.example/jwks.json")),
        ("x5u", Value::from("https://evil.example/cert.pem")),
        ("crit", json!(["exp"])),
        ("kid", Value::Null),
    ];
    for (name, value) in headers {
        let error = login_error(&harness, |h| h.idp.patch_header(name, value.clone()));
        assert_eq!(error, LoginError::InvalidClaims, "{name}");
    }
    let error = login_error(&harness, |h| {
        h.idp.patch_header(
            "jwk",
            support::public_jwk(&support::signing_key(), "embedded"),
        );
    });
    assert_eq!(error, LoginError::InvalidClaims);
    let error = login_error(&harness, |h| h.idp.sign_with_unpublished_key(true));
    assert_eq!(error, LoginError::InvalidClaims);

    // A P-384 key under a referenced kid is never usable.
    let mut p384 = support::public_jwk(&support::signing_key(), "p384-key");
    p384["crv"] = Value::from("P-384");
    harness.idp.publish_raw(p384);
    let error = login_error(&harness, |h| {
        h.idp.patch_header("kid", Value::from("p384-key"));
    });
    assert_eq!(error, LoginError::InvalidClaims);

    // Two different keys under one kid are ambiguous.
    harness.idp.publish_duplicate_of_active();
    harness.clock.advance(301);
    assert_eq!(
        harness.login(ReturnRoute::Home).err(),
        Some(LoginError::InvalidClaims)
    );
}

#[test]
fn rejects_wrong_issuer_audience_nonce_times_assurance_and_sid() {
    let harness = Harness::new();
    let now = START_TIME;
    let client = AuthEnvironment::Qa
        .maktab_web_client_id(HomeRegion::Eu)
        .unwrap();
    let cases = [
        (
            "iss",
            Value::from(AuthEnvironment::Stage.issuer_url()),
            LoginError::InvalidIssuer,
        ),
        ("iss", Value::Null, LoginError::InvalidIssuer),
        ("sub", Value::Null, LoginError::InvalidClaims),
        ("sub", Value::from(""), LoginError::InvalidClaims),
        (
            "aud",
            Value::from("other-client"),
            LoginError::InvalidClaims,
        ),
        (
            "aud",
            json!([client, "other-client"]),
            LoginError::InvalidClaims,
        ),
        ("aud", Value::Null, LoginError::InvalidClaims),
        (
            "azp",
            Value::from("other-client"),
            LoginError::InvalidClaims,
        ),
        (
            "nonce",
            Value::from(random_token()),
            LoginError::InvalidClaims,
        ),
        ("nonce", Value::Null, LoginError::InvalidClaims),
        ("exp", Value::from(now - 61), LoginError::InvalidClaims),
        ("exp", Value::Null, LoginError::InvalidClaims),
        ("iat", Value::from(now + 61), LoginError::InvalidClaims),
        ("iat", Value::from(now - 601), LoginError::InvalidClaims),
        ("nbf", Value::from(now + 61), LoginError::InvalidClaims),
        (
            "auth_time",
            Value::from(now + 61),
            LoginError::InvalidClaims,
        ),
        ("auth_time", Value::Null, LoginError::InvalidClaims),
        ("amr", Value::Null, LoginError::InvalidClaims),
        ("amr", json!([]), LoginError::InvalidClaims),
        ("amr", json!(["kba"]), LoginError::InvalidClaims),
        ("sid", Value::Null, LoginError::InvalidClaims),
        ("sid", Value::from(""), LoginError::InvalidClaims),
        (
            "c_hash",
            Value::from("AAAAAAAAAAAAAAAAAAAAAA"),
            LoginError::InvalidClaims,
        ),
        (
            "at_hash",
            Value::from("AAAAAAAAAAAAAAAAAAAAAA"),
            LoginError::InvalidClaims,
        ),
    ];
    for (name, value, expected) in cases {
        let error = login_error(&harness, |h| h.idp.patch_claim(name, value.clone()));
        assert_eq!(error, expected, "{name} = {value}");
    }
    assert!(harness.store.sessions().is_empty());

    // Within skew, multiple audiences with the right azp, and OTP assurance are accepted.
    harness
        .idp
        .patch_claim("aud", json!([client, "other-client"]));
    harness.idp.patch_claim("azp", Value::from(client));
    harness.idp.patch_claim("iat", Value::from(now + 59));
    harness.idp.patch_claim("nbf", Value::from(now + 59));
    harness.idp.set_amr(&["otp"]);
    harness.login(ReturnRoute::Home).unwrap();
    harness.idp.clear_overrides();
}

#[test]
fn admin_and_sign_require_recent_strong_assurance() {
    let harness = Harness::new();
    for amr in [&["pwd"][..], &["otp"][..]] {
        harness.idp.set_amr(amr);
        for route in [ReturnRoute::Admin, ReturnRoute::Sign] {
            assert_eq!(harness.login(route).err(), Some(LoginError::StepUp));
        }
    }
    harness.idp.set_amr(&["passkey"]);
    harness.idp.set_auth_age(301);
    assert_eq!(
        harness.login(ReturnRoute::Sign).err(),
        Some(LoginError::StepUp)
    );
    // An older password login is fine for ordinary routes.
    harness.idp.set_amr(&["pwd"]);
    harness.login(ReturnRoute::Drive).unwrap();

    harness.idp.set_auth_age(0);
    harness.idp.set_amr(&["passkey"]);
    let admin = harness.login(ReturnRoute::Admin).unwrap();
    assert_eq!(admin.response.get("location"), Some("/admin"));
    harness.idp.set_amr(&["pwd", "otp"]);
    let sign = harness.login(ReturnRoute::Sign).unwrap();
    assert_eq!(sign.response.get("location"), Some("/sign"));
    let bootstrap = harness.bootstrap(&sign.session_cookie);
    assert!(bootstrap.assurance.is_strong());
}

#[test]
fn callback_rejects_duplicates_mixed_results_and_issuer_confusion() {
    let harness = Harness::new();
    let started = harness.start(ReturnRoute::Home).unwrap();
    let target = harness.idp.authorize(&started.location, &harness.subject);
    let query = target.split_once('?').unwrap().1;
    let state = started.param("state");
    let code = random_token();
    let issuer = AuthEnvironment::Qa.issuer_url();
    let callback = |query: String| -> Result<_, LoginError> {
        harness.rp.callback(
            &harness.callback_head(&format!("/auth/callback?{query}"), &started.login_cookie),
        )
    };
    let abuse: [(String, LoginError); 7] = [
        (
            format!("{query}&state={state}"),
            LoginError::InvalidTransaction,
        ),
        (
            format!("{query}&code={code}"),
            LoginError::InvalidTransaction,
        ),
        (
            format!("{query}&error=access_denied"),
            LoginError::InvalidTransaction,
        ),
        (
            form_encode(&[("state", state.as_str())]),
            LoginError::InvalidTransaction,
        ),
        (
            format!("{query}&return_to=%2F%2Fevil.example"),
            LoginError::InvalidTransaction,
        ),
        (
            form_encode(&[
                ("code", code.as_str()),
                ("state", state.as_str()),
                ("iss", AuthEnvironment::Production.issuer_url()),
            ]),
            LoginError::InvalidIssuer,
        ),
        (
            form_encode(&[("code", code.as_str()), ("state", random_token().as_str())]),
            LoginError::InvalidTransaction,
        ),
    ];
    for (query, expected) in abuse {
        assert_eq!(callback(query.clone()).err(), Some(expected), "{query}");
    }
    assert_eq!(harness.idp.exchanges(), 0);
    // None of the above consumed the transaction.
    assert!(harness.store.login_transactions()[0].used_at.is_none());
    assert!(callback(query.to_owned()).is_ok());

    // Upstream error responses consume the transaction and show a generic error.
    let denied = harness.start(ReturnRoute::Home).unwrap();
    let query = form_encode(&[
        ("error", "access_denied"),
        ("error_description", "<script>CANARY</script>"),
        ("state", denied.param("state").as_str()),
        ("iss", issuer),
    ]);
    let head = harness.callback_head(&format!("/auth/callback?{query}"), &denied.login_cookie);
    assert_eq!(
        harness.rp.callback(&head).err(),
        Some(LoginError::InvalidTransaction)
    );
    assert_eq!(
        harness.rp.callback(&head).err(),
        Some(LoginError::InvalidTransaction)
    );
    let busy = harness.start(ReturnRoute::Home).unwrap();
    let query = form_encode(&[
        ("error", "temporarily_unavailable"),
        ("state", busy.param("state").as_str()),
    ]);
    let head = harness.callback_head(&format!("/auth/callback?{query}"), &busy.login_cookie);
    assert_eq!(
        harness.rp.callback(&head).err(),
        Some(LoginError::Unavailable)
    );
    assert_eq!(harness.idp.exchanges(), 1);

    let error_page = OidcRelyingParty::error_response(LoginError::Unavailable);
    assert_eq!(error_page.status, 503);
    assert_auth_headers(&error_page);
    assert_eq!(
        OidcRelyingParty::error_response(LoginError::InvalidIssuer).status,
        400
    );
}

#[test]
fn racing_callbacks_for_one_state_exchange_exactly_once() {
    let harness = Harness::new();
    let started = harness.start(ReturnRoute::Home).unwrap();
    let target = harness.idp.authorize(&started.location, &harness.subject);
    let head = harness.callback_head(&target, &started.login_cookie);
    let results: Vec<Result<_, LoginError>> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| harness.rp.callback(&head)))
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect()
    });
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    for result in results.iter().filter(|result| result.is_err()) {
        assert_eq!(result.as_ref().err(), Some(&LoginError::InvalidTransaction));
    }
    assert_eq!(harness.idp.exchanges(), 1);
    assert_eq!(harness.store.sessions().len(), 1);

    // A cached or replayed callback URL is dead.
    assert_eq!(
        harness.rp.callback(&head).err(),
        Some(LoginError::InvalidTransaction)
    );
}

#[test]
fn switched_browser_expired_and_tampered_transactions_fail() {
    let harness = Harness::new();
    let victim = harness.start(ReturnRoute::Home).unwrap();
    let attacker = harness.start(ReturnRoute::Home).unwrap();
    let target = harness.idp.authorize(&victim.location, &harness.subject);
    // Another browser's binding, a missing cookie and a tossed duplicate cookie.
    let switched = harness.callback_head(&target, &attacker.login_cookie);
    assert_eq!(
        harness.rp.callback(&switched).err(),
        Some(LoginError::InvalidTransaction)
    );
    assert_eq!(
        harness.rp.callback(&harness.get(&target)).err(),
        Some(LoginError::InvalidTransaction)
    );
    let tossed = harness
        .callback_head(&target, &victim.login_cookie)
        .with_header(
            "cookie",
            format!("{LOGIN_COOKIE}={}", attacker.login_cookie),
        );
    assert_eq!(
        harness.rp.callback(&tossed).err(),
        Some(LoginError::InvalidTransaction)
    );
    // Wrong regional host.
    let foreign = maktab_server::http::RequestHead::new(maktab_server::http::Method::Get, &*target)
        .with_header("host", "us.maktab.qa.hamzalabs.dev")
        .with_header("cookie", format!("{LOGIN_COOKIE}={}", victim.login_cookie));
    assert_eq!(
        harness.rp.callback(&foreign).err(),
        Some(LoginError::InvalidTransaction)
    );
    assert_eq!(harness.idp.exchanges(), 0);

    // Expired after five minutes.
    harness.clock.advance(300);
    let head = harness.callback_head(&target, &victim.login_cookie);
    assert_eq!(
        harness.rp.callback(&head).err(),
        Some(LoginError::InvalidTransaction)
    );

    // Altered return route in storage breaks the sealed verifier binding.
    let started = harness.start(ReturnRoute::Home).unwrap();
    harness
        .store
        .modify_login_transactions(|record| record.return_route = ReturnRoute::Admin);
    let target = harness.idp.authorize(&started.location, &harness.subject);
    let head = harness.callback_head(&target, &started.login_cookie);
    assert_eq!(
        harness.rp.callback(&head).err(),
        Some(LoginError::InvalidTransaction)
    );
    assert_eq!(harness.idp.exchanges(), 0);
}

#[test]
fn stale_policy_and_membership_fail_closed() {
    let harness = Harness::new();
    // Binding version changes between start and callback.
    let started = harness.start(ReturnRoute::Home).unwrap();
    harness.store.set_binding_ver(harness.tenant, 2);
    let target = harness.idp.authorize(&started.location, &harness.subject);
    let head = harness.callback_head(&target, &started.login_cookie);
    assert_eq!(
        harness.rp.callback(&head).err(),
        Some(LoginError::InvalidTransaction)
    );
    assert_eq!(harness.idp.exchanges(), 0);
    harness.login(ReturnRoute::Home).unwrap();

    // Membership removed: valid tokens still do not grant a session.
    harness
        .store
        .put_membership(maktab_server::auth::Membership {
            tenant: harness.tenant,
            actor: harness.actor,
            role: maktab_protocol::WorkspaceRole::Member,
            status: maktab_server::auth::MemberStatus::Removed,
        });
    let before = harness.store.sessions().len();
    assert_eq!(
        harness.login(ReturnRoute::Home).err(),
        Some(LoginError::InvalidClaims)
    );
    assert_eq!(harness.store.sessions().len(), before);

    // Token endpoint failures.
    harness
        .store
        .put_membership(maktab_server::auth::Membership {
            tenant: harness.tenant,
            actor: harness.actor,
            role: maktab_protocol::WorkspaceRole::Member,
            status: maktab_server::auth::MemberStatus::Active,
        });
    harness.idp.set_token_status(Some(400));
    assert_eq!(
        harness.login(ReturnRoute::Home).err(),
        Some(LoginError::InvalidTransaction)
    );
    harness.idp.set_token_status(Some(500));
    assert_eq!(
        harness.login(ReturnRoute::Home).err(),
        Some(LoginError::Unavailable)
    );
}

#[test]
fn start_requires_exact_origin_synchronizer_token_and_local_route() {
    let harness = Harness::new();
    let (cookie, csrf) = harness.preflight();
    let (_, other_csrf) = harness.preflight();
    let start = |head: &maktab_server::http::RequestHead| {
        harness.rp.start(&StartRequest {
            head,
            org: &harness.org,
            return_route: ReturnRoute::Home,
            disclosure_acknowledged: false,
        })
    };
    let valid = harness.start_head(&cookie, &csrf);
    let mut abuse = Vec::new();
    let mut without_origin = valid.clone();
    without_origin.headers.retain(|(name, _)| name != "origin");
    abuse.push(without_origin);
    for origin in [
        "null",
        "https://us.maktab.qa.hamzalabs.dev",
        "https://evil.example",
        "https://eu.maktab.qa.hamzalabs.dev.evil.example",
        "http://eu.maktab.qa.hamzalabs.dev",
        "*",
    ] {
        let mut head = valid.clone();
        head.headers.retain(|(name, _)| name != "origin");
        abuse.push(head.with_header("origin", origin));
    }
    let mut cross_site = valid.clone();
    cross_site
        .headers
        .retain(|(name, _)| name != "sec-fetch-site");
    abuse.push(cross_site.with_header("sec-fetch-site", "cross-site"));
    let mut sibling_host = valid.clone();
    sibling_host.headers.retain(|(name, _)| name != "host");
    abuse.push(sibling_host.with_header("host", "me.maktab.qa.hamzalabs.dev"));
    abuse.push(harness.start_head(&cookie, &other_csrf));
    abuse.push(harness.start_head(&cookie, ""));
    let mut no_csrf = valid.clone();
    no_csrf.headers.retain(|(name, _)| name != "x-csrf-token");
    abuse.push(no_csrf);
    let mut query = valid.clone();
    query.target = format!("{START_PATH}?return_to=https://evil.example");
    abuse.push(query);
    let mut get = valid.clone();
    get.method = maktab_server::http::Method::Get;
    abuse.push(get);
    for head in &abuse {
        assert_eq!(
            start(head).err(),
            Some(LoginError::InvalidTransaction),
            "{head:?}"
        );
    }
    assert_eq!(harness.idp.request_count(), 0);
    assert!(harness.store.login_transactions().is_empty());
    let response = start(&valid).unwrap();
    assert_eq!(response.status, 303);
    assert_auth_headers(&response);
}

#[test]
fn unknown_pinned_disabled_and_foreign_orgs_send_no_issuer_traffic() {
    let harness = Harness::new();
    let unknown = OrgHandle::parse("nobody").unwrap();
    assert_eq!(
        harness
            .rp
            .preflight(&harness.get("/auth/login"), &unknown)
            .err(),
        Some(LoginError::InvalidTransaction)
    );
    let bind = |handle: &str, binding: OrgBinding| {
        let org = OrgHandle::parse(handle).unwrap();
        harness.store.put_org(org.clone(), binding);
        org
    };
    let base = OrgBinding {
        tenant: maktab_protocol::TenantId(Uuid::from_u128(0x77)),
        region: HomeRegion::Eu,
        environment: AuthEnvironment::Qa,
        mode: OrgIdentityMode::DefaultHamzaSso,
        binding_ver: 1,
        enabled: true,
    };
    let pinned = bind(
        "pinned",
        OrgBinding {
            mode: OrgIdentityMode::KsaLocalOnly,
            ..base
        },
    );
    let disabled = bind(
        "disabled",
        OrgBinding {
            enabled: false,
            ..base
        },
    );
    let other_region = bind(
        "elsewhere",
        OrgBinding {
            region: HomeRegion::Us,
            ..base
        },
    );
    let other_environment = bind(
        "staging",
        OrgBinding {
            environment: AuthEnvironment::Stage,
            ..base
        },
    );
    let (cookie, csrf) = harness.preflight();
    let head = harness.start_head(&cookie, &csrf);
    for (org, expected) in [
        (&pinned, LoginError::Unavailable),
        (&disabled, LoginError::Unavailable),
        (&other_region, LoginError::InvalidTransaction),
        (&other_environment, LoginError::InvalidTransaction),
        (&unknown, LoginError::InvalidTransaction),
    ] {
        let result = harness.rp.start(&StartRequest {
            head: &head,
            org,
            return_route: ReturnRoute::Home,
            disclosure_acknowledged: true,
        });
        assert_eq!(result.err(), Some(expected), "{}", org.as_str());
        assert_eq!(
            harness.rp.preflight(&harness.get("/auth/login"), org).err(),
            Some(expected)
        );
    }
    assert_eq!(harness.idp.request_count(), 0);
}

#[test]
fn me_default_sso_requires_the_external_identity_disclosure() {
    let harness = Harness::with(
        AuthEnvironment::Production,
        HomeRegion::MeKsa,
        OrgIdentityMode::DefaultHamzaSso,
    );
    let preflight = harness
        .rp
        .preflight(&harness.get("/auth/login"), &harness.org)
        .unwrap();
    assert!(preflight.external_identity_disclosure);
    let cookie = set_cookie_value(&preflight.response, LOGIN_COOKIE).unwrap();
    let head = harness.start_head(&cookie, preflight.csrf_token.expose());
    let request = |acknowledged| StartRequest {
        head: &head,
        org: &harness.org,
        return_route: ReturnRoute::Home,
        disclosure_acknowledged: acknowledged,
    };
    assert_eq!(
        harness.rp.start(&request(false)).err(),
        Some(LoginError::InvalidTransaction)
    );
    assert_eq!(harness.idp.request_count(), 0);
    let response = harness.rp.start(&request(true)).unwrap();
    assert!(response
        .get("location")
        .unwrap()
        .starts_with("https://auth.hamzalabs.dev/authorize?"));
    let logged_in = harness.login(ReturnRoute::Home).unwrap();
    assert!(
        harness
            .bootstrap(&logged_in.session_cookie)
            .external_identity_disclosure
    );

    let eu = Harness::new();
    let preflight = eu.rp.preflight(&eu.get("/auth/login"), &eu.org).unwrap();
    assert!(!preflight.external_identity_disclosure);
}

#[test]
fn discovery_is_pinned_to_the_configured_issuer() {
    let cases: [(&str, Value); 5] = [
        ("issuer", Value::from(AuthEnvironment::Stage.issuer_url())),
        ("token_endpoint", Value::from("https://evil.example/token")),
        (
            "authorization_endpoint",
            Value::from("https://auth.qa.hamzalabs.dev.evil.example/authorize"),
        ),
        ("jwks_uri", Value::from("https://evil.example/jwks.json")),
        ("id_token_signing_alg_values_supported", json!(["RS256"])),
    ];
    for (name, value) in cases {
        let harness = Harness::new();
        harness.idp.patch_discovery(name, value);
        assert_eq!(
            harness.start(ReturnRoute::Home).err(),
            Some(LoginError::Unavailable),
            "{name}"
        );
    }
    let harness = Harness::new();
    harness.idp.set_discovery_status(302);
    assert_eq!(
        harness.start(ReturnRoute::Home).err(),
        Some(LoginError::Unavailable)
    );
    harness.idp.set_discovery_status(200);
    harness.login(ReturnRoute::Home).unwrap();
    let issuer = AuthEnvironment::Qa.issuer_url();
    for url in harness.idp.urls() {
        assert!(url.starts_with(&format!("{issuer}/")), "{url}");
    }
}

#[test]
fn environments_and_regions_use_their_registered_clients() {
    let mut seen = std::collections::HashSet::new();
    for environment in AuthEnvironment::ALL {
        for region in [HomeRegion::MeKsa, HomeRegion::Eu, HomeRegion::Us] {
            let harness = Harness::with(environment, region, OrgIdentityMode::DefaultHamzaSso);
            let started = harness.start(ReturnRoute::Home).unwrap();
            assert!(
                seen.insert(started.param("client_id")),
                "reused client for {environment:?}/{region:?}"
            );
            assert_eq!(
                started.param("client_id"),
                environment.maktab_web_client_id(region).unwrap()
            );
            assert_eq!(
                Some(started.param("redirect_uri").as_str()),
                environment.callback_uri(region)
            );
            assert!(started
                .location
                .starts_with(&format!("{}/authorize?", environment.issuer_url())));
            harness.login(ReturnRoute::Home).unwrap();
        }
    }
    assert!(
        maktab_server::http::origin::RegionalSite::new(AuthEnvironment::Qa, HomeRegion::Ae)
            .is_none()
    );
}

#[test]
fn callback_enforces_rfc9207_iss_when_discovery_advertises_it() {
    let harness = Harness::new();
    harness.idp.patch_discovery(
        "authorization_response_iss_parameter_supported",
        json!(true),
    );
    let started = harness.start(ReturnRoute::Home).unwrap();
    let callback = harness.idp.authorize(&started.location, &harness.subject);
    let (_, query) = callback.split_once('?').unwrap();
    let stripped: Vec<(String, String)> = maktab_server::http::parse_query(query)
        .unwrap()
        .into_iter()
        .filter(|(key, _)| key != "iss")
        .collect();
    let pairs: Vec<(&str, &str)> = stripped
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let without_iss = format!("/auth/callback?{}", form_encode(&pairs));
    let head = harness.callback_head(&without_iss, &started.login_cookie);
    assert_eq!(harness.rp.callback(&head), Err(LoginError::InvalidIssuer));
    assert_eq!(harness.idp.exchanges(), 0);
}

#[test]
fn callback_rejects_duplicate_session_cookie_and_unverified_hash_claims() {
    let harness = Harness::new();
    let started = harness.start(ReturnRoute::Home).unwrap();
    let callback = harness.idp.authorize(&started.location, &harness.subject);
    let head = harness
        .callback_head(&callback, &started.login_cookie)
        .with_header(
            "cookie",
            format!(
                "{SESSION_COOKIE}={}; {SESSION_COOKIE}={}",
                random_token(),
                random_token()
            ),
        );
    assert_eq!(
        harness.rp.callback(&head),
        Err(LoginError::InvalidTransaction)
    );

    // An ID token bearing c_hash and at_hash must fail closed when verify() or verify_bound()
    // is called with either bound token omitted (`None`).
    let harness = Harness::new();
    let started = harness.start(ReturnRoute::Home).unwrap();
    let nonce_hash = sha256(started.param("nonce").as_bytes());
    let callback = harness.idp.authorize(&started.location, &harness.subject);
    let head = harness.callback_head(&callback, &started.login_cookie);
    assert!(harness.rp.callback(&head).is_ok());
    let issued = harness.idp.issued().pop().unwrap();
    let context = LoginContext {
        tenant: harness.tenant,
        region: harness.region,
        binding_ver: 1,
        issuer: harness.issuer(),
        client: harness.rp.config().client_id.clone(),
        redirect: harness.rp.config().redirect,
    };
    let id_token = SecretString::new(issued.id_token);
    assert!(harness
        .rp
        .verifier()
        .verify_bound(
            &id_token,
            &context,
            nonce_hash,
            harness.now(),
            TokenBinding {
                code: Some(&issued.code),
                access_token: Some(&issued.access_token),
            },
        )
        .is_ok());
    assert_eq!(
        harness
            .rp
            .verifier()
            .verify(&id_token, &context, nonce_hash, harness.now())
            .err(),
        Some(LoginError::InvalidClaims)
    );
    assert_eq!(
        harness
            .rp
            .verifier()
            .verify_bound(
                &id_token,
                &context,
                nonce_hash,
                harness.now(),
                TokenBinding {
                    code: Some(&issued.code),
                    access_token: None,
                },
            )
            .err(),
        Some(LoginError::InvalidClaims)
    );
    assert_eq!(
        harness
            .rp
            .verifier()
            .verify_bound(
                &id_token,
                &context,
                nonce_hash,
                harness.now(),
                TokenBinding {
                    code: None,
                    access_token: Some(&issued.access_token),
                },
            )
            .err(),
        Some(LoginError::InvalidClaims)
    );
}

#[test]
fn no_store_jwks_does_not_reuse_etag_or_cached_keys() {
    let harness = Harness::new();
    harness.idp.set_jwks_cache_control("no-store");
    let kid = harness.idp.active_kid();
    assert!(harness
        .discovery
        .signing_key(harness.environment, &harness.issuer(), &kid)
        .is_ok());
    assert!(harness
        .discovery
        .cached_kids(harness.environment, &harness.issuer())
        .is_empty());
    assert!(harness
        .discovery
        .signing_key(harness.environment, &harness.issuer(), &kid)
        .is_ok());
    assert_eq!(harness.idp.jwks_fetches(), 2);
    assert_eq!(harness.idp.jwks_not_modified(), 0);
}

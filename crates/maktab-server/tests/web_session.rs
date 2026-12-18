//! Regional web session suite: host-only cookies, bootstrap, CSRF and Origin guards,
//! fixation, rotation, timeouts, logout during provider outages, WebSocket admission,
//! telemetry secret canaries and the identity migration.

#![cfg(not(target_arch = "wasm32"))]

mod support;

use maktab_protocol::auth::{
    OrgIdentityMode, ReturnRoute, UpstreamSid, SESSION_ABSOLUTE_SECS, SESSION_IDLE_SECS,
};
use maktab_protocol::WorkspaceRole;
use maktab_server::auth::csrf::CSRF_HEADER;
use maktab_server::auth::session::{PrivilegeChange, SessionError, MAX_UPSTREAM_REVOKE_ATTEMPTS};
use maktab_server::auth::{MemberStatus, Membership, OrgBinding};
use maktab_server::http::origin::{
    validate_set_cookie, OriginError, SocketGate, SESSION_COOKIE, SOCKET_TICKET_TTL_SECS,
};
use maktab_server::http::{Method, RequestHead, ResponseHead};
use maktab_telemetry::TelemetryConfig;
use serde_json::Value;
use std::fs;
use support::{random_token, set_cookie_value, Harness, LoggedIn};

const LOGOUT_PATH: &str = "/auth/logout";

fn assert_no_store(response: &ResponseHead) {
    assert_eq!(response.get("cache-control"), Some("private, no-store"));
    assert_eq!(response.get("referrer-policy"), Some("no-referrer"));
    assert!(response
        .get("content-security-policy")
        .is_some_and(|policy| policy.contains("frame-ancestors 'none'")));
}

fn without(head: &RequestHead, name: &str) -> RequestHead {
    let mut head = head.clone();
    head.headers.retain(|(header, _)| header != name);
    head
}

fn replaced(head: &RequestHead, name: &str, value: &str) -> RequestHead {
    without(head, name).with_header(name, value)
}

fn sign_in(harness: &Harness) -> (LoggedIn, String) {
    let logged_in = harness.login(ReturnRoute::Home).unwrap();
    let csrf = harness.bootstrap(&logged_in.session_cookie).csrf_token;
    (logged_in, csrf)
}

#[test]
fn session_cookie_is_host_only_and_bootstrap_carries_no_tokens() {
    let harness = Harness::new();
    let (logged_in, csrf) = sign_in(&harness);
    for cookie in logged_in.response.get_all("set-cookie") {
        assert_eq!(validate_set_cookie(cookie), Ok(()));
    }
    let set_cookie = logged_in
        .response
        .get_all("set-cookie")
        .find(|cookie| cookie.starts_with(SESSION_COOKIE))
        .unwrap();
    assert_eq!(
        set_cookie,
        format!(
            "{SESSION_COOKIE}={}; Secure; HttpOnly; Path=/; SameSite=Lax",
            logged_in.session_cookie
        )
    );

    let sessions = harness.rp.sessions();
    let head = harness
        .with_session(harness.get("/auth/session"), &logged_in.session_cookie)
        .with_header("sec-fetch-site", "same-origin");
    let (response, bootstrap) = sessions.bootstrap(&head).unwrap();
    assert_no_store(&response);
    assert_eq!(bootstrap.csrf_token, csrf);
    assert_eq!(csrf.len(), 43);
    assert_eq!(bootstrap.actor_id, harness.actor);
    assert_eq!(bootstrap.tenant_id, harness.tenant);
    assert_eq!(bootstrap.region, harness.region);
    assert_eq!(
        bootstrap.absolute_expires_at.secs() - harness.now().secs(),
        SESSION_ABSOLUTE_SECS
    );
    assert_eq!(
        bootstrap.idle_expires_at.secs() - harness.now().secs(),
        SESSION_IDLE_SECS
    );
    assert!(!format!("{bootstrap:?}").contains(&csrf));

    let json = serde_json::to_value(&bootstrap).unwrap();
    let mut keys: Vec<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "absolute_expires_at",
            "actor_id",
            "assurance",
            "auth_time",
            "csrf_token",
            "environment",
            "external_identity_disclosure",
            "idle_expires_at",
            "region",
            "tenant_id",
        ]
    );
    let text = json.to_string();
    assert!(!text.contains(&logged_in.session_cookie));
    for issued in harness.idp.issued() {
        assert!(!text.contains(&issued.access_token));
        assert!(!text.contains(&issued.id_token));
        assert!(!text.contains(&issued.refresh_token.unwrap()));
    }

    // Cross-site or non-GET bootstrap requests are refused.
    assert_eq!(
        sessions
            .bootstrap(&replaced(&head, "sec-fetch-site", "cross-site"))
            .err(),
        Some(SessionError::Forbidden)
    );
    let mut post = head.clone();
    post.method = Method::Post;
    assert_eq!(
        sessions.bootstrap(&post).err(),
        Some(SessionError::Forbidden)
    );
    let anonymous = harness
        .get("/auth/session")
        .with_header("sec-fetch-site", "same-origin");
    assert_eq!(
        sessions.bootstrap(&anonymous).err(),
        Some(SessionError::Unauthenticated)
    );
}

#[test]
fn mutations_require_exact_origin_and_constant_time_csrf() {
    let harness = Harness::new();
    let (logged_in, csrf) = sign_in(&harness);
    let cookie = logged_in.session_cookie.as_str();
    let sessions = harness.rp.sessions();
    let valid = harness.mutation("/api/documents", cookie, &csrf);
    assert!(sessions.verify_mutation(&valid).is_ok());

    let mut get = valid.clone();
    get.method = Method::Get;
    let (_, other_csrf) = sign_in(&harness);
    let forbidden = [
        without(&valid, "origin"),
        replaced(&valid, "origin", "null"),
        replaced(&valid, "origin", "https://me.maktab.qa.hamzalabs.dev"),
        replaced(&valid, "origin", "https://maktab.qa.hamzalabs.dev"),
        replaced(&valid, "origin", "https://eu.maktab.hamzalabs.dev"),
        replaced(&valid, "origin", "https://evil.example"),
        replaced(&valid, "host", "us.maktab.qa.hamzalabs.dev"),
        replaced(&valid, "sec-fetch-site", "cross-site"),
        replaced(&valid, "sec-fetch-site", "same-site"),
        without(&valid, CSRF_HEADER),
        replaced(&valid, CSRF_HEADER, ""),
        replaced(&valid, CSRF_HEADER, &random_token()),
        replaced(&valid, CSRF_HEADER, &other_csrf),
        valid.clone().with_header(CSRF_HEADER, csrf.as_str()),
        get,
    ];
    for head in &forbidden {
        assert_eq!(
            sessions.verify_mutation(head).err(),
            Some(SessionError::Forbidden),
            "{head:?}"
        );
    }
    let anonymous = harness
        .post("/api/documents")
        .with_header(CSRF_HEADER, csrf.as_str());
    assert_eq!(
        sessions.verify_mutation(&anonymous).err(),
        Some(SessionError::Unauthenticated)
    );
    assert_eq!(SessionError::Forbidden.status(), 403);
    assert_eq!(SessionError::Unauthenticated.status(), 401);
    assert!(sessions.verify_mutation(&valid).is_ok());
}

#[test]
fn login_revokes_a_presented_session_to_prevent_fixation() {
    let harness = Harness::new();
    let first = harness.login(ReturnRoute::Home).unwrap();
    let first_id = harness
        .authenticate(&first.session_cookie)
        .unwrap()
        .session_id();
    let second = harness
        .login_as(
            ReturnRoute::Home,
            &harness.subject,
            Some(&first.session_cookie),
        )
        .unwrap();
    assert_ne!(first.session_cookie, second.session_cookie);
    assert_eq!(
        harness.authenticate(&first.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );
    assert!(harness.authenticate(&second.session_cookie).is_ok());
    assert!(harness.streams.closed().contains(&first_id));

    // A planted handle never becomes authenticated.
    let planted = random_token();
    let third = harness
        .login_as(ReturnRoute::Home, &harness.subject, Some(&planted))
        .unwrap();
    assert_ne!(third.session_cookie, planted);
    assert_eq!(
        harness.authenticate(&planted).err(),
        Some(SessionError::Unauthenticated)
    );
}

#[test]
fn idle_and_absolute_timeouts_end_sessions() {
    let harness = Harness::new();
    let idle = harness.login(ReturnRoute::Home).unwrap();
    harness.clock.advance(SESSION_IDLE_SECS - 1);
    let id = harness
        .authenticate(&idle.session_cookie)
        .unwrap()
        .session_id();
    harness.clock.advance(SESSION_IDLE_SECS);
    assert_eq!(
        harness.authenticate(&idle.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );
    assert!(harness.streams.closed().contains(&id));

    let busy = harness.login(ReturnRoute::Home).unwrap();
    let mut elapsed = 0;
    while elapsed + 1_700 < SESSION_ABSOLUTE_SECS {
        harness.clock.advance(1_700);
        elapsed += 1_700;
        assert!(harness.authenticate(&busy.session_cookie).is_ok());
    }
    harness.clock.advance(SESSION_ABSOLUTE_SECS - elapsed);
    assert_eq!(
        harness.authenticate(&busy.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );
}

#[test]
fn binding_and_membership_changes_end_sessions() {
    let harness = Harness::new();
    let first = harness.login(ReturnRoute::Home).unwrap();
    let id = harness
        .authenticate(&first.session_cookie)
        .unwrap()
        .session_id();
    harness.store.set_binding_ver(harness.tenant, 2);
    assert_eq!(
        harness.authenticate(&first.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );
    assert!(harness.streams.closed().contains(&id));
    // Restoring the old policy does not restore the session.
    harness.store.set_binding_ver(harness.tenant, 1);
    assert_eq!(
        harness.authenticate(&first.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );

    let second = harness.login(ReturnRoute::Home).unwrap();
    harness.store.put_membership(Membership {
        tenant: harness.tenant,
        actor: harness.actor,
        role: WorkspaceRole::Member,
        status: MemberStatus::Suspended,
    });
    assert_eq!(
        harness.authenticate(&second.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );
}

#[test]
fn duplicate_malformed_or_foreign_host_cookies_fail_closed() {
    let harness = Harness::new();
    let (logged_in, _) = sign_in(&harness);
    let cookie = logged_in.session_cookie.as_str();
    let sessions = harness.rp.sessions();
    let tossed = harness.with_session(
        harness.with_session(harness.get("/api/me"), cookie),
        &random_token(),
    );
    assert_eq!(
        sessions.authenticate(&tossed).err(),
        Some(SessionError::Unauthenticated)
    );
    let combined = harness.get("/api/me").with_header(
        "cookie",
        format!(
            "{SESSION_COOKIE}={cookie}; {SESSION_COOKIE}={}",
            random_token()
        ),
    );
    assert_eq!(
        sessions.authenticate(&combined).err(),
        Some(SessionError::Unauthenticated)
    );
    let oversized = "A".repeat(400);
    for value in ["", "short", "not base64!", oversized.as_str()] {
        assert_eq!(
            harness.authenticate(value).err(),
            Some(SessionError::Unauthenticated),
            "{value}"
        );
    }
    let sibling = RequestHead::new(Method::Get, "/api/me")
        .with_header("host", "us.maktab.qa.hamzalabs.dev")
        .with_header("cookie", format!("{SESSION_COOKIE}={cookie}"));
    assert_eq!(
        sessions.authenticate(&sibling).err(),
        Some(SessionError::Forbidden)
    );
    let forwarded = RequestHead::new(Method::Get, "/api/me")
        .with_header("x-forwarded-host", harness.site().host())
        .with_header("cookie", format!("{SESSION_COOKIE}={cookie}"));
    assert_eq!(
        sessions.authenticate(&forwarded).err(),
        Some(SessionError::Forbidden)
    );

    harness.store.set_unavailable(true);
    assert_eq!(
        harness.authenticate(cookie).err(),
        Some(SessionError::Unavailable)
    );
    assert_eq!(SessionError::Unavailable.status(), 503);
    harness.store.set_unavailable(false);
    assert!(harness.authenticate(cookie).is_ok());
}

#[test]
fn privilege_change_rotates_handle_session_and_csrf() {
    let harness = Harness::new();
    let (logged_in, old_csrf) = sign_in(&harness);
    let sessions = harness.rp.sessions();
    let active = harness.authenticate(&logged_in.session_cookie).unwrap();
    let rotated = sessions
        .rotate(&active, PrivilegeChange::RoleChanged)
        .unwrap()
        .unwrap();
    let new_cookie = rotated.cookie_value.expose().to_owned();
    assert_ne!(new_cookie, logged_in.session_cookie);
    assert_ne!(rotated.record.session_id, active.session_id());
    assert_ne!(rotated.csrf_token.expose(), old_csrf);
    assert_eq!(rotated.record.absolute_until, active.record.absolute_until);
    assert_eq!(validate_set_cookie(&rotated.set_cookie), Ok(()));
    assert!(harness.streams.closed().contains(&active.session_id()));

    assert_eq!(
        harness.authenticate(&logged_in.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );
    assert_eq!(
        sessions
            .verify_mutation(&harness.mutation("/api/x", &new_cookie, &old_csrf))
            .err(),
        Some(SessionError::Forbidden)
    );
    let new_csrf = rotated.csrf_token.expose().to_owned();
    assert!(sessions
        .verify_mutation(&harness.mutation("/api/x", &new_cookie, &new_csrf))
        .is_ok());
    assert_eq!(harness.bootstrap(&new_cookie).csrf_token, new_csrf);
    // The stale handle cannot be rotated again.
    assert_eq!(
        sessions.rotate(&active, PrivilegeChange::RoleChanged).err(),
        Some(SessionError::Unauthenticated)
    );

    // The sealed upstream grant follows the rotated session to logout.
    let response = sessions
        .logout(&harness.mutation(LOGOUT_PATH, &new_cookie, &new_csrf))
        .unwrap();
    assert_eq!(response.status, 303);
    let refresh = harness.idp.issued()[0].refresh_token.clone().unwrap();
    assert_eq!(
        harness.idp.revoked(),
        [(refresh, String::from("refresh_token"))]
    );

    // An organization change ends the session instead of rotating it.
    let (other, _) = sign_in(&harness);
    let current = harness.authenticate(&other.session_cookie).unwrap();
    assert!(sessions
        .rotate(&current, PrivilegeChange::OrganizationChanged)
        .unwrap()
        .is_none());
    assert_eq!(
        harness.authenticate(&other.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );
}

#[test]
fn logout_requires_origin_and_csrf_then_revokes_locally_and_upstream() {
    let harness = Harness::new();
    let (logged_in, csrf) = sign_in(&harness);
    let cookie = logged_in.session_cookie.as_str();
    let id = harness.authenticate(cookie).unwrap().session_id();
    let sessions = harness.rp.sessions();
    let valid = harness.mutation(LOGOUT_PATH, cookie, &csrf);
    for head in [
        without(&valid, "origin"),
        replaced(&valid, "origin", "https://us.maktab.qa.hamzalabs.dev"),
        without(&valid, CSRF_HEADER),
        replaced(&valid, CSRF_HEADER, &random_token()),
    ] {
        assert_eq!(sessions.logout(&head).err(), Some(SessionError::Forbidden));
    }
    assert!(harness.authenticate(cookie).is_ok());
    assert!(harness.idp.revoked().is_empty());

    let response = sessions.logout(&valid).unwrap();
    assert_eq!(response.status, 303);
    assert_eq!(response.get("location"), Some("/"));
    assert_eq!(
        response.get("set-cookie"),
        Some("__Host-maktab_session=; Secure; HttpOnly; Path=/; SameSite=Lax; Max-Age=0")
    );
    assert_no_store(&response);
    assert_eq!(
        harness.authenticate(cookie).err(),
        Some(SessionError::Unauthenticated)
    );
    assert!(harness.streams.closed().contains(&id));
    let refresh = harness.idp.issued()[0].refresh_token.clone().unwrap();
    assert_eq!(
        harness.idp.revoked(),
        [(refresh, String::from("refresh_token"))]
    );
    // The used synchronizer token and cookie are dead.
    assert_eq!(
        sessions.logout(&valid).err(),
        Some(SessionError::Unauthenticated)
    );

    // An access-token-only grant is revoked as an access token.
    harness.idp.issue_refresh_tokens(false);
    let (access_only, access_csrf) = sign_in(&harness);
    sessions
        .logout(&harness.mutation(LOGOUT_PATH, &access_only.session_cookie, &access_csrf))
        .unwrap();
    let issued = harness.idp.issued();
    let access = issued.last().unwrap().access_token.clone();
    assert_eq!(
        harness.idp.revoked().last(),
        Some(&(access, String::from("access_token")))
    );
}

#[test]
fn logout_during_provider_outage_still_ends_the_session() {
    let harness = Harness::new();
    let (first, csrf) = sign_in(&harness);
    harness.idp.set_revoke_outage(true);
    let sessions = harness.rp.sessions();
    let response = sessions
        .logout(&harness.mutation(LOGOUT_PATH, &first.session_cookie, &csrf))
        .unwrap();
    assert_eq!(response.status, 303);
    assert_eq!(harness.idp.revoke_attempts(), MAX_UPSTREAM_REVOKE_ATTEMPTS);
    assert_eq!(
        harness.authenticate(&first.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );
    harness.idp.set_revoke_outage(false);
    assert_eq!(
        harness.authenticate(&first.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );

    // Complete issuer outage with expired discovery metadata.
    let (second, csrf) = sign_in(&harness);
    harness.idp.set_outage(true);
    harness.clock.advance(301);
    let response = sessions
        .logout(&harness.mutation(LOGOUT_PATH, &second.session_cookie, &csrf))
        .unwrap();
    assert_eq!(response.status, 303);
    assert_eq!(
        harness.authenticate(&second.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );
}

#[test]
fn upstream_logout_and_introspection_end_sessions_without_restoring_them() {
    let harness = Harness::new();
    let first = harness.login(ReturnRoute::Home).unwrap();
    let second = harness.login(ReturnRoute::Drive).unwrap();
    let sessions = harness.rp.sessions();
    let unknown = UpstreamSid::new(&random_token()).unwrap();
    assert_eq!(sessions.revoke_upstream_sid(&unknown), Ok(0));
    let sid = UpstreamSid::new(&harness.idp.sid()).unwrap();
    assert_eq!(sessions.revoke_upstream_sid(&sid), Ok(2));
    for cookie in [&first.session_cookie, &second.session_cookie] {
        assert_eq!(
            harness.authenticate(cookie).err(),
            Some(SessionError::Unauthenticated)
        );
    }
    assert_eq!(harness.streams.closed().len(), 2);

    let third = harness.login(ReturnRoute::Home).unwrap();
    let active = harness.authenticate(&third.session_cookie).unwrap();
    assert_eq!(sessions.introspect(&active), Ok(true));
    harness.idp.set_introspect_outage(true);
    assert_eq!(sessions.introspect(&active), Err(SessionError::Unavailable));
    assert!(harness.authenticate(&third.session_cookie).is_ok());
    harness.idp.set_introspect_outage(false);
    harness.idp.set_introspect_active(false);
    assert_eq!(sessions.introspect(&active), Ok(false));
    assert_eq!(
        harness.authenticate(&third.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );
    harness.idp.set_introspect_active(true);
    assert_eq!(
        harness.authenticate(&third.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );
}

#[test]
fn websocket_requires_origin_and_a_single_use_first_frame_ticket() {
    let harness = Harness::new();
    let (logged_in, csrf) = sign_in(&harness);
    let cookie = logged_in.session_cookie.as_str();
    let gate = SocketGate::new(harness.site(), harness.runtime.clone());
    let session = harness
        .rp
        .sessions()
        .verify_mutation(&harness.mutation("/api/socket-ticket", cookie, &csrf))
        .unwrap();
    let ticket = gate.issue_ticket(&session.record).unwrap();
    assert_eq!(ticket.expose().len(), 43);

    let origin = harness.site().origin();
    let upgrade = harness
        .with_session(harness.get("/ws"), cookie)
        .with_header("origin", origin);
    assert_eq!(gate.verify_upgrade(&upgrade), Ok(()));
    let url_ticket = harness
        .get(&format!("/ws?ticket={}", ticket.expose()))
        .with_header("origin", origin);
    assert_eq!(
        gate.verify_upgrade(&url_ticket),
        Err(OriginError::UrlTicket)
    );
    assert_eq!(
        gate.verify_upgrade(&without(&upgrade, "origin")),
        Err(OriginError::MissingOrigin)
    );
    for foreign in [
        "https://evil.example",
        "https://us.maktab.qa.hamzalabs.dev",
        "null",
    ] {
        assert!(gate
            .verify_upgrade(&replaced(&upgrade, "origin", foreign))
            .is_err());
    }
    let mut post = upgrade.clone();
    post.method = Method::Post;
    assert_eq!(gate.verify_upgrade(&post), Err(OriginError::WrongMethod));

    let accepted = gate.accept_first_frame(ticket.expose()).unwrap();
    assert_eq!(accepted.session_id, session.session_id());
    assert_eq!(
        gate.accept_first_frame(ticket.expose()).err(),
        Some(OriginError::InvalidTicket)
    );
    assert_eq!(
        gate.accept_first_frame("hello").err(),
        Some(OriginError::InvalidTicket)
    );
    assert_eq!(
        gate.accept_first_frame(&random_token()).err(),
        Some(OriginError::InvalidTicket)
    );

    let expiring = gate.issue_ticket(&session.record).unwrap();
    harness.clock.advance(SOCKET_TICKET_TTL_SECS + 1);
    assert_eq!(
        gate.accept_first_frame(expiring.expose()).err(),
        Some(OriginError::InvalidTicket)
    );

    let orphaned = gate.issue_ticket(&session.record).unwrap();
    harness
        .rp
        .sessions()
        .logout(&harness.mutation(LOGOUT_PATH, cookie, &csrf))
        .unwrap();
    assert_eq!(
        gate.accept_first_frame(orphaned.expose()).err(),
        Some(OriginError::InvalidTicket)
    );
}

#[test]
fn secrets_never_reach_telemetry() {
    let dir = tempfile::tempdir().unwrap();
    let log_dir = dir.path().join("auth");
    let subscriber = maktab_telemetry::subscriber(TelemetryConfig {
        log_dir: log_dir.clone(),
    })
    .unwrap();
    let harness = Harness::new();
    let mut secrets: Vec<String> = Vec::new();
    tracing::subscriber::with_default(subscriber, || {
        let started = harness.start(ReturnRoute::Drive).unwrap();
        for name in ["state", "nonce", "code_challenge"] {
            secrets.push(started.param(name));
        }
        secrets.push(started.login_cookie.clone());
        let target = harness.idp.authorize(&started.location, &harness.subject);
        let head = harness.callback_head(&target, &started.login_cookie);
        let response = harness.rp.callback(&head).unwrap();
        let cookie = set_cookie_value(&response, SESSION_COOKIE).unwrap();
        let csrf = harness.bootstrap(&cookie).csrf_token;
        // Rejections: replayed callback and a forged nonce.
        assert!(harness.rp.callback(&head).is_err());
        harness
            .idp
            .patch_claim("nonce", Value::from("CANARY-forged-nonce"));
        assert!(harness.login(ReturnRoute::Home).is_err());
        harness.idp.clear_overrides();
        harness.idp.set_revoke_outage(true);
        harness
            .rp
            .sessions()
            .logout(&harness.mutation(LOGOUT_PATH, &cookie, &csrf))
            .unwrap();
        secrets.push(cookie);
        secrets.push(csrf);
    });
    for issued in harness.idp.issued() {
        secrets.push(issued.code);
        secrets.push(issued.access_token);
        secrets.extend(issued.refresh_token);
        let signature = issued.id_token.rsplit('.').next().unwrap().to_owned();
        secrets.push(issued.id_token);
        secrets.push(signature);
    }
    secrets.push(harness.client_secret.clone());
    secrets.push(harness.subject.clone());
    secrets.push(harness.idp.sid());
    secrets.push(String::from("synthetic.user@example.test"));
    secrets.push(String::from("CANARY"));

    let mut output = String::new();
    for entry in fs::read_dir(&log_dir).unwrap() {
        output.push_str(&fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    for secret in &secrets {
        assert!(
            !output.contains(secret.as_str()),
            "telemetry leaked a secret"
        );
    }
    let allowed = [
        "timestamp_ms",
        "level",
        "event",
        "outcome",
        "reason",
        "environment",
        "region",
        "upstream",
        "tenant_id",
        "actor_id",
        "request_id",
        "duration_ms",
        "attempts",
    ];
    let mut events = Vec::new();
    for line in output.lines() {
        let entry: Value = serde_json::from_str(line).unwrap();
        for key in entry.as_object().unwrap().keys() {
            assert!(allowed.contains(&key.as_str()), "unexpected field {key}");
        }
        events.push((
            entry["event"].as_str().unwrap_or_default().to_owned(),
            entry["outcome"].as_str().unwrap_or_default().to_owned(),
            entry["reason"].as_str().unwrap_or_default().to_owned(),
        ));
    }
    let has = |event: &str, outcome: &str, reason: &str| {
        events
            .iter()
            .any(|(e, o, r)| e == event && o == outcome && r == reason)
    };
    assert!(has("auth.start", "started", ""));
    assert!(has("oidc.keys", "refreshed", ""));
    assert!(has("oidc.keys", "accepted", ""));
    assert!(has("auth.callback", "established", ""));
    assert!(has("auth.callback", "rejected", "invalid_transaction"));
    assert!(has("auth.callback", "rejected", "invalid_claims"));
    assert!(has("session.end", "revoked", "logout"));
    assert!(output.contains("\"upstream\":\"failed\""));
}

#[test]
fn identity_migration_forces_rls_and_exact_identity_keys() {
    let sql = maktab_server::IDENTITY_MIGRATION_SQL;
    for table in [
        "org_identity_bindings",
        "identities",
        "org_members",
        "login_tx",
        "web_sessions",
        "socket_tickets",
    ] {
        assert!(sql.contains(&format!("CREATE TABLE {table} (")), "{table}");
        assert!(
            sql.contains(&format!("ALTER TABLE {table} ENABLE ROW LEVEL SECURITY;")),
            "{table}"
        );
        assert!(
            sql.contains(&format!("ALTER TABLE {table} FORCE ROW LEVEL SECURITY;")),
            "{table}"
        );
    }
    assert!(sql.contains("UNIQUE (iss, sub)"));
    assert!(sql.contains("NOBYPASSRLS"));
    assert!(sql.contains("right(iss, 1) <> '/'"));
    let statements: String = sql
        .lines()
        .filter(|line| !line.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n")
        .to_ascii_lowercase();
    assert!(!statements.contains("email"));
    for column in ["refresh_token", "access_token", "id_token", "code_verifier"] {
        assert!(!statements.contains(column), "{column}");
    }
}

#[test]
fn rotate_rejects_stale_binding_mode_switch_suspended_member_and_idle_expiry() {
    // 1. Stale binding_ver must fail closed instead of promoting the session.
    let harness = Harness::new();
    let (logged_in, _) = sign_in(&harness);
    let active = harness.authenticate(&logged_in.session_cookie).unwrap();
    harness.store.put_org(
        harness.org.clone(),
        OrgBinding {
            tenant: harness.tenant,
            region: harness.region,
            environment: harness.environment,
            mode: OrgIdentityMode::DefaultHamzaSso,
            binding_ver: 2,
            enabled: true,
        },
    );
    assert_eq!(
        harness
            .rp
            .sessions()
            .rotate(&active, PrivilegeChange::RoleChanged)
            .err(),
        Some(SessionError::Unauthenticated)
    );
    assert_eq!(
        harness.authenticate(&logged_in.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );

    // 2. Switching mode to KsaLocalOnly without bumping binding_ver must fail closed on both
    // authenticate and rotate.
    let harness = Harness::new();
    let (logged_in, _) = sign_in(&harness);
    let active = harness.authenticate(&logged_in.session_cookie).unwrap();
    harness.store.put_org(
        harness.org.clone(),
        OrgBinding {
            tenant: harness.tenant,
            region: harness.region,
            environment: harness.environment,
            mode: OrgIdentityMode::KsaLocalOnly,
            binding_ver: 1,
            enabled: true,
        },
    );
    assert_eq!(
        harness.authenticate(&logged_in.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );
    assert_eq!(
        harness
            .rp
            .sessions()
            .rotate(&active, PrivilegeChange::RoleChanged)
            .err(),
        Some(SessionError::Unauthenticated)
    );

    // 3. Suspended member cannot rotate a previously fetched ActiveSession.
    let harness = Harness::new();
    let (logged_in, _) = sign_in(&harness);
    let active = harness.authenticate(&logged_in.session_cookie).unwrap();
    harness.store.put_membership(Membership {
        tenant: harness.tenant,
        actor: harness.actor,
        role: WorkspaceRole::Member,
        status: MemberStatus::Suspended,
    });
    assert_eq!(
        harness
            .rp
            .sessions()
            .rotate(&active, PrivilegeChange::RoleChanged)
            .err(),
        Some(SessionError::Unauthenticated)
    );

    // 4. Idle-expired ActiveSession cannot be resurrected by rotate.
    let harness = Harness::new();
    let (logged_in, _) = sign_in(&harness);
    let active = harness.authenticate(&logged_in.session_cookie).unwrap();
    harness.clock.advance(SESSION_IDLE_SECS);
    assert_eq!(
        harness
            .rp
            .sessions()
            .rotate(&active, PrivilegeChange::RoleChanged)
            .err(),
        Some(SessionError::Unauthenticated)
    );
}

#[test]
fn websocket_first_frame_rejects_suspended_member_and_binding_change() {
    // Member suspended between ticket issuance and WebSocket first frame.
    let harness = Harness::new();
    let (logged_in, csrf) = sign_in(&harness);
    let gate = SocketGate::new(harness.site(), harness.runtime.clone());
    let session = harness
        .rp
        .sessions()
        .verify_mutation(&harness.mutation("/api/socket-ticket", &logged_in.session_cookie, &csrf))
        .unwrap();
    let ticket = gate.issue_ticket(&session.record).unwrap();
    harness.store.put_membership(Membership {
        tenant: harness.tenant,
        actor: harness.actor,
        role: WorkspaceRole::Member,
        status: MemberStatus::Suspended,
    });
    assert_eq!(
        gate.accept_first_frame(ticket.expose()).err(),
        Some(OriginError::InvalidTicket)
    );
    assert_eq!(
        harness.authenticate(&logged_in.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );

    // Binding disabled/bumped between ticket issuance and WebSocket first frame.
    let harness = Harness::new();
    let (logged_in, csrf) = sign_in(&harness);
    let gate = SocketGate::new(harness.site(), harness.runtime.clone());
    let session = harness
        .rp
        .sessions()
        .verify_mutation(&harness.mutation("/api/socket-ticket", &logged_in.session_cookie, &csrf))
        .unwrap();
    let ticket = gate.issue_ticket(&session.record).unwrap();
    harness.store.put_org(
        harness.org.clone(),
        OrgBinding {
            tenant: harness.tenant,
            region: harness.region,
            environment: harness.environment,
            mode: OrgIdentityMode::DefaultHamzaSso,
            binding_ver: 2,
            enabled: true,
        },
    );
    assert_eq!(
        gate.accept_first_frame(ticket.expose()).err(),
        Some(OriginError::InvalidTicket)
    );
    assert_eq!(
        harness.authenticate(&logged_in.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );
}

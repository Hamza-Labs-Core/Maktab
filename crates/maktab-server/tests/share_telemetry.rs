//! Dedicated integration binary for S06-02 sharing telemetry.
//!
//! Runs in its own process so the global subscriber is this test's JSON file sink. It
//! drives the real invitation, link and gateway code with canary mailboxes, passcodes and
//! secrets when PostgreSQL is available, then sends hostile fields under the four sharing
//! event names, and verifies that only allowlisted fields and typed codes reach disk.

#![cfg(not(target_arch = "wasm32"))]

#[path = "support/share_db.rs"]
mod share_db;

use maktab_crypto::share::ShareToken;
use maktab_crypto::SecretString;
use maktab_protocol::sharing::{
    CreateInviteRequest, InviteId, LinkAudience, ShareAction, ShareChannel, ShareRole,
};
use maktab_server::drive::share_gateway::{GateRequest, Redemption};
use maktab_telemetry::TelemetryConfig;
use serde_json::Value;
use share_db::{actor, identity, World};
use std::fs;

const MAILBOX_CANARY: &str = "canary-mailbox-5521@example.com";
const VISITOR_CANARY: &str = "canary-visitor-6632@example.com";
const PASSCODE_CANARY: &str = "CANARY-PASSCODE-7741";
const FIELD_CANARY: &str = "CANARY_FIELD_8852";
/// A hostile field value shaped like an address. Its name is deliberately neutral.
const FIELD_CANARY_AT: &str = "canary-field-9963@example.com";

/// Drive the real services. Returns the secrets that must never be logged.
fn real_flow(w: &World) -> Vec<String> {
    let file = w.file(w.root, "قياس.docx");

    // Invitation: created, delivered, refused for the wrong mailbox, then accepted.
    let invite_id = InviteId(w.fresh());
    let request = CreateInviteRequest {
        email: String::from(MAILBOX_CANARY),
        role: ShareRole::Viewer,
        signer: false,
        expires_at: w.now().plus(3600),
    };
    w.try_app(|tx| {
        w.invites
            .create(tx, &w.owner, w.op(), file, invite_id, &request)
    })
    .expect("create invite");
    assert!(w
        .try_app(|tx| w.invites.deliver(tx, invite_id))
        .expect("deliver invite"));
    let mail = w.mailer.take().pop().expect("invitation mail");
    let invite_token = ShareToken::parse(mail.secret.expose()).expect("invite secret");
    let location = w
        .locate(|locator| w.gateway.locate_invite(locator, &invite_token))
        .expect("locator")
        .expect("routable invite");
    let guest = actor(0x9E57);
    assert!(w
        .try_app(|tx| {
            w.invites.accept(
                tx,
                w.op(),
                location,
                &identity(&guest, VISITOR_CANARY),
                &invite_token,
            )
        })
        .is_err());
    w.try_app(|tx| {
        w.invites.accept(
            tx,
            w.op(),
            location,
            &identity(&guest, MAILBOX_CANARY),
            &invite_token,
        )
    })
    .expect("accept invite");

    // Link with a passcode and a one-time code: challenged, rejected, redeemed, checked,
    // revoked and checked again.
    let mut request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    request.passcode = Some(String::from(PASSCODE_CANARY));
    request.otp_required = true;
    let (link_id, token) = w.link(file, &request);
    let location = w.locate_link(&token).expect("routable link");
    let passcode = SecretString::new(PASSCODE_CANARY);
    let mailbox = SecretString::new(VISITOR_CANARY);
    let browser = share_db::browser_nonce();
    let bare = w.gate(&token, &browser);
    let gate = GateRequest {
        passcode: Some(&passcode),
        ..bare
    };
    assert!(w.challenge(location, bare, Some(&mailbox)).is_err());
    let (challenge, code, _) = w
        .challenge(location, gate, Some(&mailbox))
        .expect("challenge");
    let wrong = SecretString::new(if code.expose() == "00000000" {
        "00000001"
    } else {
        "00000000"
    });
    assert!(w
        .redeem(
            location,
            &Redemption {
                gate,
                otp: Some((challenge, &wrong)),
            },
        )
        .granted()
        .is_none());
    let session = w
        .redeem(
            location,
            &Redemption {
                gate,
                otp: Some((challenge, &code)),
            },
        )
        .granted()
        .expect("session");
    let check = |action| {
        w.app(|tx| {
            w.gateway.check(
                tx,
                location,
                session.cookie(),
                file,
                action,
                ShareChannel::Range,
            )
        })
    };
    assert!(check(ShareAction::Range).is_ok());
    assert!(check(ShareAction::Edit).is_err());
    w.try_app(|tx| w.links.revoke(tx, &w.owner, w.op(), file, link_id))
        .expect("revoke");
    assert!(check(ShareAction::Range).is_err());

    vec![
        String::from(token.to_base64url().expose()),
        String::from(invite_token.to_base64url().expose()),
        String::from(session.cookie().to_base64url().expose()),
    ]
}

#[test]
fn share_telemetry_carries_only_decision_epoch_generation_and_channel() {
    let dir = tempfile::tempdir().expect("log directory");
    let log_dir = dir.path().join("share");
    maktab_telemetry::init_telemetry(TelemetryConfig {
        log_dir: log_dir.clone(),
    })
    .expect("telemetry sink");

    let world = World::new("telemetry");
    let secrets = world.as_ref().map(real_flow).unwrap_or_default();
    let with_database = world.is_some();
    drop(world);

    // Hostile fields under the real event names: nothing but typed codes may pass.
    tracing::info!(
        name: "link.redeem",
        region = "eu",
        decision = "redeemed",
        generation = 7u64,
        channel = "api",
        token = FIELD_CANARY,
        email = FIELD_CANARY_AT,
        passcode = FIELD_CANARY,
        code = FIELD_CANARY,
        principal = FIELD_CANARY,
        cookie = FIELD_CANARY,
    );
    tracing::info!(
        name: "gateway.check",
        decision = FIELD_CANARY,
        channel = FIELD_CANARY,
        epoch = 3u64,
        generation = 4u64,
    );
    tracing::info!(
        name: "acl.resolve",
        decision = "signer_only",
        epoch = 9u64,
        subject = FIELD_CANARY,
    );
    tracing::info!(
        name: "invite.accept",
        decision = "identity_mismatch",
        epoch = 0u64,
        channel = "api",
        mailbox = FIELD_CANARY_AT,
    );
    // Sharing codes and the epoch are gated to the exact sharing event names.
    tracing::info!(
        name: "other.event",
        region = "eu",
        decision = "allowed",
        channel = "api",
        epoch = 5u64,
        generation = 6u64,
    );
    tracing::info!(
        name: "link.redeemed",
        decision = "redeemed",
        channel = "api",
        epoch = 5u64,
        generation = 6u64,
    );

    let mut output = String::new();
    for entry in fs::read_dir(&log_dir).expect("log files") {
        output.push_str(&fs::read_to_string(entry.expect("log file").path()).expect("log text"));
    }

    let forbidden = [
        "CANARY",
        "canary",
        "example.com",
        "PASSCODE",
        "telemetry-browser",
    ];
    assert!(forbidden.iter().all(|needle| !output.contains(needle)));
    assert!(secrets.iter().all(|secret| !output.contains(secret)));

    let allowed = [
        "timestamp_ms",
        "level",
        "event",
        "tenant_id",
        "workspace_id",
        "doc_id",
        "region",
        "decision",
        "epoch",
        "generation",
        "channel",
    ];
    const SHARE_EVENTS: [&str; 4] = [
        "acl.resolve",
        "invite.accept",
        "link.redeem",
        "gateway.check",
    ];
    let mut seen = Vec::new();
    for line in output.lines() {
        let entry: Value = serde_json::from_str(line).expect("json line");
        let object = entry.as_object().expect("json object");
        let event = entry["event"].as_str().unwrap_or_default().to_owned();
        let is_share = SHARE_EVENTS.contains(&event.as_str());
        for key in object.keys() {
            if is_share {
                assert!(allowed.contains(&key.as_str()), "unexpected field `{key}`");
            } else {
                assert!(
                    !matches!(key.as_str(), "decision" | "epoch" | "channel"),
                    "`{key}` on a non-sharing event `{event}`"
                );
            }
        }
        seen.push((
            event,
            entry["decision"].as_str().unwrap_or_default().to_owned(),
            entry["channel"].as_str().unwrap_or_default().to_owned(),
            entry["epoch"].as_u64(),
            entry["generation"].as_u64(),
        ));
    }
    let has = |event: &str, decision: &str, channel: &str| {
        seen.iter()
            .any(|(e, d, c, _, _)| e == event && d == decision && c == channel)
    };
    assert!(seen.iter().any(|(e, ..)| e == "other.event"));
    assert!(seen.iter().any(|(e, ..)| e == "link.redeemed"));
    assert!(seen.iter().any(|row| row
        == &(
            "link.redeem".into(),
            "redeemed".into(),
            "api".into(),
            None,
            Some(7)
        )));
    // Untyped values are dropped, the typed counters stay.
    assert!(seen.iter().any(|row| row
        == &(
            "gateway.check".into(),
            String::new(),
            String::new(),
            Some(3),
            Some(4)
        )));
    assert!(seen.iter().any(|row| row
        == &(
            "acl.resolve".into(),
            "signer_only".into(),
            String::new(),
            Some(9),
            None
        )));
    assert!(has("invite.accept", "identity_mismatch", "api"));

    if with_database {
        assert!(has("acl.resolve", "allowed", ""));
        assert!(has("invite.accept", "accepted", "api"));
        assert!(has("link.redeem", "passcode_rejected", "mail"));
        assert!(has("link.redeem", "challenged", "mail"));
        assert!(has("link.redeem", "otp_rejected", "api"));
        assert!(has("link.redeem", "redeemed", "api"));
        assert!(has("gateway.check", "allowed", "range"));
        assert!(has("gateway.check", "forbidden", "range"));
        assert!(has("gateway.check", "revoked", "range"));
        // A granted release names the epoch and generation it was decided at.
        assert!(seen.iter().any(|(e, d, _, epoch, generation)| {
            e == "gateway.check"
                && d == "allowed"
                && epoch.is_some_and(|epoch| epoch > 0)
                && *generation == Some(1)
        }));
    }
}

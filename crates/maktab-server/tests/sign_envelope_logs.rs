#![cfg(not(target_arch = "wasm32"))]

use maktab_crypto::OsRandom;
use maktab_server::sign::envelopes::*;
use uuid::Uuid;

struct NoCustody;
impl Verifier for NoCustody {
    fn verify(&self, _: Scope, _: Proof, _: Hash) -> bool {
        false
    }
}

#[test]
fn transition_codes_survive_redaction_without_recipient_or_invite() {
    let dir = tempfile::tempdir().unwrap();
    let log_dir = dir.path().join("envelope");
    let subscriber = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: log_dir.clone(),
    })
    .unwrap();
    let id = Uuid::from_u128;
    let scope = Scope {
        tenant: id(1),
        workspace: id(2),
        envelope: id(3),
        region: HomeRegion::MeKsa,
    };
    let recipient = id(0xfeed_cafe);
    let mut envelope = Envelope::new(
        Draft {
            scope,
            sender: id(4),
            original: [11; 32],
            terms: [22; 32],
            terms_version: 1,
            expires: 100,
            slots: vec![Slot {
                id: id(5),
                identity: recipient,
                group: 1,
                role: Role::Sign,
                assurance: 1,
                predecessor: None,
            }],
        },
        Policy::default(),
    )
    .unwrap();
    let sender = Context {
        scope,
        actor: id(4),
        sender: true,
        worker: false,
        session: id(6),
        assurance: 1,
        key: id(7),
        expected: 1,
    };
    tracing::subscriber::with_default(subscriber, || {
        envelope
            .apply(sender, Action::Send, || 1, &OsRandom, &NoCustody)
            .unwrap();
        tracing::info!(name:"hook.attempt",class=2_u64,attempt=1_u64,url="CANARY-PRIVATE",secret="CANARY-PRIVATE");
        tracing::info!(name:"bulk.preview",cell="CANARY-PRIVATE",path="CANARY-PRIVATE");
        tracing::info!(name:"delivery.dispatch",outcome="ok",email="CANARY-PRIVATE",phone="CANARY-PRIVATE",card="CANARY-PRIVATE",subject="CANARY-PRIVATE",bytes="CANARY-PRIVATE");
        tracing::info!(name:"idv.result",outcome="ok",email="CANARY-PRIVATE",phone="CANARY-PRIVATE",card="CANARY-PRIVATE",subject="CANARY-PRIVATE",bytes="CANARY-PRIVATE");
        tracing::info!(name:"payment.reconcile",outcome="ok",email="CANARY-PRIVATE",phone="CANARY-PRIVATE",card="CANARY-PRIVATE",subject="CANARY-PRIVATE",bytes="CANARY-PRIVATE");
        tracing::info!(name:"witness.bind",outcome="ok",email="CANARY-PRIVATE",phone="CANARY-PRIVATE",card="CANARY-PRIVATE",subject="CANARY-PRIVATE",bytes="CANARY-PRIVATE");
        tracing::info!(name:"bareed.verify",outcome="ok",email="CANARY-PRIVATE",phone="CANARY-PRIVATE",card="CANARY-PRIVATE",subject="CANARY-PRIVATE",bytes="CANARY-PRIVATE");
        tracing::info!(name:"guest.confirm",locale="ar",version=4_u64,answer="CANARY-PRIVATE",url="CANARY-PRIVATE");
        tracing::info!(name:"env.transition",prior="CANARY-PRIVATE",next="CANARY-PRIVATE",token="CANARY-PRIVATE");
    });
    let mut logs = String::new();
    for entry in std::fs::read_dir(log_dir).unwrap() {
        logs.push_str(&std::fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    assert!(logs.contains("env.transition") && logs.contains("draft") && logs.contains("sent"));
    for name in [
        "guest.confirm",
        "bulk.preview",
        "hook.attempt",
        "delivery.dispatch",
        "idv.result",
        "payment.reconcile",
        "witness.bind",
        "bareed.verify",
    ] {
        assert!(logs.contains(name));
    }
    assert!(!logs.contains("CANARY-PRIVATE"));
    assert!(!logs.contains(&recipient.to_string()));
    let token = envelope.invitation(id(5)).unwrap();
    assert!(!logs.contains(&maktab_crypto::secret::base64url_encode(token.expose())));
    assert!(!logs.contains(&"0b".repeat(32)));
}

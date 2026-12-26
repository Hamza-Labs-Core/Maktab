#![cfg(not(target_arch = "wasm32"))]
use maktab_protocol::sign::automation::{Dispatch, Embedded, MaskedRow, Preview, RowError};
use maktab_server::sign::{
    automation::{landing, pending},
    envelopes::{
        automation::{command, selection, Grant},
        Error,
    },
};
use uuid::Uuid;
fn binding(origin: &str) -> Embedded {
    Embedded {
        envelope: Uuid::from_u128(1),
        slot: Uuid::from_u128(2),
        origin: origin.into(),
        nonce: Uuid::from_u128(3),
    }
}
#[test]
fn launch_once() {
    let origin = "https://parent.example";
    let audience = Uuid::from_u128(4);
    let grant = || Grant {
        scoped: true,
        binding: binding(origin),
        audience,
    };
    let issue = |s: &str| grant().issue(binding(s), 10, &maktab_crypto::OsRandom);
    assert!(issue("https://parent.example.evil").is_err());
    let (mut launch, code) = issue(origin).unwrap();
    assert!(launch
        .csp()
        .contains("frame-ancestors https://parent.example;"));
    let nonce = binding(origin).nonce;
    assert!(launch
        .redeem(&code, origin, Uuid::nil(), audience, 11)
        .is_err());
    assert!(launch.redeem(&code, origin, nonce, audience, 11).is_ok());
    assert_eq!(
        launch.redeem(&code, origin, nonce, audience, 11),
        Err(Error::Forbidden)
    );
    let (mut launch, code) = issue(origin).unwrap();
    assert!(launch.redeem(&code, origin, nonce, audience, 70).is_err());
}
#[test]
fn selected_only() {
    let job = Uuid::from_u128(1);
    let p = Preview {
        job,
        preview_sha: [1; 32],
        valid: 1,
        invalid: 1,
        rows: vec![
            MaskedRow {
                row: 2,
                target: "***".into(),
                error: None,
            },
            MaskedRow {
                row: 3,
                target: "***".into(),
                error: Some(RowError::Duplicate),
            },
        ],
    };
    for rows in [vec![], vec![2, 2], vec![3], vec![4]] {
        assert!(selection(
            &p,
            &Dispatch {
                rows,
                preview_sha: [1; 32]
            }
        )
        .is_err());
    }
    assert_ne!(command(job, 2), command(job, 3));
    assert!(selection(
        &p,
        &Dispatch {
            rows: vec![2],
            preview_sha: [1; 32]
        }
    )
    .is_ok());
}
#[test]
fn anonymous() {
    let slug = Uuid::from_u128(42).to_string();
    let (h, page) = landing(&format!("/forms/{slug}")).unwrap();
    assert_eq!(h.get("Cache-Control"), Some("private, no-store"));
    assert!(!page.contains(&slug));
    assert_eq!(pending().1, r#"{"status":"pending"}"#);
}

#[test]
fn publication_pins_source_and_allocates_fresh_envelopes() {
    use maktab_sign_service::{
        automation::{Instance, Manifest},
        Context, Draft, Hash, HomeRegion, Policy, Proof, Role, Scope, Slot, Verifier,
    };
    struct Deny;
    impl Verifier for Deny {
        fn verify(&self, _: Scope, _: Proof, _: Hash) -> bool {
            false
        }
    }
    let id = Uuid::from_u128;
    let scope = Scope {
        tenant: id(1),
        workspace: id(2),
        envelope: id(3),
        region: HomeRegion::Eu,
    };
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
    let mut manifest = Manifest {
        source: id(9),
        pages: vec![id(10)],
        fields: vec![],
        en: "Review".into(),
        ar: "مراجعة".into(),
        draft: Draft {
            scope,
            sender: id(4),
            original: [11; 32],
            terms: [22; 32],
            terms_version: 1,
            expires: 100,
            slots: vec![Slot {
                id: id(5),
                identity: id(8),
                group: 1,
                role: Role::Sign,
                assurance: 1,
                predecessor: None,
            }],
        },
    };
    let published = manifest.publish(sender, 1, Policy::default()).unwrap();
    manifest.draft.original = [12; 32];
    let roles = std::collections::BTreeMap::from([(id(5), id(11))]);
    let send = |n, source_hash| {
        published.send(
            Instance {
                actor: Context {
                    scope: Scope {
                        envelope: id(n),
                        ..scope
                    },
                    ..sender
                },
                roles: &roles,
                source_hash,
                pages: &manifest.pages,
                now: 1,
            },
            &maktab_crypto::OsRandom,
            &Deny,
        )
    };
    assert!(send(12, manifest.draft.original).is_err());
    let a = send(12, [11; 32]).unwrap();
    let b = send(13, [11; 32]).unwrap();
    assert_ne!(
        a.invitation(id(5)).unwrap().expose(),
        b.invitation(id(5)).unwrap().expose()
    );
    assert_eq!(a.events().len(), 1);
}

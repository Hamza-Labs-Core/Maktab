use super::*;
mod integrations;
use maktab_crypto::CryptoError;
use std::sync::atomic::{AtomicU8, Ordering};

struct Fixture(AtomicU8);
impl SecureRandom for Fixture {
    fn generate(&self, len: usize) -> Result<Vec<u8>, CryptoError> {
        Ok(vec![self.0.fetch_add(1, Ordering::Relaxed); len])
    }
}
impl Verifier for Fixture {
    fn verify(&self, _scope: Scope, input: Proof, output: Hash) -> bool {
        match input {
            Proof::Revision { .. } => output == [3; 32],
            Proof::Agreement { .. } => output == [4; 32],
            Proof::Certificate { .. } => output == [5; 32],
        }
    }
}
fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}
fn slot(n: u128, group: u16, role: Role) -> Slot {
    Slot {
        id: id(n),
        identity: id(n + 10),
        group,
        role,
        assurance: 2,
        predecessor: None,
    }
}
fn draft() -> Draft {
    Draft {
        scope: Scope {
            tenant: id(102),
            workspace: id(100),
            envelope: id(101),
            region: HomeRegion::MeKsa,
        },
        sender: id(10),
        original: [1; 32],
        terms: [2; 32],
        terms_version: 1,
        expires: 100,
        slots: vec![
            slot(1, 1, Role::Sign),
            slot(2, 1, Role::Approve),
            slot(3, 2, Role::Approve),
            slot(4, 1, Role::Copy),
        ],
    }
}
fn env() -> Envelope {
    Envelope::new(draft(), Policy::default()).unwrap()
}
fn ctx(e: &Envelope, n: u128) -> Context {
    Context {
        scope: e.scope(),
        actor: id(n + 10),
        session: id(n + 20),
        assurance: 2,
        sender: n == 0,
        worker: n == 9,
        key: id(e.version() as u128 + 900),
        expected: e.version(),
    }
}
static HOST: Fixture = Fixture(AtomicU8::new(1));
fn run(e: &mut Envelope, n: u128, a: Action) -> Result<Receipt, Error> {
    e.apply(ctx(e, n), a, || 10, &HOST, &HOST)
}
fn open(e: &mut Envelope, n: u128) {
    let token = e.invitation(id(n)).unwrap().clone();
    run(e, n, Action::Open(id(n), token)).unwrap();
}
fn consent(e: &mut Envelope, n: u128) {
    let c = Consent {
        locale: Locale::Ar,
        version: 1,
        terms: [2; 32],
        reviewed: e.head(),
        fields: [7; 32],
        evidence: None,
    };
    run(e, n, Action::Consent(id(n), c)).unwrap();
}
#[test]
fn parallel_then_sequential_and_independent_publication() {
    let mut e = env();
    run(&mut e, 0, Action::Send).unwrap();
    assert!(e.invitation(id(3)).is_none() && e.invitation(id(4)).is_none());
    open(&mut e, 1);
    open(&mut e, 2);
    assert!(run(&mut e, 2, Action::Approve(id(2))).is_err());
    consent(&mut e, 2);
    run(&mut e, 2, Action::Approve(id(2))).unwrap();
    assert_eq!(e.head(), [1; 32]);
    assert!(e.invitation(id(3)).is_none());
    consent(&mut e, 1);
    let lease = run(&mut e, 1, Action::Claim(id(1))).unwrap().lease.unwrap();
    assert!(run(&mut e, 1, Action::Commit(lease, [8; 32])).is_err());
    run(&mut e, 1, Action::Commit(lease, [3; 32])).unwrap();
    open(&mut e, 3);
    consent(&mut e, 3);
    run(&mut e, 3, Action::Approve(id(3))).unwrap();
    assert_eq!(e.state(), State::Finalizing);
    assert!(e.download(ctx(&e, 4)).is_none());
    run(&mut e, 9, Action::Seal([4; 32])).unwrap();
    let cert = e.certificate().unwrap();
    let rendered = cert.render();
    assert!(
        rendered.contains("شهادة إتمام التوقيع") && rendered.contains("Certificate of Completion")
    );
    assert!(cert.verify(e.events(), [4; 32]));
    assert!(!cert.verify(e.events(), [9; 32]));
    assert!(run(&mut e, 9, Action::Publish([8; 32])).is_err());
    let worker = ctx(&e, 9);
    e.apply(worker, Action::Publish([5; 32]), || 200, &HOST, &HOST)
        .unwrap();
    assert_eq!(e.download(ctx(&e, 4)), Some(([4; 32], [5; 32])));
    assert!(e.download(ctx(&e, 8)).is_none());
    assert!(run(&mut e, 0, Action::EmergencyVoid).is_err());
    let mut events = e.events().to_vec();
    let root = e.anchor();
    assert!(audit::verify(&events, root));
    events.pop();
    assert!(!audit::verify(&events, root));
    events[0].body.actor = id(999);
    assert!(!audit::verify(&events, cert.cutoff));
}
#[test]
fn replay_scope_version_rotation_and_deadline() {
    let mut e = env();
    let sender = ctx(&e, 0);
    let first = run(&mut e, 0, Action::Send).unwrap();
    assert_eq!(
        e.apply(sender, Action::Send, || 11, &HOST, &HOST),
        Ok(first)
    );
    assert_eq!(
        e.apply(sender, Action::Void, || 11, &HOST, &HOST),
        Err(Error::Conflict)
    );
    let old = e.invitation(id(1)).unwrap().clone();
    run(&mut e, 0, Action::Resend(id(1))).unwrap();
    assert!(run(&mut e, 1, Action::Open(id(1), old)).is_err());
    let fresh = e.invitation(id(1)).unwrap().clone();
    assert!(run(&mut e, 2, Action::Open(id(1), fresh.clone())).is_err());
    open(&mut e, 1);
    assert!(run(&mut e, 1, Action::Open(id(1), fresh)).is_err());
    let mut c = ctx(&e, 1);
    c.scope.workspace = id(0);
    assert_eq!(
        e.apply(c, Action::Decline(id(1)), || 100, &HOST, &HOST),
        Err(Error::Forbidden)
    );
    assert_eq!(e.state(), State::Delivered);
    let c = ctx(&e, 1);
    assert_eq!(
        e.apply(c, Action::Decline(id(1)), || 100, &HOST, &HOST)
            .unwrap()
            .state,
        State::Expired
    );
    assert!(run(&mut e, 0, Action::Void).is_err());
}
#[test]
fn revoke_in_flight_and_preserve_terminal_history() {
    let mut e = env();
    run(&mut e, 0, Action::Send).unwrap();
    open(&mut e, 1);
    consent(&mut e, 1);
    let lease = run(&mut e, 1, Action::Claim(id(1))).unwrap().lease.unwrap();
    assert!(run(&mut e, 0, Action::Reassign(id(1), id(18), 1)).is_err());
    run(&mut e, 0, Action::Reassign(id(1), id(18), 2)).unwrap();
    assert!(run(&mut e, 1, Action::Commit(lease, [3; 32])).is_err());
    open(&mut e, 2);
    run(&mut e, 2, Action::Decline(id(2))).unwrap();
    let root = e.anchor();
    assert!(e.invitation(id(1)).is_none());
    assert!(run(&mut e, 0, Action::Send).is_err());
    assert_eq!(root, e.anchor());
    assert_eq!(e.state(), State::Declined);
}
#[test]
fn witness_requires_enabled_distinct_earlier_signer() {
    let mut d = draft();
    d.slots[2].role = Role::Witness;
    d.slots[2].predecessor = Some(id(1));
    assert!(Envelope::new(d.clone(), Policy::default()).is_err());
    let policy = Policy {
        witness: true,
        ..Policy::default()
    };
    assert!(Envelope::new(d.clone(), policy).is_ok());
    d.slots[2].identity = id(11);
    assert!(Envelope::new(d, policy).is_err());
}

#[test]
fn parallel_signers_must_review_again_after_head_change() {
    let mut d = draft();
    d.slots[1].role = Role::Sign;
    let mut e = Envelope::new(d, Policy::default()).unwrap();
    run(&mut e, 0, Action::Send).unwrap();
    for n in [1, 2] {
        open(&mut e, n);
        consent(&mut e, n);
    }
    let stale = ctx(&e, 2);
    let l = run(&mut e, 1, Action::Claim(id(1))).unwrap().lease.unwrap();
    assert_eq!(
        e.apply(stale, Action::Claim(id(2)), || 10, &HOST, &HOST),
        Err(Error::Stale)
    );
    assert_eq!(run(&mut e, 2, Action::Claim(id(2))), Err(Error::Busy));
    run(&mut e, 1, Action::Commit(l, [3; 32])).unwrap();
    assert_eq!(run(&mut e, 2, Action::Claim(id(2))), Err(Error::Transition));
    consent(&mut e, 2);
    let new = run(&mut e, 2, Action::Claim(id(2))).unwrap().lease.unwrap();
    assert_eq!(new.base, [3; 32]);
    assert!(new.fence > l.fence);
    run(&mut e, 0, Action::Void).unwrap();
    assert!(run(&mut e, 2, Action::Commit(new, [6; 32])).is_err());
    assert_eq!(e.head(), [3; 32]);
    assert!(e.download(ctx(&e, 0)).is_none());
}

#[test]
fn emergency_void_blocks_even_verified_agreement() {
    let mut d = draft();
    d.slots = vec![slot(1, 1, Role::Approve)];
    let mut e = Envelope::new(d, Policy::default()).unwrap();
    run(&mut e, 0, Action::Send).unwrap();
    open(&mut e, 1);
    consent(&mut e, 1);
    run(&mut e, 1, Action::Approve(id(1))).unwrap();
    assert!(run(&mut e, 0, Action::Void).is_err());
    assert!(run(&mut e, 0, Action::Seal([4; 32])).is_err());
    run(&mut e, 9, Action::Seal([4; 32])).unwrap();
    run(&mut e, 0, Action::EmergencyVoid).unwrap();
    assert!(e.certificate().is_none());
    assert!(run(&mut e, 9, Action::Publish([5; 32])).is_err());
    assert_eq!(e.state(), State::Voided);
}

#[test]
fn failed_group_release_is_atomic() {
    struct Broken(AtomicU8);
    impl SecureRandom for Broken {
        fn generate(&self, len: usize) -> Result<Vec<u8>, CryptoError> {
            if self.0.fetch_add(1, Ordering::Relaxed) == 0 {
                Ok(vec![1; len])
            } else {
                Err(CryptoError::Random)
            }
        }
    }
    let mut e = env();
    let sender = ctx(&e, 0);
    assert_eq!(
        e.apply(sender, Action::Send, || 1, &Broken(AtomicU8::new(0)), &HOST),
        Err(Error::Entropy)
    );
    assert_eq!(e.state(), State::Draft);
    assert!(e.events().is_empty() && e.invitation(id(1)).is_none());
    run(&mut e, 0, Action::Send).unwrap();
}

#[test]
fn session_and_region_are_bound_and_disabled_routes_fail_closed() {
    let mut d = draft();
    d.slots[0].role = Role::InPerson;
    let mut e = Envelope::new(d, Policy::default()).unwrap();
    run(&mut e, 0, Action::Send).unwrap();
    let mut c = ctx(&e, 1);
    c.sender = true;
    let link = e.invitation(id(1)).unwrap().clone();
    assert_eq!(
        e.apply(c, Action::Open(id(1), link), || 10, &HOST, &HOST),
        Err(Error::Forbidden)
    );
    open(&mut e, 1);
    let mut c = ctx(&e, 1);
    c.session = id(991);
    assert_eq!(
        e.apply(c, Action::Decline(id(1)), || 10, &HOST, &HOST),
        Err(Error::Forbidden)
    );
    let mut c = ctx(&e, 0);
    c.scope.region = HomeRegion::Ae;
    assert_eq!(
        e.apply(c, Action::Void, || 10, &HOST, &HOST),
        Err(Error::Forbidden)
    );
    let mut d = draft();
    d.slots[2].role = Role::Notary;
    assert!(Envelope::new(d, Policy::default()).is_err());
}

#[test]
fn every_terminal_state_rejects_all_commands() {
    let mut e = env();
    run(&mut e, 0, Action::Send).unwrap();
    open(&mut e, 1);
    consent(&mut e, 1);
    let lease = run(&mut e, 1, Action::Claim(id(1))).unwrap().lease.unwrap();
    let consent = e.progress[0].consent.unwrap();
    let token = e.invitation(id(2)).unwrap().clone();
    let anchor = e.anchor();
    for state in [
        State::Completed,
        State::Voided,
        State::Declined,
        State::Expired,
    ] {
        e.state = state;
        for (actor, action) in [
            (0, Action::Send),
            (0, Action::Resend(id(1))),
            (0, Action::Reassign(id(1), id(17), 2)),
            (2, Action::Open(id(2), token.clone())),
            (1, Action::Consent(id(1), consent)),
            (1, Action::Approve(id(1))),
            (1, Action::Claim(id(1))),
            (1, Action::Commit(lease, [3; 32])),
            (1, Action::Decline(id(1))),
            (0, Action::Void),
            (0, Action::EmergencyVoid),
            (9, Action::Expire),
            (9, Action::Seal([4; 32])),
            (9, Action::Publish([5; 32])),
        ] {
            assert_eq!(run(&mut e, actor, action), Err(Error::Transition));
            assert_eq!(e.state(), state);
            assert_eq!(e.anchor(), anchor);
        }
    }
}

#[test]
fn canonical_audit_input_sorts_nested_keys_and_uses_zero_genesis() {
    let value = serde_json::json!({"z":0,"a":[{"y":1,"b":true}]});
    assert_eq!(
        audit::canonical(&value),
        br#"{"a":[{"b":true,"y":1}],"z":0}"#
    );
    let mut e = env();
    run(&mut e, 0, Action::Send).unwrap();
    let event = &e.events()[0];
    let mut input = b"sign-event-v1".to_vec();
    input.extend_from_slice(&[0; 32]);
    input.extend(audit::canonical(&event.body));
    assert_eq!(event.digest, sha256(&input));
}

use maktab_protocol::sign::fields::{Answers, Field, Kind as FieldKind, Rect, Value};
impl fields::Renderer for Fixture {
    fn settled(&self, _: Scope, _: &Field) -> Option<Hash> {
        None
    }
    fn render(&self, _: Scope, _: Consent, _: &[Field], values: &Answers) -> Result<Hash, Error> {
        assert_eq!(values.len(), 1);
        Ok([9; 32])
    }
}
fn signature() -> Field {
    Field {
        id: id(40),
        role: id(1),
        page_slot: id(50),
        rect_ppm: Rect([100, 100, 500, 500]),
        kind: FieldKind::Signature,
        required: true,
        visible_if: None,
        required_if: None,
    }
}
#[test]
fn plan_freezes_at_send_and_consent_cannot_be_forged() {
    let mut e = env();
    let c = Context {
        expected: 0,
        ..ctx(&e, 0)
    };
    assert_eq!(
        e.replace_fields(c, &[id(50)], vec![signature()], true),
        Ok(1)
    );
    assert_eq!(
        e.replace_fields(c, &[id(50)], vec![signature()], true),
        Ok(1)
    );
    assert_eq!(
        e.replace_fields(c, &[id(50)], vec![], true),
        Err(Error::Conflict)
    );
    assert_eq!(run(&mut e, 0, Action::Send), Err(Error::Stale));
    run(&mut e, 0, Action::SendPlan(1)).unwrap();
    assert_eq!(
        e.replace_fields(
            Context {
                expected: 1,
                key: id(888),
                ..c
            },
            &[id(50)],
            vec![],
            true
        ),
        Err(Error::Stale)
    );
    open(&mut e, 1);
    let signer = ctx(&e, 1);
    let answers = Answers::from([(id(40), Value::Text("مُ١2".into()))]);
    assert!(e
        .freeze(signer, id(1), Locale::Ar, &Answers::new(), 11, &HOST)
        .is_err());
    assert!(e
        .freeze(signer, id(2), Locale::Ar, &answers, 11, &HOST)
        .is_err());
    let consent = e
        .freeze(signer, id(1), Locale::Ar, &answers, 11, &HOST)
        .unwrap();
    let forged = Consent {
        fields: [7; 32],
        ..consent
    };
    assert_eq!(
        run(&mut e, 1, Action::Consent(id(1), forged)),
        Err(Error::Invalid)
    );
    run(&mut e, 1, Action::Consent(id(1), consent)).unwrap();
    let lease = run(&mut e, 1, Action::Claim(id(1))).unwrap().lease.unwrap();
    run(&mut e, 1, Action::Commit(lease, [3; 32])).unwrap();
    assert!(e.review_fields(signer, id(1), 11).is_err());
}
#[test]
fn guest_grant_is_single_use_and_resend_invalidates_session() {
    use guest::*;
    use maktab_crypto::secret::{KeyPurpose, RegionalKey};
    let mut e = env();
    run(&mut e, 0, Action::Send).unwrap();
    let c = ctx(&e, 1);
    let key = RegionalKey::derive(
        e.scope().region,
        KeyPurpose::ShareInviteToken,
        &SecretBytes::new(vec![8; 32]),
    )
    .unwrap();
    let host = GuestHost {
        origin: "https://example.test",
        key: &key,
        random: &HOST,
        verifier: &HOST,
    };
    let token = e.invitation(id(1)).unwrap().clone();
    let grant = Grant::issue(&e, id(1), &key, 10).unwrap();
    let csrf = SecretBytes::new(vec![1; 32]);
    let post = || Post {
        origin: host.origin,
        csrf: csrf.expose(),
        expected_csrf: &csrf,
    };
    for bad in [
        Post {
            origin: "https://bad.test",
            ..post()
        },
        Post {
            csrf: &[],
            ..post()
        },
    ] {
        assert!(host
            .redeem(&mut e, c, bad, &grant, token.clone(), 10)
            .is_err());
    }
    assert!(host
        .redeem(&mut e, c, post(), &grant, token.clone(), 100)
        .is_err());
    assert_eq!(e.state(), State::Sent);
    let session = host
        .redeem(&mut e, c, post(), &grant, token.clone(), 10)
        .unwrap();
    assert!(session
        .cookie()
        .expose()
        .contains("Secure; HttpOnly; SameSite=Strict"));
    assert!(host.redeem(&mut e, c, post(), &grant, token, 10).is_err());
    assert_eq!(e.events().len(), 2);
    let command = Submission {
        key: id(88),
        expected: e.version(),
        confirmed: false,
        online: true,
        independent_mfa: false,
        decision: Decision::Decline,
    };
    assert_eq!(
        session.submit(&host, &mut e, post(), command, 10),
        Err(Error::Forbidden)
    );
    run(&mut e, 0, Action::Resend(id(1))).unwrap();
    assert!(session.context(&e, 10, id(88), e.version()).is_err());
}

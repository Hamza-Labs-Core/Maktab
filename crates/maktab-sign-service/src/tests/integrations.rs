use super::*;
use crate::integrations::*;
use maktab_protocol::sign::integration::*;

fn route(e: &Envelope, purpose: Purpose) -> Route {
    Route {
        scope: e.scope(),
        adapter: id(500),
        merchant: id(501),
        purpose,
        enabled: true,
        domestic: true,
    }
}
#[test]
fn approval_is_specific_and_covers_the_entire_path() {
    for region in [HomeRegion::MeKsa, HomeRegion::Ae] {
        let mut d = draft();
        d.scope.region = region;
        let e = Envelope::new(d, Policy::default()).unwrap();
        for purpose in [
            Purpose::Delivery(Channel::Whatsapp),
            Purpose::Idv,
            Purpose::Payment,
            Purpose::Telemetry,
        ] {
            let mut r = route(&e, purpose);
            assert!(r.permits(e.scope(), purpose));
            assert!(!r.permits(e.scope(), Purpose::Delivery(Channel::Sms)));
            r.domestic = false;
            assert!(!r.permits(e.scope(), purpose));
            r.domestic = true;
            r.scope.workspace = id(444);
            assert!(!r.permits(e.scope(), purpose));
        }
    }
}
#[test]
fn execution_rechecks_every_delivery_condition() {
    let ok = Permission {
        consented: true,
        destination: true,
        approved_template: true,
        quiet: false,
        limited: false,
    };
    assert!(ok.allowed());
    for denied in [
        Permission {
            consented: false,
            ..ok
        },
        Permission {
            destination: false,
            ..ok
        },
        Permission {
            approved_template: false,
            ..ok
        },
        Permission { quiet: true, ..ok },
        Permission {
            limited: true,
            ..ok
        },
    ] {
        assert!(!denied.allowed());
    }
}
fn active(rules: Requirements) -> Envelope {
    let mut e = env();
    e.require(id(1), rules).unwrap();
    run(&mut e, 0, Action::Send).unwrap();
    open(&mut e, 1);
    e
}
#[test]
fn authorization_is_not_capture_and_late_collection_needs_review() {
    let fee = Fee {
        field: id(42),
        minor: 1200,
        currency: *b"SAR",
    };
    let mut e = active(Requirements {
        fee: Some(fee),
        ..Default::default()
    });
    let c = ctx(&e, 1);
    let r = route(&e, Purpose::Payment);
    let op = e
        .begin(
            c,
            Command::Checkout {
                field: fee.field,
                terms_version: 1,
            },
            r,
            10,
            &HOST,
        )
        .unwrap();
    consent(&mut e, 1);
    assert!(run(&mut e, 1, Action::Claim(id(1))).is_err());
    let mut cb = Callback {
        intent: op,
        event: id(400),
        at: 11,
        result: Outcome::Authorized,
    };
    for bad in [
        Intent {
            merchant: id(90),
            ..op
        },
        Intent {
            fee: Some(Fee { minor: 1, ..fee }),
            ..op
        },
        Intent {
            fee: Some(Fee {
                currency: *b"USD",
                ..fee
            }),
            ..op
        },
    ] {
        assert!(e.receive(Callback { intent: bad, ..cb }, 11).is_err());
    }
    assert_eq!(e.receive(cb, 11), Ok(true));
    assert_eq!(e.receive(cb, 11), Ok(false));
    assert_eq!(e.notices().len(), 1);
    assert!(run(&mut e, 1, Action::Claim(id(1))).is_err());
    run(&mut e, 0, Action::Void).unwrap();
    cb.event = id(401);
    cb.result = Outcome::Captured(id(700));
    assert_eq!(e.receive(cb, 12), Ok(true));
    assert_eq!(e.status(op.id), Some(Status::RefundReview));
    assert_eq!(
        e.receive(
            Callback {
                event: id(402),
                ..cb
            },
            12
        ),
        Ok(false)
    );
    let refund = Callback {
        event: id(403),
        result: Outcome::Refunded,
        ..cb
    };
    assert_eq!(e.receive(refund, 12), Ok(true));
    assert_eq!(e.receive(refund, 12), Ok(false));
    assert_eq!(e.status(op.id), Some(Status::Refunded));
}
#[test]
fn idv_cannot_replace_national_identity() {
    let mut e = active(Requirements {
        idv: true,
        national_eid: true,
        ..Default::default()
    });
    let c = ctx(&e, 1);
    let r = route(&e, Purpose::Idv);
    let cmd = Command::Challenge {
        slot: id(1),
        document: Document::Iqama,
        consent: None,
    };

    assert!(e.begin(c, cmd, r, 10, &HOST).is_err());
    let cmd = Command::Challenge {
        slot: id(1),
        document: Document::Iqama,
        consent: Some(Privacy::ArabicEnglishV1),
    };
    let op = e.begin(c, cmd, r, 10, &HOST).unwrap();
    let cb = Callback {
        intent: op,
        event: id(400),
        at: 11,
        result: Outcome::Matched {
            evidence: id(600),
            live: true,
            holder: true,
            valid: true,
        },
    };
    assert!(e
        .receive(
            Callback {
                intent: Intent {
                    nonce: [0; 32],
                    ..op
                },
                ..cb
            },
            11
        )
        .is_err());
    assert!(e.receive(cb, 101).is_err());
    assert_eq!(e.receive(cb, 11), Ok(true));
    assert_eq!(e.deletion_deadline(op.id), Some(86411));
    assert!(e.purge_due(86410).is_empty());
    assert_eq!(e.purge_due(86411), vec![id(600)]);
    assert!(e.purge_due(86411).is_empty());
    consent(&mut e, 1);
    assert!(run(&mut e, 1, Action::Claim(id(1))).is_err());
}

#[test]
fn notary_must_be_distinct_licensed_and_bound_to_signed_head() {
    let mut d = draft();
    d.slots = vec![
        slot(1, 1, Role::Sign),
        Slot {
            predecessor: Some(id(1)),
            ..slot(3, 2, Role::Notary)
        },
    ];
    let mut e = Envelope::new(
        d,
        Policy {
            notary: true,
            ..Default::default()
        },
    )
    .unwrap();
    run(&mut e, 0, Action::Send).unwrap();
    open(&mut e, 1);
    consent(&mut e, 1);
    let l = run(&mut e, 1, Action::Claim(id(1))).unwrap().lease.unwrap();
    run(&mut e, 1, Action::Commit(l, [3; 32])).unwrap();
    let subject = e.anchor();
    open(&mut e, 3);
    let c = ctx(&e, 3);
    let cmd = Command::Attest {
        slot: id(3),
        subject_seq: subject.seq,
        subject_digest: subject.digest,
        revision: e.head(),
    };
    let proof = Ceremony {
        scope: e.scope(),
        slot: id(3),
        session: c.session,
        generation: e.progress[1].generation,
        subject_seq: subject.seq,
        subject_digest: subject.digest,
        revision: e.head(),
        subject_person: id(110),
        witness_person: id(111),
        evidence: id(41),
        issued: 10,
        live: true,
        licensed: true,
    };
    for bad in [
        Ceremony {
            licensed: false,
            ..proof
        },
        Ceremony {
            live: false,
            ..proof
        },
        Ceremony {
            witness_person: proof.subject_person,
            ..proof
        },
        Ceremony {
            revision: [9; 32],
            ..proof
        },
        Ceremony {
            subject_digest: [9; 32],
            ..proof
        },
    ] {
        assert_eq!(e.attest(c, cmd, bad, 10), Err(Error::Verification));
    }
    e.attest(c, cmd, proof, 10).unwrap();
    let data = Consent {
        locale: Locale::En,
        version: 1,
        terms: [2; 32],
        reviewed: e.head(),
        fields: [8; 32],
        evidence: e.witness_digest(id(3)),
    };
    run(&mut e, 3, Action::Consent(id(3), data)).unwrap();
    assert!(run(&mut e, 3, Action::Claim(id(3))).is_ok());
}
struct Transport(bool);
impl Delivery for Transport {
    fn permission(&self, _: Scope, _: Uuid, _: Channel, _: Language) -> Permission {
        Permission {
            consented: self.0,
            destination: true,
            approved_template: true,
            quiet: false,
            limited: false,
        }
    }
    fn send(&self, _: Intent, _: &SecretBytes) -> Result<(), Error> {
        assert!(self.0);
        Ok(())
    }
}
#[test]
fn opt_out_after_enqueue_and_delay_after_void() {
    let mut e = env();
    run(&mut e, 0, Action::Send).unwrap();
    let old = e.invitation(id(1)).unwrap().clone();
    let r = route(&e, Purpose::Delivery(Channel::Whatsapp));
    let cmd = Command::Remind {
        slot: id(1),
        channel: Channel::Whatsapp,
        locale: Language::Ar,
    };
    let host = ReminderHost {
        delivery: &Transport(true),
        rng: &HOST,
        verifier: &HOST,
    };
    let c = ctx(&e, 0);
    let t = e.remind(c, cmd, r, 10, &host).unwrap();
    assert!(run(&mut e, 1, Action::Open(id(1), old)).is_err());
    assert!(e.dispatch(t.id, r, 10, &Transport(false)).is_err());
    e.dispatch(t.id, r, 10, &Transport(true)).unwrap();
    assert!(e.dispatch(t.id, r, 10, &Transport(true)).is_err());
    assert_eq!(e.state(), State::Sent);
    run(&mut e, 0, Action::Void).unwrap();
    e.receive(
        Callback {
            intent: t,
            event: id(600),
            at: 11,
            result: Outcome::Delivered,
        },
        11,
    )
    .unwrap();
    assert_eq!(e.state(), State::Voided);
}
#[test]
fn capture_allows_claim_but_dispute_fences_commit() {
    let mut e = env();
    let fee = Fee {
        field: id(42),
        minor: 800,
        currency: *b"AED",
    };
    e.require(
        id(1),
        Requirements {
            fee: Some(fee),
            ..Default::default()
        },
    )
    .unwrap();
    run(&mut e, 0, Action::Send).unwrap();
    open(&mut e, 1);
    let op = e
        .begin(
            ctx(&e, 1),
            Command::Checkout {
                field: fee.field,
                terms_version: 1,
            },
            route(&e, Purpose::Payment),
            10,
            &HOST,
        )
        .unwrap();
    let cb = Callback {
        intent: op,
        event: id(600),
        at: 10,
        result: Outcome::Captured(id(444)),
    };
    e.receive(cb, 10).unwrap();
    consent(&mut e, 1);
    let l = run(&mut e, 1, Action::Claim(id(1))).unwrap().lease.unwrap();
    e.receive(
        Callback {
            event: id(601),
            result: Outcome::Disputed,
            ..cb
        },
        10,
    )
    .unwrap();
    assert_eq!(
        run(&mut e, 1, Action::Commit(l, [3; 32])),
        Err(Error::Verification)
    );
}

#[test]
fn failed_liveness_and_holder_mismatch_never_unlock_signing() {
    for (live, holder, valid) in [
        (false, true, true),
        (true, false, true),
        (true, true, false),
    ] {
        let mut e = active(Requirements {
            idv: true,
            ..Default::default()
        });

        let cmd = Command::Challenge {
            slot: id(1),
            document: Document::Passport,
            consent: Some(Privacy::ArabicEnglishV1),
        };
        let op = e
            .begin(ctx(&e, 1), cmd, route(&e, Purpose::Idv), 10, &HOST)
            .unwrap();
        let cb = Callback {
            intent: op,
            event: id(400),
            at: 10,
            result: Outcome::Matched {
                evidence: id(600),
                live,
                holder,
                valid,
            },
        };
        e.receive(cb, 10).unwrap();
        assert_eq!(e.status(op.id), Some(Status::Review));
        assert!(e
            .receive(
                Callback {
                    event: id(401),
                    ..cb
                },
                10
            )
            .is_err());
        consent(&mut e, 1);
        assert_eq!(
            run(&mut e, 1, Action::Claim(id(1))),
            Err(Error::Verification)
        );
    }
}

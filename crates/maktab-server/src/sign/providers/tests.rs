use super::*;
use maktab_sign_pki::{TrustPolicy, UnixTime};
fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}
fn scope() -> Scope {
    Scope {
        tenant: id(1),
        workspace: id(2),
        envelope: id(3),
        region: HomeRegion::MeKsa,
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn approval() -> Approval {
    let r = HomeRegion::MeKsa;
    Approval {
        tenant: id(1),
        workspace: id(2),
        region: r,
        deployment: id(4),
        service: Service::Dga,
        subject: Subject::Individual,
        authority: Authority::Dga,
        authentication: Authentication::Nafath,
        issuer: id(5),
        audience: id(6),
        callback: id(7),
        qualified: false,
        enabled: true,
        version: 3,
        from: 10,
        until: 100,
        listing: [1; 32],
        independent_report: [2; 32],
        locations: Locations {
            endpoint: r,
            hsm: r,
            identity: r,
            tsa: r,
            status: r,
            evidence: r,
            operations: r,
        },
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn verified_approval_requires_exact_scope_signature_and_current_contract() {
    use maktab_crypto::{
        p256::ecdsa::{signature::Signer, Signature, SigningKey},
        OsRandom, SecureRandom,
    };
    let key = loop {
        if let Ok(k) = SigningKey::from_slice(&OsRandom.generate(32).unwrap()) {
            break k;
        }
    };
    let point = key.verifying_key().to_sec1_point(false);
    let resolve = |p: Approval, s: Scope, now: u64, tamper: bool| {
        let bytes = p.signed_bytes().unwrap();
        let signature: Signature = key.sign(&bytes);
        let mut der = signature.to_der().as_bytes().to_vec();
        if tamper {
            der[0] ^= 1;
        }
        Route::resolve(
            Contract {
                scope: s,
                approval_sha: sha256(&bytes),
                regional_key: point.as_bytes(),
            },
            p,
            &der,
            now,
        )
    };
    assert!(resolve(approval(), scope(), 10, false).is_ok());
    assert!(resolve(approval(), scope(), 10, true).is_err());
    assert!(resolve(
        approval(),
        Scope {
            workspace: id(99),
            ..scope()
        },
        10,
        false
    )
    .is_err());
    for now in [9, 100, 101] {
        assert!(resolve(approval(), scope(), now, false).is_err())
    }
    let mutations: [fn(&mut Approval); 14] = [
        |p| p.enabled = false,
        |p| p.listing = [0; 32],
        |p| p.independent_report = [0; 32],
        |p| p.subject = Subject::Organization,
        |p| p.authority = Authority::Aatl,
        |p| p.authentication = Authentication::Enterprise,
        |p| p.qualified = true,
        |p| p.locations.hsm = HomeRegion::Us,
        |p| p.locations.endpoint = HomeRegion::Eu,
        |p| p.locations.identity = HomeRegion::Ae,
        |p| p.locations.tsa = HomeRegion::Eu,
        |p| p.locations.status = HomeRegion::Us,
        |p| p.locations.evidence = HomeRegion::Eu,
        |p| p.locations.operations = HomeRegion::Ae,
    ];
    for mutate in mutations {
        let mut p = approval();
        mutate(&mut p);
        assert!(resolve(p, scope(), 20, false).is_err())
    }
}

#[test]
fn authenticated_callback_checks_all_pins_and_actual_assurance() {
    use Authentication::*;
    let mut expected = Challenge {
        issuer: id(1),
        audience: id(2),
        callback: id(3),
        transaction: id(4),
        nonce: id(5),
        actor: id(6),
        binding: [7; 32],
        required: Nafath,
        issued: 10,
        expires: 50,
    };
    let check = |expected: &Challenge, challenge: Challenge, actual, now| {
        callbacks::validate(
            expected,
            Assertion {
                challenge,
                actual,
                event: id(8),
                authenticated_at: 11,
                until: 45,
            },
            now,
        )
        .is_ok()
    };
    for required in [Nafath, Sop2, Sop3, Enterprise, ContactOtpMfa] {
        expected.required = required;
        for actual in [Nafath, Sop2, Sop3, Enterprise, ContactOtpMfa] {
            assert_eq!(
                check(&expected, expected, actual, 12),
                required == actual || (required == Sop2 && actual == Sop3)
            );
        }
        for now in [10, 45, 50] {
            assert!(!check(&expected, expected, required, now))
        }
        for bad in [
            Challenge {
                issuer: id(99),
                ..expected
            },
            Challenge {
                audience: id(99),
                ..expected
            },
            Challenge {
                callback: id(99),
                ..expected
            },
            Challenge {
                transaction: id(99),
                ..expected
            },
            Challenge {
                actor: id(99),
                ..expected
            },
            Challenge {
                nonce: id(99),
                ..expected
            },
            Challenge {
                binding: [0; 32],
                ..expected
            },
        ] {
            assert!(!check(&expected, bad, required, 12));
        }
    }
}
#[test]
fn no_lt_without_trust_timestamp_and_revocation() {
    use VerificationStatus::*;
    let mut report = CryptoCheckOutcome {
        integrity: Valid,
        current_trust: Valid,
        historical_trust: Valid,
        trust_policy: TrustPolicy::Both,
        trusted_time: Valid,
        revocation: Valid,
        profile: PadesProfile::BLT,
        reason: None,
        proven_time: Some(UnixTime(12)),
    };
    assert!(acceptable(&report));
    for profile in [PadesProfile::BB, PadesProfile::BT, PadesProfile::Unknown] {
        report.profile = profile;
        assert!(!acceptable(&report))
    }
    report.profile = PadesProfile::BLTA;
    assert!(acceptable(&report));
    for bad in [
        CryptoCheckOutcome {
            revocation: Indeterminate,
            ..report
        },
        CryptoCheckOutcome {
            integrity: Invalid,
            ..report
        },
        CryptoCheckOutcome {
            historical_trust: Invalid,
            ..report
        },
        CryptoCheckOutcome {
            trusted_time: NotChecked,
            ..report
        },
        CryptoCheckOutcome {
            proven_time: None,
            ..report
        },
    ] {
        assert!(!acceptable(&bad))
    }
}

#[test]
fn authorization_changes_with_every_revision_and_lease_input() {
    use super::super::envelopes::Locale;
    let make = || Intent {
        scope: scope(),
        lease: Lease {
            slot: id(4),
            operation: id(5),
            generation: 1,
            fence: 2,
            until: 80,
            base: [1; 32],
        },
        actor: id(6),
        commitment: None,
        consent: Consent {
            locale: Locale::Ar,
            version: 1,
            terms: [2; 32],
            reviewed: [1; 32],
            fields: [3; 32],
            evidence: None,
        },
        policy: [4; 32],
        subject: Subject::Individual,
        credential: [5; 32],
        range: [6; 32],
        attributes: [7; 32],
        nonce: id(7),
        issued: 10,
        expires: 70,
    };
    let original = make().binding().unwrap();
    let mutations: [fn(&mut Intent); 13] = [
        |i| i.commitment = Some([42; 32]),
        |i| i.lease.fence += 1,
        |i| i.lease.generation += 1,
        |i| i.lease.base[0] += 1,
        |i| i.consent.fields[0] += 1,
        |i| i.attributes[0] += 1,
        |i| i.range[0] += 1,
        |i| i.credential[0] += 1,
        |i| i.policy[0] += 1,
        |i| i.subject = Subject::Organization,
        |i| i.nonce = id(90),
        |i| i.actor = id(90),
        |i| i.expires += 1,
    ];
    for mutate in mutations {
        let mut i = make();
        mutate(&mut i);
        assert_ne!(original, i.binding().unwrap())
    }
}

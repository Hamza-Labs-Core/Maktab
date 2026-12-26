#![cfg(not(target_arch = "wasm32"))]
#[path = "../../maktab-sign-pki/tests/support/mod.rs"]
mod support;
use maktab_crypto::{sha256, OsRandom, SecretBytes};
use maktab_server::sign::{
    envelopes::{
        Action, Consent, Context, Draft, Envelope, Hash, HomeRegion, Locale, Policy, Proof, Role,
        Scope, Slot, Verifier,
    },
    providers::*,
    IssuanceGate,
};
use maktab_sign_pki::{
    tsa, CryptoCheckOutcome, DetachedCms, Digest32, EvidenceVerifier, PadesVerifier, RemoteProof,
    SignatureKind, TimestampBinding, UnixTime, VerifiedToken, VerifierConfig,
};
use std::cell::Cell;
use support::{Key, SIGNED_AT as NOW};
use uuid::Uuid;
fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}
struct Host {
    pki: support::Pki,
    challenge: Cell<Option<Challenge>>,
    calls: Cell<usize>,
    hash: Cell<Hash>,
}
impl Verifier for Host {
    fn verify(&self, _: Scope, _: Proof, _: Hash) -> bool {
        false
    }
}
impl NationalIdentity for Host {
    fn deployment(&self) -> Uuid {
        id(10)
    }
    fn begin(&self, c: &Challenge) -> Result<(), Error> {
        self.challenge.set(Some(*c));
        Ok(())
    }
    fn authenticate(&self, raw: &[u8]) -> Result<Assertion, Error> {
        if raw != b"authenticated CANARY" {
            return Err(Error::Denied);
        }
        Ok(Assertion {
            challenge: self.challenge.get().unwrap(),
            actual: Authentication::Nafath,
            event: id(90),
            authenticated_at: NOW,
            until: NOW + 90,
        })
    }
}
impl RemoteSigner for Host {
    fn deployment(&self) -> Uuid {
        id(10)
    }
    fn credential(&self, actor: Uuid) -> Result<Credential, Error> {
        Ok(Credential {
            leaf: self.pki.leaf.cert.clone(),
            owner: actor,
            subject: Subject::Individual,
            deployment: id(10),
            listing: [5; 32],
            valid_until: NOW + 200,
            qualified_certificate: false,
            qscd: false,
            advanced: true,
        })
    }
    fn authorize(&self, i: &Intent, approval: SecretBytes) -> Result<Grant, Error> {
        if approval.expose() != b"explicit CANARY" {
            return Err(Error::Denied);
        }
        Ok(Grant {
            binding: i.binding()?,
            expires: NOW + 30,
            activation: SecretBytes::from_slice(b"SAD CANARY"),
        })
    }
    fn sign_hash(&self, _: Uuid, grant: SecretBytes, hash: &Hash) -> Result<RemoteProof, Error> {
        assert_eq!(grant.expose(), b"SAD CANARY");
        self.calls.set(self.calls.get() + 1);
        self.hash.set(*hash);
        Err(Error::Pending)
    }
    fn reconcile(&self, _: Uuid) -> Result<RemoteProof, Error> {
        Ok(RemoteProof {
            signature_der: self.pki.leaf_key.sign_prehash(&Digest32(self.hash.get())),
        })
    }
}
impl RevisionVerifier for Host {
    fn timestamp(&self, signature: &[u8]) -> Result<VerifiedToken, Error> {
        let binding = TimestampBinding::for_signature(signature);
        let token = self.pki.tsa.stamp(binding.imprint, NOW);
        tsa::verify_token(&token, &binding, &self.pki.trust, &[], UnixTime(NOW))
            .map_err(|_| Error::InvalidEvidence)
    }
    fn complete(
        &self,
        intent: &Intent,
        cms: DetachedCms,
    ) -> Result<(Hash, CryptoCheckOutcome), Error> {
        let revision = support::Revision {
            before: b"prepared".to_vec(),
            after: b"suffix".to_vec(),
            cms: cms.into_bytes(),
            index: 1,
            kind: SignatureKind::Approval,
        };
        assert_eq!(
            support::Revision::digest(&revision.before, &revision.after).0,
            intent.range
        );
        let dss = self
            .pki
            .lt_evidence(support::OcspSpec::good(NOW + support::HOUR));
        let verifier = PadesVerifier::new(VerifierConfig::new(
            self.pki.trust.clone(),
            UnixTime(support::NOW),
        ));
        let report = verifier.verify(revision.slices(None, Some(&dss)));
        Ok((sha256(&revision.cms), report))
    }
}
struct Once(bool);
impl Inbox for Once {
    fn reserve(&mut self, _: &Route, _: &Intent, _: Uuid) -> Result<(), Error> {
        if std::mem::replace(&mut self.0, true) {
            Err(Error::Replay)
        } else {
            Ok(())
        }
    }
}

#[test]
fn one_dispatch_across_duplicate_callback_loss_suspension_and_void() {
    let dir = tempfile::tempdir().unwrap();
    let log_dir = dir.path().join("custody");
    let subscriber = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: log_dir.clone(),
    })
    .unwrap();
    let guard = tracing::subscriber::set_default(subscriber);
    let host = Host {
        pki: support::Pki::new(),
        challenge: Cell::new(None),
        calls: Cell::new(0),
        hash: Cell::new([0; 32]),
    };
    let r = HomeRegion::MeKsa;
    let scope = Scope {
        tenant: id(1),
        workspace: id(2),
        envelope: id(3),
        region: r,
    };
    let p = Approval {
        tenant: id(1),
        workspace: id(2),
        region: r,
        deployment: id(10),
        service: Service::Dga,
        subject: Subject::Individual,
        authority: Authority::Dga,
        authentication: Authentication::Nafath,
        issuer: id(5),
        audience: id(6),
        callback: id(7),
        qualified: false,
        enabled: true,
        version: 1,
        from: NOW - 10,
        until: NOW + 500,
        listing: [5; 32],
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
    };
    let authority = Key::generate();
    let bytes = p.signed_bytes().unwrap();
    let route = Route::resolve(
        Contract {
            scope,
            approval_sha: sha256(&bytes),
            regional_key: &authority.spki(),
        },
        p,
        &authority.sign(&bytes),
        NOW,
    )
    .unwrap();
    let gate = IssuanceGate::new();
    let mut env = Envelope::new(
        Draft {
            scope,
            sender: id(11),
            original: [1; 32],
            terms: [2; 32],
            terms_version: 1,
            expires: NOW + 500,
            slots: vec![Slot {
                id: id(12),
                identity: id(13),
                group: 1,
                role: Role::Sign,
                assurance: 2,
                predecessor: None,
            }],
        },
        Policy::default(),
    )
    .unwrap();
    let ctx = |e: &Envelope, sender| Context {
        scope,
        actor: if sender { id(11) } else { id(13) },
        session: id(14),
        assurance: 2,
        sender,
        worker: false,
        key: id(100 + u128::from(e.version())),
        expected: e.version(),
    };
    let apply = |e: &mut Envelope, sender, action| {
        e.apply(ctx(e, sender), action, || NOW, &OsRandom, &host)
            .unwrap()
    };
    apply(&mut env, true, Action::Send);
    let token = env.invitation(id(12)).unwrap().clone();
    apply(&mut env, false, Action::Open(id(12), token));
    apply(
        &mut env,
        false,
        Action::Consent(
            id(12),
            Consent {
                locale: Locale::Ar,
                version: 1,
                terms: [2; 32],
                reviewed: [1; 32],
                fields: [3; 32],
                evidence: None,
            },
        ),
    );
    let lease = apply(&mut env, false, Action::Claim(id(12))).lease.unwrap();
    let live = Live {
        envelope: &env,
        context: ctx(&env, false),
        now: NOW,
        gate: &gate,
        route: &route,
    };
    let prepare = || {
        live.prepare(
            Prepared {
                lease,
                before: b"prepared",
                after: b"suffix",
                nonce: id(44),
            },
            &host,
        )
        .unwrap()
    };
    let mut inbox = Once(false);
    let op = prepare();
    let challenge = op.begin(&live, &host).unwrap();
    assert!(op.finish(&live, &challenge, &host, b"invalid").is_err());
    let finish = |op: &Operation| {
        op.finish(&live, &challenge, &host, b"authenticated CANARY")
            .unwrap()
    };
    let identity = finish(&op);
    let grant = || SecretBytes::from_slice(b"explicit CANARY");
    let (pending, result) = op
        .dispatch(&live, identity, grant(), &host, &mut inbox)
        .unwrap();
    assert_eq!(result, Err(Error::Pending));
    let duplicate = prepare();
    let identity = finish(&duplicate);
    assert!(matches!(
        duplicate.dispatch(&live, identity, grant(), &host, &mut inbox),
        Err(Error::Replay)
    ));
    let delayed = prepare();
    gate.suspend();
    assert!(delayed.begin(&live, &host).is_err());
    let proof = pending.reconcile(&route, &host).unwrap();
    assert!(maktab_crypto::sign::verify_p256_prehash_der(
        host.pki.leaf.cert.spki(),
        &Digest32(host.hash.get()),
        &proof.signature_der
    )
    .is_valid());
    assert_eq!(host.calls.get(), 1);
    gate.resume();
    let codec = host.pki.codec();
    assert!(pending
        .verify(
            &live,
            RemoteProof {
                signature_der: vec![0]
            },
            &codec,
            &host
        )
        .is_err());
    let receipt = pending.verify(&live, proof, &codec, &host).unwrap();
    let revision = |commitment| Proof::Revision {
        commitment,
        lease,
        identity: id(13),
        consent: delayed.intent().consent,
    };
    assert!(receipt.verify(scope, revision(None), receipt.output()));
    assert!(!receipt.verify(scope, revision(Some([42; 32])), receipt.output()));
    assert!(!receipt.verify(scope, revision(None), [9; 32]));
    apply(&mut env, true, Action::Void);
    let stale = Live {
        envelope: &env,
        context: ctx(&env, false),
        now: NOW,
        gate: &gate,
        route: &route,
    };
    assert!(delayed
        .finish(&stale, &challenge, &host, b"authenticated CANARY")
        .is_err());
    drop(guard);
    let mut logs = String::new();
    for entry in std::fs::read_dir(log_dir).unwrap() {
        logs.push_str(&std::fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    assert!(
        logs.contains("custody.authorize")
            && logs.contains("custody.reconcile")
            && logs.contains("dga")
    );
    assert!(!logs.contains("CANARY") && !logs.contains(&id(13).to_string()));
}

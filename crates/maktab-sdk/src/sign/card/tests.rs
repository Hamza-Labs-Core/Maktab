use super::*;
use maktab_crypto::audit::CheckpointKey;
use maktab_protocol::{sign::commands::Scope, HomeRegion};
use uuid::Uuid;
#[test]
fn only_exact_fresh_bytes_get_trust() {
    let id = Uuid::from_u128;
    let key = CheckpointKey::from_seed(&[5; 32]);
    let bytes = b"%PDF-1.7 canary";
    let binding = Binding {
        scope: Scope {
            tenant: id(1),
            workspace: id(2),
            envelope: id(3),
            region: HomeRegion::Ae,
        },
        account: id(4),
        version: 7,
        policy: 5,
        purpose: Artifact::Agreement,
    };
    let claims = Claims {
        binding,
        issued: 10,
        exp: 70,
        agreement: sha256(bytes),
        certificate: [2; 32],
    };
    let mut signed = SignedManifest {
        claims,
        signature: key.sign(&claims.message()).to_vec(),
    };
    let mut policy = Snapshot {
        binding,
        key: key.public_key(),
        now: 20,
        fresh_until: 100,
        max_bytes: 1024,
        cancelled: false,
    };
    let inspect = |b: &[u8], m: Option<&SignedManifest>, p: &Snapshot| verify(b, m, p, &Trusted);
    assert_eq!(inspect(bytes, Some(&signed), &policy), Some(Card::Verified));
    assert_eq!(inspect(bytes, None, &policy), Some(Card::Signed));
    assert_eq!(
        inspect(b"%PDF-swap", Some(&signed), &policy),
        Some(Card::Modified)
    );
    let selection = Selection {
        message: id(8),
        attachment: id(9),
        generation: 1,
        trust_version: 3,
    };
    let job = PendingCard::inspect(selection, bytes, Some(&signed), &policy, &Trusted).unwrap();
    assert_eq!(job.current(selection, bytes, &policy), Some(Card::Verified));
    assert_eq!(
        job.current(
            Selection {
                generation: 2,
                ..selection
            },
            bytes,
            &policy
        ),
        None
    );
    assert_eq!(job.current(selection, b"%PDF-swapped", &policy), None);
    policy.cancelled = true;
    assert_eq!(job.current(selection, bytes, &policy), None);
    policy.cancelled = false;
    policy.fresh_until = 20;
    assert_eq!(
        inspect(bytes, Some(&signed), &policy),
        Some(Card::Unavailable(Reason::Stale))
    );
    policy.fresh_until = 100;
    let mut cert_claims = claims;
    cert_claims.binding.purpose = Artifact::Certificate;
    let cert = SignedManifest {
        claims: cert_claims,
        signature: key.sign(&cert_claims.message()).to_vec(),
    };
    policy.binding = cert_claims.binding;
    assert_eq!(inspect(bytes, Some(&cert), &policy), Some(Card::Modified));
    policy.binding = binding;
    policy.binding.account = id(7);
    assert_eq!(
        inspect(bytes, Some(&signed), &policy),
        Some(Card::Unavailable(Reason::Manifest))
    );
    policy.binding = binding;
    policy.now = 70;
    assert_eq!(
        inspect(bytes, Some(&signed), &policy),
        Some(Card::Unavailable(Reason::Manifest))
    );
    policy.now = 20;
    signed.signature[0] ^= 1;
    assert_eq!(
        inspect(bytes, Some(&signed), &policy),
        Some(Card::Unavailable(Reason::Manifest))
    );
    for r in [
        Reason::Revoked,
        Reason::Incomplete,
        Reason::Budget,
        Reason::Invalid,
    ] {
        assert_eq!(
            verify(bytes, None, &policy, &Failure(r)),
            Some(Card::Unavailable(r))
        );
    }
    policy.max_bytes = 3;
    assert_eq!(
        inspect(bytes, None, &policy),
        Some(Card::Unavailable(Reason::Budget))
    );
}
struct Trusted;
impl AttachmentVerifier for Trusted {
    fn inspect(&self, _: &[u8], limits: Limits) -> Report {
        assert_eq!(limits.previous, 16);
        Report::Trusted
    }
}

struct Failure(Reason);
impl AttachmentVerifier for Failure {
    fn inspect(&self, _: &[u8], limits: Limits) -> Report {
        assert_eq!(limits.decompressed, 128 << 20);
        assert_eq!(limits.pages, 1000);
        Report::Failed(self.0)
    }
}

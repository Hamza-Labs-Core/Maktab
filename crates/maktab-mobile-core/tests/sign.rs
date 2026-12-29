//! Badges of really signed PDF files, and the bytes that an approval signs.

// The certificates, keys and time stamps of the tests of `maktab-sign-pki`.
#[path = "../../maktab-sign-pki/tests/support/mod.rs"]
mod pki;
mod support;

use maktab_mobile::sign::{
    check_approval, verify, ApprovalRequest, SignatureState, SignedTrustList, TrustAnchor,
};
use maktab_mobile::{EngineKind, MobileError, MobileRuntime};
use maktab_sign_pki::{Digest32, UnixTime};
use pki::{Key, Pki, HOUR, NOW, SIGNED_AT};
use support::{config, Host};
use wathaeq_core::signature::{embed, prepare, FieldPlan, FieldSlot, HexCapacity, VerifiedBase};
use wathaeq_core::{Limits, Rect};

fn agreement() -> Vec<u8> {
    maktab_mobile::demo::bytes(EngineKind::Wathaeq, true).to_vec()
}

fn slot(number: u32) -> FieldSlot {
    FieldSlot {
        name: format!("signature{number}"),
        page: 0,
        rect: Rect {
            x: 20.0,
            y: 40.0 + number as f32 * 70.0,
            w: 120.0,
            h: 60.0,
        },
    }
}

/// Sign the next revision of `bytes`, with a time stamp or without one. The first of two
/// signatures makes the place of the second one.
fn sign(pki: &Pki, bytes: Vec<u8>, number: u32, stamped: bool) -> Vec<u8> {
    let base = VerifiedBase::new(bytes, Limits::attachment()).unwrap();
    let mut plan = FieldPlan::new(slot(number), "20260601000000Z");
    if number == 1 {
        plan.reserve.push(slot(2));
    }
    let prepared = prepare(&base, &plan, HexCapacity::KiB32).unwrap();
    let stamp = stamped.then_some((&pki.tsa, SIGNED_AT + HOUR));
    let cms = pki.pades(Digest32(prepared.range_digest()), stamp);
    embed(prepared, &cms).unwrap().bytes
}

#[test]
fn intact_signatures_are_signed_and_never_verified_without_trust() {
    let pki = Pki::new();
    let file = sign(&pki, agreement(), 1, true);
    let summary = verify(&file, None, UnixTime(NOW));
    assert_eq!(summary.state, SignatureState::Signed);
    assert_eq!((&*summary.label_en, &*summary.label_ar), ("Signed", "موقّع"));
    assert_eq!(summary.signatures.len(), 1);
    assert!(summary.signatures[0].covers_whole_document);
    // Trusted signer, but no proof that the certificate was not withdrawn.
    let summary = verify(&file, Some(&pki.trust), UnixTime(NOW));
    assert_eq!(summary.state, SignatureState::Signed);
    // Somebody else's list does not know the signer at all.
    let other = Pki::new();
    let summary = verify(&file, Some(&other.trust), UnixTime(NOW));
    assert_ne!(summary.state, SignatureState::Verified);
}

#[test]
fn a_changed_byte_is_a_modified_file() {
    let pki = Pki::new();
    let file = sign(&pki, agreement(), 1, true);
    for at in [40, agreement().len() / 2] {
        let mut changed = file.clone();
        changed[at] ^= 1;
        for trust in [None, Some(&pki.trust)] {
            let state = verify(&changed, trust, UnixTime(NOW)).state;
            assert!(
                matches!(
                    state,
                    SignatureState::Modified | SignatureState::Unavailable
                ),
                "{state:?}"
            );
        }
    }
    // Inside a compressed page, which cannot be read any more. The digest still tells.
    let mut changed = file.clone();
    let text = b"stream";
    let start = changed
        .windows(6)
        .position(|window| window == text)
        .unwrap()
        + 40;
    changed[start] ^= 1;
    let state = verify(&changed, None, UnixTime(NOW)).state;
    assert_eq!(state, SignatureState::Modified);
    // The same damage without a signature says nothing about anybody's signature.
    let mut changed = agreement();
    changed[start] ^= 1;
    let state = verify(&changed, None, UnixTime(NOW)).state;
    assert_eq!(state, SignatureState::Unsigned);
}

#[test]
fn a_second_signature_keeps_the_first() {
    let pki = Pki::new();
    let file = sign(&pki, sign(&pki, agreement(), 1, true), 2, true);
    let summary = verify(&file, None, UnixTime(NOW));
    assert_eq!(summary.state, SignatureState::Signed);
    let covers: Vec<bool> = summary
        .signatures
        .iter()
        .map(|signature| signature.covers_whole_document)
        .collect();
    assert_eq!(covers, [false, true]);
    assert!(summary.signatures[0].revision < summary.signatures[1].revision);
}

#[test]
fn a_file_without_signatures_says_so() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Wathaeq, true);
    let summary = session.verify_signatures(NOW).unwrap();
    assert_eq!(summary.state, SignatureState::Unsigned);
    assert_eq!(summary.label_ar, "غير موقّع");
    let word = host.sample(EngineKind::Nosos, true);
    assert_eq!(
        word.verify_signatures(NOW).unwrap_err(),
        MobileError::Unsupported
    );
}

#[test]
fn something_that_is_no_signature_is_not_available() {
    let base = VerifiedBase::new(agreement(), Limits::attachment()).unwrap();
    let slot = FieldSlot {
        name: "signature".into(),
        page: 0,
        rect: Rect {
            x: 20.0,
            y: 40.0,
            w: 120.0,
            h: 60.0,
        },
    };
    let plan = FieldPlan::new(slot, "20260601000000Z");
    let prepared = prepare(&base, &plan, HexCapacity::KiB32).unwrap();
    let file = embed(prepared, &[0x30, 3, 2, 1, 5]).unwrap().bytes;
    let state = verify(&file, None, UnixTime(NOW)).state;
    assert!(matches!(
        state,
        SignatureState::Modified | SignatureState::Unavailable
    ));
}

fn list(pki: &Pki, version: u64) -> SignedTrustList {
    let mut list = pki.trust_list.clone();
    list.version = version;
    SignedTrustList {
        version,
        policy_version: list.policy_version,
        issued_unix: list.issued_at.secs(),
        expires_unix: list.expires_at.secs(),
        anchors: list
            .anchors
            .iter()
            .map(|(der, purposes)| TrustAnchor {
                certificate_der: der.clone(),
                signing: purposes.signing,
                timestamping: purposes.timestamping,
            })
            .collect(),
        signature_der: pki.trust_key.sign(&list.signed_bytes()),
    }
}

#[test]
fn a_trust_list_needs_the_key_of_the_region_and_never_goes_back() {
    let pki = Pki::new();
    let folder = tempfile::tempdir().unwrap();
    let mut settings = config(folder.path(), true);
    settings.trust_list_key = Some(pki.trust_key.spki());
    let runtime = MobileRuntime::new(settings).unwrap();
    runtime.set_trust_list(list(&pki, 7)).unwrap();
    runtime.set_trust_list(list(&pki, 8)).unwrap();
    assert_eq!(
        runtime.set_trust_list(list(&pki, 7)).unwrap_err(),
        MobileError::Stale
    );
    let mut forged = list(&pki, 9);
    forged.anchors.truncate(1);
    assert_eq!(
        runtime.set_trust_list(forged).unwrap_err(),
        MobileError::Unsupported
    );
    let without_key = Host::new(true);
    assert_eq!(
        without_key
            .runtime
            .set_trust_list(list(&pki, 7))
            .unwrap_err(),
        MobileError::KeyLocked
    );
}

fn request(sha256: Vec<u8>) -> ApprovalRequest {
    ApprovalRequest {
        envelope_id: "0b0f3a52-64f3-4a43-9f3f-5a4a7f1f0001".into(),
        recipient_id: "0b0f3a52-64f3-4a43-9f3f-5a4a7f1f0002".into(),
        revision: 3,
        document_sha256: sha256,
        nonce: vec![9; 32],
        region: "me-ksa".into(),
        expires_unix: NOW + 300,
    }
}

#[test]
fn an_approval_is_for_one_file_one_person_and_one_moment() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Wathaeq, true);
    let sha256 = maktab_crypto::sha256(&agreement()).to_vec();
    let asked = request(sha256.clone());
    let message = session.prepare_approval(asked.clone(), NOW).unwrap();
    let key = Key::generate();
    let proof = key.sign(&message);
    let check = |request: ApprovalRequest, now, key: &Key| {
        check_approval(request, now, key.spki(), proof.clone())
    };
    check(asked.clone(), NOW, &key).unwrap();
    assert_eq!(
        check(asked.clone(), NOW, &Key::generate()),
        Err(MobileError::KeyLocked)
    );
    assert_eq!(
        check(asked.clone(), NOW + 300, &key),
        Err(MobileError::Stale)
    );
    let changes: [fn(&mut ApprovalRequest); 6] = [
        |r| r.revision = 4,
        |r| r.nonce = vec![8; 32],
        |r| r.document_sha256[0] ^= 1,
        |r| r.region = "eu".into(),
        |r| r.expires_unix += 1,
        |r| std::mem::swap(&mut r.envelope_id, &mut r.recipient_id),
    ];
    for change in changes {
        let mut other = asked.clone();
        change(&mut other);
        assert_eq!(check(other, NOW, &key), Err(MobileError::KeyLocked));
    }
    // The service means another file than the one that was read.
    let mut other = sha256;
    other[31] ^= 1;
    assert_eq!(
        session.prepare_approval(request(other), NOW).unwrap_err(),
        MobileError::Stale
    );
    let mut far = asked;
    far.expires_unix = NOW + 24 * HOUR;
    assert_eq!(
        session.prepare_approval(far, NOW).unwrap_err(),
        MobileError::Unsupported
    );
}

/// A one-page document whose signed revision contains the issuer, OCSP and CRL streams.
/// Use the same offline validation material as the PAdES B-LT verifier vectors.
fn agreement_with_evidence(pki: &Pki) -> Vec<u8> {
    use std::io::Write;
    let evidence = pki.lt_evidence(pki::OcspSpec::good(SIGNED_AT + HOUR));
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /DSS << /Certs [4 0 R 5 0 R] /OCSPs [6 0 R] /CRLs [7 0 R] >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << >> >>",
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for object in objects {
        offsets.push(bytes.len());
        writeln!(bytes, "{} 0 obj\n{object}\nendobj", offsets.len()).unwrap();
    }
    for data in evidence
        .certs
        .iter()
        .chain(&evidence.ocsps)
        .chain(&evidence.crls)
    {
        offsets.push(bytes.len());
        writeln!(
            bytes,
            "{} 0 obj\n<< /Length {} >>\nstream",
            offsets.len(),
            data.len()
        )
        .unwrap();
        bytes.extend_from_slice(data);
        bytes.extend_from_slice(b"\nendstream\nendobj\n");
    }
    let xref = bytes.len();
    let size = offsets.len() + 1;
    writeln!(bytes, "xref\n0 {size}\n0000000000 65535 f ").unwrap();
    for offset in offsets {
        writeln!(bytes, "{offset:010} 00000 n ").unwrap();
    }
    writeln!(
        bytes,
        "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
    )
    .unwrap();
    bytes
}

#[test]
fn a_signed_regional_list_and_complete_pades_evidence_verify_on_device() {
    let pki = Pki::new();
    let file = sign(&pki, agreement_with_evidence(&pki), 1, true);
    assert_eq!(
        verify(&file, None, UnixTime(NOW)).state,
        SignatureState::Signed
    );
    let folder = tempfile::tempdir().unwrap();
    let mut settings = config(folder.path(), true);
    settings.trust_list_key = Some(pki.trust_key.spki());
    let runtime = MobileRuntime::new(settings).unwrap();
    let body = serde_json::to_vec(&list(&pki, 9)).unwrap();
    runtime.load_trust_list(body.clone(), NOW).unwrap();
    assert_eq!(
        runtime.load_trust_list(body, u64::MAX),
        Err(MobileError::Stale)
    );
    let id = runtime.new_staged_name().unwrap();
    std::fs::write(folder.path().join("staging").join(&id), file).unwrap();
    let session = runtime
        .open_document(maktab_mobile::DocumentSource::Staged { id }, None)
        .unwrap();
    let result = session.verify_signatures(NOW).unwrap();
    assert_eq!(result.state, SignatureState::Verified);
    assert_eq!(result.label_en, "Verified");
    assert_eq!(result.label_ar, "موثّق");
}

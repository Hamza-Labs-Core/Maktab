//! S08-02 golden and edge-case vectors over a runtime-generated synthetic PKI.
//!
//! Covers the B-B, B-T, offline B-LT and renewed B-LTA matrix, current versus historical
//! trust, revocation timing, stale and missing evidence, untrusted embedded roots, golden
//! DER rejections and the `PadesCodec` round trip.

#![cfg(not(target_arch = "wasm32"))]

mod support;

use maktab_crypto::sign::{sha256_slices, Digest32};
use maktab_protocol::sign::{LaterChanges, SignatureReport};
use maktab_sign_pki::asn1::{self, oid, tag};
use maktab_sign_pki::cms::{self as pades_cms, parse_envelope, verify_signer};
use maktab_sign_pki::dss::EvidenceKind;
use maktab_sign_pki::path::{validate_path, PathCheck, Purpose};
use maktab_sign_pki::revocation::{
    self, decide, key_hash, ocsp_evidence, CertState, OcspContext, RevocationPolicy, StatusEvidence,
};
use maktab_sign_pki::tsa::{self, TimestampBinding};
use maktab_sign_pki::verify::revision_report;
use maktab_sign_pki::{
    AnchorPurposes, Certificate, CmsCodec, CryptoCheckOutcome, DssEvidence, DssStore,
    EvidenceVerifier, PadesCodec, PadesProfile, PadesVerifier, PkiError, RemoteProof,
    SignatureKind, TrustList, TrustPolicy, TrustSnapshot, UnixTime, VerificationReason,
    VerificationStatus, VerifierConfig, VriEvidence, MAX_CERT_BYTES, MAX_CMS_BYTES, MAX_DSS_ITEMS,
};
use std::sync::Arc;
use support::*;

use VerificationReason as R;
use VerificationStatus::{Indeterminate, Invalid, Unsupported, Valid};

fn config(pki: &Pki) -> VerifierConfig {
    VerifierConfig::new(pki.trust.clone(), UnixTime(NOW))
}

fn verifier(pki: &Pki) -> PadesVerifier {
    PadesVerifier::new(config(pki))
}

fn good_status() -> OcspSpec {
    OcspSpec::good(SIGNED_AT + HOUR)
}

fn check(pki: &Pki, revision: &Revision, dss: Option<&DssEvidence>) -> CryptoCheckOutcome {
    verifier(pki).verify(revision.slices(None, dss))
}

/// Raw detached PAdES CMS with leaf and intermediate, for malformed variants.
fn raw_pades(pki: &Pki, signed_attrs: Vec<u8>, signature: Vec<u8>) -> Vec<u8> {
    signed_data(&SignedDataParts {
        econtent_type: oid::DATA,
        econtent: None,
        certs: vec![pki.leaf.der.clone(), pki.inter.der.clone()],
        crls: Vec::new(),
        sid: &pki.leaf.cert,
        signed_attrs,
        signature,
        unsigned_attrs: Vec::new(),
        digest_alg: oid::SHA256,
        signature_alg: oid::ECDSA_WITH_SHA256,
    })
}

fn signer_error(cms: &[u8], digest: &Digest32) -> PkiError {
    let view = pades_cms::parse_signed_data(cms).unwrap();
    verify_signer(&view, &oid::DATA, digest, &[]).unwrap_err()
}

// ---------------------------------------------------------------------------------------
// Profile matrix
// ---------------------------------------------------------------------------------------

#[test]
fn b_b_proves_integrity_but_never_trusted_time() {
    let pki = Pki::new();
    let revision = signed_revision(&pki, 1, None);
    let out = check(&pki, &revision, None);
    assert_eq!(out.integrity, Valid);
    assert_eq!(out.profile, PadesProfile::BB);
    assert_eq!(out.current_trust, Valid);
    assert_eq!(out.historical_trust, Indeterminate);
    assert_eq!(out.trusted_time, Indeterminate);
    assert_eq!(out.revocation, Indeterminate);
    assert_eq!(out.reason, Some(R::NoTrustedTime));
    assert_eq!(out.proven_time, None);
    assert_eq!(out.status(), Indeterminate);
}

#[test]
fn b_t_proves_time_but_needs_revocation_evidence() {
    let pki = Pki::new();
    let revision = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let out = check(&pki, &revision, None);
    assert_eq!(out.integrity, Valid);
    assert_eq!(out.profile, PadesProfile::BT);
    assert_eq!(out.trusted_time, Valid);
    assert_eq!(out.proven_time, Some(UnixTime(SIGNED_AT)));
    assert_eq!(out.current_trust, Valid);
    assert_eq!(out.historical_trust, Valid);
    assert_eq!(out.revocation, Indeterminate);
    assert_eq!(out.reason, Some(R::RevocationMissing));
    assert_eq!(out.status(), Indeterminate);
}

#[test]
fn offline_b_lt_verifies_from_dss_alone() {
    let pki = Pki::new();
    let revision = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let dss = pki.lt_evidence(good_status());
    let out = check(&pki, &revision, Some(&dss));
    assert_eq!(out.profile, PadesProfile::BLT);
    assert_eq!(out.revocation, Valid);
    assert_eq!(out.reason, None);
    assert_eq!(out.status(), Valid);

    // CRL-only evidence for the leaf works the same way.
    let leaf_crl = crl(
        &pki.inter,
        &pki.inter_key,
        SIGNED_AT + HOUR,
        Some(SIGNED_AT + 8 * DAY),
        &[],
    );
    let crl_only = DssEvidence {
        certs: vec![pki.inter.der.clone()],
        ocsps: Vec::new(),
        crls: vec![pki.root_crl(SIGNED_AT + HOUR), leaf_crl],
        vri: Default::default(),
    };
    let out = check(&pki, &revision, Some(&crl_only));
    assert_eq!(out.profile, PadesProfile::BLT);
    assert_eq!(out.status(), Valid);
}

#[test]
fn b_lta_requires_a_later_document_timestamp_over_the_dss() {
    let pki = Pki::new();
    let signature = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let dss = pki.lt_evidence(good_status());
    let stamp = doc_timestamp(&pki.tsa, 2, NOW - 10 * DAY);
    let verifier = verifier(&pki);
    let outcomes = verifier.verify_document(&[
        signature.slices(None, Some(&dss)),
        stamp.slices(Some(&dss), Some(&dss)),
    ]);
    assert_eq!(outcomes[0].profile, PadesProfile::BLTA);
    assert_eq!(outcomes[0].status(), Valid);
    assert_eq!(outcomes[1].profile, PadesProfile::BLTA);
    assert_eq!(outcomes[1].trusted_time, Valid);
    assert_eq!(outcomes[1].proven_time, Some(UnixTime(NOW - 10 * DAY)));
    assert_eq!(outcomes[1].status(), Valid);

    // The per-signature entry point cannot see later revisions and never claims B-LTA.
    assert_eq!(
        verifier.verify(signature.slices(None, Some(&dss))).profile,
        PadesProfile::BLT
    );

    // A document timestamp that does not cover a DSS does not upgrade the signature.
    let uncovered = verifier.verify_document(&[
        signature.slices(None, Some(&dss)),
        stamp.slices(None, Some(&dss)),
    ]);
    assert_eq!(uncovered[0].profile, PadesProfile::BLT);

    // A document timestamp over different bytes is rejected and upgrades nothing.
    let mut forged = doc_timestamp(&pki.tsa, 2, NOW - 10 * DAY);
    forged.after.push(b' ');
    let forged_out = verifier.verify_document(&[
        signature.slices(None, Some(&dss)),
        forged.slices(Some(&dss), Some(&dss)),
    ]);
    assert_eq!(forged_out[1].integrity, Invalid);
    assert_eq!(forged_out[1].reason, Some(R::TimestampImprintMismatch));
    assert_eq!(forged_out[0].profile, PadesProfile::BLT);
}

#[test]
fn renewed_b_lta_keeps_an_expired_tsa_trusted_only_with_renewal() {
    let pki = Pki::new();
    let old_tsa = pki.extra_tsa(NOW - 60 * DAY);
    let signature = signed_revision(&pki, 1, Some((&old_tsa, SIGNED_AT)));
    let dss = pki.lt_evidence(good_status());
    let first = doc_timestamp(&old_tsa, 2, NOW - 150 * DAY);

    // The TSA has expired and nothing re-stamped the archive before it did.
    let verifier = verifier(&pki);
    let stale = verifier.verify_document(&[
        signature.slices(None, Some(&dss)),
        first.slices(Some(&dss), Some(&dss)),
    ]);
    assert_eq!(stale[0].trusted_time, Indeterminate);
    assert_eq!(stale[0].reason, Some(R::NoTrustedTime));
    assert_eq!(stale[0].profile, PadesProfile::BB);
    assert_ne!(stale[0].status(), Valid);
    assert_eq!(stale[1].historical_trust, Indeterminate);
    assert_ne!(stale[1].status(), Valid);

    // Renewal: verify, append fresh evidence, then timestamp again before expiry.
    let mut store = DssStore::from_evidence(&dss).unwrap();
    store
        .merge(&DssEvidence {
            ocsps: vec![pki.leaf_ocsp(OcspSpec::good(NOW - 91 * DAY))],
            ..Default::default()
        })
        .unwrap();
    let renewed = store.to_evidence();
    assert!(store.contains(EvidenceKind::Ocsp, &dss.ocsps[0]));
    let second = doc_timestamp(&pki.tsa, 3, NOW - 90 * DAY);
    let outcomes = verifier.verify_document(&[
        signature.slices(None, Some(&renewed)),
        first.slices(Some(&dss), Some(&renewed)),
        second.slices(Some(&renewed), Some(&renewed)),
    ]);
    assert_eq!(outcomes[0].profile, PadesProfile::BLTA);
    assert_eq!(outcomes[0].proven_time, Some(UnixTime(SIGNED_AT)));
    assert_eq!(outcomes[0].status(), Valid);
    assert_eq!(outcomes[1].current_trust, Indeterminate);
    assert_eq!(outcomes[1].historical_trust, Valid);
    assert_eq!(outcomes[1].status(), Valid);
    assert_eq!(outcomes[2].status(), Valid);

    // A second renewal applied after the old TSA expired cannot rescue it.
    let late = doc_timestamp(&pki.tsa, 3, NOW - 30 * DAY);
    let too_late = verifier.verify_document(&[
        signature.slices(None, Some(&renewed)),
        first.slices(Some(&dss), Some(&renewed)),
        late.slices(Some(&renewed), Some(&renewed)),
    ]);
    assert_eq!(too_late[0].trusted_time, Indeterminate);
    assert_ne!(too_late[0].status(), Valid);
}

// ---------------------------------------------------------------------------------------
// Current versus historical trust and revocation timing
// ---------------------------------------------------------------------------------------

fn expired_signer_pki() -> Pki {
    let mut options = PkiOptions::default();
    options.leaf.not_after = NOW - 10 * DAY;
    Pki::with(options)
}

#[test]
fn expired_signer_passes_historically_with_trusted_proof() {
    let pki = expired_signer_pki();
    let revision = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let dss = pki.lt_evidence(good_status());
    let out = check(&pki, &revision, Some(&dss));
    assert_eq!(out.current_trust, Indeterminate);
    assert_eq!(out.historical_trust, Valid);
    assert_eq!(out.profile, PadesProfile::BLT);
    assert_eq!(out.reason, Some(R::CertificateExpired));
    assert_eq!(out.status(), Valid);

    for policy in [TrustPolicy::Current, TrustPolicy::Both] {
        let strict = PadesVerifier::new(VerifierConfig {
            trust_policy: policy,
            ..config(&pki)
        });
        let out = strict.verify(revision.slices(None, Some(&dss)));
        assert_eq!(out.status(), Indeterminate);
        assert_eq!(out.reason, Some(R::CertificateExpired));
    }
}

#[test]
fn expired_signer_without_trusted_proof_is_indeterminate() {
    let pki = expired_signer_pki();
    let revision = signed_revision(&pki, 1, None);
    let dss = pki.lt_evidence(good_status());
    let out = check(&pki, &revision, Some(&dss));
    assert_eq!(out.integrity, Valid);
    assert_eq!(out.current_trust, Indeterminate);
    assert_eq!(out.historical_trust, Indeterminate);
    assert_eq!(out.trusted_time, Indeterminate);
    assert_eq!(out.profile, PadesProfile::BB);
    assert_eq!(out.reason, Some(R::NoTrustedTime));
    assert_eq!(out.status(), Indeterminate);
}

#[test]
fn revoked_before_signing_is_invalid() {
    let pki = Pki::new();
    let revision = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let dss = pki.lt_evidence(OcspSpec {
        status: OcspStatus::Revoked {
            at: SIGNED_AT - DAY,
            reason: Some(1),
        },
        this_update: SIGNED_AT + HOUR,
        next_update: Some(SIGNED_AT + 8 * DAY),
        invalidity: None,
    });
    let out = check(&pki, &revision, Some(&dss));
    assert_eq!(out.revocation, Invalid);
    assert_eq!(out.reason, Some(R::RevokedBeforeSigning));
    assert_eq!(out.profile, PadesProfile::BT);
    assert_eq!(out.status(), Invalid);

    // Without trusted time, a revoked signer cannot be shown to predate revocation.
    let bare = signed_revision(&pki, 1, None);
    let out = check(&pki, &bare, Some(&dss));
    assert_eq!(out.revocation, Indeterminate);
    assert_ne!(out.status(), Valid);
}

#[test]
fn later_revocation_is_judged_by_invalidity_date_reason_and_policy() {
    let pki = Pki::new();
    let revision = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let revoked_later = |invalidity| OcspSpec {
        status: OcspStatus::Revoked {
            at: SIGNED_AT + 10 * DAY,
            reason: Some(1),
        },
        this_update: SIGNED_AT + 11 * DAY,
        next_update: Some(SIGNED_AT + 18 * DAY),
        invalidity,
    };

    // Revoked after signing, but the key was compromised before it: invalid.
    let earlier = pki.lt_evidence(revoked_later(Some(SIGNED_AT - 2 * DAY)));
    let out = check(&pki, &revision, Some(&earlier));
    assert_eq!(out.revocation, Invalid);
    assert_eq!(out.reason, Some(R::RevokedBeforeSigning));

    // Same through a CRL entry.
    let leaf_crl = crl(
        &pki.inter,
        &pki.inter_key,
        SIGNED_AT + 11 * DAY,
        Some(SIGNED_AT + 18 * DAY),
        &[CrlEntry {
            serial: pki.leaf.cert.serial().to_vec(),
            at: SIGNED_AT + 10 * DAY,
            reason: Some(1),
            invalidity: Some(SIGNED_AT - 2 * DAY),
        }],
    );
    let crl_dss = DssEvidence {
        certs: vec![pki.inter.der.clone()],
        ocsps: Vec::new(),
        crls: vec![pki.root_crl(SIGNED_AT + HOUR), leaf_crl],
        vri: Default::default(),
    };
    let out = check(&pki, &revision, Some(&crl_dss));
    assert_eq!(out.revocation, Invalid);
    assert_eq!(out.reason, Some(R::RevokedBeforeSigning));

    // Revoked after the proven time with no earlier invalidity: still valid historically.
    let later = pki.lt_evidence(revoked_later(None));
    let out = check(&pki, &revision, Some(&later));
    assert_eq!(out.revocation, Valid);
    assert_eq!(out.status(), Valid);

    // A policy may treat any key compromise as invalidating.
    let strict = PadesVerifier::new(VerifierConfig {
        revocation: RevocationPolicy {
            key_compromise_invalidates_after_signing: true,
            ..RevocationPolicy::default()
        },
        ..config(&pki)
    });
    let out = strict.verify(revision.slices(None, Some(&later)));
    assert_eq!(out.revocation, Invalid);
    assert_eq!(out.reason, Some(R::Revoked));
}

#[test]
fn stale_or_unknown_status_is_indeterminate_never_valid() {
    let pki = Pki::new();
    let revision = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let stale = pki.lt_evidence(OcspSpec {
        status: OcspStatus::Good,
        this_update: SIGNED_AT - 30 * DAY,
        next_update: Some(SIGNED_AT - 23 * DAY),
        invalidity: None,
    });
    let out = check(&pki, &revision, Some(&stale));
    assert_eq!(out.revocation, Indeterminate);
    assert_eq!(out.reason, Some(R::StatusStale));
    assert_eq!(out.profile, PadesProfile::BT);

    let unknown = pki.lt_evidence(OcspSpec {
        status: OcspStatus::Unknown,
        ..good_status()
    });
    let out = check(&pki, &revision, Some(&unknown));
    assert_eq!(out.revocation, Indeterminate);
    assert_eq!(out.reason, Some(R::StatusUnknown));

    // A response signed by an unauthorized key does not count.
    let rogue_key = Key::generate();
    let forged = DssEvidence {
        certs: vec![pki.inter.der.clone()],
        ocsps: vec![ocsp(
            &pki.leaf,
            &pki.inter,
            (&rogue_key, None),
            good_status(),
        )],
        crls: vec![pki.root_crl(SIGNED_AT + HOUR)],
        vri: Default::default(),
    };
    let out = check(&pki, &revision, Some(&forged));
    assert_eq!(out.revocation, Indeterminate);
    assert_eq!(out.reason, Some(R::RevocationUnverifiable));
}

#[test]
fn unavailable_tsa_leaves_the_signature_at_b_b() {
    let pki = Pki::new();
    let binding = TimestampBinding::for_signature(b"signature value");
    let rejected = timestamp_response(2, None);
    assert_eq!(
        tsa::verify_response(&rejected, &binding, &pki.trust, &[], UnixTime(NOW)).unwrap_err(),
        PkiError::indeterminate(R::TimestampRejected)
    );
    let empty = timestamp_response(0, None);
    assert_eq!(
        tsa::verify_response(&empty, &binding, &pki.trust, &[], UnixTime(NOW)).unwrap_err(),
        PkiError::indeterminate(R::TimestampMissing)
    );
    let revision = signed_revision(&pki, 1, None);
    let dss = pki.lt_evidence(good_status());
    let out = check(&pki, &revision, Some(&dss));
    assert_eq!(out.profile, PadesProfile::BB);
    assert_eq!(out.trusted_time, Indeterminate);
    assert_ne!(out.status(), Valid);
}

#[test]
fn embedded_self_signed_root_outside_the_snapshot_grants_nothing() {
    let pki = Pki::new();
    let rogue = Pki::new();
    let codec = CmsCodec::new(vec![rogue.inter.cert.clone(), rogue.root.cert.clone()]);
    let (before, after) = pdf_bytes("rogue");
    let cms = rogue.pades_with(
        &codec,
        &rogue.leaf,
        &rogue.leaf_key,
        Revision::digest(&before, &after),
        Some((&rogue.tsa, SIGNED_AT)),
    );
    let revision = Revision {
        before,
        after,
        cms,
        index: 1,
        kind: SignatureKind::Approval,
    };
    let dss = rogue.lt_evidence(good_status());
    let out = check(&pki, &revision, Some(&dss));
    assert_eq!(out.integrity, Valid);
    assert_eq!(out.current_trust, Indeterminate);
    assert_eq!(out.trusted_time, Indeterminate);
    assert_eq!(out.reason, Some(R::NoTrustedPath));
    assert_ne!(out.status(), Valid);

    // The same signer is fine under its own snapshot.
    assert_eq!(check(&rogue, &revision, Some(&dss)).status(), Valid);
}

#[test]
fn anchors_are_bound_to_their_purpose_and_snapshot_signature() {
    let pki = Pki::new();
    // A signer under the TSA root is not trusted for signing.
    let key = Key::generate();
    let tsa_signer = issue(
        &CertSpec::signer("Wrong Purpose"),
        &key,
        Some((&pki.tsa_root, &pki.tsa_root_key)),
    );
    let wrong = validate_path(
        &tsa_signer.cert,
        &[],
        &pki.trust,
        Purpose::Signing,
        NOW,
        None,
    );
    assert_eq!(wrong.current, Indeterminate);
    assert_eq!(wrong.current_reason, Some(R::NoTrustedPath));

    // The trust list is accepted only with the regional trust-list signature.
    let signature = pki.trust_key.sign(&pki.trust_list.signed_bytes());
    let mut tampered = pki.trust_list.clone();
    tampered.version += 1;
    assert_eq!(
        TrustSnapshot::open(&tampered, &signature, &pki.trust_key.spki()).unwrap_err(),
        PkiError::invalid(R::TrustSnapshotInvalid)
    );
    let other = Key::generate();
    assert!(TrustSnapshot::open(&pki.trust_list, &signature, &other.spki()).is_err());
    let snapshot = TrustSnapshot::open(&pki.trust_list, &signature, &pki.trust_key.spki()).unwrap();
    assert_eq!(snapshot.version(), 7);
    assert_eq!(snapshot.policy_version(), 3);

    // An expired snapshot supports neither current nor historical trust.
    let late = validate_path(
        &pki.leaf.cert,
        std::slice::from_ref(&pki.inter.cert),
        &pki.trust,
        Purpose::Signing,
        NOW + 60 * DAY,
        Some(SIGNED_AT),
    );
    assert_eq!(late.current, Indeterminate);
    assert_eq!(late.current_reason, Some(R::TrustSnapshotExpired));
    assert_eq!(late.historical, Indeterminate);
    assert_eq!(late.historical_reason, Some(R::TrustSnapshotExpired));
}

#[test]
fn path_length_and_key_usage_constraints_are_enforced() {
    let pki = Pki::new();
    let sub_key = Key::generate();
    let sub = issue(
        &CertSpec::ca("Synthetic Sub CA", None),
        &sub_key,
        Some((&pki.inter, &pki.inter_key)),
    );
    let leaf_key = Key::generate();
    let leaf = issue(
        &CertSpec::signer("Deep Signer"),
        &leaf_key,
        Some((&sub, &sub_key)),
    );
    let deep = validate_path(
        &leaf.cert,
        &[sub.cert.clone(), pki.inter.cert.clone()],
        &pki.trust,
        Purpose::Signing,
        NOW,
        None,
    );
    assert_eq!(deep.current, Invalid);
    assert_eq!(deep.current_reason, Some(R::BasicConstraints));

    let mut spec = CertSpec::signer("CRL Signer Only");
    spec.key_usage = Some(maktab_sign_pki::path::key_usage::CRL_SIGN);
    let key = Key::generate();
    let wrong_usage = issue(&spec, &key, Some((&pki.inter, &pki.inter_key)));
    let out = validate_path(
        &wrong_usage.cert,
        std::slice::from_ref(&pki.inter.cert),
        &pki.trust,
        Purpose::Signing,
        NOW,
        None,
    );
    assert_eq!(out.current, Invalid);
    assert_eq!(out.current_reason, Some(R::KeyUsage));
}

// ---------------------------------------------------------------------------------------
// Golden DER rejection vectors
// ---------------------------------------------------------------------------------------

#[test]
fn signature_over_implicit_tag_encoding_is_rejected() {
    let pki = Pki::new();
    let digest = Digest32::of(b"two pdf slices");
    let attrs = raw_set(&pades_attributes(&digest, &pki.leaf.cert));
    let implicit = asn1::retag(&attrs, tag::explicit(0));
    let signature = pki.leaf_key.sign_prehash(&sha256_slices(&[&implicit]));
    let cms = raw_pades(&pki, attrs, signature);
    assert_eq!(
        signer_error(&cms, &digest),
        PkiError::invalid(R::ImplicitTagSigned)
    );
}

#[test]
fn double_hashed_signature_is_rejected() {
    let pki = Pki::new();
    let digest = Digest32::of(b"two pdf slices");
    let attrs = raw_set(&pades_attributes(&digest, &pki.leaf.cert));
    let once = sha256_slices(&[&attrs]);
    let signature = pki
        .leaf_key
        .sign_prehash(&sha256_slices(&[once.as_bytes()]));
    let cms = raw_pades(&pki, attrs, signature);
    assert_eq!(
        signer_error(&cms, &digest),
        PkiError::invalid(R::DoubleHashed)
    );
}

#[test]
fn duplicate_and_unsorted_signed_attributes_are_rejected() {
    let pki = Pki::new();
    let digest = Digest32::of(b"two pdf slices");
    let mut attrs = pades_attributes(&digest, &pki.leaf.cert);
    attrs.push(pades_cms::attribute(
        &oid::MESSAGE_DIGEST,
        &asn1::octet_string(Digest32::of(b"other").as_bytes()),
    ));
    attrs.sort();
    let set = raw_set(&attrs);
    let signature = pki.leaf_key.sign_prehash(&sha256_slices(&[&set]));
    let cms = raw_pades(&pki, set, signature);
    assert_eq!(
        pades_cms::parse_signed_data(&cms).unwrap_err(),
        PkiError::invalid(R::DuplicateAttribute)
    );

    let mut reversed = pades_attributes(&digest, &pki.leaf.cert);
    reversed.reverse();
    let set = raw_set(&reversed);
    let signature = pki.leaf_key.sign_prehash(&sha256_slices(&[&set]));
    let cms = raw_pades(&pki, set, signature);
    assert_eq!(
        pades_cms::parse_signed_data(&cms).unwrap_err(),
        PkiError::invalid(R::SignedAttributesNotDer)
    );
}

#[test]
fn substituted_leaf_certificate_is_rejected() {
    let pki = Pki::new();
    let digest = Digest32::of(b"two pdf slices");
    let impostor_key = Key::generate();
    let mut spec = CertSpec::signer("Impostor");
    spec.serial = pki.leaf.cert.serial().to_vec();
    let impostor = issue(&spec, &impostor_key, Some((&pki.inter, &pki.inter_key)));
    let attrs = raw_set(&pades_attributes(&digest, &pki.leaf.cert));
    let signature = pki.leaf_key.sign_prehash(&sha256_slices(&[&attrs]));
    let cms = signed_data(&SignedDataParts {
        econtent_type: oid::DATA,
        econtent: None,
        certs: vec![impostor.der.clone(), pki.inter.der.clone()],
        crls: Vec::new(),
        sid: &pki.leaf.cert,
        signed_attrs: attrs,
        signature,
        unsigned_attrs: Vec::new(),
        digest_alg: oid::SHA256,
        signature_alg: oid::ECDSA_WITH_SHA256,
    });
    assert_eq!(
        signer_error(&cms, &digest),
        PkiError::invalid(R::SigningCertificateMismatch)
    );
}

#[test]
fn altered_signature_octet_and_wrong_message_digest_are_rejected() {
    let pki = Pki::new();
    let digest = Digest32::of(b"two pdf slices");
    let cms = pki.pades(digest, None);
    let signature = pades_cms::parse_signed_data(&cms).unwrap().signer.signature;
    let at = cms
        .windows(signature.len())
        .position(|window| window == signature.as_slice())
        .unwrap();
    let mut altered = cms.clone();
    altered[at + signature.len() - 1] ^= 0x01;
    assert_eq!(
        signer_error(&altered, &digest),
        PkiError::invalid(R::SignatureInvalid)
    );
    assert_eq!(
        signer_error(&cms, &Digest32::of(b"other slices")),
        PkiError::invalid(R::MessageDigestMismatch)
    );

    // Through the verifier: bytes that differ from the signed revision fail integrity.
    let mut revision = signed_revision(&pki, 1, None);
    revision
        .after
        .extend_from_slice(b"% appended without a new revision\n");
    let out = check(&pki, &revision, None);
    assert_eq!(out.integrity, Invalid);
    assert_eq!(out.reason, Some(R::MessageDigestMismatch));
    assert_eq!(out.profile, PadesProfile::Unknown);
}

#[test]
fn timestamp_nonce_imprint_policy_and_eku_are_enforced() {
    let pki = Pki::new();
    let mut binding = TimestampBinding::for_signature(b"signature value");
    binding.nonce = Some(vec![0x12, 0x34]);
    binding.policies = vec![TSA_POLICY];
    let stamp = |imprint, nonce, policy| {
        timestamp_response(
            0,
            Some(pki.tsa.token(&StampSpec {
                imprint,
                gen_time: NOW - DAY,
                nonce,
                policy,
                extensions: Vec::new(),
            })),
        )
    };
    let verify =
        |response: &[u8]| tsa::verify_response(response, &binding, &pki.trust, &[], UnixTime(NOW));
    let good = verify(&stamp(binding.imprint, Some(vec![0x12, 0x34]), TSA_POLICY)).unwrap();
    assert_eq!(good.gen_time(), UnixTime(NOW - DAY));
    assert_eq!(good.tsa_current(), Valid);
    assert_eq!(
        verify(&stamp(binding.imprint, Some(vec![0x56, 0x78]), TSA_POLICY)).unwrap_err(),
        PkiError::invalid(R::TimestampNonceMismatch)
    );
    assert_eq!(
        verify(&stamp(binding.imprint, None, TSA_POLICY)).unwrap_err(),
        PkiError::invalid(R::TimestampNonceMismatch)
    );
    assert_eq!(
        verify(&stamp(
            Digest32::of(b"other"),
            Some(vec![0x12, 0x34]),
            TSA_POLICY
        ))
        .unwrap_err(),
        PkiError::invalid(R::TimestampImprintMismatch)
    );
    let other_policy = Oid::new_unwrap("1.3.6.1.4.1.55555.7.2");
    assert_eq!(
        verify(&stamp(
            binding.imprint,
            Some(vec![0x12, 0x34]),
            other_policy
        ))
        .unwrap_err(),
        PkiError::invalid(R::TimestampPolicyMismatch)
    );

    // The TSA EKU must be critical and timestamping-only.
    let key = Key::generate();
    let mut spec = CertSpec::tsa("Lax TSA");
    spec.eku = Some((vec![oid::KP_TIME_STAMPING], false));
    let cert = issue(&spec, &key, Some((&pki.tsa_root, &pki.tsa_root_key)));
    let lax = Tsa { key, cert };
    let token = lax.stamp(binding.imprint, NOW - DAY);
    let plain = TimestampBinding::new(binding.imprint);
    assert_eq!(
        tsa::verify_token(&token, &plain, &pki.trust, &[], UnixTime(NOW)).unwrap_err(),
        PkiError::invalid(R::ExtendedKeyUsage)
    );

    // A TSA chaining to the signing root, not a timestamping anchor, is untrusted.
    let key = Key::generate();
    let cert = issue(
        &CertSpec::tsa("Misplaced TSA"),
        &key,
        Some((&pki.root, &pki.root_key)),
    );
    let misplaced = Tsa { key, cert };
    let token = misplaced.stamp(binding.imprint, NOW - DAY);
    assert_eq!(
        tsa::verify_token(&token, &plain, &pki.trust, &[], UnixTime(NOW)).unwrap_err(),
        PkiError::indeterminate(R::TimestampUntrusted)
    );
}

#[test]
fn reservation_padding_and_size_caps() {
    let pki = Pki::new();
    let cms = pki.pades(Digest32::of(b"slices"), None);
    let mut padded = cms.clone();
    padded.extend([0u8; 64]);
    assert_eq!(parse_envelope(&padded).unwrap(), cms.as_slice());
    padded[cms.len() + 10] = 0x01;
    assert_eq!(
        parse_envelope(&padded).unwrap_err(),
        PkiError::invalid(R::NonzeroPadding)
    );

    let mut revision = signed_revision(&pki, 1, None);
    revision.cms.extend([0u8, 0, 0x20, 0]);
    let out = check(&pki, &revision, None);
    assert_eq!(out.integrity, Invalid);
    assert_eq!(out.reason, Some(R::NonzeroPadding));

    let oversized = vec![0u8; MAX_CMS_BYTES + 1];
    assert_eq!(
        parse_envelope(&oversized).unwrap_err(),
        PkiError::invalid(R::CmsTooLarge)
    );
    assert_eq!(
        pades_cms::parse_signed_data(&oversized).unwrap_err(),
        PkiError::invalid(R::CmsTooLarge)
    );
    // Indefinite-length (BER) encodings are not DER.
    assert!(parse_envelope(&[0x30, 0x80, 0x00, 0x00]).is_err());
}

#[test]
fn unknown_critical_extension_is_invalid() {
    let mut options = PkiOptions::default();
    options
        .leaf
        .extra
        .push((UNKNOWN_CRITICAL, true, asn1::null()));
    let pki = Pki::with(options);
    assert!(pki.leaf.cert.has_unknown_critical_extension());
    let revision = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let dss = pki.lt_evidence(good_status());
    let out = check(&pki, &revision, Some(&dss));
    assert_eq!(out.integrity, Valid);
    assert_eq!(out.current_trust, Invalid);
    assert_eq!(out.historical_trust, Invalid);
    assert_eq!(out.reason, Some(R::UnknownCriticalExtension));
    assert_eq!(out.status(), Invalid);
}

#[test]
fn rsa_signer_is_unsupported_never_valid() {
    let pki = Pki::new();
    let digest = Digest32::of(b"two pdf slices");
    let attrs = raw_set(&pades_attributes(&digest, &pki.leaf.cert));
    let signature = pki.leaf_key.sign_prehash(&sha256_slices(&[&attrs]));
    let cms = signed_data(&SignedDataParts {
        econtent_type: oid::DATA,
        econtent: None,
        certs: vec![pki.leaf.der.clone(), pki.inter.der.clone()],
        crls: Vec::new(),
        sid: &pki.leaf.cert,
        signed_attrs: attrs,
        signature,
        unsigned_attrs: Vec::new(),
        digest_alg: oid::SHA256,
        signature_alg: oid::SHA256_WITH_RSA,
    });
    assert_eq!(
        signer_error(&cms, &digest),
        PkiError::unsupported(R::UnsupportedAlgorithm)
    );
    let (before, after) = (b"%PDF rsa before <".to_vec(), b"> after".to_vec());
    let cms = {
        let digest = Revision::digest(&before, &after);
        let attrs = raw_set(&pades_attributes(&digest, &pki.leaf.cert));
        let signature = pki.leaf_key.sign_prehash(&sha256_slices(&[&attrs]));
        signed_data(&SignedDataParts {
            econtent_type: oid::DATA,
            econtent: None,
            certs: vec![pki.leaf.der.clone(), pki.inter.der.clone()],
            crls: Vec::new(),
            sid: &pki.leaf.cert,
            signed_attrs: attrs,
            signature,
            unsigned_attrs: Vec::new(),
            digest_alg: oid::SHA256,
            signature_alg: oid::RSASSA_PSS,
        })
    };
    let revision = Revision {
        before,
        after,
        cms,
        index: 1,
        kind: SignatureKind::Approval,
    };
    let out = check(&pki, &revision, None);
    assert_eq!(out.integrity, Unsupported);
    assert_eq!(out.reason, Some(R::UnsupportedAlgorithm));
    assert_ne!(out.status(), Valid);
}

// ---------------------------------------------------------------------------------------
// Codec, DSS and report plumbing
// ---------------------------------------------------------------------------------------

#[test]
fn codec_builds_unique_sorted_attributes_and_verifies_before_assembly() {
    let pki = Pki::new();
    let codec = pki.codec();
    let (before, after) = pdf_bytes("codec");
    let digest = Revision::digest(&before, &after);
    let request = codec.attributes(digest, &pki.leaf.cert).unwrap();
    assert_eq!(
        *request.prehash(),
        sha256_slices(&[request.signed_attributes()])
    );
    let set = asn1::parse_single(request.signed_attributes()).unwrap();
    assert_eq!(set.tag, tag::SET);
    let items = set.reader().read_all(8).unwrap();
    assert_eq!(items.len(), 3);
    let raw: Vec<&[u8]> = items.iter().map(|item| item.raw).collect();
    assert!(asn1::is_der_sorted(&raw));
    let signing_time = asn1::oid(&oid::SIGNING_TIME);
    assert!(!request
        .signed_attributes()
        .windows(signing_time.len())
        .any(|w| w == signing_time.as_slice()));

    // Wrong custodian key, double hashing custodian and altered octets are refused.
    let other = Key::generate();
    for wrong in [
        other.sign_prehash(request.prehash()),
        pki.leaf_key
            .sign_prehash(&Digest32::of(request.prehash().as_bytes())),
    ] {
        assert_eq!(
            codec
                .assemble(
                    request.clone(),
                    RemoteProof {
                        signature_der: wrong
                    },
                    None
                )
                .unwrap_err(),
            PkiError::invalid(R::SignatureInvalid)
        );
    }

    // A verified timestamp over other bytes cannot be attached.
    let signature = pki.leaf_key.sign_prehash(request.prehash());
    let unrelated = TimestampBinding::for_signature(b"another signature");
    let token = tsa::verify_response(
        &timestamp_response(0, Some(pki.tsa.stamp(unrelated.imprint, SIGNED_AT))),
        &unrelated,
        &pki.trust,
        &[],
        UnixTime(SIGNED_AT),
    )
    .unwrap();
    assert_eq!(
        codec
            .assemble(
                request.clone(),
                RemoteProof {
                    signature_der: signature.clone()
                },
                Some(token)
            )
            .unwrap_err(),
        PkiError::invalid(R::TimestampImprintMismatch)
    );

    // Round trip through the verifier.
    let cms = codec
        .assemble(
            request,
            RemoteProof {
                signature_der: signature,
            },
            None,
        )
        .unwrap();
    let view = pades_cms::parse_signed_data(cms.as_bytes()).unwrap();
    assert!(view.econtent.is_none());
    assert_eq!(view.certificates.len(), 2);
    assert!(!view.signer.signing_time);
    let revision = Revision {
        before,
        after,
        cms: cms.into_bytes(),
        index: 1,
        kind: SignatureKind::Approval,
    };
    let out = check(&pki, &revision, None);
    assert_eq!(out.integrity, Valid);
    assert_eq!(out.profile, PadesProfile::BB);
}

#[test]
fn dss_merge_dedupes_bounds_and_never_drops_evidence() {
    let pki = Pki::new();
    let first = pki.lt_evidence(good_status());
    let mut store = DssStore::new();
    let summary = store.merge(&first).unwrap();
    assert_eq!((summary.certs, summary.ocsps, summary.crls), (2, 1, 1));
    let again = store.merge(&first).unwrap();
    assert_eq!(again.duplicates, 4);
    assert_eq!(store.len(), 4);

    let newer = pki.leaf_ocsp(OcspSpec::good(NOW - DAY));
    store
        .merge(&DssEvidence {
            ocsps: vec![newer.clone()],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(store.ocsps().len(), 2);
    assert!(store.contains(EvidenceKind::Ocsp, &first.ocsps[0]));
    assert!(store.contains(EvidenceKind::Ocsp, &newer));
    assert_eq!(store.issuer_candidates(&pki.leaf.cert).len(), 1);

    let before = store.len();
    let oversized = DssEvidence {
        certs: vec![vec![0x30; MAX_CERT_BYTES + 1]],
        ocsps: vec![pki.leaf_ocsp(OcspSpec::good(NOW))],
        ..Default::default()
    };
    assert_eq!(
        store.merge(&oversized).unwrap_err(),
        PkiError::indeterminate(R::EvidenceLimit)
    );
    assert_eq!(store.len(), before);

    let flood = DssEvidence {
        crls: (0..MAX_DSS_ITEMS as u64)
            .map(|i| asn1::sequence(&[&asn1::small_integer(i)]))
            .collect(),
        ..Default::default()
    };
    assert!(store.merge(&flood).is_err());
    assert_eq!(store.len(), before);

    let malformed = DssEvidence {
        certs: vec![asn1::sequence(&[&asn1::null()])],
        ..Default::default()
    };
    assert!(store.merge(&malformed).is_err());
    assert_eq!(store.to_evidence().certs, first.certs);
}

#[test]
fn revision_reports_fail_closed() {
    let pki = Pki::new();
    let revision = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let dss = pki.lt_evidence(good_status());
    let slices = revision.slices(None, Some(&dss));
    let out = verifier(&pki).verify(revision.slices(None, Some(&dss)));
    let allowed = revision_report(
        &slices,
        &out,
        Valid,
        LaterChanges::AllowedFormOrSignature,
        false,
    );
    assert!(allowed.is_fully_verified());
    assert!(!allowed.covers_whole_document);
    assert_eq!(SignatureReport::new(vec![allowed.clone()]).overall(), Valid);

    let disallowed = revision_report(&slices, &out, Valid, LaterChanges::Disallowed, false);
    assert_eq!(disallowed.reason, Some(R::DisallowedChange));
    let report = SignatureReport::new(vec![allowed, disallowed]);
    assert_eq!(report.overall(), Invalid);
}

// ---------------------------------------------------------------------------------------
// Review round 1 regressions
// ---------------------------------------------------------------------------------------

/// Status for the leaf (issued by the intermediate) read from one OCSP response.
fn leaf_ocsp_status(
    pki: &Pki,
    response: &[u8],
    crls: &[&[u8]],
) -> Result<Option<StatusEvidence>, PkiError> {
    let policy = RevocationPolicy::default();
    let context = OcspContext {
        pool: &[],
        crls,
        policy: &policy,
        now: NOW,
    };
    ocsp_evidence(response, &pki.leaf.cert, &pki.inter.cert, &context)
}

fn unverifiable() -> PkiError {
    PkiError::indeterminate(R::RevocationUnverifiable)
}

fn leaf_crl_entry(pki: &Pki, at: u64, reason: u8) -> CrlEntry {
    CrlEntry {
        serial: pki.leaf.cert.serial().to_vec(),
        at,
        reason: Some(reason),
        invalidity: None,
    }
}

#[test]
fn ocsp_produced_at_cannot_be_backdated_by_an_expired_responder() {
    let pki = Pki::new();
    let key = Key::generate();
    let mut spec = CertSpec::responder("Retired OCSP Responder");
    spec.not_after = NOW - 100 * DAY;
    let retired = issue(&spec, &key, Some((&pki.inter, &pki.inter_key)));

    // Produced while the responder was valid, about that time: accepted.
    let honest = ocsp(&pki.leaf, &pki.inter, (&key, Some(&retired)), good_status());
    assert!(leaf_ocsp_status(&pki, &honest, &[]).unwrap().is_some());

    // `producedAt` backdated into the responder's validity while claiming 2026 status.
    let backdated = ocsp_with(
        &pki.leaf,
        &pki.inter,
        (&key, Some(&retired)),
        OcspSpec::good(NOW - DAY),
        &OcspExtras {
            produced_at: Some(SIGNED_AT),
            ..Default::default()
        },
    );
    assert_eq!(
        leaf_ocsp_status(&pki, &backdated, &[]).unwrap_err(),
        unverifiable()
    );

    // A future `producedAt` and a `nextUpdate` before `thisUpdate` are refused too.
    let future = ocsp_with(
        &pki.leaf,
        &pki.inter,
        (&pki.responder_key, Some(&pki.responder)),
        good_status(),
        &OcspExtras {
            produced_at: Some(NOW + DAY),
            ..Default::default()
        },
    );
    assert_eq!(
        leaf_ocsp_status(&pki, &future, &[]).unwrap_err(),
        unverifiable()
    );
    let inverted = pki.leaf_ocsp(OcspSpec {
        next_update: Some(SIGNED_AT),
        ..good_status()
    });
    assert_eq!(
        leaf_ocsp_status(&pki, &inverted, &[]).unwrap_err(),
        unverifiable()
    );

    // Through the verifier, the leaf status stays unproven.
    let revision = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let dss = DssEvidence {
        certs: vec![pki.inter.der.clone()],
        ocsps: vec![backdated],
        crls: vec![pki.root_crl(SIGNED_AT + HOUR)],
        vri: Default::default(),
    };
    let out = check(&pki, &revision, Some(&dss));
    assert_eq!(out.revocation, Indeterminate);
    assert_eq!(out.reason, Some(R::RevocationUnverifiable));
    assert_ne!(out.profile, PadesProfile::BLT);
}

#[test]
fn delegated_responder_without_nocheck_needs_its_own_status() {
    let pki = Pki::new();
    let key = Key::generate();
    let mut spec = CertSpec::responder("Checked OCSP Responder");
    spec.extra.clear();
    let checked = issue(&spec, &key, Some((&pki.inter, &pki.inter_key)));
    assert!(!checked.cert.ocsp_no_check());
    let response = ocsp(&pki.leaf, &pki.inter, (&key, Some(&checked)), good_status());

    // Nothing proves the responder unrevoked.
    assert_eq!(
        leaf_ocsp_status(&pki, &response, &[]).unwrap_err(),
        unverifiable()
    );

    // The CA's CRL shows it unrevoked when it signed.
    let clean = crl(
        &pki.inter,
        &pki.inter_key,
        SIGNED_AT + 2 * HOUR,
        Some(SIGNED_AT + 8 * DAY),
        &[],
    );
    assert!(leaf_ocsp_status(&pki, &response, &[clean.as_slice()])
        .unwrap()
        .is_some());

    // The CA revoked the responder before it signed.
    let revoked = crl(
        &pki.inter,
        &pki.inter_key,
        SIGNED_AT + 2 * HOUR,
        Some(SIGNED_AT + 8 * DAY),
        &[CrlEntry {
            serial: checked.cert.serial().to_vec(),
            at: SIGNED_AT - DAY,
            reason: Some(revocation::REASON_KEY_COMPROMISE),
            invalidity: None,
        }],
    );
    assert_eq!(
        leaf_ocsp_status(&pki, &response, &[revoked.as_slice()]).unwrap_err(),
        PkiError::invalid(R::RevokedBeforeSigning)
    );
}

#[test]
fn unknown_critical_ocsp_response_extension_is_rejected() {
    let pki = Pki::new();
    let signer = (&pki.responder_key, Some(&pki.responder));
    let critical = ocsp_with(
        &pki.leaf,
        &pki.inter,
        signer,
        good_status(),
        &OcspExtras {
            response_extensions: vec![ext(&UNKNOWN_CRITICAL, true, &asn1::null())],
            ..Default::default()
        },
    );
    assert_eq!(
        leaf_ocsp_status(&pki, &critical, &[]).unwrap_err(),
        unverifiable()
    );

    // Non-critical extensions and a critical nonce are fine.
    let benign = ocsp_with(
        &pki.leaf,
        &pki.inter,
        signer,
        good_status(),
        &OcspExtras {
            response_extensions: vec![
                ext(&UNKNOWN_CRITICAL, false, &asn1::null()),
                ext(&oid::OCSP_NONCE, true, &asn1::octet_string(b"nonce")),
            ],
            ..Default::default()
        },
    );
    assert!(leaf_ocsp_status(&pki, &benign, &[]).unwrap().is_some());

    let revision = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let dss = DssEvidence {
        ocsps: vec![critical],
        ..pki.lt_evidence(good_status())
    };
    let out = check(&pki, &revision, Some(&dss));
    assert_eq!(out.revocation, Indeterminate);
    assert_eq!(out.reason, Some(R::RevocationUnverifiable));
}

#[test]
fn ocsp_responder_id_must_name_the_signer() {
    let pki = Pki::new();
    let signer = (&pki.responder_key, Some(&pki.responder));
    let by_key = |hash: Vec<u8>| {
        ocsp_with(
            &pki.leaf,
            &pki.inter,
            signer,
            good_status(),
            &OcspExtras {
                by_key: Some(hash),
                ..Default::default()
            },
        )
    };
    // `byKey` with the responder's SHA-1 key hash.
    let named = by_key(key_hash(&pki.responder.cert).to_vec());
    assert!(leaf_ocsp_status(&pki, &named, &[]).unwrap().is_some());
    // `byKey` naming another key, even with a valid signature.
    let misnamed = by_key(key_hash(&pki.inter.cert).to_vec());
    assert_eq!(
        leaf_ocsp_status(&pki, &misnamed, &[]).unwrap_err(),
        unverifiable()
    );
    // Signed by the CA but naming the delegated responder.
    let crossed = ocsp(
        &pki.leaf,
        &pki.inter,
        (&pki.inter_key, Some(&pki.responder)),
        good_status(),
    );
    assert_eq!(
        leaf_ocsp_status(&pki, &crossed, &[]).unwrap_err(),
        unverifiable()
    );
    // Signed by the CA and naming the CA.
    let direct = ocsp(&pki.leaf, &pki.inter, (&pki.inter_key, None), good_status());
    assert!(leaf_ocsp_status(&pki, &direct, &[]).unwrap().is_some());
}

#[test]
fn historical_status_must_postdate_signing_and_precede_expiry() {
    // A cached `good` response from before signing proves nothing about signing time.
    let pki = Pki::new();
    let revision = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let cached = pki.lt_evidence(OcspSpec::good(SIGNED_AT - HOUR));
    let out = check(&pki, &revision, Some(&cached));
    assert_eq!(out.revocation, Indeterminate);
    assert_eq!(out.reason, Some(R::StatusStale));
    assert_eq!(out.profile, PadesProfile::BT);

    // A CRL issued after the certificate expired may simply have dropped it.
    let pki = expired_signer_pki();
    let revision = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let crl_dss = |leaf_crl: Vec<u8>| DssEvidence {
        certs: vec![pki.inter.der.clone()],
        ocsps: Vec::new(),
        crls: vec![pki.root_crl(SIGNED_AT + HOUR), leaf_crl],
        vri: Default::default(),
    };
    let after_expiry = crl(
        &pki.inter,
        &pki.inter_key,
        NOW - DAY,
        Some(NOW + 6 * DAY),
        &[],
    );
    let out = check(&pki, &revision, Some(&crl_dss(after_expiry)));
    assert_eq!(out.revocation, Indeterminate);
    assert_eq!(out.reason, Some(R::StatusStale));

    // Issued after signing and before expiry, the same CRL covers the signature.
    let before_expiry = crl(
        &pki.inter,
        &pki.inter_key,
        SIGNED_AT + HOUR,
        Some(SIGNED_AT + 8 * DAY),
        &[],
    );
    let out = check(&pki, &revision, Some(&crl_dss(before_expiry)));
    assert_eq!(out.revocation, Valid);
    assert_eq!(out.profile, PadesProfile::BLT);
}

#[test]
fn expired_next_update_is_stale_even_when_this_update_is_recent() {
    let policy = RevocationPolicy::default();
    let skew = policy.max_clock_skew_secs;
    let good = |this_update: u64, next_update: Option<u64>| StatusEvidence {
        kind: revocation::EvidenceKind::Crl,
        this_update,
        next_update,
        state: CertState::Good,
    };
    let not_after = NOW + 365 * DAY;
    // `thisUpdate` within the skew no longer excuses a `nextUpdate` long gone.
    let expired = good(NOW - 60, Some(NOW - HOUR));
    let out = decide(&[expired], None, &policy, None, NOW, not_after);
    assert_eq!(out.status, Indeterminate);
    assert_eq!(out.reason, Some(R::StatusStale));
    // A `nextUpdate` just inside the skew is tolerated.
    let edge = good(NOW - HOUR, Some(NOW - skew / 2));
    assert_eq!(
        decide(&[edge], None, &policy, None, NOW, not_after).status,
        Valid
    );
    // Without `nextUpdate`, status older than the maximum age is stale.
    let old = good(NOW - policy.max_status_age_secs - HOUR, None);
    assert_eq!(
        decide(&[old], None, &policy, None, NOW, not_after).status,
        Indeterminate
    );
}

/// A TSA under the trusted TSA root and a root CRL, issued at `crl_at`, revoking it at
/// `revoked_at`.
fn revoked_tsa(pki: &Pki, revoked_at: u64, crl_at: u64) -> (Tsa, Vec<u8>) {
    let authority = pki.extra_tsa(NOW + 3 * 365 * DAY);
    let list = crl(
        &pki.tsa_root,
        &pki.tsa_root_key,
        crl_at,
        Some(crl_at + 30 * DAY),
        &[CrlEntry {
            serial: authority.cert.cert.serial().to_vec(),
            at: revoked_at,
            reason: Some(revocation::REASON_KEY_COMPROMISE),
            invalidity: None,
        }],
    );
    (authority, list)
}

#[test]
fn revoked_signature_tsa_proves_no_time() {
    let pki = Pki::new();
    let (authority, tsa_crl) = revoked_tsa(&pki, SIGNED_AT - DAY, NOW - DAY);
    let signature = signed_revision(&pki, 1, Some((&authority, SIGNED_AT)));
    let mut dss = pki.lt_evidence(good_status());
    dss.crls.push(tsa_crl);
    let stamp = doc_timestamp(&pki.tsa, 2, NOW - 10 * DAY);
    let outcomes = verifier(&pki).verify_document(&[
        signature.slices(None, Some(&dss)),
        stamp.slices(Some(&dss), Some(&dss)),
    ]);
    assert_eq!(outcomes[0].trusted_time, Invalid);
    assert_eq!(outcomes[0].proven_time, None);
    assert_eq!(outcomes[0].historical_trust, Indeterminate);
    assert_eq!(outcomes[0].profile, PadesProfile::BB);
    assert_ne!(outcomes[0].status(), Valid);
    // The healthy TSA's document timestamp is unaffected by the same CRL.
    assert_eq!(outcomes[1].profile, PadesProfile::BLTA);
    assert_eq!(outcomes[1].status(), Valid);
}

#[test]
fn revoked_document_timestamp_extends_nothing() {
    let pki = Pki::new();
    let old_tsa = pki.extra_tsa(NOW - 60 * DAY);
    let signature = signed_revision(&pki, 1, Some((&old_tsa, SIGNED_AT)));
    let first = doc_timestamp(&old_tsa, 2, NOW - 150 * DAY);
    let (revoked, tsa_crl) = revoked_tsa(&pki, NOW - 120 * DAY, NOW - 89 * DAY);
    let mut dss = pki.lt_evidence(good_status());
    dss.crls.push(tsa_crl);
    let verifier = verifier(&pki);

    // Control: an unrevoked TSA re-stamping in time keeps the expired one trusted.
    let fresh = pki.extra_tsa(NOW + 3 * 365 * DAY);
    let renewal = doc_timestamp(&fresh, 3, NOW - 90 * DAY);
    let renewed = verifier.verify_document(&[
        signature.slices(None, Some(&dss)),
        first.slices(Some(&dss), Some(&dss)),
        renewal.slices(Some(&dss), Some(&dss)),
    ]);
    assert_eq!(renewed[0].profile, PadesProfile::BLTA);
    assert_eq!(renewed[0].status(), Valid);
    assert_eq!(renewed[1].status(), Valid);
    assert_eq!(renewed[2].profile, PadesProfile::BLTA);

    // The same renewal by a TSA revoked before it stamped.
    let second = doc_timestamp(&revoked, 3, NOW - 90 * DAY);
    let outcomes = verifier.verify_document(&[
        signature.slices(None, Some(&dss)),
        first.slices(Some(&dss), Some(&dss)),
        second.slices(Some(&dss), Some(&dss)),
    ]);
    assert_eq!(outcomes[0].trusted_time, Indeterminate);
    assert_ne!(outcomes[0].profile, PadesProfile::BLTA);
    assert_ne!(outcomes[0].status(), Valid);
    assert_eq!(outcomes[1].historical_trust, Indeterminate);
    assert_ne!(outcomes[1].profile, PadesProfile::BLTA);
    assert_eq!(outcomes[2].revocation, Invalid);
    assert_eq!(outcomes[2].reason, Some(R::TimestampUntrusted));
    assert_eq!(outcomes[2].profile, PadesProfile::Unknown);
    assert_ne!(outcomes[2].status(), Valid);
}

fn signing_path(pki: &Pki, cert: &Certificate, pool: &[Certificate]) -> PathCheck {
    validate_path(cert, pool, &pki.trust, Purpose::Signing, NOW, None)
}

#[test]
fn signer_and_issuer_extended_key_usage_is_enforced() {
    let pki = Pki::new();
    let signer_with = |purpose: Oid| {
        let mut spec = CertSpec::signer("EKU Signer");
        spec.eku = Some((vec![purpose], false));
        issue(&spec, &Key::generate(), Some((&pki.inter, &pki.inter_key)))
    };
    let inter = [pki.inter.cert.clone()];
    for purpose in [
        oid::KP_OCSP_SIGNING,
        oid::KP_SERVER_AUTH,
        oid::KP_TIME_STAMPING,
    ] {
        let out = signing_path(&pki, &signer_with(purpose).cert, &inter);
        assert_eq!(out.current, Invalid);
        assert_eq!(out.current_reason, Some(R::ExtendedKeyUsage));
    }
    for purpose in [
        oid::KP_DOCUMENT_SIGNING,
        oid::KP_EMAIL_PROTECTION,
        oid::ADOBE_AUTHENTIC_DOCUMENTS,
        oid::ANY_EXTENDED_KEY_USAGE,
    ] {
        let out = signing_path(&pki, &signer_with(purpose).cert, &inter);
        assert_eq!(out.current, Valid);
    }

    // An intermediate restricted to TLS cannot issue document signers.
    let ca_with = |purpose: Oid| {
        let key = Key::generate();
        let mut spec = CertSpec::ca("Synthetic Restricted CA", Some(0));
        spec.eku = Some((vec![purpose], false));
        let ca = issue(&spec, &key, Some((&pki.root, &pki.root_key)));
        let leaf = issue(
            &CertSpec::signer("Restricted Signer"),
            &Key::generate(),
            Some((&ca, &key)),
        );
        (ca, leaf)
    };
    let (tls_ca, leaf) = ca_with(oid::KP_SERVER_AUTH);
    let out = signing_path(&pki, &leaf.cert, std::slice::from_ref(&tls_ca.cert));
    assert_eq!(out.current, Invalid);
    assert_eq!(out.current_reason, Some(R::ExtendedKeyUsage));
    let (signing_ca, leaf) = ca_with(oid::KP_DOCUMENT_SIGNING);
    let out = signing_path(&pki, &leaf.cert, std::slice::from_ref(&signing_ca.cert));
    assert_eq!(out.current, Valid);
}

#[test]
fn b_lta_needs_the_stamped_dss_to_prove_the_chain() {
    let pki = Pki::new();
    let signature = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let dss = pki.lt_evidence(good_status());
    let verifier = verifier(&pki);

    // An empty /DSS before the document timestamp proves nothing.
    let empty = DssEvidence::default();
    let stamp = doc_timestamp(&pki.tsa, 2, NOW - 10 * DAY);
    let outcomes = verifier.verify_document(&[
        signature.slices(None, Some(&dss)),
        stamp.slices(Some(&empty), Some(&dss)),
    ]);
    assert_eq!(outcomes[0].profile, PadesProfile::BLT);
    assert_eq!(outcomes[0].status(), Valid);

    // A second signer whose status was only added after the document timestamp.
    let second_key = Key::generate();
    let second_leaf = issue(
        &CertSpec::signer("Second Signer"),
        &second_key,
        Some((&pki.inter, &pki.inter_key)),
    );
    let (before, after) = pdf_bytes("second signer");
    let cms = pki.pades_with(
        &pki.codec(),
        &second_leaf,
        &second_key,
        Revision::digest(&before, &after),
        Some((&pki.tsa, SIGNED_AT)),
    );
    let second = Revision {
        before,
        after,
        cms,
        index: 2,
        kind: SignatureKind::Approval,
    };
    let mut full = dss.clone();
    full.ocsps.push(ocsp(
        &second_leaf,
        &pki.inter,
        (&pki.responder_key, Some(&pki.responder)),
        good_status(),
    ));
    let stamp = doc_timestamp(&pki.tsa, 3, NOW - 10 * DAY);
    let outcomes = verifier.verify_document(&[
        signature.slices(None, Some(&full)),
        second.slices(None, Some(&full)),
        stamp.slices(Some(&dss), Some(&full)),
    ]);
    assert_eq!(outcomes[0].profile, PadesProfile::BLTA);
    assert_eq!(outcomes[1].profile, PadesProfile::BLT);
    assert_eq!(outcomes[1].status(), Valid);

    // Once the stamped DSS covers both chains, both reach B-LTA.
    let outcomes = verifier.verify_document(&[
        signature.slices(None, Some(&full)),
        second.slices(None, Some(&full)),
        stamp.slices(Some(&full), Some(&full)),
    ]);
    assert_eq!(outcomes[0].profile, PadesProfile::BLTA);
    assert_eq!(outcomes[1].profile, PadesProfile::BLTA);
}

/// Timestamped PAdES CMS for the leaf that carries `crls` in `SignedData.crls`.
fn pades_with_cms_crls(pki: &Pki, digest: &Digest32, crls: Vec<Vec<u8>>) -> Vec<u8> {
    let attrs = raw_set(&pades_attributes(digest, &pki.leaf.cert));
    let signature = pki.leaf_key.sign_prehash(&sha256_slices(&[&attrs]));
    let token = pki.tsa.stamp(sha256_slices(&[&signature]), SIGNED_AT);
    signed_data(&SignedDataParts {
        econtent_type: oid::DATA,
        econtent: None,
        certs: vec![pki.leaf.der.clone(), pki.inter.der.clone()],
        crls,
        sid: &pki.leaf.cert,
        signed_attrs: attrs,
        signature,
        unsigned_attrs: vec![pades_cms::attribute(
            &oid::SIGNATURE_TIME_STAMP_TOKEN,
            &token,
        )],
        digest_alg: oid::SHA256,
        signature_alg: oid::ECDSA_WITH_SHA256,
    })
}

#[test]
fn cms_embedded_crl_revocation_is_never_hidden_by_dss() {
    let pki = Pki::new();
    let dss = pki.lt_evidence(good_status());
    let (before, after) = pdf_bytes("cms crls");
    let digest = Revision::digest(&before, &after);
    let revision = |entries: Vec<CrlEntry>| Revision {
        before: before.clone(),
        after: after.clone(),
        cms: pades_with_cms_crls(
            &pki,
            &digest,
            vec![crl(
                &pki.inter,
                &pki.inter_key,
                SIGNED_AT + HOUR,
                Some(SIGNED_AT + 8 * DAY),
                &entries,
            )],
        ),
        index: 1,
        kind: SignatureKind::Approval,
    };

    // Control: a clean embedded CRL agrees with the DSS.
    let out = check(&pki, &revision(Vec::new()), Some(&dss));
    assert_eq!(out.integrity, Valid);
    assert_eq!(out.profile, PadesProfile::BLT);
    assert_eq!(out.status(), Valid);

    // The embedded CRL revokes the signer before signing; the DSS says good.
    let revoking = vec![leaf_crl_entry(
        &pki,
        SIGNED_AT - DAY,
        revocation::REASON_KEY_COMPROMISE,
    )];
    let out = check(&pki, &revision(revoking), Some(&dss));
    assert_eq!(out.integrity, Valid);
    assert_eq!(out.trusted_time, Valid);
    assert_eq!(out.revocation, Invalid);
    assert_eq!(out.reason, Some(R::RevokedBeforeSigning));
    assert_eq!(out.profile, PadesProfile::BT);
    assert_eq!(out.status(), Invalid);
}

#[test]
fn expired_trust_snapshot_rejects_timestamps_and_historical_trust() {
    let pki = Pki::new();
    let binding = TimestampBinding::new(Digest32::of(b"document"));
    let token = pki.tsa.stamp(binding.imprint, NOW - DAY);
    assert!(tsa::verify_token(&token, &binding, &pki.trust, &[], UnixTime(NOW)).is_ok());
    let later = UnixTime(NOW + 60 * DAY);
    assert_eq!(
        tsa::verify_token(&token, &binding, &pki.trust, &[], later).unwrap_err(),
        PkiError::indeterminate(R::TrustSnapshotExpired)
    );
    let response = timestamp_response(0, Some(token));
    assert_eq!(
        tsa::verify_response(&response, &binding, &pki.trust, &[], later).unwrap_err(),
        PkiError::indeterminate(R::TrustSnapshotExpired)
    );

    let revision = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let dss = pki.lt_evidence(good_status());
    let late = PadesVerifier::new(VerifierConfig::new(pki.trust.clone(), later));
    let out = late.verify(revision.slices(None, Some(&dss)));
    assert_eq!(out.current_trust, Indeterminate);
    assert_eq!(out.historical_trust, Indeterminate);
    assert_eq!(out.reason, Some(R::TrustSnapshotExpired));
    assert_ne!(out.status(), Valid);
}

fn issuer_serial(issuer: &[u8], serial: &[u8]) -> Vec<u8> {
    let names = asn1::sequence(&[&asn1::constructed(tag::explicit(4), &[issuer])]);
    asn1::sequence(&[&names, &asn1::encode(tag::INTEGER, serial)])
}

/// Signed PAdES CMS whose `signingCertificateV2` names the leaf by hash plus `issuer_serial`.
fn cms_with_issuer_serial(pki: &Pki, digest: &Digest32, issuer_serial: &[u8]) -> Vec<u8> {
    let cert_id = asn1::sequence(&[
        &asn1::octet_string(pki.leaf.cert.digest().as_bytes()),
        issuer_serial,
    ]);
    let ess = asn1::sequence(&[&asn1::sequence(&[&cert_id])]);
    let mut attrs = vec![
        pades_cms::attribute(&oid::CONTENT_TYPE, &asn1::oid(&oid::DATA)),
        pades_cms::attribute(&oid::MESSAGE_DIGEST, &asn1::octet_string(digest.as_bytes())),
        pades_cms::attribute(&oid::SIGNING_CERTIFICATE_V2, &ess),
    ];
    attrs.sort();
    let set = raw_set(&attrs);
    let signature = pki.leaf_key.sign_prehash(&sha256_slices(&[&set]));
    raw_pades(pki, set, signature)
}

#[test]
fn ess_issuer_serial_must_name_the_signer() {
    let pki = Pki::new();
    let digest = Digest32::of(b"two pdf slices");
    let leaf = &pki.leaf.cert;

    let matching = issuer_serial(leaf.issuer(), leaf.serial());
    let cms = cms_with_issuer_serial(&pki, &digest, &matching);
    let view = pades_cms::parse_signed_data(&cms).unwrap();
    assert_eq!(
        verify_signer(&view, &oid::DATA, &digest, &[]).unwrap(),
        *leaf
    );

    let mismatch = PkiError::invalid(R::SigningCertificateMismatch);
    let wrong_serial = issuer_serial(leaf.issuer(), pki.inter.cert.serial());
    let cms = cms_with_issuer_serial(&pki, &digest, &wrong_serial);
    assert_eq!(signer_error(&cms, &digest), mismatch);
    let wrong_issuer = issuer_serial(&name("Synthetic Other CA"), leaf.serial());
    let cms = cms_with_issuer_serial(&pki, &digest, &wrong_issuer);
    assert_eq!(signer_error(&cms, &digest), mismatch);

    // No GeneralNames, or a name that is not a directoryName.
    let malformed = PkiError::invalid(R::CmsMalformed);
    let missing_names = asn1::sequence(&[&asn1::encode(tag::INTEGER, leaf.serial())]);
    let cms = cms_with_issuer_serial(&pki, &digest, &missing_names);
    assert_eq!(pades_cms::parse_signed_data(&cms).unwrap_err(), malformed);
    let uri_name = asn1::sequence(&[
        &asn1::sequence(&[&asn1::encode(0x86, b"https://ca.invalid")]),
        &asn1::encode(tag::INTEGER, leaf.serial()),
    ]);
    let cms = cms_with_issuer_serial(&pki, &digest, &uri_name);
    assert_eq!(pades_cms::parse_signed_data(&cms).unwrap_err(), malformed);
}

/// A TSTInfo with fixed fields followed by `tail`.
fn tst_info_with(tail: &[&[u8]]) -> Vec<u8> {
    let mut parts = vec![
        asn1::small_integer(1),
        asn1::oid(&TSA_POLICY),
        asn1::sequence(&[
            &asn1::algorithm_identifier(&oid::SHA256),
            &asn1::octet_string(&[7u8; 32]),
        ]),
        asn1::small_integer(42),
        asn1::generalized_time(NOW - DAY),
    ];
    parts.extend(tail.iter().map(|part| part.to_vec()));
    let refs: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
    asn1::sequence(&refs)
}

fn tst_extensions(critical: bool) -> Vec<u8> {
    asn1::retag(
        &asn1::sequence(&[&ext(&UNKNOWN_CRITICAL, critical, &asn1::null())]),
        tag::explicit(1),
    )
}

#[test]
fn tst_info_is_strict_der_without_critical_extensions() {
    assert!(tsa::parse_tst_info(&tst_info_with(&[])).is_ok());

    // Non-DER hidden inside the otherwise ignored `tsa [0]` field.
    let hidden = asn1::constructed(
        tag::explicit(0),
        &[&asn1::encode(0x24, &asn1::octet_string(b"x"))],
    );
    assert_eq!(
        tsa::parse_tst_info(&tst_info_with(&[&hidden])).unwrap_err(),
        PkiError::invalid(R::NotDer)
    );

    assert!(tsa::parse_tst_info(&tst_info_with(&[&tst_extensions(false)])).is_ok());
    assert_eq!(
        tsa::parse_tst_info(&tst_info_with(&[&tst_extensions(true)])).unwrap_err(),
        PkiError::invalid(R::UnknownCriticalExtension)
    );

    // The same through a signed token.
    let pki = Pki::new();
    let imprint = Digest32::of(b"document");
    let token = pki.tsa.token(&StampSpec {
        imprint,
        gen_time: NOW - DAY,
        nonce: None,
        policy: TSA_POLICY,
        extensions: vec![ext(&UNKNOWN_CRITICAL, true, &asn1::null())],
    });
    let binding = TimestampBinding::new(imprint);
    assert_eq!(
        tsa::verify_token(&token, &binding, &pki.trust, &[], UnixTime(NOW)).unwrap_err(),
        PkiError::invalid(R::UnknownCriticalExtension)
    );
}

#[test]
fn timestamp_nonce_compares_canonical_integers() {
    let pki = Pki::new();
    let imprint = Digest32::of(b"signature value");
    let verify = |requested: Vec<u8>, echoed: Vec<u8>| {
        let mut binding = TimestampBinding::new(imprint);
        binding.nonce = Some(requested);
        let token = pki.tsa.token(&StampSpec {
            imprint,
            gen_time: NOW - DAY,
            nonce: Some(echoed),
            policy: TSA_POLICY,
            extensions: Vec::new(),
        });
        tsa::verify_token(&token, &binding, &pki.trust, &[], UnixTime(NOW))
    };
    assert!(verify(vec![0x80, 0x01, 0x02], vec![0x80, 0x01, 0x02]).is_ok());
    assert!(verify(vec![0xff; 8], vec![0xff; 8]).is_ok());
    assert!(verify(vec![0x00, 0x12, 0x34], vec![0x12, 0x34]).is_ok());
    assert_eq!(
        verify(vec![0x80, 0x01], vec![0x01, 0x80]).unwrap_err(),
        PkiError::invalid(R::TimestampNonceMismatch)
    );
}

#[test]
fn tsa_clock_slightly_ahead_still_proves_time() {
    let pki = Pki::new();
    let inter = [pki.inter.cert.clone()];
    let at = |proven: u64| {
        validate_path(
            &pki.leaf.cert,
            &inter,
            &pki.trust,
            Purpose::Signing,
            NOW,
            Some(proven),
        )
    };
    assert_eq!(at(NOW + 2).historical, Valid);
    assert_eq!(at(NOW + tsa::MAX_TSA_CLOCK_SKEW_SECS).historical, Valid);
    let far = at(NOW + tsa::MAX_TSA_CLOCK_SKEW_SECS + 1);
    assert_eq!(far.historical, Indeterminate);
    assert_eq!(far.historical_reason, Some(R::NoTrustedTime));

    let revision = signed_revision(&pki, 1, Some((&pki.tsa, NOW + 2)));
    let out = check(&pki, &revision, None);
    assert_eq!(out.trusted_time, Valid);
    assert_eq!(out.historical_trust, Valid);
    assert_eq!(out.proven_time, Some(UnixTime(NOW)));
    assert_eq!(out.profile, PadesProfile::BT);
}

fn with_vri(key: &str, vri: VriEvidence) -> DssEvidence {
    DssEvidence {
        vri: [(key.to_owned(), Arc::new(vri))].into_iter().collect(),
        ..Default::default()
    }
}

fn dss_item(i: u64) -> Vec<u8> {
    asn1::sequence(&[&asn1::small_integer(i)])
}

#[test]
fn dss_vri_merge_counts_the_budget_and_keeps_new_material() {
    let key = "0123456789ABCDEF0123456789ABCDEF01234567";

    // TU and TS count toward the byte budget.
    let mut store = DssStore::new();
    let tu = b"D:20260601000000Z".to_vec();
    let first = VriEvidence {
        ocsps: vec![dss_item(1)],
        tu: Some(tu.clone()),
        ts: Some(dss_item(9)),
        ..Default::default()
    };
    let summary = store.merge(&with_vri(key, first)).unwrap();
    assert_eq!(summary.vri, 1);
    assert_eq!(
        store.total_bytes(),
        dss_item(1).len() + tu.len() + dss_item(9).len()
    );

    // Material under a known VRI key is still merged.
    let again = VriEvidence {
        ocsps: vec![dss_item(2)],
        ..Default::default()
    };
    let summary = store.merge(&with_vri(key, again)).unwrap();
    assert_eq!(summary.vri, 0);
    assert_eq!(summary.ocsps, 1);
    assert_eq!(summary.duplicates, 1);
    assert!(store.contains(EvidenceKind::Ocsp, &dss_item(2)));

    // A timestamp stream larger than any CMS object is refused.
    let huge = VriEvidence {
        ts: Some(vec![0x30; MAX_CMS_BYTES + 1]),
        ..Default::default()
    };
    let before = store.total_bytes();
    assert_eq!(
        store
            .merge(&with_vri("1123456789ABCDEF0123456789ABCDEF01234567", huge))
            .unwrap_err(),
        PkiError::indeterminate(R::EvidenceLimit)
    );
    assert_eq!(store.total_bytes(), before);

    // The item cap is checked again after the VRI material lands.
    let mut nearly_full = DssStore::new();
    nearly_full
        .merge(&DssEvidence {
            crls: (0..MAX_DSS_ITEMS as u64 - 1).map(dss_item).collect(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(nearly_full.len(), MAX_DSS_ITEMS - 1);
    let last = VriEvidence {
        crls: vec![dss_item(u64::MAX)],
        ..Default::default()
    };
    assert_eq!(
        nearly_full.merge(&with_vri(key, last)).unwrap_err(),
        PkiError::indeterminate(R::EvidenceLimit)
    );
    assert_eq!(nearly_full.len(), MAX_DSS_ITEMS - 1);
}

#[test]
fn renewed_intermediate_is_found_next_to_an_expired_one() {
    let pki = Pki::new();
    let mut spec = CertSpec::ca("Synthetic Issuing CA", Some(0));
    spec.not_after = NOW - 100 * DAY;
    let expired = issue(&spec, &pki.inter_key, Some((&pki.root, &pki.root_key)));
    assert_eq!(expired.cert.subject(), pki.inter.cert.subject());

    let pool = [expired.cert.clone(), pki.inter.cert.clone()];
    let out = validate_path(
        &pki.leaf.cert,
        &pool,
        &pki.trust,
        Purpose::Signing,
        NOW,
        Some(SIGNED_AT),
    );
    assert_eq!(out.current, Valid);
    assert_eq!(out.current_reason, None);
    assert_eq!(out.historical, Valid);

    // With only the expired issuer, current trust fails but history still holds.
    let only = validate_path(
        &pki.leaf.cert,
        std::slice::from_ref(&expired.cert),
        &pki.trust,
        Purpose::Signing,
        NOW,
        Some(SIGNED_AT),
    );
    assert_eq!(only.current, Indeterminate);
    assert_eq!(only.current_reason, Some(R::CertificateExpired));
    assert_eq!(only.historical, Valid);
}

#[test]
fn unchecked_structure_is_not_reported_as_invalid() {
    let pki = Pki::new();
    let revision = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let dss = pki.lt_evidence(good_status());
    let slices = revision.slices(None, Some(&dss));
    let out = verifier(&pki).verify(revision.slices(None, Some(&dss)));
    assert_eq!(out.reason, None);
    let unchecked = revision_report(
        &slices,
        &out,
        VerificationStatus::NotChecked,
        LaterChanges::None,
        true,
    );
    assert_eq!(unchecked.reason, None);
    let broken = revision_report(&slices, &out, Invalid, LaterChanges::None, true);
    assert_eq!(broken.reason, Some(R::StructureInvalid));
}

#[test]
fn every_revocation_entry_is_weighed() {
    let policy = RevocationPolicy::default();
    let not_after = NOW + 365 * DAY;
    let revoked = |reason: u8, at: u64| StatusEvidence {
        kind: revocation::EvidenceKind::Crl,
        this_update: SIGNED_AT + DAY,
        next_update: Some(SIGNED_AT + 8 * DAY),
        state: CertState::Revoked {
            at,
            reason: Some(reason),
            invalidity: None,
        },
    };
    // A hold cannot mask a key compromise before signing, in either order.
    let hold = revoked(revocation::REASON_CERTIFICATE_HOLD, SIGNED_AT - DAY);
    let compromise = revoked(revocation::REASON_KEY_COMPROMISE, SIGNED_AT - DAY);
    for evidence in [[hold, compromise], [compromise, hold]] {
        let out = decide(&evidence, None, &policy, Some(SIGNED_AT), NOW, not_after);
        assert_eq!(out.status, Invalid);
        assert_eq!(out.reason, Some(R::RevokedBeforeSigning));
    }

    // CA compromise after signing follows the key-compromise policy.
    let strict = RevocationPolicy {
        key_compromise_invalidates_after_signing: true,
        ..RevocationPolicy::default()
    };
    let ca_compromise = revoked(revocation::REASON_CA_COMPROMISE, SIGNED_AT + DAY);
    let out = decide(
        &[ca_compromise],
        None,
        &strict,
        Some(SIGNED_AT),
        NOW,
        not_after,
    );
    assert_eq!(out.status, Invalid);
    assert_eq!(out.reason, Some(R::Revoked));
    let out = decide(
        &[ca_compromise],
        None,
        &policy,
        Some(SIGNED_AT),
        NOW,
        not_after,
    );
    assert_eq!(out.status, Valid);

    // Through the verifier: an OCSP hold next to a CRL key compromise.
    let pki = Pki::new();
    let revision = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let mut dss = pki.lt_evidence(OcspSpec {
        status: OcspStatus::Revoked {
            at: SIGNED_AT - DAY,
            reason: Some(revocation::REASON_CERTIFICATE_HOLD),
        },
        ..good_status()
    });
    dss.crls.push(crl(
        &pki.inter,
        &pki.inter_key,
        SIGNED_AT + HOUR,
        Some(SIGNED_AT + 8 * DAY),
        &[leaf_crl_entry(
            &pki,
            SIGNED_AT - DAY,
            revocation::REASON_KEY_COMPROMISE,
        )],
    ));
    let out = check(&pki, &revision, Some(&dss));
    assert_eq!(out.revocation, Invalid);
    assert_eq!(out.reason, Some(R::RevokedBeforeSigning));
}

#[test]
fn tsa_intermediate_hold_is_not_masked_by_missing_leaf_status() {
    let pki = Pki::new();
    let tsa_root_key = Key::generate();
    let tsa_root = issue(
        &CertSpec::ca("Synthetic Multi-Level TSA Root", Some(1)),
        &tsa_root_key,
        None,
    );
    let tsa_inter_key = Key::generate();
    let tsa_inter = issue(
        &CertSpec::ca("Synthetic TSA Intermediate", Some(0)),
        &tsa_inter_key,
        Some((&tsa_root, &tsa_root_key)),
    );
    let tsa_leaf_key = Key::generate();
    let tsa_leaf = issue(
        &CertSpec::tsa("Synthetic Leaf Under Held TSA CA"),
        &tsa_leaf_key,
        Some((&tsa_inter, &tsa_inter_key)),
    );
    let authority = Tsa {
        key: tsa_leaf_key,
        cert: tsa_leaf,
    };
    let trust_list = TrustList {
        version: 7,
        policy_version: 3,
        issued_at: UnixTime(EPOCH),
        expires_at: UnixTime(NOW + 30 * DAY),
        anchors: vec![
            (pki.root.der.clone(), AnchorPurposes::SIGNING),
            (tsa_root.der.clone(), AnchorPurposes::TIMESTAMPING),
        ],
    };
    let trust_sig = pki.trust_key.sign(&trust_list.signed_bytes());
    let trust = TrustSnapshot::open(&trust_list, &trust_sig, &pki.trust_key.spki()).unwrap();

    // No revocation evidence is supplied for `tsa_leaf` (RevocationMissing), while
    // `tsa_inter` is placed on hold by `tsa_root`. Even with `require_tsa_status = false`,
    // the missing leaf status must never upgrade the held intermediate to Valid.
    let inter_hold_crl = crl(
        &tsa_root,
        &tsa_root_key,
        NOW - DAY,
        Some(NOW + 30 * DAY),
        &[CrlEntry {
            serial: tsa_inter.cert.serial().to_vec(),
            at: SIGNED_AT - DAY,
            reason: Some(revocation::REASON_CERTIFICATE_HOLD),
            invalidity: None,
        }],
    );
    let mut dss = pki.lt_evidence(good_status());
    dss.certs.push(tsa_inter.der.clone());
    dss.crls.push(inter_hold_crl);

    let (before, after) = pdf_bytes("tsa intermediate hold");
    let digest = Revision::digest(&before, &after);
    let codec = pki.codec();
    let request = codec.attributes(digest, &pki.leaf.cert).unwrap();
    let sig_bytes = pki.leaf_key.sign_prehash(request.prehash());
    let mut binding = TimestampBinding::for_signature(&sig_bytes);
    binding.nonce = Some(serial(8));
    binding.policies = vec![TSA_POLICY];
    let raw_token = authority.token(&StampSpec {
        imprint: binding.imprint,
        gen_time: SIGNED_AT,
        nonce: binding.nonce.clone(),
        policy: TSA_POLICY,
        extensions: Vec::new(),
    });
    let response = timestamp_response(0, Some(raw_token));
    let verified_token = tsa::verify_response(
        &response,
        &binding,
        &trust,
        std::slice::from_ref(&tsa_inter.cert),
        UnixTime(SIGNED_AT),
    )
    .unwrap();
    let cms = codec
        .assemble(
            request,
            RemoteProof {
                signature_der: sig_bytes,
            },
            Some(verified_token),
        )
        .unwrap()
        .into_bytes();
    let signature = Revision {
        before,
        after,
        cms,
        index: 1,
        kind: SignatureKind::Approval,
    };
    let stamp = doc_timestamp(&authority, 2, NOW - 10 * DAY);

    let historical_verifier = PadesVerifier::new(VerifierConfig::new(trust.clone(), UnixTime(NOW)));
    let outcomes = historical_verifier.verify_document(&[
        signature.slices(None, Some(&dss)),
        stamp.slices(Some(&dss), Some(&dss)),
    ]);
    assert_eq!(outcomes[0].trusted_time, Indeterminate);
    assert_eq!(outcomes[0].proven_time, None);
    assert_eq!(outcomes[1].revocation, Indeterminate);
    assert_eq!(outcomes[1].reason, Some(R::TimestampUntrusted));
    assert_ne!(outcomes[1].profile, PadesProfile::BLTA);

    let mut current_cfg = VerifierConfig::new(trust, UnixTime(NOW));
    current_cfg.trust_policy = TrustPolicy::Current;
    let current_outcomes = PadesVerifier::new(current_cfg).verify_document(&[
        signature.slices(None, Some(&dss)),
        stamp.slices(Some(&dss), Some(&dss)),
    ]);
    assert_eq!(current_outcomes[0].trusted_time, Indeterminate);
    assert_eq!(current_outcomes[0].reason, Some(R::CertificateOnHold));
    assert_eq!(current_outcomes[1].revocation, Indeterminate);
    assert_eq!(current_outcomes[1].reason, Some(R::CertificateOnHold));
}

#[test]
fn path_building_bounds_adversarial_ca_clique() {
    let pki = Pki::new();
    let clique_key = Key::generate();
    let template = issue(
        &CertSpec::ca("Synthetic Clique CA", Some(8)),
        &clique_key,
        None,
    );
    let mut leaf_spec = CertSpec::signer("Synthetic Clique Leaf");
    leaf_spec.not_after = NOW - DAY;
    let clique_leaf = issue(&leaf_spec, &pki.leaf_key, Some((&template, &clique_key)));
    let mut clique_pool = Vec::new();
    for i in 0..16u64 {
        let mut spec = CertSpec::ca("Synthetic Clique CA", Some(8));
        spec.not_before = EPOCH + i;
        clique_pool.push(issue(&spec, &clique_key, Some((&template, &clique_key))).cert);
    }
    let out = validate_path(
        &clique_leaf.cert,
        &clique_pool,
        &pki.trust,
        Purpose::Signing,
        NOW,
        Some(SIGNED_AT),
    );
    assert_eq!(out.current, Invalid);
    assert_eq!(out.current_reason, Some(R::PathTooLong));

    // Companion check: an expired leaf with a real trusted path plus 16 expired intermediates
    // exercises `at = Some(now)` leaf pruning and `at = Some(SIGNED_AT)` path resolution.
    let mut expired_spec = CertSpec::signer("Synthetic Expired Trusted Leaf");
    expired_spec.not_after = NOW - DAY;
    let expired_trusted = issue(
        &expired_spec,
        &pki.leaf_key,
        Some((&pki.inter, &pki.inter_key)),
    );
    let mut mixed_pool = Vec::new();
    for i in 0..16u64 {
        let mut spec = CertSpec::ca("Synthetic Issuing CA", Some(0));
        spec.not_before = EPOCH + i;
        spec.not_after = NOW - 2 * DAY;
        mixed_pool.push(issue(&spec, &pki.inter_key, Some((&pki.root, &pki.root_key))).cert);
    }
    mixed_pool.push(pki.inter.cert.clone());

    let expired_out = validate_path(
        &expired_trusted.cert,
        &mixed_pool,
        &pki.trust,
        Purpose::Signing,
        NOW,
        Some(SIGNED_AT),
    );
    assert_eq!(expired_out.current, Indeterminate);
    assert_eq!(expired_out.current_reason, Some(R::CertificateExpired));
    assert_eq!(expired_out.historical, Valid);
    assert_eq!(expired_out.historical_reason, None);

    // Valid leaf with 16 expired intermediates ahead of the live intermediate exercises
    // `at = Some(now)` candidate pruning before reaching the live CA.
    let live_out = validate_path(
        &pki.leaf.cert,
        &mixed_pool,
        &pki.trust,
        Purpose::Signing,
        NOW,
        Some(SIGNED_AT),
    );
    assert_eq!(live_out.current, Valid);
    assert_eq!(live_out.current_reason, None);
    assert_eq!(live_out.historical, Valid);
}

#[test]
fn doc_timestamp_clock_slightly_ahead_clamps_proven_time_and_revocation() {
    let pki = Pki::new();
    let tsa_crl = crl(
        &pki.tsa_root,
        &pki.tsa_root_key,
        NOW,
        Some(NOW + 30 * DAY),
        &[],
    );
    let mut dss = pki.lt_evidence(good_status());
    dss.crls.push(tsa_crl);
    let signature = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let stamp = doc_timestamp(&pki.tsa, 2, NOW + 2);
    let outcomes = verifier(&pki).verify_document(&[
        signature.slices(None, Some(&dss)),
        stamp.slices(Some(&dss), Some(&dss)),
    ]);
    assert_eq!(outcomes[1].trusted_time, Valid);
    assert_eq!(outcomes[1].revocation, Valid);
    assert_eq!(outcomes[1].proven_time, Some(UnixTime(NOW)));
    assert_eq!(outcomes[1].profile, PadesProfile::BLTA);
    assert_eq!(outcomes[0].profile, PadesProfile::BLTA);
}

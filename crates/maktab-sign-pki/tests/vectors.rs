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
use maktab_sign_pki::path::{validate_path, Purpose};
use maktab_sign_pki::revocation::RevocationPolicy;
use maktab_sign_pki::tsa::{self, TimestampBinding};
use maktab_sign_pki::verify::revision_report;
use maktab_sign_pki::{
    CmsCodec, CryptoCheckOutcome, DssEvidence, DssStore, EvidenceVerifier, PadesCodec,
    PadesProfile, PadesVerifier, PkiError, RemoteProof, SignatureKind, TrustPolicy, TrustSnapshot,
    UnixTime, VerificationReason, VerificationStatus, VerifierConfig, MAX_CERT_BYTES,
    MAX_CMS_BYTES, MAX_DSS_ITEMS,
};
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

    // An expired snapshot cannot support current trust.
    let late = validate_path(
        &pki.leaf.cert,
        &[pki.inter.cert.clone()],
        &pki.trust,
        Purpose::Signing,
        NOW + 60 * DAY,
        Some(SIGNED_AT),
    );
    assert_eq!(late.current, Indeterminate);
    assert_eq!(late.current_reason, Some(R::TrustSnapshotExpired));
    assert_eq!(late.historical, Valid);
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
        &[pki.inter.cert.clone()],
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

//! What the signatures of a file are worth, and the exact bytes an approval signs.
//!
//! Wathaeq reads the revisions of the PDF, and `maktab-sign-pki` judges the cryptography.
//! Neither a picture of a signature nor a claim inside the file counts for anything here. An
//! approval is bound to one envelope, one recipient and one exact file, and is made only by a
//! device key behind Face ID or the fingerprint reader.

use crate::adapters::pdf_limits;
use crate::error::{guard, MobileError};
use maktab_crypto::sign::{verify_p256_sha256_der, Digest32, SignatureCheck};
use maktab_protocol::mobile::{region_from_code, SignatureBadge};
use maktab_protocol::native::Locale;
use maktab_sign_pki::{asn1::oid, cms, PadesVerifier, TrustSnapshot, UnixTime, VerifierConfig};
use maktab_sign_pki::{AnchorPurposes, EvidenceVerifier as _, TrustList};
use std::sync::Arc;
use uuid::Uuid;
use wathaeq_core::{
    ChangeClassification, CryptoCheckOutcome, Document, DssEvidence, EvidenceVerifier,
    PadesProfile, RevisionSignatureReport, SignatureKind, SignedSlices, TrustPolicy,
    VerificationStatus, VriEvidence,
};

/// The badge of a signature or of a whole file.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum SignatureState {
    /// Verified / موثّق
    Verified,
    /// Signed / موقّع
    Signed,
    /// Modified / تم التعديل
    Modified,
    /// Unavailable / تعذر التحقق
    Unavailable,
    /// Unsigned / غير موقّع
    Unsigned,
}

impl From<SignatureBadge> for SignatureState {
    fn from(badge: SignatureBadge) -> Self {
        match badge {
            SignatureBadge::Verified => Self::Verified,
            SignatureBadge::Signed => Self::Signed,
            SignatureBadge::Modified => Self::Modified,
            SignatureBadge::Unavailable => Self::Unavailable,
            SignatureBadge::Unsigned => Self::Unsigned,
        }
    }
}

/// One signature, in the order in which they were made.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct SignatureVerdict {
    /// Revision of the file that the signature closed, from 1.
    pub revision: u32,
    pub state: SignatureState,
    /// A time stamp for the whole document and not the act of a person.
    pub timestamp: bool,
    /// Nothing was added after it.
    pub covers_whole_document: bool,
}

/// What a reader is shown.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct SignatureSummary {
    /// Of the weakest signature.
    pub state: SignatureState,
    pub label_en: String,
    pub label_ar: String,
    pub signatures: Vec<SignatureVerdict>,
}

impl SignatureSummary {
    fn new(badge: SignatureBadge, signatures: Vec<SignatureVerdict>) -> Self {
        Self {
            state: badge.into(),
            label_en: badge.label(Locale::En).into(),
            label_ar: badge.label(Locale::Ar).into(),
            signatures,
        }
    }
}

/// A certificate that may be relied upon.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustAnchor {
    pub certificate_der: Vec<u8>,
    pub signing: bool,
    pub timestamping: bool,
}

/// The trust list of the home region. Its signature is checked with the key inside the app.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedTrustList {
    pub version: u64,
    pub policy_version: u64,
    pub issued_unix: u64,
    pub expires_unix: u64,
    pub anchors: Vec<TrustAnchor>,
    pub signature_der: Vec<u8>,
}

impl SignedTrustList {
    pub(crate) fn open(self, key: &[u8]) -> Result<TrustSnapshot, MobileError> {
        let list = TrustList {
            version: self.version,
            policy_version: self.policy_version,
            issued_at: UnixTime(self.issued_unix),
            expires_at: UnixTime(self.expires_unix),
            anchors: self
                .anchors
                .into_iter()
                .map(|anchor| {
                    let purposes = AnchorPurposes {
                        signing: anchor.signing,
                        timestamping: anchor.timestamping,
                    };
                    (anchor.certificate_der, purposes)
                })
                .collect(),
        };
        TrustSnapshot::open(&list, &self.signature_der, key).map_err(|_| MobileError::Unsupported)
    }
}

/// Judge every signature of the PDF in `bytes` as of `now`. Without a trust list the best
/// result is [`SignatureBadge::Signed`]: intact, but nobody vouches for the signer.
pub fn verify(bytes: &[u8], trust: Option<&TrustSnapshot>, now: UnixTime) -> SignatureSummary {
    let verifier = Bridge {
        pades: trust.map(|trust| PadesVerifier::new(VerifierConfig::new(trust.clone(), now))),
    };
    let summary = match wathaeq_core::verify_signatures(bytes, pdf_limits(), &verifier) {
        Ok(report) => {
            let mut badge = SignatureBadge::Unsigned;
            let mut verdicts = Vec::with_capacity(report.signatures.len());
            for signature in &report.signatures {
                let own = badge_of(signature);
                badge = badge.worst(own);
                verdicts.push(SignatureVerdict {
                    revision: u32::try_from(signature.revision_index)
                        .unwrap_or(u32::MAX - 1)
                        .saturating_add(1),
                    state: own.into(),
                    timestamp: signature.kind == SignatureKind::DocTimeStamp,
                    covers_whole_document: signature.covers_whole_document,
                });
            }
            SignatureSummary::new(badge, verdicts)
        }
        // The history of the file cannot be told apart. That says nothing about a file
        // without a signature, and forbids any good word about one with a signature.
        Err(_) => {
            let unsigned = Document::open(bytes.to_vec(), pdf_limits())
                .is_ok_and(|document| document.security_report().signatures.is_empty());
            let badge = if unsigned {
                SignatureBadge::Unsigned
            } else if changed_since_signing(bytes) {
                SignatureBadge::Modified
            } else {
                SignatureBadge::Unavailable
            };
            SignatureSummary::new(badge, Vec::new())
        }
    };
    tracing::info!(
        name: "verify.revision",
        badge = summary.label_en.to_ascii_lowercase().as_str(),
        count = summary.signatures.len() as u64,
        trusted = trust.is_some(),
    );
    summary
}

/// Signatures that [`changed_since_signing`] looks at. Each one hashes the file again.
const MAX_SCANNED_SIGNATURES: usize = 8;

/// Whether some signature is certainly not for these bytes. A change inside a compressed part
/// often makes the file unreadable for the full check, and the digest still tells. It is only
/// ever a reason for a worse badge, so a planted signature gains nothing.
fn changed_since_signing(bytes: &[u8]) -> bool {
    const KEY: &[u8] = b"/ByteRange";
    let mut from = 0;
    for _ in 0..MAX_SCANNED_SIGNATURES {
        let rest = &bytes[from..];
        let Some(at) = rest.windows(KEY.len()).position(|window| window == KEY) else {
            return false;
        };
        from += at + KEY.len();
        if signed_digest_differs(bytes, from) == Some(true) {
            return true;
        }
    }
    false
}

/// Compare the digest that was signed with the one of the bytes that are here now. `None` when
/// there is no signature to read at this place.
fn signed_digest_differs(bytes: &[u8], range_at: usize) -> Option<bool> {
    let text = &bytes[range_at..];
    let end = text.iter().take(128).position(|byte| *byte == b']')?;
    let numbers = std::str::from_utf8(&text[..end]).ok()?.trim_start();
    let numbers: Vec<usize> = numbers
        .strip_prefix('[')?
        .split_ascii_whitespace()
        .map(|number| number.parse().ok())
        .collect::<Option<_>>()?;
    let &[0, gap, after, length] = numbers.as_slice() else {
        return None;
    };
    let before = bytes.get(..gap)?;
    let rest = bytes.get(after..after.checked_add(length)?)?;
    let digits = bytes.get(gap..after)?;
    let digits = digits.strip_prefix(b"<")?.strip_suffix(b">")?;
    let digit = |byte: u8| char::from(byte).to_digit(16);
    let der: Vec<u8> = digits
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[high, low]| Some(((digit(*high)? << 4) | digit(*low)?) as u8))
        .collect::<Option<_>>()?;
    let view = cms::parse_signed_data(cms::parse_envelope(&der).ok()?).ok()?;
    if view.econtent.is_some() {
        // A time stamp signs a record of its own and not the file.
        return None;
    }
    let signed = view.signer.message_digest?;
    let found = maktab_crypto::sign::sha256_slices(&[before, rest]);
    Some(signed != found.as_bytes())
}

/// The badge of one signature. Only a complete success is ever called verified.
pub fn badge_of(report: &RevisionSignatureReport) -> SignatureBadge {
    use VerificationStatus as Status;
    if report.is_fully_verified() {
        return SignatureBadge::Verified;
    }
    let broken = matches!(report.structural_integrity, Status::Invalid(_))
        || matches!(report.crypto_integrity, Status::Invalid(_))
        || matches!(
            report.later_changes,
            ChangeClassification::DisallowedModification(_)
        );
    if broken {
        return SignatureBadge::Modified;
    }
    let intact = report.structural_integrity == Status::Valid
        && report.crypto_integrity == Status::Valid
        && !matches!(report.later_changes, ChangeClassification::Unverifiable(_));
    if intact {
        SignatureBadge::Signed
    } else {
        SignatureBadge::Unavailable
    }
}

/// Lets the verifier of `maktab-sign-pki` answer the questions of Wathaeq.
struct Bridge {
    pades: Option<PadesVerifier>,
}

fn vri_of(vri: &VriEvidence) -> maktab_sign_pki::VriEvidence {
    maktab_sign_pki::VriEvidence {
        certs: vri.certs.clone(),
        ocsps: vri.ocsps.clone(),
        crls: vri.crls.clone(),
        tu: vri.tu.clone(),
        ts: vri.ts.clone(),
    }
}

fn dss_of(dss: &DssEvidence) -> maktab_sign_pki::DssEvidence {
    maktab_sign_pki::DssEvidence {
        certs: dss.certs.clone(),
        ocsps: dss.ocsps.clone(),
        crls: dss.crls.clone(),
        vri: dss
            .vri
            .iter()
            .map(|(name, vri)| (name.clone(), Arc::new(vri_of(vri))))
            .collect(),
    }
}

/// A status with the code of its reason, never with text from the file.
fn status_of(
    status: maktab_sign_pki::VerificationStatus,
    reason: Option<maktab_sign_pki::VerificationReason>,
) -> VerificationStatus {
    use maktab_sign_pki::VerificationStatus as From;
    let reason = || {
        reason
            .map_or("unspecified", |reason| reason.as_str())
            .into()
    };
    match status {
        From::NotChecked => VerificationStatus::NotChecked,
        From::Valid => VerificationStatus::Valid,
        From::Invalid => VerificationStatus::Invalid(reason()),
        From::Indeterminate => VerificationStatus::Indeterminate(reason()),
        From::Unsupported => VerificationStatus::Unsupported(reason()),
    }
}

/// Integrity alone, for a device that has no trust list yet.
fn integrity_only(slices: &SignedSlices<'_>) -> CryptoCheckOutcome {
    let checked = || {
        let digest = maktab_crypto::sign::sha256_slices(&[slices.before, slices.after]);
        if digest.0 != slices.range_digest {
            return Err(maktab_sign_pki::PkiError::invalid(
                maktab_sign_pki::VerificationReason::StructureInvalid,
            ));
        }
        let der = cms::parse_envelope(slices.cms_der)?;
        let view = cms::parse_signed_data(der)?;
        cms::verify_signer(&view, &oid::DATA, &digest, &[])
    };
    let integrity = if slices.kind == SignatureKind::DocTimeStamp {
        // A time stamp means nothing without a trusted clock behind it.
        VerificationStatus::NotChecked
    } else {
        match checked() {
            Ok(_signer) => VerificationStatus::Valid,
            Err(error) => status_of(error.status, Some(error.reason)),
        }
    };
    CryptoCheckOutcome {
        integrity,
        current_trust: VerificationStatus::NotChecked,
        historical_trust: VerificationStatus::NotChecked,
        trust_policy: TrustPolicy::AtTrustedTime,
        trusted_time: VerificationStatus::NotChecked,
        revocation: VerificationStatus::NotChecked,
        profile: PadesProfile::Unknown,
        reason: None,
    }
}

impl EvidenceVerifier for Bridge {
    fn verify(&self, slices: SignedSlices<'_>) -> CryptoCheckOutcome {
        let Some(pades) = &self.pades else {
            return integrity_only(&slices);
        };
        let signed_dss = slices.signed_dss.map(dss_of);
        let vri = slices.vri.map(vri_of);
        let dss = slices.dss.map(dss_of);
        let outcome = pades.verify(maktab_sign_pki::SignedSlices {
            before: slices.before,
            after: slices.after,
            range_digest: slices.range_digest,
            cms_der: slices.cms_der,
            byte_range: slices.byte_range,
            revision_index: slices.revision_index,
            kind: match slices.kind {
                SignatureKind::Approval => maktab_sign_pki::SignatureKind::Approval,
                SignatureKind::Certification => maktab_sign_pki::SignatureKind::Certification,
                SignatureKind::DocTimeStamp => maktab_sign_pki::SignatureKind::DocTimeStamp,
            },
            signed_dss: signed_dss.as_ref(),
            vri: vri.as_ref(),
            dss: dss.as_ref(),
        });
        let status = |status| status_of(status, outcome.reason);
        CryptoCheckOutcome {
            integrity: status(outcome.integrity),
            current_trust: status(outcome.current_trust),
            historical_trust: status(outcome.historical_trust),
            trust_policy: match outcome.trust_policy {
                maktab_sign_pki::TrustPolicy::Current => TrustPolicy::Current,
                maktab_sign_pki::TrustPolicy::AtTrustedTime => TrustPolicy::AtTrustedTime,
                maktab_sign_pki::TrustPolicy::Both => TrustPolicy::Both,
            },
            trusted_time: status(outcome.trusted_time),
            revocation: status(outcome.revocation),
            profile: match outcome.profile {
                maktab_sign_pki::PadesProfile::BB => PadesProfile::BB,
                maktab_sign_pki::PadesProfile::BT => PadesProfile::BT,
                maktab_sign_pki::PadesProfile::BLT => PadesProfile::BLT,
                maktab_sign_pki::PadesProfile::BLTA => PadesProfile::BLTA,
                maktab_sign_pki::PadesProfile::Unknown => PadesProfile::Unknown,
            },
            reason: outcome.reason.map(|reason| reason.as_str().to_owned()),
        }
    }
}

/// What the regional Sign service asks this person to approve.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRequest {
    pub envelope_id: String,
    pub recipient_id: String,
    pub revision: u32,
    /// SHA-256 of the exact file that was reviewed.
    pub document_sha256: Vec<u8>,
    /// Random bytes of the service, used once.
    pub nonce: Vec<u8>,
    /// Code of the home region, such as `me-ksa`.
    pub region: String,
    pub expires_unix: u64,
}

/// Longest time a request may wait for an answer.
const MAX_APPROVAL_SECS: u64 = 10 * 60;
const APPROVAL_DOMAIN: &[u8] = b"maktab.mobile.approval.v1\0";

impl ApprovalRequest {
    fn message(&self, now_unix: u64) -> Result<Vec<u8>, MobileError> {
        let id = |text: &str| {
            Uuid::parse_str(text)
                .ok()
                .filter(|id| !id.is_nil())
                .ok_or(MobileError::Unsupported)
        };
        let region = region_from_code(&self.region).ok_or(MobileError::Unsupported)?;
        let sound = self.document_sha256.len() == 32
            && (16..=64).contains(&self.nonce.len())
            && self.revision > 0
            && self.expires_unix <= now_unix.saturating_add(MAX_APPROVAL_SECS);
        if !sound {
            return Err(MobileError::Unsupported);
        }
        if self.expires_unix <= now_unix {
            return Err(MobileError::Stale);
        }
        let mut message = APPROVAL_DOMAIN.to_vec();
        let mut field = |bytes: &[u8]| {
            // Lengths first: no two different requests give the same bytes.
            message.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
            message.extend_from_slice(bytes);
        };
        field(id(&self.envelope_id)?.as_bytes());
        field(id(&self.recipient_id)?.as_bytes());
        field(&self.revision.to_be_bytes());
        field(&self.document_sha256);
        field(&self.nonce);
        field(region.as_str().as_bytes());
        field(&self.expires_unix.to_be_bytes());
        Ok(message)
    }
}

/// The bytes the device key signs, only for the file that was shown.
pub(crate) fn approval_for(
    request: &ApprovalRequest,
    shown_sha256: &[u8; 32],
    now_unix: u64,
) -> Result<Vec<u8>, MobileError> {
    let message = request.message(now_unix)?;
    if request.document_sha256 != shown_sha256 {
        // The person read another file than the one the service means.
        return Err(MobileError::Stale);
    }
    Ok(message)
}

/// Check a proof before it is sent: a cancelled or replaced key must not reach the service.
/// `public_key` is an SPKI or an uncompressed P-256 point.
#[uniffi::export]
pub fn check_approval(
    request: ApprovalRequest,
    now_unix: u64,
    public_key: Vec<u8>,
    signature_der: Vec<u8>,
) -> Result<(), MobileError> {
    guard("approval.check", || {
        let message = request.message(now_unix)?;
        let proof = verify_p256_sha256_der(&public_key, &message, &signature_der);
        tracing::info!(
            name: "approval.outcome",
            outcome = if proof == SignatureCheck::Valid { "valid" } else { "refused" },
        );
        if proof == SignatureCheck::Valid {
            Ok(())
        } else {
            Err(MobileError::KeyLocked)
        }
    })
}

pub(crate) fn sha256(bytes: &[u8]) -> [u8; 32] {
    Digest32::of(bytes).0
}

#[test]
fn all_five_badges_and_regional_challenge_binding() {
    for (badge, state) in [
        (SignatureBadge::Verified, SignatureState::Verified),
        (SignatureBadge::Signed, SignatureState::Signed),
        (SignatureBadge::Modified, SignatureState::Modified),
        (SignatureBadge::Unavailable, SignatureState::Unavailable),
        (SignatureBadge::Unsigned, SignatureState::Unsigned),
    ] {
        let result = SignatureSummary::new(badge, vec![]);
        assert_eq!(result.state, state);
        if state == SignatureState::Verified {
            assert_eq!(result.label_ar, "موثّق");
        }
    }
    assert!(decode_approval(b"{}".to_vec(), "bad".into(), "me-ksa".into(), 42).is_err());
}

/// Each regional release supplies its own base64url P-256 SPKI at build time.
/// Absence must never silently trust the signing endpoint itself.
pub(crate) fn regional_pin(region: maktab_protocol::HomeRegion) -> Option<Vec<u8>> {
    let encoded = match region.as_str() {
        "me-ksa" => option_env!("MAKTAB_TRUST_SPKI_ME_KSA"),
        "eu" => option_env!("MAKTAB_TRUST_SPKI_EU"),
        "us" => option_env!("MAKTAB_TRUST_SPKI_US"),
        "ae" => option_env!("MAKTAB_TRUST_SPKI_AE"),
        _ => None,
    }?;
    if encoded.is_empty() {
        return None;
    }
    maktab_crypto::base64url_decode(encoded).ok()
}

#[uniffi::export]
#[tracing::instrument(skip_all)]
pub fn decode_approval(
    body: Vec<u8>,
    envelope: String,
    region: String,
    now_unix: u64,
) -> Result<ApprovalRequest, MobileError> {
    if body.len() > 16384 {
        return Err(MobileError::BudgetExceeded);
    }
    let request: ApprovalRequest =
        serde_json::from_slice(&body).map_err(|_| MobileError::Unsupported)?;
    if request.envelope_id != envelope || request.region != region {
        return Err(MobileError::Stale);
    }
    request.message(now_unix)?;
    Ok(request)
}

#[derive(uniffi::Record)]
pub struct ApprovalSubmission {
    pub body: Vec<u8>,
    pub idempotency: String,
}

#[uniffi::export]
#[tracing::instrument(skip_all)]
pub fn approval_submission(
    request: ApprovalRequest,
    now_unix: u64,
    public_key: Vec<u8>,
    signature_der: Vec<u8>,
) -> Result<ApprovalSubmission, MobileError> {
    let idempotency = maktab_crypto::base64url_encode(&sha256(&request.message(now_unix)?));
    check_approval(
        request.clone(),
        now_unix,
        public_key.clone(),
        signature_der.clone(),
    )?;
    let body=serde_json::to_vec(&serde_json::json!({"challenge":request,"public_key":public_key,"signature_der":signature_der})).map_err(|_|MobileError::Internal)?;
    Ok(ApprovalSubmission { body, idempotency })
}

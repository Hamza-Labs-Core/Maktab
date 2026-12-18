//! Maktab Sign PKI: PAdES CMS, RFC 3161 trusted time, DSS evidence, certificate paths,
//! offline revocation and a revision-aware verifier (S08-02 Part B).
//!
//! * [`cms`] builds unique signed attributes for an external prehash custodian, verifies
//!   the returned signature octets before assembling detached CMS, and parses CMS strictly.
//! * [`tsa`] verifies RFC 3161 responses and tokens: status, nonce, exact imprint, policy,
//!   `genTime`, TSA signature, ESS binding, critical timestamp-only EKU and chain.
//! * [`dss`] merges and deduplicates validation material without ever dropping it.
//! * [`path`] builds and validates X.509 paths against a signed, versioned
//!   [`TrustSnapshot`]. Embedded roots alone never establish trust.
//! * [`revocation`] validates OCSP and CRL evidence offline.
//! * [`verify`] combines them into [`PadesVerifier`], an [`EvidenceVerifier`] that keeps
//!   current trust, historical trust, trusted time, revocation and profile separate and
//!   never elevates incomplete evidence.
//!
//! There is no private key and no signing operation in this crate. Only ECDSA P-256 with
//! SHA-256 is verified; RSA and unknown algorithms are reported as `Unsupported`.
//!
//! Diagnostics use the static events `pki.attrs`, `tsa.check`, `dss.merge`,
//! `verify.revision` and `verify.path` with allowlisted codes only. Certificate names,
//! serial numbers, digests and document bytes are never logged.

#![forbid(unsafe_code)]

pub mod asn1;
pub mod cms;
pub mod dss;
pub mod path;
pub mod revocation;
mod sha1;
pub mod tsa;
pub mod verify;

use core::fmt;

pub use crate::cms::{CmsCodec, DetachedCms, RemoteProof, ToSign};
pub use crate::dss::{DssEvidence, DssStore, VriEvidence};
pub use crate::path::{AnchorPurposes, Certificate, Purpose, TrustList, TrustSnapshot};
pub use crate::revocation::RevocationPolicy;
pub use crate::tsa::{TimestampBinding, VerifiedToken};
pub use crate::verify::{PadesVerifier, VerifierConfig};
pub use maktab_crypto::sign::Digest32;
pub use maktab_protocol::auth::UnixTime;
pub use maktab_protocol::sign::{
    PadesProfile, SignatureKind, TrustPolicy, VerificationReason, VerificationStatus,
};

/// Largest accepted CMS object, including any zero padding of the PDF reservation.
pub const MAX_CMS_BYTES: usize = 64 * 1024;
/// Largest accepted certificate.
pub const MAX_CERT_BYTES: usize = 16 * 1024;
/// Longest certificate path, leaf and anchor included.
pub const MAX_PATH_DEPTH: usize = 8;
/// Most certificates, OCSP responses, CRLs and VRI entries held in one DSS.
pub const MAX_DSS_ITEMS: usize = 1024;
/// Most bytes of validation material held in one DSS.
pub const MAX_DSS_BYTES: usize = 16 * 1024 * 1024;
/// Largest accepted OCSP response or CRL.
pub const MAX_REVOCATION_BYTES: usize = 1024 * 1024;
/// Most revoked entries read from one CRL.
pub const MAX_CRL_ENTRIES: usize = 100_000;
/// Deepest DER nesting accepted anywhere.
pub const MAX_DER_DEPTH: usize = 32;
/// Most certificates carried inside one CMS object.
pub const MAX_CMS_CERTIFICATES: usize = 32;
/// Most signature timestamp tokens attached to one signer.
pub const MAX_TIMESTAMP_TOKENS: usize = 4;
/// Most trust anchors in one snapshot.
pub const MAX_TRUST_ANCHORS: usize = 256;

/// A verification failure: the status it implies and an allowlisted reason code.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PkiError {
    pub status: VerificationStatus,
    pub reason: VerificationReason,
}

impl PkiError {
    pub const fn invalid(reason: VerificationReason) -> Self {
        Self {
            status: VerificationStatus::Invalid,
            reason,
        }
    }

    pub const fn indeterminate(reason: VerificationReason) -> Self {
        Self {
            status: VerificationStatus::Indeterminate,
            reason,
        }
    }

    pub const fn unsupported(reason: VerificationReason) -> Self {
        Self {
            status: VerificationStatus::Unsupported,
            reason,
        }
    }
}

impl fmt::Display for PkiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.status, self.reason)
    }
}

impl std::error::Error for PkiError {}

impl From<asn1::Asn1Error> for PkiError {
    fn from(_: asn1::Asn1Error) -> Self {
        Self::invalid(VerificationReason::NotDer)
    }
}

/// The bytes one signature covered and the evidence available to judge it, aligned with
/// Wathaeq `SignedSlices`. All evidence here is untrusted input.
pub struct SignedSlices<'a> {
    pub before: &'a [u8],
    pub after: &'a [u8],
    /// SHA-256 of `before || after` as computed by the PDF layer; recomputed here.
    pub range_digest: [u8; 32],
    /// The CMS object, with or without the zero padding of its reservation.
    pub cms_der: &'a [u8],
    pub byte_range: [usize; 4],
    pub revision_index: usize,
    pub kind: SignatureKind,
    /// DSS snapshot inside the revision covered by these signed slices.
    pub signed_dss: Option<&'a DssEvidence>,
    /// Matching VRI hint from the latest DSS. Its contents require independent validation.
    pub vri: Option<&'a VriEvidence>,
    /// Latest validation material, which may postdate this signature.
    pub dss: Option<&'a DssEvidence>,
}

impl fmt::Debug for SignedSlices<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignedSlices")
            .field("revision_index", &self.revision_index)
            .field("kind", &self.kind)
            .field("byte_range", &self.byte_range)
            .finish_non_exhaustive()
    }
}

/// Independent results for one signature, aligned with Wathaeq `CryptoCheckOutcome`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CryptoCheckOutcome {
    pub integrity: VerificationStatus,
    pub current_trust: VerificationStatus,
    pub historical_trust: VerificationStatus,
    /// Selects which path result governs acceptance. Trusted time, integrity and
    /// revocation must independently be valid under every policy.
    pub trust_policy: TrustPolicy,
    pub trusted_time: VerificationStatus,
    pub revocation: VerificationStatus,
    pub profile: PadesProfile,
    pub reason: Option<VerificationReason>,
    /// Best proven existence time, when a trusted timestamp established one.
    pub proven_time: Option<UnixTime>,
}

impl CryptoCheckOutcome {
    /// Every check explicitly not performed.
    pub const fn not_checked(trust_policy: TrustPolicy) -> Self {
        Self {
            integrity: VerificationStatus::NotChecked,
            current_trust: VerificationStatus::NotChecked,
            historical_trust: VerificationStatus::NotChecked,
            trust_policy,
            trusted_time: VerificationStatus::NotChecked,
            revocation: VerificationStatus::NotChecked,
            profile: PadesProfile::Unknown,
            reason: None,
            proven_time: None,
        }
    }

    /// Integrity failed; nothing else can be judged.
    pub const fn failed(trust_policy: TrustPolicy, error: PkiError) -> Self {
        let mut outcome = Self::not_checked(trust_policy);
        outcome.integrity = error.status;
        outcome.reason = Some(error.reason);
        outcome
    }

    pub const fn governing_trust(&self) -> VerificationStatus {
        match self.trust_policy {
            TrustPolicy::Current => self.current_trust,
            TrustPolicy::AtTrustedTime => self.historical_trust,
            TrustPolicy::Both => self.current_trust.worst(self.historical_trust),
        }
    }

    /// Fail-closed cryptographic result, before structural and later-change checks.
    pub const fn status(&self) -> VerificationStatus {
        self.integrity
            .worst(self.governing_trust())
            .worst(self.trusted_time)
            .worst(self.revocation)
    }
}

/// The caller's cryptographic backend for revision-aware PDF verification.
pub trait EvidenceVerifier {
    fn verify(&self, slices: SignedSlices<'_>) -> CryptoCheckOutcome;
}

/// Build signed attributes for an external custodian and assemble detached CMS from the
/// custodian's proof. Never signs locally.
pub trait PadesCodec {
    fn attributes(&self, pdf_digest: Digest32, leaf: &Certificate) -> Result<ToSign, PkiError>;
    fn assemble(
        &self,
        request: ToSign,
        proof: RemoteProof,
        timestamp: Option<VerifiedToken>,
    ) -> Result<DetachedCms, PkiError>;
}

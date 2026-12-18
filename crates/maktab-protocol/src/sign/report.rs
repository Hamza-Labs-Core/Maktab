use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

/// Opaque artifact identifier. Carries no authority: callers must still prove workspace
/// access and the exact artifact version on every request, including cache hits.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ArtifactId(pub Uuid);

/// SHA-256 of the exact artifact bytes that were verified. Serialized as 64 lowercase
/// hexadecimal characters; any other spelling is rejected.
#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ArtifactDigest(pub [u8; 32]);

impl ArtifactDigest {
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for byte in self.0 {
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
        out
    }

    pub fn from_hex(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.len() != 64 {
            return None;
        }
        let nibble = |c: u8| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            _ => None,
        };
        let mut out = [0u8; 32];
        for (slot, pair) in out.iter_mut().zip(bytes.as_chunks::<2>().0) {
            *slot = (nibble(pair[0])? << 4) | nibble(pair[1])?;
        }
        Some(Self(out))
    }
}

/// Full digests are correlation material: Debug shows only that a digest is present.
impl fmt::Debug for ArtifactDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ArtifactDigest([REDACTED])")
    }
}

impl Serialize for ArtifactDigest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for ArtifactDigest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::from_hex(&text).ok_or_else(|| serde::de::Error::custom("invalid sha256 digest"))
    }
}

macro_rules! codes {
    (
        $(#[$meta:meta])*
        pub enum $name:ident { $($variant:ident => $code:literal),+ $(,)? }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $code)] $variant,)+
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $code,)+
                }
            }

            /// Exact, case-sensitive inverse of [`Self::as_str`].
            pub fn from_code(code: &str) -> Option<Self> {
                match code {
                    $($code => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

codes! {
    /// Kind of PDF signature dictionary, aligned with Wathaeq `SignatureKind`.
    pub enum SignatureKind {
        Approval => "approval",
        Certification => "certification",
        DocTimeStamp => "doc_timestamp",
    }
}

codes! {
    /// ETSI EN 319 142-1 baseline level that the supplied evidence independently proves.
    #[allow(clippy::upper_case_acronyms)]
    pub enum PadesProfile {
        BB => "b_b",
        BT => "b_t",
        BLT => "b_lt",
        BLTA => "b_lta",
        Unknown => "unknown",
    }
}

codes! {
    /// Which certificate path result governs acceptance. Integrity, trusted time and
    /// revocation must independently be valid under every policy.
    pub enum TrustPolicy {
        Current => "current",
        AtTrustedTime => "at_trusted_time",
        Both => "both",
    }
}

codes! {
    /// Result of one independent check. Ordered by [`VerificationStatus::severity`].
    pub enum VerificationStatus {
        NotChecked => "not_checked",
        Valid => "valid",
        Invalid => "invalid",
        Indeterminate => "indeterminate",
        Unsupported => "unsupported",
    }
}

impl VerificationStatus {
    /// Same ordering as Wathaeq: valid < not checked < unsupported < indeterminate < invalid.
    pub const fn severity(self) -> u8 {
        match self {
            Self::Valid => 0,
            Self::NotChecked => 1,
            Self::Unsupported => 2,
            Self::Indeterminate => 3,
            Self::Invalid => 4,
        }
    }

    /// The more severe of two results. Never upgrades.
    pub const fn worst(self, other: Self) -> Self {
        if other.severity() > self.severity() {
            other
        } else {
            self
        }
    }

    pub const fn is_valid(self) -> bool {
        matches!(self, Self::Valid)
    }
}

codes! {
    /// How later revisions changed the bytes after this signature, aligned with Wathaeq
    /// `ChangeClassification`.
    pub enum LaterChanges {
        None => "none",
        AllowedFormOrSignature => "allowed",
        AllowedDssOrTimestamp => "evidence",
        Disallowed => "disallowed",
        Unverifiable => "unverifiable",
    }
}

impl LaterChanges {
    pub const fn status(self) -> VerificationStatus {
        match self {
            Self::None | Self::AllowedFormOrSignature | Self::AllowedDssOrTimestamp => {
                VerificationStatus::Valid
            }
            Self::Disallowed => VerificationStatus::Invalid,
            Self::Unverifiable => VerificationStatus::Indeterminate,
        }
    }
}

codes! {
    /// Allowlisted reason codes. Never certificate subjects, serials or free text.
    pub enum VerificationReason {
        // Envelope and CMS structure.
        StructureInvalid => "structure_invalid",
        CmsMalformed => "cms_malformed",
        CmsTooLarge => "cms_too_large",
        NonzeroPadding => "nonzero_padding",
        NotDer => "not_der",
        MultipleSigners => "multiple_signers",
        EncapsulatedContent => "encapsulated_content",
        SignedAttributesMissing => "signed_attributes_missing",
        SignedAttributesNotDer => "signed_attributes_not_der",
        DuplicateAttribute => "duplicate_attribute",
        ContentTypeMismatch => "content_type_mismatch",
        MessageDigestMismatch => "message_digest_mismatch",
        SigningCertificateMissing => "signing_certificate_missing",
        SigningCertificateMismatch => "signing_certificate_mismatch",
        SignerCertificateMissing => "signer_certificate_missing",
        ImplicitTagSigned => "implicit_tag_signed",
        DoubleHashed => "double_hashed",
        SignatureInvalid => "signature_invalid",
        UnsupportedAlgorithm => "unsupported_algorithm",
        SigningTimeAttribute => "signing_time_attribute",
        // Trusted time.
        TimestampMissing => "timestamp_missing",
        TimestampInvalid => "timestamp_invalid",
        TimestampImprintMismatch => "timestamp_imprint_mismatch",
        TimestampNonceMismatch => "timestamp_nonce_mismatch",
        TimestampPolicyMismatch => "timestamp_policy_mismatch",
        TimestampRejected => "timestamp_rejected",
        TimestampUntrusted => "timestamp_untrusted",
        // Certificate path.
        CertificateMalformed => "certificate_malformed",
        NoTrustedPath => "no_trusted_path",
        CertificateExpired => "certificate_expired",
        CertificateNotYetValid => "certificate_not_yet_valid",
        NoTrustedTime => "no_trusted_time",
        BasicConstraints => "basic_constraints",
        KeyUsage => "key_usage",
        ExtendedKeyUsage => "extended_key_usage",
        PathTooLong => "path_too_long",
        UnknownCriticalExtension => "unknown_critical_extension",
        TrustSnapshotExpired => "trust_snapshot_expired",
        TrustSnapshotInvalid => "trust_snapshot_invalid",
        // Revocation.
        Revoked => "revoked",
        RevokedBeforeSigning => "revoked_before_signing",
        RevokedNoProof => "revoked_no_poe",
        CertificateOnHold => "certificate_on_hold",
        StatusStale => "status_stale",
        StatusUnknown => "status_unknown",
        RevocationMissing => "revocation_missing",
        RevocationUnverifiable => "revocation_unverifiable",
        // Revision history and evidence bounds.
        DisallowedChange => "disallowed_change",
        UnverifiableChange => "unverifiable_change",
        EvidenceLimit => "evidence_limit",
    }
}

codes! {
    /// Operational outcomes for signing, evidence and archive telemetry.
    pub enum SignOutcome {
        Built => "built",
        Assembled => "assembled",
        Merged => "merged",
        Renewed => "renewed",
        NotDue => "not_due",
        ProofInvalid => "proof_invalid",
        Unavailable => "unavailable",
        Suspended => "suspended",
        Limit => "limit",
    }
}

codes! {
    /// Coarse age of the newest validation evidence. Exact times are never logged.
    pub enum EvidenceAgeBucket {
        None => "none",
        Le1d => "le_1d",
        Le7d => "le_7d",
        Le30d => "le_30d",
        Le365d => "le_365d",
        Over365d => "over_365d",
    }
}

impl EvidenceAgeBucket {
    pub const fn from_age_secs(age: Option<u64>) -> Self {
        const DAY: u64 = 24 * 60 * 60;
        match age {
            None => Self::None,
            Some(age) if age <= DAY => Self::Le1d,
            Some(age) if age <= 7 * DAY => Self::Le7d,
            Some(age) if age <= 30 * DAY => Self::Le30d,
            Some(age) if age <= 365 * DAY => Self::Le365d,
            Some(_) => Self::Over365d,
        }
    }
}

/// One signature or document timestamp, evaluated against the revision it covered.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionReport {
    /// Zero-based chronological revision index, including unsigned revisions.
    pub revision: u32,
    pub kind: SignatureKind,
    /// The literal four `/ByteRange` integers, all zero when they could not be parsed.
    pub byte_range: [u64; 4],
    /// Literal coverage of the current file. A valid historical signature need not cover it.
    pub covers_whole_document: bool,
    pub structure: VerificationStatus,
    pub integrity: VerificationStatus,
    pub changes: LaterChanges,
    pub current_trust: VerificationStatus,
    pub historical_trust: VerificationStatus,
    pub trust_policy: TrustPolicy,
    pub trusted_time: VerificationStatus,
    pub revocation: VerificationStatus,
    pub profile: PadesProfile,
    pub reason: Option<VerificationReason>,
}

impl RevisionReport {
    /// A structural-only result: every cryptographic check is explicitly `NotChecked`.
    pub const fn not_checked(revision: u32, kind: SignatureKind) -> Self {
        Self {
            revision,
            kind,
            byte_range: [0; 4],
            covers_whole_document: false,
            structure: VerificationStatus::NotChecked,
            integrity: VerificationStatus::NotChecked,
            changes: LaterChanges::Unverifiable,
            current_trust: VerificationStatus::NotChecked,
            historical_trust: VerificationStatus::NotChecked,
            trust_policy: TrustPolicy::Both,
            trusted_time: VerificationStatus::NotChecked,
            revocation: VerificationStatus::NotChecked,
            profile: PadesProfile::Unknown,
            reason: None,
        }
    }

    /// The trust result selected by [`Self::trust_policy`]. `Both` keeps the worse one.
    pub const fn governing_trust(&self) -> VerificationStatus {
        match self.trust_policy {
            TrustPolicy::Current => self.current_trust,
            TrustPolicy::AtTrustedTime => self.historical_trust,
            TrustPolicy::Both => self.current_trust.worst(self.historical_trust),
        }
    }

    /// Fail-closed: the most severe of structure, integrity, governing trust, trusted
    /// time, revocation and later changes.
    pub const fn status(&self) -> VerificationStatus {
        self.structure
            .worst(self.integrity)
            .worst(self.governing_trust())
            .worst(self.trusted_time)
            .worst(self.revocation)
            .worst(self.changes.status())
    }

    pub const fn is_fully_verified(&self) -> bool {
        self.status().is_valid()
    }
}

/// Fail-closed aggregate: no signature at all is `NotChecked`, never `Valid`.
pub fn aggregate(signatures: &[RevisionReport]) -> VerificationStatus {
    signatures
        .iter()
        .map(RevisionReport::status)
        .reduce(VerificationStatus::worst)
        .unwrap_or(VerificationStatus::NotChecked)
}

/// A received report whose stated overall result does not match its revisions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReportMismatch;

impl fmt::Display for ReportMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("overall status does not match the revision results")
    }
}

/// Per-document verification result. `overall` is always derived, never supplied.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "SignatureReportWire")]
pub struct SignatureReport {
    overall: VerificationStatus,
    signatures: Vec<RevisionReport>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignatureReportWire {
    overall: VerificationStatus,
    signatures: Vec<RevisionReport>,
}

impl TryFrom<SignatureReportWire> for SignatureReport {
    type Error = ReportMismatch;

    fn try_from(wire: SignatureReportWire) -> Result<Self, Self::Error> {
        let report = Self::new(wire.signatures);
        if report.overall == wire.overall {
            Ok(report)
        } else {
            Err(ReportMismatch)
        }
    }
}

impl SignatureReport {
    pub fn new(signatures: Vec<RevisionReport>) -> Self {
        Self {
            overall: aggregate(&signatures),
            signatures,
        }
    }

    pub const fn overall(&self) -> VerificationStatus {
        self.overall
    }

    pub fn signatures(&self) -> &[RevisionReport] {
        &self.signatures
    }
}

/// `POST /v1/sign/verifications` body.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationRequest {
    pub artifact: ArtifactId,
    /// Exact artifact version the caller is authorized to read. Versions start at 1.
    pub version: u64,
}

impl VerificationRequest {
    pub const fn is_well_formed(&self) -> bool {
        self.version >= 1
    }
}

/// `POST /v1/sign/verifications` response. `overall` is re-derived on receipt.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "VerificationResponseWire")]
pub struct VerificationResponse {
    digest: ArtifactDigest,
    overall: VerificationStatus,
    signatures: Vec<RevisionReport>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VerificationResponseWire {
    digest: ArtifactDigest,
    overall: VerificationStatus,
    signatures: Vec<RevisionReport>,
}

impl TryFrom<VerificationResponseWire> for VerificationResponse {
    type Error = ReportMismatch;

    fn try_from(wire: VerificationResponseWire) -> Result<Self, Self::Error> {
        if aggregate(&wire.signatures) == wire.overall {
            Ok(Self {
                digest: wire.digest,
                overall: wire.overall,
                signatures: wire.signatures,
            })
        } else {
            Err(ReportMismatch)
        }
    }
}

impl VerificationResponse {
    pub fn new(digest: ArtifactDigest, report: SignatureReport) -> Self {
        Self {
            digest,
            overall: report.overall,
            signatures: report.signatures,
        }
    }

    pub const fn digest(&self) -> &ArtifactDigest {
        &self.digest
    }

    pub const fn overall(&self) -> VerificationStatus {
        self.overall
    }

    pub fn signatures(&self) -> &[RevisionReport] {
        &self.signatures
    }
}

/// Internal outbox event `{"type":"verification.finished",...}`. Only authorized status
/// changes are published; the payload carries no digest, names or evidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "verification.finished")]
pub struct VerificationFinishedEvent {
    pub artifact: ArtifactId,
    pub outcome: VerificationStatus,
}

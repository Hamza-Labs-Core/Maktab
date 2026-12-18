//! X.509 parsing and path validation against an explicit, signed, versioned trust snapshot.
//!
//! Certificates found in CMS objects or a DSS are only path candidates. A path is trusted
//! only when it ends at an anchor of a [`TrustSnapshot`] opened with the regional trust-list
//! key for the required [`Purpose`]. Basic constraints, path length, key usage, extended key
//! usage, unknown critical extensions and validity are enforced at the current clock and,
//! independently, at the best proven historical time.

use crate::asn1::{self, oid, tag, Tlv};
use crate::tsa::MAX_TSA_CLOCK_SKEW_SECS;
use crate::{
    PkiError, UnixTime, VerificationReason, VerificationStatus, MAX_CERT_BYTES, MAX_PATH_DEPTH,
    MAX_TRUST_ANCHORS,
};
use core::fmt;
use der::Decode;
use maktab_crypto::sign::{
    public_key_algorithm, sha256_slices, verify_p256_sha256_der, Digest32, PublicKeyAlgorithm,
    SignatureCheck,
};

/// KeyUsage bit positions (RFC 5280 section 4.2.1.3).
pub mod key_usage {
    pub const DIGITAL_SIGNATURE: u16 = 1 << 0;
    pub const NON_REPUDIATION: u16 = 1 << 1;
    pub const KEY_CERT_SIGN: u16 = 1 << 5;
    pub const CRL_SIGN: u16 = 1 << 6;
}

/// Signature algorithm of a certificate, CRL or OCSP response.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignatureAlgorithm {
    EcdsaSha256,
    Unsupported,
}

impl SignatureAlgorithm {
    pub(crate) fn parse(tlv: Tlv<'_>) -> Result<Self, PkiError> {
        let (id, params) = asn1::algorithm(tlv)?;
        if id.is_oid(&oid::ECDSA_WITH_SHA256) {
            // RFC 5758: the parameters field MUST be absent.
            if params.is_some() {
                return Err(PkiError::invalid(VerificationReason::NotDer));
            }
            Ok(Self::EcdsaSha256)
        } else {
            Ok(Self::Unsupported)
        }
    }
}

/// Verify `signature` (DER ECDSA) over `message` with `signer`'s key.
pub(crate) fn verify_signed(
    signer: &Certificate,
    algorithm: SignatureAlgorithm,
    message: &[u8],
    signature: &[u8],
) -> SignatureCheck {
    match (algorithm, signer.key_algorithm) {
        (SignatureAlgorithm::EcdsaSha256, PublicKeyAlgorithm::EcdsaP256Sha256) => {
            verify_p256_sha256_der(&signer.spki, message, signature)
        }
        _ => SignatureCheck::Unsupported,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BasicConstraints {
    pub ca: bool,
    pub path_len: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExtendedKeyUsage {
    pub critical: bool,
    /// Content octets of each purpose OID.
    pub purposes: Vec<Vec<u8>>,
}

/// Extended key usages that authorize document signing: IETF document signing (RFC 9336),
/// S/MIME email protection and Adobe Authentic Documents.
const SIGNING_PURPOSES: [const_oid::ObjectIdentifier; 3] = [
    oid::KP_DOCUMENT_SIGNING,
    oid::KP_EMAIL_PROTECTION,
    oid::ADOBE_AUTHENTIC_DOCUMENTS,
];

impl ExtendedKeyUsage {
    pub fn contains(&self, purpose: &const_oid::ObjectIdentifier) -> bool {
        self.purposes.iter().any(|p| p == purpose.as_bytes())
    }

    /// True when this extension authorizes `purpose`, directly or through
    /// `anyExtendedKeyUsage`.
    pub fn allows(&self, purpose: Purpose) -> bool {
        if self.contains(&oid::ANY_EXTENDED_KEY_USAGE) {
            return true;
        }
        match purpose {
            Purpose::Signing => SIGNING_PURPOSES.iter().any(|p| self.contains(p)),
            Purpose::Timestamping => self.contains(&oid::KP_TIME_STAMPING),
            Purpose::OcspSigning => self.contains(&oid::KP_OCSP_SIGNING),
        }
    }
}

/// A parsed certificate. Debug output never shows names or serial numbers.
#[derive(Clone)]
pub struct Certificate {
    der: Vec<u8>,
    tbs: Vec<u8>,
    signature_algorithm: SignatureAlgorithm,
    signature: Vec<u8>,
    serial: Vec<u8>,
    issuer: Vec<u8>,
    subject: Vec<u8>,
    not_before: u64,
    not_after: u64,
    spki: Vec<u8>,
    public_key: Vec<u8>,
    key_algorithm: PublicKeyAlgorithm,
    basic_constraints: Option<BasicConstraints>,
    key_usage: Option<u16>,
    extended_key_usage: Option<ExtendedKeyUsage>,
    subject_key_id: Option<Vec<u8>>,
    unknown_critical: bool,
    ocsp_no_check: bool,
    digest: Digest32,
}

impl fmt::Debug for Certificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Certificate")
            .field("digest", &self.digest)
            .field("ca", &self.is_ca())
            .finish_non_exhaustive()
    }
}

impl PartialEq for Certificate {
    fn eq(&self, other: &Self) -> bool {
        self.der == other.der
    }
}

impl Eq for Certificate {}

impl Certificate {
    /// Parse one DER certificate strictly. Also requires the `x509-cert` decoder to accept it.
    pub fn from_der(der: &[u8]) -> Result<Self, PkiError> {
        let malformed = |_| PkiError::invalid(VerificationReason::CertificateMalformed);
        if der.len() > MAX_CERT_BYTES {
            return Err(PkiError::invalid(VerificationReason::CertificateMalformed));
        }
        asn1::validate_der(der).map_err(malformed)?;
        let parsed = Self::parse(der)
            .map_err(|_| PkiError::invalid(VerificationReason::CertificateMalformed))?;
        x509_cert::Certificate::from_der(der)
            .map_err(|_| PkiError::invalid(VerificationReason::CertificateMalformed))?;
        Ok(parsed)
    }

    fn parse(der: &[u8]) -> Result<Self, PkiError> {
        let cert = asn1::parse_single(der)?.expect(tag::SEQUENCE)?;
        let mut outer = cert.reader();
        let tbs = outer.read(tag::SEQUENCE)?;
        let outer_alg = outer.read(tag::SEQUENCE)?;
        let signature = asn1::octet_aligned_bits(outer.read(tag::BIT_STRING)?)?;
        outer.finish()?;

        let mut r = tbs.reader();
        let version = match r.read_optional(tag::explicit(0))? {
            Some(v) => {
                let mut inner = v.reader();
                let version = asn1::small_uint(inner.read(tag::INTEGER)?)?;
                inner.finish()?;
                version
            }
            None => 0,
        };
        if version > 2 {
            return Err(PkiError::invalid(VerificationReason::CertificateMalformed));
        }
        let serial = asn1::integer_bytes(r.read(tag::INTEGER)?)?;
        if serial.len() > 20 || serial[0] & 0x80 != 0 {
            return Err(PkiError::invalid(VerificationReason::CertificateMalformed));
        }
        let inner_alg = r.read(tag::SEQUENCE)?;
        if inner_alg.raw != outer_alg.raw {
            return Err(PkiError::invalid(VerificationReason::CertificateMalformed));
        }
        let signature_algorithm = SignatureAlgorithm::parse(outer_alg)?;
        let issuer = r.read(tag::SEQUENCE)?;
        let mut validity = r.read(tag::SEQUENCE)?.reader();
        let not_before = asn1::time(validity.read_any()?)?;
        let not_after = asn1::time(validity.read_any()?)?;
        validity.finish()?;
        let subject = r.read(tag::SEQUENCE)?;
        let spki = r.read(tag::SEQUENCE)?;
        let mut spki_reader = spki.reader();
        spki_reader.read(tag::SEQUENCE)?;
        let public_key = asn1::octet_aligned_bits(spki_reader.read(tag::BIT_STRING)?)?;
        spki_reader.finish()?;
        r.read_optional(tag::implicit_primitive(1))?;
        r.read_optional(tag::implicit_primitive(2))?;
        let extensions = r.read_optional(tag::explicit(3))?;
        r.finish()?;
        if extensions.is_some() && version != 2 {
            return Err(PkiError::invalid(VerificationReason::CertificateMalformed));
        }

        let mut cert = Self {
            der: der.to_vec(),
            tbs: tbs.raw.to_vec(),
            signature_algorithm,
            signature: signature.to_vec(),
            serial: serial.to_vec(),
            issuer: issuer.raw.to_vec(),
            subject: subject.raw.to_vec(),
            not_before,
            not_after,
            spki: spki.raw.to_vec(),
            public_key: public_key.to_vec(),
            key_algorithm: public_key_algorithm(spki.raw),
            basic_constraints: None,
            key_usage: None,
            extended_key_usage: None,
            subject_key_id: None,
            unknown_critical: false,
            ocsp_no_check: false,
            digest: sha256_slices(&[der]),
        };
        if let Some(extensions) = extensions {
            cert.read_extensions(extensions)?;
        }
        Ok(cert)
    }

    fn read_extensions(&mut self, wrapper: Tlv<'_>) -> Result<(), PkiError> {
        let mut outer = wrapper.reader();
        let list = outer.read(tag::SEQUENCE)?;
        outer.finish()?;
        let mut seen: Vec<&[u8]> = Vec::new();
        let mut items = list.reader();
        if items.is_empty() {
            return Err(PkiError::invalid(VerificationReason::CertificateMalformed));
        }
        while !items.is_empty() {
            let (id, critical, value) = extension(items.read(tag::SEQUENCE)?)?;
            if seen.contains(&id.value) {
                return Err(PkiError::invalid(VerificationReason::CertificateMalformed));
            }
            seen.push(id.value);
            let content = asn1::parse_single(value)?;
            if id.is_oid(&oid::BASIC_CONSTRAINTS) {
                let mut bc = content.expect(tag::SEQUENCE)?.reader();
                let ca = match bc.read_optional(tag::BOOLEAN)? {
                    // DER omits DEFAULT FALSE.
                    Some(flag) if asn1::boolean(flag)? => true,
                    Some(_) => return Err(PkiError::invalid(VerificationReason::NotDer)),
                    None => false,
                };
                let path_len = bc
                    .read_optional(tag::INTEGER)?
                    .map(asn1::small_uint)
                    .transpose()?;
                bc.finish()?;
                self.basic_constraints = Some(BasicConstraints { ca, path_len });
            } else if id.is_oid(&oid::KEY_USAGE) {
                let (_, bits) = asn1::bit_string(content)?;
                if bits.is_empty() || bits.len() > 2 || bits.last() == Some(&0) {
                    return Err(PkiError::invalid(VerificationReason::NotDer));
                }
                let mut usage = 0u16;
                for (index, byte) in bits.iter().enumerate() {
                    for bit in 0..8usize {
                        if byte & (0x80u8 >> bit) != 0 {
                            usage |= 1u16 << (index * 8 + bit);
                        }
                    }
                }
                self.key_usage = Some(usage);
            } else if id.is_oid(&oid::EXT_KEY_USAGE) {
                let mut list = content.expect(tag::SEQUENCE)?.reader();
                let mut purposes = Vec::new();
                while !list.is_empty() {
                    purposes.push(list.read(tag::OID)?.value.to_vec());
                }
                if purposes.is_empty() {
                    return Err(PkiError::invalid(VerificationReason::CertificateMalformed));
                }
                self.extended_key_usage = Some(ExtendedKeyUsage { critical, purposes });
            } else if id.is_oid(&oid::SUBJECT_KEY_ID) {
                self.subject_key_id = Some(content.expect(tag::OCTET_STRING)?.value.to_vec());
            } else if id.is_oid(&oid::OCSP_NOCHECK) {
                if content.tag != tag::NULL || !content.value.is_empty() {
                    return Err(PkiError::invalid(VerificationReason::CertificateMalformed));
                }
                self.ocsp_no_check = true;
            } else if critical
                && !id.is_oid(&oid::SUBJECT_ALT_NAME)
                && !id.is_oid(&oid::AUTHORITY_KEY_ID)
            {
                // Policies, name constraints, CRL distribution points and anything else we
                // do not process may not be marked critical.
                self.unknown_critical = true;
            }
        }
        Ok(())
    }

    pub fn der(&self) -> &[u8] {
        &self.der
    }

    pub const fn digest(&self) -> &Digest32 {
        &self.digest
    }

    pub fn tbs(&self) -> &[u8] {
        &self.tbs
    }

    /// INTEGER content octets of the serial number. Never log this.
    pub fn serial(&self) -> &[u8] {
        &self.serial
    }

    /// Encoded issuer Name. Never log this.
    pub fn issuer(&self) -> &[u8] {
        &self.issuer
    }

    /// Encoded subject Name. Never log this.
    pub fn subject(&self) -> &[u8] {
        &self.subject
    }

    /// Encoded SubjectPublicKeyInfo.
    pub fn spki(&self) -> &[u8] {
        &self.spki
    }

    /// The subjectPublicKey BIT STRING content (used for OCSP issuer key hashes).
    pub fn public_key(&self) -> &[u8] {
        &self.public_key
    }

    pub const fn key_algorithm(&self) -> PublicKeyAlgorithm {
        self.key_algorithm
    }

    pub const fn not_before(&self) -> UnixTime {
        UnixTime(self.not_before)
    }

    pub const fn not_after(&self) -> UnixTime {
        UnixTime(self.not_after)
    }

    pub const fn valid_at(&self, at: u64) -> bool {
        self.not_before <= at && at <= self.not_after
    }

    pub const fn basic_constraints(&self) -> Option<BasicConstraints> {
        self.basic_constraints
    }

    pub const fn key_usage(&self) -> Option<u16> {
        self.key_usage
    }

    pub fn subject_key_id(&self) -> Option<&[u8]> {
        self.subject_key_id.as_deref()
    }

    pub fn extended_key_usage(&self) -> Option<&ExtendedKeyUsage> {
        self.extended_key_usage.as_ref()
    }

    pub const fn has_unknown_critical_extension(&self) -> bool {
        self.unknown_critical
    }

    pub const fn ocsp_no_check(&self) -> bool {
        self.ocsp_no_check
    }

    pub const fn is_ca(&self) -> bool {
        matches!(
            self.basic_constraints,
            Some(BasicConstraints { ca: true, .. })
        )
    }

    pub fn is_self_issued(&self) -> bool {
        self.subject == self.issuer
    }

    fn allows(&self, usage: u16) -> bool {
        self.key_usage.is_none_or(|bits| bits & usage != 0)
    }

    /// Verify that `issuer` signed this certificate.
    pub fn verify_issued_by(&self, issuer: &Self) -> SignatureCheck {
        if issuer.subject != self.issuer {
            return SignatureCheck::Invalid;
        }
        verify_signed(issuer, self.signature_algorithm, &self.tbs, &self.signature)
    }
}

/// Parse one Extension: its OID, criticality and extnValue content.
pub(crate) fn extension(tlv: Tlv<'_>) -> Result<(Tlv<'_>, bool, &[u8]), PkiError> {
    let mut r = tlv.reader();
    let id = r.read(tag::OID)?;
    let critical = match r.read_optional(tag::BOOLEAN)? {
        Some(flag) if asn1::boolean(flag)? => true,
        Some(_) => return Err(PkiError::invalid(VerificationReason::NotDer)),
        None => false,
    };
    let value = r.read(tag::OCTET_STRING)?.value;
    r.finish()?;
    Ok((id, critical, value))
}

/// What a trust anchor may be used for.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AnchorPurposes {
    pub signing: bool,
    pub timestamping: bool,
}

impl AnchorPurposes {
    pub const SIGNING: Self = Self {
        signing: true,
        timestamping: false,
    };
    pub const TIMESTAMPING: Self = Self {
        signing: false,
        timestamping: true,
    };

    const fn bits(self) -> u8 {
        (self.signing as u8) | ((self.timestamping as u8) << 1)
    }

    const fn allows(self, purpose: Purpose) -> bool {
        match purpose {
            Purpose::Signing | Purpose::OcspSigning => self.signing,
            Purpose::Timestamping => self.timestamping,
        }
    }
}

/// The unsigned content of a regional trust list. Its canonical encoding is signed by the
/// regional trust-list key; [`TrustSnapshot::open`] verifies that signature first.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrustList {
    pub version: u64,
    pub policy_version: u64,
    pub issued_at: UnixTime,
    pub expires_at: UnixTime,
    pub anchors: Vec<(Vec<u8>, AnchorPurposes)>,
}

impl TrustList {
    const DOMAIN: &'static [u8] = b"maktab.sign.trust-list.v1\0";

    /// Canonical, length-prefixed encoding covered by the trust-list signature.
    pub fn signed_bytes(&self) -> Vec<u8> {
        let mut out = Self::DOMAIN.to_vec();
        for value in [
            self.version,
            self.policy_version,
            self.issued_at.secs(),
            self.expires_at.secs(),
            self.anchors.len() as u64,
        ] {
            out.extend_from_slice(&value.to_be_bytes());
        }
        for (der, purposes) in &self.anchors {
            out.push(purposes.bits());
            out.extend_from_slice(&(der.len() as u64).to_be_bytes());
            out.extend_from_slice(der);
        }
        out
    }
}

#[derive(Clone, Debug)]
struct TrustAnchor {
    cert: Certificate,
    purposes: AnchorPurposes,
}

/// A verified, versioned set of trust anchors. The only source of trust in this crate.
#[derive(Clone, Debug)]
pub struct TrustSnapshot {
    version: u64,
    policy_version: u64,
    issued_at: UnixTime,
    expires_at: UnixTime,
    anchors: Vec<TrustAnchor>,
}

impl TrustSnapshot {
    /// Verify the trust-list signature with the configured regional trust-list key
    /// (SubjectPublicKeyInfo or SEC1 point), then parse the anchors.
    pub fn open(
        list: &TrustList,
        signature_der: &[u8],
        trust_list_key: &[u8],
    ) -> Result<Self, PkiError> {
        let invalid = PkiError::invalid(VerificationReason::TrustSnapshotInvalid);
        if !verify_p256_sha256_der(trust_list_key, &list.signed_bytes(), signature_der).is_valid() {
            return Err(invalid);
        }
        if list.version == 0
            || list.issued_at.secs() >= list.expires_at.secs()
            || list.anchors.is_empty()
            || list.anchors.len() > MAX_TRUST_ANCHORS
        {
            return Err(invalid);
        }
        let mut anchors = Vec::with_capacity(list.anchors.len());
        for (der, purposes) in &list.anchors {
            let cert = Certificate::from_der(der).map_err(|_| invalid)?;
            if !cert.is_ca() || *purposes == AnchorPurposes::default() {
                return Err(invalid);
            }
            anchors.push(TrustAnchor {
                cert,
                purposes: *purposes,
            });
        }
        Ok(Self {
            version: list.version,
            policy_version: list.policy_version,
            issued_at: list.issued_at,
            expires_at: list.expires_at,
            anchors,
        })
    }

    pub const fn version(&self) -> u64 {
        self.version
    }

    pub const fn policy_version(&self) -> u64 {
        self.policy_version
    }

    pub const fn expires_at(&self) -> UnixTime {
        self.expires_at
    }

    pub const fn is_current(&self, now: u64) -> bool {
        self.issued_at.secs() <= now && now <= self.expires_at.secs()
    }

    fn anchor_for(&self, cert: &Certificate, purpose: Purpose) -> Option<&Certificate> {
        self.anchors
            .iter()
            .find(|a| a.purposes.allows(purpose) && a.cert.der == cert.der)
            .map(|a| &a.cert)
    }

    fn issuing_anchors(&self, cert: &Certificate, purpose: Purpose) -> Vec<&Certificate> {
        self.anchors
            .iter()
            .filter(|a| a.purposes.allows(purpose) && a.cert.subject == cert.issuer)
            .map(|a| &a.cert)
            .collect()
    }
}

/// The role the end-entity certificate must be authorized for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Purpose {
    Signing,
    Timestamping,
    OcspSigning,
}

/// Result of path validation. `chain` runs from the end entity to the anchor.
#[derive(Clone, Debug)]
pub struct PathCheck {
    pub chain: Vec<Certificate>,
    pub current: VerificationStatus,
    pub historical: VerificationStatus,
    pub current_reason: Option<VerificationReason>,
    pub historical_reason: Option<VerificationReason>,
}

impl PathCheck {
    fn failed(error: PkiError) -> Self {
        Self {
            chain: Vec::new(),
            current: error.status,
            historical: error.status,
            current_reason: Some(error.reason),
            historical_reason: Some(error.reason),
        }
    }

    /// Earliest `notAfter` across the chain.
    pub fn not_after(&self) -> Option<u64> {
        self.chain.iter().map(|c| c.not_after).min()
    }
}

fn end_entity_checks(leaf: &Certificate, purpose: Purpose) -> Result<(), PkiError> {
    if leaf.unknown_critical {
        return Err(PkiError::invalid(
            VerificationReason::UnknownCriticalExtension,
        ));
    }
    if leaf.is_ca() && purpose != Purpose::OcspSigning {
        return Err(PkiError::invalid(VerificationReason::BasicConstraints));
    }
    let signing_usage = key_usage::DIGITAL_SIGNATURE | key_usage::NON_REPUDIATION;
    match purpose {
        Purpose::Signing => {
            if leaf.key_usage.is_none_or(|bits| bits & signing_usage == 0) {
                return Err(PkiError::invalid(VerificationReason::KeyUsage));
            }
            // An EKU, when present, must name a document signing purpose: OCSP, TLS and
            // timestamping keys are not signer keys.
            if leaf
                .extended_key_usage
                .as_ref()
                .is_some_and(|eku| !eku.allows(Purpose::Signing))
            {
                return Err(PkiError::invalid(VerificationReason::ExtendedKeyUsage));
            }
        }
        Purpose::Timestamping => {
            // RFC 3161 section 2.3: exactly one purpose, id-kp-timeStamping, critical.
            let eku = leaf
                .extended_key_usage
                .as_ref()
                .ok_or(PkiError::invalid(VerificationReason::ExtendedKeyUsage))?;
            if !eku.critical || eku.purposes.len() != 1 || !eku.contains(&oid::KP_TIME_STAMPING) {
                return Err(PkiError::invalid(VerificationReason::ExtendedKeyUsage));
            }
            if !leaf.allows(signing_usage) {
                return Err(PkiError::invalid(VerificationReason::KeyUsage));
            }
        }
        Purpose::OcspSigning => {
            if !leaf
                .extended_key_usage
                .as_ref()
                .is_some_and(|eku| eku.contains(&oid::KP_OCSP_SIGNING))
            {
                return Err(PkiError::invalid(VerificationReason::ExtendedKeyUsage));
            }
            if !leaf.allows(key_usage::DIGITAL_SIGNATURE) {
                return Err(PkiError::invalid(VerificationReason::KeyUsage));
            }
        }
    }
    Ok(())
}

fn ca_checks(ca: &Certificate, below: usize, purpose: Purpose) -> Result<(), PkiError> {
    if ca.unknown_critical {
        return Err(PkiError::invalid(
            VerificationReason::UnknownCriticalExtension,
        ));
    }
    // A CA restricted by an EKU constrains every certificate below it.
    if ca
        .extended_key_usage
        .as_ref()
        .is_some_and(|eku| !eku.allows(purpose))
    {
        return Err(PkiError::invalid(VerificationReason::ExtendedKeyUsage));
    }
    match ca.basic_constraints {
        Some(BasicConstraints { ca: true, path_len }) => {
            if path_len.is_some_and(|max| (below as u64) > max) {
                return Err(PkiError::invalid(VerificationReason::BasicConstraints));
            }
        }
        _ => return Err(PkiError::invalid(VerificationReason::BasicConstraints)),
    }
    if !ca.allows(key_usage::KEY_CERT_SIGN) {
        return Err(PkiError::invalid(VerificationReason::KeyUsage));
    }
    Ok(())
}

/// Cap DFS visits during path building so adversarial certificate cliques cannot trigger
/// exponential signature verification.
const MAX_BUILD_STEPS: usize = 256;

struct Search<'a> {
    pool: &'a [Certificate],
    trust: &'a TrustSnapshot,
    purpose: Purpose,
    at: Option<u64>,
}

/// Keep the more specific of two failures.
fn worse(best: PkiError, error: PkiError) -> PkiError {
    if error.severity_rank() > best.severity_rank() {
        error
    } else {
        best
    }
}

/// Depth-first search for issuers up to a trust anchor. Returns issuers, nearest first.
/// With `at`, certificates outside their validity window at `at` are pruned before
/// signature verification or recursion, and total visits are capped by `remaining`.
fn build(
    current: &Certificate,
    search: &Search<'_>,
    chain: &mut Vec<Certificate>,
    remaining: &mut usize,
) -> Result<(), PkiError> {
    if *remaining == 0 {
        return Err(PkiError::indeterminate(VerificationReason::NoTrustedPath));
    }
    *remaining -= 1;
    if chain.len() >= MAX_PATH_DEPTH {
        return Err(PkiError::invalid(VerificationReason::PathTooLong));
    }
    let below = chain.len().saturating_sub(1);
    let mut best = PkiError::indeterminate(VerificationReason::NoTrustedPath);
    for anchor in search.trust.issuing_anchors(current, search.purpose) {
        if let Some(reason) = search
            .at
            .and_then(|t| validity_at(core::slice::from_ref(anchor), t).err())
        {
            best = worse(best, PkiError::indeterminate(reason));
            continue;
        }
        match current.verify_issued_by(anchor) {
            SignatureCheck::Valid => match ca_checks(anchor, below, search.purpose) {
                Ok(()) => {
                    chain.push(anchor.clone());
                    return Ok(());
                }
                Err(error) => best = worse(best, error),
            },
            SignatureCheck::Unsupported => {
                best = worse(
                    best,
                    PkiError::unsupported(VerificationReason::UnsupportedAlgorithm),
                );
            }
            SignatureCheck::Invalid => {}
        }
    }
    for candidate in search.pool.iter().filter(|c| c.subject == current.issuer) {
        if *remaining == 0 {
            break;
        }
        if chain.iter().any(|seen| seen.der == candidate.der) {
            continue;
        }
        if let Some(reason) = search
            .at
            .and_then(|t| validity_at(core::slice::from_ref(candidate), t).err())
        {
            best = worse(best, PkiError::indeterminate(reason));
            continue;
        }
        match current.verify_issued_by(candidate) {
            SignatureCheck::Valid => {}
            SignatureCheck::Unsupported => {
                best = worse(
                    best,
                    PkiError::unsupported(VerificationReason::UnsupportedAlgorithm),
                );
                continue;
            }
            SignatureCheck::Invalid => continue,
        }
        if let Err(error) = ca_checks(candidate, below, search.purpose) {
            best = worse(best, error);
            continue;
        }
        chain.push(candidate.clone());
        let found = if search.trust.anchor_for(candidate, search.purpose).is_some() {
            Ok(())
        } else {
            build(candidate, search, chain, remaining)
        };
        match found {
            Ok(()) => return Ok(()),
            Err(error) => {
                best = worse(best, error);
                chain.pop();
            }
        }
    }
    Err(best)
}

/// A path from `leaf` to an anchor, valid at `at` when given.
fn find_path(
    leaf: &Certificate,
    pool: &[Certificate],
    trust: &TrustSnapshot,
    purpose: Purpose,
    at: Option<u64>,
) -> Result<Vec<Certificate>, PkiError> {
    if let Some(t) = at {
        validity_at(core::slice::from_ref(leaf), t).map_err(PkiError::indeterminate)?;
    }
    let search = Search {
        pool,
        trust,
        purpose,
        at,
    };
    let mut chain = vec![leaf.clone()];
    let mut remaining = MAX_BUILD_STEPS;
    build(leaf, &search, &mut chain, &mut remaining)?;
    Ok(chain)
}

impl PkiError {
    /// Prefer specific structural failures over "no path found" when reporting.
    fn severity_rank(&self) -> u8 {
        match self.reason {
            VerificationReason::NoTrustedPath => 0,
            _ => 1 + self.status.severity(),
        }
    }
}

fn validity_at(chain: &[Certificate], at: u64) -> Result<(), VerificationReason> {
    for cert in chain {
        if at < cert.not_before {
            return Err(VerificationReason::CertificateNotYetValid);
        }
        if at > cert.not_after {
            return Err(VerificationReason::CertificateExpired);
        }
    }
    Ok(())
}

/// Validate `leaf` for `purpose` against `trust` at `now` and, independently, at
/// `proven_time` (the best trusted existence proof), using `pool` for intermediates.
pub fn validate_path(
    leaf: &Certificate,
    pool: &[Certificate],
    trust: &TrustSnapshot,
    purpose: Purpose,
    now: u64,
    proven_time: Option<u64>,
) -> PathCheck {
    let check = validate_inner(leaf, pool, trust, purpose, now, proven_time);
    tracing::info!(
        name: "verify.path",
        policy_version = trust.policy_version(),
        trust_version = trust.version(),
        outcome = check.current.as_str(),
        reason = check.current_reason.map_or("none", VerificationReason::as_str),
        "path checked"
    );
    check
}

/// Status of the best path at `at`: valid when some path is valid then, otherwise the
/// validity failure of `fallback`.
fn status_at(
    found: bool,
    fallback: &[Certificate],
    at: u64,
) -> (VerificationStatus, Option<VerificationReason>) {
    if found {
        return (VerificationStatus::Valid, None);
    }
    match validity_at(fallback, at) {
        Ok(()) => (VerificationStatus::Valid, None),
        Err(reason) => (VerificationStatus::Indeterminate, Some(reason)),
    }
}

fn validate_inner(
    leaf: &Certificate,
    pool: &[Certificate],
    trust: &TrustSnapshot,
    purpose: Purpose,
    now: u64,
    proven_time: Option<u64>,
) -> PathCheck {
    if let Err(error) = end_entity_checks(leaf, purpose) {
        return PathCheck::failed(error);
    }
    // An expired or not yet issued snapshot supports neither current nor historical trust.
    if !trust.is_current(now) {
        return PathCheck::failed(PkiError::indeterminate(
            VerificationReason::TrustSnapshotExpired,
        ));
    }
    let any = match find_path(leaf, pool, trust, purpose, None) {
        Ok(chain) => chain,
        Err(error) => return PathCheck::failed(error),
    };
    let current_chain = find_path(leaf, pool, trust, purpose, Some(now)).ok();
    let (current, current_reason) = status_at(current_chain.is_some(), &any, now);
    // A TSA clock slightly ahead of ours still proves existence no later than `now`.
    let historical_at = proven_time
        .filter(|&at| at <= now.saturating_add(MAX_TSA_CLOCK_SKEW_SECS))
        .map(|at| at.min(now));
    let (historical_chain, historical, historical_reason) = match historical_at {
        None => (
            None,
            VerificationStatus::Indeterminate,
            Some(VerificationReason::NoTrustedTime),
        ),
        Some(at) => {
            let found = find_path(leaf, pool, trust, purpose, Some(at)).ok();
            let (status, reason) = status_at(found.is_some(), &any, at);
            (found, status, reason)
        }
    };
    // Revocation is judged along the path that was valid at the proven time.
    let chain = historical_chain.or(current_chain).unwrap_or(any);
    PathCheck {
        chain,
        current,
        historical,
        current_reason,
        historical_reason,
    }
}

/// Parse every certificate that is well formed, skipping the rest, deduplicated.
pub fn parse_pool<'a>(ders: impl IntoIterator<Item = &'a [u8]>) -> Vec<Certificate> {
    let mut pool: Vec<Certificate> = Vec::new();
    for der in ders {
        if let Ok(cert) = Certificate::from_der(der) {
            if !pool.iter().any(|c| c.der == cert.der) {
                pool.push(cert);
            }
        }
    }
    pool
}

/// Find the certificate matching an issuer Name and serial number.
pub fn find_by_issuer_serial<'a>(
    pool: &'a [Certificate],
    issuer: &[u8],
    serial: &[u8],
) -> Option<&'a Certificate> {
    pool.iter()
        .find(|c| c.issuer == issuer && c.serial == serial)
}

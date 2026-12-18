//! RFC 3161 trusted time (with RFC 5816 ESS v2 binding).
//!
//! A response is accepted only with PKIStatus `granted` or `grantedWithMods`. The token is
//! a CMS SignedData over `TSTInfo`: its signature, ESS certificate binding, critical
//! timestamp-only EKU and chain are checked against the [`TrustSnapshot`] at `genTime`.
//! The message imprint must be exactly the expected SHA-256 (of the raw signature value
//! for a B-T signature timestamp, or of the signed slices for a `/DocTimeStamp`), the nonce
//! must echo the request when one was sent, and the policy must be allowed.

use crate::asn1::{self, oid, tag};
use crate::cms;
use crate::path::{self, Certificate, Purpose, TrustSnapshot};
use crate::{PkiError, UnixTime, VerificationReason, VerificationStatus, MAX_CMS_BYTES};
use const_oid::ObjectIdentifier;
use core::fmt;
use maktab_crypto::sign::{sha256_slices, Digest32};

/// Largest tolerated difference between a TSA clock and ours.
pub const MAX_TSA_CLOCK_SKEW_SECS: u64 = 300;

/// What a timestamp must prove: the exact imprint, the echoed nonce and an allowed policy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimestampBinding {
    pub imprint: Digest32,
    /// INTEGER content octets of the request nonce, if one was sent.
    pub nonce: Option<Vec<u8>>,
    /// Allowed TSA policies; empty allows any policy.
    pub policies: Vec<ObjectIdentifier>,
}

impl TimestampBinding {
    pub fn new(imprint: Digest32) -> Self {
        Self {
            imprint,
            nonce: None,
            policies: Vec::new(),
        }
    }

    /// B-T: SHA-256 of the raw signature value octets.
    pub fn for_signature(signature_value: &[u8]) -> Self {
        Self::new(sha256_slices(&[signature_value]))
    }

    /// Encode a `TimeStampReq` (version 1, SHA-256 imprint, optional policy and nonce,
    /// `certReq` TRUE) for the regional TSA.
    pub fn request_der(&self) -> Vec<u8> {
        let imprint = asn1::sequence(&[
            &asn1::algorithm_identifier(&oid::SHA256),
            &asn1::octet_string(self.imprint.as_bytes()),
        ]);
        let mut parts = vec![asn1::small_integer(1), imprint];
        if let Some(policy) = self.policies.first() {
            parts.push(asn1::oid(policy));
        }
        if let Some(nonce) = &self.nonce {
            parts.push(asn1::unsigned_integer(nonce));
        }
        parts.push(asn1::boolean_true());
        let refs: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
        asn1::sequence(&refs)
    }
}

/// A timestamp token that passed every check. Only this module constructs it.
#[derive(Clone)]
pub struct VerifiedToken {
    token: Vec<u8>,
    gen_time: UnixTime,
    imprint: Digest32,
    tsa_current: VerificationStatus,
    tsa_not_after: UnixTime,
    tsa_chain: Vec<Certificate>,
}

impl fmt::Debug for VerifiedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifiedToken")
            .field("gen_time", &self.gen_time)
            .field("tsa_current", &self.tsa_current)
            .finish_non_exhaustive()
    }
}

impl VerifiedToken {
    /// The encoded `TimeStampToken` (a CMS ContentInfo).
    pub fn token_der(&self) -> &[u8] {
        &self.token
    }

    pub const fn gen_time(&self) -> UnixTime {
        self.gen_time
    }

    pub const fn imprint(&self) -> &Digest32 {
        &self.imprint
    }

    /// TSA path status at the current clock.
    pub const fn tsa_current(&self) -> VerificationStatus {
        self.tsa_current
    }

    /// Earliest `notAfter` of the TSA chain: renew before it.
    pub const fn tsa_not_after(&self) -> UnixTime {
        self.tsa_not_after
    }

    /// TSA chain, end entity first, anchor last.
    pub fn tsa_chain(&self) -> &[Certificate] {
        &self.tsa_chain
    }
}

/// Decoded `TSTInfo` fields that matter for verification.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TstInfo {
    pub policy: Vec<u8>,
    pub imprint_sha256: bool,
    pub imprint: Vec<u8>,
    pub gen_time: u64,
    pub nonce: Option<Vec<u8>>,
}

/// Strictly parse a DER `TSTInfo`.
pub fn parse_tst_info(der: &[u8]) -> Result<TstInfo, PkiError> {
    let invalid = PkiError::invalid(VerificationReason::TimestampInvalid);
    asn1::validate_der(der)?;
    let tst = asn1::parse_single(der)?.expect(tag::SEQUENCE)?;
    let mut r = tst.reader();
    if asn1::small_uint(r.read(tag::INTEGER)?)? != 1 {
        return Err(invalid);
    }
    let policy = r.read(tag::OID)?.value.to_vec();
    let mut mi = r.read(tag::SEQUENCE)?.reader();
    let imprint_sha256 = asn1::algorithm_is(mi.read(tag::SEQUENCE)?, &oid::SHA256)?;
    let imprint = mi.read(tag::OCTET_STRING)?.value.to_vec();
    mi.finish()?;
    asn1::integer_bytes(r.read(tag::INTEGER)?)?;
    let gen_time = asn1::time(r.read(tag::GENERALIZED_TIME)?)?;
    r.read_optional(tag::SEQUENCE)?;
    if let Some(ordering) = r.read_optional(tag::BOOLEAN)? {
        // DER omits DEFAULT FALSE.
        if !asn1::boolean(ordering)? {
            return Err(PkiError::invalid(VerificationReason::NotDer));
        }
    }
    let nonce = r
        .read_optional(tag::INTEGER)?
        .map(asn1::integer_bytes)
        .transpose()?
        .map(<[u8]>::to_vec);
    r.read_optional(tag::explicit(0))?;
    // `extensions [1] IMPLICIT Extensions`: none is understood, so none may be critical.
    if let Some(extensions) = r.read_optional(tag::explicit(1))? {
        let mut items = extensions.reader();
        while !items.is_empty() {
            let (_, critical, _) = path::extension(items.read(tag::SEQUENCE)?)?;
            if critical {
                return Err(PkiError::invalid(
                    VerificationReason::UnknownCriticalExtension,
                ));
            }
        }
    }
    r.finish()?;
    Ok(TstInfo {
        policy,
        imprint_sha256,
        imprint,
        gen_time,
        nonce,
    })
}

/// Extract the token from a `TimeStampResp` after checking its PKIStatus.
pub fn token_from_response(response: &[u8]) -> Result<&[u8], PkiError> {
    if response.len() > MAX_CMS_BYTES {
        return Err(PkiError::invalid(VerificationReason::CmsTooLarge));
    }
    asn1::validate_der(response)?;
    let resp = asn1::parse_single(response)?.expect(tag::SEQUENCE)?;
    let mut r = resp.reader();
    let mut status = r.read(tag::SEQUENCE)?.reader();
    let granted = asn1::small_uint(status.read(tag::INTEGER)?)?;
    // granted (0) or grantedWithMods (1). Anything else leaves the operation pending.
    if granted > 1 {
        return Err(PkiError::indeterminate(
            VerificationReason::TimestampRejected,
        ));
    }
    let token = r
        .read_optional(tag::SEQUENCE)?
        .ok_or(PkiError::indeterminate(
            VerificationReason::TimestampMissing,
        ))?;
    r.finish()?;
    Ok(token.raw)
}

/// Verify a `TimeStampResp` returned for `binding` and keep the token.
pub fn verify_response(
    response: &[u8],
    binding: &TimestampBinding,
    trust: &TrustSnapshot,
    pool: &[Certificate],
    now: UnixTime,
) -> Result<VerifiedToken, PkiError> {
    let token = token_from_response(response).inspect_err(|error| record(Err(*error)))?;
    verify_token(token, binding, trust, pool, now)
}

/// Verify a `TimeStampToken` against `binding`, the trust snapshot and `pool`.
pub fn verify_token(
    token: &[u8],
    binding: &TimestampBinding,
    trust: &TrustSnapshot,
    pool: &[Certificate],
    now: UnixTime,
) -> Result<VerifiedToken, PkiError> {
    let result = verify_inner(token, binding, trust, pool, now);
    record(result.as_ref().map(|_| ()).map_err(|e| *e));
    result
}

fn record(result: Result<(), PkiError>) {
    match result {
        Ok(()) => tracing::info!(name: "tsa.check", outcome = "valid", "timestamp verified"),
        Err(error) => tracing::info!(
            name: "tsa.check",
            outcome = error.status.as_str(),
            reason = error.reason.as_str(),
            "timestamp rejected"
        ),
    }
}

fn verify_inner(
    token: &[u8],
    binding: &TimestampBinding,
    trust: &TrustSnapshot,
    pool: &[Certificate],
    now: UnixTime,
) -> Result<VerifiedToken, PkiError> {
    let invalid = PkiError::invalid(VerificationReason::TimestampInvalid);
    let view = cms::parse_signed_data(token)?;
    if view.econtent_type != oid::TST_INFO.as_bytes() {
        return Err(invalid);
    }
    let content = view.econtent.as_deref().ok_or(invalid)?;
    let digest = sha256_slices(&[content]);
    let mut candidates = path::parse_pool(view.certificates.iter().map(Vec::as_slice));
    candidates.extend(pool.iter().cloned());
    let signer = cms::verify_signer(&view, &oid::TST_INFO, &digest, pool)?;
    let info = parse_tst_info(content)?;
    if !info.imprint_sha256 {
        return Err(PkiError::unsupported(
            VerificationReason::UnsupportedAlgorithm,
        ));
    }
    if info.imprint.as_slice() != binding.imprint.as_bytes().as_slice() {
        return Err(PkiError::invalid(
            VerificationReason::TimestampImprintMismatch,
        ));
    }
    if let Some(expected) = &binding.nonce {
        // Compare canonical INTEGER encodings: the request encodes the nonce as an
        // unsigned magnitude, so a high first octet gains a leading zero on the wire.
        let echoed = info
            .nonce
            .as_deref()
            .map(|actual| asn1::encode(tag::INTEGER, actual));
        if echoed != Some(asn1::unsigned_integer(expected)) {
            return Err(PkiError::invalid(
                VerificationReason::TimestampNonceMismatch,
            ));
        }
    }
    if !binding.policies.is_empty()
        && !binding
            .policies
            .iter()
            .any(|p| p.as_bytes() == info.policy.as_slice())
    {
        return Err(PkiError::invalid(
            VerificationReason::TimestampPolicyMismatch,
        ));
    }
    if info.gen_time > now.secs().saturating_add(MAX_TSA_CLOCK_SKEW_SECS) {
        return Err(invalid);
    }
    let check = path::validate_path(
        &signer,
        &candidates,
        trust,
        Purpose::Timestamping,
        now.secs(),
        Some(info.gen_time.min(now.secs())),
    );
    if check.historical != VerificationStatus::Valid {
        let reason = match check.historical_reason {
            Some(VerificationReason::NoTrustedPath) | None => {
                VerificationReason::TimestampUntrusted
            }
            Some(reason) => reason,
        };
        return Err(PkiError {
            status: check.historical,
            reason,
        });
    }
    Ok(VerifiedToken {
        token: token.to_vec(),
        gen_time: UnixTime(info.gen_time),
        imprint: binding.imprint,
        tsa_current: check.current,
        tsa_not_after: UnixTime(check.not_after().unwrap_or(0)),
        tsa_chain: check.chain,
    })
}

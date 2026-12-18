//! Offline OCSP (RFC 6960) and CRL (RFC 5280) evaluation.
//!
//! Evidence counts only when its signature verifies against the issuing CA, or against a
//! delegated OCSP responder that the same CA issued with `id-kp-OCSPSigning`. A `CertID`
//! must match the issuer name hash, issuer key hash and serial. Revocation at or before the
//! proven signing time is `Invalid`; a later revocation is judged by its invalidity date,
//! reason and policy. Missing, stale, unknown or unverifiable status is `Indeterminate`
//! and never becomes `Valid`.

use crate::asn1::{self, oid, tag, Tlv};
use crate::path::{self, extension, key_usage, verify_signed, Certificate, SignatureAlgorithm};
use crate::sha1;
use crate::{
    PkiError, VerificationReason, VerificationStatus, MAX_CMS_CERTIFICATES, MAX_CRL_ENTRIES,
    MAX_REVOCATION_BYTES,
};
use maktab_crypto::sign::{sha256_slices, SignatureCheck};

/// RFC 5280 CRLReason codes with special handling.
pub const REASON_KEY_COMPROMISE: u8 = 1;
pub const REASON_CA_COMPROMISE: u8 = 2;
pub const REASON_CERTIFICATE_HOLD: u8 = 6;
pub const REASON_REMOVE_FROM_CRL: u8 = 8;

const MAX_SINGLE_RESPONSES: usize = 64;

/// Freshness and later-revocation policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RevocationPolicy {
    /// Status without a covering `nextUpdate` must be at most this old at the reference time.
    pub max_status_age_secs: u64,
    pub max_clock_skew_secs: u64,
    /// Treat a key or CA compromise effective after the proven time as invalidating.
    pub key_compromise_invalidates_after_signing: bool,
    /// Require status evidence for TSA certificates. Otherwise the trust-list service
    /// status governs TSAs and only supplied evidence is evaluated.
    pub require_tsa_status: bool,
}

impl Default for RevocationPolicy {
    fn default() -> Self {
        Self {
            max_status_age_secs: 7 * 24 * 60 * 60,
            max_clock_skew_secs: 5 * 60,
            key_compromise_invalidates_after_signing: false,
            require_tsa_status: false,
        }
    }
}

/// Status asserted by one verified piece of evidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CertState {
    Good,
    Revoked {
        at: u64,
        reason: Option<u8>,
        invalidity: Option<u64>,
    },
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EvidenceKind {
    Ocsp,
    Crl,
}

/// One verified status statement about one certificate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StatusEvidence {
    pub kind: EvidenceKind,
    pub this_update: u64,
    pub next_update: Option<u64>,
    pub state: CertState,
}

/// Result for one certificate or a whole chain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RevocationCheck {
    pub status: VerificationStatus,
    pub reason: Option<VerificationReason>,
    /// Newest `thisUpdate` among the evidence used.
    pub newest: Option<u64>,
}

/// Untrusted OCSP responses and CRLs to consult.
#[derive(Clone, Debug, Default)]
pub struct RevocationSources<'a> {
    pub ocsps: Vec<&'a [u8]>,
    pub crls: Vec<&'a [u8]>,
}

impl RevocationSources<'_> {
    pub fn is_empty(&self) -> bool {
        self.ocsps.is_empty() && self.crls.is_empty()
    }
}

fn unverifiable() -> PkiError {
    PkiError::indeterminate(VerificationReason::RevocationUnverifiable)
}

fn bounded(der: &[u8]) -> Result<Tlv<'_>, PkiError> {
    if der.len() > MAX_REVOCATION_BYTES {
        return Err(PkiError::indeterminate(VerificationReason::EvidenceLimit));
    }
    asn1::validate_der(der)?;
    asn1::parse_single(der)?
        .expect(tag::SEQUENCE)
        .map_err(PkiError::from)
}

/// Reason code, invalidity date and unknown-critical flag from CRL entry or OCSP single
/// extensions.
fn entry_extensions(list: Tlv<'_>) -> Result<(Option<u8>, Option<u64>, bool), PkiError> {
    let mut reason = None;
    let mut invalidity = None;
    let mut unknown_critical = false;
    let mut items = list.expect(tag::SEQUENCE)?.reader();
    while !items.is_empty() {
        let (id, critical, value) = extension(items.read(tag::SEQUENCE)?)?;
        let content = asn1::parse_single(value)?;
        if id.is_oid(&oid::CRL_REASON) {
            reason = Some(asn1::enumerated(content)?);
        } else if id.is_oid(&oid::INVALIDITY_DATE) {
            invalidity = Some(asn1::time(content.expect(tag::GENERALIZED_TIME)?)?);
        } else if critical {
            unknown_critical = true;
        }
    }
    Ok((reason, invalidity, unknown_critical))
}

/// What an OCSP response is judged against besides the certificate and its issuer.
#[derive(Clone, Copy, Debug)]
pub struct OcspContext<'a> {
    /// Certificates that may hold a delegated responder.
    pub pool: &'a [Certificate],
    /// CRLs that may establish a delegated responder's own status.
    pub crls: &'a [&'a [u8]],
    pub policy: &'a RevocationPolicy,
    pub now: u64,
}

/// RFC 6960 `KeyHash` of `cert`: SHA-1 of its subjectPublicKey value, as named by a
/// `ResponderID.byKey`.
pub fn key_hash(cert: &Certificate) -> [u8; 20] {
    sha1::digest(cert.public_key())
}

/// RFC 6960 `ResponderID`.
enum ResponderId<'a> {
    /// `byName [1] Name`: the encoded subject of the signer.
    Name(&'a [u8]),
    /// `byKey [2] KeyHash`: SHA-1 of the signer's subjectPublicKey value.
    KeyHash(&'a [u8]),
}

impl ResponderId<'_> {
    /// True when this identifier names `signer`.
    fn names(&self, signer: &Certificate) -> bool {
        match self {
            Self::Name(name) => *name == signer.subject(),
            Self::KeyHash(hash) => *hash == key_hash(signer).as_slice(),
        }
    }
}

fn parse_responder_id(tlv: Tlv<'_>) -> Result<ResponderId<'_>, PkiError> {
    let mut inner = tlv.reader();
    let id = match tlv.tag {
        0xa1 => ResponderId::Name(inner.read(tag::SEQUENCE)?.raw),
        0xa2 => ResponderId::KeyHash(inner.read(tag::OCTET_STRING)?.value),
        _ => return Err(unverifiable()),
    };
    inner.finish()?;
    Ok(id)
}

/// True when `responseExtensions [1]` holds a critical extension other than the nonce.
fn unknown_critical_response_extension(wrapper: Tlv<'_>) -> Result<bool, PkiError> {
    let mut w = wrapper.reader();
    let mut items = w.read(tag::SEQUENCE)?.reader();
    w.finish()?;
    let mut unknown_critical = false;
    while !items.is_empty() {
        let (id, critical, _) = extension(items.read(tag::SEQUENCE)?)?;
        if critical && !id.is_oid(&oid::OCSP_NONCE) {
            unknown_critical = true;
        }
    }
    Ok(unknown_critical)
}

/// RFC 6960 section 4.2.2.2: a delegated responder is issued by the CA itself for OCSP
/// signing and was valid when it produced the response.
fn delegated_responder(responder: &Certificate, issuer: &Certificate, produced_at: u64) -> bool {
    responder.verify_issued_by(issuer).is_valid()
        && responder
            .extended_key_usage()
            .is_some_and(|eku| eku.contains(&oid::KP_OCSP_SIGNING))
        && responder
            .key_usage()
            .is_none_or(|bits| bits & key_usage::DIGITAL_SIGNATURE != 0)
        && !responder.has_unknown_critical_extension()
        && responder.valid_at(produced_at)
}

/// A delegated responder without `id-pkix-ocsp-nocheck` must itself be shown unrevoked at
/// `producedAt` by a CRL from the same CA. Only CRLs are consulted, so this never recurses.
fn responder_status(
    responder: &Certificate,
    issuer: &Certificate,
    produced_at: u64,
    context: &OcspContext<'_>,
) -> Result<(), PkiError> {
    if responder.ocsp_no_check() {
        return Ok(());
    }
    let mut evidence = Vec::new();
    let mut failure = None;
    for der in context.crls {
        match crl_evidence(der, responder, issuer) {
            Ok(Some(found)) => evidence.push(found),
            Ok(None) => {}
            Err(error) => failure = Some(error),
        }
    }
    let check = decide(
        &evidence,
        failure,
        context.policy,
        Some(produced_at),
        context.now,
        responder.not_after().secs(),
    );
    match check.status {
        VerificationStatus::Valid => Ok(()),
        VerificationStatus::Invalid => Err(PkiError::invalid(
            check.reason.unwrap_or(VerificationReason::Revoked),
        )),
        _ => Err(unverifiable()),
    }
}

/// Read the status for `cert` from an `OCSPResponse` or `BasicOCSPResponse`.
/// `Ok(None)` means the response says nothing about `cert`.
pub fn ocsp_evidence(
    der: &[u8],
    cert: &Certificate,
    issuer: &Certificate,
    context: &OcspContext<'_>,
) -> Result<Option<StatusEvidence>, PkiError> {
    let top = bounded(der)?;
    let mut r = top.reader();
    let basic_der = if r.peek_tag() == Some(tag::ENUMERATED) {
        // OCSPResponse: only `successful` (0) carries status.
        if asn1::enumerated(r.read(tag::ENUMERATED)?)? != 0 {
            return Err(unverifiable());
        }
        let mut wrapper = r.read(tag::explicit(0))?.reader();
        let bytes = wrapper.read(tag::SEQUENCE)?;
        wrapper.finish()?;
        r.finish()?;
        let mut b = bytes.reader();
        if !b.read(tag::OID)?.is_oid(&oid::OCSP_BASIC) {
            return Err(PkiError::unsupported(
                VerificationReason::UnsupportedAlgorithm,
            ));
        }
        let basic = b.read(tag::OCTET_STRING)?.value;
        b.finish()?;
        basic
    } else {
        der
    };
    let basic = bounded(basic_der)?;
    let mut r = basic.reader();
    let tbs = r.read(tag::SEQUENCE)?;
    let algorithm = SignatureAlgorithm::parse(r.read(tag::SEQUENCE)?)?;
    let signature = asn1::octet_aligned_bits(r.read(tag::BIT_STRING)?)?;
    let responders = match r.read_optional(tag::explicit(0))? {
        Some(wrapper) => {
            let mut w = wrapper.reader();
            let list = w.read(tag::SEQUENCE)?;
            w.finish()?;
            let items = list.reader().read_all(MAX_CMS_CERTIFICATES)?;
            path::parse_pool(items.iter().map(|item| item.raw))
        }
        None => Vec::new(),
    };
    r.finish()?;

    let mut d = tbs.reader();
    if d.peek_tag() == Some(tag::explicit(0)) {
        // DER never encodes the DEFAULT v1 version.
        return Err(PkiError::invalid(VerificationReason::NotDer));
    }
    let responder_id = parse_responder_id(d.read_any()?)?;
    let produced_at = asn1::time(d.read(tag::GENERALIZED_TIME)?)?;
    let responses = d.read(tag::SEQUENCE)?;
    let unknown_critical = match d.read_optional(tag::explicit(1))? {
        Some(wrapper) => unknown_critical_response_extension(wrapper)?,
        None => false,
    };
    d.finish()?;

    let mut found = None;
    for single in responses.reader().read_all(MAX_SINGLE_RESPONSES)? {
        if let Some(evidence) = single_response(single, cert, issuer)? {
            found = Some(evidence);
            break;
        }
    }
    let Some(evidence) = found else {
        return Ok(None);
    };
    if unknown_critical {
        return Err(unverifiable());
    }
    // `producedAt` dates the signature: it may not lie in the future, precede the status
    // it signs, or come with a `nextUpdate` before `thisUpdate`.
    let skew = context.policy.max_clock_skew_secs;
    if produced_at > context.now.saturating_add(skew)
        || produced_at.saturating_add(skew) < evidence.this_update
        || evidence
            .next_update
            .is_some_and(|next| next < evidence.this_update)
    {
        return Err(unverifiable());
    }

    match verify_signed(issuer, algorithm, tbs.raw, signature) {
        SignatureCheck::Valid if responder_id.names(issuer) => {}
        SignatureCheck::Valid => return Err(unverifiable()),
        SignatureCheck::Unsupported => {
            return Err(PkiError::unsupported(
                VerificationReason::UnsupportedAlgorithm,
            ))
        }
        SignatureCheck::Invalid => {
            let responder = responders
                .iter()
                .chain(context.pool)
                .find(|responder| {
                    responder_id.names(responder)
                        && delegated_responder(responder, issuer, produced_at)
                        && verify_signed(responder, algorithm, tbs.raw, signature).is_valid()
                })
                .ok_or_else(unverifiable)?;
            responder_status(responder, issuer, produced_at, context)?;
        }
    }
    Ok(Some(evidence))
}

fn single_response(
    single: Tlv<'_>,
    cert: &Certificate,
    issuer: &Certificate,
) -> Result<Option<StatusEvidence>, PkiError> {
    let mut s = single.expect(tag::SEQUENCE)?.reader();
    let cert_id = s.read(tag::SEQUENCE)?;
    let status = s.read_any()?;
    let this_update = asn1::time(s.read(tag::GENERALIZED_TIME)?)?;
    let next_update = match s.read_optional(tag::explicit(0))? {
        Some(wrapper) => {
            let mut w = wrapper.reader();
            let at = asn1::time(w.read(tag::GENERALIZED_TIME)?)?;
            w.finish()?;
            Some(at)
        }
        None => None,
    };
    let extensions = s.read_optional(tag::explicit(1))?;
    s.finish()?;

    let mut c = cert_id.reader();
    let hash_algorithm = c.read(tag::SEQUENCE)?;
    let name_hash = c.read(tag::OCTET_STRING)?.value;
    let key_hash = c.read(tag::OCTET_STRING)?.value;
    let serial = asn1::integer_bytes(c.read(tag::INTEGER)?)?;
    c.finish()?;
    if serial != cert.serial() {
        return Ok(None);
    }
    if !asn1::algorithm_is(hash_algorithm, &oid::SHA256)? {
        return Err(PkiError::unsupported(
            VerificationReason::UnsupportedAlgorithm,
        ));
    }
    if name_hash != sha256_slices(&[issuer.subject()]).as_bytes().as_slice()
        || key_hash != sha256_slices(&[issuer.public_key()]).as_bytes().as_slice()
    {
        return Ok(None);
    }
    let mut state = match status.tag {
        0x80 if status.value.is_empty() => CertState::Good,
        0x82 if status.value.is_empty() => CertState::Unknown,
        0xa1 => {
            let mut info = status.reader();
            let at = asn1::time(info.read(tag::GENERALIZED_TIME)?)?;
            let reason = match info.read_optional(tag::explicit(0))? {
                Some(wrapper) => {
                    let mut w = wrapper.reader();
                    let code = asn1::enumerated(w.read(tag::ENUMERATED)?)?;
                    w.finish()?;
                    Some(code)
                }
                None => None,
            };
            info.finish()?;
            CertState::Revoked {
                at,
                reason,
                invalidity: None,
            }
        }
        _ => return Err(PkiError::invalid(VerificationReason::NotDer)),
    };
    if let Some(wrapper) = extensions {
        let mut w = wrapper.reader();
        let list = w.read(tag::SEQUENCE)?;
        w.finish()?;
        let (_, invalidity_date, unknown_critical) = entry_extensions(list)?;
        if unknown_critical {
            return Err(unverifiable());
        }
        if let CertState::Revoked { invalidity, .. } = &mut state {
            *invalidity = invalidity_date;
        }
    }
    Ok(Some(StatusEvidence {
        kind: EvidenceKind::Ocsp,
        this_update,
        next_update,
        state,
    }))
}

/// Read the status for `cert` from a full CRL issued by `issuer`. Delta CRLs, partitioned
/// or indirect CRLs and unknown critical extensions are not used.
/// `Ok(None)` means the CRL was issued by someone else.
pub fn crl_evidence(
    der: &[u8],
    cert: &Certificate,
    issuer: &Certificate,
) -> Result<Option<StatusEvidence>, PkiError> {
    let list = bounded(der)?;
    let mut r = list.reader();
    let tbs = r.read(tag::SEQUENCE)?;
    let outer_algorithm = r.read(tag::SEQUENCE)?;
    let signature = asn1::octet_aligned_bits(r.read(tag::BIT_STRING)?)?;
    r.finish()?;

    let mut t = tbs.reader();
    if let Some(version) = t.read_optional(tag::INTEGER)? {
        if asn1::small_uint(version)? != 1 {
            return Err(PkiError::invalid(VerificationReason::NotDer));
        }
    }
    let inner_algorithm = t.read(tag::SEQUENCE)?;
    if inner_algorithm.raw != outer_algorithm.raw {
        return Err(PkiError::invalid(VerificationReason::NotDer));
    }
    let crl_issuer = t.read(tag::SEQUENCE)?;
    if crl_issuer.raw != issuer.subject() {
        return Ok(None);
    }
    let this_update = asn1::time(t.read_any()?)?;
    let next_update = match t.peek_tag() {
        Some(tag::UTC_TIME | tag::GENERALIZED_TIME) => Some(asn1::time(t.read_any()?)?),
        _ => None,
    };
    let revoked = t.read_optional(tag::SEQUENCE)?;
    let extensions = t.read_optional(tag::explicit(0))?;
    t.finish()?;
    if next_update.is_some_and(|next| next < this_update) {
        return Err(unverifiable());
    }

    if let Some(wrapper) = extensions {
        let mut w = wrapper.reader();
        let mut items = w.read(tag::SEQUENCE)?.reader();
        w.finish()?;
        while !items.is_empty() {
            let (id, critical, _) = extension(items.read(tag::SEQUENCE)?)?;
            if id.is_oid(&oid::DELTA_CRL_INDICATOR)
                || id.is_oid(&oid::ISSUING_DISTRIBUTION_POINT)
                || (critical && !id.is_oid(&oid::CRL_NUMBER))
            {
                return Err(unverifiable());
            }
        }
    }

    let algorithm = SignatureAlgorithm::parse(outer_algorithm)?;
    if !issuer
        .key_usage()
        .is_none_or(|bits| bits & key_usage::CRL_SIGN != 0)
    {
        return Err(unverifiable());
    }
    match verify_signed(issuer, algorithm, tbs.raw, signature) {
        SignatureCheck::Valid => {}
        SignatureCheck::Unsupported => {
            return Err(PkiError::unsupported(
                VerificationReason::UnsupportedAlgorithm,
            ))
        }
        SignatureCheck::Invalid => return Err(unverifiable()),
    }

    let mut state = CertState::Good;
    if let Some(revoked) = revoked {
        let mut entries = revoked.reader();
        let mut count = 0usize;
        while !entries.is_empty() {
            count += 1;
            if count > MAX_CRL_ENTRIES {
                return Err(PkiError::indeterminate(VerificationReason::EvidenceLimit));
            }
            let mut entry = entries.read(tag::SEQUENCE)?.reader();
            let serial = asn1::integer_bytes(entry.read(tag::INTEGER)?)?;
            let at = asn1::time(entry.read_any()?)?;
            let extensions = entry.read_optional(tag::SEQUENCE)?;
            entry.finish()?;
            if serial == cert.serial() {
                let (reason, invalidity, unknown_critical) = match extensions {
                    Some(list) => entry_extensions(list)?,
                    None => (None, None, false),
                };
                if unknown_critical {
                    return Err(unverifiable());
                }
                state = CertState::Revoked {
                    at,
                    reason,
                    invalidity,
                };
            }
        }
    }
    Ok(Some(StatusEvidence {
        kind: EvidenceKind::Crl,
        this_update,
        next_update,
        state,
    }))
}

/// Evaluate the status of `cert` (issued by `issuer`) at `proven_time`, or at `now` when no
/// trusted time exists.
pub fn check_certificate(
    cert: &Certificate,
    issuer: &Certificate,
    sources: &RevocationSources<'_>,
    pool: &[Certificate],
    policy: &RevocationPolicy,
    proven_time: Option<u64>,
    now: u64,
) -> RevocationCheck {
    let context = OcspContext {
        pool,
        crls: &sources.crls,
        policy,
        now,
    };
    let mut evidence = Vec::new();
    let mut failure: Option<PkiError> = None;
    for der in &sources.ocsps {
        match ocsp_evidence(der, cert, issuer, &context) {
            Ok(Some(found)) => evidence.push(found),
            Ok(None) => {}
            Err(error) => failure = Some(error),
        }
    }
    for der in &sources.crls {
        match crl_evidence(der, cert, issuer) {
            Ok(Some(found)) => evidence.push(found),
            Ok(None) => {}
            Err(error) => failure = Some(error),
        }
    }
    decide(
        &evidence,
        failure,
        policy,
        proven_time,
        now,
        cert.not_after().secs(),
    )
}

/// Combine verified evidence. Every revocation entry is weighed and the most severe verdict
/// wins; otherwise `good` status covering the reference time is required.
///
/// With a proven time, status covers it only when issued at or after that time (ETSI EN
/// 319 102-1 section 5.6.2.4) and no later than `cert_not_after`, since a CA may drop
/// expired certificates from its CRLs. Without one, status must be current: its
/// `nextUpdate` not passed and its `thisUpdate` within the maximum status age.
pub fn decide(
    evidence: &[StatusEvidence],
    failure: Option<PkiError>,
    policy: &RevocationPolicy,
    proven_time: Option<u64>,
    now: u64,
    cert_not_after: u64,
) -> RevocationCheck {
    let skew = policy.max_clock_skew_secs;
    let latest_acceptable = now.saturating_add(skew);
    let evidence: Vec<&StatusEvidence> = evidence
        .iter()
        .filter(|e| e.this_update <= latest_acceptable)
        .collect();
    let newest = evidence.iter().map(|e| e.this_update).max();
    let result = |status, reason| RevocationCheck {
        status,
        reason,
        newest,
    };
    let mut worst: Option<(VerificationStatus, VerificationReason)> = None;
    let mut revoked_later = false;
    for item in &evidence {
        let CertState::Revoked {
            at,
            reason,
            invalidity,
        } = item.state
        else {
            continue;
        };
        if reason == Some(REASON_REMOVE_FROM_CRL) {
            continue;
        }
        let effective = invalidity.map_or(at, |date| date.min(at));
        let on_hold = reason == Some(REASON_CERTIFICATE_HOLD);
        let compromise = matches!(reason, Some(REASON_KEY_COMPROMISE | REASON_CA_COMPROMISE));
        let verdict = match proven_time {
            Some(proven) if effective > proven => {
                if compromise && policy.key_compromise_invalidates_after_signing {
                    (VerificationStatus::Invalid, VerificationReason::Revoked)
                } else {
                    revoked_later = true;
                    continue;
                }
            }
            Some(_) if on_hold => (
                VerificationStatus::Indeterminate,
                VerificationReason::CertificateOnHold,
            ),
            Some(_) => (
                VerificationStatus::Invalid,
                VerificationReason::RevokedBeforeSigning,
            ),
            None if on_hold => (
                VerificationStatus::Indeterminate,
                VerificationReason::CertificateOnHold,
            ),
            None => (
                VerificationStatus::Indeterminate,
                VerificationReason::RevokedNoProof,
            ),
        };
        if worst.is_none_or(|(status, _)| verdict.0.severity() > status.severity()) {
            worst = Some(verdict);
        }
    }
    if let Some((status, reason)) = worst {
        return result(status, Some(reason));
    }
    if revoked_later {
        // The issuer itself dates the revocation after the proven time.
        return result(VerificationStatus::Valid, None);
    }
    let covers = |e: &StatusEvidence| match proven_time {
        Some(proven) => e.this_update >= proven && e.this_update <= cert_not_after,
        None => {
            e.next_update
                .is_none_or(|next| next.saturating_add(skew) >= now)
                && e.this_update.saturating_add(policy.max_status_age_secs) >= now
        }
    };
    if evidence
        .iter()
        .any(|e| e.state == CertState::Good && covers(*e))
    {
        return result(VerificationStatus::Valid, None);
    }
    if evidence
        .iter()
        .any(|e| e.state == CertState::Unknown && covers(*e))
    {
        return result(
            VerificationStatus::Indeterminate,
            Some(VerificationReason::StatusUnknown),
        );
    }
    if !evidence.is_empty() {
        return result(
            VerificationStatus::Indeterminate,
            Some(VerificationReason::StatusStale),
        );
    }
    match failure {
        Some(error) if error.status == VerificationStatus::Unsupported => {
            result(VerificationStatus::Unsupported, Some(error.reason))
        }
        Some(error) => result(VerificationStatus::Indeterminate, Some(error.reason)),
        None => result(
            VerificationStatus::Indeterminate,
            Some(VerificationReason::RevocationMissing),
        ),
    }
}

/// Check every certificate of `chain` except the trust anchor (the last entry).
pub fn check_chain(
    chain: &[Certificate],
    sources: &RevocationSources<'_>,
    pool: &[Certificate],
    policy: &RevocationPolicy,
    proven_time: Option<u64>,
    now: u64,
) -> RevocationCheck {
    let mut combined: Option<RevocationCheck> = None;
    for pair in chain.windows(2) {
        let check = check_certificate(&pair[0], &pair[1], sources, pool, policy, proven_time, now);
        combined = Some(match combined {
            None => check,
            Some(previous) => {
                let worse = check.status.severity() > previous.status.severity();
                RevocationCheck {
                    status: previous.status.worst(check.status),
                    reason: if worse {
                        check.reason
                    } else {
                        previous.reason.or(check.reason)
                    },
                    newest: previous.newest.max(check.newest),
                }
            }
        });
    }
    combined.unwrap_or(RevocationCheck {
        status: VerificationStatus::NotChecked,
        reason: None,
        newest: None,
    })
}

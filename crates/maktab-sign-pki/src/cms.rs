//! Detached CMS for PAdES (ETSI EN 319 142-1, RFC 5652 section 5).
//!
//! [`CmsCodec`] builds exactly three unique signed attributes (`id-contentType`,
//! `id-messageDigest` over the two PDF slices and ESS `signingCertificateV2` over the leaf
//! DER), DER-sorts them as a universal `SET OF` (`0x31`) and hands SHA-256 of that encoding
//! to an external prehash custodian once. The returned signature octets are verified with
//! the leaf key before any `ContentInfo` is built. CMS `signingTime` is never included: the
//! claimed time lives in the PDF `/M` entry.
//!
//! [`parse_signed_data`] and [`verify_signer`] form the strict reader used for PAdES
//! signatures and RFC 3161 tokens alike.

use crate::asn1::{self, oid, tag, Tlv};
use crate::path::{self, Certificate, SignatureAlgorithm};
use crate::tsa::VerifiedToken;
use crate::{
    PadesCodec, PkiError, VerificationReason, MAX_CMS_BYTES, MAX_CMS_CERTIFICATES,
    MAX_TIMESTAMP_TOKENS,
};
use const_oid::ObjectIdentifier;
use core::fmt;
use der::Decode;
use maktab_crypto::sign::{
    sha256_slices, verify_p256_prehash_der, Digest32, PublicKeyAlgorithm, SignatureCheck,
};

const MAX_SIGNED_ATTRIBUTES: usize = 32;
const MAX_UNSIGNED_ATTRIBUTES: usize = 16;

/// Take the single DER object at the start of a `/Contents` reservation. Only zero bytes
/// may follow it; anything else is hidden content and rejected.
pub fn parse_envelope(gap: &[u8]) -> Result<&[u8], PkiError> {
    if gap.len() > MAX_CMS_BYTES {
        return Err(PkiError::invalid(VerificationReason::CmsTooLarge));
    }
    let (tlv, rest) =
        asn1::read_tlv(gap).map_err(|_| PkiError::invalid(VerificationReason::CmsMalformed))?;
    if !rest.iter().all(|&b| b == 0) {
        return Err(PkiError::invalid(VerificationReason::NonzeroPadding));
    }
    Ok(tlv.raw)
}

/// How a SignerInfo names its certificate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SignerId {
    IssuerSerial { issuer: Vec<u8>, serial: Vec<u8> },
    SubjectKeyId(Vec<u8>),
}

impl SignerId {
    pub fn matches(&self, cert: &Certificate) -> bool {
        match self {
            Self::IssuerSerial { issuer, serial } => {
                cert.issuer() == issuer.as_slice() && cert.serial() == serial.as_slice()
            }
            Self::SubjectKeyId(id) => cert.subject_key_id() == Some(id.as_slice()),
        }
    }
}

/// RFC 5035 `IssuerSerial` of an `ESSCertIDv2`: the issuer `directoryName` and serial.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EssIssuerSerial {
    /// Encoded issuer Name. Never log this.
    pub issuer: Vec<u8>,
    /// INTEGER content octets of the serial number. Never log this.
    pub serial: Vec<u8>,
}

/// ESS binding between the signed attributes and the signer certificate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EssBinding {
    Sha256 {
        hash: [u8; 32],
        issuer_serial: Option<EssIssuerSerial>,
    },
    /// Only SHA-1 `signingCertificate` or another hash: never accepted.
    Unsupported,
    Missing,
}

/// One parsed SignerInfo.
#[derive(Clone, Debug)]
pub struct SignerInfoView {
    pub sid: SignerId,
    pub digest_sha256: bool,
    /// Signed attributes re-tagged as a universal `SET OF` (`0x31`): the signed message.
    pub signed_attrs: Vec<u8>,
    /// The `[0] IMPLICIT` encoding as received, kept only to diagnose wrong signing.
    pub signed_attrs_implicit: Vec<u8>,
    pub content_type: Option<Vec<u8>>,
    pub message_digest: Option<Vec<u8>>,
    pub ess: EssBinding,
    pub signing_time: bool,
    pub signature_algorithm: SignatureAlgorithm,
    pub signature: Vec<u8>,
    /// Unsigned `id-aa-signatureTimeStampToken` values (encoded ContentInfo).
    pub timestamp_tokens: Vec<Vec<u8>>,
}

/// One parsed SignedData with exactly one SignerInfo.
#[derive(Clone, Debug)]
pub struct SignedDataView {
    /// Content octets of `eContentType`.
    pub econtent_type: Vec<u8>,
    /// Encapsulated content, absent for detached PAdES signatures.
    pub econtent: Option<Vec<u8>>,
    pub certificates: Vec<Vec<u8>>,
    pub crls: Vec<Vec<u8>>,
    pub signer: SignerInfoView,
}

/// Parse a CMS `ContentInfo` holding `SignedData`, strictly and with size and depth caps.
/// The independent `cms` crate decoder must also accept the same bytes.
pub fn parse_signed_data(der: &[u8]) -> Result<SignedDataView, PkiError> {
    if der.len() > MAX_CMS_BYTES {
        return Err(PkiError::invalid(VerificationReason::CmsTooLarge));
    }
    asn1::validate_der(der)?;
    let view = parse_view(der)?;
    let info = ::cms::content_info::ContentInfo::from_der(der)
        .map_err(|_| PkiError::invalid(VerificationReason::CmsMalformed))?;
    let signed: ::cms::signed_data::SignedData = info
        .content
        .decode_as()
        .map_err(|_| PkiError::invalid(VerificationReason::CmsMalformed))?;
    if signed.signer_infos.0.len() != 1 {
        return Err(PkiError::invalid(VerificationReason::MultipleSigners));
    }
    Ok(view)
}

fn malformed() -> PkiError {
    PkiError::invalid(VerificationReason::CmsMalformed)
}

fn parse_view(der: &[u8]) -> Result<SignedDataView, PkiError> {
    let info = asn1::parse_single(der)?.expect(tag::SEQUENCE)?;
    let mut r = info.reader();
    if !r.read(tag::OID)?.is_oid(&oid::SIGNED_DATA) {
        return Err(malformed());
    }
    let wrapper = r.read(tag::explicit(0))?;
    r.finish()?;
    let signed = asn1::parse_single(wrapper.value)?.expect(tag::SEQUENCE)?;
    let mut r = signed.reader();
    let version = asn1::small_uint(r.read(tag::INTEGER)?)?;
    if !matches!(version, 1 | 3) {
        return Err(malformed());
    }
    let digest_algorithms = r.read(tag::SET)?.reader().read_all(4)?;
    let encap = r.read(tag::SEQUENCE)?;
    let mut e = encap.reader();
    let econtent_type = e.read(tag::OID)?.value.to_vec();
    let econtent = match e.read_optional(tag::explicit(0))? {
        Some(w) => {
            let mut wr = w.reader();
            let octets = wr.read(tag::OCTET_STRING)?;
            wr.finish()?;
            Some(octets.value.to_vec())
        }
        None => None,
    };
    e.finish()?;
    let certificates = collect_sequences(r.read_optional(tag::explicit(0))?)?;
    let crls = collect_sequences(r.read_optional(tag::explicit(1))?)?;
    let signer_infos = r.read(tag::SET)?.reader().read_all(MAX_CMS_CERTIFICATES)?;
    r.finish()?;
    let [signer] = signer_infos.as_slice() else {
        return Err(PkiError::invalid(VerificationReason::MultipleSigners));
    };
    let signer = parse_signer(*signer)?;
    let announced = digest_algorithms
        .iter()
        .any(|alg| asn1::algorithm_is(*alg, &oid::SHA256).unwrap_or(false));
    if signer.digest_sha256 && !announced {
        return Err(malformed());
    }
    Ok(SignedDataView {
        econtent_type,
        econtent,
        certificates,
        crls,
        signer,
    })
}

fn collect_sequences(set: Option<Tlv<'_>>) -> Result<Vec<Vec<u8>>, PkiError> {
    let Some(set) = set else {
        return Ok(Vec::new());
    };
    set.reader()
        .read_all(MAX_CMS_CERTIFICATES)?
        .into_iter()
        .map(|item| Ok(item.expect(tag::SEQUENCE)?.raw.to_vec()))
        .collect()
}

fn single_value<'a>(values: &[Tlv<'a>]) -> Result<Tlv<'a>, PkiError> {
    match values {
        [value] => Ok(*value),
        _ => Err(malformed()),
    }
}

fn parse_signer(info: Tlv<'_>) -> Result<SignerInfoView, PkiError> {
    let mut r = info.expect(tag::SEQUENCE)?.reader();
    let version = asn1::small_uint(r.read(tag::INTEGER)?)?;
    let sid_tlv = r.read_any()?;
    let sid = match (version, sid_tlv.tag) {
        (1, tag::SEQUENCE) => {
            let mut s = sid_tlv.reader();
            let issuer = s.read(tag::SEQUENCE)?.raw.to_vec();
            let serial = asn1::integer_bytes(s.read(tag::INTEGER)?)?.to_vec();
            s.finish()?;
            SignerId::IssuerSerial { issuer, serial }
        }
        (3, 0x80) => SignerId::SubjectKeyId(sid_tlv.value.to_vec()),
        _ => return Err(malformed()),
    };
    let digest_sha256 = asn1::algorithm_is(r.read(tag::SEQUENCE)?, &oid::SHA256)?;
    let signed = r.read_optional(tag::explicit(0))?.ok_or(PkiError::invalid(
        VerificationReason::SignedAttributesMissing,
    ))?;
    let signature_algorithm = SignatureAlgorithm::parse(r.read(tag::SEQUENCE)?)?;
    let signature = r.read(tag::OCTET_STRING)?.value.to_vec();
    let unsigned = r.read_optional(tag::explicit(1))?;
    r.finish()?;

    let attrs = signed.reader().read_all(MAX_SIGNED_ATTRIBUTES)?;
    let mut seen: Vec<&[u8]> = Vec::new();
    let mut content_type = None;
    let mut message_digest = None;
    let mut ess = EssBinding::Missing;
    let mut ess_v1 = false;
    let mut signing_time = false;
    for attr in &attrs {
        let mut a = attr.expect(tag::SEQUENCE)?.reader();
        let kind = a.read(tag::OID)?;
        let values = a.read(tag::SET)?.reader().read_all(4)?;
        a.finish()?;
        if seen.contains(&kind.value) {
            return Err(PkiError::invalid(VerificationReason::DuplicateAttribute));
        }
        seen.push(kind.value);
        if kind.is_oid(&oid::CONTENT_TYPE) {
            content_type = Some(single_value(&values)?.expect(tag::OID)?.value.to_vec());
        } else if kind.is_oid(&oid::MESSAGE_DIGEST) {
            message_digest = Some(
                single_value(&values)?
                    .expect(tag::OCTET_STRING)?
                    .value
                    .to_vec(),
            );
        } else if kind.is_oid(&oid::SIGNING_CERTIFICATE_V2) {
            ess = ess_v2(single_value(&values)?)?;
        } else if kind.is_oid(&oid::SIGNING_CERTIFICATE) {
            ess_v1 = true;
        } else if kind.is_oid(&oid::SIGNING_TIME) {
            asn1::time(single_value(&values)?)?;
            signing_time = true;
        }
    }
    let encodings: Vec<&[u8]> = attrs.iter().map(|a| a.raw).collect();
    if !asn1::is_der_sorted(&encodings) {
        return Err(PkiError::invalid(
            VerificationReason::SignedAttributesNotDer,
        ));
    }
    if ess == EssBinding::Missing && ess_v1 {
        ess = EssBinding::Unsupported;
    }

    let mut timestamp_tokens = Vec::new();
    if let Some(unsigned) = unsigned {
        for attr in unsigned.reader().read_all(MAX_UNSIGNED_ATTRIBUTES)? {
            let mut a = attr.expect(tag::SEQUENCE)?.reader();
            let kind = a.read(tag::OID)?;
            let values = a.read(tag::SET)?;
            a.finish()?;
            if kind.is_oid(&oid::SIGNATURE_TIME_STAMP_TOKEN) {
                for token in values.reader().read_all(MAX_TIMESTAMP_TOKENS)? {
                    if timestamp_tokens.len() == MAX_TIMESTAMP_TOKENS {
                        return Err(PkiError::invalid(VerificationReason::EvidenceLimit));
                    }
                    timestamp_tokens.push(token.expect(tag::SEQUENCE)?.raw.to_vec());
                }
            }
        }
    }

    Ok(SignerInfoView {
        sid,
        digest_sha256,
        signed_attrs: asn1::retag(signed.raw, tag::SET),
        signed_attrs_implicit: signed.raw.to_vec(),
        content_type,
        message_digest,
        ess,
        signing_time,
        signature_algorithm,
        signature,
        timestamp_tokens,
    })
}

/// RFC 5035 `SigningCertificateV2`: the first ESSCertIDv2 names the signer certificate.
fn ess_v2(value: Tlv<'_>) -> Result<EssBinding, PkiError> {
    let mut r = value.expect(tag::SEQUENCE)?.reader();
    let certs = r.read(tag::SEQUENCE)?;
    r.read_optional(tag::SEQUENCE)?;
    r.finish()?;
    let mut c = certs.reader();
    let first = c.read(tag::SEQUENCE)?;
    let mut f = first.reader();
    let sha256 = match f.peek_tag() {
        Some(tag::SEQUENCE) => asn1::algorithm_is(f.read(tag::SEQUENCE)?, &oid::SHA256)?,
        _ => true,
    };
    let hash = f.read(tag::OCTET_STRING)?.value;
    let issuer_serial = f
        .read_optional(tag::SEQUENCE)?
        .map(|tlv| ess_issuer_serial(tlv).map_err(|_| malformed()))
        .transpose()?;
    f.finish()?;
    if !sha256 {
        return Ok(EssBinding::Unsupported);
    }
    let hash: [u8; 32] = hash.try_into().map_err(|_| malformed())?;
    Ok(EssBinding::Sha256 {
        hash,
        issuer_serial,
    })
}

/// `IssuerSerial ::= SEQUENCE { issuer GeneralNames, serialNumber CertificateSerialNumber }`
/// with exactly one `directoryName [4]` naming the issuer.
fn ess_issuer_serial(tlv: Tlv<'_>) -> asn1::Asn1Result<EssIssuerSerial> {
    let mut r = tlv.reader();
    let names = r.read(tag::SEQUENCE)?;
    let serial = asn1::integer_bytes(r.read(tag::INTEGER)?)?.to_vec();
    r.finish()?;
    let mut n = names.reader();
    let directory_name = n.read(tag::explicit(4))?;
    n.finish()?;
    let mut d = directory_name.reader();
    let issuer = d.read(tag::SEQUENCE)?.raw.to_vec();
    d.finish()?;
    Ok(EssIssuerSerial { issuer, serial })
}

/// Verify the single signer of `view` over `content_digest`.
///
/// Order matters for diagnosis: algorithm support, signer certificate, ESS binding,
/// content type, message digest, then the signature itself. A failed signature is
/// diagnosed as implicit-tag signing or double hashing when the bytes prove it, but is
/// never accepted.
pub fn verify_signer(
    view: &SignedDataView,
    expected_content_type: &ObjectIdentifier,
    content_digest: &Digest32,
    extra: &[Certificate],
) -> Result<Certificate, PkiError> {
    let unsupported = PkiError::unsupported(VerificationReason::UnsupportedAlgorithm);
    let signer = &view.signer;
    if !signer.digest_sha256 || signer.signature_algorithm == SignatureAlgorithm::Unsupported {
        return Err(unsupported);
    }
    let embedded = path::parse_pool(view.certificates.iter().map(Vec::as_slice));
    let cert = embedded
        .iter()
        .chain(extra)
        .find(|c| signer.sid.matches(c))
        .cloned()
        .ok_or(PkiError::indeterminate(
            VerificationReason::SignerCertificateMissing,
        ))?;
    if cert.key_algorithm() != PublicKeyAlgorithm::EcdsaP256Sha256 {
        return Err(unsupported);
    }
    match &signer.ess {
        EssBinding::Sha256 {
            hash,
            issuer_serial,
        } => {
            // When present, the issuer and serial must name the same certificate.
            let named_elsewhere = issuer_serial
                .as_ref()
                .is_some_and(|id| id.issuer != cert.issuer() || id.serial != cert.serial());
            if *hash != cert.digest().0 || named_elsewhere {
                return Err(PkiError::invalid(
                    VerificationReason::SigningCertificateMismatch,
                ));
            }
        }
        EssBinding::Unsupported => return Err(unsupported),
        EssBinding::Missing => {
            return Err(PkiError::invalid(
                VerificationReason::SigningCertificateMissing,
            ))
        }
    }
    if signer.content_type.as_deref() != Some(expected_content_type.as_bytes()) {
        return Err(PkiError::invalid(VerificationReason::ContentTypeMismatch));
    }
    if signer.message_digest.as_deref() != Some(content_digest.as_bytes().as_slice()) {
        return Err(PkiError::invalid(VerificationReason::MessageDigestMismatch));
    }
    let prehash = sha256_slices(&[&signer.signed_attrs]);
    match verify_p256_prehash_der(cert.spki(), &prehash, &signer.signature) {
        SignatureCheck::Valid => Ok(cert),
        SignatureCheck::Unsupported => Err(unsupported),
        SignatureCheck::Invalid => {
            let implicit = sha256_slices(&[&signer.signed_attrs_implicit]);
            let double = sha256_slices(&[prehash.as_bytes()]);
            let reason = if verify_p256_prehash_der(cert.spki(), &implicit, &signer.signature)
                .is_valid()
            {
                VerificationReason::ImplicitTagSigned
            } else if verify_p256_prehash_der(cert.spki(), &double, &signer.signature).is_valid() {
                VerificationReason::DoubleHashed
            } else {
                VerificationReason::SignatureInvalid
            };
            Err(PkiError::invalid(reason))
        }
    }
}

/// One `Attribute` with a single value.
pub fn attribute(kind: &ObjectIdentifier, value: &[u8]) -> Vec<u8> {
    asn1::sequence(&[&asn1::oid(kind), &asn1::set_of(vec![value.to_vec()])])
}

/// ESS `SigningCertificateV2` naming `leaf` by SHA-256 (the DER default, so omitted).
pub fn signing_certificate_v2(leaf: &Certificate) -> Vec<u8> {
    let cert_id = asn1::sequence(&[&asn1::octet_string(leaf.digest().as_bytes())]);
    asn1::sequence(&[&asn1::sequence(&[&cert_id])])
}

/// Signed attributes request handed to an external custodian.
#[derive(Clone, Debug)]
pub struct ToSign {
    signed_attrs: Vec<u8>,
    prehash: Digest32,
    pdf_digest: Digest32,
    leaf: Certificate,
}

impl ToSign {
    /// SHA-256 of the DER `SET OF` signed attributes: the only value sent for signing.
    pub const fn prehash(&self) -> &Digest32 {
        &self.prehash
    }

    pub fn signed_attributes(&self) -> &[u8] {
        &self.signed_attrs
    }

    pub const fn pdf_digest(&self) -> &Digest32 {
        &self.pdf_digest
    }

    pub const fn leaf(&self) -> &Certificate {
        &self.leaf
    }
}

/// The custodian's DER ECDSA signature over [`ToSign::prehash`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteProof {
    pub signature_der: Vec<u8>,
}

/// Encoded detached CMS ContentInfo ready for the PDF `/Contents` reservation.
#[derive(Clone, Eq, PartialEq)]
pub struct DetachedCms(Vec<u8>);

impl DetachedCms {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

impl fmt::Debug for DetachedCms {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DetachedCms({} bytes)", self.0.len())
    }
}

/// PAdES CMS codec. Holds only public certificates.
#[derive(Clone, Debug, Default)]
pub struct CmsCodec {
    intermediates: Vec<Certificate>,
}

impl CmsCodec {
    /// `intermediates` are embedded next to the leaf; trust never depends on them.
    pub fn new(intermediates: Vec<Certificate>) -> Self {
        Self { intermediates }
    }
}

fn signer_info(
    leaf: &Certificate,
    signed_attrs: &[u8],
    signature: &[u8],
    token: Option<&[u8]>,
) -> Vec<u8> {
    let sid = asn1::sequence(&[leaf.issuer(), &asn1::encode(tag::INTEGER, leaf.serial())]);
    let mut parts = vec![
        asn1::small_integer(1),
        sid,
        asn1::algorithm_identifier(&oid::SHA256),
        asn1::retag(signed_attrs, tag::explicit(0)),
        asn1::algorithm_identifier(&oid::ECDSA_WITH_SHA256),
        asn1::octet_string(signature),
    ];
    if let Some(token) = token {
        let unsigned = asn1::set_of(vec![attribute(&oid::SIGNATURE_TIME_STAMP_TOKEN, token)]);
        parts.push(asn1::retag(&unsigned, tag::explicit(1)));
    }
    let refs: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
    asn1::sequence(&refs)
}

impl PadesCodec for CmsCodec {
    fn attributes(&self, pdf_digest: Digest32, leaf: &Certificate) -> Result<ToSign, PkiError> {
        if leaf.key_algorithm() != PublicKeyAlgorithm::EcdsaP256Sha256 {
            tracing::info!(name: "pki.attrs", outcome = "unsupported", reason = "unsupported_algorithm", "signed attributes refused");
            return Err(PkiError::unsupported(
                VerificationReason::UnsupportedAlgorithm,
            ));
        }
        let signed_attrs = asn1::set_of(vec![
            attribute(&oid::CONTENT_TYPE, &asn1::oid(&oid::DATA)),
            attribute(
                &oid::MESSAGE_DIGEST,
                &asn1::octet_string(pdf_digest.as_bytes()),
            ),
            attribute(&oid::SIGNING_CERTIFICATE_V2, &signing_certificate_v2(leaf)),
        ]);
        let prehash = sha256_slices(&[&signed_attrs]);
        tracing::info!(name: "pki.attrs", outcome = "built", "signed attributes built");
        Ok(ToSign {
            signed_attrs,
            prehash,
            pdf_digest,
            leaf: leaf.clone(),
        })
    }

    fn assemble(
        &self,
        request: ToSign,
        proof: RemoteProof,
        timestamp: Option<VerifiedToken>,
    ) -> Result<DetachedCms, PkiError> {
        let refuse = |error: PkiError| {
            tracing::info!(name: "pki.attrs", outcome = "proof_invalid", reason = error.reason.as_str(), "assembly refused");
            error
        };
        if sha256_slices(&[&request.signed_attrs]) != request.prehash {
            return Err(refuse(PkiError::invalid(
                VerificationReason::SignatureInvalid,
            )));
        }
        // Verify the exact returned octets with the bound credential before building CMS.
        match verify_p256_prehash_der(request.leaf.spki(), &request.prehash, &proof.signature_der) {
            SignatureCheck::Valid => {}
            SignatureCheck::Unsupported => {
                return Err(refuse(PkiError::unsupported(
                    VerificationReason::UnsupportedAlgorithm,
                )))
            }
            SignatureCheck::Invalid => {
                return Err(refuse(PkiError::invalid(
                    VerificationReason::SignatureInvalid,
                )))
            }
        }
        if let Some(token) = &timestamp {
            if *token.imprint() != sha256_slices(&[&proof.signature_der]) {
                return Err(refuse(PkiError::invalid(
                    VerificationReason::TimestampImprintMismatch,
                )));
            }
        }
        let info = signer_info(
            &request.leaf,
            &request.signed_attrs,
            &proof.signature_der,
            timestamp.as_ref().map(VerifiedToken::token_der),
        );
        let certificates: Vec<Vec<u8>> = core::iter::once(&request.leaf)
            .chain(&self.intermediates)
            .map(|c| c.der().to_vec())
            .collect();
        let signed_data = asn1::sequence(&[
            &asn1::small_integer(1),
            &asn1::set_of(vec![asn1::algorithm_identifier(&oid::SHA256)]),
            &asn1::sequence(&[&asn1::oid(&oid::DATA)]),
            &asn1::retag(&asn1::set_of(certificates), tag::explicit(0)),
            &asn1::set_of(vec![info]),
        ]);
        let content_info = asn1::sequence(&[
            &asn1::oid(&oid::SIGNED_DATA),
            &asn1::constructed(tag::explicit(0), &[&signed_data]),
        ]);
        // Self-check with the strict parser and the independent decoder.
        let view = parse_signed_data(&content_info).map_err(refuse)?;
        verify_signer(&view, &oid::DATA, &request.pdf_digest, &[]).map_err(refuse)?;
        tracing::info!(name: "pki.attrs", outcome = "assembled", "detached cms assembled");
        Ok(DetachedCms(content_info))
    }
}

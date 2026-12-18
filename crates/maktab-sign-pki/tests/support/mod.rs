//! Synthetic, isolated PKI generated at runtime: P-256 roots, intermediates, signers, TSAs,
//! delegated OCSP responders, OCSP responses, CRLs, RFC 3161 tokens and PAdES CMS.
//!
//! Every key comes from the operating system random source when the test runs. No private
//! key bytes exist in source. Signing happens only here, standing in for the external
//! HSM/CSC custodian and the regional TSA, OCSP and CRL services.

#![allow(dead_code)]

use maktab_crypto::p256::ecdsa::signature::hazmat::PrehashSigner;
use maktab_crypto::p256::ecdsa::signature::Signer;
use maktab_crypto::p256::ecdsa::{Signature, SigningKey};
use maktab_crypto::sign::{sha256_slices, Digest32};
use maktab_crypto::{OsRandom, SecureRandom};
use maktab_sign_pki::asn1::{self, oid, tag};
use maktab_sign_pki::cms::{self as pades_cms, attribute, signing_certificate_v2};
use maktab_sign_pki::path::key_usage;
use maktab_sign_pki::tsa::{self, TimestampBinding};
use maktab_sign_pki::{
    AnchorPurposes, Certificate, CmsCodec, DssEvidence, PadesCodec, RemoteProof, SignatureKind,
    SignedSlices, TrustList, TrustSnapshot, UnixTime,
};

pub use const_oid::ObjectIdentifier as Oid;

pub const HOUR: u64 = 3_600;
pub const DAY: u64 = 86_400;
/// Validation clock: 2026-12-18T00:00:00Z.
pub const NOW: u64 = 1_797_552_000;
/// When the document was signed and first timestamped.
pub const SIGNED_AT: u64 = NOW - 200 * DAY;
pub const EPOCH: u64 = NOW - 5 * 365 * DAY;
pub const TSA_POLICY: Oid = Oid::new_unwrap("1.3.6.1.4.1.55555.7.1");
pub const UNKNOWN_CRITICAL: Oid = Oid::new_unwrap("1.3.6.1.4.1.55555.9.1");
pub const LEAF_CN: &str = "CANARY Signer Fatima Al-Qahtani";

fn seq(parts: Vec<Vec<u8>>) -> Vec<u8> {
    let refs: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
    asn1::sequence(&refs)
}

pub fn random_bytes(len: usize) -> Vec<u8> {
    OsRandom.generate(len).unwrap()
}

/// Positive serial number content octets of `len` bytes.
pub fn serial(len: usize) -> Vec<u8> {
    let mut bytes = random_bytes(len);
    bytes[0] = (bytes[0] & 0x3f) | 0x10;
    bytes
}

/// A synthetic P-256 key that stands in for an external custodian.
pub struct Key(SigningKey);

impl Key {
    pub fn generate() -> Self {
        loop {
            if let Ok(key) = SigningKey::from_slice(&random_bytes(32)) {
                return Self(key);
            }
        }
    }

    pub fn spki(&self) -> Vec<u8> {
        let point = self.0.verifying_key().to_sec1_point(false);
        asn1::sequence(&[
            &asn1::sequence(&[
                &asn1::oid(&oid::EC_PUBLIC_KEY),
                &asn1::oid(&oid::PRIME256V1),
            ]),
            &asn1::bit_string_octets(point.as_bytes()),
        ])
    }

    /// DER ECDSA over SHA-256(`message`).
    pub fn sign(&self, message: &[u8]) -> Vec<u8> {
        let signature: Signature = self.0.sign(message);
        signature.to_der().as_bytes().to_vec()
    }

    /// DER ECDSA over a prehash, as a remote custodian returns it.
    pub fn sign_prehash(&self, digest: &Digest32) -> Vec<u8> {
        let signature: Signature = self.0.sign_prehash(digest.as_bytes()).unwrap();
        signature.to_der().as_bytes().to_vec()
    }
}

pub fn name(cn: &str) -> Vec<u8> {
    asn1::sequence(&[&asn1::set_of(vec![asn1::sequence(&[
        &asn1::oid(&oid::COMMON_NAME),
        &asn1::utf8_string(cn),
    ])])])
}

pub fn ext(id: &Oid, critical: bool, value: &[u8]) -> Vec<u8> {
    let mut parts = vec![asn1::oid(id)];
    if critical {
        parts.push(asn1::boolean_true());
    }
    parts.push(asn1::octet_string(value));
    seq(parts)
}

fn key_usage_bits(bits: u16) -> Vec<u8> {
    let len_bits = 16 - bits.leading_zeros() as usize;
    let bytes_len = len_bits.div_ceil(8);
    let mut bytes = vec![0u8; bytes_len];
    for i in 0..len_bits {
        if bits & (1u16 << i) != 0 {
            bytes[i / 8] |= 0x80u8 >> (i % 8);
        }
    }
    let mut content = vec![(bytes_len * 8 - len_bits) as u8];
    content.extend(bytes);
    asn1::encode(tag::BIT_STRING, &content)
}

#[derive(Clone, Debug)]
pub struct CertSpec {
    pub cn: String,
    pub serial: Vec<u8>,
    pub not_before: u64,
    pub not_after: u64,
    /// `Some(path_len)` for a CA.
    pub ca: Option<Option<u64>>,
    pub key_usage: Option<u16>,
    pub eku: Option<(Vec<Oid>, bool)>,
    pub extra: Vec<(Oid, bool, Vec<u8>)>,
}

impl CertSpec {
    pub fn ca(cn: &str, path_len: Option<u64>) -> Self {
        Self {
            cn: cn.into(),
            serial: serial(8),
            not_before: EPOCH,
            not_after: NOW + 5 * 365 * DAY,
            ca: Some(path_len),
            key_usage: Some(key_usage::KEY_CERT_SIGN | key_usage::CRL_SIGN),
            eku: None,
            extra: Vec::new(),
        }
    }

    pub fn signer(cn: &str) -> Self {
        Self {
            cn: cn.into(),
            serial: serial(16),
            not_before: SIGNED_AT - 30 * DAY,
            not_after: NOW + 365 * DAY,
            ca: None,
            key_usage: Some(key_usage::DIGITAL_SIGNATURE | key_usage::NON_REPUDIATION),
            eku: None,
            extra: Vec::new(),
        }
    }

    pub fn tsa(cn: &str) -> Self {
        Self {
            cn: cn.into(),
            serial: serial(8),
            not_before: EPOCH,
            not_after: NOW + 3 * 365 * DAY,
            ca: None,
            key_usage: Some(key_usage::DIGITAL_SIGNATURE),
            eku: Some((vec![oid::KP_TIME_STAMPING], true)),
            extra: Vec::new(),
        }
    }

    pub fn responder(cn: &str) -> Self {
        Self {
            cn: cn.into(),
            serial: serial(8),
            not_before: EPOCH,
            not_after: NOW + 365 * DAY,
            ca: None,
            key_usage: Some(key_usage::DIGITAL_SIGNATURE),
            eku: Some((vec![oid::KP_OCSP_SIGNING], false)),
            extra: vec![(oid::OCSP_NOCHECK, false, asn1::null())],
        }
    }
}

/// An issued certificate: encoding and parsed form.
#[derive(Clone, Debug)]
pub struct Issued {
    pub der: Vec<u8>,
    pub cert: Certificate,
}

pub fn issue(spec: &CertSpec, subject_key: &Key, issuer: Option<(&Issued, &Key)>) -> Issued {
    let subject = name(&spec.cn);
    let issuer_name =
        issuer.map_or_else(|| subject.clone(), |(cert, _)| cert.cert.subject().to_vec());
    let algorithm = asn1::algorithm_identifier(&oid::ECDSA_WITH_SHA256);
    let spki = subject_key.spki();
    let mut extensions = Vec::new();
    if let Some(path_len) = spec.ca {
        let mut bc = vec![asn1::boolean_true()];
        if let Some(len) = path_len {
            bc.push(asn1::small_integer(len));
        }
        extensions.push(ext(&oid::BASIC_CONSTRAINTS, true, &seq(bc)));
    }
    if let Some(bits) = spec.key_usage {
        extensions.push(ext(&oid::KEY_USAGE, true, &key_usage_bits(bits)));
    }
    if let Some((purposes, critical)) = &spec.eku {
        let list = seq(purposes.iter().map(asn1::oid).collect());
        extensions.push(ext(&oid::EXT_KEY_USAGE, *critical, &list));
    }
    let key_id = sha256_slices(&[&spki]);
    extensions.push(ext(
        &oid::SUBJECT_KEY_ID,
        false,
        &asn1::octet_string(&key_id.as_bytes()[..20]),
    ));
    for (id, critical, value) in &spec.extra {
        extensions.push(ext(id, *critical, value));
    }
    let tbs = seq(vec![
        asn1::constructed(tag::explicit(0), &[&asn1::small_integer(2)]),
        asn1::unsigned_integer(&spec.serial),
        algorithm.clone(),
        issuer_name,
        seq(vec![
            asn1::x509_time(spec.not_before),
            asn1::x509_time(spec.not_after),
        ]),
        subject,
        spki,
        asn1::constructed(tag::explicit(3), &[&seq(extensions)]),
    ]);
    let signer = issuer.map_or(subject_key, |(_, key)| key);
    let signature = signer.sign(&tbs);
    let der = seq(vec![tbs, algorithm, asn1::bit_string_octets(&signature)]);
    let cert = Certificate::from_der(&der).expect("synthetic certificate parses");
    Issued { der, cert }
}

/// Certificate status served by the synthetic OCSP responder.
#[derive(Clone, Copy, Debug)]
pub enum OcspStatus {
    Good,
    Revoked { at: u64, reason: Option<u8> },
    Unknown,
}

#[derive(Clone, Copy, Debug)]
pub struct OcspSpec {
    pub status: OcspStatus,
    pub this_update: u64,
    pub next_update: Option<u64>,
    pub invalidity: Option<u64>,
}

impl OcspSpec {
    pub fn good(this_update: u64) -> Self {
        Self {
            status: OcspStatus::Good,
            this_update,
            next_update: Some(this_update + 7 * DAY),
            invalidity: None,
        }
    }
}

/// Less common `ResponseData` shapes.
#[derive(Clone, Debug, Default)]
pub struct OcspExtras {
    /// `producedAt`; `thisUpdate` when absent.
    pub produced_at: Option<u64>,
    /// Encoded `Extension`s for `responseExtensions [1]`.
    pub response_extensions: Vec<Vec<u8>>,
    /// Name the responder `byKey` (SHA-1 of its public key) instead of `byName`.
    pub by_key: Option<Vec<u8>>,
}

/// `OCSPResponse` for `cert`, signed by `signer` (the CA itself or a delegated responder).
pub fn ocsp(
    cert: &Issued,
    issuer: &Issued,
    signer: (&Key, Option<&Issued>),
    spec: OcspSpec,
) -> Vec<u8> {
    ocsp_with(cert, issuer, signer, spec, &OcspExtras::default())
}

pub fn ocsp_with(
    cert: &Issued,
    issuer: &Issued,
    signer: (&Key, Option<&Issued>),
    spec: OcspSpec,
    extras: &OcspExtras,
) -> Vec<u8> {
    let (signer_key, responder) = signer;
    let cert_id = seq(vec![
        asn1::algorithm_identifier(&oid::SHA256),
        asn1::octet_string(sha256_slices(&[issuer.cert.subject()]).as_bytes()),
        asn1::octet_string(sha256_slices(&[issuer.cert.public_key()]).as_bytes()),
        asn1::encode(tag::INTEGER, cert.cert.serial()),
    ]);
    let status = match spec.status {
        OcspStatus::Good => asn1::encode(0x80, &[]),
        OcspStatus::Unknown => asn1::encode(0x82, &[]),
        OcspStatus::Revoked { at, reason } => {
            let mut parts = vec![asn1::generalized_time(at)];
            if let Some(code) = reason {
                parts.push(asn1::constructed(
                    tag::explicit(0),
                    &[&asn1::enumerated_value(code)],
                ));
            }
            let refs: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
            asn1::constructed(0xa1, &refs)
        }
    };
    let mut single = vec![cert_id, status, asn1::generalized_time(spec.this_update)];
    if let Some(next) = spec.next_update {
        single.push(asn1::constructed(
            tag::explicit(0),
            &[&asn1::generalized_time(next)],
        ));
    }
    if let Some(date) = spec.invalidity {
        let list = seq(vec![ext(
            &oid::INVALIDITY_DATE,
            false,
            &asn1::generalized_time(date),
        )]);
        single.push(asn1::constructed(tag::explicit(1), &[&list]));
    }
    let responder_name = responder.map_or(issuer.cert.subject(), |r| r.cert.subject());
    let responder_id = match &extras.by_key {
        Some(hash) => asn1::constructed(tag::explicit(2), &[&asn1::octet_string(hash)]),
        None => asn1::constructed(tag::explicit(1), &[responder_name]),
    };
    let mut tbs = vec![
        responder_id,
        asn1::generalized_time(extras.produced_at.unwrap_or(spec.this_update)),
        seq(vec![seq(single)]),
    ];
    if !extras.response_extensions.is_empty() {
        tbs.push(asn1::constructed(
            tag::explicit(1),
            &[&seq(extras.response_extensions.clone())],
        ));
    }
    let tbs = seq(tbs);
    let signature = signer_key.sign(&tbs);
    let mut basic = vec![
        tbs,
        asn1::algorithm_identifier(&oid::ECDSA_WITH_SHA256),
        asn1::bit_string_octets(&signature),
    ];
    if let Some(responder) = responder {
        basic.push(asn1::constructed(
            tag::explicit(0),
            &[&seq(vec![responder.der.clone()])],
        ));
    }
    let basic = seq(basic);
    seq(vec![
        asn1::enumerated_value(0),
        asn1::constructed(
            tag::explicit(0),
            &[&seq(vec![
                asn1::oid(&oid::OCSP_BASIC),
                asn1::octet_string(&basic),
            ])],
        ),
    ])
}

#[derive(Clone, Debug)]
pub struct CrlEntry {
    pub serial: Vec<u8>,
    pub at: u64,
    pub reason: Option<u8>,
    pub invalidity: Option<u64>,
}

pub fn crl(
    issuer: &Issued,
    key: &Key,
    this_update: u64,
    next_update: Option<u64>,
    entries: &[CrlEntry],
) -> Vec<u8> {
    let algorithm = asn1::algorithm_identifier(&oid::ECDSA_WITH_SHA256);
    let mut tbs = vec![
        asn1::small_integer(1),
        algorithm.clone(),
        issuer.cert.subject().to_vec(),
        asn1::x509_time(this_update),
    ];
    if let Some(next) = next_update {
        tbs.push(asn1::x509_time(next));
    }
    if !entries.is_empty() {
        let list = entries
            .iter()
            .map(|entry| {
                let mut parts = vec![
                    asn1::encode(tag::INTEGER, &entry.serial),
                    asn1::x509_time(entry.at),
                ];
                let mut extensions = Vec::new();
                if let Some(code) = entry.reason {
                    extensions.push(ext(&oid::CRL_REASON, false, &asn1::enumerated_value(code)));
                }
                if let Some(date) = entry.invalidity {
                    extensions.push(ext(
                        &oid::INVALIDITY_DATE,
                        false,
                        &asn1::generalized_time(date),
                    ));
                }
                if !extensions.is_empty() {
                    parts.push(seq(extensions));
                }
                seq(parts)
            })
            .collect();
        tbs.push(seq(list));
    }
    tbs.push(asn1::constructed(
        tag::explicit(0),
        &[&seq(vec![ext(
            &oid::CRL_NUMBER,
            false,
            &asn1::small_integer(1),
        )])],
    ));
    let tbs = seq(tbs);
    let signature = key.sign(&tbs);
    seq(vec![tbs, algorithm, asn1::bit_string_octets(&signature)])
}

/// Raw SignedData parts, so tests can build malformed variants.
pub struct SignedDataParts<'a> {
    pub econtent_type: Oid,
    pub econtent: Option<Vec<u8>>,
    pub certs: Vec<Vec<u8>>,
    /// CRLs carried in `SignedData.crls`.
    pub crls: Vec<Vec<u8>>,
    pub sid: &'a Certificate,
    /// The universal `SET OF` (0x31) encoding of the signed attributes.
    pub signed_attrs: Vec<u8>,
    pub signature: Vec<u8>,
    pub unsigned_attrs: Vec<Vec<u8>>,
    pub digest_alg: Oid,
    pub signature_alg: Oid,
}

pub fn signed_data(parts: &SignedDataParts<'_>) -> Vec<u8> {
    let sid = seq(vec![
        parts.sid.issuer().to_vec(),
        asn1::encode(tag::INTEGER, parts.sid.serial()),
    ]);
    let mut info = vec![
        asn1::small_integer(1),
        sid,
        asn1::algorithm_identifier(&parts.digest_alg),
        asn1::retag(&parts.signed_attrs, tag::explicit(0)),
        asn1::algorithm_identifier(&parts.signature_alg),
        asn1::octet_string(&parts.signature),
    ];
    if !parts.unsigned_attrs.is_empty() {
        info.push(asn1::retag(
            &asn1::set_of(parts.unsigned_attrs.clone()),
            tag::explicit(1),
        ));
    }
    let mut encap = vec![asn1::oid(&parts.econtent_type)];
    if let Some(content) = &parts.econtent {
        encap.push(asn1::constructed(
            tag::explicit(0),
            &[&asn1::octet_string(content)],
        ));
    }
    let mut body = vec![
        asn1::small_integer(1),
        asn1::set_of(vec![asn1::algorithm_identifier(&parts.digest_alg)]),
        seq(encap),
    ];
    if !parts.certs.is_empty() {
        body.push(asn1::retag(
            &asn1::set_of(parts.certs.clone()),
            tag::explicit(0),
        ));
    }
    if !parts.crls.is_empty() {
        body.push(asn1::retag(
            &asn1::set_of(parts.crls.clone()),
            tag::explicit(1),
        ));
    }
    body.push(asn1::set_of(vec![seq(info)]));
    seq(vec![
        asn1::oid(&oid::SIGNED_DATA),
        asn1::constructed(tag::explicit(0), &[&seq(body)]),
    ])
}

/// Canonical PAdES signed attributes for `digest` and `leaf`, in DER order.
pub fn pades_attributes(digest: &Digest32, leaf: &Certificate) -> Vec<Vec<u8>> {
    let mut attrs = vec![
        attribute(&oid::CONTENT_TYPE, &asn1::oid(&oid::DATA)),
        attribute(&oid::MESSAGE_DIGEST, &asn1::octet_string(digest.as_bytes())),
        attribute(&oid::SIGNING_CERTIFICATE_V2, &signing_certificate_v2(leaf)),
    ];
    attrs.sort();
    attrs
}

/// Encode attributes as a universal SET exactly in the order given (no sorting).
pub fn raw_set(attrs: &[Vec<u8>]) -> Vec<u8> {
    let refs: Vec<&[u8]> = attrs.iter().map(Vec::as_slice).collect();
    asn1::constructed(tag::SET, &refs)
}

/// TSA token options.
#[derive(Clone, Debug)]
pub struct StampSpec {
    pub imprint: Digest32,
    pub gen_time: u64,
    pub nonce: Option<Vec<u8>>,
    pub policy: Oid,
    /// Encoded `Extension`s for `extensions [1]`.
    pub extensions: Vec<Vec<u8>>,
}

pub fn tst_info(spec: &StampSpec) -> Vec<u8> {
    let mut parts = vec![
        asn1::small_integer(1),
        asn1::oid(&spec.policy),
        seq(vec![
            asn1::algorithm_identifier(&oid::SHA256),
            asn1::octet_string(spec.imprint.as_bytes()),
        ]),
        asn1::unsigned_integer(&serial(8)),
        asn1::generalized_time(spec.gen_time),
    ];
    if let Some(nonce) = &spec.nonce {
        parts.push(asn1::unsigned_integer(nonce));
    }
    if !spec.extensions.is_empty() {
        parts.push(asn1::retag(&seq(spec.extensions.clone()), tag::explicit(1)));
    }
    seq(parts)
}

pub fn timestamp_response(status: u64, token: Option<Vec<u8>>) -> Vec<u8> {
    let mut parts = vec![seq(vec![asn1::small_integer(status)])];
    parts.extend(token);
    seq(parts)
}

/// A timestamp authority: CA-issued TSA certificate and its key.
pub struct Tsa {
    pub key: Key,
    pub cert: Issued,
}

impl Tsa {
    pub fn token(&self, spec: &StampSpec) -> Vec<u8> {
        let info = tst_info(spec);
        let attrs = asn1::set_of(vec![
            attribute(&oid::CONTENT_TYPE, &asn1::oid(&oid::TST_INFO)),
            attribute(
                &oid::MESSAGE_DIGEST,
                &asn1::octet_string(sha256_slices(&[&info]).as_bytes()),
            ),
            attribute(
                &oid::SIGNING_CERTIFICATE_V2,
                &signing_certificate_v2(&self.cert.cert),
            ),
        ]);
        let signature = self.key.sign_prehash(&sha256_slices(&[&attrs]));
        signed_data(&SignedDataParts {
            econtent_type: oid::TST_INFO,
            econtent: Some(info),
            certs: vec![self.cert.der.clone()],
            crls: Vec::new(),
            sid: &self.cert.cert,
            signed_attrs: attrs,
            signature,
            unsigned_attrs: Vec::new(),
            digest_alg: oid::SHA256,
            signature_alg: oid::ECDSA_WITH_SHA256,
        })
    }

    pub fn stamp(&self, imprint: Digest32, gen_time: u64) -> Vec<u8> {
        self.token(&StampSpec {
            imprint,
            gen_time,
            nonce: None,
            policy: TSA_POLICY,
            extensions: Vec::new(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct PkiOptions {
    pub leaf: CertSpec,
    pub tsa_not_after: u64,
}

impl Default for PkiOptions {
    fn default() -> Self {
        Self {
            leaf: CertSpec::signer(LEAF_CN),
            tsa_not_after: NOW + 3 * 365 * DAY,
        }
    }
}

/// An isolated regional PKI plus its signed trust snapshot.
pub struct Pki {
    pub root_key: Key,
    pub root: Issued,
    pub inter_key: Key,
    pub inter: Issued,
    pub leaf_key: Key,
    pub leaf: Issued,
    pub responder_key: Key,
    pub responder: Issued,
    pub tsa_root_key: Key,
    pub tsa_root: Issued,
    pub tsa: Tsa,
    pub trust_key: Key,
    pub trust_list: TrustList,
    pub trust: TrustSnapshot,
}

impl Pki {
    pub fn new() -> Self {
        Self::with(PkiOptions::default())
    }

    pub fn with(options: PkiOptions) -> Self {
        let root_key = Key::generate();
        let root = issue(
            &CertSpec::ca("Synthetic Regional Root", None),
            &root_key,
            None,
        );
        let inter_key = Key::generate();
        let inter = issue(
            &CertSpec::ca("Synthetic Issuing CA", Some(0)),
            &inter_key,
            Some((&root, &root_key)),
        );
        let leaf_key = Key::generate();
        let leaf = issue(&options.leaf, &leaf_key, Some((&inter, &inter_key)));
        let responder_key = Key::generate();
        let responder = issue(
            &CertSpec::responder("Synthetic OCSP Responder"),
            &responder_key,
            Some((&inter, &inter_key)),
        );
        let tsa_root_key = Key::generate();
        let tsa_root = issue(
            &CertSpec::ca("Synthetic TSA Root", Some(0)),
            &tsa_root_key,
            None,
        );
        let tsa = Self::new_tsa(&tsa_root, &tsa_root_key, options.tsa_not_after);
        let trust_key = Key::generate();
        let trust_list = TrustList {
            version: 7,
            policy_version: 3,
            issued_at: UnixTime(EPOCH),
            expires_at: UnixTime(NOW + 30 * DAY),
            anchors: vec![
                (root.der.clone(), AnchorPurposes::SIGNING),
                (tsa_root.der.clone(), AnchorPurposes::TIMESTAMPING),
            ],
        };
        let signature = trust_key.sign(&trust_list.signed_bytes());
        let trust = TrustSnapshot::open(&trust_list, &signature, &trust_key.spki()).unwrap();
        Self {
            root_key,
            root,
            inter_key,
            inter,
            leaf_key,
            leaf,
            responder_key,
            responder,
            tsa_root_key,
            tsa_root,
            tsa,
            trust_key,
            trust_list,
            trust,
        }
    }

    pub fn new_tsa(tsa_root: &Issued, tsa_root_key: &Key, not_after: u64) -> Tsa {
        let key = Key::generate();
        let mut spec = CertSpec::tsa("Synthetic Regional TSA");
        spec.not_after = not_after;
        let cert = issue(&spec, &key, Some((tsa_root, tsa_root_key)));
        Tsa { key, cert }
    }

    /// Another TSA under the same trusted TSA root.
    pub fn extra_tsa(&self, not_after: u64) -> Tsa {
        Self::new_tsa(&self.tsa_root, &self.tsa_root_key, not_after)
    }

    pub fn codec(&self) -> CmsCodec {
        CmsCodec::new(vec![self.inter.cert.clone()])
    }

    /// Detached PAdES CMS over `digest` through the codec: attributes, remote prehash
    /// signature, optional verified signature timestamp at `stamp_at`, assembly.
    pub fn pades(&self, digest: Digest32, stamp: Option<(&Tsa, u64)>) -> Vec<u8> {
        self.pades_with(&self.codec(), &self.leaf, &self.leaf_key, digest, stamp)
    }

    pub fn pades_with(
        &self,
        codec: &CmsCodec,
        leaf: &Issued,
        key: &Key,
        digest: Digest32,
        stamp: Option<(&Tsa, u64)>,
    ) -> Vec<u8> {
        let request = codec.attributes(digest, &leaf.cert).unwrap();
        let signature = key.sign_prehash(request.prehash());
        let token = stamp.map(|(authority, at)| {
            let mut binding = TimestampBinding::for_signature(&signature);
            binding.nonce = Some(serial(8));
            binding.policies = vec![TSA_POLICY];
            let token = authority.token(&StampSpec {
                imprint: binding.imprint,
                gen_time: at,
                nonce: binding.nonce.clone(),
                policy: TSA_POLICY,
                extensions: Vec::new(),
            });
            let response = timestamp_response(0, Some(token));
            tsa::verify_response(&response, &binding, &self.trust, &[], UnixTime(at)).unwrap()
        });
        codec
            .assemble(
                request,
                RemoteProof {
                    signature_der: signature,
                },
                token,
            )
            .unwrap()
            .into_bytes()
    }

    /// OCSP for the leaf from the delegated responder.
    pub fn leaf_ocsp(&self, spec: OcspSpec) -> Vec<u8> {
        ocsp(
            &self.leaf,
            &self.inter,
            (&self.responder_key, Some(&self.responder)),
            spec,
        )
    }

    /// Root CRL covering the intermediate.
    pub fn root_crl(&self, this_update: u64) -> Vec<u8> {
        crl(
            &self.root,
            &self.root_key,
            this_update,
            Some(this_update + 30 * DAY),
            &[],
        )
    }

    /// Offline long-term validation material for the signer chain.
    pub fn lt_evidence(&self, leaf_status: OcspSpec) -> DssEvidence {
        DssEvidence {
            certs: vec![self.inter.der.clone(), self.responder.der.clone()],
            ocsps: vec![self.leaf_ocsp(leaf_status)],
            crls: vec![self.root_crl(SIGNED_AT + HOUR)],
            vri: Default::default(),
        }
    }
}

impl Default for Pki {
    fn default() -> Self {
        Self::new()
    }
}

/// One signed revision: the PDF bytes around its `/Contents` gap and its CMS.
pub struct Revision {
    pub before: Vec<u8>,
    pub after: Vec<u8>,
    pub cms: Vec<u8>,
    pub index: usize,
    pub kind: SignatureKind,
}

impl Revision {
    pub fn digest(before: &[u8], after: &[u8]) -> Digest32 {
        sha256_slices(&[before, after])
    }

    pub fn slices<'a>(
        &'a self,
        signed_dss: Option<&'a DssEvidence>,
        dss: Option<&'a DssEvidence>,
    ) -> SignedSlices<'a> {
        let gap = 2 * (self.cms.len() + 16) + 2;
        SignedSlices {
            before: &self.before,
            after: &self.after,
            range_digest: Self::digest(&self.before, &self.after).0,
            cms_der: &self.cms,
            byte_range: [
                0,
                self.before.len(),
                self.before.len() + gap,
                self.after.len(),
            ],
            revision_index: self.index,
            kind: self.kind,
            signed_dss,
            vri: None,
            dss,
        }
    }
}

/// Synthetic revision bytes. Content is arbitrary: only the slices matter here.
pub fn pdf_bytes(label: &str) -> (Vec<u8>, Vec<u8>) {
    let before = format!("%PDF-1.7\n% {label}\n1 0 obj << /Type /Sig /Contents <").into_bytes();
    let after = format!("> /M (D:20260601000000Z) >> endobj\n% {label} end\n%%EOF\n").into_bytes();
    (before, after)
}

/// A signed approval revision.
pub fn signed_revision(pki: &Pki, index: usize, stamp: Option<(&Tsa, u64)>) -> Revision {
    let (before, after) = pdf_bytes(&format!("revision {index}"));
    let cms = pki.pades(Revision::digest(&before, &after), stamp);
    Revision {
        before,
        after,
        cms,
        index,
        kind: SignatureKind::Approval,
    }
}

/// A `/DocTimeStamp` revision by `authority` at `gen_time`.
pub fn doc_timestamp(authority: &Tsa, index: usize, gen_time: u64) -> Revision {
    let (before, after) = pdf_bytes(&format!("doc timestamp {index}"));
    let cms = authority.stamp(Revision::digest(&before, &after), gen_time);
    Revision {
        before,
        after,
        cms,
        index,
        kind: SignatureKind::DocTimeStamp,
    }
}

/// Parse a CMS with the strict reader, for golden vectors.
pub fn parse(cms: &[u8]) -> pades_cms::SignedDataView {
    pades_cms::parse_signed_data(cms).unwrap()
}

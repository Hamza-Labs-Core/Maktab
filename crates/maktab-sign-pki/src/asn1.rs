//! Strict, bounded DER reading and canonical DER writing.
//!
//! The reader accepts only definite, minimally encoded lengths, low tag numbers and
//! primitive encodings of universal string types, so every accepted byte string has
//! exactly one meaning. The writer emits canonical DER, including sorted `SET OF`.

use crate::MAX_DER_DEPTH;
use const_oid::ObjectIdentifier;
use core::fmt;

/// Universal and context-specific tags used by CMS, X.509, OCSP, CRL and RFC 3161.
pub mod tag {
    pub const BOOLEAN: u8 = 0x01;
    pub const INTEGER: u8 = 0x02;
    pub const BIT_STRING: u8 = 0x03;
    pub const OCTET_STRING: u8 = 0x04;
    pub const NULL: u8 = 0x05;
    pub const OID: u8 = 0x06;
    pub const ENUMERATED: u8 = 0x0a;
    pub const UTF8_STRING: u8 = 0x0c;
    pub const PRINTABLE_STRING: u8 = 0x13;
    pub const UTC_TIME: u8 = 0x17;
    pub const GENERALIZED_TIME: u8 = 0x18;
    pub const SEQUENCE: u8 = 0x30;
    pub const SET: u8 = 0x31;

    /// Context-specific constructed tag `[n]`.
    pub const fn explicit(n: u8) -> u8 {
        0xa0 | n
    }

    /// Context-specific primitive tag `[n]`.
    pub const fn implicit_primitive(n: u8) -> u8 {
        0x80 | n
    }
}

/// Object identifiers used by the PAdES, CMS, X.509, OCSP, CRL and TSP profiles.
pub mod oid {
    use const_oid::ObjectIdentifier as Oid;

    pub const DATA: Oid = Oid::new_unwrap("1.2.840.113549.1.7.1");
    pub const SIGNED_DATA: Oid = Oid::new_unwrap("1.2.840.113549.1.7.2");
    pub const TST_INFO: Oid = Oid::new_unwrap("1.2.840.113549.1.9.16.1.4");
    pub const CONTENT_TYPE: Oid = Oid::new_unwrap("1.2.840.113549.1.9.3");
    pub const MESSAGE_DIGEST: Oid = Oid::new_unwrap("1.2.840.113549.1.9.4");
    pub const SIGNING_TIME: Oid = Oid::new_unwrap("1.2.840.113549.1.9.5");
    pub const SIGNING_CERTIFICATE: Oid = Oid::new_unwrap("1.2.840.113549.1.9.16.2.12");
    pub const SIGNING_CERTIFICATE_V2: Oid = Oid::new_unwrap("1.2.840.113549.1.9.16.2.47");
    pub const SIGNATURE_TIME_STAMP_TOKEN: Oid = Oid::new_unwrap("1.2.840.113549.1.9.16.2.14");
    pub const SHA256: Oid = Oid::new_unwrap("2.16.840.1.101.3.4.2.1");
    pub const SHA1: Oid = Oid::new_unwrap("1.3.14.3.2.26");
    pub const ECDSA_WITH_SHA256: Oid = Oid::new_unwrap("1.2.840.10045.4.3.2");
    pub const EC_PUBLIC_KEY: Oid = Oid::new_unwrap("1.2.840.10045.2.1");
    pub const PRIME256V1: Oid = Oid::new_unwrap("1.2.840.10045.3.1.7");
    pub const RSA_ENCRYPTION: Oid = Oid::new_unwrap("1.2.840.113549.1.1.1");
    pub const RSASSA_PSS: Oid = Oid::new_unwrap("1.2.840.113549.1.1.10");
    pub const SHA256_WITH_RSA: Oid = Oid::new_unwrap("1.2.840.113549.1.1.11");
    pub const COMMON_NAME: Oid = Oid::new_unwrap("2.5.4.3");
    pub const ORGANIZATION: Oid = Oid::new_unwrap("2.5.4.10");
    pub const COUNTRY: Oid = Oid::new_unwrap("2.5.4.6");
    pub const SUBJECT_KEY_ID: Oid = Oid::new_unwrap("2.5.29.14");
    pub const KEY_USAGE: Oid = Oid::new_unwrap("2.5.29.15");
    pub const SUBJECT_ALT_NAME: Oid = Oid::new_unwrap("2.5.29.17");
    pub const BASIC_CONSTRAINTS: Oid = Oid::new_unwrap("2.5.29.19");
    pub const CRL_NUMBER: Oid = Oid::new_unwrap("2.5.29.20");
    pub const CRL_REASON: Oid = Oid::new_unwrap("2.5.29.21");
    pub const INVALIDITY_DATE: Oid = Oid::new_unwrap("2.5.29.24");
    pub const DELTA_CRL_INDICATOR: Oid = Oid::new_unwrap("2.5.29.27");
    pub const ISSUING_DISTRIBUTION_POINT: Oid = Oid::new_unwrap("2.5.29.28");
    pub const CERTIFICATE_ISSUER: Oid = Oid::new_unwrap("2.5.29.29");
    pub const CRL_DISTRIBUTION_POINTS: Oid = Oid::new_unwrap("2.5.29.31");
    pub const CERTIFICATE_POLICIES: Oid = Oid::new_unwrap("2.5.29.32");
    pub const AUTHORITY_KEY_ID: Oid = Oid::new_unwrap("2.5.29.35");
    pub const EXT_KEY_USAGE: Oid = Oid::new_unwrap("2.5.29.37");
    pub const ANY_EXTENDED_KEY_USAGE: Oid = Oid::new_unwrap("2.5.29.37.0");
    pub const AUTHORITY_INFO_ACCESS: Oid = Oid::new_unwrap("1.3.6.1.5.5.7.1.1");
    pub const KP_SERVER_AUTH: Oid = Oid::new_unwrap("1.3.6.1.5.5.7.3.1");
    pub const KP_EMAIL_PROTECTION: Oid = Oid::new_unwrap("1.3.6.1.5.5.7.3.4");
    pub const KP_TIME_STAMPING: Oid = Oid::new_unwrap("1.3.6.1.5.5.7.3.8");
    pub const KP_DOCUMENT_SIGNING: Oid = Oid::new_unwrap("1.3.6.1.5.5.7.3.36");
    /// Adobe Authentic Documents Trust (AATL) document signing.
    pub const ADOBE_AUTHENTIC_DOCUMENTS: Oid = Oid::new_unwrap("1.2.840.113583.1.1.5");
    pub const KP_OCSP_SIGNING: Oid = Oid::new_unwrap("1.3.6.1.5.5.7.3.9");
    pub const OCSP_BASIC: Oid = Oid::new_unwrap("1.3.6.1.5.5.7.48.1.1");
    pub const OCSP_NONCE: Oid = Oid::new_unwrap("1.3.6.1.5.5.7.48.1.2");
    pub const OCSP_NOCHECK: Oid = Oid::new_unwrap("1.3.6.1.5.5.7.48.1.5");
}

/// Structural DER failure. Carries no input bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Asn1Error {
    Truncated,
    IndefiniteLength,
    NonMinimalLength,
    HighTagNumber,
    UnexpectedTag,
    TrailingData,
    TooDeep,
    TooLarge,
    NonCanonical,
    BadValue,
}

impl fmt::Display for Asn1Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Truncated => "truncated",
            Self::IndefiniteLength => "indefinite_length",
            Self::NonMinimalLength => "non_minimal_length",
            Self::HighTagNumber => "high_tag_number",
            Self::UnexpectedTag => "unexpected_tag",
            Self::TrailingData => "trailing_data",
            Self::TooDeep => "too_deep",
            Self::TooLarge => "too_large",
            Self::NonCanonical => "non_canonical",
            Self::BadValue => "bad_value",
        };
        f.write_str(text)
    }
}

impl std::error::Error for Asn1Error {}

pub type Asn1Result<T> = Result<T, Asn1Error>;

/// One encoded element: its tag, its content octets and its complete encoding.
#[derive(Clone, Copy)]
pub struct Tlv<'a> {
    pub tag: u8,
    pub value: &'a [u8],
    pub raw: &'a [u8],
}

impl fmt::Debug for Tlv<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tlv")
            .field("tag", &self.tag)
            .field("len", &self.value.len())
            .finish()
    }
}

impl<'a> Tlv<'a> {
    pub const fn is_constructed(&self) -> bool {
        self.tag & 0x20 != 0
    }

    /// Reader over the content octets of a constructed element.
    pub fn reader(&self) -> Reader<'a> {
        Reader::new(self.value)
    }

    pub fn expect(self, tag: u8) -> Asn1Result<Self> {
        if self.tag == tag {
            Ok(self)
        } else {
            Err(Asn1Error::UnexpectedTag)
        }
    }

    /// True when this is an OBJECT IDENTIFIER equal to `oid`.
    pub fn is_oid(&self, oid: &ObjectIdentifier) -> bool {
        self.tag == tag::OID && self.value == oid.as_bytes()
    }
}

/// Read one element from the front of `input`.
pub fn read_tlv(input: &[u8]) -> Asn1Result<(Tlv<'_>, &[u8])> {
    let (&tag, rest) = input.split_first().ok_or(Asn1Error::Truncated)?;
    if tag & 0x1f == 0x1f {
        return Err(Asn1Error::HighTagNumber);
    }
    let (&first, rest) = rest.split_first().ok_or(Asn1Error::Truncated)?;
    let (len, rest) = match first {
        0x00..=0x7f => (usize::from(first), rest),
        0x80 => return Err(Asn1Error::IndefiniteLength),
        _ => {
            let count = usize::from(first & 0x7f);
            if count > 4 {
                return Err(Asn1Error::TooLarge);
            }
            let (bytes, rest) = rest.split_at_checked(count).ok_or(Asn1Error::Truncated)?;
            if bytes[0] == 0 {
                return Err(Asn1Error::NonMinimalLength);
            }
            let len = bytes
                .iter()
                .fold(0usize, |acc, &b| (acc << 8) | usize::from(b));
            if len < 0x80 {
                return Err(Asn1Error::NonMinimalLength);
            }
            (len, rest)
        }
    };
    let (value, rest) = rest.split_at_checked(len).ok_or(Asn1Error::Truncated)?;
    let header = input.len() - rest.len() - len;
    Ok((
        Tlv {
            tag,
            value,
            raw: &input[..header + len],
        },
        rest,
    ))
}

/// Exactly one element and nothing after it.
pub fn parse_single(input: &[u8]) -> Asn1Result<Tlv<'_>> {
    let (tlv, rest) = read_tlv(input)?;
    if rest.is_empty() {
        Ok(tlv)
    } else {
        Err(Asn1Error::TrailingData)
    }
}

/// Walk every constructed element under `input`, enforcing strict lengths, a nesting cap
/// and primitive encodings for universal string, integer and time types.
pub fn validate_der(input: &[u8]) -> Asn1Result<()> {
    fn walk(mut input: &[u8], depth: usize) -> Asn1Result<()> {
        if depth > MAX_DER_DEPTH {
            return Err(Asn1Error::TooDeep);
        }
        while !input.is_empty() {
            let (tlv, rest) = read_tlv(input)?;
            let universal = tlv.tag & 0xc0 == 0;
            if universal && tlv.is_constructed() && !matches!(tlv.tag, tag::SEQUENCE | tag::SET) {
                return Err(Asn1Error::NonCanonical);
            }
            if tlv.is_constructed() {
                walk(tlv.value, depth + 1)?;
            }
            input = rest;
        }
        Ok(())
    }
    parse_single(input)?;
    walk(input, 0)
}

/// Sequential reader over the content octets of a constructed element.
#[derive(Clone, Copy, Debug)]
pub struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    pub const fn new(input: &'a [u8]) -> Self {
        Self { rest: input }
    }

    pub const fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    pub fn peek_tag(&self) -> Option<u8> {
        self.rest.first().copied()
    }

    pub fn read_any(&mut self) -> Asn1Result<Tlv<'a>> {
        let (tlv, rest) = read_tlv(self.rest)?;
        self.rest = rest;
        Ok(tlv)
    }

    pub fn read(&mut self, expected: u8) -> Asn1Result<Tlv<'a>> {
        if self.peek_tag() != Some(expected) {
            return Err(Asn1Error::UnexpectedTag);
        }
        self.read_any()
    }

    pub fn read_optional(&mut self, expected: u8) -> Asn1Result<Option<Tlv<'a>>> {
        if self.peek_tag() == Some(expected) {
            self.read_any().map(Some)
        } else {
            Ok(None)
        }
    }

    pub fn finish(&self) -> Asn1Result<()> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            Err(Asn1Error::TrailingData)
        }
    }

    /// Read every remaining element, bounded by `max`.
    pub fn read_all(&mut self, max: usize) -> Asn1Result<Vec<Tlv<'a>>> {
        let mut out = Vec::new();
        while !self.is_empty() {
            if out.len() == max {
                return Err(Asn1Error::TooLarge);
            }
            out.push(self.read_any()?);
        }
        Ok(out)
    }
}

/// Validate minimal two's-complement INTEGER content and return it.
pub fn integer_bytes(tlv: Tlv<'_>) -> Asn1Result<&[u8]> {
    let value = tlv.expect(tag::INTEGER)?.value;
    match value {
        [] => Err(Asn1Error::BadValue),
        [0x00, next, ..] if next & 0x80 == 0 => Err(Asn1Error::NonCanonical),
        [0xff, next, ..] if next & 0x80 != 0 => Err(Asn1Error::NonCanonical),
        _ => Ok(value),
    }
}

/// Non-negative INTEGER that fits in a `u64`.
pub fn small_uint(tlv: Tlv<'_>) -> Asn1Result<u64> {
    let value = integer_bytes(tlv)?;
    if value[0] & 0x80 != 0 {
        return Err(Asn1Error::BadValue);
    }
    let value = match value {
        [0x00, rest @ ..] => rest,
        _ => value,
    };
    if value.len() > 8 {
        return Err(Asn1Error::TooLarge);
    }
    Ok(value.iter().fold(0u64, |acc, &b| (acc << 8) | u64::from(b)))
}

/// ENUMERATED value in `0..=255`.
pub fn enumerated(tlv: Tlv<'_>) -> Asn1Result<u8> {
    let value = tlv.expect(tag::ENUMERATED)?.value;
    match value {
        [v] if v & 0x80 == 0 => Ok(*v),
        [0x00, v] if v & 0x80 != 0 => Ok(*v),
        _ => Err(Asn1Error::BadValue),
    }
}

/// DER BOOLEAN: exactly `0x00` or `0xff`.
pub fn boolean(tlv: Tlv<'_>) -> Asn1Result<bool> {
    match tlv.expect(tag::BOOLEAN)?.value {
        [0x00] => Ok(false),
        [0xff] => Ok(true),
        _ => Err(Asn1Error::NonCanonical),
    }
}

/// DER BIT STRING. Returns the unused-bit count and the octets after it.
pub fn bit_string(tlv: Tlv<'_>) -> Asn1Result<(u8, &[u8])> {
    let value = tlv.expect(tag::BIT_STRING)?.value;
    let (&unused, bits) = value.split_first().ok_or(Asn1Error::BadValue)?;
    if unused > 7 || (bits.is_empty() && unused != 0) {
        return Err(Asn1Error::BadValue);
    }
    if let Some(last) = bits.last() {
        if last & ((1u8 << unused) - 1) != 0 {
            return Err(Asn1Error::NonCanonical);
        }
    }
    Ok((unused, bits))
}

/// BIT STRING whose content is whole octets, such as a key or a signature.
pub fn octet_aligned_bits(tlv: Tlv<'_>) -> Asn1Result<&[u8]> {
    match bit_string(tlv)? {
        (0, bits) => Ok(bits),
        _ => Err(Asn1Error::BadValue),
    }
}

/// An AlgorithmIdentifier: the OID content octets and the optional parameters.
pub fn algorithm(tlv: Tlv<'_>) -> Asn1Result<(Tlv<'_>, Option<Tlv<'_>>)> {
    let mut reader = tlv.expect(tag::SEQUENCE)?.reader();
    let oid = reader.read(tag::OID)?;
    let params = if reader.is_empty() {
        None
    } else {
        Some(reader.read_any()?)
    };
    reader.finish()?;
    Ok((oid, params))
}

/// True for an AlgorithmIdentifier naming `oid` with absent or NULL parameters.
pub fn algorithm_is(tlv: Tlv<'_>, oid: &ObjectIdentifier) -> Asn1Result<bool> {
    let (id, params) = algorithm(tlv)?;
    let params_ok = match params {
        None => true,
        Some(p) => p.tag == tag::NULL && p.value.is_empty(),
    };
    Ok(id.is_oid(oid) && params_ok)
}

/// UTCTime (`YYMMDDHHMMSSZ`) or GeneralizedTime (`YYYYMMDDHHMMSS[.f]Z`) as Unix seconds.
/// Fractional seconds are truncated; their DER spelling (no trailing zero) is enforced.
pub fn time(tlv: Tlv<'_>) -> Asn1Result<u64> {
    let text = tlv.value;
    let (year, rest) = match tlv.tag {
        tag::UTC_TIME => {
            if text.len() != 13 {
                return Err(Asn1Error::NonCanonical);
            }
            let yy = digits(&text[..2])?;
            (if yy >= 50 { 1900 + yy } else { 2000 + yy }, &text[2..])
        }
        tag::GENERALIZED_TIME => {
            if text.len() < 15 {
                return Err(Asn1Error::NonCanonical);
            }
            (digits(&text[..4])?, &text[4..])
        }
        _ => return Err(Asn1Error::UnexpectedTag),
    };
    let (fixed, tail) = rest.split_at(10);
    let month = digits(&fixed[0..2])?;
    let day = digits(&fixed[2..4])?;
    let hour = digits(&fixed[4..6])?;
    let minute = digits(&fixed[6..8])?;
    let second = digits(&fixed[8..10])?;
    match tail {
        [b'Z'] => {}
        [b'.', fraction @ .., b'Z'] if tlv.tag == tag::GENERALIZED_TIME => {
            if fraction.is_empty()
                || !fraction.iter().all(u8::is_ascii_digit)
                || fraction.last() == Some(&b'0')
            {
                return Err(Asn1Error::NonCanonical);
            }
        }
        _ => return Err(Asn1Error::NonCanonical),
    }
    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
        || year < 1970
    {
        return Err(Asn1Error::BadValue);
    }
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + u64::from(hour * 3600 + minute * 60 + second);
    Ok(secs)
}

fn digits(text: &[u8]) -> Asn1Result<u32> {
    if text.is_empty() || !text.iter().all(u8::is_ascii_digit) {
        return Err(Asn1Error::BadValue);
    }
    Ok(text
        .iter()
        .fold(0u32, |acc, &b| acc * 10 + u32::from(b - b'0')))
}

const fn is_leap(year: u32) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

const fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian date in 1970..=9999.
fn days_from_civil(year: u32, month: u32, day: u32) -> u64 {
    let y = u64::from(if month <= 2 { year - 1 } else { year });
    let era = y / 400;
    let yoe = y - era * 400;
    let mp = u64::from(if month > 2 { month - 3 } else { month + 9 });
    let doy = (153 * mp + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Calendar date and time of day for Unix seconds.
fn civil_from_unix(secs: u64) -> (u64, u64, u64, u64, u64, u64) {
    let days = secs / 86_400;
    let rem = secs - days * 86_400;
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    (year, month, day, rem / 3600, (rem / 60) % 60, rem % 60)
}

// ---------------------------------------------------------------------------------------
// Writer
// ---------------------------------------------------------------------------------------

/// Encode one element with a minimal definite length.
pub fn encode(tag: u8, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len() + 6);
    out.push(tag);
    let len = value.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let skip = bytes.iter().take_while(|&&b| b == 0).count();
        out.push(0x80 | (bytes.len() - skip) as u8);
        out.extend_from_slice(&bytes[skip..]);
    }
    out.extend_from_slice(value);
    out
}

/// Encode a constructed element from already encoded children, in order.
pub fn constructed(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    encode(tag, &parts.concat())
}

pub fn sequence(parts: &[&[u8]]) -> Vec<u8> {
    constructed(tag::SEQUENCE, parts)
}

/// DER `SET OF`: children sorted by their encodings (X.690 section 11.6).
pub fn set_of(mut items: Vec<Vec<u8>>) -> Vec<u8> {
    items.sort();
    let parts: Vec<&[u8]> = items.iter().map(Vec::as_slice).collect();
    constructed(tag::SET, &parts)
}

/// True when the encodings are strictly ascending, as DER requires of a `SET OF`.
pub fn is_der_sorted(items: &[&[u8]]) -> bool {
    items.windows(2).all(|pair| pair[0] < pair[1])
}

pub fn oid(oid: &ObjectIdentifier) -> Vec<u8> {
    encode(tag::OID, oid.as_bytes())
}

pub fn null() -> Vec<u8> {
    encode(tag::NULL, &[])
}

pub fn boolean_true() -> Vec<u8> {
    encode(tag::BOOLEAN, &[0xff])
}

pub fn octet_string(value: &[u8]) -> Vec<u8> {
    encode(tag::OCTET_STRING, value)
}

/// BIT STRING with no unused bits.
pub fn bit_string_octets(value: &[u8]) -> Vec<u8> {
    let mut content = Vec::with_capacity(value.len() + 1);
    content.push(0);
    content.extend_from_slice(value);
    encode(tag::BIT_STRING, &content)
}

/// Non-negative INTEGER from big-endian magnitude bytes.
pub fn unsigned_integer(magnitude: &[u8]) -> Vec<u8> {
    let trimmed = match magnitude.iter().position(|&b| b != 0) {
        Some(first) => &magnitude[first..],
        None => &[0u8][..],
    };
    let mut content = Vec::with_capacity(trimmed.len() + 1);
    if trimmed[0] & 0x80 != 0 {
        content.push(0);
    }
    content.extend_from_slice(trimmed);
    encode(tag::INTEGER, &content)
}

pub fn small_integer(value: u64) -> Vec<u8> {
    unsigned_integer(&value.to_be_bytes())
}

pub fn enumerated_value(value: u8) -> Vec<u8> {
    if value & 0x80 == 0 {
        encode(tag::ENUMERATED, &[value])
    } else {
        encode(tag::ENUMERATED, &[0, value])
    }
}

pub fn utf8_string(text: &str) -> Vec<u8> {
    encode(tag::UTF8_STRING, text.as_bytes())
}

/// AlgorithmIdentifier with absent parameters.
pub fn algorithm_identifier(id: &ObjectIdentifier) -> Vec<u8> {
    sequence(&[&oid(id)])
}

/// GeneralizedTime `YYYYMMDDHHMMSSZ`.
pub fn generalized_time(secs: u64) -> Vec<u8> {
    let (y, mo, d, h, mi, s) = civil_from_unix(secs);
    encode(
        tag::GENERALIZED_TIME,
        format!("{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}Z").as_bytes(),
    )
}

/// RFC 5280 Time: UTCTime through 2049, GeneralizedTime from 2050.
pub fn x509_time(secs: u64) -> Vec<u8> {
    let (y, mo, d, h, mi, s) = civil_from_unix(secs);
    if y < 2050 {
        let yy = y % 100;
        encode(
            tag::UTC_TIME,
            format!("{yy:02}{mo:02}{d:02}{h:02}{mi:02}{s:02}Z").as_bytes(),
        )
    } else {
        generalized_time(secs)
    }
}

/// Replace the identifier octet of an encoded element, keeping its length and content.
pub fn retag(encoded: &[u8], tag: u8) -> Vec<u8> {
    let mut out = encoded.to_vec();
    if let Some(first) = out.first_mut() {
        *first = tag;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_der_lengths_and_trailing_bytes() {
        assert!(parse_single(&[0x30, 0x00]).is_ok());
        assert_eq!(
            parse_single(&[0x30, 0x81, 0x01, 0x00]).unwrap_err(),
            Asn1Error::NonMinimalLength
        );
        assert_eq!(
            parse_single(&[0x30, 0x80, 0x00, 0x00]).unwrap_err(),
            Asn1Error::IndefiniteLength
        );
        assert_eq!(
            parse_single(&[0x30, 0x00, 0x00]).unwrap_err(),
            Asn1Error::TrailingData
        );
        assert_eq!(
            parse_single(&[0x30, 0x02, 0x05]).unwrap_err(),
            Asn1Error::Truncated
        );
        assert_eq!(
            validate_der(&[0x30, 0x04, 0x24, 0x02, 0x04, 0x00]).unwrap_err(),
            Asn1Error::NonCanonical
        );
        let mut deep = vec![0x05, 0x00];
        for _ in 0..=MAX_DER_DEPTH + 1 {
            deep = encode(tag::SEQUENCE, &deep);
        }
        assert_eq!(validate_der(&deep).unwrap_err(), Asn1Error::TooDeep);
    }

    #[test]
    fn integers_booleans_and_bit_strings_are_canonical() {
        let tlv = |bytes: &'static [u8]| parse_single(bytes).unwrap();
        assert_eq!(small_uint(tlv(&[0x02, 0x01, 0x05])).unwrap(), 5);
        assert_eq!(small_uint(tlv(&[0x02, 0x02, 0x00, 0x80])).unwrap(), 128);
        assert!(small_uint(tlv(&[0x02, 0x02, 0x00, 0x05])).is_err());
        assert!(integer_bytes(tlv(&[0x02, 0x02, 0xff, 0x80])).is_err());
        assert!(boolean(tlv(&[0x01, 0x01, 0x01])).is_err());
        assert!(boolean(tlv(&[0x01, 0x01, 0xff])).unwrap());
        assert!(bit_string(tlv(&[0x03, 0x02, 0x01, 0x01])).is_err());
        assert_eq!(
            bit_string(tlv(&[0x03, 0x02, 0x01, 0x86])).unwrap(),
            (1, &[0x86u8][..])
        );
        assert_eq!(
            unsigned_integer(&[0x00, 0x80]),
            vec![0x02, 0x02, 0x00, 0x80]
        );
        assert_eq!(small_integer(0), vec![0x02, 0x01, 0x00]);
        let long = encode(tag::OCTET_STRING, &[7u8; 300]);
        assert_eq!(&long[..4], &[0x04, 0x82, 0x01, 0x2c]);
        assert_eq!(parse_single(&long).unwrap().value.len(), 300);
    }

    #[test]
    fn times_round_trip_and_reject_non_der_spellings() {
        for secs in [
            0u64,
            951_782_400,
            1_797_552_000,
            2_524_608_000,
            4_102_444_799,
        ] {
            let encoded = x509_time(secs);
            assert_eq!(time(parse_single(&encoded).unwrap()).unwrap(), secs);
            let general = generalized_time(secs);
            assert_eq!(time(parse_single(&general).unwrap()).unwrap(), secs);
        }
        assert_eq!(&x509_time(1_797_552_000)[2..], b"261218000000Z");
        let parse = |tag: u8, text: &[u8]| time(parse_single(&encode(tag, text)).unwrap());
        assert_eq!(
            parse(tag::GENERALIZED_TIME, b"20261218000000.5Z").unwrap(),
            1_797_552_000
        );
        assert!(parse(tag::GENERALIZED_TIME, b"20261218000000.50Z").is_err());
        assert!(parse(tag::GENERALIZED_TIME, b"20261218000000+0300").is_err());
        assert!(parse(tag::UTC_TIME, b"2612180000Z").is_err());
        assert!(parse(tag::GENERALIZED_TIME, b"20260230000000Z").is_err());
        assert!(parse(tag::GENERALIZED_TIME, b"20240229000000Z").is_ok());
    }

    #[test]
    fn set_of_is_sorted() {
        let set = set_of(vec![vec![0x04, 0x01, 0x02], vec![0x04, 0x01, 0x01]]);
        assert_eq!(set, vec![0x31, 0x06, 0x04, 0x01, 0x01, 0x04, 0x01, 0x02]);
        assert!(is_der_sorted(&[&[1u8][..], &[2u8][..]]));
        assert!(!is_der_sorted(&[&[2u8][..], &[1u8][..]]));
        assert_eq!(retag(&[0x31, 0x00], 0xa0), vec![0xa0, 0x00]);
    }
}

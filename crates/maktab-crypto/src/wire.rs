//! Deterministic CBOR subset for authenticated contexts and the Standard envelope wire.
//!
//! Only unsigned integers, byte strings, text strings and definite-length arrays are used
//! (RFC 8949 section 4.2.1 core deterministic encoding). The decoder rejects every
//! non-shortest head, indefinite length, other major type, oversized length and trailing
//! byte, so one value has exactly one accepted encoding.

use core::fmt;

const MAJOR_UINT: u8 = 0;
const MAJOR_BYTES: u8 = 2;
const MAJOR_TEXT: u8 = 3;
const MAJOR_ARRAY: u8 = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WireError {
    Truncated,
    NonCanonical,
    UnexpectedType,
    TooLong,
    Trailing,
    Utf8,
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Truncated => "truncated",
            Self::NonCanonical => "non_canonical",
            Self::UnexpectedType => "unexpected_type",
            Self::TooLong => "too_long",
            Self::Trailing => "trailing",
            Self::Utf8 => "utf8",
        })
    }
}

impl std::error::Error for WireError {}

/// Deterministic encoder. Heads always use the shortest form.
#[derive(Clone, Debug, Default)]
pub struct Encoder {
    out: Vec<u8>,
}

impl Encoder {
    pub fn new() -> Self {
        Self::default()
    }

    fn head(&mut self, major: u8, value: u64) {
        let major = major << 5;
        if value < 24 {
            self.out.push(major | value as u8);
        } else if value <= 0xff {
            self.out.push(major | 24);
            self.out.push(value as u8);
        } else if value <= 0xffff {
            self.out.push(major | 25);
            self.out.extend_from_slice(&(value as u16).to_be_bytes());
        } else if value <= 0xffff_ffff {
            self.out.push(major | 26);
            self.out.extend_from_slice(&(value as u32).to_be_bytes());
        } else {
            self.out.push(major | 27);
            self.out.extend_from_slice(&value.to_be_bytes());
        }
    }

    /// Definite-length array head. The caller appends exactly `len` items.
    pub fn array(&mut self, len: u64) -> &mut Self {
        self.head(MAJOR_ARRAY, len);
        self
    }

    pub fn uint(&mut self, value: u64) -> &mut Self {
        self.head(MAJOR_UINT, value);
        self
    }

    pub fn bytes(&mut self, value: &[u8]) -> &mut Self {
        self.head(MAJOR_BYTES, value.len() as u64);
        self.out.extend_from_slice(value);
        self
    }

    pub fn text(&mut self, value: &str) -> &mut Self {
        self.head(MAJOR_TEXT, value.len() as u64);
        self.out.extend_from_slice(value.as_bytes());
        self
    }

    /// Append one already encoded item (for example a nested header).
    pub fn raw(&mut self, item: &[u8]) -> &mut Self {
        self.out.extend_from_slice(item);
        self
    }

    pub fn finish(self) -> Vec<u8> {
        self.out
    }
}

/// Strict decoder over a borrowed buffer.
#[derive(Clone, Debug)]
pub struct Decoder<'a> {
    input: &'a [u8],
    pos: usize,
}

impl<'a> Decoder<'a> {
    pub fn new(input: &'a [u8]) -> Self {
        Self { input, pos: 0 }
    }

    pub fn position(&self) -> usize {
        self.pos
    }

    pub fn is_empty(&self) -> bool {
        self.pos >= self.input.len()
    }

    /// Succeeds only when every byte was consumed.
    pub fn finish(&self) -> Result<(), WireError> {
        if self.is_empty() {
            Ok(())
        } else {
            Err(WireError::Trailing)
        }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], WireError> {
        let end = self.pos.checked_add(len).ok_or(WireError::TooLong)?;
        let slice = self.input.get(self.pos..end).ok_or(WireError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn head(&mut self, major: u8) -> Result<u64, WireError> {
        let first = self.take(1)?[0];
        if first >> 5 != major {
            return Err(WireError::UnexpectedType);
        }
        let (value, minimum) = match first & 0x1f {
            info @ 0..=23 => (u64::from(info), 0),
            24 => (u64::from(self.take(1)?[0]), 24),
            25 => {
                let raw: [u8; 2] = self.take(2)?.try_into().map_err(|_| WireError::Truncated)?;
                (u64::from(u16::from_be_bytes(raw)), 0x100)
            }
            26 => {
                let raw: [u8; 4] = self.take(4)?.try_into().map_err(|_| WireError::Truncated)?;
                (u64::from(u32::from_be_bytes(raw)), 0x1_0000)
            }
            27 => {
                let raw: [u8; 8] = self.take(8)?.try_into().map_err(|_| WireError::Truncated)?;
                (u64::from_be_bytes(raw), 0x1_0000_0000)
            }
            // 28..=30 are reserved and 31 is the indefinite-length marker.
            _ => return Err(WireError::NonCanonical),
        };
        if value < minimum {
            return Err(WireError::NonCanonical);
        }
        Ok(value)
    }

    pub fn uint(&mut self) -> Result<u64, WireError> {
        self.head(MAJOR_UINT)
    }

    /// Array length. The caller must read exactly that many items.
    pub fn array(&mut self) -> Result<u64, WireError> {
        self.head(MAJOR_ARRAY)
    }

    pub fn expect_array(&mut self, len: u64) -> Result<(), WireError> {
        if self.array()? == len {
            Ok(())
        } else {
            Err(WireError::UnexpectedType)
        }
    }

    fn string(&mut self, major: u8, max: usize) -> Result<&'a [u8], WireError> {
        let len = usize::try_from(self.head(major)?).map_err(|_| WireError::TooLong)?;
        if len > max {
            return Err(WireError::TooLong);
        }
        self.take(len)
    }

    /// Byte string of at most `max` bytes. The bound is checked before any slicing.
    pub fn bytes(&mut self, max: usize) -> Result<&'a [u8], WireError> {
        self.string(MAJOR_BYTES, max)
    }

    pub fn text(&mut self, max: usize) -> Result<&'a str, WireError> {
        core::str::from_utf8(self.string(MAJOR_TEXT, max)?).map_err(|_| WireError::Utf8)
    }

    /// Consume `item.len()` bytes and report whether they are exactly the already encoded
    /// `item`. The caller supplies the expected encoding, so nothing untrusted is parsed.
    pub fn expect_raw(&mut self, item: &[u8]) -> Result<bool, WireError> {
        Ok(self.take(item.len())? == item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn uint(value: u64) -> String {
        let mut encoder = Encoder::new();
        encoder.uint(value);
        hex(&encoder.finish())
    }

    /// RFC 8949 Appendix A examples.
    #[test]
    fn encoder_matches_rfc8949_appendix_a() {
        for (value, expected) in [
            (0, "00"),
            (1, "01"),
            (10, "0a"),
            (23, "17"),
            (24, "1818"),
            (25, "1819"),
            (100, "1864"),
            (1000, "1903e8"),
            (1_000_000, "1a000f4240"),
            (1_000_000_000_000, "1b000000e8d4a51000"),
            (u64::MAX, "1bffffffffffffffff"),
        ] {
            assert_eq!(uint(value), expected);
        }
        let mut encoder = Encoder::new();
        encoder.bytes(&[1, 2, 3, 4]);
        assert_eq!(hex(&encoder.finish()), "4401020304");
        let mut encoder = Encoder::new();
        encoder.text("IETF");
        assert_eq!(hex(&encoder.finish()), "6449455446");
        let mut encoder = Encoder::new();
        encoder.array(3).uint(1).uint(2).uint(3);
        assert_eq!(hex(&encoder.finish()), "83010203");
        let mut encoder = Encoder::new();
        encoder.array(0);
        assert_eq!(hex(&encoder.finish()), "80");
        let mut encoder = Encoder::new();
        encoder.bytes(&[]);
        encoder.text("");
        assert_eq!(hex(&encoder.finish()), "4060");
    }

    #[test]
    fn decoder_round_trips_and_checks_bounds() {
        let mut encoder = Encoder::new();
        encoder
            .array(4)
            .text("MKS1")
            .uint(70_000)
            .bytes(&[9; 40])
            .uint(u64::MAX);
        let encoded = encoder.finish();
        let mut decoder = Decoder::new(&encoded);
        decoder.expect_array(4).unwrap();
        assert_eq!(decoder.text(8).unwrap(), "MKS1");
        assert_eq!(decoder.uint().unwrap(), 70_000);
        assert_eq!(decoder.bytes(40).unwrap(), [9; 40]);
        assert_eq!(decoder.uint().unwrap(), u64::MAX);
        decoder.finish().unwrap();

        let mut bounded = Decoder::new(&encoded);
        bounded.expect_array(4).unwrap();
        assert_eq!(bounded.text(3), Err(WireError::TooLong));
        let mut wrong = Decoder::new(&encoded);
        assert_eq!(wrong.expect_array(3), Err(WireError::UnexpectedType));
        let mut wrong = Decoder::new(&encoded);
        assert_eq!(wrong.uint(), Err(WireError::UnexpectedType));
        for cut in 0..encoded.len() {
            let mut decoder = Decoder::new(&encoded[..cut]);
            let result = decoder
                .expect_array(4)
                .and_then(|()| decoder.text(8).map(|_| ()))
                .and_then(|()| decoder.uint().map(|_| ()))
                .and_then(|()| decoder.bytes(40).map(|_| ()))
                .and_then(|()| decoder.uint().map(|_| ()));
            assert_eq!(result, Err(WireError::Truncated), "cut {cut}");
        }
        let mut trailing = encoded.clone();
        trailing.push(0);
        let mut decoder = Decoder::new(&trailing);
        decoder.expect_array(4).unwrap();
        decoder.text(8).unwrap();
        decoder.uint().unwrap();
        decoder.bytes(40).unwrap();
        decoder.uint().unwrap();
        assert_eq!(decoder.finish(), Err(WireError::Trailing));
    }

    #[test]
    fn decoder_rejects_every_non_canonical_form() {
        for encoded in [
            &[0x18, 0x17][..],                           // 23 in two bytes
            &[0x19, 0x00, 0xff],                         // 255 in three bytes
            &[0x1a, 0x00, 0x00, 0xff, 0xff],             // 65535 in five bytes
            &[0x1b, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff], // u32::MAX in nine bytes
            &[0x1c],                                     // reserved
            &[0x1f],                                     // indefinite marker
        ] {
            assert_eq!(
                Decoder::new(encoded).uint(),
                Err(WireError::NonCanonical),
                "{encoded:?}"
            );
        }
        // Indefinite-length byte string, text string and array.
        assert_eq!(Decoder::new(&[0x5f]).bytes(8), Err(WireError::NonCanonical));
        assert_eq!(Decoder::new(&[0x7f]).text(8), Err(WireError::NonCanonical));
        assert_eq!(Decoder::new(&[0x9f]).array(), Err(WireError::NonCanonical));
        assert_eq!(
            Decoder::new(&[0x58, 0x01, 0x00]).bytes(8),
            Err(WireError::NonCanonical)
        );
        // Negative integers, maps, tags and floats are not part of the profile.
        for first in [0x20u8, 0xa0, 0xc0, 0xf9, 0xf5] {
            assert_eq!(
                Decoder::new(&[first]).uint(),
                Err(WireError::UnexpectedType)
            );
        }
        assert_eq!(
            Decoder::new(&[0x62, 0xff, 0xfe]).text(8),
            Err(WireError::Utf8)
        );
        // A declared length far beyond the buffer never allocates or slices.
        let huge = [0x5b, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
        assert_eq!(
            Decoder::new(&huge).bytes(usize::MAX),
            Err(WireError::Truncated)
        );
        assert_eq!(Decoder::new(&huge).bytes(16), Err(WireError::TooLong));
    }
}

//! Share-link and invite secrets (S06-02).
//!
//! * [`ShareToken`]: 32 CSPRNG bytes rendered as canonical unpadded base64url. Only its
//!   keyed digest is ever stored.
//! * [`ShareKeys`]: purpose-separated regional HMAC-SHA-256 handles for link, invite,
//!   session, mailbox, one-time-code and browser bindings, plus AES-256-GCM boxes for the
//!   invited mailbox and outbox references. Digests compare in constant time ([`Mac32`]).
//! * Salted Argon2id passcodes in PHC string form ([`hash_passcode`], [`verify_passcode`]).
//! * Uniform eight-digit one-time codes ([`generate_otp`]).

use crate::{
    constant_time_eq, CryptoError, KeyPurpose, Mac32, RegionalKeyring, SealedBox, SecretBytes,
    SecretString, SecureRandom,
};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine as _;
use core::fmt;
use maktab_protocol::sharing::{
    is_canonical_share_token, OTP_DIGITS, SHARE_TOKEN_BYTES, SHARE_TOKEN_CHARS,
};
use maktab_protocol::HomeRegion;
use uuid::Uuid;

const PASSCODE_SALT_BYTES: usize = 16;
const PASSCODE_HASH_BYTES: usize = 32;
/// Upper bounds accepted when verifying a stored PHC string.
const MAX_MEMORY_KIB: u32 = 262_144;
const MAX_ITERATIONS: u32 = 10;
const MAX_LANES: u32 = 4;

/// A share-link, invite or gateway-session secret: 32 bytes from a CSPRNG.
#[derive(Clone, Eq, PartialEq)]
pub struct ShareToken(SecretBytes);

impl ShareToken {
    /// Fresh secret from the injected CSPRNG.
    pub fn generate(rng: &dyn SecureRandom) -> Result<Self, CryptoError> {
        SecretBytes::random(rng, SHARE_TOKEN_BYTES).map(Self)
    }

    /// Parse the canonical unpadded base64url form. Anything else is rejected.
    pub fn parse(text: &str) -> Option<Self> {
        if !is_canonical_share_token(text) {
            return None;
        }
        let bytes = crate::base64url_decode(text).ok()?;
        (bytes.len() == SHARE_TOKEN_BYTES).then(|| Self(SecretBytes::new(bytes)))
    }

    pub fn expose(&self) -> &[u8] {
        self.0.expose()
    }

    /// Canonical unpadded base64url rendering (43 characters).
    pub fn to_base64url(&self) -> SecretString {
        let text = self.0.to_base64url();
        debug_assert_eq!(text.len(), SHARE_TOKEN_CHARS);
        text
    }
}

impl fmt::Debug for ShareToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ShareToken([REDACTED])")
    }
}

/// Purpose-separated regional keys for sharing. Keys never cross regions.
#[derive(Clone)]
pub struct ShareKeys {
    keys: RegionalKeyring,
}

impl ShareKeys {
    pub fn new(keys: RegionalKeyring) -> Self {
        Self { keys }
    }

    pub fn from_regional_root(region: HomeRegion, root: &SecretBytes) -> Result<Self, CryptoError> {
        RegionalKeyring::from_root(region, root).map(Self::new)
    }

    pub fn region(&self) -> HomeRegion {
        self.keys.region()
    }

    /// Stored digest of a share-link secret.
    pub fn link_token_mac(&self, token: &ShareToken) -> Mac32 {
        self.keys.mac(KeyPurpose::ShareLinkToken, &[token.expose()])
    }

    /// Stored digest of a one-time invite secret.
    pub fn invite_token_mac(&self, token: &ShareToken) -> Mac32 {
        self.keys
            .mac(KeyPurpose::ShareInviteToken, &[token.expose()])
    }

    /// Stored digest of a gateway session cookie.
    pub fn session_mac(&self, cookie: &ShareToken) -> Mac32 {
        self.keys.mac(KeyPurpose::ShareSession, &[cookie.expose()])
    }

    /// Keyed lookup digest of a canonical mailbox address within one tenant.
    pub fn mailbox_mac(&self, tenant_id: Uuid, canonical_mailbox: &str) -> Mac32 {
        self.keys.mac(
            KeyPurpose::ShareMailbox,
            &[tenant_id.as_bytes(), canonical_mailbox.as_bytes()],
        )
    }

    /// Digest binding a browser nonce to one link.
    pub fn browser_mac(&self, link_id: Uuid, browser_nonce: &[u8]) -> Mac32 {
        self.keys.mac(
            KeyPurpose::ShareBrowser,
            &[link_id.as_bytes(), browser_nonce],
        )
    }

    /// Digest binding a one-time code to its challenge, link, generation, browser nonce
    /// and mailbox.
    pub fn otp_mac(&self, binding: &OtpBinding<'_>, code: &str) -> Mac32 {
        self.keys.mac(
            KeyPurpose::ShareOtp,
            &[
                binding.challenge_id.as_bytes(),
                binding.link_id.as_bytes(),
                &binding.generation.to_be_bytes(),
                binding.browser_mac.as_bytes(),
                binding.mailbox_mac.as_bytes(),
                code.as_bytes(),
            ],
        )
    }

    /// Pseudonymous watermark bytes for one gateway session. Not reversible to the cookie.
    pub fn watermark(&self, session_mac: &Mac32, link_id: Uuid) -> [u8; 32] {
        *self
            .keys
            .mac(
                KeyPurpose::ShareWatermark,
                &[session_mac.as_bytes(), link_id.as_bytes()],
            )
            .as_bytes()
    }

    /// Keyed digest binding an idempotency key to the request it first carried. `parts`
    /// are length-prefixed, so no two different requests share a digest.
    pub fn request_mac(&self, parts: &[&[u8]]) -> Mac32 {
        self.keys.mac(KeyPurpose::ShareRequest, parts)
    }

    /// Keyed pseudonym of where a gateway attempt comes from, within one link. `parts`
    /// are a signed-in account, or a network prefix and a browser digest. It is the key of
    /// the per-source back-off and reveals neither.
    pub fn source_mac(&self, link_id: Uuid, parts: &[&[u8]]) -> Mac32 {
        let mut all: Vec<&[u8]> = Vec::with_capacity(parts.len() + 1);
        all.push(link_id.as_bytes());
        all.extend_from_slice(parts);
        self.keys.mac(KeyPurpose::ShareSource, &all)
    }

    /// Encrypt a link secret so a holder of link management can copy the URL again.
    /// `context` binds the box to its tenant, workspace, link and generation.
    pub fn seal_link_secret(
        &self,
        rng: &dyn SecureRandom,
        context: &[&[u8]],
        token: &ShareToken,
    ) -> Result<SealedBox, CryptoError> {
        self.keys
            .key(KeyPurpose::ShareLinkSecret)
            .seal(rng, context, token.expose())
    }

    pub fn open_link_secret(
        &self,
        context: &[&[u8]],
        sealed: &SealedBox,
    ) -> Result<ShareToken, CryptoError> {
        let bytes = self
            .keys
            .key(KeyPurpose::ShareLinkSecret)
            .open(context, sealed)?;
        if bytes.expose().len() != SHARE_TOKEN_BYTES {
            return Err(CryptoError::Open);
        }
        Ok(ShareToken(bytes))
    }

    /// Encrypt the invited mailbox so only the regional mail worker can read it back.
    pub fn seal_mailbox(
        &self,
        rng: &dyn SecureRandom,
        context: &[&[u8]],
        canonical_mailbox: &str,
    ) -> Result<SealedBox, CryptoError> {
        self.keys
            .key(KeyPurpose::ShareMailboxBox)
            .seal(rng, context, canonical_mailbox.as_bytes())
    }

    pub fn open_mailbox(
        &self,
        context: &[&[u8]],
        sealed: &SealedBox,
    ) -> Result<SecretString, CryptoError> {
        let bytes = self
            .keys
            .key(KeyPurpose::ShareMailboxBox)
            .open(context, sealed)?;
        core::str::from_utf8(bytes.expose())
            .map(SecretString::new)
            .map_err(|_| CryptoError::Open)
    }

    /// Encrypt an outbox reference queued with the business commit.
    pub fn seal_outbox(
        &self,
        rng: &dyn SecureRandom,
        context: &[&[u8]],
        reference: &[u8],
    ) -> Result<SealedBox, CryptoError> {
        self.keys
            .key(KeyPurpose::ShareOutboxBox)
            .seal(rng, context, reference)
    }

    pub fn open_outbox(
        &self,
        context: &[&[u8]],
        sealed: &SealedBox,
    ) -> Result<SecretBytes, CryptoError> {
        self.keys
            .key(KeyPurpose::ShareOutboxBox)
            .open(context, sealed)
    }
}

impl fmt::Debug for ShareKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShareKeys")
            .field("region", &self.keys.region())
            .finish_non_exhaustive()
    }
}

/// What a one-time code is bound to.
#[derive(Clone, Copy, Debug)]
pub struct OtpBinding<'a> {
    pub challenge_id: Uuid,
    pub link_id: Uuid,
    pub generation: u64,
    pub browser_mac: &'a Mac32,
    pub mailbox_mac: &'a Mac32,
}

/// Argon2id cost profile for link passcodes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PasscodeProfile {
    pub memory_kib: u32,
    pub iterations: u32,
    pub lanes: u32,
}

impl PasscodeProfile {
    /// Initial production profile: 64 MiB, three iterations, one lane.
    pub const INITIAL: Self = Self {
        memory_kib: 64 * 1024,
        iterations: 3,
        lanes: 1,
    };

    fn params(self) -> Result<Params, CryptoError> {
        if self.memory_kib > MAX_MEMORY_KIB
            || self.iterations > MAX_ITERATIONS
            || self.lanes > MAX_LANES
        {
            return Err(CryptoError::InvalidKey);
        }
        Params::new(
            self.memory_kib,
            self.iterations,
            self.lanes,
            Some(PASSCODE_HASH_BYTES),
        )
        .map_err(|_| CryptoError::InvalidKey)
    }
}

fn argon2id(
    profile: PasscodeProfile,
    passcode: &[u8],
    salt: &[u8],
) -> Result<[u8; 32], CryptoError> {
    let hasher = Argon2::new(Algorithm::Argon2id, Version::V0x13, profile.params()?);
    let mut out = [0u8; PASSCODE_HASH_BYTES];
    hasher
        .hash_password_into(passcode, salt, &mut out)
        .map_err(|_| CryptoError::InvalidKey)?;
    Ok(out)
}

/// Hash a passcode with a fresh 16-byte salt into
/// `$argon2id$v=19$m=<kib>,t=<iterations>,p=<lanes>$<salt>$<hash>`.
pub fn hash_passcode(
    rng: &dyn SecureRandom,
    profile: PasscodeProfile,
    passcode: &[u8],
) -> Result<String, CryptoError> {
    if passcode.is_empty() {
        return Err(CryptoError::InvalidKey);
    }
    let salt: [u8; PASSCODE_SALT_BYTES] = crate::random_array(rng)?;
    let hash = argon2id(profile, passcode, &salt)?;
    Ok(format!(
        "$argon2id$v=19$m={},t={},p={}${}${}",
        profile.memory_kib,
        profile.iterations,
        profile.lanes,
        STANDARD_NO_PAD.encode(salt),
        STANDARD_NO_PAD.encode(hash),
    ))
}

fn parse_phc(phc: &str) -> Option<(PasscodeProfile, Vec<u8>, Vec<u8>)> {
    let mut parts = phc.split('$');
    if !parts.next()?.is_empty() || parts.next()? != "argon2id" || parts.next()? != "v=19" {
        return None;
    }
    let mut memory_kib = None;
    let mut iterations = None;
    let mut lanes = None;
    for pair in parts.next()?.split(',') {
        let (name, value) = pair.split_once('=')?;
        let value = value.parse::<u32>().ok()?;
        match name {
            "m" if memory_kib.is_none() => memory_kib = Some(value),
            "t" if iterations.is_none() => iterations = Some(value),
            "p" if lanes.is_none() => lanes = Some(value),
            _ => return None,
        }
    }
    let salt = STANDARD_NO_PAD.decode(parts.next()?).ok()?;
    let hash = STANDARD_NO_PAD.decode(parts.next()?).ok()?;
    if parts.next().is_some()
        || salt.len() != PASSCODE_SALT_BYTES
        || hash.len() != PASSCODE_HASH_BYTES
    {
        return None;
    }
    Some((
        PasscodeProfile {
            memory_kib: memory_kib?,
            iterations: iterations?,
            lanes: lanes?,
        },
        salt,
        hash,
    ))
}

/// Recompute a passcode under the stored parameters and compare in constant time.
/// A malformed or out-of-bounds stored string is an error, never a match.
pub fn verify_passcode(phc: &str, passcode: &[u8]) -> Result<bool, CryptoError> {
    let (profile, salt, expected) = parse_phc(phc).ok_or(CryptoError::Encoding)?;
    let actual = argon2id(profile, passcode, &salt)?;
    Ok(constant_time_eq(&actual, &expected))
}

/// Uniform random eight-digit one-time code.
pub fn generate_otp(rng: &dyn SecureRandom) -> Result<SecretString, CryptoError> {
    const MODULUS: u32 = 100_000_000;
    const LIMIT: u32 = (u32::MAX / MODULUS) * MODULUS;
    for _ in 0..64 {
        let bytes: [u8; 4] = crate::random_array(rng)?;
        let value = u32::from_be_bytes(bytes);
        if value < LIMIT {
            return Ok(SecretString::new(format!(
                "{:0width$}",
                value % MODULUS,
                width = OTP_DIGITS
            )));
        }
    }
    Err(CryptoError::Random)
}

/// One-time code syntax: exactly eight ASCII digits.
pub fn is_valid_otp(code: &str) -> bool {
    code.len() == OTP_DIGITS && code.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::OsRandom;

    const FAST: PasscodeProfile = PasscodeProfile {
        memory_kib: 64,
        iterations: 1,
        lanes: 1,
    };

    fn keys(region: HomeRegion) -> ShareKeys {
        ShareKeys::from_regional_root(region, &SecretBytes::from_slice(&[7u8; 32])).unwrap()
    }

    #[test]
    fn tokens_are_32_fresh_bytes_in_canonical_base64url() {
        let first = ShareToken::generate(&OsRandom).unwrap();
        let second = ShareToken::generate(&OsRandom).unwrap();
        assert!(first != second);
        assert_eq!(first.expose().len(), 32);
        let text = first.to_base64url();
        assert_eq!(text.len(), 43);
        assert!(ShareToken::parse(text.expose()) == Some(first.clone()));
        assert!(ShareToken::parse("short").is_none());
        let padded = format!("{}=", &text.expose()[..42]);
        assert!(ShareToken::parse(&padded).is_none());
        let rendered = format!("{first:?}");
        assert!(!rendered.contains(text.expose()));
    }

    #[test]
    fn digests_are_separated_by_purpose_region_and_binding() {
        let eu = keys(HomeRegion::Eu);
        let us = keys(HomeRegion::Us);
        let token = ShareToken::generate(&OsRandom).unwrap();
        let link = eu.link_token_mac(&token);
        assert_eq!(link, eu.link_token_mac(&token));
        assert_ne!(link, eu.invite_token_mac(&token));
        assert_ne!(link, us.link_token_mac(&token));
        let link_a = Uuid::from_u128(1);
        let link_b = Uuid::from_u128(2);
        assert_ne!(eu.session_mac(&token), link);
        assert_ne!(eu.session_mac(&token), us.session_mac(&token));
        assert_ne!(
            eu.mailbox_mac(link_a, "a@example.test"),
            eu.mailbox_mac(link_b, "a@example.test")
        );
        let browser = eu.browser_mac(link_a, b"nonce");
        let mailbox = eu.mailbox_mac(link_a, "a@example.test");
        let binding = OtpBinding {
            challenge_id: Uuid::from_u128(9),
            link_id: link_a,
            generation: 1,
            browser_mac: &browser,
            mailbox_mac: &mailbox,
        };
        let code = eu.otp_mac(&binding, "12345678");
        assert_eq!(code, eu.otp_mac(&binding, "12345678"));
        assert_ne!(code, eu.otp_mac(&binding, "12345679"));
        let next_generation = OtpBinding {
            generation: 2,
            ..binding
        };
        assert_ne!(code, eu.otp_mac(&next_generation, "12345678"));
        let other_browser = eu.browser_mac(link_a, b"other");
        let moved = OtpBinding {
            browser_mac: &other_browser,
            ..binding
        };
        assert_ne!(code, eu.otp_mac(&moved, "12345678"));
        assert_ne!(
            eu.watermark(&link, link_a).as_slice(),
            link.as_bytes().as_slice()
        );
    }

    #[test]
    fn mailbox_and_outbox_boxes_bind_their_context() {
        let eu = keys(HomeRegion::Eu);
        let context: &[&[u8]] = &[b"tenant", b"invite"];
        let sealed = eu
            .seal_mailbox(&OsRandom, context, "reviewer@example.test")
            .unwrap();
        assert!(
            eu.open_mailbox(context, &sealed).unwrap()
                == SecretString::new("reviewer@example.test")
        );
        assert!(eu.open_mailbox(&[b"tenant", b"other"], &sealed).is_err());
        assert!(keys(HomeRegion::Us).open_mailbox(context, &sealed).is_err());
        let reference = eu.seal_outbox(&OsRandom, context, b"ref").unwrap();
        assert_eq!(
            eu.open_outbox(context, &reference).unwrap().expose(),
            b"ref"
        );
        assert!(eu.open_mailbox(context, &reference).is_err());
    }

    #[test]
    fn passcodes_are_salted_argon2id_phc_strings() {
        let first = hash_passcode(&OsRandom, FAST, b"open sesame").unwrap();
        let second = hash_passcode(&OsRandom, FAST, b"open sesame").unwrap();
        assert!(first.starts_with("$argon2id$v=19$m=64,t=1,p=1$"));
        assert_ne!(first, second, "salts must be fresh");
        assert_eq!(verify_passcode(&first, b"open sesame"), Ok(true));
        assert_eq!(verify_passcode(&first, b"open sesamE"), Ok(false));
        assert_eq!(verify_passcode(&second, b"open sesame"), Ok(true));
        assert!(hash_passcode(&OsRandom, FAST, b"").is_err());
        for malformed in [
            "",
            "plain",
            "$argon2i$v=19$m=64,t=1,p=1$AAAA$AAAA",
            "$argon2id$v=16$m=64,t=1,p=1$AAAA$AAAA",
            "$argon2id$v=19$m=999999999,t=1,p=1$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        ] {
            assert!(verify_passcode(malformed, b"x").is_err(), "{malformed}");
        }
    }

    #[test]
    fn initial_profile_is_64_mib_three_iterations_one_lane() {
        assert_eq!(PasscodeProfile::INITIAL.memory_kib, 65_536);
        assert_eq!(PasscodeProfile::INITIAL.iterations, 3);
        assert_eq!(PasscodeProfile::INITIAL.lanes, 1);
        // One hash under the production profile, as the CI cost benchmark.
        let started = std::time::Instant::now();
        let phc = hash_passcode(&OsRandom, PasscodeProfile::INITIAL, b"benchmark").unwrap();
        assert!(phc.starts_with("$argon2id$v=19$m=65536,t=3,p=1$"));
        assert!(started.elapsed() < std::time::Duration::from_secs(120));
    }

    #[test]
    fn one_time_codes_are_eight_digits() {
        for _ in 0..200 {
            let code = generate_otp(&OsRandom).unwrap();
            assert!(is_valid_otp(code.expose()));
        }
        assert!(!is_valid_otp("1234567"));
        assert!(!is_valid_otp("123456789"));
        assert!(!is_valid_otp("1234567a"));
        assert!(!is_valid_otp("١٢٣٤٥٦٧٨"));
    }

    #[test]
    fn a_link_secret_box_opens_only_in_its_own_context_and_region() {
        let eu = keys(HomeRegion::Eu);
        let token = ShareToken::generate(&OsRandom).unwrap();
        let link = Uuid::from_u128(9);
        let context: [&[u8]; 2] = [link.as_bytes(), &1u64.to_be_bytes()];
        let sealed = eu.seal_link_secret(&OsRandom, &context, &token).unwrap();
        assert!(!sealed
            .as_bytes()
            .windows(token.expose().len())
            .any(|window| window == token.expose()));
        assert!(eu.open_link_secret(&context, &sealed).unwrap() == token);
        // Another generation, another link or another region cannot open it.
        let next: [&[u8]; 2] = [link.as_bytes(), &2u64.to_be_bytes()];
        assert!(eu.open_link_secret(&next, &sealed).is_err());
        let other = Uuid::from_u128(10);
        let moved: [&[u8]; 2] = [other.as_bytes(), &1u64.to_be_bytes()];
        assert!(eu.open_link_secret(&moved, &sealed).is_err());
        assert!(keys(HomeRegion::Us)
            .open_link_secret(&context, &sealed)
            .is_err());
    }

    #[test]
    fn a_source_pseudonym_is_per_link_and_per_source() {
        let eu = keys(HomeRegion::Eu);
        let link = Uuid::from_u128(9);
        let one = eu.source_mac(link, &[b"net", &[1; 32], &[2; 32]]);
        assert_eq!(one, eu.source_mac(link, &[b"net", &[1; 32], &[2; 32]]));
        assert_ne!(one, eu.source_mac(link, &[b"net", &[1; 32], &[3; 32]]));
        assert_ne!(one, eu.source_mac(link, &[b"net", &[4; 32], &[2; 32]]));
        assert_ne!(
            one,
            eu.source_mac(Uuid::from_u128(10), &[b"net", &[1; 32], &[2; 32]])
        );
        assert_ne!(one, eu.source_mac(link, &[b"actor", &[1; 32], &[2; 32]]));
    }
}

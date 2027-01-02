//! Zeroizing secrets, regional HMAC handles, AEAD sealing and PKCE.

use crate::{CryptoError, SecureRandom};
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use core::fmt;
use core::hash::{Hash, Hasher};
use hmac::{Hmac, Mac};
use maktab_protocol::HomeRegion;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, ZeroizeOnDrop};

type HmacSha256 = Hmac<Sha256>;

const REDACTED: &str = "[REDACTED]";
const KDF_LABEL: &[u8] = b"maktab.auth.kdf.v1";
const SEALED_VERSION: u8 = 1;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
/// Minimum regional root secret length.
pub const MIN_ROOT_SECRET_BYTES: usize = 32;

/// Base64url without padding. Decoding rejects padding and non-canonical trailing bits.
pub fn base64url_encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn base64url_decode(value: &str) -> Result<Vec<u8>, CryptoError> {
    URL_SAFE_NO_PAD
        .decode(value)
        .map_err(|_| CryptoError::Encoding)
}

/// Sign webhook v1 framing uses raw bytes without KDF length prefixes.
pub fn webhook_mac(key: &SecretBytes, timestamp: u64, body: &[u8]) -> [u8; 32] {
    let mut mac = hmac_with(key.expose());
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(body);
    mac.finalize().into_bytes().into()
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// Constant-time equality. Lengths are treated as public.
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.ct_eq(right).into()
}

/// RFC 7636 `S256`: `base64url_nopad(SHA-256(ASCII(code_verifier)))`.
pub fn pkce_s256_challenge(verifier: &str) -> String {
    base64url_encode(&sha256(verifier.as_bytes()))
}

/// RFC 7636 verifier syntax: 43-128 unreserved characters.
pub fn is_valid_pkce_verifier(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~'))
}

/// Zeroizing byte secret with no implicit formatting or serialization.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SecretBytes(Vec<u8>);

impl SecretBytes {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub fn from_slice(bytes: &[u8]) -> Self {
        Self(bytes.to_vec())
    }

    /// Fresh secret of `len` bytes from an injected CSPRNG.
    pub fn random(rng: &dyn SecureRandom, len: usize) -> Result<Self, CryptoError> {
        let bytes = rng.generate(len)?;
        if bytes.len() != len {
            return Err(CryptoError::Random);
        }
        Ok(Self(bytes))
    }

    pub fn expose(&self) -> &[u8] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Base64url (no padding) rendering for cookies and protocol parameters.
    pub fn to_base64url(&self) -> SecretString {
        SecretString::new(base64url_encode(&self.0))
    }
}

impl PartialEq for SecretBytes {
    fn eq(&self, other: &Self) -> bool {
        constant_time_eq(&self.0, &other.0)
    }
}

impl Eq for SecretBytes {}

impl fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl fmt::Display for SecretBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

/// Zeroizing string secret (tokens, codes, verifiers). Never serialized.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl PartialEq for SecretString {
    fn eq(&self, other: &Self) -> bool {
        constant_time_eq(self.0.as_bytes(), other.0.as_bytes())
    }
}

impl Eq for SecretString {}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

/// 32-byte keyed digest used as a storage handle. Equality is constant time.
#[derive(Clone, Copy)]
pub struct Mac32([u8; 32]);

impl Mac32 {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Plain SHA-256 digest (for example the stored nonce hash).
    pub fn digest(data: &[u8]) -> Self {
        Self(sha256(data))
    }
}

impl PartialEq for Mac32 {
    fn eq(&self, other: &Self) -> bool {
        constant_time_eq(&self.0, &other.0)
    }
}

impl Eq for Mac32 {}

impl Hash for Mac32 {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl fmt::Debug for Mac32 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Mac32(..)")
    }
}

/// Domain-separated purposes. Each purpose has its own derived key and label.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum KeyPurpose {
    LoginState,
    BrowserBinding,
    SessionHandle,
    UpstreamSid,
    Csrf,
    PreLoginCsrf,
    SocketTicket,
    VerifierBox,
    UpstreamBox,
    NativeState,
    RefreshHandle,
    DpopNonce,
    DeviceCodeBox,
    ShareLinkToken,
    ShareInviteToken,
    ShareSession,
    ShareMailbox,
    ShareOtp,
    ShareBrowser,
    ShareWatermark,
    ShareMailboxBox,
    ShareOutboxBox,
    ShareRequest,
    ShareLinkSecret,
    ShareSource,
    LiveRecovery,
    LiveSignOut,
}

impl KeyPurpose {
    pub const ALL: [Self; 27] = [
        Self::LoginState,
        Self::BrowserBinding,
        Self::SessionHandle,
        Self::UpstreamSid,
        Self::Csrf,
        Self::PreLoginCsrf,
        Self::SocketTicket,
        Self::VerifierBox,
        Self::UpstreamBox,
        Self::NativeState,
        Self::RefreshHandle,
        Self::DpopNonce,
        Self::DeviceCodeBox,
        Self::ShareLinkToken,
        Self::ShareInviteToken,
        Self::ShareSession,
        Self::ShareMailbox,
        Self::ShareOtp,
        Self::ShareBrowser,
        Self::ShareWatermark,
        Self::ShareMailboxBox,
        Self::ShareOutboxBox,
        Self::ShareRequest,
        Self::ShareLinkSecret,
        Self::ShareSource,
        Self::LiveRecovery,
        Self::LiveSignOut,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::LoginState => "maktab.auth.state_mac.v1",
            Self::BrowserBinding => "maktab.auth.browser_mac.v1",
            Self::SessionHandle => "maktab.auth.handle_mac.v1",
            Self::UpstreamSid => "maktab.auth.sid_mac.v1",
            Self::Csrf => "maktab.auth.csrf_mac.v1",
            Self::PreLoginCsrf => "maktab.auth.prelogin_csrf.v1",
            Self::SocketTicket => "maktab.auth.ws_ticket.v1",
            Self::VerifierBox => "maktab.auth.verifier_box.v1",
            Self::UpstreamBox => "maktab.auth.upstream_box.v1",
            Self::NativeState => "maktab.auth.native_state.v1",
            Self::RefreshHandle => "maktab.auth.refresh_mac.v1",
            Self::DpopNonce => "maktab.auth.dpop_nonce.v1",
            Self::DeviceCodeBox => "maktab.auth.device_code_box.v1",
            Self::ShareLinkToken => "maktab.share.link_mac.v1",
            Self::ShareInviteToken => "maktab.share.invite_mac.v1",
            Self::ShareSession => "maktab.share.session_mac.v1",
            Self::ShareMailbox => "maktab.share.mailbox_mac.v1",
            Self::ShareOtp => "maktab.share.otp_mac.v1",
            Self::ShareBrowser => "maktab.share.browser_mac.v1",
            Self::ShareWatermark => "maktab.share.watermark.v1",
            Self::ShareMailboxBox => "maktab.share.mailbox_box.v1",
            Self::ShareOutboxBox => "maktab.share.outbox_box.v1",
            Self::ShareRequest => "maktab.share.request_mac.v1",
            Self::ShareLinkSecret => "maktab.share.link_secret_box.v1",
            Self::ShareSource => "maktab.share.source_mac.v1",
            Self::LiveRecovery => "maktab.live.recovery_mac.v1",
            Self::LiveSignOut => "maktab.live.signout_mac.v1",
        }
    }

    /// Purposes used for AES-256-GCM sealing rather than HMAC handles.
    pub const fn is_aead(self) -> bool {
        matches!(
            self,
            Self::VerifierBox
                | Self::UpstreamBox
                | Self::DeviceCodeBox
                | Self::ShareMailboxBox
                | Self::ShareOutboxBox
                | Self::ShareLinkSecret
        )
    }

    const fn index(self) -> usize {
        match self {
            Self::LoginState => 0,
            Self::BrowserBinding => 1,
            Self::SessionHandle => 2,
            Self::UpstreamSid => 3,
            Self::Csrf => 4,
            Self::PreLoginCsrf => 5,
            Self::SocketTicket => 6,
            Self::VerifierBox => 7,
            Self::UpstreamBox => 8,
            Self::NativeState => 9,
            Self::RefreshHandle => 10,
            Self::DpopNonce => 11,
            Self::DeviceCodeBox => 12,
            Self::ShareLinkToken => 13,
            Self::ShareInviteToken => 14,
            Self::ShareSession => 15,
            Self::ShareMailbox => 16,
            Self::ShareOtp => 17,
            Self::ShareBrowser => 18,
            Self::ShareWatermark => 19,
            Self::ShareMailboxBox => 20,
            Self::ShareOutboxBox => 21,
            Self::ShareRequest => 22,
            Self::ShareLinkSecret => 23,
            Self::ShareSource => 24,
            Self::LiveRecovery => 25,
            Self::LiveSignOut => 26,
        }
    }
}

fn update_part(mac: &mut HmacSha256, part: &[u8]) {
    mac.update(&(part.len() as u64).to_be_bytes());
    mac.update(part);
}

fn hmac_with(key: &[u8]) -> HmacSha256 {
    <HmacSha256 as Mac>::new_from_slice(key).expect("HMAC-SHA256 accepts keys of any length")
}

/// AES-GCM ciphertext: `version(1) || nonce(12) || ciphertext || tag(16)`.
#[derive(Clone, Eq, PartialEq)]
pub struct SealedBox(Vec<u8>);

impl SealedBox {
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for SealedBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedBox")
            .field("len", &self.0.len())
            .finish()
    }
}

/// One regional purpose key derived from the regional root secret.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct RegionalKey {
    #[zeroize(skip)]
    purpose: KeyPurpose,
    #[zeroize(skip)]
    region: HomeRegion,
    key: [u8; 32],
}

impl RegionalKey {
    /// `HMAC-SHA256(root, "maktab.auth.kdf.v1" || len(region) || region || len(label) || label)`.
    pub fn derive(
        region: HomeRegion,
        purpose: KeyPurpose,
        root: &SecretBytes,
    ) -> Result<Self, CryptoError> {
        if root.len() < MIN_ROOT_SECRET_BYTES {
            return Err(CryptoError::InvalidKey);
        }
        let mut mac = hmac_with(root.expose());
        mac.update(KDF_LABEL);
        update_part(&mut mac, region.as_str().as_bytes());
        update_part(&mut mac, purpose.label().as_bytes());
        let key: [u8; 32] = mac.finalize().into_bytes().into();
        Ok(Self {
            purpose,
            region,
            key,
        })
    }

    pub fn purpose(&self) -> KeyPurpose {
        self.purpose
    }

    pub fn region(&self) -> HomeRegion {
        self.region
    }

    fn keyed(&self) -> HmacSha256 {
        let mut mac = hmac_with(&self.key);
        update_part(&mut mac, self.purpose.label().as_bytes());
        update_part(&mut mac, self.region.as_str().as_bytes());
        mac
    }

    /// Domain-separated HMAC-SHA256 over length-prefixed parts.
    pub fn mac(&self, parts: &[&[u8]]) -> Mac32 {
        let mut mac = self.keyed();
        for part in parts {
            update_part(&mut mac, part);
        }
        Mac32(mac.finalize().into_bytes().into())
    }

    /// Constant-time comparison of a recomputed MAC with a stored digest.
    pub fn verify_mac(&self, parts: &[&[u8]], expected: &Mac32) -> bool {
        self.mac(parts) == *expected
    }

    fn aad(&self, context: &[&[u8]]) -> Vec<u8> {
        let mut aad = Vec::new();
        for part in [
            self.purpose.label().as_bytes(),
            self.region.as_str().as_bytes(),
        ]
        .into_iter()
        .chain(context.iter().copied())
        {
            aad.extend_from_slice(&(part.len() as u64).to_be_bytes());
            aad.extend_from_slice(part);
        }
        aad
    }

    fn cipher(&self) -> Result<Aes256Gcm, CryptoError> {
        if !self.purpose.is_aead() {
            return Err(CryptoError::InvalidKey);
        }
        <Aes256Gcm as KeyInit>::new_from_slice(&self.key).map_err(|_| CryptoError::InvalidKey)
    }

    /// AES-256-GCM with a fresh 96-bit nonce and the purpose, region and context as AAD.
    pub fn seal(
        &self,
        rng: &dyn SecureRandom,
        context: &[&[u8]],
        plaintext: &[u8],
    ) -> Result<SealedBox, CryptoError> {
        let cipher = self.cipher()?;
        let nonce_bytes: [u8; NONCE_LEN] = crate::random_array(rng)?;
        let aad = self.aad(context);
        let ciphertext = cipher
            .encrypt(
                &nonce_bytes.into(),
                Payload {
                    msg: plaintext,
                    aad: &aad,
                },
            )
            .map_err(|_| CryptoError::Seal)?;
        let mut sealed = Vec::with_capacity(1 + NONCE_LEN + ciphertext.len());
        sealed.push(SEALED_VERSION);
        sealed.extend_from_slice(&nonce_bytes);
        sealed.extend_from_slice(&ciphertext);
        Ok(SealedBox(sealed))
    }

    /// Open a sealed box. Any change to the ciphertext, purpose, region or context fails.
    pub fn open(&self, context: &[&[u8]], sealed: &SealedBox) -> Result<SecretBytes, CryptoError> {
        let cipher = self.cipher()?;
        let (version, rest) = sealed.0.split_first().ok_or(CryptoError::Open)?;
        if *version != SEALED_VERSION || rest.len() < NONCE_LEN + TAG_LEN {
            return Err(CryptoError::Open);
        }
        let (nonce_part, ciphertext) = rest.split_at(NONCE_LEN);
        let nonce_bytes = <[u8; NONCE_LEN]>::try_from(nonce_part).map_err(|_| CryptoError::Open)?;
        let aad = self.aad(context);
        cipher
            .decrypt(
                &nonce_bytes.into(),
                Payload {
                    msg: ciphertext,
                    aad: &aad,
                },
            )
            .map(SecretBytes::new)
            .map_err(|_| CryptoError::Open)
    }
}

impl fmt::Debug for RegionalKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegionalKey")
            .field("purpose", &self.purpose)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

/// All purpose keys for one region. Keys never cross regions.
#[derive(Clone)]
pub struct RegionalKeyring {
    region: HomeRegion,
    keys: Vec<RegionalKey>,
}

impl RegionalKeyring {
    pub fn from_root(region: HomeRegion, root: &SecretBytes) -> Result<Self, CryptoError> {
        let keys = KeyPurpose::ALL
            .into_iter()
            .map(|purpose| RegionalKey::derive(region, purpose, root))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { region, keys })
    }

    pub fn region(&self) -> HomeRegion {
        self.region
    }

    pub fn key(&self, purpose: KeyPurpose) -> &RegionalKey {
        &self.keys[purpose.index()]
    }

    pub fn mac(&self, purpose: KeyPurpose, parts: &[&[u8]]) -> Mac32 {
        self.key(purpose).mac(parts)
    }
}

impl fmt::Debug for RegionalKeyring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegionalKeyring")
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::OsRandom;

    fn root() -> SecretBytes {
        SecretBytes::random(&OsRandom, 32).unwrap()
    }

    #[test]
    fn pkce_s256_matches_rfc7636_appendix_b() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert!(is_valid_pkce_verifier(verifier));
        assert_eq!(
            pkce_s256_challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert!(!is_valid_pkce_verifier("short"));
        assert!(!is_valid_pkce_verifier(&"a".repeat(129)));
        assert!(!is_valid_pkce_verifier(&format!("{}+", "a".repeat(43))));
    }

    #[test]
    fn base64url_is_strict() {
        assert_eq!(base64url_decode("AQID").unwrap(), [1u8, 2, 3]);
        assert!(base64url_decode("AQI=").is_err());
        assert!(base64url_decode("AQ+/").is_err());
        assert!(base64url_decode("AR").is_err());
        assert_eq!(base64url_encode(&[0xfb, 0xff]), "-_8");
    }

    #[test]
    fn macs_are_domain_separated_by_purpose_region_and_part_boundaries() {
        let root = root();
        let me = RegionalKeyring::from_root(HomeRegion::MeKsa, &root).unwrap();
        let eu = RegionalKeyring::from_root(HomeRegion::Eu, &root).unwrap();
        let data: &[&[u8]] = &[b"same-input"];
        let state = me.mac(KeyPurpose::LoginState, data);
        assert_eq!(state, me.mac(KeyPurpose::LoginState, data));
        assert_ne!(state, me.mac(KeyPurpose::BrowserBinding, data));
        assert_ne!(state, eu.mac(KeyPurpose::LoginState, data));
        assert_ne!(
            me.mac(KeyPurpose::Csrf, &[b"ab", b"c"]),
            me.mac(KeyPurpose::Csrf, &[b"a", b"bc"])
        );
        assert!(me.key(KeyPurpose::LoginState).verify_mac(data, &state));
        let other = RegionalKeyring::from_root(HomeRegion::MeKsa, &self::root()).unwrap();
        assert_ne!(state, other.mac(KeyPurpose::LoginState, data));
        assert!(RegionalKeyring::from_root(
            HomeRegion::Eu,
            &SecretBytes::random(&OsRandom, 16).unwrap()
        )
        .is_err());
    }

    #[test]
    fn sealing_binds_context_purpose_and_region_with_fresh_nonces() {
        let root = root();
        let keyring = RegionalKeyring::from_root(HomeRegion::Us, &root).unwrap();
        let other_region = RegionalKeyring::from_root(HomeRegion::Eu, &root).unwrap();
        let key = keyring.key(KeyPurpose::VerifierBox);
        let context: &[&[u8]] = &[b"state-mac", b"tenant"];
        let first = key.seal(&OsRandom, context, b"verifier").unwrap();
        let second = key.seal(&OsRandom, context, b"verifier").unwrap();
        assert_ne!(first, second, "nonces must be fresh");
        assert_eq!(key.open(context, &first).unwrap().expose(), b"verifier");
        assert_eq!(key.open(context, &second).unwrap().expose(), b"verifier");
        assert!(key.open(&[b"state-mac", b"other"], &first).is_err());
        assert!(keyring
            .key(KeyPurpose::UpstreamBox)
            .open(context, &first)
            .is_err());
        assert!(other_region
            .key(KeyPurpose::VerifierBox)
            .open(context, &first)
            .is_err());
        let mut tampered = first.as_bytes().to_vec();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert!(key.open(context, &SealedBox::from_bytes(tampered)).is_err());
        assert!(key
            .open(context, &SealedBox::from_bytes(Vec::new()))
            .is_err());
        assert_eq!(
            keyring
                .key(KeyPurpose::Csrf)
                .seal(&OsRandom, context, b"x")
                .unwrap_err(),
            CryptoError::InvalidKey
        );
    }

    #[test]
    fn secrets_never_format() {
        let bytes = SecretBytes::from_slice(b"canary-bytes");
        let text = SecretString::new("canary-text");
        for rendered in [
            format!("{bytes:?}"),
            format!("{bytes}"),
            format!("{text:?}"),
            format!("{text}"),
            format!(
                "{:?}",
                RegionalKeyring::from_root(HomeRegion::Eu, &root()).unwrap()
            ),
        ] {
            assert!(!rendered.contains("canary"));
            assert!(rendered.contains("REDACTED") || rendered.contains("RegionalKeyring"));
        }
        assert_eq!(bytes, SecretBytes::from_slice(b"canary-bytes"));
        assert_ne!(text, SecretString::new("canary-texT"));
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }
}

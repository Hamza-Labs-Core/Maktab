//! Native mobile contract (Epic 2): budgets, pixel ABI constants, typed failures, signature
//! badges, the Share Extension manifest and home-region pinning.
//!
//! Everything here is shared by the Rust core and mirrored by the Swift and Kotlin hosts, so
//! the numbers live in one place. No type in this module carries a file name, a path, a URL
//! or document text.

use crate::native::Locale;
use crate::{HomeRegion, MaktabErrorCode};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A reset frame lacks the stamp and digest required to verify a checkpoint.
/// Resolve those and check lost acknowledgements in the authenticated home region.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryQuery {
    pub old_epoch: u32,
    pub epoch: u32,
    pub floor_lsn: u64,
    /// Nil only when a newer WELCOME initiated recovery.
    pub checkpoint_id: Uuid,
    pub operations: alloc::vec::Vec<crate::OperationId>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryPage {
    /// Base64url-encoded binary SNAPSHOT frame, including the document header.
    pub snapshot: alloc::string::String,
    /// Prior-epoch LSN per requested operation, in order. Zero means confirmed absent.
    /// If receipt lookup is unavailable the whole request must fail.
    pub receipts: alloc::vec::Vec<u64>,
}

/// A page of UUIDs fits the gateway's 128 KiB request ceiling.
pub const RECOVERY_PAGE_SIZE: usize = 2048;
pub const MAX_RECOVERY_PAGE_BYTES: usize = 128 * 1024;
pub const MAX_MOBILE_CHECKPOINT_BYTES: u32 = 16 * 1024 * 1024;

/// One mebibyte.
pub const MIB: u64 = 1024 * 1024;
/// Whole-process ceiling of the iOS app and the Android process.
pub const HOST_CEILING_BYTES: u64 = 180 * MIB;
/// Whole-process ceiling of the iOS Share Extension.
pub const SHARE_EXTENSION_CEILING_BYTES: u64 = 20 * MIB;

/// Version of `MkPixelsV1`. A host refuses any other value before its first use.
pub const PIXEL_ABI_VERSION: u32 = 1;
/// Premultiplied RGBA8, sRGB, top row first.
pub const PIXEL_FORMAT_RGBA8_PREMUL_SRGB: u32 = 1;
/// Tile edge on ordinary devices.
pub const TILE_EDGE_NORMAL: u32 = 512;
/// Tile edge on low-memory devices.
pub const TILE_EDGE_LOW_MEMORY: u32 = 256;
/// Pixels rendered around a tile and trimmed, so neighbours agree on their shared edge.
pub const TILE_BLEED_PX: u32 = 2;

/// Most tile jobs one session holds before it refuses or replaces work.
pub const MAX_QUEUED_JOBS: usize = 32;
/// Most completions a session holds before its worker waits for the host to poll.
pub const MAX_COMPLETIONS: usize = 16;
/// Most tiles rendered at once in the whole process.
pub const MAX_ACTIVE_RENDERS: usize = 2;

/// Largest encrypted log file of the app. Three are kept.
pub const HOST_LOG_FILE_BYTES: u64 = MIB;
/// Largest encrypted log file of the Share Extension. Three are kept.
pub const EXTENSION_LOG_FILE_BYTES: u64 = 64 * 1024;
/// Files kept per log scope, the current one included.
pub const LOG_FILES_PER_SCOPE: usize = 3;

/// Plaintext bytes sealed into one Share Extension record.
pub const SHARE_CHUNK_BYTES: usize = 64 * 1024;
/// Version of [`ShareManifest`].
pub const SHARE_MANIFEST_VERSION: u16 = 1;
/// Largest item the Share Extension accepts.
pub const MAX_SHARE_ITEM_BYTES: u64 = 512 * MIB;

/// What the process budget is spent on.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryPool {
    /// Runtime, UI and code. Accounted, never handed out.
    Runtime,
    /// Document model, input bytes and fonts.
    Model,
    /// Rust pixel slabs: cached, waiting for a host, or leased.
    Tiles,
    /// Textures and bitmaps owned by the host.
    Surfaces,
    /// Buffers alive only while a tile or a page is made.
    Scratch,
    /// Read and write buffers.
    Io,
    /// Never handed out.
    Headroom,
}

impl MemoryPool {
    pub const ALL: [Self; 7] = [
        Self::Runtime,
        Self::Model,
        Self::Tiles,
        Self::Surfaces,
        Self::Scratch,
        Self::Io,
        Self::Headroom,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Runtime => "runtime",
            Self::Model => "model",
            Self::Tiles => "tiles",
            Self::Surfaces => "surfaces",
            Self::Scratch => "scratch",
            Self::Io => "io",
            Self::Headroom => "headroom",
        }
    }
}

/// How the ceiling is divided. The app changes profile; it never adds two of them.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryProfile {
    Viewer,
    Scanner,
    ShareExtension,
}

impl MemoryProfile {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Scanner => "scanner",
            Self::ShareExtension => "share_extension",
        }
    }

    pub const fn ceiling_bytes(self) -> u64 {
        match self {
            Self::Viewer | Self::Scanner => HOST_CEILING_BYTES,
            Self::ShareExtension => SHARE_EXTENSION_CEILING_BYTES,
        }
    }

    /// Bytes this profile gives to one pool. All pools of a profile add up to its ceiling.
    pub const fn pool_bytes(self, pool: MemoryPool) -> u64 {
        let mib = match self {
            Self::Viewer => match pool {
                MemoryPool::Runtime => 44,
                MemoryPool::Model => 36,
                MemoryPool::Tiles => 32,
                MemoryPool::Surfaces => 24,
                MemoryPool::Scratch => 24,
                MemoryPool::Io => 4,
                MemoryPool::Headroom => 16,
            },
            Self::Scanner => match pool {
                MemoryPool::Runtime => 44,
                MemoryPool::Model => 12,
                MemoryPool::Tiles => 0,
                MemoryPool::Surfaces => 8,
                MemoryPool::Scratch => 88,
                MemoryPool::Io => 4,
                MemoryPool::Headroom => 24,
            },
            Self::ShareExtension => match pool {
                MemoryPool::Runtime => 12,
                MemoryPool::Model => 1,
                MemoryPool::Tiles => 0,
                MemoryPool::Surfaces => 2,
                MemoryPool::Scratch => 0,
                MemoryPool::Io => 1,
                MemoryPool::Headroom => 4,
            },
        };
        mib * MIB
    }
}

/// The only failures a host sees. None carries a detail that could hold document content.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MobileErrorCode {
    Unsupported,
    PermissionLost,
    BudgetExceeded,
    Partial,
    Stale,
    Cancelled,
    KeyLocked,
    Offline,
    Internal,
}

impl MobileErrorCode {
    pub const ALL: [Self; 9] = [
        Self::Unsupported,
        Self::PermissionLost,
        Self::BudgetExceeded,
        Self::Partial,
        Self::Stale,
        Self::Cancelled,
        Self::KeyLocked,
        Self::Offline,
        Self::Internal,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unsupported => "unsupported",
            Self::PermissionLost => "permission_lost",
            Self::BudgetExceeded => "budget_exceeded",
            Self::Partial => "partial",
            Self::Stale => "stale",
            Self::Cancelled => "cancelled",
            Self::KeyLocked => "key_locked",
            Self::Offline => "offline",
            Self::Internal => "internal",
        }
    }
}

/// What a reader may conclude about the signatures of a file.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignatureBadge {
    /// Intact, trusted, timed and not revoked.
    Verified,
    /// Intact, but who signed is not established on this device.
    Signed,
    /// The signed bytes changed, or a later revision changed what was signed.
    Modified,
    /// There is a signature that could not be checked.
    Unavailable,
    /// There is no signature.
    Unsigned,
}

impl SignatureBadge {
    pub const ALL: [Self; 5] = [
        Self::Verified,
        Self::Signed,
        Self::Modified,
        Self::Unavailable,
        Self::Unsigned,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Signed => "signed",
            Self::Modified => "modified",
            Self::Unavailable => "unavailable",
            Self::Unsigned => "unsigned",
        }
    }

    pub const fn label(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::Verified, Locale::En) => "Verified",
            (Self::Verified, Locale::Ar) => "موثّق",
            (Self::Signed, Locale::En) => "Signed",
            (Self::Signed, Locale::Ar) => "موقّع",
            (Self::Modified, Locale::En) => "Modified",
            (Self::Modified, Locale::Ar) => "تم التعديل",
            (Self::Unavailable, Locale::En) => "Unavailable",
            (Self::Unavailable, Locale::Ar) => "تعذر التحقق",
            (Self::Unsigned, Locale::En) => "Unsigned",
            (Self::Unsigned, Locale::Ar) => "غير موقّع",
        }
    }

    /// Which of two signatures decides the badge of the whole file.
    const fn severity(self) -> u8 {
        match self {
            Self::Unsigned => 0,
            Self::Verified => 1,
            Self::Signed => 2,
            Self::Unavailable => 3,
            Self::Modified => 4,
        }
    }

    /// One weak signature is enough to weaken the file. Never upgrades.
    #[must_use]
    pub const fn worst(self, other: Self) -> Self {
        if other.severity() > self.severity() {
            other
        } else {
            self
        }
    }
}

/// Kind of a shared item, found by its first bytes and never by its name.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareItemKind {
    Pdf,
    Office,
    Diagram,
    Image,
    Other,
}

/// The versioned record the Share Extension publishes after all bytes of one item are sealed.
/// The app claims an item only through this record, so a half-written item is never seen.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShareManifest {
    pub version: u16,
    /// Random. Also the name of the sealed part.
    pub item_id: Uuid,
    pub kind: ShareItemKind,
    /// Sealed records in the part.
    pub chunks: u32,
    /// Plaintext bytes over all records.
    pub plain_bytes: u64,
    /// Lowercase hexadecimal SHA-256 of the plaintext, used to claim an item only once.
    #[serde(with = "digest_hex")]
    pub sha256: [u8; 32],
    pub created_unix: u64,
}

impl ShareManifest {
    /// Refuse a manifest that no extension of this version could have written.
    pub fn validate(&self) -> Result<(), MobileErrorCode> {
        if self.version != SHARE_MANIFEST_VERSION {
            return Err(MobileErrorCode::Unsupported);
        }
        if self.plain_bytes > MAX_SHARE_ITEM_BYTES {
            return Err(MobileErrorCode::BudgetExceeded);
        }
        let expected = self.plain_bytes.div_ceil(SHARE_CHUNK_BYTES as u64);
        if self.plain_bytes == 0 || self.item_id.is_nil() || u64::from(self.chunks) != expected {
            return Err(MobileErrorCode::Unsupported);
        }
        Ok(())
    }
}

mod digest_hex {
    use alloc::string::String;
    use serde::{de::Error, Deserialize, Deserializer, Serializer};

    const DIGITS: &[u8; 16] = b"0123456789abcdef";

    pub fn serialize<S: Serializer>(digest: &[u8; 32], out: S) -> Result<S::Ok, S::Error> {
        let mut text = String::with_capacity(64);
        for byte in digest {
            text.push(char::from(DIGITS[usize::from(byte >> 4)]));
            text.push(char::from(DIGITS[usize::from(byte & 15)]));
        }
        out.serialize_str(&text)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<[u8; 32], D::Error> {
        let text = String::deserialize(input)?;
        let digits = text.as_bytes();
        if digits.len() != 64 {
            return Err(D::Error::custom("digest length"));
        }
        let value = |digit: u8| {
            DIGITS
                .iter()
                .position(|known| *known == digit)
                .and_then(|at| u8::try_from(at).ok())
                .ok_or_else(|| D::Error::custom("digest digit"))
        };
        let mut digest = [0u8; 32];
        for (byte, pair) in digest.iter_mut().zip(digits.as_chunks::<2>().0) {
            *byte = (value(pair[0])? << 4) | value(pair[1])?;
        }
        Ok(digest)
    }
}

/// The home region read from a verified access token.
pub fn region_from_code(code: &str) -> Option<HomeRegion> {
    [
        HomeRegion::MeKsa,
        HomeRegion::Eu,
        HomeRegion::Us,
        HomeRegion::Ae,
    ]
    .into_iter()
    .find(|region| region.as_str() == code)
}

/// Allow a document request only to the host of the home region. There is no list of
/// alternatives to fall back to: any other host is a residency violation.
pub fn pin_document_host(region: HomeRegion, host: &str) -> Result<(), MaktabErrorCode> {
    if host == region.hostname() {
        return Ok(());
    }
    tracing::warn!(name: "region.host_rejected", region = region.as_str(), "host outside home region");
    Err(MaktabErrorCode::ResidencyViolation)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec::Vec;

    #[test]
    fn every_profile_adds_up_to_its_ceiling() {
        for profile in [
            MemoryProfile::Viewer,
            MemoryProfile::Scanner,
            MemoryProfile::ShareExtension,
        ] {
            let total: u64 = MemoryPool::ALL
                .iter()
                .map(|pool| profile.pool_bytes(*pool))
                .sum();
            assert_eq!(total, profile.ceiling_bytes(), "{}", profile.as_str());
        }
        assert_eq!(
            MemoryProfile::Viewer.pool_bytes(MemoryPool::Tiles),
            32 * MIB
        );
        assert_eq!(
            MemoryProfile::Viewer.pool_bytes(MemoryPool::Scratch),
            24 * MIB
        );
        assert_eq!(MemoryProfile::Scanner.pool_bytes(MemoryPool::Tiles), 0);
    }

    #[test]
    fn badges_have_distinct_labels_in_both_languages_and_never_upgrade() {
        let arabic: Vec<_> = SignatureBadge::ALL
            .iter()
            .map(|badge| badge.label(Locale::Ar))
            .collect();
        assert_eq!(
            arabic,
            ["موثّق", "موقّع", "تم التعديل", "تعذر التحقق", "غير موقّع"]
        );
        let english: Vec<_> = SignatureBadge::ALL
            .iter()
            .map(|badge| badge.label(Locale::En))
            .collect();
        assert_eq!(
            english,
            ["Verified", "Signed", "Modified", "Unavailable", "Unsigned"]
        );
        for badge in SignatureBadge::ALL {
            assert_eq!(
                badge.worst(SignatureBadge::Modified),
                SignatureBadge::Modified
            );
            assert_eq!(badge.worst(badge), badge);
        }
        assert_eq!(
            SignatureBadge::Verified.worst(SignatureBadge::Signed),
            SignatureBadge::Signed
        );
    }

    fn manifest(bytes: u64, chunks: u32) -> ShareManifest {
        ShareManifest {
            version: SHARE_MANIFEST_VERSION,
            item_id: Uuid::from_u128(7),
            kind: ShareItemKind::Pdf,
            chunks,
            plain_bytes: bytes,
            sha256: [0xAB; 32],
            created_unix: 1,
        }
    }

    #[test]
    fn a_manifest_states_exactly_the_chunks_its_bytes_need() {
        let chunk = SHARE_CHUNK_BYTES as u64;
        assert_eq!(manifest(1, 1).validate(), Ok(()));
        assert_eq!(manifest(chunk, 1).validate(), Ok(()));
        assert_eq!(manifest(chunk + 1, 2).validate(), Ok(()));
        for wrong in [manifest(0, 0), manifest(chunk + 1, 1), manifest(chunk, 2)] {
            assert_eq!(wrong.validate(), Err(MobileErrorCode::Unsupported));
        }
        let mut future = manifest(1, 1);
        future.version += 1;
        assert_eq!(future.validate(), Err(MobileErrorCode::Unsupported));
        assert_eq!(
            manifest(MAX_SHARE_ITEM_BYTES + 1, 8193).validate(),
            Err(MobileErrorCode::BudgetExceeded)
        );
    }

    #[test]
    fn a_manifest_round_trips_and_refuses_unknown_fields() {
        let json = serde_json::to_string(&manifest(1, 1)).unwrap();
        assert!(json.contains(&"ab".repeat(32)));
        let back: ShareManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(back, manifest(1, 1));
        let extra = json.replacen('{', "{\"path\":\"x\",", 1);
        assert!(serde_json::from_str::<ShareManifest>(&extra).is_err());
        let upper = json.replace("ab", "AB");
        assert!(serde_json::from_str::<ShareManifest>(&upper).is_err());
    }

    #[test]
    fn saudi_documents_stay_on_the_saudi_host() {
        let region = region_from_code("me-ksa").unwrap();
        assert_eq!(region.hostname(), "me.maktab.hamzalabs.dev");
        assert_eq!(pin_document_host(region, "me.maktab.hamzalabs.dev"), Ok(()));
        for other in [
            "maktab.hamzalabs.dev",
            "ae.maktab.hamzalabs.dev",
            "eu.maktab.hamzalabs.dev",
            "us.maktab.hamzalabs.dev",
            "me.maktab.hamzalabs.dev.example.com",
            "ME.maktab.hamzalabs.dev",
            "me.maktab.hamzalabs.dev:8443",
            "",
        ] {
            assert_eq!(
                pin_document_host(region, other),
                Err(MaktabErrorCode::ResidencyViolation),
                "{other}"
            );
        }
        assert_eq!(region_from_code("ME-KSA"), None);
        assert_eq!(region_from_code(""), None);
    }

    #[test]
    fn error_codes_are_stable() {
        let codes: Vec<_> = MobileErrorCode::ALL
            .iter()
            .map(|code| code.as_str().to_string())
            .collect();
        assert_eq!(
            codes,
            [
                "unsupported",
                "permission_lost",
                "budget_exceeded",
                "partial",
                "stale",
                "cancelled",
                "key_locked",
                "offline",
                "internal"
            ]
        );
    }
}

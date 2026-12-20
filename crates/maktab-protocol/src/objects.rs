//! Standard envelope object scope, purposes and storage API wire types (S04-04).
//!
//! An [`ObjectScope`] is the authenticated context `A` of one stored representation. Every
//! field is bound into the key derivation and into the AES-256-GCM associated data, so a
//! ciphertext can never be opened under a different tenant, workspace, object, version,
//! purpose or schema.

use crate::{EncryptionMode, KeyId, ObjectId, TenantId, WorkspaceId};
use serde::{Deserialize, Serialize};

/// Wire magic of the Standard envelope.
pub const ENVELOPE_MAGIC: &str = "MKS1";
/// Schema version authenticated in every Standard envelope written by this build.
pub const STANDARD_SCHEMA_VER: u16 = 1;
/// Largest plaintext chunk (4 MiB).
pub const MAX_CHUNK_BYTES: usize = 4 * 1024 * 1024;
/// Most chunks per write, including the single chunk of empty data.
pub const MAX_CHUNKS: u64 = 16_384;
/// Fresh per-write HKDF salt length.
pub const SALT_BYTES: usize = 32;
/// AES-256-GCM tag length.
pub const TAG_BYTES: usize = 16;
/// Plaintext workspace keys stay in zeroizing memory for at most this long.
pub const KEY_CACHE_SECS: u64 = 60;

macro_rules! coded {
    ($(#[$meta:meta])* $name:ident {
        $($(#[$variant_meta:meta])* $variant:ident = $code:literal),+ $(,)?
    }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            $($(#[$variant_meta])* $variant,)+
        }

        impl $name {
            /// Every variant, in declaration order.
            pub fn all() -> &'static [Self] {
                &[$(Self::$variant,)+]
            }

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $code,)+
                }
            }

            /// Exact, case-sensitive inverse of [`Self::as_str`].
            pub fn from_code(code: &str) -> Option<Self> {
                match code {
                    $($code => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

pub(crate) use coded;

/// Fixed v1 purpose codes. A code is never reused for another representation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Original,
    CrdtUpdate,
    Snapshot,
    PreservationManifest,
    Projection,
    Preview,
    Tile,
    Extraction,
    Attachment,
    Export,
    SignedPdf,
    Quarantine,
}

impl Purpose {
    pub const ALL: [Self; 12] = [
        Self::Original,
        Self::CrdtUpdate,
        Self::Snapshot,
        Self::PreservationManifest,
        Self::Projection,
        Self::Preview,
        Self::Tile,
        Self::Extraction,
        Self::Attachment,
        Self::Export,
        Self::SignedPdf,
        Self::Quarantine,
    ];

    /// Authenticated purpose code (1 through 12).
    pub const fn code(self) -> u8 {
        match self {
            Self::Original => 1,
            Self::CrdtUpdate => 2,
            Self::Snapshot => 3,
            Self::PreservationManifest => 4,
            Self::Projection => 5,
            Self::Preview => 6,
            Self::Tile => 7,
            Self::Extraction => 8,
            Self::Attachment => 9,
            Self::Export => 10,
            Self::SignedPdf => 11,
            Self::Quarantine => 12,
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|purpose| purpose.code() == code)
    }

    /// Server-produced representations of a Standard original. Vault objects never have
    /// one: the server cannot read Vault plaintext to derive anything from it.
    pub const fn is_derivative(self) -> bool {
        matches!(
            self,
            Self::Projection
                | Self::Preview
                | Self::Tile
                | Self::Extraction
                | Self::Export
                | Self::SignedPdf
        )
    }
}

/// Authenticated scope of one stored representation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct ObjectScope {
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub object_id: ObjectId,
    pub version: u64,
    pub purpose: Purpose,
    pub schema_ver: u16,
}

/// Lifecycle of a workspace data-encryption-key generation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyStatus {
    /// The single generation new writes use.
    Active,
    /// Decrypt-only while background re-encryption drains it.
    Retiring,
    /// Emergency stop. No unwrap, no new work.
    Disabled,
    /// Drained, past retention and hold review. Never unwrapped again.
    Retired,
}

impl KeyStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Retiring => "retiring",
            Self::Disabled => "disabled",
            Self::Retired => "retired",
        }
    }

    pub const fn may_encrypt(self) -> bool {
        matches!(self, Self::Active)
    }

    pub const fn may_decrypt(self) -> bool {
        matches!(self, Self::Active | Self::Retiring)
    }
}

/// `POST /workspaces/{id}/objects` body. The mode is mandatory and never inferred from a
/// filename, a media type or a client flag.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateObjectRequest {
    pub object_id: ObjectId,
    pub mode: EncryptionMode,
    #[serde(default)]
    pub parent_id: Option<ObjectId>,
}

/// `201` body of object creation and of a version write.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectHead {
    pub object_id: ObjectId,
    pub mode: EncryptionMode,
    pub head_version: u64,
}

/// Reference to the key generation that sealed a Standard representation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct KeyGeneration {
    pub dek_id: KeyId,
    pub generation: u64,
}

coded! {
    /// Storage API failures. Hidden and missing objects are indistinguishable.
    StorageErrorCode {
        InvalidRequest = "invalid_request",
        NotFound = "not_found",
        Forbidden = "forbidden",
        ModeMismatch = "mode_mismatch",
        IdempotencyConflict = "idempotency_conflict",
        PreconditionRequired = "precondition_required",
        StaleHead = "stale_head",
        TooLarge = "too_large",
        StepUpRequired = "step_up_required",
        Unavailable = "unavailable",
    }
}

impl StorageErrorCode {
    pub const fn http_status(self) -> u16 {
        match self {
            Self::InvalidRequest => 400,
            Self::NotFound => 404,
            Self::Forbidden | Self::StepUpRequired => 403,
            Self::ModeMismatch | Self::IdempotencyConflict => 409,
            Self::PreconditionRequired => 428,
            Self::StaleHead => 412,
            Self::TooLarge => 413,
            Self::Unavailable => 503,
        }
    }

    /// Generic English text. Never carries identifiers, paths or upstream detail.
    pub const fn message_en(self) -> &'static str {
        match self {
            Self::InvalidRequest => "The request is not valid.",
            Self::NotFound => "This item was not found.",
            Self::Forbidden => "You do not have permission to do this.",
            Self::ModeMismatch => "The protection mode of an item cannot be changed.",
            Self::IdempotencyConflict => "This request key was already used for another request.",
            Self::PreconditionRequired => "The current version is required to save changes.",
            Self::StaleHead => "The item changed. Reload it and try again.",
            Self::TooLarge => "The item is too large.",
            Self::StepUpRequired => "Confirm your identity again to continue.",
            Self::Unavailable => "The service is temporarily unavailable. Try again shortly.",
        }
    }

    /// Generic Arabic text with the same meaning as [`Self::message_en`].
    pub const fn message_ar(self) -> &'static str {
        match self {
            Self::InvalidRequest => "الطلب غير صالح.",
            Self::NotFound => "لم يتم العثور على هذا العنصر.",
            Self::Forbidden => "ليست لديك صلاحية لتنفيذ هذا الإجراء.",
            Self::ModeMismatch => "لا يمكن تغيير وضع حماية العنصر.",
            Self::IdempotencyConflict => "استُخدم مفتاح الطلب هذا لطلب آخر من قبل.",
            Self::PreconditionRequired => "يلزم تحديد النسخة الحالية لحفظ التغييرات.",
            Self::StaleHead => "تغيّر العنصر. أعد تحميله ثم حاول مرة أخرى.",
            Self::TooLarge => "حجم العنصر كبير جدًا.",
            Self::StepUpRequired => "أكّد هويتك مرة أخرى للمتابعة.",
            Self::Unavailable => "الخدمة غير متاحة مؤقتًا. حاول مرة أخرى بعد قليل.",
        }
    }
}

coded! {
    /// Allowlisted `outcome` values of `storage.authorize`, `kms.unwrap`, `envelope.open`
    /// and `rotation.commit`.
    StorageOutcome {
        Authorized = "authorized",
        Denied = "denied",
        Unwrapped = "unwrapped",
        Cached = "cached",
        Opened = "opened",
        Sealed = "sealed",
        Published = "published",
        Committed = "committed",
        Rejected = "rejected",
        Unavailable = "unavailable",
    }
}

coded! {
    /// Allowlisted `reason` values of the storage events. No free text.
    StorageReason {
        None = "none",
        NoScope = "no_scope",
        WrongRegion = "wrong_region",
        Hidden = "hidden",
        Membership = "membership",
        Permission = "permission",
        Mode = "mode",
        StaleGrant = "stale_grant",
        ExpiredGrant = "expired_grant",
        StepUp = "step_up",
        KeyDisabled = "key_disabled",
        KeyMissing = "key_missing",
        Kms = "kms",
        Store = "store",
        Blob = "blob",
        Tampered = "tampered",
        Digest = "digest",
        SaltReuse = "salt_reuse",
        StaleHead = "stale_head",
        Held = "held",
        InUse = "in_use",
        Rewrap = "rewrap",
        Reencrypt = "reencrypt",
        Rotate = "rotate",
        Retire = "retire",
        Disable = "disable",
    }
}

/// Coarse size bucket for diagnostics. Exact sizes are never logged.
pub const fn size_bucket(bytes: u64) -> &'static str {
    match bytes {
        0 => "empty",
        1..=65_536 => "le_64k",
        65_537..=1_048_576 => "le_1m",
        1_048_577..=16_777_216 => "le_16m",
        16_777_217..=67_108_864 => "le_64m",
        _ => "over_limit",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use uuid::Uuid;

    #[test]
    fn purpose_codes_are_the_frozen_one_through_twelve() {
        let codes: alloc::vec::Vec<u8> = Purpose::ALL.iter().map(|p| p.code()).collect();
        assert_eq!(codes, (1..=12).collect::<alloc::vec::Vec<u8>>());
        assert_eq!(Purpose::Original.code(), 1);
        assert_eq!(Purpose::CrdtUpdate.code(), 2);
        assert_eq!(Purpose::Snapshot.code(), 3);
        assert_eq!(Purpose::PreservationManifest.code(), 4);
        assert_eq!(Purpose::Projection.code(), 5);
        assert_eq!(Purpose::Preview.code(), 6);
        assert_eq!(Purpose::Tile.code(), 7);
        assert_eq!(Purpose::Extraction.code(), 8);
        assert_eq!(Purpose::Attachment.code(), 9);
        assert_eq!(Purpose::Export.code(), 10);
        assert_eq!(Purpose::SignedPdf.code(), 11);
        assert_eq!(Purpose::Quarantine.code(), 12);
        for purpose in Purpose::ALL {
            assert_eq!(Purpose::from_code(purpose.code()), Some(purpose));
        }
        assert_eq!(Purpose::from_code(0), None);
        assert_eq!(Purpose::from_code(13), None);
    }

    #[test]
    fn create_requires_an_explicit_mode() {
        let id = Uuid::from_u128(7).to_string();
        let ok: CreateObjectRequest =
            serde_json::from_str(&alloc::format!(r#"{{"object_id":"{id}","mode":"vault"}}"#))
                .unwrap();
        assert_eq!(ok.mode, EncryptionMode::Vault);
        assert_eq!(ok.parent_id, None);
        for bad in [
            alloc::format!(r#"{{"object_id":"{id}"}}"#),
            alloc::format!(r#"{{"object_id":"{id}","mode":"Standard"}}"#),
            alloc::format!(r#"{{"object_id":"{id}","mode":"standard","filename":"a.pdf"}}"#),
            alloc::format!(r#"{{"object_id":"{id}","mode":null}}"#),
        ] {
            assert!(serde_json::from_str::<CreateObjectRequest>(&bad).is_err());
        }
    }

    #[test]
    fn error_codes_map_to_statuses_and_bilingual_text() {
        assert_eq!(StorageErrorCode::NotFound.http_status(), 404);
        assert_eq!(StorageErrorCode::ModeMismatch.http_status(), 409);
        assert_eq!(StorageErrorCode::StaleHead.http_status(), 412);
        assert_eq!(StorageErrorCode::Unavailable.http_status(), 503);
        for code in StorageErrorCode::all() {
            assert_eq!(StorageErrorCode::from_code(code.as_str()), Some(*code));
            assert!(code.message_en().is_ascii());
            assert!(code
                .message_ar()
                .chars()
                .any(|c| ('\u{0600}'..='\u{06ff}').contains(&c)));
        }
        for outcome in StorageOutcome::all() {
            assert_eq!(StorageOutcome::from_code(outcome.as_str()), Some(*outcome));
        }
        for reason in StorageReason::all() {
            assert_eq!(StorageReason::from_code(reason.as_str()), Some(*reason));
        }
        assert_eq!(StorageReason::from_code("free text"), None);
    }

    #[test]
    fn size_buckets_are_coarse() {
        assert_eq!(size_bucket(0), "empty");
        assert_eq!(size_bucket(1), "le_64k");
        assert_eq!(size_bucket(65_537), "le_1m");
        assert_eq!(size_bucket(4 * 1024 * 1024), "le_16m");
        assert_eq!(size_bucket(64 * 1024 * 1024), "le_64m");
        assert_eq!(size_bucket(u64::MAX), "over_limit");
    }

    #[test]
    fn key_status_gates_encryption_and_decryption() {
        assert!(KeyStatus::Active.may_encrypt() && KeyStatus::Active.may_decrypt());
        assert!(!KeyStatus::Retiring.may_encrypt() && KeyStatus::Retiring.may_decrypt());
        for closed in [KeyStatus::Disabled, KeyStatus::Retired] {
            assert!(!closed.may_encrypt() && !closed.may_decrypt());
        }
    }
}

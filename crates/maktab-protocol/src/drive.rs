//! Shared Maktab Drive wire types, error codes, telemetry enums and invariants (S06-01).
//!
//! All identifiers are opaque regional references. Raw storage URLs, content digests,
//! deduplication status and cryptographic keys never appear in client responses or logs.

use crate::auth::UnixTime;
use crate::{ActorId, HomeRegion, OperationId, TenantId, WorkspaceId};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Maximum closure depth from workspace root (`0..=128`).
pub const MAX_TREE_DEPTH: u32 = 128;

/// Trash recovery window in hours (30 days = 720 hours).
pub const TRASH_RETENTION_HOURS: u64 = 720;

/// Trash recovery window in seconds (`720 * 3600`).
pub const TRASH_RETENTION_SECS: u64 = TRASH_RETENTION_HOURS * 3600;

/// Maximum trimmed item name length in Unicode scalar values (matching SQL `length(btrim(name))`).
pub const MAX_ITEM_NAME_CHARS: usize = 255;

/// Default maximum upload payload size policy (64 MiB).
pub const DEFAULT_MAX_UPLOAD_BYTES: u64 = 64 * 1024 * 1024;

/// Default upload reservation lease TTL (15 minutes).
pub const DEFAULT_UPLOAD_LEASE_SECS: u64 = 15 * 60;

/// Maximum page size for item listing endpoints.
pub const MAX_LIST_PAGE_SIZE: u32 = 100;

const REDACTED: &str = "[REDACTED]";

macro_rules! drive_ids {
    ($($name:ident),+ $(,)?) => {$(
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);
    )+};
}

drive_ids!(ItemId, VersionId, ObjectId, DekId, EventId, LeaseId);

/// Workspace-private deduplication identifier:
/// `HMAC-SHA-256(K_dedup[workspace, purpose], SHA-256(bytes))`.
///
/// Never expose in public responses or diagnostic logs.
#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct BlobId(pub [u8; 32]);

impl BlobId {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for BlobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BlobId([REDACTED])")
    }
}

/// Workspace-private physical object address:
/// `HMAC-SHA-256(workspace_address_key, SHA-256(sealed_bytes))`.
///
/// Separate from [`BlobId`] and never exposed to clients or diagnostic logs.
#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct StorageMac(pub [u8; 32]);

impl StorageMac {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Lowercase hex encoding for private regional object-store addressing only.
    pub fn to_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for byte in self.0 {
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
        out
    }

    /// Parse 64 lowercase hexadecimal characters into a [`StorageMac`].
    pub fn from_hex(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.len() != 64 {
            return None;
        }
        let nibble = |c: u8| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            _ => None,
        };
        let mut out = [0u8; 32];
        for (i, slot) in out.iter_mut().enumerate() {
            let hi = nibble(bytes[i * 2])?;
            let lo = nibble(bytes[i * 2 + 1])?;
            *slot = (hi << 4) | lo;
        }
        Some(Self(out))
    }
}

impl fmt::Debug for StorageMac {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StorageMac([REDACTED])")
    }
}

/// Monotonic per-item optimistic concurrency revision.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Revision(pub i64);

impl Revision {
    pub const INITIAL: Self = Self(1);

    pub const fn value(self) -> i64 {
        self.0
    }
}

/// Monotonic workspace ACL invalidation epoch.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AclEpoch(pub i64);

/// Monotonic per-document collaboration epoch.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DocEpoch(pub i64);

/// Recovery deadline after which a trashed item is eligible for permanent purge.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Deadline(pub UnixTime);

impl Deadline {
    /// Compute the canonical 720-hour (30-day) recovery deadline from `trashed_at`.
    pub const fn from_trashed_at(trashed_at: UnixTime) -> Self {
        Self(trashed_at.plus(TRASH_RETENTION_SECS))
    }

    pub const fn unix_time(self) -> UnixTime {
        self.0
    }
}

macro_rules! drive_codes {
    (
        $(#[$meta:meta])*
        pub enum $name:ident { $($variant:ident => $code:literal),+ $(,)? }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $code)] $variant,)+
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $code,)+
                }
            }

            pub fn from_code(code: &str) -> Option<Self> {
                match code {
                    $($code => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

drive_codes! {
    /// Drive item kinds matching `drive_items.kind`.
    pub enum ItemKind {
        Folder => "folder",
        Nosos => "nosos",
        Jadawel => "jadawel",
        Shara2e7 => "shara2e7",
        Rosoom => "rosoom",
        Wathaeq => "wathaeq",
        File => "file",
    }
}

impl ItemKind {
    pub const fn is_folder(self) -> bool {
        matches!(self, Self::Folder)
    }
}

drive_codes! {
    /// Inheritance boundary matching `drive_items.boundary`.
    pub enum AccessBoundary {
        Inherit => "inherit",
        Restricted => "restricted",
    }
}

drive_codes! {
    /// Version lineage kind matching `versions.kind`.
    pub enum VersionKind {
        Import => "import",
        Auto => "auto",
        Named => "named",
        Restore => "restore",
        Export => "export",
        Template => "template",
    }
}

drive_codes! {
    /// Blob storage lifecycle state matching `blobs.state`.
    pub enum BlobState {
        Ready => "ready",
        Deleting => "deleting",
    }
}

drive_codes! {
    /// Upload reservation state matching `uploads.state`.
    pub enum UploadState {
        Open => "open",
        Committed => "committed",
        Expired => "expired",
    }
}

drive_codes! {
    /// Purpose-separated blob categories matching Epic 4 §4A and S06-01.
    pub enum BlobPurpose {
        Original => "original",
        CrdtUpdate => "crdt_update",
        Snapshot => "snapshot",
        Manifest => "manifest",
        Projection => "projection",
        Preview => "preview",
        Tile => "tile",
        Extraction => "extraction",
        Attachment => "attachment",
        Export => "export",
        SignedPdf => "signed_pdf",
        Quarantine => "quarantine",
    }
}

impl BlobPurpose {
    /// Fixed unsigned integer purpose code bound into the MKS1 authenticated header `A`.
    pub const fn code(self) -> u16 {
        match self {
            Self::Original => 1,
            Self::CrdtUpdate => 2,
            Self::Snapshot => 3,
            Self::Manifest => 4,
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

    pub const fn from_u16(code: u16) -> Option<Self> {
        match code {
            1 => Some(Self::Original),
            2 => Some(Self::CrdtUpdate),
            3 => Some(Self::Snapshot),
            4 => Some(Self::Manifest),
            5 => Some(Self::Projection),
            6 => Some(Self::Preview),
            7 => Some(Self::Tile),
            8 => Some(Self::Extraction),
            9 => Some(Self::Attachment),
            10 => Some(Self::Export),
            11 => Some(Self::SignedPdf),
            12 => Some(Self::Quarantine),
            _ => None,
        }
    }
}

drive_codes! {
    /// Coarse byte buckets for Drive telemetry (`quota.reserve`, `blob.finalize`).
    pub enum ByteBucket {
        Empty => "empty",
        Le64K => "le_64k",
        Le1M => "le_1m",
        Le16M => "le_16m",
        Le64M => "le_64m",
        Gt64M => "gt_64m",
    }
}

impl ByteBucket {
    pub const fn from_bytes(bytes: u64) -> Self {
        if bytes == 0 {
            Self::Empty
        } else if bytes <= 64 * 1024 {
            Self::Le64K
        } else if bytes <= 1024 * 1024 {
            Self::Le1M
        } else if bytes <= 16 * 1024 * 1024 {
            Self::Le16M
        } else if bytes <= 64 * 1024 * 1024 {
            Self::Le64M
        } else {
            Self::Gt64M
        }
    }
}

drive_codes! {
    /// Hold evaluation result for `trash.purge` telemetry.
    pub enum HoldResult {
        None => "none",
        LegalHold => "legal_hold",
        SnapshotPin => "snapshot_pin",
        SigningRetention => "signing_retention",
        NestedTombstone => "nested_tombstone",
    }
}

drive_codes! {
    /// Allowlisted Drive span/event outcomes for structured JSON telemetry.
    pub enum DriveOutcome {
        Moved => "moved",
        Reserved => "reserved",
        Finalized => "finalized",
        Replayed => "replayed",
        Trashed => "trashed",
        Restored => "restored",
        Purged => "purged",
        SkippedHeld => "skipped_held",
        QuotaExceeded => "quota_exceeded",
        GcMarked => "gc_marked",
        GcDeleted => "gc_deleted",
        Reconciled => "reconciled",
    }
}

drive_codes! {
    /// Stable Drive error codes mapped to HTTP statuses and bilingual EN/AR messages.
    pub enum DriveErrorCode {
        WrongRegion => "wrong_region",
        Unauthenticated => "unauthenticated",
        Forbidden => "forbidden",
        NotFound => "not_found",
        Conflict => "conflict",
        RevisionConflict => "revision_conflict",
        IdempotencyConflict => "idempotency_conflict",
        QuotaExceeded => "quota_exceeded",
        PayloadTooLarge => "payload_too_large",
        InvalidInput => "invalid_input",
        MaxDepthExceeded => "max_depth_exceeded",
        CycleDetected => "cycle_detected",
        VaultBoundaryViolation => "vault_boundary_violation",
        ImmutableHomeRegion => "immutable_home_region",
        LegalHoldActive => "legal_hold_active",
        BlobDeleting => "blob_deleting",
        UploadExpired => "upload_expired",
        ParentUnavailable => "parent_unavailable",
        RateLimited => "rate_limited",
        RouteClosed => "route_closed",
        Unavailable => "unavailable",
    }
}

impl DriveErrorCode {
    /// Canonical HTTP status code per S06-01.
    pub const fn http_status(self) -> u16 {
        match self {
            Self::WrongRegion => 403,
            Self::Unauthenticated => 401,
            Self::Forbidden | Self::VaultBoundaryViolation => 403,
            Self::NotFound => 404,
            Self::Conflict
            | Self::RevisionConflict
            | Self::IdempotencyConflict
            | Self::QuotaExceeded
            | Self::ImmutableHomeRegion
            | Self::LegalHoldActive
            | Self::BlobDeleting
            | Self::UploadExpired
            | Self::ParentUnavailable => 409,
            Self::PayloadTooLarge => 413,
            Self::InvalidInput | Self::MaxDepthExceeded | Self::CycleDetected => 422,
            Self::RateLimited => 429,
            Self::RouteClosed | Self::Unavailable => 503,
        }
    }

    /// English user-safe error message (never includes secrets, paths, or SQL details).
    pub const fn message_en(self) -> &'static str {
        match self {
            Self::WrongRegion => "This workspace is hosted in a different region.",
            Self::Unauthenticated => "Sign in to continue.",
            Self::Forbidden => "You do not have permission to perform this action.",
            Self::NotFound => "The requested item could not be found.",
            Self::Conflict => "The request conflicted with the current state.",
            Self::RevisionConflict => "The item was modified. Refresh and try again.",
            Self::IdempotencyConflict => {
                "This operation key was already used with different request data."
            }
            Self::QuotaExceeded => "Workspace storage quota has been exceeded.",
            Self::PayloadTooLarge => "The uploaded file exceeds the maximum allowed size.",
            Self::InvalidInput => "The request contains invalid data.",
            Self::MaxDepthExceeded => "Maximum folder nesting depth (128) would be exceeded.",
            Self::CycleDetected => "A folder cannot be moved into itself or one of its subfolders.",
            Self::VaultBoundaryViolation => {
                "Items cannot cross between Standard storage and Private Vault."
            }
            Self::ImmutableHomeRegion => "A workspace home region cannot be changed.",
            Self::LegalHoldActive => "This item is protected by an active retention hold.",
            Self::BlobDeleting => {
                "This storage object is being reclaimed. Retry the upload shortly."
            }
            Self::UploadExpired => "The upload reservation has expired. Start a new upload.",
            Self::ParentUnavailable => {
                "The original parent folder is unavailable. Choose another destination folder."
            }
            Self::RateLimited => "Too many requests. Please wait before retrying.",
            Self::RouteClosed => "Drive data routes are not yet enabled for this workspace.",
            Self::Unavailable => "The service is temporarily unavailable. Please try again.",
        }
    }

    /// Arabic user-safe error message (never includes secrets, paths, or SQL details).
    pub const fn message_ar(self) -> &'static str {
        match self {
            Self::WrongRegion => "مساحة العمل هذه مستضافة في منطقة أخرى.",
            Self::Unauthenticated => "يرجى تسجيل الدخول للمتابعة.",
            Self::Forbidden => "ليست لديك صلاحية لتنفيذ هذا الإجراء.",
            Self::NotFound => "تعذّر العثور على العنصر المطلوب.",
            Self::Conflict => "تعارض الطلب مع الحالة الحالية.",
            Self::RevisionConflict => "تم تعديل العنصر. حدّث الصفحة وحاول مجددًا.",
            Self::IdempotencyConflict => "تم استخدام مفتاح العملية مسبقًا ببيانات طلب مختلفة.",
            Self::QuotaExceeded => "تم تجاوز حد التخزين المتاح لمساحة العمل.",
            Self::PayloadTooLarge => "يتجاوز حجم الملف المرفوع الحد الأقصى المسموح به.",
            Self::InvalidInput => "يحتوي الطلب على بيانات غير صالحة.",
            Self::MaxDepthExceeded => "تجاوز الحد الأقصى لتداخل المجلدات (١٢٨).",
            Self::CycleDetected => "لا يمكن نقل مجلد إلى داخله أو إلى أحد مجلداته الفرعية.",
            Self::VaultBoundaryViolation => {
                "لا يمكن نقل العناصر بين التخزين القياسي والخزنة الخاصة."
            }
            Self::ImmutableHomeRegion => "لا يمكن تغيير المنطقة الأساسية لمساحة العمل.",
            Self::LegalHoldActive => "هذا العنصر محمي بحفظ قانوني أو احتفاظ نشط.",
            Self::BlobDeleting => "جارٍ استرداد كائن التخزين. يرجى إعادة المحاولة بعد قليل.",
            Self::UploadExpired => "انتهت صلاحية حجز الرفع. ابدأ عملية رفع جديدة.",
            Self::ParentUnavailable => "المجلد الأصلي غير متاح. اختر مجلدًا بديلًا للاستعادة.",
            Self::RateLimited => "طلبات كثيرة جدًا. يرجى الانتظار قبل إعادة المحاولة.",
            Self::RouteClosed => "مسارات بيانات الملفات غير مفعّلة بعد لهذه المساحة.",
            Self::Unavailable => "الخدمة غير متاحة مؤقتًا. يرجى المحاولة لاحقًا.",
        }
    }

    pub fn to_api_error(self, retry_after_secs: Option<u64>) -> DriveApiError {
        DriveApiError {
            code: self,
            message_ar: String::from(self.message_ar()),
            message_en: String::from(self.message_en()),
            retry_after_secs,
            reason: None,
            limit: None,
        }
    }
}

drive_codes! {
    /// Why a file cannot become a template. Each one is said to the person in Arabic and
    /// English, so they know what to change.
    pub enum TemplateRefusal {
        Damaged => "damaged",
        NotSupported => "not_supported",
        StrictFormat => "strict_format",
        TextEncoding => "text_encoding",
        TooLarge => "too_large",
        Chart => "chart",
        SmartArt => "smart_art",
        TextBox => "text_box",
        TextOverPicture => "text_over_picture",
        Equation => "equation",
        EmbeddedObject => "embedded_object",
        SheetDrawing => "sheet_drawing",
        PictureFormat => "picture_format",
        Versions => "versions",
        HiddenFormatting => "hidden_formatting",
        LabelFormatting => "label_formatting",
        NothingVisible => "nothing_visible",
        Unknown => "unknown",
    }
}

impl TemplateRefusal {
    pub const fn message_en(self) -> &'static str {
        match self {
            Self::Damaged => "The file is damaged or can't be read.",
            Self::NotSupported => {
                "Only Word, Excel, PowerPoint and diagram files can become templates."
            }
            Self::StrictFormat => {
                "The file is saved as Strict Open XML. Save it in the standard format and try again."
            }
            Self::TextEncoding => {
                "Part of the file uses a text encoding other than UTF-8. Save it again and try again."
            }
            Self::TooLarge => "The file is too large or has too many parts.",
            Self::Chart => "The file contains a chart. Charts can't be in templates yet.",
            Self::SmartArt => "The file contains a SmartArt graphic. It can't be in templates yet.",
            Self::TextBox => {
                "The file contains a text box or a drawn shape. These can't be in templates yet."
            }
            Self::TextOverPicture => {
                "Text is placed over a picture, where it can't be checked for hidden text."
            }
            Self::Equation => "The file contains an equation. Equations can't be in templates yet.",
            Self::EmbeddedObject => {
                "The file contains an embedded file, video, sound or control."
            }
            Self::SheetDrawing => {
                "The spreadsheet contains pictures or shapes. These can't be in templates yet."
            }
            Self::PictureFormat => {
                "The file contains a picture in a format that isn't supported. Use PNG, JPEG, GIF or WebP."
            }
            Self::Versions => {
                "Part of the file shows different content in different versions of Office."
            }
            Self::HiddenFormatting => {
                "Part of the file is formatted in a way that can't be checked for hidden content."
            }
            Self::LabelFormatting => {
                "A label in the diagram uses formatting that can't be checked for hidden text."
            }
            Self::NothingVisible => "Nothing visible would be left in the template.",
            Self::Unknown => "The file contains content that can't be checked yet.",
        }
    }

    pub const fn message_ar(self) -> &'static str {
        match self {
            Self::Damaged => "الملف تالف أو تتعذر قراءته.",
            Self::NotSupported => "يمكن أن تصبح قوالبَ ملفاتُ Word وExcel وPowerPoint والمخططات فقط.",
            Self::StrictFormat => {
                "الملف محفوظ بصيغة Strict Open XML. احفظه بالصيغة العادية ثم أعد المحاولة."
            }
            Self::TextEncoding => {
                "يستخدم جزء من الملف ترميزًا للنص غير UTF-8. احفظه من جديد ثم أعد المحاولة."
            }
            Self::TooLarge => "الملف كبير جدًا أو فيه أجزاء كثيرة جدًا.",
            Self::Chart => "يحتوي الملف على رسم بياني، ولا يمكن وضع الرسوم البيانية في القوالب بعد.",
            Self::SmartArt => "يحتوي الملف على رسم SmartArt، ولا يمكن وضعه في القوالب بعد.",
            Self::TextBox => "يحتوي الملف على مربع نص أو شكل مرسوم، ولا يمكن وضعهما في القوالب بعد.",
            Self::TextOverPicture => "يوجد نص فوق صورة، ولا يمكن التحقق هناك من خلوّه من نص مخفي.",
            Self::Equation => "يحتوي الملف على معادلة، ولا يمكن وضع المعادلات في القوالب بعد.",
            Self::EmbeddedObject => "يحتوي الملف على ملف مضمَّن أو فيديو أو صوت أو عنصر تحكم.",
            Self::SheetDrawing => {
                "يحتوي جدول البيانات على صور أو أشكال، ولا يمكن وضعها في القوالب بعد."
            }
            Self::PictureFormat => {
                "يحتوي الملف على صورة بصيغة غير مدعومة. استخدم PNG أو JPEG أو GIF أو WebP."
            }
            Self::HiddenFormatting => {
                "جزء من الملف منسَّق بطريقة يتعذر معها التحقق من خلوّه من محتوى مخفي."
            }
            Self::LabelFormatting => {
                "تستخدم تسمية في المخطط تنسيقًا يتعذر معه التحقق من خلوّها من نص مخفي."
            }
            Self::NothingVisible => "لن يبقى في القالب شيء ظاهر.",
            Self::Versions => "يعرض جزء من الملف محتوى مختلفًا في إصدارات Office المختلفة.",
            Self::Unknown => "يحتوي الملف على محتوى لا يمكن التحقق منه بعد.",
        }
    }
}

impl core::error::Error for DriveErrorCode {}

/// Bilingual REST error body returned by Drive routes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DriveApiError {
    pub code: DriveErrorCode,
    pub message_ar: String,
    pub message_en: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
    /// Why a file could not become a template, when that is the error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<TemplateRefusal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
}

/// Validate a Drive item name against the SQL constraint `length(btrim(name)) BETWEEN 1 AND 255`
/// and reject NUL/control characters.
pub fn validate_item_name(name: &str) -> Result<(), DriveErrorCode> {
    let trimmed = name.trim();
    let chars = trimmed.chars().count();
    if chars == 0 || chars > MAX_ITEM_NAME_CHARS {
        return Err(DriveErrorCode::InvalidInput);
    }
    if name.chars().any(char::is_control) {
        return Err(DriveErrorCode::InvalidInput);
    }
    Ok(())
}

/// Workspace scoping tuple bound into every regional PostgreSQL transaction.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct DriveScope {
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub region: HomeRegion,
}

/// `POST W/items` request body.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateItemRequest {
    pub parent_id: ItemId,
    pub kind: ItemKind,
    pub name: String,
    #[serde(default)]
    pub vault: bool,
}

impl fmt::Debug for CreateItemRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateItemRequest")
            .field("parent_id", &self.parent_id)
            .field("kind", &self.kind)
            .field("name", &REDACTED)
            .field("vault", &self.vault)
            .finish()
    }
}

/// `PATCH I` request body.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchItemRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub parent_id: Option<ItemId>,
    pub expected_revision: Revision,
}

impl fmt::Debug for PatchItemRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PatchItemRequest")
            .field("has_name", &self.name.is_some())
            .field("parent_id", &self.parent_id)
            .field("expected_revision", &self.expected_revision)
            .finish()
    }
}

/// Authorized item summary returned by `GET W/items` and `GET W/trash`.
/// Never contains raw storage URLs, blob digests, or encryption keys.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct DriveItemSummary {
    pub item_id: ItemId,
    pub parent_id: Option<ItemId>,
    pub kind: ItemKind,
    pub name: String,
    pub owner_id: ActorId,
    pub boundary: AccessBoundary,
    pub vault: bool,
    pub head_id: Option<VersionId>,
    pub doc_epoch: DocEpoch,
    pub revision: Revision,
    pub trashed_at: Option<UnixTime>,
    pub purge_after: Option<Deadline>,
    pub legal_hold: bool,
}

impl fmt::Debug for DriveItemSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DriveItemSummary")
            .field("item_id", &self.item_id)
            .field("kind", &self.kind)
            .field("name", &REDACTED)
            .field("vault", &self.vault)
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

/// Paginated `GET W/items` response with opaque cursor.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ListItemsResponse {
    pub items: Vec<DriveItemSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// `POST I/restore` request body.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreItemRequest {
    #[serde(default)]
    pub parent_id: Option<ItemId>,
}

/// Member-visible workspace quota counters (`GET W/quota`).
/// Trash is never counted as free space; encryption overhead is tracked separately.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct QuotaSummary {
    pub quota_bytes: u64,
    pub used_bytes: u64,
    pub reserved_bytes: u64,
    pub available_bytes: u64,
    pub encryption_overhead_bytes: u64,
}

impl QuotaSummary {
    pub const fn new(
        quota_bytes: u64,
        used_bytes: u64,
        reserved_bytes: u64,
        encryption_overhead_bytes: u64,
    ) -> Self {
        let available_bytes = quota_bytes
            .saturating_sub(used_bytes)
            .saturating_sub(reserved_bytes);
        Self {
            quota_bytes,
            used_bytes,
            reserved_bytes,
            available_bytes,
            encryption_overhead_bytes,
        }
    }
}

/// `POST I/uploads` request body.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateUploadRequest {
    pub max_bytes: u64,
}

/// `POST I/uploads` 201 response.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CreateUploadResponse {
    pub op_id: OperationId,
    pub expires_at: UnixTime,
}

/// `POST I/uploads/{op}/commit` request body.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitUploadRequest {
    pub expected_head: Option<VersionId>,
    pub kind: VersionKind,
    #[serde(default)]
    pub restored_from: Option<VersionId>,
}

/// `POST I/uploads/{op}/commit` 201 response.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CommitUploadResponse {
    pub version_id: VersionId,
    pub seq: i64,
    pub revision: Revision,
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn error_codes_have_bilingual_non_empty_messages_and_round_trip() {
        for code in DriveErrorCode::ALL {
            assert_eq!(DriveErrorCode::from_code(code.as_str()), Some(*code));
            assert!(!code.message_en().trim().is_empty(), "{code}");
            assert!(!code.message_ar().trim().is_empty(), "{code}");
            assert!((400..=599).contains(&code.http_status()), "{code}");
        }
        assert_eq!(DriveErrorCode::QuotaExceeded.as_str(), "quota_exceeded");
        assert_eq!(DriveErrorCode::QuotaExceeded.http_status(), 409);
        assert_eq!(DriveErrorCode::PayloadTooLarge.http_status(), 413);
        assert_eq!(DriveErrorCode::NotFound.http_status(), 404);
        assert_eq!(DriveErrorCode::Forbidden.http_status(), 403);
        assert_eq!(DriveErrorCode::InvalidInput.http_status(), 422);
        assert_eq!(DriveErrorCode::RateLimited.http_status(), 429);
    }

    #[test]
    fn blob_purpose_codes_are_unique_and_invertible() {
        for purpose in BlobPurpose::ALL {
            assert_eq!(BlobPurpose::from_code(purpose.as_str()), Some(*purpose));
            assert_eq!(BlobPurpose::from_u16(purpose.code()), Some(*purpose));
        }
        assert_eq!(BlobPurpose::from_u16(0), None);
        assert_eq!(BlobPurpose::from_u16(999), None);
    }

    #[test]
    fn sensitive_drive_types_redact_debug_output() {
        let blob = BlobId::from_bytes([0xAB; 32]);
        let mac = StorageMac::from_bytes([0xCD; 32]);
        assert_eq!(format!("{blob:?}"), "BlobId([REDACTED])");
        assert_eq!(format!("{mac:?}"), "StorageMac([REDACTED])");
        assert_eq!(StorageMac::from_hex(&mac.to_hex()), Some(mac));
        assert_eq!(StorageMac::from_hex("SHORT"), None);
        assert_eq!(StorageMac::from_hex(&"A".repeat(64)), None);

        let req = CreateItemRequest {
            parent_id: ItemId(Uuid::from_u128(1)),
            kind: ItemKind::Nosos,
            name: String::from("SECRET_CONTRACT_عقد.docx"),
            vault: false,
        };
        assert!(!format!("{req:?}").contains("SECRET_CONTRACT"));
        assert!(!format!("{req:?}").contains("عقد"));
    }

    #[test]
    fn item_name_validation_matches_sql_bounds() {
        assert_eq!(validate_item_name("عقد ٢٠٢٦.docx"), Ok(()));
        assert_eq!(validate_item_name("   "), Err(DriveErrorCode::InvalidInput));
        assert_eq!(validate_item_name(""), Err(DriveErrorCode::InvalidInput));
        assert_eq!(
            validate_item_name("bad\0name"),
            Err(DriveErrorCode::InvalidInput)
        );
        assert_eq!(
            validate_item_name("bad\nname"),
            Err(DriveErrorCode::InvalidInput)
        );
        assert_eq!(validate_item_name(&"أ".repeat(255)), Ok(()));
        assert_eq!(
            validate_item_name(&"أ".repeat(256)),
            Err(DriveErrorCode::InvalidInput)
        );
    }

    #[test]
    fn trash_deadline_is_exact_720_hours_and_quota_never_underflows() {
        let t0 = UnixTime(1_700_000_000);
        let deadline = Deadline::from_trashed_at(t0);
        assert_eq!(deadline.unix_time().secs() - t0.secs(), 720 * 3600);

        let q = QuotaSummary::new(100, 60, 40, 12);
        assert_eq!(q.available_bytes, 0);
        let q_over = QuotaSummary::new(100, 80, 50, 0);
        assert_eq!(q_over.available_bytes, 0);
    }

    #[test]
    fn byte_bucket_and_telemetry_enums_round_trip() {
        assert_eq!(ByteBucket::from_bytes(0), ByteBucket::Empty);
        assert_eq!(ByteBucket::from_bytes(64 * 1024), ByteBucket::Le64K);
        assert_eq!(ByteBucket::from_bytes(64 * 1024 + 1), ByteBucket::Le1M);
        assert_eq!(ByteBucket::from_bytes(16 * 1024 * 1024), ByteBucket::Le16M);
        assert_eq!(ByteBucket::from_bytes(64 * 1024 * 1024), ByteBucket::Le64M);
        assert_eq!(
            ByteBucket::from_bytes(64 * 1024 * 1024 + 1),
            ByteBucket::Gt64M
        );
        for b in ByteBucket::ALL {
            assert_eq!(ByteBucket::from_code(b.as_str()), Some(*b));
        }
        for h in HoldResult::ALL {
            assert_eq!(HoldResult::from_code(h.as_str()), Some(*h));
        }
        for o in DriveOutcome::ALL {
            assert_eq!(DriveOutcome::from_code(o.as_str()), Some(*o));
        }
    }
}

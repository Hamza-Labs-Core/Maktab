//! Deterministic CBOR control payloads, wire error codes, and bilingual sync labels for
//! `maktab.collab.v1` (`S05-02`).

use crate::collab::cbor::{
    decode_map_with_limit, decode_offer_cbor, decode_stamp_val, encode_map_with_limit,
    encode_offer_cbor, encode_stamp_val, ensure_empty, take_bool, take_bytes, take_digest,
    take_opt_bytes, take_opt_digest, take_opt_u64, take_opt_uuid, take_text, take_u64, take_uuid,
    CborVal, OfferMetadata,
};
use crate::collab::limits::{
    WireLimits, MAX_CONTROL_FRAME_BYTES, MAX_PRESENCE_FRAME_BYTES, MAX_UPDATE_FRAME_BYTES,
};
use crate::collab::types::{Codec, CollabError, CorruptInputCode, Digest, PeerId, Stamp};
use crate::native::Locale;
use crate::OperationId;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use uuid::Uuid;

/// Opaque wire error code emitted in `ERROR` (`0x09`) frames and admission rejections.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum WireErrorCode {
    UpgradeRequired,
    Denied,
    Protected,
    StaleEpoch,
    NeedBase,
    DuplicateConflict,
    ForeignClientId,
    FutureClockDelete,
    CodecMismatch,
    InvalidFrame,
    BudgetExceeded,
    RateLimited,
    Revoked,
    SessionExpired,
    RegionMismatch,
    Unavailable,
    LeaseLost,
    CorruptCheckpoint,
    GenesisSourceRequired,
}

impl WireErrorCode {
    pub const ALL: [Self; 19] = [
        Self::UpgradeRequired,
        Self::Denied,
        Self::Protected,
        Self::StaleEpoch,
        Self::NeedBase,
        Self::DuplicateConflict,
        Self::ForeignClientId,
        Self::FutureClockDelete,
        Self::CodecMismatch,
        Self::InvalidFrame,
        Self::BudgetExceeded,
        Self::RateLimited,
        Self::Revoked,
        Self::SessionExpired,
        Self::RegionMismatch,
        Self::Unavailable,
        Self::LeaseLost,
        Self::CorruptCheckpoint,
        Self::GenesisSourceRequired,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UpgradeRequired => "upgrade_required",
            Self::Denied => "denied",
            Self::Protected => "protected",
            Self::StaleEpoch => "stale_epoch",
            Self::NeedBase => "need_base",
            Self::DuplicateConflict => "duplicate_conflict",
            Self::ForeignClientId => "foreign_client_id",
            Self::FutureClockDelete => "future_clock_delete",
            Self::CodecMismatch => "codec_mismatch",
            Self::InvalidFrame => "invalid_frame",
            Self::BudgetExceeded => "budget_exceeded",
            Self::RateLimited => "rate_limited",
            Self::Revoked => "revoked",
            Self::SessionExpired => "session_expired",
            Self::RegionMismatch => "region_mismatch",
            Self::Unavailable => "unavailable",
            Self::LeaseLost => "lease_lost",
            Self::CorruptCheckpoint => "corrupt_checkpoint",
            Self::GenesisSourceRequired => "genesis_source_required",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.as_str() == code)
    }

    /// Static bilingual user-visible message (English LTR / Arabic RTL).
    pub const fn message(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::UpgradeRequired, Locale::En) => {
                "Update Maktab to open this collaborative document."
            }
            (Self::UpgradeRequired, Locale::Ar) => {
                "حدّث «مكتب» لفتح هذا المستند التعاوني."
            }
            (Self::Denied, Locale::En) => {
                "You do not have permission to apply this change."
            }
            (Self::Denied, Locale::Ar) => {
                "ليست لديك صلاحية لتطبيق هذا التعديل."
            }
            (Self::Protected, Locale::En) => {
                "This section is protected or locked against edits."
            }
            (Self::Protected, Locale::Ar) => {
                "هذا الجزء محمي أو مقفل ضد التعديل."
            }
            (Self::StaleEpoch, Locale::En) => {
                "Document history was compacted into a new epoch. Review your unsent edits in a recovery copy."
            }
            (Self::StaleEpoch, Locale::Ar) => {
                "تم اختصار سجلّ المستند في حقبة جديدة. راجع تعديلاتك غير المرسلة في نسخة استرداد."
            }
            (Self::NeedBase, Locale::En) => {
                "Waiting for earlier changes before syncing this edit."
            }
            (Self::NeedBase, Locale::Ar) => {
                "بانتظار التعديلات السابقة قبل مزامنة هذا التغيير."
            }
            (Self::DuplicateConflict, Locale::En) => {
                "This edit identifier conflicted with a different operation and was refused."
            }
            (Self::DuplicateConflict, Locale::Ar) => {
                "تعارض معرّف هذا التعديل مع عملية مختلفة وتم رفضه."
            }
            (Self::ForeignClientId, Locale::En) => {
                "The update did not match this session's writer identity and was refused."
            }
            (Self::ForeignClientId, Locale::Ar) => {
                "لم يطابق التحديث هوية الكاتب الخاصة بهذه الجلسة وتم رفضه."
            }
            (Self::FutureClockDelete, Locale::En) => {
                "The update referenced changes that do not exist yet and was refused."
            }
            (Self::FutureClockDelete, Locale::Ar) => {
                "أشار التحديث إلى تغييرات غير موجودة بعد وتم رفضه."
            }
            (Self::CodecMismatch, Locale::En) => {
                "This document uses a different collaboration codec."
            }
            (Self::CodecMismatch, Locale::Ar) => {
                "يستخدم هذا المستند ترميز تعاون مختلفًا."
            }
            (Self::InvalidFrame, Locale::En) => {
                "A malformed synchronization frame was rejected."
            }
            (Self::InvalidFrame, Locale::Ar) => {
                "تم رفض إطار مزامنة غير صالح."
            }
            (Self::BudgetExceeded, Locale::En) => {
                "This update exceeds safe synchronization size limits."
            }
            (Self::BudgetExceeded, Locale::Ar) => {
                "يتجاوز هذا التحديث حدود الحجم الآمنة للمزامنة."
            }
            (Self::RateLimited, Locale::En) => {
                "Too many synchronization requests. Reconnecting shortly."
            }
            (Self::RateLimited, Locale::Ar) => {
                "طلبات مزامنة كثيرة جدًا. ستُعاد المحاولة قريبًا."
            }
            (Self::Revoked, Locale::En) => {
                "Your access to this document was revoked."
            }
            (Self::Revoked, Locale::Ar) => {
                "تم إلغاء صلاحية وصولك إلى هذا المستند."
            }
            (Self::SessionExpired, Locale::En) => {
                "Your session timed out. Sign in again to keep syncing — your unsent edits remain saved on this device."
            }
            (Self::SessionExpired, Locale::Ar) => {
                "انتهت مهلة جلستك. سجّل الدخول مجددًا لمتابعة المزامنة — تبقى تعديلاتك غير المرسلة محفوظة على هذا الجهاز."
            }
            (Self::RegionMismatch, Locale::En) => {
                "This document belongs to a different data region."
            }
            (Self::RegionMismatch, Locale::Ar) => {
                "ينتمي هذا المستند إلى منطقة بيانات مختلفة."
            }
            (Self::Unavailable, Locale::En) => {
                "Synchronization is temporarily unavailable. Your edits remain saved on this device."
            }
            (Self::Unavailable, Locale::Ar) => {
                "المزامنة غير متاحة مؤقتًا. تبقى تعديلاتك محفوظة على هذا الجهاز."
            }
            (Self::LeaseLost, Locale::En) => {
                "The room writer lease changed. Reconnecting to resume safely."
            }
            (Self::LeaseLost, Locale::Ar) => {
                "تغيّر عقد كتابة الغرفة. جارٍ إعادة الاتصال للاستئناف بأمان."
            }
            (Self::CorruptCheckpoint, Locale::En) => {
                "Checkpoint verification failed. Recovery stopped to protect your document."
            }
            (Self::CorruptCheckpoint, Locale::Ar) => {
                "فشل التحقق من نقطة الحفظ. توقفت الاستعادة لحماية مستندك."
            }
            (Self::GenesisSourceRequired, Locale::En) => {
                "Only files that passed security scanning can open for collaboration."
            }
            (Self::GenesisSourceRequired, Locale::Ar) => {
                "يمكن فتح الملفات التي اجتازت الفحص الأمني فقط للتعاون."
            }
        }
    }
}

/// Reason attached to a `NEED` (`0x06`) frame.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum NeedReason {
    MissingTail,
    MissingBase,
    PendingDependency,
    ResyncRequested,
    CatchUp,
}

impl NeedReason {
    pub const ALL: [Self; 5] = [
        Self::MissingTail,
        Self::MissingBase,
        Self::PendingDependency,
        Self::ResyncRequested,
        Self::CatchUp,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MissingTail => "missing_tail",
            Self::MissingBase => "missing_base",
            Self::PendingDependency => "pending_dependency",
            Self::ResyncRequested => "resync_requested",
            Self::CatchUp => "catch_up",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.as_str() == code)
    }
}

/// Reason attached to a `RESET` (`0x08`) frame.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ResetReason {
    ShallowCompaction,
    StaleEpoch,
    CodecMigration,
    SourceReplaced,
    HistoryRestore,
}

impl ResetReason {
    pub const ALL: [Self; 5] = [
        Self::ShallowCompaction,
        Self::StaleEpoch,
        Self::CodecMigration,
        Self::SourceReplaced,
        Self::HistoryRestore,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ShallowCompaction => "shallow_compaction",
            Self::StaleEpoch => "stale_epoch",
            Self::CodecMigration => "codec_migration",
            Self::SourceReplaced => "source_replaced",
            Self::HistoryRestore => "history_restore",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.as_str() == code)
    }
}

/// Allowlisted telemetry retry reasons for S05-02 sync & compaction events.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RetryReason {
    None,
    HeartbeatTimeout,
    SocketClosed,
    LeaseExpired,
    Backoff,
    LaggingConsumer,
    AccessChanged,
    EpochReset,
    Resync,
    QuotaExhausted,
}

impl RetryReason {
    pub const ALL: [Self; 10] = [
        Self::None,
        Self::HeartbeatTimeout,
        Self::SocketClosed,
        Self::LeaseExpired,
        Self::Backoff,
        Self::LaggingConsumer,
        Self::AccessChanged,
        Self::EpochReset,
        Self::Resync,
        Self::QuotaExhausted,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::HeartbeatTimeout => "heartbeat_timeout",
            Self::SocketClosed => "socket_closed",
            Self::LeaseExpired => "lease_expired",
            Self::Backoff => "backoff",
            Self::LaggingConsumer => "lagging_consumer",
            Self::AccessChanged => "access_changed",
            Self::EpochReset => "epoch_reset",
            Self::Resync => "resync",
            Self::QuotaExhausted => "quota_exhausted",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.as_str() == code)
    }
}

/// Bilingual (EN LTR / AR RTL) synchronization, offline durability, and recovery labels (`S05-02`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SyncStatusLabel {
    SavedOnDevice,
    SavedInSessionOnly,
    Synced,
    OfflineWorking,
    Reconnecting,
    CatchingUp,
    UnsavedQuotaFull,
    EditRejected,
    EpochResetPending,
    RecoveryBranchReady,
    SessionExpired,
    AccessRevoked,
    CorruptLocalJournal,
    ReviewAndReapply,
    SaveSeparateCopy,
}

impl SyncStatusLabel {
    pub const ALL: [Self; 15] = [
        Self::SavedOnDevice,
        Self::SavedInSessionOnly,
        Self::Synced,
        Self::OfflineWorking,
        Self::Reconnecting,
        Self::CatchingUp,
        Self::UnsavedQuotaFull,
        Self::EditRejected,
        Self::EpochResetPending,
        Self::RecoveryBranchReady,
        Self::SessionExpired,
        Self::AccessRevoked,
        Self::CorruptLocalJournal,
        Self::ReviewAndReapply,
        Self::SaveSeparateCopy,
    ];

    pub const fn text(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::SavedOnDevice, Locale::En) => "Saved on device",
            (Self::SavedOnDevice, Locale::Ar) => "حُفظ على الجهاز",
            (Self::SavedInSessionOnly, Locale::En) => {
                "Saved in this browser session only · Keep this window open until synced."
            }
            (Self::SavedInSessionOnly, Locale::Ar) => {
                "محفوظ في جلسة المتصفح هذه فقط · أبقِ هذه النافذة مفتوحة حتى تكتمل المزامنة."
            }
            (Self::Synced, Locale::En) => "Synced",
            (Self::Synced, Locale::Ar) => "تمت المزامنة",
            (Self::OfflineWorking, Locale::En) => "Offline · Changes saved on this device",
            (Self::OfflineWorking, Locale::Ar) => "دون اتصال · التعديلات محفوظة على هذا الجهاز",
            (Self::Reconnecting, Locale::En) => "Reconnecting…",
            (Self::Reconnecting, Locale::Ar) => "جارٍ إعادة الاتصال…",
            (Self::CatchingUp, Locale::En) => "Syncing latest changes…",
            (Self::CatchingUp, Locale::Ar) => "جارٍ مزامنة أحدث التعديلات…",
            (Self::UnsavedQuotaFull, Locale::En) => {
                "Unsaved · Device storage is full. Free space or save a copy before editing."
            }
            (Self::UnsavedQuotaFull, Locale::Ar) => {
                "غير محفوظ · مساحة تخزين الجهاز ممتلئة. وفّر مساحة أو احفظ نسخة قبل المتابعة."
            }
            (Self::EditRejected, Locale::En) => {
                "Some edits were rejected · Review or save a separate copy."
            }
            (Self::EditRejected, Locale::Ar) => "رُفضت بعض التعديلات · راجعها أو احفظ نسخة منفصلة.",
            (Self::EpochResetPending, Locale::En) => {
                "Saving unsent edits to a recovery branch before updating…"
            }
            (Self::EpochResetPending, Locale::Ar) => {
                "جارٍ حفظ التعديلات غير المرسلة في فرع استرداد قبل التحديث…"
            }
            (Self::RecoveryBranchReady, Locale::En) => {
                "Unsent edits preserved in a recovery branch. Review before reapplying."
            }
            (Self::RecoveryBranchReady, Locale::Ar) => {
                "حُفظت التعديلات غير المرسلة في فرع استرداد. راجعها قبل إعادة تطبيقها."
            }
            (Self::SessionExpired, Locale::En) => {
                "Session timed out · Sign in again to resume syncing (unsent edits kept on this device)."
            }
            (Self::SessionExpired, Locale::Ar) => {
                "انتهت مهلة الجلسة · سجّل الدخول مجددًا لاستئناف المزامنة (تبقى تعديلاتك غير المرسلة محفوظة على هذا الجهاز)."
            }
            (Self::AccessRevoked, Locale::En) => "Access ended · Offline cache locked per policy.",
            (Self::AccessRevoked, Locale::Ar) => {
                "انتهت الصلاحية · تم قفل الذاكرة المحلية وفق السياسة."
            }
            (Self::CorruptLocalJournal, Locale::En) => {
                "Local checkpoint or journal is damaged. Reopen from the server to avoid data loss."
            }
            (Self::CorruptLocalJournal, Locale::Ar) => {
                "تضررت نقطة الحفظ أو السجلّ المحلي. أعد الفتح من الخادم لتجنّب فقدان البيانات."
            }
            (Self::ReviewAndReapply, Locale::En) => "Review and reapply",
            (Self::ReviewAndReapply, Locale::Ar) => "مراجعة وإعادة تطبيق",
            (Self::SaveSeparateCopy, Locale::En) => "Save separate copy",
            (Self::SaveSeparateCopy, Locale::Ar) => "حفظ نسخة منفصلة",
        }
    }
}

/// Accessible bilingual keyboard shortcuts for sync & recovery actions (`S05-02`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SyncShortcut {
    RetrySync,
    OpenRecoveryBranch,
    SaveAuthorizedCopy,
}

impl SyncShortcut {
    pub const ALL: [Self; 3] = [
        Self::RetrySync,
        Self::OpenRecoveryBranch,
        Self::SaveAuthorizedCopy,
    ];

    pub const fn label(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::RetrySync, Locale::En) => "Retry sync now",
            (Self::RetrySync, Locale::Ar) => "إعادة المزامنة الآن",
            (Self::OpenRecoveryBranch, Locale::En) => "Review unsent offline edits",
            (Self::OpenRecoveryBranch, Locale::Ar) => "مراجعة التعديلات غير المرسلة",
            (Self::SaveAuthorizedCopy, Locale::En) => "Save an authorized copy",
            (Self::SaveAuthorizedCopy, Locale::Ar) => "حفظ نسخة مصرّح بها",
        }
    }

    pub const fn keys_windows_linux(self) -> &'static str {
        match self {
            Self::RetrySync => "Ctrl+Alt+R",
            Self::OpenRecoveryBranch => "Ctrl+Alt+H",
            Self::SaveAuthorizedCopy => "Ctrl+Shift+S",
        }
    }

    pub const fn keys_apple(self) -> &'static str {
        match self {
            Self::RetrySync => "Cmd+Option+R",
            Self::OpenRecoveryBranch => "Cmd+Option+H",
            Self::SaveAuthorizedCopy => "Cmd+Shift+S",
        }
    }
}

/// `0x01 HELLO` (C→S).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HelloPayload {
    pub codec: Codec,
    pub schema: u16,
    pub peer: PeerId,
    pub vector: Vec<u8>,
    pub frontier: Vec<u8>,
    pub last_lsn: u64,
    pub generation: u64,
    pub capabilities: u64,
}

/// `0x02 WELCOME` (S→C).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WelcomePayload {
    pub session: Uuid,
    pub codec: Codec,
    pub schema: u16,
    pub head_lsn: u64,
    pub floor_lsn: u64,
    pub vector: Vec<u8>,
    pub generation: u64,
    pub limits: WireLimits,
    pub heartbeat_ms: u32,
}

/// `0x05 ACK` (S→C).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AckPayload {
    pub op_id: OperationId,
    pub lsn: u64,
    pub sha256: Digest,
    pub vector: Vec<u8>,
}

/// `0x06 NEED` (both).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NeedPayload {
    pub after_lsn: u64,
    pub vector: Vec<u8>,
    pub reason: NeedReason,
}

/// `0x07 SNAPSHOT` (S→C). Carries `checkpoint_id` only — NEVER bearer URLs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SnapshotPayload {
    pub checkpoint_id: Uuid,
    pub at_lsn: u64,
    pub stamp: Stamp,
    pub digest: Digest,
    pub size: u64,
    pub manifest: Digest,
    pub pending_digest: Option<Digest>,
}

/// `0x08 RESET` (S→C).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResetPayload {
    pub reason: ResetReason,
    pub current_epoch: u32,
    pub checkpoint_id: Uuid,
    pub floor_lsn: u64,
}

/// `0x09 ERROR` (S→C).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ErrorPayload {
    pub op_id: Option<OperationId>,
    pub code: WireErrorCode,
    pub retryable: bool,
    pub policy_rev: Option<u64>,
}

/// `0x0a PRESENCE` (both, strictly bounded to `<= 4 KiB`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PresencePayload {
    pub session: Uuid,
    pub tick: u64,
    pub focus: String,
    pub selection: Option<Vec<u8>>,
    pub ghost: Option<Vec<u8>>,
    pub viewport: Option<Vec<u8>>,
    pub following: Option<Uuid>,
}

/// `0x0b PING` / `0x0c PONG` (both).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PingPongPayload {
    pub nonce: u64,
}

/// Decoded body for any of the 12 `maktab.collab.v1` frame kinds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FrameBody {
    Hello(HelloPayload),
    Welcome(WelcomePayload),
    Offer(OfferMetadata),
    Update(Vec<u8>),
    Ack(AckPayload),
    Need(NeedPayload),
    Snapshot(SnapshotPayload),
    Reset(ResetPayload),
    Error(ErrorPayload),
    Presence(PresencePayload),
    Ping(PingPongPayload),
    Pong(PingPongPayload),
}

pub fn encode_hello(p: &HelloPayload) -> Result<Vec<u8>, CollabError> {
    if !p.peer.is_valid_writer() {
        return Err(CollabError::ReusedPeer { peer: p.peer });
    }
    encode_map_with_limit(
        alloc::vec![
            (
                String::from("codec"),
                CborVal::Text(String::from(p.codec.as_str()))
            ),
            (String::from("schema"), CborVal::Uint(u64::from(p.schema))),
            (String::from("peer"), CborVal::Uint(p.peer.0)),
            (String::from("vector"), CborVal::Bytes(p.vector.clone())),
            (String::from("frontier"), CborVal::Bytes(p.frontier.clone())),
            (String::from("last_lsn"), CborVal::Uint(p.last_lsn)),
            (String::from("generation"), CborVal::Uint(p.generation)),
            (String::from("capabilities"), CborVal::Uint(p.capabilities)),
        ],
        MAX_CONTROL_FRAME_BYTES,
    )
}

pub fn decode_hello(bytes: &[u8]) -> Result<HelloPayload, CollabError> {
    let mut map = decode_map_with_limit(bytes, MAX_CONTROL_FRAME_BYTES)?;
    let codec_str = take_text(&mut map, "codec")?;
    let codec = Codec::from_code(&codec_str).ok_or(CollabError::CorruptInput {
        code: CorruptInputCode::InvalidCbor,
    })?;
    let schema =
        u16::try_from(take_u64(&mut map, "schema")?).map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        })?;
    let peer = PeerId(take_u64(&mut map, "peer")?);
    if !peer.is_valid_writer() {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        });
    }
    let vector = take_bytes(&mut map, "vector")?;
    let frontier = take_bytes(&mut map, "frontier")?;
    let last_lsn = take_u64(&mut map, "last_lsn")?;
    let generation = take_u64(&mut map, "generation")?;
    let capabilities = take_u64(&mut map, "capabilities")?;
    ensure_empty(&map)?;
    Ok(HelloPayload {
        codec,
        schema,
        peer,
        vector,
        frontier,
        last_lsn,
        generation,
        capabilities,
    })
}

pub fn encode_welcome(p: &WelcomePayload) -> Result<Vec<u8>, CollabError> {
    if !p.limits.validate() || p.heartbeat_ms == 0 {
        return Err(CollabError::BudgetExceeded);
    }
    let limits_map = CborVal::Map(alloc::vec![
        (
            String::from("max_control_bytes"),
            CborVal::Uint(u64::from(p.limits.max_control_bytes))
        ),
        (
            String::from("max_presence_bytes"),
            CborVal::Uint(u64::from(p.limits.max_presence_bytes))
        ),
        (
            String::from("max_update_bytes"),
            CborVal::Uint(u64::from(p.limits.max_update_bytes))
        ),
        (
            String::from("max_cbor_depth"),
            CborVal::Uint(u64::from(p.limits.max_cbor_depth))
        ),
        (
            String::from("max_expanded_ops"),
            CborVal::Uint(u64::from(p.limits.max_expanded_ops))
        ),
    ]);
    encode_map_with_limit(
        alloc::vec![
            (
                String::from("session"),
                CborVal::Bytes(p.session.as_bytes().to_vec())
            ),
            (
                String::from("codec"),
                CborVal::Text(String::from(p.codec.as_str()))
            ),
            (String::from("schema"), CborVal::Uint(u64::from(p.schema))),
            (String::from("head_lsn"), CborVal::Uint(p.head_lsn)),
            (String::from("floor_lsn"), CborVal::Uint(p.floor_lsn)),
            (String::from("vector"), CborVal::Bytes(p.vector.clone())),
            (String::from("generation"), CborVal::Uint(p.generation)),
            (String::from("limits"), limits_map),
            (
                String::from("heartbeat_ms"),
                CborVal::Uint(u64::from(p.heartbeat_ms))
            ),
        ],
        MAX_CONTROL_FRAME_BYTES,
    )
}

pub fn decode_welcome(bytes: &[u8]) -> Result<WelcomePayload, CollabError> {
    let mut map = decode_map_with_limit(bytes, MAX_CONTROL_FRAME_BYTES)?;
    let session = take_uuid(&mut map, "session")?;
    let codec_str = take_text(&mut map, "codec")?;
    let codec = Codec::from_code(&codec_str).ok_or(CollabError::CorruptInput {
        code: CorruptInputCode::InvalidCbor,
    })?;
    let schema =
        u16::try_from(take_u64(&mut map, "schema")?).map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        })?;
    let head_lsn = take_u64(&mut map, "head_lsn")?;
    let floor_lsn = take_u64(&mut map, "floor_lsn")?;
    if floor_lsn > head_lsn {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        });
    }
    let vector = take_bytes(&mut map, "vector")?;
    let generation = take_u64(&mut map, "generation")?;
    let limits_val = map.remove("limits").ok_or(CollabError::CorruptInput {
        code: CorruptInputCode::InvalidCbor,
    })?;
    let CborVal::Map(limits_entries) = limits_val else {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        });
    };
    let mut lmap: BTreeMap<String, CborVal> = limits_entries.into_iter().collect();
    let limits = WireLimits {
        max_control_bytes: u32::try_from(take_u64(&mut lmap, "max_control_bytes")?)
            .map_err(|_| CollabError::BudgetExceeded)?,
        max_presence_bytes: u32::try_from(take_u64(&mut lmap, "max_presence_bytes")?)
            .map_err(|_| CollabError::BudgetExceeded)?,
        max_update_bytes: u32::try_from(take_u64(&mut lmap, "max_update_bytes")?)
            .map_err(|_| CollabError::BudgetExceeded)?,
        max_cbor_depth: u16::try_from(take_u64(&mut lmap, "max_cbor_depth")?)
            .map_err(|_| CollabError::BudgetExceeded)?,
        max_expanded_ops: u32::try_from(take_u64(&mut lmap, "max_expanded_ops")?)
            .map_err(|_| CollabError::BudgetExceeded)?,
    };
    ensure_empty(&lmap)?;
    if !limits.validate() {
        return Err(CollabError::BudgetExceeded);
    }
    let heartbeat_ms = u32::try_from(take_u64(&mut map, "heartbeat_ms")?).map_err(|_| {
        CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        }
    })?;
    if heartbeat_ms == 0 {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        });
    }
    ensure_empty(&map)?;
    Ok(WelcomePayload {
        session,
        codec,
        schema,
        head_lsn,
        floor_lsn,
        vector,
        generation,
        limits,
        heartbeat_ms,
    })
}

pub fn encode_ack(p: &AckPayload) -> Result<Vec<u8>, CollabError> {
    encode_map_with_limit(
        alloc::vec![
            (
                String::from("op_id"),
                CborVal::Bytes(p.op_id.0.as_bytes().to_vec())
            ),
            (String::from("lsn"), CborVal::Uint(p.lsn)),
            (String::from("sha256"), CborVal::Bytes(p.sha256.0.to_vec())),
            (String::from("vector"), CborVal::Bytes(p.vector.clone())),
        ],
        MAX_CONTROL_FRAME_BYTES,
    )
}

pub fn decode_ack(bytes: &[u8]) -> Result<AckPayload, CollabError> {
    let mut map = decode_map_with_limit(bytes, MAX_CONTROL_FRAME_BYTES)?;
    let op_id = OperationId(take_uuid(&mut map, "op_id")?);
    let lsn = take_u64(&mut map, "lsn")?;
    let sha256 = take_digest(&mut map, "sha256")?;
    let vector = take_bytes(&mut map, "vector")?;
    ensure_empty(&map)?;
    Ok(AckPayload {
        op_id,
        lsn,
        sha256,
        vector,
    })
}

pub fn encode_need(p: &NeedPayload) -> Result<Vec<u8>, CollabError> {
    encode_map_with_limit(
        alloc::vec![
            (String::from("after_lsn"), CborVal::Uint(p.after_lsn)),
            (String::from("vector"), CborVal::Bytes(p.vector.clone())),
            (
                String::from("reason"),
                CborVal::Text(String::from(p.reason.as_str()))
            ),
        ],
        MAX_CONTROL_FRAME_BYTES,
    )
}

pub fn decode_need(bytes: &[u8]) -> Result<NeedPayload, CollabError> {
    let mut map = decode_map_with_limit(bytes, MAX_CONTROL_FRAME_BYTES)?;
    let after_lsn = take_u64(&mut map, "after_lsn")?;
    let vector = take_bytes(&mut map, "vector")?;
    let reason_str = take_text(&mut map, "reason")?;
    let reason = NeedReason::from_code(&reason_str).ok_or(CollabError::CorruptInput {
        code: CorruptInputCode::InvalidCbor,
    })?;
    ensure_empty(&map)?;
    Ok(NeedPayload {
        after_lsn,
        vector,
        reason,
    })
}

pub fn encode_snapshot(p: &SnapshotPayload) -> Result<Vec<u8>, CollabError> {
    let mut fields = alloc::vec![
        (
            String::from("checkpoint_id"),
            CborVal::Bytes(p.checkpoint_id.as_bytes().to_vec())
        ),
        (String::from("at_lsn"), CborVal::Uint(p.at_lsn)),
        (String::from("stamp"), encode_stamp_val(&p.stamp)),
        (String::from("digest"), CborVal::Bytes(p.digest.0.to_vec())),
        (String::from("size"), CborVal::Uint(p.size)),
        (
            String::from("manifest"),
            CborVal::Bytes(p.manifest.0.to_vec())
        ),
    ];
    if let Some(pd) = p.pending_digest {
        fields.push((
            String::from("pending_digest"),
            CborVal::Bytes(pd.0.to_vec()),
        ));
    }
    encode_map_with_limit(fields, MAX_CONTROL_FRAME_BYTES)
}

pub fn decode_snapshot(bytes: &[u8]) -> Result<SnapshotPayload, CollabError> {
    let mut map = decode_map_with_limit(bytes, MAX_CONTROL_FRAME_BYTES)?;
    let checkpoint_id = take_uuid(&mut map, "checkpoint_id")?;
    let at_lsn = take_u64(&mut map, "at_lsn")?;
    let stamp = decode_stamp_val(map.remove("stamp").ok_or(CollabError::CorruptInput {
        code: CorruptInputCode::InvalidCbor,
    })?)?;
    let digest = take_digest(&mut map, "digest")?;
    let size = take_u64(&mut map, "size")?;
    let manifest = take_digest(&mut map, "manifest")?;
    let pending_digest = take_opt_digest(&mut map, "pending_digest")?;
    // Strictly forbid unknown keys (e.g., bearer URLs).
    ensure_empty(&map)?;
    Ok(SnapshotPayload {
        checkpoint_id,
        at_lsn,
        stamp,
        digest,
        size,
        manifest,
        pending_digest,
    })
}

pub fn encode_reset(p: &ResetPayload) -> Result<Vec<u8>, CollabError> {
    if p.current_epoch == 0 {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        });
    }
    encode_map_with_limit(
        alloc::vec![
            (
                String::from("reason"),
                CborVal::Text(String::from(p.reason.as_str()))
            ),
            (
                String::from("current_epoch"),
                CborVal::Uint(u64::from(p.current_epoch))
            ),
            (
                String::from("checkpoint_id"),
                CborVal::Bytes(p.checkpoint_id.as_bytes().to_vec())
            ),
            (String::from("floor_lsn"), CborVal::Uint(p.floor_lsn)),
        ],
        MAX_CONTROL_FRAME_BYTES,
    )
}

pub fn decode_reset(bytes: &[u8]) -> Result<ResetPayload, CollabError> {
    let mut map = decode_map_with_limit(bytes, MAX_CONTROL_FRAME_BYTES)?;
    let reason_str = take_text(&mut map, "reason")?;
    let reason = ResetReason::from_code(&reason_str).ok_or(CollabError::CorruptInput {
        code: CorruptInputCode::InvalidCbor,
    })?;
    let current_epoch = u32::try_from(take_u64(&mut map, "current_epoch")?).map_err(|_| {
        CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        }
    })?;
    if current_epoch == 0 {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        });
    }
    let checkpoint_id = take_uuid(&mut map, "checkpoint_id")?;
    let floor_lsn = take_u64(&mut map, "floor_lsn")?;
    ensure_empty(&map)?;
    Ok(ResetPayload {
        reason,
        current_epoch,
        checkpoint_id,
        floor_lsn,
    })
}

pub fn encode_error(p: &ErrorPayload) -> Result<Vec<u8>, CollabError> {
    let mut fields = alloc::vec![
        (
            String::from("code"),
            CborVal::Text(String::from(p.code.as_str()))
        ),
        (String::from("retryable"), CborVal::Bool(p.retryable)),
    ];
    if let Some(op_id) = p.op_id {
        fields.push((
            String::from("op_id"),
            CborVal::Bytes(op_id.0.as_bytes().to_vec()),
        ));
    }
    if let Some(policy_rev) = p.policy_rev {
        fields.push((String::from("policy_rev"), CborVal::Uint(policy_rev)));
    }
    encode_map_with_limit(fields, MAX_CONTROL_FRAME_BYTES)
}

pub fn decode_error(bytes: &[u8]) -> Result<ErrorPayload, CollabError> {
    let mut map = decode_map_with_limit(bytes, MAX_CONTROL_FRAME_BYTES)?;
    let op_id = take_opt_uuid(&mut map, "op_id")?.map(OperationId);
    let code_str = take_text(&mut map, "code")?;
    let code = WireErrorCode::from_code(&code_str).ok_or(CollabError::CorruptInput {
        code: CorruptInputCode::InvalidCbor,
    })?;
    let retryable = take_bool(&mut map, "retryable")?;
    let policy_rev = take_opt_u64(&mut map, "policy_rev")?;
    ensure_empty(&map)?;
    Ok(ErrorPayload {
        op_id,
        code,
        retryable,
        policy_rev,
    })
}

pub fn encode_presence(p: &PresencePayload) -> Result<Vec<u8>, CollabError> {
    let mut fields = alloc::vec![
        (
            String::from("session"),
            CborVal::Bytes(p.session.as_bytes().to_vec())
        ),
        (String::from("tick"), CborVal::Uint(p.tick)),
        (String::from("focus"), CborVal::Text(p.focus.clone())),
    ];
    if let Some(ref sel) = p.selection {
        fields.push((String::from("selection"), CborVal::Bytes(sel.clone())));
    }
    if let Some(ref ghost) = p.ghost {
        fields.push((String::from("ghost"), CborVal::Bytes(ghost.clone())));
    }
    if let Some(ref vp) = p.viewport {
        fields.push((String::from("viewport"), CborVal::Bytes(vp.clone())));
    }
    if let Some(following) = p.following {
        fields.push((
            String::from("following"),
            CborVal::Bytes(following.as_bytes().to_vec()),
        ));
    }
    encode_map_with_limit(fields, MAX_PRESENCE_FRAME_BYTES)
}

pub fn decode_presence(bytes: &[u8]) -> Result<PresencePayload, CollabError> {
    let mut map = decode_map_with_limit(bytes, MAX_PRESENCE_FRAME_BYTES)?;
    let session = take_uuid(&mut map, "session")?;
    let tick = take_u64(&mut map, "tick")?;
    let focus = take_text(&mut map, "focus")?;
    let selection = take_opt_bytes(&mut map, "selection")?;
    let ghost = take_opt_bytes(&mut map, "ghost")?;
    let viewport = take_opt_bytes(&mut map, "viewport")?;
    let following = take_opt_uuid(&mut map, "following")?;
    ensure_empty(&map)?;
    Ok(PresencePayload {
        session,
        tick,
        focus,
        selection,
        ghost,
        viewport,
        following,
    })
}

pub fn encode_ping_pong(p: PingPongPayload) -> Result<Vec<u8>, CollabError> {
    encode_map_with_limit(
        alloc::vec![(String::from("nonce"), CborVal::Uint(p.nonce))],
        MAX_CONTROL_FRAME_BYTES,
    )
}

pub fn decode_ping_pong(bytes: &[u8]) -> Result<PingPongPayload, CollabError> {
    let mut map = decode_map_with_limit(bytes, MAX_CONTROL_FRAME_BYTES)?;
    let nonce = take_u64(&mut map, "nonce")?;
    ensure_empty(&map)?;
    Ok(PingPongPayload { nonce })
}

pub(crate) fn encode_body(body: &FrameBody) -> Result<Vec<u8>, CollabError> {
    match body {
        FrameBody::Hello(p) => encode_hello(p),
        FrameBody::Welcome(p) => encode_welcome(p),
        FrameBody::Offer(p) => encode_offer_cbor(p),
        FrameBody::Update(raw) => {
            if raw.len() > MAX_UPDATE_FRAME_BYTES {
                return Err(CollabError::BudgetExceeded);
            }
            Ok(raw.clone())
        }
        FrameBody::Ack(p) => encode_ack(p),
        FrameBody::Need(p) => encode_need(p),
        FrameBody::Snapshot(p) => encode_snapshot(p),
        FrameBody::Reset(p) => encode_reset(p),
        FrameBody::Error(p) => encode_error(p),
        FrameBody::Presence(p) => encode_presence(p),
        FrameBody::Ping(p) | FrameBody::Pong(p) => encode_ping_pong(*p),
    }
}

pub(crate) fn decode_body(
    kind: crate::collab::frame::FrameKind,
    payload: &[u8],
) -> Result<FrameBody, CollabError> {
    use crate::collab::frame::FrameKind;
    match kind {
        FrameKind::Hello => decode_hello(payload).map(FrameBody::Hello),
        FrameKind::Welcome => decode_welcome(payload).map(FrameBody::Welcome),
        FrameKind::Offer => decode_offer_cbor(payload).map(FrameBody::Offer),
        FrameKind::Update => {
            if payload.is_empty() {
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::EmptyPayload,
                });
            }
            if payload.len() > MAX_UPDATE_FRAME_BYTES {
                return Err(CollabError::BudgetExceeded);
            }
            Ok(FrameBody::Update(payload.to_vec()))
        }
        FrameKind::Ack => decode_ack(payload).map(FrameBody::Ack),
        FrameKind::Need => decode_need(payload).map(FrameBody::Need),
        FrameKind::Snapshot => decode_snapshot(payload).map(FrameBody::Snapshot),
        FrameKind::Reset => decode_reset(payload).map(FrameBody::Reset),
        FrameKind::Error => decode_error(payload).map(FrameBody::Error),
        FrameKind::Presence => decode_presence(payload).map(FrameBody::Presence),
        FrameKind::Ping => decode_ping_pong(payload).map(FrameBody::Ping),
        FrameKind::Pong => decode_ping_pong(payload).map(FrameBody::Pong),
    }
}

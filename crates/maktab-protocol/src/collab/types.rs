//! Domain contracts for `maktab-collab`, `maktab-sdk`, and `maktab-server` (`S05-01`).

use crate::native::Locale;
use crate::{ActorId, DocumentId, DocumentRole, OperationId};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Current canonical CRDT semantic schema version for S05-01.
pub const COLLAB_SCHEMA_VERSION: u16 = 1;

/// Current preservation manifest schema version for S05-01.
pub const MANIFEST_VERSION: u16 = 1;

/// Supported collaboration CRDT wire codecs. A room never mixes codecs.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Codec {
    LoroV1,
    YrsV1,
}

impl Codec {
    pub const ALL: [Self; 2] = [Self::LoroV1, Self::YrsV1];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LoroV1 => "loro_v1",
            Self::YrsV1 => "yrs_v1",
        }
    }

    pub const fn wire_id(self) -> u8 {
        match self {
            Self::LoroV1 => 1,
            Self::YrsV1 => 2,
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|codec| codec.as_str() == code)
    }

    pub const fn from_wire_id(id: u8) -> Option<Self> {
        match id {
            1 => Some(Self::LoroV1),
            2 => Some(Self::YrsV1),
            _ => None,
        }
    }
}

/// Reserved peer ID used exclusively by server-side canonical genesis publication.
/// Live client writers never allocate, claim, or send OFFER frames under this peer ID.
pub const GENESIS_PEER_ID: PeerId = PeerId(1);

/// Maximum valid peer ID (`2^53 - 1`), guaranteeing lossless 1:1 mapping into both
/// Loro `PeerID` (`u64`), Yrs 0.28 53-bit `ClientID`, and JavaScript safe integers.
pub const MAX_WRITER_PEER_ID: u64 = (1u64 << 53) - 1;

/// Unique persistent engine peer identifier allocated per exclusive local writer.
///
/// Peer ID `0` is invalid; peer ID `1` (`GENESIS_PEER_ID`) is reserved for server genesis;
/// live writers use `2..=(2^53 - 1)`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PeerId(pub u64);

impl PeerId {
    /// Returns `true` for any non-zero peer within the 53-bit lossless range (including genesis).
    pub const fn is_valid(self) -> bool {
        self.0 != 0 && self.0 <= MAX_WRITER_PEER_ID
    }

    /// Returns `true` for a non-reserved live writer peer (`2..=(2^53 - 1)`).
    pub const fn is_valid_writer(self) -> bool {
        self.0 >= 2 && self.0 <= MAX_WRITER_PEER_ID
    }
}

/// Immutable logical entity UUID minted once at import or creation and carried across epochs.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EntityId(pub Uuid);

/// Workspace-scoped immutable blob handle for verified native source bytes.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BlobId(pub Uuid);

/// SHA-256 digest (32 raw bytes).
#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Digest(pub [u8; 32]);

impl Digest {
    pub const ZERO: Self = Self([0u8; 32]);

    pub fn to_hex(self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for byte in self.0 {
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
        out
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Digest(redacted)")
    }
}

/// Causal version stamp pinned to a specific codec, schema, epoch, vector and frontier.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Stamp {
    pub codec: Codec,
    pub schema: u16,
    pub epoch: u32,
    pub vector: Vec<u8>,
    pub frontier: Vec<u8>,
}

/// Durable checkpoint combining an engine snapshot, optional pending remote updates sidecar,
/// and the preservation manifest digest bound outside client-writable roots.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub at: Stamp,
    pub snapshot: Vec<u8>,
    pub pending: Option<Vec<u8>>,
    pub manifest: Digest,
}

/// Checkpoint cut policy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Cut {
    Full,
    Shallow { frontier: Vec<u8> },
}

/// Origin classification for a local transaction, governing undo capture and admission.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionSource {
    UserEdit,
    ImeComposition,
    Undo,
    Redo,
    Import,
    Policy,
    Presence,
    Bot,
}

impl ActionSource {
    /// Only direct local user edits and IME compositions enter the user's undo stack.
    /// Import, policy, presence and bot writes are excluded.
    pub const fn is_undoable(self) -> bool {
        matches!(self, Self::UserEdit | Self::ImeComposition)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UserEdit => "user_edit",
            Self::ImeComposition => "ime_composition",
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::Import => "import",
            Self::Policy => "policy",
            Self::Presence => "presence",
            Self::Bot => "bot",
        }
    }
}

/// Actor-bound origin issued by the SDK for every local mutation or undo/redo request.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LocalOrigin {
    pub doc_id: DocumentId,
    pub account_id: ActorId,
    pub peer: PeerId,
    pub action_group: Uuid,
    pub source: ActionSource,
    pub role: DocumentRole,
}

impl LocalOrigin {
    /// Only `Owner` and `Editor` roles may mutate document state or undo/redo edits.
    pub const fn can_write(self) -> bool {
        matches!(self.role, DocumentRole::Owner | DocumentRole::Editor)
    }
}

/// Deterministic typed domain command applied atomically through `CollabEngine::transact`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Intent {
    CreateNode {
        id: EntityId,
        parent: Option<EntityId>,
        index: Option<u32>,
        node_kind: String,
        attrs: BTreeMap<String, String>,
    },
    MoveNode {
        id: EntityId,
        new_parent: Option<EntityId>,
        index: Option<u32>,
    },
    DeleteNode {
        id: EntityId,
    },
    SetAttr {
        id: EntityId,
        key: String,
        value: Option<String>,
    },
    TextInsert {
        target: EntityId,
        /// Logical Unicode scalar offset (never raw byte or unvalidated UTF-16 index).
        pos: u32,
        text: String,
    },
    TextDelete {
        target: EntityId,
        pos: u32,
        len: u32,
    },
    TextMark {
        target: EntityId,
        start: u32,
        end: u32,
        key: String,
        value: String,
    },
    TextUnmark {
        target: EntityId,
        start: u32,
        end: u32,
        key: String,
    },
    ListInsert {
        list_id: EntityId,
        index: u32,
        item_id: EntityId,
        value: String,
    },
    ListMove {
        list_id: EntityId,
        from: u32,
        to: u32,
    },
    ListSet {
        list_id: EntityId,
        index: u32,
        value: String,
    },
    ListDelete {
        list_id: EntityId,
        index: u32,
    },
    SetMetadata {
        key: String,
        value: Option<String>,
    },
    UndoStep {
        group: Uuid,
    },
    RedoStep {
        group: Uuid,
    },
    Compound(#[serde(with = "compound_items")] Vec<Intent>),
}

mod compound_items {
    use super::Intent;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize)]
    struct CompoundSer<'a> {
        intents: &'a [Intent],
    }

    #[derive(Deserialize)]
    struct CompoundDe {
        intents: Vec<Intent>,
    }

    pub fn serialize<S: Serializer>(items: &[Intent], serializer: S) -> Result<S::Ok, S::Error> {
        CompoundSer { intents: items }.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<Intent>, D::Error> {
        CompoundDe::deserialize(deserializer).map(|d| d.intents)
    }
}

/// One committed local operation batch ready for journaling and S05-02 OFFER+UPDATE transport.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Batch {
    pub op_id: OperationId,
    pub peer: PeerId,
    pub base: Stamp,
    pub intent: Intent,
    pub raw: Vec<u8>,
}

/// Normalized effect category emitted during import or transaction analysis.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    NodeCreate,
    NodeMove,
    NodeDelete,
    AttrWrite,
    TextEdit,
    TextMark,
    ListEdit,
    MetadataWrite,
    PolicyField,
    NativePartTouch,
    Tombstone,
}

/// One normalized effect, including shadowed writes invisible in the final projection.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct Effect {
    pub entity: EntityId,
    pub kind: EffectKind,
    pub field: Option<String>,
    pub shadowed: bool,
}

/// Normalized set of effects observed while importing a batch or committing an intent.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct EffectSet {
    pub effects: Vec<Effect>,
    pub touched_entities: Vec<EntityId>,
    pub structural_deps: Vec<EntityId>,
    pub native_parts: Vec<NativeRef>,
}

impl EffectSet {
    pub fn push(&mut self, effect: Effect) {
        if !self.touched_entities.contains(&effect.entity) {
            self.touched_entities.push(effect.entity);
        }
        self.effects.push(effect);
    }

    pub fn has_shadowed(&self) -> bool {
        self.effects.iter().any(|effect| effect.shadowed)
    }

    pub fn is_empty(&self) -> bool {
        self.effects.is_empty()
    }
}

/// Result of importing raw codec bytes into a `CollabEngine`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Applied {
    pub at: Stamp,
    pub effects: EffectSet,
    pub pending: bool,
    pub changed: Vec<EntityId>,
}

/// Supported native file families for 4-part lossless preservation.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeKind {
    Docx,
    Xlsx,
    Pptx,
    DiagramXml,
    Pdf,
}

impl NativeKind {
    pub const ALL: [Self; 5] = [
        Self::Docx,
        Self::Xlsx,
        Self::Pptx,
        Self::DiagramXml,
        Self::Pdf,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Docx => "docx",
            Self::Xlsx => "xlsx",
            Self::Pptx => "pptx",
            Self::DiagramXml => "diagram_xml",
            Self::Pdf => "pdf",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == code)
    }
}

/// Normalized native archive path or PDF object/revision reference.
///
/// Never emitted to telemetry logs (`Debug` is redacted for safety).
#[derive(Clone, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NativeRef(pub String);

impl NativeRef {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for NativeRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NativeRef(redacted)")
    }
}

/// Byte offset span within a native part or source stream.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct SourceSpan {
    pub offset: u64,
    pub len: u64,
}

impl SourceSpan {
    pub const fn end(self) -> Option<u64> {
        self.offset.checked_add(self.len)
    }

    pub const fn overlaps(self, other: Self) -> bool {
        let Some(a_end) = self.end() else {
            return true;
        };
        let Some(b_end) = other.end() else {
            return true;
        };
        self.offset < b_end && other.offset < a_end
    }
}

/// Preservation policy assigned to each inventoried native part or PDF revision.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartPolicy {
    Editable,
    CopyVerbatim,
    Protected,
    Block,
}

/// Immutable source artifact binding (Artifact #1 of 4-part preservation).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Artifact {
    pub blob: BlobId,
    pub sha256: Digest,
    pub bytes: u64,
    pub kind: NativeKind,
}

/// Canonical bidirectional mapping between native part/element refs and stable logical UUIDs.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct IdMap {
    pub entries: BTreeMap<NativeRef, EntityId>,
}

impl IdMap {
    pub fn insert(&mut self, native_ref: NativeRef, entity_id: EntityId) -> Option<EntityId> {
        self.entries.insert(native_ref, entity_id)
    }

    pub fn get_entity(&self, native_ref: &NativeRef) -> Option<EntityId> {
        self.entries.get(native_ref).copied()
    }

    pub fn get_native(&self, entity_id: EntityId) -> Option<&NativeRef> {
        self.entries
            .iter()
            .find_map(|(native_ref, id)| (*id == entity_id).then_some(native_ref))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Pinned serializer engine identity recorded in the preservation manifest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SerializerVersion {
    pub name: String,
    pub version: String,
}

/// Pinned font-pack identifier recorded in the preservation manifest.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PackId(pub String);

/// One inventoried native part or PDF revision with ownership, dependency, and policy metadata.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub key: NativeRef,
    pub digest: Digest,
    pub deps: Vec<NativeRef>,
    pub owners: Vec<EntityId>,
    pub spans: Vec<SourceSpan>,
    pub policy: PartPolicy,
}

/// Preservation manifest (Artifact #3 of 4-part preservation).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u16,
    pub source: Artifact,
    pub baseline: Digest,
    pub native_ids: IdMap,
    pub parts: Vec<Part>,
    pub serializer: SerializerVersion,
    pub fonts: PackId,
}

/// Opaque code classifying why a native export was blocked.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockReasonCode {
    ProtectedPartModified,
    BlockedPartModified,
    OpaqueDependencyChanged,
    AmbiguousSourceSpan,
    UnknownDependency,
    CorruptSource,
    MissingSource,
    SignedPdfModificationBlocked,
    RasterFallbackProtected,
    TrackedRevisionGuard,
    BudgetExceeded,
    CyclicDependency,
    VerificationFailed,
}

impl BlockReasonCode {
    pub const ALL: [Self; 13] = [
        Self::ProtectedPartModified,
        Self::BlockedPartModified,
        Self::OpaqueDependencyChanged,
        Self::AmbiguousSourceSpan,
        Self::UnknownDependency,
        Self::CorruptSource,
        Self::MissingSource,
        Self::SignedPdfModificationBlocked,
        Self::RasterFallbackProtected,
        Self::TrackedRevisionGuard,
        Self::BudgetExceeded,
        Self::CyclicDependency,
        Self::VerificationFailed,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProtectedPartModified => "protected_part_modified",
            Self::BlockedPartModified => "blocked_part_modified",
            Self::OpaqueDependencyChanged => "opaque_dependency_changed",
            Self::AmbiguousSourceSpan => "ambiguous_source_span",
            Self::UnknownDependency => "unknown_dependency",
            Self::CorruptSource => "corrupt_source",
            Self::MissingSource => "missing_source",
            Self::SignedPdfModificationBlocked => "signed_pdf_modification_blocked",
            Self::RasterFallbackProtected => "raster_fallback_protected",
            Self::TrackedRevisionGuard => "tracked_revision_guard",
            Self::BudgetExceeded => "budget_exceeded",
            Self::CyclicDependency => "cyclic_dependency",
            Self::VerificationFailed => "verification_failed",
        }
    }

    pub const fn message(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::ProtectedPartModified, Locale::En) => {
                "Export blocked because a protected region of the original file would change."
            }
            (Self::ProtectedPartModified, Locale::Ar) => {
                "تعذّر التصدير لأن منطقة محمية في الملف الأصلي ستتغيّر."
            }
            (Self::BlockedPartModified, Locale::En) => {
                "Export blocked because an unsupported feature in the original file was targeted."
            }
            (Self::BlockedPartModified, Locale::Ar) => {
                "تعذّر التصدير لأن ميزة غير مدعومة في الملف الأصلي تأثّرت بالتعديل."
            }
            (Self::OpaqueDependencyChanged, Locale::En) => {
                "Export blocked because an edit depends on an opaque native part that cannot be safely rewritten."
            }
            (Self::OpaqueDependencyChanged, Locale::Ar) => {
                "تعذّر التصدير لأن التعديل يعتمد على جزء أصلي مبهم لا يمكن إعادة كتابته بأمان."
            }
            (Self::AmbiguousSourceSpan, Locale::En) => {
                "Export blocked because the source ownership span is ambiguous or out of bounds."
            }
            (Self::AmbiguousSourceSpan, Locale::Ar) => {
                "تعذّر التصدير لأن نطاق الملكية في الملف الأصلي غامض أو خارج الحدود."
            }
            (Self::UnknownDependency, Locale::En) => {
                "Export blocked because the document references an unknown native dependency."
            }
            (Self::UnknownDependency, Locale::Ar) => {
                "تعذّر التصدير لأن المستند يشير إلى تبعية أصلية غير معروفة."
            }
            (Self::CorruptSource, Locale::En) => {
                "Export blocked because the original file digest or length failed verification."
            }
            (Self::CorruptSource, Locale::Ar) => {
                "تعذّر التصدير لفشل التحقق من بصمة الملف الأصلي أو حجمه."
            }
            (Self::MissingSource, Locale::En) => {
                "Export blocked because the original immutable source file is missing."
            }
            (Self::MissingSource, Locale::Ar) => {
                "تعذّر التصدير لأن الملف الأصلي غير القابل للتعديل مفقود."
            }
            (Self::SignedPdfModificationBlocked, Locale::En) => {
                "Export blocked to preserve cryptographic PDF signatures. Save an approved derivative instead."
            }
            (Self::SignedPdfModificationBlocked, Locale::Ar) => {
                "تم حظر التصدير للحفاظ على التوقيعات الرقمية في ملف PDF. يمكنك حفظ نسخة مشتقّة منفصلة."
            }
            (Self::RasterFallbackProtected, Locale::En) => {
                "Export blocked because this slide uses a protected raster fallback. Save a separate derivative instead."
            }
            (Self::RasterFallbackProtected, Locale::Ar) => {
                "تم حظر التصدير لأن هذه الشريحة تعتمد على صورة بديلة محمية. يمكنك حفظ نسخة مشتقّة منفصلة."
            }
            (Self::TrackedRevisionGuard, Locale::En) => {
                "Export blocked to protect unsupported tracked revisions in the original document."
            }
            (Self::TrackedRevisionGuard, Locale::Ar) => {
                "تم حظر التصدير لحماية المراجعات المتتبَّعة غير المدعومة في المستند الأصلي."
            }
            (Self::BudgetExceeded, Locale::En) => {
                "Import or export stopped because the file exceeded safe sandbox limits."
            }
            (Self::BudgetExceeded, Locale::Ar) => {
                "توقّف الاستيراد أو التصدير لتجاوز الملف حدود الأمان المسموح بها."
            }
            (Self::CyclicDependency, Locale::En) => {
                "Export blocked because the native part relationship graph contains a cycle."
            }
            (Self::CyclicDependency, Locale::Ar) => {
                "تعذّر التصدير لأن مخطط علاقات أجزاء الملف يحتوي على دورة مغلقة."
            }
            (Self::VerificationFailed, Locale::En) => {
                "Export blocked because independent reopen verification did not match the intended state."
            }
            (Self::VerificationFailed, Locale::Ar) => {
                "تعذّر التصدير لأن إعادة الفتح والتحقق المستقل لم يطابقا الحالة المقصودة."
            }
        }
    }
}

/// Bilingual reason explaining why a native replacement export was blocked.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Reason {
    pub code: BlockReasonCode,
    pub region_label_en: String,
    pub region_label_ar: String,
    pub affected_part: Option<NativeRef>,
}

impl Reason {
    pub fn new(
        code: BlockReasonCode,
        region_label_en: impl Into<String>,
        region_label_ar: impl Into<String>,
        affected_part: Option<NativeRef>,
    ) -> Self {
        Self {
            code,
            region_label_en: region_label_en.into(),
            region_label_ar: region_label_ar.into(),
            affected_part,
        }
    }

    pub fn label(&self, locale: Locale) -> &str {
        match locale {
            Locale::En => &self.region_label_en,
            Locale::Ar => &self.region_label_ar,
        }
    }
}

/// Export decision produced by the preservation planner.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ExportPlan {
    /// Same-format unchanged document: stream the immutable verified source directly.
    Original(BlobId),
    /// Patch only these verified editable parts; copy all untouched parts byte-for-byte.
    Patch(Vec<NativeRef>),
    /// Refuse in-place replacement; caller may only request an explicitly approved derivative.
    Blocked(Vec<Reason>),
}

impl ExportPlan {
    pub const fn route(&self) -> ExportRoute {
        match self {
            Self::Original(_) => ExportRoute::Original,
            Self::Patch(_) => ExportRoute::Patch,
            Self::Blocked(_) => ExportRoute::Blocked,
        }
    }
}

/// Reason why a local undo or redo request was refused.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoBlockReason {
    EmptyStack,
    ConcurrentDescendant,
    AccountMismatch,
    EpochChanged,
    RoleDenied,
    NonUndoableOrigin,
}

/// Sub-code for malformed or invalid domain intents.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentErrorCode {
    EmptyCompound,
    TargetNotFound,
    DuplicateEntityId,
    OutOfBounds,
    InvalidUtf16Boundary,
    CycleDetected,
    InvalidOrigin,
}

/// Sub-code for malformed or corrupted binary/manifest input.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorruptInputCode {
    EmptyPayload,
    InvalidCbor,
    InvalidFrameHeader,
    InvalidUpdateBytes,
    InvalidManifest,
    DigestMismatch,
    InvalidArchive,
}

/// Typed domain error shared across `CollabEngine`, `DocumentActor`, genesis, and preservation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CollabError {
    WrongCodec { expected: Codec, actual: Codec },
    StaleEpoch { expected: u32, actual: u32 },
    MissingBase,
    BlockedUndo { reason: UndoBlockReason },
    UnsafeProjection { reasons: Vec<Reason> },
    SchemaDrift { expected: u16, actual: u16 },
    UnsupportedCut,
    CodecDisabled { codec: Codec },
    ReusedPeer { peer: PeerId },
    PermissionDenied,
    InvalidIntent { code: IntentErrorCode },
    CorruptInput { code: CorruptInputCode },
    MissingSource,
    BudgetExceeded,
    EntropyUnavailable,
    StorageFailed,
}

impl CollabError {
    pub const fn code(&self) -> CollabErrorCode {
        match self {
            Self::WrongCodec { .. } => CollabErrorCode::WrongCodec,
            Self::StaleEpoch { .. } => CollabErrorCode::StaleEpoch,
            Self::MissingBase => CollabErrorCode::MissingBase,
            Self::BlockedUndo { .. } => CollabErrorCode::BlockedUndo,
            Self::UnsafeProjection { .. } => CollabErrorCode::UnsafeProjection,
            Self::SchemaDrift { .. } => CollabErrorCode::SchemaDrift,
            Self::UnsupportedCut => CollabErrorCode::UnsupportedCut,
            Self::CodecDisabled { .. } => CollabErrorCode::CodecDisabled,
            Self::ReusedPeer { .. } => CollabErrorCode::ReusedPeer,
            Self::PermissionDenied => CollabErrorCode::PermissionDenied,
            Self::InvalidIntent { .. } => CollabErrorCode::InvalidIntent,
            Self::CorruptInput { .. } => CollabErrorCode::CorruptInput,
            Self::MissingSource => CollabErrorCode::MissingSource,
            Self::BudgetExceeded => CollabErrorCode::BudgetExceeded,
            Self::EntropyUnavailable => CollabErrorCode::EntropyUnavailable,
            Self::StorageFailed => CollabErrorCode::StorageFailed,
        }
    }

    pub const fn message(&self, locale: Locale) -> &'static str {
        match self {
            Self::WrongCodec { .. } => CollabMessage::WrongCodec.text(locale),
            Self::StaleEpoch { .. } => CollabMessage::StaleEpoch.text(locale),
            Self::MissingBase => CollabMessage::MissingBase.text(locale),
            Self::BlockedUndo {
                reason: UndoBlockReason::ConcurrentDescendant,
            } => CollabMessage::UndoBlockedByCollaborator.text(locale),
            Self::BlockedUndo { .. } => CollabMessage::UndoUnavailable.text(locale),
            Self::UnsafeProjection { .. } => CollabMessage::ExportBlocked.text(locale),
            Self::SchemaDrift { .. } => CollabMessage::SchemaUnsupported.text(locale),
            Self::UnsupportedCut => CollabMessage::UnsupportedCut.text(locale),
            Self::CodecDisabled { .. } => CollabMessage::CodecDisabled.text(locale),
            Self::ReusedPeer { .. } => CollabMessage::ReusedPeer.text(locale),
            Self::PermissionDenied => CollabMessage::PermissionDenied.text(locale),
            Self::InvalidIntent { .. } => CollabMessage::InvalidEdit.text(locale),
            Self::CorruptInput { .. } => CollabMessage::CorruptData.text(locale),
            Self::MissingSource => CollabMessage::MissingSource.text(locale),
            Self::BudgetExceeded => CollabMessage::BudgetExceeded.text(locale),
            Self::EntropyUnavailable => CollabMessage::EntropyUnavailable.text(locale),
            Self::StorageFailed => CollabMessage::StorageFailed.text(locale),
        }
    }
}

impl fmt::Display for CollabError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code().as_str())
    }
}

impl core::error::Error for CollabError {}

/// Allowlisted opaque telemetry error/reason codes for Epic 05 collaboration events.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollabErrorCode {
    None,
    WrongCodec,
    StaleEpoch,
    MissingBase,
    BlockedUndo,
    UnsafeProjection,
    SchemaDrift,
    UnsupportedCut,
    CodecDisabled,
    ReusedPeer,
    PermissionDenied,
    InvalidIntent,
    CorruptInput,
    MissingSource,
    BudgetExceeded,
    EntropyUnavailable,
    StorageFailed,
}

impl CollabErrorCode {
    pub const ALL: [Self; 17] = [
        Self::None,
        Self::WrongCodec,
        Self::StaleEpoch,
        Self::MissingBase,
        Self::BlockedUndo,
        Self::UnsafeProjection,
        Self::SchemaDrift,
        Self::UnsupportedCut,
        Self::CodecDisabled,
        Self::ReusedPeer,
        Self::PermissionDenied,
        Self::InvalidIntent,
        Self::CorruptInput,
        Self::MissingSource,
        Self::BudgetExceeded,
        Self::EntropyUnavailable,
        Self::StorageFailed,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::WrongCodec => "wrong_codec",
            Self::StaleEpoch => "stale_epoch",
            Self::MissingBase => "missing_base",
            Self::BlockedUndo => "blocked_undo",
            Self::UnsafeProjection => "unsafe_projection",
            Self::SchemaDrift => "schema_drift",
            Self::UnsupportedCut => "unsupported_cut",
            Self::CodecDisabled => "codec_disabled",
            Self::ReusedPeer => "reused_peer",
            Self::PermissionDenied => "permission_denied",
            Self::InvalidIntent => "invalid_intent",
            Self::CorruptInput => "corrupt_input",
            Self::MissingSource => "missing_source",
            Self::BudgetExceeded => "budget_exceeded",
            Self::EntropyUnavailable => "entropy_unavailable",
            Self::StorageFailed => "storage_failed",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.as_str() == code)
    }
}

/// Allowlisted opaque telemetry outcomes for Epic 05 collaboration events.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollabOutcome {
    GenesisCommitted,
    Committed,
    Imported,
    Pending,
    Undone,
    Redone,
    Checkpointed,
    Restored,
    VerifiedOriginal,
    VerifiedPatch,
    Blocked,
    DerivativeCreated,
    Rejected,
}

impl CollabOutcome {
    pub const ALL: [Self; 13] = [
        Self::GenesisCommitted,
        Self::Committed,
        Self::Imported,
        Self::Pending,
        Self::Undone,
        Self::Redone,
        Self::Checkpointed,
        Self::Restored,
        Self::VerifiedOriginal,
        Self::VerifiedPatch,
        Self::Blocked,
        Self::DerivativeCreated,
        Self::Rejected,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GenesisCommitted => "genesis_committed",
            Self::Committed => "committed",
            Self::Imported => "imported",
            Self::Pending => "pending",
            Self::Undone => "undone",
            Self::Redone => "redone",
            Self::Checkpointed => "checkpointed",
            Self::Restored => "restored",
            Self::VerifiedOriginal => "verified_original",
            Self::VerifiedPatch => "verified_patch",
            Self::Blocked => "blocked",
            Self::DerivativeCreated => "derivative_created",
            Self::Rejected => "rejected",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.as_str() == code)
    }
}

/// Allowlisted telemetry export route classification.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportRoute {
    Original,
    Patch,
    Blocked,
    Derivative,
}

impl ExportRoute {
    pub const ALL: [Self; 4] = [Self::Original, Self::Patch, Self::Blocked, Self::Derivative];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Patch => "patch",
            Self::Blocked => "blocked",
            Self::Derivative => "derivative",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.as_str() == code)
    }
}

/// Static bilingual (EN LTR / AR RTL) UI labels and error messages for S05-01 collaboration.
///
/// Never interpolates user text, file paths, digests, or credentials.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CollabMessage {
    ModeEditing,
    ModeSuggesting,
    ModeViewing,
    SavedOnDevice,
    SyncedToRegion,
    WrongCodec,
    StaleEpoch,
    MissingBase,
    UndoUnavailable,
    UndoBlockedByCollaborator,
    ExportBlocked,
    ExportOriginalPreserved,
    ExportDerivativePrompt,
    SchemaUnsupported,
    UnsupportedCut,
    CodecDisabled,
    ReusedPeer,
    PermissionDenied,
    InvalidEdit,
    CorruptData,
    MissingSource,
    BudgetExceeded,
    EntropyUnavailable,
    StorageFailed,
}

impl CollabMessage {
    pub const ALL: [Self; 24] = [
        Self::ModeEditing,
        Self::ModeSuggesting,
        Self::ModeViewing,
        Self::SavedOnDevice,
        Self::SyncedToRegion,
        Self::WrongCodec,
        Self::StaleEpoch,
        Self::MissingBase,
        Self::UndoUnavailable,
        Self::UndoBlockedByCollaborator,
        Self::ExportBlocked,
        Self::ExportOriginalPreserved,
        Self::ExportDerivativePrompt,
        Self::SchemaUnsupported,
        Self::UnsupportedCut,
        Self::CodecDisabled,
        Self::ReusedPeer,
        Self::PermissionDenied,
        Self::InvalidEdit,
        Self::CorruptData,
        Self::MissingSource,
        Self::BudgetExceeded,
        Self::EntropyUnavailable,
        Self::StorageFailed,
    ];

    pub const fn text(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::ModeEditing, Locale::En) => "Editing",
            (Self::ModeEditing, Locale::Ar) => "تحرير",
            (Self::ModeSuggesting, Locale::En) => "Suggesting",
            (Self::ModeSuggesting, Locale::Ar) => "اقتراح",
            (Self::ModeViewing, Locale::En) => "Viewing",
            (Self::ModeViewing, Locale::Ar) => "عرض",
            (Self::SavedOnDevice, Locale::En) => "Saved on device",
            (Self::SavedOnDevice, Locale::Ar) => "تم الحفظ على الجهاز",
            (Self::SyncedToRegion, Locale::En) => "Synced",
            (Self::SyncedToRegion, Locale::Ar) => "تمت المزامنة",
            (Self::WrongCodec, Locale::En) => {
                "This document uses a different collaboration engine and cannot be merged here."
            }
            (Self::WrongCodec, Locale::Ar) => {
                "يستخدم هذا المستند محرّك تعاون مختلفًا ولا يمكن دمجه هنا."
            }
            (Self::StaleEpoch, Locale::En) => {
                "Your offline copy belongs to an older history epoch. Review your changes in a recovery copy."
            }
            (Self::StaleEpoch, Locale::Ar) => {
                "تعود نسختك غير المتصلة إلى حقبة سجلّ أقدم. راجع تعديلاتك في نسخة استرداد منفصلة."
            }
            (Self::MissingBase, Locale::En) => {
                "Some earlier document updates are missing. Reconnect to sync before continuing."
            }
            (Self::MissingBase, Locale::Ar) => {
                "توجد تحديثات سابقة مفقودة للمستند. أعد الاتصال للمزامنة قبل المتابعة."
            }
            (Self::UndoUnavailable, Locale::En) => {
                "There are no local edits available to undo or redo."
            }
            (Self::UndoUnavailable, Locale::Ar) => {
                "لا توجد تعديلات محلية متاحة للتراجع أو الإعادة."
            }
            (Self::UndoBlockedByCollaborator, Locale::En) => {
                "Cannot undo because a collaborator added content inside this item."
            }
            (Self::UndoBlockedByCollaborator, Locale::Ar) => {
                "لا يمكن التراجع لأن أحد الزملاء أضاف محتوى داخل هذا العنصر."
            }
            (Self::ExportBlocked, Locale::En) => {
                "Cannot overwrite the original file because protected or unsupported features would be lost."
            }
            (Self::ExportBlocked, Locale::Ar) => {
                "لا يمكن استبدال الملف الأصلي لأن ميزات محمية أو غير مدعومة ستُفقد."
            }
            (Self::ExportOriginalPreserved, Locale::En) => {
                "Exported original file without changes."
            }
            (Self::ExportOriginalPreserved, Locale::Ar) => {
                "تم تصدير الملف الأصلي كما هو دون أي تغيير."
            }
            (Self::ExportDerivativePrompt, Locale::En) => {
                "Save a separate copy with a loss report instead of replacing the original file."
            }
            (Self::ExportDerivativePrompt, Locale::Ar) => {
                "احفظ نسخة منفصلة مرفقة بتقرير الفقد بدلًا من استبدال الملف الأصلي."
            }
            (Self::SchemaUnsupported, Locale::En) => {
                "This document requires a newer version of Maktab."
            }
            (Self::SchemaUnsupported, Locale::Ar) => {
                "يتطلّب هذا المستند إصدارًا أحدث من «مكتب»."
            }
            (Self::UnsupportedCut, Locale::En) => {
                "Shallow history compaction is not supported by this engine."
            }
            (Self::UnsupportedCut, Locale::Ar) => {
                "ضغط السجلّ الجزئي غير مدعوم في هذا المحرّك."
            }
            (Self::CodecDisabled, Locale::En) => {
                "This collaboration engine is disabled in this build."
            }
            (Self::CodecDisabled, Locale::Ar) => "محرّك التعاون هذا معطّل في هذا الإصدار.",
            (Self::ReusedPeer, Locale::En) => {
                "This device session must allocate a fresh local writer identity before editing."
            }
            (Self::ReusedPeer, Locale::Ar) => {
                "يجب على هذه الجلسة تخصيص معرّف كاتب محلي جديد قبل التحرير."
            }
            (Self::PermissionDenied, Locale::En) => {
                "You no longer have permission to edit this document."
            }
            (Self::PermissionDenied, Locale::Ar) => {
                "لم تعد تملك صلاحية تحرير هذا المستند."
            }
            (Self::InvalidEdit, Locale::En) => {
                "The requested edit could not be applied to the current document."
            }
            (Self::InvalidEdit, Locale::Ar) => {
                "تعذّر تطبيق التعديل المطلوب على المستند الحالي."
            }
            (Self::CorruptData, Locale::En) => {
                "Corrupted collaboration data was rejected to protect the last verified version."
            }
            (Self::CorruptData, Locale::Ar) => {
                "تم رفض بيانات تعاون تالفة لحماية آخر نسخة موثّقة."
            }
            (Self::MissingSource, Locale::En) => {
                "The original immutable source file is unavailable."
            }
            (Self::MissingSource, Locale::Ar) => "الملف الأصلي غير القابل للتعديل غير متاح.",
            (Self::BudgetExceeded, Locale::En) => {
                "The file or update exceeded safe size limits."
            }
            (Self::BudgetExceeded, Locale::Ar) => "تجاوز الملف أو التحديث حدود الحجم الآمنة.",
            (Self::EntropyUnavailable, Locale::En) => {
                "System randomness is unavailable to allocate a safe writer identity."
            }
            (Self::EntropyUnavailable, Locale::Ar) => {
                "تعذّر الوصول إلى مصدر العشوائية في النظام لإنشاء معرّف كاتب آمن."
            }
            (Self::StorageFailed, Locale::En) => {
                "Could not commit collaboration changes to durable storage."
            }
            (Self::StorageFailed, Locale::Ar) => {
                "تعذّر حفظ تغييرات التعاون في التخزين الدائم."
            }
        }
    }
}

/// Accessible bilingual keyboard shortcuts for local collaboration actions across web, desktop,
/// and mobile.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CollabShortcut {
    Undo,
    Redo,
    ExportCopy,
}

impl CollabShortcut {
    pub const ALL: [Self; 3] = [Self::Undo, Self::Redo, Self::ExportCopy];

    pub const fn label(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::Undo, Locale::En) => "Undo my last change",
            (Self::Undo, Locale::Ar) => "تراجع عن آخر تعديل لي",
            (Self::Redo, Locale::En) => "Redo my last change",
            (Self::Redo, Locale::Ar) => "إعادة آخر تعديل لي",
            (Self::ExportCopy, Locale::En) => "Save a separate copy",
            (Self::ExportCopy, Locale::Ar) => "حفظ نسخة منفصلة",
        }
    }

    /// Key chord displayed with LTR isolation inside RTL UIs.
    pub const fn keys_windows_linux(self) -> &'static str {
        match self {
            Self::Undo => "Ctrl+Z",
            Self::Redo => "Ctrl+Shift+Z",
            Self::ExportCopy => "Ctrl+Shift+S",
        }
    }

    pub const fn keys_apple(self) -> &'static str {
        match self {
            Self::Undo => "Cmd+Z",
            Self::Redo => "Cmd+Shift+Z",
            Self::ExportCopy => "Cmd+Shift+S",
        }
    }
}

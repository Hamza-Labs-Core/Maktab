//! Actor-local `CollabEngine` trait, S00-03 activation gate, and shared validation helpers.

#[cfg(feature = "loro-engine")]
pub mod loro;
#[cfg(feature = "yrs-engine")]
pub mod yrs;

use crate::semantic::SemanticDoc;
use maktab_protocol::collab::{
    Applied, Batch, Checkpoint, Codec, CollabError, Cut, Digest, Effect, EffectKind, EffectSet,
    EntityId, Intent, IntentErrorCode, LocalOrigin, PeerId, Stamp,
};
use maktab_protocol::DocumentId;

/// Result alias for collaboration engine operations.
pub type Result<T> = core::result::Result<T, CollabError>;

/// S00-03 Wave 0 CRDT benchmark Go/No-Go verdict gating engine activation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BenchmarkVerdict {
    pub primary: Codec,
    pub fallback: Codec,
    pub loro_approved: bool,
    pub yrs_fallback_available: bool,
    pub bench_run_id: &'static str,
}

/// Recorded S00-03 verdict from `docs/spikes/wave0-results.md` (500k sparse cells: Loro GO).
pub const S00_03_VERDICT: BenchmarkVerdict = BenchmarkVerdict {
    primary: Codec::LoroV1,
    fallback: Codec::YrsV1,
    loro_approved: true,
    yrs_fallback_available: true,
    bench_run_id: "50265211015",
};

/// Runtime capability gate controlling which codecs are activated.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EngineCapabilities {
    pub loro_enabled: bool,
    pub yrs_enabled: bool,
}

impl Default for EngineCapabilities {
    fn default() -> Self {
        Self {
            loro_enabled: S00_03_VERDICT.loro_approved && cfg!(feature = "loro-engine"),
            yrs_enabled: false,
        }
    }
}

impl EngineCapabilities {
    pub const fn is_enabled(self, codec: Codec) -> bool {
        match codec {
            Codec::LoroV1 => self.loro_enabled && cfg!(feature = "loro-engine"),
            Codec::YrsV1 => self.yrs_enabled && cfg!(feature = "yrs-engine"),
        }
    }
}

/// Initialization parameters for opening one actor-local `CollabEngine`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EngineConfig {
    pub doc_id: DocumentId,
    pub codec: Codec,
    pub schema: u16,
    pub epoch: u32,
    pub peer: PeerId,
    pub manifest: Digest,
}

/// A validated local transaction prepared on an isolated scratch state before journaling.
///
/// The live engine is untouched until [`CollabEngine::commit_prepared`] is called after the
/// journal entry commits durably, eliminating per-keystroke checkpoints and rollbacks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreparedTransaction {
    pub origin: LocalOrigin,
    pub batch: Batch,
    pub post_engine_clock: u64,
}

/// Actor-local CRDT collaboration engine contract (`S05-01`).
///
/// Intentionally carries no unconditional `Send + Sync` bounds: each instance lives inside
/// one serialized SDK document worker or server room actor, and no handle crosses FFI/worker
/// boundaries.
pub trait CollabEngine {
    fn stamp(&self) -> Stamp;
    fn transact(&mut self, origin: LocalOrigin, intent: Intent) -> Result<Batch>;
    fn import(&mut self, raw: &[u8]) -> Result<Applied>;
    fn delta(&mut self, since: &Stamp) -> Result<Vec<u8>>;
    fn checkpoint(&mut self, cut: Cut) -> Result<Checkpoint>;
    fn restore(&mut self, cp: &Checkpoint) -> Result<()>;
    fn project(&self) -> Result<SemanticDoc>;
    fn undo(&mut self, origin: LocalOrigin) -> Result<Batch>;
    fn redo(&mut self, origin: LocalOrigin) -> Result<Batch>;

    /// Validate and export an incremental delta from an isolated scratch fork WITHOUT
    /// mutating live engine state. Callers journal the returned `PreparedTransaction`, then
    /// apply it via [`Self::commit_prepared`].
    fn prepare_transact(&self, origin: LocalOrigin, intent: Intent) -> Result<PreparedTransaction>;

    /// Apply a previously prepared (and durably journaled) transaction to the live engine.
    fn commit_prepared(&mut self, prepared: PreparedTransaction) -> Result<Batch>;

    /// Inspect `stamp` and return the highest applied engine clock for `peer` (0 if absent).
    fn peer_clock_in_stamp(&self, stamp: &Stamp, peer: PeerId) -> Result<u64>;
}

/// Validate a UTF-16 code-unit offset against `text` and convert it to a logical Unicode
/// scalar index (`char` offset). Rejects offsets that split a surrogate pair or exceed length.
pub fn utf16_to_scalar_offset(text: &str, utf16_offset: usize) -> Result<usize> {
    let mut current_utf16 = 0usize;
    let mut scalar_idx = 0usize;
    for ch in text.chars() {
        if current_utf16 == utf16_offset {
            return Ok(scalar_idx);
        }
        let step = ch.len_utf16();
        if current_utf16 < utf16_offset && utf16_offset < current_utf16 + step {
            return Err(CollabError::InvalidIntent {
                code: IntentErrorCode::InvalidUtf16Boundary,
            });
        }
        current_utf16 += step;
        scalar_idx += 1;
    }
    if current_utf16 == utf16_offset {
        Ok(scalar_idx)
    } else {
        Err(CollabError::InvalidIntent {
            code: IntentErrorCode::OutOfBounds,
        })
    }
}

/// Convert a logical Unicode scalar offset (`char` index) in `text` to a UTF-8 byte offset.
pub fn scalar_to_utf8_offset(text: &str, scalar_offset: usize) -> Result<usize> {
    if scalar_offset == 0 {
        return Ok(0);
    }
    let mut count = 0usize;
    for (byte_idx, _) in text.char_indices() {
        if count == scalar_offset {
            return Ok(byte_idx);
        }
        count += 1;
    }
    if count == scalar_offset {
        Ok(text.len())
    } else {
        Err(CollabError::InvalidIntent {
            code: IntentErrorCode::OutOfBounds,
        })
    }
}

/// Validate that a `LocalOrigin` matches the engine's document, peer, and write permissions.
pub(crate) fn validate_local_origin(
    expected_doc: DocumentId,
    expected_peer: PeerId,
    origin: LocalOrigin,
) -> Result<()> {
    if origin.doc_id != expected_doc {
        return Err(CollabError::InvalidIntent {
            code: IntentErrorCode::InvalidOrigin,
        });
    }
    if !origin.peer.is_valid() || origin.peer != expected_peer {
        return Err(CollabError::ReusedPeer { peer: origin.peer });
    }
    if !origin.can_write() {
        return Err(CollabError::PermissionDenied);
    }
    Ok(())
}

/// Validate a remote `Stamp` against this engine's codec, schema, and epoch.
pub(crate) fn validate_stamp_compat(
    expected_codec: Codec,
    expected_schema: u16,
    expected_epoch: u32,
    stamp: &Stamp,
) -> Result<()> {
    if stamp.codec != expected_codec {
        return Err(CollabError::WrongCodec {
            expected: expected_codec,
            actual: stamp.codec,
        });
    }
    if stamp.schema != expected_schema {
        return Err(CollabError::SchemaDrift {
            expected: expected_schema,
            actual: stamp.schema,
        });
    }
    if stamp.epoch != expected_epoch {
        return Err(CollabError::StaleEpoch {
            expected: expected_epoch,
            actual: stamp.epoch,
        });
    }
    Ok(())
}

/// Normalize visible structural, attribute, text, and list differences into an `EffectSet`.
pub(crate) fn build_visible_effects(
    before: &SemanticDoc,
    after: &SemanticDoc,
    changed: &[EntityId],
) -> EffectSet {
    let mut set = EffectSet::default();
    for &id in changed {
        match (before.nodes.get(&id), after.nodes.get(&id)) {
            (None, Some(_)) => set.push(Effect {
                entity: id,
                kind: EffectKind::NodeCreate,
                field: None,
                shadowed: false,
            }),
            (Some(_), None) => set.push(Effect {
                entity: id,
                kind: EffectKind::NodeDelete,
                field: None,
                shadowed: false,
            }),
            (Some(b), Some(a)) => {
                if b.parent != a.parent || b.order != a.order {
                    set.push(Effect {
                        entity: id,
                        kind: EffectKind::NodeMove,
                        field: None,
                        shadowed: false,
                    });
                }
                if b.attrs != a.attrs {
                    set.push(Effect {
                        entity: id,
                        kind: EffectKind::AttrWrite,
                        field: None,
                        shadowed: false,
                    });
                }
            }
            (None, None) => {}
        }
        if before.texts.get(&id) != after.texts.get(&id) {
            set.push(Effect {
                entity: id,
                kind: EffectKind::TextEdit,
                field: None,
                shadowed: false,
            });
        }
        if before.lists.get(&id) != after.lists.get(&id) {
            set.push(Effect {
                entity: id,
                kind: EffectKind::ListEdit,
                field: None,
                shadowed: false,
            });
        }
    }
    set
}

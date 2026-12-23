//! Actor-local `CollabEngine` trait, S00-03 activation gate, and shared validation helpers.

#[cfg(feature = "loro-engine")]
pub mod loro;
#[cfg(feature = "yrs-engine")]
pub mod yrs;

use crate::semantic::SemanticDoc;
use maktab_protocol::collab::{
    Applied, Batch, Checkpoint, Codec, CollabError, Cut, Digest, EffectSet, EntityId, Intent,
    IntentErrorCode, LocalOrigin, PeerId, Stamp,
};
use maktab_protocol::DocumentId;
use std::collections::{BTreeMap, BTreeSet};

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

/// Kind of prepared local mutation awaiting durable journal commit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreparedKind {
    Transact,
    Undo,
    Redo,
}

/// A validated local transaction (or undo/redo step) prepared before journaling.
///
/// The live engine is untouched until [`CollabEngine::commit_prepared`] is called after the
/// journal entry commits durably, eliminating per-keystroke checkpoints and rollbacks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreparedTransaction {
    pub kind: PreparedKind,
    pub origin: LocalOrigin,
    pub batch: Batch,
    pub post_engine_clock: u64,
}

/// One character in a rich-text container together with its stable CRDT item identity
/// `(client, clock)` and active formatting marks.
///
/// Used by [`crate::undo::derive_typed_intent_from_engines`] so undo/redo never confuses
/// identical characters authored by different peers (D2) and inspects actual retained text
/// containers even on deleted nodes before recreating them (D1).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextCharIdentity {
    pub client: u64,
    pub clock: u64,
    pub ch: char,
    pub marks: BTreeMap<String, String>,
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

    /// D1 & D2: Inspect the actual retained rich-text container for `target` (even when the
    /// node is deleted in the tree) returning every character with its stable CRDT
    /// `(client, clock)` identity and current marks.
    fn inspect_text_identities(&self, target: EntityId) -> Result<Vec<TextCharIdentity>>;

    /// E2: Returns `true` if `target` holds any live content (text characters, text marks,
    /// list items, or attributes) authored by a peer other than `local_peer`.
    fn node_has_foreign_live_content(&self, target: EntityId, local_peer: PeerId) -> Result<bool> {
        let _ = (target, local_peer);
        Ok(false)
    }

    /// D4: Merge a verified same-epoch checkpoint snapshot (up to snapshot-sized limits,
    /// > 1 MiB) into this engine WITHOUT resetting local undo/redo history or tracker state.
    fn import_snapshot_preserving_history(&mut self, cp: &Checkpoint) -> Result<Applied>;

    /// Validate and export an incremental delta WITHOUT mutating live engine state.
    /// Callers journal the returned `PreparedTransaction`, then apply it via
    /// [`Self::commit_prepared`] or discard it via [`Self::abort_prepared`].
    fn prepare_transact(
        &mut self,
        origin: LocalOrigin,
        intent: Intent,
    ) -> Result<PreparedTransaction>;

    /// Validate and export a local undo delta WITHOUT mutating live engine state or stacks.
    fn prepare_undo(&mut self, origin: LocalOrigin) -> Result<PreparedTransaction>;

    /// Validate and export a local redo delta WITHOUT mutating live engine state or stacks.
    fn prepare_redo(&mut self, origin: LocalOrigin) -> Result<PreparedTransaction>;

    /// Apply a previously prepared (and durably journaled) transaction, undo, or redo to the
    /// live engine after verifying the live base stamp matches `prepared.batch.base`.
    fn commit_prepared(&mut self, prepared: PreparedTransaction) -> Result<Batch>;

    /// Discard a prepared transaction when journaling fails before [`Self::commit_prepared`].
    /// Live engine state and undo/redo stacks remain untouched.
    fn abort_prepared(&mut self);

    /// Inspect `stamp` and return the highest applied engine clock for `peer` (0 if absent).
    fn peer_clock_in_stamp(&self, stamp: &Stamp, peer: PeerId) -> Result<u64>;

    /// Advance bounded background work left by earlier imports (an amortized replay pass,
    /// buffered frames whose dependencies arrived, writers a quota hook now allows) and report
    /// the effects that work completed. The owning actor calls this while
    /// [`Self::has_pending_replay`] is `true`; engines without background work return an empty
    /// result.
    fn replay_step(&mut self) -> Result<Applied> {
        Ok(Applied {
            at: self.stamp(),
            effects: EffectSet::default(),
            pending: false,
            changed: Vec::new(),
        })
    }

    /// `true` while [`Self::replay_step`] can make progress on its own. Work that waits on
    /// something outside the engine (a quota hook deferring a writer, missing dependencies) is
    /// excluded, so a host that pumps `replay_step` while this is `true` never spins; such work
    /// is retried on every later `import` / `replay_step`.
    fn has_pending_replay(&self) -> bool {
        false
    }

    /// Placement changes a replay-quota hook has parked (excluded from
    /// [`Self::has_pending_replay`]). Parked work moves only when the engine re-offers it to the
    /// hook, which happens on every `import` and `replay_step`. A host that installs a quota
    /// hook must therefore also call `replay_step` when the hook's answer may have changed
    /// (for example on a timer while this is non-zero), or parked work waits for the next
    /// remote frame. Engines without a quota hook return 0.
    fn parked_replay_changes(&self) -> usize {
        0
    }

    /// Waiting remote changes this engine gave up on so far: changes that turned out to be
    /// invalid, expired before what they build on arrived, or made room for others.
    fn dropped_waiting_changes(&self) -> u64 {
        0
    }

    /// `true` once after a waiting change was dropped (see [`Self::dropped_waiting_changes`]).
    /// It may have been an honest change that nobody sends again by itself, so the host asks a
    /// peer or the server for [`Self::delta`] since [`Self::stamp`] and imports it. Hosts check
    /// this after `restore`, `import`, `replay_step` and `checkpoint`.
    fn take_resync_request(&mut self) -> bool {
        false
    }

    /// `true` once the engine refuses all further work because its live state may have
    /// diverged (for example a failed or panicking integration after validation passed). The
    /// owner must reopen the document from its checkpoint and journal.
    fn is_poisoned(&self) -> bool {
        false
    }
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

/// Read-only backend query used to validate an entire `Intent` (including `Intent::Compound`)
/// before opening a mutating CRDT transaction or touching undo state.
pub(crate) trait IntentQuery {
    fn load_live_nodes(&self) -> BTreeMap<EntityId, Option<EntityId>>;
    fn text_unicode_len(&self, target: EntityId) -> usize;
    fn list_len(&self, list_id: EntityId) -> usize;
}

#[derive(Default)]
struct ValidationOverlay {
    nodes: Option<BTreeMap<EntityId, Option<EntityId>>>,
    text_lens: BTreeMap<EntityId, usize>,
    list_lens: BTreeMap<EntityId, usize>,
}

/// Validate `intent` completely against read-only document state before any mutation occurs.
pub(crate) fn validate_intent_read_only(query: &impl IntentQuery, intent: &Intent) -> Result<()> {
    let mut overlay = ValidationOverlay::default();
    validate_intent_inner(query, &mut overlay, intent)
}

fn validate_intent_inner(
    query: &impl IntentQuery,
    overlay: &mut ValidationOverlay,
    intent: &Intent,
) -> Result<()> {
    match intent {
        Intent::CreateNode { id, parent, .. } => {
            let nodes = overlay.nodes.get_or_insert_with(|| query.load_live_nodes());
            if nodes.contains_key(id) {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::DuplicateEntityId,
                });
            }
            if let Some(p) = parent {
                if !nodes.contains_key(p) {
                    return Err(CollabError::InvalidIntent {
                        code: IntentErrorCode::TargetNotFound,
                    });
                }
            }
            nodes.insert(*id, *parent);
            Ok(())
        }
        Intent::MoveNode { id, new_parent, .. } => {
            let nodes = overlay.nodes.get_or_insert_with(|| query.load_live_nodes());
            if !nodes.contains_key(id) {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::TargetNotFound,
                });
            }
            if let Some(p) = new_parent {
                if p == id {
                    return Err(CollabError::InvalidIntent {
                        code: IntentErrorCode::CycleDetected,
                    });
                }
                if !nodes.contains_key(p) {
                    return Err(CollabError::InvalidIntent {
                        code: IntentErrorCode::TargetNotFound,
                    });
                }
                let mut cur = Some(*p);
                let mut visited = 0usize;
                let max_hops = nodes.len().saturating_add(1);
                while let Some(anc) = cur {
                    if anc == *id {
                        return Err(CollabError::InvalidIntent {
                            code: IntentErrorCode::CycleDetected,
                        });
                    }
                    visited += 1;
                    if visited > max_hops {
                        return Err(CollabError::InvalidIntent {
                            code: IntentErrorCode::CycleDetected,
                        });
                    }
                    cur = nodes.get(&anc).copied().flatten();
                }
            }
            nodes.insert(*id, *new_parent);
            Ok(())
        }
        Intent::DeleteNode { id } => {
            let nodes = overlay.nodes.get_or_insert_with(|| query.load_live_nodes());
            if !nodes.contains_key(id) {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::TargetNotFound,
                });
            }
            let mut removed = BTreeSet::new();
            removed.insert(*id);
            nodes.remove(id);
            loop {
                let children: Vec<EntityId> = nodes
                    .iter()
                    .filter_map(|(&nid, &par)| {
                        par.and_then(|p| removed.contains(&p).then_some(nid))
                    })
                    .collect();
                if children.is_empty() {
                    break;
                }
                for child in children {
                    nodes.remove(&child);
                    removed.insert(child);
                }
            }
            Ok(())
        }
        Intent::SetAttr { id, .. } => {
            let nodes = overlay.nodes.get_or_insert_with(|| query.load_live_nodes());
            if !nodes.contains_key(id) {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::TargetNotFound,
                });
            }
            Ok(())
        }
        Intent::TextInsert { target, pos, text } => {
            let len = overlay
                .text_lens
                .entry(*target)
                .or_insert_with(|| query.text_unicode_len(*target));
            if (*pos as usize) > *len {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                });
            }
            *len = len.saturating_add(text.chars().count());
            Ok(())
        }
        Intent::TextDelete {
            target,
            pos,
            len: del_len,
        } => {
            let cur = overlay
                .text_lens
                .entry(*target)
                .or_insert_with(|| query.text_unicode_len(*target));
            let end = (*pos as usize).checked_add(*del_len as usize).ok_or(
                CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                },
            )?;
            if end > *cur {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                });
            }
            *cur -= *del_len as usize;
            Ok(())
        }
        Intent::TextMark {
            target, start, end, ..
        }
        | Intent::TextUnmark {
            target, start, end, ..
        } => {
            let cur = *overlay
                .text_lens
                .entry(*target)
                .or_insert_with(|| query.text_unicode_len(*target));
            let s = *start as usize;
            let e = *end as usize;
            if s >= e || e > cur {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                });
            }
            Ok(())
        }
        Intent::ListInsert { list_id, .. } => {
            let cur = overlay
                .list_lens
                .entry(*list_id)
                .or_insert_with(|| query.list_len(*list_id));
            *cur = cur.saturating_add(1);
            Ok(())
        }
        Intent::ListMove { list_id, from, to } => {
            let cur = *overlay
                .list_lens
                .entry(*list_id)
                .or_insert_with(|| query.list_len(*list_id));
            if (*from as usize) >= cur || (*to as usize) >= cur {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                });
            }
            Ok(())
        }
        Intent::ListSet { list_id, index, .. } => {
            let cur = *overlay
                .list_lens
                .entry(*list_id)
                .or_insert_with(|| query.list_len(*list_id));
            if (*index as usize) >= cur {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                });
            }
            Ok(())
        }
        Intent::ListDelete { list_id, index } => {
            let cur = overlay
                .list_lens
                .entry(*list_id)
                .or_insert_with(|| query.list_len(*list_id));
            if (*index as usize) >= *cur {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                });
            }
            *cur -= 1;
            Ok(())
        }
        Intent::SetMetadata { .. } => Ok(()),
        Intent::Compound(items) => {
            if items.is_empty() {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::EmptyCompound,
                });
            }
            for item in items {
                validate_intent_inner(query, overlay, item)?;
            }
            Ok(())
        }
        Intent::UndoStep { .. } | Intent::RedoStep { .. } => Err(CollabError::InvalidIntent {
            code: IntentErrorCode::InvalidOrigin,
        }),
    }
}

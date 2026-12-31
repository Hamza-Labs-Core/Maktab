//! Local-first CRDT collaboration engine (`CollabEngine`), Loro 1.21.1 primary adapter,
//! Yrs 0.28.2 fallback adapter, and 4-part lossless native preservation manifest (`S05-01`).

#![forbid(unsafe_code)]

pub mod adapters;
pub mod diff;
pub mod engine;
pub mod history;
pub mod identity;
pub mod preservation;
pub mod semantic;
pub mod undo;
pub mod verify;

use crate::engine::{CollabEngine, EngineCapabilities, EngineConfig, Result};
use maktab_protocol::collab::{
    ActionSource, Checkpoint, Codec, CollabError, Cut, Intent, LocalOrigin, PeerId,
};
use maktab_protocol::{ActorId, DocumentId, DocumentRole};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Open an actor-local `CollabEngine` for the requested codec if enabled by `caps`.
///
/// Fails closed with `CollabError::CodecDisabled` if the codec is disabled by build features
/// or runtime capability gating.
pub fn open_engine(
    config: EngineConfig,
    caps: EngineCapabilities,
) -> Result<Box<dyn CollabEngine>> {
    if !caps.is_enabled(config.codec) {
        return Err(CollabError::CodecDisabled {
            codec: config.codec,
        });
    }
    match config.codec {
        Codec::LoroV1 => {
            #[cfg(feature = "loro-engine")]
            {
                Ok(Box::new(engine::loro::LoroEngine::new(config)?))
            }
            #[cfg(not(feature = "loro-engine"))]
            {
                Err(CollabError::CodecDisabled {
                    codec: Codec::LoroV1,
                })
            }
        }
        Codec::YrsV1 => {
            #[cfg(feature = "yrs-engine")]
            {
                Ok(Box::new(engine::yrs::YrsEngine::new(config)?))
            }
            #[cfg(not(feature = "yrs-engine"))]
            {
                Err(CollabError::CodecDisabled {
                    codec: Codec::YrsV1,
                })
            }
        }
    }
}

/// Output of an authorized cross-codec epoch migration: retains the old epoch's archived
/// checkpoint alongside the freshly verified new-epoch engine.
pub struct MigratedEngine {
    pub archived_checkpoint: Checkpoint,
    pub new_engine: Box<dyn CollabEngine>,
}

/// Perform an authorized frozen cross-codec migration:
/// 1. Capture a full archived checkpoint of `source` (retaining old history).
/// 2. Project neutral canonical semantics (`SemanticDoc`).
/// 3. Reimport into a fresh engine on `target_codec` with `epoch + 1`, preserving all
///    stable entity UUIDs, marks, lists, metadata, and manifest digest.
/// 4. Verify exact canonical semantic equality before returning.
pub fn migrate_codec(
    source: &mut dyn CollabEngine,
    target_codec: Codec,
    doc_id: DocumentId,
    new_peer: PeerId,
    caps: EngineCapabilities,
) -> Result<MigratedEngine> {
    let archived_checkpoint = source.checkpoint(Cut::Full)?;
    if archived_checkpoint.pending.is_some() {
        return Err(CollabError::MissingBase);
    }
    let semantic_before = source.project()?;
    let new_epoch = archived_checkpoint
        .at
        .epoch
        .checked_add(1)
        .ok_or(CollabError::BudgetExceeded)?;

    let mut target = open_engine(
        EngineConfig {
            doc_id,
            codec: target_codec,
            schema: archived_checkpoint.at.schema,
            epoch: new_epoch,
            peer: new_peer,
            manifest: archived_checkpoint.manifest,
        },
        caps,
    )?;

    let import_origin = LocalOrigin {
        doc_id,
        account_id: ActorId(Uuid::nil()),
        peer: new_peer,
        action_group: Uuid::nil(),
        source: ActionSource::Import,
        role: DocumentRole::Owner,
    };

    // Re-create nodes in topological parent-first, sibling-order sequence.
    let mut created = BTreeSet::new();
    let mut remaining: Vec<_> = semantic_before.nodes.values().cloned().collect();
    while !remaining.is_empty() {
        let mut ready: Vec<_> = remaining
            .iter()
            .filter(|n| n.parent.is_none_or(|p| created.contains(&p)))
            .cloned()
            .collect();
        if ready.is_empty() {
            return Err(CollabError::UnsafeProjection { reasons: vec![] });
        }
        ready.sort_by_key(|n| (n.parent, n.order, n.id));
        for node in ready {
            target.transact(
                import_origin,
                Intent::CreateNode {
                    id: node.id,
                    parent: node.parent,
                    index: Some(node.order),
                    node_kind: node.node_kind,
                    attrs: node.attrs,
                },
            )?;
            created.insert(node.id);
        }
        remaining.retain(|n| !created.contains(&n.id));
    }

    // Re-create rich texts & marks.
    for (entity_id, runs) in &semantic_before.texts {
        let mut cursor = 0u32;
        for run in runs {
            let char_len = run.text.chars().count() as u32;
            if char_len > 0 {
                target.transact(
                    import_origin,
                    Intent::TextInsert {
                        target: *entity_id,
                        pos: cursor,
                        text: run.text.clone(),
                    },
                )?;
                for (mk, mv) in &run.marks {
                    target.transact(
                        import_origin,
                        Intent::TextMark {
                            target: *entity_id,
                            start: cursor,
                            end: cursor + char_len,
                            key: mk.clone(),
                            value: mv.clone(),
                        },
                    )?;
                }
                cursor += char_len;
            }
        }
    }

    // Re-create movable lists.
    for (list_id, items) in &semantic_before.lists {
        for (idx, item) in items.iter().enumerate() {
            target.transact(
                import_origin,
                Intent::ListInsert {
                    list_id: *list_id,
                    index: idx as u32,
                    item_id: item.item_id,
                    value: item.value.clone(),
                },
            )?;
        }
    }

    // Re-create metadata.
    for (k, v) in &semantic_before.metadata {
        target.transact(
            import_origin,
            Intent::SetMetadata {
                key: k.clone(),
                value: Some(v.clone()),
            },
        )?;
    }

    // Verify exact canonical semantic equality before publishing the migrated epoch.
    let semantic_after = target.project()?;
    if semantic_after.canonical_digest() != semantic_before.canonical_digest() {
        return Err(CollabError::UnsafeProjection { reasons: vec![] });
    }

    Ok(MigratedEngine {
        archived_checkpoint,
        new_engine: target,
    })
}

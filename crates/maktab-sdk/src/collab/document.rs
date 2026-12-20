//! Serialized SDK document actor (`S05-01`).
//!
//! Owns one actor-local `Box<dyn CollabEngine>` plus its exclusive non-cloneable `PeerLease`,
//! committing peer counters atomically with durable journal entries so interrupted writes
//! never advance state or publish unjournaled batches. No engine handle ever crosses this
//! boundary.

use maktab_collab::engine::{CollabEngine, EngineCapabilities, EngineConfig};
use maktab_collab::identity::PeerLease;
use maktab_collab::open_engine;
use maktab_collab::preservation::projection::{build_export, plan_export, ProjectionRequest};
use maktab_collab::preservation::verify::{verify_export, VerifiedExport};
use maktab_collab::semantic::SemanticDoc;
use maktab_protocol::collab::{
    encode_frame_header, encode_offer_cbor, Applied, Batch, Checkpoint, CollabError,
    CorruptInputCode, Cut, Digest, ExportPlan, FrameHeader, FrameKind, Intent, LocalOrigin,
    Manifest, OfferMetadata, Stamp,
};
use maktab_protocol::DocumentId;
use sha2::{Digest as _, Sha256};

/// One durable local outbox journal entry committed atomically with the writer's peer counter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JournalEntry {
    pub doc_id: DocumentId,
    pub epoch: u32,
    pub peer_counter: u64,
    pub batch: Batch,
    pub raw_sha256: Digest,
}

/// Abstract durable local storage for client journals and verified checkpoints
/// (SQLite WAL on native, IndexedDB+OPFS on web, in-memory for tests).
pub trait JournalStore {
    /// Atomically persist `entry` and the writer's new `peer_counter`.
    fn append_atomic(&mut self, entry: JournalEntry) -> Result<(), CollabError>;

    /// Atomically install a verified checkpoint without corrupting the previous checkpoint.
    fn save_checkpoint_atomic(
        &mut self,
        doc_id: DocumentId,
        checkpoint: Checkpoint,
    ) -> Result<(), CollabError>;

    fn last_checkpoint(&self, doc_id: DocumentId) -> Option<&Checkpoint>;
    fn entries(&self, doc_id: DocumentId) -> Vec<JournalEntry>;
}

/// In-memory `JournalStore` with optional fault injection for chaos testing interrupted writes.
#[derive(Debug, Default)]
pub struct InMemoryJournalStore {
    entries: Vec<JournalEntry>,
    checkpoints: std::collections::BTreeMap<uuid::Uuid, Checkpoint>,
    pub fail_next_append: bool,
    pub fail_next_checkpoint: bool,
}

impl InMemoryJournalStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl JournalStore for InMemoryJournalStore {
    fn append_atomic(&mut self, entry: JournalEntry) -> Result<(), CollabError> {
        if self.fail_next_append {
            self.fail_next_append = false;
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            });
        }
        self.entries.push(entry);
        Ok(())
    }

    fn save_checkpoint_atomic(
        &mut self,
        doc_id: DocumentId,
        checkpoint: Checkpoint,
    ) -> Result<(), CollabError> {
        if self.fail_next_checkpoint {
            self.fail_next_checkpoint = false;
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            });
        }
        self.checkpoints.insert(doc_id.0, checkpoint);
        Ok(())
    }

    fn last_checkpoint(&self, doc_id: DocumentId) -> Option<&Checkpoint> {
        self.checkpoints.get(&doc_id.0)
    }

    fn entries(&self, doc_id: DocumentId) -> Vec<JournalEntry> {
        self.entries
            .iter()
            .filter(|e| e.doc_id == doc_id)
            .cloned()
            .collect()
    }
}

/// Serialized `maktab.collab.v1` wire pair: OFFER (`0x03`) immediately followed by UPDATE (`0x04`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WireOfferPair {
    pub offer_frame: Vec<u8>,
    pub update_frame: Vec<u8>,
    pub metadata: OfferMetadata,
}

/// Serialized actor owning one `CollabEngine` instance and its exclusive `PeerLease`.
pub struct DocumentActor<S: JournalStore> {
    doc_id: DocumentId,
    lease: PeerLease,
    engine: Box<dyn CollabEngine>,
    store: S,
    next_wire_seq: u32,
}

impl<S: JournalStore> DocumentActor<S> {
    /// Open a new actor bound to an exclusive `PeerLease` and durable `JournalStore`.
    pub fn open(
        config: EngineConfig,
        caps: EngineCapabilities,
        lease: PeerLease,
        store: S,
    ) -> Result<Self, CollabError> {
        if lease.doc_id() != config.doc_id || lease.peer() != config.peer {
            return Err(CollabError::ReusedPeer { peer: config.peer });
        }
        let engine = open_engine(config, caps)?;
        Ok(Self {
            doc_id: config.doc_id,
            lease,
            engine,
            store,
            next_wire_seq: 1,
        })
    }

    pub fn stamp(&self) -> Stamp {
        self.engine.stamp()
    }

    pub fn peer_counter(&self) -> u64 {
        self.lease.counter()
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut S {
        &mut self.store
    }

    /// Execute one local transaction, journal it atomically with the peer counter before
    /// publishing, and roll back engine state cleanly if journaling fails.
    pub fn transact(&mut self, origin: LocalOrigin, intent: Intent) -> Result<Batch, CollabError> {
        let rollback_cp = self.engine.checkpoint(Cut::Full)?;
        let prev_counter = self.lease.counter();

        let batch = self.engine.transact(origin, intent)?;
        let new_counter = self.lease.next_counter();
        let entry = JournalEntry {
            doc_id: self.doc_id,
            epoch: batch.base.epoch,
            peer_counter: new_counter,
            raw_sha256: sha256(&batch.raw),
            batch: batch.clone(),
        };

        if let Err(err) = self.store.append_atomic(entry) {
            self.lease.rollback_counter(prev_counter);
            let _ = self.engine.restore(&rollback_cp);
            return Err(err);
        }
        Ok(batch)
    }

    pub fn import(&mut self, raw: &[u8]) -> Result<Applied, CollabError> {
        self.engine.import(raw)
    }

    pub fn delta(&mut self, since: &Stamp) -> Result<Vec<u8>, CollabError> {
        self.engine.delta(since)
    }

    /// Capture a checkpoint and persist it atomically; if storage fails, the previous verified
    /// checkpoint remains intact.
    pub fn checkpoint(&mut self, cut: Cut) -> Result<Checkpoint, CollabError> {
        let cp = self.engine.checkpoint(cut)?;
        self.store.save_checkpoint_atomic(self.doc_id, cp.clone())?;
        Ok(cp)
    }

    pub fn restore(&mut self, cp: &Checkpoint) -> Result<(), CollabError> {
        self.engine.restore(cp)
    }

    pub fn project(&self) -> Result<SemanticDoc, CollabError> {
        self.engine.project()
    }

    pub fn undo(&mut self, origin: LocalOrigin) -> Result<Batch, CollabError> {
        let rollback_cp = self.engine.checkpoint(Cut::Full)?;
        let prev_counter = self.lease.counter();

        let batch = self.engine.undo(origin)?;
        let new_counter = self.lease.next_counter();
        let entry = JournalEntry {
            doc_id: self.doc_id,
            epoch: batch.base.epoch,
            peer_counter: new_counter,
            raw_sha256: sha256(&batch.raw),
            batch: batch.clone(),
        };
        if let Err(err) = self.store.append_atomic(entry) {
            self.lease.rollback_counter(prev_counter);
            let _ = self.engine.restore(&rollback_cp);
            return Err(err);
        }
        Ok(batch)
    }

    pub fn redo(&mut self, origin: LocalOrigin) -> Result<Batch, CollabError> {
        let rollback_cp = self.engine.checkpoint(Cut::Full)?;
        let prev_counter = self.lease.counter();

        let batch = self.engine.redo(origin)?;
        let new_counter = self.lease.next_counter();
        let entry = JournalEntry {
            doc_id: self.doc_id,
            epoch: batch.base.epoch,
            peer_counter: new_counter,
            raw_sha256: sha256(&batch.raw),
            batch: batch.clone(),
        };
        if let Err(err) = self.store.append_atomic(entry) {
            self.lease.rollback_counter(prev_counter);
            let _ = self.engine.restore(&rollback_cp);
            return Err(err);
        }
        Ok(batch)
    }

    /// Encode a committed `Batch` into the S05-02 `maktab.collab.v1` CBOR OFFER (`0x03`) frame
    /// immediately followed by its raw UPDATE (`0x04`) frame.
    pub fn prepare_offer_pair(
        &mut self,
        batch: &Batch,
        policy_rev: u64,
    ) -> Result<WireOfferPair, CollabError> {
        let intent_json =
            serde_json::to_vec(&batch.intent).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidCbor,
            })?;
        let raw_sha = sha256(&batch.raw);
        let metadata = OfferMetadata::from_parts(
            batch.op_id,
            batch.peer,
            batch.base.clone(),
            intent_json,
            batch.raw.len(),
            raw_sha,
            policy_rev,
        )?;
        let offer_body = encode_offer_cbor(&metadata)?;

        let offer_seq = self.next_wire_seq;
        let update_seq = offer_seq
            .checked_add(1)
            .ok_or(CollabError::BudgetExceeded)?;
        self.next_wire_seq = update_seq.saturating_add(1);

        let offer_hdr = encode_frame_header(FrameHeader {
            kind: FrameKind::Offer,
            doc_id: self.doc_id,
            epoch: batch.base.epoch,
            seq: offer_seq,
            payload_len: offer_body.len() as u32,
        })?;
        let update_hdr = encode_frame_header(FrameHeader {
            kind: FrameKind::Update,
            doc_id: self.doc_id,
            epoch: batch.base.epoch,
            seq: update_seq,
            payload_len: batch.raw.len() as u32,
        })?;

        let mut offer_frame = Vec::with_capacity(offer_hdr.len() + offer_body.len());
        offer_frame.extend_from_slice(&offer_hdr);
        offer_frame.extend_from_slice(&offer_body);

        let mut update_frame = Vec::with_capacity(update_hdr.len() + batch.raw.len());
        update_frame.extend_from_slice(&update_hdr);
        update_frame.extend_from_slice(&batch.raw);

        Ok(WireOfferPair {
            offer_frame,
            update_frame,
            metadata,
        })
    }

    /// Plan, build, and independently verify a native export against the pinned preservation manifest.
    pub fn export_verified(
        &self,
        source_bytes: &[u8],
        manifest: &Manifest,
        baseline_doc: &SemanticDoc,
    ) -> Result<(ExportPlan, Vec<u8>, VerifiedExport), CollabError> {
        let current_doc = self.engine.project()?;
        let stamp = self.engine.stamp();
        let req = ProjectionRequest {
            source_bytes,
            manifest,
            baseline_doc,
            current_doc: &current_doc,
            codec: stamp.codec,
            schema: stamp.schema,
            epoch: stamp.epoch,
        };
        let plan = plan_export(&req)?;
        let bytes = build_export(&req, &plan)?;
        let verified = verify_export(&req, &plan, &bytes)?;
        Ok((plan, bytes, verified))
    }
}

fn sha256(bytes: &[u8]) -> Digest {
    let mut h = Sha256::new();
    h.update(bytes);
    Digest(h.finalize().into())
}

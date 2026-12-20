//! Serialized SDK document actor (`S05-01`).
//!
//! - Owns one actor-local `Box<dyn CollabEngine>` plus its exclusive non-cloneable `PeerLease`.
//! - Uses prepare -> journal -> commit (`prepare_transact` -> `append_atomic` -> `commit_prepared`)
//!   so keystrokes never take full checkpoints and interrupted journal writes never touch live
//!   engine state (zero rollback).
//! - Mints `op_id`s from the persisted lease counter inside the same `append_atomic` transaction
//!   so reopening an actor never repeats an `op_id`.
//! - Restoring from a checkpoint that does not cover this peer's latest journaled clock
//!   automatically allocates a fresh random `PeerId` to prevent `(peer, clock)` reuse.

use maktab_collab::engine::{CollabEngine, EngineCapabilities, EngineConfig, PreparedTransaction};
use maktab_collab::identity::{mint_op_id, PeerLease, PeerRegistry};
use maktab_collab::open_engine;
use maktab_collab::preservation::projection::{build_export, plan_export, ProjectionRequest};
use maktab_collab::preservation::verify::{verify_export, VerifiedExport};
use maktab_collab::semantic::SemanticDoc;
use maktab_protocol::collab::{
    encode_frame_header, encode_offer_cbor, Applied, Batch, Checkpoint, CollabError,
    CorruptInputCode, Cut, Digest, ExportPlan, FrameHeader, FrameKind, Intent, LocalOrigin,
    Manifest, OfferMetadata, PeerId, Stamp,
};
use maktab_protocol::DocumentId;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Persisted writer identity and monotonic counter stored alongside the local journal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PersistedPeer {
    pub peer: PeerId,
    pub counter: u64,
    pub max_engine_clock: u64,
}

/// One durable local outbox journal entry committed atomically with the writer's peer counter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JournalEntry {
    pub doc_id: DocumentId,
    pub epoch: u32,
    pub peer_counter: u64,
    pub post_engine_clock: u64,
    pub batch: Batch,
    pub raw_sha256: Digest,
}

/// Abstract durable local storage for client journals, persisted peer counters, and verified
/// checkpoints (SQLite WAL on native, IndexedDB+OPFS on web, in-memory for tests).
pub trait JournalStore {
    /// Atomically persist `entry` together with the writer's new `peer_counter` and engine clock.
    fn append_atomic(&mut self, entry: JournalEntry) -> Result<(), CollabError>;

    /// Persist the active peer identity and counter for `doc_id`.
    fn save_peer_state(
        &mut self,
        doc_id: DocumentId,
        state: PersistedPeer,
    ) -> Result<(), CollabError>;

    /// Load the last persisted peer state for `doc_id`, if any.
    fn load_peer_state(&self, doc_id: DocumentId) -> Option<PersistedPeer>;

    /// Highest journaled `peer_counter` for `(doc_id, peer)` (0 if none).
    fn max_peer_counter(&self, doc_id: DocumentId, peer: PeerId) -> u64;

    /// Highest journaled engine clock for `(doc_id, peer)` (0 if none).
    fn max_engine_clock(&self, doc_id: DocumentId, peer: PeerId) -> u64;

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
    checkpoints: BTreeMap<Uuid, Checkpoint>,
    peers: BTreeMap<Uuid, PersistedPeer>,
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
            return Err(CollabError::StorageFailed);
        }
        let doc_key = entry.doc_id.0;
        let peer = entry.batch.peer;
        let counter = entry.peer_counter;
        let clock = entry.post_engine_clock;
        self.entries.push(entry);
        let prev = self.peers.get(&doc_key).copied();
        let updated = match prev {
            Some(p) if p.peer == peer => PersistedPeer {
                peer,
                counter: p.counter.max(counter),
                max_engine_clock: p.max_engine_clock.max(clock),
            },
            _ => PersistedPeer {
                peer,
                counter,
                max_engine_clock: clock,
            },
        };
        self.peers.insert(doc_key, updated);
        Ok(())
    }

    fn save_peer_state(
        &mut self,
        doc_id: DocumentId,
        state: PersistedPeer,
    ) -> Result<(), CollabError> {
        self.peers.insert(doc_id.0, state);
        Ok(())
    }

    fn load_peer_state(&self, doc_id: DocumentId) -> Option<PersistedPeer> {
        self.peers.get(&doc_id.0).copied()
    }

    fn max_peer_counter(&self, doc_id: DocumentId, peer: PeerId) -> u64 {
        let from_entries = self
            .entries
            .iter()
            .filter(|e| e.doc_id == doc_id && e.batch.peer == peer)
            .map(|e| e.peer_counter)
            .max()
            .unwrap_or(0);
        let from_peer = self
            .peers
            .get(&doc_id.0)
            .filter(|p| p.peer == peer)
            .map(|p| p.counter)
            .unwrap_or(0);
        from_entries.max(from_peer)
    }

    fn max_engine_clock(&self, doc_id: DocumentId, peer: PeerId) -> u64 {
        let from_entries = self
            .entries
            .iter()
            .filter(|e| e.doc_id == doc_id && e.batch.peer == peer)
            .map(|e| e.post_engine_clock)
            .max()
            .unwrap_or(0);
        let from_peer = self
            .peers
            .get(&doc_id.0)
            .filter(|p| p.peer == peer)
            .map(|p| p.max_engine_clock)
            .unwrap_or(0);
        from_entries.max(from_peer)
    }

    fn save_checkpoint_atomic(
        &mut self,
        doc_id: DocumentId,
        checkpoint: Checkpoint,
    ) -> Result<(), CollabError> {
        if self.fail_next_checkpoint {
            self.fail_next_checkpoint = false;
            return Err(CollabError::StorageFailed);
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
    config: EngineConfig,
    caps: EngineCapabilities,
    lease: PeerLease,
    engine: Box<dyn CollabEngine>,
    store: S,
    next_wire_seq: u32,
    poisoned: bool,
}

impl<S: JournalStore> DocumentActor<S> {
    /// Open an actor bound to an exclusive `PeerLease` and durable `JournalStore`.
    ///
    /// Restores the latest verified checkpoint (if any), replays all journal entries past that
    /// checkpoint for the active epoch, seeds the lease counter from the highest journaled
    /// `peer_counter`, and refuses to open if this peer already has journaled clocks beyond
    /// the recovered engine state.
    pub fn open(
        config: EngineConfig,
        caps: EngineCapabilities,
        lease: PeerLease,
        store: S,
    ) -> Result<Self, CollabError> {
        let engine = open_engine(config, caps)?;
        Self::open_with_engine(config, caps, lease, store, engine)
    }

    /// Open an actor with an explicitly provided `CollabEngine` implementation (used by tests
    /// and custom host adapters). Runs the identical checkpoint + journal recovery and peer
    /// clock checks as [`Self::open`].
    pub fn open_with_engine(
        mut config: EngineConfig,
        caps: EngineCapabilities,
        mut lease: PeerLease,
        mut store: S,
        mut engine: Box<dyn CollabEngine>,
    ) -> Result<Self, CollabError> {
        if lease.doc_id() != config.doc_id || lease.peer() != config.peer {
            return Err(CollabError::ReusedPeer { peer: config.peer });
        }
        let persisted_counter = store.max_peer_counter(config.doc_id, lease.peer());
        lease.sync_min_counter(persisted_counter);

        if let Some(cp) = store.last_checkpoint(config.doc_id).cloned() {
            engine.restore(&cp)?;
            config.epoch = cp.at.epoch;
            config.schema = cp.at.schema;
            config.manifest = cp.manifest;
        }

        // Set once one of our own journaled edits has to wait for remote work that was never
        // checkpointed. The engine then refuses our later edits, which skip ahead of it.
        let mut own_edit_waiting = false;
        for entry in store.entries(config.doc_id) {
            if entry.epoch != config.epoch {
                continue;
            }
            let current_peer_clock =
                engine.peer_clock_in_stamp(&engine.stamp(), entry.batch.peer)?;
            if current_peer_clock < entry.post_engine_clock {
                match engine.import(&entry.batch.raw) {
                    Ok(applied) => {
                        own_edit_waiting |= applied.pending
                            && entry.batch.peer == lease.peer()
                            && engine.peer_clock_in_stamp(&engine.stamp(), lease.peer())?
                                < entry.post_engine_clock;
                    }
                    Err(CollabError::CorruptInput { .. }) if own_edit_waiting => {
                        return Err(CollabError::ReusedPeer { peer: lease.peer() });
                    }
                    Err(err) => return Err(err),
                }
            }
        }
        // Journal replay may leave remote replay work queued; finish it before the actor is
        // handed out so an opened document always starts from a settled state.
        while engine.has_pending_replay() {
            engine.replay_step()?;
        }

        let live_clock = engine.peer_clock_in_stamp(&engine.stamp(), lease.peer())?;
        let persisted_clock = store.max_engine_clock(config.doc_id, lease.peer());
        if persisted_clock > live_clock {
            return Err(CollabError::ReusedPeer { peer: lease.peer() });
        }

        store.save_peer_state(
            config.doc_id,
            PersistedPeer {
                peer: lease.peer(),
                counter: lease.counter(),
                max_engine_clock: persisted_clock.max(live_clock),
            },
        )?;

        Ok(Self {
            doc_id: config.doc_id,
            config,
            caps,
            lease,
            engine,
            store,
            next_wire_seq: 1,
            poisoned: false,
        })
    }

    /// `true` once the actor or its engine refuses further work; the host then reopens the
    /// document from its checkpoint and journal.
    pub fn is_poisoned(&self) -> bool {
        self.poisoned || self.engine.is_poisoned()
    }

    fn ensure_healthy(&self) -> Result<(), CollabError> {
        if self.is_poisoned() {
            return Err(CollabError::MissingBase);
        }
        Ok(())
    }

    fn ensure_clock_not_behind(&self) -> Result<(), CollabError> {
        let live_clock = self
            .engine
            .peer_clock_in_stamp(&self.engine.stamp(), self.lease.peer())?;
        let journaled_clock = self.store.max_engine_clock(self.doc_id, self.lease.peer());
        if journaled_clock > live_clock {
            return Err(CollabError::ReusedPeer {
                peer: self.lease.peer(),
            });
        }
        Ok(())
    }

    fn commit_prepared_journaled(
        &mut self,
        mut prepared: PreparedTransaction,
    ) -> Result<Batch, CollabError> {
        let prev_counter = self.lease.counter();
        let new_counter = self.lease.next_counter();
        let op_id = mint_op_id(self.doc_id, self.lease.peer(), new_counter);
        prepared.batch.op_id = op_id;

        let entry = JournalEntry {
            doc_id: self.doc_id,
            epoch: prepared.batch.base.epoch,
            peer_counter: new_counter,
            post_engine_clock: prepared.post_engine_clock,
            raw_sha256: sha256(&prepared.batch.raw),
            batch: prepared.batch.clone(),
        };

        if let Err(err) = self.store.append_atomic(entry) {
            self.lease.rollback_counter(prev_counter);
            self.engine.abort_prepared();
            return Err(err);
        }

        match self.engine.commit_prepared(prepared) {
            Ok(batch) => Ok(batch),
            Err(err) => {
                self.poisoned = true;
                Err(err)
            }
        }
    }

    pub fn peer(&self) -> PeerId {
        self.lease.peer()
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

    /// Release the actor cleanly, returning its durable `JournalStore` and releasing its live
    /// `PeerLease` back to `registry`.
    pub fn close(self, registry: &mut PeerRegistry) -> S {
        registry.release(self.lease);
        self.store
    }

    /// Execute one local transaction using prepare -> journal -> commit:
    /// 1. Prepare and export the incremental update without mutating live engine state.
    /// 2. Mint a unique `op_id` from the lease counter and commit it atomically in `JournalStore`.
    ///    If journaling fails, roll back only the in-memory counter and discard the prepared delta;
    ///    live engine state and undo/redo stacks remain untouched.
    /// 3. Apply the prepared transaction to the live engine. Any commit error poisons the actor
    ///    so the caller must reopen from checkpoint + journal.
    pub fn transact(&mut self, origin: LocalOrigin, intent: Intent) -> Result<Batch, CollabError> {
        self.ensure_healthy()?;
        self.ensure_clock_not_behind()?;
        let prepared = self.engine.prepare_transact(origin, intent)?;
        self.commit_prepared_journaled(prepared)
    }

    /// Integrates a remote update. Some codecs (Yrs) cap the replay work one import may do and
    /// leave the rest queued: the returned effects then cover only the work done so far, and
    /// the host must pump [`Self::replay_step`] while [`Self::has_pending_replay`] is true.
    /// Local edits stay available meanwhile; the engine finishes the queued work itself
    /// before it applies one.
    pub fn import(&mut self, raw: &[u8]) -> Result<Applied, CollabError> {
        self.ensure_healthy()?;
        self.engine.import(raw)
    }

    /// `true` while queued remote replay work remains (see [`Self::import`]).
    pub fn has_pending_replay(&self) -> bool {
        !self.is_poisoned() && self.engine.has_pending_replay()
    }

    /// Placement changes parked by a replay-quota hook. While this is non-zero the host calls
    /// [`Self::replay_step`] when the hook may allow more work (for example on a timer);
    /// otherwise parked work waits for the next remote frame.
    pub fn parked_replay_changes(&self) -> usize {
        if self.is_poisoned() {
            0
        } else {
            self.engine.parked_replay_changes()
        }
    }

    /// Runs one bounded slice of queued remote replay work and returns its effects. The host
    /// calls this from its event loop between other work while [`Self::has_pending_replay`]
    /// is true, so a large remote replay never blocks the actor in one call.
    pub fn replay_step(&mut self) -> Result<Applied, CollabError> {
        self.ensure_healthy()?;
        self.engine.replay_step()
    }

    /// Pumps [`Self::replay_step`] up to `max_steps` times, stopping early once no replay work
    /// remains, and returns each step's result in order.
    pub fn drain_replay(&mut self, max_steps: usize) -> Result<Vec<Applied>, CollabError> {
        let mut out = Vec::new();
        while out.len() < max_steps && self.has_pending_replay() {
            out.push(self.replay_step()?);
        }
        Ok(out)
    }

    pub fn delta(&mut self, since: &Stamp) -> Result<Vec<u8>, CollabError> {
        self.ensure_healthy()?;
        self.engine.delta(since)
    }

    /// Capture a checkpoint and persist it atomically; if storage fails, the previous verified
    /// checkpoint remains intact.
    pub fn checkpoint(&mut self, cut: Cut) -> Result<Checkpoint, CollabError> {
        self.ensure_healthy()?;
        let cp = self.engine.checkpoint(cut)?;
        self.store.save_checkpoint_atomic(self.doc_id, cp.clone())?;
        Ok(cp)
    }

    /// Restore a verified checkpoint. If `cp` does not cover this peer's latest journaled clock,
    /// allocates a fresh random `PeerId` via `registry` so `(peer, clock)` is never reused.
    pub fn restore(
        &mut self,
        cp: &Checkpoint,
        registry: &mut PeerRegistry,
    ) -> Result<PeerId, CollabError> {
        self.ensure_healthy()?;
        let cp_clock = self.engine.peer_clock_in_stamp(&cp.at, self.lease.peer())?;
        let journaled_clock = self.store.max_engine_clock(self.doc_id, self.lease.peer());

        if journaled_clock > 0 && cp_clock < journaled_clock {
            let writer_id = self.lease.writer_id().to_owned();
            let fresh_lease = registry.allocate_exclusive(self.doc_id, writer_id)?;
            let fresh_peer = fresh_lease.peer();
            let fresh_config = EngineConfig {
                peer: fresh_peer,
                epoch: cp.at.epoch,
                schema: cp.at.schema,
                manifest: cp.manifest,
                ..self.config
            };
            let mut fresh_engine = match open_engine(fresh_config, self.caps) {
                Ok(eng) => eng,
                Err(err) => {
                    registry.release(fresh_lease);
                    return Err(err);
                }
            };
            if let Err(err) = fresh_engine.restore(cp) {
                registry.release(fresh_lease);
                return Err(err);
            }
            if let Err(err) = self.store.save_peer_state(
                self.doc_id,
                PersistedPeer {
                    peer: fresh_peer,
                    counter: 0,
                    max_engine_clock: 0,
                },
            ) {
                registry.release(fresh_lease);
                return Err(err);
            }
            let old_lease = core::mem::replace(&mut self.lease, fresh_lease);
            registry.release(old_lease);
            self.engine = fresh_engine;
            self.config = fresh_config;
            return Ok(fresh_peer);
        }

        self.engine.restore(cp)?;
        Ok(self.lease.peer())
    }

    pub fn project(&self) -> Result<SemanticDoc, CollabError> {
        self.ensure_healthy()?;
        self.engine.project()
    }

    /// Execute one local undo step via prepare -> journal -> commit without taking a checkpoint
    /// or disturbing either undo/redo stack if journaling fails.
    pub fn undo(&mut self, origin: LocalOrigin) -> Result<Batch, CollabError> {
        self.ensure_healthy()?;
        self.ensure_clock_not_behind()?;
        let prepared = self.engine.prepare_undo(origin)?;
        self.commit_prepared_journaled(prepared)
    }

    /// Execute one local redo step via prepare -> journal -> commit without taking a checkpoint
    /// or disturbing either undo/redo stack if journaling fails.
    pub fn redo(&mut self, origin: LocalOrigin) -> Result<Batch, CollabError> {
        self.ensure_healthy()?;
        self.ensure_clock_not_behind()?;
        let prepared = self.engine.prepare_redo(origin)?;
        self.commit_prepared_journaled(prepared)
    }

    /// Encode a committed `Batch` into the S05-02 `maktab.collab.v1` CBOR OFFER (`0x03`) frame
    /// immediately followed by its raw UPDATE (`0x04`) frame.
    pub fn prepare_offer_pair(
        &mut self,
        batch: &Batch,
        policy_rev: u64,
    ) -> Result<WireOfferPair, CollabError> {
        self.ensure_healthy()?;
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
        self.ensure_healthy()?;
        let current_doc = self.engine.project()?;
        let stamp = self.engine.stamp();
        let req = ProjectionRequest {
            doc_id: self.doc_id,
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

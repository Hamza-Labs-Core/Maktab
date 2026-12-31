//! Earlier revisions of a room: reading one, going back to one, and the cells that two people
//! wrote without knowing of each other.
//!
//! What the server itself writes goes through the same admission as any other change, as an
//! exclusive writer of its own in the name of the person who asked for it. So the document
//! guard, the log, the receipts and the broadcast know nothing of this module.

use super::{RoomActor, RoomOutbound};
use crate::collab::admission::{AuthenticatedSession, RoomPolicyGuard};
use crate::collab::checkpoint::CheckpointBlobStore;
use crate::collab::wal::{RoomWalStore, WalChangeRow};
use maktab_collab::engine::EngineConfig;
use maktab_collab::history::{self, Logged};
use maktab_collab::identity::mint_random_peer_id;
use maktab_collab::open_engine;
use maktab_collab::semantic::SemanticDoc;
use maktab_crypto::SecureRandom;
use maktab_protocol::collab::{
    ActionSource, Batch, Checkpoint, CollabError, Cut, Digest, EntityId, FrameBody, HelloPayload,
    Intent, LocalOrigin, OfferMetadata, PeerId, WireErrorCode,
};
use maktab_protocol::{ActorId, DocumentRole, OperationId};
use std::collections::BTreeMap;
use uuid::Uuid;

/// How many earlier changes a change is compared with. Whoever wrote offline for longer than
/// this may miss a notice; no change is ever lost by it.
const LOOK_BACK: u64 = 500;

/// A value that does not stand in its cell, since somebody wrote there at the same time.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CellConflict {
    pub rev: u64,
    /// Who wrote the later of the two.
    pub actor: ActorId,
    pub target: EntityId,
    pub cell: String,
    pub lost: String,
    /// What stands there. `None` when the cell was emptied.
    pub kept: Option<String>,
}

fn code(error: CollabError) -> WireErrorCode {
    match error {
        CollabError::BudgetExceeded => WireErrorCode::BudgetExceeded,
        CollabError::EntropyUnavailable => WireErrorCode::Unavailable,
        _ => WireErrorCode::CorruptCheckpoint,
    }
}

impl<W: RoomWalStore, B: CheckpointBlobStore, P: RoomPolicyGuard> RoomActor<W, B, P> {
    fn head_checkpoint(&mut self) -> Result<Checkpoint, WireErrorCode> {
        self.engine.checkpoint(Cut::Full).map_err(code)
    }

    fn config(&self, peer: PeerId) -> EngineConfig {
        EngineConfig {
            doc_id: self.scope.doc_id,
            codec: self.room.codec,
            schema: self.room.schema,
            epoch: self.room.epoch,
            peer,
            manifest: self.room.manifest_digest,
        }
    }

    fn read_at(&mut self, vector: &[u8]) -> Result<SemanticDoc, WireErrorCode> {
        let head = self.head_checkpoint()?;
        let checkpoint = history::at(&head, vector).map_err(code)?;
        history::read(self.config(PeerId(2)), self.caps, &checkpoint).map_err(code)
    }

    /// The clocks of the document right after `rev`.
    fn vector_at(&self, rev: u64) -> Result<Vec<u8>, WireErrorCode> {
        // Every accepted change left the state it led to in its receipt, which stays.
        let first = rev.max(1);
        let rows = self
            .wal
            .read_tail(self.scope, first - 1, Some(first), &self.cipher_key)?;
        let row = rows
            .first()
            .filter(|row| row.lsn == first && row.epoch == self.room.epoch)
            .ok_or(WireErrorCode::CorruptCheckpoint)?;
        let receipt = self
            .wal
            .lookup_receipt(self.scope, row.op_id)?
            .ok_or(WireErrorCode::CorruptCheckpoint)?;
        if rev == 0 {
            history::without(&receipt.ack_vector, &row.raw).map_err(code)
        } else {
            Ok(receipt.ack_vector)
        }
    }

    /// What the document said at an earlier revision, 0 being what it began with.
    pub fn past(&mut self, rev: u64) -> Result<SemanticDoc, WireErrorCode> {
        match rev.cmp(&self.room.head_lsn) {
            std::cmp::Ordering::Greater => Err(WireErrorCode::InvalidFrame),
            std::cmp::Ordering::Equal => self.project(),
            std::cmp::Ordering::Less => {
                let vector = self.vector_at(rev)?;
                self.read_at(&vector)
            }
        }
    }

    /// Who made the change with this number, and as which revision.
    pub fn receipt(&self, op_id: OperationId) -> Result<Option<(ActorId, u64)>, WireErrorCode> {
        let receipt = self.wal.lookup_receipt(self.scope, op_id)?;
        Ok(receipt.map(|receipt| (receipt.actor_id, receipt.lsn)))
    }

    /// Make the document read like `then` again and return the new revision. `None` when it
    /// already does. A large difference takes several changes; the last one is `op_id`.
    pub fn bring_back(
        &mut self,
        session: AuthenticatedSession,
        op_id: OperationId,
        then: &SemanticDoc,
        rng: &dyn SecureRandom,
    ) -> Result<Option<u64>, WireErrorCode> {
        let head = self.head_checkpoint()?;
        let peer = mint_random_peer_id().map_err(code)?;
        let made = history::restore(self.config(peer), self.caps, &head, then).map_err(code)?;
        let Some(batches) = made else {
            return Ok(None);
        };
        self.commit_as(session, peer, op_id, batches, rng).map(Some)
    }

    /// Write one attribute in the name of somebody and return the new revision.
    pub fn write_attribute(
        &mut self,
        session: AuthenticatedSession,
        op_id: OperationId,
        id: EntityId,
        key: &str,
        value: Option<&str>,
        rng: &dyn SecureRandom,
    ) -> Result<u64, WireErrorCode> {
        let head = self.head_checkpoint()?;
        let peer = mint_random_peer_id().map_err(code)?;
        let mut engine = open_engine(self.config(peer), self.caps).map_err(code)?;
        engine.restore(&head).map_err(code)?;
        let origin = LocalOrigin {
            doc_id: self.scope.doc_id,
            account_id: session.actor_id,
            peer,
            action_group: Uuid::nil(),
            source: ActionSource::UserEdit,
            role: DocumentRole::Editor,
        };
        let intent = Intent::SetAttr {
            id,
            key: key.to_owned(),
            value: value.map(str::to_owned),
        };
        let batch = engine.transact(origin, intent).map_err(code)?;
        self.commit_as(session, peer, op_id, vec![batch], rng)
    }

    fn commit_as(
        &mut self,
        mut session: AuthenticatedSession,
        peer: PeerId,
        op_id: OperationId,
        batches: Vec<Batch>,
        rng: &dyn SecureRandom,
    ) -> Result<u64, WireErrorCode> {
        let sid = session.session_id;
        session.bound_peer = peer;
        let stamp = self.stamp();
        let hello = HelloPayload {
            codec: self.room.codec,
            schema: self.room.schema,
            peer,
            vector: stamp.vector,
            frontier: stamp.frontier,
            last_lsn: self.room.head_lsn,
            generation: self.room.acl_generation,
            capabilities: 0,
        };
        let opening = self.handle_hello(session, self.room.epoch, &hello);
        let result = match refused(&opening) {
            Some(code) => Err(code),
            None => self.offer_all(sid, peer, op_id, batches, rng),
        };
        self.disconnect_subscriber(sid);
        result
    }

    fn offer_all(
        &mut self,
        sid: Uuid,
        peer: PeerId,
        op_id: OperationId,
        batches: Vec<Batch>,
        rng: &dyn SecureRandom,
    ) -> Result<u64, WireErrorCode> {
        let mut rev = None;
        let last = batches.len();
        for (batch, counter) in batches.into_iter().zip(1..) {
            let id = if counter == last { op_id } else { batch.op_id };
            let intent =
                serde_json::to_vec(&batch.intent).map_err(|_| WireErrorCode::CorruptCheckpoint)?;
            let offer = OfferMetadata::from_parts(
                id,
                peer,
                batch.base,
                intent,
                batch.raw.len(),
                Digest(maktab_crypto::sha256(&batch.raw)),
                self.room.policy_rev,
            )
            .map_err(code)?
            .with_peer_counter(counter as u64);
            let answers = self.handle_client_offer(sid, &offer, &batch.raw, counter as u64, rng);
            // This writer hears of its own changes as well, and needs none of that.
            self.drain_subscriber(sid);
            rev = answers.iter().find_map(|answer| match answer {
                RoomOutbound::Control(FrameBody::Ack(ack)) if ack.op_id == id => Some(ack.lsn),
                _ => None,
            });
            if rev.is_none() {
                return Err(refused(&answers).unwrap_or(WireErrorCode::Unavailable));
            }
        }
        rev.ok_or(WireErrorCode::Unavailable)
    }

    /// The cells whose writers had not seen each other, of the changes after `since`. `watched`
    /// says which attributes are cells.
    pub fn cell_conflicts(
        &mut self,
        since: u64,
        watched: impl Fn(&str) -> bool,
    ) -> Result<Vec<CellConflict>, WireErrorCode> {
        let head = self.room.head_lsn;
        if since >= head || !self.wrote_apart(since, &watched)? {
            return Ok(Vec::new());
        }
        let from = since.saturating_sub(LOOK_BACK);
        let rows = self
            .wal
            .read_tail(self.scope, from, Some(head), &self.cipher_key)?;
        let intents = intents(&rows)?;
        let log: Vec<Logged<'_>> = rows
            .iter()
            .zip(&intents)
            .map(|(row, intent)| Logged {
                rev: row.lsn,
                base: &row.base_vector,
                intent,
                raw: &row.raw,
            })
            .collect();
        let clashes = history::clashes(&log, since, watched).map_err(code)?;

        let value = |doc: &SemanticDoc, id: EntityId, key: &str| {
            doc.nodes
                .get(&id)
                .and_then(|node| node.attrs.get(key))
                .cloned()
        };
        let mut found = Vec::new();
        let mut docs = BTreeMap::new();
        for clash in clashes {
            let row = rows
                .iter()
                .find(|row| row.lsn == clash.rev)
                .ok_or(WireErrorCode::CorruptCheckpoint)?;
            if let std::collections::btree_map::Entry::Vacant(slot) = docs.entry(clash.rev) {
                // Only the change at hand is kept: a document is large.
                let seen = self.read_at(&row.base_vector)?;
                slot.insert((seen, self.past(clash.rev - 1)?, self.past(clash.rev)?));
            }
            docs.retain(|rev, _| *rev == clash.rev);
            let (seen, before, after) = &docs[&clash.rev];
            let (seen, before, now) = (
                value(seen, clash.target, &clash.key),
                value(before, clash.target, &clash.key),
                value(after, clash.target, &clash.key),
            );
            // Both wrote the same, or the other one put back what this writer had seen.
            if before == seen || clash.mine == before {
                continue;
            }
            let lost = if now == clash.mine {
                before
            } else {
                clash.mine
            };
            let Some(lost) = lost.filter(|lost| now.as_ref() != Some(lost)) else {
                continue;
            };
            found.push(CellConflict {
                rev: clash.rev,
                actor: row.actor_id,
                target: clash.target,
                cell: clash.key,
                lost,
                kept: now,
            });
        }
        Ok(found)
    }

    /// Whether any change after `since` wrote a watched attribute without having seen all that
    /// came before it. Answers from memory, for this is asked after every change.
    fn wrote_apart(
        &self,
        since: u64,
        watched: &impl Fn(&str) -> bool,
    ) -> Result<bool, WireErrorCode> {
        let first = self.cached_tail.partition_point(|row| row.lsn <= since);
        let rows = &self.cached_tail[first..];
        if rows.first().map(|row| row.lsn) != Some(since + 1) {
            return Ok(true);
        }
        let mut vector = self.engine.stamp().vector;
        for (row, intent) in rows.iter().zip(intents(rows)?).rev() {
            vector = history::without(&vector, &row.raw).map_err(code)?;
            if history::writes(&intent).keys().any(|(_, key)| watched(key))
                && !history::same_vector(&vector, &row.base_vector).map_err(code)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn intents(rows: &[WalChangeRow]) -> Result<Vec<Intent>, WireErrorCode> {
    rows.iter()
        .map(|row| {
            serde_json::from_slice(&row.intent_json).map_err(|_| WireErrorCode::CorruptCheckpoint)
        })
        .collect()
}

fn refused(answers: &[RoomOutbound]) -> Option<WireErrorCode> {
    answers.iter().find_map(|answer| match answer {
        RoomOutbound::Control(FrameBody::Error(error)) => Some(error.code),
        RoomOutbound::Close { code, .. } => Some(*code),
        // Only a change that knew too little is answered with this, and this writer knows all.
        RoomOutbound::Control(FrameBody::Need(_)) => Some(WireErrorCode::Unavailable),
        _ => None,
    })
}

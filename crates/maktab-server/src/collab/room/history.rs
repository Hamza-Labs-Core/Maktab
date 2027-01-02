//! Earlier revisions of a room: reading one, going back to one, and the cells that two people
//! wrote without knowing of each other.
//!
//! What the server itself writes goes through the same admission as any other change, as an
//! exclusive writer of its own in the name of the person who asked for it. So the document
//! guard, the log, the receipts and the broadcast know nothing of this module. What takes
//! several changes is in the log with all of them or not at all, and nobody hears of the
//! first one before the last one is written.

use super::{RoomActor, RoomOutbound};
use crate::collab::admission::{
    emit_commit, prepare_offer_pair, AuthenticatedSession, PreparedOffer, RoomPolicyGuard,
};
use crate::collab::checkpoint::CheckpointBlobStore;
use crate::collab::wal::{RoomWalStore, WalChangeRow};
use maktab_collab::engine::EngineConfig;
use maktab_collab::history::{self, Logged};
use maktab_collab::identity::{mint_op_id, mint_random_peer_id};
use maktab_collab::open_engine;
use maktab_collab::semantic::SemanticDoc;
use maktab_crypto::SecureRandom;
use maktab_protocol::collab::{
    ActionSource, Admission, Batch, Checkpoint, CollabError, Cut, Digest, EntityId, FrameBody,
    HelloPayload, Intent, LocalOrigin, OfferMetadata, PeerId, WireErrorCode,
};
use maktab_protocol::{ActorId, DocumentRole, OperationId};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

/// How many earlier changes a change is compared with. Whoever wrote offline for longer than
/// this may miss a notice; no change is ever lost by it.
const LOOK_BACK: u64 = 500;

/// What puts a cell right after its writer dismissed a value there. `mends` has whose writes it is
/// about. Any other change does not have it.
#[derive(serde::Deserialize)]
struct Mending {
    kind: String,
    id: EntityId,
    key: String,
    mends: Vec<(u64, i32, i32)>,
}

/// A value that does not stand in its cell, since somebody wrote there at the same time.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CellConflict {
    pub rev: u64,
    /// Who wrote the later of the two.
    pub actor: ActorId,
    pub target: EntityId,
    pub cell: String,
    /// Empty if somebody had emptied the cell. That is only told of writers whose numbers were
    /// minted before they were divided: see `Clash::modest`.
    pub lost: String,
    /// What stands there. `None` when the cell was emptied.
    pub kept: Option<String>,
    /// What stands there came with `rev`. If not, the value of `rev` is the one that lost.
    pub won: bool,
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

    /// The writer of a revision. What the server itself writes has one of its own.
    pub fn writer(&self, rev: u64) -> Result<PeerId, WireErrorCode> {
        let of = |rows: &[WalChangeRow]| rows.iter().find(|row| row.lsn == rev).map(|row| row.peer);
        if let Some(peer) = of(&self.cached_tail) {
            return Ok(peer);
        }
        let before = rev.checked_sub(1).ok_or(WireErrorCode::InvalidFrame)?;
        let rows = self
            .wal
            .read_tail(self.scope, before, Some(rev), &self.cipher_key)?;
        of(&rows).ok_or(WireErrorCode::CorruptCheckpoint)
    }

    /// Who wrote what an attribute has now, also if it reads the same as before.
    pub fn attribute_writer(
        &mut self,
        target: EntityId,
        key: &str,
    ) -> Result<Option<PeerId>, WireErrorCode> {
        history::last_writer(&self.head_checkpoint()?, target, key).map_err(code)
    }

    /// Make the document read like `then` again and return the new revision. `None` when it
    /// already does. A large difference takes several changes; the last one is `op_id`. After an
    /// error none of them is there, and the same request can be made again.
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

    /// Write one attribute in the name of somebody and return the new revision. `peer` is a
    /// fresh writer number. Nothing else is ever written under it, so [`Self::writer`] of a
    /// revision tells whether it was this very attempt, also if `op_id` was used for another one.
    /// What the attribute has already is written too, and then it has it from this change.
    pub fn write_attribute(
        &mut self,
        session: AuthenticatedSession,
        op_id: OperationId,
        peer: PeerId,
        (id, key): (EntityId, &str),
        value: Option<&str>,
        rng: &dyn SecureRandom,
    ) -> Result<u64, WireErrorCode> {
        let head = self.head_checkpoint()?;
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
        let set = |value: Option<&str>| Intent::SetAttr {
            id,
            key: key.to_owned(),
            value: value.map(str::to_owned),
        };
        let doc = engine.project().map_err(code)?;
        let now = doc.nodes.get(&id).and_then(|node| node.attrs.get(key));
        // The engine leaves out a value that is there, but never an emptying.
        let intent = if value.is_some() && now.map(String::as_str) == value {
            Intent::Compound(vec![set(None), set(value)])
        } else {
            set(value)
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
        let written = match refused(&opening) {
            Some(code) => Err(code),
            None => self
                .prepare_all(sid, peer, op_id, batches)
                .and_then(|changes| self.write_all(changes, op_id, rng)),
        };
        if written.is_ok() {
            let now = self.last_access_recheck_ms;
            self.maybe_touch_web_session(sid, now);
        }
        // This writer needs to hear nothing of its own changes.
        self.disconnect_subscriber(sid);
        let mut rev = None;
        for PreparedOffer { commit, broadcast } in written? {
            let lsn = commit.expected_head_lsn + 1;
            self.promote(commit.actor_id, &broadcast, &commit.raw, lsn);
            self.pending_outbox_events.push(commit.outbox_event_id);
            self.broadcast_committed_pair(Arc::new(broadcast), Arc::from(commit.raw));
            rev = Some(lsn);
        }
        rev.ok_or(WireErrorCode::Unavailable)
    }

    /// Check every change against the document that the ones before it make, on a copy. The
    /// document itself, the log and everybody who is here know nothing of them yet.
    fn prepare_all(
        &mut self,
        sid: Uuid,
        peer: PeerId,
        op_id: OperationId,
        batches: Vec<Batch>,
    ) -> Result<Vec<PreparedOffer>, WireErrorCode> {
        self.sync_access_from_store()?;
        self.verify_subscriber_actor_access(sid)?;
        if self.writes_frozen {
            return Err(WireErrorCode::Unavailable);
        }
        let session = match self.subscribers.get(&sid) {
            Some(sub) if !sub.closed => sub.session.clone(),
            Some(sub) => return Err(sub.close_reason.unwrap_or(WireErrorCode::Revoked)),
            None => return Err(WireErrorCode::Revoked),
        };
        let mut room = self.room.clone();
        let mut head = self.head_checkpoint()?;
        let mut draft = open_engine(self.config(PeerId(2)), self.caps).map_err(code)?;
        draft.restore(&head).map_err(code)?;
        let last = batches.len() as u64;
        let mut changes = Vec::with_capacity(batches.len());
        for (batch, counter) in batches.into_iter().zip(1_u64..) {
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
                room.policy_rev,
            )
            .map_err(code)?
            .with_peer_counter(counter);
            let change = prepare_offer_pair(
                &self.wal,
                &self.policy,
                self.caps,
                &session,
                self.lease.owner,
                self.lease.writer_fence,
                &room,
                &self.floor_checkpoint,
                &head,
                &self.cached_tail,
                &offer,
                &batch.raw,
                counter,
            )
            .map_err(|outcome| match outcome.admission {
                Admission::Reject(code) => code,
                Admission::Duplicate { .. } => WireErrorCode::DuplicateConflict,
                // Only a change that knew too little is answered so, and this writer knows all.
                Admission::NeedBase | Admission::Commit { .. } => WireErrorCode::Unavailable,
            })?;
            changes.push(change);
            if counter < last {
                draft.import(&batch.raw).map_err(code)?;
                head = draft.checkpoint(Cut::Full).map_err(code)?;
                room.head_lsn += 1;
            }
        }
        Ok(changes)
    }

    /// Write all of them, or none. Gives them back once they are in the log.
    fn write_all(
        &mut self,
        changes: Vec<PreparedOffer>,
        op_id: OperationId,
        rng: &dyn SecureRandom,
    ) -> Result<Vec<PreparedOffer>, WireErrorCode> {
        let commits = changes.iter().map(|change| change.commit.clone()).collect();
        if let Err(code) = self
            .wal
            .commit_changes_atomic(commits, &self.cipher_key, rng)
        {
            // Only the answer may be lost. The receipt of the last one stands for all of them.
            match self.wal.lookup_receipt(self.scope, op_id) {
                Ok(Some(_)) => {}
                held => {
                    let fence = self.lease.writer_fence;
                    emit_commit(&self.room, fence, self.room.head_lsn, 0, Err(code));
                    if held.is_err() {
                        // Nobody knows. What the log has by now is what counts.
                        let _ = self.reload_engine_from_durable();
                    }
                    return Err(code);
                }
            }
        }
        for change in &changes {
            let (lsn, size) = (change.commit.expected_head_lsn + 1, change.commit.raw.len());
            emit_commit(&self.room, self.lease.writer_fence, lsn, size, Ok(()));
        }
        Ok(changes)
    }

    /// Whether a change is there only to put a cell right, and is not to get there: somebody has
    /// written there since, or what stands there is not by `actor`. With the same clock a higher
    /// number would put it on top of that. Nobody gets it either if that cannot be told. `head` is
    /// what the change would be added to, with nothing in between.
    pub(super) fn outrun(&self, head: &Checkpoint, offer: &OfferMetadata, actor: ActorId) -> bool {
        let Ok(asked) = serde_json::from_slice::<serde_json::Value>(&offer.intent_json) else {
            return false;
        };
        if asked.get("mends").is_none() {
            return false;
        }
        // Sent once more, it is answered like any change that is there already.
        match self.wal.lookup_receipt(self.scope, offer.op_id) {
            Ok(Some(_)) => return false,
            Ok(None) => {}
            Err(_) => return true,
        }
        let Ok(Mending {
            kind,
            id,
            key,
            mends,
        }) = serde_json::from_value(asked)
        else {
            return true;
        };
        let Ok(Some((peer, counter))) = history::last_write(head, id, &key) else {
            return true;
        };
        kind != "set_attr"
            || !mends.iter().any(|&(by, from, to)| {
                by == peer.0
                    && (from..to).contains(&counter)
                    && self.made(actor, peer, from, counter)
            })
    }

    /// Whether the change that a writer began with the operation `from` is by `actor`, and has
    /// `counter` in it. Its receipt says so, which stays when the log is cut short.
    ///
    /// Only the web editor makes corrections, and only of its own changes. It names each change by
    /// the operation that it begins with. The native engine names one by the operation after the
    /// last one, which is where the next change of a web writer begins: to look there too would take
    /// the receipt of another change for this one. So a native change is not found, and a correction
    /// that names it is not taken.
    fn made(&self, actor: ActorId, peer: PeerId, from: i32, counter: i32) -> bool {
        let Ok(first) = u64::try_from(from) else {
            return false;
        };
        let op_id = mint_op_id(self.scope.doc_id, peer, first);
        let Ok(Some(receipt)) = self.wal.lookup_receipt(self.scope, op_id) else {
            return false;
        };
        receipt.actor_id == actor
            && history::clock_in(&receipt.ack_vector, peer).is_ok_and(|end| counter < end)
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
            let won = now == clash.mine;
            let lost = if won { before } else { clash.mine };
            let lost = match lost {
                Some(lost) if now.as_ref() != Some(&lost) => lost,
                None if clash.modest && now.is_some() => String::new(),
                _ => continue,
            };
            found.push(CellConflict {
                rev: clash.rev,
                actor: row.actor_id,
                target: clash.target,
                cell: clash.key,
                lost,
                kept: now,
                won,
            });
        }
        Ok(found)
    }

    /// The changes after `since` that wrote each of the watched attributes, the oldest first.
    /// Also one that wrote what was there before: whoever looked at the older one has not seen it.
    pub fn cells_written(
        &self,
        since: u64,
        watched: impl Fn(&str) -> bool,
    ) -> Result<BTreeMap<(EntityId, String), Vec<u64>>, WireErrorCode> {
        let head = self.room.head_lsn;
        let mut written = BTreeMap::<(EntityId, String), Vec<u64>>::new();
        if since >= head {
            return Ok(written);
        }
        let first = self.cached_tail.partition_point(|row| row.lsn <= since);
        let held = &self.cached_tail[first..];
        let read;
        let rows = if held.first().is_some_and(|row| row.lsn == since + 1) {
            held
        } else {
            read = self
                .wal
                .read_tail(self.scope, since, Some(head), &self.cipher_key)?;
            read.as_slice()
        };
        for (row, intent) in rows.iter().zip(intents(rows)?) {
            for (cell, _) in history::writes(&intent) {
                if watched(&cell.1) {
                    written.entry(cell).or_default().push(row.lsn);
                }
            }
        }
        Ok(written)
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

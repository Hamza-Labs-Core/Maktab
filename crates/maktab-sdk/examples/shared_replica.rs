//! Opt-in loopback demo. Each worker owns one real SDK replica.
#![cfg(target_arch = "wasm32")]
use maktab_collab::{engine::EngineCapabilities, identity::PeerRegistry};
use maktab_crypto::{CryptoError, SecureRandom};
struct BrowserRandom;
impl SecureRandom for BrowserRandom {
    fn generate(&self, len: usize) -> Result<Vec<u8>, CryptoError> {
        let mut bytes = vec![0; len];
        getrandom::getrandom(&mut bytes).map_err(|_| CryptoError::Random)?;
        Ok(bytes)
    }
}
use maktab_protocol::{
    collab::{
        ActionSource, Checkpoint, Codec, Digest, EntityId, Intent, LocalOrigin, PeerId, SyncState,
        COLLAB_SCHEMA_VERSION,
    },
    ActorId, DocumentId, DocumentRole, HomeRegion, KeyId,
};
use maktab_sdk::{
    collab::{ClientAction, SaveStatus, SyncClient},
    journal::{
        indexed_db::IndexedDbOpfsJournal, opfs::InMemoryOpfs, JournalCipherKey, JournalScope,
        OfflineJournal, OutboxEntry,
    },
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;
use wasm_bindgen::prelude::*;

const TEXT: EntityId = EntityId(Uuid::from_u128(77));
#[derive(Serialize, Deserialize)]
struct Saved {
    checkpoint: Checkpoint,
    lsn: u64,
    counter: u64,
    clock: u64,
    outbox: Vec<OutboxEntry>,
}
type Journal = IndexedDbOpfsJournal<InMemoryOpfs>;
#[wasm_bindgen]
pub struct Replica {
    client: SyncClient<Journal>,
    scope: JournalScope,
    undo_depth: usize,
    sent: Option<maktab_protocol::OperationId>,
}
fn fail<T: std::fmt::Debug>(error: T) -> JsValue {
    JsValue::from_str(&format!("Shared document operation failed: {error:?}"))
}
#[wasm_bindgen]
impl Replica {
    #[wasm_bindgen(constructor)]
    pub fn new(id: u32, saved: &str) -> Result<Replica, JsValue> {
        if !(2..=3).contains(&id) {
            return Err(fail(()));
        }
        let scope = JournalScope {
            doc_id: DocumentId(Uuid::from_u128(0xf000_0000_0001_0002)),
            account_id: ActorId(Uuid::from_u128(id.into())),
            region: HomeRegion::MeKsa,
        };
        let peer = PeerId(id.into());
        let tab = Uuid::from_u128(id.into());
        // The synchronous journal is a staging area. The worker persists each transaction
        // through BrowserIndexedDbOpfsJournal before publishing its frames or saved status.
        let mut journal = Journal::new(
            InMemoryOpfs::new(None),
            JournalCipherKey::new(
                KeyId(tab),
                maktab_crypto::random_array(&BrowserRandom).map_err(fail)?,
            ),
            Arc::new(BrowserRandom),
        );
        if !saved.is_empty() {
            let state: Saved = serde_json::from_str(saved).map_err(fail)?;
            journal.acquire_writer_lease(scope, tab).map_err(fail)?;
            journal
                .save_doc_meta(scope, 1, state.lsn, peer, state.counter, state.clock)
                .map_err(fail)?;
            journal
                .save_committed_checkpoint_atomic(scope, state.lsn, &state.checkpoint)
                .map_err(fail)?;
            if !state.outbox.is_empty() {
                journal
                    .append_outbox_batch_atomic(scope, &state.outbox, state.counter, state.clock)
                    .map_err(fail)?;
            }
        }
        let lease = PeerRegistry::new()
            .claim_existing(scope.doc_id, peer, 0, "local")
            .map_err(fail)?;
        let client = SyncClient::open(
            scope,
            Codec::YrsV1,
            COLLAB_SCHEMA_VERSION,
            1,
            Digest([0x5b; 32]),
            1,
            1,
            tab,
            EngineCapabilities {
                loro_enabled: false,
                yrs_enabled: true,
            },
            lease,
            journal,
        )
        .map_err(fail)?;
        Ok(Self {
            client,
            scope,
            undo_depth: 0,
            sent: None,
        })
    }
    pub fn cursor(&mut self, pos: u32) -> Result<Option<Vec<u8>>, JsValue> {
        let payload = maktab_protocol::collab::PresencePayload {
            session: self.scope.account_id.0,
            tick: self.client.committed_lsn(),
            focus: "note".into(),
            selection: Some(pos.to_le_bytes().to_vec()),
            ghost: None,
            viewport: None,
            following: None,
        };
        self.client.encode_presence(payload).map_err(fail)
    }
    pub fn take_cursor(&mut self) -> Option<u32> {
        let presence = self.client.take_presence()?;
        if presence.tick != self.client.committed_lsn() {
            return None;
        }
        Some(u32::from_le_bytes(presence.selection?.try_into().ok()?))
    }
    pub fn hello(&mut self) -> Result<Vec<u8>, JsValue> {
        self.sent = None;
        self.client.begin_connect(0, false).map_err(fail)
    }
    pub fn disconnect(&mut self) {
        self.client.on_disconnect();
        self.sent = None;
    }
    pub fn edit(&mut self, pos: u32, deletions: &str, text: String) -> Result<(), JsValue> {
        let mut intents = vec![];
        let ranges: Vec<(u32, u32)> = serde_json::from_str(deletions).map_err(fail)?;
        for (pos, len) in ranges.into_iter().rev() {
            intents.push(Intent::TextDelete {
                target: TEXT,
                pos,
                len,
            });
        }
        if !text.is_empty() {
            intents.push(Intent::TextInsert {
                target: TEXT,
                pos,
                text,
            });
        }
        let intent = match intents.len() {
            0 => return Ok(()),
            1 => intents.remove(0),
            _ => Intent::Compound(intents),
        };
        self.client
            .apply_local_edit(self.origin(ActionSource::UserEdit), intent)
            .map_err(fail)?;
        self.undo_depth += 1;
        Ok(())
    }
    pub fn undo(&mut self) -> Result<(), JsValue> {
        if self.undo_depth > 0 {
            match self.client.undo_local_edit(self.origin(ActionSource::Undo)) {
                Ok(_) => self.undo_depth -= 1,
                // Another writer may have removed every character we inserted.
                Err(maktab_sdk::journal::JournalError::UndoStackEmpty) => self.undo_depth = 0,
                Err(error) => return Err(fail(error)),
            }
        }
        Ok(())
    }
    /// None instructs the transport to reopen the session after missed pongs.
    pub fn heartbeat(&mut self, now: f64) -> Result<Option<String>, JsValue> {
        let mut frames = Vec::new();
        for action in self.client.on_timer(now as u64) {
            match action {
                ClientAction::SendBinary(frame) => frames.push(frame),
                ClientAction::CloseSocket { .. } => return Ok(None),
                other => return Err(fail(std::mem::discriminant(&other))),
            }
        }
        serde_json::to_string(&frames).map(Some).map_err(fail)
    }
    pub fn receive(&mut self, bytes: &[u8], now: f64) -> Result<String, JsValue> {
        let actions = self
            .client
            .on_server_binary(bytes, now as u64, false)
            .map_err(fail)?;
        if self.client.state() == SyncState::Live
            && self.client.committed_lsn() == 0
            && self.client.outbox().is_empty()
            && self.client.peer() == PeerId(2)
        {
            self.client
                .apply_local_edit(
                    self.origin(ActionSource::UserEdit),
                    Intent::CreateNode {
                        id: TEXT,
                        parent: None,
                        index: None,
                        node_kind: "paragraph".into(),
                        attrs: Default::default(),
                    },
                )
                .map_err(fail)?;
        }
        let mut frames = vec![];
        for action in actions {
            match action {
                ClientAction::SendBinary(bytes) => frames.push(bytes),
                other => return Err(fail(std::mem::discriminant(&other))),
            }
        }
        serde_json::to_string(&frames).map_err(fail)
    }
    pub fn flush(&mut self) -> Result<String, JsValue> {
        if self
            .sent
            .is_some_and(|id| self.client.outbox().iter().any(|e| e.op_id == id))
        {
            return Ok("[]".into());
        }
        let frames = self.client.flush_pending_offers().map_err(fail)?;
        self.sent = if frames.is_empty() {
            None
        } else {
            self.client.outbox().last().map(|e| e.op_id)
        };
        serde_json::to_string(&frames).map_err(fail)
    }
    pub fn view(&self) -> Result<String, JsValue> {
        let text = self.client.project_live().map_err(fail)?.plain_text(TEXT);
        let ids: Vec<_> = self
            .client
            .live_text_identities(TEXT)
            .map_err(fail)?
            .into_iter()
            .map(|item| format!("{}:{}", item.client, item.clock))
            .collect();
        serde_json::to_string(&serde_json::json!({"ids":ids,"text":text,"lsn":self.client.committed_lsn(),"synced":self.client.save_status()==SaveStatus::Synced,"pending":self.client.outbox().len(),"rejected":self.client.save_status()==SaveStatus::EditRejected})).map_err(fail)
    }
    pub fn snapshot(&mut self) -> Result<String, JsValue> {
        let checkpoint = self.client.persist_local_checkpoint().map_err(fail)?;
        let state = self
            .client
            .journal()
            .load_doc(self.scope)
            .map_err(fail)?
            .ok_or_else(|| fail(()))?;
        serde_json::to_string(&Saved {
            checkpoint,
            lsn: self.client.committed_lsn(),
            counter: self.client.peer_counter(),
            clock: state.max_engine_clock,
            outbox: self.client.outbox().to_vec(),
        })
        .map_err(fail)
    }
}
impl Replica {
    fn origin(&self, source: ActionSource) -> LocalOrigin {
        LocalOrigin {
            doc_id: self.scope.doc_id,
            account_id: self.scope.account_id,
            peer: self.client.peer(),
            role: DocumentRole::Editor,
            source,
            action_group: Uuid::from_u128(self.client.peer_counter() as u128 + 1),
        }
    }
}

//! Keep server control frames inside the document actor. The hosts transport only
//! region-relative requests and bounded responses. They never choose a cursor.
use super::{journal_fault, random_uuid, OfflineStore};
use crate::error::MobileError;
use maktab_protocol::collab::{
    decode_frame, Checkpoint, Codec, FrameBody, Intent, ResetPayload, SnapshotPayload,
    COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::mobile::{
    RecoveryPage, RecoveryQuery, MAX_MOBILE_CHECKPOINT_BYTES as MAX_BYTES, MAX_RECOVERY_PAGE_BYTES,
    RECOVERY_PAGE_SIZE as PAGE,
};
use maktab_protocol::DocumentRole;
use maktab_sdk::collab::{ReceiptMap, SaveStatus};
use maktab_sdk::journal::OutboxState;
use sha2::{Digest as _, Sha256};

#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct SyncRecovery {
    pub ticket: u64,
    pub epoch: u32,
    pub revision: u64,
    pub checkpoint_path: String,
    pub limit: u32,
    pub recovery_path: String,
    /// Empty for a normal SNAPSHOT. RESET has no digest, stamp or receipts.
    pub queries: Vec<Vec<u8>>,
}

pub(super) enum Pending {
    Snapshot(SnapshotPayload),
    // Number of operations that could have reached the server before the barrier.
    Reset(ResetPayload, usize),
}

fn limit(snapshot: &SnapshotPayload) -> Result<u32, MobileError> {
    if snapshot.checkpoint_id.is_nil()
        || snapshot.stamp.codec != Codec::LoroV1
        || snapshot.stamp.schema != COLLAB_SCHEMA_VERSION
        || snapshot.pending_digest.is_some()
        || snapshot.size == 0
        || snapshot.size > u64::from(MAX_BYTES)
        || snapshot.at_lsn > i64::MAX as u64
    {
        return Err(MobileError::PermissionLost);
    }
    Ok(snapshot.size as u32)
}

impl OfflineStore {
    pub(super) fn prepare(&mut self, pending: Pending) -> Result<SyncRecovery, MobileError> {
        let doc = self.scope.doc_id.0;
        let client = self.client()?;
        let mut queries = Vec::new();
        let (epoch, revision, limit, kind) = match &pending {
            Pending::Snapshot(snap) => {
                if snap.stamp.epoch != client.epoch() {
                    return Err(MobileError::PermissionLost);
                }
                (snap.stamp.epoch, snap.at_lsn, limit(snap)?, "snapshot")
            }
            Pending::Reset(reset, count) => {
                if reset.current_epoch == client.epoch() {
                    return Err(MobileError::Stale);
                }
                if reset.current_epoch < client.epoch() || reset.floor_lsn > i64::MAX as u64 {
                    return Err(MobileError::PermissionLost);
                }
                // Even an empty outbox needs the authenticated SNAPSHOT descriptor.
                for start in (0..(*count).max(1)).step_by(PAGE) {
                    let query = RecoveryQuery {
                        old_epoch: client.epoch(),
                        epoch: reset.current_epoch,
                        floor_lsn: reset.floor_lsn,
                        checkpoint_id: reset.checkpoint_id,
                        operations: client.outbox()[start..(start + PAGE).min(*count)]
                            .iter()
                            .map(|e| e.op_id)
                            .collect(),
                    };
                    queries.push(serde_json::to_vec(&query).map_err(|_| MobileError::Internal)?);
                }
                (reset.current_epoch, reset.floor_lsn, MAX_BYTES, "reset")
            }
        };
        tracing::info!(
            name: "sync.request",
            kind = kind,
            epoch = epoch,
            revision = revision,
            outbox = client.outbox().len() as u64,
        );
        self.ticket = self.ticket.checked_add(1).ok_or(MobileError::Internal)?;
        self.pending = Some(pending);
        Ok(SyncRecovery {
            ticket: self.ticket,
            epoch,
            revision,
            limit,
            queries,
            checkpoint_path: format!("/v1/live/{doc}/checkpoint"),
            recovery_path: format!("/v1/mobile/documents/{doc}/recovery"),
        })
    }

    fn reset_metadata(
        &self,
        reset: &ResetPayload,
        count: usize,
        replies: Vec<Vec<u8>>,
    ) -> Result<(SnapshotPayload, ReceiptMap), MobileError> {
        let client = self.client.as_ref().ok_or(MobileError::Stale)?;
        if replies.len() != count.div_ceil(PAGE).max(1) || client.outbox().len() < count {
            return Err(MobileError::PermissionLost);
        }
        let mut descriptor = None;
        let mut receipts = ReceiptMap::default();
        for (index, reply) in replies.into_iter().enumerate() {
            if reply.len() > MAX_RECOVERY_PAGE_BYTES {
                return Err(MobileError::PermissionLost);
            }
            let page: RecoveryPage =
                serde_json::from_slice(&reply).map_err(|_| MobileError::PermissionLost)?;
            let frame = maktab_crypto::base64url_decode(&page.snapshot)
                .map_err(|_| MobileError::PermissionLost)?;
            let wire = decode_frame(&frame, Some(self.scope.doc_id))
                .map_err(|_| MobileError::PermissionLost)?;
            let FrameBody::Snapshot(snap) = wire.body else {
                return Err(MobileError::PermissionLost);
            };
            if wire.header.epoch != reset.current_epoch
                || snap.stamp.epoch != reset.current_epoch
                || snap.at_lsn != reset.floor_lsn
                || (!reset.checkpoint_id.is_nil() && snap.checkpoint_id != reset.checkpoint_id)
                || descriptor.as_ref().is_some_and(|s| s != &snap)
            {
                return Err(MobileError::PermissionLost);
            }
            descriptor = Some(snap);
            let start = index * PAGE;
            let entries = &client.outbox()[start..(start + PAGE).min(count)];
            if page.receipts.len() != entries.len() {
                return Err(MobileError::PermissionLost);
            }
            for (entry, lsn) in entries.iter().zip(page.receipts) {
                if matches!(
                    entry.state,
                    OutboxState::Acked { lsn: ack } | OutboxState::Confirmed { lsn: ack } if ack != lsn
                ) {
                    return Err(MobileError::PermissionLost);
                }
                if lsn > reset.floor_lsn {
                    return Err(MobileError::PermissionLost);
                }
                if lsn != 0 {
                    receipts.insert_found(entry.op_id, client.epoch(), lsn);
                }
            }
        }
        // Edits made after the socket closed have never been offered.
        Ok((descriptor.ok_or(MobileError::PermissionLost)?, receipts))
    }

    pub(crate) fn install(
        &mut self,
        ticket: u64,
        replies: Vec<Vec<u8>>,
        bytes: Vec<u8>,
        now_ms: u64,
    ) -> Result<(), MobileError> {
        if ticket != self.ticket {
            return Err(MobileError::Stale);
        }
        let pending = self.pending.as_ref().ok_or(MobileError::Stale)?;
        let (snap, receipts) = match pending {
            Pending::Snapshot(snap) if replies.is_empty() => (snap.clone(), ReceiptMap::default()),
            Pending::Snapshot(_) => return Err(MobileError::PermissionLost),
            Pending::Reset(reset, count) => self.reset_metadata(reset, *count, replies)?,
        };
        if bytes.len() != limit(&snap)? as usize || Sha256::digest(&bytes)[..] != snap.digest.0 {
            // The latest checkpoint may have advanced between SNAPSHOT and GET.
            return Err(MobileError::Stale);
        }
        let cp = Checkpoint {
            at: snap.stamp.clone(),
            manifest: snap.manifest,
            snapshot: bytes,
            pending: None,
        };
        let client = self.client.as_mut().ok_or(MobileError::Stale)?;
        client
            .journal_mut()
            .renew_writer_lease(self.scope, self.writer)
            .map_err(|e| journal_fault(&e))?;
        match pending {
            Pending::Snapshot(_) => client
                .install_verified_snapshot(&snap, cp)
                .map_err(|e| journal_fault(&e))?,
            Pending::Reset(reset, _) => {
                client
                    .complete_epoch_reset(
                        reset,
                        cp,
                        random_uuid()?,
                        now_ms,
                        &receipts,
                        &mut self.peers,
                    )
                    .map_err(|e| journal_fault(&e))?;
            }
        }
        self.pending = None;
        self.resume_replay()?;
        self.refresh()?;
        tracing::info!(
            name: "sync.installed",
            epoch = snap.stamp.epoch,
            revision = snap.at_lsn,
            outbox = self.report().outbox,
        );
        Ok(())
    }

    /// The SDK writes the old base and full outbox atomically with the new peer.
    /// Its second transaction keys replay by (branch, original index), so restart
    /// cannot duplicate an operation. Never import old epoch update bytes.
    pub(super) fn resume_replay(&mut self) -> Result<bool, MobileError> {
        let client = self.client()?;
        if client.save_status() != SaveStatus::RecoveryRequired {
            return Ok(false);
        }
        let Some(branch) = client.last_recovery_branch() else {
            return Ok(false);
        };
        if branch.new_epoch != client.epoch()
            || branch.old_epoch >= branch.new_epoch
            || !branch.unreconciled_op_ids.is_empty()
        {
            return Ok(false);
        }
        let branch_id = branch.branch_id;
        let mut edits = branch
            .unsent_outbox
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                matches!(entry.state, OutboxState::Pending)
                    && !branch.reconciled_op_ids.contains_key(&entry.op_id)
            })
            .map(|(index, entry)| (index as u32, entry.intent.clone()))
            .collect::<Vec<_>>();
        if edits.is_empty() {
            // Complete an empty or fully acknowledged reset. Isolated operations
            // still need review, and the SDK retains any shadowed receipt.
            if branch
                .unsent_outbox
                .iter()
                .all(|entry| branch.reconciled_op_ids.contains_key(&entry.op_id))
            {
                client
                    .reapply_recovered_branch_selection(branch_id, DocumentRole::Editor, Vec::new())
                    .map_err(|e| journal_fault(&e))?;
            }
            return Ok(false);
        }
        let head = client
            .project_committed()
            .map_err(|e| super::sync_fault(&e))?;
        for (_, intent) in &mut edits {
            // Two phones may have independently materialized the same source
            // paragraph/cell. Do not create it twice or reinsert its source text.
            let Intent::Compound(parts) = intent else {
                continue;
            };
            let Some(Intent::CreateNode {
                id,
                node_kind,
                attrs,
                ..
            }) = parts.first()
            else {
                continue;
            };
            let Some(existing) = head.nodes.get(id) else {
                continue;
            };
            if !matches!(node_kind.as_str(), super::PARAGRAPH | super::CELL)
                || existing.node_kind != *node_kind
                || existing.attrs.get(super::REFERENCE) != attrs.get(super::REFERENCE)
            {
                // Incompatible identity. Leave the encrypted branch for review.
                return Ok(false);
            }
            // record_text inserts the original nonempty source before the
            // actual delta. A blank source has only the user's insertion.
            let skip = if parts.len() > 2 { 2 } else { 1 };
            if skip == 2 {
                let Some(Intent::TextInsert { text, .. }) = parts.get(1) else {
                    return Ok(false);
                };
                if head.plain_text(*id).as_ref() != Some(text)
                    && parts[skip..]
                        .iter()
                        .any(|part| matches!(part, Intent::TextDelete { .. }))
                {
                    // Do not delete remote text using offsets from a different base.
                    return Ok(false);
                }
            }
            parts.drain(..skip);
        }
        client
            .reapply_recovered_branch_selection(branch_id, DocumentRole::Editor, edits)
            .map_err(|e| journal_fault(&e))?;
        Ok(true)
    }
}

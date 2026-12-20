//! Stable entity identity minting and exclusive local peer lifecycle (`S05-01`).
//!
//! - Logical entity UUIDs are minted deterministically once at import or creation and
//!   carried across epochs.
//! - Persistent engine peers are allocated per exclusive local writer and committed
//!   atomically with journal entries. Live `PeerLease` handles are intentionally non-`Clone`
//!   so a cloned profile or second writer must allocate a fresh peer.

use maktab_protocol::collab::{CollabError, Digest, EntityId, PeerId};
use maktab_protocol::{DocumentId, OperationId};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Mint a deterministic, immutable logical entity UUID from `(doc_id, source_sha256, native_ref)`.
///
/// Peers restoring the canonical genesis derive identical IDs and never independently mint
/// conflicting UUIDs on open.
pub fn mint_entity_id(doc_id: DocumentId, source_sha256: Digest, native_ref: &str) -> EntityId {
    let mut material = Vec::with_capacity(17 + 32 + 1 + native_ref.len());
    material.extend_from_slice(b"maktab:entity:v1:");
    material.extend_from_slice(&source_sha256.0);
    material.push(b':');
    material.extend_from_slice(native_ref.as_bytes());
    EntityId(Uuid::new_v5(&doc_id.0, &material))
}

/// Deterministically derive a unique operation UUID for `(doc_id, peer, counter)`.
pub fn mint_op_id(doc_id: DocumentId, peer: PeerId, counter: u64) -> OperationId {
    let mut material = Vec::with_capacity(13 + 8 + 8);
    material.extend_from_slice(b"maktab:op:v1:");
    material.extend_from_slice(&peer.0.to_be_bytes());
    material.extend_from_slice(&counter.to_be_bytes());
    OperationId(Uuid::new_v5(&doc_id.0, &material))
}

/// Exclusive local writer lease. Intentionally NOT `Clone` so a live peer can never be cloned.
#[derive(Debug, Eq, PartialEq)]
pub struct PeerLease {
    doc_id: DocumentId,
    peer: PeerId,
    counter: u64,
    writer_id: String,
}

impl PeerLease {
    /// Construct a standalone lease for an exclusive local writer.
    pub fn new(
        doc_id: DocumentId,
        peer: PeerId,
        initial_counter: u64,
        writer_id: impl Into<String>,
    ) -> Result<Self, CollabError> {
        if !peer.is_valid() {
            return Err(CollabError::ReusedPeer { peer });
        }
        Ok(Self {
            doc_id,
            peer,
            counter: initial_counter,
            writer_id: writer_id.into(),
        })
    }

    pub const fn doc_id(&self) -> DocumentId {
        self.doc_id
    }

    pub const fn peer(&self) -> PeerId {
        self.peer
    }

    pub const fn counter(&self) -> u64 {
        self.counter
    }

    pub fn writer_id(&self) -> &str {
        &self.writer_id
    }

    /// Advance the local monotonic counter and return the newly allocated value.
    pub fn next_counter(&mut self) -> u64 {
        self.counter = self.counter.saturating_add(1);
        self.counter
    }

    /// Roll back the local counter if an atomic journal write fails.
    pub fn rollback_counter(&mut self, previous: u64) {
        self.counter = previous;
    }
}

/// Tracks active local writer leases per document and prevents peer reuse or cloning.
#[derive(Debug, Default)]
pub struct PeerRegistry {
    active: BTreeMap<(Uuid, PeerId), String>,
    next_peer: u64,
}

impl PeerRegistry {
    pub fn new() -> Self {
        Self {
            active: BTreeMap::new(),
            next_peer: 1,
        }
    }

    /// Allocate a fresh exclusive peer ID for a local writer on `doc_id`.
    pub fn allocate_exclusive(
        &mut self,
        doc_id: DocumentId,
        writer_id: impl Into<String>,
    ) -> Result<PeerLease, CollabError> {
        let writer = writer_id.into();
        while self.next_peer == 0
            || self
                .active
                .contains_key(&(doc_id.0, PeerId(self.next_peer)))
        {
            self.next_peer = self
                .next_peer
                .checked_add(1)
                .ok_or(CollabError::BudgetExceeded)?;
        }
        let peer = PeerId(self.next_peer);
        self.next_peer = self.next_peer.saturating_add(1);
        self.active.insert((doc_id.0, peer), writer.clone());
        PeerLease::new(doc_id, peer, 0, writer)
    }

    /// Attempt to claim an existing peer ID. Fails closed with `CollabError::ReusedPeer` if
    /// the peer is invalid or currently held by any live writer.
    pub fn claim_existing(
        &mut self,
        doc_id: DocumentId,
        peer: PeerId,
        writer_id: impl Into<String>,
    ) -> Result<PeerLease, CollabError> {
        if !peer.is_valid() || self.active.contains_key(&(doc_id.0, peer)) {
            return Err(CollabError::ReusedPeer { peer });
        }
        let writer = writer_id.into();
        self.active.insert((doc_id.0, peer), writer.clone());
        PeerLease::new(doc_id, peer, 0, writer)
    }

    /// Release an exclusive lease when a local writer actor closes cleanly.
    pub fn release(&mut self, lease: PeerLease) {
        self.active.remove(&(lease.doc_id.0, lease.peer));
    }

    pub fn is_active(&self, doc_id: DocumentId, peer: PeerId) -> bool {
        self.active.contains_key(&(doc_id.0, peer))
    }
}

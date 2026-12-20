//! Stable entity identity minting and exclusive local peer lifecycle (`S05-01`).
//!
//! - Logical entity UUIDs are minted deterministically once at import or creation and
//!   carried across epochs.
//! - `GENESIS_PEER_ID` (`PeerId(1)`) is reserved exclusively for server-side canonical
//!   genesis publication; live writers allocate cryptographically random 53-bit peer IDs
//!   in `2..=(2^53 - 1)` so independent devices and restarts never collide and Yrs 0.28's
//!   53-bit `ClientID` never aliases.
//! - Live `PeerLease` handles are intentionally non-`Clone` so a cloned profile or second
//!   writer must allocate a fresh peer.

use maktab_protocol::collab::{CollabError, CorruptInputCode, Digest, EntityId, PeerId};
use maktab_protocol::{DocumentId, OperationId};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Reserved peer ID used exclusively by server-side canonical genesis publication.
/// Live client writers never allocate or claim this peer ID.
pub const GENESIS_PEER_ID: PeerId = PeerId(1);

/// Maximum valid peer ID (`2^53 - 1`), guaranteeing lossless 1:1 mapping into both
/// Loro `PeerID` (`u64`) and Yrs 0.28 53-bit `ClientID` (as well as JS safe integers).
pub const MAX_WRITER_PEER_ID: u64 = (1u64 << 53) - 1;

/// Returns `true` if `peer` is a valid non-reserved writer peer (`2..=(2^53 - 1)`).
pub const fn is_valid_writer_peer(peer: PeerId) -> bool {
    peer.0 >= 2 && peer.0 <= MAX_WRITER_PEER_ID
}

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

/// Mint a cryptographically random writer `PeerId` in `2..=(2^53 - 1)`.
pub fn mint_random_peer_id() -> Result<PeerId, CollabError> {
    for _ in 0..64 {
        let mut buf = [0u8; 8];
        getrandom::getrandom(&mut buf).map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })?;
        let candidate = PeerId(u64::from_le_bytes(buf) & MAX_WRITER_PEER_ID);
        if is_valid_writer_peer(candidate) {
            return Ok(candidate);
        }
    }
    Err(CollabError::BudgetExceeded)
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
        if !is_valid_writer_peer(peer) {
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

    /// Raise the lease counter to at least `persisted_counter` (used when reopening from a
    /// durable journal so `op_id`s never repeat).
    pub fn sync_min_counter(&mut self, persisted_counter: u64) {
        if persisted_counter > self.counter {
            self.counter = persisted_counter;
        }
    }

    /// Advance the local monotonic counter and return the newly allocated value.
    pub fn next_counter(&mut self) -> u64 {
        self.counter = self.counter.saturating_add(1);
        self.counter
    }

    /// Roll back the local counter if an atomic journal write fails before engine commit.
    pub fn rollback_counter(&mut self, previous: u64) {
        self.counter = previous;
    }
}

/// Tracks active local writer leases per document and prevents peer reuse or cloning.
#[derive(Debug, Default)]
pub struct PeerRegistry {
    active: BTreeMap<(Uuid, PeerId), String>,
}

impl PeerRegistry {
    pub fn new() -> Self {
        Self {
            active: BTreeMap::new(),
        }
    }

    /// Allocate a fresh cryptographically random 53-bit peer ID (`2..=(2^53 - 1)`) for a
    /// local writer on `doc_id`. Never collides with `GENESIS_PEER_ID` or another active peer.
    pub fn allocate_exclusive(
        &mut self,
        doc_id: DocumentId,
        writer_id: impl Into<String>,
    ) -> Result<PeerLease, CollabError> {
        let writer = writer_id.into();
        for _ in 0..64 {
            let peer = mint_random_peer_id()?;
            if !self.active.contains_key(&(doc_id.0, peer)) {
                self.active.insert((doc_id.0, peer), writer.clone());
                return PeerLease::new(doc_id, peer, 0, writer);
            }
        }
        Err(CollabError::BudgetExceeded)
    }

    /// Claim a previously persisted peer ID and restore its durable `persisted_counter`.
    /// Fails closed with `CollabError::ReusedPeer` if the peer is `0`, `GENESIS_PEER_ID`,
    /// exceeds `MAX_WRITER_PEER_ID`, or is currently held by another live writer.
    pub fn claim_existing(
        &mut self,
        doc_id: DocumentId,
        peer: PeerId,
        persisted_counter: u64,
        writer_id: impl Into<String>,
    ) -> Result<PeerLease, CollabError> {
        if !is_valid_writer_peer(peer) || self.active.contains_key(&(doc_id.0, peer)) {
            return Err(CollabError::ReusedPeer { peer });
        }
        let writer = writer_id.into();
        self.active.insert((doc_id.0, peer), writer.clone());
        PeerLease::new(doc_id, peer, persisted_counter, writer)
    }

    /// Release an exclusive lease when a local writer actor closes cleanly.
    pub fn release(&mut self, lease: PeerLease) {
        self.active.remove(&(lease.doc_id.0, lease.peer));
    }

    pub fn is_active(&self, doc_id: DocumentId, peer: PeerId) -> bool {
        self.active.contains_key(&(doc_id.0, peer))
    }
}

//! Room admission pipeline: authorization, receipt deduplication, foreign client ID and
//! future-clock rejection, intent-at-base equivalence verification, policy/lock/signature
//! footprint checks, and atomic WAL commit (`S05-02`).

use crate::collab::checkpoint::RoomScope;
use crate::collab::crypto::{sha256_digest, RoomCipherKey};
use crate::collab::wal::{
    canonical_request_hash, PeerHighWater, RoomRow, RoomWalStore, WalChangeRow, WalCommitInput,
};
use maktab_collab::engine::{CollabEngine, EngineCapabilities, EngineConfig};
use maktab_collab::open_engine;
use maktab_collab::semantic::SemanticDoc;
use maktab_collab::verify::{
    checkout_loro_base_checkpoint, checkout_yrs_base_checkpoint, clocks_subset_of,
    inspect_checkpoint_authorship, stamp_clocks, touched_entity_footprint, verify_intent_and_apply,
    VerifyRejection,
};
use maktab_crypto::SecureRandom;
use maktab_protocol::collab::{
    AckPayload, Admission, Checkpoint, Cut, EffectSet, EntityId, Intent, OfferMetadata, PeerId,
    WireErrorCode,
};
use maktab_protocol::{ActorId, DocumentRole, HomeRegion};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Reference to the backing login session whose logout, revocation, or expiry must cut off
/// an open collaboration socket immediately on recheck and inside commit transactions.
///
/// Required on every real connection (`A3`). Shipped builds only expose `WebSession` and
/// `NativeFamily`; `TestUnchecked` is compiled solely for in-memory unit tests and is
/// unconditionally rejected by `validate_ws_upgrade_at` and `PostgresRoomWalStore`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum AuthSessionRef {
    /// Web session backed by `web_sessions.session_id` (S04-01).
    WebSession(Uuid),
    /// Native device grant family backed by `grant_families.id` + `devices` (S04-02).
    NativeFamily(Uuid),
    /// Explicit test-only sentinel for in-memory unit tests that do not test login-session
    /// lookup. Never available in shipped builds and rejected at WebSocket upgrade & Postgres.
    #[cfg(any(test, feature = "test-support"))]
    TestUnchecked,
}

impl AuthSessionRef {
    pub const fn kind_and_id(self) -> Option<(&'static str, Uuid)> {
        match self {
            Self::WebSession(id) => Some(("web", id)),
            Self::NativeFamily(id) => Some(("native", id)),
            #[cfg(any(test, feature = "test-support"))]
            Self::TestUnchecked => None,
        }
    }

    pub const fn is_real_non_nil(self) -> bool {
        match self {
            Self::WebSession(id) | Self::NativeFamily(id) => !id.is_nil(),
            #[cfg(any(test, feature = "test-support"))]
            Self::TestUnchecked => false,
        }
    }
}

/// Authenticated session context verified on socket upgrade and rechecked on every admission
/// and periodic idle tick.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthenticatedSession {
    pub session_id: Uuid,
    pub scope: RoomScope,
    pub request_region: HomeRegion,
    pub actor_id: ActorId,
    pub role: DocumentRole,
    pub bound_peer: PeerId,
    pub acl_generation: u64,
    pub restore_generation: Uuid,
    /// Authoritative earliest access deadline in Unix milliseconds (minimum of
    /// `workspace_members.expires_at` and login-session `idle_until`/`absolute_until`).
    /// Replaced from the authoritative DB value on each recheck so renewed `idle_until`
    /// or extended memberships take effect immediately (`A1`).
    pub expires_at_ms: Option<u64>,
    /// Required backing login session (`web_sessions` or `grant_families`) verified against
    /// PostgreSQL on periodic rechecks and inside atomic WAL commits (`A3`).
    pub auth_session: AuthSessionRef,
    /// True for watermarked view-only link sessions (disallowed from CRDT rooms).
    pub tile_only: bool,
    /// True if the session has been explicitly revoked.
    pub revoked: bool,
}

impl AuthenticatedSession {
    pub const fn can_write(&self) -> bool {
        matches!(self.role, DocumentRole::Owner | DocumentRole::Editor)
            && !self.tile_only
            && !self.revoked
    }

    /// Returns `true` when database Unix `db_now_ms` has reached or passed `expires_at_ms`
    /// (matching `drive/acl.rs` `MemberRow::is_current` where `now < expires_at`).
    pub const fn is_expired_at(&self, db_now_ms: u64) -> bool {
        match self.expires_at_ms {
            Some(exp) => db_now_ms >= exp,
            None => false,
        }
    }

    /// Replace the cached access deadline with the fresh authoritative database value so
    /// renewed `idle_until` or extended memberships take effect instead of latching (`A1`).
    pub fn sync_deadline(&mut self, deadline_ms: Option<u64>) {
        self.expires_at_ms = deadline_ms;
    }
}

/// Pluggable room policy guard checking cell/range locks (S05-06) and PDF/signing freeze
/// guards (S08-02) against before/after semantic footprints.
pub trait RoomPolicyGuard: Send + Sync {
    /// Current policy revision for `scope`.
    fn policy_rev(&self, scope: RoomScope) -> u64;

    /// Validate whether `actor_id` with `role` may apply the footprint touching `touched`
    /// between `before` and `after` at `expected_policy_rev`.
    #[allow(clippy::too_many_arguments)]
    fn check_footprint(
        &self,
        scope: RoomScope,
        actor_id: ActorId,
        role: DocumentRole,
        expected_policy_rev: u64,
        before: &SemanticDoc,
        after: &SemanticDoc,
        effects: &EffectSet,
        touched: &BTreeSet<EntityId>,
    ) -> Result<(), WireErrorCode>;
}

/// Default policy guard test double supporting locked entity IDs, signature-frozen rooms,
/// and policy revision tracking (interface for future S05-06 range locks & S08-02 sign freeze).
#[derive(Clone, Debug, Default)]
pub struct TestRoomPolicyGuard {
    pub policy_rev: u64,
    pub locked_entities: BTreeSet<EntityId>,
    pub signature_frozen: bool,
}

impl TestRoomPolicyGuard {
    pub fn permissive() -> Self {
        Self {
            policy_rev: 1,
            locked_entities: BTreeSet::new(),
            signature_frozen: false,
        }
    }
}

impl RoomPolicyGuard for TestRoomPolicyGuard {
    fn policy_rev(&self, _scope: RoomScope) -> u64 {
        self.policy_rev
    }

    fn check_footprint(
        &self,
        _scope: RoomScope,
        _actor_id: ActorId,
        role: DocumentRole,
        expected_policy_rev: u64,
        _before: &SemanticDoc,
        _after: &SemanticDoc,
        _effects: &EffectSet,
        touched: &BTreeSet<EntityId>,
    ) -> Result<(), WireErrorCode> {
        if self.policy_rev != expected_policy_rev {
            return Err(WireErrorCode::Protected);
        }
        if self.signature_frozen {
            return Err(WireErrorCode::Protected);
        }
        if role != DocumentRole::Owner && touched.iter().any(|id| self.locked_entities.contains(id))
        {
            return Err(WireErrorCode::Protected);
        }
        Ok(())
    }
}

/// Output of a successful or deduplicated admission attempt.
#[derive(Clone, Debug)]
pub struct AdmissionOutcome {
    pub admission: Admission,
    pub ack: Option<AckPayload>,
    /// Server broadcast OFFER metadata (assigned `lsn` and `actor`) for newly committed ops.
    pub broadcast_offer: Option<OfferMetadata>,
    pub broadcast_raw: Option<Vec<u8>>,
    pub outbox_event_id: Option<Uuid>,
}
impl AdmissionOutcome {
    /// Nothing was written, so there is nothing to tell anybody else.
    fn refused(admission: Admission) -> Self {
        Self {
            admission,
            ack: None,
            broadcast_offer: None,
            broadcast_raw: None,
            outbox_event_id: None,
        }
    }
}

/// Check that `session` is currently authorized for `room` (read or write), optionally
/// enforcing `session.expires_at_ms` against `now_ms`.
pub fn authorize_session_for_room_at(
    session: &AuthenticatedSession,
    room: &RoomRow,
    require_write: bool,
    now_ms: Option<u64>,
) -> Result<(), WireErrorCode> {
    if session.request_region != room.scope.region || session.scope.region != room.scope.region {
        return Err(WireErrorCode::RegionMismatch);
    }
    if session.scope.tenant_id != room.scope.tenant_id
        || session.scope.workspace_id != room.scope.workspace_id
        || session.scope.doc_id != room.scope.doc_id
    {
        return Err(WireErrorCode::Denied);
    }
    if room.restore_fenced {
        return Err(WireErrorCode::Unavailable);
    }
    if room.is_vault || room.trashed || session.tile_only {
        return Err(WireErrorCode::Denied);
    }
    if session.revoked
        || now_ms.is_some_and(|t| session.is_expired_at(t))
        || session.acl_generation != room.acl_generation
        || session.restore_generation != room.restore_generation
    {
        return Err(WireErrorCode::Revoked);
    }
    if require_write && !session.can_write() {
        return Err(WireErrorCode::Denied);
    }
    Ok(())
}

/// Check that `session` is currently authorized for `room` (read or write).
pub fn authorize_session_for_room(
    session: &AuthenticatedSession,
    room: &RoomRow,
    require_write: bool,
) -> Result<(), WireErrorCode> {
    authorize_session_for_room_at(session, room, require_write, None)
}

/// Reconstruct a disposable checkpoint at `base_stamp` from the room's base checkpoint +
/// committed WAL tail (or directly from `head_checkpoint` when `base_stamp == head`).
pub fn build_base_checkpoint(
    room: &RoomRow,
    caps: EngineCapabilities,
    floor_checkpoint: &Checkpoint,
    head_checkpoint: &Checkpoint,
    tail: &[WalChangeRow],
    base_stamp: &maktab_protocol::collab::Stamp,
) -> Result<Checkpoint, VerifyRejection> {
    let base_clocks = stamp_clocks(base_stamp)?;
    let head_clocks = stamp_clocks(&head_checkpoint.at)?;
    if base_stamp == &head_checkpoint.at {
        return Ok(head_checkpoint.clone());
    }
    if !clocks_subset_of(&base_clocks, &head_clocks) {
        return Err(VerifyRejection::NeedBase);
    }
    // B1 + B12: For YrsV1, reconstruct any same-epoch historical base (including pre-floor
    // offline edits AND concurrent deletion-only bases where state vectors match but delete sets
    // differ) directly from `head_checkpoint` via `encode_state_from_snapshot`.
    if room.codec == maktab_protocol::collab::Codec::YrsV1
        && head_checkpoint.at.epoch == base_stamp.epoch
    {
        return checkout_yrs_base_checkpoint(head_checkpoint, base_stamp);
    }
    if base_clocks == head_clocks {
        return Ok(head_checkpoint.clone());
    }
    let floor_clocks = stamp_clocks(&floor_checkpoint.at)?;
    if !clocks_subset_of(&floor_clocks, &base_clocks) {
        // Offline edit based before a full compaction's `floor_lsn` in the same epoch (including
        // subsequent offline edits A2 built on already-committed A1!): rebuild the historical
        // base directly from `head_checkpoint` (which retains full causal history back to genesis
        // PLUS all newly committed edits above `floor_lsn`).
        if room.codec == maktab_protocol::collab::Codec::LoroV1
            && head_checkpoint.at.epoch == base_stamp.epoch
        {
            return checkout_loro_base_checkpoint(head_checkpoint, base_stamp);
        }
        return Err(VerifyRejection::NeedBase);
    }

    let mut engine: Box<dyn CollabEngine> = open_engine(
        EngineConfig {
            doc_id: room.scope.doc_id,
            codec: room.codec,
            schema: room.schema,
            epoch: room.epoch,
            peer: PeerId(2),
            manifest: room.manifest_digest,
        },
        caps,
    )
    .map_err(|_| VerifyRejection::Corrupt)?;

    if !floor_checkpoint.snapshot.is_empty() {
        engine
            .restore(floor_checkpoint)
            .map_err(|_| VerifyRejection::Corrupt)?;
    }

    for row in tail {
        if row.epoch != room.epoch {
            continue;
        }
        // Only import tail changes whose peer clock is covered by `base_clocks`.
        let cur_clocks = stamp_clocks(&engine.stamp())?;
        let base_target = base_clocks.get(&row.peer.0).copied().unwrap_or(0);
        let cur_peer_clk = cur_clocks.get(&row.peer.0).copied().unwrap_or(0);
        if cur_peer_clk < base_target {
            let applied = engine
                .import(&row.raw)
                .map_err(|_| VerifyRejection::NeedBase)?;
            if applied.pending {
                return Err(VerifyRejection::NeedBase);
            }
        }
        if stamp_clocks(&engine.stamp())? == base_clocks {
            break;
        }
    }

    if stamp_clocks(&engine.stamp())? != base_clocks {
        return Err(VerifyRejection::NeedBase);
    }

    engine
        .checkpoint(Cut::Full)
        .map_err(|_| VerifyRejection::Corrupt)
}

/// Validate an uploaded client checkpoint (e.g., for recovery/import proposals) so no
/// foreign client ID or unwritten clock delete can enter via checkpoint upload.
pub fn validate_uploaded_checkpoint(
    session: &AuthenticatedSession,
    room: &RoomRow,
    head_checkpoint: &Checkpoint,
    uploaded_bytes: &[u8],
) -> Result<(), WireErrorCode> {
    authorize_session_for_room(session, room, true)?;
    inspect_checkpoint_authorship(
        room.codec,
        uploaded_bytes,
        session.bound_peer,
        &head_checkpoint.at,
    )
    .map_err(|r| r.wire_code())
}

/// The intent of a correction as the web editor wrote it before it named in there whose writes it
/// puts right. One that is still on a device can have been taken already, and its receipt is about
/// that older form.
fn without_mends(intent: &[u8]) -> Option<Vec<u8>> {
    const NAME: &[u8] = b",\"mends\":";
    let at = intent.windows(NAME.len()).rposition(|part| part == NAME)?;
    let mut before = intent[..at].to_vec();
    before.push(b'}');
    let mut whole: serde_json::Value = serde_json::from_slice(intent).ok()?;
    whole.as_object_mut()?.remove("mends")?;
    let same = serde_json::from_slice::<serde_json::Value>(&before).ok()? == whole;
    same.then_some(before)
}

/// A pair that passed every check of [`prepare_offer_pair`]. Nothing of it is written yet.
#[derive(Clone, Debug)]
pub struct PreparedOffer {
    pub commit: WalCommitInput,
    /// What everybody hears once it is written, with the `lsn` it then has.
    pub broadcast: OfferMetadata,
}

/// Everything of the S05-02 room admission pipeline for one client `OFFER + UPDATE` pair that
/// comes before the commit.
///
/// Guarantees:
/// - Zero WAL rows, receipts, outbox events, ACKs, or broadcasts.
/// - Identical authorized retries return the original ACK without duplicating WAL rows.
/// - Mismatched `op_id` reuse returns `Reject(DuplicateConflict)`.
/// - Foreign client IDs (items, collected/deleted ranges, checkpoints, mixed changes) and
///   future-clock deletes are rejected before touching live engine or WAL state.
#[allow(clippy::too_many_arguments)]
pub fn prepare_offer_pair(
    wal: &dyn RoomWalStore,
    policy: &dyn RoomPolicyGuard,
    caps: EngineCapabilities,
    session: &AuthenticatedSession,
    lease_owner: Uuid,
    writer_fence: u64,
    room: &RoomRow,
    floor_checkpoint: &Checkpoint,
    head_checkpoint: &Checkpoint,
    tail: &[WalChangeRow],
    offer: &OfferMetadata,
    raw: &[u8],
    peer_counter: u64,
) -> Result<PreparedOffer, Box<AdmissionOutcome>> {
    let reject =
        |code: WireErrorCode| Err(Box::new(AdmissionOutcome::refused(Admission::Reject(code))));

    // 1. Session, workspace, region, role, peer binding, deadline, live actor/login-session
    //    check, restore-fence, and codec/epoch checks — all BEFORE receipt deduplication so
    //    expired or logged-out sessions are denied even on duplicate-receipt retries!
    let actor_access =
        match wal.check_actor_access(room.scope, session.actor_id, session.auth_session) {
            Ok(st) => st,
            Err(code) => {
                emit_validate(room, "rejected", code.as_str());
                return reject(code);
            }
        };
    if !actor_access.allowed
        || actor_access
            .effective_expires_at_ms
            .is_some_and(|exp| actor_access.now_ms >= exp)
    {
        let code = actor_access.deny_code.unwrap_or(WireErrorCode::Revoked);
        emit_validate(room, "rejected", code.as_str());
        return reject(code);
    }
    let mut refreshed_session = session.clone();
    refreshed_session.sync_deadline(actor_access.effective_expires_at_ms);
    if let Err(code) =
        authorize_session_for_room_at(&refreshed_session, room, true, Some(actor_access.now_ms))
    {
        emit_validate(room, "rejected", code.as_str());
        return reject(code);
    }
    if offer.peer != session.bound_peer || !offer.is_valid_client_offer() {
        emit_validate(room, "rejected", WireErrorCode::ForeignClientId.as_str());
        return reject(WireErrorCode::ForeignClientId);
    }
    if offer.base.codec != room.codec {
        emit_validate(room, "rejected", WireErrorCode::CodecMismatch.as_str());
        return reject(WireErrorCode::CodecMismatch);
    }
    if offer.base.schema != room.schema {
        emit_validate(room, "rejected", WireErrorCode::UpgradeRequired.as_str());
        return reject(WireErrorCode::UpgradeRequired);
    }
    if offer.base.epoch != room.epoch {
        emit_validate(room, "rejected", WireErrorCode::StaleEpoch.as_str());
        return reject(WireErrorCode::StaleEpoch);
    }
    let actual_sha = sha256_digest(raw);
    if raw.len() != offer.bytes as usize || actual_sha != offer.sha256 {
        emit_validate(room, "rejected", WireErrorCode::InvalidFrame.as_str());
        return reject(WireErrorCode::InvalidFrame);
    }

    // 2. Deduplicate by `(D, op_id)` and canonical request hash (reauthorized above!).
    let hash_with = |intent: &[u8]| {
        canonical_request_hash(
            room.scope,
            session.actor_id,
            offer.peer,
            offer.base.epoch,
            &offer.base,
            intent,
            actual_sha,
        )
    };
    let req_hash = hash_with(&offer.intent_json);
    match wal.lookup_receipt(room.scope, offer.op_id) {
        Ok(Some(receipt)) => {
            if receipt.actor_id == session.actor_id
                && (receipt.request_hash == req_hash
                    || without_mends(&offer.intent_json)
                        .is_some_and(|before| receipt.request_hash == hash_with(&before)))
                && receipt.epoch == offer.base.epoch
            {
                emit_validate(room, "committed", "none");
                return Err(Box::new(AdmissionOutcome {
                    ack: Some(AckPayload {
                        op_id: receipt.op_id,
                        lsn: receipt.lsn,
                        sha256: actual_sha,
                        vector: receipt.ack_vector,
                    }),
                    ..AdmissionOutcome::refused(Admission::Duplicate { lsn: receipt.lsn })
                }));
            }
            emit_validate(room, "rejected", WireErrorCode::DuplicateConflict.as_str());
            return reject(WireErrorCode::DuplicateConflict);
        }
        Ok(None) => {}
        Err(code) => {
            emit_validate(room, "rejected", code.as_str());
            return reject(code);
        }
    }

    // 3. Parse typed Intent and reconstruct base fork for full authorship + equivalence check.
    let intent: Intent = match serde_json::from_slice(&offer.intent_json) {
        Ok(i) => i,
        Err(_) => {
            emit_validate(room, "rejected", WireErrorCode::InvalidFrame.as_str());
            return reject(WireErrorCode::InvalidFrame);
        }
    };

    // Check durable peer high-water mark so trimmed ops can never be re-appended under a new ID.
    // Retries of already-committed ops were already answered by `lookup_receipt` above, and
    // refused offers never reach commit, so HWM advances ONLY on durable commit.
    let hwm = match wal.load_peer_hwm(room.scope, offer.peer) {
        Ok(h) => h,
        Err(code) => {
            emit_validate(room, "rejected", code.as_str());
            return reject(code);
        }
    };
    let effective_counter = if peer_counter > 0 {
        if peer_counter <= hwm.last_counter {
            emit_validate(room, "rejected", WireErrorCode::DuplicateConflict.as_str());
            return reject(WireErrorCode::DuplicateConflict);
        }
        peer_counter
    } else if offer.peer_counter == Some(0)
        && room.codec == maktab_protocol::collab::Codec::LoroV1
        && hwm == PeerHighWater::default()
    {
        // A browser numbers its changes by the clock that they start at, so the first one of a
        // writer is 0. Kept as 1 it would refuse the next one after a change of one operation.
        // Once anything of the writer is committed, this is no longer its first change.
        0
    } else {
        hwm.last_counter.saturating_add(1)
    };

    let base_cp = match build_base_checkpoint(
        room,
        caps,
        floor_checkpoint,
        head_checkpoint,
        tail,
        &offer.base,
    ) {
        Ok(cp) => cp,
        Err(VerifyRejection::NeedBase) => {
            emit_validate(room, "pending", WireErrorCode::NeedBase.as_str());
            return Err(Box::new(AdmissionOutcome::refused(Admission::NeedBase)));
        }
        Err(other) => {
            let code = other.wire_code();
            emit_validate(room, "rejected", code.as_str());
            return reject(code);
        }
    };

    let verified = match verify_intent_and_apply(
        room.scope.doc_id,
        room.codec,
        room.schema,
        room.epoch,
        caps,
        &base_cp,
        head_checkpoint,
        session.bound_peer,
        session.actor_id,
        session.role,
        &offer.base,
        &intent,
        raw,
    ) {
        Ok(v) => v,
        Err(VerifyRejection::NeedBase) => {
            emit_validate(room, "pending", WireErrorCode::NeedBase.as_str());
            return Err(Box::new(AdmissionOutcome::refused(Admission::NeedBase)));
        }
        Err(other) => {
            let code = other.wire_code();
            emit_validate(room, "rejected", code.as_str());
            return reject(code);
        }
    };

    let allows_equal_clock_delete = room.codec == maktab_protocol::collab::Codec::YrsV1
        && verified.authorship.adds_delete_ranges
        && verified.authorship.peer_end_clock == verified.authorship.peer_start_clock;
    if allows_equal_clock_delete {
        if verified.authorship.peer_end_clock < hwm.last_clock {
            emit_validate(room, "rejected", WireErrorCode::DuplicateConflict.as_str());
            return reject(WireErrorCode::DuplicateConflict);
        }
    } else if verified.authorship.peer_end_clock <= hwm.last_clock {
        emit_validate(room, "rejected", WireErrorCode::DuplicateConflict.as_str());
        return reject(WireErrorCode::DuplicateConflict);
    }

    // 4. Check before/after policy footprints (range locks, signature guard, policy_rev).
    let touched = touched_entity_footprint(
        &verified.before_head_doc,
        &verified.after_head_doc,
        &verified.head_applied.effects,
    );
    let current_policy_rev = policy.policy_rev(room.scope);
    if offer.policy_rev != current_policy_rev || current_policy_rev != room.policy_rev {
        emit_validate(room, "rejected", WireErrorCode::Protected.as_str());
        return reject(WireErrorCode::Protected);
    }
    if let Err(code) = policy.check_footprint(
        room.scope,
        session.actor_id,
        session.role,
        offer.policy_rev,
        &verified.before_head_doc,
        &verified.after_head_doc,
        &verified.head_applied.effects,
        &touched,
    ) {
        emit_validate(room, "rejected", code.as_str());
        return reject(code);
    }

    // 5. All that the commit writes and that everybody hears afterwards.
    let mut ev_seed = [0u8; 32];
    ev_seed[..16].copy_from_slice(room.scope.doc_id.0.as_bytes());
    ev_seed[16..].copy_from_slice(offer.op_id.0.as_bytes());
    let ev_hash = maktab_crypto::sha256(&ev_seed);
    let mut ev_bytes = [0u8; 16];
    ev_bytes.copy_from_slice(&ev_hash[..16]);
    let event_id = Uuid::from_bytes(ev_bytes);
    let mut broadcast_offer = offer.clone();
    broadcast_offer.actor = Some(session.actor_id);
    broadcast_offer.peer_counter = Some(effective_counter);
    broadcast_offer.lsn = Some(room.head_lsn.saturating_add(1));

    // D5: Reject before WAL commit if the full server-broadcast OFFER CBOR (including actor,
    // LSN, and peer_counter) would exceed `MAX_CONTROL_FRAME_BYTES` or raw > 1 MiB.
    if maktab_protocol::collab::validate_offer_server_broadcast_budget(&broadcast_offer).is_err() {
        emit_validate(room, "rejected", WireErrorCode::BudgetExceeded.as_str());
        return reject(WireErrorCode::BudgetExceeded);
    }

    // Outbox payload carries the serialized committed event metadata for crash replay.
    let outbox_payload = serde_json::to_vec(&serde_json::json!({
        "op_id": offer.op_id.0.to_string(),
        "actor_id": session.actor_id.0.to_string(),
        "peer": offer.peer.0,
        "epoch": room.epoch,
    }))
    .unwrap_or_default();

    Ok(PreparedOffer {
        commit: WalCommitInput {
            scope: room.scope,
            lease_owner,
            expected_fence: writer_fence,
            expected_head_lsn: room.head_lsn,
            expected_epoch: room.epoch,
            expected_acl_generation: room.acl_generation,
            expected_restore_generation: room.restore_generation,
            expected_policy_rev: current_policy_rev,
            op_id: offer.op_id,
            actor_id: session.actor_id,
            auth_session: session.auth_session,
            peer: offer.peer,
            peer_counter: effective_counter,
            peer_clock: verified.authorship.peer_end_clock,
            allows_equal_clock_delete,
            base_vector: offer.base.vector.clone(),
            base_frontier: offer.base.frontier.clone(),
            intent_json: offer.intent_json.clone(),
            raw: raw.to_vec(),
            raw_sha256: actual_sha,
            request_hash: req_hash,
            ack_vector: verified.head_applied.at.vector.clone(),
            outbox_event_id: event_id,
            outbox_payload,
        },
        broadcast: broadcast_offer,
    })
}

/// Execute the full S05-02 room admission pipeline for one client `OFFER + UPDATE` pair: the
/// checks of [`prepare_offer_pair`], and the commit of the WAL row, receipt, peer HWM, outbox
/// and room `head_lsn` atomically under the fence.
#[allow(clippy::too_many_arguments)]
pub fn admit_offer_pair(
    wal: &dyn RoomWalStore,
    policy: &dyn RoomPolicyGuard,
    cipher_key: &RoomCipherKey,
    rng: &dyn SecureRandom,
    caps: EngineCapabilities,
    session: &AuthenticatedSession,
    lease_owner: Uuid,
    writer_fence: u64,
    room: &RoomRow,
    floor_checkpoint: &Checkpoint,
    head_checkpoint: &Checkpoint,
    tail: &[WalChangeRow],
    offer: &OfferMetadata,
    raw: &[u8],
    peer_counter: u64,
) -> AdmissionOutcome {
    let prepared = match prepare_offer_pair(
        wal,
        policy,
        caps,
        session,
        lease_owner,
        writer_fence,
        room,
        floor_checkpoint,
        head_checkpoint,
        tail,
        offer,
        raw,
        peer_counter,
    ) {
        Ok(prepared) => prepared,
        Err(outcome) => return *outcome,
    };
    let PreparedOffer {
        commit,
        mut broadcast,
    } = prepared;
    let event_id = commit.outbox_event_id;
    let mut ack = AckPayload {
        op_id: offer.op_id,
        lsn: room.head_lsn,
        sha256: commit.raw_sha256,
        vector: commit.ack_vector.clone(),
    };
    let lsn = match wal.commit_change_atomic(commit, cipher_key, rng) {
        Ok(written) => written.lsn,
        Err(code) => {
            emit_commit(room, writer_fence, room.head_lsn, raw.len(), Err(code));
            return AdmissionOutcome::refused(Admission::Reject(code));
        }
    };
    emit_commit(room, writer_fence, lsn, raw.len(), Ok(()));
    broadcast.lsn = Some(lsn);
    ack.lsn = lsn;

    AdmissionOutcome {
        admission: Admission::Commit { lsn },
        ack: Some(ack),
        broadcast_offer: Some(broadcast),
        broadcast_raw: Some(raw.to_vec()),
        outbox_event_id: Some(event_id),
    }
}

/// `lsn` is that of the change, or where the document stayed without it.
pub(super) fn emit_commit(
    room: &RoomRow,
    fence: u64,
    lsn: u64,
    byte_count: usize,
    outcome: Result<(), WireErrorCode>,
) {
    match outcome {
        Ok(()) => tracing::info!(
            name: "wal.commit",
            codec = room.codec.as_str(),
            epoch = u64::from(room.epoch),
            fence,
            lsn,
            byte_count = byte_count as u64,
            outcome = "committed",
            reason = "none",
        ),
        Err(code) => tracing::warn!(
            name: "wal.commit",
            codec = room.codec.as_str(),
            epoch = u64::from(room.epoch),
            fence,
            lsn,
            outcome = "rejected",
            reason = code.as_str(),
        ),
    }
}

fn emit_validate(room: &RoomRow, outcome: &'static str, reason: &'static str) {
    tracing::info!(
        name: "room.validate",
        codec = room.codec.as_str(),
        epoch = u64::from(room.epoch),
        fence = room.writer_fence,
        lsn = room.head_lsn,
        outcome = outcome,
        reason = reason,
    );
}

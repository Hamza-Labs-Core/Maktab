//! S04-05 audit: a gap-free per-tenant hash chain, signed and externally archived
//! checkpoints, and an independent verifier that detects every rewrite of anchored
//! records and reports what is not anchored yet.

#![cfg(not(target_arch = "wasm32"))]

mod storage_support;
mod upload_support;

use maktab_crypto::audit::{checkpoint_bytes, entry_hash, verify_checkpoint};
use maktab_crypto::{random_array, OsRandom};
use maktab_protocol::audit::{
    AuditEntryInput, AuditEventCode, AuditFinding, AuditHead, AuditOutcome, AUDIT_POLICY_VER,
    GENESIS_HASH, PRE_AUTH_TENANT, RETENTION_SECS,
};
use maktab_protocol::auth::{AuthEnvironment, UnixTime};
use maktab_protocol::{ActorId, HomeRegion, OperationId, TenantId};
use maktab_server::audit::{
    api, verify, Appended, AuditChain, AuditError, AuditReader, AuditStore, CheckpointError,
    CheckpointSigner, Checkpointer, InMemoryAuditStore, InMemoryWormArchive, KeyHistory,
    LocalCheckpointSigner, Segment, VerifyInput, VerifyReport, WormArchive,
};
use maktab_server::clock::Clock;
use maktab_server::http::{Method, RequestHead};
use std::sync::Arc;
use storage_support::id;
use upload_support::Pipeline;
use uuid::Uuid;

const REGION: HomeRegion = HomeRegion::MeKsa;

fn pipeline() -> Pipeline {
    Pipeline::new(REGION)
}

fn input(tenant: TenantId, event: AuditEventCode) -> AuditEntryInput {
    AuditEntryInput {
        tenant,
        actor_id: id(),
        event,
        target_id: id(),
        outcome: AuditOutcome::Success,
        op_id: OperationId(id()),
    }
}

fn fill(p: &Pipeline, tenant: TenantId, count: usize) {
    for _ in 0..count {
        p.audit
            .append(&input(tenant, AuditEventCode::Access))
            .unwrap();
    }
}

/// A chain of `count` records with a signed, archived checkpoint at its head.
fn anchored(count: usize) -> (Pipeline, TenantId) {
    let p = pipeline();
    let tenant = TenantId(id());
    fill(&p, tenant, count);
    p.tick();
    (p, tenant)
}

/// Verify the stored chain against a given archive and key history.
fn check(p: &Pipeline, tenant: TenantId, archive: &[Segment], keys: &KeyHistory) -> VerifyReport {
    let entries = p
        .audit_store
        .entries(REGION, tenant, 0, usize::MAX)
        .unwrap();
    let checkpoints = p.audit_store.checkpoints(REGION, tenant).unwrap();
    verify(&VerifyInput {
        region: REGION,
        tenant,
        entries: &entries,
        head: p.audit_store.head(REGION, tenant).unwrap(),
        checkpoints: &checkpoints,
        archive,
        keys,
        now_ms: p.world.clock.now_ms(),
    })
}

#[test]
fn concurrent_writers_get_contiguous_linked_records() {
    let p = pipeline();
    let tenant = TenantId(id());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let chain = p.audit.clone();
            scope.spawn(move || {
                for _ in 0..50 {
                    chain
                        .append(&input(tenant, AuditEventCode::Access))
                        .unwrap();
                }
            });
        }
    });
    let entries = p
        .audit_store
        .entries(REGION, tenant, 0, usize::MAX)
        .unwrap();
    assert_eq!(entries.len(), 400);
    let mut prev = GENESIS_HASH;
    for (index, entry) in entries.iter().enumerate() {
        let record = &entry.record;
        assert_eq!(record.seq, index as u64 + 1);
        assert_eq!(record.prev_hash, prev);
        assert_eq!(entry.entry_hash, entry_hash(record));
        assert_eq!((record.region, record.tenant), (REGION, tenant));
        assert_eq!(record.policy_ver, AUDIT_POLICY_VER);
        prev = entry.entry_hash;
    }
    assert_eq!(
        p.audit.head(tenant),
        Ok(AuditHead {
            seq: 400,
            hash: prev
        })
    );
    p.tick();
    let report = p.verify(tenant);
    assert!(report.is_clean(), "{report:?}");
    assert_eq!((report.anchored_seq, report.unanchored()), (400, 0));
}

#[test]
fn a_logical_event_is_recorded_once_and_pre_auth_events_have_their_own_chain() {
    let p = pipeline();
    let tenant = TenantId(id());
    let event = input(tenant, AuditEventCode::AclChange);
    let first = p.audit.append(&event).unwrap();
    assert_eq!((first.seq, first.prev_hash), (1, GENESIS_HASH));
    assert_eq!(first.time_ms, p.world.clock.now_ms());
    // A retry, even one that reports another outcome, appends nothing.
    p.world.clock.advance(5);
    let retry = AuditEntryInput {
        outcome: AuditOutcome::Failed,
        ..event
    };
    assert_eq!(p.audit.append(&retry), Ok(first));
    assert!(matches!(
        p.audit_store.append(REGION, &event, 0),
        Ok(Appended::Duplicate(entry)) if entry.record == first
    ));
    assert_eq!(p.audit.head(tenant).unwrap().seq, 1);
    // Another event of the same operation is a new record.
    let other = AuditEntryInput {
        event: AuditEventCode::Access,
        ..event
    };
    let second = p.audit.append(&other).unwrap();
    assert_eq!(second.seq, 2);
    assert_eq!(second.prev_hash, entry_hash(&first));

    // Before a tenant is known, events go to the reserved partition.
    let op_id = OperationId(id());
    let denied = p
        .audit
        .append_pre_auth(AuditEventCode::LoginDenied, AuditOutcome::Denied, op_id)
        .unwrap();
    assert_eq!(denied.tenant, PRE_AUTH_TENANT);
    assert_eq!((denied.seq, denied.actor_id), (1, Uuid::nil()));
    assert_eq!(p.audit.head(tenant).unwrap().seq, 2);
    assert_eq!(p.audit.head(PRE_AUTH_TENANT).unwrap().seq, 1);
    // Chains of different tenants never share a sequence.
    let neighbour = TenantId(id());
    fill(&p, neighbour, 3);
    assert_eq!(p.audit.head(neighbour).unwrap().seq, 3);
    assert_eq!(p.audit.head(tenant).unwrap().seq, 2);

    // An unreachable audit store fails closed.
    p.audit_store.set_unavailable(true);
    assert_eq!(p.audit.append(&event), Err(AuditError::Unavailable));
    assert_eq!(p.audit.head(tenant), Err(AuditError::Unavailable));
    assert_eq!(
        p.audit.ensure_writable(tenant),
        Err(AuditError::Unavailable)
    );
}

#[test]
fn an_edited_record_is_detected() {
    let (p, tenant) = anchored(5);
    assert!(p.verify(tenant).is_clean());
    p.audit_store.tamper(REGION, tenant, |entries, _, _| {
        entries[2].record.outcome = AuditOutcome::Denied;
    });
    let report = p.verify(tenant);
    assert!(report.has(AuditFinding::Edited), "{report:?}");
    assert!(report.findings.contains(&(AuditFinding::Edited, 3)));
    // The next record no longer links to it either.
    assert!(report.has(AuditFinding::Reordered));
}

#[test]
fn a_privileged_rewrite_of_anchored_records_is_detected() {
    let (p, tenant) = anchored(5);
    // Rewrite record 3 and recompute every later hash, link and the head.
    p.audit_store.tamper(REGION, tenant, |entries, head, _| {
        entries[2].record.outcome = AuditOutcome::Denied;
        let mut prev = entries[1].entry_hash;
        for entry in entries.iter_mut().skip(2) {
            entry.record.prev_hash = prev;
            entry.entry_hash = entry_hash(&entry.record);
            prev = entry.entry_hash;
        }
        *head = Some(AuditHead { seq: 5, hash: prev });
    });
    let report = p.verify(tenant);
    // The chain is internally consistent: only the external anchor gives it away.
    assert!(!report.has(AuditFinding::Edited), "{report:?}");
    assert!(!report.has(AuditFinding::Reordered));
    assert!(!report.has(AuditFinding::HeadMismatch));
    assert!(report.has(AuditFinding::AnchorMismatch));
    assert_eq!(report.anchored_seq, 0);
}

#[test]
fn records_after_the_newest_checkpoint_are_reported_as_unanchored() {
    let (p, tenant) = anchored(5);
    fill(&p, tenant, 3);
    let report = p.verify(tenant);
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(
        (report.anchored_seq, report.head_seq, report.unanchored()),
        (5, 8, 3)
    );
    // A privileged rewrite of that tail cannot be detected yet: this is the reported
    // limit, and it closes with the next checkpoint, within a minute.
    p.audit_store.tamper(REGION, tenant, |entries, head, _| {
        entries[6].record.outcome = AuditOutcome::Denied;
        let mut prev = entries[5].entry_hash;
        for entry in entries.iter_mut().skip(6) {
            entry.record.prev_hash = prev;
            entry.entry_hash = entry_hash(&entry.record);
            prev = entry.entry_hash;
        }
        *head = Some(AuditHead { seq: 8, hash: prev });
    });
    let report = p.verify(tenant);
    assert!(report.is_clean());
    assert_eq!(report.unanchored(), 3);
    p.advance(60);
    assert_eq!(p.verify(tenant).unanchored(), 0);
    // Once anchored, the same rewrite is caught.
    p.audit_store.tamper(REGION, tenant, |entries, head, _| {
        entries[7].record.outcome = AuditOutcome::Failed;
        entries[7].entry_hash = entry_hash(&entries[7].record);
        *head = Some(AuditHead {
            seq: 8,
            hash: entries[7].entry_hash,
        });
    });
    assert!(p.verify(tenant).has(AuditFinding::AnchorMismatch));
}

#[test]
fn deletion_reordering_and_forks_are_detected() {
    // A record removed from the middle leaves a gap.
    let (p, tenant) = anchored(5);
    p.audit_store.tamper(REGION, tenant, |entries, _, _| {
        entries.remove(2);
    });
    let report = p.verify(tenant);
    assert!(
        report.findings.contains(&(AuditFinding::Gap, 3)),
        "{report:?}"
    );

    // Two records swapped.
    let (p, tenant) = anchored(5);
    p.audit_store.tamper(REGION, tenant, |entries, _, _| {
        entries.swap(1, 2);
    });
    let report = p.verify(tenant);
    assert!(report.has(AuditFinding::Gap), "{report:?}");
    assert!(report.has(AuditFinding::Fork));

    // A second record with an already used sequence number.
    let (p, tenant) = anchored(5);
    p.audit_store.tamper(REGION, tenant, |entries, _, _| {
        let mut twin = entries[2];
        twin.record.target_id = id();
        twin.entry_hash = entry_hash(&twin.record);
        entries.insert(3, twin);
    });
    let report = p.verify(tenant);
    assert!(
        report.findings.contains(&(AuditFinding::Fork, 3)),
        "{report:?}"
    );

    // A record of another tenant spliced in.
    let (p, tenant) = anchored(5);
    let neighbour = TenantId(id());
    p.audit_store.tamper(REGION, tenant, |entries, _, _| {
        entries[4].record.tenant = neighbour;
        entries[4].entry_hash = entry_hash(&entries[4].record);
    });
    assert!(p.verify(tenant).has(AuditFinding::Edited));

    // The head pointing somewhere else.
    let (p, tenant) = anchored(5);
    p.audit_store.tamper(REGION, tenant, |entries, head, _| {
        *head = Some(AuditHead {
            seq: 4,
            hash: entries[3].entry_hash,
        });
    });
    let report = p.verify(tenant);
    assert!(report.has(AuditFinding::HeadMismatch), "{report:?}");
}

#[test]
fn a_lost_suffix_and_changed_checkpoints_are_detected() {
    let (p, tenant) = anchored(5);
    fill(&p, tenant, 3);
    p.advance(60);
    assert!(p.verify(tenant).is_clean());
    // The newest records and their checkpoint row disappear together.
    p.audit_store
        .tamper(REGION, tenant, |entries, head, checkpoints| {
            entries.truncate(5);
            *head = Some(AuditHead {
                seq: 5,
                hash: entries[4].entry_hash,
            });
            checkpoints.retain(|checkpoint| checkpoint.seq <= 5);
        });
    let report = p.verify(tenant);
    assert!(
        report.findings.contains(&(AuditFinding::SuffixLost, 8)),
        "{report:?}"
    );
    assert!(report.has(AuditFinding::ArchiveMismatch));
    assert_eq!(report.anchored_seq, 5);

    // A checkpoint row removed from the database, or one that was never archived.
    let (p, tenant) = anchored(5);
    p.audit_store.tamper(REGION, tenant, |_, _, checkpoints| {
        checkpoints.clear();
    });
    assert!(p.verify(tenant).has(AuditFinding::ArchiveMismatch));
    let (p, tenant) = anchored(5);
    p.audit_store.tamper(REGION, tenant, |_, _, checkpoints| {
        let mut forged = checkpoints[0].clone();
        forged.at_ms += 1;
        checkpoints.push(forged);
    });
    assert!(p.verify(tenant).has(AuditFinding::ArchiveMismatch));
}

#[test]
fn checkpoints_verify_only_under_the_key_that_was_valid_when_they_were_signed() {
    let (p, tenant) = anchored(5);
    let archive = p.archive.segments(REGION, tenant).unwrap();
    assert!(check(&p, tenant, &archive, &p.keys).is_clean());

    // A changed signature, or a signature over other content.
    let mut forged = archive.clone();
    forged[0].checkpoint.signature[10] ^= 0x01;
    assert!(check(&p, tenant, &forged, &p.keys).has(AuditFinding::BadSignature));
    let mut moved = archive.clone();
    moved[0].checkpoint.seq = 4;
    assert!(check(&p, tenant, &moved, &p.keys).has(AuditFinding::BadSignature));

    // A key that was already rotated out when the checkpoint claims to be signed.
    let other: [u8; 32] = random_array(&OsRandom).unwrap();
    let next = LocalCheckpointSigner::new(REGION, "audit-next", &other);
    let mut retired = KeyHistory::new();
    retired.rotate(&p.signer.kid(), p.signer.public_key(), 0);
    retired.rotate(&next.kid(), next.public_key(), 1);
    let report = check(&p, tenant, &archive, &retired);
    assert!(report.has(AuditFinding::StaleSigner), "{report:?}");
    assert_eq!(report.anchored_seq, 0);
    // An unknown key, and the right key name with the wrong public key.
    assert!(check(&p, tenant, &archive, &KeyHistory::new()).has(AuditFinding::StaleSigner));
    let mut wrong = KeyHistory::new();
    wrong.rotate(&p.signer.kid(), next.public_key(), 0);
    assert!(check(&p, tenant, &archive, &wrong).has(AuditFinding::BadSignature));

    // A proper rotation: old checkpoints stay valid under the retained old key.
    fill(&p, tenant, 2);
    p.world.clock.advance(60);
    let rotated_at = p.world.clock.now_ms();
    let clock: Arc<dyn Clock> = p.world.clock.clone();
    let rotated = Checkpointer::new(
        REGION,
        AuthEnvironment::Qa,
        p.audit_store.clone(),
        p.archive.clone(),
        Arc::new(next),
        clock,
    )
    .ok()
    .unwrap();
    let signed = rotated.checkpoint(tenant).unwrap();
    assert_eq!(signed.kid, "local/audit-next");
    let mut history = p.keys.clone();
    history.rotate(&signed.kid, other_public_key(&other), rotated_at);
    let archive = p.archive.segments(REGION, tenant).unwrap();
    let report = check(&p, tenant, &archive, &history);
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(report.anchored_seq, 7);
    // Without the rotation in the history the new checkpoint is not trusted.
    assert!(check(&p, tenant, &archive, &p.keys).has(AuditFinding::StaleSigner));
}

fn other_public_key(seed: &[u8; 32]) -> [u8; 32] {
    LocalCheckpointSigner::new(REGION, "audit-next", seed).public_key()
}

#[test]
fn a_missing_heartbeat_freezes_sensitive_writes_and_stays_visible() {
    let p = pipeline();
    let tenant = TenantId(id());
    // An empty chain is neither stale nor suspicious.
    assert_eq!(p.audit.is_stale(tenant), Ok(false));
    assert!(p.verify(tenant).is_clean());
    // Records without any checkpoint are measured from the first record.
    fill(&p, tenant, 2);
    assert_eq!(p.audit.ensure_writable(tenant), Ok(()));
    assert!(p.verify(tenant).has(AuditFinding::MissingHeartbeat));
    p.world.clock.advance(121);
    assert_eq!(p.audit.ensure_writable(tenant), Err(AuditError::Frozen));
    p.tick();
    assert_eq!(p.audit.ensure_writable(tenant), Ok(()));
    assert!(p.verify(tenant).is_clean());

    // Exactly two minutes of silence is still inside the limit.
    p.world.clock.advance(120);
    assert_eq!(p.audit.is_stale(tenant), Ok(false));
    assert!(p.verify(tenant).is_clean());
    p.world.clock.advance(1);
    assert_eq!(p.audit.is_stale(tenant), Ok(true));
    assert_eq!(p.audit.ensure_writable(tenant), Err(AuditError::Frozen));
    let report = p.verify(tenant);
    assert!(report.has(AuditFinding::MissingHeartbeat), "{report:?}");
    // Appending evidence is never frozen; only sensitive writes are.
    fill(&p, tenant, 1);
    // The checkpointer returns and writes resume, but the silent period stays on record.
    p.tick();
    assert_eq!(p.audit.ensure_writable(tenant), Ok(()));
    let report = p.verify(tenant);
    assert!(report.has(AuditFinding::MissingHeartbeat));
    assert_eq!(report.unanchored(), 0);
    // Other tenants were never affected by this chain.
    assert_eq!(p.audit.is_stale(TenantId(id())), Ok(false));
}

#[test]
fn checkpoints_are_signed_every_minute_or_thousand_records_even_when_idle() {
    let p = pipeline();
    let tenant = TenantId(id());
    fill(&p, tenant, 1);
    assert_eq!(p.checkpointer.is_due(tenant), Ok(true));
    let first = p.checkpointer.checkpoint(tenant).unwrap();
    let head = p.audit.head(tenant).unwrap();
    assert_eq!((first.seq, first.hash), (1, head.hash));
    assert_eq!((first.region, first.tenant), (REGION, tenant));
    assert_eq!(first.at_ms, p.world.clock.now_ms());
    assert_eq!(first.kid, p.signer.kid());
    assert_eq!(first.signature.len(), 64);
    let message = checkpoint_bytes(REGION, tenant, 1, &head.hash, first.at_ms);
    assert!(verify_checkpoint(
        &p.signer.public_key(),
        &message,
        &first.signature
    ));
    assert_eq!(
        p.audit_store.checkpoints(REGION, tenant),
        Ok(vec![first.clone()])
    );

    // Not due again until a thousand records are unanchored.
    assert_eq!(p.checkpointer.is_due(tenant), Ok(false));
    fill(&p, tenant, 999);
    assert_eq!(p.checkpointer.is_due(tenant), Ok(false));
    fill(&p, tenant, 1);
    assert_eq!(p.checkpointer.is_due(tenant), Ok(true));
    // One pass signs the tenant chain and the pre-auth partition.
    assert_eq!(p.checkpointer.tick(), Ok(2));
    assert_eq!(p.checkpointer.tick(), Ok(0));

    // Idle chains get a heartbeat every minute.
    p.world.clock.advance(59);
    assert_eq!(p.checkpointer.tick(), Ok(0));
    p.world.clock.advance(1);
    assert_eq!(p.checkpointer.tick(), Ok(2));
    let segments = p.archive.segments(REGION, tenant).unwrap();
    let sealed: Vec<(u64, usize)> = segments
        .iter()
        .map(|segment| (segment.checkpoint.seq, segment.entries.len()))
        .collect();
    assert_eq!(sealed, [(1, 1), (1001, 1000), (1001, 0)]);
    assert_eq!(
        segments[0].retain_until,
        UnixTime(first.at_ms / 1000).plus(RETENTION_SECS)
    );
    let pre_auth = p.archive.segments(REGION, PRE_AUTH_TENANT).unwrap();
    assert_eq!(pre_auth.len(), 2);
    assert!(pre_auth
        .iter()
        .all(|segment| segment.checkpoint.seq == 0 && segment.checkpoint.hash == GENESIS_HASH));
    assert!(p.verify(tenant).is_clean());
    assert!(p.verify(PRE_AUTH_TENANT).is_clean());

    // A checkpoint is never recorded without its external copy.
    p.world.clock.advance(60);
    p.archive.set_unavailable(true);
    assert_eq!(
        p.checkpointer.checkpoint(tenant),
        Err(CheckpointError::Unavailable)
    );
    assert_eq!(p.checkpointer.tick(), Err(CheckpointError::Unavailable));
    assert_eq!(p.audit_store.checkpoints(REGION, tenant).unwrap().len(), 3);
    p.archive.set_unavailable(false);
    p.audit_store.set_unavailable(true);
    assert_eq!(p.checkpointer.tick(), Err(CheckpointError::Unavailable));
    p.audit_store.set_unavailable(false);
    assert_eq!(p.checkpointer.tick(), Ok(2));
    assert_eq!(p.archive.segments(REGION, tenant).unwrap().len(), 4);
    assert!(p.verify(tenant).is_clean());
}

#[test]
fn signer_and_archive_must_be_regional_and_the_local_signer_never_runs_in_production() {
    let p = pipeline();
    let seed: [u8; 32] = random_array(&OsRandom).unwrap();
    let clock: Arc<dyn Clock> = p.world.clock.clone();
    let build = |environment, archive_region, signer_region| {
        Checkpointer::new(
            REGION,
            environment,
            p.audit_store.clone(),
            Arc::new(InMemoryWormArchive::new(archive_region)),
            Arc::new(LocalCheckpointSigner::new(
                signer_region,
                "audit-test",
                &seed,
            )),
            clock.clone(),
        )
        .err()
    };
    let qa = AuthEnvironment::Qa;
    assert!(build(qa, REGION, REGION).is_none());
    assert!(build(qa, REGION, HomeRegion::Eu) == Some(CheckpointError::Residency));
    assert!(build(qa, HomeRegion::Us, REGION) == Some(CheckpointError::Residency));
    assert!(build(AuthEnvironment::Production, REGION, REGION) == Some(CheckpointError::Residency));

    // The archive itself refuses foreign segments and foreign readers.
    let (p, tenant) = anchored(2);
    let mut foreign = p.archive.segments(REGION, tenant).unwrap().remove(0);
    foreign.checkpoint.region = HomeRegion::Eu;
    assert_eq!(p.archive.put(&foreign), Err(CheckpointError::Residency));
    assert_eq!(
        p.archive.segments(HomeRegion::Eu, tenant),
        Err(CheckpointError::Residency)
    );
    // The debug form of the signer shows no key.
    let signer = LocalCheckpointSigner::new(REGION, "audit-test", &seed);
    assert!(!format!("{signer:?}").contains("key"));
}

#[test]
fn archived_segments_are_write_once_and_kept_for_their_retention() {
    let p = pipeline();
    let tenant = TenantId(id());
    fill(&p, tenant, 2);
    let started = p.world.now();
    p.tick();
    p.advance(60);
    // Two segments each for the tenant chain and the pre-auth partition.
    assert_eq!(p.archive.len(), 4);
    let segments = p.archive.segments(REGION, tenant).unwrap();
    // The same bytes may be stored again; anything else under the same name is refused.
    assert_eq!(p.archive.put(&segments[0]), Ok(()));
    let mut changed = segments[0].clone();
    changed.entries.pop();
    assert_eq!(p.archive.put(&changed), Err(CheckpointError::Immutable));
    let mut resigned = segments[0].clone();
    resigned.checkpoint.signature[0] ^= 0x01;
    assert_eq!(p.archive.put(&resigned), Err(CheckpointError::Immutable));
    assert_eq!(p.archive.len(), 4);
    assert_eq!(p.archive.segments(REGION, tenant).unwrap(), segments);

    // Nothing is deleted before its retention ends.
    assert_eq!(p.archive.purge(p.world.now()), 0);
    assert_eq!(p.archive.purge(started.plus(RETENTION_SECS - 1)), 0);
    // The first segments are past retention; the tenant on hold keeps its own.
    let later = started.plus(RETENTION_SECS + 30);
    p.archive.set_hold(tenant, true);
    assert_eq!(p.archive.purge(later), 1);
    assert_eq!(p.archive.segments(REGION, tenant).unwrap().len(), 2);
    assert_eq!(
        p.archive.segments(REGION, PRE_AUTH_TENANT).unwrap().len(),
        1
    );
    p.archive.set_hold(tenant, false);
    assert_eq!(p.archive.purge(later), 1);
    // The newest anchor of a chain is never deleted, however old.
    assert_eq!(p.archive.purge(started.plus(10 * RETENTION_SECS)), 0);
    assert_eq!(p.archive.len(), 2);
    assert!(!p.archive.is_empty());
}

#[test]
fn a_restored_backup_is_reconciled_against_the_archive() {
    let p = pipeline();
    let tenant = TenantId(id());
    let known = input(tenant, AuditEventCode::KeyRotation);
    let original = p.audit.append(&known).unwrap();
    fill(&p, tenant, 4);
    p.tick();
    let backup = p.audit_store.backup();
    fill(&p, tenant, 3);
    p.advance(60);
    assert!(p.verify(tenant).is_clean());

    // The database comes back from the older backup: the archive shows what is missing.
    let restored = InMemoryAuditStore::restore(&backup);
    assert_eq!(restored.head(REGION, tenant).unwrap().seq, 5);
    let report = p.verify_with(tenant, &restored);
    assert!(
        report.findings.contains(&(AuditFinding::SuffixLost, 8)),
        "{report:?}"
    );
    assert_eq!((report.anchored_seq, report.head_seq), (5, 5));

    // The chain is rebuilt from the verified write-once segments.
    let segments = p.archive.segments(REGION, tenant).unwrap();
    let rebuilt = InMemoryAuditStore::from_segments(&segments);
    assert_eq!(
        rebuilt.entries(REGION, tenant, 0, usize::MAX),
        p.audit_store.entries(REGION, tenant, 0, usize::MAX)
    );
    assert_eq!(
        rebuilt.head(REGION, tenant),
        p.audit_store.head(REGION, tenant)
    );
    let report = p.verify_with(tenant, &rebuilt);
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(report.anchored_seq, 8);

    // It continues gap-free, and retried events are still recognized.
    let head = rebuilt.head(REGION, tenant).unwrap();
    let clock: Arc<dyn Clock> = p.world.clock.clone();
    let chain = AuditChain::new(REGION, Arc::new(rebuilt), clock);
    assert_eq!(chain.append(&known), Ok(original));
    let next = chain
        .append(&input(tenant, AuditEventCode::Recovery))
        .unwrap();
    assert_eq!((next.seq, next.prev_hash), (9, head.hash));
}

#[test]
fn audit_reads_need_an_approved_auditor_with_mfa_and_are_recorded_themselves() {
    let p = pipeline();
    let tenant = TenantId(id());
    let neighbour = TenantId(id());
    fill(&p, tenant, 3);
    fill(&p, neighbour, 2);
    let reader = AuditReader {
        tenant,
        actor: ActorId(id()),
        approved: true,
        mfa: true,
        op_id: OperationId(id()),
    };
    let records = p.audit.read(&reader, 0, 100).unwrap();
    // Only this tenant's records, ending with the record of the read itself.
    assert_eq!(records.len(), 4);
    assert!(records.iter().all(|entry| entry.record.tenant == tenant));
    let last = records[3].record;
    assert_eq!(
        (last.event, last.outcome, last.actor_id),
        (
            AuditEventCode::AuditRead,
            AuditOutcome::Success,
            reader.actor.0
        )
    );
    // Paging by sequence number.
    let page = AuditReader {
        op_id: OperationId(id()),
        ..reader
    };
    let records = p.audit.read(&page, 2, 1).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].record.seq, 3);

    // Missing approval or missing MFA is refused, and the refusal is recorded.
    let before = p.audit.head(tenant).unwrap().seq;
    for (approved, mfa) in [(false, true), (true, false), (false, false)] {
        let refused = AuditReader {
            approved,
            mfa,
            op_id: OperationId(id()),
            ..reader
        };
        assert_eq!(p.audit.read(&refused, 0, 100), Err(AuditError::Denied));
    }
    let events = p.events(tenant);
    assert_eq!(events.len() as u64, before + 3);
    let denied = (AuditEventCode::AuditRead, AuditOutcome::Denied);
    assert_eq!(events[events.len() - 3..], [denied, denied, denied]);
    assert_eq!(
        p.events(neighbour).len(),
        2,
        "the neighbour chain is untouched"
    );

    // An unreachable store refuses the read: nothing is served unrecorded.
    p.audit_store.set_unavailable(true);
    let down = AuditReader {
        op_id: OperationId(id()),
        ..reader
    };
    assert_eq!(p.audit.read(&down, 0, 100), Err(AuditError::Unavailable));
}

/// What the viewer of an administrator gets is enough to recompute every hash.
#[test]
fn the_audit_api_serves_whole_records_to_auditors_only() {
    let p = pipeline();
    let tenant = TenantId(id());
    fill(&p, tenant, 501);
    let ask = |approved, mfa, method, target: &str| {
        let reader = AuditReader {
            tenant,
            actor: ActorId(id()),
            approved,
            mfa,
            op_id: OperationId(id()),
        };
        let answer = api::handle(&p.audit, &reader, &RequestHead::new(method, target));
        let body: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
        assert_eq!(answer.head.get("cache-control"), Some("private, no-store"));
        (answer.head.status, body)
    };
    let (status, first) = ask(true, true, Method::Get, "/v1/audit");
    assert_eq!(status, 200);
    assert_eq!(first["region"], REGION.as_str());
    assert_eq!(first["tenant"], tenant.0.to_string());
    assert_eq!(
        first["records"].as_array().unwrap().len(),
        api::PAGE_RECORDS
    );
    let (_, rest) = ask(true, true, Method::Get, "/v1/audit?after=500");
    // One more record and the two reads, up to the head.
    assert_eq!(rest["records"].as_array().unwrap().len(), 3);
    let stored = p.audit_store.entries(REGION, tenant, 0, 1000).unwrap();
    let hex = |hash: &[u8]| -> String { hash.iter().map(|b| format!("{b:02x}")).collect() };
    let pages = [&first, &rest].map(|page| page["records"].as_array().unwrap().iter());
    for (shown, entry) in pages.into_iter().flatten().zip(&stored) {
        assert_eq!(shown["seq"], entry.record.seq);
        assert_eq!(shown["prev"], hex(&entry.record.prev_hash));
        assert_eq!(shown["time_ms"], entry.record.time_ms);
        assert_eq!(shown["actor"], entry.record.actor_id.to_string());
        assert_eq!(shown["event"], entry.record.event.as_str());
        assert_eq!(shown["target"], entry.record.target_id.to_string());
        assert_eq!(shown["outcome"], entry.record.outcome.as_str());
        assert_eq!(shown["policy"], entry.record.policy_ver);
        assert_eq!(shown["op"], entry.record.op_id.0.to_string());
        assert_eq!(shown["hash"], hex(&entry_hash(&entry.record)));
    }
    assert_eq!(rest["head"]["seq"], 503);
    assert_eq!(rest["head"]["hash"], rest["records"][2]["hash"]);

    // The same under the paths of live sharing, for a host that passes on nothing else.
    let (status, tail) = ask(true, true, Method::Get, "/v1/live/audit?after=503");
    assert_eq!((status, &tail["records"][0]["seq"]), (200, &504.into()));

    let refused = |approved, mfa| ask(approved, mfa, Method::Get, "/v1/audit");
    assert_eq!(refused(false, true).0, 403);
    assert_eq!(refused(false, true).1["error"], "denied");
    let (status, body) = refused(true, false);
    assert_eq!((status, &body["error"]), (403, &"mfa".into()));
    assert!(body.get("records").is_none());
    assert_eq!(p.audit.head(tenant).unwrap().seq, 507);

    // What is not a question about a place in the chain is not read, and not recorded.
    for (method, target, status) in [
        (Method::Post, "/v1/audit", 405),
        (Method::Post, api::LIVE_PATH, 405),
        (Method::Get, "/v1/audit/", 404),
        (Method::Get, "/v1/audit?after=", 400),
        (Method::Get, "/v1/audit?after=-1", 400),
        (Method::Get, "/v1/audit?after=1&tenant=2", 400),
        (Method::Get, "/v1/audit?after=1000000000000000", 400),
    ] {
        assert_eq!(ask(true, true, method, target).0, status, "{target}");
    }
    assert_eq!(p.audit.head(tenant).unwrap().seq, 507);
    p.audit_store.set_unavailable(true);
    assert_eq!(refused(true, true).0, 503);
}

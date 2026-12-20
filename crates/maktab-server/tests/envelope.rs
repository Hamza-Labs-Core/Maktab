//! Standard envelope storage suite: ciphertext-only persistence, key caching, salt
//! reservation, tampering, regional outages, KEK and DEK rotation with a crash before the
//! pointer swap, restore from backup, hold-aware retention, disabled keys and the
//! residency guard.

#![cfg(not(target_arch = "wasm32"))]

mod storage_support;

use maktab_crypto::{CryptoError, SecretBytes, SecureRandom};
use maktab_protocol::acl::Permissions;
use maktab_protocol::auth::{AuthEnvironment, UnixTime};
use maktab_protocol::objects::{KeyStatus, StorageErrorCode};
use maktab_protocol::{EncryptionMode, HomeRegion, TenantId, WorkspaceId, WorkspaceRole};
use maktab_server::authz::AuthzError;
use maktab_server::clock::ManualClock;
use maktab_server::drive::version_api::{self as drive, DriveService};
use maktab_server::http::{Method, RequestHead};
use maktab_server::storage::blobs::{BlobError, InMemoryBlobStore};
use maktab_server::storage::kms::{KekRef, Kms, KmsError, LocalKms};
use maktab_server::storage::rotation::{Rewrap, RotationError, BACKUP_RETENTION_SECS};
use maktab_server::storage::store::{
    InMemoryStorageStore, StorageStore, StoreError, WorkspaceRow, WriteReservation,
};
use maktab_server::storage::StorageConfigError;
use std::sync::Arc;
use storage_support::{code, contains, id, local_kek, World, START_TIME};

const KSA: HomeRegion = HomeRegion::MeKsa;
const CANARY: &[u8] =
    b"CANARY-plaintext-0f3a97 \xd9\x85\xd8\xb3\xd8\xaa\xd9\x86\xd8\xaf \xd8\xb3\xd8\xb1\xd9\x8a";

#[test]
fn standard_content_round_trips_and_only_ciphertext_is_stored() {
    let world = World::new(KSA);
    let (owner, ws, key) = world.provision();
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);

    let head = world.write(&owner, ws, object, 0, CANARY).unwrap();
    assert_eq!(head.head_version, 1);
    assert_eq!(head.mode, EncryptionMode::Standard);
    let after_write = world.kms.unwrap_calls();
    assert_eq!(world.read(&owner, ws, object, 1).unwrap(), CANARY);

    // The blob store holds the envelope only, under an opaque name.
    let stored = world.blobs.dump();
    assert_eq!(stored.len(), 1);
    assert!(stored[0].starts_with(b"\x87\x64MKS1"));
    assert!(!contains(&stored[0], b"CANARY"));
    assert!(!contains(&stored[0], &CANARY[..16]));
    // The database holds the wrapped key only.
    let row = world
        .store
        .key(&World::tx(&owner), ws, key.dek_id)
        .unwrap()
        .unwrap();
    assert_eq!(row.status, KeyStatus::Active);
    assert_eq!(row.generation, 1);
    assert_eq!(row.kek_ref, world.kek.as_str());
    assert!(row.wrapped_dek.len() >= 40);

    // The plaintext key is cached for at most 60 seconds.
    assert_eq!(world.kms.unwrap_calls(), after_write);
    assert_eq!(world.drive.broker().cached_keys(), 1);
    world.clock.advance(59);
    assert_eq!(world.read(&owner, ws, object, 1).unwrap(), CANARY);
    assert_eq!(world.kms.unwrap_calls(), after_write);
    world.clock.advance(2);
    assert_eq!(world.drive.broker().cached_keys(), 0);
    assert_eq!(world.read(&owner, ws, object, 1).unwrap(), CANARY);
    assert_eq!(world.kms.unwrap_calls(), after_write + 1);

    // Empty content is one authenticated chunk, and versions are immutable.
    assert_eq!(
        world
            .write(&owner, ws, object, 1, b"")
            .unwrap()
            .head_version,
        2
    );
    assert_eq!(world.read(&owner, ws, object, 2).unwrap(), b"");
    assert_eq!(world.read(&owner, ws, object, 1).unwrap(), CANARY);
    assert_eq!(
        code(world.read(&owner, ws, object, 3)),
        Some(StorageErrorCode::NotFound)
    );
    assert_eq!(world.store.version_count(), 2);
    assert_eq!(world.store.reservation_count(), 2);
}

#[test]
fn identical_plaintext_never_produces_identical_ciphertext() {
    let world = World::new(KSA);
    let (owner, ws, _) = world.provision();
    let first = world.create(&owner, ws, EncryptionMode::Standard, None);
    let second = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, first, 0, CANARY).unwrap();
    world.write(&owner, ws, first, 1, CANARY).unwrap();
    world.write(&owner, ws, second, 0, CANARY).unwrap();
    let stored = world.blobs.dump();
    assert_eq!(stored.len(), 3);
    assert_ne!(stored[0], stored[1]);
    assert_ne!(stored[1], stored[2]);
    assert_ne!(stored[0], stored[2]);
    let a = world.version_row(&owner, ws, first, 1).pointer;
    let b = world.version_row(&owner, ws, first, 2).pointer;
    let c = world.version_row(&owner, ws, second, 1).pointer;
    assert_ne!(a.salt, b.salt);
    assert_ne!(a.salt, c.salt);
    assert_ne!(a.blob_ref, b.blob_ref);
    assert_ne!(a.blob_ref, c.blob_ref);
}

#[test]
fn tampered_or_truncated_ciphertext_fails_closed() {
    let world = World::new(KSA);
    let (owner, ws, _) = world.provision();
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, object, 0, CANARY).unwrap();

    let flip_last = |bytes: &mut Vec<u8>| {
        if let Some(last) = bytes.last_mut() {
            *last ^= 0x01;
        }
    };
    world.blobs.tamper(flip_last);
    assert_eq!(
        code(world.read(&owner, ws, object, 1)),
        Some(StorageErrorCode::Unavailable)
    );
    world.blobs.tamper(flip_last);
    assert_eq!(world.read(&owner, ws, object, 1).unwrap(), CANARY);

    world.blobs.tamper(|bytes| {
        bytes.pop();
    });
    assert_eq!(
        code(world.read(&owner, ws, object, 1)),
        Some(StorageErrorCode::Unavailable)
    );
}

#[test]
fn regional_outages_are_retryable_503_without_fallback() {
    let world = World::new(KSA);
    let (owner, ws, _) = world.provision();
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, object, 0, CANARY).unwrap();
    world.expire_key_cache();

    // KMS outage: no decrypt, no write, nothing staged.
    world.kms.set_unavailable(true);
    assert_eq!(
        code(world.read(&owner, ws, object, 1)),
        Some(StorageErrorCode::Unavailable)
    );
    assert_eq!(
        code(world.write(&owner, ws, object, 1, b"CANARY second")),
        Some(StorageErrorCode::Unavailable)
    );
    assert_eq!(world.store.version_count(), 1);
    assert_eq!(world.store.reservation_count(), 1);
    assert_eq!(world.blobs.len(), 1);
    let target = format!("/workspaces/{}/objects/{}/versions", ws.0, object.0);
    let head = RequestHead::new(Method::Post, target)
        .with_header("If-Match", "\"1\"")
        .with_header(drive::MODE_HEADER, "standard");
    let response = drive::handle(&world.drive, &owner, &head, b"CANARY second");
    assert_eq!(response.head.status, 503);
    assert_eq!(response.head.get("retry-after"), Some("5"));
    assert_eq!(
        response.head.get("cache-control"),
        Some("private, no-store")
    );
    assert!(!contains(&response.body, b"CANARY"));
    world.kms.set_unavailable(false);
    assert_eq!(world.read(&owner, ws, object, 1).unwrap(), CANARY);

    // Blob outage: the reserved write is abandoned and nothing is published.
    world.blobs.set_unavailable(true);
    assert_eq!(
        code(world.write(&owner, ws, object, 1, b"CANARY second")),
        Some(StorageErrorCode::Unavailable)
    );
    assert_eq!(
        code(world.read(&owner, ws, object, 1)),
        Some(StorageErrorCode::Unavailable)
    );
    world.blobs.set_unavailable(false);
    assert_eq!(world.store.version_count(), 1);
    assert_eq!(world.blobs.len(), 1);

    // Database outage: authorization itself fails closed.
    world.store.set_unavailable(true);
    assert_eq!(
        code(world.read(&owner, ws, object, 1)),
        Some(StorageErrorCode::Unavailable)
    );
    assert_eq!(
        code(world.write(&owner, ws, object, 1, b"CANARY second")),
        Some(StorageErrorCode::Unavailable)
    );
    world.store.set_unavailable(false);
    assert_eq!(
        world
            .write(&owner, ws, object, 1, b"second")
            .unwrap()
            .head_version,
        2
    );
}

/// A broken random source that repeats itself.
struct Repeating;

impl SecureRandom for Repeating {
    fn generate(&self, len: usize) -> Result<Vec<u8>, CryptoError> {
        Ok(vec![0x5a; len])
    }
}

#[test]
fn a_salt_is_never_used_twice_under_one_key() {
    let world = World::new(KSA);
    let (owner, ws, key) = world.provision();
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, object, 0, CANARY).unwrap();
    let row = world.version_row(&owner, ws, object, 1);
    assert_eq!(row.pointer.dek_id, Some(key.dek_id));
    // Reserving the published salt again, for any scope, is a conflict.
    let mut scope = row.scope;
    scope.version = 2;
    let reservation = WriteReservation {
        scope,
        dek_id: key.dek_id,
        salt: row.pointer.salt.unwrap(),
        chunks: 1,
        total_len: 1,
    };
    assert_eq!(
        world.store.reserve_write(&World::tx(&owner), reservation),
        Err(StoreError::Conflict)
    );

    // With a repeating random source the second write is refused, never published.
    let broken = World::with_rng(KSA, Arc::new(Repeating));
    let (owner, ws, _) = broken.provision();
    let object = broken.create(&owner, ws, EncryptionMode::Standard, None);
    broken.write(&owner, ws, object, 0, CANARY).unwrap();
    assert_eq!(
        code(broken.write(&owner, ws, object, 1, b"second")),
        Some(StorageErrorCode::Unavailable)
    );
    assert_eq!(broken.store.version_count(), 1);
    assert_eq!(broken.store.reservation_count(), 1);
    assert_eq!(broken.blobs.len(), 1);
    assert_eq!(broken.read(&owner, ws, object, 1).unwrap(), CANARY);
}

#[test]
fn kek_rotation_is_a_verified_rewrap_that_survives_a_crash_before_the_swap() {
    let world = World::new(KSA);
    let (owner, ws, key) = world.provision();
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, object, 0, CANARY).unwrap();
    let tx = World::tx(&owner);
    let before = world.store.key(&tx, ws, key.dek_id).unwrap().unwrap();
    assert_eq!(before.kek_version, 1);

    let admin = world.admin(&owner, ws);
    assert_eq!(
        world.rotation.rewrap_kek(&admin, key.dek_id),
        Ok(Rewrap::Current(1))
    );
    assert_eq!(world.kms.rotate(&world.kek), Ok(2));

    // Crash before the pointer swap: the old wrapping stays in place and usable.
    world.store.fail_next_swaps(1);
    assert_eq!(
        world.rotation.rewrap_kek(&admin, key.dek_id),
        Err(RotationError::Unavailable)
    );
    let crashed = world.store.key(&tx, ws, key.dek_id).unwrap().unwrap();
    assert_eq!(crashed.kek_version, 1);
    assert_eq!(crashed.wrapped_dek, before.wrapped_dek);
    world.expire_key_cache();
    assert_eq!(world.read(&owner, ws, object, 1).unwrap(), CANARY);

    assert_eq!(
        world.rotation.rewrap_kek(&admin, key.dek_id),
        Ok(Rewrap::Swapped(1, 2))
    );
    let after = world.store.key(&tx, ws, key.dek_id).unwrap().unwrap();
    assert_eq!(after.kek_version, 2);
    assert_ne!(after.wrapped_dek, before.wrapped_dek);
    assert_eq!(
        (after.dek_id, after.generation),
        (before.dek_id, before.generation)
    );
    world.expire_key_cache();
    assert_eq!(world.read(&owner, ws, object, 1).unwrap(), CANARY);
    assert_eq!(
        world
            .rotation
            .rewrap_kek(&world.admin(&owner, ws), key.dek_id),
        Ok(Rewrap::Current(2))
    );
    // Envelopes were not touched by a KEK rotation.
    assert_eq!(world.store.reservation_count(), 1);
    assert_eq!(world.blobs.len(), 1);
}

#[test]
fn dek_rotation_reencrypts_in_the_background_and_retires_after_retention() {
    let world = World::new(KSA);
    let (owner, ws, old) = world.provision();
    let tx = World::tx(&owner);
    let first = world.create(&owner, ws, EncryptionMode::Standard, None);
    let second = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, first, 0, b"first v1").unwrap();
    world.write(&owner, ws, first, 1, CANARY).unwrap();
    world.write(&owner, ws, second, 0, b"").unwrap();
    let originals = [
        (first, 1, &b"first v1"[..]),
        (first, 2, CANARY),
        (second, 1, &b""[..]),
    ];
    let rows_before: Vec<_> = originals
        .iter()
        .map(|(object, version, _)| world.version_row(&owner, ws, *object, *version))
        .collect();

    let admin = world.admin(&owner, ws);
    let new = world.rotation.rotate_dek(&admin).unwrap();
    assert_eq!(new.generation, 2);
    assert_ne!(new.dek_id, old.dek_id);
    let old_row = world.store.key(&tx, ws, old.dek_id).unwrap().unwrap();
    assert_eq!(old_row.status, KeyStatus::Retiring);
    assert_eq!(
        old_row.retain_until,
        Some(world.now().plus(BACKUP_RETENTION_SECS))
    );
    let active = world.store.active_key(&tx, ws).unwrap().unwrap();
    assert_eq!(active.dek_id, new.dek_id);

    // New writes use the new generation; old versions stay readable meanwhile.
    world.write(&owner, ws, second, 1, b"second v2").unwrap();
    assert_eq!(
        world.version_row(&owner, ws, second, 2).pointer.dek_id,
        Some(new.dek_id)
    );
    for (object, version, plaintext) in &originals {
        assert_eq!(
            world.read(&owner, ws, *object, *version).unwrap(),
            *plaintext
        );
    }
    assert_eq!(
        world.rotation.retire(&admin, old.dek_id),
        Err(RotationError::InUse)
    );

    // Crash before the first pointer swap: nothing changes for readers.
    world.store.fail_next_swaps(1);
    assert_eq!(
        world.rotation.reencrypt_batch(&admin, old.dek_id, 10),
        Err(RotationError::Unavailable)
    );
    for (object, version, plaintext) in &originals {
        assert_eq!(
            world.read(&owner, ws, *object, *version).unwrap(),
            *plaintext
        );
        let row = world.version_row(&owner, ws, *object, *version);
        assert_eq!(row.pointer.dek_id, Some(old.dek_id));
    }

    assert_eq!(world.rotation.reencrypt_batch(&admin, old.dek_id, 2), Ok(2));
    assert_eq!(
        world.rotation.reencrypt_batch(&admin, old.dek_id, 10),
        Ok(1)
    );
    assert_eq!(
        world.rotation.reencrypt_batch(&admin, old.dek_id, 10),
        Ok(0)
    );
    for ((object, version, plaintext), before) in originals.iter().zip(&rows_before) {
        let row = world.version_row(&owner, ws, *object, *version);
        // The logical version is unchanged; only the physical envelope moved.
        assert_eq!(row.scope, before.scope);
        assert_eq!(row.mode, EncryptionMode::Standard);
        assert_eq!(row.pointer.dek_id, Some(new.dek_id));
        assert_ne!(row.pointer.salt, before.pointer.salt);
        assert_ne!(row.pointer.blob_ref, before.pointer.blob_ref);
        assert_eq!(
            world.read(&owner, ws, *object, *version).unwrap(),
            *plaintext
        );
    }
    // Four writes, one crashed attempt and three re-encryptions each reserved a salt.
    assert_eq!(world.store.reservation_count(), 8);
    // The crashed attempt left one unreferenced blob, and the three superseded envelopes
    // are left to the collector rather than deleted before their swap committed.
    assert_eq!(world.blobs.len(), 8);
    assert_eq!(world.drive.collect_unreferenced(&admin).ok(), Some(4));
    assert_eq!(world.blobs.len(), 4);

    // Retirement waits for backup retention and for legal holds.
    assert_eq!(
        world.rotation.retire(&admin, old.dek_id),
        Err(RotationError::Held)
    );
    world.clock.advance(BACKUP_RETENTION_SECS + 1);
    assert_eq!(
        world.rotation.retire(&admin, old.dek_id),
        Err(RotationError::StepUp)
    );
    let admin = world.admin(&owner, ws);
    world.store.set_legal_hold(owner.tenant, ws, true);
    assert_eq!(
        world.rotation.retire(&admin, old.dek_id),
        Err(RotationError::Held)
    );
    world.store.set_legal_hold(owner.tenant, ws, false);
    assert_eq!(world.rotation.retire(&admin, old.dek_id), Ok(()));
    let retired = world.store.key(&tx, ws, old.dek_id).unwrap().unwrap();
    assert_eq!(retired.status, KeyStatus::Retired);
    assert_eq!(
        world.rotation.disable(&admin, old.dek_id),
        Err(RotationError::State)
    );
    for (object, version, plaintext) in &originals {
        assert_eq!(
            world.read(&owner, ws, *object, *version).unwrap(),
            *plaintext
        );
    }
}

#[test]
fn held_originals_restore_byte_identical_from_a_domestic_backup() {
    let world = World::new(KSA);
    let (owner, ws, old) = world.provision();
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, object, 0, CANARY).unwrap();
    let database = world.store.backup();
    let objects = world.blobs.backup();

    // Under a legal hold a rotation keeps the superseded ciphertext.
    world.store.set_legal_hold(owner.tenant, ws, true);
    let admin = world.admin(&owner, ws);
    world.rotation.rotate_dek(&admin).unwrap();
    assert_eq!(
        world.rotation.reencrypt_batch(&admin, old.dek_id, 10),
        Ok(1)
    );
    assert_eq!(world.blobs.len(), 2);
    assert_eq!(world.drive.collect_unreferenced(&admin).ok(), Some(0));
    assert_eq!(world.blobs.len(), 2);
    assert_eq!(
        world.rotation.retire(&admin, old.dek_id),
        Err(RotationError::Held)
    );
    assert_eq!(world.read(&owner, ws, object, 1).unwrap(), CANARY);

    // Restore the earlier backup in the same region: the old generation still opens it.
    let restored = World::from_parts(
        KSA,
        world.clock.clone(),
        Arc::new(InMemoryStorageStore::restore(&database)),
        Arc::new(InMemoryBlobStore::restore(KSA, &objects).ok().unwrap()),
        world.kms.clone(),
        Arc::new(maktab_crypto::OsRandom),
    );
    assert_eq!(restored.read(&owner, ws, object, 1).unwrap(), CANARY);
    assert_eq!(
        restored.version_row(&owner, ws, object, 1).pointer.dek_id,
        Some(old.dek_id)
    );
    // A backup never restores into another region.
    assert_eq!(
        InMemoryBlobStore::restore(HomeRegion::Eu, &objects).err(),
        Some(BlobError::Residency)
    );
}

#[test]
fn a_rolled_back_envelope_swap_still_reads_the_original_ciphertext() {
    let world = World::new(KSA);
    let (owner, ws, old) = world.provision();
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, object, 0, CANARY).unwrap();
    let admin = world.admin(&owner, ws);
    world.rotation.rotate_dek(&admin).unwrap();
    // The database as it stood before the pointer swap.
    let before_swap = world.store.backup();
    assert_eq!(
        world.rotation.reencrypt_batch(&admin, old.dek_id, 10),
        Ok(1)
    );
    assert_ne!(
        world.version_row(&owner, ws, object, 1).pointer.dek_id,
        Some(old.dek_id)
    );

    // The swap's transaction rolls back: the database returns to the old pointer while
    // the object store keeps everything the rotation did to it.
    let rolled_back = World::from_parts(
        KSA,
        world.clock.clone(),
        Arc::new(InMemoryStorageStore::restore(&before_swap)),
        world.blobs.clone(),
        world.kms.clone(),
        Arc::new(maktab_crypto::OsRandom),
    );
    assert_eq!(
        rolled_back
            .version_row(&owner, ws, object, 1)
            .pointer
            .dek_id,
        Some(old.dek_id)
    );
    assert_eq!(rolled_back.read(&owner, ws, object, 1).unwrap(), CANARY);
}

#[test]
fn disabled_keys_stop_decryption_and_new_work_immediately() {
    let world = World::new(KSA);
    let (owner, ws, key) = world.provision();
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, object, 0, CANARY).unwrap();
    assert_eq!(world.read(&owner, ws, object, 1).unwrap(), CANARY);
    assert_eq!(world.drive.broker().cached_keys(), 1);

    // Disabling the generation wins over a plaintext key still inside its 60 seconds.
    let admin = world.admin(&owner, ws);
    assert_eq!(world.rotation.disable(&admin, key.dek_id), Ok(()));
    assert_eq!(world.drive.broker().cached_keys(), 0);
    let unwraps = world.kms.unwrap_calls();
    assert_eq!(
        code(world.read(&owner, ws, object, 1)),
        Some(StorageErrorCode::Unavailable)
    );
    assert_eq!(
        code(world.write(&owner, ws, object, 1, b"more")),
        Some(StorageErrorCode::Unavailable)
    );
    assert_eq!(world.kms.unwrap_calls(), unwraps);
    assert_eq!(world.store.version_count(), 1);
    assert_eq!(
        world.rotation.rewrap_kek(&admin, key.dek_id),
        Err(RotationError::Disabled)
    );

    // A disabled key-encryption key denies work once the cache has expired.
    let other = World::new(KSA);
    let (owner, ws, _) = other.provision();
    let object = other.create(&owner, ws, EncryptionMode::Standard, None);
    other.write(&owner, ws, object, 0, CANARY).unwrap();
    other.kms.set_disabled(&other.kek, true);
    other.expire_key_cache();
    assert_eq!(
        code(other.read(&owner, ws, object, 1)),
        Some(StorageErrorCode::Unavailable)
    );
    assert_eq!(
        code(other.write(&owner, ws, object, 1, b"more")),
        Some(StorageErrorCode::Unavailable)
    );
    other.kms.set_disabled(&other.kek, false);
    assert_eq!(other.read(&owner, ws, object, 1).unwrap(), CANARY);
}

#[test]
fn cross_region_configuration_and_requests_are_rejected() {
    let parts = |kms_region: HomeRegion, blob_region: HomeRegion| {
        World::runtime(
            KSA,
            Arc::new(ManualClock::new(UnixTime(START_TIME))),
            Arc::new(InMemoryStorageStore::new()),
            Arc::new(InMemoryBlobStore::new(blob_region)),
            Arc::new(LocalKms::new(kms_region, Arc::new(maktab_crypto::OsRandom))),
            Arc::new(maktab_crypto::OsRandom),
        )
    };
    let residency = Some(StorageConfigError::Residency);
    assert!(DriveService::new(parts(KSA, KSA)).is_ok());
    assert_eq!(
        DriveService::new(parts(HomeRegion::Eu, KSA)).err(),
        residency
    );
    assert_eq!(
        DriveService::new(parts(KSA, HomeRegion::Us)).err(),
        residency
    );
    // The in-memory KMS is refused in production.
    let mut production = parts(KSA, KSA);
    production.environment = AuthEnvironment::Production;
    assert_eq!(DriveService::new(production).err(), residency);
    let mut weak = parts(KSA, KSA);
    weak.address_root = SecretBytes::new(vec![7; 16]);
    assert_eq!(
        DriveService::new(weak).err(),
        Some(StorageConfigError::AddressRoot)
    );
    // Key references of another region or an unapproved provider never parse.
    for value in [
        "kms://eu/local/standard-test",
        "kms://me-ksa/aws-bahrain/standard",
        "kms://me-ksa/fly-gcc/standard",
    ] {
        assert_eq!(
            KekRef::parse(value, KSA, AuthEnvironment::Qa).err(),
            Some(KmsError::Residency)
        );
    }

    let world = World::new(KSA);
    assert_eq!(
        world.kms.current_version(&local_kek(HomeRegion::Eu)),
        Err(KmsError::Residency)
    );
    let (owner, ws, _) = world.provision();
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, object, 0, CANARY).unwrap();
    world.expire_key_cache();
    let unwraps = world.kms.unwrap_calls();

    // A session of another region is not served here.
    let mut foreign = world.fresh(&owner);
    foreign.region = HomeRegion::Eu;
    assert_eq!(
        code(world.read(&foreign, ws, object, 1)),
        Some(StorageErrorCode::NotFound)
    );
    assert_eq!(
        code(world.write(&foreign, ws, object, 1, b"x")),
        Some(StorageErrorCode::NotFound)
    );
    assert_eq!(
        world
            .drive
            .authorizer()
            .authorize_key_admin(&foreign, ws)
            .err(),
        Some(AuthzError::NotFound)
    );
    // The home region of a workspace never changes.
    assert_eq!(
        world
            .store
            .raw_update_home_region(&World::tx(&owner), ws, HomeRegion::Eu),
        Err(StoreError::Immutable)
    );

    // A workspace row homed elsewhere is invisible to this region.
    let tenant = TenantId(id());
    let elsewhere = WorkspaceId(id());
    let stranger = world.member(tenant, WorkspaceRole::Owner);
    world
        .store
        .insert_workspace(
            &World::tx(&stranger),
            WorkspaceRow {
                tenant_id: tenant,
                workspace_id: elsewhere,
                home_region: HomeRegion::Eu,
                acl_generation: 1,
                ceiling: Permissions::ALL,
                legal_hold: false,
            },
        )
        .unwrap();
    assert_eq!(
        world
            .drive
            .authorizer()
            .authorize_key_admin(&stranger, elsewhere)
            .err(),
        Some(AuthzError::NotFound)
    );
    assert_eq!(
        code(world.create_with_id(
            &stranger,
            elsewhere,
            maktab_protocol::ObjectId(id()),
            EncryptionMode::Standard,
            None
        )),
        Some(StorageErrorCode::NotFound)
    );
    assert_eq!(world.kms.unwrap_calls(), unwraps);
}

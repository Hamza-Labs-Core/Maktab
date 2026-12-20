//! Dedicated integration binary for storage telemetry secret-canary verification.
//!
//! Runs in its own process so no concurrent unsubscribed test threads can race on
//! `tracing-core` static callsite interest registration.

#![cfg(not(target_arch = "wasm32"))]

mod storage_support;

use maktab_protocol::{EncryptionMode, HomeRegion, WorkspaceRole};
use maktab_server::storage::store::StorageStore;
use maktab_telemetry::TelemetryConfig;
use serde_json::Value;
use std::fs;
use storage_support::World;

const CANARY: &[u8] = b"CANARY-storage-plaintext-7c41";
const VAULT_CANARY: &[u8] = b"CANARY-vault-ciphertext-19de";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn storage_secrets_never_reach_telemetry() {
    let dir = tempfile::tempdir().unwrap();
    let log_dir = dir.path().join("storage");
    maktab_telemetry::init_telemetry(TelemetryConfig {
        log_dir: log_dir.clone(),
    })
    .unwrap();
    let world = World::new(HomeRegion::MeKsa);
    let (owner, ws, key) = world.provision();
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, object, 0, CANARY).unwrap();
    assert_eq!(world.read(&owner, ws, object, 1).unwrap(), CANARY);
    let first = world.version_row(&owner, ws, object, 1).pointer;
    let wrapped = world
        .store
        .key(&World::tx(&owner), ws, key.dek_id)
        .unwrap()
        .unwrap();

    // Denials, an outage and tampering.
    let stranger = world.member(owner.tenant, WorkspaceRole::Member);
    assert!(world.read(&stranger, ws, object, 1).is_err());
    world.expire_key_cache();
    world.kms.set_unavailable(true);
    assert!(world.read(&owner, ws, object, 1).is_err());
    world.kms.set_unavailable(false);
    let flip = |bytes: &mut Vec<u8>| {
        if let Some(last) = bytes.last_mut() {
            *last ^= 0x01;
        }
    };
    world.blobs.tamper(flip);
    assert!(world.read(&owner, ws, object, 1).is_err());
    world.blobs.tamper(flip);

    // Rotation.
    let admin = world.admin(&owner, ws);
    world.kms.rotate(&world.kek).unwrap();
    world.rotation.rewrap_kek(&admin, key.dek_id).unwrap();
    let new = world.rotation.rotate_dek(&admin).unwrap();
    assert_eq!(
        world.rotation.reencrypt_batch(&admin, key.dek_id, 10),
        Ok(1)
    );
    assert_eq!(world.read(&owner, ws, object, 1).unwrap(), CANARY);
    let second = world.version_row(&owner, ws, object, 1).pointer;

    // Vault ciphertext moves without a key.
    let vault = world.create(&owner, ws, EncryptionMode::Vault, None);
    world
        .drive
        .write_version(
            &owner,
            ws,
            vault,
            EncryptionMode::Vault,
            Some(0),
            VAULT_CANARY,
        )
        .unwrap();
    world.drive.read_vault(&owner, ws, vault, 1).unwrap();

    let mut secrets = vec![
        String::from("CANARY"),
        String::from("kms://"),
        world.kek.as_str().to_owned(),
        hex(&wrapped.wrapped_dek),
        key.dek_id.0.to_string(),
        new.dek_id.0.to_string(),
    ];
    for pointer in [first, second] {
        secrets.push(hex(&pointer.salt.unwrap()));
        secrets.push(hex(&pointer.blob_ref.0));
        secrets.push(hex(&pointer.sealed_digest));
    }

    let mut output = String::new();
    for entry in fs::read_dir(&log_dir).unwrap() {
        output.push_str(&fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    for secret in &secrets {
        assert!(
            !output.contains(secret.as_str()),
            "telemetry leaked a secret"
        );
    }
    let allowed = [
        "timestamp_ms",
        "level",
        "event",
        "outcome",
        "reason",
        "region",
        "tenant_id",
        "workspace_id",
        "doc_id",
        "actor_id",
        "request_id",
        "op_id",
        "size_bucket",
        "duration_ms",
    ];
    let mut events = Vec::new();
    for line in output.lines() {
        let entry: Value = serde_json::from_str(line).unwrap();
        for name in entry.as_object().unwrap().keys() {
            assert!(allowed.contains(&name.as_str()), "unexpected field {name}");
        }
        let event = entry["event"].as_str().unwrap_or_default();
        if event != "telemetry.started" {
            assert_eq!(entry["region"], "me-ksa", "{event}");
            assert_eq!(entry["tenant_id"], owner.tenant.0.to_string(), "{event}");
        }
        events.push((
            entry["event"].as_str().unwrap_or_default().to_owned(),
            entry["outcome"].as_str().unwrap_or_default().to_owned(),
            entry["reason"].as_str().unwrap_or_default().to_owned(),
        ));
    }
    let has = |event: &str, outcome: &str, reason: &str| {
        events
            .iter()
            .any(|(e, o, r)| e == event && o == outcome && r == reason)
    };
    assert!(has("storage.authorize", "authorized", "none"));
    assert!(has("storage.authorize", "denied", "hidden"));
    assert!(has("kms.unwrap", "unwrapped", "none"));
    assert!(has("kms.unwrap", "cached", "none"));
    assert!(has("kms.unwrap", "unavailable", "kms"));
    assert!(has("envelope.seal", "published", "none"));
    assert!(has("envelope.open", "opened", "none"));
    assert!(has("envelope.open", "rejected", "digest"));
    assert!(has("rotation.commit", "committed", "rotate"));
    assert!(has("rotation.commit", "committed", "rewrap"));
    assert!(has("rotation.commit", "committed", "reencrypt"));
    assert!(has("storage.blob", "published", "none"));
    assert!(has("storage.blob", "opened", "none"));
    assert!(output.contains("\"size_bucket\":\"le_64k\""));
    assert!(output.contains("\"duration_ms\":"));
}

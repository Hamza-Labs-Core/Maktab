//! Inactive, Unix only. See the server README for the storage and fencing contract.
use super::{
    unavailable, FileIdentityLedger, IdentityLedgerEntry, IdentityLedgerSink, IdentityRevocation,
    Record, StoreError, MAX_BYTES,
};
use crate::auth::inventory::{
    HistoryInventory, HistoryKind, InventoryFile, InventoryScope, InventoryWriter,
};
use crate::auth::ledger::{
    validate_regional_history, RegionalBindingRemoval, RegionalBindingScope,
};
use crate::auth::MemberStatus;
use crate::ledger_io::{directory, read, write_once};
use maktab_crypto::sha256;
use maktab_protocol::auth::{
    registered_client, AuthEnvironment, ClientId, Issuer, RegisteredClient, Subject, UnixTime,
};
use maktab_protocol::{ActorId, HomeRegion, TenantId};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};
use uuid::Uuid;

const UNAVAILABLE: StoreError = StoreError::Unavailable;
const MANIFEST: &str = "manifest";
const ORGANIZATION: &str = "identity-revocations";
const REGIONAL: &str = "regional-binding-removals";

#[derive(Serialize)]
struct Manifest {
    version: u8,
    scope: &'static str,
    region: HomeRegion,
    environment: AuthEnvironment,
    organization_history: TenantId,
    history_id: Uuid,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Removal {
    region: HomeRegion,
    id: Uuid,
    at: UnixTime,
    enrollment_id: Uuid,
    issuer: String,
    client_id: String,
    auth_user_id: String,
    actor: ActorId,
    oidc_sub: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredRemoval {
    removal: Removal,
    checksum: [u8; 32],
}

// Keep the original removal encoding. Older readers reject
// these files as unknown records in the same mandatory directory.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    region: HomeRegion,
    tenant: TenantId,
    id: Uuid,
    at: UnixTime,
    actor: ActorId,
    tenure: Uuid,
    status: String,
    sequence: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredMember {
    member: Member,
    checksum: [u8; 32],
}

impl Member {
    fn into_entry(self) -> Result<IdentityLedgerEntry, StoreError> {
        Ok(IdentityLedgerEntry {
            region: self.region,
            entry_id: self.id,
            revoked_at: self.at,
            revocation: IdentityRevocation::RegionalMember {
                tenant: self.tenant,
                actor: self.actor,
                tenure: self.tenure,
                status: match self.status.as_str() {
                    "suspended" => MemberStatus::Suspended,
                    "removed" => MemberStatus::Removed,
                    _ => return Err(UNAVAILABLE),
                },
                sequence: self.sequence,
            },
        })
    }
}

impl Removal {
    fn into_entry(self) -> Result<IdentityLedgerEntry, StoreError> {
        Ok(IdentityLedgerEntry {
            entry_id: self.id,
            region: self.region,
            revoked_at: self.at,
            revocation: IdentityRevocation::RegionalBinding(RegionalBindingRemoval {
                enrollment_id: self.enrollment_id,
                issuer: Issuer::parse(&self.issuer).map_err(unavailable)?,
                client_id: ClientId::configured(&self.client_id).map_err(unavailable)?,
                auth_user_id: self.auth_user_id,
                actor: self.actor,
                oidc_sub: Subject::new(&self.oidc_sub).map_err(unavailable)?,
            }),
        })
    }
}

// A regional directory alone deliberately has no IdentityLedgerSink implementation.
struct RegionalFiles {
    root: PathBuf,
    client: RegisteredClient,
    history_id: Uuid,
    manifest: Vec<u8>,
}

impl RegionalFiles {
    fn encode(&self, entry: &IdentityLedgerEntry) -> Result<Vec<u8>, StoreError> {
        let IdentityRevocation::RegionalBinding(binding) = &entry.revocation else {
            return Err(UNAVAILABLE);
        };
        let opaque = |value: &str| {
            (1..=255).contains(&value.len())
                && value.bytes().all(|b| b.is_ascii_graphic() && b != b'@')
        };
        if binding.issuer.as_str() != self.client.issuer
            || binding.client_id.as_str() != self.client.client_id
            || binding.enrollment_id.is_nil()
            || binding.actor.0.is_nil()
            || !opaque(&binding.auth_user_id)
            || !opaque(binding.oidc_sub.as_str())
            || binding.auth_user_id == binding.oidc_sub.as_str()
        {
            return Err(UNAVAILABLE);
        }
        let removal = Removal {
            region: entry.region,
            id: entry.entry_id,
            at: entry.revoked_at,
            enrollment_id: binding.enrollment_id,
            issuer: binding.issuer.as_str().into(),
            client_id: binding.client_id.as_str().into(),
            auth_user_id: binding.auth_user_id.clone(),
            actor: binding.actor,
            oidc_sub: binding.oidc_sub.as_str().into(),
        };
        // Detect damage even if a changed identifier is still well formed.
        // Bind the record to this manifest. Storage must enforce authenticity.
        let mut bytes = self.manifest.clone();
        serde_json::to_writer(&mut bytes, &removal).map_err(unavailable)?;
        serde_json::to_vec(&StoredRemoval {
            removal,
            checksum: sha256(&bytes),
        })
        .map_err(unavailable)
    }
}

/// Restore history for one organization and its registered web client.
/// PostgreSQL checks the snapshot. Historical coverage still needs independent verification.
pub struct SingleTenantBindingLedger {
    organization: FileIdentityLedger,
    regional: RegionalFiles,
    writer: Option<InventoryWriter>,
    // Reject disappearance or replacement during this handle's lifetime.
    // This is not an independent inventory across restarts.
    seen: Mutex<HashMap<Uuid, [u8; 32]>>,
}

impl SingleTenantBindingLedger {
    /// One-time operation before the first enrollment. Both directories must
    /// already be mounted and empty. Never provision during recovery.
    pub fn provision(
        root: &Path,
        region: HomeRegion,
        environment: AuthEnvironment,
        tenant: TenantId,
        history_id: Uuid,
    ) -> Result<Self, StoreError> {
        Self::configured(root, region, environment, tenant, history_id, None)?.initialize()
    }

    /// Provision only a separately authorized, unused history on empty mounts.
    pub fn provision_with_inventory(
        root: &Path,
        region: HomeRegion,
        tenant: TenantId,
        history_id: Uuid,
        writer: InventoryWriter,
    ) -> Result<Self, StoreError> {
        Self::configured(
            root,
            region,
            writer.environment,
            tenant,
            history_id,
            Some(writer),
        )?
        .initialize()
    }

    fn initialize(self) -> Result<Self, StoreError> {
        let _lock = self.lock()?;
        self.scan(false, None)?;
        let regional = &self.regional;
        if let Some(writer) = &self.writer {
            writer.provision(
                self.scope(),
                regional.history_id,
                &regional.root,
                &regional.manifest,
            )?;
        } else {
            write_once(&regional.root, MANIFEST, &regional.manifest).map_err(unavailable)?;
        }
        Ok(self)
    }

    /// Open against the expected history ID from outside the restore domain.
    pub fn open(
        root: &Path,
        region: HomeRegion,
        environment: AuthEnvironment,
        tenant: TenantId,
        history_id: Uuid,
    ) -> Result<Self, StoreError> {
        let ledger = Self::configured(root, region, environment, tenant, history_id, None)?;
        ledger.read_all()?;
        Ok(ledger)
    }

    /// Reopen only against the authority's complete current history.
    pub fn open_with_inventory(
        root: &Path,
        region: HomeRegion,
        tenant: TenantId,
        history_id: Uuid,
        writer: InventoryWriter,
    ) -> Result<Self, StoreError> {
        let ledger = Self::configured(
            root,
            region,
            writer.environment,
            tenant,
            history_id,
            Some(writer),
        )?;
        ledger.read_all()?;
        Ok(ledger)
    }

    fn configured(
        root: &Path,
        region: HomeRegion,
        environment: AuthEnvironment,
        tenant: TenantId,
        history_id: Uuid,
        writer: Option<InventoryWriter>,
    ) -> Result<Self, StoreError> {
        if tenant.0.is_nil() || history_id.is_nil() {
            return Err(UNAVAILABLE);
        }
        let client = registered_client(environment, region).ok_or(UNAVAILABLE)?;
        let manifest = serde_json::to_vec(&Manifest {
            // An untracked handle must not open a participating history.
            version: if writer.is_some() { 2 } else { 1 },
            scope: REGIONAL,
            region,
            environment,
            organization_history: tenant,
            history_id,
        })
        .map_err(unavailable)?;
        Ok(Self {
            organization: FileIdentityLedger::new(region, tenant, root.join(ORGANIZATION)),
            regional: RegionalFiles {
                root: root.join(REGIONAL),
                client,
                history_id,
                manifest,
            },
            seen: Mutex::default(),
            writer,
        })
    }

    fn scope(&self) -> InventoryScope {
        InventoryScope {
            environment: self.regional.client.environment,
            region: self.region(),
            tenant: self.organization.tenant,
            kind: HistoryKind::Identity,
        }
    }

    fn current(&self) -> Result<Option<HistoryInventory>, StoreError> {
        self.writer
            .as_ref()
            .map(|w| w.current(self.scope()))
            .transpose()
    }

    // A separate descriptor per operation serializes cooperating handles,
    // including two writers racing to put the same ID in different stores.
    fn lock(&self) -> Result<File, StoreError> {
        let lock = directory(&self.regional.root).map_err(unavailable)?;
        lock.lock().map_err(unavailable)?;
        let a = lock.metadata().map_err(unavailable)?;
        let b = directory(&self.organization.root)
            .map_err(unavailable)?
            .metadata()
            .map_err(unavailable)?;
        if (a.dev(), a.ino()) == (b.dev(), b.ino()) {
            return Err(UNAVAILABLE);
        }
        Ok(lock)
    }

    // Re-encode on read so both directions enforce identical constraints,
    // including one canonical spelling of every field and UUID.
    fn encode(&self, entry: &IdentityLedgerEntry) -> Result<(&Path, Vec<u8>), StoreError> {
        // Last second of year 9999. Bound conversion to SystemTime and PG microseconds.
        if entry.region != self.region()
            || entry.entry_id.is_nil()
            || entry.revoked_at.secs() > 253_402_300_799
            || SystemTime::UNIX_EPOCH
                .checked_add(Duration::from_secs(entry.revoked_at.secs()))
                .is_none()
        {
            return Err(UNAVAILABLE);
        }
        let (root, bytes) = match entry.revocation {
            IdentityRevocation::Binding { .. } => {
                let record = self.organization.binding(entry)?;
                if !(1..=i64::MAX as u64).contains(&record.binding) {
                    return Err(UNAVAILABLE);
                }
                (
                    &self.organization.root,
                    serde_json::to_vec(&record).map_err(unavailable)?,
                )
            }
            IdentityRevocation::RegionalBinding(_) => {
                (&self.regional.root, self.regional.encode(entry)?)
            }
            IdentityRevocation::RegionalMember {
                tenant,
                actor,
                tenure,
                status,
                sequence,
            } => {
                if tenant != self.organization.tenant
                    || actor.0.is_nil()
                    || tenure.is_nil()
                    || status == MemberStatus::Active
                    || sequence == 0
                {
                    return Err(UNAVAILABLE);
                }
                let member = Member {
                    region: entry.region,
                    tenant,
                    id: entry.entry_id,
                    at: entry.revoked_at,
                    actor,
                    tenure,
                    status: status.as_str().into(),
                    sequence,
                };
                let mut bytes = self.regional.manifest.clone();
                serde_json::to_writer(&mut bytes, &member).map_err(unavailable)?;
                let stored = StoredMember {
                    member,
                    checksum: sha256(&bytes),
                };
                (
                    &self.regional.root,
                    serde_json::to_vec(&stored).map_err(unavailable)?,
                )
            }
            _ => return Err(UNAVAILABLE),
        };
        if bytes.len() as u64 > MAX_BYTES {
            return Err(UNAVAILABLE);
        }
        Ok((root, bytes))
    }

    fn scan(
        &self,
        provisioned: bool,
        expected: Option<&HistoryInventory>,
    ) -> Result<Vec<IdentityLedgerEntry>, StoreError> {
        let mut entries = Vec::new();
        let mut inventory = HashMap::new();
        if expected.is_some_and(|e| {
            e.scope != self.scope()
                || e.history_id != self.regional.history_id
                || e.manifest_sha256 != sha256(&self.regional.manifest)
        }) {
            return Err(UNAVAILABLE);
        }
        if provisioned
            && read(&self.regional.root.join(MANIFEST)).map_err(unavailable)?
                != self.regional.manifest
        {
            return Err(UNAVAILABLE);
        }
        let mut found = false;
        for (root, regional) in [
            (&self.organization.root, false),
            (&self.regional.root, true),
        ] {
            for item in fs::read_dir(root).map_err(unavailable)? {
                let item = item.map_err(unavailable)?;
                if !provisioned {
                    return Err(UNAVAILABLE);
                }
                if regional && item.file_name() == MANIFEST {
                    found = true;
                    continue;
                }
                let bytes = read(&item.path()).map_err(unavailable)?;
                let entry = if regional {
                    match serde_json::from_slice::<StoredRemoval>(&bytes) {
                        Ok(stored) => stored.removal.into_entry()?,
                        Err(_) => serde_json::from_slice::<StoredMember>(&bytes)
                            .map_err(unavailable)?
                            .member
                            .into_entry()?,
                    }
                } else {
                    serde_json::from_slice::<Record>(&bytes)
                        .map_err(unavailable)?
                        .into()
                };
                let (directory, canonical) = self.encode(&entry)?;
                let digest = sha256(&bytes);
                let file = if regional {
                    InventoryFile::Regional(entry.entry_id)
                } else {
                    InventoryFile::Binding(entry.entry_id)
                };
                if directory != root
                    || bytes != canonical
                    || item.path() != root.join(entry.entry_id.to_string())
                    || inventory.insert(entry.entry_id, digest).is_some()
                    || expected.is_some_and(|e| e.files.get(&file) != Some(&digest))
                {
                    return Err(UNAVAILABLE);
                }
                entries.push(entry);
            }
        }
        let mut seen = self.seen.lock().map_err(unavailable)?;
        if found != provisioned
            || expected.is_some_and(|e| e.files.len() != inventory.len())
            || seen
                .iter()
                .any(|(id, hash)| inventory.get(id) != Some(hash))
        {
            return Err(UNAVAILABLE);
        }
        validate_regional_history(&entries, self.organization.tenant, self.regional.client)?;
        *seen = inventory;
        entries.sort_by_key(|e| (e.revoked_at, e.entry_id));
        Ok(entries)
    }
}

impl IdentityLedgerSink for SingleTenantBindingLedger {
    fn region(&self) -> HomeRegion {
        self.organization.region()
    }

    fn regional_binding_scope(&self) -> RegionalBindingScope {
        RegionalBindingScope::SingleTenant {
            tenant: self.organization.tenant,
            client: self.regional.client,
        }
    }

    fn append_locked(&self, entry: &IdentityLedgerEntry) -> Result<(), StoreError> {
        let (root, bytes) = self.encode(entry)?;
        let _lock = self.lock()?;
        let current = self.current()?;
        let mut history = self.scan(true, current.as_ref())?;
        history.push(entry.clone());
        validate_regional_history(&history, self.organization.tenant, self.regional.client)?;
        let mut seen = self.seen.lock().map_err(unavailable)?;
        if seen.contains_key(&entry.entry_id) {
            return Err(UNAVAILABLE);
        }
        if let Some(writer) = &self.writer {
            let file = if root == self.regional.root.as_path() {
                InventoryFile::Regional(entry.entry_id)
            } else {
                InventoryFile::Binding(entry.entry_id)
            };
            writer.append(current.as_ref().ok_or(UNAVAILABLE)?, file, root, &bytes)?;
        } else {
            write_once(root, &entry.entry_id.to_string(), &bytes).map_err(unavailable)?;
        }
        seen.insert(entry.entry_id, sha256(&bytes));
        Ok(())
    }

    fn read_all(&self) -> Result<Vec<IdentityLedgerEntry>, StoreError> {
        let _lock = self.lock()?;
        self.scan(true, self.current()?.as_ref())
    }

    fn read_verified(
        &self,
        expected: &HistoryInventory,
    ) -> Result<Vec<IdentityLedgerEntry>, StoreError> {
        let _lock = self.lock()?;
        if self
            .current()?
            .as_ref()
            .is_some_and(|active| active != expected)
        {
            return Err(UNAVAILABLE);
        }
        self.scan(true, Some(expected))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    const TENANT: TenantId = TenantId(Uuid::from_u128(1));
    const HISTORY: Uuid = Uuid::from_u128(2);
    const KSA: HomeRegion = HomeRegion::MeKsa;
    const QA: AuthEnvironment = AuthEnvironment::Qa;

    fn directories() -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        for name in [ORGANIZATION, REGIONAL] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        dir
    }

    fn provision(root: &Path) -> SingleTenantBindingLedger {
        SingleTenantBindingLedger::provision(root, KSA, QA, TENANT, HISTORY).unwrap()
    }

    fn open(root: &Path) -> Result<SingleTenantBindingLedger, StoreError> {
        SingleTenantBindingLedger::open(root, KSA, QA, TENANT, HISTORY)
    }

    fn removal() -> IdentityLedgerEntry {
        IdentityLedgerEntry {
            entry_id: Uuid::from_u128(3),
            region: KSA,
            revoked_at: UnixTime(5),
            revocation: IdentityRevocation::RegionalBinding(RegionalBindingRemoval {
                enrollment_id: Uuid::from_u128(4),
                issuer: Issuer::registered(QA),
                client_id: ClientId::registered(QA, KSA).unwrap(),
                auth_user_id: "Account".into(),
                actor: ActorId(Uuid::from_u128(5)),
                oidc_sub: Subject::new("account").unwrap(),
            }),
        }
    }

    fn binding() -> IdentityLedgerEntry {
        IdentityLedgerEntry {
            revocation: IdentityRevocation::Binding {
                tenant: TENANT,
                binding_ver: 2,
                enabled: false,
            },
            ..removal()
        }
    }

    #[test]
    fn only_explicit_provisioning_accepts_an_empty_directory() {
        let dir = directories();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join(REGIONAL).join(MANIFEST);
        assert!(open(&root).is_err() && !path.exists());
        fs::write(&path, b"").unwrap();
        assert!(SingleTenantBindingLedger::provision(&root, KSA, QA, TENANT, HISTORY).is_err());
        fs::remove_file(&path).unwrap();
        let ledger = provision(&root);
        assert!(SingleTenantBindingLedger::provision(&root, KSA, QA, TENANT, HISTORY).is_err());
        for (region, env, tenant, history) in [
            (HomeRegion::Eu, QA, TENANT, HISTORY),
            (HomeRegion::Ae, QA, TENANT, HISTORY),
            (KSA, AuthEnvironment::Production, TENANT, HISTORY),
            (KSA, QA, TenantId(HISTORY), HISTORY),
            (KSA, QA, TENANT, TENANT.0),
        ] {
            assert!(SingleTenantBindingLedger::open(&root, region, env, tenant, history).is_err());
        }
        let original = fs::read_to_string(&path).unwrap();
        for changed in [
            original.replace(REGIONAL, ORGANIZATION),
            original.replace("\"version\":1", "\"version\":2"),
            format!("{original}\n"),
        ] {
            fs::write(&path, changed).unwrap();
            assert!(open(&root).is_err());
            assert!(ledger.append_locked(&removal()).is_err());
        }
        fs::remove_file(path).unwrap();
        assert!(ledger.read_all().is_err());
    }

    #[test]
    fn validate_both_identifiers_and_the_exact_registration_before_creating_a_file() {
        let dir = directories();
        let ledger = provision(&dir.path().canonicalize().unwrap());
        let reject = |change: fn(&mut RegionalBindingRemoval)| {
            let mut entry = removal();
            let IdentityRevocation::RegionalBinding(ref mut b) = entry.revocation else {
                unreachable!()
            };
            change(b);
            assert_eq!(ledger.append_locked(&entry), Err(UNAVAILABLE));
        };
        reject(|b| b.client_id = ClientId::registered(QA, HomeRegion::Eu).unwrap());
        reject(|b| b.issuer = Issuer::registered(AuthEnvironment::Stage));
        reject(|b| b.auth_user_id.clear());
        reject(|b| b.auth_user_id = "x".repeat(256));
        reject(|b| b.auth_user_id = "a@b".into());
        reject(|b| b.auth_user_id = "a b".into());
        reject(|b| b.auth_user_id = b.oidc_sub.as_str().into());
        reject(|b| b.oidc_sub = Subject::new("a@b").unwrap());
        reject(|b| b.oidc_sub = Subject::new("a b").unwrap());
        reject(|b| b.oidc_sub = Subject::new("é").unwrap());
        reject(|b| b.enrollment_id = Uuid::nil());
        reject(|b| b.actor = ActorId(Uuid::nil()));
        for entry in [
            IdentityLedgerEntry {
                region: HomeRegion::Eu,
                ..removal()
            },
            IdentityLedgerEntry {
                revoked_at: UnixTime(u64::MAX),
                ..removal()
            },
            IdentityLedgerEntry {
                entry_id: Uuid::nil(),
                ..removal()
            },
            IdentityLedgerEntry {
                revocation: IdentityRevocation::Family {
                    tenant: TENANT,
                    family: HISTORY,
                },
                ..removal()
            },
            IdentityLedgerEntry {
                revocation: IdentityRevocation::Binding {
                    tenant: TenantId(HISTORY),
                    binding_ver: 2,
                    enabled: true,
                },
                ..binding()
            },
        ] {
            assert_eq!(ledger.append_locked(&entry), Err(UNAVAILABLE));
        }
        assert!(ledger.read_all().unwrap().is_empty());
        ledger.append_locked(&removal()).unwrap();
        assert!(ledger.append_locked(&removal()).is_err());
        assert_eq!(ledger.read_since(Some(UnixTime(999))).unwrap(), [removal()]);
    }

    #[test]
    fn damaged_misplaced_and_missing_records_are_never_skipped() {
        let dir = directories();
        let root = dir.path().canonicalize().unwrap();
        let ledger = provision(&root);
        ledger.append_locked(&removal()).unwrap();
        let name = removal().entry_id.to_string();
        let path = root.join(REGIONAL).join(&name);
        let original = fs::read_to_string(&path).unwrap();
        for changed in [
            "{".into(),
            " ".repeat(MAX_BYTES as usize + 1),
            format!("{original} "),
            original.replace("Account", "Changed"),
            original.replacen('{', "{\"unknown\":0,", 1),
        ] {
            fs::write(&path, changed).unwrap();
            assert!(open(&root).is_err());
        }
        fs::write(&path, original).unwrap();
        let unexpected = root.join(REGIONAL).join("unexpected");
        fs::rename(&path, &unexpected).unwrap();
        assert!(open(&root).is_err());
        let external = root.join("external");
        fs::rename(&unexpected, &external).unwrap();
        symlink(&external, &path).unwrap();
        assert!(open(&root).is_err());
        fs::remove_file(&path).unwrap();
        let misplaced = root.join(ORGANIZATION).join(&name);
        fs::rename(&external, &misplaced).unwrap();
        assert!(open(&root).is_err());
        fs::rename(&misplaced, &path).unwrap();
        fs::create_dir(&unexpected).unwrap();
        assert!(open(&root).is_err());
        fs::remove_dir(&unexpected).unwrap();
        for name in [REGIONAL, ORGANIZATION] {
            let store = root.join(name);
            fs::rename(&store, &external).unwrap();
            symlink(&external, &store).unwrap();
            assert!(open(&root).is_err());
            fs::remove_file(&store).unwrap();
            fs::rename(&external, &store).unwrap();
        }
        assert_eq!(open(&root).unwrap().read_all().unwrap(), [removal()]);
        fs::remove_file(&path).unwrap();
        assert!(ledger.read_all().is_err());
        assert!(ledger.append_locked(&binding()).is_err());
    }

    #[test]
    fn membership_files_are_pinned_and_cannot_hide_a_history_gap() {
        let dir = directories();
        let root = dir.path().canonicalize().unwrap();
        let ledger = provision(&root);
        ledger.append_locked(&removal()).unwrap();
        let entry = |sequence, status| IdentityLedgerEntry {
            entry_id: Uuid::from_u128(10 + u128::from(sequence)),
            revocation: IdentityRevocation::RegionalMember {
                tenant: TENANT,
                actor: ActorId(HISTORY),
                tenure: Uuid::from_u128(20 + u128::from(sequence)),
                status,
                sequence,
            },
            ..removal()
        };
        let first = entry(1, MemberStatus::Suspended);
        let next = entry(2, MemberStatus::Removed);
        assert!(ledger
            .append_locked(&entry(1, MemberStatus::Active))
            .is_err());
        assert!(ledger.append_locked(&next).is_err());
        assert!(ledger
            .append_locked(&IdentityLedgerEntry {
                region: HomeRegion::Us,
                ..first.clone()
            })
            .is_err());
        let mut foreign = first.clone();
        if let IdentityRevocation::RegionalMember { tenant, .. } = &mut foreign.revocation {
            *tenant = TenantId(HISTORY);
        }
        assert!(ledger.append_locked(&foreign).is_err());
        ledger.append_locked(&first).unwrap();
        ledger.append_locked(&next).unwrap();
        assert_eq!(
            open(&root).unwrap().read_all().unwrap(),
            [removal(), first.clone(), next]
        );
        let path = root.join(REGIONAL).join(first.entry_id.to_string());
        let bytes = fs::read_to_string(&path).unwrap();
        fs::write(&path, bytes.replace("suspended", "removed")).unwrap();
        assert!(open(&root).is_err());
        fs::remove_file(&path).unwrap();
        assert!(open(&root).is_err());
        let other = directories();
        let target = other.path().canonicalize().unwrap();
        SingleTenantBindingLedger::provision(&target, KSA, QA, TENANT, TENANT.0).unwrap();
        fs::write(
            target.join(REGIONAL).join(first.entry_id.to_string()),
            bytes,
        )
        .unwrap();
        assert!(SingleTenantBindingLedger::open(&target, KSA, QA, TENANT, TENANT.0).is_err());
    }

    #[test]
    fn provisioning_never_adopts_preexisting_tenant_files() {
        let dir = directories();
        let root = dir.path().canonicalize().unwrap();
        let legacy = FileIdentityLedger::new(KSA, TENANT, root.join(ORGANIZATION));
        legacy.append_locked(&binding()).unwrap();
        assert!(SingleTenantBindingLedger::provision(&root, KSA, QA, TENANT, HISTORY).is_err());
        assert!(!root.join(REGIONAL).join(MANIFEST).exists());
        assert_eq!(legacy.read_all().unwrap(), [binding()]);
    }

    #[test]
    fn two_handles_cannot_claim_one_id_in_different_directories() {
        let dir = directories();
        let root = dir.path().canonicalize().unwrap();
        let first = provision(&root);
        let second = open(&root).unwrap();
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let a = scope.spawn(|| {
                start.wait();
                first.append_locked(&binding())
            });
            start.wait();
            let b = second.append_locked(&removal());
            assert_ne!(a.join().unwrap().is_ok(), b.is_ok());
        });
        let entries = open(&root).unwrap().read_all().unwrap();
        assert_eq!(entries.len(), 1);
        // Simulate a writer ignoring the lock. Even a cold open must reject both.
        let other = if entries[0] == binding() {
            removal()
        } else {
            binding()
        };
        let (store, bytes) = first.encode(&other).unwrap();
        fs::write(store.join(other.entry_id.to_string()), bytes).unwrap();
        assert!(open(&root).is_err() && second.read_all().is_err());
    }
}

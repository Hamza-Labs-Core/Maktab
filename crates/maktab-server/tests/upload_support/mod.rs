//! Upload quarantine harness: the regional storage world plus in-memory upload, quota and
//! audit stores, a local checkpoint signer, a write-once archive and scripted scanner and
//! sandbox doubles. Nothing here contacts a network or runs a real parser.

#![allow(dead_code)]

use crate::storage_support::{id, World};
use maktab_crypto::{sha256, OsRandom, SecretBytes, SecureRandom};
use maktab_protocol::audit::{AuditEventCode, AuditOutcome, Checkpoint};
use maktab_protocol::auth::AuthEnvironment;
use maktab_protocol::objects::Purpose;
use maktab_protocol::upload::{
    CreateUploadRequest, Engine, UploadId, UploadStatus, Usage, MAX_JOB_PROCESSES,
    MAX_JOB_SCRATCH_BYTES,
};
use maktab_protocol::{EncryptionMode, HomeRegion, ObjectId, TenantId, WorkspaceId};
use maktab_server::audit::{
    verify, AuditChain, AuditStore, Checkpointer, InMemoryAuditStore, InMemoryWormArchive,
    KeyHistory, LocalCheckpointSigner, VerifyInput, VerifyReport, WormArchive,
};
use maktab_server::authz::RequestScope;
use maktab_server::clock::Clock;
use maktab_server::middleware::limits::{InMemoryQuotaStore, Limiter};
use maktab_server::storage::store::StorageStore;
use maktab_server::upload::{
    InMemoryUploadStore, QuarantineService, UploadError, UploadRow, UploadStore,
};
use maktab_server::worker::budgets::{
    Sandbox, SandboxExit, SandboxPolicy, SandboxReport, ScanResult, Scanner,
};
use maktab_server::worker::supervisor::Supervisor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Scripted offline scanner. It records how often it ran and never looks at the bytes.
pub struct FakeScanner {
    region: HomeRegion,
    result: Mutex<ScanResult>,
    outages: AtomicUsize,
    calls: AtomicUsize,
}

impl FakeScanner {
    pub fn new(region: HomeRegion) -> Self {
        Self {
            region,
            result: Mutex::new(ScanResult::Clean),
            outages: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
        }
    }

    pub fn set(&self, result: ScanResult) {
        *self.result.lock().unwrap() = result;
    }

    /// The next `count` scans report that the scanner could not run.
    pub fn fail_next(&self, count: usize) {
        self.outages.store(count, Ordering::SeqCst);
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Scanner for FakeScanner {
    fn region(&self) -> HomeRegion {
        self.region
    }

    fn scan(&self, _bytes: &[u8]) -> ScanResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        // Take one pending outage, if any is left.
        let mut left = self.outages.load(Ordering::SeqCst);
        while left > 0 {
            let taken =
                self.outages
                    .compare_exchange(left, left - 1, Ordering::SeqCst, Ordering::SeqCst);
            match taken {
                Ok(_) => return ScanResult::Unavailable,
                Err(current) => left = current,
            }
        }
        *self.result.lock().unwrap()
    }
}

type Hook = Box<dyn Fn() + Send + Sync>;

/// Scripted sandbox. It returns the configured typed report and records the policy and
/// the bytes it was handed.
pub struct FakeSandbox {
    region: HomeRegion,
    report: Mutex<SandboxReport>,
    calls: AtomicUsize,
    policies: Mutex<Vec<SandboxPolicy>>,
    seen: Mutex<Vec<u8>>,
    hook: Mutex<Option<Hook>>,
}

pub fn clean_report() -> SandboxReport {
    SandboxReport {
        exit: SandboxExit::Completed,
        usage: Usage::default(),
    }
}

impl FakeSandbox {
    pub fn new(region: HomeRegion) -> Self {
        Self {
            region,
            report: Mutex::new(clean_report()),
            calls: AtomicUsize::new(0),
            policies: Mutex::new(Vec::new()),
            seen: Mutex::new(Vec::new()),
            hook: Mutex::new(None),
        }
    }

    pub fn set(&self, report: SandboxReport) {
        *self.report.lock().unwrap() = report;
    }

    pub fn exit(&self, exit: SandboxExit) {
        self.set(SandboxReport {
            exit,
            usage: Usage::default(),
        });
    }

    /// Run `hook` in the middle of every validation, as a concurrent change would.
    pub fn during(&self, hook: impl Fn() + Send + Sync + 'static) {
        *self.hook.lock().unwrap() = Some(Box::new(hook));
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    pub fn policies(&self) -> Vec<SandboxPolicy> {
        self.policies.lock().unwrap().clone()
    }

    /// The bytes of the most recent validation.
    pub fn seen(&self) -> Vec<u8> {
        self.seen.lock().unwrap().clone()
    }
}

impl Sandbox for FakeSandbox {
    fn region(&self) -> HomeRegion {
        self.region
    }

    fn validate(&self, policy: &SandboxPolicy, bytes: &[u8]) -> SandboxReport {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.policies.lock().unwrap().push(*policy);
        *self.seen.lock().unwrap() = bytes.to_vec();
        if let Some(hook) = self.hook.lock().unwrap().as_ref() {
            hook();
        }
        *self.report.lock().unwrap()
    }
}

/// Smallest accepted file of `engine`, padded to `len` bytes.
pub fn body(engine: Engine, len: usize) -> Vec<u8> {
    let magic: &[u8] = match engine {
        Engine::Wathaeq => b"%PDF-1.7\n",
        _ => b"PK\x03\x04",
    };
    let mut bytes = magic.to_vec();
    bytes.resize(len.max(magic.len()), 0x20);
    bytes
}

/// Usage exactly at every service and engine ceiling. The input length is measured by
/// the supervisor and is not part of the child's report.
pub fn ceiling(engine: Engine) -> Usage {
    let limits = engine.limits();
    let budget = engine.budget();
    Usage {
        input_bytes: 0,
        expanded_bytes: budget.expanded_bytes,
        cpu_ms: u64::from(budget.cpu_ms),
        wall_ms: u64::from(budget.wall_ms),
        rss_bytes: budget.rss_bytes,
        output_bytes: budget.output_bytes,
        processes: u64::from(MAX_JOB_PROCESSES),
        scratch_bytes: MAX_JOB_SCRATCH_BYTES,
        entries: limits.entries,
        entry_bytes: limits.entry_bytes,
        ratio: limits.ratio,
        xml_bytes: limits.xml_bytes,
        xml_nodes: limits.xml_nodes,
        depth: limits.depth,
        units: limits.units,
        items: limits.items,
        pixels: limits.pixels,
        render_pixels: limits.render_pixels,
        points: limits.points,
        materialized_bytes: limits.materialized_bytes,
    }
}

/// One regional deployment with the whole upload pipeline.
pub struct Pipeline {
    pub world: World,
    pub uploads: Arc<InMemoryUploadStore>,
    pub quota: Arc<InMemoryQuotaStore>,
    pub audit_store: Arc<InMemoryAuditStore>,
    pub archive: Arc<InMemoryWormArchive>,
    pub signer: Arc<LocalCheckpointSigner>,
    pub audit: AuditChain,
    pub checkpointer: Checkpointer,
    pub keys: KeyHistory,
    pub limiter: Limiter,
    pub service: QuarantineService,
    pub supervisor: Supervisor,
    pub scanner: Arc<FakeScanner>,
    pub sandbox: Arc<FakeSandbox>,
    root: SecretBytes,
}

impl Pipeline {
    pub fn new(region: HomeRegion) -> Self {
        Self::with_store(region, |uploads| uploads)
    }

    /// A deployment whose services see the upload tables through `wrap`.
    pub fn with_store(
        region: HomeRegion,
        wrap: impl FnOnce(Arc<dyn UploadStore>) -> Arc<dyn UploadStore>,
    ) -> Self {
        let world = World::new(region);
        let clock: Arc<dyn Clock> = world.clock.clone();
        let uploads = Arc::new(InMemoryUploadStore::new());
        let inner: Arc<dyn UploadStore> = uploads.clone();
        let store = wrap(inner);
        let quota = Arc::new(InMemoryQuotaStore::new());
        let audit_store = Arc::new(InMemoryAuditStore::new());
        let archive = Arc::new(InMemoryWormArchive::new(region));
        let seed: [u8; 32] = maktab_crypto::random_array(&OsRandom).unwrap();
        let signer = Arc::new(LocalCheckpointSigner::new(region, "audit-test", &seed));
        let audit = AuditChain::new(region, audit_store.clone(), clock.clone());
        let checkpointer = Checkpointer::new(
            region,
            AuthEnvironment::Qa,
            audit_store.clone(),
            archive.clone(),
            signer.clone(),
            clock.clone(),
        )
        .unwrap();
        let mut keys = KeyHistory::new();
        keys.rotate("local/audit-test", signer.public_key(), 0);
        let root = SecretBytes::new(OsRandom.generate(32).unwrap());
        let limiter = Limiter::new(region, quota.clone(), clock, &root, 1).unwrap();
        let scanner = Arc::new(FakeScanner::new(region));
        let sandbox = Arc::new(FakeSandbox::new(region));
        let service = QuarantineService::new(
            world.drive.clone(),
            store.clone(),
            limiter.clone(),
            audit.clone(),
        );
        let supervisor = Supervisor::new(
            world.drive.clone(),
            store,
            limiter.clone(),
            audit.clone(),
            scanner.clone(),
            sandbox.clone(),
        )
        .unwrap();
        Self {
            world,
            uploads,
            quota,
            audit_store,
            archive,
            signer,
            audit,
            checkpointer,
            keys,
            limiter,
            service,
            supervisor,
            scanner,
            sandbox,
            root,
        }
    }

    pub fn region(&self) -> HomeRegion {
        self.world.region
    }

    /// Another replica's limiter over the same regional quota store and source key.
    pub fn replica_limiter(&self) -> Limiter {
        self.limiter_with(self.world.clock.clone(), 1)
    }

    /// A limiter over the same quota store with its own clock and source-key epoch.
    pub fn limiter_with(&self, clock: Arc<dyn Clock>, key_epoch: u64) -> Limiter {
        Limiter::new(
            self.region(),
            self.quota.clone(),
            clock,
            &self.root,
            key_epoch,
        )
        .unwrap()
    }

    /// Sign and archive every due checkpoint.
    pub fn tick(&self) {
        self.checkpointer.tick().unwrap();
    }

    /// Let `secs` pass with the checkpointer running, so audit chains stay anchored.
    pub fn advance(&self, secs: u64) {
        let mut left = secs;
        while left > 0 {
            let step = left.min(60);
            self.world.clock.advance(step);
            self.tick();
            left -= step;
        }
    }

    pub fn new_object(&self, scope: &RequestScope, workspace: WorkspaceId) -> ObjectId {
        self.world
            .create(scope, workspace, EncryptionMode::Standard, None)
    }

    /// Reserve an upload with a fresh idempotency key.
    pub fn reserve(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        engine: Engine,
        bytes: u64,
        version: u64,
    ) -> Result<UploadStatus, UploadError> {
        let request = CreateUploadRequest {
            object_id: object,
            engine,
            expected_bytes: bytes,
            version,
        };
        self.service
            .reserve(scope, workspace, &id().to_string(), &request)
    }

    /// Send `content` with a matching length header and digest.
    pub fn send(
        &self,
        scope: &RequestScope,
        upload: UploadId,
        content: &[u8],
    ) -> Result<UploadStatus, UploadError> {
        self.service.receive(
            scope,
            upload,
            Some(content.len() as u64),
            &sha256(content),
            [content],
        )
    }

    /// Reserve and send: the upload is quarantined when this returns.
    pub fn upload(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        engine: Engine,
        content: &[u8],
        version: u64,
    ) -> UploadId {
        let reserved = self
            .reserve(
                scope,
                workspace,
                object,
                engine,
                content.len() as u64,
                version,
            )
            .unwrap();
        self.send(scope, reserved.upload_id, content).unwrap();
        reserved.upload_id
    }

    pub fn row(&self, scope: &RequestScope, upload: UploadId) -> UploadRow {
        self.uploads
            .get(&World::tx(scope), upload)
            .unwrap()
            .unwrap()
    }

    /// Whether a published original version exists.
    pub fn has_version(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        version: u64,
    ) -> bool {
        let wanted = World::object_scope(scope, workspace, object, version, Purpose::Original);
        self.world
            .store
            .version(&World::tx(scope), &wanted)
            .unwrap()
            .is_some()
    }

    /// Event and outcome codes of a tenant's audit chain, in sequence order.
    pub fn events(&self, tenant: TenantId) -> Vec<(AuditEventCode, AuditOutcome)> {
        self.audit_store
            .entries(self.region(), tenant, 0, usize::MAX)
            .unwrap()
            .iter()
            .map(|entry| (entry.record.event, entry.record.outcome))
            .collect()
    }

    /// Checkpoint rows of one chain, as stored in the regional database.
    pub fn audit_store_checkpoints(&self, tenant: TenantId) -> Vec<Checkpoint> {
        self.audit_store.checkpoints(self.region(), tenant).unwrap()
    }

    /// Independent verification of one chain against the archive and the key history.
    pub fn verify(&self, tenant: TenantId) -> VerifyReport {
        self.verify_with(tenant, &self.audit_store)
    }

    pub fn verify_with(&self, tenant: TenantId, store: &InMemoryAuditStore) -> VerifyReport {
        let region = self.region();
        let entries = store.entries(region, tenant, 0, usize::MAX).unwrap();
        let checkpoints = store.checkpoints(region, tenant).unwrap();
        let archive = self.archive.segments(region, tenant).unwrap();
        verify(&VerifyInput {
            region,
            tenant,
            entries: &entries,
            head: store.head(region, tenant).unwrap(),
            checkpoints: &checkpoints,
            archive: &archive,
            keys: &self.keys,
            now_ms: self.world.clock.now_ms(),
        })
    }
}

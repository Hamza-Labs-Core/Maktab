//! A new test process for every authority operation, including each read.
//! The client retains only a separate temporary directory and a fault selector.
//! No database URL, ledger paths or inherited environment enter the child.
use super::*;
use maktab_crypto::sha256;
use maktab_server::auth::inventory::{
    AtomicInventoryStorage, CurrentInventory, DurableInventories, HistoryInventory, HistoryKind,
    InventoryScope, InventoryState, InventoryStore, InventoryUpdate, InventoryWriter,
    TrustedInventories,
};
use maktab_server::clock::ManualClock;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tempfile::NamedTempFile;

const DENIED: StoreError = StoreError::Unavailable;
const RESPONSE: &str = "MAKTAB_TEST_AUTHORITY_RESPONSE";
const INTERRUPTED: i32 = 73;
pub(super) const AT: UnixTime = UnixTime(support::START_TIME);

// One tenant and one workspace per disposable authority. Deliberately route
// foreign requests of the same kind to the same slot to exercise scope checks.
fn slot(scope: InventoryScope) -> &'static str {
    match scope.kind {
        HistoryKind::Identity => "identity",
        HistoryKind::DriveMembership(_) => "drive",
    }
}

struct Disk;

impl Disk {
    fn persist(
        scope: InventoryScope,
        state: &InventoryState,
        create: bool,
    ) -> Result<(), StoreError> {
        let mut tmp = NamedTempFile::new_in(".").map_err(|_| DENIED)?;
        let bytes = serde_json::to_vec(state).unwrap();
        tmp.write_all(&sha256(&bytes)).map_err(|_| DENIED)?;
        tmp.write_all(&bytes).map_err(|_| DENIED)?;
        tmp.as_file().sync_all().map_err(|_| DENIED)?;
        if create {
            tmp.persist_noclobber(slot(scope)).map_err(|_| DENIED)?;
        } else {
            tmp.persist(slot(scope)).map_err(|_| DENIED)?;
        }
        File::open(".")
            .and_then(|dir| dir.sync_all())
            .map_err(|_| DENIED)
    }

    fn load(scope: InventoryScope) -> Result<InventoryState, StoreError> {
        let data = fs::read(slot(scope)).map_err(|_| DENIED)?;
        let bytes = data.get(32..).ok_or(DENIED)?;
        if data[..32] != sha256(bytes) {
            return Err(DENIED);
        }
        serde_json::from_slice(bytes).map_err(|_| DENIED)
    }

    fn lock() -> File {
        let dir = File::open(".").unwrap();
        dir.lock().unwrap();
        dir
    }
}

impl AtomicInventoryStorage for Disk {
    fn read(&self, scope: InventoryScope) -> Result<InventoryState, StoreError> {
        let _lock = Self::lock();
        Self::load(scope)
    }

    fn compare_exchange(
        &self,
        scope: InventoryScope,
        expected: &InventoryState,
        replacement: &InventoryState,
    ) -> Result<(), StoreError> {
        let _lock = Self::lock();
        if Self::load(scope)? != *expected {
            return Err(DENIED);
        }
        Self::persist(scope, replacement, false)
    }
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(super) enum Stop {
    Never,
    AfterReserve,
    AfterSync,
    AfterPublish,
}

#[derive(Serialize, Deserialize)]
enum Request {
    Authorize(InventoryScope, Uuid),
    Current(InventoryScope),
    Write {
        previous: Option<Box<HistoryInventory>>,
        next: Box<HistoryInventory>,
        publish: bool,
    },
}

fn execute(
    request: Request,
    stop: Stop,
    now: UnixTime,
) -> Result<Option<CurrentInventory>, StoreError> {
    let store = DurableInventories::new(Disk, Arc::new(ManualClock::new(now)), 600);
    match request {
        Request::Authorize(scope, id) => {
            let _lock = Disk::lock();
            Disk::persist(scope, &InventoryState::authorized(scope, id)?, true)?;
        }
        Request::Current(scope) => return store.current(scope),
        Request::Write {
            previous,
            next,
            publish,
        } => {
            let update = InventoryUpdate::for_test(previous.as_deref(), &next);
            if publish {
                // The writer calls publish only after file and directory sync.
                if stop == Stop::AfterSync {
                    std::process::exit(INTERRUPTED);
                }
                store.publish(&update)?;
                if stop == Stop::AfterPublish {
                    std::process::exit(INTERRUPTED);
                }
            } else {
                store.reserve(&update)?;
                if stop == Stop::AfterReserve {
                    std::process::exit(INTERRUPTED);
                }
            }
        }
    }
    Ok(None)
}

#[test]
fn one_request() {
    let Some(path) = std::env::var_os(RESPONSE) else {
        return;
    };
    let (request, stop, now) = serde_json::from_reader(std::io::stdin()).unwrap();
    let result = execute(request, stop, now).map_err(|_| ());
    serde_json::to_writer(File::create(path).unwrap(), &result).unwrap();
}

#[derive(Clone)]
pub(super) struct Authority {
    root: PathBuf,
    pub stop: Stop,
    pub now: UnixTime,
}

impl Authority {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.canonicalize().unwrap(),
            stop: Stop::Never,
            now: AT,
        }
    }

    pub fn authorize(&self, scope: InventoryScope, id: Uuid) -> Result<(), StoreError> {
        self.call(Request::Authorize(scope, id)).map(|_| ())
    }

    pub fn writer(&self) -> InventoryWriter {
        InventoryWriter::new(
            AuthEnvironment::Qa,
            Arc::new(self.clone()),
            Arc::new(ManualClock::new(self.now)),
        )
    }

    fn call(&self, request: Request) -> Result<Option<CurrentInventory>, StoreError> {
        let response = NamedTempFile::new().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "authority::one_request"])
            .env_clear()
            .env(RESPONSE, response.path())
            .current_dir(&self.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        serde_json::to_writer(child.stdin.take().unwrap(), &(request, self.stop, self.now))
            .unwrap();
        let status = child.wait().unwrap();
        if status.code() == Some(INTERRUPTED) {
            assert!(self.stop != Stop::Never);
            return Err(DENIED);
        }
        assert!(status.success(), "authority exited with {status}");
        let reply: Result<Option<CurrentInventory>, ()> =
            serde_json::from_reader(response.as_file()).unwrap();
        reply.map_err(|_| DENIED)
    }

    fn write(&self, update: &InventoryUpdate<'_>, publish: bool) -> Result<(), StoreError> {
        self.call(Request::Write {
            previous: update.previous.cloned().map(Box::new),
            next: Box::new(update.next.clone()),
            publish,
        })
        .map(|_| ())
    }
}

impl TrustedInventories for Authority {
    fn current(&self, scope: InventoryScope) -> Result<Option<CurrentInventory>, StoreError> {
        self.call(Request::Current(scope))
    }
}

impl InventoryStore for Authority {
    fn reserve(&self, update: &InventoryUpdate<'_>) -> Result<(), StoreError> {
        self.write(update, false)
    }
    fn publish(&self, update: &InventoryUpdate<'_>) -> Result<(), StoreError> {
        self.write(update, true)
    }
}

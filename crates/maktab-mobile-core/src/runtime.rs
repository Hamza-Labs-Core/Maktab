//! The process-wide side of the bridge: one runtime for the app, which opens documents, makes
//! scans and keeps the memory and the diagnostics of all of them.

use crate::budget::{BudgetReport, MemoryGovernor};
use crate::demo::{self, EngineKind, SampleDocument};
use crate::error::{guard, lock, MobileError};
use crate::log::{self, EncryptedLog, LogScope};
use crate::pixels;
use crate::scanner::{append_file, ScanWriter};
use crate::session::{Environment, MobileSession, Opening, RenderGate, StagedFile, Vault};
use crate::sign::SignedTrustList;
use crate::source::{self, new_staging_id, DocumentSource};
use crate::text_window::{self, BoundaryCheck, TextChange};
use crate::tiles::TileCache;
use maktab_crypto::kdf::hkdf_sha256;
use maktab_protocol::mobile::{
    pin_document_host, region_from_code, MemoryPool, MemoryProfile, MIB, PIXEL_ABI_VERSION,
};
use maktab_protocol::ActorId;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use uuid::Uuid;
use zeroize::Zeroizing;

/// How long a scan waits for the screen to give its tiles back.
const EVICTION_WAIT: Duration = Duration::from_millis(500);

/// What the host knows when the app starts.
#[derive(Clone, uniffi::Record)]
pub struct RuntimeConfig {
    /// Private folder for copies of opened, shared and exported files, not in any backup.
    pub staging_dir: String,
    /// Private folder for journals and diagnostics, not in any backup.
    pub state_dir: String,
    /// 32 random bytes from the Keychain or the Keystore. Without them documents can be read
    /// but not changed, and nothing is recorded.
    pub device_key: Option<Vec<u8>>,
    pub low_memory: bool,
    /// Code of the home region, such as `me-ksa`.
    pub region: String,
    /// UUID of the signed-in account.
    pub account_id: Option<String>,
    /// Public key that signs the trust lists of the region.
    pub trust_list_key: Option<Vec<u8>>,
}

/// How urgently the system wants memory back.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum TrimLevel {
    /// The app is not on the screen.
    Background,
    /// The system is about to end processes.
    Critical,
}

/// One process, one runtime.
#[derive(uniffi::Object)]
pub struct MobileRuntime {
    env: Arc<Environment>,
    sessions: Mutex<Vec<Weak<MobileSession>>>,
    log: Option<Arc<EncryptedLog>>,
    trust_list_key: Option<Vec<u8>>,
}

impl std::fmt::Debug for MobileRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MobileRuntime").finish_non_exhaustive()
    }
}

#[uniffi::export]
impl MobileRuntime {
    #[uniffi::constructor]
    pub fn new(config: RuntimeConfig) -> Result<Arc<Self>, MobileError> {
        quiet_panics();
        guard("runtime.new", || {
            let io = |error: std::io::Error| MobileError::from_io(&error);
            let staging = PathBuf::from(config.staging_dir);
            let state = PathBuf::from(config.state_dir);
            if !staging.is_absolute() || !state.is_absolute() {
                return Err(MobileError::Unsupported);
            }
            std::fs::create_dir_all(&staging).map_err(io)?;
            std::fs::create_dir_all(&state).map_err(io)?;
            let region = region_from_code(&config.region).ok_or(MobileError::Unsupported)?;
            let account = match &config.account_id {
                Some(id) => Uuid::parse_str(id).map_err(|_| MobileError::Unsupported)?,
                // Edits made before the first sign-in belong to this device.
                None => Uuid::nil(),
            };
            let mut vault = None;
            let mut log = None;
            if let Some(key) = config.device_key.map(Zeroizing::new) {
                if key.len() != 32 {
                    return Err(MobileError::KeyLocked);
                }
                // The key is random in every bit, so it needs no salt. The names keep what is
                // made from it apart.
                let derive = |use_for: &str| {
                    let info = format!("maktab.mobile.device.v1.{use_for}");
                    let mut own = Zeroizing::new([0u8; 32]);
                    match hkdf_sha256(&key, &[], info.as_bytes(), own.as_mut_slice()) {
                        Ok(()) => Ok(own),
                        Err(_) => Err(MobileError::Internal),
                    }
                };
                vault = Some(Vault {
                    journals: state.join("journals"),
                    journal_key: derive("journal")?,
                    name_key: derive("names")?,
                });
                let log_key = derive("log")?;
                // Diagnostics are never a reason not to start.
                log = EncryptedLog::open(&state.join("log"), &log_key, LogScope::Host).ok();
            }
            log::install(log.clone());
            sweep(&staging);
            tracing::info!(
                name: "runtime.start",
                region = region.as_str(),
                profile = if config.low_memory { "low_memory" } else { "normal" },
            );
            Ok(Arc::new(Self {
                env: Arc::new(Environment {
                    governor: MemoryGovernor::new(MemoryProfile::Viewer),
                    cache: TileCache::default(),
                    gate: RenderGate::default(),
                    staging,
                    vault,
                    low_memory: config.low_memory,
                    account: Mutex::new(ActorId(account)),
                    region,
                    trust: Mutex::new(None),
                }),
                sessions: Mutex::default(),
                log,
                trust_list_key: config
                    .trust_list_key
                    .or_else(|| crate::sign::regional_pin(region)),
            }))
        })
    }

    /// The documents inside the app, one for each engine.
    pub fn samples(&self, arabic: bool) -> Vec<SampleDocument> {
        EngineKind::ALL
            .into_iter()
            .map(|engine| demo::describe(engine, arabic))
            .collect()
    }

    /// Open a document. It reads and parses, so call it from a background thread.
    /// `document_id` is the UUID the server knows the document by, if it knows it.
    pub fn open_document(
        &self,
        source: DocumentSource,
        document_id: Option<String>,
    ) -> Result<Arc<MobileSession>, MobileError> {
        guard("mobile.open", || {
            let span = tracing::info_span!(
                "mobile.open",
                session = tracing::field::Empty,
                outcome = tracing::field::Empty,
            );
            let _entered = span.enter();
            let opened = document_id
                .map(|id| Uuid::parse_str(&id).map_err(|_| MobileError::Unsupported))
                .transpose()
                .and_then(|document_id| {
                    MobileSession::open(Opening {
                        env: Arc::clone(&self.env),
                        source,
                        document_id,
                    })
                });
            match &opened {
                Ok(session) => {
                    span.record("outcome", "opened")
                        .record("session", session.id());
                    let mut sessions = lock(&self.sessions);
                    sessions.retain(|session| session.strong_count() > 0);
                    sessions.push(Arc::downgrade(session));
                }
                Err(error) => {
                    span.record("outcome", error.as_str());
                }
            }
            opened
        })
    }

    /// A free name in the staging folder. The host writes `<name>.part` and renames it when
    /// everything is written, so half a copy is never opened.
    pub fn new_staged_name(&self) -> Result<String, MobileError> {
        new_staging_id()
    }

    /// Remove a staged copy that is not needed any more.
    pub fn discard_staged(&self, id: String) -> Result<(), MobileError> {
        guard("staged.discard", || {
            let path = source::staged_path(&self.env.staging, &id)?;
            std::fs::remove_file(path).map_err(|e| MobileError::from_io(&e))
        })
    }

    pub fn budget(&self) -> BudgetReport {
        self.env.governor.report()
    }

    /// The system asked for memory.
    pub fn trim_memory(&self, level: TrimLevel) {
        let dropped = self.env.cache.retain(|_| false);
        tracing::info!(
            name: "budget.trim",
            count = dropped as u64,
            reason = match level {
                TrimLevel::Background => "background",
                TrimLevel::Critical => "critical",
            },
        );
        if level == TrimLevel::Critical {
            for session in self.open_sessions() {
                session.drop_waiting_tiles();
                session.trim_memory();
            }
        }
        if let Some(log) = &self.log {
            log.flush();
        }
    }

    /// Start a scan. The memory of the viewer becomes memory for pictures, so every tile must
    /// be given back first, and large documents closed. While it runs, nothing is drawn.
    pub fn begin_scan(&self) -> Result<Arc<ScanSession>, MobileError> {
        guard("scan.begin", || {
            for session in self.open_sessions() {
                session.drop_waiting_tiles();
            }
            let until = Instant::now() + EVICTION_WAIT;
            loop {
                self.env.cache.retain(|_| false);
                match self.env.governor.switch(MemoryProfile::Scanner) {
                    Ok(()) => break,
                    Err(error) if Instant::now() >= until => return Err(error),
                    // The screen still reads some tiles.
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
            let writer = match ScanWriter::begin(&self.env.staging) {
                Ok(writer) => writer,
                Err(error) => {
                    self.env.governor.switch(MemoryProfile::Viewer)?;
                    return Err(error);
                }
            };
            Ok(Arc::new(ScanSession {
                env: Arc::clone(&self.env),
                writer: Mutex::new(Some(writer)),
            }))
        })
    }

    /// A PDF from staged JPEG files, in this order.
    pub fn export_camera_pdf(&self, pages: Vec<String>) -> Result<StagedFile, MobileError> {
        let scan = self.begin_scan()?;
        for page in pages {
            scan.append_page(page)?;
        }
        scan.finish()
    }

    /// New sessions use the new account. Existing journal scopes are immutable.
    #[tracing::instrument(skip_all)]
    pub fn select_account(&self, account_id: Option<String>) -> Result<(), MobileError> {
        let id = account_id
            .map(|value| Uuid::parse_str(&value).map_err(|_| MobileError::Unsupported))
            .transpose()?
            .unwrap_or_else(Uuid::nil);
        *lock(&self.env.account) = ActorId(id);
        Ok(())
    }

    #[tracing::instrument(skip_all)]
    pub fn load_trust_list(&self, body: Vec<u8>, now_unix: u64) -> Result<(), MobileError> {
        if body.len() > 2 * 1024 * 1024 {
            return Err(MobileError::BudgetExceeded);
        }
        let list: SignedTrustList =
            serde_json::from_slice(&body).map_err(|_| MobileError::Unsupported)?;
        if list.issued_unix > now_unix || list.expires_unix <= now_unix {
            return Err(MobileError::Stale);
        }
        self.set_trust_list(list)
    }

    /// Use a new trust list, if the key of the region signed it.
    pub fn set_trust_list(&self, list: SignedTrustList) -> Result<(), MobileError> {
        guard("trust.set", || {
            let key = self.trust_list_key.as_ref().ok_or(MobileError::KeyLocked)?;
            let snapshot = list.open(key)?;
            let mut trust = lock(&self.env.trust);
            if trust
                .as_ref()
                .is_some_and(|known| known.version() > snapshot.version())
            {
                // An old list could bring back a certificate that was withdrawn.
                return Err(MobileError::Stale);
            }
            *trust = Some(snapshot);
            Ok(())
        })
    }

    /// The only host that documents of this account are sent to and fetched from.
    pub fn document_host(&self) -> String {
        self.env.region.hostname().to_owned()
    }

    /// Whether a request for a document may go to `host`. There is no second choice.
    pub fn is_document_host(&self, host: String) -> bool {
        pin_document_host(self.env.region, &host).is_ok()
    }

    /// The diagnostics in readable form, for the person to look at and send if they want to.
    pub fn diagnostics(&self) -> Vec<String> {
        self.log.as_ref().map(|log| log.read()).unwrap_or_default()
    }

    /// Close every document. The host does this before the process ends.
    // Kotlin gives every object a `close` of its own.
    #[uniffi::method(name = "shutdown")]
    pub fn close(&self) {
        for session in self.open_sessions() {
            session.close();
        }
        self.env.cache.retain(|_| false);
        if let Some(log) = &self.log {
            log.flush();
        }
    }
}

impl MobileRuntime {
    fn open_sessions(&self) -> Vec<Arc<MobileSession>> {
        lock(&self.sessions)
            .iter()
            .filter_map(Weak::upgrade)
            .collect()
    }
}

/// Half-written files of a run that ended in the middle.
fn sweep(staging: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(staging) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let half = name
            .to_str()
            .and_then(|name| name.strip_suffix(".part"))
            .is_some_and(source::is_staging_id);
        if half {
            let _gone = std::fs::remove_file(entry.path());
        }
    }
}

/// On a phone a panic message goes to the system log, which other people can read, and it may
/// quote a document. [`crate::error::contain`] records the place without the message.
fn quiet_panics() {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| std::panic::set_hook(Box::new(|_| {})));
    }
}

/// A page that was added to a scan.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ScannedPage {
    /// From 1.
    pub number: u32,
    /// As it is shown, after its orientation.
    pub width: u32,
    pub height: u32,
}

/// A scan in progress. Ending it in any way gives the memory back to the viewer.
#[derive(uniffi::Object)]
pub struct ScanSession {
    env: Arc<Environment>,
    writer: Mutex<Option<ScanWriter>>,
}

impl std::fmt::Debug for ScanSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScanSession").finish_non_exhaustive()
    }
}

#[uniffi::export]
impl ScanSession {
    /// Add the staged JPEG `id` as the next page. A picture that is not a sound JPEG is
    /// refused, and the pages before it stay.
    pub fn append_page(&self, id: String) -> Result<ScannedPage, MobileError> {
        guard("scan.append", || {
            let path = source::staged_path(&self.env.staging, &id)?;
            let _io = self.env.governor.reserve(MemoryPool::Io, MIB)?;
            let mut writer = lock(&self.writer);
            let writer = writer.as_mut().ok_or(MobileError::Stale)?;
            let added = append_file(writer, &path);
            tracing::info!(
                name: "scan.append",
                pages = writer.page_count() as u64,
                outcome = added.as_ref().map_or_else(|e| e.as_str(), |_| "added"),
            );
            let info = added?;
            let (width, height) = if info.orientation >= 5 {
                (info.height, info.width)
            } else {
                (info.width, info.height)
            };
            Ok(ScannedPage {
                number: writer.page_count() as u32,
                width,
                height,
            })
        })
    }

    /// Finish the PDF. It is a staged file from now on.
    pub fn finish(&self) -> Result<StagedFile, MobileError> {
        guard("scan.finish", || {
            let writer = lock(&self.writer).take().ok_or(MobileError::Stale)?;
            let pages = writer.page_count();
            let id = new_staging_id()?;
            let result = writer.finish(&self.env.staging.join(&id));
            tracing::info!(
                name: "scan.finish",
                pages = pages as u64,
                outcome = result.as_ref().map_or_else(|e| e.as_str(), |_| "finished"),
            );
            self.leave();
            Ok(StagedFile {
                id,
                bytes: result?,
                ink_left_out: 0,
            })
        })
    }

    /// Give the scan up. Nothing of it stays.
    pub fn cancel(&self) {
        let writer = lock(&self.writer).take();
        if writer.is_some() {
            drop(writer);
            self.leave();
        }
    }
}

impl ScanSession {
    fn leave(&self) {
        // The pools of the scanner are smaller than those of the viewer wherever a document
        // could hold something, so this never fails.
        let _back = self.env.governor.switch(MemoryProfile::Viewer);
    }
}

impl Drop for ScanSession {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Must equal the version in `mk_pixels.h` that the host was compiled with.
#[uniffi::export]
pub fn pixel_abi_version() -> u32 {
    PIXEL_ABI_VERSION
}

/// Whether a caret may stand at this UTF-16 position of `text`.
#[uniffi::export]
pub fn check_text_boundary(text: String, utf16: u32) -> BoundaryCheck {
    text_window::check_boundary(&text, utf16)
}

/// The smallest edit from one text to another that tears no letter from its marks.
#[uniffi::export]
pub fn text_change(before: String, after: String) -> Option<TextChange> {
    text_window::minimal_change(&before, &after)
}

/// Tiles that were acquired and not released yet. For leak checks.
#[uniffi::export]
pub fn outstanding_leases() -> u64 {
    pixels::outstanding_leases() as u64
}

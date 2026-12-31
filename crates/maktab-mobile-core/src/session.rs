//! One open document: a worker thread that owns the engine, a queue of tiles and a ring of
//! events.
//!
//! The engines are not thread safe and need not be. Nothing but the worker touches them. Every
//! call of a host either changes the queue under a short lock, or hands the worker a piece of
//! work and waits for its answer, so it belongs on a background thread of the host.

use crate::adapters::{self, BlockEdit, DocumentEngine};
use crate::budget::{MemoryGovernor, Permit};
use crate::collab::{
    mark_of, random_uuid, Layout, OfflineStore, SaveReport, SavedInk, SavedStep, SavedText, Scope,
    StepChange, SyncStep,
};
use crate::demo::EngineKind;
use crate::error::{contain, guard, lock, FailureCode, MobileError};
use crate::ink::{flatten, InkCurve, InkStroke};
use crate::pixels::{self, byte_len, PixelSlab};
use crate::scheduler::{Cancel, Job, JobQueue, Wanted};
use crate::sign::{approval_for, ApprovalRequest, SignatureSummary};
use crate::source::{self, new_staging_id};
use crate::studio::{
    EditHistory, FieldIssue, FormInfo, LayerInfo, SlideObject, StudioCommand, TextLook,
};
use crate::text_window::{self, EditBlock, EditTarget};
use crate::tiles::{
    plan_viewport, tile_edge, tile_rect, CacheKey, PixelRect, Surface, TileCache, TileKey,
};
use maktab_protocol::mobile::{
    MemoryPool, MAX_ACTIVE_RENDERS, MAX_COMPLETIONS, MAX_QUEUED_JOBS, MIB,
};
use maktab_protocol::{ActorId, HomeRegion};
use maktab_sign_pki::{TrustSnapshot, UnixTime};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use uuid::Uuid;
use zeroize::Zeroizing;

/// Memory a render may use besides its tile. Two of them fill the pool.
const SCRATCH_PER_RENDER: u64 = 12 * MIB;
/// Shaping and nested groups recurse. The default of a thread is too small for a page of Word.
const WORKER_STACK: usize = 8 * 1024 * 1024;
/// Longest wait of one poll, so that a host can end its thread.
const MAX_WAIT_MS: u32 = 1_000;
/// Longest stroke in the journal.
const MAX_INK_BYTES: usize = 256 * 1024;
/// Most points of one ink annotation. Every curve gives at least one, and a stroke has fewer
/// curves than this.
const MAX_INK_POINTS: usize = 32_768;
/// Most strokes on one document.
const MAX_STROKES: usize = 4_096;
/// Most edit blocks in one answer.
const MAX_BLOCKS: u32 = 200;
/// Most changes that can be taken back.
const MAX_HISTORY: usize = 100;
/// Longest step in the journal: a command and the texts it was made on.
const MAX_STEP_BYTES: usize = 256 * 1024;

/// Keys and folder of what this device keeps.
pub(crate) struct Vault {
    pub(crate) journals: PathBuf,
    pub(crate) journal_key: Zeroizing<[u8; 32]>,
    pub(crate) name_key: Zeroizing<[u8; 32]>,
}

/// What all sessions of a runtime share.
pub(crate) struct Environment {
    pub(crate) governor: Arc<MemoryGovernor>,
    pub(crate) cache: TileCache,
    pub(crate) gate: RenderGate,
    pub(crate) staging: PathBuf,
    pub(crate) vault: Option<Vault>,
    pub(crate) low_memory: bool,
    pub(crate) account: Mutex<ActorId>,
    pub(crate) region: HomeRegion,
    pub(crate) trust: Mutex<Option<TrustSnapshot>>,
}

impl Environment {
    /// Room for a tile, taken from the tiles that were not looked at for the longest time.
    fn tile_permit(&self, bytes: u64) -> Result<Permit, MobileError> {
        while self.governor.free(MemoryPool::Tiles) < bytes {
            if !self.cache.evict_oldest() {
                break;
            }
        }
        self.governor.reserve(MemoryPool::Tiles, bytes)
    }
}

/// Lets only so many renders run at once in the whole process.
#[derive(Default)]
pub(crate) struct RenderGate {
    active: Mutex<usize>,
    left: Condvar,
}

struct Slot<'a>(&'a RenderGate);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        *lock(&self.0.active) -= 1;
        self.0.left.notify_one();
    }
}

impl RenderGate {
    fn enter(&self, cancel: &AtomicBool) -> Result<Slot<'_>, MobileError> {
        let mut active = lock(&self.active);
        while *active >= MAX_ACTIVE_RENDERS {
            if cancel.load(Ordering::Relaxed) {
                return Err(MobileError::Cancelled);
            }
            // Woken when a render ends. The limit is for a cancel, which wakes nobody.
            active = self
                .left
                .wait_timeout(active, Duration::from_millis(20))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        *active += 1;
        Ok(Slot(self))
    }
}

/// A page, sheet, slide or diagram page for the layout of the host.
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct SurfaceInfo {
    pub width: f64,
    pub height: f64,
    pub rtl: bool,
    pub sheet: bool,
    pub max_zoom_milli: u32,
}

impl From<&Surface> for SurfaceInfo {
    fn from(surface: &Surface) -> Self {
        Self {
            width: surface.width,
            height: surface.height,
            rtl: surface.rtl,
            sheet: surface.sheet,
            max_zoom_milli: surface.max_zoom_milli(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ExportChoice {
    pub suffix: String,
    pub mime: String,
}

fn export_choices(original: maktab_protocol::web::LocalFormat) -> Vec<ExportChoice> {
    use maktab_protocol::web::LocalFormat as F;
    std::iter::once(original)
        .chain(
            [
                F::Odt,
                F::Markdown,
                F::PlainText,
                F::Ods,
                F::Csv,
                F::Tsv,
                F::Odp,
                F::Odg,
                F::Drawio,
                F::Svg,
                F::Vsdx,
            ]
            .into_iter()
            .filter(|f| *f != original && f.engine() == original.engine()),
        )
        .map(|format| ExportChoice {
            suffix: format.extension().into(),
            mime: format
                .mime_type()
                .split(';')
                .next()
                .unwrap_or_default()
                .into(),
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct DocumentInfo {
    pub exports: Vec<ExportChoice>,
    pub engine: EngineKind,
    pub file_extension: String,
    pub surfaces: Vec<SurfaceInfo>,
    /// False while pages are still being laid out.
    pub complete: bool,
    /// Something in the file was left out to stay inside a limit. The reader must be told.
    pub partial: bool,
    pub editable: bool,
    /// The document takes [`StudioCommand`]s.
    pub studio: bool,
    /// Counts the edits. An edit names the revision it was made on.
    pub revision: u64,
}

/// What of a surface is on the screen, in pixels of the zoomed surface.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct Viewport {
    pub surface: u32,
    pub zoom_milli: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// Grows with every movement. Requests of an older one are dropped.
    pub generation: u64,
    /// Also prepare the tiles around the screen.
    pub prefetch: bool,
    /// Tiles the host still shows and does not want again.
    pub held: Vec<TileKey>,
}

/// Where a tile goes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Record)]
pub struct PlannedTile {
    pub tile: TileKey,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ViewportPlan {
    pub tile_edge: u32,
    pub surface_width: u32,
    pub surface_height: u32,
    /// Every tile of the view, the held ones too, the centre first.
    pub tiles: Vec<PlannedTile>,
    /// Tiles that found no place in the queue. Ask again when others have arrived.
    pub omitted: u32,
}

/// What a host hears from its document.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum MobileEvent {
    /// Exchange the ticket for pixels, or discard it. It works once.
    TileReady {
        job_id: u64,
        tile: TileKey,
        generation: u64,
        ticket: u64,
        width: u32,
        height: u32,
        /// Something was left out of this tile.
        partial: bool,
    },
    TileFailed {
        job_id: u64,
        tile: TileKey,
        generation: u64,
        error: FailureCode,
    },
    /// More pages are known, or the content changed. With `redraw`, tiles on the screen show
    /// an old state.
    DocumentChanged {
        revision: u64,
        surfaces: u32,
        complete: bool,
        redraw: bool,
    },
}

/// A change of one paragraph or cell, made when the input method has finished.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct EditRequest {
    pub target: EditTarget,
    pub base_revision: u64,
    pub start_utf16: u32,
    pub end_utf16: u32,
    pub text: String,
    /// It came from an input method that composes, such as an Arabic one with marks.
    pub ime: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct EditReceipt {
    pub revision: u64,
    pub caret_utf16: u32,
    /// The block as it is now.
    pub block: EditBlock,
    pub save: SaveReport,
}

/// The state after a [`StudioCommand`], an undo or a redo.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct StudioReceipt {
    pub revision: u64,
    /// False when the document was like that before.
    pub changed: bool,
    pub history: EditHistory,
    pub save: SaveReport,
}

/// A stroke with the number it is undone by.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct PlacedStroke {
    pub id: String,
    pub surface: u32,
    pub stroke: InkStroke,
}

/// A copy in the staging folder, for the host to hand to the system.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct StagedFile {
    pub id: String,
    pub bytes: u64,
    /// Pen strokes that this format has no place for.
    pub ink_left_out: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Open,
    Closed,
    /// The worker met a defect. Nothing is answered any more.
    Failed,
}

struct Inflight {
    job: Job,
    cancel: Arc<AtomicBool>,
}

struct Ready {
    job: Job,
    result: Result<(u64, u32, u32, bool), FailureCode>,
}

#[derive(Default)]
struct Changed {
    pending: bool,
    redraw: bool,
}

struct State {
    phase: Phase,
    generation: u64,
    revision: u64,
    /// Counts everything that makes old tiles wrong.
    picture: u64,
    surfaces: Vec<Surface>,
    complete: bool,
    partial: bool,
    editable: bool,
    studio: bool,
    queue: JobQueue,
    inflight: Option<Inflight>,
    ring: VecDeque<Ready>,
    changed: Changed,
    commands: VecDeque<Command>,
}

/// A command as the journal keeps it.
#[derive(Serialize, Deserialize)]
struct StudioStep {
    /// The typed texts the command was made on, as they were then.
    texts: Vec<StepText>,
    command: StudioCommand,
}

#[derive(Serialize, Deserialize)]
struct StepText {
    /// Paragraph, or sheet, row and column.
    at: Vec<u32>,
    text: String,
}

impl StepText {
    fn new(target: EditTarget, text: String) -> Self {
        let at = match target {
            EditTarget::Paragraph { block } => vec![block],
            EditTarget::Cell { sheet, row, col } => vec![sheet, row, col],
        };
        Self { at, text }
    }

    fn target(&self) -> Option<EditTarget> {
        match self.at[..] {
            [block] => Some(EditTarget::Paragraph { block }),
            [sheet, row, col] => Some(EditTarget::Cell { sheet, row, col }),
            _ => None,
        }
    }
}

/// A text of the journal as the engine was given it.
struct Seen {
    text: String,
    /// See [`SavedText::base`].
    base: Option<String>,
    /// Mark of the text that the paragraph had from the layout before. `None` on the first one.
    under: Option<String>,
}

/// A change that can be taken back.
enum Past {
    Text(EditTarget),
    Step { id: Uuid, command: StudioCommand },
}

#[derive(Default)]
struct History {
    past: Vec<Past>,
    next: Vec<Past>,
}

impl History {
    fn push(&mut self, done: Past) {
        if self.past.len() >= MAX_HISTORY {
            self.past.remove(0);
        }
        self.past.push(done);
        self.next.clear();
    }

    fn clear(&mut self) {
        self.past.clear();
        self.next.clear();
    }

    fn state(&self) -> EditHistory {
        EditHistory {
            can_undo: !self.past.is_empty(),
            can_redo: !self.next.is_empty(),
        }
    }
}

type Command = Box<dyn FnOnce(&mut Core) + Send>;

struct Shared {
    format: maktab_protocol::web::LocalFormat,
    id: u64,
    kind: EngineKind,
    env: Arc<Environment>,
    state: Mutex<State>,
    work: Condvar,
    events: Condvar,
}

/// Where the opened bytes can be read again.
enum Origin {
    Sample(&'static [u8]),
    Staged(PathBuf),
}

/// Everything that lives on the worker thread.
struct Core {
    shared: Arc<Shared>,
    engine: Box<dyn DocumentEngine>,
    origin: Origin,
    sha256: [u8; 32],
    scope: Scope,
    store: Option<OfflineStore>,
    ink: Vec<(Uuid, u32, InkStroke)>,
    /// The steps of the journal that this engine has seen, in their order.
    steps: Vec<Uuid>,
    /// The reader is told that a saved change is not on the document.
    skipped: bool,
    /// The engine could not be given a step or a text of the journal.
    broken: bool,
    /// Those of `steps` that gave slides other numbers. The last one made the layout that the
    /// document has now.
    slides: Vec<(Uuid, StudioCommand)>,
    /// The texts of the journal that this engine has seen, on every layout that it had.
    seen: HashMap<(Layout, EditTarget), Seen>,
    history: History,
    edited: bool,
    _model: Permit,
}

enum Step {
    Close,
    Command(Command),
    Render(Job, Arc<AtomicBool>),
    Advance,
}

/// What [`MobileSession::open`] needs.
pub(crate) struct Opening {
    pub(crate) env: Arc<Environment>,
    pub(crate) source: source::DocumentSource,
    pub(crate) document_id: Option<Uuid>,
}

/// An open document.
#[derive(uniffi::Object)]
pub struct MobileSession {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for MobileSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MobileSession")
            .field("id", &self.shared.id)
            .field("engine", &self.shared.kind)
            .finish_non_exhaustive()
    }
}

fn next_session() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl MobileSession {
    /// Read, recognise and open a document on a thread of its own.
    pub(crate) fn open(opening: Opening) -> Result<Arc<Self>, MobileError> {
        let Opening {
            env,
            source,
            document_id,
        } = opening;
        let hint = match &source {
            source::DocumentSource::Typed { extension, .. } => extension.to_ascii_lowercase(),
            _ => String::new(),
        };
        let origin = match source {
            source::DocumentSource::Sample { engine, arabic } => {
                Origin::Sample(crate::demo::bytes(engine, arabic))
            }
            source::DocumentSource::Staged { id } | source::DocumentSource::Typed { id, .. } => {
                Origin::Staged(source::staged_path(&env.staging, &id)?)
            }
        };
        let length = match &origin {
            Origin::Sample(bytes) => bytes.len() as u64,
            Origin::Staged(path) => std::fs::metadata(path)
                .map_err(|e| MobileError::from_io(&e))?
                .len(),
        };
        if length > source::MAX_INPUT_BYTES {
            return Err(MobileError::BudgetExceeded);
        }
        // The bytes are read under the smallest permit, and the rest is added when the content
        // has told which engine it needs.
        let reading = env.governor.reserve(MemoryPool::Model, length)?;
        let bytes = match &origin {
            Origin::Sample(bytes) => bytes.to_vec(),
            Origin::Staged(path) => source::read_staged(path, length)?,
        };
        let (kind, format) = source::identify(&bytes, &hint).ok_or(MobileError::Unsupported)?;
        tracing::info!(name:"document.format",format=format.as_str());
        drop(reading);
        let model = env
            .governor
            .reserve(MemoryPool::Model, source::model_cost(kind, length))?;
        let sha256 = crate::sign::sha256(&bytes);
        let document = document_id.unwrap_or_else(|| local_document_id(&env, &sha256));
        let scope = Scope {
            document: maktab_protocol::DocumentId(document),
            account: *lock(&env.account),
            region: env.region,
            source: sha256,
        };
        let shared = Arc::new(Shared {
            id: next_session(),
            format,
            kind,
            env,
            state: Mutex::new(State {
                phase: Phase::Open,
                generation: 0,
                revision: 0,
                picture: 0,
                surfaces: Vec::new(),
                complete: false,
                partial: false,
                editable: false,
                studio: false,
                queue: JobQueue::default(),
                inflight: None,
                ring: VecDeque::with_capacity(MAX_COMPLETIONS),
                changed: Changed::default(),
                commands: VecDeque::new(),
            }),
            work: Condvar::new(),
            events: Condvar::new(),
        });
        let (tell, opened) = mpsc::sync_channel(1);
        let on_worker = Arc::clone(&shared);
        let worker = std::thread::Builder::new()
            .name("maktab-document".into())
            .stack_size(WORKER_STACK)
            .spawn(move || {
                let core = contain("session.open", || {
                    let engine = adapters::open(kind, format, bytes)?;
                    let mut core = Core {
                        shared: on_worker,
                        engine,
                        origin,
                        sha256,
                        scope,
                        store: None,
                        ink: Vec::new(),
                        steps: Vec::new(),
                        skipped: false,
                        broken: false,
                        slides: Vec::new(),
                        seen: HashMap::new(),
                        history: History::default(),
                        edited: false,
                        _model: model,
                    };
                    core.restore()?;
                    core.publish();
                    Ok(core)
                })
                .unwrap_or(Err(MobileError::Internal));
                match core {
                    Ok(core) => {
                        let _heard = tell.send(Ok(()));
                        run(core);
                    }
                    Err(error) => {
                        let _heard = tell.send(Err(error));
                    }
                }
            })
            .map_err(|_| MobileError::BudgetExceeded)?;
        let answer = opened.recv().unwrap_or(Err(MobileError::Internal));
        if let Err(error) = answer {
            let _ended = worker.join();
            return Err(error);
        }
        Ok(Arc::new(Self {
            shared,
            worker: Mutex::new(Some(worker)),
        }))
    }

    /// Run `work` on the worker and wait for it.
    fn ask<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Core) -> Result<T, MobileError> + Send + 'static,
    ) -> Result<T, MobileError> {
        let (tell, answer) = mpsc::sync_channel(1);
        {
            let mut state = lock(&self.shared.state);
            state.check()?;
            state.commands.push_back(Box::new(move |core| {
                let _heard = tell.send(work(core));
            }));
        }
        self.shared.work.notify_all();
        // The sender is dropped unused when the worker ends or fails first.
        answer.recv().unwrap_or(Err(match self.shared.phase() {
            Phase::Failed => MobileError::Internal,
            Phase::Open | Phase::Closed => MobileError::Stale,
        }))
    }

    pub(crate) fn drop_waiting_tiles(&self) {
        let mut state = lock(&self.shared.state);
        state.queue.clear();
        if let Some(inflight) = &state.inflight {
            inflight.cancel.store(true, Ordering::Relaxed);
        }
        state.ring.clear();
        drop(state);
        pixels::revoke_session(self.shared.id);
        self.shared.work.notify_all();
    }
}

/// A name for a file that is only on this device. It is made with a device key, because the
/// plain digest of a file would tell which file it is.
fn local_document_id(env: &Environment, sha256: &[u8; 32]) -> Uuid {
    let key: &[u8] = env
        .vault
        .as_ref()
        .map_or(&[][..], |vault| &vault.name_key[..]);
    let name = maktab_crypto::blob::hkdf_sha256_32(sha256, key, b"maktab.mobile.document.v1");
    let mut id = [0; 16];
    id.copy_from_slice(&name[..16]);
    uuid::Builder::from_random_bytes(id).into_uuid()
}

#[uniffi::export]
impl MobileSession {
    /// The number that the pixel functions want.
    pub fn id(&self) -> u64 {
        self.shared.id
    }

    pub fn info(&self) -> DocumentInfo {
        let state = lock(&self.shared.state);
        DocumentInfo {
            engine: self.shared.kind,
            exports: export_choices(self.shared.format),
            file_extension: self.shared.format.extension().into(),
            surfaces: state.surfaces.iter().map(SurfaceInfo::from).collect(),
            complete: state.complete,
            partial: state.partial,
            editable: state.editable,
            studio: state.studio,
            revision: state.revision,
        }
    }

    /// Ask for the tiles of a new view. It replaces every request of the view before.
    pub fn request_viewport(&self, viewport: Viewport) -> Result<ViewportPlan, MobileError> {
        guard("viewport.request", || {
            let mut state = lock(&self.shared.state);
            state.check()?;
            if viewport.generation < state.generation {
                return Err(MobileError::Stale);
            }
            let surface = *state
                .surfaces
                .get(viewport.surface as usize)
                .ok_or(MobileError::Stale)?;
            let size = surface.pixels(viewport.zoom_milli)?;
            let edge = tile_edge(self.shared.env.low_memory);
            let view = PixelRect {
                x: viewport.x,
                y: viewport.y,
                width: viewport.width,
                height: viewport.height,
            };
            let plan = plan_viewport(
                viewport.surface,
                viewport.zoom_milli,
                size,
                edge,
                view,
                viewport.prefetch,
            );
            let wanted: Vec<_> = plan
                .iter()
                .filter(|tile| !viewport.held.contains(&tile.key))
                .collect();
            state.generation = viewport.generation;
            let follows = |key: &TileKey| wanted.iter().any(|tile| tile.key == *key);
            state.queue.follow(viewport.generation, follows);
            if let Some(inflight) = &mut state.inflight {
                if follows(&inflight.job.key) {
                    inflight.job.generation = viewport.generation;
                } else {
                    inflight.cancel.store(true, Ordering::Relaxed);
                }
            }
            // Finished tiles that are still wanted stay, the others give their memory back.
            let ring = std::mem::take(&mut state.ring);
            for mut ready in ring {
                if follows(&ready.job.key) {
                    ready.job.generation = viewport.generation;
                    state.ring.push_back(ready);
                } else {
                    self.shared.forget(&ready);
                }
            }
            let mut omitted = 0;
            for tile in &wanted {
                let request = Wanted {
                    key: tile.key,
                    rect: tile.rect,
                    size,
                    generation: viewport.generation,
                    priority: tile.priority,
                };
                if state.is_under_way(&tile.key) {
                    continue;
                }
                match state.queue.push(request) {
                    Ok((_, None)) => {}
                    Ok((_, Some(_))) | Err(_) => omitted += 1,
                }
            }
            drop(state);
            self.shared.work.notify_all();
            Ok(ViewportPlan {
                tile_edge: edge,
                surface_width: size.0,
                surface_height: size.1,
                tiles: plan
                    .iter()
                    .map(|tile| PlannedTile {
                        tile: tile.key,
                        x: tile.rect.x,
                        y: tile.rect.y,
                        width: tile.rect.width,
                        height: tile.rect.height,
                    })
                    .collect(),
                omitted,
            })
        })
    }

    /// Ask for one tile. The same tile asked for twice is drawn once and has one job.
    pub fn request_tile(
        &self,
        tile: TileKey,
        generation: u64,
        priority: u32,
    ) -> Result<u64, MobileError> {
        guard("tile.request", || {
            let mut state = lock(&self.shared.state);
            state.check()?;
            if generation < state.generation {
                return Err(MobileError::Stale);
            }
            let surface = *state
                .surfaces
                .get(tile.surface as usize)
                .ok_or(MobileError::Stale)?;
            let size = surface.pixels(tile.zoom_milli)?;
            let edge = tile_edge(self.shared.env.low_memory);
            let rect = tile_rect(size, edge, tile.col, tile.row).ok_or(MobileError::Unsupported)?;
            if generation > state.generation {
                state.generation = generation;
                state.queue.clear();
                if let Some(inflight) = &state.inflight {
                    if inflight.job.key != tile {
                        inflight.cancel.store(true, Ordering::Relaxed);
                    }
                }
            }
            if let Some(inflight) = &mut state.inflight {
                if inflight.job.key == tile && !inflight.cancel.load(Ordering::Relaxed) {
                    inflight.job.generation = generation;
                    inflight.job.interest += 1;
                    return Ok(inflight.job.id);
                }
            }
            let coming = state.ring.len() + usize::from(state.inflight.is_some());
            if state.queue.len() >= MAX_QUEUED_JOBS && coming >= MAX_COMPLETIONS {
                // No room to tell anybody that a job lost its place.
                return Err(MobileError::BudgetExceeded);
            }
            let (job, pushed_out) = state.queue.push(Wanted {
                key: tile,
                rect,
                size,
                generation,
                priority,
            })?;
            if let Some(job) = pushed_out {
                // The request that lost its place must hear about it.
                state.ring.push_back(Ready {
                    job,
                    result: Err(FailureCode::BudgetExceeded),
                });
            }
            drop(state);
            self.shared.work.notify_all();
            Ok(job)
        })
    }

    /// Take a request back. `true`: nothing will be heard of this job any more.
    pub fn cancel_job(&self, job_id: u64) -> bool {
        contain("job.cancel", || {
            let mut state = lock(&self.shared.state);
            match state.queue.cancel(job_id) {
                Cancel::Removed => return true,
                Cancel::Shared => return false,
                Cancel::Unknown => {}
            }
            if let Some(inflight) = &mut state.inflight {
                if inflight.job.id == job_id {
                    inflight.job.interest = inflight.job.interest.saturating_sub(1);
                    if inflight.job.interest > 0 {
                        return false;
                    }
                    inflight.cancel.store(true, Ordering::Relaxed);
                    return true;
                }
            }
            let place = state.ring.iter().position(|ready| ready.job.id == job_id);
            let ready = place.and_then(|at| state.ring.remove(at));
            drop(state);
            if let Some(ready) = &ready {
                self.shared.forget(ready);
                self.shared.work.notify_all();
            }
            ready.is_some()
        })
        .unwrap_or(false)
    }

    /// Events in the order in which they happened. Waits up to `wait_ms` for the first one.
    pub fn poll_events(&self, max: u32, wait_ms: u32) -> Result<Vec<MobileEvent>, MobileError> {
        guard("events.poll", || {
            let until = Instant::now() + Duration::from_millis(wait_ms.min(MAX_WAIT_MS).into());
            let mut state = lock(&self.shared.state);
            loop {
                if state.changed.pending || !state.ring.is_empty() || state.phase != Phase::Open {
                    break;
                }
                let Some(left) = until
                    .checked_duration_since(Instant::now())
                    .filter(|left| !left.is_zero())
                else {
                    break;
                };
                state = self
                    .shared
                    .events
                    .wait_timeout(state, left)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            state.check()?;
            let max = max.clamp(1, MAX_COMPLETIONS as u32) as usize;
            let mut events = Vec::new();
            if std::mem::take(&mut state.changed.pending) {
                events.push(MobileEvent::DocumentChanged {
                    revision: state.revision,
                    surfaces: state.surfaces.len() as u32,
                    complete: state.complete,
                    redraw: std::mem::take(&mut state.changed.redraw),
                });
            }
            while events.len() < max {
                let Some(ready) = state.ring.pop_front() else {
                    break;
                };
                let Job {
                    id: job_id,
                    key: tile,
                    generation,
                    ..
                } = ready.job;
                events.push(match ready.result {
                    Ok((ticket, width, height, partial)) => MobileEvent::TileReady {
                        job_id,
                        tile,
                        generation,
                        ticket,
                        width,
                        height,
                        partial,
                    },
                    Err(error) => MobileEvent::TileFailed {
                        job_id,
                        tile,
                        generation,
                        error,
                    },
                });
            }
            drop(state);
            self.shared.work.notify_all();
            Ok(events)
        })
    }

    /// Give back everything of this document that can be made again.
    pub fn trim_memory(&self) {
        let id = self.shared.id;
        let dropped = self.shared.env.cache.retain(|key| key.session != id);
        tracing::info!(name: "budget.trim", session = id, count = dropped as u64);
        let _trimmed = self.ask(|core| {
            core.engine.trim();
            Ok(())
        });
    }

    /// Paragraphs or filled cells, for the edit sheet.
    pub fn edit_blocks(&self, first: u32, limit: u32) -> Result<Vec<EditBlock>, MobileError> {
        let limit = limit.min(MAX_BLOCKS);
        self.ask(move |core| Ok(core.engine.blocks(first, limit)))
    }

    pub fn edit_block(&self, target: EditTarget) -> Result<EditBlock, MobileError> {
        self.ask(move |core| core.engine.block(target).ok_or(MobileError::Stale))
    }

    /// Change a paragraph or a cell. It is on the device before this returns, or it was not
    /// made at all.
    pub fn apply_edit(&self, edit: EditRequest) -> Result<EditReceipt, MobileError> {
        self.ask(move |core| core.edit(edit))
    }

    /// Change more than text. Like an edit, it is on the device before this returns, or it was
    /// not made at all.
    pub fn apply_studio(
        &self,
        command: StudioCommand,
        base_revision: u64,
    ) -> Result<StudioReceipt, MobileError> {
        self.ask(move |core| core.studio(command, base_revision))
    }

    /// Take the last edit or command of this run back.
    pub fn undo_edit(&self) -> Result<StudioReceipt, MobileError> {
        self.ask(|core| core.step_history(false))
    }

    pub fn redo_edit(&self) -> Result<StudioReceipt, MobileError> {
        self.ask(|core| core.step_history(true))
    }

    pub fn edit_history(&self) -> Result<EditHistory, MobileError> {
        self.ask(|core| Ok(core.history.state()))
    }

    /// How a paragraph looks, or a part of it. Without a part the whole paragraph is meant.
    pub fn text_look(
        &self,
        block: u32,
        start_utf16: u32,
        end_utf16: u32,
    ) -> Result<TextLook, MobileError> {
        self.ask(move |core| core.engine.text_look(block, start_utf16, end_utf16))
    }

    /// What can be moved on a slide.
    pub fn slide_objects(&self, slide: u32) -> Result<Vec<SlideObject>, MobileError> {
        self.ask(move |core| core.engine.slide_objects(slide))
    }

    pub fn layers(&self, page: u32) -> Result<Vec<LayerInfo>, MobileError> {
        self.ask(move |core| core.engine.layers(page))
    }

    /// The fields of a PDF form.
    pub fn form_fields(&self) -> Result<FormInfo, MobileError> {
        self.ask(|core| core.engine.form())
    }

    /// What keeps a field from taking `text`, if anything does.
    pub fn check_field(&self, field: u32, text: String) -> Result<Option<FieldIssue>, MobileError> {
        self.ask(move |core| core.engine.check_field(field, &text))
    }

    /// Keep a finished pen stroke. `op_id` is a UUID made by the host: with the same one, a
    /// second call after a lost answer changes nothing.
    pub fn commit_ink_stroke(
        &self,
        surface: u32,
        op_id: String,
        stroke: InkStroke,
    ) -> Result<SaveReport, MobileError> {
        self.ask(move |core| core.add_ink(surface, &op_id, stroke))
    }

    pub fn undo_ink_stroke(&self, op_id: String) -> Result<SaveReport, MobileError> {
        self.ask(move |core| core.remove_ink(&op_id))
    }

    pub fn ink_strokes(&self, surface: u32) -> Result<Vec<PlacedStroke>, MobileError> {
        self.ask(move |core| {
            Ok(core
                .ink
                .iter()
                .filter(|(_, at, _)| *at == surface)
                .map(|(id, surface, stroke)| PlacedStroke {
                    id: id.to_string(),
                    surface: *surface,
                    stroke: stroke.clone(),
                })
                .collect())
        })
    }

    /// Write the document as it is now into the staging folder.
    pub fn export_document(&self) -> Result<StagedFile, MobileError> {
        self.ask(|core| core.export(None))
    }

    #[tracing::instrument(skip_all)]
    pub fn export_as(&self, extension: String) -> Result<StagedFile, MobileError> {
        let format = maktab_protocol::web::LocalFormat::from_extension(&extension)
            .ok_or(MobileError::Unsupported)?;
        if format.engine() != self.shared.format.engine() {
            return Err(MobileError::Unsupported);
        }
        tracing::info!(name:"document.export",format=format.as_str());
        self.ask(move |core| core.export(Some(format)))
    }

    /// Check every signature of the file that was opened.
    pub fn verify_signatures(&self, now_unix: u64) -> Result<SignatureSummary, MobileError> {
        self.ask(move |core| {
            let bytes = core.engine.original().ok_or(MobileError::Unsupported)?;
            let trust = lock(&core.shared.env.trust).clone();
            Ok(crate::sign::verify(
                bytes,
                trust.as_ref(),
                UnixTime(now_unix),
            ))
        })
    }

    /// SHA-256 of the file that was opened. An approval names the file by it.
    pub fn fingerprint(&self) -> Result<Vec<u8>, MobileError> {
        self.ask(|core| Ok(core.sha256.to_vec()))
    }

    /// The bytes to sign with the device key, only if the request means the file shown here.
    pub fn prepare_approval(
        &self,
        request: ApprovalRequest,
        now_unix: u64,
    ) -> Result<Vec<u8>, MobileError> {
        self.ask(move |core| approval_for(&request, &core.sha256, now_unix))
    }

    pub fn save_report(&self) -> Result<Option<SaveReport>, MobileError> {
        self.ask(|core| Ok(core.store.as_ref().map(OfflineStore::report)))
    }

    /// First frame for a socket to `host`, which must be the host of the home region.
    #[tracing::instrument(skip_all)]
    pub fn sync_connect(&self, host: String, now_ms: u64) -> Result<Vec<u8>, MobileError> {
        maktab_protocol::mobile::pin_document_host(self.shared.env.region, &host)
            .map_err(|_| MobileError::PermissionLost)?;
        self.ask(move |core| {
            core.check_sync_account()?;
            let hello = core.store()?.connect(now_ms)?;
            core.show_saved()?;
            Ok(hello)
        })
    }

    #[tracing::instrument(skip_all)]
    pub fn sync_receive(&self, frame: Vec<u8>, now_ms: u64) -> Result<SyncStep, MobileError> {
        self.ask(move |core| {
            core.check_sync_account()?;
            let step = core.store()?.receive(&frame, now_ms)?;
            core.show_saved()?;
            Ok(step)
        })
    }

    pub fn sync_tick(&self, now_ms: u64) -> Result<SyncStep, MobileError> {
        self.ask(move |core| {
            core.check_sync_account()?;
            core.store()?.tick(now_ms)
        })
    }

    /// A completion belongs to one socket, account and document. The host must keep
    /// the SDK barrier open while the HTTP transport runs.
    #[tracing::instrument(skip_all)]
    pub fn sync_apply_checkpoint(
        &self,
        host: String,
        ticket: u64,
        replies: Vec<Vec<u8>>,
        bytes: Vec<u8>,
        now_ms: u64,
    ) -> Result<(), MobileError> {
        maktab_protocol::mobile::pin_document_host(self.shared.env.region, &host)
            .map_err(|_| MobileError::PermissionLost)?;
        self.ask(move |core| {
            core.check_sync_account()?;
            core.store()?.install(ticket, replies, bytes, now_ms)?;
            core.show_saved()
        })
    }

    pub fn sync_disconnect(&self) -> Result<(), MobileError> {
        self.ask(|core| {
            if let Some(store) = &mut core.store {
                store.disconnect();
            }
            Ok(())
        })
    }

    /// End the document. Tiles that are on the screen stay readable until they are released.
    /// A second call does nothing.
    // Kotlin gives every object a `close` of its own.
    #[uniffi::method(name = "shutdown")]
    pub fn close(&self) {
        self.shut();
    }
}

impl MobileSession {
    fn shut(&self) {
        {
            let mut state = lock(&self.shared.state);
            if state.phase == Phase::Open {
                state.phase = Phase::Closed;
            }
            state.queue.clear();
            state.ring.clear();
            if let Some(inflight) = &state.inflight {
                inflight.cancel.store(true, Ordering::Relaxed);
            }
        }
        self.shared.work.notify_all();
        self.shared.events.notify_all();
        let worker = lock(&self.worker).take();
        if let Some(worker) = worker {
            let _ended = worker.join();
            tracing::info!(name: "session.close", session = self.shared.id);
        }
        // After the worker has ended, so no ticket can follow.
        let id = self.shared.id;
        pixels::revoke_session(id);
        self.shared.env.cache.retain(|key| key.session != id);
    }
}

impl Drop for MobileSession {
    fn drop(&mut self) {
        self.shut();
    }
}

impl State {
    fn check(&self) -> Result<(), MobileError> {
        match self.phase {
            Phase::Open => Ok(()),
            Phase::Closed => Err(MobileError::Stale),
            Phase::Failed => Err(MobileError::Internal),
        }
    }

    /// The tile is being drawn or waits to be fetched.
    fn is_under_way(&self, key: &TileKey) -> bool {
        self.inflight.as_ref().is_some_and(|inflight| {
            inflight.job.key == *key && !inflight.cancel.load(Ordering::Relaxed)
        }) || self
            .ring
            .iter()
            .any(|ready| ready.job.key == *key && ready.result.is_ok())
    }
}

impl Shared {
    fn phase(&self) -> Phase {
        lock(&self.state).phase
    }

    fn forget(&self, ready: &Ready) {
        if let Ok((ticket, ..)) = ready.result {
            pixels::discard(self.id, ticket);
        }
    }

    /// Wait for something to do.
    fn next_step(&self) -> Step {
        let mut state = lock(&self.state);
        loop {
            if state.phase != Phase::Open {
                return Step::Close;
            }
            if let Some(command) = state.commands.pop_front() {
                return Step::Command(command);
            }
            // A host that does not fetch its tiles gets no new ones.
            if state.ring.len() < MAX_COMPLETIONS {
                if let Some(job) = state.queue.pop() {
                    let cancel = Arc::new(AtomicBool::new(false));
                    state.inflight = Some(Inflight {
                        job,
                        cancel: Arc::clone(&cancel),
                    });
                    return Step::Render(job, cancel);
                }
            }
            if !state.complete {
                return Step::Advance;
            }
            state = self
                .work
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Hand a drawn tile over, unless nobody wants it any more.
    fn deliver(&self, result: Result<(Arc<PixelSlab>, bool), MobileError>) {
        let mut state = lock(&self.state);
        let Some(Inflight { job, cancel }) = state.inflight.take() else {
            return;
        };
        if cancel.load(Ordering::Relaxed) || state.phase != Phase::Open {
            return;
        }
        let result = match result {
            Ok((slab, partial)) => {
                let (width, height) = (slab.width(), slab.height());
                let ticket = pixels::issue_ticket(self.id, slab);
                Ok((ticket, width, height, partial))
            }
            Err(error) => Err(error.into()),
        };
        state.ring.push_back(Ready { job, result });
        drop(state);
        self.events.notify_all();
    }

    fn fail(&self) {
        let mut state = lock(&self.state);
        state.phase = Phase::Failed;
        state.queue.clear();
        state.ring.clear();
        state.inflight = None;
        // Dropping the commands tells everybody who waits for one.
        let commands = std::mem::take(&mut state.commands);
        drop(state);
        drop(commands);
        pixels::revoke_session(self.id);
        self.events.notify_all();
    }
}

/// The life of a worker.
fn run(mut core: Core) {
    let shared = Arc::clone(&core.shared);
    loop {
        let step = shared.next_step();
        let done = match step {
            Step::Close => break,
            Step::Command(command) => contain("session.command", || command(&mut core)),
            Step::Render(job, cancel) => contain("tile.render", || {
                let result = core.draw(&job, &cancel);
                shared.deliver(result);
            }),
            Step::Advance => contain("session.advance", || core.advance()),
        };
        if done.is_none() {
            // The engine may be in any state after a panic. It is not asked again.
            shared.fail();
            break;
        }
    }
    let commands = std::mem::take(&mut lock(&shared.state).commands);
    drop(commands);
}

impl Core {
    /// Draw one tile, or take it from the cache.
    fn draw(
        &mut self,
        job: &Job,
        cancel: &AtomicBool,
    ) -> Result<(Arc<PixelSlab>, bool), MobileError> {
        let env = Arc::clone(&self.shared.env);
        let picture = lock(&self.shared.state).picture;
        let key = CacheKey {
            session: self.shared.id,
            revision: picture,
            tile: job.key,
        };
        if let Some(hit) = env.cache.get(&key) {
            return Ok(hit);
        }
        let span = tracing::info_span!(
            "tile.render",
            session = self.shared.id,
            engine = self.shared.kind.as_str(),
            surface = job.key.surface,
            zoom_milli = job.key.zoom_milli,
            width = job.rect.width,
            height = job.rect.height,
            outcome = tracing::field::Empty,
            partial = tracing::field::Empty,
        );
        let _entered = span.enter();
        let result = (|| {
            let _slot = env.gate.enter(cancel)?;
            let _scratch = env
                .governor
                .reserve(MemoryPool::Scratch, SCRATCH_PER_RENDER)?;
            let bytes =
                byte_len(job.rect.width, job.rect.height).ok_or(MobileError::Unsupported)?;
            let permit = env.tile_permit(bytes as u64)?;
            if cancel.load(Ordering::Relaxed) {
                return Err(MobileError::Cancelled);
            }
            let raster = self.engine.render(
                job.key.surface,
                job.key.zoom_milli,
                job.size,
                job.rect,
                cancel,
            )?;
            let slab = PixelSlab::seal(raster.rgba, raster.width, raster.height, permit)?;
            Ok((slab, raster.partial))
        })();
        match &result {
            Ok((slab, partial)) => {
                span.record("outcome", "drawn").record("partial", *partial);
                env.cache.insert(key, Arc::clone(slab), *partial);
            }
            Err(error) => {
                span.record("outcome", error.as_str());
            }
        }
        result
    }

    /// Lay out some more pages.
    fn advance(&mut self) {
        let result = self.engine.advance();
        let finished = self.engine.complete();
        let mut state = lock(&self.shared.state);
        match result {
            Ok(false) => state.complete = true,
            Ok(true) => {
                state.surfaces = self.engine.surfaces();
                state.complete = finished;
                state.changed.pending = true;
                if finished {
                    // Page totals and references in the text are known only now.
                    state.picture += 1;
                    state.changed.redraw = true;
                }
            }
            Err(_) => {
                // The pages that are known stay readable, and the reader is told.
                state.complete = true;
                state.partial = true;
                state.changed.pending = true;
            }
        }
        drop(state);
        self.shared.events.notify_all();
    }

    /// The file was not read whole, or a saved change could not be made again. What would be
    /// written now is less than what the reader has.
    fn incomplete(&self) -> bool {
        self.engine.truncated() || self.skipped
    }

    /// Refuse a change of a document that is only shown.
    fn check_whole(&self) -> Result<(), MobileError> {
        if self.incomplete() {
            // Writing back a file that was not read whole would lose the rest.
            return Err(MobileError::Partial);
        }
        Ok(())
    }

    /// Remember that a saved change is not on the document. The reader is told.
    fn skip(&mut self) {
        self.skipped = true;
        // Nothing is changed any more, and that includes taking back.
        self.history.clear();
        tracing::warn!(name: "studio.skipped", session = self.shared.id);
    }

    /// Tell the host side what the engine has now, and make every older tile invalid.
    fn publish(&mut self) {
        let surfaces = self.engine.surfaces();
        // Changes on top of a document that is not whole could not be saved with it.
        let writable = self.shared.env.vault.is_some() && !self.incomplete();
        let editable = writable && self.engine.editable();
        let studio = writable && self.engine.has_studio();
        let mut state = lock(&self.shared.state);
        state.surfaces = surfaces;
        state.complete = self.engine.complete();
        state.partial = self.incomplete();
        state.editable = editable;
        state.studio = studio;
        state.picture += 1;
        state.changed.pending = true;
        state.changed.redraw = true;
        // The rectangles of waiting jobs belong to the old geometry.
        state.queue.clear();
        let ring = std::mem::take(&mut state.ring);
        drop(state);
        for ready in &ring {
            self.shared.forget(ready);
        }
        let id = self.shared.id;
        self.shared.env.cache.retain(|key| key.session != id);
        self.shared.events.notify_all();
    }

    fn check_sync_account(&self) -> Result<(), MobileError> {
        if self.scope.account != *lock(&self.shared.env.account) {
            return Err(MobileError::PermissionLost);
        }
        Ok(())
    }

    fn journal_path(&self, vault: &Vault) -> PathBuf {
        // The service document ID is shared by collaborators. Its journal is private
        // to one account on this device. Preserve the original local-only names.
        let mut name = self.scope.document.0;
        if !self.scope.account.0.is_nil() {
            let mut scope = self.scope.region.as_str().as_bytes().to_vec();
            scope.extend_from_slice(self.scope.account.0.as_bytes());
            scope.extend_from_slice(name.as_bytes());
            let digest = maktab_crypto::blob::hkdf_sha256_32(
                &scope,
                &vault.name_key[..],
                b"maktab.mobile.journal.v1",
            );
            let mut id = [0; 16];
            id.copy_from_slice(&digest[..16]);
            name = Uuid::from_bytes(id);
        }
        vault.journals.join(format!("{}.sqlite", name.simple()))
    }

    /// The journal, made with the first edit. A document that is only read leaves no trace.
    fn store(&mut self) -> Result<&mut OfflineStore, MobileError> {
        if self.store.is_none() {
            let env = Arc::clone(&self.shared.env);
            let vault = env.vault.as_ref().ok_or(MobileError::KeyLocked)?;
            std::fs::create_dir_all(&vault.journals).map_err(|e| MobileError::from_io(&e))?;
            let path = self.journal_path(vault);
            self.store = Some(OfflineStore::open(&path, &vault.journal_key, self.scope)?);
        }
        self.store.as_mut().ok_or(MobileError::Internal)
    }

    /// Bring back edits of an earlier run.
    fn restore(&mut self) -> Result<(), MobileError> {
        let env = Arc::clone(&self.shared.env);
        let Some(vault) = &env.vault else {
            return Ok(());
        };
        if !self.journal_path(vault).is_file() {
            return Ok(());
        }
        self.store()?;
        self.apply_saved()?;
        Ok(())
    }

    /// After changes from the server.
    fn show_saved(&mut self) -> Result<(), MobileError> {
        match self.apply_saved() {
            Ok(false) => Ok(()),
            Ok(true) => {
                lock(&self.shared.state).revision += 1;
                self.publish();
                Ok(())
            }
            Err(error) => {
                // The journal went on, and what is on the screen did not.
                self.broken = true;
                self.skip();
                self.publish();
                Err(error)
            }
        }
    }

    /// The layout that the document has now.
    fn layout(&self) -> Layout {
        self.slides.last().map(|(id, _)| *id)
    }

    /// How many of `slides` were made when the document had this layout. `None`: it never had
    /// it, or the step that made it was taken back.
    fn stage(&self, layout: Layout) -> Option<usize> {
        let Some(layout) = layout else {
            return Some(0);
        };
        let made = self.slides.iter().position(|(id, _)| *id == layout)?;
        Some(made + 1)
    }

    /// Bring the document to the state of the journal. `true` when something changed.
    ///
    /// It is always the state that the document has when it is opened again with the same
    /// journal. Where going on from here could end elsewhere, it starts over.
    fn apply_saved(&mut self) -> Result<bool, MobileError> {
        let Some(store) = &self.store else {
            return Ok(false);
        };
        let (steps, stray) = store.steps();
        let (texts, strokes) = (store.texts(), store.strokes());
        let skipped = self.skipped;
        let (known, was_broken) = (self.goes_on(&steps, &texts), self.broken);
        if !known {
            self.start_over()?;
        }
        let mut changed = self.follow(&steps, &texts) || !known;
        if known && self.broken && !was_broken {
            // It may be possible in the order in which it is made when the document is opened.
            self.start_over()?;
            self.follow(&steps, &texts);
            changed = true;
        }
        let (ink, lost) = self.place_ink(strokes);
        // A number of a layout that is gone may stand for another text now. It is not used.
        let homeless = |text: &SavedText| !text.untouched() && self.stage(text.layout).is_none();
        let incomplete = self.broken || stray || lost || texts.iter().any(homeless);
        if incomplete && !self.skipped {
            self.skip();
        }
        self.skipped = incomplete;
        if changed {
            // The steps of the engine are no longer the ones that were made here.
            self.history.clear();
        }
        changed |= self.ink != ink || skipped != self.skipped;
        self.ink = ink;
        Ok(changed)
    }

    /// Whether the engine only has to go on from where it is. Not when a step was taken back or
    /// came before ours, and not when a text is another one now that a later layout got from
    /// here, or that stands in the place of one from the layout before.
    fn goes_on(&self, steps: &[SavedStep], texts: &[SavedText]) -> bool {
        let made = steps.iter().map(|step| &step.id).take(self.steps.len());
        if !made.eq(self.steps.iter()) {
            return false;
        }
        let new = &steps[self.steps.len()..];
        let mut here = new.iter().take_while(|step| !step.slides);
        if (self.broken && !new.is_empty()) || here.any(|step| self.is_late(step)) {
            return false;
        }
        let now = self.layout();
        texts.iter().all(|text| {
            let open = !self.broken && text.layout == now;
            match self.seen.get(&(text.layout, text.target)) {
                Some(seen) => {
                    let same = seen.text == text.text && seen.base == text.base;
                    same || (open && now.is_none())
                }
                None => open || text.untouched() || self.stage(text.layout).is_none(),
            }
        })
    }

    /// Whether a step reads a text that was typed here and that its writer had not heard of.
    fn is_late(&self, saved: &SavedStep) -> bool {
        let Ok(step) = serde_json::from_str::<StudioStep>(&saved.data) else {
            return false;
        };
        let now = self.layout();
        self.seen.iter().any(|((layout, target), seen)| {
            let is_known =
                |known: &StepText| known.target() == Some(*target) && known.text == seen.text;
            *layout == now && step.command.reads(*target) && !step.texts.iter().any(is_known)
        })
    }

    /// Only the file as it was opened is a place to start from.
    fn start_over(&mut self) -> Result<(), MobileError> {
        let bytes = self.original()?;
        self.engine = adapters::open(self.shared.kind, self.shared.format, bytes)?;
        self.steps.clear();
        self.slides.clear();
        self.seen.clear();
        self.broken = false;
        self.edited = false;
        Ok(())
    }

    /// Make the steps of the journal that this engine has not seen. Each text is typed while the
    /// document has the layout that the text was typed on, and the engine carries it from there.
    fn follow(&mut self, steps: &[SavedStep], texts: &[SavedText]) -> bool {
        let mut changed = false;
        let new = &steps[self.steps.len()..];
        for (at, step) in new.iter().enumerate() {
            if step.slides {
                changed |= self.show_texts(texts);
            }
            match self.repeat(step) {
                Ok(command) if step.slides => self.slides.push((step.id, command)),
                Ok(_) => {}
                Err(_) => {
                    // The rest of the document is still worth reading.
                    self.broken = true;
                    if step.slides {
                        // What comes after it is about slides that are not there.
                        self.steps.extend(new[at..].iter().map(|step| step.id));
                        self.edited |= changed;
                        return changed;
                    }
                }
            }
            self.steps.push(step.id);
            changed = true;
        }
        changed |= self.show_texts(texts);
        self.edited |= changed;
        changed
    }

    fn repeat(&mut self, saved: &SavedStep) -> Result<StudioCommand, MobileError> {
        let step: StudioStep =
            serde_json::from_str(&saved.data).map_err(|_| MobileError::Unsupported)?;
        step.command.check()?;
        if step.command.moves_slides() != saved.slides {
            return Err(MobileError::Unsupported);
        }
        for known in &step.texts {
            let target = known.target().ok_or(MobileError::Unsupported)?;
            self.put_text(target, &known.text)?
                .ok_or(MobileError::Stale)?;
        }
        self.engine.run(&step.command)?;
        Ok(step.command)
    }

    /// Put the texts on the document that were typed on the layout that it has now. `true` when
    /// that changed it.
    fn show_texts(&mut self, texts: &[SavedText]) -> bool {
        let layout = self.layout();
        let mut changed = false;
        for saved in texts.iter().filter(|saved| saved.layout == layout) {
            let place = (layout, saved.target);
            if layout.is_some() && self.seen.contains_key(&place) {
                // It is there. If it were another one now, this would be a new start.
                continue;
            }
            let seen = Seen {
                text: saved.text.clone(),
                base: saved.base.clone(),
                under: self.inherited(saved.target),
            };
            self.seen.insert(place, seen);
            if saved.untouched() {
                // The text of the layout before is the one that counts.
                continue;
            }
            if self.hides(saved) {
                self.broken = true;
            }
            match self.put_text(saved.target, &saved.text) {
                Ok(Some(new)) => changed |= new,
                Ok(None) | Err(_) => self.broken = true,
            }
        }
        changed
    }

    /// Mark of the text that a paragraph has from the layout before, also when something else
    /// was typed there since.
    fn inherited(&self, target: EditTarget) -> Option<String> {
        let layout = self.layout();
        layout?;
        match self.seen.get(&(layout, target)) {
            Some(seen) => seen.under.clone(),
            None => Some(mark_of(&self.engine.block(target)?.text)),
        }
    }

    /// Whether `saved` would take the place of a change that its writer had not heard of:
    /// somebody else typed in the same text on an earlier layout.
    fn hides(&self, saved: &SavedText) -> bool {
        let (Some(base), Some(under)) = (&saved.base, self.inherited(saved.target)) else {
            return false;
        };
        if under == *base || under == mark_of(&saved.text) {
            return false;
        }
        // On a copy that was just made, the change is still on the slide that was copied.
        let (
            Some((_, StudioCommand::DuplicateSlide { slide })),
            EditTarget::Paragraph { block: at },
        ) = (self.slides.last(), saved.target)
        else {
            return true;
        };
        let copy = self.engine.slide_blocks(slide.saturating_add(1));
        let Some(copy) = copy.filter(|copy| copy.contains(&at)) else {
            return true;
        };
        let block = at.checked_sub(copy.end - copy.start);
        let first = block.and_then(|block| self.inherited(EditTarget::Paragraph { block }));
        first != Some(under)
    }

    /// The strokes on the slides where they are now. `true` when one of them has no layout, or
    /// cannot be read. A stroke that was on a deleted slide went with it.
    fn place_ink(&self, strokes: Vec<SavedInk>) -> (Vec<(Uuid, u32, InkStroke)>, bool) {
        let mut ink = Vec::with_capacity(strokes.len());
        let mut lost = false;
        for saved in strokes {
            let (Some(stage), Some(stroke)) = (self.stage(saved.layout), decode_ink(&saved.data))
            else {
                lost = true;
                continue;
            };
            let mut since = self.slides[stage..].iter();
            let now = since.try_fold(saved.surface, |at, (_, command)| command.carries(at));
            if let Some(surface) = now {
                ink.push((saved.id, surface, stroke));
            }
        }
        (ink, lost)
    }

    /// Put the strokes on their slides again, after a step that was made or taken back here.
    fn carry_ink(&mut self) {
        let strokes = self.store.as_ref().map(OfflineStore::strokes);
        self.ink = self.place_ink(strokes.unwrap_or_default()).0;
    }

    /// Give a paragraph or a cell its text of the journal. `Some(true)` when that changed it,
    /// `None` when the document has no such place.
    fn put_text(&mut self, target: EditTarget, text: &str) -> Result<Option<bool>, MobileError> {
        let Some(block) = self.engine.block(target) else {
            return Ok(None);
        };
        let Some(change) = text_window::minimal_change(&block.text, text) else {
            return Ok(Some(false));
        };
        let (start, end) =
            text_window::checked_range(&block.text, change.start_utf16, change.end_utf16)?;
        let edit = block_edit(target, &block.text, start, end, &change.text);
        self.engine.apply(&edit)?;
        Ok(Some(true))
    }

    fn edit(&mut self, edit: EditRequest) -> Result<EditReceipt, MobileError> {
        let span = tracing::info_span!(
            "ime.commit",
            session = self.shared.id,
            engine = self.shared.kind.as_str(),
            ime = edit.ime,
            outcome = tracing::field::Empty,
        );
        let _entered = span.enter();
        let result = self.edit_inner(&edit);
        span.record(
            "outcome",
            result.as_ref().map_or_else(|e| e.as_str(), |_| "saved"),
        );
        result
    }

    fn edit_inner(&mut self, edit: &EditRequest) -> Result<EditReceipt, MobileError> {
        let revision = lock(&self.shared.state).revision;
        if edit.base_revision != revision {
            return Err(MobileError::Stale);
        }
        if !self.engine.editable() || !text_window::is_plain_insert(&edit.text) {
            return Err(MobileError::Unsupported);
        }
        self.check_whole()?;
        let before = self.engine.block(edit.target).ok_or(MobileError::Stale)?;
        let (start, end) =
            text_window::checked_range(&before.text, edit.start_utf16, edit.end_utf16)?;
        self.store()?;
        if before.text[start..end] == edit.text {
            return Ok(EditReceipt {
                revision,
                caret_utf16: text_window::caret_from(&before.text, end),
                block: before,
                save: self.store()?.report(),
            });
        }
        let change = block_edit(edit.target, &before.text, start, end, &edit.text);
        self.engine.apply(&change)?;
        let after = self
            .engine
            .block(edit.target)
            .ok_or(MobileError::Internal)?;
        let saved = self.keep_text(edit.target, &before.text, &after.text, edit.ime);
        if let Err(error) = saved {
            // Not on the device, so it must not look as if it were.
            self.engine.undo()?;
            self.history.next.clear();
            self.publish();
            return Err(error);
        }
        self.history.push(Past::Text(edit.target));
        let revision = self.moved_on();
        let caret_utf16 = text_window::caret_from(&after.text, start + edit.text.len());
        let save = self.store()?.report();
        tracing::info!(name: "sync.enqueue", session = self.shared.id, outbox = save.outbox);
        Ok(EditReceipt {
            revision,
            caret_utf16,
            block: after,
            save,
        })
    }

    /// Write down what was typed on the layout that the document has now.
    fn keep_text(
        &mut self,
        target: EditTarget,
        before: &str,
        after: &str,
        ime: bool,
    ) -> Result<(), MobileError> {
        let layout = self.layout();
        // Whoever types here sees the text that came from the layout before, or what was typed
        // over it. So nothing that is under it now is hidden from them.
        let under = match self.seen.get(&(layout, target)) {
            Some(seen) => seen.under.clone(),
            None => layout.map(|_| mark_of(before)),
        };
        self.store()?
            .record_text(layout, target, before, after, under.clone(), ime)?;
        let seen = Seen {
            text: after.to_owned(),
            base: under.clone(),
            under,
        };
        self.seen.insert((layout, target), seen);
        Ok(())
    }

    /// Count a change that is in the journal, and show it.
    fn moved_on(&mut self) -> u64 {
        self.edited = true;
        let revision = {
            let mut state = lock(&self.shared.state);
            state.revision += 1;
            state.revision
        };
        self.publish();
        revision
    }

    fn studio(
        &mut self,
        command: StudioCommand,
        base_revision: u64,
    ) -> Result<StudioReceipt, MobileError> {
        let kind = command.kind();
        self.traced(kind, |core| {
            if base_revision != lock(&core.shared.state).revision {
                return Err(MobileError::Stale);
            }
            command.check()?;
            core.check_whole()?;
            let step = core.step_of(&command)?;
            if !core.engine.run(&command)? {
                return core.studio_receipt(false);
            }
            let done = core.keep_step(command, &step);
            match done {
                Ok(past) => core.history.push(past),
                Err(error) => {
                    // Not on the device, so it must not look as if it were.
                    core.engine.undo()?;
                    core.history.next.clear();
                    core.publish();
                    return Err(error);
                }
            }
            core.moved_on();
            core.studio_receipt(true)
        })
    }

    /// Run a change under a span that says what it was, and never what is in it.
    fn traced(
        &mut self,
        kind: &'static str,
        change: impl FnOnce(&mut Self) -> Result<StudioReceipt, MobileError>,
    ) -> Result<StudioReceipt, MobileError> {
        let span = tracing::info_span!(
            "studio.edit",
            session = self.shared.id,
            engine = self.shared.kind.as_str(),
            kind = kind,
            outcome = tracing::field::Empty,
        );
        let _entered = span.enter();
        let result = change(self);
        span.record(
            "outcome",
            match &result {
                Ok(receipt) if receipt.changed => "saved",
                Ok(_) => "unchanged",
                Err(error) => error.as_str(),
            },
        );
        result
    }

    fn studio_receipt(&mut self, changed: bool) -> Result<StudioReceipt, MobileError> {
        let save = self.store()?.report();
        Ok(StudioReceipt {
            revision: lock(&self.shared.state).revision,
            changed,
            history: self.history.state(),
            save,
        })
    }

    /// `command` as the journal keeps it, with the texts it is made on. Made before the engine
    /// runs it.
    fn step_of(&mut self, command: &StudioCommand) -> Result<String, MobileError> {
        let layout = self.layout();
        let known = self.store()?.texts();
        let texts = known
            .into_iter()
            .filter(|known| known.layout == layout && command.reads(known.target))
            .filter_map(|known| {
                let text = self.engine.block(known.target)?.text;
                Some(StepText::new(known.target, text))
            })
            .collect();
        let step = StudioStep {
            texts,
            command: command.clone(),
        };
        let data = serde_json::to_string(&step).map_err(|_| MobileError::Internal)?;
        if data.len() > MAX_STEP_BYTES {
            return Err(MobileError::BudgetExceeded);
        }
        Ok(data)
    }

    /// Write down a step, with what the engine made of the texts just now.
    fn keep(&mut self, step: &StepChange<'_>) -> Result<(), MobileError> {
        let layout = self.layout();
        let mut texts = Vec::new();
        // A step that moves slides changes no text, and neither does any other step on them.
        if layout.is_none() && !matches!(step, StepChange::Add { slides: true, .. }) {
            let known = self.store()?.texts().into_iter();
            for known in known.filter(|known| known.layout.is_none()) {
                if let Some(block) = self.engine.block(known.target) {
                    texts.push((known.target, block.text));
                }
            }
        }
        self.store()?.record_step(step, layout, &texts)?;
        for (target, text) in texts {
            let seen = Seen {
                text,
                base: None,
                under: None,
            };
            self.seen.insert((layout, target), seen);
        }
        Ok(())
    }

    fn keep_step(&mut self, command: StudioCommand, data: &str) -> Result<Past, MobileError> {
        let id = random_uuid()?;
        let slides = command.moves_slides();
        self.keep(&StepChange::Add { id, data, slides })?;
        self.steps.push(id);
        if slides {
            self.slides.push((id, command.clone()));
            self.carry_ink();
        }
        Ok(Past::Step { id, command })
    }

    fn step_history(&mut self, again: bool) -> Result<StudioReceipt, MobileError> {
        self.traced(if again { "redo" } else { "undo" }, |core| {
            core.check_whole()?;
            let from = if again {
                &mut core.history.next
            } else {
                &mut core.history.past
            };
            let past = from.pop().ok_or(MobileError::Stale)?;
            let moved = if again {
                core.redo(&past)
            } else {
                core.undo(&past)
            };
            match moved {
                Ok(replaced) => {
                    let past = replaced.unwrap_or(past);
                    if again {
                        core.history.past.push(past);
                    } else {
                        core.history.next.push(past);
                    }
                    core.moved_on();
                    core.studio_receipt(true)
                }
                Err(error) => {
                    if error == MobileError::Stale {
                        // The engine or the journal went on without us.
                        core.history.clear();
                    } else if again {
                        core.history.next.push(past);
                    } else {
                        core.history.past.push(past);
                    }
                    core.publish();
                    Err(error)
                }
            }
        })
    }

    fn undo(&mut self, past: &Past) -> Result<Option<Past>, MobileError> {
        let slides = matches!(past, Past::Step { command, .. } if command.moves_slides());
        if slides && !matches!(past, Past::Step { id, .. } if self.layout() == Some(*id)) {
            return Err(MobileError::Stale);
        }
        let before = self.typed_at(past)?;
        // An engine keeps fewer steps when they are large.
        self.engine.undo().map_err(|_| MobileError::Stale)?;
        let kept = match past {
            Past::Text(target) => self
                .typed_at(past)
                .and_then(|after| self.keep_text(*target, &before, &after, false)),
            Past::Step { id, command } if slides => self.keep_slides_back(*id, command),
            Past::Step { id, .. } => self.keep(&StepChange::Remove(*id)),
        };
        if let Err(error) = kept {
            self.engine.redo()?;
            return Err(error);
        }
        if let Past::Step { id, .. } = past {
            self.steps.retain(|step| step != id);
        }
        Ok(None)
    }

    /// Go back to the layout before the last one. What was drawn on this one comes along.
    fn keep_slides_back(&mut self, id: Uuid, command: &StudioCommand) -> Result<(), MobileError> {
        let before = self.slides.iter().rev().nth(1).map(|(id, _)| *id);
        self.store()?
            .take_back(id, before, |surface| command.carries_back(surface))?;
        self.slides.pop();
        self.seen.retain(|(layout, _), _| *layout != Some(id));
        self.carry_ink();
        Ok(())
    }

    /// The text that a typed change is about. Empty for a step.
    fn typed_at(&self, past: &Past) -> Result<String, MobileError> {
        match past {
            Past::Text(target) => {
                let block = self.engine.block(*target).ok_or(MobileError::Stale)?;
                Ok(block.text)
            }
            Past::Step { .. } => Ok(String::new()),
        }
    }

    /// A step that is made again gets another number in the journal.
    fn redo(&mut self, past: &Past) -> Result<Option<Past>, MobileError> {
        let before = self.typed_at(past)?;
        let step = match past {
            Past::Text(_) => String::new(),
            Past::Step { command, .. } => self.step_of(command)?,
        };
        self.engine.redo().map_err(|_| MobileError::Stale)?;
        let kept = match past {
            Past::Text(target) => self
                .typed_at(past)
                .and_then(|after| self.keep_text(*target, &before, &after, false))
                .map(|()| None),
            Past::Step { command, .. } => self.keep_step(command.clone(), &step).map(Some),
        };
        if kept.is_err() {
            self.engine.undo()?;
        }
        kept
    }

    fn add_ink(
        &mut self,
        surface: u32,
        op_id: &str,
        stroke: InkStroke,
    ) -> Result<SaveReport, MobileError> {
        self.check_whole()?;
        let id = stroke_id(op_id)?;
        stroke.check()?;
        let known = lock(&self.shared.state)
            .surfaces
            .get(surface as usize)
            .copied()
            .ok_or(MobileError::Stale)?;
        let inside = |x: f32, y: f32| {
            (0.0..=known.width).contains(&f64::from(x))
                && (0.0..=known.height).contains(&f64::from(y))
        };
        if !stroke
            .curves
            .iter()
            .any(|curve| inside(curve.x0, curve.y0) || inside(curve.x3, curve.y3))
        {
            return Err(MobileError::Unsupported);
        }
        if self.ink.iter().any(|(known, ..)| *known == id) {
            return Ok(self.store()?.report());
        }
        if self.ink.len() >= MAX_STROKES {
            return Err(MobileError::BudgetExceeded);
        }
        let data = encode_ink(&stroke);
        if data.len() > MAX_INK_BYTES {
            return Err(MobileError::BudgetExceeded);
        }
        let layout = self.layout();
        let store = self.store()?;
        store.record_ink(layout, surface, id, &data)?;
        let report = store.report();
        self.ink.push((id, surface, stroke));
        Ok(report)
    }

    fn remove_ink(&mut self, op_id: &str) -> Result<SaveReport, MobileError> {
        self.check_whole()?;
        let id = stroke_id(op_id)?;
        let store = self.store()?;
        store.remove_ink(id)?;
        let report = store.report();
        self.ink.retain(|(known, ..)| *known != id);
        Ok(report)
    }

    /// The bytes as they were opened, if nobody changed the file since.
    fn original(&self) -> Result<Vec<u8>, MobileError> {
        let bytes = match &self.origin {
            Origin::Sample(bytes) => bytes.to_vec(),
            Origin::Staged(path) => source::read_staged(path, source::MAX_INPUT_BYTES)?,
        };
        if crate::sign::sha256(&bytes) != self.sha256 {
            return Err(MobileError::Stale);
        }
        Ok(bytes)
    }

    fn export(
        &mut self,
        format: Option<maktab_protocol::web::LocalFormat>,
    ) -> Result<StagedFile, MobileError> {
        let env = Arc::clone(&self.shared.env);
        let _scratch = env
            .governor
            .reserve(MemoryPool::Scratch, SCRATCH_PER_RENDER)?;
        if self.skipped {
            // The copy would lack a change that its reader believes is in it.
            return Err(MobileError::Partial);
        }
        // An unchanged document leaves exactly as it came.
        let mut bytes = if let Some(output) = format.filter(|f| *f != self.shared.format) {
            if self.engine.truncated() {
                return Err(MobileError::Unsupported);
            }
            self.engine.export_as(output)?
        } else if self.edited {
            self.engine.export()?
        } else {
            self.original()?
        };
        let mut ink_left_out = self.ink.len() as u32;
        if self.shared.kind == EngineKind::Wathaeq && !self.ink.is_empty() {
            bytes = draw_ink(bytes, &self.ink)?;
            ink_left_out = 0;
        }
        let id = new_staging_id()?;
        write_new(&env.staging, &id, &bytes)?;
        Ok(StagedFile {
            id,
            bytes: bytes.len() as u64,
            ink_left_out,
        })
    }
}

/// Write a whole file under a temporary name first.
pub(crate) fn write_new(folder: &Path, id: &str, bytes: &[u8]) -> Result<(), MobileError> {
    let io = |error: std::io::Error| MobileError::from_io(&error);
    let part = folder.join(format!("{id}.part"));
    let written = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&part, folder.join(id))
    })();
    if written.is_err() {
        let _gone = std::fs::remove_file(&part);
    }
    written.map_err(io)
}

fn stroke_id(op_id: &str) -> Result<Uuid, MobileError> {
    Uuid::parse_str(op_id)
        .ok()
        .filter(|id| !id.is_nil())
        .ok_or(MobileError::Unsupported)
}

fn block_edit(target: EditTarget, before: &str, start: usize, end: usize, text: &str) -> BlockEdit {
    match target {
        EditTarget::Paragraph { block } => BlockEdit::Paragraph {
            block,
            start,
            end,
            text: text.into(),
        },
        // A cell is typed anew, so that a number becomes a number and a formula a formula.
        EditTarget::Cell { sheet, row, col } => BlockEdit::Cell {
            sheet,
            row,
            col,
            text: [&before[..start], text, &before[end..]].concat(),
        },
    }
}

/// Add the strokes to a PDF as ink annotations, which every reader shows. The bytes of the file
/// stay as they are in front of them, so earlier signatures can still be checked.
fn draw_ink(bytes: Vec<u8>, strokes: &[(Uuid, u32, InkStroke)]) -> Result<Vec<u8>, MobileError> {
    use wathaeq_core::marks::Drawing;
    use wathaeq_core::{Document, EditSession, MarkKind, NewMark, SaveMode};
    let fault = |error: wathaeq_core::Error| match error {
        wathaeq_core::Error::BudgetExceeded(_) => MobileError::BudgetExceeded,
        _ => MobileError::Unsupported,
    };
    let document = Arc::new(Document::open(bytes.clone(), adapters::pdf_limits()).map_err(fault)?);
    let mut session = EditSession::from_document(Arc::clone(&document), bytes);
    if session.comment_notice().is_refusal() {
        return Err(MobileError::Unsupported);
    }
    for (_, surface, stroke) in strokes {
        let page = *surface as usize;
        let widths = stroke
            .curves
            .iter()
            .flat_map(|curve| [curve.width_start, curve.width_end]);
        let count = stroke.curves.len() as f64 * 2.0;
        let mut spacing = 1.5;
        let mut line = flatten(&stroke.curves, spacing);
        while line.len() > MAX_INK_POINTS {
            spacing *= 2.0;
            line = flatten(&stroke.curves, spacing);
        }
        let points = line
            .into_iter()
            .map(|[x, y]| {
                document
                    .display_to_user(page, x as f32, y as f32)
                    .map(|(x, y)| [x, y])
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(fault)?;
        let [_, red, green, blue] = stroke.color.to_be_bytes();
        let mark = NewMark {
            kind: MarkKind::Ink,
            quads: Vec::new(),
            color: [red, green, blue],
            text: String::new(),
            author: String::new(),
            date: String::new(),
        };
        let drawing = Drawing {
            points,
            // One annotation has one width: the mean of the pressed ones.
            width: (widths.map(f64::from).sum::<f64>() / count).clamp(0.1, 100.0),
            opacity: 1.0,
            fill: None,
        };
        session.add_drawing(page, mark, drawing).map_err(fault)?;
    }
    session.save_bytes(SaveMode::Incremental).map_err(fault)
}

/// A stroke as one line of numbers, in hundredths of a unit.
fn encode_ink(stroke: &InkStroke) -> String {
    let mut numbers: Vec<i64> = vec![1, i64::from(stroke.color)];
    for curve in &stroke.curves {
        let values = [
            curve.x0,
            curve.y0,
            curve.x1,
            curve.y1,
            curve.x2,
            curve.y2,
            curve.x3,
            curve.y3,
            curve.width_start,
            curve.width_end,
        ];
        numbers.extend(values.map(|value| (f64::from(value) * 100.0).round() as i64));
    }
    let numbers: Vec<String> = numbers.iter().map(i64::to_string).collect();
    numbers.join(" ")
}

fn decode_ink(data: &str) -> Option<InkStroke> {
    let numbers = data
        .split(' ')
        .map(|number| number.parse::<i64>().ok())
        .collect::<Option<Vec<_>>>()?;
    let (head, curves) = numbers.split_at_checked(2)?;
    if head[0] != 1 || curves.len() % 10 != 0 {
        return None;
    }
    let stroke = InkStroke {
        color: u32::try_from(head[1]).ok()?,
        curves: curves
            .as_chunks::<10>()
            .0
            .iter()
            .map(|chunk| {
                let value = |at: usize| (chunk[at] as f64 / 100.0) as f32;
                InkCurve {
                    x0: value(0),
                    y0: value(1),
                    x1: value(2),
                    y1: value(3),
                    x2: value(4),
                    y2: value(5),
                    x3: value(6),
                    y3: value(7),
                    width_start: value(8),
                    width_end: value(9),
                }
            })
            .collect(),
    };
    stroke.check().ok()?;
    Some(stroke)
}

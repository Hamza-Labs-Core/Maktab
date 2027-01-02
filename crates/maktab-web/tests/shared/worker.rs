// Imports, the host rig and manifest fixtures shared by `worker.rs` and
// `worker_telemetry.rs` through `include!` inside a `shared` module, so everything
// here is visible to the including crate.
pub(crate) use crate::support::{base_pack, BuiltPack};
pub(crate) use maktab_protocol::web::frame::{
    engine_release, paragraphs_tag, release_tag, Command, Envelope, FrameMeta, PixelMode, Reply,
    Request, TextEdit, Viewport, MAX_COMMAND_TEXT_BYTES, PROTOCOL_VERSION, WEB_RELEASE,
};
pub(crate) use maktab_protocol::web::pack::{hex, FaceFamily, PackId, PackRef};
pub(crate) use maktab_protocol::web::scene::RedrawnArea;
pub(crate) use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
pub(crate) use maktab_wasm::adapter::TestAdapter;
pub(crate) use maktab_wasm::dispatch::{Dispatcher, Inbound, Payload};
pub(crate) use maktab_web::compositor::{
    plan_tiles, FrameLedger, FRAME_CREDITS, MAX_FRAME_CACHE_BYTES,
};
pub(crate) use maktab_web::font_cache::{
    verify_pack, LoadAction, PackLoader, PackSource, ReleaseManifest, PACK_DATABASE, PACK_STORE,
};
pub(crate) use maktab_web::graphemes::diff_edit;
pub(crate) use maktab_web::recovery::{
    recovery_bundle, DocSource, Entry, Journal, JOURNAL_CAP_BYTES,
};
pub(crate) use maktab_web::supervisor::{
    apply_text_ops, replay_text, split_text_edit, Arrived, EngineStatus, Fault, HostAction, Stage,
    WorkerSupervisor, BOLD_WAIT_MS, EDIT_WATCHDOG_MS, MAX_AUTO_RESTARTS,
};
pub(crate) use std::collections::VecDeque;
pub(crate) use std::rc::Rc;

pub(crate) const SENTINEL: &str = "TOP_SECRET_DOCUMENT_BODY_VAULT_KEY_XYZ";
pub(crate) const SESSION: [u8; 16] = *b"SESSION-NONCE-16";
pub(crate) const WORKER_PATH: &str = "/assets/worker-nosos.0123456789ab.js";

pub(crate) fn view(w: u32, h: u32) -> Viewport {
    Viewport {
        x: 0,
        y: 0,
        w,
        h,
        scale: Viewport::UNIT_SCALE,
        font_epoch: 0,
    }
}

pub(crate) fn insert(at: u32, text: &str) -> Command {
    Command::Text(TextEdit {
        block: 0,
        start: at,
        end: at,
        text: text.to_owned(),
    })
}

/// Plays the browser host for one supervisor.
pub(crate) struct Rig {
    pub(crate) sup: WorkerSupervisor,
    pub(crate) engine: WebEngine,
    pub(crate) base: BuiltPack,
    pub(crate) worker: Option<(u32, Dispatcher<TestAdapter>)>,
    pub(crate) worker_release: &'static str,
    /// The worker is of this release, from before paragraphs could be set.
    pub(crate) no_paragraphs: bool,
    /// The worker of sheets is of this release, from before results could be out of date.
    pub(crate) no_old_results: bool,
    pub(crate) bitmap: bool,
    /// Posts are queued instead of delivered, to keep requests in flight.
    pub(crate) hold: bool,
    pub(crate) held: VecDeque<HostAction>,
    /// The worker handles requests but its replies are lost.
    pub(crate) drop_replies: bool,
    /// Replayed acknowledgements come back with a different state fingerprint.
    pub(crate) tamper: bool,
    /// The worker traps when it receives this paint request of its generation.
    pub(crate) trap_on_paint: Option<usize>,
    pub(crate) paints: usize,
    pub(crate) auto_fonts: bool,
    pub(crate) spawned: Vec<u32>,
    pub(crate) terminated: Vec<u32>,
    pub(crate) posts: Vec<(Request, bool)>,
    pub(crate) watches: Vec<(u32, u32, u32)>,
    pub(crate) pack_requests: Vec<PackId>,
    pub(crate) statuses: Vec<EngineStatus>,
    pub(crate) drawn: Vec<(FrameMeta, i32, i32)>,
    /// The parts of sharp pictures that were drawn, where, and whether one was the last.
    pub(crate) sharp: Vec<(FrameMeta, i32, i32, bool)>,
    /// The shell cannot draw them.
    pub(crate) fail_sharp: bool,
    /// What was drawn into the sharp picture on screen.
    pub(crate) patched: Vec<Vec<RedrawnArea>>,
    /// How often the shell was told to ask for a sharp picture in a while.
    pub(crate) rests: usize,
    pub(crate) discarded: usize,
    pub(crate) rejected: Vec<WebErrorCode>,
    pub(crate) export_failed: Vec<WebErrorCode>,
    pub(crate) exported: Vec<Vec<u8>>,
    pub(crate) patches: usize,
    pub(crate) tables_created: usize,
    pub(crate) carets: usize,
    pub(crate) caret_failed: Vec<WebErrorCode>,
    /// Refused sheet jumps and viewports: was it a jump, its epoch and its number.
    pub(crate) nav_failed: Vec<(bool, u32, u64)>,
    pub(crate) inspect_failed: Vec<WebErrorCode>,
    pub(crate) slide_failed: Vec<(u64, WebErrorCode)>,
    /// How many frames were drawn when the shell was told that a left text is on the page.
    pub(crate) text_drawn: Vec<usize>,
    /// How often it was told that a left text will not be there.
    pub(crate) text_not_drawn: usize,
    /// Every picture is refused, and may be asked for once more.
    pub(crate) refuse_pictures: bool,
    pub(crate) faces: Vec<(FaceFamily, Vec<u8>)>,
    pub(crate) bold_faces: Vec<(FaceFamily, Vec<u8>)>,
    /// The pack with the bold font. Without it a request for it fails.
    pub(crate) weights: Option<BuiltPack>,
    /// A request for the bold font is never answered.
    pub(crate) stalled_weights: bool,
    /// The worker gets the bold font with a fault in it, and does not take it.
    pub(crate) refuse_weights: bool,
    /// What the side panel was told.
    pub(crate) studio: Vec<HostAction>,
    /// Files with all letters of a mail merge.
    pub(crate) letters: Vec<Vec<u8>>,
}

impl Rig {
    pub(crate) fn new(engine: WebEngine) -> Self {
        let base = base_pack();
        Self {
            sup: WorkerSupervisor::new(
                engine,
                WORKER_PATH.to_owned(),
                vec![base.key],
                SESSION,
                false,
            ),
            engine,
            base,
            worker: None,
            worker_release: WEB_RELEASE,
            no_paragraphs: false,
            no_old_results: false,
            bitmap: false,
            hold: false,
            held: VecDeque::new(),
            drop_replies: false,
            tamper: false,
            trap_on_paint: None,
            paints: 0,
            auto_fonts: true,
            spawned: Vec::new(),
            terminated: Vec::new(),
            posts: Vec::new(),
            watches: Vec::new(),
            pack_requests: Vec::new(),
            statuses: Vec::new(),
            drawn: Vec::new(),
            sharp: Vec::new(),
            fail_sharp: false,
            patched: Vec::new(),
            rests: 0,
            discarded: 0,
            rejected: Vec::new(),
            export_failed: Vec::new(),
            exported: Vec::new(),
            patches: 0,
            tables_created: 0,
            carets: 0,
            caret_failed: Vec::new(),
            nav_failed: Vec::new(),
            inspect_failed: Vec::new(),
            slide_failed: Vec::new(),
            text_drawn: Vec::new(),
            text_not_drawn: 0,
            refuse_pictures: false,
            faces: Vec::new(),
            bold_faces: Vec::new(),
            weights: None,
            stalled_weights: false,
            refuse_weights: false,
            studio: Vec::new(),
            letters: Vec::new(),
        }
    }

    /// A blank right-to-left document, opened and ready.
    pub(crate) fn ready() -> Self {
        let mut rig = Self::new(WebEngine::Nosos);
        let actions = rig.sup.start(DocSource::Blank { rtl: true });
        rig.run(actions);
        assert_eq!(rig.sup.stage(), Stage::Ready);
        rig
    }

    pub(crate) fn run(&mut self, actions: Vec<HostAction>) {
        self.run_with(actions, None);
    }

    pub(crate) fn run_with(&mut self, actions: Vec<HostAction>, payload: Option<Payload>) {
        let mut queue: VecDeque<HostAction> = actions.into();
        let mut payload = payload;
        while let Some(action) = queue.pop_front() {
            match action {
                HostAction::Spawn { generation, path } => {
                    assert_eq!(path, WORKER_PATH);
                    let mut dispatcher = Dispatcher::new(
                        self.engine,
                        release_tag(self.worker_release),
                        TestAdapter::new(self.engine),
                    );
                    dispatcher.set_bitmap_capable(self.bitmap);
                    self.worker = Some((generation, dispatcher));
                    self.paints = 0;
                    self.spawned.push(generation);
                    queue.extend(self.sup.booted(generation));
                }
                HostAction::Terminate { generation } => {
                    if self
                        .worker
                        .as_ref()
                        .is_some_and(|(live, _)| *live == generation)
                    {
                        self.worker = None;
                    }
                    self.terminated.push(generation);
                }
                HostAction::Post { .. } if self.hold => self.held.push_back(action),
                HostAction::Post {
                    generation,
                    header,
                    attachment,
                } => self.deliver(generation, &header, attachment.as_deref()),
                HostAction::Watch {
                    generation,
                    request,
                    ms,
                } => self.watches.push((generation, request, ms)),
                HostAction::LoadPack(id) => {
                    self.pack_requests.push(id);
                    if id == PackId::Weights && self.stalled_weights {
                        continue;
                    }
                    if id == PackId::Weights {
                        queue.extend(match &self.weights {
                            Some(pack) => {
                                let bytes: Rc<[u8]> = pack.compressed.clone().into();
                                self.sup.pack_loaded(id, bytes)
                            }
                            None => self.sup.pack_failed(id, WebErrorCode::Unsupported),
                        });
                    } else if self.auto_fonts {
                        let bytes: Rc<[u8]> = self.base.compressed.clone().into();
                        queue.extend(self.sup.pack_loaded(id, bytes));
                    }
                }
                HostAction::Draw { frame, dx, dy } => {
                    assert!(payload.take().is_some(), "a frame is drawn exactly once");
                    self.drawn.push((frame, dx, dy));
                }
                HostAction::DrawSharp {
                    frame,
                    dx,
                    dy,
                    last,
                } => {
                    assert!(payload.take().is_some(), "a frame is drawn exactly once");
                    if self.fail_sharp {
                        queue.extend(self.sup.drop_sharp(true));
                    } else {
                        self.sharp.push((frame, dx, dy, last));
                    }
                }
                HostAction::PatchSharp { areas, .. } => {
                    assert!(payload.take().is_some(), "a frame is drawn exactly once");
                    if self.fail_sharp {
                        queue.extend(self.sup.drop_sharp(true));
                    } else {
                        self.patched.push(areas);
                    }
                }
                HostAction::Sharpen { .. } => self.rests += 1,
                HostAction::Discard => {
                    assert!(payload.take().is_some(), "a payload is closed exactly once");
                    self.discarded += 1;
                }
                HostAction::Exported { len, .. } => match payload.take() {
                    Some(Payload::Bytes(bytes)) => {
                        assert_eq!(bytes.len(), len as usize);
                        self.exported.push(bytes);
                    }
                    other => panic!("export without bytes: {other:?}"),
                },
                HostAction::SceneFace(family) => match payload.take() {
                    Some(Payload::Bytes(bytes)) => self.faces.push((family, bytes)),
                    other => panic!("a font without bytes: {other:?}"),
                },
                HostAction::SceneBoldFace(family) => match payload.take() {
                    Some(Payload::Bytes(bytes)) => self.bold_faces.push((family, bytes)),
                    other => panic!("a font without bytes: {other:?}"),
                },
                HostAction::SceneTextDrawn => self.text_drawn.push(self.drawn.len()),
                HostAction::SceneTextNotDrawn => self.text_not_drawn += 1,
                HostAction::Patch(_) => self.patches += 1,
                HostAction::Copied { .. } => {}
                HostAction::View { .. } => self.carets += 1,
                HostAction::ViewFailed { code, .. } => self.caret_failed.push(code),
                HostAction::SheetNavFailed {
                    jump,
                    nav_epoch,
                    nav_seq,
                } => self.nav_failed.push((jump, nav_epoch, nav_seq)),
                HostAction::ExportFailed(code) => self.export_failed.push(code),
                HostAction::EditRejected(code) => self.rejected.push(code),
                HostAction::Status(status) => self.statuses.push(status),
                HostAction::SceneInspectFailed(code) => self.inspect_failed.push(code),
                HostAction::SceneSlideDetailFailed { slide, code } => {
                    self.slide_failed.push((slide, code));
                }
                HostAction::StudioLetters { len } => match payload.take() {
                    Some(Payload::Bytes(bytes)) => {
                        assert_eq!(bytes.len(), len as usize);
                        self.letters.push(bytes);
                    }
                    other => panic!("letters without bytes: {other:?}"),
                },
                HostAction::Studio { .. }
                | HostAction::StudioFailed { .. }
                | HostAction::StudioRefused(_)
                | HostAction::StudioUnchanged => self.studio.push(action),
                HostAction::SheetTableCreated => self.tables_created += 1,
                HostAction::EditUnchanged { .. }
                | HostAction::PdfDocument(_)
                | HostAction::PdfInspectFailed(_)
                | HostAction::PdfPageMeta { .. }
                | HostAction::PdfPageMetaFailed(_)
                | HostAction::PdfPageFailed
                | HostAction::PdfSearch(_)
                | HostAction::PdfUnlockFailed(_)
                | HostAction::DrawPdfTile { .. }
                | HostAction::PdfTileDiscarded
                | HostAction::SheetWorkbook(_)
                | HostAction::SheetGrid(_)
                | HostAction::SheetHit { .. }
                | HostAction::SheetCell(_)
                | HostAction::SheetClipboard(..)
                | HostAction::SheetEdge(_)
                | HostAction::SheetConflict
                | HostAction::SceneDiagram(_)
                | HostAction::SceneDeck(_)
                | HostAction::SceneSlideDetail { .. }
                | HostAction::SceneHit(_)
                | HostAction::SceneLine { .. }
                | HostAction::SceneTextStyle(_)
                | HostAction::SceneLosses { .. }
                | HostAction::DrawSlideFrame { .. } => {}
            }
        }
        assert!(
            payload.is_none(),
            "a transferred payload was neither drawn nor closed"
        );
    }

    pub(crate) fn deliver(&mut self, generation: u32, header: &[u8], attachment: Option<&[u8]>) {
        let request = Envelope::<Request>::decode(header).expect("the shell sends valid headers");
        let paint = matches!(request.body, Request::Paint(_));
        let slide = matches!(
            request.body,
            Request::Scene(
                maktab_protocol::web::scene::SceneRequest::RenderSlide { .. }
                    | maktab_protocol::web::scene::SceneRequest::RenderTile { .. }
                    | maktab_protocol::web::scene::SceneRequest::Redraw(_)
            )
        );
        if (paint || slide) && self.refuse_pictures {
            let refusal = request.head().with(Reply::Failed {
                code: WebErrorCode::Limit,
                retryable: true,
            });
            self.posts.push((request.body, false));
            let refusal = refusal.encode().unwrap();
            let actions = self.sup.reply(generation, &refusal, Arrived::None);
            return self.run(actions);
        }
        let bold = matches!(request.body, Request::Install(key) if key.id == PackId::Weights);
        let attachment = attachment.filter(|_| !(bold && self.refuse_weights));
        self.posts
            .push((request.body.clone(), attachment.is_some()));
        if paint {
            self.paints += 1;
            if self.trap_on_paint == Some(self.paints) {
                let actions = self.sup.fault(generation, Fault::WorkerError);
                return self.run(actions);
            }
        }
        let Some((live, dispatcher)) = self.worker.as_mut() else {
            return;
        };
        if *live != generation {
            return;
        }
        let inbound = match attachment {
            Some(bytes) => Inbound::Bytes(bytes),
            None if bold => Inbound::Bytes(b"not a font"),
            None => Inbound::None,
        };
        let mut older = request.head().with(request.body.clone());
        let plain = release_tag(WEB_RELEASE);
        let asked = paragraphs_tag(plain);
        let sheets = engine_release(WebEngine::Jadawel, plain);
        match &mut older.body {
            // It is a release like any other to that worker.
            Request::Hello { release, .. } if self.no_paragraphs && *release == asked => {
                *release = release_tag("0.0.0");
            }
            Request::Hello { release, .. } if self.no_old_results && *release == sheets => {
                *release = release_tag("0.0.0");
            }
            _ => {}
        }
        let header = &older.encode().unwrap();
        let Some(mut out) = dispatcher.handle(header, inbound) else {
            return;
        };
        if self.drop_replies {
            return;
        }
        if self.tamper {
            let mut reply = Envelope::<Reply>::decode(&out.header).unwrap();
            if let Reply::Applied { patch, .. } = &mut reply.body {
                patch.fingerprint[0] ^= 0xFF;
                out.header = reply.encode().unwrap();
            }
        }
        let arrived = match &out.payload {
            Payload::None => Arrived::None,
            Payload::Bytes(bytes) => Arrived::Bytes(bytes.len() as u32),
            Payload::Pixels { .. } => Arrived::Bitmap,
        };
        let actions = self.sup.reply(generation, &out.header, arrived);
        let payload = (arrived != Arrived::None).then_some(out.payload);
        self.run_with(actions, payload);
    }

    /// Deliver everything that was held back, in order.
    pub(crate) fn release(&mut self) {
        self.hold = false;
        let held: Vec<HostAction> = self.held.drain(..).collect();
        self.run(held);
    }

    pub(crate) fn edit(&mut self, command: Command) {
        let actions = self.sup.edit(command).expect("the edit is accepted");
        self.run(actions);
    }

    pub(crate) fn fault(&mut self, fault: Fault) {
        let actions = self.sup.fault(self.sup.generation(), fault);
        self.run(actions);
    }

    pub(crate) fn dispatcher(&self) -> &Dispatcher<TestAdapter> {
        &self.worker.as_ref().expect("a live worker").1
    }

    pub(crate) fn applies(&self) -> usize {
        self.posts
            .iter()
            .filter(|(request, _)| matches!(request, Request::Apply(_)))
            .count()
    }
}

pub(crate) fn pack_path(key: &PackRef) -> String {
    format!(
        "/assets/pack-{}.{}.bin",
        key.id.as_str(),
        &hex(&key.br_sha256)[..12]
    )
}

pub(crate) fn manifest_json(key: &PackRef, release: &str, path: &str) -> String {
    serde_json::json!({
        "schema": 1,
        "release": release,
        "protocolVersion": 1,
        "host": "maktab.hamzalabs.dev",
        "launcher": [],
        "assets": {
            "/": { "contentType": "text/html; charset=utf-8", "immutable": false },
            WORKER_PATH: { "contentType": "text/javascript; charset=utf-8", "immutable": true },
            path: { "contentType": "application/octet-stream", "immutable": true },
        },
        "workers": { "nosos": WORKER_PATH },
        "packs": [{
            "id": key.id.as_str(),
            "schema": key.schema,
            "version": key.version,
            "path": path,
            "brLen": key.br_len,
            "rawLen": key.raw_len,
            "brSha256": hex(&key.br_sha256),
            "rawSha256": hex(&key.raw_sha256),
        }],
    })
    .to_string()
}

pub(crate) const MANIFEST_SHA: &str =
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

pub(crate) fn manifest(pack: &BuiltPack) -> ReleaseManifest {
    let json = manifest_json(&pack.key, WEB_RELEASE, &pack_path(&pack.key));
    ReleaseManifest::parse(&json, MANIFEST_SHA).unwrap()
}

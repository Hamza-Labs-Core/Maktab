//! S01-02 shell side: the worker supervisor driven against the real dispatcher, the
//! font pack cache, the recovery journal and the frame ledger.
//!
//! Every fixture is synthetic. The supervisor and the loader are sans-I/O, so this
//! file plays the host: it "spawns" a dispatcher per generation and delivers posts.
#![cfg(not(target_arch = "wasm32"))]

#[path = "../../maktab-wasm/tests/support/mod.rs"]
mod support;

use maktab_protocol::web::frame::{
    release_tag, Command, Envelope, FrameMeta, PixelMode, Reply, Request, TextEdit, Viewport,
    PROTOCOL_VERSION, WEB_RELEASE,
};
use maktab_protocol::web::pack::{hex, PackId, PackRef};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::adapter::TestAdapter;
use maktab_wasm::dispatch::{Dispatcher, Inbound, Payload};
use maktab_web::compositor::{plan_tiles, FrameLedger, FRAME_CREDITS, MAX_FRAME_CACHE_BYTES};
use maktab_web::font_cache::{
    verify_pack, LoadAction, PackLoader, PackSource, ReleaseManifest, PACK_DATABASE, PACK_STORE,
};
use maktab_web::recovery::{recovery_bundle, DocSource, Entry, Journal, JOURNAL_CAP_BYTES};
use maktab_web::supervisor::{
    diff_text_edit, Arrived, EngineStatus, Fault, HostAction, Stage, WorkerSupervisor,
    EDIT_WATCHDOG_MS,
};
use std::collections::VecDeque;
use std::rc::Rc;
use support::{base_pack, BuiltPack};

const SENTINEL: &str = "TOP_SECRET_DOCUMENT_BODY_VAULT_KEY_XYZ";
const SESSION: [u8; 16] = *b"SESSION-NONCE-16";
const WORKER_PATH: &str = "/assets/worker-nosos.0123456789ab.js";

fn view(w: u32, h: u32) -> Viewport {
    Viewport {
        x: 0,
        y: 0,
        w,
        h,
        scale: Viewport::UNIT_SCALE,
        font_epoch: 0,
    }
}

fn insert(at: u32, text: &str) -> Command {
    Command::Text(TextEdit {
        block: 0,
        start: at,
        end: at,
        text: text.to_owned(),
    })
}

/// Plays the browser host for one supervisor.
struct Rig {
    sup: WorkerSupervisor,
    engine: WebEngine,
    base: BuiltPack,
    worker: Option<(u32, Dispatcher<TestAdapter>)>,
    worker_release: &'static str,
    bitmap: bool,
    /// Posts are queued instead of delivered, to keep requests in flight.
    hold: bool,
    held: VecDeque<HostAction>,
    /// The worker handles requests but its replies are lost.
    drop_replies: bool,
    /// Replayed acknowledgements come back with a different state fingerprint.
    tamper: bool,
    auto_fonts: bool,
    spawned: Vec<u32>,
    terminated: Vec<u32>,
    posts: Vec<(Request, bool)>,
    watches: Vec<(u32, u32, u32)>,
    pack_requests: Vec<PackId>,
    statuses: Vec<EngineStatus>,
    drawn: Vec<(FrameMeta, i32, i32)>,
    discarded: usize,
    rejected: Vec<WebErrorCode>,
    export_failed: Vec<WebErrorCode>,
    exported: Vec<Vec<u8>>,
    patches: usize,
}

impl Rig {
    fn new(engine: WebEngine) -> Self {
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
            bitmap: false,
            hold: false,
            held: VecDeque::new(),
            drop_replies: false,
            tamper: false,
            auto_fonts: true,
            spawned: Vec::new(),
            terminated: Vec::new(),
            posts: Vec::new(),
            watches: Vec::new(),
            pack_requests: Vec::new(),
            statuses: Vec::new(),
            drawn: Vec::new(),
            discarded: 0,
            rejected: Vec::new(),
            export_failed: Vec::new(),
            exported: Vec::new(),
            patches: 0,
        }
    }

    /// A blank right-to-left document, opened and ready.
    fn ready() -> Self {
        let mut rig = Self::new(WebEngine::Nosos);
        let actions = rig.sup.start(DocSource::Blank { rtl: true });
        rig.run(actions);
        assert_eq!(rig.sup.stage(), Stage::Ready);
        rig
    }

    fn run(&mut self, actions: Vec<HostAction>) {
        self.run_with(actions, None);
    }

    fn run_with(&mut self, actions: Vec<HostAction>, payload: Option<Payload>) {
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
                    if self.auto_fonts {
                        let bytes: Rc<[u8]> = self.base.compressed.clone().into();
                        queue.extend(self.sup.pack_loaded(id, bytes));
                    }
                }
                HostAction::Draw { frame, dx, dy } => {
                    assert!(payload.take().is_some(), "a frame is drawn exactly once");
                    self.drawn.push((frame, dx, dy));
                }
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
                HostAction::Patch(_) => self.patches += 1,
                HostAction::Selection(_) => {}
                HostAction::ExportFailed(code) => self.export_failed.push(code),
                HostAction::EditRejected(code) => self.rejected.push(code),
                HostAction::Status(status) => self.statuses.push(status),
            }
        }
        assert!(
            payload.is_none(),
            "a transferred payload was neither drawn nor closed"
        );
    }

    fn deliver(&mut self, generation: u32, header: &[u8], attachment: Option<&[u8]>) {
        let request = Envelope::<Request>::decode(header).expect("the shell sends valid headers");
        self.posts.push((request.body, attachment.is_some()));
        let Some((live, dispatcher)) = self.worker.as_mut() else {
            return;
        };
        if *live != generation {
            return;
        }
        let inbound = attachment.map_or(Inbound::None, Inbound::Bytes);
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
    fn release(&mut self) {
        self.hold = false;
        let held: Vec<HostAction> = self.held.drain(..).collect();
        self.run(held);
    }

    fn edit(&mut self, command: Command) {
        let actions = self.sup.edit(command).expect("the edit is accepted");
        self.run(actions);
    }

    fn fault(&mut self, fault: Fault) {
        let actions = self.sup.fault(self.sup.generation(), fault);
        self.run(actions);
    }

    fn dispatcher(&self) -> &Dispatcher<TestAdapter> {
        &self.worker.as_ref().expect("a live worker").1
    }

    fn applies(&self) -> usize {
        self.posts
            .iter()
            .filter(|(request, _)| matches!(request, Request::Apply(_)))
            .count()
    }
}

#[test]
fn a_blank_document_boots_installs_fonts_opens_and_presents_one_frame() {
    let mut rig = Rig::new(WebEngine::Nosos);
    let actions = rig.sup.set_viewport(view(320, 96));
    rig.run(actions);
    assert!(
        rig.posts.is_empty(),
        "nothing is sent before a worker exists"
    );

    let actions = rig.sup.start(DocSource::Blank { rtl: true });
    rig.run(actions);

    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.spawned, [1]);
    assert_eq!(rig.pack_requests, [PackId::Base]);
    assert_eq!(
        rig.statuses,
        [
            EngineStatus::LoadingFonts,
            EngineStatus::Opening,
            EngineStatus::Ready
        ]
    );
    // Handshake first, then the pack, then the document. Only the pack is transferred.
    let kinds: Vec<&str> = rig
        .posts
        .iter()
        .map(|(request, _)| request.name())
        .collect();
    assert_eq!(kinds[..3], ["hello", "install", "new"]);
    assert_eq!(
        rig.posts.iter().filter(|(_, attached)| *attached).count(),
        1
    );
    let caps = rig.sup.caps().unwrap();
    assert_eq!(caps.engine, WebEngine::Nosos);
    assert_eq!(caps.pixel, PixelMode::StraightRgba8);

    assert_eq!(rig.drawn.len(), 1);
    let (frame, dx, dy) = rig.drawn[0];
    assert_eq!((frame.w, frame.h, dx, dy), (320, 96, 0, 0));
    assert_eq!(rig.sup.ledger().presented(), 1);
    assert_eq!(rig.sup.ledger().live(), 0);
    assert_eq!(rig.dispatcher().live_leases(), 0, "the lease was returned");
    assert!(rig.patches >= 1, "semantics are described once ready");
}

#[test]
fn a_bitmap_capable_pair_negotiates_bitmap_frames() {
    let mut rig = Rig::new(WebEngine::Nosos);
    rig.bitmap = true;
    rig.sup = WorkerSupervisor::new(
        WebEngine::Nosos,
        WORKER_PATH.to_owned(),
        vec![rig.base.key],
        SESSION,
        true,
    );
    let actions = rig.sup.set_viewport(view(64, 32));
    rig.run(actions);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    assert_eq!(rig.sup.caps().unwrap().pixel, PixelMode::Bitmap);
    assert_eq!(rig.drawn.len(), 1);
    assert_eq!(rig.drawn[0].0.mode, PixelMode::Bitmap);
}

#[test]
fn an_opened_file_is_transferred_as_a_copy_and_kept_for_recovery() {
    let mut rig = Rig::new(WebEngine::Nosos);
    let bytes: Rc<[u8]> = Rc::from(format!("{SENTINEL}\nسطر").as_bytes());
    let actions = rig.sup.start(DocSource::Bytes {
        format: LocalFormat::PlainText,
        bytes: bytes.clone(),
    });
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert!(rig.sup.meta().unwrap().editable);
    assert!(matches!(
        rig.posts[2],
        (
            Request::Open {
                format: LocalFormat::PlainText,
                ..
            },
            true
        )
    ));

    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.spawned, [1, 2]);
    // The retained original is still whole after the first worker consumed its copy.
    assert_eq!(&*bytes, format!("{SENTINEL}\nسطر").as_bytes());
    let bundle = rig.sup.recovery_copy().unwrap();
    assert!(bundle
        .windows(SENTINEL.len())
        .any(|window| window == SENTINEL.as_bytes()));
}

#[test]
fn only_one_edit_is_outstanding_and_acknowledgements_arrive_in_order() {
    let mut rig = Rig::ready();
    rig.hold = true;
    rig.edit(insert(0, "a"));
    rig.edit(insert(1, "b"));
    rig.edit(insert(2, "c"));
    let held_applies = rig
        .held
        .iter()
        .filter(|action| {
            matches!(action, HostAction::Post { header, .. }
                if matches!(Envelope::<Request>::decode(header).unwrap().body, Request::Apply(_)))
        })
        .count();
    assert_eq!(
        held_applies, 1,
        "later edits wait for the first acknowledgement"
    );
    assert!(rig.sup.has_edit_in_flight());
    assert_eq!(rig.sup.rev(), 0);

    rig.release();
    assert_eq!(rig.applies(), 3);
    assert_eq!(rig.sup.rev(), 3);
    assert_eq!(rig.sup.journal().len(), 3);
    let revisions: Vec<u32> = rig
        .sup
        .journal()
        .entries()
        .iter()
        .map(|entry| entry.next)
        .collect();
    assert_eq!(revisions, [1, 2, 3]);
    assert_eq!(
        rig.dispatcher().document().fingerprint(),
        Some(rig.sup.fingerprint())
    );
    assert!(!rig.sup.has_edit_in_flight());
}

#[test]
fn a_trap_after_acknowledgement_restarts_once_and_replays_to_the_same_state() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "مرحبا"));
    rig.edit(insert(0, "A12 "));
    let (rev, fingerprint) = (rig.sup.rev(), rig.sup.fingerprint());
    assert_eq!(rev, 2);

    rig.fault(Fault::WorkerError);

    assert_eq!(rig.spawned, [1, 2]);
    assert_eq!(rig.terminated, [1]);
    assert_eq!(rig.sup.generation(), 2);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.rev(), rev);
    assert_eq!(rig.sup.fingerprint(), fingerprint);
    assert_eq!(rig.dispatcher().document().fingerprint(), Some(fingerprint));
    assert_eq!(rig.dispatcher().rev(), rev);
    assert!(rig.sup.drafts().is_empty());
    assert!(rig.statuses.contains(&EngineStatus::Recovering));
    assert_eq!(rig.statuses.last(), Some(&EngineStatus::Ready));

    // Editing continues on the recovered state.
    rig.edit(insert(0, "x"));
    assert_eq!(rig.sup.rev(), 3);
}

#[test]
fn a_trap_before_acknowledgement_keeps_the_edit_as_a_pending_draft() {
    let mut rig = Rig::ready();
    rig.hold = true;
    rig.edit(insert(0, "draft"));
    rig.edit(insert(5, " more"));
    rig.hold = false;
    rig.held.clear();

    rig.fault(Fault::WorkerError);

    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.rev(), 0, "an unacknowledged edit is never replayed");
    assert!(rig.sup.journal().is_empty());
    assert_eq!(rig.sup.journal().remaining(), JOURNAL_CAP_BYTES);
    assert_eq!(rig.sup.drafts().len(), 2);
    // New edits wait until the drafts are retried or discarded, so order is kept.
    assert_eq!(rig.sup.edit(insert(0, "z")), Err(WebErrorCode::Conflict));

    let actions = rig.sup.retry_drafts();
    rig.run(actions);
    assert!(rig.sup.drafts().is_empty());
    assert_eq!(rig.sup.rev(), 2);
    assert_eq!(rig.sup.journal().len(), 2);
}

#[test]
fn an_ambiguous_acknowledgement_is_never_applied_twice() {
    let mut rig = Rig::ready();
    rig.drop_replies = true;
    rig.edit(insert(0, "once"));
    // The worker committed the edit, but the shell never heard back.
    assert_eq!(rig.dispatcher().rev(), 1);
    assert_eq!(rig.sup.rev(), 0);
    rig.drop_replies = false;

    rig.fault(Fault::Watchdog);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(
        rig.dispatcher().rev(),
        0,
        "the new worker starts from the original"
    );
    assert_eq!(rig.sup.drafts().len(), 1);

    let actions = rig.sup.retry_drafts();
    rig.run(actions);
    assert_eq!(rig.sup.rev(), 1);
    assert_eq!(rig.dispatcher().rev(), 1);
    assert_eq!(rig.sup.journal().len(), 1);
}

#[test]
fn a_second_fault_in_the_same_episode_stops_and_waits_for_an_explicit_retry() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "kept"));
    let fingerprint = rig.sup.fingerprint();

    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    rig.fault(Fault::WorkerError);

    assert_eq!(rig.sup.stage(), Stage::Failed);
    assert_eq!(rig.sup.status(), EngineStatus::Stopped(WebErrorCode::Trap));
    assert_eq!(rig.spawned, [1, 2], "no restart loop");
    assert_eq!(rig.terminated, [1, 2]);
    assert!(rig.worker.is_none());
    assert_eq!(rig.sup.journal().len(), 1, "acknowledged edits are kept");
    assert_eq!(rig.sup.edit(insert(0, "no")), Err(WebErrorCode::Conflict));

    let actions = rig.sup.retry();
    rig.run(actions);
    assert_eq!(rig.spawned, [1, 2, 3]);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.fingerprint(), fingerprint);
}

#[test]
fn an_acknowledged_edit_ends_the_fault_episode() {
    let mut rig = Rig::ready();
    rig.fault(Fault::WorkerError);
    rig.edit(insert(0, "progress"));
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.spawned, [1, 2, 3]);
    assert_eq!(rig.sup.rev(), 1);
}

#[test]
fn a_trap_during_replay_stops_without_looping() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "kept"));
    rig.hold = true;
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.generation(), 2);
    assert_ne!(rig.sup.stage(), Stage::Ready);

    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Failed);
    assert_eq!(rig.spawned, [1, 2]);
    assert_eq!(rig.sup.journal().len(), 1);
    assert!(rig.sup.recovery_copy().is_some());
}

#[test]
fn a_replay_that_does_not_reproduce_the_acknowledged_state_is_refused() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "kept"));
    rig.tamper = true;
    rig.fault(Fault::WorkerError);

    assert_eq!(rig.sup.stage(), Stage::Failed);
    assert_eq!(
        rig.sup.status(),
        EngineStatus::Stopped(WebErrorCode::Conflict)
    );
    assert!(rig.worker.is_none(), "a diverged worker is terminated");
    assert_eq!(rig.sup.journal().len(), 1);
}

#[test]
fn the_watchdog_restarts_a_silent_worker_and_ignores_answered_requests() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "a"));
    let (generation, answered, ms) = *rig.watches.last().unwrap();
    assert_eq!(ms, EDIT_WATCHDOG_MS);
    // The request was answered, so its timer does nothing when it fires.
    assert!(rig.sup.timed_out(generation, answered).is_empty());
    assert_eq!(rig.spawned, [1]);

    rig.drop_replies = true;
    rig.edit(insert(1, "b"));
    rig.drop_replies = false;
    let (generation, silent, _) = *rig.watches.last().unwrap();

    // A hidden tab is throttled: the timer is re-armed instead of killing the worker.
    let actions = rig.sup.set_visible(false);
    rig.run(actions);
    let rearmed = rig.sup.timed_out(generation, silent);
    assert_eq!(
        rearmed,
        [HostAction::Watch {
            generation,
            request: silent,
            ms: EDIT_WATCHDOG_MS
        }]
    );
    let actions = rig.sup.set_visible(true);
    rig.run(actions);

    let actions = rig.sup.timed_out(generation, silent);
    rig.run(actions);
    assert_eq!(rig.spawned, [1, 2]);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.rev(), 1);
    assert_eq!(rig.sup.drafts().len(), 1);
    // A timer of the old generation is ignored.
    assert!(rig.sup.timed_out(generation, silent).is_empty());
}

#[test]
fn a_worker_that_never_boots_trips_the_boot_watchdog() {
    let mut rig = Rig::new(WebEngine::Nosos);
    rig.hold = true;
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    let (generation, request, _) = rig.watches[0];
    assert_eq!((generation, request), (1, 0));
    let actions = rig.sup.timed_out(generation, request);
    rig.run(actions);
    assert_eq!(rig.spawned, [1, 2]);
    let actions = rig.sup.timed_out(2, 0);
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Failed);
    assert_eq!(
        rig.sup.status(),
        EngineStatus::Stopped(WebErrorCode::TimedOut)
    );
}

#[test]
fn replies_of_a_stale_generation_or_a_foreign_session_are_closed_and_ignored() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "a"));
    rig.fault(Fault::WorkerError);
    let before = (rig.sup.rev(), rig.sup.fingerprint(), rig.sup.outstanding());

    let frame = Reply::Frame(FrameMeta {
        lease: 9,
        x: 0,
        y: 0,
        w: 4,
        h: 4,
        stride: 16,
        partial: false,
        mode: PixelMode::Bitmap,
    });
    let envelope = |session: [u8; 16], generation: u32| Envelope {
        v: PROTOCOL_VERSION,
        session,
        generation,
        request: 1,
        rev: 0,
        view: 0,
        body: frame.clone(),
    };
    // Posted by the terminated worker before it died.
    let stale = envelope(SESSION, 1).encode().unwrap();
    assert_eq!(
        rig.sup.reply(1, &stale, Arrived::Bitmap),
        [HostAction::Discard]
    );
    // Addressed to the live generation, but stamped with the old one.
    assert_eq!(
        rig.sup.reply(2, &stale, Arrived::Bitmap),
        [HostAction::Discard]
    );
    let foreign = envelope([9; 16], 2).encode().unwrap();
    assert_eq!(
        rig.sup.reply(2, &foreign, Arrived::Bitmap),
        [HostAction::Discard]
    );

    assert_eq!(rig.sup.generation(), 2);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(
        before,
        (rig.sup.rev(), rig.sup.fingerprint(), rig.sup.outstanding())
    );
}

#[test]
fn a_garbled_reply_or_a_wrong_attachment_invalidates_the_generation() {
    let mut rig = Rig::ready();
    let actions = rig.sup.reply(1, SENTINEL.as_bytes(), Arrived::None);
    rig.run(actions);
    assert_eq!(rig.spawned, [1, 2], "an undecodable header is a fault");
    assert_eq!(rig.sup.stage(), Stage::Ready);

    // A frame header without its attachment, on a fresh episode.
    rig.edit(insert(0, "a"));
    rig.hold = true;
    let actions = rig.sup.set_viewport(view(8, 8));
    rig.run(actions);
    let paint = rig
        .held
        .iter()
        .find_map(|action| match action {
            HostAction::Post { header, .. } => {
                let envelope = Envelope::<Request>::decode(header).unwrap();
                matches!(envelope.body, Request::Paint(_)).then_some(envelope)
            }
            _ => None,
        })
        .expect("a paint was requested");
    let reply = paint
        .head()
        .with(Reply::Frame(FrameMeta {
            lease: 1,
            x: 0,
            y: 0,
            w: 8,
            h: 8,
            stride: 32,
            partial: false,
            mode: PixelMode::StraightRgba8,
        }))
        .encode()
        .unwrap();
    rig.hold = false;
    rig.held.clear();
    let actions = rig.sup.reply(2, &reply, Arrived::None);
    rig.run(actions);
    assert_eq!(rig.spawned, [1, 2, 3]);
    // The forged frame was never drawn. The recovered worker painted the view itself.
    assert_eq!(rig.drawn.len(), 1);
    assert_eq!(rig.sup.ledger().presented(), 1);
}

#[test]
fn a_trap_while_exporting_fails_the_export_and_recovers() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "saved"));
    let actions = rig.sup.export(LocalFormat::Docx).unwrap();
    rig.run(actions);
    assert_eq!(rig.export_failed, [WebErrorCode::UnsafeExport]);

    rig.hold = true;
    let actions = rig.sup.export(LocalFormat::Docx).unwrap();
    rig.run(actions);
    rig.hold = false;
    rig.held.clear();
    rig.fault(Fault::WorkerError);
    assert_eq!(
        rig.export_failed,
        [WebErrorCode::UnsafeExport, WebErrorCode::Trap]
    );
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.rev(), 1);
}

#[test]
fn a_text_document_exports_its_bytes_as_one_transferred_buffer() {
    let mut rig = Rig::new(WebEngine::Nosos);
    let actions = rig.sup.start(DocSource::Bytes {
        format: LocalFormat::PlainText,
        bytes: Rc::from("one".as_bytes()),
    });
    rig.run(actions);
    rig.edit(insert(3, " two"));
    let actions = rig.sup.export(LocalFormat::PlainText).unwrap();
    rig.run(actions);
    assert_eq!(rig.exported, [b"one two".to_vec()]);
}

#[test]
fn a_skewed_worker_release_never_receives_the_document() {
    let mut rig = Rig::new(WebEngine::Nosos);
    rig.worker_release = "0.1.0-s01-01";
    let actions = rig.sup.start(DocSource::Bytes {
        format: LocalFormat::PlainText,
        bytes: Rc::from(SENTINEL.as_bytes()),
    });
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Failed);
    assert_eq!(
        rig.sup.status(),
        EngineStatus::Stopped(WebErrorCode::BadVersion)
    );
    assert_eq!(
        rig.spawned,
        [1],
        "version skew is not retried automatically"
    );
    assert!(rig.pack_requests.is_empty());
    assert!(rig.posts.iter().all(|(_, attached)| !attached));
}

#[test]
fn a_missing_base_pack_stops_with_the_input_intact_and_can_be_retried() {
    let mut rig = Rig::new(WebEngine::Nosos);
    rig.auto_fonts = false;
    let actions = rig.sup.start(DocSource::Bytes {
        format: LocalFormat::PlainText,
        bytes: Rc::from("kept".as_bytes()),
    });
    rig.run(actions);
    assert_eq!(rig.sup.status(), EngineStatus::LoadingFonts);
    assert!(
        rig.posts.iter().all(|(_, attached)| !attached),
        "the document is not sent before fonts are installed"
    );

    let actions = rig.sup.pack_failed(PackId::Base, WebErrorCode::MissingFont);
    rig.run(actions);
    assert_eq!(rig.sup.status(), EngineStatus::FontsUnavailable);
    assert_eq!(rig.sup.stage(), Stage::Failed);
    assert_eq!(rig.spawned, [1], "a font failure is not a worker fault");

    rig.auto_fonts = true;
    let actions = rig.sup.retry();
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    let actions = rig.sup.export(LocalFormat::PlainText).unwrap();
    rig.run(actions);
    assert_eq!(rig.exported, [b"kept".to_vec()]);
}

#[test]
fn a_corrupt_pack_is_refused_by_the_worker_and_fails_closed() {
    let mut rig = Rig::new(WebEngine::Nosos);
    rig.auto_fonts = false;
    let actions = rig.sup.start(DocSource::Blank { rtl: true });
    rig.run(actions);
    let mut corrupt = rig.base.compressed.clone();
    corrupt[5] ^= 0x40;
    let actions = rig.sup.pack_loaded(PackId::Base, corrupt.into());
    rig.run(actions);
    assert_eq!(rig.sup.status(), EngineStatus::FontsUnavailable);
    assert!(!rig
        .posts
        .iter()
        .any(|(request, _)| matches!(request, Request::New { .. })));
}

#[test]
fn an_edit_that_cannot_be_journaled_is_never_sent() {
    let mut rig = Rig::new(WebEngine::Nosos);
    rig.sup = WorkerSupervisor::new(
        WebEngine::Nosos,
        WORKER_PATH.to_owned(),
        vec![rig.base.key],
        SESSION,
        false,
    )
    .with_journal(Journal::new(64));
    let actions = rig.sup.start(DocSource::Blank { rtl: true });
    rig.run(actions);

    let before = rig.applies();
    assert_eq!(
        rig.sup.edit(insert(0, &"x".repeat(100))),
        Err(WebErrorCode::Limit)
    );
    assert_eq!(rig.applies(), before);
    rig.edit(insert(0, "ok"));
    assert_eq!(rig.sup.rev(), 1);
    assert!(rig.sup.journal().used() > 0);
    // A command of another engine family is refused before it is queued.
    assert_eq!(
        rig.sup
            .edit(Command::Pdf(maktab_protocol::web::frame::PdfEdit {
                page: 0,
                quarter_turns: 1
            })),
        Err(WebErrorCode::Unsupported)
    );
}

#[test]
fn a_refused_edit_leaves_the_document_and_the_journal_unchanged() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "ab"));
    // Byte 9 is past the end of the block, so the worker refuses it atomically.
    rig.edit(insert(9, "x"));
    assert_eq!(rig.rejected, [WebErrorCode::Conflict]);
    assert_eq!(rig.sup.rev(), 1);
    assert_eq!(rig.sup.journal().len(), 1);
    assert!(!rig.sup.has_edit_in_flight());
    rig.edit(insert(2, "c"));
    assert_eq!(rig.sup.rev(), 2);
}

#[test]
fn a_stale_frame_is_closed_its_lease_returned_and_the_newest_view_painted() {
    let mut rig = Rig::ready();
    rig.hold = true;
    let actions = rig.sup.set_viewport(view(64, 32));
    rig.run(actions);
    let actions = rig.sup.set_viewport(view(96, 48));
    rig.run(actions);
    let actions = rig.sup.set_viewport(view(128, 64));
    rig.run(actions);

    rig.release();

    assert_eq!(
        rig.discarded, 1,
        "the frame of the superseded view is closed"
    );
    assert_eq!(rig.drawn.len(), 1, "intermediate views are collapsed");
    assert_eq!((rig.drawn[0].0.w, rig.drawn[0].0.h), (128, 64));
    assert_eq!(rig.sup.ledger().presented(), 1);
    assert_eq!(rig.sup.ledger().discarded(), 1);
    assert_eq!(rig.sup.ledger().live(), 0);
    assert_eq!(rig.dispatcher().live_leases(), 0);
}

#[test]
fn a_hidden_tab_paints_nothing_until_it_is_visible_again() {
    let mut rig = Rig::ready();
    let actions = rig.sup.set_visible(false);
    rig.run(actions);
    let actions = rig.sup.set_viewport(view(64, 32));
    rig.run(actions);
    rig.edit(insert(0, "hidden"));
    assert!(rig.drawn.is_empty());
    let actions = rig.sup.set_visible(true);
    rig.run(actions);
    assert_eq!(rig.drawn.len(), 1);
}

#[test]
fn frames_orphaned_by_a_restart_are_abandoned_not_released() {
    let mut rig = Rig::ready();
    let actions = rig.sup.set_viewport(view(64, 32));
    rig.run(actions);
    assert_eq!(rig.drawn.len(), 1);
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.ledger().live(), 0);
    assert_eq!(rig.drawn.len(), 2, "the recovered worker repaints the view");
    assert_eq!(rig.dispatcher().live_leases(), 0);
}

#[test]
fn closing_terminates_the_worker_and_drops_everything() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, SENTINEL));
    let actions = rig.sup.close();
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Idle);
    assert_eq!(rig.terminated, [1]);
    assert!(rig.worker.is_none());
    assert!(rig.sup.journal().is_empty());
    assert!(rig.sup.recovery_copy().is_none());
    assert!(rig.sup.fault(1, Fault::WorkerError).is_empty());
}

#[test]
fn text_differences_are_single_edits_on_character_boundaries() {
    assert_eq!(diff_text_edit("same", "same", 0), None);
    let edit = diff_text_edit("", "مرحبا", 3).unwrap();
    assert_eq!((edit.block, edit.start, edit.end), (3, 0, 0));
    assert_eq!(edit.text, "مرحبا");

    // The two strings share the first byte of a two-byte character.
    let edit = diff_text_edit("aب", "aت", 0).unwrap();
    assert_eq!((edit.start, edit.end, edit.text.as_str()), (1, 3, "ت"));

    let edit = diff_text_edit("hello world", "hello brave world", 0).unwrap();
    assert_eq!((edit.start, edit.end, edit.text.as_str()), (6, 6, "brave "));
    let edit = diff_text_edit("aaa", "aa", 0).unwrap();
    assert_eq!((edit.end - edit.start, edit.text.as_str()), (1, ""));
    let edit = diff_text_edit("a\r\nb", "a\nb", 0).unwrap();
    assert_eq!((edit.start, edit.end, edit.text.as_str()), (1, 2, ""));

    for (old, new) in [
        ("abc", "abXc"),
        ("نص عربي", "نص A12 عربي ٣٤"),
        ("abab", "ab"),
        ("x", ""),
    ] {
        let edit = diff_text_edit(old, new, 0).unwrap();
        let mut applied = old.to_owned();
        applied.replace_range(edit.start as usize..edit.end as usize, &edit.text);
        assert_eq!(applied, new);
    }
}

// --- recovery journal -------------------------------------------------------------

fn op(id: u8, text: &str) -> maktab_protocol::web::frame::Op {
    maktab_protocol::web::frame::Op {
        id: [id; 16],
        command: insert(0, text),
    }
}

#[test]
fn the_journal_reserves_before_send_and_never_exceeds_its_cap() {
    let first = op(1, "abcd");
    let bytes = first.journal_bytes();
    let mut journal = Journal::new(bytes * 2);
    assert_eq!(journal.remaining(), bytes * 2);

    let reserved = journal.reserve(&first).unwrap();
    assert_eq!(reserved, bytes);
    let second = journal.reserve(&op(2, "abcd")).unwrap();
    assert_eq!(journal.reserve(&op(3, "abcd")), Err(WebErrorCode::Limit));
    assert!(journal.needs_checkpoint());

    journal.release(second);
    journal.commit(
        reserved,
        Entry {
            op: first.clone(),
            next: 1,
            fingerprint: [7; 32],
        },
    );
    assert_eq!(
        (journal.len(), journal.used(), journal.remaining()),
        (1, bytes, bytes)
    );
    assert!(journal.reserve(&op(4, "abcd")).is_ok());

    journal.clear();
    assert!(journal.is_empty());
    assert_eq!(journal.remaining(), bytes * 2);
    assert_eq!(Journal::default().remaining(), JOURNAL_CAP_BYTES);
}

#[test]
fn the_recovery_bundle_is_length_delimited_and_holds_original_and_operations() {
    let source = DocSource::Bytes {
        format: LocalFormat::PlainText,
        bytes: Rc::from("original".as_bytes()),
    };
    let mut journal = Journal::default();
    let acknowledged = op(1, "ack");
    let reserved = journal.reserve(&acknowledged).unwrap();
    journal.commit(
        reserved,
        Entry {
            op: acknowledged.clone(),
            next: 1,
            fingerprint: [0; 32],
        },
    );
    let draft = op(2, "draft");
    let bundle = recovery_bundle(&source, &journal, std::slice::from_ref(&draft));

    let split = bundle.iter().position(|byte| *byte == b'\n').unwrap();
    let header: serde_json::Value = serde_json::from_slice(&bundle[..split]).unwrap();
    assert_eq!(header["version"], 2);
    assert_eq!(header["format"], "plain_text");
    assert_eq!(header["originalBytes"], 8);
    assert_eq!(header["acknowledged"], 1);
    assert_eq!(header["pending"], 1);
    let mut rest = &bundle[split + 1..];
    assert_eq!(&rest[..8], b"original");
    rest = &rest[8..];
    for expected in [acknowledged.to_bytes(), draft.to_bytes()] {
        let len = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        assert_eq!(&rest[4..4 + len], expected.as_slice());
        rest = &rest[4 + len..];
    }
    assert!(rest.is_empty());

    let blank = recovery_bundle(&DocSource::Blank { rtl: true }, &Journal::default(), &[]);
    assert!(blank.ends_with(b"\n"));
}

// --- frame ledger -----------------------------------------------------------------

fn frame(lease: u32, w: u32, h: u32) -> FrameMeta {
    FrameMeta {
        lease,
        x: 0,
        y: 0,
        w,
        h,
        stride: w * 4,
        partial: false,
        mode: PixelMode::StraightRgba8,
    }
}

#[test]
fn the_ledger_enforces_credits_cache_and_single_release() {
    let mut ledger = FrameLedger::default();
    assert_eq!(ledger.credits(), FRAME_CREDITS);
    ledger.admit(&frame(1, 10, 10)).unwrap();
    assert_eq!(ledger.admit(&frame(1, 10, 10)), Err(WebErrorCode::BadFrame));
    ledger.admit(&frame(2, 10, 10)).unwrap();
    assert_eq!(ledger.admit(&frame(3, 10, 10)), Err(WebErrorCode::Limit));
    assert_eq!(ledger.live_bytes(), 800);

    assert!(ledger.settle(1, true));
    assert!(!ledger.settle(1, true), "a lease is returned exactly once");
    assert!(ledger.settle(2, false));
    assert_eq!(
        (ledger.presented(), ledger.discarded(), ledger.live()),
        (1, 1, 0)
    );

    assert_eq!(ledger.admit(&frame(4, 0, 10)), Err(WebErrorCode::Limit));
    assert_eq!(
        ledger.admit(&frame(4, 4096, 4096)),
        Err(WebErrorCode::Limit)
    );
    assert_eq!(
        ledger.admit(&frame(4, u32::MAX, u32::MAX)),
        Err(WebErrorCode::Limit)
    );

    let mut small = FrameLedger::new(9, 500);
    assert_eq!(
        small.credits(),
        FRAME_CREDITS,
        "credits are clamped to the shell limit"
    );
    small.admit(&frame(1, 10, 10)).unwrap();
    assert_eq!(small.admit(&frame(2, 10, 10)), Err(WebErrorCode::Limit));
    assert_eq!(small.abandon(), 1);
    assert_eq!(small.live(), 0);
    assert_eq!(MAX_FRAME_CACHE_BYTES, 32 * 1024 * 1024);
}

#[test]
fn tiles_cover_the_viewport_without_overlap_or_seams() {
    let whole = view(100, 250);
    let tiles = plan_tiles(whole, 100 * 100);
    assert_eq!(tiles.len(), 3);
    let mut top = 0;
    for tile in &tiles {
        assert_eq!((tile.x, tile.w, tile.scale), (0, 100, whole.scale));
        assert_eq!(tile.y, top);
        assert!(tile.w * tile.h <= 100 * 100);
        top += tile.h as i32;
    }
    assert_eq!(top, 250);
    assert_eq!(plan_tiles(whole, 100 * 250), [whole]);
    assert!(
        plan_tiles(whole, 99).is_empty(),
        "a row wider than a tile cannot be split"
    );
    assert!(plan_tiles(view(0, 10), 100).is_empty());
}

// --- release manifest and font pack cache -----------------------------------------

fn pack_path(key: &PackRef) -> String {
    format!(
        "/assets/pack-{}.{}.bin",
        key.id.as_str(),
        &hex(&key.br_sha256)[..12]
    )
}

fn manifest_json(key: &PackRef, release: &str, path: &str) -> String {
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

const MANIFEST_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn manifest(pack: &BuiltPack) -> ReleaseManifest {
    let json = manifest_json(&pack.key, WEB_RELEASE, &pack_path(&pack.key));
    ReleaseManifest::parse(&json, MANIFEST_SHA).unwrap()
}

#[test]
fn the_manifest_pins_workers_and_packs_to_listed_hashed_assets() {
    let pack = base_pack();
    let parsed = manifest(&pack);
    assert_eq!(parsed.worker(WebEngine::Nosos), Some(WORKER_PATH));
    assert_eq!(parsed.worker(WebEngine::Jadawel), None);
    assert_eq!(parsed.pack(PackId::Base).unwrap().key, pack.key);
    assert_eq!(parsed.pack(PackId::Emoji), None);
    assert_eq!(parsed.sha256, MANIFEST_SHA);
    assert_eq!((PACK_DATABASE, PACK_STORE), ("maktab-fonts-v1", "packs"));

    let good = pack_path(&pack.key);
    let parse = |json: String| ReleaseManifest::parse(&json, MANIFEST_SHA);
    assert_eq!(
        parse(manifest_json(&pack.key, "0.1.0-s01-01", &good)),
        Err(WebErrorCode::BadVersion)
    );
    assert_eq!(
        ReleaseManifest::parse(&manifest_json(&pack.key, WEB_RELEASE, &good), "nothex"),
        Err(WebErrorCode::BadFrame)
    );
    assert_eq!(parse(SENTINEL.to_owned()), Err(WebErrorCode::BadFrame));
    for path in [
        "/assets/pack-base.000000000000.bin".to_owned(),
        good.replace("pack-base", "pack-emoji"),
        format!("https://fonts.example{good}"),
        format!("{good}?range=0600-06FF"),
        good.replace("/assets/", "/assets/../"),
    ] {
        assert_eq!(
            parse(manifest_json(&pack.key, WEB_RELEASE, &path)),
            Err(WebErrorCode::BadFrame),
            "{path}"
        );
    }
    // A worker entry must be a hashed asset that the manifest itself lists.
    for worker in [
        "/assets/worker-nosos.js",
        "/assets/worker-jadawel.0123456789ab.js",
        "//evil.example/w.js",
    ] {
        let json = manifest_json(&pack.key, WEB_RELEASE, &good).replace(
            &format!("\"nosos\":\"{WORKER_PATH}\""),
            &format!("\"nosos\":\"{worker}\""),
        );
        assert_eq!(parse(json), Err(WebErrorCode::BadFrame), "{worker}");
    }
    let unknown = manifest_json(&pack.key, WEB_RELEASE, &good).replace(
        "\"workers\":{",
        "\"workers\":{\"other\":\"/assets/worker-other.0123456789ab.js\",",
    );
    assert_eq!(parse(unknown), Err(WebErrorCode::BadFrame));
}

fn cold(loader: &mut PackLoader, pack: &BuiltPack) -> Vec<LoadAction> {
    let key = pack.key.cache_key();
    assert_eq!(
        loader.request(PackId::Base),
        [LoadAction::ReadCache {
            id: PackId::Base,
            key
        }]
    );
    loader.cache_read(PackId::Base, Ok(None))
}

#[test]
fn a_cold_pack_is_fetched_verified_stored_and_then_served_from_memory() {
    let pack = base_pack();
    assert!(verify_pack(&pack.key, &pack.compressed).is_ok());
    let mut loader = PackLoader::new(&manifest(&pack));
    assert_eq!(
        cold(&mut loader, &pack),
        [LoadAction::Fetch {
            id: PackId::Base,
            path: pack_path(&pack.key),
            bypass_cache: false
        }]
    );
    let actions = loader.fetched(PackId::Base, Ok(pack.compressed.clone()));
    let bytes: Rc<[u8]> = pack.compressed.clone().into();
    assert_eq!(
        actions,
        [
            LoadAction::Put {
                id: PackId::Base,
                key: pack.key.cache_key(),
                bytes: bytes.clone()
            },
            LoadAction::Deliver {
                id: PackId::Base,
                bytes: bytes.clone(),
                source: PackSource::Network,
                waiters: 1
            }
        ]
    );
    assert_eq!(loader.in_flight(), 0);
    assert_eq!(loader.held(PackId::Base), Some(hex(&pack.key.br_sha256)));
    // A second session in the same tab makes no storage or network request.
    assert_eq!(
        loader.request(PackId::Base),
        [LoadAction::Deliver {
            id: PackId::Base,
            bytes,
            source: PackSource::Memory,
            waiters: 1
        }]
    );
}

#[test]
fn a_warm_cache_hit_is_rehashed_and_makes_no_network_request() {
    let pack = base_pack();
    let mut loader = PackLoader::new(&manifest(&pack));
    loader.request(PackId::Base);
    let actions = loader.cache_read(PackId::Base, Ok(Some(pack.compressed.clone())));
    assert!(matches!(
        actions.as_slice(),
        [LoadAction::Deliver {
            source: PackSource::Cache,
            waiters: 1,
            ..
        }]
    ));
}

#[test]
fn concurrent_requests_share_one_read_and_one_fetch() {
    let pack = base_pack();
    let mut loader = PackLoader::new(&manifest(&pack));
    assert_eq!(loader.request(PackId::Base).len(), 1);
    assert!(loader.request(PackId::Base).is_empty());
    assert!(loader.request(PackId::Base).is_empty());
    assert_eq!(loader.in_flight(), 1);
    assert_eq!(loader.cache_read(PackId::Base, Ok(None)).len(), 1);
    let actions = loader.fetched(PackId::Base, Ok(pack.compressed.clone()));
    assert!(matches!(
        actions.last(),
        Some(LoadAction::Deliver { waiters: 3, .. })
    ));
}

#[test]
fn a_corrupt_cache_entry_is_evicted_and_refetched_once_past_the_http_cache() {
    let pack = base_pack();
    let mut loader = PackLoader::new(&manifest(&pack));
    loader.request(PackId::Base);
    let mut corrupt = pack.compressed.clone();
    corrupt[4] ^= 1;
    assert_eq!(
        verify_pack(&pack.key, &corrupt),
        Err(WebErrorCode::CorruptPack)
    );
    assert_eq!(
        verify_pack(&pack.key, &pack.compressed[1..]),
        Err(WebErrorCode::CorruptPack)
    );
    assert_eq!(
        loader.cache_read(PackId::Base, Ok(Some(corrupt.clone()))),
        [
            LoadAction::Evict {
                key: pack.key.cache_key()
            },
            LoadAction::Fetch {
                id: PackId::Base,
                path: pack_path(&pack.key),
                bypass_cache: true
            }
        ]
    );
    // Still corrupt after the single bypassing retry: fail closed, do not loop.
    assert_eq!(
        loader.fetched(PackId::Base, Ok(corrupt)),
        [LoadAction::Fail {
            id: PackId::Base,
            code: WebErrorCode::CorruptPack,
            waiters: 1
        }]
    );
    assert_eq!(loader.in_flight(), 0);
    assert_eq!(loader.held(PackId::Base), None);

    // A later retry starts over and succeeds with good bytes.
    loader.request(PackId::Base);
    loader.cache_read(PackId::Base, Ok(None));
    let actions = loader.fetched(PackId::Base, Ok(pack.compressed.clone()));
    assert!(matches!(actions.last(), Some(LoadAction::Deliver { .. })));
}

#[test]
fn corrupt_network_bytes_are_retried_once_with_cache_bypass() {
    let pack = base_pack();
    let mut loader = PackLoader::new(&manifest(&pack));
    cold(&mut loader, &pack);
    assert_eq!(
        loader.fetched(PackId::Base, Ok(b"truncated".to_vec())),
        [LoadAction::Fetch {
            id: PackId::Base,
            path: pack_path(&pack.key),
            bypass_cache: true
        }]
    );
    let actions = loader.fetched(PackId::Base, Ok(pack.compressed.clone()));
    assert!(matches!(
        actions.last(),
        Some(LoadAction::Deliver {
            source: PackSource::Network,
            ..
        })
    ));
}

#[test]
fn an_offline_cold_start_fails_with_a_missing_font_and_stores_nothing() {
    let pack = base_pack();
    let mut loader = PackLoader::new(&manifest(&pack));
    cold(&mut loader, &pack);
    assert_eq!(
        loader.fetched(PackId::Base, Err(WebErrorCode::MissingFont)),
        [LoadAction::Fail {
            id: PackId::Base,
            code: WebErrorCode::MissingFont,
            waiters: 1
        }]
    );
    assert_eq!(loader.held(PackId::Base), None);
    // Only packs of the pinned manifest can be asked for at all.
    assert_eq!(
        loader.request(PackId::Emoji),
        [LoadAction::Fail {
            id: PackId::Emoji,
            code: WebErrorCode::MissingFont,
            waiters: 1
        }]
    );
}

#[test]
fn denied_storage_falls_back_to_memory_for_this_tab() {
    let pack = base_pack();
    let mut loader = PackLoader::new(&manifest(&pack));
    loader.request(PackId::Base);
    assert!(loader.persistent());
    let actions = loader.cache_read(PackId::Base, Err(WebErrorCode::Permission));
    assert!(matches!(
        actions.as_slice(),
        [LoadAction::Fetch {
            bypass_cache: false,
            ..
        }]
    ));
    assert!(!loader.persistent());
    let actions = loader.fetched(PackId::Base, Ok(pack.compressed.clone()));
    assert!(
        matches!(actions.as_slice(), [LoadAction::Deliver { .. }]),
        "nothing is written when storage is unavailable"
    );
    assert!(matches!(
        loader.request(PackId::Base).as_slice(),
        [LoadAction::Deliver {
            source: PackSource::Memory,
            ..
        }]
    ));
}

#[test]
fn a_full_cache_prunes_inactive_packs_once_then_stays_in_memory() {
    let pack = base_pack();
    let mut loader = PackLoader::new(&manifest(&pack));
    cold(&mut loader, &pack);
    loader.fetched(PackId::Base, Ok(pack.compressed.clone()));

    let actions = loader.put_failed(PackId::Base);
    assert!(matches!(
        actions.as_slice(),
        [LoadAction::Prune { keep }, LoadAction::Put { .. }] if *keep == [pack.key.cache_key()]
    ));
    assert!(loader.persistent());
    assert!(loader.put_failed(PackId::Base).is_empty());
    assert!(!loader.persistent());
    assert!(loader.put_failed(PackId::Base).is_empty());
    assert!(
        loader.held(PackId::Base).is_some(),
        "the session keeps its fonts"
    );
}

// --- telemetry ----------------------------------------------------------------------

#[test]
fn shell_events_carry_only_allowlisted_codes_and_no_document_content() {
    let dir = tempfile::tempdir().unwrap();
    let subscriber = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: dir.path().into(),
    })
    .unwrap();
    let mut fingerprints = Vec::new();
    let pack = base_pack();
    tracing::subscriber::with_default(subscriber, || {
        let mut loader = PackLoader::new(&manifest(&pack));
        loader.request(PackId::Base);
        let mut corrupt = pack.compressed.clone();
        corrupt[4] ^= 1;
        loader.cache_read(PackId::Base, Ok(Some(corrupt)));
        loader.fetched(PackId::Base, Ok(pack.compressed.clone()));

        let mut rig = Rig::new(WebEngine::Nosos);
        let source = format!("{SENTINEL}\nسري {SENTINEL}");
        let actions = rig.sup.start(DocSource::Bytes {
            format: LocalFormat::PlainText,
            bytes: Rc::from(source.as_bytes()),
        });
        rig.run(actions);
        rig.edit(insert(0, SENTINEL));
        fingerprints.push(rig.sup.fingerprint());
        rig.fault(Fault::WorkerError);
        rig.fault(Fault::MessageError);
        let actions = rig.sup.retry();
        rig.run(actions);
        rig.tamper = true;
        rig.fault(Fault::Watchdog);
    });

    let entry = std::fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let output = std::fs::read_to_string(entry.path()).unwrap();
    assert!(!output.contains(SENTINEL));
    assert!(!output.contains("سري"));
    assert!(!output.contains("SESSION-NONCE"));
    assert!(!output.contains("/assets/"));
    for fingerprint in &fingerprints {
        assert!(!output.contains(&hex(fingerprint)));
        assert!(!output.contains(&hex(&fingerprint[..8])));
    }
    let events: Vec<serde_json::Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let named = |name: &str| -> Vec<&serde_json::Value> {
        events
            .iter()
            .filter(|event| event["event"] == name)
            .collect()
    };

    let verified = named("pack.verify");
    assert!(verified.iter().any(|event| event["source"] == "cache"
        && event["outcome"] == "evicted"
        && event["code"] == "corrupt_pack"));
    assert!(verified.iter().any(|event| event["source"] == "network"
        && event["outcome"] == "ok"
        && event["pack_id"] == "base"
        && event["manifest_sha256"] == MANIFEST_SHA
        && event["byte_len"] == pack.key.br_len));

    // Both realms report `worker.start`: one line each per generation.
    let starts = named("worker.start");
    assert!(starts.iter().all(|event| event["engine"] == "nosos"
        && event["mode"] == "straight_rgba8"
        && event["outcome"] == "ok"));
    assert!(starts.iter().any(|event| event["generation"] == 3));

    let traps = named("worker.trap");
    let faults: Vec<(&str, &str)> = traps
        .iter()
        .map(|event| {
            (
                event["fault"].as_str().unwrap(),
                event["outcome"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        faults,
        [
            ("worker_error", "restarted"),
            ("message_error", "stopped"),
            ("watchdog", "restarted")
        ]
    );
    assert!(traps.iter().all(|event| event["code"] == "trap"));

    let replays = named("worker.replay");
    let outcomes: Vec<&str> = replays
        .iter()
        .map(|event| event["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(outcomes, ["recovered", "recovered", "diverged"]);
    assert!(replays.iter().all(|event| event["replay_count"] == 1));

    // Every line is correlated by ephemeral identifiers only.
    for event in traps.iter().chain(&replays) {
        assert!(event["request_id"].is_string() || event["request_id"].is_number());
        let allowed = [
            "timestamp_ms",
            "level",
            "event",
            "request_id",
            "op_id",
            "engine",
            "generation",
            "fault",
            "outcome",
            "code",
            "replay_count",
        ];
        for key in event.as_object().unwrap().keys() {
            assert!(allowed.contains(&key.as_str()), "unexpected field {key}");
        }
    }
}

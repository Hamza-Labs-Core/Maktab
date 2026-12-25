//! Plays the page around one real engine: the shell's own supervisor and editor state, a
//! worker that takes its messages one after the other, and a worker that breaks.
#![allow(dead_code)]

use crate::support::{drawn_base_pack, BuiltPack};
use maktab_protocol::web::frame::{
    release_tag, Command, Envelope, Reply, Request, Viewport, WEB_RELEASE,
};
use maktab_protocol::web::pack::PackId;
use maktab_protocol::web::scene::{SceneOp, SceneTarget};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::dispatch::{Dispatcher, EngineSession, Inbound, Payload};
use maktab_web::recovery::DocSource;
use maktab_web::scene::TextDraft;
use maktab_web::supervisor::{Arrived, EngineStatus, Fault, HostAction, Stage, WorkerSupervisor};
use std::collections::VecDeque;
use std::rc::Rc;

/// What the app does with the editor state of one kind of document.
pub trait Editor {
    /// Take in what the worker said. Returns what the app asks for because of it.
    fn news(&mut self, news: HostAction, sup: &mut WorkerSupervisor) -> Vec<HostAction>;
    fn restarted(&mut self, held: bool);
    /// The text being typed.
    fn draft(&mut self) -> &mut TextDraft;
    fn target(&self) -> Option<SceneTarget>;
    fn is_due(&self) -> bool;
    fn take(&mut self) -> Vec<SceneOp>;
    fn left(&mut self, op: SceneOp);
    fn unsaved_kind(&self) -> &'static str;
    /// The text of the selected item, as the document holds it.
    fn in_document(&self) -> String;
}

thread_local! {
    /// The time, in milliseconds. It stands still until a test moves it.
    pub static NOW: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

enum Mail {
    Booted(u32),
    Pack(PackId),
    Post {
        generation: u32,
        header: Vec<u8>,
        attachment: Option<Rc<[u8]>>,
    },
}

pub struct Shell<E: EngineSession, S> {
    pub sup: WorkerSupervisor,
    pub editor: S,
    engine: WebEngine,
    pack: BuiltPack,
    worker: Option<(u32, Dispatcher<E>)>,
    /// What is on its way to the worker.
    mail: VecDeque<Mail>,
    /// The worker is slow: nothing reaches it.
    pub hold: bool,
    /// The pictures of slides that were shown: which slide, a small one or not, how wide.
    pub pictures: Vec<(u64, bool, u32)>,
    /// How often a part of the window was drawn, in the size of the window.
    pub windows: usize,
    /// What each of them looked like.
    pub screens: Vec<Vec<u8>>,
    /// How many pictures there were each time a text that was left was called drawn.
    pub text_drawn: Vec<usize>,
    /// What the shell was told a save would lose.
    pub losses: Vec<String>,
    /// What the user says when asked about them, if anything.
    pub agrees: Option<bool>,
    /// The files that were written, in order.
    pub saved: Vec<LocalFormat>,
    /// How many saves were reported as failed.
    pub lost: usize,
    /// When a slide that came too small is asked for once more.
    sharpen_at: Option<u64>,
    /// Edits the worker of now was given, replayed ones too.
    applied: usize,
}

impl<E: EngineSession + Default, S: Editor> Shell<E, S> {
    pub fn open(engine: WebEngine, editor: S, source: DocSource) -> Self {
        let pack = drawn_base_pack();
        let mut shell = Self {
            sup: WorkerSupervisor::new(
                engine,
                "/assets/worker.js".to_owned(),
                vec![pack.key],
                *b"SHELL-SESSION-16",
                false,
            ),
            editor,
            engine,
            pack,
            worker: None,
            mail: VecDeque::new(),
            hold: false,
            pictures: Vec::new(),
            windows: 0,
            screens: Vec::new(),
            text_drawn: Vec::new(),
            losses: Vec::new(),
            agrees: None,
            saved: Vec::new(),
            lost: 0,
            sharpen_at: None,
            applied: 0,
        };
        let view = Viewport {
            x: 0,
            y: 0,
            w: 320,
            h: 240,
            scale: Viewport::UNIT_SCALE,
            font_epoch: 0,
        };
        let mut actions = shell.sup.set_viewport(view);
        actions.extend(shell.sup.start(source));
        shell.perform(actions);
        assert_eq!(shell.sup.stage(), Stage::Ready);
        shell
    }

    pub fn perform(&mut self, actions: Vec<HostAction>) {
        self.run(actions);
        while !self.hold {
            let Some(mail) = self.mail.pop_front() else {
                return;
            };
            let actions = self.deliver(mail);
            self.run(actions);
        }
    }

    fn run(&mut self, actions: Vec<HostAction>) {
        let mut queue: VecDeque<HostAction> = actions.into();
        while let Some(action) = queue.pop_front() {
            match action {
                HostAction::Spawn { generation, .. } => {
                    let mut worker =
                        Dispatcher::new(self.engine, release_tag(WEB_RELEASE), E::default());
                    worker.set_clock(|| NOW.get());
                    self.worker = Some((generation, worker));
                    self.applied = 0;
                    self.mail.push_back(Mail::Booted(generation));
                }
                HostAction::Terminate { .. } => self.worker = None,
                HostAction::LoadPack(id) => self.mail.push_back(Mail::Pack(id)),
                HostAction::Post {
                    generation,
                    header,
                    attachment,
                } => self.mail.push_back(Mail::Post {
                    generation,
                    header,
                    attachment,
                }),
                HostAction::DrawSlideFrame {
                    slide,
                    thumbnail,
                    frame,
                } => self.pictures.push((slide, thumbnail, frame.w)),
                HostAction::Draw { .. } => self.windows += 1,
                HostAction::SharpenSlide { ms } => {
                    self.sharpen_at = Some(NOW.get() + u64::from(ms));
                }
                HostAction::SceneTextDrawn => self.text_drawn.push(self.pictures.len()),
                HostAction::SceneLosses { format, losses } => {
                    self.losses.push(losses);
                    let more = match self.agrees {
                        Some(true) => self.sup.export_when_idle(format).expect("it is saved"),
                        Some(false) => self.sup.decline_save(),
                        None => Vec::new(),
                    };
                    self.run(more);
                }
                HostAction::Exported { format, .. } => self.saved.push(format),
                HostAction::ExportFailed(_) => self.lost += 1,
                HostAction::Status(EngineStatus::Recovering) => {
                    let held = !self.sup.drafts().is_empty();
                    self.editor.restarted(held);
                }
                // As in the page: what is already asked for goes before what is asked for
                // because of the news.
                news @ (HostAction::EditRejected(_)
                | HostAction::EditUnchanged { .. }
                | HostAction::SceneDiagram(_)
                | HostAction::SceneDeck(_)
                | HostAction::SceneLine { .. }
                | HostAction::SceneSlideDetail { .. })
                    if queue
                        .iter()
                        .any(|next| matches!(next, HostAction::Post { .. })) =>
                {
                    queue.push_back(news);
                }
                news => {
                    let moves_on = matches!(
                        news,
                        HostAction::SceneDiagram(_)
                            | HostAction::SceneDeck(_)
                            | HostAction::SceneSlideDetail { .. }
                    );
                    let mut more = self.editor.news(news, &mut self.sup);
                    if moves_on && self.editor.is_due() {
                        more.extend(self.send_typed());
                    }
                    self.run(more);
                }
            }
        }
    }

    fn deliver(&mut self, mail: Mail) -> Vec<HostAction> {
        match mail {
            Mail::Booted(generation) => self.sup.booted(generation),
            Mail::Pack(id) => {
                let bytes: Rc<[u8]> = self.pack.compressed.clone().into();
                self.sup.pack_loaded(id, bytes)
            }
            Mail::Post {
                generation,
                header,
                attachment,
            } => {
                let Some((_, worker)) = self.worker.as_mut().filter(|(of, _)| *of == generation)
                else {
                    return Vec::new();
                };
                let request = Envelope::<Request>::decode(&header).expect("a request");
                self.applied += usize::from(matches!(request.body, Request::Apply(_)));
                let inbound = attachment.as_deref().map_or(Inbound::None, Inbound::Bytes);
                let Some(out) = worker.handle(&header, inbound) else {
                    return Vec::new();
                };
                let reply = Envelope::<Reply>::decode(&out.header).expect("a reply");
                assert!(
                    !matches!(
                        reply.body,
                        Reply::Failed {
                            code: WebErrorCode::BadFrame,
                            ..
                        }
                    ),
                    "the worker did not understand {:?}",
                    request.body
                );
                let arrived = match &out.payload {
                    Payload::None => Arrived::None,
                    Payload::Bytes(bytes) => Arrived::Bytes(bytes.len() as u32),
                    Payload::Pixels { .. } => Arrived::Bitmap,
                };
                let actions = self.sup.reply(generation, &out.header, arrived);
                let drawn = |action: &HostAction| matches!(action, HostAction::Draw { .. });
                if let (true, Payload::Bytes(pixels)) = (actions.iter().any(drawn), out.payload) {
                    self.screens.push(pixels);
                }
                actions
            }
        }
    }

    /// Nobody does anything for so long. What the page set a time for happens.
    pub fn pass(&mut self, ms: u64) {
        let end = NOW.get() + ms;
        while let Some(at) = self.sharpen_at.filter(|at| *at <= end) {
            self.sharpen_at = None;
            NOW.set(at);
            let actions = self.sup.sharpen_slide();
            self.perform(actions);
        }
        NOW.set(end);
    }

    /// The document as the worker has it.
    pub fn document(&self) -> &E {
        self.worker.as_ref().expect("a worker").1.document()
    }

    pub fn edit(&mut self, op: SceneOp) {
        let actions = self
            .sup
            .edit(Command::SceneOp(op.clone()))
            .expect("the edit can be sent");
        self.editor.left(op);
        self.perform(actions);
    }

    fn send_typed(&mut self) -> Vec<HostAction> {
        let mut out = Vec::new();
        for op in self.editor.take() {
            let sent = self.sup.edit(Command::SceneOp(op.clone()));
            out.extend(sent.expect("typed text can be sent"));
            self.editor.left(op);
        }
        out
    }

    /// Put the caret in the selected text.
    pub fn enter_text(&mut self) {
        self.editor.draft().open(false);
        let target = self.editor.target();
        assert!(target.is_some(), "a text is selected");
        let actions = self.sup.scene_edit_text(target);
        self.perform(actions);
    }

    /// Type `text` at the end, a key at a time.
    pub fn type_keys(&mut self, text: &str) {
        for key in text.chars() {
            let draft = self.editor.draft();
            let mut now = draft.text.clone();
            now.push(key);
            draft.typed(now);
            if self.editor.is_due() {
                let actions = self.send_typed();
                self.perform(actions);
            }
        }
    }

    /// The slow worker goes on.
    pub fn let_go(&mut self) {
        self.hold = false;
        self.perform(Vec::new());
    }

    /// The worker breaks, with everything on its way to it.
    pub fn break_worker(&mut self) {
        self.mail.clear();
        self.hold = false;
        let generation = self.sup.generation();
        let actions = self.sup.fault(generation, Fault::WorkerError);
        self.perform(actions);
    }
}

/// Text typed in the open text of a document outlives its worker, before the worker has
/// it and after, and stays one undo step. `open` gives the same document each time, with
/// the caret in a text.
pub fn typed_text_outlives_its_worker<E, S>(open: impl Fn() -> Shell<E, S>)
where
    E: EngineSession + Default,
    S: Editor,
{
    let (mut broken, mut whole) = (open(), open());
    let before = whole.editor.in_document();
    let entries = whole.sup.journal().len();
    assert!(entries > 0, "there is something to replay before the text");
    let same = |broken: &Shell<E, S>, whole: &Shell<E, S>, text: &str, step: &str| {
        assert_eq!(broken.sup.stage(), Stage::Ready, "{step}");
        assert!(broken.sup.is_settled(), "{step}");
        for shell in [broken, whole] {
            assert_eq!(shell.editor.in_document(), text, "{step}");
        }
        assert_eq!(broken.sup.rev(), whole.sup.rev(), "{step}");
        assert_eq!(broken.sup.fingerprint(), whole.sup.fingerprint(), "{step}");
        assert_eq!(broken.sup.journal().len(), whole.sup.journal().len());
    };

    // It breaks before it has any of the text. All of it is sent to the next one.
    for shell in [&mut broken, &mut whole] {
        shell.hold = true;
        shell.type_keys(" after the fault");
        assert_ne!(shell.editor.unsaved_kind(), "");
        assert_eq!(shell.editor.in_document(), before);
    }
    broken.break_worker();
    whole.let_go();
    let first = format!("{before} after the fault");
    same(&broken, &whole, &first, "text on its way");
    assert_eq!(broken.editor.draft().text, first);

    // The same visit goes on, a key at a time. The log has one entry for all of it.
    for shell in [&mut broken, &mut whole] {
        shell.type_keys(" and more");
        assert_eq!(shell.sup.journal().len(), entries + 1, "one visit");
    }
    let all = format!("{first} and more");
    broken.break_worker();
    assert_eq!(
        broken.applied,
        entries + 1,
        "the visit is replayed as one edit"
    );
    same(&broken, &whole, &all, "a joined visit");

    // It is still one undo step, and can be done again.
    for (op, text) in [(SceneOp::Undo, &before), (SceneOp::Redo, &all)] {
        let step = format!("{op:?}");
        broken.edit(op.clone());
        whole.edit(op);
        same(&broken, &whole, text, &step);
        assert_eq!(broken.editor.draft().text, *text, "{step}");
    }

    // The worker has broken too often to start by itself. After Retry all of it is there.
    broken.break_worker();
    assert_eq!(broken.sup.stage(), Stage::Failed);
    let retry = broken.sup.retry();
    broken.perform(retry);
    same(&broken, &whole, &all, "Undo and Redo replayed");
    broken.edit(SceneOp::Undo);
    whole.edit(SceneOp::Undo);
    same(&broken, &whole, &before, "Undo after the replay");
}

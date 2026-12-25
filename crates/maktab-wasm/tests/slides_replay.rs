//! A deck being edited comes back in a new worker (`--features shara2e7`).
//!
//! The engine keeps its fonts for the whole process, and a new worker starts without any.
//! So this file has one test, and nothing before it may draw or edit a slide.

mod support;

use maktab_protocol::web::frame::{
    release_tag, Command, Envelope, Op, Reply, Request, PROTOCOL_VERSION, WEB_RELEASE,
};
use maktab_protocol::web::scene::{SceneOp, SceneReply, SceneRequest};
use maktab_protocol::web::{LocalFormat, WebEngine};
use maktab_wasm::dispatch::{Dispatcher, Inbound};
use maktab_wasm::shara2e7::Shara2e7Session;

/// A worker that has the fonts and has opened `deck`, and the number of the last request.
struct Worker(Dispatcher<Shara2e7Session>, u32);

impl Worker {
    fn open(deck: &[u8]) -> Self {
        let engine = WebEngine::Shara2e7;
        let release = release_tag(WEB_RELEASE);
        let session = Shara2e7Session::default();
        let mut worker = Self(Dispatcher::new(engine, release, session), 0);
        let hello = Request::Hello {
            engine,
            release,
            bitmap: false,
        };
        assert!(matches!(worker.send(hello, None), Reply::Ready(_)));
        let pack = support::drawn_base_pack();
        assert_eq!(
            worker.send(Request::Install(pack.key), Some(&pack.compressed)),
            Reply::Installed(pack.key.id)
        );
        let open = Request::Open {
            format: LocalFormat::Pptx,
            len: deck.len() as u32,
        };
        assert!(matches!(worker.send(open, Some(deck)), Reply::Opened(_)));
        worker
    }

    fn send(&mut self, body: Request, attachment: Option<&[u8]>) -> Reply {
        self.post(body, attachment).expect("an answer")
    }

    fn post(&mut self, body: Request, attachment: Option<&[u8]>) -> Option<Reply> {
        self.1 += 1;
        let header = Envelope {
            v: PROTOCOL_VERSION,
            session: *b"SHARA2E7-REPLAY!",
            generation: 1,
            request: self.1,
            rev: self.0.rev(),
            view: 1,
            body,
        }
        .encode()
        .expect("a request");
        let inbound = attachment.map_or(Inbound::None, Inbound::Bytes);
        let out = self.0.handle(&header, inbound)?;
        let reply = Envelope::<Reply>::decode(&out.header).expect("a reply");
        Some(reply.body)
    }

    /// Begin to edit, as the first entry of the log does. Returns the fingerprint the
    /// shell compares.
    fn begin_edit(&mut self) -> [u8; 32] {
        let begin = Op {
            id: [1; 16],
            command: Command::SceneOp(SceneOp::BeginDeckEdit),
        };
        match self.send(Request::Apply(begin), None) {
            Reply::Applied { patch, .. } => patch.fingerprint,
            other => panic!("the deck cannot be edited: {other:?}"),
        }
    }
}

#[test]
fn a_new_worker_begins_to_edit_a_deck_it_has_not_drawn() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/web/fixtures/notes.pptx");
    let deck = std::fs::read(path).expect("the fixture");
    let unread = shara2e7_core::open(&deck).expect("a deck");
    assert!(
        unread.slide(0).expect("a slide").truncated,
        "there are no fonts yet, as in a new worker"
    );

    // The worker after a fault: the log is replayed before anything is drawn.
    let mut replayed = Worker::open(&deck);
    let after_fault = replayed.begin_edit();

    // The worker before it: the slides were drawn, then the user began to edit.
    let mut first = Worker::open(&deck);
    for slide in 1..=3 {
        let draw = Request::Scene(SceneRequest::RenderSlide {
            slide,
            long_edge: 180,
            thumbnail: true,
        });
        let Reply::Frame(frame) = first.send(draw, None) else {
            panic!("slide {slide} is not drawn");
        };
        assert_eq!(first.post(Request::Release(frame.lease), None), None);
    }
    assert_eq!(first.begin_edit(), after_fault);

    let inspect = Request::Scene(SceneRequest::Inspect);
    let Reply::Scene(SceneReply::Deck(now)) = replayed.send(inspect, None) else {
        panic!("no deck");
    };
    assert!(now.editing && !now.truncated);
}

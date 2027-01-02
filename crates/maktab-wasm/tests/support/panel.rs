//! A worker with one engine in it, asked and changed the way a side panel does it.
#![allow(dead_code)]

use crate::support::BuiltPack;
use maktab_protocol::web::frame::{
    engine_release, release_tag, Command, Envelope, Op, Reply, Request, PROTOCOL_VERSION,
    WEB_RELEASE,
};
use maktab_protocol::web::patch::Patch;
use maktab_protocol::web::studio::{StudioAsk, StudioEdit, StudioView};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::dispatch::{Dispatcher, EngineSession, Inbound, Payload};

pub struct Worker<E: EngineSession> {
    pub dispatcher: Dispatcher<E>,
    request: u32,
    /// The edits that were taken, with the fingerprint after each.
    log: Vec<(Op, [u8; 32])>,
}

impl<E: EngineSession> Worker<E> {
    /// A worker that has the fonts and no document.
    pub fn new(engine: WebEngine, session: E, pack: &BuiltPack) -> Self {
        let mut worker = Self {
            dispatcher: Dispatcher::new(engine, release_tag(WEB_RELEASE), session),
            request: 0,
            log: Vec::new(),
        };
        worker.hello(engine);
        assert_eq!(
            worker
                .send(Request::Install(pack.key), Some(&pack.compressed))
                .0,
            Reply::Installed(pack.key.id)
        );
        worker
    }

    /// The first message of a page to its worker, also after a document was closed.
    pub fn hello(&mut self, engine: WebEngine) {
        let hello = Request::Hello {
            engine,
            release: engine_release(engine, release_tag(WEB_RELEASE)),
            bitmap: false,
        };
        assert!(matches!(self.send(hello, None).0, Reply::Ready(_)));
    }

    pub fn open(mut self, format: LocalFormat, bytes: &[u8]) -> Self {
        let open = Request::Open {
            format,
            len: bytes.len() as u32,
        };
        match self.send(open, Some(bytes)).0 {
            Reply::Opened(_) => self,
            other => panic!("not opened: {other:?}"),
        }
    }

    pub fn blank(mut self, rtl: bool) -> Self {
        match self.send(Request::New { rtl }, None).0 {
            Reply::Opened(_) => self,
            other => panic!("not opened: {other:?}"),
        }
    }

    pub fn send(&mut self, body: Request, attachment: Option<&[u8]>) -> (Reply, Payload) {
        self.request += 1;
        let header = Envelope {
            v: PROTOCOL_VERSION,
            session: *b"SIDE-PANEL-TEST!",
            generation: 1,
            request: self.request,
            rev: self.dispatcher.rev(),
            view: 1,
            body,
        }
        .encode()
        .expect("a request");
        let inbound = attachment.map_or(Inbound::None, Inbound::Bytes);
        let out = self.dispatcher.handle(&header, inbound).expect("an answer");
        let reply = Envelope::<Reply>::decode(&out.header).expect("a reply");
        (reply.body, out.payload)
    }

    pub fn ask_with(
        &mut self,
        ask: StudioAsk,
        bytes: Option<&[u8]>,
    ) -> Result<StudioView, WebErrorCode> {
        match self.send(Request::Studio(ask), bytes).0 {
            Reply::Studio(view) => Ok(view),
            Reply::Failed { code, .. } => Err(code),
            other => panic!("another answer: {other:?}"),
        }
    }

    pub fn ask(&mut self, ask: StudioAsk) -> Result<StudioView, WebErrorCode> {
        self.ask_with(ask, None)
    }

    /// Do one edit. The revision moves on by one with it, and stays when it is refused.
    pub fn apply(&mut self, command: Command) -> Result<Patch, WebErrorCode> {
        let before = self.dispatcher.rev();
        let mut id = [0xA5; 16];
        id[..4].copy_from_slice(&(self.request + 1).to_le_bytes());
        let op = Op { id, command };
        match self.send(Request::Apply(op.clone()), None).0 {
            Reply::Applied { next, patch, .. } => {
                assert_eq!(next, before + 1);
                assert_eq!(self.dispatcher.rev(), next);
                self.log.push((op, patch.fingerprint));
                Ok(patch)
            }
            Reply::Failed { code, .. } => {
                assert_eq!(self.dispatcher.rev(), before);
                Err(code)
            }
            other => panic!("another answer: {other:?}"),
        }
    }

    pub fn edit(&mut self, edit: StudioEdit) -> Result<Patch, WebErrorCode> {
        self.apply(Command::Studio(edit))
    }

    pub fn export(&mut self, format: LocalFormat) -> Vec<u8> {
        match self.send(Request::Export(format), None) {
            (Reply::Bytes { len }, Payload::Bytes(bytes)) => {
                assert_eq!(len as usize, bytes.len());
                bytes
            }
            (other, _) => panic!("not saved: {other:?}"),
        }
    }

    /// The edits of this worker in a new one, as after a fault. Each of them leads to the
    /// same document.
    pub fn is_replayed_by(&self, mut fresh: Self) -> Self {
        assert!(!self.log.is_empty());
        for (at, (op, fingerprint)) in self.log.iter().enumerate() {
            match fresh.send(Request::Apply(op.clone()), None).0 {
                Reply::Applied { patch, .. } => {
                    assert_eq!(patch.fingerprint, *fingerprint, "edit {at}");
                }
                other => panic!("edit {at} is not done again: {other:?}"),
            }
        }
        fresh
    }
}

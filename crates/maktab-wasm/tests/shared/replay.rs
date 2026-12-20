// Imports and helpers shared by `replay.rs` and `telemetry.rs` through `include!`
// inside a `shared` module, so everything here is visible to the including crate.
pub(crate) use maktab_protocol::web::frame::{
    Command, Meta, Op, PdfEdit, Point, Reply, Request, SceneEdit, SheetEdit, TextEdit, Viewport,
};
pub(crate) use maktab_protocol::web::pack::hex;
pub(crate) use maktab_protocol::web::patch::{Affinity, PatchStatus};
pub(crate) use maktab_protocol::web::pdf::PageSlotId;
pub(crate) use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
pub(crate) use maktab_wasm::dispatch::Payload;
pub(crate) use crate::support::{base_pack, Harness};

pub(crate) const SENTINEL: &str = "TOP_SECRET_DOCUMENT_BODY_VAULT_KEY_XYZ";

pub(crate) fn text(id: u8, start: u32, end: u32, text: &str) -> Op {
    Op {
        id: [id; 16],
        command: Command::Text(TextEdit {
            block: 0,
            start,
            end,
            text: text.into(),
        }),
    }
}

pub(crate) fn ops_for(engine: WebEngine) -> Vec<Op> {
    match engine {
        WebEngine::Nosos => vec![
            text(1, 0, 0, "العَرَبِيَّة A12 ٣٤"),
            text(2, 0, 0, "Hello\n"),
            // Replace "Hello" and then delete the newline.
            text(3, 0, 5, "مرحبا"),
            text(4, 10, 11, ""),
        ],
        WebEngine::Wathaeq => (1..=5u8)
            .map(|i| Op {
                id: [i; 16],
                command: Command::Pdf(PdfEdit::Rotate(
                    vec![PageSlotId([i % 2; 16])],
                    i16::from((i % 4) as i8) * 90,
                )),
            })
            .collect(),
        WebEngine::Jadawel => (1..=4u8)
            .map(|i| Op {
                id: [i; 16],
                command: Command::Sheet(SheetEdit {
                    sheet: 0,
                    row: u32::from(i % 3),
                    col: 2,
                    input: format!("=SUM(A{i}:B{i})"),
                }),
            })
            .collect(),
        WebEngine::Rosoom | WebEngine::Shara2e7 => (1..=4u8)
            .map(|i| Op {
                id: [i; 16],
                command: Command::Scene(SceneEdit {
                    node: u64::MAX - u64::from(i % 2),
                    dx: 7 * i32::from(i),
                    dy: -3,
                }),
            })
            .collect(),
    }
}

pub(crate) fn frame(worker: &mut Harness) -> Vec<u8> {
    let view = Viewport {
        x: 0,
        y: 0,
        w: 816,
        h: 120,
        scale: Viewport::UNIT_SCALE,
        font_epoch: 1,
    };
    match worker.try_send(Request::Paint(view), None) {
        Some((Reply::Frame(meta), Payload::Bytes(bytes))) => {
            assert_eq!(worker.try_send(Request::Release(meta.lease), None), None);
            bytes
        }
        other => panic!("no frame: {other:?}"),
    }
}

/// Apply every operation and return the fingerprint acknowledged after each one.
pub(crate) fn run(worker: &mut Harness, ops: &[Op]) -> Vec<[u8; 32]> {
    ops.iter()
        .enumerate()
        .map(
            |(index, op)| match worker.send(Request::Apply(op.clone()), None) {
                Reply::Applied { id, next, patch } => {
                    assert_eq!(id, op.id);
                    assert_eq!(next as usize, index + 1);
                    assert_eq!(patch.rev, next);
                    assert_eq!(patch.fingerprint, worker.fingerprint());
                    patch.fingerprint
                }
                other => panic!("operation {index} was not applied: {other:?}"),
            },
        )
        .collect()
}

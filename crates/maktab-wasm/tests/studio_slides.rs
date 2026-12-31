//! Layouts and slide masters in the Shara2e7 worker (`--features shara2e7`).
#![cfg(all(feature = "shara2e7", not(target_arch = "wasm32")))]

#[path = "support/panel.rs"]
mod panel;
mod support;

use maktab_protocol::web::frame::{Command, Reply, Request};
use maktab_protocol::web::scene::{DeckSummary, SceneOp, SceneReply, SceneRequest};
use maktab_protocol::web::studio::{
    DesignKind, DesignShape, DesignsView, StudioAsk, StudioEdit, StudioView, MAX_STUDIO_CHOICES,
};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::shara2e7::Shara2e7Session;
use panel::Worker;
use support::drawn_base_pack;

type Slides = Worker<Shara2e7Session>;

fn worker() -> Slides {
    Worker::new(
        WebEngine::Shara2e7,
        Shara2e7Session::default(),
        &drawn_base_pack(),
    )
}

/// The deck of the web tests, opened to be changed.
fn deck() -> Slides {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/web/fixtures/notes.pptx");
    let bytes = std::fs::read(path).expect("the fixture");
    worker().open(LocalFormat::Pptx, &bytes)
}

fn begin(worker: &mut Slides) {
    worker
        .apply(Command::SceneOp(SceneOp::BeginDeckEdit))
        .expect("a deck that can be changed");
}

fn designs(worker: &mut Slides) -> DesignsView {
    match worker.ask(StudioAsk::Designs) {
        Ok(StudioView::Designs(view)) => view,
        other => panic!("no designs: {other:?}"),
    }
}

fn inspect(worker: &mut Slides) -> DeckSummary {
    match worker.send(Request::Scene(SceneRequest::Inspect), None).0 {
        Reply::Scene(SceneReply::Deck(deck)) => deck,
        other => panic!("no deck: {other:?}"),
    }
}

fn undo(worker: &mut Slides) {
    worker
        .apply(Command::SceneOp(SceneOp::Undo))
        .expect("a step back");
}

fn redo(worker: &mut Slides) {
    worker
        .apply(Command::SceneOp(SceneOp::Redo))
        .expect("a step on");
}

fn logo() -> DesignShape {
    DesignShape {
        id: 0,
        kind: DesignKind::Rectangle,
        name: "شعار".into(),
        bounds: [40, 30, 200, 60],
        color: Some([0x0D, 0x73, 0x77]),
        points: 18,
        rtl: true,
    }
}

#[test]
fn a_deck_lists_its_layouts_and_masters() {
    let mut worker = deck();
    begin(&mut worker);
    let view = designs(&mut worker);
    assert!(!view.layouts.is_empty());
    assert!(view.designs[0].master);
    assert!(view.designs.iter().any(|design| !design.master));
    assert!(view.size[0] > 0 && view.size[1] > 0);
    assert!(!view.more, "a small deck is shown whole");
}

/// One answer has room for so many objects. The rest is left out, and the answer says so.
#[test]
fn more_objects_than_one_answer_takes_are_left_out_and_said() {
    let mut worker = deck();
    begin(&mut worker);
    let had = designs(&mut worker).designs[0].shapes.len();
    let add = StudioEdit::DesignPut {
        design: 0,
        shape: logo(),
    };
    for _ in had..MAX_STUDIO_CHOICES {
        worker.edit(add.clone()).expect("an object");
    }
    let full = designs(&mut worker);
    assert_eq!(full.designs[0].shapes.len(), MAX_STUDIO_CHOICES);
    assert!(!full.more);
    worker.edit(add).expect("one more object");
    let cut = designs(&mut worker);
    assert!(cut.more);
    assert_eq!(cut.designs, full.designs, "the first ones are still shown");
}

#[test]
fn a_layout_is_given_to_several_slides_in_one_step() {
    let mut worker = deck();
    begin(&mut worker);
    let before = inspect(&mut worker);
    let slides: Vec<u64> = before.slides.iter().map(|slide| slide.id).collect();
    let last = designs(&mut worker).layouts.len() as u16 - 1;
    let apply = StudioEdit::LayoutApply {
        slides: slides[..2].to_vec(),
        layout: last,
        rtl: false,
    };
    worker.edit(apply).expect("a layout");
    let after = inspect(&mut worker);
    assert!(after.slides.iter().map(|slide| slide.id).eq(slides));

    undo(&mut worker);
    assert_eq!(inspect(&mut worker).slides, before.slides);
    redo(&mut worker);
    assert_eq!(inspect(&mut worker).slides, after.slides);
}

/// A deck that was made here has no file with layouts yet.
#[test]
fn a_new_deck_has_layouts_too() {
    let mut worker = worker().blank(true);
    let slide = inspect(&mut worker).slides[0].id;
    assert!(!designs(&mut worker).layouts.is_empty());
    let apply = |layout| StudioEdit::LayoutApply {
        slides: vec![slide],
        layout,
        rtl: true,
    };
    assert_eq!(worker.edit(apply(999)), Err(WebErrorCode::Conflict));
    worker.edit(apply(0)).expect("a layout");
    assert_eq!(inspect(&mut worker).slides[0].id, slide);
    let _ = worker.is_replayed_by(self::worker().blank(true));
}

#[test]
fn a_background_and_an_object_of_the_master_are_saved_in_the_file() {
    let mut worker = deck();
    begin(&mut worker);
    let before = designs(&mut worker);
    let paint = StudioEdit::DesignBackground {
        design: 0,
        color: [0xEE, 0xF4, 0xFF],
    };
    worker.edit(paint).expect("a background");
    let put = |shape| StudioEdit::DesignPut { design: 0, shape };
    worker.edit(put(logo())).expect("an object");
    let after = designs(&mut worker);
    assert_eq!(after.designs[0].background, Some([0xEE, 0xF4, 0xFF]));
    let count = before.designs[0].shapes.len();
    assert_eq!(after.designs[0].shapes.len(), count + 1);
    let find = |view: &DesignsView| {
        let mut shapes = view.designs[0].shapes.iter();
        shapes.find(|shape| shape.name == "شعار").cloned()
    };
    let made = find(&after).expect("the object");
    assert_ne!(made.id, 0);
    assert_eq!((made.kind, made.bounds), (logo().kind, logo().bounds));
    assert_eq!(made.color, logo().color);

    let moved = DesignShape {
        bounds: [100, 90, 240, 80],
        ..made.clone()
    };
    worker.edit(put(moved.clone())).expect("moved");
    let now = find(&designs(&mut worker)).expect("the object");
    assert_eq!((now.id, now.bounds), (made.id, moved.bounds));

    let saved = worker.export(LocalFormat::Pptx);
    let mut again = self::worker().open(LocalFormat::Pptx, &saved);
    begin(&mut again);
    let read = designs(&mut again);
    assert_eq!(read.designs[0].background, Some([0xEE, 0xF4, 0xFF]));
    assert_eq!(
        find(&read).expect("the object is saved").bounds,
        moved.bounds
    );

    let remove = StudioEdit::DesignRemove {
        design: 0,
        shape: made.id,
    };
    worker.edit(remove.clone()).expect("removed");
    assert!(find(&designs(&mut worker)).is_none());
    assert_eq!(worker.edit(remove), Err(WebErrorCode::Conflict));

    // Removed, moved, added and painted: four steps.
    for _ in 0..4 {
        undo(&mut worker);
    }
    assert_eq!(designs(&mut worker), before);
    let _ = worker.is_replayed_by(deck());
}

#[test]
fn another_theme_changes_the_first_accent() {
    let mut worker = deck();
    begin(&mut worker);
    let before = designs(&mut worker).accent;
    worker
        .edit(StudioEdit::DesignColors { theme: 2 })
        .expect("a theme");
    // The first accent of the third theme, which the panel shows as its colour.
    assert_eq!(designs(&mut worker).accent, [0x11, 0x63, 0x44]);
    undo(&mut worker);
    assert_eq!(designs(&mut worker).accent, before);
    assert!(worker
        .edit(StudioEdit::DesignColors { theme: 200 })
        .is_err());
}

#[test]
fn what_is_not_there_is_not_changed() {
    let mut worker = deck();
    let paint = |design| StudioEdit::DesignBackground {
        design,
        color: [1, 2, 3],
    };
    assert!(
        worker.edit(paint(0)).is_err(),
        "nobody began to change the deck"
    );
    begin(&mut worker);
    let before = designs(&mut worker);
    assert_eq!(worker.edit(paint(999)), Err(WebErrorCode::Conflict));
    let unknown = StudioEdit::LayoutApply {
        slides: vec![u64::MAX],
        layout: 0,
        rtl: false,
    };
    assert_eq!(worker.edit(unknown), Err(WebErrorCode::Conflict));
    let lost = StudioEdit::DesignPut {
        design: 0,
        shape: DesignShape {
            id: 0xFFFF_FFF0,
            ..logo()
        },
    };
    assert_eq!(worker.edit(lost), Err(WebErrorCode::Conflict));
    assert_eq!(designs(&mut worker), before);
}

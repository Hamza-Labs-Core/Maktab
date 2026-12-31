//! Layers, pools and arranging in the Rosoom worker (`--features rosoom`).
#![cfg(all(feature = "rosoom", not(target_arch = "wasm32")))]

#[path = "support/panel.rs"]
mod panel;
mod support;

use maktab_protocol::web::frame::{Command, Reply, Request};
use maktab_protocol::web::line::LineRoute;
use maktab_protocol::web::scene::{
    DiagramNodeKind, DiagramSummary, PortRef, SceneOp, ScenePort, SceneRect, SceneReply,
    SceneRequest,
};
use maktab_protocol::web::studio::{
    Arrange, LayersView, PoolView, StudioAsk, StudioEdit, StudioView, MAX_STUDIO_CHOICES,
    MAX_STUDIO_TEXT_BYTES,
};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::rosoom::RosoomSession;
use panel::Worker;
use support::drawn_base_pack;

type Diagram = Worker<RosoomSession>;

fn worker() -> Diagram {
    Worker::new(
        WebEngine::Rosoom,
        RosoomSession::default(),
        &drawn_base_pack(),
    )
}

fn layers(worker: &mut Diagram) -> LayersView {
    match worker.ask(StudioAsk::Layers { page: 0 }) {
        Ok(StudioView::Layers(view)) => view,
        other => panic!("no layers: {other:?}"),
    }
}

fn inspect(worker: &mut Diagram) -> DiagramSummary {
    match worker.send(Request::Scene(SceneRequest::Inspect), None).0 {
        Reply::Scene(SceneReply::Diagram(diagram)) => diagram,
        other => panic!("no diagram: {other:?}"),
    }
}

fn add_node(worker: &mut Diagram, x: f32, y: f32, label: &str) {
    let add = SceneOp::AddNode {
        page: 0,
        kind: DiagramNodeKind::RoundedRect,
        bounds: SceneRect::new(x, y, 120.0, 60.0).expect("a place"),
        label: label.into(),
        rtl: None,
    };
    worker.apply(Command::SceneOp(add)).expect("a shape");
}

fn undo(worker: &mut Diagram) {
    worker
        .apply(Command::SceneOp(SceneOp::Undo))
        .expect("a step back");
}

fn redo(worker: &mut Diagram) {
    worker
        .apply(Command::SceneOp(SceneOp::Redo))
        .expect("a step on");
}

fn change(layer: u16, name: &str, hidden: bool, locked: bool) -> StudioEdit {
    StudioEdit::LayerChange {
        page: 0,
        layer,
        name: name.into(),
        hidden,
        locked,
    }
}

fn pool(down: bool, rtl: bool) -> StudioEdit {
    StudioEdit::PoolInsert {
        page: 0,
        x: 0,
        y: 0,
        title: "الطلب".into(),
        lanes: vec!["المبيعات".into(), "Stock".into()],
        down,
        rtl,
    }
}

#[test]
fn a_new_layer_is_the_one_that_new_shapes_go_on() {
    let mut worker = worker().blank(true);
    let first = layers(&mut worker);
    assert_eq!((first.layers.len(), first.active), (1, 0));
    assert!(!first.more);
    add_node(&mut worker, 40.0, 40.0, "one");

    let wires = StudioEdit::LayerAdd {
        page: 0,
        name: " شبكة ".into(),
    };
    worker.edit(wires).expect("a layer");
    add_node(&mut worker, 240.0, 40.0, "two");
    add_node(&mut worker, 440.0, 40.0, "three");
    let now = layers(&mut worker);
    assert_eq!((now.layers.len(), now.active), (2, 1));
    assert_eq!(now.layers[1].name, "شبكة");
    assert_eq!((now.layers[0].items, now.layers[1].items), (1, 2));

    let back = StudioEdit::LayerActive { page: 0, layer: 0 };
    worker.edit(back.clone()).expect("the first layer again");
    assert_eq!(worker.edit(back), Err(WebErrorCode::Unchanged));
    add_node(&mut worker, 640.0, 40.0, "four");
    assert_eq!(layers(&mut worker).layers[0].items, 2);

    let mut replayed = worker.is_replayed_by(self::worker().blank(true));
    assert_eq!(layers(&mut replayed), layers(&mut worker));
}

#[test]
fn a_layer_is_hidden_locked_and_named_and_undo_brings_it_back() {
    let mut worker = worker().blank(false);
    add_node(&mut worker, 40.0, 40.0, "one");
    let before = layers(&mut worker);

    worker
        .edit(change(0, "Ground floor", true, false))
        .expect("hidden");
    let hidden = layers(&mut worker);
    assert_eq!(hidden.layers[0].name, "Ground floor");
    assert!(hidden.layers[0].hidden && !hidden.layers[0].locked);
    assert_eq!(
        worker.edit(change(0, "Ground floor", true, false)),
        Err(WebErrorCode::Unchanged)
    );
    worker
        .edit(change(0, "Ground floor", false, true))
        .expect("locked");
    assert!(layers(&mut worker).layers[0].locked);

    undo(&mut worker);
    undo(&mut worker);
    assert_eq!(layers(&mut worker), before);
    redo(&mut worker);
    assert_eq!(layers(&mut worker), hidden);
}

#[test]
fn a_closed_or_missing_layer_is_not_made_active() {
    let mut worker = worker().blank(false);
    let add = StudioEdit::LayerAdd {
        page: 0,
        name: "Notes".into(),
    };
    worker.edit(add).expect("a layer");
    worker.edit(change(0, "", false, true)).expect("locked");
    let to = |page, layer| StudioEdit::LayerActive { page, layer };
    assert_eq!(worker.edit(to(0, 0)), Err(WebErrorCode::Permission));
    assert_eq!(worker.edit(to(0, 9)), Err(WebErrorCode::Conflict));
    assert_eq!(worker.edit(to(9, 0)), Err(WebErrorCode::Conflict));
    assert_eq!(
        worker.edit(change(9, "x", false, false)),
        Err(WebErrorCode::Conflict)
    );
    assert_eq!(
        worker.ask(StudioAsk::Layers { page: 9 }),
        Err(WebErrorCode::Conflict)
    );
}

#[test]
fn a_pool_gets_another_lane_and_a_wider_one() {
    for (down, rtl) in [(true, false), (true, true), (false, false), (false, true)] {
        let mut worker = worker().blank(rtl);
        add_node(&mut worker, 40.0, 40.0, "above");
        worker.edit(pool(down, rtl)).expect("a pool");
        let view = layers(&mut worker);
        assert_eq!(view.pools.len(), 1);
        let made = view.pools[0].clone();
        assert_eq!((made.name.as_str(), made.down), ("الطلب", down));
        assert_eq!(made.lanes.len(), 2);

        // Without a place of its own it goes below what is there.
        let diagram = inspect(&mut worker);
        let nodes = &diagram.pages[0].nodes;
        let top = |label: &str| {
            let node = nodes.iter().find(|node| node.label == label);
            node.expect("a shape").bounds.y()
        };
        assert!(top("الطلب") >= top("above") + 60.0);

        let lane = StudioEdit::LaneAdd {
            page: 0,
            part: made.id,
            name: "Billing".into(),
        };
        worker.edit(lane).expect("a lane");
        let added = layers(&mut worker).pools[0].clone();
        assert_eq!(added.lanes.len(), 3);
        assert_eq!(added.lanes[2].name, "Billing");

        let size = added.lanes[0].size + 60;
        let resize = StudioEdit::LaneSize {
            page: 0,
            lane: added.lanes[0].id,
            size,
        };
        worker.edit(resize.clone()).expect("a wider lane");
        assert_eq!(layers(&mut worker).pools[0].lanes[0].size, size);
        assert_eq!(worker.edit(resize), Err(WebErrorCode::Unchanged));

        for _ in 0..3 {
            undo(&mut worker);
        }
        assert!(layers(&mut worker).pools.is_empty());
        redo(&mut worker);
        assert_eq!(layers(&mut worker).pools[0], made);
    }
}

#[test]
fn a_lane_that_is_not_there_changes_nothing() {
    let mut worker = worker().blank(false);
    add_node(&mut worker, 40.0, 40.0, "one");
    let node = inspect(&mut worker).pages[0].nodes[0].id;
    let before = layers(&mut worker);
    let size = |lane| StudioEdit::LaneSize {
        page: 0,
        lane,
        size: 200,
    };
    assert_eq!(worker.edit(size(node)), Err(WebErrorCode::Conflict));
    assert_eq!(worker.edit(size(u64::MAX)), Err(WebErrorCode::Conflict));
    let lane = StudioEdit::LaneAdd {
        page: 0,
        part: node,
        name: "x".into(),
    };
    assert!(worker.edit(lane).is_err());
    assert_eq!(layers(&mut worker), before);
}

#[test]
fn joined_shapes_are_arranged_in_one_step() {
    let mut worker = worker().blank(false);
    for (at, label) in ["one", "two", "three"].into_iter().enumerate() {
        add_node(&mut worker, 40.0 + 7.0 * at as f32, 300.0, label);
    }
    let ids: Vec<u64> = (inspect(&mut worker).pages[0].nodes.iter())
        .map(|node| node.id)
        .collect();
    for to in &ids[1..] {
        let end = |node| PortRef {
            page: 0,
            node,
            port: ScenePort::Floating,
        };
        let join = SceneOp::Connect {
            from: end(ids[0]),
            to: end(*to),
            route: LineRoute::RightAngled,
            label: String::new(),
        };
        worker.apply(Command::SceneOp(join)).expect("a line");
    }
    let places = |worker: &mut Diagram| -> Vec<SceneRect> {
        let diagram = inspect(worker);
        diagram.pages[0]
            .nodes
            .iter()
            .map(|node| node.bounds)
            .collect()
    };
    let before = places(&mut worker);
    let arrange = StudioEdit::Arrange {
        page: 0,
        by: Arrange::TopDown,
    };
    worker.edit(arrange).expect("arranged");
    let after = places(&mut worker);
    assert_ne!(after, before);
    // The one that points at the others is above both.
    assert!(after[1].y() > after[0].y() && after[2].y() > after[0].y());

    undo(&mut worker);
    assert_eq!(places(&mut worker), before);
    for by in Arrange::ALL {
        // Every way of the panel is one the engine knows.
        match worker.edit(StudioEdit::Arrange { page: 0, by: *by }) {
            Ok(_) | Err(WebErrorCode::Unchanged) => {}
            Err(code) => panic!("{by:?}: {code:?}"),
        }
    }
    let _ = worker.is_replayed_by(self::worker().blank(false));
}

#[test]
fn layers_and_pools_are_in_the_saved_file() {
    let layer = |name: &str| StudioEdit::LayerAdd {
        page: 0,
        name: name.into(),
    };
    for format in [LocalFormat::Drawio, LocalFormat::Vsdx] {
        let mut worker = worker().blank(true);
        if format == LocalFormat::Drawio {
            worker.edit(pool(true, true)).expect("a pool");
        }
        worker.edit(layer("Notes")).expect("a layer");
        add_node(&mut worker, 40.0, 700.0, "Review");
        let pools = layers(&mut worker).pools;
        let bytes = worker.export(format);
        let mut again = self::worker().open(format, &bytes);
        let view = layers(&mut again);
        assert!(view.layers.iter().any(|layer| layer.name == "Notes"));
        let diagram = inspect(&mut again);
        let mut nodes = diagram.pages[0].nodes.iter();
        assert!(nodes.any(|node| node.label == "Review"), "{format:?}");
        if format == LocalFormat::Drawio {
            assert_eq!(pools.len(), 1);
            let names = |pools: &[PoolView]| -> Vec<(String, u32)> {
                let lanes = pools.iter().flat_map(|pool| &pool.lanes);
                lanes.map(|lane| (lane.name.clone(), lane.size)).collect()
            };
            assert_eq!(names(&view.pools), names(&pools));
        }

        // A file that was only opened is saved as it came, and it can be changed.
        assert_eq!(again.export(format), bytes);
        again.edit(layer("More")).expect("a layer");
        let last = layers(&mut again).layers.pop().expect("a layer");
        assert_eq!(last.name, "More");
    }
}

/// A file with `pools` pools of `lanes` lanes each, all of them with long names.
fn many_pools(pools: usize, lanes: usize) -> Vec<u8> {
    let long = "n".repeat(240);
    let style = "swimlane;startSize=30;container=1;whiteSpace=wrap;";
    let mut xml =
        String::from("<mxGraphModel><root><mxCell id=\"0\"/><mxCell id=\"1\" parent=\"0\"/>");
    let mut cell = |id: &str, parent: &str, more: &str, x: usize, y: usize, w: usize, h: usize| {
        xml.push_str(&format!(
            "<mxCell id=\"{id}\" parent=\"{parent}\" value=\"{long}\" \
             style=\"{style}{more}\" vertex=\"1\"><mxGeometry x=\"{x}\" y=\"{y}\" \
             width=\"{w}\" height=\"{h}\" as=\"geometry\"/></mxCell>"
        ));
    };
    for pool in 0..pools {
        let id = format!("p{pool}");
        let stack = "childLayout=stackLayout;resizeParent=1;resizeParentMax=0;horizontal=1;";
        cell(&id, "1", stack, 0, pool * 200, lanes * 100, 180);
        for lane in 0..lanes {
            let own = format!("{id}l{lane}");
            cell(&own, &id, "horizontal=1;", lane * 100, 30, 100, 150);
        }
    }
    xml.push_str("</root></mxGraphModel>");
    xml.into_bytes()
}

/// One answer has room for so much. The rest is left out, and the answer says so.
#[test]
fn more_than_one_answer_takes_is_left_out_and_said() {
    for (pools, lanes) in [(40, 20), (MAX_STUDIO_CHOICES + 1, 1)] {
        let file = many_pools(pools, lanes);
        let mut worker = worker().open(LocalFormat::Drawio, &file);
        let view = layers(&mut worker);
        assert!(view.more);
        assert!(!view.pools.is_empty() && view.pools.len() < pools);
        let names = view.pools.iter().flat_map(|pool| {
            let lanes = pool.lanes.iter().map(|lane| lane.name.len());
            lanes.chain([pool.name.len()])
        });
        assert!(names.sum::<usize>() <= MAX_STUDIO_TEXT_BYTES);
        assert_eq!(view.pools[0].lanes.len(), lanes);
    }
    let file = many_pools(3, 2);
    let mut worker = worker().open(LocalFormat::Drawio, &file);
    let view = layers(&mut worker);
    assert_eq!((view.pools.len(), view.more), (3, false));
}

#[test]
fn an_edit_of_another_engine_is_refused() {
    let mut worker = worker().blank(false);
    assert_eq!(
        worker.edit(StudioEdit::FormClear),
        Err(WebErrorCode::Unsupported)
    );
    assert_eq!(worker.ask(StudioAsk::Form), Err(WebErrorCode::Unsupported));
}

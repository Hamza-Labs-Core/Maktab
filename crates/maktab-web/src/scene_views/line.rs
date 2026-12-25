//! The handles of the selected connector on the page. They are buttons, so that every one
//! can be reached and used from the keyboard. See [`crate::rosoom::line`].

use super::{
    attr, doc, focus_in_place, focus_stage, mk, place_on_screen, set_css, set_flag, set_text,
    sync_attached, wheel_over_canvas, Listeners, LocalCb, SceneSurface,
};
use crate::locale::LocaleStrings;
use crate::rosoom::line::{LineGoal, LineHandle, LineKey, LineMark};
use crate::rosoom::RosoomEditorState;
use crate::scene::arrow_nudge_delta;
use leptos::html::Div;
use leptos::prelude::*;
use maktab_protocol::web::line::LinePart;
use maktab_protocol::web::scene::{SceneOp, ScenePoint, SceneRect};
use std::cell::RefCell;
use wasm_bindgen::JsCast;
use web_sys::{Document, Element, KeyboardEvent, MouseEvent, PointerEvent};

const ROOT: &str = "rosoomLine";
/// How near a press has to be to a handle, in CSS pixels: with a mouse, with a finger.
const REACH_PX: [f32; 2] = [12.0, 24.0];
/// Room between a shape and the frame that marks it, in CSS pixels.
const GOAL_ROOM_PX: f32 = 4.0;

struct HandleDom {
    button: Element,
    name: Element,
    hint: Element,
}

struct LineDom {
    root: Element,
    goal: Element,
    points: Element,
    status: Element,
    tips: Element,
    handles: Vec<HandleDom>,
    /// The connector, and what its ends are called: a change is said aloud.
    said: Option<((u32, u64), [String; 2])>,
}

/// What is shown at one moment.
#[derive(Default)]
struct Shown {
    target: Option<(u32, u64)>,
    rev: Option<u32>,
    marks: Vec<LineMark>,
    names: Vec<String>,
    ends: [String; 2],
    goal: Option<LineGoal>,
    focus: Option<LineHandle>,
}

fn button(index: usize) -> Option<Element> {
    doc()?.get_element_by_id(&format!("{ROOT}{index}"))
}

fn part_name(handle: LineHandle) -> String {
    match handle {
        LineHandle::End { start: true } => "start".to_owned(),
        LineHandle::End { start: false } => "end".to_owned(),
        LineHandle::Part(LinePart::Bend(i)) => format!("bend-{i}"),
        LineHandle::Part(LinePart::Leg(i)) => format!("leg-{i}"),
        LineHandle::Part(LinePart::Segment { index, upright }) => {
            format!("{}-{index}", if upright { "upright" } else { "level" })
        }
        LineHandle::Whole => String::new(),
    }
}

fn hint(handle: LineHandle, s: &LocaleStrings) -> &str {
    match handle {
        LineHandle::End { .. } => &s.line_end_hint,
        LineHandle::Part(LinePart::Leg(_)) => &s.line_leg_hint,
        _ => &s.line_bend_hint,
    }
}

fn put_at(el: &Element, st: &RosoomEditorState, at: ScenePoint) {
    let t = &st.transform;
    let left = t.origin_x + (at.x() - t.pan_x) * t.zoom;
    let top = t.origin_y + (at.y() - t.pan_y) * t.zoom;
    set_css(el, "left", &format!("{left:.1}px"));
    set_css(el, "top", &format!("{top:.1}px"));
}

impl Shown {
    fn of(st: &RosoomEditorState, s: &LocaleStrings) -> Self {
        let marks = st.line_marks();
        let end = |start| st.line_name(LineHandle::End { start }, s);
        Self {
            target: st.line_target(),
            rev: st.line_rev(),
            names: marks.iter().map(|m| st.line_name(m.handle, s)).collect(),
            ends: [end(true), end(false)],
            goal: st.line_goal(),
            focus: st.line_focus(),
            marks,
        }
    }
}

impl LineDom {
    fn new(d: &Document) -> Self {
        let root = mk(d, "div", "scene-line", ROOT);
        let goal = mk(d, "div", "scene-line-goal", "");
        let points = mk(d, "div", "", "");
        attr(&points, "aria-hidden", "true");
        let status = mk(d, "div", "visually-hidden", "");
        attr(&status, "role", "status");
        let tips = mk(d, "div", "tipw", "");
        for part in [&points, &status, &tips] {
            let _ = root.append_child(part);
        }
        Self {
            root,
            goal,
            points,
            status,
            tips,
            handles: Vec::new(),
            said: None,
        }
    }

    fn add_handle(&mut self, d: &Document) -> Element {
        let id = format!("{ROOT}{}", self.handles.len());
        let button = mk(d, "button", "scene-line-handle", &id);
        attr(&button, "type", "button");
        let tip = mk(d, "span", "tip tip-line", &format!("tip-{id}"));
        attr(&tip, "role", "tooltip");
        let name = mk(d, "span", "tip-text", "");
        let hint = mk(d, "span", "tip-hint", "");
        let _ = tip.append_child(&name);
        let _ = tip.append_child(&hint);
        attr(&button, "data-tip", &tip.id());
        attr(&button, "aria-describedby", &tip.id());
        let _ = self.tips.append_child(&tip);
        let _ = self.root.append_child(&button);
        self.handles.push(HandleDom {
            button: button.clone(),
            name,
            hint,
        });
        button
    }

    fn show_goal(&self, d: &Document, st: &RosoomEditorState, goal: Option<&LineGoal>) {
        let framed = goal.is_some_and(|goal| {
            let room = GOAL_ROOM_PX / st.transform.zoom;
            let b = goal.bounds;
            let (w, h) = (b.w() + 2.0 * room, b.h() + 2.0 * room);
            set_css(
                &self.goal,
                "transform",
                &format!("rotate({:.2}deg)", goal.angle),
            );
            SceneRect::new(b.x() - room, b.y() - room, w, h)
                .is_ok_and(|around| place_on_screen(&self.goal, st, around))
        });
        sync_attached(&self.root, &self.goal, framed);
        self.points.set_text_content(None);
        for (i, at) in goal.iter().flat_map(|goal| goal.points.iter().enumerate()) {
            let point = mk(d, "div", "scene-line-point", "");
            set_flag(
                &point,
                "data-hot",
                goal.and_then(|goal| goal.hot) == Some(i),
            );
            put_at(&point, st, *at);
            let _ = self.points.append_child(&point);
        }
    }

    /// The focus stays on the part it was on, although another button may stand for it now.
    fn keep_focus(&self, d: &Document, shown: &Shown) {
        let Some(active) = d.active_element() else {
            return;
        };
        if !(self.handles.iter()).any(|handle| handle.button == active) {
            return;
        }
        if shown.marks.is_empty() {
            return focus_stage();
        }
        let place = |mark: &LineMark| Some(mark.handle) == shown.focus;
        let index = shown.marks.iter().position(place).unwrap_or(0);
        let button = &self.handles[index].button;
        if *button != active {
            focus_in_place(button);
        }
    }

    fn say_ends(&mut self, shown: &mut Shown) {
        let Some(target) = shown.target.filter(|_| !shown.marks.is_empty()) else {
            return;
        };
        let ends = std::mem::take(&mut shown.ends);
        if let Some((_, before)) = self.said.as_ref().filter(|(of, _)| *of == target) {
            let new = ends.iter().zip(before).find(|(now, was)| now != was);
            if let Some((now, _)) = new {
                set_text(&self.status, now);
            }
        } else {
            set_text(&self.status, "");
        }
        self.said = Some((target, ends));
    }
}

/// Focus the first handle of the selected connector, or the last. False when it has none.
pub fn focus_line_handle(last: bool) -> bool {
    let mut shown = (0..)
        .map_while(button)
        .take_while(|b| !b.has_attribute("hidden"));
    let found = if last { shown.last() } else { shown.next() };
    if let Some(button) = &found {
        focus_in_place(button);
    }
    found.is_some()
}

/// Keep the handles of the selected connector in `host`.
pub(super) fn show_line(
    surface: SceneSurface,
    strings: Memo<LocaleStrings>,
    host: NodeRef<Div>,
    send: LocalCb<SceneOp>,
) {
    let listeners = StoredValue::new_local(Listeners::default());
    on_cleanup(move || listeners.update_value(Listeners::clear));
    // What each button stands for.
    let parts = StoredValue::new_local(Vec::<LineHandle>::new());
    let dom = RefCell::new(None::<LineDom>);
    Effect::new(move |_| {
        let (Some(host), Some(d)) = (host.get(), doc()) else {
            return;
        };
        let host: Element = host.into();
        let mut dom = dom.borrow_mut();
        let dom = dom.get_or_insert_with(|| {
            let dom = LineDom::new(&d);
            listeners.update_value(|bag| {
                bag.on(&dom.root, "wheel", |ev| wheel_over_canvas(&ev));
                // A press gives the focus itself, to the handle it takes.
                bag.on(&dom.root, "mousedown", |ev| ev.prevent_default());
            });
            dom
        });
        let mut shown = if surface.is_rosoom.get() {
            strings.with(|s| surface.rosoom.with(|st| Shown::of(st, s)))
        } else {
            Shown::default()
        };
        while dom.handles.len() < shown.marks.len() {
            let index = dom.handles.len();
            let button = dom.add_handle(&d);
            listeners.update_value(|bag| {
                bag.on(&button, "pointerdown", move |ev| {
                    if let Ok(ev) = ev.dyn_into::<PointerEvent>() {
                        press(surface, parts, &ev);
                    }
                });
                bag.on(&button, "dblclick", move |ev| {
                    if let Ok(ev) = ev.dyn_into::<MouseEvent>() {
                        take_out(surface, send, &ev);
                    }
                });
                bag.on(&button, "focus", move |_| {
                    let handle = parts.with_value(|parts| parts.get(index).copied());
                    let known = surface.rosoom.with_untracked(RosoomEditorState::line_focus);
                    if let Some(handle) = handle.filter(|_| handle != known) {
                        surface.rosoom.update(|st| st.focus_line(handle));
                    }
                });
                bag.on(&button, "keydown", move |ev| {
                    if let Ok(ev) = ev.dyn_into::<KeyboardEvent>() {
                        press_key(surface, send, parts, index, &ev);
                    }
                });
            });
        }
        parts.set_value(shown.marks.iter().map(|mark| mark.handle).collect());
        sync_attached(
            &host,
            &dom.root,
            !shown.marks.is_empty() || shown.goal.is_some(),
        );
        strings.with(|s| {
            surface.rosoom.with_untracked(|st| {
                for ((handle, mark), name) in dom.handles.iter().zip(&shown.marks).zip(&shown.names)
                {
                    let button = &handle.button;
                    set_flag(button, "hidden", false);
                    attr(button, "aria-label", name);
                    attr(button, "data-line-part", &part_name(mark.handle));
                    attr(button, "data-look", mark.look);
                    attr(button, "data-x", &format!("{:.2}", mark.at.x()));
                    attr(button, "data-y", &format!("{:.2}", mark.at.y()));
                    set_flag(button, "data-away", mark.away);
                    put_at(button, st, mark.at);
                    set_text(&handle.name, name);
                    set_text(&handle.hint, hint(mark.handle, s));
                }
                dom.show_goal(&d, st, shown.goal.as_ref());
            });
        });
        let dragging = shown.marks.iter().any(|mark| mark.away);
        set_flag(&dom.root, "data-dragging", dragging);
        // It is there once the document has every edit.
        match shown.rev {
            Some(rev) => attr(&dom.root, "data-line-rev", &rev.to_string()),
            None => set_flag(&dom.root, "data-line-rev", false),
        }
        dom.keep_focus(&d, &shown);
        for handle in dom.handles.iter().skip(shown.marks.len()) {
            set_flag(&handle.button, "hidden", true);
        }
        dom.say_ends(&mut shown);
    });
}

/// Take hold of the handle that is nearest: the buttons are wide, and can overlap.
fn press(
    surface: SceneSurface,
    parts: StoredValue<Vec<LineHandle>, LocalStorage>,
    ev: &PointerEvent,
) {
    let Some((point, scale)) = surface.locate(ev).filter(|_| surface.may_start(ev)) else {
        return;
    };
    let reach = REACH_PX[usize::from(ev.pointer_type() != "mouse")] * scale;
    let near = |st: &RosoomEditorState| st.line_handle_near(point, reach);
    let Some(handle) = surface.rosoom.with_untracked(near) else {
        // The press goes on to what is below.
        return;
    };
    ev.prevent_default();
    ev.stop_propagation();
    // As on the line itself, a finger that only taps opens the text.
    surface.tapped.set_value(ev.pointer_type() == "touch");
    let index = parts.with_value(|parts| parts.iter().position(|part| *part == handle));
    if let Some(button) = index.and_then(button) {
        focus_in_place(&button);
    }
    surface.rosoom.update(|st| {
        // Not before the document has the last edit.
        let _ = st.begin_line(handle, point, Some(ev.pointer_id()));
    });
}

/// A double click takes a bend out.
fn take_out(surface: SceneSurface, send: LocalCb<SceneOp>, ev: &MouseEvent) {
    let Some((point, scale)) = surface.locate(ev) else {
        return;
    };
    let near = |st: &RosoomEditorState| st.line_handle_near(point, REACH_PX[1] * scale);
    let handle = surface.rosoom.with_untracked(near);
    if let Some(handle @ LineHandle::Part(LinePart::Bend(_))) = handle {
        ev.prevent_default();
        ev.stop_propagation();
        surface.rosoom.update(|st| st.focus_line(handle));
        do_key(surface, send, LineKey::Remove);
    }
}

fn do_key(surface: SceneSurface, send: LocalCb<SceneOp>, key: LineKey) {
    let op = surface.rosoom.try_update(|st| st.line_key(key)).flatten();
    if let Some(op) = op {
        send.with_value(|send| send(op));
    }
}

fn press_key(
    surface: SceneSurface,
    send: LocalCb<SceneOp>,
    parts: StoredValue<Vec<LineHandle>, LocalStorage>,
    index: usize,
    ev: &KeyboardEvent,
) {
    if ev.is_composing() || ev.ctrl_key() || ev.meta_key() || ev.alt_key() {
        return;
    }
    let count = parts.with_value(Vec::len);
    let Some(handle) = parts.with_value(|parts| parts.get(index).copied()) else {
        return;
    };
    let is_end = matches!(handle, LineHandle::End { .. });
    let back = ev.shift_key();
    let key = ev.key();
    let act = match key.as_str() {
        // While something is dragged, Escape puts it back.
        "Escape" if surface.gesture().is_none() => {
            focus_stage();
            None
        }
        "PageDown" | "PageUp" => {
            let step = if key == "PageDown" { 1 } else { count - 1 };
            if let Some(button) = button((index + step) % count) {
                focus_in_place(&button);
            }
            None
        }
        "Delete" | "Backspace" if !is_end => Some(LineKey::Remove),
        "Enter" if is_end => {
            let rtl = doc()
                .and_then(|d| d.document_element())
                .is_some_and(|root| root.get_attribute("dir").as_deref() == Some("rtl"));
            Some(LineKey::Shape { back, rtl })
        }
        " " if is_end => Some(LineKey::Point { back }),
        // They would press the button, which does nothing.
        "Enter" | " " => None,
        _ => match arrow_nudge_delta(&key, back) {
            Some((dx, dy)) => Some(LineKey::Move(dx, dy)),
            None => return,
        },
    };
    ev.prevent_default();
    ev.stop_propagation();
    if let Some(act) = act {
        do_key(surface, send, act);
    }
}

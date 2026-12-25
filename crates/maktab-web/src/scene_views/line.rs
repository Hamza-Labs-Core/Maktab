//! The handles of the selected connector on the page. They are buttons, so that every one
//! can be reached and used from the keyboard. See [`crate::rosoom::line`].

use super::{
    attr, canvas_size, doc, focus_in_place, focus_stage, mk, place_on_screen, set_css, set_flag,
    set_text, sync_attached, wheel_over_canvas, Listeners, LocalCb, SceneSurface,
};
use crate::locale::LocaleStrings;
use crate::rosoom::keys::HeldKey;
use crate::rosoom::line::look_name;
use crate::rosoom::RosoomEditorState;
use leptos::html::Div;
use leptos::prelude::*;
use maktab_protocol::web::line::{LineAct, LineGoal, LineHandle, LinePart};
use maktab_protocol::web::scene::{SceneDelta, SceneOp, ScenePoint, SceneRect};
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
    /// What was there last: a change is said aloud.
    said: Option<Said>,
}

struct Said {
    line: (u32, u64),
    rev: u32,
    /// What its ends are called.
    ends: [String; 2],
    /// Where the handle with the focus is.
    at: Option<ScenePoint>,
}

fn button(index: usize) -> Option<Element> {
    doc()?.get_element_by_id(&format!("{ROOT}{index}"))
}

fn part_name(handle: LineHandle) -> String {
    match handle {
        LineHandle::Start => "start".to_owned(),
        LineHandle::End => "end".to_owned(),
        LineHandle::Part(LinePart::Bend(i)) => format!("bend-{i}"),
        LineHandle::Part(LinePart::Leg(i)) => format!("leg-{i}"),
        LineHandle::Part(LinePart::Segment { index, upright }) => {
            format!("{}-{index}", if upright { "upright" } else { "level" })
        }
    }
}

fn hint(handle: LineHandle, s: &LocaleStrings) -> &str {
    match handle {
        LineHandle::Start | LineHandle::End => &s.line_end_hint,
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
                &format!("rotate({:.2}deg)", goal.angle.degrees()),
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
                goal.and_then(|goal| goal.hot) == Some(i as u8),
            );
            put_at(&point, st, *at);
            let _ = self.points.append_child(&point);
        }
    }

    /// The focus stays on the part it was on, although another button may stand for it now.
    /// `held`: a part has it, but the document was asked again and may call it otherwise.
    fn keep_focus(&self, d: &Document, shown: usize, focus: Option<usize>, held: bool) {
        let Some(active) = d.active_element() else {
            return;
        };
        let Some(at) = self.handles.iter().position(|h| h.button == active) else {
            return;
        };
        if shown == 0 || !held {
            return focus_stage();
        }
        // The next answer tells which one it is. Another one must not take the keys until then.
        if focus.is_none() && at < shown {
            return;
        }
        let button = &self.handles[focus.unwrap_or(0)].button;
        if *button != active {
            focus_in_place(button);
        }
    }

    /// Say what an end is attached to now, or else where the handle with the focus went.
    /// True when it went somewhere.
    fn say(&mut self, st: &RosoomEditorState, s: &LocaleStrings, names: &[String]) -> bool {
        let (Some(line), Some(rev)) = (st.line_target(), st.line_rev()) else {
            return false;
        };
        let marks = st.line_marks();
        let (Some(first), Some(last)) = (names.first(), names.last()) else {
            return false;
        };
        if marks.iter().any(|mark| mark.away) {
            return false;
        }
        let focus = st.line_focus();
        let now = Said {
            line,
            rev,
            ends: [first.clone(), last.clone()],
            at: focus.map(|i| marks[i].at),
        };
        let before = self.said.replace(now).filter(|was| was.line == line);
        let Some(before) = before else {
            set_text(&self.status, "");
            return false;
        };
        let mut ends = [first, last].into_iter().zip(&before.ends);
        let went = focus.filter(|i| before.rev != rev && before.at != Some(marks[*i].at));
        if let Some((now, _)) = ends.find(|(now, was)| now != was) {
            set_text(&self.status, now);
        } else if let Some(i) = went {
            let at = marks[i].at;
            let text = s
                .line_place
                .replace("{x}", &format!("{:.0}", at.x()))
                .replace("{y}", &format!("{:.0}", at.y()))
                .replace("{name}", &names[i]);
            set_text(&self.status, &text);
        }
        went.is_some()
    }
}

/// The page moves so far that the handle with the focus is seen.
fn show_focus(surface: SceneSurface) {
    let (w, h) = canvas_size();
    surface.rosoom.update(|st| {
        st.show_line_focus(w, h);
    });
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
        let is_open = surface.is_rosoom.get();
        let count = surface.rosoom.with(|st| st.line_marks().len());
        let count = if is_open { count } else { 0 };
        while dom.handles.len() < count {
            let index = dom.handles.len();
            let button = dom.add_handle(&d);
            listeners.update_value(|bag| {
                bag.on(&button, "pointerdown", move |ev| {
                    if let Ok(ev) = ev.dyn_into::<PointerEvent>() {
                        press(surface, &ev);
                    }
                });
                bag.on(&button, "dblclick", move |ev| {
                    if let Ok(ev) = ev.dyn_into::<MouseEvent>() {
                        take_out(surface, send, &ev);
                    }
                });
                bag.on(&button, "focus", move |_| {
                    let known = surface.rosoom.with_untracked(RosoomEditorState::line_focus);
                    if known != Some(index) {
                        surface.held.update_value(HeldKey::let_go);
                        surface.rosoom.update(|st| st.focus_line(index));
                        show_focus(surface);
                    }
                });
                bag.on(&button, "keydown", move |ev| {
                    if let Ok(ev) = ev.dyn_into::<KeyboardEvent>() {
                        press_key(surface, send, index, &ev);
                    }
                });
            });
        }
        let (focus, held, went) = strings.with(|s| {
            surface.rosoom.with_untracked(|st| {
                let marks = &st.line_marks()[..count];
                let goal = st.line().and_then(|line| line.goal.as_ref());
                let goal = goal.filter(|_| count > 0);
                sync_attached(&host, &dom.root, count > 0);
                let names: Vec<_> = marks.iter().map(|mark| st.line_name(mark, s)).collect();
                for ((handle, mark), name) in dom.handles.iter().zip(marks).zip(&names) {
                    let button = &handle.button;
                    set_flag(button, "hidden", false);
                    attr(button, "aria-label", name);
                    attr(button, "data-line-part", &part_name(mark.handle));
                    attr(button, "data-look", look_name(mark.look));
                    attr(button, "data-x", &format!("{:.2}", mark.at.x()));
                    attr(button, "data-y", &format!("{:.2}", mark.at.y()));
                    set_flag(button, "data-away", mark.away);
                    put_at(button, st, mark.at);
                    set_text(&handle.name, name);
                    set_text(&handle.hint, hint(mark.handle, s));
                }
                dom.show_goal(&d, st, goal);
                set_flag(
                    &dom.root,
                    "data-dragging",
                    marks.iter().any(|mark| mark.away),
                );
                // It is there once the document has every edit.
                match st.line_rev() {
                    Some(rev) => attr(&dom.root, "data-line-rev", &rev.to_string()),
                    None => set_flag(&dom.root, "data-line-rev", false),
                }
                for handle in dom.handles.iter().skip(count) {
                    set_flag(&handle.button, "hidden", true);
                }
                let held = st.holds_line_focus();
                (st.line_focus(), held, dom.say(st, s, &names))
            })
        });
        dom.keep_focus(&d, count, focus, held);
        let active = d.active_element();
        if went && active.is_some_and(|el| dom.handles.iter().any(|h| h.button == el)) {
            show_focus(surface);
        }
    });
}

/// Take hold of the handle that is nearest: the buttons are wide, and can overlap.
fn press(surface: SceneSurface, ev: &PointerEvent) {
    if surface.finger(ev) {
        return ev.stop_propagation();
    }
    let Some((point, scale)) = surface.locate(ev).filter(|_| surface.may_start(ev)) else {
        return;
    };
    let reach = REACH_PX[usize::from(ev.pointer_type() != "mouse")] * scale;
    let near = |st: &RosoomEditorState| st.line_handle_near(point, reach);
    let Some(index) = surface.rosoom.with_untracked(near) else {
        // The press goes on to what is below.
        return;
    };
    ev.prevent_default();
    ev.stop_propagation();
    // As on the line itself, a finger that only taps opens the text.
    surface.tapped.set_value(ev.pointer_type() == "touch");
    surface.rosoom.update(|st| st.focus_line(index));
    if let Some(button) = button(index) {
        focus_in_place(&button);
    }
    surface.rosoom.update(|st| {
        let _ = st.begin_line(Some(index), point, Some(ev.pointer_id()));
    });
}

/// A double click takes a bend out.
fn take_out(surface: SceneSurface, send: LocalCb<SceneOp>, ev: &MouseEvent) {
    let Some((point, scale)) = surface.locate(ev) else {
        return;
    };
    let bend = |st: &RosoomEditorState| {
        let index = st.line_handle_near(point, REACH_PX[1] * scale)?;
        let part = st.line_marks()[index].handle;
        matches!(part, LineHandle::Part(LinePart::Bend(_))).then_some(index)
    };
    if let Some(index) = surface.rosoom.with_untracked(bend) {
        ev.prevent_default();
        ev.stop_propagation();
        surface.rosoom.update(|st| st.focus_line(index));
        let out = |st: &RosoomEditorState| st.line_key(LineAct::Remove);
        if let Some(op) = surface.rosoom.with_untracked(out) {
            send.with_value(|send| send(op));
        }
    }
}

fn press_key(surface: SceneSurface, send: LocalCb<SceneOp>, index: usize, ev: &KeyboardEvent) {
    if ev.is_composing() || ev.ctrl_key() || ev.meta_key() || ev.alt_key() {
        return;
    }
    let marks = |st: &RosoomEditorState| {
        let marks = st.line_marks();
        Some((marks.len(), marks.get(index)?.handle))
    };
    let Some((count, handle)) = surface.rosoom.with_untracked(marks) else {
        return;
    };
    let is_end = !matches!(handle, LineHandle::Part(_));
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
        // A key that is held down takes out one bend only.
        "Delete" | "Backspace" if !is_end => (!ev.repeat()).then_some(LineAct::Remove),
        "Enter" if is_end => {
            let rtl = doc()
                .and_then(|d| d.document_element())
                .is_some_and(|root| root.get_attribute("dir").as_deref() == Some("rtl"));
            Some(LineAct::Shape { back, rtl })
        }
        " " if is_end => Some(LineAct::Point { back }),
        // They would press the button, which does nothing.
        "Enter" | " " => None,
        _ => match surface
            .rosoom
            .with_untracked(|st| st.arrow_delta(&key, back))
        {
            Some((dx, dy)) => SceneDelta::new(dx, dy).ok().map(LineAct::Move),
            None => return,
        },
    };
    ev.prevent_default();
    ev.stop_propagation();
    let op = act.and_then(|act| surface.rosoom.with_untracked(|st| st.line_key(act)));
    if let Some(op) = op {
        let op = surface.arrow(ev, op);
        send.with_value(|send| send(op));
    }
}

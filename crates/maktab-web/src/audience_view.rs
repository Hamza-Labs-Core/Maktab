//! Isolated same-origin `/#audience` display component (`S01-06`).
//!
//! Deliberately isolated from `SessionSupervisor`, `EngineHost`, editor state,
//! and speaker notes. Receives only verified [`AudienceEvent`] frames (`Frame`,
//! `Blank`, `White`, `End`) over a dedicated `MessageChannel` port after exact
//! origin, opener source, and one-use cryptographic nonce verification (binding
//! both the handshake reply and the port-transfer message to the nonce).
//!
//! Full screen is asked for here and nowhere else: browsers grant it only to the window
//! that was clicked or typed in. A refusal is said in this window and the show goes on.
//!
//! Sends only navigation intents ([`AudienceNavIntent`]) back to the presenter
//! when keys or presentation clickers are pressed while this window has focus.

use crate::commands::shortcut_key;
use crate::compositor::draw_rgba_letterboxed;
use crate::icons;
use crate::locale::{Locale, LocaleStrings};
use crate::shara2e7::audience::{verify_port_nonce, AudienceReceiver};
use crate::shara2e7::presenter::{BlankMode, PresentKeyDecoder};
use js_sys::{Array, ArrayBuffer, Function, Object, Promise, Reflect, Uint8Array};
use leptos::html::Main;
use leptos::prelude::*;
use maktab_protocol::web::scene::{AudienceEvent, SceneFallbackReason};
use maktab_protocol::web::WebEngine;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Element, HtmlCanvasElement, KeyboardEvent, MessageEvent, MessagePort};

const AUDIENCE_CANVAS_ID: &str = "audienceCanvas";

fn clear_audience_canvas() {
    if let Some(canvas) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(AUDIENCE_CANVAS_ID))
        .and_then(|el| el.dyn_into::<HtmlCanvasElement>().ok())
    {
        canvas.set_width(canvas.width());
    }
}

fn opener_window(win: &web_sys::Window) -> Option<web_sys::Window> {
    let val = win.opener().ok()?;
    if val.is_null() || val.is_undefined() || !val.is_object() {
        return None;
    }
    // Cross-realm `WindowProxy` fails `instanceof Window` in the popup's realm, so never use `dyn_into`.
    Some(val.unchecked_into::<web_sys::Window>())
}

/// How long the full screen button stays on the slide after the last pointer move.
const PROMPT_IDLE_MS: u64 = 8_000;

/// Language of the presenter's window, so this one shows the same.
pub fn opener_locale() -> Option<Locale> {
    let opener = opener_window(&web_sys::window()?)?;
    // Another site may have opened this window: reading its document then throws.
    let mut value: JsValue = opener.into();
    for key in ["document", "documentElement", "lang"] {
        value = Reflect::get(&value, &key.into()).ok()?;
    }
    match value.as_string()?.as_str() {
        "ar" => Some(Locale::Ar),
        "en" => Some(Locale::En),
        _ => None,
    }
}

/// Ask for full screen on `el` in this window, then say whether it was granted. The
/// browser grants it only during a click or a key press in this same window.
pub fn request_fullscreen(el: &Element, done: impl FnOnce(bool) + 'static) {
    let asked = Reflect::get(el, &"requestFullscreen".into())
        .ok()
        .and_then(|f| f.dyn_into::<Function>().ok())
        .and_then(|f| f.call0(el).ok());
    leptos::task::spawn_local(async move {
        let granted = match asked {
            Some(answer) => JsFuture::from(Promise::resolve(&answer)).await.is_ok(),
            None => false,
        };
        if !granted {
            tracing::warn!(
                name: "present.state",
                engine = WebEngine::Shara2e7.as_str(),
                action = "present_fullscreen",
                fallback_reason = SceneFallbackReason::FullscreenDenied.as_str(),
                outcome = "rejected",
                "full screen refused"
            );
        }
        done(granted);
    });
}

fn is_fullscreen() -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| Reflect::get(&d, &"fullscreenElement".into()).ok())
        .is_some_and(|el| !el.is_null() && !el.is_undefined())
}

fn leave_fullscreen() {
    let Some(d) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    if let Some(exit) = Reflect::get(&d, &"exitFullscreen".into())
        .ok()
        .and_then(|f| f.dyn_into::<Function>().ok())
    {
        let _ = exit.call0(&d);
    }
}

fn post_hello_to_opener(expected_origin: &str) {
    if expected_origin.is_empty() {
        return;
    }
    let Some(win) = web_sys::window() else {
        return;
    };
    let Some(opener) = opener_window(&win) else {
        return;
    };
    let hello = Object::new();
    let _ = Reflect::set(&hello, &"type".into(), &"maktab-audience-hello".into());
    let _ = opener.post_message(&hello, expected_origin);
}

/// Minimal audience-only display mounted exclusively on `/#audience`.
#[component]
pub fn AudienceView(locale: Locale) -> impl IntoView {
    let strings = LocaleStrings::load(locale);
    let receiver = RwSignal::new(AudienceReceiver::default());
    let fullscreen = RwSignal::new(false);
    let refused = RwSignal::new(false);
    let prompt_idle = RwSignal::new(false);
    let go_fullscreen = move || {
        let root = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.document_element());
        if let Some(root) = root.filter(|_| !is_fullscreen()) {
            request_fullscreen(&root, move |granted| {
                // The second click of a double-click is refused once the first one worked.
                refused.set(!granted && !is_fullscreen());
            });
        }
    };
    // The button leaves the slide after a while and comes back with the pointer.
    let idle_round = StoredValue::new(0u32);
    let wake_prompt = move || {
        prompt_idle.set(false);
        let round = idle_round.get_value().wrapping_add(1);
        idle_round.set_value(round);
        set_timeout(
            move || {
                if idle_round.get_value() == round {
                    prompt_idle.set(true);
                }
            },
            Duration::from_millis(PROMPT_IDLE_MS),
        );
    };
    wake_prompt();
    // Once the show is live the button leaves the slide at once; the pointer brings it back.
    let rest_prompt = move || {
        idle_round.set_value(idle_round.get_value().wrapping_add(1));
        prompt_idle.set(true);
    };
    let active_port: Rc<RefCell<Option<MessagePort>>> = Rc::new(RefCell::new(None));
    let pending_nonce: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let key_decoder: Rc<RefCell<PresentKeyDecoder>> =
        Rc::new(RefCell::new(PresentKeyDecoder::default()));

    // Attach same-origin handshake listener expecting init + nonce-bound MessagePort from window.opener.
    if let Some(win) = web_sys::window() {
        let expected_origin = win.location().origin().unwrap_or_default();
        let port_cell = active_port.clone();
        let nonce_cell = pending_nonce.clone();
        let on_window_msg = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
            let Some(win) = web_sys::window() else {
                return;
            };
            if expected_origin.is_empty() || ev.origin() != expected_origin {
                return;
            }
            let Some(opener) = opener_window(&win) else {
                return;
            };
            let source_ok = ev
                .source()
                .is_some_and(|src| Object::is(&JsValue::from(src), &JsValue::from(opener.clone())));
            if !source_ok {
                return;
            }
            let data = ev.data();
            let kind = Reflect::get(&data, &"type".into())
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_default();

            if kind == "maktab-audience-init" {
                let Some(nonce) = Reflect::get(&data, &"nonce".into())
                    .ok()
                    .and_then(|v| v.as_string())
                else {
                    return;
                };
                if nonce.len() != 32 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return;
                }
                *nonce_cell.borrow_mut() = Some(nonce.clone());
                let ack = Object::new();
                let _ = Reflect::set(&ack, &"type".into(), &"maktab-audience-ready".into());
                let _ = Reflect::set(&ack, &"nonce".into(), &nonce.into());
                let _ = opener.post_message(&ack, &expected_origin);
            } else if kind == "maktab-audience-port" {
                let ports = ev.ports();
                if ports.length() == 0 {
                    return;
                }
                let Ok(port) = ports.get(0).dyn_into::<MessagePort>() else {
                    return;
                };
                // P3: Tie port transfer strictly to the one-use handshake nonce.
                let received_nonce = Reflect::get(&data, &"nonce".into())
                    .ok()
                    .and_then(|v| v.as_string())
                    .unwrap_or_default();
                let expected = nonce_cell.borrow_mut().take();
                let nonce_ok = expected
                    .as_deref()
                    .is_some_and(|exp| verify_port_nonce(exp, &received_nonce));
                if !nonce_ok {
                    port.close();
                    return;
                }
                let port_for_close = port.clone();
                let on_port_msg =
                    Closure::<dyn FnMut(MessageEvent)>::new(move |pev: MessageEvent| {
                        let pdata = pev.data();
                        let header_val =
                            Reflect::get(&pdata, &"header".into()).unwrap_or(JsValue::UNDEFINED);
                        let Ok(header_buf) = header_val.dyn_into::<ArrayBuffer>() else {
                            return;
                        };
                        let header_bytes = Uint8Array::new(&header_buf).to_vec();
                        let Ok(event) = AudienceEvent::decode(&header_bytes) else {
                            return;
                        };
                        match event {
                            AudienceEvent::Frame(meta) => {
                                let payload_val = Reflect::get(&pdata, &"payload".into())
                                    .unwrap_or(JsValue::UNDEFINED);
                                let Ok(payload_buf) = payload_val.dyn_into::<ArrayBuffer>() else {
                                    return;
                                };
                                let rgba = Uint8Array::new(&payload_buf).to_vec();
                                if let Some(canvas) = web_sys::window()
                                    .and_then(|w| w.document())
                                    .and_then(|d| d.get_element_by_id(AUDIENCE_CANVAS_ID))
                                    .and_then(|el| el.dyn_into::<HtmlCanvasElement>().ok())
                                {
                                    if draw_rgba_letterboxed(&canvas, meta.w, meta.h, &rgba).is_ok()
                                    {
                                        let first =
                                            receiver.with_untracked(|r| r.frames_received == 0);
                                        receiver.update(|r| r.apply(AudienceEvent::Frame(meta)));
                                        if first {
                                            rest_prompt();
                                        }
                                    }
                                }
                            }
                            AudienceEvent::Blank => {
                                clear_audience_canvas();
                                receiver.update(|r| r.apply(AudienceEvent::Blank));
                            }
                            AudienceEvent::White => {
                                clear_audience_canvas();
                                receiver.update(|r| r.apply(AudienceEvent::White));
                            }
                            AudienceEvent::End => {
                                clear_audience_canvas();
                                receiver.update(|r| r.apply(AudienceEvent::End));
                                port_for_close.close();
                            }
                        }
                    });
                port.set_onmessage(Some(on_port_msg.as_ref().unchecked_ref()));
                on_port_msg.forget();
                port.start();
                if let Some(prev) = port_cell.borrow_mut().replace(port) {
                    prev.set_onmessage(None);
                    prev.close();
                }
                receiver.update(AudienceReceiver::on_connected);
            }
        });
        let _ =
            win.add_event_listener_with_callback("message", on_window_msg.as_ref().unchecked_ref());
        on_window_msg.forget();

        // P2.2: Document-level keyboard & clicker navigation forwarded as AudienceNavIntent only.
        if let Some(doc) = win.document() {
            let port_for_keys = active_port.clone();
            let decoder_cell = key_decoder.clone();
            let on_keydown = Closure::<dyn FnMut(KeyboardEvent)>::new(move |ev: KeyboardEvent| {
                if ev.ctrl_key() || ev.meta_key() || ev.alt_key() {
                    // There is no document in this window for the browser to save.
                    if !ev.alt_key()
                        && shortcut_key(&ev.key(), &ev.code()).eq_ignore_ascii_case("s")
                    {
                        ev.prevent_default();
                    }
                    return;
                }
                if ev.key().eq_ignore_ascii_case("f") && !ev.is_composing() && !ev.repeat() {
                    ev.prevent_default();
                    if is_fullscreen() {
                        leave_fullscreen();
                    } else {
                        go_fullscreen();
                    }
                    return;
                }
                // The full screen button takes Enter and Space while it has the focus.
                let on_button = ev
                    .target()
                    .and_then(|t| t.dyn_into::<Element>().ok())
                    .is_some_and(|el| el.tag_name().eq_ignore_ascii_case("button"));
                if on_button && decoder_cell.borrow().leaves_to_button(&ev.key()) {
                    return;
                }
                let action = decoder_cell
                    .borrow_mut()
                    .on_key(&ev.key(), ev.is_composing());
                let Some(intent) = action.and_then(|a| a.to_nav_intent()) else {
                    return;
                };
                ev.prevent_default();
                if let Some(port) = port_for_keys.borrow().as_ref() {
                    let bytes = intent.encode();
                    let msg = Object::new();
                    let transfer = Array::new();
                    let buf: JsValue = Uint8Array::from(bytes.as_slice()).buffer().into();
                    let _ = Reflect::set(&msg, &"nav".into(), &buf);
                    transfer.push(&buf);
                    let _ = port.post_message_with_transferable(&msg, &transfer);
                }
            });
            let _ = doc
                .add_event_listener_with_callback("keydown", on_keydown.as_ref().unchecked_ref());
            on_keydown.forget();
            for (event, action) in [
                (
                    "fullscreenchange",
                    Box::new(move || {
                        let on = is_fullscreen();
                        fullscreen.set(on);
                        if on {
                            refused.set(false);
                        }
                        wake_prompt();
                    }) as Box<dyn FnMut()>,
                ),
                ("dblclick", Box::new(go_fullscreen)),
                ("pointermove", Box::new(wake_prompt)),
                ("focusin", Box::new(wake_prompt)),
            ] {
                let cb = Closure::<dyn FnMut()>::wrap(action);
                let _ = doc.add_event_listener_with_callback(event, cb.as_ref().unchecked_ref());
                cb.forget();
            }
        }

        // P2.4: Announce readiness to opener immediately (and once more shortly after) so both
        // initial opens and popup reloads re-handshake with a fresh presenter nonce.
        let origin_hello = win.location().origin().unwrap_or_default();
        post_hello_to_opener(&origin_hello);
        set_timeout(
            move || {
                if !receiver.with_untracked(|r| r.connected) {
                    post_hello_to_opener(&origin_hello);
                }
            },
            Duration::from_millis(200),
        );
    }

    let label = strings.audience_view_label.clone();
    let waiting = strings.audience_waiting.clone();
    let blanked = strings.audience_blanked.clone();
    let ended = strings.audience_ended.clone();
    let fullscreen_label = strings.audience_fullscreen.clone();
    let fullscreen_refused = strings.present_fullscreen_refused.clone();
    let host_ref = NodeRef::<Main>::new();
    #[derive(Clone)]
    struct AudienceDom {
        stage: Element,
        canvas: Element,
        ended_ov: Element,
        blank_ov: Element,
        white_ov: Element,
        wait_ov: Element,
        prompt: Element,
        note: Element,
    }
    let nodes: Rc<RefCell<Option<AudienceDom>>> = Rc::new(RefCell::new(None));

    Effect::new(move |_| {
        let Some(main_el) = host_ref.get() else {
            return;
        };
        let root: Element = main_el.into();
        if nodes.borrow().is_none() {
            let Some(d) = web_sys::window().and_then(|w| w.document()) else {
                return;
            };
            let _ = root.set_attribute("aria-label", &label);
            let stage = d.create_element("div").expect("div");
            stage.set_class_name("audience-stage");
            let _ = stage.set_attribute("dir", "ltr");
            let canvas = d.create_element("canvas").expect("canvas");
            canvas.set_class_name("audience-canvas");
            canvas.set_id(AUDIENCE_CANVAS_ID);
            let _ = stage.append_child(&canvas);
            let _ = root.append_child(&stage);

            let mk_ov = |cls: &str, id: &str, txt: &str| {
                let el = d.create_element("div").expect("div");
                el.set_class_name(cls);
                el.set_id(id);
                let _ = el.set_attribute("role", "status");
                if !txt.is_empty() {
                    el.set_text_content(Some(txt));
                }
                el
            };
            let ended_ov = mk_ov("audience-overlay", "audienceEndedOverlay", &ended);
            let blank_ov = mk_ov("audience-overlay", "audienceBlankOverlay", &blanked);
            let white_ov = mk_ov(
                "audience-overlay audience-overlay-white",
                "audienceWhiteOverlay",
                "",
            );
            let wait_ov = mk_ov("audience-overlay", "audienceWaitingOverlay", &waiting);

            // "Click for full screen": the click has to happen in this window.
            let mk = |tag: &str, cls: &str, id: &str| {
                let el = d.create_element(tag).expect("element");
                el.set_class_name(cls);
                el.set_id(id);
                el
            };
            let prompt = mk("div", "audience-fullscreen", "audienceFullscreenPrompt");
            let button = mk("button", "audience-fullscreen-btn", "audienceFullscreenBtn");
            let _ = button.set_attribute("type", "button");
            let _ = button.set_attribute("aria-keyshortcuts", "F");
            button.set_inner_html(icons::FULLSCREEN);
            for (tag, cls, text) in [
                ("span", "", fullscreen_label.as_str()),
                ("kbd", "tip-kbd", "F"),
            ] {
                let part = mk(tag, cls, "");
                part.set_text_content(Some(text));
                if tag == "kbd" {
                    let _ = part.set_attribute("aria-hidden", "true");
                }
                let _ = button.append_child(&part);
            }
            let click = Closure::<dyn FnMut()>::new(go_fullscreen);
            let _ =
                button.add_event_listener_with_callback("click", click.as_ref().unchecked_ref());
            click.forget();
            let note = mk("p", "audience-fullscreen-note", "audienceFullscreenNote");
            let _ = note.set_attribute("role", "status");
            let _ = prompt.append_child(&button);
            let _ = prompt.append_child(&note);
            let _ = root.append_child(&prompt);
            *nodes.borrow_mut() = Some(AudienceDom {
                stage,
                canvas,
                ended_ov,
                blank_ov,
                white_ov,
                wait_ov,
                prompt,
                note,
            });
        }

        let Some(AudienceDom {
            stage,
            canvas,
            ended_ov,
            blank_ov,
            white_ov,
            wait_ov,
            prompt,
            note,
        }) = nodes.borrow().clone()
        else {
            return;
        };
        let (connected, is_blanked, blank_mode, is_ended, frames) = receiver.with(|r| {
            (
                r.connected,
                r.blanked,
                r.blank_mode,
                r.ended,
                r.frames_received,
            )
        });
        if fullscreen.get() || is_ended {
            let _ = prompt.set_attribute("hidden", "");
        } else {
            let _ = prompt.remove_attribute("hidden");
        }
        let resting = prompt_idle.get() && !refused.get();
        let _ = root.set_attribute(
            "data-audience-prompt",
            if resting { "idle" } else { "shown" },
        );
        prompt.set_class_name(if resting {
            "audience-fullscreen idle"
        } else {
            "audience-fullscreen"
        });
        note.set_text_content(Some(if refused.get() {
            fullscreen_refused.as_str()
        } else {
            ""
        }));
        let _ = root.set_attribute("data-audience-fullscreen", &fullscreen.get().to_string());
        let is_white = blank_mode == BlankMode::White;
        root.set_class_name(if is_white {
            "audience-view audience-white"
        } else {
            "audience-view"
        });
        let _ = root.set_attribute("data-audience-connected", &connected.to_string());
        let _ = root.set_attribute("data-audience-blanked", &is_blanked.to_string());
        let _ = root.set_attribute("data-audience-blank-mode", blank_mode.as_str());
        let _ = root.set_attribute("data-audience-ended", &is_ended.to_string());
        let _ = root.set_attribute("data-audience-frames", &frames.to_string());

        stage.set_class_name(if is_white {
            "audience-stage audience-white"
        } else {
            "audience-stage"
        });
        if is_blanked || is_ended || frames == 0 {
            let _ = canvas.set_attribute("hidden", "");
        } else {
            let _ = canvas.remove_attribute("hidden");
        }

        let sync = |child: &Element, show: bool| {
            let attached = child.parent_element().as_ref() == Some(&stage);
            if show && !attached {
                let _ = stage.append_child(child);
            } else if !show && attached {
                let _ = stage.remove_child(child);
            }
        };
        sync(&ended_ov, is_ended);
        sync(
            &blank_ov,
            !is_ended && is_blanked && blank_mode == BlankMode::Black,
        );
        sync(&white_ov, !is_ended && is_blanked && is_white);
        sync(&wait_ov, !is_ended && !is_blanked && frames == 0);
    });

    view! {
        <main class="audience-view" id="audienceView" role="main" node_ref=host_ref></main>
    }
}

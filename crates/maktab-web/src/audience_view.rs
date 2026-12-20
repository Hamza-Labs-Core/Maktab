//! Isolated same-origin `/#audience` display component (`S01-06`).
//!
//! Deliberately isolated from `SessionSupervisor`, `EngineHost`, editor state,
//! and speaker notes. Receives only verified [`AudienceEvent`] frames (`Frame`,
//! `Blank`, `White`, `End`) over a dedicated `MessageChannel` port after exact
//! origin, opener source, and one-use cryptographic nonce verification (binding
//! both the handshake reply and the port-transfer message to the nonce).
//!
//! Sends only navigation intents ([`AudienceNavIntent`]) back to the presenter
//! when keys or presentation clickers are pressed while this window has focus.

use crate::compositor::draw_rgba_letterboxed;
use crate::locale::{Locale, LocaleStrings};
use crate::shara2e7::audience::{verify_port_nonce, AudienceReceiver};
use crate::shara2e7::presenter::{BlankMode, PresentKeyDecoder};
use js_sys::{Array, ArrayBuffer, Object, Reflect, Uint8Array};
use leptos::html::Main;
use leptos::prelude::*;
use maktab_protocol::web::scene::AudienceEvent;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::{JsCast, JsValue};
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
                                        receiver.update(|r| r.apply(AudienceEvent::Frame(meta)));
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

    let label = strings.audience_view_label;
    let waiting = strings.audience_waiting;
    let blanked = strings.audience_blanked;
    let ended = strings.audience_ended;
    let host_ref = NodeRef::<Main>::new();
    #[derive(Clone)]
    struct AudienceDom {
        stage: Element,
        canvas: Element,
        ended_ov: Element,
        blank_ov: Element,
        white_ov: Element,
        wait_ov: Element,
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
            *nodes.borrow_mut() = Some(AudienceDom {
                stage,
                canvas,
                ended_ov,
                blank_ov,
                white_ov,
                wait_ov,
            });
        }

        let Some(AudienceDom {
            stage,
            canvas,
            ended_ov,
            blank_ov,
            white_ov,
            wait_ov,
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

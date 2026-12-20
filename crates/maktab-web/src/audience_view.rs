//! Isolated same-origin `/#audience` display component (`S01-06`).
//!
//! Deliberately isolated from `SessionSupervisor`, `EngineHost`, editor state,
//! and speaker notes. Receives only verified [`AudienceEvent`] frames (`Frame`,
//! `Blank`, `End`) over a dedicated `MessageChannel` port after exact origin,
//! opener source, and one-use nonce verification.

use crate::compositor::draw_rgba_letterboxed;
use crate::locale::{Locale, LocaleStrings};
use crate::shara2e7::audience::AudienceReceiver;
use js_sys::{ArrayBuffer, Object, Reflect, Uint8Array};
use leptos::prelude::*;
use maktab_protocol::web::scene::AudienceEvent;
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{HtmlCanvasElement, MessageEvent, MessagePort};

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

/// Minimal audience-only display mounted exclusively on `/#audience`.
#[component]
pub fn AudienceView(locale: Locale) -> impl IntoView {
    let strings = LocaleStrings::load(locale);
    let receiver = RwSignal::new(AudienceReceiver::default());
    let active_port: Rc<RefCell<Option<MessagePort>>> = Rc::new(RefCell::new(None));

    // Attach same-origin handshake listener expecting init + MessagePort from window.opener.
    if let Some(win) = web_sys::window() {
        let expected_origin = win.location().origin().unwrap_or_default();
        let port_cell = active_port.clone();
        let on_window_msg = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
            let Some(win) = web_sys::window() else {
                return;
            };
            if expected_origin.is_empty() || ev.origin() != expected_origin {
                return;
            }
            let Ok(opener_val) = win.opener() else {
                return;
            };
            let Ok(opener) = opener_val.dyn_into::<web_sys::Window>() else {
                return;
            };
            let source_ok = ev
                .source()
                .is_some_and(|src| JsValue::from(src) == JsValue::from(opener.clone()));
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
                    prev.close();
                }
                receiver.update(AudienceReceiver::on_connected);
            }
        });
        let _ =
            win.add_event_listener_with_callback("message", on_window_msg.as_ref().unchecked_ref());
        on_window_msg.forget();
    }

    let label = strings.audience_view_label;
    let waiting = strings.audience_waiting;
    let blanked = strings.audience_blanked;
    let ended = strings.audience_ended;

    view! {
        <main
            class="audience-view"
            id="audienceView"
            role="main"
            aria-label=label
            data-audience-connected=move || receiver.with(|r| r.connected.to_string())
            data-audience-blanked=move || receiver.with(|r| r.blanked.to_string())
            data-audience-ended=move || receiver.with(|r| r.ended.to_string())
            data-audience-frames=move || receiver.with(|r| r.frames_received.to_string())
        >
            <div class="audience-stage" dir="ltr">
                <canvas
                    class="audience-canvas"
                    id=AUDIENCE_CANVAS_ID
                    hidden=move || receiver.with(|r| r.blanked || r.ended || r.frames_received == 0)
                ></canvas>
                <Show when=move || receiver.with(|r| r.ended)>
                    <div class="audience-overlay" id="audienceEndedOverlay" role="status">
                        {ended.clone()}
                    </div>
                </Show>
                <Show when=move || receiver.with(|r| !r.ended && r.blanked)>
                    <div class="audience-overlay" id="audienceBlankOverlay" role="status">
                        {blanked.clone()}
                    </div>
                </Show>
                <Show when=move || receiver.with(|r| !r.ended && !r.blanked && r.frames_received == 0)>
                    <div class="audience-overlay" id="audienceWaitingOverlay" role="status">
                        {waiting.clone()}
                    </div>
                </Show>
            </div>
        </main>
    }
}

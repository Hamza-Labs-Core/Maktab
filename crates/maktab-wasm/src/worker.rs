//! Dedicated worker realm glue: one `message` listener, one dispatcher, one engine.
//!
//! Messages are `{ header: ArrayBuffer, payload?: ArrayBuffer }`. Replies use the same
//! shape and transfer their buffers, or one `ImageBitmap` for a frame. A panic aborts
//! as a WebAssembly trap, which the shell observes as a worker `error` event. Nothing
//! is caught or formatted here, so no exception text ever leaves this realm.

use crate::dispatch::{Dispatcher, Inbound, Outbound, Payload};
use js_sys::{Array, ArrayBuffer, Object, Reflect, Uint8Array};
use maktab_protocol::web::frame::{release_tag, MAX_HEADER_BYTES, WEB_RELEASE};
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::{Clamped, JsCast, JsValue};
use web_sys::{
    DedicatedWorkerGlobalScope, ImageBitmap, ImageData, MessageEvent, OffscreenCanvas,
    OffscreenCanvasRenderingContext2d,
};
use zeroize::Zeroize;

fn now_ms() -> u64 {
    js_sys::Date::now() as u64
}

use std::cell::RefCell;

thread_local! {
    static BITMAP_CANVAS: RefCell<Option<(OffscreenCanvas, OffscreenCanvasRenderingContext2d)>> =
        const { RefCell::new(None) };
}

/// Paint straight RGBA8 into a reusable worker-owned canvas and hand back an owned bitmap.
/// The `ImageData` view is transient: `putImageData` copies it synchronously.
fn bitmap(rgba: &[u8], w: u32, h: u32) -> Result<ImageBitmap, JsValue> {
    BITMAP_CANVAS.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some((canvas, _)) = slot.as_ref() {
            if canvas.width() != w {
                canvas.set_width(w);
            }
            if canvas.height() != h {
                canvas.set_height(h);
            }
        } else {
            let canvas = OffscreenCanvas::new(w, h)?;
            // The pixels come from the CPU, so keep the canvas there. WebKit can hand over an
            // empty bitmap from an accelerated worker canvas when several are on their way.
            let options = Object::new();
            Reflect::set(&options, &"willReadFrequently".into(), &JsValue::TRUE)?;
            let context = canvas
                .get_context_with_context_options("2d", &options)?
                .ok_or(JsValue::NULL)?
                .dyn_into::<OffscreenCanvasRenderingContext2d>()?;
            *slot = Some((canvas, context));
        }
        let (canvas, context) = slot.as_ref().ok_or(JsValue::NULL)?;
        let image = ImageData::new_with_u8_clamped_array_and_sh(Clamped(rgba), w, h)?;
        context.put_image_data(&image, 0.0, 0.0)?;
        canvas.transfer_to_image_bitmap()
    })
}

/// Probe context creation, painting and bitmap transfer end to end.
fn probe_bitmap() -> bool {
    let has = |name: &str| {
        Reflect::get(&js_sys::global(), &name.into()).is_ok_and(|value| value.is_function())
    };
    if !has("OffscreenCanvas") || !has("ImageBitmap") {
        return false;
    }
    match bitmap(&[0, 0, 0, 255], 1, 1) {
        Ok(probe) => {
            probe.close();
            true
        }
        Err(_) => false,
    }
}

fn post(
    scope: &DedicatedWorkerGlobalScope,
    dispatcher: &mut Dispatcher<crate::Session>,
    mut out: Outbound,
) {
    let message = Object::new();
    let transfer = Array::new();
    let mut payload = None::<JsValue>;
    if let Payload::Pixels { rgba, w, h } = &out.payload {
        match bitmap(rgba, *w, *h) {
            Ok(image) => payload = Some(image.into()),
            // A live transfer failed: resend this frame as copied straight RGBA8.
            Err(_) => out = dispatcher.downgrade(out),
        }
    }
    if let Payload::Bytes(bytes) = &out.payload {
        // A fresh JS-owned copy. Nothing transferred aliases WASM memory.
        payload = Some(Uint8Array::from(bytes.as_slice()).buffer().into());
    }
    let header: JsValue = Uint8Array::from(out.header.as_slice()).buffer().into();
    let _ = Reflect::set(&message, &"header".into(), &header);
    transfer.push(&header);
    if let Some(payload) = payload {
        let _ = Reflect::set(&message, &"payload".into(), &payload);
        transfer.push(&payload);
    }
    let _ = scope.post_message_with_transfer(&message, &transfer);
}

/// Install the message listener for the engine compiled into this build.
pub fn run() {
    let Some(engine) = crate::ENGINE else {
        return;
    };
    let _ = maktab_telemetry::init_web_telemetry();
    let scope: DedicatedWorkerGlobalScope = js_sys::global().unchecked_into();
    let mut dispatcher = Dispatcher::new(
        engine,
        release_tag(WEB_RELEASE),
        crate::session(engine, now_ms),
    );
    dispatcher.set_bitmap_capable(probe_bitmap());
    dispatcher.set_clock(now_ms);
    let max_input = dispatcher.limits().max_input_bytes;
    let reply_scope = scope.clone();
    let listener = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
        let data = event.data();
        let field = |name: &str| Reflect::get(&data, &name.into()).unwrap_or(JsValue::UNDEFINED);
        // An oversized or missing header decodes as an empty one and is rejected.
        let mut header = match field("header").dyn_into::<ArrayBuffer>() {
            Ok(buffer) if buffer.byte_length() as usize <= MAX_HEADER_BYTES => {
                Uint8Array::new(&buffer).to_vec()
            }
            _ => Vec::new(),
        };
        let payload = field("payload");
        let bytes;
        let inbound = if payload.is_undefined() || payload.is_null() {
            Inbound::None
        } else {
            match payload.dyn_into::<ArrayBuffer>() {
                Ok(buffer) if u64::from(buffer.byte_length()) <= max_input => {
                    bytes = Uint8Array::new(&buffer).to_vec();
                    Inbound::Bytes(&bytes)
                }
                _ => Inbound::Invalid,
            }
        };
        let reply = dispatcher.handle(&header, inbound);
        header.zeroize();
        if let Some(out) = reply {
            post(&reply_scope, &mut dispatcher, out);
        }
    });
    scope.set_onmessage(Some(listener.as_ref().unchecked_ref()));
    listener.forget();
}

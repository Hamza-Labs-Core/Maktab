//! Frame credits, leases and tiling on the shell side, and the main-thread canvas draw.
//!
//! The DOM canvas belongs to the shell, so a dead worker cannot strand it. Every frame
//! that arrives is either drawn or discarded, its bitmap is always closed, and its
//! lease is returned exactly once.

use maktab_protocol::web::frame::{FrameMeta, Viewport};
use maktab_protocol::web::WebErrorCode;

/// Frames a session may hold at once.
pub const FRAME_CREDITS: u8 = 2;

/// Largest single surface, in pixels (4 MP).
pub const MAX_SURFACE_PX: u32 = 4 * 1024 * 1024;

/// Bytes of frames a session may hold at once (32 MiB).
pub const MAX_FRAME_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// Device pixels for a canvas of `css` pixels, and how many of them there are to one of
/// those. The surface stays a single tile. On a screen with more pixels than that both
/// sides give way alike: the picture is a little softer, but nothing in it is stretched
/// and everything is where the pointer finds it.
pub fn surface_size(css: (u32, u32), device_ratio: f64) -> (u32, u32, f64) {
    let (css_w, css_h) = (f64::from(css.0), f64::from(css.1));
    let ratio = device_ratio.clamp(1.0, 4.0);
    let scaled = |css: f64| (css * ratio).round();
    let (w, h) = (scaled(css_w), scaled(css_h));
    let most = f64::from(MAX_SURFACE_PX);
    if w * h <= most {
        return (w as u32, h as u32, ratio);
    }
    let ratio = (most / (css_w * css_h)).sqrt();
    ((css_w * ratio) as u32, (css_h * ratio) as u32, ratio)
}

/// The most device pixels a diagram is drawn in once it rests: all those of an 8K screen.
pub const MAX_SHARP_PX: u32 = 7680 * 4320;

/// What Safari gives one canvas on a phone or tablet. More of it stays empty.
pub const SMALL_SHARP_PX: u32 = 4096 * 4096;

/// The largest of the pictures a sharp one is put together from. The worker answers nothing
/// else while it draws one.
const SHARP_TILE: (u32, u32) = (2048, 1024);

/// The fewest pixels of CSS, up to 4, that are whole pixels of a screen with `device_ratio` to
/// each: 2 at 1.5 and 4 at 1.25. At 1.1 there are none, and it is 1.
pub fn whole_step(device_ratio: f64) -> f64 {
    let is_whole = |step: &f64| (step * device_ratio - (step * device_ratio).round()).abs() < 0.001;
    [1.0, 2.0, 3.0, 4.0]
        .into_iter()
        .find(is_whole)
        .unwrap_or(1.0)
}

/// How far it is from `at` to the next multiple of `step`.
pub fn to_whole(at: f64, step: f64) -> f64 {
    ((at / step - 0.001).ceil() * step - at).max(0.0)
}

/// The canvas of a picture of a diagram that rests.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SharpSize {
    pub w: u32,
    pub h: u32,
    /// Its pixels to one of CSS.
    pub ratio: f64,
    /// How far it starts from the left and the top of the usual canvas, in its own pixels.
    pub inset: (f64, f64),
}

/// [`surface_size`] for the picture of a diagram that rests: each device pixel that is wholly
/// in `room`, the left, top, width and height of the usual canvas on the page, has its own, up
/// to `most` of them. It starts at a whole one, or a browser could blur it. `None` where the
/// usual picture, with `usual` pixels to one of CSS, is as sharp already.
pub fn sharp_size(room: [f64; 4], device_ratio: f64, usual: f64, most: u32) -> Option<SharpSize> {
    let [left, top, css_w, css_h] = room;
    // The browser's own zoom multiplies what the screen has.
    let whole = device_ratio.clamp(1.0, 8.0);
    let ratio = whole.min((f64::from(most) / (css_w * css_h)).sqrt());
    let side = |from: f64, css: f64| {
        if ratio < whole {
            return (0.0, (css * ratio) as u32);
        }
        // A side of 500 pixels at 1.1 is not exactly 550.
        let start = (from * ratio - 0.001).ceil();
        let end = ((from + css) * ratio + 0.001).floor();
        ((start - from * ratio).max(0.0), (end - start) as u32)
    };
    let ((x, w), (y, h)) = (side(left, css_w), side(top, css_h));
    (ratio > usual * 1.01 && w > 0 && h > 0).then_some(SharpSize {
        w,
        h,
        ratio,
        inset: (x, y),
    })
}

/// The pictures a sharp one is put together from, the top left one first. They have whole
/// pixels as edges and are all about as large.
pub fn plan_grid(view: Viewport) -> Vec<Viewport> {
    let columns = view.w.div_ceil(SHARP_TILE.0);
    let rows = view.h.div_ceil(SHARP_TILE.1);
    // Where a part starts. The one after it starts where it ends.
    let edge = |whole: u32, parts: u32, i: u32| {
        (u64::from(whole) * u64::from(i) / u64::from(parts.max(1))) as u32
    };
    // Plain loops, as chained iterators made the launcher larger.
    let mut parts = Vec::new();
    for row in 0..rows {
        let top = edge(view.h, rows, row);
        for column in 0..columns {
            let left = edge(view.w, columns, column);
            parts.push(Viewport {
                x: view.x.saturating_add_unsigned(left),
                y: view.y.saturating_add_unsigned(top),
                w: edge(view.w, columns, column + 1) - left,
                h: edge(view.h, rows, row + 1) - top,
                ..view
            });
        }
    }
    parts
}

/// The same canvas with at most `most` device pixels to one of `css`, which can be less than
/// one: a large page that is enlarged on a phone is drawn a little softer.
pub fn at_most(css: (u32, u32), surface: (u32, u32, f64), most: f64) -> (u32, u32, f64) {
    let (w, h, ratio) = surface;
    if ratio <= most {
        return surface;
    }
    // Rounded up it is still no larger than before.
    let scaled = |css: u32, before: u32| ((f64::from(css) * most).round() as u32).min(before);
    (scaled(css.0, w), scaled(css.1, h), most)
}

/// Accounting for frames the worker has handed over and not yet got back.
#[derive(Clone, Debug)]
pub struct FrameLedger {
    credits: u8,
    max_bytes: usize,
    live: Vec<(u32, usize)>,
    presented: u64,
    discarded: u64,
}

impl Default for FrameLedger {
    fn default() -> Self {
        Self::new(FRAME_CREDITS, MAX_FRAME_CACHE_BYTES)
    }
}

impl FrameLedger {
    pub fn new(credits: u8, max_bytes: usize) -> Self {
        Self {
            credits: credits.clamp(1, FRAME_CREDITS),
            max_bytes,
            live: Vec::new(),
            presented: 0,
            discarded: 0,
        }
    }

    pub fn credits(&self) -> u8 {
        self.credits
    }

    /// Frames currently held by the shell.
    pub fn live(&self) -> usize {
        self.live.len()
    }

    pub fn live_bytes(&self) -> usize {
        self.live.iter().map(|(_, bytes)| bytes).sum()
    }

    /// Frames drawn to the canvas.
    pub fn presented(&self) -> u64 {
        self.presented
    }

    /// Frames closed without being drawn: stale, invalid or orphaned by a restart.
    pub fn discarded(&self) -> u64 {
        self.discarded
    }

    /// Accept an arriving frame. A reused lease, a frame beyond the credit limit or
    /// one that would exceed the live cache means the worker broke the contract.
    pub fn admit(&mut self, frame: &FrameMeta) -> Result<(), WebErrorCode> {
        let bytes = frame
            .w
            .checked_mul(frame.h)
            .and_then(|px| px.checked_mul(4))
            .filter(|_| frame.w > 0 && frame.h > 0)
            .ok_or(WebErrorCode::Limit)? as usize;
        if bytes / 4 > MAX_SURFACE_PX as usize {
            return Err(WebErrorCode::Limit);
        }
        if self.live.iter().any(|(lease, _)| *lease == frame.lease) {
            return Err(WebErrorCode::BadFrame);
        }
        if self.live.len() >= usize::from(self.credits)
            || self.live_bytes() + bytes > self.max_bytes
        {
            return Err(WebErrorCode::Limit);
        }
        self.live.push((frame.lease, bytes));
        Ok(())
    }

    /// Mark a held frame as drawn or discarded. Returns true exactly once per lease,
    /// which is when its `Release` must be sent.
    pub fn settle(&mut self, lease: u32, presented: bool) -> bool {
        let Some(index) = self.live.iter().position(|(id, _)| *id == lease) else {
            return false;
        };
        self.live.swap_remove(index);
        if presented {
            self.presented += 1;
        } else {
            self.discarded += 1;
        }
        true
    }

    /// Forget every lease of a generation that was invalidated. The worker that
    /// issued them is gone, so no `Release` is sent.
    pub fn abandon(&mut self) -> usize {
        let orphaned = self.live.len();
        self.discarded += orphaned as u64;
        self.live.clear();
        orphaned
    }
}

/// Split a viewport into horizontal bands of at most `max_px` pixels with integer
/// device edges, so adjacent tiles neither overlap nor leave a seam.
pub fn plan_tiles(view: Viewport, max_px: u32) -> Vec<Viewport> {
    if view.w == 0 || view.h == 0 || max_px == 0 || view.w > max_px {
        return Vec::new();
    }
    let rows = (max_px / view.w).max(1);
    let mut tiles = Vec::new();
    let mut top = 0u32;
    while top < view.h {
        let h = rows.min(view.h - top);
        let Some(y) = i32::try_from(top)
            .ok()
            .and_then(|dy| view.y.checked_add(dy))
        else {
            break;
        };
        tiles.push(Viewport { y, h, ..view });
        top += h;
    }
    tiles
}

#[cfg(target_arch = "wasm32")]
pub use dom::{
    dispose, draw, draw_and_retain, draw_cached, draw_rgba_letterboxed, draw_sharp,
    draw_to_canvases, keep_sharp, patch_sharp, resize_keeping, supports_bitmap, CachedTile,
};

#[cfg(target_arch = "wasm32")]
mod dom {
    use js_sys::{ArrayBuffer, Reflect, Uint8Array};
    use maktab_protocol::web::frame::{FrameMeta, PixelMode};
    use maktab_protocol::web::scene::RedrawnArea;
    use maktab_protocol::web::WebErrorCode;
    use wasm_bindgen::{Clamped, JsCast, JsValue};
    use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, ImageBitmap, ImageData};

    /// Owned rendered tile pixels stored in the 32 MiB LRU tile cache.
    /// Dropping a `Bitmap` closes the underlying `ImageBitmap` immediately.
    pub enum CachedTile {
        Bitmap(ImageBitmap),
        Rgba { w: u32, h: u32, data: Vec<u8> },
    }

    impl Drop for CachedTile {
        fn drop(&mut self) {
            if let Self::Bitmap(bitmap) = self {
                bitmap.close();
            }
        }
    }

    /// Whether this realm can receive and draw a transferred bitmap.
    pub fn supports_bitmap() -> bool {
        let Some(window) = web_sys::window() else {
            return false;
        };
        ["OffscreenCanvas", "ImageBitmap"]
            .iter()
            .all(|name| Reflect::get(&window, &(*name).into()).is_ok_and(|v| v.is_function()))
    }

    /// Close a transferred bitmap that will not be drawn.
    pub fn dispose(payload: &JsValue) {
        if let Some(bitmap) = payload.dyn_ref::<ImageBitmap>() {
            bitmap.close();
        }
    }

    fn context_2d(canvas: &HtmlCanvasElement) -> Option<CanvasRenderingContext2d> {
        canvas.get_context("2d").ok().flatten()?.dyn_into().ok()
    }

    /// Give `canvas` another size and keep its picture until the new one comes. A new size
    /// empties a canvas, so the picture is put back in the same step: as large as it was on
    /// the page, at the top left corner, or at the top right one for a sheet that starts
    /// there. A place in the canvas then still shows what is there in the new size. `scale`
    /// is how many pixels there are now for each one before: 1 unless the browser's zoom, the
    /// screen or the limit for large canvases changed it.
    pub fn resize_keeping(
        canvas: &HtmlCanvasElement,
        w: u32,
        h: u32,
        scale: f64,
        from_right: bool,
    ) {
        let (old_w, old_h) = (canvas.width(), canvas.height());
        if (old_w, old_h) == (w, h) && scale == 1.0 {
            return;
        }
        let copy = canvas
            .owner_document()
            .and_then(|document| document.create_element("canvas").ok())
            .and_then(|element| element.dyn_into::<HtmlCanvasElement>().ok())
            .filter(|copy| {
                copy.set_width(old_w);
                copy.set_height(old_h);
                context_2d(copy).is_some_and(|context| {
                    context
                        .draw_image_with_html_canvas_element(canvas, 0.0, 0.0)
                        .is_ok()
                })
            });
        canvas.set_width(w);
        canvas.set_height(h);
        if let (Some(copy), Some(context)) = (copy, context_2d(canvas)) {
            let (kept_w, kept_h) = (f64::from(old_w) * scale, f64::from(old_h) * scale);
            let x = if from_right {
                f64::from(w) - kept_w
            } else {
                0.0
            };
            let _ = context
                .draw_image_with_html_canvas_element_and_dw_and_dh(&copy, x, 0.0, kept_w, kept_h);
            // Safari keeps the memory of a canvas for a while after it is gone.
            copy.set_width(0);
            copy.set_height(0);
        }
    }

    /// Draw a cached tile directly onto the 2D canvas without asking the worker.
    pub fn draw_cached(
        canvas: &HtmlCanvasElement,
        tile: &CachedTile,
        dx: i32,
        dy: i32,
    ) -> Result<(), WebErrorCode> {
        let context = canvas
            .get_context("2d")
            .ok()
            .flatten()
            .and_then(|context| context.dyn_into::<CanvasRenderingContext2d>().ok())
            .ok_or(WebErrorCode::Unsupported)?;
        match tile {
            CachedTile::Bitmap(bitmap) => context
                .draw_image_with_image_bitmap(bitmap, f64::from(dx), f64::from(dy))
                .map_err(|_| WebErrorCode::Unsupported),
            CachedTile::Rgba { w, h, data } => {
                let image =
                    ImageData::new_with_u8_clamped_array_and_sh(Clamped(data.as_slice()), *w, *h)
                        .map_err(|_| WebErrorCode::BadFrame)?;
                context
                    .put_image_data(&image, f64::from(dx), f64::from(dy))
                    .map_err(|_| WebErrorCode::Unsupported)
            }
        }
    }

    /// Draw one PDF tile frame and return an owned [`CachedTile`] for LRU caching.
    /// On failure, any transferred `ImageBitmap` is closed immediately.
    pub fn draw_and_retain(
        canvas: &HtmlCanvasElement,
        frame: &FrameMeta,
        payload: &JsValue,
        dx: i32,
        dy: i32,
    ) -> Result<CachedTile, WebErrorCode> {
        let context = canvas
            .get_context("2d")
            .ok()
            .flatten()
            .and_then(|context| context.dyn_into::<CanvasRenderingContext2d>().ok())
            .ok_or(WebErrorCode::Unsupported);
        match frame.mode {
            PixelMode::Bitmap => {
                let bitmap = payload
                    .dyn_ref::<ImageBitmap>()
                    .ok_or(WebErrorCode::BadFrame);
                match (&context, bitmap) {
                    (Ok(context), Ok(bitmap))
                        if bitmap.width() == frame.w && bitmap.height() == frame.h =>
                    {
                        if context
                            .draw_image_with_image_bitmap(bitmap, f64::from(dx), f64::from(dy))
                            .is_err()
                        {
                            bitmap.close();
                            return Err(WebErrorCode::Unsupported);
                        }
                        Ok(CachedTile::Bitmap(bitmap.clone()))
                    }
                    (Err(code), _) => {
                        dispose(payload);
                        Err(*code)
                    }
                    (_, Err(code)) => {
                        dispose(payload);
                        Err(code)
                    }
                    _ => {
                        dispose(payload);
                        Err(WebErrorCode::BadFrame)
                    }
                }
            }
            PixelMode::StraightRgba8 => {
                let buffer = payload
                    .dyn_ref::<ArrayBuffer>()
                    .ok_or(WebErrorCode::BadFrame)?;
                let bytes = Uint8Array::new(buffer).to_vec();
                if bytes.len() as u64 != u64::from(frame.stride) * u64::from(frame.h) {
                    return Err(WebErrorCode::BadFrame);
                }
                let image = ImageData::new_with_u8_clamped_array_and_sh(
                    Clamped(bytes.as_slice()),
                    frame.w,
                    frame.h,
                )
                .map_err(|_| WebErrorCode::BadFrame)?;
                context?
                    .put_image_data(&image, f64::from(dx), f64::from(dy))
                    .map_err(|_| WebErrorCode::Unsupported)?;
                Ok(CachedTile::Rgba {
                    w: frame.w,
                    h: frame.h,
                    data: bytes,
                })
            }
        }
    }

    /// Draw one frame at its offset inside the visible viewport, in backing-store
    /// pixels. The bitmap is closed whether or not the draw succeeds.
    pub fn draw(
        canvas: &HtmlCanvasElement,
        frame: &FrameMeta,
        payload: &JsValue,
        dx: i32,
        dy: i32,
    ) -> Result<(), WebErrorCode> {
        let context = canvas
            .get_context("2d")
            .ok()
            .flatten()
            .and_then(|context| context.dyn_into::<CanvasRenderingContext2d>().ok())
            .ok_or(WebErrorCode::Unsupported);
        match frame.mode {
            PixelMode::Bitmap => {
                let bitmap = payload
                    .dyn_ref::<ImageBitmap>()
                    .ok_or(WebErrorCode::BadFrame);
                let drawn = match (&context, &bitmap) {
                    (Ok(context), Ok(bitmap))
                        if bitmap.width() == frame.w && bitmap.height() == frame.h =>
                    {
                        // A viewport tile replaces its old pixels, including transparent
                        // workspace outside the diagram. Match putImageData on the RGBA path.
                        context.clear_rect(
                            f64::from(dx),
                            f64::from(dy),
                            f64::from(frame.w),
                            f64::from(frame.h),
                        );
                        context
                            .draw_image_with_image_bitmap(bitmap, f64::from(dx), f64::from(dy))
                            .map_err(|_| WebErrorCode::Unsupported)
                    }
                    (Err(code), _) | (_, Err(code)) => Err(*code),
                    _ => Err(WebErrorCode::BadFrame),
                };
                dispose(payload);
                drawn
            }
            PixelMode::StraightRgba8 => {
                let buffer = payload
                    .dyn_ref::<ArrayBuffer>()
                    .ok_or(WebErrorCode::BadFrame)?;
                let bytes = Uint8Array::new(buffer).to_vec();
                if bytes.len() as u64 != u64::from(frame.stride) * u64::from(frame.h) {
                    return Err(WebErrorCode::BadFrame);
                }
                let image = ImageData::new_with_u8_clamped_array_and_sh(
                    Clamped(bytes.as_slice()),
                    frame.w,
                    frame.h,
                )
                .map_err(|_| WebErrorCode::BadFrame)?;
                context?
                    .put_image_data(&image, f64::from(dx), f64::from(dy))
                    .map_err(|_| WebErrorCode::Unsupported)
            }
        }
    }

    /// [`draw`] a part of a picture of `size` on a canvas that nobody sees yet. It gets that
    /// size first. `Limit` when the browser has no such canvas: it does not say so, but
    /// nothing that is drawn on it stays.
    pub fn draw_sharp(
        canvas: &HtmlCanvasElement,
        size: (u32, u32),
        frame: &FrameMeta,
        payload: &JsValue,
        dx: i32,
        dy: i32,
    ) -> Result<(), WebErrorCode> {
        if (canvas.width(), canvas.height()) != size {
            canvas.set_width(size.0);
            canvas.set_height(size.1);
            let (x, y) = (f64::from(size.0) - 1.0, f64::from(size.1) - 1.0);
            let stays = context_2d(canvas).is_some_and(|context| {
                context.fill_rect(x, y, 1.0, 1.0);
                context
                    .get_image_data(x, y, 1.0, 1.0)
                    .is_ok_and(|pixel| pixel.data().get(3) == Some(&255))
            });
            if !stays {
                dispose(payload);
                return Err(WebErrorCode::Limit);
            }
        }
        draw(canvas, frame, payload, dx, dy)
    }

    /// Put `areas` of `payload` in the sharp picture, in one step. The others stay as they are.
    pub fn patch_sharp(
        canvas: &HtmlCanvasElement,
        frame: &FrameMeta,
        areas: &[RedrawnArea],
        payload: &JsValue,
    ) -> Result<(), WebErrorCode> {
        let context = context_2d(canvas).ok_or(WebErrorCode::Unsupported);
        let image = match frame.mode {
            PixelMode::Bitmap => None,
            PixelMode::StraightRgba8 => {
                let buffer = payload.dyn_ref::<ArrayBuffer>();
                let bytes = Uint8Array::new(buffer.ok_or(WebErrorCode::BadFrame)?).to_vec();
                let bytes = Clamped(bytes.as_slice());
                let image = ImageData::new_with_u8_clamped_array_and_sh(bytes, frame.w, frame.h);
                Some(image.map_err(|_| WebErrorCode::BadFrame)?)
            }
        };
        let patched = context.and_then(|context| {
            for area in areas {
                let [x, y, w, h] = [area.x, area.y, area.w, area.h].map(f64::from);
                let (from_x, from_y) = (f64::from(area.from.0), f64::from(area.from.1));
                let drawn = if let Some(image) = &image {
                    context
                        .put_image_data_with_dirty_x_and_dirty_y_and_dirty_width_and_dirty_height(
                            image,
                            x - from_x,
                            y - from_y,
                            from_x,
                            from_y,
                            w,
                            h,
                        )
                } else {
                    let bitmap = payload.dyn_ref::<ImageBitmap>();
                    let bitmap = bitmap.ok_or(WebErrorCode::BadFrame)?;
                    // Pixel for pixel: a browser must not mix in what is beside the area.
                    context.set_image_smoothing_enabled(false);
                    context.clear_rect(x, y, w, h);
                    context.draw_image_with_image_bitmap_and_sw_and_sh_and_dx_and_dy_and_dw_and_dh(
                        bitmap, from_x, from_y, w, h, x, y, w, h,
                    )
                };
                drawn.map_err(|_| WebErrorCode::Unsupported)?;
            }
            Ok(())
        });
        dispose(payload);
        patched
    }

    /// What the sharp picture shows goes on the usual canvas under it, a little softer.
    pub fn keep_sharp(sharp: &HtmlCanvasElement, usual: &HtmlCanvasElement) {
        let (from, to) = (
            sharp.get_bounding_client_rect(),
            usual.get_bounding_client_rect(),
        );
        let Some(context) = context_2d(usual).filter(|_| from.width() > 0.0 && to.width() > 0.0)
        else {
            return;
        };
        let (w, h) = (f64::from(usual.width()), f64::from(usual.height()));
        let (across, down) = (w / to.width(), h / to.height());
        context.clear_rect(0.0, 0.0, w, h);
        let _ = context.draw_image_with_html_canvas_element_and_dw_and_dh(
            sharp,
            (from.left() - to.left()) * across,
            (from.top() - to.top()) * down,
            from.width() * across,
            from.height() * down,
        );
    }

    /// Draw a full slide or thumbnail frame to zero or more canvases, resizing each canvas
    /// to match the frame dimensions. When `extract_rgba` is true, returns straight RGBA8
    /// pixels so the presenter can forward them over a same-origin `MessagePort`.
    /// Always closes any transferred `ImageBitmap`.
    pub fn draw_to_canvases(
        canvases: &[HtmlCanvasElement],
        frame: &FrameMeta,
        payload: &JsValue,
        extract_rgba: bool,
    ) -> Result<Option<Vec<u8>>, WebErrorCode> {
        match frame.mode {
            PixelMode::Bitmap => {
                let Some(bitmap) = payload.dyn_ref::<ImageBitmap>() else {
                    dispose(payload);
                    return Err(WebErrorCode::BadFrame);
                };
                if bitmap.width() != frame.w || bitmap.height() != frame.h {
                    bitmap.close();
                    return Err(WebErrorCode::BadFrame);
                }
                let mut first_ctx: Option<CanvasRenderingContext2d> = None;
                for canvas in canvases {
                    canvas.set_width(frame.w);
                    canvas.set_height(frame.h);
                    if let Some(ctx) = canvas
                        .get_context("2d")
                        .ok()
                        .flatten()
                        .and_then(|c| c.dyn_into::<CanvasRenderingContext2d>().ok())
                    {
                        let _ = ctx.draw_image_with_image_bitmap(bitmap, 0.0, 0.0);
                        if first_ctx.is_none() {
                            first_ctx = Some(ctx);
                        }
                    }
                }
                let rgba = if extract_rgba {
                    let ctx = match first_ctx {
                        Some(ctx) => Some(ctx),
                        None => web_sys::window()
                            .and_then(|w| w.document())
                            .and_then(|d| d.create_element("canvas").ok())
                            .and_then(|el| el.dyn_into::<HtmlCanvasElement>().ok())
                            .and_then(|scratch| {
                                scratch.set_width(frame.w);
                                scratch.set_height(frame.h);
                                let ctx =
                                    scratch.get_context("2d").ok().flatten().and_then(|c| {
                                        c.dyn_into::<CanvasRenderingContext2d>().ok()
                                    })?;
                                let _ = ctx.draw_image_with_image_bitmap(bitmap, 0.0, 0.0);
                                Some(ctx)
                            }),
                    };
                    ctx.and_then(|c| {
                        c.get_image_data(0.0, 0.0, f64::from(frame.w), f64::from(frame.h))
                            .ok()
                            .map(|img| img.data().0)
                    })
                } else {
                    None
                };
                bitmap.close();
                Ok(rgba)
            }
            PixelMode::StraightRgba8 => {
                let Some(buffer) = payload.dyn_ref::<ArrayBuffer>() else {
                    return Err(WebErrorCode::BadFrame);
                };
                let bytes = Uint8Array::new(buffer).to_vec();
                if bytes.len() as u64 != u64::from(frame.stride) * u64::from(frame.h) {
                    return Err(WebErrorCode::BadFrame);
                }
                if !canvases.is_empty() {
                    let image = ImageData::new_with_u8_clamped_array_and_sh(
                        Clamped(bytes.as_slice()),
                        frame.w,
                        frame.h,
                    )
                    .map_err(|_| WebErrorCode::BadFrame)?;
                    for canvas in canvases {
                        canvas.set_width(frame.w);
                        canvas.set_height(frame.h);
                        if let Some(ctx) = canvas
                            .get_context("2d")
                            .ok()
                            .flatten()
                            .and_then(|c| c.dyn_into::<CanvasRenderingContext2d>().ok())
                        {
                            let _ = ctx.put_image_data(&image, 0.0, 0.0);
                        }
                    }
                }
                Ok(if extract_rgba { Some(bytes) } else { None })
            }
        }
    }

    /// Draw straight RGBA8 pixels received by the isolated `/#audience` view onto its canvas.
    pub fn draw_rgba_letterboxed(
        canvas: &HtmlCanvasElement,
        w: u32,
        h: u32,
        bytes: &[u8],
    ) -> Result<(), WebErrorCode> {
        if w == 0 || h == 0 || bytes.len() as u64 != u64::from(w) * u64::from(h) * 4 {
            return Err(WebErrorCode::BadFrame);
        }
        canvas.set_width(w);
        canvas.set_height(h);
        let ctx = canvas
            .get_context("2d")
            .ok()
            .flatten()
            .and_then(|c| c.dyn_into::<CanvasRenderingContext2d>().ok())
            .ok_or(WebErrorCode::Unsupported)?;
        let image = ImageData::new_with_u8_clamped_array_and_sh(Clamped(bytes), w, h)
            .map_err(|_| WebErrorCode::BadFrame)?;
        ctx.put_image_data(&image, 0.0, 0.0)
            .map_err(|_| WebErrorCode::Unsupported)
    }
}

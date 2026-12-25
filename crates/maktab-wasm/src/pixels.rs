//! CPU raster output to transferable pixels.
//!
//! Engines hand over an owned surface. It is validated, converted once to tight
//! straight-alpha sRGB RGBA8 and copied into an independent buffer. No pointer into
//! WASM memory is ever transferred.

use maktab_protocol::web::frame::checked_rgba_len;
use maktab_protocol::web::WebErrorCode;

/// An owned RGBA8 raster produced by one engine paint.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Surface {
    pub w: u32,
    pub h: u32,
    /// Bytes per row. At least `w * 4`.
    pub stride: u32,
    /// True when colour channels are already multiplied by alpha.
    pub premultiplied: bool,
    /// True when the engine painted less than was requested.
    pub partial: bool,
    pub data: Vec<u8>,
}

/// Bytes of a tight `w * h` RGBA8 surface, refusing empty, overflowing or oversized ones.
pub fn checked_len(w: u32, h: u32, max_px: u32) -> Result<usize, WebErrorCode> {
    let len = checked_rgba_len(w, h)?;
    if len / 4 > max_px {
        return Err(WebErrorCode::Limit);
    }
    Ok(len as usize)
}

/// Convert one premultiplied channel to straight alpha, rounding to nearest and clamping.
pub const fn unpremultiply(channel: u8, alpha: u8) -> u8 {
    if alpha == 0 {
        return 0;
    }
    if alpha == 255 {
        return channel;
    }
    let value = (channel as u32 * 255 + alpha as u32 / 2) / alpha as u32;
    if value > 255 {
        255
    } else {
        value as u8
    }
}

/// Validate the surface and return an independent tight straight RGBA8 copy.
///
/// Colour is zeroed wherever alpha is zero, so hidden pixels cannot leak through a
/// later composite.
pub fn to_straight_rgba8(surface: &Surface, max_px: u32) -> Result<Vec<u8>, WebErrorCode> {
    let len = checked_len(surface.w, surface.h, max_px)?;
    let row = surface.w as usize * 4;
    let stride = surface.stride as usize;
    if stride < row {
        return Err(WebErrorCode::BadFrame);
    }
    let needed = stride
        .checked_mul(surface.h as usize - 1)
        .and_then(|bytes| bytes.checked_add(row))
        .ok_or(WebErrorCode::Limit)?;
    if surface.data.len() < needed {
        return Err(WebErrorCode::BadFrame);
    }
    let mut out = Vec::new();
    out.try_reserve_exact(len)
        .map_err(|_| WebErrorCode::Limit)?;
    for y in 0..surface.h as usize {
        let line = &surface.data[y * stride..y * stride + row];
        for px in line.as_chunks::<4>().0 {
            let a = px[3];
            if a == 0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else if surface.premultiplied {
                out.extend_from_slice(&[
                    unpremultiply(px[0], a),
                    unpremultiply(px[1], a),
                    unpremultiply(px[2], a),
                    a,
                ]);
            } else {
                out.extend_from_slice(px);
            }
        }
    }
    Ok(out)
}

/// The same as [`to_straight_rgba8`], without a second buffer when the surface has no gaps
/// between its rows. A picture of a large screen has many megabytes.
pub fn into_straight_rgba8(mut surface: Surface, max_px: u32) -> Result<Vec<u8>, WebErrorCode> {
    let len = checked_len(surface.w, surface.h, max_px)?;
    if surface.stride as usize != surface.w as usize * 4 || surface.data.len() != len {
        return to_straight_rgba8(&surface, max_px);
    }
    for px in surface.data.as_chunks_mut::<4>().0 {
        match px[3] {
            // Most of them.
            255 => {}
            0 => *px = [0; 4],
            a if surface.premultiplied => {
                for channel in &mut px[..3] {
                    *channel = unpremultiply(*channel, a);
                }
            }
            _ => {}
        }
    }
    Ok(surface.data)
}

/// Composite straight RGBA8 over an opaque backdrop, as a 2D canvas does. Used to
/// compare the bitmap and fallback paths on opaque goldens.
pub fn composite_over(straight: &[u8], backdrop: [u8; 3]) -> Vec<u8> {
    let mut out = Vec::with_capacity(straight.len());
    for px in straight.as_chunks::<4>().0 {
        let a = u32::from(px[3]);
        for (channel, back) in px[..3].iter().zip(backdrop) {
            let value = (u32::from(*channel) * a + u32::from(back) * (255 - a) + 127) / 255;
            out.push(value as u8);
        }
        out.push(255);
    }
    out
}

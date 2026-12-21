//! Pictures inside a template package, rebuilt from the parts that draw them.
//!
//! A photo carries where and when it was taken, the camera and often a second, uncropped
//! preview. Only the segments a decoder needs to show the picture are copied. Formats
//! that cannot be cleaned this way are refused.

use super::{invalid, refuse};
use crate::drive::DriveError;
use maktab_protocol::drive::TemplateRefusal;

/// Clean a picture. Returns its canonical file extension and media type with the bytes.
pub(super) fn clean(raw: &[u8]) -> Result<(&'static str, &'static str, Vec<u8>), DriveError> {
    if raw.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Ok(("png", "image/png", png(raw)?));
    }
    if raw.starts_with(&[0xFF, 0xD8]) {
        return Ok(("jpeg", "image/jpeg", jpeg(raw)?));
    }
    if raw.starts_with(b"GIF87a") || raw.starts_with(b"GIF89a") {
        return Ok(("gif", "image/gif", gif(raw)?));
    }
    if raw.starts_with(b"RIFF") && raw.get(8..12) == Some(b"WEBP") {
        return Ok(("webp", "image/webp", webp(raw)?));
    }
    Err(refuse(TemplateRefusal::PictureFormat))
}

fn take(raw: &[u8], at: usize, len: usize) -> Result<&[u8], DriveError> {
    let end = at.checked_add(len).ok_or_else(invalid)?;
    raw.get(at..end).ok_or_else(invalid)
}

fn byte(raw: &[u8], at: usize) -> Result<u8, DriveError> {
    raw.get(at).copied().ok_or_else(invalid)
}

fn png(raw: &[u8]) -> Result<Vec<u8>, DriveError> {
    const KEEP: [&[u8; 4]; 13] = [
        b"IHDR", b"PLTE", b"IDAT", b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"sBIT", b"bKGD", b"pHYs",
        b"acTL", b"fcTL", b"fdAT",
    ];
    let mut out = raw[..8].to_vec();
    let mut at = 8;
    loop {
        let len = take(raw, at, 4)?;
        let len = u32::from_be_bytes([len[0], len[1], len[2], len[3]]) as usize;
        let kind = take(raw, at + 4, 4)?;
        let total = len.checked_add(12).ok_or_else(invalid)?;
        let chunk = take(raw, at, total)?;
        if kind == b"IEND" {
            // Anything after the end marker is not part of the picture.
            if len != 0 {
                return Err(invalid());
            }
            out.extend_from_slice(chunk);
            return Ok(out);
        }
        if KEEP.iter().any(|k| &k[..] == kind) {
            out.extend_from_slice(chunk);
        }
        at += total;
    }
}

fn jpeg(raw: &[u8]) -> Result<Vec<u8>, DriveError> {
    let mut out = vec![0xFF, 0xD8];
    let mut at = 2;
    loop {
        if byte(raw, at)? != 0xFF {
            return Err(invalid());
        }
        while byte(raw, at + 1)? == 0xFF {
            at += 1;
        }
        let marker = byte(raw, at + 1)?;
        if marker == 0xD9 {
            // A second picture may follow the end marker; it is not copied.
            out.extend_from_slice(&[0xFF, 0xD9]);
            return Ok(out);
        }
        let len = take(raw, at + 2, 2)?;
        let len = usize::from(u16::from_be_bytes([len[0], len[1]]));
        if len < 2 {
            return Err(invalid());
        }
        let segment = take(raw, at, len + 2)?;
        let payload = &segment[4..];
        at += len + 2;
        match marker {
            // Frame headers, Huffman and quantization tables, restart interval.
            0xC0..=0xCF | 0xDB | 0xDD => out.extend_from_slice(segment),
            // JFIF: version and density only, without its thumbnail.
            0xE0 if payload.len() >= 14 && payload.starts_with(b"JFIF\0") => {
                out.extend_from_slice(&[0xFF, 0xE0, 0, 16]);
                out.extend_from_slice(&payload[..12]);
                out.extend_from_slice(&[0, 0]);
            }
            // Adobe: the colour transform, which decoders need.
            0xEE if payload.len() >= 12 && payload.starts_with(b"Adobe") => {
                out.extend_from_slice(&[0xFF, 0xEE, 0, 14]);
                out.extend_from_slice(&payload[..12]);
            }
            // Other application data (camera, place, editing history) and comments.
            0xE0..=0xEF | 0xFE => {}
            0xDA => {
                out.extend_from_slice(segment);
                let start = at;
                // Entropy-coded data runs to the next marker that is not a restart.
                loop {
                    if byte(raw, at)? == 0xFF {
                        match byte(raw, at + 1)? {
                            0x00 | 0xD0..=0xD7 => at += 2,
                            0xFF => at += 1,
                            _ => break,
                        }
                    } else {
                        at += 1;
                    }
                }
                out.extend_from_slice(&raw[start..at]);
            }
            _ => return Err(invalid()),
        }
    }
}

/// The end of a run of GIF data sub-blocks that starts at `at`.
fn gif_blocks(raw: &[u8], mut at: usize) -> Result<usize, DriveError> {
    loop {
        let len = usize::from(byte(raw, at)?);
        at += 1 + len;
        if len == 0 {
            return Ok(at);
        }
    }
}

fn gif_table(flags: u8) -> usize {
    if flags & 0x80 == 0 {
        0
    } else {
        3 << ((flags & 7) + 1)
    }
}

fn gif(raw: &[u8]) -> Result<Vec<u8>, DriveError> {
    let mut at = 13 + gif_table(byte(raw, 10)?);
    let mut out = take(raw, 0, at)?.to_vec();
    loop {
        let start = at;
        match byte(raw, at)? {
            0x3B => {
                out.push(0x3B);
                return Ok(out);
            }
            0x2C => {
                let flags = byte(raw, at + 9)?;
                at = gif_blocks(raw, at + 10 + gif_table(flags) + 1)?;
                out.extend_from_slice(take(raw, start, at - start)?);
            }
            0x21 => {
                let label = byte(raw, at + 1)?;
                let end = gif_blocks(raw, at + 2)?;
                let body = take(raw, start, end - start)?;
                // Timing and transparency, and the loop counter of an animation. The
                // loop counter is rebuilt so nothing rides along with it.
                if label == 0xF9 {
                    out.extend_from_slice(body);
                } else if label == 0xFF
                    && body.get(2..14) == Some(b"\x0BNETSCAPE2.0")
                    && body.get(14..16) == Some(&[3, 1])
                {
                    out.extend_from_slice(take(body, 0, 18)?);
                    out.push(0);
                }
                at = end;
            }
            _ => return Err(invalid()),
        }
    }
}

fn webp_chunks(raw: &[u8], keep: &[&[u8; 4]], out: &mut Vec<u8>) -> Result<(), DriveError> {
    let mut at = 0;
    while at < raw.len() {
        let kind = take(raw, at, 4)?;
        let len = take(raw, at + 4, 4)?;
        let len = u32::from_le_bytes([len[0], len[1], len[2], len[3]]) as usize;
        let body = take(raw, at + 8, len)?;
        if keep.iter().any(|k| &k[..] == kind) {
            let mut clean = body.to_vec();
            if kind == b"VP8X" {
                // Clear the flags of the colour profile, camera data and XMP chunks.
                *clean.first_mut().ok_or_else(invalid)? &= !0x2C;
            }
            if kind == b"ANMF" {
                clean = take(body, 0, 16)?.to_vec();
                webp_chunks(&body[16..], &[b"VP8 ", b"VP8L", b"ALPH"], &mut clean)?;
            }
            out.extend_from_slice(kind);
            let size = u32::try_from(clean.len()).map_err(|_| invalid())?;
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&clean);
            if clean.len() % 2 == 1 {
                out.push(0);
            }
        }
        at = at + 8 + len + len % 2;
    }
    Ok(())
}

fn webp(raw: &[u8]) -> Result<Vec<u8>, DriveError> {
    let size = take(raw, 4, 4)?;
    let size = u32::from_le_bytes([size[0], size[1], size[2], size[3]]) as usize;
    let body = take(raw, 12, size.checked_sub(4).ok_or_else(invalid)?)?;
    let mut chunks = Vec::new();
    webp_chunks(
        body,
        &[b"VP8 ", b"VP8L", b"VP8X", b"ALPH", b"ANIM", b"ANMF"],
        &mut chunks,
    )?;
    let mut out = b"RIFF".to_vec();
    let size = u32::try_from(chunks.len() + 4).map_err(|_| invalid())?;
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(&chunks);
    Ok(out)
}

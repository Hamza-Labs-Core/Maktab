//! A camera scan as a PDF, one page at a time.
//!
//! Each JPEG goes from its staged file into the PDF as it is, compressed, so memory does not
//! grow with the number of pages. Only the parts needed to decode the picture are kept: the
//! place, the time, the camera and any preview are dropped. The orientation the camera noted
//! becomes the placement of the picture on its page. The file appears under its name only when
//! it is complete and on disk.

use crate::error::MobileError;
use maktab_crypto::{base64url_encode, random_array, OsRandom};
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};

/// Most pages of one scan.
pub const MAX_PAGES: usize = 200;
/// Largest compressed page.
pub const MAX_PAGE_BYTES: u64 = 40 * 1024 * 1024;
/// Largest finished scan.
pub const MAX_SCAN_BYTES: u64 = 512 * 1024 * 1024;
/// Most pixels of one page: a 50-megapixel camera.
const MAX_PIXELS: u64 = 52_000_000;
/// Read and write buffers.
const BLOCK: usize = 32 * 1024;
/// The long side of a page, in points: that of A4. The short side follows the picture.
const LONG_SIDE_PT: f64 = 841.89;

const SOI: u8 = 0xd8;
const EOI: u8 = 0xd9;
const SOS: u8 = 0xda;
const APP1: u8 = 0xe1;
const APP14: u8 = 0xee;

/// What a JPEG header says about its picture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JpegInfo {
    pub width: u32,
    pub height: u32,
    pub components: u8,
    /// EXIF orientation, 1 to 8.
    pub orientation: u8,
    /// Adobe wrote it: four colours are stored inverted.
    pub adobe: bool,
}

struct Source<R> {
    from: R,
    left: u64,
}

impl<R: Read> Source<R> {
    fn fill(&mut self, into: &mut [u8]) -> Result<(), MobileError> {
        let wanted = into.len() as u64;
        if self.left < wanted {
            return Err(MobileError::Unsupported);
        }
        self.from.read_exact(into).map_err(|error| {
            if error.kind() == std::io::ErrorKind::UnexpectedEof {
                MobileError::Unsupported
            } else {
                MobileError::from_io(&error)
            }
        })?;
        self.left -= wanted;
        Ok(())
    }

    fn byte(&mut self) -> Result<u8, MobileError> {
        let mut byte = [0];
        self.fill(&mut byte)?;
        Ok(byte[0])
    }
}

/// Copy a JPEG without what only identifies. `out` gets a stream that ends at the first end
/// marker: a preview or anything else that follows it is dropped.
pub fn sanitize_jpeg(
    source: impl Read,
    length: u64,
    out: &mut impl Write,
) -> Result<JpegInfo, MobileError> {
    if length > MAX_PAGE_BYTES {
        return Err(MobileError::BudgetExceeded);
    }
    let mut source = Source {
        from: source,
        left: length,
    };
    let write = |out: &mut dyn Write, bytes: &[u8]| {
        out.write_all(bytes)
            .map_err(|error| MobileError::from_io(&error))
    };
    let mut head = [0; 2];
    source.fill(&mut head)?;
    if head != [0xff, SOI] {
        return Err(MobileError::Unsupported);
    }
    write(out, &head)?;
    let mut frame: Option<(u32, u32, u8)> = None;
    let mut orientation = 1;
    let mut adobe = false;
    let mut scanned = false;
    // A marker that ended the entropy coded data before it.
    let mut pending: Option<u8> = None;
    loop {
        let marker = match pending.take() {
            Some(marker) => marker,
            None => next_marker(&mut source)?,
        };
        match marker {
            EOI => break,
            // Without length: restart markers belong inside a scan, and 01 means nothing.
            0x00 | 0x01 | 0xd0..=0xd8 | 0xff => return Err(MobileError::Unsupported),
            _ => {}
        }
        let mut size = [0; 2];
        source.fill(&mut size)?;
        let size_value = usize::from(u16::from_be_bytes(size));
        if size_value < 2 {
            return Err(MobileError::Unsupported);
        }
        let mut body = vec![0; size_value - 2];
        source.fill(&mut body)?;
        let keep = match marker {
            // Baseline, extended and progressive Huffman: what every PDF reader decodes.
            0xc0..=0xc2 => {
                if frame.is_some() {
                    return Err(MobileError::Unsupported);
                }
                frame = Some(read_frame(&body)?);
                true
            }
            // Lossless, hierarchical and arithmetic coding.
            0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => return Err(MobileError::Unsupported),
            // Huffman and quantisation tables, restart interval, start of a scan.
            0xc4 | 0xdb | 0xdd | SOS => true,
            APP14 if body.starts_with(b"Adobe") => {
                adobe = true;
                true
            }
            APP1 => {
                if let Some(found) = exif_orientation(&body) {
                    orientation = found;
                }
                false
            }
            // Every other application segment, and comments.
            0xe0..=0xef | 0xfe => false,
            _ => return Err(MobileError::Unsupported),
        };
        if keep {
            write(out, &[0xff, marker])?;
            write(out, &size)?;
            write(out, &body)?;
        }
        if marker == SOS {
            if frame.is_none() {
                return Err(MobileError::Unsupported);
            }
            scanned = true;
            pending = Some(copy_scan(&mut source, out)?);
        }
    }
    write(out, &[0xff, EOI])?;
    let (Some((width, height, components)), true) = (frame, scanned) else {
        return Err(MobileError::Unsupported);
    };
    Ok(JpegInfo {
        width,
        height,
        components,
        orientation,
        adobe,
    })
}

fn next_marker(source: &mut Source<impl Read>) -> Result<u8, MobileError> {
    if source.byte()? != 0xff {
        return Err(MobileError::Unsupported);
    }
    // Any number of fill bytes may stand before a marker.
    loop {
        let byte = source.byte()?;
        if byte != 0xff {
            return Ok(byte);
        }
    }
}

/// Copy the coded pixels up to the next real marker, and return that marker.
fn copy_scan(source: &mut Source<impl Read>, out: &mut dyn Write) -> Result<u8, MobileError> {
    let mut block = Vec::with_capacity(BLOCK);
    let flush = |block: &mut Vec<u8>, out: &mut dyn Write| {
        let written = out
            .write_all(block)
            .map_err(|error| MobileError::from_io(&error));
        block.clear();
        written
    };
    loop {
        let byte = source.byte()?;
        if byte != 0xff {
            block.push(byte);
        } else {
            let mut next = source.byte()?;
            while next == 0xff {
                next = source.byte()?;
            }
            match next {
                // An escaped FF, or a restart marker: still inside the scan.
                0x00 | 0xd0..=0xd7 => block.extend_from_slice(&[0xff, next]),
                marker => {
                    flush(&mut block, out)?;
                    return Ok(marker);
                }
            }
        }
        if block.len() + 2 > BLOCK {
            flush(&mut block, out)?;
        }
    }
}

fn read_frame(body: &[u8]) -> Result<(u32, u32, u8), MobileError> {
    let [8, h1, h0, w1, w0, components, ..] = *body else {
        // Twelve bits for a colour is not something a PDF can show.
        return Err(MobileError::Unsupported);
    };
    let height = u32::from(u16::from_be_bytes([h1, h0]));
    let width = u32::from(u16::from_be_bytes([w1, w0]));
    let sound = width > 0
        && height > 0
        && matches!(components, 1 | 3 | 4)
        && body.len() == 6 + 3 * usize::from(components);
    if !sound {
        return Err(MobileError::Unsupported);
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(MobileError::BudgetExceeded);
    }
    Ok((width, height, components))
}

/// The orientation in the first directory of an EXIF segment.
fn exif_orientation(body: &[u8]) -> Option<u8> {
    let tiff = body.strip_prefix(b"Exif\0\0")?;
    let little = match tiff.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let short = |at: usize| {
        let bytes: [u8; 2] = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };
    let bytes: [u8; 4] = tiff.get(4..8)?.try_into().ok()?;
    let directory = if little {
        u32::from_le_bytes(bytes)
    } else {
        u32::from_be_bytes(bytes)
    } as usize;
    let entries = usize::from(short(directory)?);
    for entry in 0..entries {
        let at = directory.checked_add(2 + 12 * entry)?;
        if short(at)? == 0x0112 {
            // One SHORT, stored in the entry itself.
            let value = (short(at + 2)? == 3).then(|| short(at + 8)).flatten()?;
            return u8::try_from(value).ok().filter(|v| (1..=8).contains(v));
        }
    }
    None
}

/// Size of the page and the placement of the unit square on it, so that the picture stands
/// upright, for a stored picture of `width` × `height` pixels.
pub fn placement(width: u32, height: u32, orientation: u8) -> ([f64; 2], [f64; 6]) {
    let scale = LONG_SIDE_PT / f64::from(width.max(height));
    let sides = [f64::from(width) * scale, f64::from(height) * scale];
    let [w, h] = if orientation >= 5 {
        [sides[1], sides[0]]
    } else {
        sides
    };
    let matrix = match orientation {
        2 => [-w, 0.0, 0.0, h, w, 0.0],
        3 => [-w, 0.0, 0.0, -h, w, h],
        4 => [w, 0.0, 0.0, -h, 0.0, h],
        5 => [0.0, -h, -w, 0.0, w, h],
        6 => [0.0, -h, w, 0.0, 0.0, h],
        7 => [0.0, h, w, 0.0, 0.0, 0.0],
        8 => [0.0, h, -w, 0.0, w, 0.0],
        _ => [w, 0.0, 0.0, h, 0.0, 0.0],
    };
    ([w, h], matrix)
}

/// Counts what passes, so every offset in the file is known without looking back.
#[derive(Debug)]
struct Counted {
    out: BufWriter<File>,
    written: u64,
}

impl Write for Counted {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.written + bytes.len() as u64 > MAX_SCAN_BYTES {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        let count = self.out.write(bytes)?;
        self.written += count as u64;
        Ok(count)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

/// The catalog and the page tree come last in the file, but their numbers are known at once.
const CATALOG: usize = 1;
const PAGES: usize = 2;

/// Writes one PDF. Dropping it before [`ScanWriter::finish`] leaves no file behind.
#[derive(Debug)]
pub struct ScanWriter {
    out: Option<Counted>,
    part: PathBuf,
    /// Offset of each object, by its number. Object 0 is the head of the free list.
    offsets: Vec<u64>,
    pages: Vec<usize>,
    /// Writing a page failed half way. Nothing may be added after its remains.
    broken: bool,
}

impl ScanWriter {
    /// Start a PDF in `folder`, under a random name until it is finished.
    pub fn begin(folder: &Path) -> Result<Self, MobileError> {
        let random: [u8; 24] = random_array(&OsRandom).map_err(|_| MobileError::Internal)?;
        let part = folder.join(format!("{}.part", base64url_encode(&random)));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
            .map_err(|error| MobileError::from_io(&error))?;
        let mut writer = Self {
            out: Some(Counted {
                out: BufWriter::with_capacity(BLOCK, file),
                written: 0,
            }),
            part,
            offsets: vec![0; 3],
            pages: Vec::new(),
            broken: false,
        };
        // Bytes above 127 tell copy programs that the file is binary.
        writer.put(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")?;
        Ok(writer)
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Add a JPEG as the next page. It is read once to the end before anything is written, so
    /// a damaged picture is refused and the pages before it stay as they are.
    pub fn append(
        &mut self,
        mut jpeg: impl Read + Seek,
        length: u64,
    ) -> Result<JpegInfo, MobileError> {
        if self.broken {
            return Err(MobileError::Stale);
        }
        if self.pages.len() >= MAX_PAGES {
            return Err(MobileError::BudgetExceeded);
        }
        let info = sanitize_jpeg(&mut jpeg, length, &mut std::io::sink())?;
        jpeg.rewind()
            .map_err(|error| MobileError::from_io(&error))?;
        let added = self.append_page(jpeg, length, info);
        self.broken = added.is_err();
        added.map(|()| info)
    }

    fn append_page(
        &mut self,
        jpeg: impl Read,
        length: u64,
        info: JpegInfo,
    ) -> Result<(), MobileError> {
        let colors = match info.components {
            1 => "/DeviceGray",
            3 => "/DeviceRGB",
            _ if info.adobe => "/DeviceCMYK /Decode [1 0 1 0 1 0 1 0]",
            _ => "/DeviceCMYK",
        };
        let picture = self.reserve();
        let size = self.reserve();
        let content = self.reserve();
        let page = self.reserve();
        self.object(picture)?;
        self.text(&format!(
            "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace {colors} \
             /BitsPerComponent 8 /Filter /DCTDecode /Length {size} 0 R >>\nstream\n",
            info.width, info.height,
        ))?;
        let start = self.position();
        let out = self.out.as_mut().ok_or(MobileError::Stale)?;
        if sanitize_jpeg(jpeg, length, out)? != info {
            // Somebody else changed the file between the two reads.
            return Err(MobileError::Stale);
        }
        let bytes = self.position() - start;
        self.text("\nendstream\nendobj\n")?;
        self.object(size)?;
        self.text(&format!("{bytes}\nendobj\n"))?;
        let ([width, height], m) = placement(info.width, info.height, info.orientation);
        let draw = format!(
            "q {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} cm /P Do Q",
            m[0], m[1], m[2], m[3], m[4], m[5]
        );
        self.object(content)?;
        self.text(&format!(
            "<< /Length {} >>\nstream\n{draw}\nendstream\nendobj\n",
            draw.len()
        ))?;
        self.object(page)?;
        self.text(&format!(
            "<< /Type /Page /Parent {PAGES} 0 R /MediaBox [0 0 {width:.3} {height:.3}] \
             /Resources << /XObject << /P {picture} 0 R >> >> /Contents {content} 0 R >>\nendobj\n",
        ))?;
        self.pages.push(page);
        Ok(())
    }

    /// End the file, put it on disk and only then give it its name. `target` must not exist.
    pub fn finish(mut self, target: &Path) -> Result<u64, MobileError> {
        if self.broken || self.pages.is_empty() {
            return Err(MobileError::Unsupported);
        }
        self.object(PAGES)?;
        let kids: Vec<String> = self
            .pages
            .iter()
            .map(|page| format!("{page} 0 R"))
            .collect();
        let tree = format!(
            "<< /Type /Pages /Count {} /Kids [{}] >>\nendobj\n",
            kids.len(),
            kids.join(" ")
        );
        self.text(&tree)?;
        self.object(CATALOG)?;
        self.text(&format!(
            "<< /Type /Catalog /Pages {PAGES} 0 R >>\nendobj\n"
        ))?;
        let table = self.position();
        let count = self.offsets.len();
        // Exactly twenty bytes for each entry.
        let mut xref = format!("xref\n0 {count}\n0000000000 65535 f \n");
        for offset in &self.offsets[1..] {
            xref.push_str(&format!("{offset:010} 00000 n \n"));
        }
        self.text(&xref)?;
        self.text(&format!(
            "trailer\n<< /Size {count} /Root {CATALOG} 0 R >>\nstartxref\n{table}\n%%EOF\n"
        ))?;
        let out = self.out.take().ok_or(MobileError::Stale)?;
        let length = out.written;
        let io = |error: std::io::Error| MobileError::from_io(&error);
        let file = out
            .out
            .into_inner()
            .map_err(|error| io(error.into_error()))?;
        file.sync_all().map_err(io)?;
        drop(file);
        // A link fails when the name is taken, where a rename would replace what is there.
        // File systems without links get the rename after a look.
        if std::fs::hard_link(&self.part, target).is_err() {
            if std::fs::symlink_metadata(target).is_ok() {
                return Err(MobileError::Stale);
            }
            std::fs::rename(&self.part, target).map_err(io)?;
        }
        Ok(length)
    }

    fn position(&self) -> u64 {
        self.out.as_ref().map_or(0, |out| out.written)
    }

    fn reserve(&mut self) -> usize {
        self.offsets.push(0);
        self.offsets.len() - 1
    }

    fn object(&mut self, number: usize) -> Result<(), MobileError> {
        self.offsets[number] = self.position();
        self.text(&format!("{number} 0 obj\n"))
    }

    fn text(&mut self, text: &str) -> Result<(), MobileError> {
        self.put(text.as_bytes())
    }

    fn put(&mut self, bytes: &[u8]) -> Result<(), MobileError> {
        let out = self.out.as_mut().ok_or(MobileError::Stale)?;
        out.write_all(bytes)
            .map_err(|error| MobileError::from_io(&error))
    }
}

impl Drop for ScanWriter {
    fn drop(&mut self) {
        // Closed first: an open file cannot be removed on Windows.
        self.out = None;
        let _gone = std::fs::remove_file(&self.part);
    }
}

/// Add the staged JPEG at `path`.
pub(crate) fn append_file(writer: &mut ScanWriter, path: &Path) -> Result<JpegInfo, MobileError> {
    let file = File::open(path).map_err(|error| MobileError::from_io(&error))?;
    let length = file
        .metadata()
        .map_err(|error| MobileError::from_io(&error))?
        .len();
    writer.append(BufReader::with_capacity(BLOCK, file), length)
}

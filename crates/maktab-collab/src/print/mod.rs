//! Device and regional PDF composition from reviewed, static display lists.
//! No PDF import, file paths, URLs, formula evaluation or raw PDF operators.
mod font;
use maktab_protocol::{
    drive::{ItemKind, VersionId},
    export::ExportError as Error,
};
use sha2::{Digest, Sha256};
use std::{
    fmt::Write,
    sync::atomic::{AtomicBool, Ordering},
};
use wathaeq_core::{DecodedImage, Document, ImageColor, Limits, PdfBuilder, PdfVal as V};
type Result<T> = std::result::Result<T, Error>;
pub const MAX_BYTES: usize = 64 * 1024 * 1024;
pub const RENDERER: &str = "ecc19eb";
pub const FONT_PACK: &str = "f343ecd";

pub struct Line {
    pub x: f32,
    pub baseline: f32,
    pub width: f32,
    pub size: u16,
    pub text: String,
}
pub enum Paint {
    Text(Line),
    Connector {
        from: (f32, f32),
        to: (f32, f32),
    },
    Image {
        x: f32,
        y: f32,
        width: f32,
        image: DecodedImage,
    },
    Unsupported,
}
pub struct Page {
    pub width: u16,
    pub height: u16,
    pub objects: Vec<Paint>,
}
/// Only static final-state pages. Callers must flag incomplete layouts.
pub enum Projection {
    Nosos {
        pages: Vec<Page>,
        truncated: bool,
    },
    Jadawel {
        headers: Vec<String>,
        rows: Vec<(bool, Vec<String>)>,
        rtl: bool,
    },
    Shara2e7 {
        slides: Vec<(bool, Page)>,
    },
    Rosoom {
        canvases: Vec<(bool, Page)>,
    },
}
impl Projection {
    pub fn kind(&self) -> ItemKind {
        match self {
            Self::Nosos { .. } => ItemKind::Nosos,
            Self::Jadawel { .. } => ItemKind::Jadawel,
            Self::Shara2e7 { .. } => ItemKind::Shara2e7,
            Self::Rosoom { .. } => ItemKind::Rosoom,
        }
    }
    fn paginate(&self, mut emit: impl FnMut(&Page) -> Result<()>) -> Result<()> {
        match self {
            Self::Nosos { pages, truncated } => {
                if *truncated {
                    return Err(Error::Unsupported);
                }
                for page in pages {
                    emit(page)?
                }
            }
            Self::Shara2e7 { slides: pages } | Self::Rosoom { canvases: pages } => {
                if pages.len() > 1000 {
                    return Err(Error::Limit);
                }
                for (hidden, page) in pages {
                    if !hidden {
                        emit(page)?
                    }
                }
            }
            Self::Jadawel { headers, rows, rtl } => {
                if headers.is_empty() || headers.len() > 32 || rows.len() > 50000 {
                    return Err(Error::Limit);
                }
                let width = 770. / headers.len() as f32;
                let mut visible = rows
                    .iter()
                    .filter(|(hidden, _)| !*hidden)
                    .map(|(_, cells)| cells)
                    .peekable();
                loop {
                    let mut objects = Vec::new();
                    for (r, cells) in std::iter::once(headers)
                        .chain(visible.by_ref().take(24))
                        .enumerate()
                    {
                        if cells.len() != headers.len() {
                            return Err(Error::Unsupported);
                        }
                        for (i, text) in cells.iter().enumerate() {
                            if text.len() > 4096 {
                                return Err(Error::Limit);
                            }
                            if text.is_empty() {
                                continue;
                            }
                            let col = if *rtl { headers.len() - 1 - i } else { i };
                            objects.push(Paint::Text(Line {
                                x: 36. + width * col as f32,
                                width: width - 4.,
                                baseline: 40. + 21. * r as f32,
                                size: 12,
                                text: text.clone(),
                            }));
                        }
                    }
                    emit(&Page {
                        width: 842,
                        height: 595,
                        objects,
                    })?;
                    if visible.peek().is_none() {
                        break;
                    }
                }
            }
        }
        Ok(())
    }
}

pub struct FrozenVersion {
    pub version: VersionId,
    pub projection: Projection,
}
/// Only the validating composer can produce this value.
pub struct VerifiedPdf {
    bytes: Vec<u8>,
    digest: [u8; 32],
    pages: usize,
    source: VersionId,
}
impl VerifiedPdf {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn sha256(&self) -> [u8; 32] {
        self.digest
    }
    pub fn pages(&self) -> usize {
        self.pages
    }
    pub fn source(&self) -> VersionId {
        self.source
    }
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

fn dict(entries: &[(&str, V)]) -> V {
    V::Dict(
        entries
            .iter()
            .map(|(k, v)| (k.as_bytes().to_vec(), v.clone()))
            .collect(),
    )
}
fn stream(data: String) -> V {
    V::Stream {
        dict: vec![],
        data: data.into_bytes(),
    }
}
fn invalid(_: wathaeq_core::Error) -> Error {
    Error::Validation
}

pub fn compose(input: &FrozenVersion, font: &[u8], cancel: &AtomicBool) -> Result<VerifiedPdf> {
    #[cfg(not(target_arch = "wasm32"))]
    let start = std::time::Instant::now();
    let check = || {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if start.elapsed().as_secs() >= 60 {
            return Err(Error::Limit);
        }
        Ok(())
    };
    check()?;
    #[cfg(not(target_arch = "wasm32"))]
    let _span = tracing::info_span!("pdf.compose", engine_revision = RENDERER).entered();
    let limits = Limits {
        max_pages: 1000,
        max_objects: 16000,
        max_input_bytes: MAX_BYTES,
        max_stream_bytes: 16 << 20,
        max_total_decompressed_bytes: MAX_BYTES,
        max_image_pixels: 4_000_000,
        ..Limits::attachment()
    }
    .clamped();
    let mut b = PdfBuilder::new();
    let pages = b.try_alloc_id().map_err(invalid)?;
    let catalog = b.try_alloc_id().map_err(invalid)?;
    let font_id = b.try_alloc_id().map_err(invalid)?;
    let mut face = font::Font::new(font)?;
    let mut kids = Vec::new();
    let mut expected = Vec::new();
    let mut budget = 32usize << 20;
    let mut count = 0;
    let mut images_left = 2048usize;
    input.projection.paginate(|page| {
        check()?;
        if kids.len() >= limits.max_pages
            || !(1..=14400).contains(&page.width)
            || !(1..=14400).contains(&page.height)
        {
            return Err(Error::Limit);
        }
        let w = f32::from(page.width);
        let h = f32::from(page.height);
        let point = |x: f32, y: f32| (0.0..=w).contains(&x) && (0.0..=h).contains(&y);
        let mut ops = String::new();
        let mut images = Vec::new();
        let mut logical = Vec::new();
        for obj in &page.objects {
            check()?;
            count += 1;
            if count > 50000 {
                return Err(Error::Limit);
            }
            let before = ops.len();
            match obj {
                Paint::Unsupported => return Err(Error::Unsupported),
                Paint::Text(line) => {
                    if !point(line.x, line.baseline)
                        || !point(line.x + line.width, line.baseline)
                        || line.baseline < f32::from(line.size)
                    {
                        return Err(Error::Unsupported);
                    }
                    face.line(&mut ops, line, h)?;
                    logical.push(line.text.clone());
                }
                Paint::Connector {
                    from: (x, y),
                    to: (u, v),
                } => {
                    if !point(*x, *y) || !point(*u, *v) {
                        return Err(Error::Unsupported);
                    }
                    writeln!(ops, "{x:.4} {:.4} m {u:.4} {:.4} l S", h - y, h - v).unwrap();
                }
                Paint::Image { x, y, width, image } => {
                    images_left = images_left.checked_sub(1).ok_or(Error::Limit)?;
                    let pixels = u64::from(image.width) * u64::from(image.height);
                    if pixels == 0 || pixels > 4_000_000 || images.len() >= 128 {
                        return Err(Error::Limit);
                    }
                    let pixels = pixels as usize;
                    if image.raw_jpeg.is_some()
                        || image.color != ImageColor::Rgb
                        || image.pixels.len() != pixels * 3
                        || image.alpha.as_ref().is_some_and(|a| a.len() != pixels)
                    {
                        return Err(Error::Unsupported);
                    }
                    let height = width * image.height as f32 / image.width as f32;
                    if *width <= 0. || !point(*x, *y) || !point(x + width, y + height) {
                        return Err(Error::Unsupported);
                    }
                    budget = budget.checked_sub(pixels * 4 + 1024).ok_or(Error::Limit)?;
                    let name = format!("I{}", images.len());
                    images.push((
                        name.as_bytes().to_vec(),
                        V::obj_ref(b.try_embed_image_xobject(image).map_err(invalid)?),
                    ));
                    writeln!(
                        ops,
                        "q {width:.4} 0 0 {height:.4} {x:.4} {:.4} cm /{name} Do Q",
                        h - y - height
                    )
                    .unwrap();
                }
            }
            budget = budget.checked_sub(ops.len() - before).ok_or(Error::Limit)?;
            if ops.len() > limits.max_stream_bytes {
                return Err(Error::Limit);
            }
        }
        let content = b.try_add_object(stream(ops)).map_err(invalid)?;
        let resources = dict(&[
            ("Font", dict(&[("F", V::obj_ref(font_id))])),
            ("XObject", V::Dict(images)),
        ]);
        let id = b
            .try_add_object(dict(&[
                ("Type", V::name(b"Page")),
                ("Parent", V::obj_ref(pages)),
                ("MediaBox", V::rect(0., 0., w.into(), h.into())),
                ("Resources", resources),
                ("Contents", V::obj_ref(content)),
            ]))
            .map_err(invalid)?;
        kids.push(V::obj_ref(id));
        expected.push((w, h, logical));
        Ok(())
    })?;
    if kids.is_empty() {
        return Err(Error::Unsupported);
    }
    check()?;
    face.embed(&mut b, font_id)?;
    b.set_object(
        pages,
        dict(&[
            ("Type", V::name(b"Pages")),
            ("Count", V::Int(kids.len() as i64)),
            ("Kids", V::Array(kids)),
        ]),
    );
    b.set_object(
        catalog,
        dict(&[("Type", V::name(b"Catalog")), ("Pages", V::obj_ref(pages))]),
    );
    b.set_catalog_id(catalog);
    let bytes = b.finish_compact(limits).map_err(invalid)?;
    drop(b);
    if bytes.len() > MAX_BYTES {
        return Err(Error::Limit);
    }
    check()?;
    let doc = Document::open(bytes.clone(), limits).map_err(invalid)?;
    let report = doc.security_report();
    if doc.page_count() != expected.len()
        || report.truncated
        || report.has_xfa
        || report.javascript_count != 0
        || report.external_links != 0
        || report.embedded_files != 0
        || report.oversized_images != 0
        || !report.signatures.is_empty()
        || !report.blocked_actions.is_empty()
    {
        return Err(Error::Validation);
    }
    for (i, (w, h, lines)) in expected.into_iter().enumerate() {
        check()?;
        let info = doc.page_info(i).map_err(invalid)?;
        if info.width != w || info.height != h || info.rotation != 0 {
            return Err(Error::Validation);
        }
        let text = &doc
            .page_text_cancellable(i, cancel)
            .map_err(|_| {
                if cancel.load(Ordering::Relaxed) {
                    Error::Cancelled
                } else {
                    Error::Validation
                }
            })?
            .text;
        if lines.iter().any(|line| !text.contains(line.trim())) {
            return Err(Error::Validation);
        }
    }
    check()?;
    #[cfg(not(target_arch = "wasm32"))]
    tracing::info!(name:"pdf.compose",engine_revision=RENDERER,page_count=doc.page_count() as u64,outcome="ok",duration_ms=start.elapsed().as_millis() as u64);
    Ok(VerifiedPdf {
        digest: Sha256::digest(&bytes).into(),
        pages: doc.page_count(),
        bytes,
        source: input.version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sheet_repeats_headers_and_orders_columns_from_right() {
        let sheet = Projection::Jadawel {
            headers: vec!["first".into(), "second".into()],
            rows: vec![(false, vec!["a".into(), "b".into()]); 25],
            rtl: true,
        };
        let mut counts = vec![];
        sheet
            .paginate(|page| {
                let [Paint::Text(a), Paint::Text(b), ..] = page.objects.as_slice() else {
                    panic!("missing headers")
                };
                assert_eq!(a.text, "first");
                assert!(a.x > b.x);
                counts.push(page.objects.len());
                Ok(())
            })
            .unwrap();
        assert_eq!(counts, [50, 4]);
    }
    #[test]
    fn reject_nonfinite_coordinates_and_malformed_pixels() {
        let font = include_bytes!("../../tests/fonts/NotoNaskhArabic.ttf");
        for object in [
            Paint::Connector {
                from: (f32::NAN, 0.),
                to: (12., 12.),
            },
            Paint::Image {
                x: 0.,
                y: 0.,
                width: 50.,
                image: DecodedImage {
                    width: 8,
                    height: 8,
                    color: ImageColor::Rgb,
                    pixels: vec![0],
                    alpha: None,
                    raw_jpeg: None,
                },
            },
        ] {
            let input = FrozenVersion {
                version: VersionId(uuid::Uuid::nil()),
                projection: Projection::Rosoom {
                    canvases: vec![(
                        false,
                        Page {
                            width: 612,
                            height: 792,
                            objects: vec![object],
                        },
                    )],
                },
            };
            assert!(matches!(
                compose(&input, font, &AtomicBool::new(false)),
                Err(Error::Unsupported)
            ));
        }
    }
}

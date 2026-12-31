//! Where document bytes come from, and what kind of document they are.
//!
//! The host copies a picked or shared file into the staging folder of the app in small blocks
//! and passes only the random name of the copy. No path, URL or descriptor crosses the bridge.

use crate::demo::EngineKind;
use crate::error::MobileError;
use maktab_crypto::{base64url_encode, random_array, OsRandom};
use maktab_protocol::web::{odf_format, LocalFormat};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Largest document this version opens. The governor may refuse a smaller one.
pub const MAX_INPUT_BYTES: u64 = 64 * 1024 * 1024;

/// A document to open.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum DocumentSource {
    /// One of the samples inside the app.
    Sample { engine: EngineKind, arabic: bool },
    /// The random name of a file in the staging folder.
    Staged { id: String },
    /// Only a format code for ambiguous UTF-8 data, never a provider path.
    Typed { id: String, extension: String },
}

/// A new name for a staged file: 32 characters that say nothing about its content.
pub fn new_staging_id() -> Result<String, MobileError> {
    let random: [u8; 24] = random_array(&OsRandom).map_err(|_| MobileError::Internal)?;
    Ok(base64url_encode(&random))
}

/// Accept only names made by [`new_staging_id`] or a UUID: no separator, dot or drive.
pub fn is_staging_id(id: &str) -> bool {
    (16..=64).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// The staged file `id`. A link or a folder in its place is refused.
pub(crate) fn staged_path(staging: &Path, id: &str) -> Result<PathBuf, MobileError> {
    if !is_staging_id(id) {
        return Err(MobileError::Unsupported);
    }
    let path = staging.join(id);
    let known = std::fs::symlink_metadata(&path).map_err(|e| MobileError::from_io(&e))?;
    if !known.is_file() {
        return Err(MobileError::Unsupported);
    }
    Ok(path)
}

/// Read a staged file whole, never past `limit`.
pub(crate) fn read_staged(path: &Path, limit: u64) -> Result<Vec<u8>, MobileError> {
    let file = File::open(path).map_err(|e| MobileError::from_io(&e))?;
    let length = file.metadata().map_err(|e| MobileError::from_io(&e))?.len();
    if length > limit {
        return Err(MobileError::BudgetExceeded);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length as usize)
        .map_err(|_| MobileError::BudgetExceeded)?;
    // The file could have grown since: one byte more than allowed tells.
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| MobileError::from_io(&e))?;
    if bytes.len() as u64 > limit {
        return Err(MobileError::BudgetExceeded);
    }
    Ok(bytes)
}

/// The engine for these bytes, found by content and never by a name.
pub fn sniff(bytes: &[u8]) -> Option<EngineKind> {
    // The PDF header may come after up to 1024 bytes of something else.
    let head = &bytes[..bytes.len().min(1024)];
    if head.windows(5).any(|window| window == b"%PDF-") {
        return Some(EngineKind::Wathaeq);
    }
    if bytes.starts_with(b"PK\x03\x04") {
        return sniff_package(bytes);
    }
    if bytes.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1") {
        // Legacy Office files are opened on the desktop.
        return None;
    }
    let xml = xml_prefix(bytes);
    if xml.starts_with(b"<") {
        return drawing_format(xml).map(|_| EngineKind::Rosoom);
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        if text.contains('\0') || text.starts_with("#!") || text.starts_with("MZ") {
            return None;
        }
        if text.lines().take(2).count() == 2 {
            if text.lines().take(2).all(|line| line.contains([',', '\t'])) {
                return Some(EngineKind::Jadawel);
            }
            return Some(EngineKind::Nosos);
        }
        if text.starts_with("# ") {
            return Some(EngineKind::Nosos);
        }
    }
    None
}

// LibreOffice often emits several KiB of namespace declarations before office:mimetype.
fn xml_prefix(bytes: &[u8]) -> &[u8] {
    let head = &bytes[..bytes.len().min(8_192)];
    head.strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(head)
        .trim_ascii_start()
}

fn drawing_format(mut xml: &[u8]) -> Option<LocalFormat> {
    // Only inspect the root element, never a drawing embedded in an unrelated XML file.
    loop {
        let end: &[u8] = if xml.starts_with(b"<?") {
            b"?>"
        } else if xml.starts_with(b"<!--") {
            b"-->"
        } else {
            break;
        };
        let at = xml.windows(end.len()).position(|w| w == end)?;
        xml = xml[at + end.len()..].trim_ascii_start();
    }
    let tag = xml
        .split(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/'))
        .next()?;
    match tag {
        b"<svg" if xml.get(4).is_some_and(u8::is_ascii_whitespace) => Some(LocalFormat::Svg),
        b"<mxfile" | b"<mxGraphModel" => Some(LocalFormat::Drawio),
        b"<office:document" => {
            let root = xml.split(|b| *b == b'>').next()?;
            let mime = b"application/vnd.oasis.opendocument.graphics";
            root.windows(mime.len())
                .any(|s| s == mime)
                .then_some(LocalFormat::Fodg)
        }
        _ => None,
    }
}

pub(crate) fn identify(bytes: &[u8], hint: &str) -> Option<(EngineKind, LocalFormat)> {
    let xml = xml_prefix(bytes);
    if xml.starts_with(b"<") {
        if let Some(format) = drawing_format(xml) {
            return Some((EngineKind::Rosoom, format));
        }
        if xml.starts_with(b"<?") || xml.starts_with(b"<office:") || xml.starts_with(b"<!--") {
            return None;
        }
    }
    let text = matches!(hint, "md" | "txt" | "csv" | "tsv");
    if text && !bytes.starts_with(b"PK") && !bytes.starts_with(b"%PDF-") {
        let (_, format) = maktab_protocol::web::detect_local_format(
            &format!("a.{hint}"),
            bytes,
            bytes.len() as u64,
            MAX_INPUT_BYTES,
        )
        .ok()?;
        std::str::from_utf8(bytes).ok()?;
        if bytes.contains(&0) {
            return None;
        }
        return Some((
            if matches!(format, LocalFormat::Csv | LocalFormat::Tsv) {
                EngineKind::Jadawel
            } else {
                EngineKind::Nosos
            },
            format,
        ));
    }
    let kind = sniff(bytes)?;
    let head = &bytes[..bytes.len().min(1024)];
    let format = odf_format(bytes).unwrap_or_else(|| match kind {
        EngineKind::Wathaeq => LocalFormat::Pdf,
        EngineKind::Nosos if bytes.starts_with(b"PK") => LocalFormat::Docx,
        EngineKind::Nosos if bytes.starts_with(b"# ") => LocalFormat::Markdown,
        EngineKind::Nosos => LocalFormat::PlainText,
        EngineKind::Jadawel if bytes.starts_with(b"PK") => LocalFormat::Xlsx,
        EngineKind::Jadawel if head.contains(&b'\t') => LocalFormat::Tsv,
        EngineKind::Jadawel => LocalFormat::Csv,
        EngineKind::Shara2e7 => LocalFormat::Pptx,
        EngineKind::Rosoom if bytes.starts_with(b"PK") => LocalFormat::Vsdx,
        EngineKind::Rosoom => LocalFormat::Drawio,
    });
    Some((kind, format))
}

/// Tell the Office packages apart by the names in the ZIP directory, without inflating.
fn sniff_package(bytes: &[u8]) -> Option<EngineKind> {
    let holds = |name: &[u8]| bytes.windows(name.len()).any(|window| window == name);
    if let Some(format) = odf_format(bytes) {
        return match format {
            LocalFormat::Odt => Some(EngineKind::Nosos),
            LocalFormat::Ods => Some(EngineKind::Jadawel),
            LocalFormat::Odp => Some(EngineKind::Shara2e7),
            LocalFormat::Odg => Some(EngineKind::Rosoom),
            _ => None,
        };
    }
    if holds(b"word/document.xml") {
        Some(EngineKind::Nosos)
    } else if holds(b"xl/workbook.xml") {
        Some(EngineKind::Jadawel)
    } else if holds(b"ppt/presentation.xml") {
        Some(EngineKind::Shara2e7)
    } else if holds(b"visio/document.xml") {
        Some(EngineKind::Rosoom)
    } else {
        None
    }
}

/// Estimated bytes of input, model and fonts while a document is open.
pub fn model_cost(kind: EngineKind, input: u64) -> u64 {
    let fonts = crate::fonts::REGISTRY_BYTES;
    let (factor, fixed) = match kind {
        // Read in place; page content is decoded into scratch.
        EngineKind::Wathaeq => (1, 2 << 20),
        // Compressed XML grows several times when it becomes a model.
        EngineKind::Nosos | EngineKind::Jadawel | EngineKind::Shara2e7 => (4, fonts + (4 << 20)),
        EngineKind::Rosoom => (6, fonts + (2 << 20)),
    };
    input.saturating_mul(factor).saturating_add(fixed)
}

#[test]
fn open_documents_are_detected_before_embedded_office_objects() {
    for (mime, engine) in [
        ("text", EngineKind::Nosos),
        ("spreadsheet", EngineKind::Jadawel),
        ("graphics", EngineKind::Rosoom),
        ("presentation", EngineKind::Shara2e7),
    ] {
        let mut bytes = b"PK\x03\x04".to_vec();
        bytes.resize(30, 0);
        bytes[26] = 8;
        let kind = format!("application/vnd.oasis.opendocument.{mime}");
        bytes[18] = kind.len() as u8;
        bytes[22] = bytes[18];
        bytes.extend_from_slice(format!("mimetype{kind}word/document.xml").as_bytes());
        assert_eq!(sniff(&bytes), Some(engine));
    }
    assert_eq!(
        sniff(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"),
        Some(EngineKind::Rosoom)
    );
    assert_eq!(sniff(b"a\tb\n1\t2"), Some(EngineKind::Jadawel));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    #[test]
    fn long_flat_odf_prologues_are_recognised_before_text_hints() {
        let document = |padding, kind| {
            format!(
            "<?xml version=\"1.0\"?>\n<office:document xmlns:office=\"urn:office\" xmlns:x=\"urn:{}\"\n office:mimetype=\"application/vnd.oasis.opendocument.{kind}\">\n</office:document>",
            "x".repeat(padding)
        )
        };
        let drawing = document(2048, "graphics");
        for hint in ["", "fodg", "txt", "md", "csv", "tsv"] {
            assert_eq!(
                identify(drawing.as_bytes(), hint),
                Some((EngineKind::Rosoom, LocalFormat::Fodg))
            );
            for other in [
                document(2048, "text"),
                document(8192, "graphics"),
                "<?xml version=\"1.0\"?>\n<unknown/>".into(),
                "\u{feff}  <office:document>\na,b\nc,d".into(),
            ] {
                assert_eq!(sniff(other.as_bytes()), None);
                assert_eq!(identify(other.as_bytes(), hint), None);
            }
        }
    }

    #[test]
    fn every_sample_is_recognised_by_its_content() {
        for engine in EngineKind::ALL {
            for arabic in [false, true] {
                assert_eq!(sniff(demo::bytes(engine, arabic)), Some(engine));
            }
        }
        for other in [
            &b""[..],
            b"PK\x03\x04",
            b"<svg/>",
            b"\xff\xd8\xff",
            b"hello",
        ] {
            assert_eq!(sniff(other), None);
        }
    }

    #[test]
    fn staging_names_are_random_and_never_paths() {
        let first = new_staging_id().unwrap();
        assert!(is_staging_id(&first));
        assert_ne!(first, new_staging_id().unwrap());
        for bad in [
            "",
            "short",
            "../../../../etc/passwd",
            "aaaaaaaaaaaaaaaa/b",
            "aaaaaaaaaaaaaaaa.pdf",
            "C:aaaaaaaaaaaaaaaaa",
            "اتفاقية-اتفاقية-اتفاقية",
        ] {
            assert!(!is_staging_id(bad), "{bad}");
        }
    }
}

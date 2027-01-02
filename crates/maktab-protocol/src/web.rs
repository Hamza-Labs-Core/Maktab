//! Browser-local shell, engine routing, format sniffing, and error codes.
//!
//! These types are shared between `maktab-web` and future worker protocols.
//! They intentionally exclude the 36-byte `maktab.collab.v1` wire framing,
//! which remains an SDK concern.

use crate::{AppType, HomeRegion, MaktabErrorCode};
use alloc::format;
use serde::{Deserialize, Serialize};

pub mod caret;
pub mod frame;
pub mod line;
pub mod look;
pub mod pack;
pub mod patch;
pub mod pdf;
pub mod scene;
pub mod sheet;
pub mod studio;
pub mod text;

/// Default tab memory allowance for local anonymous sessions (64 MiB).
pub const DEFAULT_SESSION_MEMORY_ALLOWANCE: u64 = 64 * 1024 * 1024;

/// The file picker and the retained copy must inspect the same text preamble.
/// Complete UTF-8 and markup validation belong to the editor and its worker.
pub const MAGIC_SNIFF_MAX_BYTES: usize = 64;
/// The first STORED ODF member includes a 38-byte header before the media type.
const ODF_SNIFF_MAX_BYTES: usize = 128;

/// Five independent local WASM engines owned by Maktab.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WebEngine {
    Nosos,
    Wathaeq,
    Jadawel,
    Rosoom,
    Shara2e7,
}

impl WebEngine {
    /// All five engines in launcher order.
    pub const ALL: [Self; 5] = [
        Self::Wathaeq,
        Self::Nosos,
        Self::Jadawel,
        Self::Shara2e7,
        Self::Rosoom,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nosos => "nosos",
            Self::Wathaeq => "wathaeq",
            Self::Jadawel => "jadawel",
            Self::Rosoom => "rosoom",
            Self::Shara2e7 => "shara2e7",
        }
    }

    pub const fn to_app_type(self) -> AppType {
        match self {
            Self::Nosos => AppType::Nosos,
            Self::Wathaeq => AppType::Wathaeq,
            Self::Jadawel => AppType::Jadawel,
            Self::Rosoom => AppType::Rosoom,
            Self::Shara2e7 => AppType::Shara2e7,
        }
    }

    pub const fn from_app_type(app: AppType) -> Self {
        match app {
            AppType::Nosos => Self::Nosos,
            AppType::Wathaeq => Self::Wathaeq,
            AppType::Jadawel => Self::Jadawel,
            AppType::Rosoom => Self::Rosoom,
            AppType::Shara2e7 => Self::Shara2e7,
        }
    }

    /// Maximum single-file input size accepted by this engine policy.
    pub const fn max_file_bytes(self) -> u64 {
        match self {
            Self::Wathaeq => 64 * 1024 * 1024,
            Self::Shara2e7 => 48 * 1024 * 1024,
            Self::Nosos | Self::Jadawel => 32 * 1024 * 1024,
            Self::Rosoom => 16 * 1024 * 1024,
        }
    }

    /// Default blank-document format created when launching this engine locally.
    pub const fn default_format(self) -> LocalFormat {
        match self {
            Self::Wathaeq => LocalFormat::Pdf,
            Self::Nosos => LocalFormat::Docx,
            Self::Jadawel => LocalFormat::Xlsx,
            Self::Shara2e7 => LocalFormat::Pptx,
            Self::Rosoom => LocalFormat::MaktabDiagram,
        }
    }
}

/// Supported local file formats routed by the web shell broker.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalFormat {
    Pdf,
    Docx,
    Odt,
    Xlsx,
    Ods,
    Csv,
    Pptx,
    Odp,
    Svg,
    MaktabDiagram,
    Drawio,
    PlainText,
    Markdown,
    Tsv,
    Odg,
    Fodg,
    Xfdf,
    Vsdx,
}

impl LocalFormat {
    /// Canonical media types shared by local pickers and regional Drive.
    pub const ALL: [Self; 18] = [
        Self::Pdf,
        Self::Docx,
        Self::Odt,
        Self::Xlsx,
        Self::Ods,
        Self::Csv,
        Self::Pptx,
        Self::Odp,
        Self::Svg,
        Self::MaktabDiagram,
        Self::Drawio,
        Self::PlainText,
        Self::Markdown,
        Self::Tsv,
        Self::Odg,
        Self::Fodg,
        Self::Xfdf,
        Self::Vsdx,
    ];

    pub fn from_extension(extension: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|f| f.extension().eq_ignore_ascii_case(extension))
    }

    pub fn from_mime(mime: &str) -> Option<Self> {
        let bare = |value: &'static str| value.split(';').next().unwrap_or_default();
        let mime = mime.split(';').next()?.trim();
        Self::ALL
            .into_iter()
            .find(|f| bare(f.mime_type()).eq_ignore_ascii_case(mime))
    }

    /// Formats with a text writer in the initial shell.
    pub const fn supports_plain_text_editing(self) -> bool {
        matches!(
            self,
            Self::PlainText
                | Self::Markdown
                | Self::Tsv
                | Self::Csv
                | Self::Svg
                | Self::MaktabDiagram
        )
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Docx => "docx",
            Self::Odt => "odt",
            Self::Xlsx => "xlsx",
            Self::Ods => "ods",
            Self::Csv => "csv",
            Self::Pptx => "pptx",
            Self::Odp => "odp",
            Self::Svg => "svg",
            Self::MaktabDiagram => "maktab_diagram",
            Self::Drawio => "drawio",
            Self::PlainText => "plain_text",
            Self::Vsdx => "vsdx",
            Self::Xfdf => "xfdf",
            Self::Fodg => "fodg",
            Self::Odg => "odg",
            Self::Tsv => "tsv",
            Self::Markdown => "md",
        }
    }

    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::Docx => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            Self::Odt => "application/vnd.oasis.opendocument.text",
            Self::Xlsx => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            Self::Ods => "application/vnd.oasis.opendocument.spreadsheet",
            Self::Csv => "text/csv;charset=utf-8",
            Self::Pptx => {
                "application/vnd.openxmlformats-officedocument.presentationml.presentation"
            }
            Self::Odp => "application/vnd.oasis.opendocument.presentation",
            Self::Svg => "image/svg+xml",
            Self::MaktabDiagram => "application/vnd.maktab.diagram+json",
            Self::Drawio => "application/vnd.jgraph.mxfile",
            Self::PlainText => "text/plain;charset=utf-8",
            Self::Vsdx => "application/vnd.ms-visio.drawing.main+xml",
            Self::Xfdf => "application/vnd.adobe.xfdf",
            Self::Fodg => "application/vnd.oasis.opendocument.graphics-flat-xml",
            Self::Odg => "application/vnd.oasis.opendocument.graphics",
            Self::Tsv => "text/tab-separated-values",
            Self::Markdown => "text/markdown",
        }
    }

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Docx => "docx",
            Self::Odt => "odt",
            Self::Xlsx => "xlsx",
            Self::Ods => "ods",
            Self::Csv => "csv",
            Self::Pptx => "pptx",
            Self::Odp => "odp",
            Self::Svg => "svg",
            Self::MaktabDiagram => "mktb",
            Self::Drawio => "drawio",
            Self::PlainText => "txt",
            Self::Vsdx => "vsdx",
            Self::Xfdf => "xfdf",
            Self::Fodg => "fodg",
            Self::Odg => "odg",
            Self::Tsv => "tsv",
            Self::Markdown => "md",
        }
    }

    pub const fn engine(self) -> WebEngine {
        match self {
            Self::Pdf | Self::Xfdf => WebEngine::Wathaeq,
            Self::Docx | Self::Odt | Self::PlainText | Self::Markdown => WebEngine::Nosos,
            Self::Xlsx | Self::Ods | Self::Csv | Self::Tsv => WebEngine::Jadawel,
            Self::Pptx | Self::Odp => WebEngine::Shara2e7,
            Self::Svg
            | Self::MaktabDiagram
            | Self::Drawio
            | Self::Odg
            | Self::Fodg
            | Self::Vsdx => WebEngine::Rosoom,
        }
    }
}

/// Typed, allowlisted error codes for the local web shell and worker boundary.
/// Raw browser exceptions, filenames, and paths never cross this enum.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebErrorCode {
    BadVersion,
    BadFrame,
    CorruptPack,
    MissingFont,
    Unsupported,
    Limit,
    Permission,
    Conflict,
    UnsafeExport,
    Trap,
    TimedOut,
    Cancelled,
    /// Merged cells of different sizes make the fill impossible.
    MergeSize,
    /// The edit would leave the document as it is, so it was not made.
    Unchanged,
    /// A formula could reclaim the destination on recalculation.
    InputSpill,
    /// A cut must include the formula and all its results.
    MoveResults,
    /// The engine cannot safely distinguish formula results from other cells.
    ResultsUnclear,
    /// A move would disturb a table or filter header, totals row or whole table.
    MoveHeader,
    /// Creating table headers would replace stored cell content.
    TableHeader,
    /// A table would include hidden or filtered cells.
    TableHidden,
}

impl WebErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BadVersion => "bad_version",
            Self::BadFrame => "bad_frame",
            Self::CorruptPack => "corrupt_pack",
            Self::MissingFont => "missing_font",
            Self::Unsupported => "unsupported",
            Self::Limit => "limit",
            Self::Permission => "permission",
            Self::Conflict => "conflict",
            Self::UnsafeExport => "unsafe_export",
            Self::Trap => "trap",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
            Self::MergeSize => "merge_size",
            Self::Unchanged => "unchanged",
            Self::InputSpill => "input_spill",
            Self::MoveResults => "move_results",
            Self::ResultsUnclear => "results_unclear",
            Self::MoveHeader => "move_header",
            Self::TableHeader => "table_header",
            Self::TableHidden => "table_hidden",
        }
    }
}

impl core::fmt::Display for WebErrorCode {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl core::error::Error for WebErrorCode {}

/// Coarse file size bucket for redacted telemetry.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizeBucket {
    Empty,
    Le64K,
    Le1M,
    Le16M,
    Le64M,
    OverLimit,
}

impl SizeBucket {
    pub const fn from_bytes(bytes: u64, limit: u64) -> Self {
        if bytes > limit {
            Self::OverLimit
        } else if bytes == 0 {
            Self::Empty
        } else if bytes <= 64 * 1024 {
            Self::Le64K
        } else if bytes <= 1024 * 1024 {
            Self::Le1M
        } else if bytes <= 16 * 1024 * 1024 {
            Self::Le16M
        } else {
            Self::Le64M
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Le64K => "le_64k",
            Self::Le1M => "le_1m",
            Self::Le16M => "le_16m",
            Self::Le64M => "le_64m",
            Self::OverLimit => "over_limit",
        }
    }
}

/// Availability of a regional cloud BFF host on the anonymous launcher.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegionalCloudStatus {
    Active,
    ComingSoon,
}

/// Return whether the regional cloud host is active for direct BFF sign-in.
pub const fn regional_cloud_status(region: HomeRegion) -> RegionalCloudStatus {
    match region {
        HomeRegion::MeKsa | HomeRegion::Eu | HomeRegion::Us => RegionalCloudStatus::Active,
        HomeRegion::Ae => RegionalCloudStatus::ComingSoon,
    }
}

/// Validate a regional cloud handoff URL against the strict anonymous launcher allowlist.
///
/// The anonymous host must link directly to an active regional BFF origin with no
/// query parameters, fragments, credentials, tokens, return URLs, or custom ports.
pub fn validate_regional_handoff_url(region: HomeRegion, url: &str) -> Result<(), MaktabErrorCode> {
    if regional_cloud_status(region) != RegionalCloudStatus::Active {
        return Err(MaktabErrorCode::Forbidden);
    }
    let expected = format!("https://{}", region.hostname());
    let expected_slash = format!("{expected}/");
    if url == expected || url == expected_slash {
        Ok(())
    } else {
        Err(MaktabErrorCode::ResidencyViolation)
    }
}

/// Sniff bounded magic bytes and enforce engine/session size ceilings before allocating
/// a transfer buffer for a local file.
///
/// Rejects executable payloads, active `<script>` SVG preambles, extension-vs-magic
/// spoofing, and inputs exceeding the lesser of the engine ceiling and `session_memory_limit`.
pub fn detect_local_format(
    filename: &str,
    magic_prefix: &[u8],
    byte_len: u64,
    session_memory_limit: u64,
) -> Result<(WebEngine, LocalFormat), WebErrorCode> {
    let prefix_len = magic_prefix.len().min(MAGIC_SNIFF_MAX_BYTES);
    let prefix = &magic_prefix[..prefix_len];

    if byte_len > session_memory_limit {
        return Err(WebErrorCode::Limit);
    }

    if is_disallowed_binary_magic(prefix) {
        return Err(WebErrorCode::Unsupported);
    }

    let ext = lowercase_extension(filename);
    let format = match ext.as_deref() {
        Some("pdf") => {
            if !prefix.starts_with(b"%PDF-") {
                return Err(WebErrorCode::Unsupported);
            }
            LocalFormat::Pdf
        }
        Some("docx") => {
            if !is_zip_magic(prefix) {
                return Err(WebErrorCode::Unsupported);
            }
            LocalFormat::Docx
        }
        Some("odt") => {
            if !is_zip_magic(prefix) {
                return Err(WebErrorCode::Unsupported);
            }
            LocalFormat::Odt
        }
        Some("xlsx") => {
            if !is_zip_magic(prefix) {
                return Err(WebErrorCode::Unsupported);
            }
            LocalFormat::Xlsx
        }
        Some("ods") => {
            if !is_zip_magic(prefix) {
                return Err(WebErrorCode::Unsupported);
            }
            LocalFormat::Ods
        }
        Some("pptx") => {
            if !is_zip_magic(prefix) {
                return Err(WebErrorCode::Unsupported);
            }
            LocalFormat::Pptx
        }
        Some("odp") => {
            if !is_zip_magic(prefix) {
                return Err(WebErrorCode::Unsupported);
            }
            LocalFormat::Odp
        }
        Some("svg") => {
            if !is_safe_svg_prefix(prefix) {
                return Err(WebErrorCode::Unsupported);
            }
            LocalFormat::Svg
        }
        Some("mktb") => {
            if !is_safe_text_or_json_prefix(prefix) && !is_zip_magic(prefix) {
                return Err(WebErrorCode::Unsupported);
            }
            LocalFormat::MaktabDiagram
        }
        Some("drawio") => {
            if !is_safe_drawio_prefix(prefix) {
                return Err(WebErrorCode::Unsupported);
            }
            LocalFormat::Drawio
        }
        Some("vsdx") if is_zip_magic(prefix) => LocalFormat::Vsdx,
        Some("odg") if is_zip_magic(prefix) => LocalFormat::Odg,
        Some("fodg")
            if is_safe_plain_text_prefix(prefix)
                && prefix.windows(16).any(|s| s == b"<office:document") =>
        {
            LocalFormat::Fodg
        }
        Some("xfdf")
            if is_safe_plain_text_prefix(prefix) && prefix.windows(5).any(|s| s == b"<xfdf") =>
        {
            LocalFormat::Xfdf
        }
        Some("tsv") if is_safe_plain_text_prefix(prefix) => LocalFormat::Tsv,
        Some("csv") => {
            if !is_safe_plain_text_prefix(prefix) {
                return Err(WebErrorCode::Unsupported);
            }
            LocalFormat::Csv
        }
        Some("md") if is_safe_plain_text_prefix(prefix) => LocalFormat::Markdown,
        Some("txt") => {
            if !is_safe_plain_text_prefix(prefix) {
                return Err(WebErrorCode::Unsupported);
            }
            LocalFormat::PlainText
        }
        _ => return Err(WebErrorCode::Unsupported),
    };

    let package = &magic_prefix[..magic_prefix.len().min(ODF_SNIFF_MAX_BYTES)];
    if odf_format(package).is_some_and(|declared| declared != format) {
        return Err(WebErrorCode::Unsupported);
    }
    let engine = format.engine();
    let effective_limit = engine.max_file_bytes().min(session_memory_limit);
    if byte_len > effective_limit {
        return Err(WebErrorCode::Limit);
    }

    Ok((engine, format))
}

fn lowercase_extension(filename: &str) -> Option<alloc::string::String> {
    let base = filename.rsplit(['/', '\\']).next().unwrap_or(filename);
    let (_, ext) = base.rsplit_once('.')?;
    if ext.is_empty() || ext.len() > 12 || !ext.is_ascii() {
        return None;
    }
    Some(ext.to_ascii_lowercase())
}

/// ODF stores the media type in its first, uncompressed member without extra fields.
pub fn odf_format(bytes: &[u8]) -> Option<LocalFormat> {
    let head = bytes.get(..38)?;
    if !head.starts_with(b"PK\x03\x04")
        || head[8..10] != [0, 0]
        || head[26..30] != [8, 0, 0, 0]
        || &head[30..] != b"mimetype"
    {
        return None;
    }
    let len = u32::from_le_bytes(head[18..22].try_into().ok()?) as usize;
    let mime = bytes.get(38..38usize.checked_add(len)?)?;
    [
        LocalFormat::Odt,
        LocalFormat::Ods,
        LocalFormat::Odp,
        LocalFormat::Odg,
    ]
    .into_iter()
    .find(|f| mime == f.mime_type().as_bytes())
}

fn is_zip_magic(prefix: &[u8]) -> bool {
    prefix.starts_with(b"PK\x03\x04") || prefix.starts_with(b"PK\x05\x06")
}

fn is_disallowed_binary_magic(prefix: &[u8]) -> bool {
    prefix.starts_with(b"\x7fELF")
        || prefix.starts_with(b"MZ")
        || prefix.starts_with(b"\x00asm")
        || prefix.starts_with(&[0xFE, 0xED, 0xFA, 0xCE])
        || prefix.starts_with(&[0xFE, 0xED, 0xFA, 0xCF])
        || prefix.starts_with(&[0xCE, 0xFA, 0xED, 0xFE])
        || prefix.starts_with(&[0xCF, 0xFA, 0xED, 0xFE])
        || prefix.starts_with(b"#!")
}

fn is_safe_plain_text_prefix(prefix: &[u8]) -> bool {
    if prefix.starts_with(b"%PDF-") || is_zip_magic(prefix) || prefix.contains(&0) {
        return false;
    }
    validate_utf8_prefix(prefix)
}

fn is_safe_text_or_json_prefix(prefix: &[u8]) -> bool {
    if prefix.starts_with(b"%PDF-") || prefix.contains(&0) {
        return false;
    }
    validate_utf8_prefix(prefix)
}

fn is_safe_svg_prefix(prefix: &[u8]) -> bool {
    if prefix.is_empty() || prefix.contains(&0) || !validate_utf8_prefix(prefix) {
        return false;
    }
    let text = match core::str::from_utf8(trim_incomplete_utf8_tail(prefix)) {
        Ok(s) => s,
        Err(_) => return false,
    };
    let lower = text.trim_start_matches('\u{feff}').to_ascii_lowercase();
    let trimmed = lower.trim_start();
    if trimmed.contains("<script") || trimmed.contains("javascript:") {
        return false;
    }
    trimmed.starts_with("<svg") || trimmed.starts_with("<?xml")
}

fn is_safe_drawio_prefix(prefix: &[u8]) -> bool {
    if prefix.is_empty() || prefix.contains(&0) || !validate_utf8_prefix(prefix) {
        return false;
    }
    let text = match core::str::from_utf8(trim_incomplete_utf8_tail(prefix)) {
        Ok(s) => s,
        Err(_) => return false,
    };
    let lower = text.trim_start_matches('\u{feff}').to_ascii_lowercase();
    let trimmed = lower.trim_start();
    if trimmed.contains("<script") || trimmed.contains("javascript:") {
        return false;
    }
    trimmed.starts_with("<mxfile")
        || trimmed.starts_with("<mxgraphmodel")
        || trimmed.starts_with("<?xml")
}

/// Accept a bounded prefix even if the truncation boundary splits a multi-byte UTF-8
/// code point at the very end.
fn validate_utf8_prefix(prefix: &[u8]) -> bool {
    let trimmed = trim_incomplete_utf8_tail(prefix);
    core::str::from_utf8(trimmed).is_ok()
}

fn trim_incomplete_utf8_tail(prefix: &[u8]) -> &[u8] {
    match core::str::from_utf8(prefix) {
        Ok(_) => prefix,
        Err(err) => {
            if err.error_len().is_none() {
                &prefix[..err.valid_up_to()]
            } else {
                prefix
            }
        }
    }
}

#[test]
fn open_format_routing_and_package_conflicts() {
    for (name, bytes, format) in [
        ("a.tsv", &b"x\ty"[..], LocalFormat::Tsv),
        ("a.odg", b"PK\x03\x04", LocalFormat::Odg),
        ("a.vsdx", b"PK\x03\x04", LocalFormat::Vsdx),
        ("a.xfdf", b"<xfdf/>", LocalFormat::Xfdf),
    ] {
        assert_eq!(
            detect_local_format(name, bytes, bytes.len() as u64, 4096),
            Ok((format.engine(), format))
        );
    }
    let mut prefix = [0u8; 30];
    prefix[..4].copy_from_slice(b"PK\x03\x04");
    prefix[26] = 8;
    let mime = b"application/vnd.oasis.opendocument.text";
    prefix[18] = mime.len() as u8;
    prefix[22] = prefix[18];
    let bytes = [&prefix[..], b"mimetype", mime].concat();
    assert!(detect_local_format("bad.ods", &bytes, bytes.len() as u64, 4096).is_err());
}

#[test]
fn the_picker_and_retained_copy_inspect_the_same_svg_preamble() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100">
        <script>void 0</script></svg>"#;
    // Full markup is refused by the Rosoom worker, which surfaces the stopped state.
    let prefix = &svg[..MAGIC_SNIFF_MAX_BYTES];
    assert_eq!(prefix.len(), 64);
    for input in [prefix, &svg[..]] {
        assert_eq!(
            detect_local_format("a.svg", input, svg.len() as u64, 4096),
            Ok((WebEngine::Rosoom, LocalFormat::Svg))
        );
    }
    assert_eq!(
        detect_local_format("a.svg", b"<svg><script/></svg>", 20, 4096),
        Err(WebErrorCode::Unsupported)
    );
}

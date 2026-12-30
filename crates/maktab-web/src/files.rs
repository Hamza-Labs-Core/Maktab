//! Local file validation, immutable byte retention, SHA-256 stamping, overwrite guards,
//! and download filename sanitization.

use crate::locale::sanitize_display_filename;
use maktab_protocol::web::{
    detect_local_format, LocalFormat, SizeBucket, WebEngine, WebErrorCode,
    DEFAULT_SESSION_MEMORY_ALLOWANCE,
};

/// Picker / save transport mode recorded in coarse telemetry.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PickerMode {
    Fsa,
    Input,
    Drop,
    Download,
    None,
}

impl PickerMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fsa => "fsa",
            Self::Input => "input",
            Self::Drop => "drop",
            Self::Download => "download",
            Self::None => "none",
        }
    }
}

/// Integrity stamp captured from the local file at open and re-checked before overwrite.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileStamp {
    pub size: u64,
    pub modified_ms: u64,
    pub sha256: [u8; 32],
}

impl FileStamp {
    pub fn from_bytes(bytes: &[u8], modified_ms: u64) -> Self {
        Self {
            size: bytes.len() as u64,
            modified_ms,
            sha256: sha256_bytes(bytes),
        }
    }
}

/// Preservation flags detected on an opened document that gate lossy or destructive export.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PreservationFlags {
    pub has_active_signatures: bool,
    pub has_tracked_changes: bool,
    pub is_encrypted: bool,
    pub lossy_conversion_required: bool,
}

impl PreservationFlags {
    /// Reject silent simplification, invalidating signatures, dropping tracked changes,
    /// or decrypting on edited export.
    pub const fn check_edited_export(self) -> Result<(), WebErrorCode> {
        if self.has_active_signatures
            || self.has_tracked_changes
            || self.is_encrypted
            || self.lossy_conversion_required
        {
            Err(WebErrorCode::UnsafeExport)
        } else {
            Ok(())
        }
    }
}

/// Immutable local file retained in tab memory for unchanged export and crash recovery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalSource {
    pub display_name: String,
    pub format: LocalFormat,
    pub engine: WebEngine,
    pub original_bytes: Vec<u8>,
    pub stamp: FileStamp,
    pub picker_mode: PickerMode,
    pub has_writable_handle: bool,
    pub preservation: PreservationFlags,
}

impl LocalSource {
    /// Validate magic bytes and size ceilings before retaining the immutable byte copy.
    pub fn from_bytes(
        filename: &str,
        bytes: &[u8],
        modified_ms: u64,
        picker_mode: PickerMode,
        has_writable_handle: bool,
        session_memory_limit: u64,
    ) -> Result<Self, WebErrorCode> {
        let byte_len = bytes.len() as u64;
        let (engine, format) =
            detect_local_format(filename, bytes, byte_len, session_memory_limit)?;
        let stamp = FileStamp::from_bytes(bytes, modified_ms);
        Ok(Self {
            display_name: sanitize_display_filename(filename),
            format,
            engine,
            original_bytes: bytes.to_vec(),
            stamp,
            picker_mode,
            has_writable_handle,
            preservation: PreservationFlags::default(),
        })
    }

    /// Create an empty local draft for the selected engine.
    pub fn blank(engine: WebEngine, display_name: &str) -> Self {
        let ext = display_name.rsplit('.').next().unwrap_or_default();
        let format = match engine {
            WebEngine::Nosos if ext.eq_ignore_ascii_case("odt") => LocalFormat::Odt,
            WebEngine::Nosos if ext.eq_ignore_ascii_case("md") => LocalFormat::Markdown,
            WebEngine::Jadawel if ext.eq_ignore_ascii_case("tsv") => LocalFormat::Tsv,
            WebEngine::Jadawel if ext.eq_ignore_ascii_case("ods") => LocalFormat::Ods,
            WebEngine::Shara2e7 if ext.eq_ignore_ascii_case("odp") => LocalFormat::Odp,
            WebEngine::Rosoom if ext.eq_ignore_ascii_case("vsdx") => LocalFormat::Vsdx,
            WebEngine::Rosoom if ext.eq_ignore_ascii_case("drawio") => LocalFormat::Drawio,
            WebEngine::Rosoom if ext.eq_ignore_ascii_case("svg") => LocalFormat::Svg,
            WebEngine::Rosoom if ext.eq_ignore_ascii_case("odg") => LocalFormat::Odg,
            WebEngine::Rosoom if ext.eq_ignore_ascii_case("fodg") => LocalFormat::Fodg,
            WebEngine::Wathaeq if ext.eq_ignore_ascii_case("xfdf") => LocalFormat::Xfdf,
            // A new document is a DOCX the engine writes. A quick note is plain text.
            WebEngine::Nosos if display_name.to_ascii_lowercase().ends_with(".docx") => {
                LocalFormat::Docx
            }
            WebEngine::Nosos => LocalFormat::PlainText,
            WebEngine::Jadawel => LocalFormat::Csv,
            _ => engine.default_format(),
        };
        Self {
            display_name: sanitize_display_filename(display_name),
            format,
            engine,
            original_bytes: Vec::new(),
            stamp: FileStamp::from_bytes(&[], 0),
            picker_mode: PickerMode::None,
            has_writable_handle: false,
            preservation: PreservationFlags::default(),
        }
    }

    /// Legacy, incomplete ODS packages can be read, but need the existing
    /// confirmed Excel conversion. Check the ZIP member header once at open.
    pub fn needs_excel_copy(&self) -> bool {
        const MANIFEST: &[u8] = b"META-INF/manifest.xml";
        self.format == LocalFormat::Ods
            && !self.original_bytes.is_empty()
            && !self
                .original_bytes
                .windows(30 + MANIFEST.len())
                .any(|member| {
                    member.starts_with(b"PK\x03\x04")
                        && member[26..28] == (MANIFEST.len() as u16).to_le_bytes()
                        && &member[30..] == MANIFEST
                })
    }

    /// Empty binary drafts have neither original bytes to copy nor an engine writer yet.
    pub fn can_export(&self) -> bool {
        !self.original_bytes.is_empty() || self.format.supports_plain_text_editing()
    }

    pub fn can_edit_text(&self) -> bool {
        self.format.supports_plain_text_editing()
            && !self.original_bytes.starts_with(b"PK\x03\x04")
            && !self.original_bytes.starts_with(b"PK\x05\x06")
            && std::str::from_utf8(&self.original_bytes).is_ok()
    }

    pub fn size_bucket(&self) -> SizeBucket {
        let limit = self
            .engine
            .max_file_bytes()
            .min(DEFAULT_SESSION_MEMORY_ALLOWANCE);
        SizeBucket::from_bytes(self.stamp.size, limit)
    }
}

/// Target destination captured synchronously from user activation before async export.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SaveDestination {
    /// Default explicit new-file save via `showSaveFilePicker`.
    SaveCopy,
    /// Explicit overwrite of the opened handle after permission + stamp verification.
    OverwriteOriginal {
        current_on_disk: FileStamp,
        permission_granted: bool,
    },
    /// Typed Blob download when a picker or the original handle is unavailable.
    DownloadFallback,
}

/// Revision-bound save intent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SaveIntent {
    pub session: [u8; 16],
    pub rev: u32,
    pub format: LocalFormat,
    pub destination: SaveDestination,
}

/// Result of attempting a local save or download.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SaveOutcome {
    Written(FileStamp),
    DownloadOffered {
        filename: String,
        mime_type: &'static str,
        byte_len: usize,
    },
    RedirectedToCopy,
    Cancelled,
    Failed(WebErrorCode),
}

/// Decision computed before opening a File System Access writable stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OverwriteGuard {
    Proceed,
    RedirectToCopy,
    Deny(WebErrorCode),
}

/// Verify permission and original file identity (size, mtime, SHA-256 digest)
/// before creating a writable stream on overwrite.
pub fn check_overwrite_guard(source: &LocalSource, destination: SaveDestination) -> OverwriteGuard {
    match destination {
        SaveDestination::SaveCopy | SaveDestination::DownloadFallback => OverwriteGuard::Proceed,
        SaveDestination::OverwriteOriginal {
            current_on_disk,
            permission_granted,
        } => {
            if !source.has_writable_handle || !permission_granted {
                return OverwriteGuard::Deny(WebErrorCode::Permission);
            }
            if source.stamp != current_on_disk {
                return OverwriteGuard::RedirectToCopy;
            }
            OverwriteGuard::Proceed
        }
    }
}

/// Abstract writable stream representing File System Access `FileSystemWritableFileStream`.
pub trait WritableSink {
    /// Re-read permission and metadata immediately before committing an overwrite.
    fn current_stamp(&mut self) -> Result<FileStamp, WebErrorCode> {
        Err(WebErrorCode::Permission)
    }
    fn write_all(&mut self, bytes: &[u8]) -> Result<(), WebErrorCode>;
    fn close(&mut self) -> Result<FileStamp, WebErrorCode>;
    fn abort(&mut self);
}

/// Write `bytes` to `sink`, aborting the stream cleanly if writing or closing fails.
pub fn commit_to_writable<S: WritableSink>(sink: &mut S, bytes: &[u8]) -> SaveOutcome {
    if let Err(code) = sink.write_all(bytes) {
        sink.abort();
        return SaveOutcome::Failed(code);
    }
    match sink.close() {
        Ok(stamp) => SaveOutcome::Written(stamp),
        Err(code) => {
            sink.abort();
            SaveOutcome::Failed(code)
        }
    }
}

/// Sanitize a filename for safe Blob download across Windows, macOS, Linux, and RTL locales.
pub fn sanitize_download_name(raw: &str, format: LocalFormat) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned = sanitize_display_filename(base);
    let mut safe = String::with_capacity(cleaned.len() + 8);
    for ch in cleaned.chars() {
        if matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            safe.push('_');
        } else {
            safe.push(ch);
        }
    }
    let trimmed = safe.trim_matches([' ', '.']);
    let ext = format.extension();
    if trimmed.is_empty() {
        return format!("maktab-copy.{ext}");
    }
    let suffix = format!(".{ext}");
    let lower = trimmed.to_ascii_lowercase();
    if lower.ends_with(&suffix) || (format == LocalFormat::PlainText && lower.ends_with(".md")) {
        trimmed.to_string()
    } else {
        format!("{trimmed}{suffix}")
    }
}

/// Pure-Rust FIPS 180-4 SHA-256 digest used for file identity stamps without adding
/// extra WASM dependencies.
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while !(padded.len() + 8).is_multiple_of(64) {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let (blocks, _) = padded.as_chunks::<64>();
    for block in blocks {
        let mut w = [0u32; 64];
        let (words, _) = block.as_chunks::<4>();
        for (i, word) in words.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        chunk.copy_from_slice(&word.to_be_bytes());
    }
    out
}

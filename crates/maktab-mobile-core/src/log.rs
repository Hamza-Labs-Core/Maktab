//! Encrypted, rotating diagnostics.
//!
//! A record reaches the disk only sealed with AES-256-GCM. Three files are kept for each
//! scope. What may stand in a record is a short list of field names with numbers, flags and
//! codes. Messages, errors, names, paths, addresses and document text are dropped before
//! anything is encoded, wherever they come from. When the key or the disk fails, records are
//! dropped. There is no plain fallback.

use crate::error::{lock, MobileError};
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use maktab_crypto::blob::hkdf_sha256_32;
use maktab_crypto::{random_array, OsRandom};
use maktab_protocol::mobile::{EXTENSION_LOG_FILE_BYTES, HOST_LOG_FILE_BYTES, LOG_FILES_PER_SCOPE};
use std::cell::Cell;
use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Once, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tracing::field::{Field, Visit};
use tracing::level_filters::LevelFilter;
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::Layer;
use zeroize::Zeroizing;

const MAGIC: [u8; 8] = *b"MKLOG\0\0\x01";
/// Magic, scope, random epoch, time of creation.
const HEADER: usize = 8 + 1 + 16 + 8;
const EPOCH: std::ops::Range<usize> = 9..25;
const NONCE: usize = 12;
const TAG: usize = 16;
/// Length field, nonce and tag of one sealed frame.
const FRAME_OVERHEAD: usize = 4 + NONCE + TAG;
/// Records gathered before they are sealed.
const PENDING: usize = 4 * 1024;
/// Longest single record.
const MAX_RECORD: usize = 1024;
const DAY: u64 = 24 * 60 * 60;

/// Which process writes. Each has files and a limit of its own.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogScope {
    Host,
    ShareExtension,
}

impl LogScope {
    const fn tag(self) -> u8 {
        match self {
            Self::Host => 1,
            Self::ShareExtension => 2,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::ShareExtension => "share",
        }
    }

    /// Largest file, header and tags included.
    pub const fn limit(self) -> u64 {
        match self {
            Self::Host => HOST_LOG_FILE_BYTES,
            Self::ShareExtension => EXTENSION_LOG_FILE_BYTES,
        }
    }

    /// Path of a file. 0 is the current one.
    pub fn path(self, folder: &Path, index: usize) -> PathBuf {
        folder.join(format!("{}-{index}.mklog", self.name()))
    }
}

struct Open {
    file: File,
    header: Vec<u8>,
    cipher: Aes256Gcm,
    length: u64,
    frames: u64,
    created: u64,
}

struct Writer {
    open: Option<Open>,
    pending: Zeroizing<Vec<u8>>,
    dropped: u64,
}

/// The files of one scope.
pub struct EncryptedLog {
    folder: PathBuf,
    scope: LogScope,
    key: Zeroizing<[u8; 32]>,
    writer: Mutex<Writer>,
}

impl std::fmt::Debug for EncryptedLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EncryptedLog")
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Every file has a key of its own, so equal frame numbers of two files share nothing.
/// Each file has a key of its own, made with the random epoch in its header.
fn cipher_for(key: &[u8; 32], epoch: &[u8]) -> Aes256Gcm {
    let own = Zeroizing::new(hkdf_sha256_32(epoch, key, b"maktab.mobile.log.v1"));
    Aes256Gcm::new((&*own).into())
}

/// The start of a file, if it is one of ours.
fn read_header(file: &mut File) -> Option<Vec<u8>> {
    let mut header = Vec::with_capacity(HEADER);
    let mut start = Read::by_ref(file).take(HEADER as u64);
    start.read_to_end(&mut header).ok()?;
    (header.len() == HEADER && header[..8] == MAGIC).then_some(header)
}

/// A frame opens only in its own file and at its own place.
fn associated(header: &[u8], number: u64) -> Vec<u8> {
    [header, &number.to_le_bytes()].concat()
}

/// Read a frame. `None` at the end, at a torn write and at a forged frame alike.
fn read_frame(
    file: &mut File,
    cipher: &Aes256Gcm,
    header: &[u8],
    number: u64,
    room: u64,
) -> Option<(Zeroizing<Vec<u8>>, u64)> {
    let mut length = [0; 4];
    file.read_exact(&mut length).ok()?;
    let sealed = u64::from(u32::from_le_bytes(length));
    if sealed < (NONCE + TAG) as u64 || sealed + 4 > room {
        return None;
    }
    let mut frame = vec![0; sealed as usize];
    file.read_exact(&mut frame).ok()?;
    let (nonce, body) = frame.split_at(NONCE);
    let payload = Payload {
        msg: body,
        aad: &associated(header, number),
    };
    let plain = cipher.decrypt(Nonce::from_slice(nonce), payload).ok()?;
    Some((Zeroizing::new(plain), sealed + 4))
}

impl EncryptedLog {
    /// Continue the current file, or start one. A file of another key is moved aside.
    pub fn open(folder: &Path, key: &[u8; 32], scope: LogScope) -> Result<Arc<Self>, MobileError> {
        std::fs::create_dir_all(folder).map_err(|error| MobileError::from_io(&error))?;
        let log = Self {
            folder: folder.to_owned(),
            scope,
            key: Zeroizing::new(*key),
            writer: Mutex::new(Writer {
                open: None,
                pending: Zeroizing::new(Vec::with_capacity(PENDING)),
                dropped: 0,
            }),
        };
        lock(&log.writer).open = log.resume();
        Ok(Arc::new(log))
    }

    fn resume(&self) -> Option<Open> {
        let path = self.scope.path(&self.folder, 0);
        let mut file = OpenOptions::new().read(true).write(true).open(path).ok()?;
        let end = file.metadata().ok()?.len();
        let header = read_header(&mut file)?;
        if header[8] != self.scope.tag() {
            return None;
        }
        let cipher = cipher_for(&self.key, &header[EPOCH]);
        let (mut length, mut frames) = (HEADER as u64, 0);
        while let Some((_, size)) = read_frame(
            &mut file,
            &cipher,
            &header,
            frames,
            end.saturating_sub(length),
        ) {
            length += size;
            frames += 1;
        }
        if frames == 0 && end > length {
            // Not one frame opens: another key wrote this file.
            return None;
        }
        // What follows the last good frame is half a write from before a crash.
        file.set_len(length).ok()?;
        file.seek(SeekFrom::Start(length)).ok()?;
        let mut created = [0; 8];
        created.copy_from_slice(&header[25..]);
        Some(Open {
            file,
            header,
            cipher,
            length,
            frames,
            created: u64::from_le_bytes(created),
        })
    }

    /// Move the files one place on and start an empty one.
    fn rotate(&self) -> Option<Open> {
        let path = |index| self.scope.path(&self.folder, index);
        let last = LOG_FILES_PER_SCOPE - 1;
        let _oldest = std::fs::remove_file(path(last));
        for index in (0..last).rev() {
            let _moved = std::fs::rename(path(index), path(index + 1));
        }
        let epoch: [u8; 16] = random_array(&OsRandom).ok()?;
        let created = now_unix();
        let header = [
            MAGIC.as_slice(),
            &[self.scope.tag()],
            &epoch,
            &created.to_le_bytes(),
        ]
        .concat();
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path(0))
            .ok()?;
        file.write_all(&header).ok()?;
        Some(Open {
            file,
            cipher: cipher_for(&self.key, &epoch),
            header,
            length: HEADER as u64,
            frames: 0,
            created,
        })
    }

    /// Add one record, which must not contain a line end. Too long a record is dropped.
    pub fn append(&self, record: &[u8]) {
        let mut writer = lock(&self.writer);
        if record.len() > MAX_RECORD || record.contains(&b'\n') {
            writer.dropped += 1;
            return;
        }
        if writer.pending.len() + record.len() + 1 > PENDING {
            self.seal(&mut writer);
        }
        writer.pending.extend_from_slice(record);
        writer.pending.push(b'\n');
    }

    /// Seal what is waiting and put it on disk.
    pub fn flush(&self) {
        let mut writer = lock(&self.writer);
        self.seal(&mut writer);
        if let Some(open) = &writer.open {
            let _synced = open.file.sync_data();
        }
    }

    /// Records lost to a missing key, a full disk or their own size.
    pub fn dropped(&self) -> u64 {
        lock(&self.writer).dropped
    }

    fn seal(&self, writer: &mut Writer) {
        if writer.pending.is_empty() {
            return;
        }
        let needed = (writer.pending.len() + FRAME_OVERHEAD) as u64;
        let fits = writer.open.as_ref().is_some_and(|open| {
            open.length + needed <= self.scope.limit() && open.created / DAY == now_unix() / DAY
        });
        if !fits {
            // Closed before it is renamed, as Windows wants it.
            writer.open = None;
            writer.open = self.rotate();
        }
        let Writer {
            open,
            pending,
            dropped,
        } = writer;
        let written = open
            .as_mut()
            .is_some_and(|open| open.write(pending).is_some());
        if !written {
            *dropped += pending.iter().filter(|byte| **byte == b'\n').count() as u64;
            // The next record looks at the disk again.
            *open = None;
        }
        zeroize::Zeroize::zeroize(&mut **pending);
    }

    /// Every readable record, the oldest first.
    pub fn read(&self) -> Vec<String> {
        self.flush();
        let mut records = Vec::new();
        for index in (0..LOG_FILES_PER_SCOPE).rev() {
            let Ok(mut file) = File::open(self.scope.path(&self.folder, index)) else {
                continue;
            };
            let end = file.metadata().map_or(0, |known| known.len());
            let Some(header) = read_header(&mut file) else {
                continue;
            };
            let cipher = cipher_for(&self.key, &header[EPOCH]);
            let (mut length, mut number) = (HEADER as u64, 0);
            while let Some((plain, size)) = read_frame(
                &mut file,
                &cipher,
                &header,
                number,
                end.saturating_sub(length),
            ) {
                length += size;
                number += 1;
                let text = String::from_utf8_lossy(&plain);
                records.extend(text.lines().map(str::to_owned));
            }
        }
        records
    }
}

impl Open {
    fn write(&mut self, plain: &[u8]) -> Option<()> {
        let nonce: [u8; NONCE] = random_array(&OsRandom).ok()?;
        let payload = Payload {
            msg: plain,
            aad: &associated(&self.header, self.frames),
        };
        let sealed = self
            .cipher
            .encrypt(Nonce::from_slice(&nonce), payload)
            .ok()?;
        let mut frame = Vec::with_capacity(sealed.len() + FRAME_OVERHEAD);
        let size = u32::try_from(NONCE + sealed.len()).ok()?;
        frame.extend_from_slice(&size.to_le_bytes());
        frame.extend_from_slice(&nonce);
        frame.extend_from_slice(&sealed);
        if self.file.write_all(&frame).is_err() {
            // Take half a frame away again, or every later one would be unreadable.
            let _cut = self.file.set_len(self.length);
            let _back = self.file.seek(SeekFrom::Start(self.length));
            return None;
        }
        self.length += frame.len() as u64;
        self.frames += 1;
        Some(())
    }
}

/// The only names a record can have.
const FIELDS: [&str; 36] = [
    "badge",
    "boundary",
    "bytes",
    "count",
    "dropped",
    "engine",
    "epoch",
    "error",
    "evidence_age_bucket",
    "format",
    "generation",
    "height",
    "ime",
    "job",
    "kind",
    "outbox",
    "outcome",
    "pages",
    "partial",
    "policy_version",
    "pool",
    "prefetch",
    "profile",
    "reason",
    "region",
    "revision",
    "revoked",
    "rtl",
    "scope",
    "session",
    "status",
    "surface",
    "trust_version",
    "trusted",
    "width",
    "zoom_milli",
];

/// A code: lower case, digits and joints. No name, path, address or sentence is one.
fn is_code(value: &str) -> bool {
    (1..=40).contains(&value.len())
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
        })
}

#[derive(Default)]
struct Fields(String);

impl Fields {
    fn put(&mut self, field: &Field, value: std::fmt::Arguments<'_>) {
        if FIELDS.binary_search(&field.name()).is_ok() {
            let _written = write!(self.0, ",\"{}\":{value}", field.name());
        }
    }
}

impl Visit for Fields {
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.put(field, format_args!("{value}"));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.put(field, format_args!("{value}"));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.put(field, format_args!("{value}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if is_code(value)
            && (field.name() != "format"
                || maktab_protocol::web::LocalFormat::ALL
                    .iter()
                    .any(|f| f.as_str() == value))
        {
            self.put(field, format_args!("\"{value}\""));
        }
    }

    /// Messages, errors and everything formatted end here.
    fn record_debug(&mut self, _field: &Field, _value: &dyn std::fmt::Debug) {}
}

struct SpanData {
    fields: Fields,
    started: Instant,
}

static SINK: RwLock<Option<Arc<EncryptedLog>>> = RwLock::new(None);

thread_local! {
    /// Set while this thread writes a record: what the writer itself reports is not recorded.
    static WRITING: Cell<bool> = const { Cell::new(false) };
}

fn emit(level: Level, name: &str, fields: &Fields, took: Option<u128>) {
    if WRITING.get() {
        return;
    }
    let sink = SINK
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let Some(log) = sink else { return };
    WRITING.set(true);
    let name = if name
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(&byte))
    {
        name
    } else {
        // `event src/file.rs:12`: the name of an event nobody gave a name.
        "event"
    };
    let mut record = format!(
        "{{\"t\":{},\"l\":\"{}\",\"n\":\"{name}\"{}",
        now_unix(),
        level.as_str().to_ascii_lowercase(),
        fields.0
    );
    if let Some(took) = took {
        let _written = write!(record, ",\"us\":{took}");
    }
    record.push('}');
    log.append(record.as_bytes());
    if level <= Level::WARN {
        log.flush();
    }
    WRITING.set(false);
}

struct FileLayer;

fn is_ours(metadata: &Metadata<'_>) -> bool {
    metadata.target().starts_with("maktab_") && *metadata.level() <= Level::INFO
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for FileLayer {
    fn enabled(&self, metadata: &Metadata<'_>, _context: Context<'_, S>) -> bool {
        is_ours(metadata)
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        Some(LevelFilter::INFO)
    }

    fn on_new_span(&self, attributes: &Attributes<'_>, id: &Id, context: Context<'_, S>) {
        if let Some(span) = context.span(id) {
            let mut fields = Fields::default();
            attributes.record(&mut fields);
            span.extensions_mut().insert(SpanData {
                fields,
                started: Instant::now(),
            });
        }
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, context: Context<'_, S>) {
        if let Some(span) = context.span(id) {
            if let Some(data) = span.extensions_mut().get_mut::<SpanData>() {
                values.record(&mut data.fields);
            }
        }
    }

    fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        emit(
            *event.metadata().level(),
            event.metadata().name(),
            &fields,
            None,
        );
    }

    fn on_close(&self, id: Id, context: Context<'_, S>) {
        let Some(span) = context.span(&id) else {
            return;
        };
        let data = span.extensions_mut().remove::<SpanData>();
        if let Some(data) = data {
            let took = data.started.elapsed().as_micros();
            emit(
                *span.metadata().level(),
                span.metadata().name(),
                &data.fields,
                Some(took),
            );
        }
    }
}

/// Send the records of this process to `log` from now on, or nowhere.
pub(crate) fn install(log: Option<Arc<EncryptedLog>>) {
    static SUBSCRIBER: Once = Once::new();
    SUBSCRIBER.call_once(|| {
        // Fails when a test has installed another one. Then that one gets the records.
        let subscriber = tracing_subscriber::registry().with(FileLayer);
        let _installed = tracing::subscriber::set_global_default(subscriber);
    });
    let old = {
        let mut sink = SINK
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::replace(&mut *sink, log)
    };
    if let Some(old) = old {
        old.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_field_list_is_sorted_and_codes_are_only_codes() {
        assert!(FIELDS.windows(2).all(|pair| pair[0] < pair[1]));
        for code in ["me-ksa", "budget_exceeded", "3"] {
            assert!(is_code(code));
        }
        for text in ["", "Ahmad", "a b", "a/b", "a.pdf", "سلام", "x@y"] {
            assert!(!is_code(text), "{text}");
        }
    }
}

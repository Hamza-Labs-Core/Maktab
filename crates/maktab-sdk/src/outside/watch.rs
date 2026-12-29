//! One shared document whose file other programs also write.
use super::{
    merge::{compare, content_digest, Hash, MergeDecision, MergePlan},
    settle::{FileSample, Settle, SettleConfig, Settled},
    OutsideNotice,
};
use maktab_collab::semantic::SemanticDoc;
use maktab_protocol::{collab::EntityId, DocumentId};
use sha2::{Digest as _, Sha256};
use std::collections::VecDeque;

/// How long a file may stay unreadable before people are told.
const TROUBLE_MS: u64 = 60_000;
/// How often in a row old content may come back before the file is paused.
const MAX_RETURNS: u32 = 4;
/// Versions of the file that are remembered. Half of them are the newest ones. The older they
/// are, the wider apart, and the first one always stays: a program may have read any of them.
const MAX_KNOWN: usize = 32;

/// The file as the operating system shows it.
pub trait FileSource {
    /// `None` when it isn't there.
    fn sample(&self) -> Option<FileSample>;
    /// `None` when it can't be read or is too large.
    fn read(&self) -> Option<Vec<u8>>;
}

/// What the app should do now.
#[derive(Debug)]
pub enum OutsideStep {
    Nothing,
    /// Apply the plan to the live document and call [`OutsideFile::applied`]. If the live
    /// document refuses it, do the same as for [`OutsideStep::Ask`].
    Merge(Box<MergePlan>),
    /// Save [`OutsideFile::copy`] beside the document, call [`OutsideFile::set_aside`] and ask.
    Ask(OutsideNotice),
    /// Tell people. Each of these comes once.
    Tell(OutsideNotice),
}

/// A version that was in the file before, with the ids of the live document.
struct Known {
    hash: Hash,
    content: Hash,
    doc: SemanticDoc,
}

/// A version of the file that was read and isn't in the live document yet.
struct Arrived {
    hash: Hash,
    content: Hash,
    bytes: Vec<u8>,
    doc: SemanticDoc,
    /// The same with the ids of the live document.
    version: Option<SemanticDoc>,
    kept: usize,
}

/// Follows one file. The app calls it from its own thread, with its own clock.
pub struct OutsideFile {
    doc_id: DocumentId,
    settle: Settle,
    new_id: Box<dyn FnMut() -> EntityId + Send>,
    /// The newest is last.
    known: VecDeque<Known>,
    /// What the file held when anyone last looked.
    last_seen: Option<Hash>,
    arrived: Option<Arrived>,
    trouble_since: Option<u64>,
    has_told: bool,
    returns: u32,
    paused: bool,
}

fn hash_of(bytes: &[u8]) -> Hash {
    Sha256::digest(bytes).into()
}

impl OutsideFile {
    /// `bytes` and `doc` are what the app itself wrote to the file. `new_id` gives random ids to
    /// what other programs add.
    pub fn new(
        doc_id: DocumentId,
        config: SettleConfig,
        file: &dyn FileSource,
        bytes: &[u8],
        doc: SemanticDoc,
        new_id: Box<dyn FnMut() -> EntityId + Send>,
    ) -> Self {
        let mut outside = Self {
            doc_id,
            settle: Settle::new(config, file.sample()),
            new_id,
            known: VecDeque::new(),
            last_seen: None,
            arrived: None,
            trouble_since: None,
            has_told: false,
            returns: 0,
            paused: false,
        };
        outside.saved(bytes, doc);
        outside
    }

    /// Look at the file. `parse` reads it with the app's engine, within its usual limits, and
    /// `live` is the document as it is now.
    pub fn poll(
        &mut self,
        now_ms: u64,
        file: &dyn FileSource,
        parse: &dyn Fn(&[u8]) -> Option<SemanticDoc>,
        live: &SemanticDoc,
    ) -> OutsideStep {
        if self.paused {
            return OutsideStep::Nothing;
        }
        if self.settle.observe(now_ms, file.sample()) == Settled::Ready {
            self.read(now_ms, file, parse);
            if self.returns >= MAX_RETURNS {
                self.paused = true;
                self.arrived = None;
                self.trace(OutsideNotice::Paused.as_str(), 0);
                return OutsideStep::Tell(OutsideNotice::Paused);
            }
        }
        let Some(arrived) = &mut self.arrived else {
            return self.trouble(now_ms);
        };
        let bases: Vec<&SemanticDoc> = self.known.iter().rev().map(|known| &known.doc).collect();
        let compared = compare(&bases, &arrived.doc, live, &mut *self.new_id);
        arrived.version = compared.version;
        match compared.decision {
            MergeDecision::Unchanged => {
                self.finish("unchanged");
                OutsideStep::Nothing
            }
            MergeDecision::Merge(plan) => {
                arrived.kept = plan.kept;
                OutsideStep::Merge(plan)
            }
            MergeDecision::KeepBothAndAsk(notice) => OutsideStep::Ask(notice),
        }
    }

    fn read(
        &mut self,
        now_ms: u64,
        file: &dyn FileSource,
        parse: &dyn Fn(&[u8]) -> Option<SemanticDoc>,
    ) {
        let before = file.sample();
        let Some(bytes) = file.read() else {
            // Someone holds it. The next look may do.
            self.trouble_since.get_or_insert(now_ms);
            return;
        };
        if file.sample() != before {
            return;
        }
        let hash = hash_of(&bytes);
        let came_back = self.last_seen != Some(hash);
        if self.known.iter().any(|known| known.hash == hash) {
            // The app's own save, or a program that wrote an old version again.
            self.returns += u32::from(came_back);
            self.arrived = None;
            self.calm(hash);
            return;
        }
        let parsed = if bytes.is_empty() {
            None
        } else {
            parse(&bytes)
        };
        let Some(doc) = parsed else {
            // Half a file, or not a document. While it is still being written, look again.
            self.trouble_since.get_or_insert(now_ms);
            if self.settle.is_unchanging(now_ms) {
                self.settle.handled();
            }
            return;
        };
        let content = content_digest(&doc);
        if !self.known.iter().any(|known| known.content == content) {
            self.returns = 0;
        } else if came_back {
            self.returns += 1;
        }
        self.calm(hash);
        self.arrived = Some(Arrived {
            hash,
            content,
            bytes,
            doc,
            version: None,
            kept: 0,
        });
    }

    /// The file could be read.
    fn calm(&mut self, hash: Hash) {
        self.last_seen = Some(hash);
        self.trouble_since = None;
        self.has_told = false;
        self.settle.handled();
    }

    fn trouble(&mut self, now_ms: u64) -> OutsideStep {
        let since = self.trouble_since.unwrap_or(now_ms);
        if self.has_told || now_ms.saturating_sub(since) < TROUBLE_MS {
            return OutsideStep::Nothing;
        }
        self.has_told = true;
        self.trace(OutsideNotice::Unreadable.as_str(), 0);
        OutsideStep::Tell(OutsideNotice::Unreadable)
    }

    fn remember(&mut self, version: Known) {
        self.known.retain(|known| known.content != version.content);
        self.known.push_back(version);
        if self.known.len() > MAX_KNOWN {
            let mut at = 0;
            self.known.retain(|_| {
                at += 1;
                at % 2 == 1 || at > MAX_KNOWN / 2
            });
        }
    }

    fn finish(&mut self, outcome: &'static str) {
        let Some(arrived) = self.arrived.take() else {
            return;
        };
        if let Some(doc) = arrived.version {
            self.remember(Known {
                hash: arrived.hash,
                content: arrived.content,
                doc,
            });
        }
        self.trace(outcome, arrived.kept);
    }

    /// The version of the other program, until it is merged or set aside. Keep it as a copy
    /// when it isn't merged, and also when [`MergePlan::kept`] isn't zero.
    pub fn copy(&self) -> Option<&[u8]> {
        self.arrived.as_ref().map(|arrived| &*arrived.bytes)
    }

    /// The last plan is in the live document now.
    pub fn applied(&mut self) {
        self.finish("merged");
    }

    /// The outside version was kept as a copy. The live document stays as it is, and may be
    /// written back.
    pub fn set_aside(&mut self) {
        self.finish("set_aside");
    }

    /// Whether the app may write the file now.
    pub fn can_write(&self, now_ms: u64) -> bool {
        !self.paused && self.arrived.is_none() && self.settle.is_quiet(now_ms)
    }

    /// The app wrote the file itself. Its own save never comes back as a change.
    pub fn saved(&mut self, bytes: &[u8], doc: SemanticDoc) {
        let hash = hash_of(bytes);
        self.last_seen = Some(hash);
        self.remember(Known {
            hash,
            content: content_digest(&doc),
            doc,
        });
    }

    pub const fn is_paused(&self) -> bool {
        self.paused
    }

    /// A person wants changes from other programs again.
    pub fn resume(&mut self, now_ms: u64) {
        self.paused = false;
        self.returns = 0;
        self.settle.look_again(now_ms);
    }

    fn trace(&self, outcome: &'static str, kept: usize) {
        tracing::info!(
            name: "outside.file.merge",
            doc_id = self.doc_id.0.as_u128(),
            outcome,
            kept = kept as u64,
            "outside change"
        );
    }
}

/// A file on this computer.
#[cfg(not(target_arch = "wasm32"))]
pub struct LocalFile {
    path: std::path::PathBuf,
    max_bytes: u64,
}

#[cfg(not(target_arch = "wasm32"))]
impl LocalFile {
    pub fn new(path: impl Into<std::path::PathBuf>, max_bytes: u64) -> Self {
        Self {
            path: path.into(),
            max_bytes,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl FileSource for LocalFile {
    fn sample(&self) -> Option<FileSample> {
        let about = std::fs::metadata(&self.path).ok()?;
        let modified = about.modified().ok()?;
        let modified = modified.duration_since(std::time::UNIX_EPOCH);
        about.is_file().then(|| FileSample {
            size: about.len(),
            modified_ms: modified.unwrap_or_default().as_millis() as u64,
            can_open: std::fs::File::open(&self.path).is_ok(),
        })
    }

    fn read(&self) -> Option<Vec<u8>> {
        use std::io::Read as _;
        let mut bytes = Vec::new();
        let file = std::fs::File::open(&self.path).ok()?;
        file.take(self.max_bytes + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 <= self.max_bytes).then_some(bytes)
    }
}

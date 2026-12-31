//! A folder on this computer that follows a folder in Drive, in both directions.
//!
//! One [`Folder::pass`] reads what changed in Drive since the last one, brings it here,
//! and then sends what changed here. The host supplies the connection ([`Remote`]), the
//! clock and the lease, and decides when to run the next pass.
//!
//! What it holds to:
//! - Nothing is overwritten unseen. An upload names the revision it replaces, and Drive
//!   refuses it when there is a newer one. When both sides changed a file, the one of this
//!   computer is kept next to it under a name made from its contents, so that a pass that
//!   was cut short makes the same copy again and not a second one.
//! - A download is written to a hidden file beside its place, checked and only then
//!   renamed into it. A reader sees the old file or the new one.
//! - An edit wins over a deletion, on either side.
//! - A folder that is not there, for example on a drive that is not connected, is an
//!   error. It never counts as everything having been deleted. Whose folder it is is
//!   looked at again after every look at a file, and before anything is noted, deleted or
//!   sent because of it.
//! - What was in the place of a download is only deleted when it is known to be safe. If it
//!   cannot be read it stays, and [`Phase::Attention`] says so until it can.
//!
//! Links, empty folders and the lock files of editors are left alone. Diagnostics have
//! sizes, counts and fixed codes: never a name, a path or contents.

use super::{random, Error, Fence, Mirror, Result};
use maktab_protocol::{
    drive::{ItemId, DEFAULT_MAX_UPLOAD_BYTES},
    OperationId,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;

/// SHA-256 of the contents of a file.
pub type Digest = [u8; 32];

/// The file that says whose folder this is.
const MARKER: &str = ".maktab-sync";
/// What the names of our own hidden files begin with.
const HIDDEN: &str = ".maktab-";
const PART: &str = ".part";
/// How often a long transfer says that this process still holds the lease.
const BEAT_MS: i64 = 5000;
/// A file that changed so recently can change again without its time showing it.
const FRESH: Duration = Duration::from_secs(2);
const ROUNDS: usize = 3;
const BOOK: &[u8] = b"folder-v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteFile {
    pub item: ItemId,
    /// From the folder that is followed, with `/` between the names.
    pub path: String,
    /// Goes up with every change of the file, a new name included.
    pub revision: u64,
    pub size: u64,
    pub digest: Digest,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// New, changed, renamed or moved.
    File(RemoteFile),
    Gone(ItemId),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub changes: Vec<Change>,
    /// Where to go on from.
    pub cursor: String,
    pub more: bool,
}
pub struct Upload<'a> {
    /// Stays the same when an upload is repeated because its answer never came.
    pub op: OperationId,
    pub path: &'a str,
    /// The item and the revision this replaces. `None` for a new file.
    pub over: Option<(ItemId, u64)>,
    pub digest: Digest,
    pub body: &'a [u8],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stored {
    pub item: ItemId,
    pub revision: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoteError {
    /// There is a newer revision, or already a file with this name.
    Conflict,
    Denied,
    /// Too large, or no room left.
    Limit,
    Offline,
    /// The host asked to stop.
    Stopped,
    Failed,
}

/// The connection to Drive, which the host supplies. A call may block.
pub trait Remote {
    /// What changed after `after`, oldest first, or everything there is for `None`. When a
    /// folder moves, every file in it has changed.
    fn changes(&mut self, after: Option<&str>) -> std::result::Result<Page, RemoteError>;
    /// Write exactly this revision. Stop when a write fails.
    fn download(
        &mut self,
        item: ItemId,
        revision: u64,
        into: &mut dyn Write,
    ) -> std::result::Result<(), RemoteError>;
    /// Store under the condition in [`Upload::over`], and only once for each operation.
    /// Call `alive` every few seconds, and give up when it says no. Answer `Denied` or
    /// `Limit` before sending when that is known, because every pass asks again.
    fn upload(
        &mut self,
        upload: &Upload<'_>,
        alive: &mut dyn FnMut() -> bool,
    ) -> std::result::Result<Stored, RemoteError>;
    /// Move to the trash of Drive, if this is still the revision there.
    fn remove(
        &mut self,
        op: OperationId,
        item: ItemId,
        revision: u64,
    ) -> std::result::Result<(), RemoteError>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub uploaded: u64,
    pub downloaded: u64,
    /// Files deleted on one side because they were on the other.
    pub removed: u64,
    /// Files kept as a copy because both sides had changed them.
    pub conflicts: u64,
    /// In use or not readable now. The next pass tries again.
    pub waiting: u64,
    /// Not possible without somebody: no permission, too large, or a name that cannot be.
    pub blocked: u64,
    /// What Drive has for a paused folder.
    pub paused: u64,
    /// Why the pass ended before its end.
    pub stopped: Option<RemoteError>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Locked,
    Paused,
    Syncing,
    Offline,
    /// Somebody has to look at it.
    Attention,
    Pending,
    UpToDate,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub phase: Phase,
    /// The last pass that ended.
    pub last: Option<Report>,
    /// What Drive has and this computer does not have yet.
    pub incoming: u64,
    /// The paused folders. The empty path is all of it.
    pub paused: Vec<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Book {
    id: Option<[u8; 16]>,
    cursor: Option<String>,
    paused: BTreeSet<String>,
    last: Option<Report>,
    /// The lease of the pass that runs, or ran when the process ended.
    running: Option<i64>,
}
impl Book {
    fn pauses(&self, path: &str) -> bool {
        self.paused.iter().any(|folder| covers(folder, path))
    }
}
#[derive(Clone, Serialize, Deserialize)]
enum Want {
    File(RemoteFile),
    Gone,
}
#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    path: String,
    item: Option<ItemId>,
    revision: u64,
    /// The contents that both sides had last.
    base: Option<Digest>,
    /// Size and time of the file with these contents. No time: look inside.
    size: u64,
    modified: u64,
    /// What Drive has that is not here yet.
    want: Option<Want>,
    /// An upload whose answer has not come.
    sent: Option<(OperationId, Digest)>,
}
impl Entry {
    fn new(path: String) -> Self {
        Self {
            path,
            item: None,
            revision: 0,
            base: None,
            size: 0,
            modified: 0,
            want: None,
            sent: None,
        }
    }
    /// Whether the file with this path is the one of this entry.
    fn is_here(&self) -> bool {
        self.base.is_some() || self.item.is_none()
    }
    fn agree(&mut self, item: ItemId, revision: u64, digest: Digest, seen: Seen) {
        self.item = Some(item);
        self.revision = revision;
        self.base = Some(digest);
        (self.size, self.modified) = (seen.size, seen.settled());
        self.want = None;
        self.sent = None;
    }
}

/// Whether this file has followed a folder before. The tables come with the first note.
fn has_tables(db: &Connection) -> Result<bool> {
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    Ok(version >= 2)
}

impl Mirror {
    fn folder_book(&self) -> Result<Book> {
        if !has_tables(&self.db)? {
            return Ok(Book::default());
        }
        let sealed: Option<Vec<u8>> = self
            .db
            .query_row("SELECT body FROM folder WHERE id=1", [], |r| r.get(0))
            .optional()?;
        let Some(sealed) = sealed else {
            return Ok(Book::default());
        };
        serde_json::from_slice(&self.cipher.open(BOOK, &sealed)?).map_err(|_| Error::Recovery)
    }
    fn folder_entries(&self) -> Result<BTreeMap<i64, Entry>> {
        if !has_tables(&self.db)? {
            return Ok(BTreeMap::new());
        }
        let mut query = self.db.prepare("SELECT id,body FROM entry")?;
        let rows = query.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        let mut entries = BTreeMap::new();
        for row in rows {
            let (id, sealed) = row?;
            let body = self.cipher.open(&entry_label(id), &sealed)?;
            entries.insert(
                id,
                serde_json::from_slice(&body).map_err(|_| Error::Recovery)?,
            );
        }
        Ok(entries)
    }
    /// The book and the entries of `rows`, in one step. A row without an entry is deleted.
    fn folder_save(
        &mut self,
        f: Fence,
        now: i64,
        book: &Book,
        rows: &[(i64, Option<&Entry>)],
    ) -> Result<()> {
        let (tx, cipher) = self.fenced(f, now)?;
        if !has_tables(&tx)? {
            tx.execute_batch(include_str!("../../migrations/002_folder.sql"))?;
        }
        let body = serde_json::to_vec(book).map_err(|_| Error::Storage)?;
        tx.execute(
            "INSERT INTO folder VALUES(1,?) ON CONFLICT(id) DO UPDATE SET body=excluded.body",
            [cipher.seal(BOOK, &body)?],
        )?;
        for (id, entry) in rows {
            if let Some(entry) = entry {
                let body = serde_json::to_vec(entry).map_err(|_| Error::Storage)?;
                tx.execute(
                    "INSERT INTO entry VALUES(?,?) ON CONFLICT(id) DO UPDATE SET body=excluded.body",
                    params![id, cipher.seal(&entry_label(*id), &body)?],
                )?;
            } else {
                tx.execute("DELETE FROM entry WHERE id=?", [id])?;
            }
        }
        Ok(tx.commit()?)
    }
}
fn entry_label(id: i64) -> Vec<u8> {
    [b"entry".as_slice(), &id.to_le_bytes()].concat()
}

/// Where the folder is, and what a kept copy is called.
pub struct Folder {
    root: PathBuf,
    copy: String,
}
impl Folder {
    /// `copy` goes into the name of the file that is kept when both sides changed it, in the
    /// language of the person: "conflict copy" gives `Plan (conflict copy 1a2b3c4d).docx`.
    pub fn new(root: impl Into<PathBuf>, copy: impl Into<String>) -> Self {
        Self {
            root: root.into(),
            copy: copy.into(),
        }
    }

    /// Bring both sides together. `clock` gives trusted Unix milliseconds. `stop` is asked
    /// between files and during transfers; what was done until then stays done.
    ///
    /// An error is about this computer. What went wrong with Drive is in [`Report::stopped`].
    pub fn pass(
        &self,
        db: &mut Mirror,
        f: Fence,
        remote: &mut dyn Remote,
        clock: &dyn Fn() -> i64,
        stop: &dyn Fn() -> bool,
    ) -> Result<Report> {
        let start = Instant::now();
        db.renew(f, clock())?;
        let mut book = db.folder_book()?;
        let entries = db.folder_entries()?;
        self.claim(&mut book, entries.is_empty())?;
        book.running = Some(f.0);
        let mut run = Run {
            folder: self,
            db,
            f,
            remote,
            clock,
            stop,
            book,
            next: entries.keys().next_back().map_or(1, |id| id + 1),
            entries: BTreeMap::new(),
            items: HashMap::new(),
            paths: HashMap::new(),
            report: Report::default(),
        };
        for (row, entry) in entries {
            run.put(row, entry);
        }
        run.save(&[])?;
        let ended = match run.all() {
            Ok(()) => Ok(()),
            Err(Halt::Remote(error)) => {
                run.report.stopped = Some(error);
                Ok(())
            }
            Err(Halt::Local(error)) => {
                run.report.stopped = Some(RemoteError::Failed);
                Err(error)
            }
        };
        run.book.running = None;
        run.book.last = Some(run.report);
        let saved = run.save(&[]);
        let report = run.report;
        let (outcome, code) = match (&ended, report.stopped) {
            (Err(_), _) => ("failed", "storage"),
            (_, Some(error)) => coded(error),
            _ => ("ok", "none"),
        };
        tracing::info!(name:"folder.pass",outcome,code,uploaded=report.uploaded,
            downloaded=report.downloaded,removed=report.removed,conflicts=report.conflicts,
            waiting=report.waiting,blocked=report.blocked,paused=report.paused,
            duration_ms=start.elapsed().as_millis() as u64);
        ended?;
        saved?;
        Ok(report)
    }

    /// Leave a folder as it is on both sides, until [`Folder::resume`]. The empty path is
    /// everything. What Drive reports meanwhile is remembered.
    pub fn pause(&self, db: &mut Mirror, f: Fence, path: &str, now: i64) -> Result<()> {
        if !(path.is_empty() || usable(path)) {
            return Err(Error::Conflict);
        }
        let mut book = db.folder_book()?;
        book.paused.insert(path.into());
        db.folder_save(f, now, &book, &[])?;
        tracing::info!(name:"folder.pause",outcome="ok",paused=book.paused.len() as u64);
        Ok(())
    }
    pub fn resume(&self, db: &mut Mirror, f: Fence, path: &str, now: i64) -> Result<()> {
        let mut book = db.folder_book()?;
        book.paused.remove(path);
        db.folder_save(f, now, &book, &[])?;
        tracing::info!(name:"folder.resume",outcome="ok",paused=book.paused.len() as u64);
        Ok(())
    }

    /// Forget what is known and compare everything again in the next pass. Files with the
    /// same contents are recognised, others are kept on both sides. This is also how to go
    /// on when the folder was replaced by another one.
    pub fn start_over(&self, db: &mut Mirror, f: Fence, now: i64) -> Result<()> {
        let rows: Vec<i64> = db.folder_entries()?.into_keys().collect();
        let rows: Vec<_> = rows.into_iter().map(|row| (row, None)).collect();
        let book = Book {
            paused: db.folder_book()?.paused,
            ..Book::default()
        };
        db.folder_save(f, now, &book, &rows)
    }

    /// Works on another connection too, while a pass runs.
    pub fn status(&self, db: &Mirror, now: i64) -> Result<Status> {
        if db.grant.check(now).is_err() {
            return Ok(Status {
                phase: Phase::Locked,
                last: None,
                incoming: 0,
                paused: Vec::new(),
            });
        }
        let book = db.folder_book()?;
        let incoming = db
            .folder_entries()?
            .values()
            .filter(|entry| entry.want.is_some() && !book.pauses(&entry.path))
            .count() as u64;
        let runs = match book.running {
            Some(fence) => db.db.query_row(
                "SELECT count(*) FROM lease WHERE fence=? AND expires>?",
                [fence, now],
                |r| r.get::<_, i64>(0),
            )?,
            None => 0,
        };
        let phase = match book.last {
            _ if runs > 0 => Phase::Syncing,
            _ if book.paused.contains("") => Phase::Paused,
            None => Phase::Pending,
            Some(last) => match last.stopped {
                Some(RemoteError::Offline) => Phase::Offline,
                Some(RemoteError::Stopped) => Phase::Pending,
                Some(_) => Phase::Attention,
                None if last.blocked > 0 => Phase::Attention,
                None if last.waiting > 0 || incoming > 0 => Phase::Pending,
                None => Phase::UpToDate,
            },
        };
        Ok(Status {
            phase,
            last: book.last,
            incoming,
            paused: book.paused.into_iter().collect(),
        })
    }

    /// Make sure that this is the folder the entries are about.
    fn claim(&self, book: &mut Book, empty: bool) -> Result<()> {
        if book.id.is_some() {
            return self.is_ours(book);
        }
        if !empty || !self.root.is_dir() {
            return Err(Error::Recovery);
        }
        let id = random::<16>()?;
        let write = || -> io::Result<()> {
            let mut part = part_in(&self.root)?;
            part.write_all(hex(&id).as_bytes())?;
            part.as_file().sync_all()?;
            part.persist(self.root.join(MARKER))
                .map_err(|error| error.error)?;
            Ok(())
        };
        write().map_err(|_| Error::Storage)?;
        book.id = Some(id);
        Ok(())
    }
    fn is_ours(&self, book: &Book) -> Result<()> {
        let id = book.id.ok_or(Error::Recovery)?;
        let found = fs::read(self.root.join(MARKER)).map_err(|_| Error::Recovery)?;
        if found == hex(&id).as_bytes() {
            Ok(())
        } else {
            Err(Error::Recovery)
        }
    }

    fn at(&self, path: &str) -> PathBuf {
        path.split('/')
            .fold(self.root.clone(), |at, name| at.join(name))
    }

    /// Whether the folders of a file are there, and are folders of ours and not links that
    /// lead somewhere else. `make` the missing ones.
    fn parents(&self, path: &str, make: bool) -> io::Result<bool> {
        let mut at = self.root.clone();
        let mut names: Vec<&str> = path.split('/').collect();
        names.pop();
        for name in names {
            at.push(name);
            match fs::symlink_metadata(&at) {
                Ok(about) if about.is_dir() => {}
                Ok(_) => return Err(io::ErrorKind::InvalidInput.into()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    if !make {
                        return Ok(false);
                    }
                    fs::create_dir(&at)?;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(true)
    }

    /// Keep the contents of `from`, which are `mine`, next to `path`. Whether there is a new
    /// file now; `None` when every name is taken by something else.
    fn set_aside(&self, from: &Path, path: &str, mine: Digest) -> io::Result<Option<bool>> {
        for digits in [8, 16, 64] {
            let copy = self.at(&sibling(path, &self.copy, &hex(&mine)[..digits]));
            match contents(&copy)? {
                Some(there) if there == mine => return Ok(Some(false)),
                Some(_) => continue,
                None => {}
            }
            return if duplicate(from, &copy)? == mine {
                Ok(Some(true))
            } else {
                Err(io::Error::other("changed"))
            };
        }
        Ok(None)
    }
}

enum Halt {
    Local(Error),
    Remote(RemoteError),
}
impl From<Error> for Halt {
    fn from(error: Error) -> Self {
        Self::Local(error)
    }
}
impl From<RemoteError> for Halt {
    fn from(error: RemoteError) -> Self {
        Self::Remote(error)
    }
}
type Step<T> = std::result::Result<T, Halt>;

/// What became of one file.
enum Fate {
    Done,
    Paused,
    Waiting,
    Blocked,
}
/// A file that cannot be read or written now has to wait. It does not end the pass.
macro_rules! local {
    ($work:expr) => {
        match $work {
            Ok(done) => done,
            Err(_) => return Ok(Fate::Waiting),
        }
    };
}

struct Run<'a> {
    folder: &'a Folder,
    db: &'a mut Mirror,
    f: Fence,
    remote: &'a mut dyn Remote,
    clock: &'a dyn Fn() -> i64,
    stop: &'a dyn Fn() -> bool,
    book: Book,
    next: i64,
    entries: BTreeMap<i64, Entry>,
    items: HashMap<ItemId, i64>,
    /// The entries that are here, by path without regard to capitals.
    paths: HashMap<String, i64>,
    report: Report,
}
impl Run<'_> {
    fn all(&mut self) -> Step<()> {
        if self.book.paused.contains("") {
            return Ok(());
        }
        for _ in 0..ROUNDS {
            (self.report.waiting, self.report.blocked, self.report.paused) = (0, 0, 0);
            self.pull()?;
            self.settle()?;
            if !self.push()? {
                return Ok(());
            }
        }
        // Drive refused something and does not say what is newer yet.
        self.report.waiting += 1;
        Ok(())
    }

    fn put(&mut self, row: i64, entry: Entry) {
        self.forget(row);
        if let Some(item) = entry.item {
            self.items.insert(item, row);
        }
        if entry.is_here() {
            self.paths.insert(fold(&entry.path), row);
        }
        self.entries.insert(row, entry);
    }
    fn forget(&mut self, row: i64) {
        let Some(old) = self.entries.remove(&row) else {
            return;
        };
        if let Some(item) = old.item {
            self.items.remove(&item);
        }
        let path = fold(&old.path);
        if self.paths.get(&path) == Some(&row) {
            self.paths.remove(&path);
        }
    }
    fn fresh(&mut self) -> i64 {
        self.next += 1;
        self.next - 1
    }
    fn save(&mut self, rows: &[i64]) -> Result<()> {
        let rows: Vec<_> = rows
            .iter()
            .map(|row| (*row, self.entries.get(row)))
            .collect();
        self.db
            .folder_save(self.f, (self.clock)(), &self.book, &rows)
    }
    fn keep(&mut self, row: i64, entry: Entry) -> Step<()> {
        self.put(row, entry);
        Ok(self.save(&[row])?)
    }
    /// Before each file: go on only while this process holds the lease.
    fn hold(&mut self) -> Step<()> {
        if (self.stop)() {
            return Err(RemoteError::Stopped.into());
        }
        Ok(self.db.renew(self.f, (self.clock)())?)
    }
    /// After a look at a file: whether that was still our folder. Another one can have come
    /// in its place while the pass ran, an empty one for example when a drive went away, and
    /// what is not in that one was not deleted.
    fn ours(&self) -> Step<()> {
        Ok(self.folder.is_ours(&self.book)?)
    }

    /// Note everything Drive reports, with the place in the feed, in one step. After that
    /// nothing is lost if the pass ends early.
    fn pull(&mut self) -> Step<()> {
        loop {
            self.hold()?;
            let page = self.remote.changes(self.book.cursor.as_deref())?;
            if page.more && self.book.cursor.as_ref() == Some(&page.cursor) {
                return Err(RemoteError::Failed.into());
            }
            let rows: Vec<i64> = page
                .changes
                .into_iter()
                .filter_map(|change| self.note(change))
                .collect();
            self.book.cursor = Some(page.cursor);
            self.save(&rows)?;
            if !page.more {
                return Ok(());
            }
        }
    }
    fn note(&mut self, change: Change) -> Option<i64> {
        let file = match change {
            Change::File(file) => file,
            Change::Gone(item) => {
                let row = *self.items.get(&item)?;
                self.entries.get_mut(&row)?.want = Some(Want::Gone);
                return Some(row);
            }
        };
        if ignored(file.path.rsplit('/').next().unwrap_or_default()) {
            return None;
        }
        // A new file of ours, whose upload was not answered or was refused.
        let unnamed = self.paths.get(&fold(&file.path)).copied().filter(|row| {
            let entry = &self.entries[row];
            entry.item.is_none() && entry.path == file.path
        });
        let row = match self.items.get(&file.item).copied().or(unnamed) {
            Some(row) => row,
            None => self.fresh(),
        };
        let mut entry = match self.entries.get(&row) {
            Some(entry) => entry.clone(),
            None => Entry::new(file.path.clone()),
        };
        entry.item = Some(file.item);
        if entry.base.is_none() {
            entry.path.clone_from(&file.path);
        } else if file.revision <= entry.revision {
            return None;
        }
        entry.want = Some(Want::File(file));
        self.put(row, entry);
        Some(row)
    }

    /// Bring here what Drive has. A name can be in use until another file has moved away.
    fn settle(&mut self) -> Step<()> {
        let mut queue: Vec<i64> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.want.is_some())
            .map(|(row, _)| *row)
            .collect();
        while !queue.is_empty() {
            let mut blocked = Vec::new();
            for row in &queue {
                self.hold()?;
                match self.bring(*row)? {
                    Fate::Done => {}
                    Fate::Paused => self.report.paused += 1,
                    Fate::Waiting => self.report.waiting += 1,
                    Fate::Blocked => blocked.push(*row),
                }
            }
            if blocked.len() == queue.len() {
                self.report.blocked += blocked.len() as u64;
                break;
            }
            queue = blocked;
        }
        Ok(())
    }
    fn bring(&mut self, row: i64) -> Step<Fate> {
        self.ours()?;
        let entry = self.entries[&row].clone();
        match entry.want.clone() {
            None => Ok(Fate::Done),
            Some(_) if self.book.pauses(&entry.path) => Ok(Fate::Paused),
            Some(Want::Gone) => self.vanish(row, entry),
            Some(Want::File(file)) if self.book.pauses(&file.path) => Ok(Fate::Paused),
            Some(Want::File(file)) => self.arrive(row, entry, file),
        }
    }

    /// It was deleted in Drive. If it was edited here since, it stays, as a new file.
    fn vanish(&mut self, row: i64, entry: Entry) -> Step<Fate> {
        let gone = match entry.base {
            None => Gone::Before,
            Some(_) if !local!(self.folder.parents(&entry.path, false)) => Gone::Before,
            Some(base) => local!(take_away(&self.folder.at(&entry.path), base)),
        };
        self.ours()?;
        if matches!(gone, Gone::Changed) {
            self.keep(row, Entry::new(entry.path))?;
        } else {
            self.report.removed += u64::from(matches!(gone, Gone::Now));
            self.forget(row);
            self.save(&[row])?;
        }
        Ok(Fate::Done)
    }

    fn arrive(&mut self, row: i64, mut entry: Entry, file: RemoteFile) -> Step<Fate> {
        let taken = self.paths.get(&fold(&file.path));
        if !usable(&file.path) || taken.is_some_and(|other| *other != row) {
            return Ok(Fate::Blocked);
        }
        local!(self.folder.parents(&file.path, true));
        let target = self.folder.at(&file.path);
        if entry.base.is_some() && entry.path != file.path {
            if !local!(self.follow(&entry, &file)) {
                return Ok(Fate::Blocked);
            }
            entry.path.clone_from(&file.path);
            self.keep(row, entry.clone())?;
        }
        let here = local!(contents(&target));
        self.ours()?;
        if here == Some(file.digest) {
            let seen = local!(Seen::of(&target));
            entry.agree(file.item, file.revision, file.digest, seen);
            self.keep(row, entry)?;
            return Ok(Fate::Done);
        }
        let mine = here.filter(|digest| Some(*digest) != entry.base);
        if let Some(mine) = mine {
            if entry.sent.is_some_and(|(_, digest)| digest == file.digest) {
                // Our own upload, whose answer did not come. The file has changed since,
                // and that is sent next.
                entry.agree(file.item, file.revision, file.digest, Seen::default());
                self.keep(row, entry)?;
                return Ok(Fate::Done);
            }
            match local!(self.folder.set_aside(&target, &file.path, mine)) {
                None => return Ok(Fate::Blocked),
                Some(new) => self.kept(new),
            }
        }
        self.fetch(row, entry, &file, here)
    }

    /// The file has another name in Drive now. Give it that name here, with whatever is in
    /// it. `false` when the name cannot be used.
    fn follow(&mut self, entry: &Entry, file: &RemoteFile) -> io::Result<bool> {
        let (from, to) = (self.folder.at(&entry.path), self.folder.at(&file.path));
        if !self.folder.parents(&entry.path, false)? {
            return Ok(true);
        }
        let Some(mine) = contents(&from)? else {
            return Ok(true);
        };
        if fold(&entry.path) == fold(&file.path) {
            // Only capitals. Where they matter, both names can be in use.
            if are_two(&from, &to)? {
                return Ok(false);
            }
            fs::rename(from, to)?;
            return Ok(true);
        }
        if let Some(other) = contents(&to)? {
            if other != mine && other != file.digest {
                match self.folder.set_aside(&to, &file.path, other)? {
                    None => return Ok(false),
                    Some(new) => self.kept(new),
                }
            }
            if matches!(take_away(&to, other)?, Gone::Changed) {
                return Err(io::Error::other("changed"));
            }
        }
        let copied = duplicate(&from, &to)?;
        // If it was edited in this moment it stays under the old name as well.
        take_away(&from, copied)?;
        Ok(true)
    }

    fn kept(&mut self, new: bool) {
        if new {
            self.report.conflicts += 1;
            tracing::warn!(name:"folder.conflict",outcome="ok",code="conflict");
        }
    }

    /// Download and put in place. `here` is what is in that place, already safe.
    fn fetch(
        &mut self,
        row: i64,
        mut entry: Entry,
        file: &RemoteFile,
        here: Option<Digest>,
    ) -> Step<Fate> {
        let start = Instant::now();
        let target = self.folder.at(&file.path);
        let mut part = local!(part_in(target.parent().unwrap_or(&self.folder.root)));
        let (result, whole, fault) = {
            let mut alive = beat(self.db, self.f, self.clock, self.stop);
            let mut meter = Meter {
                into: part.as_file_mut(),
                hash: Sha256::new(),
                left: file.size,
                alive: &mut alive,
                fault: None,
            };
            let result = self.remote.download(file.item, file.revision, &mut meter);
            let digest: Digest = meter.hash.finalize().into();
            (
                result,
                meter.left == 0 && digest == file.digest,
                meter.fault,
            )
        };
        let fate = match (fault, result) {
            (Some(Fault::Stopped), _) => Err(RemoteError::Stopped),
            (Some(Fault::Disk), _) => Ok(Fate::Waiting),
            (Some(Fault::TooLong), _) => Ok(Fate::Blocked),
            // There is a newer one, which the feed will have.
            (None, Err(RemoteError::Conflict)) => Ok(Fate::Waiting),
            (None, Err(RemoteError::Denied | RemoteError::Limit)) => Ok(Fate::Blocked),
            (None, Err(error)) => Err(error),
            (None, Ok(())) if whole => Ok(Fate::Done),
            (None, Ok(())) => Ok(Fate::Blocked),
        };
        let (outcome, code) = match (&fate, &result) {
            (Ok(Fate::Done), _) => ("written", "none"),
            (Ok(Fate::Waiting), Ok(())) => ("failed", "storage"),
            (Err(error), _) | (_, Err(error)) => coded(*error),
            _ => ("rejected", "damaged"),
        };
        tracing::info!(name:"folder.download",outcome,code,byte_len=file.size,
            revision=file.revision,duration_ms=start.elapsed().as_millis() as u64);
        match fate? {
            Fate::Done => {}
            other => return Ok(other),
        }
        local!(part.as_file().sync_all());
        let old = local!(swap(part, &target, here));
        if let (Some(old), Some(before)) = (old, here) {
            // It can have been written to between the check and the rename. If that cannot
            // be seen now, `push` finds it again and says so.
            self.release(&old, &file.path, before);
        }
        self.ours()?;
        // If it was changed already, the time says to look inside.
        let seen = Seen::of(&target).unwrap_or_default();
        entry.path.clone_from(&file.path);
        entry.agree(file.item, file.revision, file.digest, seen);
        self.keep(row, entry)?;
        self.report.downloaded += 1;
        Ok(Fate::Done)
    }

    /// Delete the second name of a file that was replaced, once its contents are the ones
    /// `noted` or are kept next to `path`. `false` while neither is sure.
    fn release(&mut self, old: &Path, path: &str, noted: Digest) -> bool {
        let safe = match contents(old) {
            Ok(None) => return true,
            Ok(Some(found)) if found == noted => true,
            Ok(Some(_)) if path.is_empty() => false,
            Ok(Some(late)) => match self.folder.set_aside(old, path, late) {
                Ok(Some(new)) => {
                    self.kept(new);
                    true
                }
                _ => false,
            },
            Err(_) => false,
        };
        safe && fs::remove_file(old).is_ok()
    }
    /// What is here, after the second names that an earlier look could not settle.
    fn look(&mut self) -> Step<Scan> {
        let scan = self.scan()?;
        self.ours()?;
        if scan.old.is_empty() {
            return Ok(scan);
        }
        let mut held = 0;
        for (old, noted) in &scan.old {
            // The file it was the second name of.
            let of = self.entries.values().find(|entry| {
                hidden(&self.folder.at(&entry.path), noted).is_ok_and(|name| name == *old)
            });
            let path = of.map(|entry| entry.path.clone()).unwrap_or_default();
            held += u64::from(!self.release(old, &path, *noted));
        }
        // With the copies that were made now.
        let mut scan = self.scan()?;
        self.ours()?;
        scan.odd += held;
        Ok(scan)
    }

    /// Send what changed here. Whether Drive refused something because it has news.
    fn push(&mut self) -> Step<bool> {
        let scan = self.look()?;
        self.report.blocked += scan.odd;
        self.report.waiting += scan.late;
        let wanted: HashSet<String> = self
            .entries
            .values()
            .filter_map(|entry| match &entry.want {
                Some(Want::File(file)) => Some(fold(&file.path)),
                _ => None,
            })
            .collect();
        let mut again = false;
        for (path, seen) in &scan.files {
            let row = self.paths.get(&fold(path)).copied();
            let entry = match row {
                Some(row) => {
                    let mut entry = self.entries[&row].clone();
                    if entry.path != *path {
                        if scan.files.contains_key(&entry.path) {
                            self.report.blocked += 1;
                            continue;
                        }
                        entry.path.clone_from(path);
                        self.put(row, entry.clone());
                    }
                    entry
                }
                None if wanted.contains(&fold(path)) => continue,
                None => Entry::new(path.clone()),
            };
            if entry.want.is_some()
                || entry.base.is_some() && seen.modified != 0 && entry.stamp() == *seen
            {
                continue;
            }
            self.hold()?;
            let row = match row {
                Some(row) => row,
                None => self.fresh(),
            };
            match self.send(row, entry) {
                Ok(Fate::Waiting) => self.report.waiting += 1,
                Ok(Fate::Blocked) => self.report.blocked += 1,
                Ok(_) => {}
                Err(Halt::Remote(RemoteError::Conflict)) => again = true,
                Err(halt) => return Err(halt),
            }
        }
        let missing: Vec<i64> = self
            .entries
            .iter()
            .filter(|(_, entry)| {
                entry.is_here()
                    && entry.want.is_none()
                    && !scan.files.contains_key(&entry.path)
                    && !self.book.pauses(&entry.path)
                    && !scan.unread.iter().any(|at| covers(at, &entry.path))
            })
            .map(|(row, _)| *row)
            .collect();
        for row in missing {
            self.hold()?;
            match self.withdraw(row) {
                Ok(Fate::Waiting) => self.report.waiting += 1,
                Ok(Fate::Blocked) => self.report.blocked += 1,
                Ok(_) => {}
                Err(Halt::Remote(RemoteError::Conflict)) => again = true,
                Err(halt) => return Err(halt),
            }
        }
        Ok(again)
    }

    fn send(&mut self, row: i64, mut entry: Entry) -> Step<Fate> {
        let start = Instant::now();
        let Some((body, seen)) = local!(load(&self.folder.at(&entry.path))) else {
            return Ok(Fate::Blocked);
        };
        self.ours()?;
        let digest: Digest = Sha256::digest(&body).into();
        if entry.base == Some(digest) {
            (entry.size, entry.modified) = (seen.size, seen.settled());
            self.keep(row, entry)?;
            return Ok(Fate::Done);
        }
        let op = match entry.sent {
            Some((op, sent)) if sent == digest => op,
            _ => operation()?,
        };
        entry.sent = Some((op, digest));
        self.keep(row, entry.clone())?;
        let upload = Upload {
            op,
            path: &entry.path,
            over: entry.item.map(|item| (item, entry.revision)),
            digest,
            body: &body,
        };
        let result = self
            .remote
            .upload(&upload, &mut beat(self.db, self.f, self.clock, self.stop))
            .and_then(|stored| {
                let same = entry.item.is_none_or(|item| item == stored.item);
                same.then_some(stored).ok_or(RemoteError::Failed)
            });
        let (outcome, code) = result.map_or_else(coded, |_| ("written", "none"));
        tracing::info!(name:"folder.upload",outcome,code,byte_len=body.len() as u64,
            revision=result.map_or(entry.revision, |stored| stored.revision),
            duration_ms=start.elapsed().as_millis() as u64);
        match result {
            Ok(stored) => {
                entry.agree(stored.item, stored.revision, digest, seen);
                self.keep(row, entry)?;
                self.report.uploaded += 1;
                Ok(Fate::Done)
            }
            Err(RemoteError::Denied | RemoteError::Limit) => Ok(Fate::Blocked),
            Err(error) => Err(error.into()),
        }
    }

    /// It was deleted here.
    fn withdraw(&mut self, row: i64) -> Step<Fate> {
        let entry = self.entries[&row].clone();
        match fs::symlink_metadata(self.folder.at(&entry.path)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => return Ok(Fate::Waiting),
        }
        self.ours()?;
        if let Some(item) = entry.item {
            let result = self.remote.remove(operation()?, item, entry.revision);
            let (outcome, code) = result.map_or_else(coded, |()| ("ok", "none"));
            tracing::info!(name:"folder.remove",outcome,code,revision=entry.revision);
            match result {
                Ok(()) => self.report.removed += 1,
                Err(RemoteError::Denied | RemoteError::Limit) => return Ok(Fate::Blocked),
                Err(error) => return Err(error.into()),
            }
        }
        self.forget(row);
        self.save(&[row])?;
        Ok(Fate::Done)
    }

    fn scan(&self) -> Step<Scan> {
        let mut scan = Scan::default();
        let mut folders = vec![(self.folder.root.clone(), String::new())];
        while let Some((at, within)) = folders.pop() {
            let Ok(list) = fs::read_dir(&at) else {
                if within.is_empty() {
                    return Err(Error::Recovery.into());
                }
                scan.late += 1;
                scan.unread.push(within);
                continue;
            };
            for found in list {
                let Ok(found) = found else {
                    // What is not listed is not known to be deleted.
                    scan.late += 1;
                    scan.unread.push(within.clone());
                    continue;
                };
                let name = found.file_name();
                let Some(name) = name.to_str() else {
                    scan.odd += 1;
                    continue;
                };
                if name.starts_with(HIDDEN) {
                    if name.ends_with(PART) {
                        // Half a download of a pass that was cut short.
                        let _ = fs::remove_file(found.path());
                    } else if let Some(noted) = noted(name) {
                        scan.old.push((found.path(), noted));
                    }
                    continue;
                }
                let path = if within.is_empty() {
                    name.to_owned()
                } else {
                    format!("{within}/{name}")
                };
                if ignored(name) || self.book.pauses(&path) {
                    continue;
                }
                let about = fs::symlink_metadata(found.path());
                match about {
                    Ok(about) if about.is_dir() && usable(&path) => {
                        folders.push((found.path(), path));
                    }
                    Ok(about) if about.is_file() && usable(&path) => {
                        scan.files.insert(path, Seen::from(&about));
                    }
                    Ok(_) => {
                        scan.odd += 1;
                        scan.unread.push(path);
                    }
                    Err(_) => {
                        scan.late += 1;
                        scan.unread.push(path);
                    }
                }
            }
        }
        Ok(scan)
    }
}
impl Entry {
    fn stamp(&self) -> Seen {
        Seen {
            size: self.size,
            modified: self.modified,
        }
    }
}
#[derive(Default)]
struct Scan {
    files: BTreeMap<String, Seen>,
    /// Places that could not be looked at. Nothing in them counts as deleted.
    unread: Vec<String>,
    /// Second names of files that were being replaced, with the contents noted in them.
    old: Vec<(PathBuf, Digest)>,
    odd: u64,
    late: u64,
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Seen {
    size: u64,
    modified: u64,
}
impl From<&fs::Metadata> for Seen {
    fn from(about: &fs::Metadata) -> Self {
        let modified = about.modified().ok();
        let modified = modified.and_then(|at| at.duration_since(UNIX_EPOCH).ok());
        Self {
            size: about.len(),
            modified: modified.map_or(0, |at| at.as_nanos() as u64),
        }
    }
}
impl Seen {
    fn of(path: &Path) -> io::Result<Self> {
        Ok(Self::from(&fs::symlink_metadata(path)?))
    }
    /// The time, if a later change must show in it.
    fn settled(self) -> u64 {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let limit = now.unwrap_or_default().saturating_sub(FRESH);
        if u128::from(self.modified) < limit.as_nanos() {
            self.modified
        } else {
            0
        }
    }
}

enum Fault {
    Stopped,
    Disk,
    TooLong,
}
/// Takes a download: not more than was announced, and with its digest.
struct Meter<'a> {
    into: &'a mut File,
    hash: Sha256,
    left: u64,
    alive: &'a mut dyn FnMut() -> bool,
    fault: Option<Fault>,
}
impl Meter<'_> {
    fn fail<T>(&mut self, fault: Fault) -> io::Result<T> {
        self.fault = Some(fault);
        Err(io::Error::other("the download ends here"))
    }
}
impl Write for Meter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if !(self.alive)() {
            return self.fail(Fault::Stopped);
        }
        if bytes.len() as u64 > self.left {
            return self.fail(Fault::TooLong);
        }
        let Ok(count) = self.into.write(bytes) else {
            return self.fail(Fault::Disk);
        };
        self.hash.update(&bytes[..count]);
        self.left -= count as u64;
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.into.flush()
    }
}
/// Keeps the lease during a transfer. Says no when it is lost or the host wants to stop.
fn beat<'a>(
    db: &'a mut Mirror,
    f: Fence,
    clock: &'a dyn Fn() -> i64,
    stop: &'a dyn Fn() -> bool,
) -> impl FnMut() -> bool + 'a {
    let mut last = clock();
    move || {
        if stop() {
            return false;
        }
        let now = clock();
        if now.saturating_sub(last) < BEAT_MS {
            return true;
        }
        last = now;
        db.renew(f, now).is_ok()
    }
}
fn coded(error: RemoteError) -> (&'static str, &'static str) {
    match error {
        RemoteError::Conflict => ("rejected", "conflict"),
        RemoteError::Denied => ("denied", "permission"),
        RemoteError::Limit => ("rejected", "limit"),
        RemoteError::Offline => ("failed", "offline"),
        RemoteError::Stopped => ("cancelled", "cancelled"),
        RemoteError::Failed => ("failed", "remote"),
    }
}
fn operation() -> Result<OperationId> {
    Ok(OperationId(
        uuid::Builder::from_random_bytes(random()?).into_uuid(),
    ))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
fn fold(path: &str) -> String {
    path.to_lowercase()
}
/// Whether `path` is `folder` or in it. The empty path has everything in it.
pub fn covers(folder: &str, path: &str) -> bool {
    match path.strip_prefix(folder) {
        Some(rest) => folder.is_empty() || rest.is_empty() || rest.starts_with('/'),
        None => false,
    }
}
/// Lock files of editors and notes of the file manager.
fn ignored(name: &str) -> bool {
    name.starts_with(HIDDEN)
        || name.starts_with("~$")
        || name.starts_with(".~lock.")
        || matches!(name, ".DS_Store" | "Thumbs.db" | "desktop.ini")
}
/// Whether every system can have a file with this path, inside the folder. The same rule
/// everywhere, so that a folder does not work on one computer and break on another.
pub fn usable(path: &str) -> bool {
    path.split('/').count() <= 128
        && path.split('/').all(|name| {
            let stem = name.split('.').next().unwrap_or_default();
            let stem = stem.trim_end().to_ascii_uppercase();
            let numbered = |kind: &str| {
                stem.strip_prefix(kind)
                    .is_some_and(|n: &str| matches!(n.as_bytes(), [b'1'..=b'9']))
            };
            !name.is_empty()
                && name.len() <= 255
                && !name.ends_with(['.', ' '])
                && !name.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
                && !name.chars().any(char::is_control)
                && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                && !numbered("COM")
                && !numbered("LPT")
        })
}
/// `Plans/Budget.xlsx` becomes `Plans/Budget (conflict copy 1a2b3c4d).xlsx`.
pub fn sibling(path: &str, copy: &str, mark: &str) -> String {
    let (within, name) = match path.rfind('/') {
        Some(at) => path.split_at(at + 1),
        None => ("", path),
    };
    let (stem, kind) = match name.rfind('.') {
        Some(at) if at > 0 && name.len() - at <= 32 => name.split_at(at),
        _ => (name, ""),
    };
    let tail = format!(" ({copy} {mark}){kind}");
    let mut end = stem.len().min(255_usize.saturating_sub(tail.len()));
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{within}{}{tail}", &stem[..end])
}

fn part_in(folder: &Path) -> io::Result<NamedTempFile> {
    tempfile::Builder::new()
        .prefix(HIDDEN)
        .suffix(PART)
        .tempfile_in(folder)
}
/// What is in a file, or `None` when there is none. Never through a link.
fn contents(path: &Path) -> io::Result<Option<Digest>> {
    match fs::symlink_metadata(path) {
        Ok(about) if about.is_file() => {}
        Ok(_) => return Err(io::ErrorKind::InvalidInput.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(Some(hash.finalize().into()))
}
/// The whole file as it was at one moment. `None` when it is too large for Drive.
fn load(path: &Path) -> io::Result<Option<(Vec<u8>, Seen)>> {
    let mut file = File::open(path)?;
    let seen = Seen::from(&file.metadata()?);
    if seen.size > DEFAULT_MAX_UPLOAD_BYTES {
        return Ok(None);
    }
    let mut body = Vec::new();
    (&mut file).take(seen.size + 1).read_to_end(&mut body)?;
    if body.len() as u64 != seen.size || Seen::from(&file.metadata()?) != seen {
        return Err(io::Error::other("still being written"));
    }
    Ok(Some((body, seen)))
}
/// Copy to a name that must be free. Gives what was copied.
fn duplicate(from: &Path, to: &Path) -> io::Result<Digest> {
    let mut part = part_in(to.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    io::copy(&mut File::open(from)?, part.as_file_mut())?;
    part.as_file().sync_all()?;
    let copied = contents(part.path())?.ok_or(io::ErrorKind::NotFound)?;
    part.persist_noclobber(to).map_err(|error| error.error)?;
    Ok(copied)
}
fn hidden(path: &Path, noted: &Digest) -> io::Result<PathBuf> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let mark = &hex(&Sha256::digest(name.as_encoded_bytes()))[..16];
    Ok(path.with_file_name(format!("{HIDDEN}{}-{mark}", hex(noted))))
}
/// The contents noted in a name made by [`hidden`].
fn noted(name: &str) -> Option<Digest> {
    let (noted, mark) = name.strip_prefix(HIDDEN)?.split_once('-')?;
    if noted.len() != 64 || mark.len() != 16 {
        return None;
    }
    let mut digest = Digest::default();
    for (at, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(noted.get(2 * at..2 * at + 2)?, 16).ok()?;
    }
    Some(digest)
}
enum Gone {
    Before,
    Now,
    Changed,
}
/// Delete a file that has these contents, and only then.
fn take_away(path: &Path, expected: Digest) -> io::Result<Gone> {
    match contents(path)? {
        None => return Ok(Gone::Before),
        Some(digest) if digest != expected => return Ok(Gone::Changed),
        Some(_) => {}
    }
    let aside = hidden(path, &expected)?;
    if contents(&aside)?.is_some_and(|kept| kept != expected) {
        // What an earlier pass could not settle is not overwritten.
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(path, &aside)?;
    let found = match contents(&aside) {
        Ok(found) => found,
        Err(error) => {
            // Back to its place, if nothing else is there now.
            if fs::hard_link(&aside, path).is_ok() {
                let _ = fs::remove_file(&aside);
            }
            return Err(error);
        }
    };
    if found == Some(expected) {
        fs::remove_file(aside)?;
        return Ok(Gone::Now);
    }
    // Edited in this moment.
    duplicate(&aside, path)?;
    fs::remove_file(aside)?;
    Ok(Gone::Changed)
}
/// Put a finished file in its place. With something there already, keep a second name for it
/// where the disk can, to see afterwards whether it was written to in the last moment.
fn swap(part: NamedTempFile, target: &Path, here: Option<Digest>) -> io::Result<Option<PathBuf>> {
    let Some(before) = here else {
        part.persist_noclobber(target)
            .map_err(|error| error.error)?;
        return Ok(None);
    };
    #[cfg(unix)]
    part.as_file()
        .set_permissions(fs::symlink_metadata(target)?.permissions())?;
    let old = hidden(target, &before)?;
    let old = fs::hard_link(target, &old).is_ok().then_some(old);
    let placed = match contents(target) {
        Ok(Some(now)) if now == before => {
            part.persist(target).map(drop).map_err(|error| error.error)
        }
        Ok(_) => Err(io::Error::other("changed")),
        Err(error) => Err(error),
    };
    if let (Err(_), Some(old)) = (&placed, &old) {
        let _ = fs::remove_file(old);
    }
    placed.map(|()| old)
}
/// Whether these are the names of two files, rather than of one that answers to both.
fn are_two(one: &Path, two: &Path) -> io::Result<bool> {
    Ok(two.try_exists()? && one.canonicalize()? != two.canonicalize()?)
}

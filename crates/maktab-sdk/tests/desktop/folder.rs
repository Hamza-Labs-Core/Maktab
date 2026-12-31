//! The folder on this computer against a Drive in memory that keeps every version.
use maktab_protocol::{drive::ItemId, OperationId};
use maktab_sdk::mirror::{folder::*, Error, Fence, Mirror};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use uuid::Uuid;

fn digest(body: &[u8]) -> Digest {
    Sha256::digest(body).into()
}

struct Item {
    path: String,
    /// Each revision with its contents. A deleted item has none for its last one.
    revisions: Vec<(u64, Option<Vec<u8>>)>,
}
type Hook = Box<dyn FnMut(&mut Drive)>;
#[derive(Default)]
struct Drive {
    items: BTreeMap<u128, Item>,
    feed: Vec<Change>,
    revision: u64,
    answers: BTreeMap<OperationId, Stored>,
    /// What the next calls do instead of answering.
    lose_answer: bool,
    damage: bool,
    offline: bool,
    refuse: Option<RemoteError>,
    /// Runs in the middle of the next download, or before the next upload is looked at.
    meanwhile: Option<Hook>,
    /// Runs before the next answer about what changed: after the pass has begun.
    begun: Option<Hook>,
    calls: Vec<&'static str>,
}
impl Drive {
    fn put(&mut self, id: u128, path: &str, body: &[u8]) -> u64 {
        self.revision += 1;
        let item = self.items.entry(id).or_insert_with(|| Item {
            path: path.into(),
            revisions: Vec::new(),
        });
        item.path = path.into();
        item.revisions.push((self.revision, Some(body.to_vec())));
        self.feed.push(Change::File(RemoteFile {
            item: ItemId(Uuid::from_u128(id)),
            path: path.into(),
            revision: self.revision,
            size: body.len() as u64,
            digest: digest(body),
        }));
        self.revision
    }
    fn delete(&mut self, id: u128) {
        self.revision += 1;
        let item = self.items.get_mut(&id).unwrap();
        item.revisions.push((self.revision, None));
        self.feed.push(Change::Gone(ItemId(Uuid::from_u128(id))));
    }
    /// The files there now.
    fn files(&self) -> BTreeMap<String, Vec<u8>> {
        self.items
            .values()
            .filter_map(|item| {
                let body = item.revisions.last()?.1.clone()?;
                Some((item.path.clone(), body))
            })
            .collect()
    }
    fn count(&self, call: &str) -> usize {
        self.calls.iter().filter(|made| **made == call).count()
    }
    fn interrupt(&mut self) {
        if let Some(mut hook) = self.meanwhile.take() {
            hook(self);
        }
    }
}
impl Remote for Drive {
    fn changes(&mut self, after: Option<&str>) -> Result<Page, RemoteError> {
        self.calls.push("changes");
        if let Some(mut hook) = self.begun.take() {
            hook(self);
        }
        if self.offline {
            return Err(RemoteError::Offline);
        }
        let from: usize = after.map_or(0, |cursor| cursor.parse().unwrap());
        // Two at a time, so that reading on is tested everywhere.
        let to = self.feed.len().min(from + 2);
        Ok(Page {
            changes: self.feed[from..to].to_vec(),
            cursor: to.to_string(),
            more: to < self.feed.len(),
        })
    }
    fn download(
        &mut self,
        item: ItemId,
        revision: u64,
        into: &mut dyn Write,
    ) -> Result<(), RemoteError> {
        self.calls.push("download");
        let kept = &self.items[&item.0.as_u128()].revisions;
        let (_, body) = kept.iter().find(|(at, _)| *at == revision).unwrap();
        let mut body = body.clone().ok_or(RemoteError::Conflict)?;
        if self.damage {
            body[0] ^= 1;
        }
        let (first, rest) = body.split_at(body.len() / 2);
        into.write_all(first).map_err(|_| RemoteError::Failed)?;
        self.interrupt();
        into.write_all(rest).map_err(|_| RemoteError::Failed)
    }
    fn upload(
        &mut self,
        upload: &Upload<'_>,
        alive: &mut dyn FnMut() -> bool,
    ) -> Result<Stored, RemoteError> {
        self.calls.push("upload");
        self.interrupt();
        assert_eq!(upload.digest, digest(upload.body));
        if !alive() {
            return Err(RemoteError::Stopped);
        }
        if let Some(error) = self.refuse {
            return Err(error);
        }
        if let Some(stored) = self.answers.get(&upload.op) {
            return Ok(*stored);
        }
        let id = match upload.over {
            Some((item, revision)) => {
                let last = self.items[&item.0.as_u128()].revisions.last().unwrap();
                if last.0 != revision {
                    return Err(RemoteError::Conflict);
                }
                item.0.as_u128()
            }
            None if self.files().contains_key(upload.path) => return Err(RemoteError::Conflict),
            None => 1000 + self.items.len() as u128,
        };
        let path = match self.items.get(&id) {
            Some(item) => item.path.clone(),
            None => upload.path.into(),
        };
        let stored = Stored {
            revision: self.put(id, &path, upload.body),
            item: ItemId(Uuid::from_u128(id)),
        };
        self.answers.insert(upload.op, stored);
        if std::mem::take(&mut self.lose_answer) {
            return Err(RemoteError::Offline);
        }
        Ok(stored)
    }
    fn remove(&mut self, _: OperationId, item: ItemId, revision: u64) -> Result<(), RemoteError> {
        self.calls.push("remove");
        let id = item.0.as_u128();
        if self.items[&id].revisions.last().unwrap().0 != revision {
            return Err(RemoteError::Conflict);
        }
        self.delete(id);
        Ok(())
    }
}

struct Desk {
    dir: tempfile::TempDir,
    db: Mirror,
    folder: Folder,
    drive: Drive,
    f: Fence,
}
fn root(dir: &Path) -> PathBuf {
    dir.join("Drive")
}
impl Desk {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(root(dir.path())).unwrap();
        let mut db = super::open(&dir.path().join("mirror"));
        let f = db.acquire(1).unwrap();
        Self {
            folder: Folder::new(root(dir.path()), "conflict copy"),
            dir,
            db,
            drive: Drive::default(),
            f,
        }
    }
    fn try_pass(&mut self) -> Result<Report, Error> {
        let Self {
            db,
            folder,
            drive,
            f,
            ..
        } = self;
        folder.pass(db, *f, drive, &|| 2, &|| false)
    }
    fn pass(&mut self) -> Report {
        self.try_pass().unwrap()
    }
    fn at(&self, path: &str) -> PathBuf {
        root(self.dir.path()).join(path)
    }
    fn write(&self, path: &str, body: &[u8]) {
        let at = self.at(path);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, body).unwrap();
    }
    /// The files here, with everything that is hidden but the marker.
    fn files(&self) -> BTreeMap<String, Vec<u8>> {
        fn walk(at: &Path, within: &str, found: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(at).unwrap() {
                let entry = entry.unwrap();
                let path = format!("{within}{}", entry.file_name().to_str().unwrap());
                if entry.file_type().unwrap().is_dir() {
                    walk(&entry.path(), &format!("{path}/"), found);
                } else if path != ".maktab-sync" {
                    found.insert(path, fs::read(entry.path()).unwrap());
                }
            }
        }
        let mut found = BTreeMap::new();
        walk(&root(self.dir.path()), "", &mut found);
        found
    }
    fn phase(&self) -> Phase {
        self.folder.status(&self.db, 2).unwrap().phase
    }
}
fn copy_of(path: &str, kind: &str, body: &[u8]) -> String {
    let mark: String = digest(body)[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{path} (conflict copy {mark}){kind}")
}

#[test]
fn files_go_both_ways_and_then_nothing_moves() {
    let mut desk = Desk::new();
    assert_eq!(desk.phase(), Phase::Pending);
    desk.write("Plans/ميزانية.xlsx", b"budget");
    desk.write("~$Budget.xlsx", b"lock");
    desk.drive.put(1, "Letters/Loom.docx", b"letter");
    desk.drive.put(2, "One.md", b"one");
    desk.drive.put(3, "Two.md", b"two");
    let report = desk.pass();
    assert_eq!((report.uploaded, report.downloaded), (1, 3));
    assert_eq!(report.stopped, None);
    assert_eq!(desk.phase(), Phase::UpToDate);
    let mut here = desk.files();
    assert_eq!(here.remove("~$Budget.xlsx").unwrap(), b"lock");
    assert_eq!(here, desk.drive.files());
    assert_eq!(here.len(), 4);
    let calls = desk.drive.calls.len();
    assert_eq!(desk.pass(), Report::default());
    assert!(desk.drive.calls[calls..].iter().all(|c| *c == "changes"));

    // Changes, a new name and a deletion, from either side.
    desk.write("Letters/Loom.docx", b"letter, second page");
    fs::remove_file(desk.at("One.md")).unwrap();
    desk.drive.put(3, "Notes/Two.md", b"two");
    let id = *desk
        .drive
        .items
        .iter()
        .find(|(_, item)| item.path.starts_with("Plans"))
        .unwrap()
        .0;
    desk.drive.put(id, "Plans/ميزانية.xlsx", b"budget 2");
    let report = desk.pass();
    assert_eq!((report.uploaded, report.removed), (1, 1));
    assert_eq!(report.conflicts, 0);
    let mut here = desk.files();
    here.remove("~$Budget.xlsx");
    assert_eq!(here, desk.drive.files());
    assert_eq!(here["Notes/Two.md"], b"two");
    assert_eq!(here["Plans/ميزانية.xlsx"], b"budget 2");
    desk.drive.delete(3);
    assert_eq!(desk.pass().removed, 1);
    assert!(!desk.at("Notes/Two.md").exists());
}

#[test]
fn when_both_sides_changed_both_stay_on_both_sides() {
    let mut desk = Desk::new();
    desk.drive.put(1, "a/Plan.docx", b"first");
    desk.pass();
    desk.write("a/Plan.docx", b"mine");
    desk.drive.put(1, "a/Plan.docx", b"theirs");
    let report = desk.pass();
    assert_eq!(
        (report.conflicts, report.downloaded, report.uploaded),
        (1, 1, 1)
    );
    let copy = copy_of("a/Plan", ".docx", b"mine");
    let want = BTreeMap::from([
        ("a/Plan.docx".to_string(), b"theirs".to_vec()),
        (copy.clone(), b"mine".to_vec()),
    ]);
    assert_eq!(desk.files(), want);
    assert_eq!(desk.drive.files(), want);
    assert_eq!(desk.pass(), Report::default());

    // The same change again gives the same name and not another copy.
    desk.write("a/Plan.docx", b"mine");
    desk.drive.put(1, "a/Plan.docx", b"theirs, again");
    assert_eq!(desk.pass().conflicts, 0);
    assert_eq!(desk.files().len(), 2);
    assert_eq!(desk.files()[&copy], b"mine");

    // Two new files with one name.
    desk.write("Same.md", b"here");
    desk.drive.put(7, "Same.md", b"there");
    assert_eq!(desk.pass().conflicts, 1);
    assert_eq!(desk.files()["Same.md"], b"there");
    assert_eq!(desk.files()[&copy_of("Same", ".md", b"here")], b"here");
    assert_eq!(desk.files(), desk.drive.files());
}

#[test]
fn an_upload_never_replaces_what_it_has_not_seen() {
    let mut desk = Desk::new();
    desk.drive.put(1, "Plan.docx", b"first");
    desk.pass();
    desk.write("Plan.docx", b"mine");
    // Somebody saves between our look at the feed and our upload.
    desk.drive.meanwhile = Some(Box::new(|drive| {
        drive.put(1, "Plan.docx", b"theirs");
    }));
    let report = desk.pass();
    assert_eq!((report.conflicts, report.stopped), (1, None));
    let copy = copy_of("Plan", ".docx", b"mine");
    assert_eq!(desk.files(), desk.drive.files());
    assert_eq!(desk.files()["Plan.docx"], b"theirs");
    assert_eq!(desk.files()[&copy], b"mine");
}

#[test]
fn an_upload_without_an_answer_is_stored_once() {
    let mut desk = Desk::new();
    desk.write("New.md", b"text");
    desk.drive.lose_answer = true;
    assert_eq!(desk.pass().stopped, Some(RemoteError::Offline));
    assert_eq!(desk.phase(), Phase::Offline);
    let report = desk.pass();
    assert_eq!((report.conflicts, report.stopped), (0, None));
    assert_eq!(desk.drive.items.len(), 1);

    // The answer is lost again, and the file is edited before the next pass.
    desk.write("New.md", b"text 2");
    desk.drive.lose_answer = true;
    desk.pass();
    desk.write("New.md", b"text 3");
    let report = desk.pass();
    assert_eq!((report.conflicts, report.uploaded), (0, 1));
    assert_eq!(desk.drive.files(), desk.files());
    assert_eq!(desk.files()["New.md"], b"text 3");
    let item = desk.drive.items.values().next().unwrap();
    assert_eq!(item.revisions.len(), 3);
}

#[test]
fn an_edit_during_a_download_is_kept() {
    let mut desk = Desk::new();
    desk.drive.put(1, "Plan.docx", b"first");
    desk.pass();
    let plan = desk.at("Plan.docx");
    desk.drive.put(1, "Plan.docx", b"theirs");
    desk.drive.meanwhile = Some(Box::new(move |_| fs::write(&plan, b"late").unwrap()));
    desk.pass();
    desk.pass();
    assert_eq!(desk.files()["Plan.docx"], b"theirs");
    assert_eq!(desk.files()[&copy_of("Plan", ".docx", b"late")], b"late");
    assert_eq!(desk.files(), desk.drive.files());

    // A new file appears where one is about to be put.
    let new = desk.at("New.docx");
    desk.drive.put(2, "New.docx", b"theirs");
    desk.drive.meanwhile = Some(Box::new(move |_| fs::write(&new, b"mine").unwrap()));
    desk.pass();
    desk.pass();
    assert_eq!(desk.files()["New.docx"], b"theirs");
    assert_eq!(desk.files()[&copy_of("New", ".docx", b"mine")], b"mine");
}

#[test]
fn a_damaged_download_changes_nothing_here() {
    let mut desk = Desk::new();
    desk.drive.put(1, "Plan.docx", b"first");
    desk.pass();
    desk.drive.put(1, "Plan.docx", b"second");
    desk.drive.damage = true;
    assert_eq!(desk.pass().blocked, 1);
    assert_eq!(desk.phase(), Phase::Attention);
    assert_eq!(
        desk.files(),
        BTreeMap::from([("Plan.docx".to_string(), b"first".to_vec())])
    );
    desk.drive.damage = false;
    assert_eq!(desk.pass().downloaded, 1);
    assert_eq!(desk.files()["Plan.docx"], b"second");
    // What a pass that was cut short left is cleared away, and only that.
    desk.write(".maktab-1.part", b"half");
    let noted = format!(".maktab-{}-0", "0".repeat(64));
    desk.write(&noted, b"not what the name says");
    desk.pass();
    assert!(!desk.at(".maktab-1.part").exists() && desk.at(&noted).exists());
}

#[test]
fn an_edit_wins_over_a_deletion() {
    let mut desk = Desk::new();
    desk.drive.put(1, "Here.md", b"1");
    desk.drive.put(2, "There.md", b"2");
    desk.pass();
    // Deleted in Drive, edited here.
    desk.write("Here.md", b"1, edited");
    desk.drive.delete(1);
    // Deleted here, edited in Drive.
    fs::remove_file(desk.at("There.md")).unwrap();
    desk.drive.put(2, "There.md", b"2, edited");
    desk.pass();
    let want = BTreeMap::from([
        ("Here.md".to_string(), b"1, edited".to_vec()),
        ("There.md".to_string(), b"2, edited".to_vec()),
    ]);
    assert_eq!(desk.files(), want);
    assert_eq!(desk.drive.files(), want);
}

#[test]
fn a_paused_folder_waits_and_then_catches_up() {
    let mut desk = Desk::new();
    desk.drive.put(1, "Work/Plan.docx", b"1");
    desk.drive.put(2, "Home/List.md", b"1");
    desk.pass();
    desk.folder.pause(&mut desk.db, desk.f, "Work", 2).unwrap();
    assert!(desk
        .folder
        .pause(&mut desk.db, desk.f, "../Work", 2)
        .is_err());
    desk.drive.put(1, "Work/Plan.docx", b"2");
    desk.drive.put(2, "Home/List.md", b"2");
    desk.write("Work/New.md", b"new");
    let report = desk.pass();
    assert_eq!(
        (report.downloaded, report.uploaded, report.paused),
        (1, 0, 1)
    );
    assert_eq!(desk.files()["Work/Plan.docx"], b"1");
    let status = desk.folder.status(&desk.db, 2).unwrap();
    assert_eq!(status.paused, ["Work"]);
    assert_eq!((status.phase, status.incoming), (Phase::UpToDate, 0));
    desk.folder.resume(&mut desk.db, desk.f, "Work", 2).unwrap();
    assert_eq!(desk.phase(), Phase::Pending);
    let report = desk.pass();
    assert_eq!((report.downloaded, report.uploaded), (1, 1));
    assert_eq!(desk.files(), desk.drive.files());

    // All of it: not even a question to Drive.
    desk.folder.pause(&mut desk.db, desk.f, "", 2).unwrap();
    assert_eq!(desk.phase(), Phase::Paused);
    let calls = desk.drive.calls.len();
    desk.pass();
    assert_eq!(desk.drive.calls.len(), calls);
}

#[test]
fn a_folder_that_is_not_there_is_not_a_deletion() {
    let mut desk = Desk::new();
    desk.drive.put(1, "Plan.docx", b"1");
    desk.pass();
    let (here, away) = (root(desk.dir.path()), desk.dir.path().join("away"));
    fs::rename(&here, &away).unwrap();
    assert_eq!(desk.try_pass(), Err(Error::Recovery));
    // An empty folder in its place, as when a drive is not mounted.
    fs::create_dir(&here).unwrap();
    assert_eq!(desk.try_pass(), Err(Error::Recovery));
    assert_eq!(desk.drive.count("remove"), 0);
    assert_eq!(desk.drive.files().len(), 1);
    // Only when asked to, and then by comparing.
    fs::write(here.join("Plan.docx"), b"1").unwrap();
    desk.folder.start_over(&mut desk.db, desk.f, 2).unwrap();
    let report = desk.pass();
    assert_eq!(
        (report.downloaded, report.uploaded, report.conflicts),
        (0, 0, 0)
    );
    assert_eq!(desk.files(), desk.drive.files());
}

#[test]
fn a_folder_that_goes_away_during_a_pass_is_not_a_deletion() {
    let mut desk = Desk::new();
    for id in 1..=3 {
        desk.drive.put(id, &format!("{id}.md"), b"first");
    }
    desk.pass();
    let (here, away) = (root(desk.dir.path()), desk.dir.path().join("away"));
    let leave = |desk: &mut Desk| {
        let (here, away) = (here.clone(), away.clone());
        desk.drive.begun = Some(Box::new(move |_| {
            fs::rename(&here, &away).unwrap();
            fs::create_dir(&here).unwrap();
        }));
    };
    let back = || {
        fs::remove_dir_all(&here).unwrap();
        fs::rename(&away, &here).unwrap();
    };
    // Nothing is new in Drive: every file is just missing.
    leave(&mut desk);
    assert_eq!(desk.try_pass(), Err(Error::Recovery));
    assert_eq!(desk.drive.count("remove"), 0);
    assert_eq!(desk.drive.files().len(), 3);
    assert_eq!(desk.phase(), Phase::Attention);
    back();
    assert_eq!(desk.pass(), Report::default());
    assert_eq!(desk.phase(), Phase::UpToDate);

    // Drive has a new revision and a deletion. Neither is noted as done in the wrong place.
    desk.drive.put(1, "1.md", b"second");
    desk.drive.delete(2);
    leave(&mut desk);
    assert_eq!(desk.try_pass(), Err(Error::Recovery));
    assert_eq!(fs::read_dir(&here).unwrap().count(), 0);
    back();
    let report = desk.pass();
    assert_eq!(
        (report.downloaded, report.removed, report.uploaded),
        (1, 1, 0)
    );
    assert_eq!(desk.files(), desk.drive.files());
    assert_eq!(desk.files()["1.md"], b"second");
}

#[test]
fn what_was_replaced_stays_until_it_is_known_to_be_safe() {
    let mut desk = Desk::new();
    desk.drive.put(1, "a/Plan.docx", b"first");
    desk.pass();
    // The second name of the file from when it was replaced: what was in it, and its name.
    let hex = |bytes: &[u8]| -> String { bytes.iter().map(|byte| format!("{byte:02x}")).collect() };
    let mark = &hex(&digest(b"Plan.docx"))[..16];
    let old = format!("a/.maktab-{}-{mark}", hex(&digest(b"before")));

    // It cannot be read: nothing takes it away, and somebody has to look.
    fs::create_dir(desk.at(&old)).unwrap();
    for _ in 0..2 {
        assert_eq!(desk.pass().blocked, 1);
        assert_eq!(desk.phase(), Phase::Attention);
        assert!(desk.at(&old).exists());
    }
    fs::remove_dir(desk.at(&old)).unwrap();

    // It can, and it was written to in the last moment: that is kept like any conflict.
    desk.write(&old, b"late words");
    let report = desk.pass();
    assert_eq!((report.conflicts, report.blocked), (1, 0));
    assert!(!desk.at(&old).exists());
    let copy = copy_of("a/Plan", ".docx", b"late words");
    assert_eq!(desk.files()[&copy], b"late words");
    assert_eq!(desk.files(), desk.drive.files());

    // It is as it was: there is nothing to keep.
    desk.write(&old, b"before");
    assert_eq!(desk.pass(), Report::default());
    assert!(!desk.at(&old).exists());
    assert_eq!(desk.phase(), Phase::UpToDate);
}

#[test]
fn names_from_drive_cannot_leave_the_folder() {
    let mut desk = Desk::new();
    desk.drive.put(1, "../outside.md", b"1");
    desk.drive.put(2, "a/../../outside.md", b"2");
    desk.drive.put(3, "C:\\outside.md", b"3");
    desk.drive.put(4, "/outside.md", b"4");
    desk.drive.put(5, "NUL.txt", b"5");
    desk.drive.put(6, "Good.md", b"6");
    let report = desk.pass();
    assert_eq!((report.blocked, report.downloaded), (5, 1));
    assert_eq!(desk.files().len(), 1);
    assert!(!desk.dir.path().join("outside.md").exists());
    #[cfg(unix)]
    {
        let elsewhere = desk.dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::write(elsewhere.join("private.md"), b"private").unwrap();
        std::os::unix::fs::symlink(&elsewhere, desk.at("link")).unwrap();
        desk.drive.put(7, "link/new.md", b"7");
        desk.pass();
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 1);
        assert!(!desk.drive.files().contains_key("link/private.md"));
    }
}

#[test]
fn without_permission_or_room_a_file_is_reported_and_the_rest_goes_on() {
    let mut desk = Desk::new();
    desk.drive.put(1, "Read.md", b"1");
    desk.pass();
    desk.write("Read.md", b"edited");
    desk.drive.put(2, "Other.md", b"2");
    desk.drive.refuse = Some(RemoteError::Denied);
    let report = desk.pass();
    assert_eq!(
        (report.blocked, report.downloaded, report.stopped),
        (1, 1, None)
    );
    assert_eq!(desk.phase(), Phase::Attention);
    assert_eq!(desk.files()["Read.md"], b"edited");
    // A newer revision in Drive still does not cost the edit.
    desk.drive.put(1, "Read.md", b"3");
    desk.pass();
    assert_eq!(desk.files()["Read.md"], b"3");
    assert_eq!(desk.files()[&copy_of("Read", ".md", b"edited")], b"edited");
}

#[test]
fn a_pass_that_is_stopped_or_offline_goes_on_from_there() {
    let mut desk = Desk::new();
    for id in 1..=4 {
        desk.drive.put(id, &format!("{id}.md"), b"text");
    }
    let stop = || true;
    let report = desk
        .folder
        .pass(&mut desk.db, desk.f, &mut desk.drive, &|| 2, &stop)
        .unwrap();
    assert_eq!(report.stopped, Some(RemoteError::Stopped));
    assert_eq!(desk.phase(), Phase::Pending);
    desk.drive.offline = true;
    assert_eq!(desk.pass().stopped, Some(RemoteError::Offline));
    desk.drive.offline = false;
    assert_eq!(desk.pass().downloaded, 4);
    // Another process has taken over: this one must not go on.
    let mut other = super::open(&desk.dir.path().join("mirror"));
    let fence = other.acquire(40000).unwrap();
    assert_eq!(desk.try_pass(), Err(Error::Stale));
    let status = desk.folder.status(&other, 40001).unwrap();
    assert_eq!(status.phase, Phase::UpToDate);
    other.release(fence, 40002).unwrap();
    assert_eq!(
        desk.folder.status(&desk.db, 100001).unwrap().phase,
        Phase::Locked
    );
}

/// The version of the file, and how many of the two tables of a folder it has.
fn schema(path: &Path) -> (i64, i64) {
    let sql = rusqlite::Connection::open(path).unwrap();
    let read = |query: &str| sql.query_row(query, [], |r| r.get(0)).unwrap();
    (
        read("PRAGMA user_version"),
        read(
            "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name IN ('folder','entry')",
        ),
    )
}

#[test]
fn only_a_folder_that_is_followed_makes_its_tables() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mirror");
    let folder = Folder::new(dir.path().join("files"), "copy");
    let mut db = super::open(&path);
    db.commit(&super::edit(1), 0).unwrap();
    // Asking about a folder does not begin to follow one, and neither does opening again.
    assert_eq!(folder.status(&db, 1).unwrap().phase, Phase::Pending);
    drop(db);
    let mut db = super::open(&path);
    assert_eq!(schema(&path), (1, 0));
    // The lease was lost: nothing is noted, so nothing is made either.
    let old = db.acquire(1).unwrap();
    db.release(old, 2).unwrap();
    assert_eq!(folder.pause(&mut db, old, "", 3), Err(Error::Stale));
    assert_eq!(schema(&path), (1, 0));
    let fence = db.acquire(4).unwrap();
    folder.pause(&mut db, fence, "", 5).unwrap();
    assert_eq!(schema(&path), (2, 2));
    assert_eq!(folder.status(&db, 6).unwrap().phase, Phase::Paused);
    // It is made once, and the documents beside it are untouched.
    folder.resume(&mut db, fence, "", 7).unwrap();
    drop(db);
    let db = super::open(&path);
    assert_eq!(schema(&path), (2, 2));
    assert!(db.load(super::edit(1).doc, 1, 8).unwrap() == super::edit(1));
}

#[test]
fn a_mirror_of_the_first_version_keeps_its_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mirror");
    let mut db = super::open(&path);
    db.commit(&super::edit(1), 0).unwrap();
    let folder = Folder::new(dir.path(), "copy");
    let fence = db.acquire(0).unwrap();
    folder.pause(&mut db, fence, "", 0).unwrap();
    db.release(fence, 0).unwrap();
    drop(db);
    let sql = rusqlite::Connection::open(&path).unwrap();
    sql.execute_batch("DROP TABLE folder; DROP TABLE entry; PRAGMA user_version=1")
        .unwrap();
    drop(sql);
    let mut db = super::open(&path);
    assert!(db.load(super::edit(1).doc, 1, 1).unwrap() == super::edit(1));
    let status = folder.status(&db, 1).unwrap();
    assert_eq!((status.phase, status.last), (Phase::Pending, None));
    let fence = db.acquire(2).unwrap();
    folder.pause(&mut db, fence, "", 3).unwrap();
    assert_eq!(schema(&path), (2, 2));
    assert_eq!(folder.status(&db, 4).unwrap().phase, Phase::Paused);
}

/// What `neither_the_log_nor_the_database_has_a_name_or_contents` looks at. It runs in a
/// process of its own.
#[test]
fn folder_log_child() {
    let Some(logs) = std::env::var_os("MAKTAB_TEST_FOLDER_LOG_ROOT") else {
        return;
    };
    let subscriber = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: logs.into(),
    })
    .unwrap();
    tracing::subscriber::with_default(subscriber, || {
        let mut desk = Desk::new();
        desk.write("SECRET folder/SECRET name.docx", b"SECRET words");
        desk.drive.put(1, "SECRET plan.docx", b"SECRET first");
        desk.pass();
        desk.write("SECRET plan.docx", b"SECRET mine");
        desk.drive.put(1, "SECRET plan.docx", b"SECRET theirs");
        desk.pass();
        fs::remove_file(desk.at("SECRET plan.docx")).unwrap();
        desk.pass();
        desk.drive.offline = true;
        desk.pass();
        for name in ["mirror", "mirror-wal"] {
            let bytes = fs::read(desk.dir.path().join(name)).unwrap_or_default();
            assert!(!bytes.windows(6).any(|part| part == b"SECRET"), "{name}");
        }
    });
}

#[test]
fn neither_the_log_nor_the_database_has_a_name_or_contents() {
    // Whether an event is wanted is remembered for the whole process, and the other tests
    // run passes without a subscriber. So this one is alone, and its log is complete when
    // it has ended.
    let logs = tempfile::tempdir().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "folder::folder_log_child"])
        .env("MAKTAB_TEST_FOLDER_LOG_ROOT", logs.path())
        .status()
        .unwrap();
    assert!(status.success(), "folder log child exited with {status}");
    let mut log = String::new();
    for entry in fs::read_dir(logs.path()).unwrap() {
        log += &fs::read_to_string(entry.unwrap().path()).unwrap();
    }
    assert!(!log.contains("SECRET") && !log.contains("conflict copy"));
    let lines: Vec<serde_json::Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let of = |name: &str| -> Vec<_> { lines.iter().filter(|line| line["event"] == name).collect() };
    let passes = of("folder.pass");
    assert_eq!(passes.len(), 4);
    assert_eq!(passes[0]["uploaded"], 1);
    assert_eq!(passes[0]["downloaded"], 1);
    assert_eq!(passes[1]["conflicts"], 1);
    assert_eq!(passes[2]["removed"], 1);
    assert_eq!(passes[3]["outcome"], "failed");
    assert_eq!(passes[3]["code"], "offline");
    assert_eq!(of("folder.conflict")[0]["code"], "conflict");
    assert_eq!(of("folder.upload")[0]["byte_len"], 12);
    assert_eq!(of("folder.download")[0]["outcome"], "written");
}

#[test]
fn names_that_only_some_systems_can_have_are_refused_on_all() {
    for good in [
        "a",
        "Plans/Budget.xlsx",
        "عقد/مسودة.docx",
        ".profile",
        "COM0",
        "Console.txt",
    ] {
        assert!(usable(good), "{good}");
    }
    for bad in [
        "",
        "/a",
        "a/",
        "a//b",
        "..",
        "../a",
        "a/../b",
        ".",
        "a\\b",
        "C:/a",
        "a:b",
        "a.",
        "a ",
        "con",
        "NUL.txt",
        "com1.docx",
        "Lpt9",
        "a\u{0}b",
        "a\nb",
        "what?",
    ] {
        assert!(!usable(bad), "{bad:?}");
    }
    assert!(!usable(&"a".repeat(256)));
}

#[test]
fn a_kept_copy_has_the_kind_of_its_file_and_a_name_that_fits() {
    assert_eq!(sibling("a/b.docx", "copy", "12"), "a/b (copy 12).docx");
    assert_eq!(sibling(".profile", "copy", "12"), ".profile (copy 12)");
    assert_eq!(sibling("LICENSE", "نسخة", "12"), "LICENSE (نسخة 12)");
    let long = sibling(&format!("x/{}.odt", "ع".repeat(125)), "copy", "12");
    assert!(long.len() <= 257 && long.ends_with(" (copy 12).odt") && usable(&long));
}

#[test]
fn a_paused_folder_is_not_one_that_begins_alike() {
    assert!(covers("", "a") && covers("a", "a") && covers("a", "a/b"));
    assert!(!covers("a", "ab") && !covers("a/b", "a"));
}

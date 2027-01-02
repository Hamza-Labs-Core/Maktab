//! Edits that a browser has not got into the document yet, for the same person on the same
//! device. The answers are those of `/v1/live/<id>/recovery` on the Worker.
//!
//! The browser seals them with a key made of two parts. One is the device's and never leaves
//! it. The other is the `material` of this module, and goes only to somebody who may edit now.
//! So the files here cannot be read with what the server has, and the rows in the browser
//! cannot be read without signing in. The `generation` belongs to one grant: once somebody has
//! lost the right to edit, getting it again does not bring back what was kept before. So the
//! policy has with it the memberships of the workspace and of the organization that it was made
//! in. Each has another name after a break, also when nobody asked for anything meanwhile.
//!
//! The ciphertext lies in the checkpoint volume, under the document, the account and the
//! generation. One worker answers for a document, so its files have one writer.
use super::*;
use maktab_crypto::KeyPurpose;
use std::{fs, io, io::Write, path::Path};

/// Of one person in one document, and of all its people.
const MINE: usize = 8;
const ALL: usize = 32;
const TOTAL: u64 = 25_000_000;
/// Each person who may edit has one generation, also without any file.
const PEOPLE: usize = 1024;
/// A version byte, a nonce and a tag are the least that a sealed copy has.
const SIZE: std::ops::RangeInclusive<usize> = 29..=MAX;
pub(super) const MAX: usize = 6_000_000;
const MANY: Failure = Failure(429, "limit");
/// What is being written. It has no name of a copy, so it is never taken for one.
const DRAFT: &str = "draft";

fn branch(text: &str) -> Option<Uuid> {
    Uuid::parse_str(text)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == text)
}
/// What follows `/v1/live/<id>/recovery`.
pub(super) fn route(method: &str, rest: &str) -> bool {
    match (method, rest) {
        ("GET", "") | ("POST", "/key") => true,
        ("GET" | "PUT" | "DELETE", rest) => rest.strip_prefix('/').and_then(branch).is_some(),
        _ => false,
    }
}
/// The part of a path after `recovery`, if it is one of these.
pub(super) fn asked(path: &str) -> Option<&str> {
    let leaf = path.strip_prefix("/v1/live/")?.split_once('/')?.1;
    let rest = leaf.strip_prefix("recovery")?;
    (rest.is_empty() || rest.starts_with('/')).then_some(rest)
}

impl From<io::Error> for Failure {
    fn from(_: io::Error) -> Self {
        BUSY
    }
}
/// The generation of somebody, if it is of the memberships that they have now.
fn kept(policy: &Value, who: &auth::Account, member: Option<Uuid>) -> Option<Uuid> {
    let entry = &policy["recovery"][who.actor.0.to_string()];
    let same = entry["member"] == json!(member?) && entry["account"] == json!(who.tenure);
    entry["generation"]
        .as_str()
        .filter(|_| same)
        .and_then(branch)
}
/// What is in a folder. One that is not there is empty.
fn inside(dir: &Path) -> Result<Vec<PathBuf>> {
    match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        entries => Ok(entries?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<io::Result<_>>()?),
    }
}
/// The copies in the folder of one generation, by their number, and their sizes.
fn copies(dir: &Path) -> Result<Vec<(Uuid, u64)>> {
    let mut found = Vec::new();
    for path in inside(dir)? {
        if let Some(id) = path.file_name().and_then(|n| n.to_str()).and_then(branch) {
            found.push((id, fs::metadata(&path)?.len()));
        }
    }
    found.sort_unstable();
    Ok(found)
}
fn gone(result: io::Result<()>) -> Result<()> {
    match result {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(BUSY),
        _ => Ok(()),
    }
}
#[cfg_attr(not(unix), allow(unused_variables))]
fn sync(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

/// The folder of one document.
struct Shelf(PathBuf);
impl Shelf {
    fn of(&self, actor: ActorId, generation: Uuid) -> PathBuf {
        self.0
            .join(actor.0.to_string())
            .join(generation.to_string())
    }
    /// Keep a copy, or put it in the place of an older one with the same number. Either the
    /// old or the new one is there, also when the server stops in between.
    fn put(&self, dir: &Path, id: Uuid, bytes: &[u8], limit: u64) -> Result<()> {
        let (mut mine, mut count, mut total) = (0, 0, bytes.len() as u64);
        for person in inside(&self.0)? {
            for other in inside(&person)? {
                for (known, size) in copies(&other)? {
                    if other == dir && known == id {
                        continue;
                    }
                    count += 1;
                    total += size;
                    mine += usize::from(other == dir);
                }
            }
        }
        if mine >= MINE || count >= ALL {
            return Err(MANY);
        }
        if total > limit.min(TOTAL) {
            return Err(LIMIT);
        }
        fs::create_dir_all(dir)?;
        let draft = dir.join(DRAFT);
        let mut file = fs::File::create(&draft)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&draft, dir.join(id.to_string()))?;
        Ok(sync(dir)?)
    }
    /// Remove what belongs to no generation of the policy.
    fn sweep(&self, policy: &Value) -> Result<()> {
        for person in inside(&self.0)? {
            let name = person.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let current = policy["recovery"][name]["generation"].as_str();
            for dir in inside(&person)? {
                if dir.file_name().and_then(|n| n.to_str()) != current {
                    gone(fs::remove_dir_all(&dir))?;
                }
            }
            if current.is_none() {
                gone(fs::remove_dir_all(&person))?;
            }
        }
        Ok(())
    }
}

impl Store {
    fn shelf(&self, id: Uuid) -> Shelf {
        Shelf(self.cfg.root.join("recovery").join(id.to_string()))
    }

    /// End the generations of all who may not edit any more, also of those whose grant ran out
    /// without anybody taking it back or whose membership of the workspace or the organization
    /// had a break, and remove what was kept under them. Otherwise it would count against the
    /// people who are left. Answers the policy as it is then, for somebody who may edit now.
    ///
    /// Everything happens under the lock of the policy. Nobody can be given a new generation
    /// between the reading and the removal, so no copy of a grant that holds is taken for an
    /// old one. If the transaction fails after all, only what had ended is gone.
    ///
    /// The role of the Drive does not see the organization, so its memberships come over the
    /// connection of the sign-in, for everybody at once. They have to be read with the lock
    /// held: read before it, they could be older than a generation that was made meanwhile.
    fn prune(
        &self,
        tx: &mut PgDriveTx<'_>,
        id: Uuid,
        who: &auth::Account,
    ) -> Result<(Access, Value)> {
        let row = tx.live_access(id, who.actor, true)?;
        let editors = tx.live_editors(id)?;
        let people: Vec<Uuid> = editors.keys().copied().collect();
        let accounts = self.tenures(&people)?;
        // Also for whoever asks: their account may have had a break since they were let in.
        if accounts.get(&who.actor.0) != Some(&who.tenure) {
            return Err(DENIED);
        }
        let mut policy: Value = serde_json::from_str(&row.policy).map_err(|_| BUSY)?;
        if let Some(all) = policy.get_mut("recovery").and_then(Value::as_object_mut) {
            let before = all.len();
            all.retain(|person, entry| {
                let known = branch(person)
                    .and_then(|person| Some((editors.get(&person)?, accounts.get(&person)?)));
                known.is_some_and(|(member, account)| {
                    entry["member"] == json!(member) && entry["account"] == json!(account)
                })
            });
            if all.len() != before {
                tx.live_save(id, &policy.to_string(), row.notes.as_deref())?;
            }
        }
        self.shelf(id).sweep(&policy)?;
        Ok((row, policy))
    }

    /// The generation of somebody who may edit, and a new one if they have none.
    fn generation(&self, id: Uuid, who: &auth::Account) -> Result<Uuid> {
        let actor = who.actor;
        self.drive(actor, |tx| {
            let (row, mut meta) = self.prune(tx, id, who)?;
            let key = actor.0.to_string();
            if let Some(known) = kept(&meta, who, row.tenure) {
                return Ok(known);
            }
            if meta["recovery"]
                .as_object()
                .is_some_and(|all| all.len() >= PEOPLE && !all.contains_key(&key))
            {
                return Err(MANY);
            }
            let made = uuid()?;
            meta["recovery"][&key] =
                json!({"generation":made,"member":row.tenure,"account":who.tenure});
            tx.live_save(id, &meta.to_string(), row.notes.as_deref())?;
            Ok(made)
        })
    }

    /// Whether somebody may edit now and has this very generation. Read anew.
    pub(super) fn holds(&self, id: Uuid, who: &auth::Account, generation: Uuid) -> Result<bool> {
        let row = self.drive(who.actor, |tx| Ok(tx.live_access(id, who.actor, false)?))?;
        let policy: Value = serde_json::from_str(&row.policy).map_err(|_| BUSY)?;
        Ok(kept(&policy, who, row.tenure) == Some(generation))
    }

    pub(super) fn recover(
        &self,
        id: Uuid,
        head: &RequestHead,
        rest: &str,
        data: &[u8],
    ) -> Result<Response> {
        if self.account(head)?.is_none() {
            return Err(LOGIN);
        }
        let who = self.visitor(id, head)?;
        let account = who.account.as_ref().ok_or(DENIED)?;
        let actor = account.actor;
        if !edits(who.role) {
            return Err(DENIED);
        }
        let shelf = self.shelf(id);
        if rest == "/key" {
            // Rows from before keys like this one know their writer only by the older name. Whoever
            // names the account knows of `sole` too, and leaves them alone if it is false. A
            // browser that does not would take them for its own, whoever wrote them. This answer
            // makes it wait and delete nothing, until the page is loaded again.
            let sole = self.sole(&account.subject)?;
            if !sole && policy::meant(head)?.is_none() {
                return Err(Failure(409, "writer"));
            }
            let generation = self.generation(id, account)?;
            let parts = [id, actor.0, generation].map(Uuid::into_bytes);
            let material = self
                .cfg
                .keys
                .mac(KeyPurpose::LiveRecovery, &[&parts[0], &parts[1], &parts[2]]);
            return Ok(json_reply(
                200,
                // `material` is of this account alone, whoever else has the name.
                json!({"generation":generation,"material":hex(material.as_bytes()),
                    "actor":policy::former(id, account),"sole":sole}),
            ));
        }
        let policy: Value = serde_json::from_str(&who.access.policy).map_err(|_| BUSY)?;
        let current = kept(&policy, account, who.access.tenure);
        let Some(copy) = rest.strip_prefix('/').and_then(branch) else {
            let kept = match current {
                Some(generation) => copies(&shelf.of(actor, generation))?,
                None => Vec::new(),
            };
            let ids: Vec<Uuid> = kept.into_iter().map(|(id, _)| id).collect();
            return Ok(json_reply(200, json!({"branches":ids})));
        };
        let missing = Failure(404, "missing");
        if head.method == Method::Get {
            let dir = shelf.of(actor, current.ok_or(missing)?);
            return match fs::read(dir.join(copy.to_string())) {
                Ok(bytes) => Ok(reply(200, "application/octet-stream", bytes)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Err(missing),
                Err(_) => Err(BUSY),
            };
        }
        // A tab that still holds the key of an earlier grant must not write under this one.
        let given = head.single_header("recovery-generation").ok().flatten();
        let generation = current
            .filter(|current| given == Some(current.to_string().as_str()))
            .ok_or(DENIED)?;
        let dir = shelf.of(actor, generation);
        if head.method == Method::Put {
            let kind = head.single_header("content-type").ok().flatten();
            if kind != Some("application/octet-stream")
                || !SIZE.contains(&data.len())
                || data[0] != 1
            {
                return Err(INVALID);
            }
            // Only what belongs to people who may edit now counts against the limits.
            let (row, policy) = self.drive(actor, |tx| self.prune(tx, id, account))?;
            if kept(&policy, account, row.tenure) != Some(generation) {
                return Err(DENIED);
            }
            shelf.put(&dir, copy, data, row.limit as u64)?;
        } else {
            gone(fs::remove_file(dir.join(copy.to_string())))?;
        }
        Ok(json_reply(200, json!({"ok":true})))
    }

    /// After the owner changed who may edit, or stopped sharing: nothing is kept of those who
    /// may not any more. It is out of reach already, so a failure undoes nothing.
    pub(super) fn forget(&self, id: Uuid, owner: &auth::Account, stopped: bool) {
        let shelf = self.shelf(id);
        let result = if stopped {
            gone(fs::remove_dir_all(&shelf.0))
        } else {
            self.drive(owner.actor, |tx| self.prune(tx, id, owner).map(|_| ()))
        };
        if result.is_err() {
            tracing::warn!(name:"live.recovery.forget_failed", accepted = false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_are_counted_replaced_and_swept() {
        let root = tempfile::tempdir().unwrap();
        let shelf = Shelf(root.path().join("doc"));
        let person = |n: u128| ActorId(Uuid::from_u128(n));
        let (old, new) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let id = |n: u128| Uuid::from_u128(100 + n);
        let mine = shelf.of(person(1), new);
        let code = |result: Result<()>| result.err().map(|e| e.0);
        assert!(copies(&mine).unwrap().is_empty());
        for n in 0..8 {
            assert_eq!(code(shelf.put(&mine, id(n), &[1; 100], 2000)), None);
        }
        assert_eq!(code(shelf.put(&mine, id(8), &[1; 100], 2000)), Some(429));
        // The same number again is no further copy, and its old bytes do not count.
        assert_eq!(code(shelf.put(&mine, id(0), &[2; 1300], 2000)), None);
        assert_eq!(code(shelf.put(&mine, id(0), &[3; 1301], 2000)), Some(413));
        assert_eq!(fs::read(mine.join(id(0).to_string())).unwrap(), [2; 1300]);
        assert_eq!(copies(&mine).unwrap().len(), 8);
        // Nobody else fills the document for everybody.
        for n in 2..5 {
            let dir = shelf.of(person(n), new);
            for m in 0..8 {
                assert_eq!(code(shelf.put(&dir, id(m), &[1; 30], TOTAL)), None);
            }
        }
        let fifth = shelf.of(person(5), new);
        assert_eq!(code(shelf.put(&fifth, id(0), &[1; 30], TOTAL)), Some(429));

        let earlier = shelf.of(person(1), old);
        fs::create_dir_all(&earlier).unwrap();
        fs::write(earlier.join(id(0).to_string()), "old").unwrap();
        let mut policy = json!({"recovery":{}});
        policy["recovery"][person(1).0.to_string()] = json!({"generation":new});
        assert_eq!(code(shelf.sweep(&policy)), None);
        assert!(!earlier.exists() && mine.exists());
        assert_eq!(inside(&shelf.0).unwrap().len(), 1);
        // A policy from before there was any of this.
        assert_eq!(code(shelf.sweep(&json!({}))), None);
        assert!(inside(&shelf.0).unwrap().is_empty());
    }
}

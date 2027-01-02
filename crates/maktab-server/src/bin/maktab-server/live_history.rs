//! What a document was and what waits in it for somebody: its versions, unread mentions and
//! the cells that two people wrote without knowing of each other. The words of a version are
//! in the log of the room. All the rest is one record, sealed like the comments.
use super::policy::{handle, only, Visitor};
use super::*;
use maktab_collab::identity::mint_random_peer_id;
use maktab_crypto::{KeyPurpose, SealedBox};
use maktab_protocol::OperationId;
use serde::{Deserialize, Deserializer, Serialize};

/// In one answer.
const SHOWN: usize = 100;
const LABEL: usize = 120;
/// Kept for one document. Beyond that the oldest go, automatic versions first.
const VERSIONS: usize = 500;
const MENTIONS: usize = 1000;
const CLASHES: usize = 200;
const CLASH_BYTES: usize = 1_000_000;
/// Values put back that can still be undone. That is offered right after it was done.
const PUT_BACK: usize = 200;
/// The changes that a recovered value may go on top of: an undoing, and what went on top of it.
const OVER: usize = 16;
/// The largest whole number that a browser reads back as it was.
const SAFE: u64 = 9_007_199_254_740_991;
/// How many changes are compared after a restart, at most.
const LOOK_BACK: u64 = 1000;

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Auto,
    Named,
    Restore,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Version {
    rev: u64,
    kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    /// Their name in this document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restored_from: Option<u64>,
    at: u64,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Mention {
    to: Vec<ActorId>,
    thread: Uuid,
    comment: Uuid,
    at: u64,
}

#[derive(Clone, Deserialize, Serialize)]
struct Clash {
    rev: u64,
    actor: String,
    target: EntityId,
    cell: String,
    lost: String,
    kept: Option<String>,
    /// The change that wrote to the cell last, and what a decision names: after another write it
    /// is about a cell that nobody has looked at, whatever that reads.
    #[serde(default)]
    written: u64,
    /// What stands there now came after the two.
    #[serde(default)]
    replaced: bool,
}

/// A version that is being brought back. It is noted before the document is written: if all
/// ends in between, the log says whether it was, and the list of versions is put right.
#[derive(Clone, Deserialize, Serialize)]
struct Restoring {
    op: Uuid,
    from: u64,
    head: u64,
    actor: String,
    at: u64,
}

/// A change that puts the other value of a conflict back, or one that undoes that or goes on top of
/// it. It is noted before it is written, and that may fail. Its number can be used again then, for a
/// change of any kind. `peer` cannot: only what this attempt has written is from that writer.
#[derive(Clone, Deserialize, Serialize)]
struct PutBack {
    op: Uuid,
    peer: PeerId,
}

/// Only what names the writer as well can be undone. Anything else here was noted by a server that
/// did not write that down yet. It says too little to go by, and the rest of the record is as good
/// as ever, so it is left out.
fn put_back<'de, D: Deserializer<'de>>(from: D) -> std::result::Result<Vec<PutBack>, D::Error> {
    let noted = Option::<Vec<Value>>::deserialize(from)?.unwrap_or_default();
    Ok(noted
        .into_iter()
        .filter_map(|entry| serde_json::from_value(entry).ok())
        .collect())
}

fn cell<'a>(doc: &'a SemanticDoc, target: EntityId, key: &str) -> Option<&'a str> {
    Some(doc.nodes.get(&target)?.attrs.get(key)?.as_str())
}

impl Clash {
    fn is(&self, target: EntityId, cell: &str, lost: &str) -> bool {
        self.target == target && self.cell == cell && self.lost == lost
    }
    /// It has been put back, or there is no such cell any more.
    fn over(&self, doc: &SemanticDoc) -> bool {
        !doc.nodes.contains_key(&self.target)
            || cell(doc, self.target, &self.cell).unwrap_or_default() == self.lost
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct History {
    /// By revision.
    versions: Vec<Version>,
    /// As they were written.
    mentions: Vec<Mention>,
    clashes: Vec<Clash>,
    /// The last revision whose cells were compared with those before it.
    reviewed: u64,
    restoring: Option<Restoring>,
    /// The changes that put the other value of a conflict back into its cell, as they were asked
    /// for. Only such a change can be undone by its number.
    #[serde(deserialize_with = "put_back")]
    put_back: Vec<PutBack>,
    /// The changes that undid one of those, and what went on top of them. A recovered value may go
    /// on top of these only.
    #[serde(deserialize_with = "put_back")]
    undone: Vec<PutBack>,
}

impl History {
    fn keep(&mut self, version: Version) {
        match self
            .versions
            .binary_search_by_key(&version.rev, |held| held.rev)
        {
            Ok(at) if version.kind == Kind::Named => {
                let held = &mut self.versions[at];
                held.label = version.label;
                held.actor = version.actor;
                if held.kind == Kind::Auto {
                    held.kind = Kind::Named;
                }
            }
            // It was named, or got a place by itself, before the list was put right.
            Ok(at) if version.kind == Kind::Restore => {
                let held = &mut self.versions[at];
                held.kind = Kind::Restore;
                held.restored_from = version.restored_from;
                held.actor = held.actor.take().or(version.actor);
            }
            // An automatic one says nothing new.
            Ok(_) => {}
            Err(at) => self.versions.insert(at, version),
        }
    }

    fn auto(&mut self, rev: u64) {
        if rev > 0 {
            self.keep(Version {
                rev,
                kind: Kind::Auto,
                label: None,
                actor: None,
                restored_from: None,
                at: SystemClock.now_ms(),
            });
        }
    }

    fn trim(&mut self) {
        while self.versions.len() > VERSIONS {
            let plain = |version: &Version| version.kind == Kind::Auto;
            let at = self.versions.iter().position(plain);
            self.versions.remove(at.unwrap_or(0));
        }
        let surplus = self.mentions.len().saturating_sub(MENTIONS);
        self.mentions.drain(..surplus);
        let size = |clash: &Clash| clash.lost.len() + clash.kept.as_ref().map_or(0, String::len);
        let mut surplus = self.clashes.len().saturating_sub(CLASHES);
        let mut bytes: usize = self.clashes[surplus..].iter().map(size).sum();
        for clash in &self.clashes[surplus..] {
            if bytes <= CLASH_BYTES {
                break;
            }
            bytes -= size(clash);
            surplus += 1;
        }
        self.clashes.drain(..surplus);
        for noted in [&mut self.put_back, &mut self.undone] {
            let surplus = noted.len().saturating_sub(PUT_BACK);
            noted.drain(..surplus);
        }
    }

    /// The cells that somebody still has to decide, the newest first.
    fn open(&self, doc: &SemanticDoc) -> Vec<&Clash> {
        let mut open: Vec<&Clash> = Vec::new();
        for clash in self.clashes.iter().rev() {
            let known = open
                .iter()
                .any(|other| other.is(clash.target, &clash.cell, &clash.lost));
            if !known && !clash.over(doc) {
                open.push(clash);
            }
        }
        open
    }

    /// Newest first, a page at a time. The document as it began is the last one.
    fn page(&self, before: Option<u64>, head: u64) -> Value {
        let older = |version: &&Version| before.is_none_or(|rev| version.rev < rev);
        let found: Vec<&Version> = self
            .versions
            .iter()
            .rev()
            .filter(older)
            .take(SHOWN + 1)
            .collect();
        let more = found.len() > SHOWN;
        let mut versions: Vec<Value> = found.iter().take(SHOWN).map(|held| json!(held)).collect();
        let last = more.then(|| found[SHOWN - 1].rev);
        if !more {
            versions.push(json!({"rev":0,"kind":"original"}));
        }
        json!({"head":head,"versions":versions,"before":last})
    }
}

impl Store {
    fn recall(&self, tx: &mut PgDriveTx<'_>, id: Uuid) -> Result<History> {
        let Some(bytes) = tx.live_history(id)? else {
            return Ok(History::default());
        };
        let raw = self
            .cfg
            .keys
            .key(KeyPurpose::ShareMailboxBox)
            .open(
                &[b"history", id.as_bytes()],
                &SealedBox::from_bytes(bytes.clone()),
            )
            .map_err(|_| BUSY)?;
        serde_json::from_slice(raw.expose()).map_err(|_| BUSY)
    }

    fn retain(&self, tx: &mut PgDriveTx<'_>, id: Uuid, history: &mut History) -> Result<()> {
        history.trim();
        let data = serde_json::to_vec(history).map_err(|_| BUSY)?;
        let sealed = self
            .cfg
            .keys
            .key(KeyPurpose::ShareMailboxBox)
            .seal(&OsRandom, &[b"history", id.as_bytes()], &data)
            .map_err(|_| BUSY)?;
        Ok(tx.live_keep_history(id, sealed.as_bytes())?)
    }

    fn history(&self, id: Uuid) -> Result<History> {
        self.drive(ActorId(Uuid::nil()), |tx| self.recall(tx, id))
    }

    /// Change the record under the lock that every change of it is made under.
    fn note<T>(&self, id: Uuid, change: impl FnOnce(&mut History) -> Result<T>) -> Result<T> {
        self.drive(ActorId(Uuid::nil()), |tx| {
            tx.live_hold()?;
            let mut history = self.recall(tx, id)?;
            let value = change(&mut history)?;
            self.retain(tx, id, &mut history)?;
            Ok(value)
        })
    }

    /// Before an undoing, or what goes on top of one, is written: its number and its writer.
    fn undoing(&self, id: Uuid, op: Uuid, peer: PeerId) -> Result<()> {
        self.note(id, |history| {
            history.undone.retain(|held| held.op != op);
            history.undone.push(PutBack { op, peer });
            Ok(())
        })
    }

    /// Remember that a comment names somebody, in the transaction that writes the comment.
    pub(super) fn call(
        &self,
        tx: &mut PgDriveTx<'_>,
        id: Uuid,
        to: Vec<ActorId>,
        thread: Uuid,
        comment: Uuid,
    ) -> Result<Mention> {
        let mut history = self.recall(tx, id)?;
        // No two at the same time, so that a page of them ends in one place.
        let last = history.mentions.last().map_or(0, |mention| mention.at + 1);
        let mention = Mention {
            to,
            thread,
            comment,
            at: SystemClock.now_ms().max(last),
        };
        history.mentions.push(mention.clone());
        self.retain(tx, id, &mut history)?;
        Ok(mention)
    }
}

/// What a room has looked at. After a restart the record says how far that was.
#[derive(Default)]
pub(super) struct Review {
    /// The app has cells. Asked once: it never changes.
    grid: Option<bool>,
    reviewed: Option<u64>,
    contested: bool,
}

impl Room {
    /// Look at what was written since the last time for cells that two people wrote at once,
    /// and at the open ones for a value that somebody has put back.
    pub(super) fn compare(&mut self, store: &Store, id: Uuid) -> Result<()> {
        let head = self.actor.room().head_lsn;
        if self.review.reviewed == Some(head) {
            return Ok(());
        }
        let grid = match self.review.grid {
            Some(grid) => grid,
            None => model::surface(&self.actor.project()?)? == Surface::Jadawel,
        };
        self.review.grid = Some(grid);
        if !grid {
            self.review.reviewed = Some(head);
            return Ok(());
        }
        let since = match self.review.reviewed {
            Some(rev) => rev,
            None => {
                let held = store.history(id)?;
                self.review.contested = !held.clashes.is_empty();
                held.reviewed
            }
        };
        let from = since.max(head.saturating_sub(LOOK_BACK));
        let cells = |key: &str| key.starts_with("c:");
        let found = self.actor.cell_conflicts(from, cells)?;
        if !found.is_empty() || self.review.contested {
            let written = self.actor.cells_written(from, cells)?;
            // A value that lost was written as well, though it never showed.
            let unseen: BTreeSet<(u64, EntityId, String)> = found
                .iter()
                .filter(|clash| !clash.won)
                .map(|clash| (clash.rev, clash.target, clash.cell.clone()))
                .collect();
            let names = store.subjects(&found.iter().map(|c| c.actor.0).collect::<Vec<_>>())?;
            let doc = self.actor.project()?;
            self.review.contested = store.note(id, |history| {
                for clash in found {
                    // A value that lost again is asked about again, with what stands there now.
                    history
                        .clashes
                        .retain(|old| !old.is(clash.target, &clash.cell, &clash.lost));
                    history.clashes.push(Clash {
                        rev: clash.rev,
                        actor: names
                            .get(&clash.actor)
                            .map(|(issuer, subject)| handle(id, issuer.as_deref(), subject))
                            .unwrap_or_default(),
                        target: clash.target,
                        cell: clash.cell,
                        lost: clash.lost,
                        kept: clash.kept,
                        written: clash.rev,
                        replaced: false,
                    });
                }
                for clash in &mut history.clashes {
                    clash.written = clash.written.max(clash.rev);
                    // What nobody compared may have written anything.
                    if from > since && clash.written <= from {
                        (clash.written, clash.replaced) = (from, true);
                    }
                    let place = (clash.target, clash.cell.clone());
                    for rev in written.get(&place).into_iter().flatten() {
                        if *rev > clash.written {
                            clash.written = *rev;
                            let cell = (*rev, place.0, place.1.clone());
                            clash.replaced |= !unseen.contains(&cell);
                        }
                    }
                }
                history.clashes.retain(|clash| !clash.over(&doc));
                history.reviewed = head;
                Ok(!history.clashes.is_empty())
            })?;
        }
        self.review.reviewed = Some(head);
        Ok(())
    }

    /// Give this moment a place in the list of versions.
    pub(super) fn milestone(&mut self, store: &Store, id: Uuid) -> Result<()> {
        let head = self.actor.room().head_lsn;
        if head == 0 {
            return Ok(());
        }
        self.compare(store, id)?;
        store.note(id, |history| {
            history.auto(head);
            history.reviewed = head;
            Ok(())
        })
    }

    /// The requests about earlier versions, mentions, people and cells. Who may make which
    /// one is decided before this.
    pub(super) fn past(
        &mut self,
        store: &Store,
        id: Uuid,
        who: &Visitor,
        leaf: &str,
        head: &RequestHead,
        body: Option<Value>,
    ) -> Result<Response> {
        let rev = self.actor.room().head_lsn;
        let account = who.account.as_ref().ok_or(DENIED)?;
        match (leaf, body) {
            ("versions", None) => {
                // Earlier words are for readers only if the owner says so.
                if !who.history {
                    return Err(DENIED);
                }
                if let Some(asked) = number(head, "rev")? {
                    if asked > rev {
                        return Err(INVALID);
                    }
                    let doc = self.actor.past(asked)?;
                    let page = model::projection(&doc, who.role, asked, Value::Null)?;
                    let mut out = json!({"rev":asked,"head":rev});
                    for key in ["app", "revision", "nodes"] {
                        if let Some(value) = page.get(key) {
                            out[key] = value.clone();
                        }
                    }
                    return Ok(json_reply(200, out));
                }
                let before = number(head, "before")?;
                let mut history = store.history(id)?;
                if history.restoring.is_some() && self.mend(store, id) {
                    history = store.history(id)?;
                }
                Ok(json_reply(200, history.page(before, rev)))
            }
            ("versions", Some(body)) => {
                only(&body, &["label", "rev"])?;
                let label = body["label"].as_str().unwrap_or_default().trim();
                if label.is_empty()
                    || label.chars().count() > LABEL
                    || label.chars().any(char::is_control)
                {
                    return Err(INVALID);
                }
                let named = match body.get("rev") {
                    None => rev,
                    Some(value) => value
                        .as_u64()
                        .filter(|n| (1..=rev).contains(n))
                        .ok_or(INVALID)?,
                };
                // The first version has a place of its own in the list.
                if rev == 0 {
                    return Err(UNCHANGED);
                }
                let version = Version {
                    rev: named,
                    kind: Kind::Named,
                    label: Some(label.to_owned()),
                    actor: Some(who.actor.clone()),
                    restored_from: None,
                    at: SystemClock.now_ms(),
                };
                store.note(id, |history| {
                    let taken = history.versions.iter().filter(|v| v.label.is_some());
                    if taken.count() >= VERSIONS {
                        return Err(LIMIT);
                    }
                    history.keep(version);
                    Ok(())
                })?;
                Ok(json_reply(200, json!({"rev":named})))
            }
            ("restore", Some(body)) => self.restore(store, id, who, &body),
            ("settle", Some(body)) => self.settle(store, id, who, &body),
            ("conflicts", None) => {
                self.compare(store, id)?;
                let history = store.history(id)?;
                let open = history.open(&self.actor.project()?);
                Ok(json_reply(200, json!({ "cellConflicts": open })))
            }
            ("people", None) => {
                let roles = store.drive(account.actor, |tx| Ok(tx.live_roles(id)?))?;
                let ids: Vec<Uuid> = roles.iter().map(|(actor, _)| actor.0).collect();
                let names = store.subjects(&ids)?;
                let people: Vec<Value> = roles
                    .into_iter()
                    .filter_map(|(actor, role)| {
                        let (issuer, subject) = names.get(&actor)?;
                        let handle = handle(id, issuer.as_deref(), subject);
                        let online = self.peers.values().any(|peer| peer.name == handle);
                        Some(
                            json!({"handle":handle,"role":role,"you":actor==account.actor,
                            "online":online}),
                        )
                    })
                    .take(SHOWN * 5)
                    .collect();
                Ok(json_reply(200, json!({ "people": people })))
            }
            ("mentions", None) => {
                let after = cursor(head)?;
                let mut held = store.history(id)?.mentions;
                held.retain(|mention| {
                    mention.to.contains(&account.actor)
                        && after.is_none_or(|last| (mention.at, mention.comment) < last)
                });
                held.sort_unstable_by_key(|mention| (mention.at, mention.comment));
                let shown: Vec<Value> = held
                    .iter()
                    .rev()
                    .take(SHOWN)
                    .map(|mention| json!({"thread":mention.thread,"comment":mention.comment}))
                    .collect();
                let more = held.len().checked_sub(SHOWN).filter(|left| *left > 0);
                let next = more.map(|left| format!("{}_{}", held[left].at, held[left].comment));
                Ok(json_reply(200, json!({"mentions":shown,"nextCursor":next})))
            }
            ("mentions", Some(body)) => {
                only(&body, &["comment"])?;
                let comment = operation(&body["comment"])?;
                store.note(id, |history| {
                    for mention in &mut history.mentions {
                        if mention.comment == comment {
                            mention.to.retain(|person| *person != account.actor);
                        }
                    }
                    history.mentions.retain(|mention| !mention.to.is_empty());
                    Ok(())
                })?;
                Ok(json_reply(200, json!({"ok":true})))
            }
            _ => Err(DENIED),
        }
    }

    /// The revision that this person has made with this change, if it is there.
    fn made(&self, op: Uuid, who: &Visitor) -> Result<Option<u64>> {
        let me = who.account.as_ref().ok_or(DENIED)?.actor;
        match self.actor.receipt(OperationId(op))? {
            None => Ok(None),
            Some((actor, rev)) if actor == me => Ok(Some(rev)),
            Some(_) => Err(DENIED),
        }
    }

    /// The answer to a change that was made already. A request may be sent again.
    fn answered(&self, op: Uuid, who: &Visitor) -> Result<Option<Response>> {
        let rev = self.made(op, who)?;
        Ok(rev.map(|rev| json_reply(200, json!({ "rev": rev }))))
    }

    /// Give a version that was brought back its place in the list, if the document has it. Says
    /// whether the list is right now. If not, the next request that needs it tries again.
    fn mend(&self, store: &Store, id: Uuid) -> bool {
        let mend = || -> Result<()> {
            let Some(asked) = store.history(id)?.restoring else {
                return Ok(());
            };
            let written = self.actor.receipt(OperationId(asked.op))?;
            store.note(id, |history| {
                history.restoring = None;
                if let Some((_, rev)) = written {
                    history.auto(asked.head);
                    history.keep(Version {
                        rev,
                        kind: Kind::Restore,
                        label: None,
                        actor: Some(asked.actor),
                        restored_from: Some(asked.from),
                        at: asked.at,
                    });
                }
                Ok(())
            })
        };
        let mended = mend();
        if mended.is_err() {
            tracing::warn!(name:"live.version.failed", accepted = false);
        }
        mended.is_ok()
    }

    /// What a version looked like becomes the newest change. All that came between stays in
    /// the history, and so do the comments: they are about the document and not a part of it.
    fn restore(
        &mut self,
        store: &Store,
        id: Uuid,
        who: &Visitor,
        body: &Value,
    ) -> Result<Response> {
        only(body, &["id", "rev", "expected"])?;
        let head = self.actor.room().head_lsn;
        let op = operation(&body["id"])?;
        let rev = body["rev"].as_u64().filter(|rev| *rev <= head);
        let rev = rev.ok_or(INVALID)?;
        let expected = body["expected"].as_u64().ok_or(INVALID)?;
        // What an earlier request left open, which may be this one.
        if !self.mend(store, id) {
            return Err(BUSY);
        }
        if let Some(answer) = self.answered(op, who)? {
            return Ok(answer);
        }
        // Somebody wrote since this person looked. They should see that before it is put away.
        if expected != head {
            return Ok(json_reply(409, json!({"error":"changed","head":head})));
        }
        let then = self.actor.past(rev)?;
        let session = who.session(&self.actor, uuid()?, PeerId(2))?;
        store.note(id, |history| {
            history.restoring = Some(Restoring {
                op,
                from: rev,
                head,
                actor: who.actor.clone(),
                at: SystemClock.now_ms(),
            });
            Ok(())
        })?;
        let made = self
            .actor
            .bring_back(session, OperationId(op), &then, &OsRandom);
        // The document is written by now, or it is as it was. The list follows it, now or later.
        self.mend(store, id);
        let next = made?.ok_or(UNCHANGED)?;
        Ok(json_reply(200, json!({"rev":next})))
    }

    /// Whoever settles a conflict keeps what stands in the cell, or with `restore` puts the
    /// other value there. Then nobody is asked again. `kept` is what the cell had on their
    /// screen, and `written` the change that this came with.
    fn settle(&mut self, store: &Store, id: Uuid, who: &Visitor, body: &Value) -> Result<Response> {
        if body.get("undo").is_some() {
            return self.unsettle(store, id, who, body);
        }
        if body.get("over").is_some() {
            return self.recover(store, id, who, body);
        }
        only(
            body,
            &["id", "target", "cell", "lost", "kept", "written", "restore"],
        )?;
        let op = operation(&body["id"])?;
        let target = EntityId(operation(&body["target"])?);
        let (Some(key), Some(lost)) = (body["cell"].as_str(), body["lost"].as_str()) else {
            return Err(INVALID);
        };
        let restore = match body.get("restore") {
            None => false,
            Some(value) => value.as_bool().ok_or(INVALID)?,
        };
        let kept = match body.get("kept") {
            None if !restore => None,
            Some(Value::Null) => Some(None),
            Some(Value::String(kept)) => Some(Some(kept.as_str())),
            _ => return Err(INVALID),
        };
        let written = body["written"].as_u64().ok_or(INVALID)?;
        // What was put back can be undone by this number.
        let done = |rev: u64| {
            let mut out = json!({ "rev": rev });
            if restore {
                out["undo"] = json!(op);
            }
            json_reply(200, out)
        };
        if let Some(rev) = self.made(op, who)? {
            return Ok(done(rev));
        }
        self.compare(store, id)?;
        let history = store.history(id)?;
        let doc = self.actor.project()?;
        let open = history.open(&doc);
        let clash = open
            .into_iter()
            .find(|clash| clash.is(target, key, lost))
            .ok_or(Failure(409, "settled"))?;
        // Somebody wrote there since the conflict, or since this person looked. That is not
        // theirs to put away unseen, not even if the cell reads as it did before. All requests
        // go one after the other, so nothing comes in between.
        let now = cell(&doc, target, key);
        if written != clash.written
            || kept.is_some_and(|kept| kept != now)
            || restore && (clash.replaced || clash.kept.as_deref() != now)
        {
            return Err(CHANGED);
        }
        let rev = if restore {
            let session = who.session(&self.actor, uuid()?, PeerId(2))?;
            let peer = mint_random_peer_id().map_err(|_| BUSY)?;
            store.note(id, |history| {
                history.put_back.retain(|held| held.op != op);
                history.put_back.push(PutBack { op, peer });
                Ok(())
            })?;
            self.actor.write_attribute(
                session,
                OperationId(op),
                peer,
                (target, key),
                // An emptied cell is listed as an empty value.
                Some(lost).filter(|lost| !lost.is_empty()),
                &OsRandom,
            )?
        } else {
            self.actor.room().head_lsn
        };
        self.review.contested = store.note(id, |history| {
            history.clashes.retain(|clash| !clash.is(target, key, lost));
            Ok(!history.clashes.is_empty())
        })?;
        // What stands in the cell may be the same as before, so nothing else would tell them.
        for peer in self.peers.values_mut() {
            peer.notices.push(json!({"kind":"conflicts"}));
        }
        Ok(done(rev))
    }

    /// Take back what the change `undo` put into a cell, for the one who made it, and only while
    /// that is what the cell has from. Anybody's later write keeps it, even one of the same words
    /// and one that lost to it. What the cell had before comes from the history and not from the
    /// request. All requests and edits go one after the other, so nothing comes in between. `by` in
    /// the answer is the writer of that alone: whoever wrote in the cell without knowing of it can
    /// tell by that what stands there.
    fn unsettle(
        &mut self,
        store: &Store,
        id: Uuid,
        who: &Visitor,
        body: &Value,
    ) -> Result<Response> {
        only(body, &["id", "undo", "target", "cell"])?;
        let op = operation(&body["id"])?;
        let undo = operation(&body["undo"])?;
        let target = EntityId(operation(&body["target"])?);
        let key = body["cell"].as_str().ok_or(INVALID)?;
        if let Some(rev) = self.made(op, who)? {
            return self.undone(rev);
        }
        let rev = self.made(undo, who)?.ok_or(CHANGED)?;
        // An edit, a version that was brought back and another undoing have numbers as well. They
        // can even have this one, if putting the value back failed when it was first asked for.
        let writer = self.actor.writer(rev)?;
        let held = store.history(id)?.put_back;
        if !held.iter().any(|it| it.op == undo && it.peer == writer) {
            return Err(CHANGED);
        }
        let earlier = rev.saturating_sub(1);
        let cells = |name: &str| name.starts_with("c:") && name == key;
        let written = self.actor.cells_written(earlier, cells)?;
        let here = self.actor.project()?.nodes.contains_key(&target);
        let writes = written.get(&(target, key.to_owned())).map(Vec::as_slice);
        if !here || writes != Some(&[rev][..]) {
            return Err(CHANGED);
        }
        let was = cell(&self.actor.past(earlier)?, target, key).map(str::to_owned);
        let session = who.session(&self.actor, uuid()?, PeerId(2))?;
        let peer = mint_random_peer_id().map_err(|_| BUSY)?;
        store.undoing(id, op, peer)?;
        let next = self.actor.write_attribute(
            session,
            OperationId(op),
            peer,
            (target, key),
            was.as_deref(),
            &OsRandom,
        )?;
        self.undone(next)
    }

    /// Put on top of an undoing what the same person wrote in that cell without having seen it, and
    /// what lost to it only by the clock. `over` names the changes that it may go on top of: the
    /// undoing, and what went on top of it in this way. The cell has to have its value from one of
    /// them, which this person asked for. What else `over` names counts for nothing. Anybody's later
    /// write keeps it, also one of the same words: it is another change. So if the cell reads like
    /// that already and has it from one of these, it is written all the same: an older request of
    /// this person that is still on its way would go on top of it otherwise. If it has it from
    /// anybody else, there is nothing to do. `grant` is the recovery generation that it was
    /// written under.
    ///
    /// All requests and edits go one after the other. The access of the room is read before the
    /// grant, and the log takes the change only while that is still the same: whoever ends a grant
    /// or gives another one changes it. A refusal names the revision that it is about: once that
    /// is there, its writer sees what was kept.
    fn recover(
        &mut self,
        store: &Store,
        id: Uuid,
        who: &Visitor,
        body: &Value,
    ) -> Result<Response> {
        only(body, &["id", "over", "target", "cell", "value", "grant"])?;
        let op = operation(&body["id"])?;
        let grant = operation(&body["grant"])?;
        let target = EntityId(operation(&body["target"])?);
        let key = body["cell"].as_str().filter(|key| key.starts_with("c:"));
        let key = key.ok_or(INVALID)?;
        let value = match body.get("value") {
            Some(Value::Null) => None,
            Some(Value::String(value)) => Some(value.as_str()),
            _ => return Err(INVALID),
        };
        let over = body["over"].as_array().ok_or(INVALID)?;
        if over.is_empty() || over.len() > OVER {
            return Err(INVALID);
        }
        let over = over.iter().map(operation).collect::<Result<Vec<Uuid>>>()?;
        if let Some(answer) = self.answered(op, who)? {
            return Ok(answer);
        }
        self.actor.sync_access_from_store()?;
        let account = who.account.as_ref().ok_or(DENIED)?;
        if !store.holds(id, account, grant)? {
            return Err(CHANGED);
        }
        let session = who.session(&self.actor, uuid()?, PeerId(2))?;
        let doc = self.actor.project()?;
        let head = self.actor.room().head_lsn;
        let refused =
            |Failure(status, why)| Ok(json_reply(status, json!({"error":why,"rev":head})));
        // Nothing goes over what another change put there. If it reads like that already, all is
        // well.
        let kept = || {
            if cell(&doc, target, key) == value {
                Ok(json_reply(200, json!({ "rev": head })))
            } else {
                refused(CHANGED)
            }
        };
        let Some(writer) = self.actor.attribute_writer(target, key)? else {
            return kept();
        };
        // Somebody's connection is the writer of all that they sent over it, so to have the same
        // writer says little. An undoing has one of its own, and the record says which. The number
        // alone says nothing either: if the undoing failed, another change can have it by now.
        let undone = store.history(id)?.undone;
        let mut mine = false;
        for made in over {
            if !undone.iter().any(|it| it.op == made && it.peer == writer) {
                continue;
            }
            if let Some((actor, rev)) = self.actor.receipt(OperationId(made))? {
                mine |= actor == account.actor && self.actor.writer(rev)? == writer;
            }
        }
        if !mine || !doc.nodes.contains_key(&target) {
            return kept();
        }
        let peer = mint_random_peer_id().map_err(|_| BUSY)?;
        store.undoing(id, op, peer)?;
        let written = self.actor.write_attribute(
            session,
            OperationId(op),
            peer,
            (target, key),
            value,
            &OsRandom,
        );
        match written {
            Ok(rev) => Ok(json_reply(200, json!({ "rev": rev }))),
            Err(WireErrorCode::BudgetExceeded) => refused(LIMIT),
            Err(code) => Err(code.into()),
        }
    }

    fn undone(&self, rev: u64) -> Result<Response> {
        let PeerId(peer) = self.actor.writer(rev)?;
        Ok(json_reply(200, json!({"rev":rev,"by":{"peer":peer}})))
    }

    /// Tell those who are here that a comment names them.
    pub(super) fn announce(&mut self, mention: &Mention) {
        for peer in self.peers.values_mut() {
            if peer
                .person
                .is_some_and(|person| mention.to.contains(&person))
            {
                peer.notices.push(json!({
                    "kind":"mention","thread":mention.thread,"comment":mention.comment
                }));
            }
        }
    }
}

const UNCHANGED: Failure = Failure(409, "unchanged");

fn operation(value: &Value) -> Result<Uuid> {
    let text = value.as_str().ok_or(INVALID)?;
    Uuid::parse_str(text)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == text)
        .ok_or(INVALID)
}

fn asked(head: &RequestHead, key: &str) -> Result<Option<String>> {
    let query = head.query().unwrap_or_default();
    let pairs = maktab_server::http::parse_query(query).map_err(|_| INVALID)?;
    let found = pairs.into_iter().find(|(name, _)| name == key);
    Ok(found.map(|(_, value)| value))
}
fn digits(text: &str) -> Option<u64> {
    let plain = (1..=16).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    let number = plain.then(|| text.parse::<u64>().ok()).flatten()?;
    (number <= SAFE).then_some(number)
}
fn number(head: &RequestHead, key: &str) -> Result<Option<u64>> {
    asked(head, key)?
        .map(|text| digits(&text).ok_or(INVALID))
        .transpose()
}
/// Where the last page of mentions ended: the time and the comment.
fn cursor(head: &RequestHead) -> Result<Option<(u64, Uuid)>> {
    let read = |text: String| {
        let (at, comment) = text.split_once('_')?;
        Some((digits(at)?, operation(&json!(comment)).ok()?))
    };
    asked(head, "cursor")?
        .map(|text| read(text).ok_or(INVALID))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_with_older_notes_is_read_and_nothing_of_them_can_be_undone() {
        let op = Uuid::from_u128(7);
        let plain =
            json!({"versions":[{"rev":3,"kind":"named","label":"Draft","at":1}],"reviewed":3});
        let read = |notes: Value| {
            let mut record = plain.clone();
            record["put_back"] = notes;
            let record = serde_json::to_vec(&record).unwrap();
            serde_json::from_slice::<History>(&record).unwrap()
        };
        // Numbers alone, something else, and one that says who wrote it.
        let whole = json!({"op":op,"peer":PeerId(9)});
        let history = read(json!([op, Uuid::from_u128(8), {"op":op}, 5, null, whole]));
        assert_eq!((history.versions.len(), history.reviewed), (1, 3));
        assert_eq!(history.put_back.len(), 1);
        assert!(history.put_back[0].op == op && history.put_back[0].peer == PeerId(9));
        // What is written next has only that, and reads the same again.
        let next: History = serde_json::from_slice(&serde_json::to_vec(&history).unwrap()).unwrap();
        assert_eq!(next.put_back.len(), 1);
        for nothing in [json!([op]), json!([]), Value::Null] {
            assert!(read(nothing).put_back.is_empty());
        }
        let older: History = serde_json::from_value(plain).unwrap();
        assert!(older.put_back.is_empty() && older.versions.len() == 1);
        // Nor does such a record say that anything was undone.
        assert!(older.undone.is_empty() && history.undone.is_empty());
    }
}

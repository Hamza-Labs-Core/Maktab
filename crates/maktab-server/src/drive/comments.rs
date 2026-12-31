//! Regional discussions. Every request owns its transaction, including rollback on error.
use super::{
    acl::{AclAuthority, AclTxBackend, Denied, ReceiptRow},
    pg::{map_pg_err, PgDriveTx},
    DriveError, DriveItemRow, DriveTxBackend,
};
use maktab_crypto::{blob::WorkspaceBlobKeys, SecureRandom};
use maktab_protocol::{
    comments::*,
    drive::{DriveErrorCode as Code, DriveScope, EventId, ItemId, Revision},
    sharing::ShareRole,
    ActorId, OperationId,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

type Result<T> = std::result::Result<T, DriveError>;
fn invalid<T>(_: T) -> DriveError {
    Code::InvalidInput.into()
}
fn unavailable<T>(_: T) -> DriveError {
    Code::Unavailable.into()
}
fn window(seconds: i64) -> i64 {
    seconds.div_euclid(300)
}
fn eligible(role: ShareRole, muted: bool) -> bool {
    role >= ShareRole::Viewer && !muted
}
fn next_revision(current: Revision, expected: Revision) -> Result<Revision> {
    if current != expected {
        return Err(Code::RevisionConflict.into());
    }
    current
        .0
        .checked_add(1)
        .map(Revision)
        .ok_or(Code::Conflict.into())
}
/// Supplied by the collaboration engine. Return an error for a stale snapshot.
pub trait AnchorAdapter {
    fn resolve(
        &self,
        scope: DriveScope,
        item: &DriveItemRow,
        binding: &Binding,
    ) -> Result<AnchorState>;
}
pub struct Discussions<'a> {
    pub acl: &'a AclAuthority,
    pub keys: &'a WorkspaceBlobKeys,
    pub rng: &'a dyn SecureRandom,
    pub adapter: &'a dyn AnchorAdapter,
}
#[derive(Serialize)]
pub(super) enum Action {
    List {
        after: Option<Uuid>,
        state: Option<String>,
    },
    Create(Binding, CommentBody),
    Reply(Uuid, CommentBody),
    Resolve(Uuid, Revision, bool),
    Reattach(Uuid, Revision, Binding),
    Mute(bool),
}
#[derive(Serialize, Deserialize)]
struct StoredAnchor {
    schema: u8,
    binding: Binding,
}
#[derive(Serialize, Deserialize)]
struct Outcome {
    thread: Option<Uuid>,
    comment: Option<Uuid>,
}
#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct Reference {
    pub item: ItemId,
    pub thread: Uuid,
    pub revision: Revision,
    pub comment: Option<Uuid>,
    pub recipient: Option<ActorId>,
}

impl Discussions<'_> {
    fn id(&self) -> Result<Uuid> {
        Ok(Uuid::from_bytes(
            maktab_crypto::random_array(self.rng).map_err(unavailable)?,
        ))
    }
    fn scope(&self, tx: &mut PgDriveTx<'_>) -> Result<DriveScope> {
        let s = tx.scoped().scope();
        if (s.tenant_id, s.workspace_id, s.region)
            != (
                self.keys.tenant_id(),
                self.keys.workspace_id(),
                self.keys.region(),
            )
        {
            return Err(Code::WrongRegion.into());
        }
        tx.lock_workspace(s)?;
        Ok(s)
    }
    fn muted(tx: &mut PgDriveTx<'_>, s: DriveScope, i: ItemId, a: ActorId) -> Result<bool> {
        Ok(tx
            .raw()
            .query_opt(IS_MUTED, &[&s.tenant_id.0, &s.workspace_id.0, &i.0, &a.0])
            .map_err(map_pg_err)?
            .is_some())
    }
    fn attachment(
        &self,
        tx: &mut PgDriveTx<'_>,
        s: DriveScope,
        item: &DriveItemRow,
        b: &Binding,
    ) -> Result<String> {
        b.anchor.validate(item.kind).map_err(invalid)?;
        let v = tx
            .get_version(s, item.item_id, b.version)?
            .ok_or(Code::Conflict)?;
        if v.frontier != b.frontier || self.resolve(s, item, b)? != AnchorState::Attached {
            return Err(Code::Conflict.into());
        }
        serde_json::to_string(&StoredAnchor {
            schema: 1,
            binding: b.clone(),
        })
        .map_err(invalid)
    }
    fn resolve(&self, s: DriveScope, item: &DriveItemRow, b: &Binding) -> Result<AnchorState> {
        let started = std::time::Instant::now();
        let state = self.adapter.resolve(s, item, b)?;
        tracing::info!(name:"anchor.resolve",tenant_id=%s.tenant_id.0,workspace_id=%s.workspace_id.0,doc_id=%item.item_id.0,region=?s.region,anchor_kind=?item.kind,resolution_state=?state,
            latency_ms=started.elapsed().as_millis() as u64,outcome="ok");
        Ok(state)
    }
    fn load(
        &self,
        tx: &mut PgDriveTx<'_>,
        s: DriveScope,
        item: &DriveItemRow,
        id: Uuid,
    ) -> Result<CommentThread> {
        let i = item.item_id;
        let row = tx
            .raw()
            .query_opt(FIND_THREAD, &[&s.tenant_id.0, &s.workspace_id.0, &i.0, &id])
            .map_err(map_pg_err)?
            .ok_or(Code::NotFound)?;
        let stored: StoredAnchor = serde_json::from_str(row.get(1)).map_err(unavailable)?;
        if stored.schema != 1 {
            return Err(Code::Unavailable.into());
        }
        let mut thread = CommentThread {
            thread_id: id,
            author_id: ActorId(row.get(0)),
            binding: stored.binding,
            anchor_state: AnchorState::Attached,
            resolved_by: row.get::<_, Option<Uuid>>(3).map(ActorId),
            revision: Revision(row.get(4)),
            comments: vec![],
        };
        if row.get::<_, &str>(2) == "orphaned" {
            thread.anchor_state = AnchorState::Orphaned
        } else if self.resolve(s, item, &thread.binding)? == AnchorState::Orphaned {
            let rev = thread.revision;
            thread.revision = next_revision(rev, rev)?;
            thread.anchor_state = AnchorState::Orphaned;
            let n = tx
                .raw()
                .execute(
                    ORPHAN_THREAD,
                    &[&s.tenant_id.0, &s.workspace_id.0, &i.0, &id, &rev.0],
                )
                .map_err(map_pg_err)?;
            if n != 1 {
                return Err(Code::RevisionConflict.into());
            }
            self.enqueue(
                tx,
                s,
                "thread.changed",
                Reference {
                    item: i,
                    thread: id,
                    revision: thread.revision,
                    comment: None,
                    recipient: None,
                },
                None,
            )?;
        }
        Ok(thread)
    }
    fn read_comments(
        &self,
        tx: &mut PgDriveTx<'_>,
        s: DriveScope,
        i: ItemId,
        thread: &mut CommentThread,
    ) -> Result<()> {
        let rows = tx
            .raw()
            .query(
                LIST_COMMENTS,
                &[&s.tenant_id.0, &s.workspace_id.0, &i.0, &thread.thread_id],
            )
            .map_err(map_pg_err)?;
        for r in rows {
            let id = r.get(0);
            let plain = self
                .keys
                .open_outbox_payload("comment.body", EventId(id), r.get(2))
                .map_err(unavailable)?;
            thread.comments.push(Comment {
                comment_id: id,
                author_id: ActorId(r.get(1)),
                content: serde_json::from_slice(plain.expose()).map_err(unavailable)?,
            });
        }
        Ok(())
    }
    fn enqueue(
        &self,
        tx: &mut PgDriveTx<'_>,
        s: DriveScope,
        topic: &str,
        r: Reference,
        bucket: Option<i64>,
    ) -> Result<Uuid> {
        let id = self.id()?;
        let mut bucket = bucket;
        loop {
            let (mac, due, payload) = if let Some(w) = bucket {
                let recipient = r.recipient.ok_or(Code::InvalidInput)?;
                (
                    self.keys
                        .compute_request_mac(topic, &[recipient.0.as_bytes(), &w.to_be_bytes()]),
                    Some((w + 1) * 300),
                    recipient.0.as_bytes().to_vec(),
                )
            } else {
                (
                    self.keys.compute_request_mac(topic, &[id.as_bytes()]),
                    None,
                    serde_json::to_vec(&r).map_err(unavailable)?,
                )
            };
            let cipher = self
                .keys
                .seal_outbox_payload(self.rng, topic, EventId(id), &payload)
                .map_err(unavailable)?;
            let dedupe = &mac.as_bytes()[..];
            let inserted = tx
                .raw()
                .execute(
                    INSERT_EVENT,
                    &[
                        &s.tenant_id.0,
                        &s.workspace_id.0,
                        &id,
                        &topic,
                        &dedupe,
                        &cipher,
                        &due,
                    ],
                )
                .map_err(map_pg_err)?;
            if inserted == 1 {
                return Ok(id);
            }
            let w = bucket.ok_or(Code::Conflict)?;
            let existing = tx
                .raw()
                .query_opt(
                    OPEN_DIGEST,
                    &[&s.tenant_id.0, &s.workspace_id.0, &topic, &dedupe],
                )
                .map_err(map_pg_err)?;
            if let Some(row) = existing {
                return Ok(row.get(0));
            }
            bucket = Some(w + 1);
        }
    }

    fn post(
        &self,
        tx: &mut PgDriveTx<'_>,
        s: DriveScope,
        actor: ActorId,
        op: OperationId,
        r: Reference,
        body: &CommentBody,
    ) -> Result<()> {
        let ids = body.validate().map_err(invalid)?;
        let (t, w, i, h, c) = (
            s.tenant_id.0,
            s.workspace_id.0,
            r.item.0,
            r.thread,
            r.comment.ok_or(Code::InvalidInput)?,
        );
        for a in &ids {
            match self.acl.resolve_in(tx, s, *a, r.item, false) {
                Ok(g) if g.role >= ShareRole::Viewer => {}
                Err(Denied::Unavailable) => return Err(Code::Unavailable.into()),
                _ => return Err(Code::InvalidInput.into()),
            }
        }
        let cipher = self
            .keys
            .seal_outbox_payload(
                self.rng,
                "comment.body",
                EventId(c),
                &serde_json::to_vec(body).map_err(invalid)?,
            )
            .map_err(unavailable)?;
        tx.raw()
            .execute(
                INSERT_COMMENT,
                &[&t, &w, &i, &h, &c, &actor.0, &op.0, &cipher],
            )
            .map_err(map_pg_err)?;
        let seconds = tx
            .raw()
            .query_one(
                "SELECT floor(extract(epoch FROM clock_timestamp()))::bigint",
                &[],
            )
            .map_err(map_pg_err)?
            .get(0);
        for a in ids {
            tx.raw()
                .execute(
                    "INSERT INTO mentions VALUES($1,$2,$3,$4,$5,$6)",
                    &[&t, &w, &i, &h, &c, &a.0],
                )
                .map_err(map_pg_err)?;
            if a == actor || Self::muted(tx, s, r.item, a)? {
                continue;
            }
            let personal = Reference {
                recipient: Some(a),
                ..r
            };
            self.enqueue(tx, s, "mention.created", personal, None)?;
            let e = self.enqueue(tx, s, "mention.digest", personal, Some(window(seconds)))?;
            tx.raw()
                .execute(
                    "INSERT INTO digest_members VALUES($1,$2,$3,$4,$5,$6,$7)",
                    &[&t, &w, &e, &i, &h, &c, &a.0],
                )
                .map_err(map_pg_err)?;
        }
        Ok(())
    }

    pub(super) fn execute(
        &self,
        mut tx: PgDriveTx<'_>,
        actor: ActorId,
        i: ItemId,
        op: Option<OperationId>,
        action: Action,
    ) -> Result<Vec<u8>> {
        let started = std::time::Instant::now();
        let s = self.scope(&mut tx)?;
        let item = tx.lock_items_sorted(s, &[i])?.pop().ok_or(Code::NotFound)?;
        let role = self.acl.resolve_in(&mut tx, s, actor, i, false)?.role;
        if role < ShareRole::Viewer || item.vault || item.kind.is_folder() {
            return Err(Code::NotFound.into());
        }
        let (t, w) = (s.tenant_id.0, s.workspace_id.0);
        if let Action::List { after, state } = action {
            let mut threads = vec![];
            let rows = tx
                .raw()
                .query(LIST_THREADS, &[&t, &w, &i.0, &after, &state])
                .map_err(map_pg_err)?;
            for row in rows {
                let mut thread = self.load(&mut tx, s, &item, row.get(0))?;
                self.read_comments(&mut tx, s, i, &mut thread)?;
                threads.push(thread);
            }
            tx.commit()?;
            return serde_json::to_vec(&threads).map_err(unavailable);
        }
        let op = op.ok_or(Code::InvalidInput)?;
        if role < ShareRole::Commenter && !matches!(action, Action::Mute(_)) {
            return Err(Code::Forbidden.into());
        }
        let old = match &action {
            Action::Reply(h, _) | Action::Resolve(h, ..) | Action::Reattach(h, ..) => {
                let thread = self.load(&mut tx, s, &item, *h)?;
                if !matches!(action, Action::Reply(..))
                    && thread.author_id != actor
                    && role < ShareRole::Editor
                {
                    return Err(Code::Forbidden.into());
                }
                Some(thread)
            }
            _ => None,
        };
        let mac = self.keys.compute_request_mac(
            "discussion",
            &[
                actor.0.as_bytes(),
                i.0.as_bytes(),
                &serde_json::to_vec(&action).map_err(invalid)?,
            ],
        );
        let outcome = if let Some(saved) = tx.receipt_get(s, op)? {
            if saved.actor_id != actor
                || saved.target != i.0
                || saved.operation != "discussion"
                || saved.request_mac != mac
            {
                return Err(Code::IdempotencyConflict.into());
            }
            serde_json::from_slice::<Outcome>(&saved.result).map_err(unavailable)?
        } else {
            let mut outcome = Outcome {
                thread: None,
                comment: None,
            };
            if let Action::Mute(on) = action {
                let sql = if on {
                    MUTE
                } else {
                    "DELETE FROM document_mutes WHERE tenant_id=$1 AND workspace_id=$2 AND item_id=$3 AND
                actor_id=$4"
                };
                tx.raw()
                    .execute(sql, &[&t, &w, &i.0, &actor.0])
                    .map_err(map_pg_err)?;
            } else {
                let (h, revision, body) = if let Action::Create(binding, body) = &action {
                    let h = self.id()?;
                    let anchor = self.attachment(&mut tx, s, &item, binding)?;
                    tx.raw()
                        .execute(
                            CREATE_THREAD,
                            &[&t, &w, &i.0, &h, &actor.0, &binding.version.0, &anchor],
                        )
                        .map_err(map_pg_err)?;
                    (h, Revision(1), Some(body))
                } else {
                    let thread = old.ok_or(Code::InvalidInput)?;
                    let h = thread.thread_id;
                    let (expected, binding, resolved, body) = match &action {
                        Action::Reply(_, body) => {
                            if thread.anchor_state == AnchorState::Orphaned {
                                return Err(Code::Conflict.into());
                            }
                            (thread.revision, None, None, Some(body))
                        }
                        Action::Resolve(_, rev, on) => (*rev, None, Some(*on), None),
                        Action::Reattach(_, rev, b) => (*rev, Some(b), None, None),
                        _ => return Err(Code::InvalidInput.into()),
                    };
                    let rev = next_revision(thread.revision, expected)?;
                    let anchor = binding
                        .map(|b| self.attachment(&mut tx, s, &item, b))
                        .transpose()?;
                    let version = binding.map(|b| b.version.0);
                    let n = tx
                        .raw()
                        .execute(
                            UPDATE_THREAD,
                            &[
                                &t,
                                &w,
                                &i.0,
                                &h,
                                &expected.0,
                                &anchor,
                                &version,
                                &resolved,
                                &actor.0,
                            ],
                        )
                        .map_err(map_pg_err)?;
                    if n != 1 {
                        return Err(Code::RevisionConflict.into());
                    }
                    (h, rev, body)
                };
                outcome.thread = Some(h);
                outcome.comment = body.map(|_| self.id()).transpose()?;
                let r = Reference {
                    item: i,
                    thread: h,
                    revision,
                    comment: outcome.comment,
                    recipient: None,
                };
                if let Some(body) = body {
                    self.post(&mut tx, s, actor, op, r, body)?
                }
                self.enqueue(&mut tx, s, "thread.changed", r, None)?;
            }
            tx.receipt_insert(
                s,
                &ReceiptRow {
                    actor_id: actor,
                    op_id: op,
                    operation: "discussion".into(),
                    target: i.0,
                    request_mac: mac,
                    result: serde_json::to_vec(&outcome).map_err(unavailable)?,
                },
                self.acl.now(),
            )?;
            outcome
        };
        let bytes = if let Some(h) = outcome.thread {
            let mut thread = self.load(&mut tx, s, &item, h)?;
            self.read_comments(&mut tx, s, i, &mut thread)?;
            if matches!(action, Action::Reply(..)) {
                let comment = thread
                    .comments
                    .iter()
                    .find(|c| Some(c.comment_id) == outcome.comment)
                    .ok_or(Code::NotFound)?;
                serde_json::to_vec(comment).map_err(unavailable)?
            } else {
                serde_json::to_vec(&thread).map_err(unavailable)?
            }
        } else {
            vec![]
        };
        tx.commit()?;
        if outcome.comment.is_some() {
            tracing::info!(name:"comment.post",tenant_id=%t,workspace_id=%w,doc_id=%i.0,region=?s.region,op_id=%op.0,
                latency_ms=started.elapsed().as_millis() as u64,outcome="committed");
        }
        Ok(bytes)
    }

    /// Notify people who are named in a comment of a live document, in the transaction that
    /// writes the comment. Who may not read the document now, or muted it, is left out, and one
    /// comment notifies a person once. [`Self::flush`] asks for access again.
    pub fn live_mentions(
        tx: &mut PgDriveTx<'_>,
        keys: &WorkspaceBlobKeys,
        rng: &dyn SecureRandom,
        r: Reference,
        people: &[ActorId],
    ) -> Result<usize> {
        const TOPIC: &str = "mention.created";
        let s = tx.scoped().scope();
        let comment = r.comment.ok_or(Code::InvalidInput)?;
        let mut queued = 0;
        for person in people {
            if tx.live_reader(r.item.0, *person)? != Some(true)
                || Self::muted(tx, s, r.item, *person)?
            {
                continue;
            }
            let id = Uuid::from_bytes(maktab_crypto::random_array(rng).map_err(unavailable)?);
            let payload = serde_json::to_vec(&Reference {
                recipient: Some(*person),
                ..r
            })
            .map_err(unavailable)?;
            let cipher = keys
                .seal_outbox_payload(rng, TOPIC, EventId(id), &payload)
                .map_err(unavailable)?;
            let mac = keys.compute_request_mac(
                TOPIC,
                &[r.item.0.as_bytes(), comment.as_bytes(), person.0.as_bytes()],
            );
            let dedupe = &mac.as_bytes()[..];
            let now: Option<i64> = None;
            queued += tx
                .raw()
                .execute(
                    INSERT_EVENT,
                    &[
                        &s.tenant_id.0,
                        &s.workspace_id.0,
                        &id,
                        &TOPIC,
                        &dedupe,
                        &cipher,
                        &now,
                    ],
                )
                .map_err(map_pg_err)? as usize;
        }
        Ok(queued)
    }

    /// Claim in a short transaction. The caller uses event_id as the provider idempotency key.
    pub fn claim(&self, mut tx: PgDriveTx<'_>) -> Result<Option<Claim>> {
        let s = self.scope(&mut tx)?;
        let lease = self.id()?;
        let row = tx
            .raw()
            .query_opt(CLAIM, &[&s.tenant_id.0, &s.workspace_id.0, &lease])
            .map_err(map_pg_err)?;
        tx.commit()?;
        Ok(row.map(|r| Claim {
            event_id: r.get(0),
            lease,
        }))
    }
    /// Refresh immediately before handoff. Empty batches are acknowledged here.
    pub fn flush(&self, mut tx: PgDriveTx<'_>, claim: Claim) -> Result<Option<Delivery>> {
        let started = std::time::Instant::now();
        let s = self.scope(&mut tx)?;
        let (t, w, e) = (s.tenant_id.0, s.workspace_id.0, claim.event_id);
        let row = tx
            .raw()
            .query_opt(LEASED_EVENT, &[&t, &w, &e, &claim.lease])
            .map_err(map_pg_err)?
            .ok_or(Code::Conflict)?;
        let topic: &str = row.get(0);
        let plain = self
            .keys
            .open_outbox_payload(topic, EventId(e), row.get(1))
            .map_err(unavailable)?;
        let digest = topic == "mention.digest";
        let (recipient, refs) = if digest {
            let a = ActorId(Uuid::from_slice(plain.expose()).map_err(unavailable)?);
            let rows = tx
                .raw()
                .query(MEMBERS, &[&t, &w, &e, &a.0])
                .map_err(map_pg_err)?;
            let refs = rows
                .iter()
                .map(|r| Reference {
                    item: ItemId(r.get(0)),
                    thread: r.get(1),
                    comment: Some(r.get(2)),
                    revision: Revision(r.get(3)),
                    recipient: Some(a),
                })
                .collect::<Vec<_>>();
            (a, refs)
        } else {
            let r: Reference = serde_json::from_slice(plain.expose()).map_err(unavailable)?;
            (r.recipient.ok_or(Code::Unavailable)?, vec![r])
        };
        let items: Vec<_> = refs.iter().map(|r| r.item).collect();
        tx.lock_items_sorted(s, &items)?;
        let mut members = vec![];
        for r in refs {
            // A live document has its own grants, which end at a time, and no rows for comments.
            if let Some(reads) = tx.live_reader(r.item.0, recipient)? {
                if reads && !Self::muted(&mut tx, s, r.item, recipient)? {
                    members.push(r);
                }
                continue;
            }
            let role = match self.acl.resolve_in(&mut tx, s, recipient, r.item, false) {
                Ok(g) => g.role,
                Err(Denied::Unavailable) => return Err(Code::Unavailable.into()),
                Err(_) => continue,
            };
            if !eligible(role, Self::muted(&mut tx, s, r.item, recipient)?) {
                continue;
            }
            let live = tx
                .raw()
                .query_opt(
                    LIVE_MENTION,
                    &[&t, &w, &r.item.0, &r.thread, &r.comment, &recipient.0],
                )
                .map_err(map_pg_err)?;
            if live.is_some() {
                members.push(r)
            }
        }
        if digest {
            tracing::info!(name:"digest.flush",tenant_id=%t,workspace_id=%w,region=?s.region,batch_size=members.len(),
                latency_ms=started.elapsed().as_millis() as u64,outcome="filtered",attempt=row.get::<_,i32>(2));
        }
        if members.is_empty() {
            Self::complete(tx, claim, true)?;
            return Ok(None);
        }
        tx.commit()?;
        Ok(Some(Delivery {
            recipient,
            digest,
            members,
        }))
    }
    /// Finish only the outstanding lease. A failed handoff retries up to eight attempts.
    pub fn complete(mut tx: PgDriveTx<'_>, claim: Claim, success: bool) -> Result<()> {
        let s = tx.scoped().scope();
        let n = tx
            .raw()
            .execute(
                COMPLETE,
                &[
                    &s.tenant_id.0,
                    &s.workspace_id.0,
                    &claim.event_id,
                    &claim.lease,
                    &success,
                ],
            )
            .map_err(map_pg_err)?;
        if n != 1 {
            return Err(Code::Conflict.into());
        }
        tx.commit()
    }
}
#[derive(Clone, Copy)]
pub struct Claim {
    pub event_id: Uuid,
    lease: Uuid,
}
pub struct Delivery {
    pub recipient: ActorId,
    pub digest: bool,
    pub members: Vec<Reference>,
}

const IS_MUTED: &str =
    "SELECT 1 FROM document_mutes WHERE tenant_id=$1 AND workspace_id=$2 AND item_id=$3 AND
    actor_id=$4";

const FIND_THREAD: &str =
    "SELECT author_id,anchor::text,anchor_state,resolved_by,revision FROM comment_threads WHERE
    tenant_id=$1 AND workspace_id=$2 AND item_id=$3 AND thread_id=$4";

const ORPHAN_THREAD: &str =
    "UPDATE comment_threads SET anchor_state='orphaned',revision=revision+1 WHERE tenant_id=$1
    AND workspace_id=$2 AND item_id=$3 AND thread_id=$4 AND revision=$5";

const LIST_COMMENTS: &str =
    "SELECT comment_id,author_id,body_cipher FROM comments WHERE tenant_id=$1 AND
    workspace_id=$2 AND item_id=$3 AND thread_id=$4 ORDER BY created_at,comment_id";

const INSERT_EVENT: &str =
    "INSERT INTO outbox(tenant_id,workspace_id,event_id,topic,dedupe,payload_cipher,due_at)
    VALUES($1,$2,$3,$4,$5,$6,coalesce(to_timestamp($7::bigint::double
    precision),clock_timestamp())) ON CONFLICT (tenant_id,workspace_id,topic,dedupe) DO
    NOTHING";

const OPEN_DIGEST: &str =
    "SELECT event_id FROM outbox WHERE tenant_id=$1 AND workspace_id=$2 AND topic=$3 AND
    dedupe=$4 AND attempts=0 AND lease_id IS NULL AND done_at IS NULL AND dead_at IS NULL FOR
    UPDATE";

const INSERT_COMMENT: &str = "INSERT INTO
    comments(tenant_id,workspace_id,item_id,thread_id,comment_id,author_id,op_id,body_cipher)
    VALUES($1,$2,$3,$4,$5,$6,$7,$8)";

const LIST_THREADS: &str =
    "SELECT thread_id FROM comment_threads WHERE tenant_id=$1 AND workspace_id=$2 AND
    item_id=$3 AND ($4::uuid IS NULL OR thread_id>$4) AND ($5::text IS NULL OR
    ($5='resolved')=(resolved_at IS NOT NULL)) ORDER BY thread_id LIMIT 50";

const MUTE: &str =
    "INSERT INTO document_mutes(tenant_id,workspace_id,item_id,actor_id) VALUES($1,$2,$3,$4) ON
    CONFLICT DO NOTHING";

const CREATE_THREAD: &str = "INSERT INTO
    comment_threads(tenant_id,workspace_id,item_id,thread_id,author_id,base_version,anchor,anchor_state)
    VALUES($1,$2,$3,$4,$5,$6,$7::text::jsonb,'attached')";

const UPDATE_THREAD: &str = "UPDATE comment_threads SET revision=revision+1,
    anchor=coalesce($6::text::jsonb,anchor),base_version=coalesce($7,base_version),
    anchor_state=CASE WHEN $6 IS NULL THEN anchor_state ELSE 'attached' END, resolved_by=CASE
    WHEN $8::boolean THEN $9 WHEN NOT $8 THEN NULL ELSE resolved_by END, resolved_at=CASE WHEN
    $8 THEN clock_timestamp() WHEN NOT $8 THEN NULL ELSE resolved_at END WHERE tenant_id=$1
    AND workspace_id=$2 AND item_id=$3 AND thread_id=$4 AND revision=$5";

const CLAIM: &str =
    "WITH pick AS ( SELECT event_id FROM outbox WHERE tenant_id=$1 AND workspace_id=$2 AND
    topic IN ('mention.digest','mention.created') AND due_at<=clock_timestamp() AND
    (lease_until IS NULL OR lease_until<=clock_timestamp()) AND done_at IS NULL AND dead_at IS
    NULL ORDER BY due_at,event_id LIMIT 1 FOR UPDATE SKIP LOCKED) UPDATE outbox o SET
    lease_id=$3,lease_until=clock_timestamp()+interval '60 seconds', attempts=attempts+1 FROM
    pick WHERE o.tenant_id=$1 AND o.workspace_id=$2 AND o.event_id=pick.event_id RETURNING
    o.event_id";

const LEASED_EVENT: &str =
    "SELECT topic,payload_cipher,attempts FROM outbox WHERE tenant_id=$1 AND workspace_id=$2
    AND event_id=$3 AND lease_id=$4 AND lease_until>clock_timestamp() AND done_at IS NULL AND
    dead_at IS NULL FOR UPDATE";

const MEMBERS: &str =
    "SELECT d.item_id,d.thread_id,d.comment_id,h.revision FROM digest_members d JOIN
    comment_threads h USING(tenant_id,workspace_id,item_id,thread_id) WHERE d.tenant_id=$1 AND
    d.workspace_id=$2 AND d.event_id=$3 AND d.recipient_id=$4 ORDER BY d.item_id,d.thread_id";

const LIVE_MENTION: &str =
    "SELECT 1 FROM mentions m JOIN drive_items i USING(tenant_id,workspace_id,item_id) WHERE
    m.tenant_id=$1 AND m.workspace_id=$2 AND m.item_id=$3 AND m.thread_id=$4 AND
    m.comment_id=$5 AND m.recipient_id=$6 AND NOT i.vault AND i.trashed_at IS NULL";

const COMPLETE: &str =
    "UPDATE outbox SET lease_id=NULL,lease_until=NULL, done_at=CASE WHEN $5::boolean THEN
    clock_timestamp() END, dead_at=CASE WHEN NOT $5 AND attempts>=8 THEN clock_timestamp()
    END, due_at=clock_timestamp()+(power(2,least(attempts,8))+random())*interval '1 second'
    WHERE tenant_id=$1 AND workspace_id=$2 AND event_id=$3 AND lease_id=$4 AND
    lease_until>clock_timestamp()";

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn utc_windows() {
        assert_eq!(window(12 * 3600 + 299), 144);
        assert_eq!(window(12 * 3600 + 300), 145);
        assert_eq!(window(-1), -1);
    }
    #[test]
    fn one_transition_wins() {
        let rev = next_revision(Revision(1), Revision(1)).unwrap();
        assert_eq!(
            next_revision(rev, Revision(1)).unwrap_err().http_status(),
            409
        );
        assert_eq!(next_revision(rev, rev).unwrap(), Revision(3));
    }
    #[test]
    fn recheck_each_member() {
        assert!(eligible(ShareRole::Viewer, false));
        assert!(!eligible(ShareRole::Owner, true));
        assert!(!eligible(ShareRole::None, false));
    }
}

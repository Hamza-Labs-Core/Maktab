//! Expiring, document-scoped grants and link tickets. Policy changes take the
//! same workspace lock as stop and are read from the primary on every turn.
use super::*;
use maktab_crypto::{
    share::{hash_passcode, verify_passcode, PasscodeProfile},
    KeyPurpose, SealedBox,
};
use maktab_protocol::{
    audit::{AuditEventCode, AuditOutcome},
    comments::handles,
    drive::{ItemId, Revision},
    sharing::ShareRole,
};
use maktab_server::{
    drive::{
        comments::{Discussions, Reference},
        pg::live::granted,
    },
    http::origin::read_cookie,
};

pub(super) fn outcome_for(path: &str) -> fn(u16) {
    match path.rsplit('/').next() {
        Some("invite") => outcome!("live.policy.invite"),
        Some("link") => outcome!("live.policy.link"),
        Some("revoke") => outcome!("live.policy.revoke"),
        Some("stop") => outcome!("live.policy.stop"),
        Some("access") => outcome!("live.policy.access"),
        Some("comments") => outcome!("live.comment"),
        Some("mentions") => outcome!("live.mention.seen"),
        Some("versions") => outcome!("live.version.named"),
        Some("restore") => outcome!("live.version.restored"),
        Some("settle") => outcome!("live.cell.settled"),
        Some("organization") => outcome!("live.organization.saved"),
        _ => |_| {},
    }
}

/// Somebody at the door of a document. Whoever only has a link has no account here, also when
/// their browser is signed in as somebody who was given nothing.
pub(super) struct Visitor {
    pub account: Option<auth::Account>,
    pub role: DocumentRole,
    pub actor: String,
    pub access: Access,
    pub policy_rev: u64,
    notes_rev: u64,
    /// Whether they may see earlier versions. That is more than what the page says now: for
    /// readers with an account it is the owner's choice, and a link never does.
    pub history: bool,
}
impl Visitor {
    pub(super) fn projection_rev(&self) -> u64 {
        self.access.revision.saturating_add(self.notes_rev)
    }

    /// Goes up with every comment, reply and decision about one.
    pub(super) fn notes_rev(&self) -> u64 {
        self.notes_rev
    }

    pub fn session(
        &self,
        room: &Actor,
        sid: Uuid,
        bound_peer: PeerId,
    ) -> Result<AuthenticatedSession> {
        let account = self.account.as_ref().ok_or(DENIED)?;
        let row = room.room();
        if !edits(self.role) {
            return Err(DENIED);
        }
        Ok(AuthenticatedSession {
            session_id: sid,
            scope: row.scope,
            request_region: row.scope.region,
            actor_id: account.actor,
            role: self.role,
            bound_peer,
            acl_generation: row.acl_generation,
            restore_generation: row.restore_generation,
            expires_at_ms: None,
            auth_session: AuthSessionRef::WebSession(account.id),
            tile_only: false,
            revoked: false,
        })
    }
}
pub(super) fn digest(value: &str) -> String {
    hex(&sha256(value.as_bytes()))
}
/// What others see of somebody in one document. It is another name in every document, and for
/// each account another one: like the database, it goes by the provider and the subject. The
/// provider is left out if it is ours, so those names are as they always were. No subject has a
/// zero in it, for the database takes none.
pub(super) fn handle(id: Uuid, issuer: Option<&str>, subject: &str) -> String {
    let name = match issuer {
        None => format!("{id}{subject}"),
        Some(issuer) => format!("{id}\0{issuer}\0{subject}"),
    };
    digest(&name)[..12].to_owned()
}
pub(super) fn name_of(id: Uuid, who: &auth::Account) -> String {
    handle(id, who.issuer.as_deref(), &who.subject)
}
/// The name from before it told providers apart. Browsers have kept edits under it, and comments
/// of then have it. Alone it says who somebody is only if the subject is `sole`.
pub(super) fn former(id: Uuid, who: &auth::Account) -> String {
    handle(id, None, &who.subject)
}
/// Whom a request is meant for, if it says so.
pub(super) fn meant(head: &RequestHead) -> Result<Option<&str>> {
    let named = head.single_header(ACTOR).map_err(|_| INVALID)?;
    Ok(named.or_else(|| head.query()?.strip_prefix("actor=")))
}
/// Only the keys that a request may have.
pub(super) fn only(body: &Value, keys: &[&str]) -> Result<()> {
    let known = |key: &String| keys.contains(&key.as_str());
    match body.as_object() {
        Some(map) if map.keys().all(known) => Ok(()),
        _ => Err(INVALID),
    }
}
fn rank_of(role: Option<&str>) -> Option<ShareRole> {
    match role {
        Some("editor") => Some(ShareRole::Editor),
        Some("commenter") => Some(ShareRole::Commenter),
        Some("viewer") => Some(ShareRole::Viewer),
        _ => None,
    }
}
fn link_role(link: &Value) -> ShareRole {
    link["rank"]
        .as_i64()
        .and_then(|rank| ShareRole::from_rank(i16::try_from(rank).ok()?))
        .unwrap_or(ShareRole::Viewer)
}
/// Every change of a policy has a number, so whoever is in the room hears of it.
fn next(meta: &mut Value) -> Result<()> {
    let rev = meta["rev"].as_u64().unwrap_or(0);
    meta["rev"] = json!(rev.checked_add(1).ok_or(LIMIT)?);
    Ok(())
}
/// The accounts that came with a link.
fn joined(meta: &Value, link: &str) -> Vec<ActorId> {
    let came = |links: &Value| {
        let mut links = links.as_array().into_iter().flatten();
        links.any(|key| key.as_str() == Some(link))
    };
    meta["joined"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, links)| came(links))
        .filter_map(|(actor, _)| Uuid::parse_str(actor).ok().map(ActorId))
        .collect()
}
fn future(entry: &Value) -> bool {
    entry["expires"]
        .as_u64()
        .is_some_and(|t| t <= 9_007_199_254_740_991 && t > SystemClock.now_ms())
}
fn password(body: &Value) -> Result<&str> {
    match body.get("password") {
        None => Ok(""),
        Some(Value::String(p)) if p.len() <= 512 => Ok(p),
        _ => Err(INVALID),
    }
}
fn policy(row: &Access) -> Result<Value> {
    serde_json::from_str(&row.policy).map_err(|_| BUSY)
}
impl Store {
    /// Whether whoever is signed in is the one that the request is meant for.
    fn bound(&self, id: Uuid, meant: &str, account: Option<&auth::Account>) -> Result<()> {
        let who = account.ok_or(LOGIN)?;
        if name_of(id, who) == meant || former(id, who) == meant && self.sole(&who.subject)? {
            return Ok(());
        }
        Err(OTHER)
    }

    /// Whether an entry of `remarks` is of this account. Those of now have its number. An older
    /// one has the former name, and if two accounts share that nobody can tell.
    fn wrote(&self, id: Uuid, who: &auth::Account, author: &str) -> Result<bool> {
        if author == who.actor.0.to_string() {
            return Ok(true);
        }
        if author != former(id, who) {
            return Ok(false);
        }
        match self.sole(&who.subject)? {
            true => Ok(true),
            false => Err(Failure(409, "writer")),
        }
    }

    pub(super) fn visitor(&self, id: Uuid, head: &RequestHead) -> Result<Visitor> {
        let account = self.account(head)?;
        self.visit(id, head, account)
    }

    /// The same for an account that was looked up already.
    pub(super) fn visit(
        &self,
        id: Uuid,
        head: &RequestHead,
        account: Option<auth::Account>,
    ) -> Result<Visitor> {
        let mut ticket = read_cookie(head, &format!("__Host-live_{id}")).map_err(|_| DENIED)?;
        if let Some(name) = meant(head)? {
            self.bound(id, name, account.as_ref())?;
            // A link is not that account.
            ticket = None;
        }
        if account.is_none() && ticket.is_none() {
            return Err(DENIED);
        }
        let actor = account.as_ref().map_or(ActorId(Uuid::nil()), |a| a.actor);
        let access = self.drive(actor, |tx| Ok(tx.live_access(id, actor, false)?))?;
        let meta = policy(&access)?;
        let account = account.filter(|_| access.role.is_some());
        let (role, actor) = if let (Some(role), Some(user)) = (access.role, &account) {
            (role, name_of(id, user))
        } else {
            let token = ticket.ok_or(DENIED)?;
            let entry = &meta["tickets"][digest(token)];
            let link = entry["link"].as_str().ok_or(DENIED)?;
            // A ticket from before the organization had a sign-in of its own is no way in.
            if !future(entry) || !future(&meta["links"][link]) || self.closed()? {
                return Err(DENIED);
            }
            (DocumentRole::Viewer, handle(id, None, token))
        };
        Ok(Visitor {
            role,
            actor,
            history: account.is_some() && (edits(role) || meta["history"] == true),
            account,
            access,
            policy_rev: meta["rev"].as_u64().unwrap_or(0),
            notes_rev: meta["notes_rev"].as_u64().unwrap_or(0),
        })
    }

    /// Open a share link: with its passcode if it has one. A link that lets people comment or
    /// edit is an invitation for whoever is signed in, next to what they have already. Anybody
    /// else gets a ticket to read, unless the organization signs in with its own provider: then
    /// a link only leads its own accounts to a document.
    pub(super) fn enter(
        &self,
        id: Uuid,
        token: &str,
        head: &RequestHead,
        body: &Value,
    ) -> Result<Response> {
        let closed = self.closed()?;
        let known = match self.account(head) {
            // A session that is not one is no reason to refuse what anybody may do.
            Err(Failure(403, _)) => None,
            other => other?,
        };
        if closed && known.is_none() {
            return Err(DENIED);
        }
        let key = digest(token);
        let actor = known.map_or(ActorId(Uuid::nil()), |account| account.actor);
        self.drive(actor, |tx| {
            let row = tx.live_access(id, actor, true)?;
            let mut meta = policy(&row)?;
            let link = &mut meta["links"][&key];
            if !future(link) {
                return Err(DENIED);
            }
            let now = SystemClock.now_ms();
            if let Some(phc) = link["pass"].as_str() {
                let start = link["since"].as_u64().unwrap_or(0);
                let failures = if now < start + 300000 {
                    link["failed"].as_u64().unwrap_or(0)
                } else {
                    0
                };
                if failures >= 5 {
                    return Err(Failure(429, "limit"));
                }
                if !verify_passcode(phc, password(body)?.as_bytes()).unwrap_or(false) {
                    if failures == 0 {
                        link["since"] = json!(now);
                    }
                    link["failed"] = json!(failures + 1);
                    tx.live_save(id, &meta.to_string(), row.notes.as_deref())?;
                    return Ok(error(DENIED));
                }
                link["failed"] = json!(0);
            }
            let expires = link["expires"].as_u64().ok_or(DENIED)?.min(now + 3600000);
            let offered = link_role(link);
            let member = !actor.0.is_nil() && tx.live_member(actor)?;
            if closed && !member {
                return Err(DENIED);
            }
            let invited = member && (closed || offered != ShareRole::Viewer);
            let came = invited && row.role != Some(DocumentRole::Owner);
            let who = actor.0.to_string();
            let new = came && !joined(&meta, &key).contains(&actor);
            if new {
                tx.live_regrant(&self.authority, id, actor, &mut meta, |meta| {
                    let mut links = meta["joined"][&who].as_array().cloned().unwrap_or_default();
                    links
                        .retain(|link| link.as_str().is_some_and(|k| meta["links"][k].is_object()));
                    links.push(json!(key));
                    meta["joined"][&who] = json!(links);
                })?;
                next(&mut meta)?;
                if closed {
                    tx.live_save(id, &meta.to_string(), row.notes.as_deref())?;
                }
            }
            if closed {
                if new {
                    self.record(tx, actor, AuditEventCode::AclChange, id)?;
                }
                return Ok(json_reply(200, json!({"id":id})));
            }
            let token = uuid()?.to_string();
            if let Some(tickets) = meta["tickets"].as_object_mut() {
                tickets.retain(|_, v| future(v));
                if tickets.len() >= 10000 {
                    return Err(Failure(429, "limit"));
                }
            }
            meta["tickets"][digest(&token)] = json!({"link":key,"expires":expires});
            tx.live_save(id, &meta.to_string(), row.notes.as_deref())?;
            let cookie = format!(
                "__Host-live_{id}={token}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=3600"
            );
            if new {
                self.record(tx, actor, AuditEventCode::AclChange, id)?;
            }
            let mut reply = json!({"id":id});
            if offered != ShareRole::Viewer && !member {
                // To write takes an account. The page says so.
                reply["offered"] = json!(offered.as_str());
            }
            header(json_reply(200, reply), "set-cookie", &cookie)
        })
    }

    /// The last thing in a transaction: the end of the audit chain is held until it is over.
    fn record(
        &self,
        tx: &mut PgDriveTx<'_>,
        actor: ActorId,
        event: AuditEventCode,
        id: Uuid,
    ) -> Result<()> {
        Ok(tx.live_audit(actor, event, Some(id), AuditOutcome::Success, uuid()?)?)
    }

    pub(super) fn manage(
        &self,
        id: Uuid,
        who: &Visitor,
        leaf: &str,
        body: &Value,
    ) -> Result<Response> {
        let owner = who.account.as_ref().ok_or(DENIED)?.actor;
        if who.role != DocumentRole::Owner {
            return Err(DENIED);
        }
        if matches!(leaf, "invite" | "link") && !future(body) {
            return Err(INVALID);
        }
        let targets = match body["subject"].as_str() {
            Some(subject) => self.resolve(subject, leaf == "revoke")?,
            None => Vec::new(),
        };
        let origin = self.cfg.site.origin();
        self.drive(owner, |tx| {
            let row = tx.live_access(id, owner, true)?;
            if row.role != Some(DocumentRole::Owner) {
                return Err(DENIED);
            }
            let mut meta = policy(&row)?;
            let mut result = json!({});
            match leaf {
                "stop" => {
                    if body["savedRev"].as_u64() != Some(row.revision) {
                        return Err(CHANGED);
                    }
                    tx.live_stop(&self.authority, id, owner)?;
                    self.record(tx, owner, AuditEventCode::Revocation, id)?;
                    return Ok(json_reply(200, result));
                }
                "revoke" => {
                    if targets.is_empty() && !body["link"].is_string() {
                        return Err(INVALID);
                    }
                    for actor in targets {
                        let key = actor.0.to_string();
                        tx.live_regrant(&self.authority, id, actor, &mut meta, |meta| {
                            for part in ["direct", "joined"] {
                                if let Some(map) = meta[part].as_object_mut() {
                                    map.remove(&key);
                                }
                            }
                        })?;
                    }
                    if let Some(key) = body["link"].as_str() {
                        // Whoever came with it keeps what they have from the owner or from
                        // another link.
                        for actor in joined(&meta, key) {
                            let who = actor.0.to_string();
                            tx.live_regrant(&self.authority, id, actor, &mut meta, |meta| {
                                if let Some(links) = meta["joined"][&who].as_array_mut() {
                                    links.retain(|link| link.as_str() != Some(key));
                                }
                            })?;
                        }
                        if let Some(map) = meta["links"].as_object_mut() {
                            map.remove(key);
                        }
                    }
                }
                "access" => {
                    only(body, &["history"])?;
                    meta["history"] = json!(body["history"].as_bool().ok_or(INVALID)?);
                }
                "invite" => {
                    let actor = *targets.first().ok_or(INVALID)?;
                    let role = rank_of(body["role"].as_str()).ok_or(DENIED)?;
                    if actor == owner || !tx.live_member(actor)? {
                        return Err(DENIED);
                    }
                    let grant = json!({"rank":role.rank(),"expires":body["expires"]});
                    let key = actor.0.to_string();
                    tx.live_regrant(&self.authority, id, actor, &mut meta, |meta| {
                        meta["direct"][&key] = grant;
                    })?;
                    result = json!({"url":format!("{origin}/#live/{id}")});
                }
                "link" => {
                    let p = password(body)?;
                    let role = match body.get("role") {
                        None => ShareRole::Viewer,
                        Some(role) => rank_of(role.as_str()).ok_or(DENIED)?,
                    };
                    let pass = if p.is_empty() {
                        None
                    } else {
                        Some(
                            hash_passcode(&OsRandom, PasscodeProfile::INITIAL, p.as_bytes())
                                .map_err(|_| BUSY)?,
                        )
                    };
                    let token = format!(
                        "{}{}",
                        id.simple(),
                        hex(&OsRandom.generate(32).map_err(|_| BUSY)?)
                    );
                    let key = digest(&token);
                    meta["links"][&key] =
                        json!({"expires":body["expires"],"pass":pass,"rank":role.rank()});
                    result = json!({"url":format!("{origin}/s/{token}"),"link":key});
                }
                _ => return Err(DENIED),
            }
            next(&mut meta)?;
            tx.live_save(id, &meta.to_string(), row.notes.as_deref())?;
            let event = if leaf == "revoke" {
                AuditEventCode::Revocation
            } else {
                AuditEventCode::AclChange
            };
            self.record(tx, owner, event, id)?;
            Ok(json_reply(200, result))
        })
    }

    /// Everything that the owner has given away. A link is its hash: the secret is not kept.
    /// With somebody it says that their role comes from it, and goes when it goes.
    pub(super) fn given(&self, id: Uuid, who: &Visitor) -> Result<Response> {
        let owner = who.account.as_ref().ok_or(DENIED)?.actor;
        let now = SystemClock.now_ms();
        let meta = policy(&who.access)?;
        let roles = self.drive(owner, |tx| Ok(tx.live_roles(id)?))?;
        let names = self.subjects(&roles.iter().map(|(actor, _)| actor.0).collect::<Vec<_>>())?;
        let mut people = Vec::new();
        for (actor, role) in roles {
            let (Some((_, subject)), false) = (names.get(&actor), role == DocumentRole::Owner)
            else {
                continue;
            };
            let key = actor.0.to_string();
            let expires = granted(&meta, actor, now)
                .map(|(_, expires)| expires)
                .or_else(|| meta["expires"][&key].as_u64());
            let mut person = json!({"subject":subject,"role":role,"expires":expires});
            let same =
                |grant: &Value| future(grant) && json!(link_role(grant).as_str()) == json!(role);
            if !same(&meta["direct"][&key]) {
                let mut links = meta["joined"][&key].as_array().into_iter().flatten();
                if let Some(link) =
                    links.find(|link| link.as_str().is_some_and(|k| same(&meta["links"][k])))
                {
                    person["link"] = link.clone();
                }
            }
            people.push(person);
        }
        let links: Vec<Value> = meta["links"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, link)| future(link))
            .map(|(key, link)| {
                json!({"link":key,"role":link_role(link).as_str(),"expires":link["expires"],
                    "pass":link["pass"].is_string()})
            })
            .collect();
        let history = meta["history"] == true;
        Ok(json_reply(
            200,
            json!({"history":history,"people":people,"links":links}),
        ))
    }

    pub(super) fn threads(&self, id: Uuid, row: &Access) -> Result<Value> {
        let Some(bytes) = &row.notes else {
            return Ok(json!([]));
        };
        let raw = self
            .cfg
            .keys
            .key(KeyPurpose::ShareMailboxBox)
            .open(
                &[b"comments", id.as_bytes()],
                &SealedBox::from_bytes(bytes.clone()),
            )
            .map_err(|_| BUSY)?;
        serde_json::from_slice(raw.expose()).map_err(|_| BUSY)
    }

    /// The threads for somebody in the room. What they wrote under their former name shows the
    /// one of now, so that it is still theirs.
    pub(super) fn discussion(&self, id: Uuid, who: &Visitor) -> Result<Value> {
        let mut threads = self.threads(id, &who.access)?;
        let Some(user) = who.account.as_ref().filter(|user| user.issuer.is_some()) else {
            return Ok(threads);
        };
        let old = json!(former(id, user));
        let mut mine: Vec<&mut Value> = Vec::new();
        for thread in threads.as_array_mut().into_iter().flatten() {
            let Some(thread) = thread.as_object_mut() else {
                continue;
            };
            for (key, value) in thread {
                match key.as_str() {
                    "actor" => mine.push(value),
                    "replies" => mine.extend(
                        value
                            .as_array_mut()
                            .into_iter()
                            .flatten()
                            .filter_map(|reply| reply.get_mut("actor")),
                    ),
                    _ => {}
                }
            }
        }
        mine.retain(|name| **name == old);
        if !mine.is_empty() && self.sole(&user.subject)? {
            for name in mine {
                *name = json!(who.actor);
            }
        }
        Ok(threads)
    }

    /// Whom a comment names, of the people of this document and nobody else: a directory that
    /// answers to any name could be searched through comments.
    fn named(&self, id: Uuid, author: ActorId, body: &Value) -> Result<Vec<ActorId>> {
        let names = match body["kind"].as_str() {
            Some("comment" | "reply") => handles(body["text"].as_str().unwrap_or_default()),
            _ => Vec::new(),
        };
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let people = self.drive(author, |tx| Ok(tx.live_people(id)?))?;
        // By the account id, or by the name that the panel shows for somebody.
        let called = |issuer: Option<&str>, subject: &str| {
            names.contains(&subject) || names.contains(&handle(id, issuer, subject).as_str())
        };
        Ok(self
            .subjects(&people)?
            .into_iter()
            .filter(|(person, (issuer, subject))| {
                *person != author && called(issuer.as_deref(), subject)
            })
            .map(|(person, _)| person)
            .collect())
    }

    pub(super) fn remark(
        &self,
        id: Uuid,
        who: &Visitor,
        body: &Value,
        doc: &SemanticDoc,
    ) -> Result<(Response, Option<history::Mention>)> {
        let account = who.account.as_ref().ok_or(DENIED)?;
        let user = account.actor;
        if who.role == DocumentRole::Viewer {
            return Err(DENIED);
        }
        let op: Uuid = serde_json::from_value(body["id"].clone()).map_err(|_| INVALID)?;
        let text = || {
            body["text"]
                .as_str()
                .filter(|s| !s.trim().is_empty() && s.chars().count() <= 4000)
                .ok_or(INVALID)
        };
        let named = self.named(id, user, body)?;
        let mut queued = 0;
        let mut called = None;
        let response = self.drive(user, |tx| {
            let row = tx.live_access(id, user, true)?;
            if row.role != Some(who.role) {
                return Err(DENIED);
            }
            if row.revision != who.access.revision {
                return Err(CHANGED);
            }
            let mut meta = policy(&row)?;
            let notes_rev = meta["notes_rev"].as_u64().unwrap_or(0);
            let revision = |notes| {
                if edits(who.role) {
                    row.revision
                } else {
                    row.revision.saturating_add(notes)
                }
            };
            let mut threads = self.threads(id, &row)?;
            let list = threads.as_array_mut().ok_or(BUSY)?;
            let actor = &who.actor;
            if let Some(prior) = meta["remarks"].get(op.to_string()) {
                return if self.wrote(id, account, prior.as_str().unwrap_or_default())? {
                    Ok(json_reply(200, json!({"rev":revision(notes_rev)})))
                } else {
                    Err(DENIED)
                };
            }
            match body["kind"].as_str() {
                Some("comment") => {
                    let a = &body["anchor"];
                    let target: EntityId =
                        serde_json::from_value(a["target"].clone()).map_err(|_| INVALID)?;
                    let start = a["start"].as_u64().unwrap_or(0);
                    let end = a["end"].as_u64().unwrap_or(start);
                    // On a sheet the place is the number of a cell, and not one in a text.
                    let len = match model::surface(doc)? {
                        Surface::Jadawel => u64::from(u32::MAX),
                        _ => doc.plain_text(target).unwrap_or_default().chars().count() as u64,
                    };
                    if a["rev"].as_u64().is_some_and(|r| r != revision(notes_rev))
                        || !doc.nodes.contains_key(&target)
                        || start > end
                        || end > len
                    {
                        return Err(Failure(409, "stale"));
                    }
                    let mut thread = json!({
                        "id":op, "n":list.len(), "actor":actor, "text":text()?,
                        "anchor":{"target":target,"start":start,"end":end},
                        "detached":false,"resolved":false,"replies":[]
                    });
                    if let Some(s) = body["suggestion"]
                        .as_str()
                        .filter(|s| s.chars().count() <= 4000)
                    {
                        thread["suggestion"] = json!(s);
                    }
                    list.push(thread);
                }
                Some(kind @ ("reply" | "resolve")) => {
                    let entry = list
                        .iter_mut()
                        .find(|v| v["id"] == body["thread"])
                        .ok_or(INVALID)?;
                    if kind == "reply" {
                        let replies = entry["replies"].as_array_mut().ok_or(BUSY)?;
                        if replies.len() >= 500 {
                            return Err(LIMIT);
                        }
                        replies.push(json!({"id":op,"actor":actor,"text":text()?}));
                    } else {
                        let accepted = body["accepted"] == true;
                        let key = body["thread"].as_str().unwrap_or_default();
                        let author = meta["remarks"][key].as_str().or(entry["actor"].as_str());
                        if !edits(who.role)
                            && (accepted || !self.wrote(id, account, author.unwrap_or_default())?)
                        {
                            return Err(DENIED);
                        }
                        entry["resolved"] = json!(body["resolved"].as_bool().ok_or(INVALID)?);
                        entry["accepted"] = json!(accepted);
                    }
                }
                _ => return Err(INVALID),
            }
            // Names can be shared. This stays on the server.
            meta["remarks"][op.to_string()] = json!(user.0);
            let next = notes_rev.checked_add(1).ok_or(LIMIT)?;
            meta["notes_rev"] = json!(next);
            let data = threads.to_string();
            if data.len() > row.limit {
                return Err(LIMIT);
            }
            let sealed = self
                .cfg
                .keys
                .key(KeyPurpose::ShareMailboxBox)
                .seal(&OsRandom, &[b"comments", id.as_bytes()], data.as_bytes())
                .map_err(|_| BUSY)?;
            tx.live_save(id, &meta.to_string(), Some(sealed.as_bytes()))?;
            let thread = match body["kind"].as_str() {
                Some("reply") => {
                    serde_json::from_value(body["thread"].clone()).map_err(|_| INVALID)?
                }
                _ => op,
            };
            let place = Reference {
                item: ItemId(id),
                thread,
                revision: Revision(i64::try_from(next).map_err(|_| LIMIT)?),
                comment: Some(op),
                recipient: None,
            };
            queued = Discussions::live_mentions(tx, &self.cfg.outbox, &OsRandom, place, &named)?;
            let mut to = Vec::new();
            for person in &named {
                if tx.live_reader(id, *person)? == Some(true) {
                    to.push(*person);
                }
            }
            if !to.is_empty() {
                called = Some(self.call(tx, id, to, thread, op)?);
            }
            Ok(json_reply(200, json!({"rev":revision(next)})))
        })?;
        if queued > 0 {
            tracing::info!(name:"live.mention.queued", accepted = true);
        }
        Ok((response, called))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_of_one_account() {
        let (id, other) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let names = [
            handle(id, None, "same"),
            handle(id, Some("https://one.example"), "same"),
            handle(id, Some("https://two.example"), "same"),
            handle(other, Some("https://one.example"), "same"),
        ];
        for (n, name) in names.iter().enumerate() {
            assert_eq!(name.len(), 12);
            assert!(!names[..n].contains(name));
        }
        // Accounts of ours have the name that browsers know already.
        assert_eq!(names[0], digest(&format!("{id}same"))[..12]);
    }

    #[test]
    fn expiries_fit_the_browser_and_database() {
        assert!(future(&json!({"expires":9_007_199_254_740_991_u64})));
        for expires in [0, 9_007_199_254_740_992_u64, 1 << 63, u64::MAX] {
            assert!(!future(&json!({"expires":expires})));
        }
    }
}

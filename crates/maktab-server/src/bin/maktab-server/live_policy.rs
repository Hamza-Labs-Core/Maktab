//! Expiring, document-scoped grants and link tickets. Policy changes take the
//! same workspace lock as stop and are read from the primary on every turn.
use super::*;
use maktab_crypto::{
    share::{hash_passcode, verify_passcode, PasscodeProfile},
    KeyPurpose, SealedBox,
};
use maktab_protocol::{
    comments::handles,
    drive::{ItemId, Revision},
    sharing::ShareRole,
};
use maktab_server::{
    drive::comments::{Discussions, Reference},
    http::origin::read_cookie,
};

pub(super) fn outcome_for(path: &str) -> fn(u16) {
    match path.rsplit('/').next() {
        Some("invite") => outcome!("live.policy.invite"),
        Some("link") => outcome!("live.policy.link"),
        Some("revoke") => outcome!("live.policy.revoke"),
        Some("stop") => outcome!("live.policy.stop"),
        Some("comments") => outcome!("live.comment"),
        _ => |_| {},
    }
}

pub(super) struct Visitor {
    pub account: Option<auth::Account>,
    pub role: DocumentRole,
    pub actor: String,
    pub access: Access,
    notes_rev: u64,
}
impl Visitor {
    pub(super) fn projection_rev(&self) -> u64 {
        self.access.revision.saturating_add(self.notes_rev)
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
fn digest(value: &str) -> String {
    hex(&sha256(value.as_bytes()))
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
    pub(super) fn visitor(&self, id: Uuid, head: &RequestHead) -> Result<Visitor> {
        let account = self.account(head)?;
        let ticket = read_cookie(head, &format!("__Host-live_{id}")).map_err(|_| DENIED)?;
        if account.is_none() && ticket.is_none() {
            return Err(DENIED);
        }
        let actor = account.as_ref().map_or(ActorId(Uuid::nil()), |a| a.actor);
        let access = self.drive(actor, |tx| Ok(tx.live_access(id, actor, false)?))?;
        let meta = policy(&access)?;
        let (role, subject) = if let (Some(role), Some(user)) = (access.role, &account) {
            (role, user.subject.as_str())
        } else {
            let token = ticket.ok_or(DENIED)?;
            let entry = &meta["tickets"][digest(token)];
            let link = entry["link"].as_str().ok_or(DENIED)?;
            if !future(entry) || !future(&meta["links"][link]) {
                return Err(DENIED);
            }
            (DocumentRole::Viewer, token)
        };
        let actor = digest(&format!("{id}{subject}"))[..12].to_owned();
        Ok(Visitor {
            role,
            actor,
            account,
            access,
            notes_rev: meta["notes_rev"].as_u64().unwrap_or(0),
        })
    }

    pub(super) fn enter(&self, id: Uuid, token: &str, body: &Value) -> Result<Response> {
        self.app(|_| Ok(()))?;
        let key = digest(token);
        self.drive(ActorId(Uuid::nil()), |tx| {
            let row = tx.live_access(id, ActorId(Uuid::nil()), true)?;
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
            header(json_reply(200, json!({"id":id})), "set-cookie", &cookie)
        })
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
        let target = body["subject"]
            .as_str()
            .map(|s| self.resolve(s))
            .transpose()?;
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
                    return Ok(json_reply(200, result));
                }
                "revoke" => {
                    if let Some(actor) = target {
                        tx.live_grant(&self.authority, id, actor, None)?;
                        if let Some(map) = meta["expires"].as_object_mut() {
                            map.remove(&actor.0.to_string());
                        }
                    } else if let Some(key) = body["link"].as_str() {
                        if let Some(map) = meta["links"].as_object_mut() {
                            map.remove(key);
                        }
                    } else {
                        return Err(INVALID);
                    }
                }
                "invite" => {
                    let actor = target.ok_or(INVALID)?;
                    let role = match body["role"].as_str() {
                        Some("editor") => ShareRole::Editor,
                        Some("commenter") => ShareRole::Commenter,
                        Some("viewer") => ShareRole::Viewer,
                        _ => return Err(DENIED),
                    };
                    if actor == owner {
                        return Err(DENIED);
                    }
                    let expires = body["expires"].as_u64().ok_or(INVALID)?;
                    tx.live_grant(&self.authority, id, actor, Some((role, expires)))?;
                    meta["expires"][actor.0.to_string()] = body["expires"].clone();
                    result = json!({"url":format!("{origin}/#live/{id}")});
                }
                "link" => {
                    let p = password(body)?;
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
                    meta["links"][&key] = json!({"expires":body["expires"],"pass":pass});
                    result = json!({"url":format!("{origin}/s/{token}"),"link":key});
                }
                _ => return Err(DENIED),
            }
            tx.live_save(id, &meta.to_string(), row.notes.as_deref())?;
            Ok(json_reply(200, result))
        })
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
        let rows = self.app(|tx| {
            Ok(tx.query(
                "SELECT id,sub FROM identities WHERE iss=$1 AND id=ANY($2)",
                &[&self.cfg.site.environment().issuer_url(), &people],
            )?)
        })?;
        let mut found: Vec<ActorId> = rows
            .iter()
            .filter(|row| {
                // By the account id, or by the name that the panel shows for somebody.
                let subject: &str = row.get(1);
                names.contains(&subject)
                    || names.contains(&&digest(&format!("{id}{subject}"))[..12])
            })
            .map(|row| ActorId(row.get(0)))
            .filter(|person| *person != author)
            .collect();
        found.sort_unstable();
        Ok(found)
    }

    pub(super) fn remark(
        &self,
        id: Uuid,
        who: &Visitor,
        body: &Value,
        doc: &SemanticDoc,
    ) -> Result<Response> {
        let user = who.account.as_ref().ok_or(DENIED)?.actor;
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
                return if prior.as_str() == Some(actor.as_str()) {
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
                    let len = doc.plain_text(target).unwrap_or_default().chars().count() as u64;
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
                        if !edits(who.role)
                            && (accepted || entry["actor"].as_str() != Some(actor.as_str()))
                        {
                            return Err(DENIED);
                        }
                        entry["resolved"] = json!(body["resolved"].as_bool().ok_or(INVALID)?);
                        entry["accepted"] = json!(accepted);
                    }
                }
                _ => return Err(INVALID),
            }
            meta["remarks"][op.to_string()] = json!(actor);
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
            Ok(json_reply(200, json!({"rev":revision(next)})))
        })?;
        if queued > 0 {
            tracing::info!(name:"live.mention.queued", accepted = true);
        }
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiries_fit_the_browser_and_database() {
        assert!(future(&json!({"expires":9_007_199_254_740_991_u64})));
        for expires in [0, 9_007_199_254_740_992_u64, 1 << 63, u64::MAX] {
            assert!(!future(&json!({"expires":expires})));
        }
    }
}

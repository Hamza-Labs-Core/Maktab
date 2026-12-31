//! How the organization of this server signs in, and its audit log. Whoever runs the service
//! names the provider and switches it on, the admins look after the rest. The client secret
//! stays with the deployment: here one only learns whether there is one.
use super::policy::only;
use super::*;
use maktab_protocol::{
    audit::{AuditEventCode, AuditOutcome},
    auth::Issuer,
    OperationId,
};
use maktab_server::{
    audit::{
        self,
        chain::{AuditChain, AuditReader},
        pg::PgAuditStore,
    },
    auth::{
        ledger::{IdentityRecorder, IdentityRevocation},
        provider::{self, Provider},
    },
};

const FIELDS: [&str; 6] = [
    "handle", "issuer", "clientId", "domains", "admins", "enabled",
];
const LIST: usize = 100;
const LOGIN: Failure = Failure(401, "login");
const MFA: Failure = Failure(403, "mfa");
const MISSING: Failure = Failure(404, "missing");

/// The field that is wrong, so that the form can point at it.
struct Wrong(u16, &'static str, &'static str);
impl From<Wrong> for Response {
    fn from(Wrong(status, code, field): Wrong) -> Self {
        json_reply(status, json!({"error":code,"field":field}))
    }
}

fn domain(name: &str) -> bool {
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    let last = name.rsplit('.').next().unwrap_or_default();
    name.len() <= 253
        && name.contains('.')
        && name.split('.').all(label)
        && last.len() > 1
        && last.starts_with(|c: char| c.is_ascii_lowercase())
}

/// A list without doubles, of what `fits`.
fn list(value: &Value, fits: impl Fn(&str) -> bool) -> Option<Vec<String>> {
    let items = value.as_array().filter(|items| items.len() <= LIST)?;
    let mut found: Vec<String> = Vec::new();
    for item in items {
        let item = item.as_str()?.trim().to_owned();
        if !fits(&item) || found.contains(&item) {
            return None;
        }
        found.push(item);
    }
    Some(found)
}

impl Store {
    fn admins(&self) -> Result<Vec<String>> {
        self.app(|tx| {
            let rows = tx.query(
                "SELECT i.sub FROM org_members m JOIN identities i ON i.id=m.actor_id
                 WHERE m.status='active' AND m.role IN ('owner','admin') ORDER BY i.sub LIMIT 100",
                &[],
            )?;
            Ok(rows.iter().map(|row| row.get(0)).collect())
        })
    }

    fn shown(&self, organization: &auth::Organization, who: &auth::Account) -> Result<Value> {
        let own = organization.provider.as_ref();
        let mut out = json!({
            "handle":organization.handle, "issuer":own.map(|p| &p.issuer),
            "clientId":own.map(|p| &p.client_id), "domains":own.map(|p| &p.domains),
            "admins":self.admins()?, "enabled":organization.enabled,
            "secret":self.cfg.organization_secret.is_some(), "mfa":who.mfa
        });
        let role = if who.operator { "operator" } else { "admin" };
        out[role] = json!(true);
        Ok(out)
    }

    /// What the panel shows somebody of their organization. Admins see how it signs in as
    /// well, and whoever runs the service does when they ask for it by its name.
    pub(super) fn settings(&self, head: &RequestHead) -> Result<Response> {
        let who = self.account(head)?.ok_or(LOGIN)?;
        let query = maktab_server::http::parse_query(head.query().unwrap_or_default());
        let query = query.map_err(|_| INVALID)?;
        let asked = query.iter().find(|(key, _)| key == "handle");
        let organization = self.organization()?;
        let own = asked.is_none_or(|(_, name)| *name == organization.handle);
        if who.operator {
            // Most of them come for something else, and to ask is no mistake.
            if asked.is_none() {
                let out = json!({"handle":null,"operator":true,"mfa":who.mfa});
                return Ok(json_reply(200, out));
            }
            if !who.mfa {
                return Err(MFA);
            }
            if !own {
                return Err(MISSING);
            }
        } else {
            if !own {
                return Err(DENIED);
            }
            if !who.admin {
                let out = json!({"handle":organization.handle,"admin":false});
                return Ok(json_reply(200, out));
            }
        }
        Ok(json_reply(200, self.shown(&organization, &who)?))
    }

    /// Set how the organization signs in. An admin changes everything but the issuer and the
    /// switch: with another issuer all accounts are others, and nobody could sign in to undo
    /// it. Who is a member and who an admin comes from the directory and is only shown here.
    pub(super) fn configure(&self, head: &RequestHead, data: &[u8]) -> Result<Response> {
        let who = self.account(head)?.ok_or(LOGIN)?;
        if !who.operator && !who.admin {
            return Err(DENIED);
        }
        if !who.mfa {
            return Err(MFA);
        }
        let body: Value = serde_json::from_slice(data).map_err(|_| INVALID)?;
        only(&body, &FIELDS)?;
        let before = self.organization()?;
        if let Some(name) = body.get("handle") {
            if name.as_str() != Some(before.handle.as_str()) {
                return Err(if who.operator { MISSING } else { DENIED });
            }
        }
        let next = match self.next(&body, &before, &who) {
            Ok(next) => next,
            Err(wrong) => return Ok(wrong.into()),
        };
        if let Some(admins) = body.get("admins") {
            let known = list(admins, |_| true).map(|mut names| {
                names.sort_unstable();
                names
            });
            let mut now = self.admins()?;
            now.sort_unstable();
            if known != Some(now) {
                return Ok(Wrong(400, "invalid", "admins").into());
            }
        }
        let (provider, enabled) = next;
        let same = before.provider.as_ref().map(|p| &p.issuer) == Some(&provider.issuer);
        if !same && provider::discover(&auth::Https(None), &provider.issuer).is_err() {
            return Ok(Wrong(422, "issuer", "issuer").into());
        }
        let was = before
            .provider
            .as_ref()
            .map(|p| json!([p.issuer, p.client_id, p.domains, before.enabled]).to_string());
        let recorder = IdentityRecorder::new(self.identity.clone(), Arc::new(OsRandom));
        let entry = recorder.entry_id()?;
        let saved = self.app(|tx| {
            let row = tx.query_one(
                "SELECT organization_login_set($1,$2,($3::text)::jsonb,$4,($5::text)::jsonb,$6)",
                &[
                    &provider.issuer,
                    &provider.client_id,
                    &json!(provider.domains).to_string(),
                    &enabled,
                    &was,
                    &entry,
                ],
            )?;
            // The sessions of before end with the binding, also after a restore: the ledger
            // has the move before the database does, or there is no move.
            let version = row.get::<_, Option<i64>>(0);
            if let Some(version @ 1..) = version {
                let binding = IdentityRevocation::Binding {
                    tenant: self.cfg.scope.tenant_id,
                    binding_ver: version.unsigned_abs(),
                    enabled: true,
                };
                recorder.append(entry, binding, SystemClock.now())?;
            }
            Ok(version.is_some())
        })?;
        if !saved {
            return Err(CHANGED);
        }
        // The two are of different roles in the database, and only what was saved is a success.
        // Without its record the answer is no success either: to save again makes one.
        self.drive(who.actor, |tx| {
            let (event, done) = (AuditEventCode::Binding, AuditOutcome::Success);
            Ok(tx.live_audit(who.actor, event, None, done, uuid()?)?)
        })
        .inspect_err(|_| {
            tracing::warn!(name:"live.organization.unrecorded", accepted = false);
        })?;
        let status = if before.provider.is_some() { 200 } else { 201 };
        let now = auth::Organization {
            handle: before.handle,
            provider: Some(provider),
            enabled,
            outdated: false,
        };
        Ok(json_reply(status, self.shown(&now, &who)?))
    }

    /// What is asked for, next to what there is.
    fn next(
        &self,
        body: &Value,
        before: &auth::Organization,
        who: &auth::Account,
    ) -> std::result::Result<(Provider, bool), Wrong> {
        let held = before.provider.as_ref();
        let text = |key: &str, held: Option<&String>| match body.get(key) {
            None => held.cloned(),
            Some(value) => value.as_str().map(str::to_owned),
        };
        let ours = Issuer::registered(self.cfg.site.environment());
        let issuer = text("issuer", held.map(|p| &p.issuer))
            .filter(|url| url.len() <= 255 && url != ours.as_str())
            .filter(|url| Issuer::parse(url).is_ok())
            .ok_or(Wrong(400, "invalid", "issuer"))?;
        let client_id = text("clientId", held.map(|p| &p.client_id))
            .filter(|id| ClientId::configured(id).is_ok())
            .ok_or(Wrong(400, "invalid", "clientId"))?;
        let domains = match body.get("domains") {
            None => held.map(|p| p.domains.clone()).unwrap_or_default(),
            Some(names) => {
                let lower = json!(names
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|name| name.as_str().map(str::to_ascii_lowercase))
                    .collect::<Vec<_>>());
                let fits = names.is_array().then(|| list(&lower, domain)).flatten();
                fits.ok_or(Wrong(400, "invalid", "domains"))?
            }
        };
        let enabled = match body.get("enabled") {
            // Without a secret it would shut everybody out.
            None => held.is_some() && before.enabled,
            Some(value) => value.as_bool().ok_or(Wrong(400, "invalid", "enabled"))?,
        };
        if enabled && self.cfg.organization_secret.is_none() {
            return Err(Wrong(409, "secret", "enabled"));
        }
        let moves = held.map(|p| &p.issuer) != Some(&issuer) || enabled != before.enabled;
        if !who.operator && (moves || before.outdated) {
            return Err(Wrong(403, "operator", "issuer"));
        }
        let provider = Provider {
            issuer,
            client_id,
            domains,
        };
        Ok((provider, enabled))
    }

    /// The audit log, for the admins. That it was read is a record of its own.
    pub(super) fn audit(&self, head: &RequestHead) -> Result<Response> {
        let who = self.account(head)?.ok_or(LOGIN)?;
        let store = PgAuditStore::new(
            self.client(db::DRIVE_APP_SERVICE_ROLE)?,
            self.client(db::AUDIT_SIGNER_SERVICE_ROLE)?,
        )?;
        let region = self.cfg.scope.region;
        let chain = AuditChain::new(region, Arc::new(store), Arc::new(SystemClock));
        let reader = AuditReader {
            tenant: self.cfg.scope.tenant_id,
            actor: who.actor,
            approved: who.admin,
            mfa: who.mfa,
            op_id: OperationId(uuid()?),
        };
        let answer = audit::api::handle(&chain, &reader, head);
        let mut response = reply(answer.head.status, "application/json", answer.body);
        if let Some(wait) = answer.head.get("retry-after") {
            response = header(response, "retry-after", wait)?;
        }
        Ok(response)
    }
}

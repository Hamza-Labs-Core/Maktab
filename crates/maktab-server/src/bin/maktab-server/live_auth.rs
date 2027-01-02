//! Regional, pre-provisioned accounts only. The browser carries an opaque
//! handle. Lookup, idle expiry, binding changes and logout use the primary.
//!
//! An organization may sign in with a provider of its own. Then a session of ours is nobody's
//! but an operator's, and an account is one of that provider.
use super::*;
use maktab_crypto::{
    base64url_decode, base64url_encode, pkce_s256_challenge, KeyPurpose, Mac32, SealedBox,
};
use maktab_protocol::{
    audit::{AuditEventCode, AuditOutcome},
    auth::{Issuer, LoginError},
};
use maktab_server::{
    auth::{
        discovery::DiscoveryCache,
        oidc::{Es256IdTokenVerifier, TokenBinding},
        provider::{self, Provider, Refusal},
    },
    http::{
        form_encode,
        origin::{decode_handle, expired_host_cookie, host_cookie, read_cookie, SESSION_COOKIE},
        parse_query, BackChannel, OutboundRequest, OutboundResponse, TransportError,
    },
};
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};

const START_LOGIN: &str = "INSERT INTO login_tx(state_mac,browser_mac,nonce_hash,verifier_box,tenant_id,region,issuer,client_id,redirect_id,binding_ver,return_route,expires_at)
                    SELECT $1,$2,$3,$4,tenant_id,region,$5,$6,1,binding_ver,1,now()+interval '5 minutes'
                    FROM org_identity_bindings WHERE enabled AND identity_mode='default_hamza_sso' AND region=$7 AND environment=$8";
const ISSUE_SESSION: &str = "INSERT INTO web_sessions(handle_mac,session_id,tenant_id,actor_id,issuer,sid_mac,csrf_mac,assurance,auth_time,binding_ver,idle_until,absolute_until)
                SELECT $1,$2,b.tenant_id,i.id,i.iss,$3,$4,$5,to_timestamp($6),b.binding_ver,now()+interval '30 minutes',now()+interval '1 hour'
                FROM identities i JOIN org_members m ON i.id=m.actor_id JOIN org_identity_bindings b USING(tenant_id)
                WHERE i.sub=$7 AND i.iss=$8 AND m.status='active' AND b.enabled AND b.binding_ver=$9 AND b.region=$10 AND b.environment=$11 AND b.identity_mode='default_hamza_sso' RETURNING actor_id";

/// Names a session, in an answer and in the request that ends it. Nobody gets in with it: it is
/// made with a key of its own from what the database keeps, and neither can be had from it.
pub(super) const SESSION: &str = "live-session";

#[derive(Clone)]
pub(super) struct Account {
    pub actor: ActorId,
    pub id: Uuid,
    /// The provider that `subject` is from, unless it is ours. The same subject of another
    /// provider is somebody else.
    pub issuer: Option<String>,
    pub subject: String,
    /// Signed in with a second factor or a passkey.
    pub mfa: bool,
    /// Looks after the organization: its settings and its audit log.
    pub admin: bool,
    /// Runs the service. Only an account of ours can, never one of an organization.
    pub operator: bool,
    /// Their unbroken membership of the organization. Another one after a suspension.
    pub tenure: Uuid,
}

/// How the organization signs in, as the database has it.
pub(super) struct Organization {
    pub handle: String,
    pub provider: Option<Provider>,
    pub enabled: bool,
    /// A restore of the database brought these back, and the ledger knows of a later change.
    /// Then only the operators get in, until one of them has saved how it is to be.
    pub outdated: bool,
}

impl From<Refusal> for Failure {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Denied => DENIED,
            Refusal::Unavailable => BUSY,
        }
    }
}

pub(super) fn outcome_for(path: &str) -> fn(u16) {
    match path {
        "/v1/live/login" => outcome!("live.oidc.login"),
        "/v1/live/callback" => outcome!("live.oidc.callback"),
        "/v1/live/logout" | "/v1/live/signout" => outcome!("live.oidc.logout"),
        _ => |_| {},
    }
}

impl api::WebSessions for Store {
    fn identity(&self, head: &RequestHead) -> Option<(ActorId, TenantId, Uuid)> {
        let a = self.account(head).ok()??;
        Some((a.actor, self.cfg.scope.tenant_id, a.id))
    }
}

impl Store {
    pub(super) fn app<T>(
        &self,
        f: impl FnOnce(&mut postgres::Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        self.with_client(db::APP_SERVICE_ROLE, |conn| {
            let mut tx = conn.transaction()?;
            tx.batch_execute(db::BEGIN_APP_TRANSACTION_SQL)?;
            tx.query_one(
                "SELECT set_config('maktab.tenant_id',$1,true)",
                &[&self.cfg.scope.tenant_id.0.to_string()],
            )?;
            let tenant = self.cfg.scope.tenant_id.0;
            let row = tx.query_one(
                "SELECT auth_restore_pending(),coalesce((SELECT binding_ver
                 FROM org_identity_bindings WHERE tenant_id=$1),0)",
                &[&tenant],
            )?;
            if row.get(0) {
                return Err(BUSY);
            }
            // What the ledger has and the database lacks: a restore that nobody noticed, or
            // a change that failed after its entry. Either way no session outlives it.
            let known = u64::try_from(row.get::<_, i64>(1)).map_err(|_| BUSY)?;
            for moved in self.identity.moves_after(known)? {
                let version = i64::try_from(moved.version).map_err(|_| BUSY)?;
                tx.query_one(
                    "SELECT auth_lower_binding($1,$2,$3,$4)",
                    &[&tenant, &version, &moved.enabled, &moved.entry],
                )?;
                tracing::warn!(name:"live.organization.reapplied", accepted = true);
            }
            let value = f(&mut tx)?;
            tx.commit()?;
            Ok(value)
        })
    }

    fn handle(&self, head: &RequestHead) -> Result<Option<maktab_crypto::Mac32>> {
        let Some(cookie) = read_cookie(head, SESSION_COOKIE).map_err(|_| DENIED)? else {
            return Ok(None);
        };
        let secret = decode_handle(cookie).ok_or(DENIED)?;
        Ok(Some(
            self.cfg
                .keys
                .mac(KeyPurpose::SessionHandle, &[secret.expose()]),
        ))
    }

    fn sign_out_mac(&self, handle: &Mac32) -> Mac32 {
        let keys = &self.cfg.keys;
        keys.mac(KeyPurpose::LiveSignOut, &[handle.as_bytes()])
    }

    /// The name of the session that this request came with, for `SESSION`.
    pub(super) fn session_name(&self, head: &RequestHead) -> Result<Option<String>> {
        let handle = self.handle(head)?;
        Ok(handle.map(|mac| base64url_encode(self.sign_out_mac(&mac).as_bytes())))
    }

    pub fn account(&self, head: &RequestHead) -> Result<Option<Account>> {
        let Some(mac) = self.handle(head)? else {
            return Ok(None);
        };
        let env = self.cfg.site.environment();
        self.app(|tx| {
            let row = tx.query_opt(
                "SELECT s.actor_id,s.session_id,i.sub,s.assurance>=3,m.role IN ('owner','admin'),
                s.issuer=$4 AND i.sub=ANY($5),m.tenure,NULLIF(i.iss,$4) FROM web_sessions s
                JOIN org_members m USING (tenant_id,actor_id)
                JOIN org_identity_bindings b USING(tenant_id,binding_ver)
                JOIN identities i ON i.id=s.actor_id AND i.iss=s.issuer
                LEFT JOIN organization_logins o USING(tenant_id)
                WHERE s.handle_mac=$1 AND s.revoked_at IS NULL AND s.idle_until>now()
                AND s.absolute_until>now() AND b.enabled AND b.region=$2 AND b.environment=$3
                AND b.identity_mode='default_hamza_sso' AND m.status='active'
                AND (s.issuer=$4 AND (o.enabled IS NOT TRUE OR i.sub=ANY($5))
                    OR o.enabled AND s.issuer=o.issuer)",
                &[
                    &mac.as_bytes().as_slice(),
                    &self.cfg.scope.region.as_str(),
                    &env.as_str(),
                    &env.issuer_url(),
                    &self.cfg.operators,
                ],
            )?;
            Ok(row.map(|r| Account {
                actor: ActorId(r.get(0)),
                id: r.get(1),
                subject: r.get(2),
                mfa: r.get(3),
                admin: r.get(4),
                operator: r.get(5),
                tenure: r.get(6),
                issuer: r.get(7),
            }))
        })
    }

    pub(super) fn organization(&self) -> Result<Organization> {
        let env = self.cfg.site.environment();
        // Before the settings: a change in between is newer in both or in neither.
        let newest = self.identity.newest()?;
        let row = self.app(|tx| {
            Ok(tx.query_opt(
                "SELECT b.org_handle,o.issuer,o.client_id,o.domains::text,o.enabled IS TRUE,
                    coalesce(o.binding_ver,0)
                FROM org_identity_bindings b LEFT JOIN organization_logins o USING(tenant_id)
                WHERE b.tenant_id=$1 AND b.region=$2 AND b.environment=$3 AND b.enabled",
                &[
                    &self.cfg.scope.tenant_id.0,
                    &self.cfg.scope.region.as_str(),
                    &env.as_str(),
                ],
            )?)
        })?;
        let row = row.ok_or(DENIED)?;
        let provider = match row.get::<_, Option<String>>(1) {
            None => None,
            Some(issuer) => Some(Provider {
                issuer,
                client_id: row.get(2),
                domains: serde_json::from_str(row.get(3)).map_err(|_| BUSY)?,
            }),
        };
        Ok(Organization {
            handle: row.get(0),
            provider,
            enabled: row.get(4),
            outdated: u64::try_from(row.get::<_, i64>(5)).map_err(|_| BUSY)? < newest,
        })
    }

    /// Whether the organization signs in with its own provider. Then nobody else gets in.
    pub(super) fn closed(&self) -> Result<bool> {
        let organization = self.organization()?;
        Ok(organization.enabled || organization.outdated)
    }

    /// The accounts of a name. To give somebody access it has to be one that can sign in now.
    /// To take it away, any: they may be from before the organization had another provider.
    pub fn resolve(&self, subject: &str, any: bool) -> Result<Vec<ActorId>> {
        let rows = self.app(|tx| {
            Ok(tx.query(
                "SELECT i.id FROM identities i WHERE i.sub=$1 AND ($3 OR i.iss=coalesce(
                    (SELECT o.issuer FROM organization_logins o WHERE o.enabled),$2))",
                &[&subject, &self.cfg.site.environment().issuer_url(), &any],
            )?)
        })?;
        if rows.is_empty() {
            return Err(DENIED);
        }
        Ok(rows.iter().map(|row| ActorId(row.get(0))).collect())
    }

    /// Whether no other provider has an account of this name.
    pub(super) fn sole(&self, subject: &str) -> Result<bool> {
        self.app(|tx| {
            let sql = "SELECT count(*)=1 FROM identities WHERE sub=$1";
            Ok(tx.query_one(sql, &[&subject])?.get(0))
        })
    }

    /// The names of accounts, as their provider calls them, and that provider if it is not ours.
    pub(super) fn subjects(
        &self,
        actors: &[Uuid],
    ) -> Result<BTreeMap<ActorId, (Option<String>, String)>> {
        if actors.is_empty() {
            return Ok(BTreeMap::new());
        }
        self.app(|tx| {
            let rows = tx.query(
                "SELECT id,NULLIF(iss,$2),sub FROM identities WHERE id=ANY($1)",
                &[&actors, &self.cfg.site.environment().issuer_url()],
            )?;
            Ok(rows
                .iter()
                .map(|row| (ActorId(row.get(0)), (row.get(1), row.get(2))))
                .collect())
        })
    }

    /// Those of these people who are active in the organization now, with the `tenure` of each.
    pub(super) fn tenures(&self, actors: &[Uuid]) -> Result<BTreeMap<Uuid, Uuid>> {
        self.app(|tx| {
            let rows = tx.query(
                "SELECT actor_id,tenure FROM org_members
                 WHERE tenant_id=$1 AND status='active' AND actor_id=ANY($2)",
                &[&self.cfg.scope.tenant_id.0, &actors],
            )?;
            Ok(rows.iter().map(|row| (row.get(0), row.get(1))).collect())
        })
    }

    fn signed_in(
        &self,
        actor: ActorId,
        event: AuditEventCode,
        outcome: AuditOutcome,
    ) -> Result<()> {
        self.drive(actor, |tx| {
            Ok(tx.live_audit(actor, event, None, outcome, uuid()?)?)
        })
    }

    /// Sign in, come back, sign out. A way back that leads nowhere is over: its proof is taken
    /// from the browser, and whoever wants to try again begins anew.
    pub fn oidc(&self, head: &RequestHead) -> Result<Response> {
        match head.path() {
            "/v1/live/logout" => self.sign_out(head),
            "/v1/live/signout" => self.sign_out_of(head),
            "/v1/live/login" => self.sign_in(head),
            _ => self.come_back(head).or_else(|refused| {
                let expired = expired_host_cookie(FLOW);
                header(error(refused), "set-cookie", &expired)
            }),
        }
    }

    fn sign_out(&self, head: &RequestHead) -> Result<Response> {
        if let Some(mac) = self.handle(head)? {
            self.revoke(&mac)?;
        }
        header(
            reply(204, "application/json", vec![]),
            "set-cookie",
            &expired_host_cookie(SESSION_COOKIE),
        )
    }

    /// Ends the session that the browser names in `SESSION`, or none. The browser may belong to
    /// somebody else since it asked for that name, and may again before this answer arrives. So
    /// another session is left alone, and the cookie is not touched: that of an ended session is
    /// worth nothing, and a newer one is not ours to take.
    fn sign_out_of(&self, head: &RequestHead) -> Result<Response> {
        let meant = head.single_header(SESSION).map_err(|_| INVALID)?;
        let meant = base64url_decode(meant.ok_or(INVALID)?).map_err(|_| INVALID)?;
        let meant = Mac32::from_bytes(meant.try_into().map_err(|_| INVALID)?);
        let mac = self.handle(head)?.ok_or(LOGIN)?;
        if self.sign_out_mac(&mac) != meant {
            return Err(Failure(412, "session"));
        }
        self.revoke(&mac)?;
        Ok(reply(204, "application/json", vec![]))
    }

    fn revoke(&self, mac: &Mac32) -> Result<()> {
        self.app(|tx| {
            tx.query(
                "SELECT session_id FROM auth_revoke_session($1,$2)",
                &[&mac.as_bytes().as_slice(), &uuid()?],
            )?;
            Ok(())
        })
    }

    fn mac(&self, purpose: KeyPurpose, value: &str) -> maktab_crypto::Mac32 {
        self.cfg.keys.mac(purpose, &[value.as_bytes()])
    }

    fn redirect(&self) -> String {
        format!("{}/v1/live/callback", self.cfg.site.origin())
    }

    fn sign_in(&self, head: &RequestHead) -> Result<Response> {
        let cfg = &self.cfg;
        let env = cfg.site.environment();
        let query = parse_query(head.query().unwrap_or_default()).map_err(|_| INVALID)?;
        let org = query
            .iter()
            .find(|(key, name)| key == "org" && !name.is_empty());
        let (issuer, client, endpoint, scope) = if let Some((_, name)) = org {
            // An unknown one and one that is switched off look the same.
            let own = self.organization()?;
            let open = own.enabled && !own.outdated && cfg.organization_secret.is_some();
            let known = open && own.handle == *name;
            let provider = own.provider.filter(|_| known).ok_or(DENIED)?;
            let endpoints = provider::discover(&Https(None), &provider.issuer)?;
            let scope = if provider.domains.is_empty() {
                "openid"
            } else {
                "openid email"
            };
            (
                provider.issuer,
                provider.client_id,
                endpoints.authorization,
                scope,
            )
        } else {
            let issuer = Issuer::registered(env);
            let info = ours(&issuer).metadata(env, &issuer).map_err(|_| BUSY)?;
            (
                issuer.as_str().to_owned(),
                cfg.client.as_str().to_owned(),
                info.authorization_endpoint,
                "openid",
            )
        };
        let redirect = self.redirect();
        let (state, browser, nonce, verifier) = (random()?, random()?, random()?, random()?);
        let challenge = pkce_s256_challenge(&verifier);
        let sealed = cfg
            .keys
            .key(KeyPurpose::VerifierBox)
            .seal(
                &OsRandom,
                &[state.as_bytes(), redirect.as_bytes()],
                verifier.as_bytes(),
            )
            .map_err(|_| BUSY)?;
        self.app(|tx| {
            let count = tx.execute(
                START_LOGIN,
                &[
                    &self
                        .mac(KeyPurpose::LoginState, &state)
                        .as_bytes()
                        .as_slice(),
                    &self
                        .mac(KeyPurpose::BrowserBinding, &browser)
                        .as_bytes()
                        .as_slice(),
                    &sha256(nonce.as_bytes()).as_slice(),
                    &sealed.as_bytes(),
                    &issuer,
                    &client,
                    &cfg.scope.region.as_str(),
                    &env.as_str(),
                ],
            )?;
            if count != 1 {
                return Err(DENIED);
            }
            Ok(())
        })?;
        let mut query = vec![
            ("client_id", client.as_str()),
            ("state", state.as_str()),
            ("nonce", nonce.as_str()),
            ("redirect_uri", redirect.as_str()),
            ("scope", scope),
            ("response_type", "code"),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ];
        if org.is_none() {
            query.push(("max_age", "3600"));
        }
        let query = form_encode(&query);
        let joint = if endpoint.contains('?') { '&' } else { '?' };
        let res = header(
            reply(302, "text/plain", vec![]),
            "location",
            &format!("{endpoint}{joint}{query}"),
        )?;
        header(
            res,
            "set-cookie",
            &host_cookie(FLOW, &browser).map_err(|_| BUSY)?,
        )
    }

    fn come_back(&self, head: &RequestHead) -> Result<Response> {
        let cfg = &self.cfg;
        let query = parse_query(head.query().unwrap_or_default()).map_err(|_| INVALID)?;
        let param = |key: &str| {
            query
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
        };
        let state = param("state").ok_or(INVALID)?;
        let browser = read_cookie(head, FLOW)
            .map_err(|_| INVALID)?
            .ok_or(INVALID)?;
        // It is the provider that the way began with, whatever the address says.
        let row = self.app(|tx| {
            tx.query_opt(
                "SELECT nonce_hash,verifier_box,binding_ver,issuer,client_id
                 FROM auth_consume_login_tx($1,$2) WHERE tenant_id=$3",
                &[
                    &self
                        .mac(KeyPurpose::LoginState, state)
                        .as_bytes()
                        .as_slice(),
                    &self
                        .mac(KeyPurpose::BrowserBinding, browser)
                        .as_bytes()
                        .as_slice(),
                    &cfg.scope.tenant_id.0,
                ],
            )?
            .ok_or(INVALID)
        })?;
        let flow = Flow {
            issuer: row.get(3),
            client: row.get(4),
            nonce: row.get::<_, Vec<u8>>(0).try_into().map_err(|_| INVALID)?,
            verifier: cfg
                .keys
                .key(KeyPurpose::VerifierBox)
                .open(
                    &[state.as_bytes(), self.redirect().as_bytes()],
                    &SealedBox::from_bytes(row.get(1)),
                )
                .map_err(|_| INVALID)?,
            code: param("code").map(str::to_owned),
            from: param("iss").map(str::to_owned),
        };
        let person = self.identify(&flow);
        if matches!(person, Err(Failure(403, _))) {
            self.signed_in(
                ActorId(Uuid::nil()),
                AuditEventCode::LoginDenied,
                AuditOutcome::Denied,
            )?;
        }
        let person = person?;
        let handle = OsRandom.generate(32).map_err(|_| BUSY)?;
        let digest = cfg.keys.mac(KeyPurpose::SessionHandle, &[&handle]);
        let csrf = self.mac(KeyPurpose::Csrf, &random()?);
        let actor: Option<Uuid> = self.app(|tx| {
            let row = tx.query_opt(
                ISSUE_SESSION,
                &[
                    &digest.as_bytes().as_slice(),
                    &uuid()?,
                    &person.sid.as_bytes().as_slice(),
                    &csrf.as_bytes().as_slice(),
                    &person.assurance,
                    &(person.auth_time as f64),
                    &person.subject,
                    &flow.issuer,
                    &row.get::<_, i64>(2),
                    &cfg.scope.region.as_str(),
                    &cfg.site.environment().as_str(),
                ],
            )?;
            Ok(row.map(|row| row.get(0)))
        })?;
        let Some(actor) = actor else {
            self.signed_in(
                ActorId(Uuid::nil()),
                AuditEventCode::LoginDenied,
                AuditOutcome::Denied,
            )?;
            return Err(DENIED);
        };
        // Without its record there is no sign-in: the browser never gets the handle.
        self.signed_in(ActorId(actor), AuditEventCode::Login, AuditOutcome::Success)?;
        let res = header(
            reply(302, "text/plain", vec![]),
            "location",
            &format!("{}/", cfg.site.origin()),
        )?;
        let res = header(res, "set-cookie", &expired_host_cookie(FLOW))?;
        header(
            res,
            "set-cookie",
            &host_cookie(SESSION_COOKIE, &base64url_encode(&handle)).map_err(|_| BUSY)?,
        )
    }

    /// Exchange the code, and believe only what the provider has signed.
    fn identify(&self, flow: &Flow) -> Result<Person> {
        let cfg = &self.cfg;
        let env = cfg.site.environment();
        let issuer = Issuer::registered(env);
        let own = flow.issuer != issuer.as_str();
        // RFC 9207: a provider that says it names itself in the answer has to do it.
        let named = |required: bool| match &flow.from {
            Some(from) => *from == flow.issuer,
            None => !required,
        };
        let code = flow.code.as_deref().ok_or(INVALID)?;
        if own {
            let organization = self.organization()?;
            let open = organization.enabled && !organization.outdated;
            let provider = organization
                .provider
                .filter(|p| open && p.issuer == flow.issuer)
                .filter(|p| p.client_id == flow.client)
                .ok_or(DENIED)?;
            let secret = cfg.organization_secret.as_ref().ok_or(DENIED)?;
            let channel = Https(None);
            let endpoints = provider::discover(&channel, &provider.issuer)?;
            if !named(endpoints.names_itself) {
                return Err(DENIED);
            }
            let token = self.exchange(&channel, endpoints.token, flow, secret, code)?;
            let id_token = token["id_token"].as_str().ok_or(DENIED)?;
            let who = provider.verify(
                &channel,
                &endpoints.keys,
                id_token,
                &flow.nonce,
                SystemClock.now().secs(),
            )?;
            let sid = who.sid.map_or_else(random, Ok)?;
            return Ok(Person {
                subject: who.subject,
                sid: self.mac(KeyPurpose::UpstreamSid, &sid),
                assurance: if who.mfa { 4 } else { 0 },
                auth_time: who.auth_time,
            });
        }
        if flow.client != cfg.client.as_str() {
            return Err(DENIED);
        }
        let cache = ours(&issuer);
        let info = cache.metadata(env, &issuer).map_err(|_| BUSY)?;
        if !named(info.authorization_response_iss_parameter_supported) {
            return Err(DENIED);
        }
        let channel = Https(Some(issuer.clone()));
        let token = self.exchange(&channel, info.token_endpoint, flow, &cfg.secret, code)?;
        let subject = Es256IdTokenVerifier::new(env, cache)
            .verify_for_client(
                &SecretString::new(token["id_token"].as_str().ok_or(DENIED)?),
                &issuer,
                &cfg.client,
                Some(flow.nonce),
                SystemClock.now(),
                TokenBinding {
                    code: Some(code),
                    access_token: token["access_token"].as_str(),
                },
            )
            .map_err(|error| match error {
                LoginError::Unavailable => BUSY,
                _ => DENIED,
            })?;
        let operator = cfg.operators.iter().any(|sub| sub == subject.sub.as_str());
        if !operator && self.closed()? {
            return Err(DENIED);
        }
        Ok(Person {
            subject: subject.sub.as_str().to_owned(),
            sid: self.mac(KeyPurpose::UpstreamSid, subject.sid.expose()),
            assurance: subject.assurance.code(),
            auth_time: subject.auth_time.secs(),
        })
    }

    fn exchange(
        &self,
        channel: &Https,
        url: String,
        flow: &Flow,
        secret: &SecretString,
        code: &str,
    ) -> Result<Value> {
        let body = form_encode(&[
            ("client_id", flow.client.as_str()),
            ("client_secret", secret.expose()),
            ("code", code),
            (
                "code_verifier",
                std::str::from_utf8(flow.verifier.expose()).map_err(|_| DENIED)?,
            ),
            ("redirect_uri", &self.redirect()),
            ("grant_type", "authorization_code"),
        ]);
        let token = channel
            .send(&OutboundRequest {
                method: Method::Post,
                url,
                headers: vec![(
                    "content-type".into(),
                    "application/x-www-form-urlencoded".into(),
                )],
                body: body.into_bytes(),
                max_response_bytes: 65536,
            })
            .map_err(|_| BUSY)?;
        match token.status {
            200 => serde_json::from_slice(&token.body).map_err(|_| DENIED),
            400..=499 => Err(DENIED),
            _ => Err(BUSY),
        }
    }
}

const FLOW: &str = "__Host-maktab_login";

/// A sign-in that is under way, as it was begun, and what the browser came back with.
struct Flow {
    issuer: String,
    client: String,
    nonce: [u8; 32],
    verifier: maktab_crypto::SecretBytes,
    code: Option<String>,
    from: Option<String>,
}

struct Person {
    subject: String,
    sid: maktab_crypto::Mac32,
    assurance: i16,
    auth_time: u64,
}

fn random() -> Result<String> {
    Ok(base64url_encode(&OsRandom.generate(32).map_err(|_| BUSY)?))
}

fn ours(issuer: &Issuer) -> Arc<DiscoveryCache> {
    let channel = Arc::new(Https(Some(issuer.clone())));
    Arc::new(DiscoveryCache::new(channel, Arc::new(SystemClock)))
}

// Our issuer is one fixed host. An organization's provider may be anywhere on the public
// internet, and never in our own network. No redirects, ambiguous framing or oversized replies.
pub(super) struct Https(pub Option<Issuer>);
impl BackChannel for Https {
    fn send(&self, req: &OutboundRequest) -> std::result::Result<OutboundResponse, TransportError> {
        self.fetch(req).ok_or(TransportError::Unreachable)
    }
}
fn write_request(io: &mut impl Write, req: &OutboundRequest, host: &str, path: &str) -> Option<()> {
    write!(
        io,
        "{} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n",
        req.method.as_str()
    )
    .ok()?;
    if req.method == Method::Post || !req.body.is_empty() {
        write!(io, "Content-Length: {}\r\n", req.body.len()).ok()?;
    }
    for (k, v) in &req.headers {
        if k.contains(['\r', '\n']) || v.contains(['\r', '\n']) {
            return None;
        }
        write!(io, "{k}: {v}\r\n").ok()?;
    }
    io.write_all(b"\r\n").ok()?;
    io.write_all(&req.body).ok()?;
    Some(())
}

/// An address that belongs to somebody else, on the internet.
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_multicast()
                || ip.is_broadcast()
                || a == 0
                || a >= 240
                || a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(ip) => public(IpAddr::V4(ip)),
            // Global unicast, and not one that leads to an address of the other kind.
            None => {
                let [first, second, ..] = ip.segments();
                first & 0xe000 == 0x2000 && first != 0x2002 && !(first == 0x2001 && second == 0)
            }
        },
    }
}

/// `https://host[:port]/path`, taken apart. An address with a name in it is none.
fn target(url: &str) -> Option<(&str, u16, &str)> {
    let rest = url.strip_prefix("https://")?;
    if !rest.bytes().all(|b| b.is_ascii_graphic()) || rest.contains(['#', '\\']) {
        return None;
    }
    let (place, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, "/"),
    };
    let (host, port) = match place.split_once(':') {
        Some((host, port)) => (host, port.parse().ok()?),
        None => (place, 443),
    };
    let named = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-');
    (!host.is_empty() && host.bytes().all(named)).then_some((host, port, path))
}

/// One line of the head, without its end.
fn line(io: &mut impl Read, left: &mut usize) -> Option<String> {
    let (mut line, mut byte) = (Vec::new(), [0]);
    while !line.ends_with(b"\r\n") {
        *left = left.checked_sub(1)?;
        io.read_exact(&mut byte).ok()?;
        line.push(byte[0]);
    }
    line.truncate(line.len() - 2);
    String::from_utf8(line).ok()
}

fn read_response(io: &mut impl Read, max: usize) -> Option<OutboundResponse> {
    let mut left = 16384;
    let status = line(io, &mut left)?;
    let status = status.split_whitespace().nth(1)?.parse().ok()?;
    let mut headers = vec![];
    let mut len = None;
    let mut chunked = false;
    loop {
        let field = line(io, &mut left)?;
        if field.is_empty() {
            break;
        }
        let (k, v) = field.split_once(':')?;
        let v = v.trim();
        if k.eq_ignore_ascii_case("transfer-encoding") {
            if chunked || !v.eq_ignore_ascii_case("chunked") {
                return None;
            }
            chunked = true;
        }
        if k.eq_ignore_ascii_case("content-length") {
            if len.is_some() || !v.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            len = Some(v.parse::<usize>().ok()?);
        }
        headers.push((k.to_owned(), v.to_owned()));
    }
    let mut body = Vec::new();
    if chunked {
        if len.is_some() {
            return None;
        }
        loop {
            let mut left = 256;
            let size = line(io, &mut left)?;
            let size = size.split(';').next()?.trim();
            if size.is_empty() || !size.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let size = usize::from_str_radix(size, 16).ok()?;
            if size == 0 {
                break;
            }
            let from = body.len();
            if size > max - from {
                return None;
            }
            body.resize(from + size, 0);
            io.read_exact(&mut body[from..]).ok()?;
            if !line(io, &mut left)?.is_empty() {
                return None;
            }
        }
    } else if let Some(n) = len {
        if n > max {
            return None;
        }
        body.resize(n, 0);
        io.read_exact(&mut body).ok()?;
    } else {
        io.take(max as u64 + 1).read_to_end(&mut body).ok()?;
        if body.len() > max {
            return None;
        }
    }
    Some(OutboundResponse {
        status,
        headers,
        body,
    })
}

impl Https {
    fn fetch(&self, req: &OutboundRequest) -> Option<OutboundResponse> {
        let (host, port, path) = target(&req.url)?;
        if let Some(issuer) = &self.0 {
            // Our own, and nothing beside it.
            let under = req.url.strip_prefix(issuer.as_str())?;
            if !under.starts_with('/') {
                return None;
            }
        }
        let mut roots = rustls::RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .ok()?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let tls =
            rustls::ClientConnection::new(Arc::new(cfg), host.to_owned().try_into().ok()?).ok()?;
        let limit = Duration::from_secs(8);
        let socket = (host, port)
            .to_socket_addrs()
            .ok()?
            .filter(|addr| self.0.is_some() || public(addr.ip()))
            .take(3)
            .find_map(|addr| TcpStream::connect_timeout(&addr, limit).ok())?;
        socket.set_read_timeout(Some(limit)).ok()?;
        socket.set_write_timeout(Some(limit)).ok()?;
        let mut io = rustls::StreamOwned::new(tls, socket);
        let name = if port == 443 {
            host.to_owned()
        } else {
            format!("{host}:{port}")
        };
        write_request(&mut io, req, &name, path)?;
        io.flush().ok()?;
        read_response(&mut io, req.max_response_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oidc_get_omits_content_length_but_post_frames_its_body() {
        for (method, data, expected) in [
            (Method::Get, "", None),
            (Method::Post, "", Some(0)),
            (Method::Post, "code=test", Some(9)),
            (Method::Get, "x", Some(1)),
        ] {
            let req = OutboundRequest {
                method,
                url: "https://example.test/oidc".into(),
                headers: vec![],
                body: data.as_bytes().to_vec(),
                max_response_bytes: 128,
            };
            let mut bytes = vec![];
            write_request(&mut bytes, &req, "example.test", "/oidc").unwrap();
            let wire = String::from_utf8(bytes).unwrap();
            let (head, body) = wire.split_once("\r\n\r\n").unwrap();
            assert_eq!(body, data);
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: "));
            assert_eq!(length, expected.map(|n| n.to_string()).as_deref());
        }
    }
}

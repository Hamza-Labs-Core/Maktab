//! Regional, pre-provisioned accounts only. The browser carries an opaque
//! handle. Lookup, idle expiry, binding changes and logout use the primary.
use super::*;
use maktab_crypto::{base64url_encode, pkce_s256_challenge, KeyPurpose, SealedBox};
use maktab_protocol::auth::Issuer;
use maktab_server::{
    auth::{
        discovery::DiscoveryCache,
        oidc::{Es256IdTokenVerifier, TokenBinding},
    },
    http::{
        form_encode,
        origin::{decode_handle, expired_host_cookie, host_cookie, read_cookie, SESSION_COOKIE},
        parse_query, BackChannel, OutboundRequest, OutboundResponse, TransportError,
    },
};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};

const START_LOGIN: &str = "INSERT INTO login_tx(state_mac,browser_mac,nonce_hash,verifier_box,tenant_id,region,issuer,client_id,redirect_id,binding_ver,return_route,expires_at)
                    SELECT $1,$2,$3,$4,tenant_id,region,$5,$6,1,binding_ver,1,now()+interval '5 minutes'
                    FROM org_identity_bindings WHERE enabled AND identity_mode='default_hamza_sso' AND region=$7 AND environment=$8";
const ISSUE_SESSION: &str = "INSERT INTO web_sessions(handle_mac,session_id,tenant_id,actor_id,issuer,sid_mac,csrf_mac,assurance,auth_time,binding_ver,idle_until,absolute_until)
                SELECT $1,$2,b.tenant_id,i.id,i.iss,$3,$4,$5,to_timestamp($6),b.binding_ver,now()+interval '30 minutes',now()+interval '1 hour'
                FROM identities i JOIN org_members m ON i.id=m.actor_id JOIN org_identity_bindings b USING(tenant_id)
                WHERE i.sub=$7 AND i.iss=$8 AND m.status='active' AND b.enabled AND b.binding_ver=$9 AND b.region=$10 AND b.environment=$11 AND b.identity_mode='default_hamza_sso'";

#[derive(Clone)]
pub(super) struct Account {
    pub actor: ActorId,
    pub id: Uuid,
    pub subject: String,
}

pub(super) fn outcome_for(path: &str) -> fn(u16) {
    match path {
        "/v1/live/login" => outcome!("live.oidc.login"),
        "/v1/live/callback" => outcome!("live.oidc.callback"),
        "/v1/live/logout" => outcome!("live.oidc.logout"),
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
            if tx
                .query_one("SELECT auth_restore_pending()", &[])?
                .get::<_, bool>(0)
            {
                return Err(BUSY);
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

    pub fn account(&self, head: &RequestHead) -> Result<Option<Account>> {
        let Some(mac) = self.handle(head)? else {
            return Ok(None);
        };
        let env = self.cfg.site.environment();
        self.app(|tx| {
            let row = tx.query_opt(
                "SELECT s.actor_id,s.session_id,i.sub FROM web_sessions s
                JOIN org_members m USING (tenant_id,actor_id)
                JOIN org_identity_bindings b USING(tenant_id,binding_ver)
                JOIN identities i ON i.id=s.actor_id AND i.iss=s.issuer
                WHERE s.handle_mac=$1 AND s.revoked_at IS NULL AND s.idle_until>now()
                AND s.absolute_until>now() AND b.enabled AND b.region=$2 AND b.environment=$3
                AND b.identity_mode='default_hamza_sso' AND m.status='active' AND s.issuer=$4",
                &[
                    &mac.as_bytes().as_slice(),
                    &self.cfg.scope.region.as_str(),
                    &env.as_str(),
                    &env.issuer_url(),
                ],
            )?;
            Ok(row.map(|r| Account {
                actor: ActorId(r.get(0)),
                id: r.get(1),
                subject: r.get(2),
            }))
        })
    }

    pub fn resolve(&self, subject: &str) -> Result<ActorId> {
        self.app(|tx| {
            Ok(ActorId(
                tx.query_opt(
                    "SELECT id FROM identities WHERE sub=$1 AND iss=$2",
                    &[&subject, &self.cfg.site.environment().issuer_url()],
                )?
                .ok_or(DENIED)?
                .get(0),
            ))
        })
    }

    pub fn oidc(&self, head: &RequestHead) -> Result<Response> {
        const FLOW: &str = "__Host-maktab_login";
        if head.path() == "/v1/live/logout" {
            if let Some(mac) = self.handle(head)? {
                self.app(|tx| {
                    tx.query(
                        "SELECT session_id FROM auth_revoke_session($1,$2)",
                        &[&mac.as_bytes().as_slice(), &uuid()?],
                    )?;
                    Ok(())
                })?;
            }
            return header(
                reply(204, "application/json", vec![]),
                "set-cookie",
                &expired_host_cookie(SESSION_COOKIE),
            );
        }
        let cfg = &self.cfg;
        let env = cfg.site.environment();
        let issuer = Issuer::registered(env);
        let channel = Arc::new(Https(issuer.clone()));
        let cache = Arc::new(DiscoveryCache::new(channel.clone(), Arc::new(SystemClock)));
        let info = cache.metadata(env, &issuer).map_err(|_| BUSY)?;
        let redirect = format!("{}/v1/live/callback", cfg.site.origin());
        let random =
            || Ok::<_, Failure>(base64url_encode(&OsRandom.generate(32).map_err(|_| BUSY)?));
        let mac = |p, v: &str| cfg.keys.mac(p, &[v.as_bytes()]);
        let verifier_key = cfg.keys.key(KeyPurpose::VerifierBox);
        let empty = || reply(302, "text/plain", vec![]);
        if head.path() == "/v1/live/login" {
            let (state, browser, nonce, verifier) = (random()?, random()?, random()?, random()?);
            let challenge = pkce_s256_challenge(&verifier);
            let sealed = verifier_key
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
                        &mac(KeyPurpose::LoginState, &state).as_bytes().as_slice(),
                        &mac(KeyPurpose::BrowserBinding, &browser)
                            .as_bytes()
                            .as_slice(),
                        &sha256(nonce.as_bytes()).as_slice(),
                        &sealed.as_bytes(),
                        &issuer.as_str(),
                        &cfg.client.as_str(),
                        &cfg.scope.region.as_str(),
                        &env.as_str(),
                    ],
                )?;
                if count != 1 {
                    return Err(DENIED);
                }
                Ok(())
            })?;
            let query = form_encode(&[
                ("client_id", cfg.client.as_str()),
                ("state", &state),
                ("nonce", &nonce),
                ("redirect_uri", &redirect),
                ("scope", "openid"),
                ("response_type", "code"),
                ("code_challenge", &challenge),
                ("code_challenge_method", "S256"),
                ("max_age", "3600"),
            ]);
            let res = header(
                empty(),
                "location",
                &format!("{}?{query}", info.authorization_endpoint),
            )?;
            return header(
                res,
                "set-cookie",
                &host_cookie(FLOW, &browser).map_err(|_| BUSY)?,
            );
        }
        let query = parse_query(head.query().ok_or(DENIED)?).map_err(|_| DENIED)?;
        let param = |key: &str| {
            query
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
        };
        let state = param("state").ok_or(DENIED)?;
        let code = param("code").ok_or(DENIED)?;
        if param("iss").is_some_and(|i| i != issuer.as_str())
            || info.authorization_response_iss_parameter_supported && param("iss").is_none()
        {
            return Err(DENIED);
        }
        let browser = read_cookie(head, FLOW).map_err(|_| DENIED)?.ok_or(DENIED)?;
        let row = self.app(|tx| {
            tx.query_opt(
                "SELECT nonce_hash,verifier_box,binding_ver FROM auth_consume_login_tx($1,$2)
                 WHERE tenant_id=$3 AND client_id=$4 AND issuer=$5",
                &[
                    &mac(KeyPurpose::LoginState, state).as_bytes().as_slice(),
                    &mac(KeyPurpose::BrowserBinding, browser)
                        .as_bytes()
                        .as_slice(),
                    &cfg.scope.tenant_id.0,
                    &cfg.client.as_str(),
                    &issuer.as_str(),
                ],
            )?
            .ok_or(DENIED)
        })?;
        let verifier = verifier_key
            .open(
                &[state.as_bytes(), redirect.as_bytes()],
                &SealedBox::from_bytes(row.get(1)),
            )
            .map_err(|_| DENIED)?;
        let nonce = row.get::<_, Vec<u8>>(0).try_into().map_err(|_| DENIED)?;
        let body = form_encode(&[
            ("client_id", cfg.client.as_str()),
            ("client_secret", cfg.secret.expose()),
            ("code", code),
            (
                "code_verifier",
                std::str::from_utf8(verifier.expose()).map_err(|_| DENIED)?,
            ),
            ("redirect_uri", &redirect),
            ("grant_type", "authorization_code"),
        ]);
        let token = channel
            .send(&OutboundRequest {
                method: Method::Post,
                url: info.token_endpoint,
                headers: vec![(
                    "content-type".into(),
                    "application/x-www-form-urlencoded".into(),
                )],
                body: body.into_bytes(),
                max_response_bytes: 65536,
            })
            .map_err(|_| BUSY)?;
        if token.status != 200 {
            return Err(DENIED);
        }
        let value: Value = serde_json::from_slice(&token.body).map_err(|_| DENIED)?;
        let subject = Es256IdTokenVerifier::new(env, cache)
            .verify_for_client(
                &SecretString::new(value["id_token"].as_str().ok_or(DENIED)?),
                &issuer,
                &cfg.client,
                Some(nonce),
                SystemClock.now(),
                TokenBinding {
                    code: Some(code),
                    access_token: value["access_token"].as_str(),
                },
            )
            .map_err(|_| DENIED)?;
        let handle = OsRandom.generate(32).map_err(|_| BUSY)?;
        let digest = cfg.keys.mac(KeyPurpose::SessionHandle, &[&handle]);
        let sid = mac(KeyPurpose::UpstreamSid, subject.sid.expose());
        let csrf = mac(KeyPurpose::Csrf, &random()?);
        self.app(|tx| {
            let count = tx.execute(
                ISSUE_SESSION,
                &[
                    &digest.as_bytes().as_slice(),
                    &uuid()?,
                    &sid.as_bytes().as_slice(),
                    &csrf.as_bytes().as_slice(),
                    &subject.assurance.code(),
                    &(subject.auth_time.secs() as f64),
                    &subject.sub.as_str(),
                    &issuer.as_str(),
                    &row.get::<_, i64>(2),
                    &cfg.scope.region.as_str(),
                    &env.as_str(),
                ],
            )?;
            if count != 1 {
                return Err(DENIED);
            }
            Ok(())
        })?;
        let res = header(empty(), "location", &format!("{}/", cfg.site.origin()))?;
        let res = header(res, "set-cookie", &expired_host_cookie(FLOW))?;
        header(
            res,
            "set-cookie",
            &host_cookie(SESSION_COOKIE, &base64url_encode(&handle)).map_err(|_| BUSY)?,
        )
    }
}

// The fixed issuer is the only upstream. HTTP/1.0 requests avoid transfer
// codings. Fail closed on redirects, ambiguous framing or oversized replies.
struct Https(Issuer);
impl BackChannel for Https {
    fn send(&self, req: &OutboundRequest) -> std::result::Result<OutboundResponse, TransportError> {
        self.fetch(req).ok_or(TransportError::Unreachable)
    }
}
fn write_request(io: &mut impl Write, req: &OutboundRequest, host: &str, path: &str) -> Option<()> {
    write!(
        io,
        "{} {path} HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n",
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

impl Https {
    fn fetch(&self, req: &OutboundRequest) -> Option<OutboundResponse> {
        let host = self.0.as_str().strip_prefix("https://")?;
        let path = req.url.strip_prefix(self.0.as_str())?;
        if !path.starts_with('/') || !path.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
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
        let socket = (host, 443)
            .to_socket_addrs()
            .ok()?
            .take(3)
            .find_map(|addr| TcpStream::connect_timeout(&addr, limit).ok())?;
        socket.set_read_timeout(Some(limit)).ok()?;
        socket.set_write_timeout(Some(limit)).ok()?;
        let mut io = rustls::StreamOwned::new(tls, socket);
        write_request(&mut io, req, host, path)?;
        io.flush().ok()?;
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            if head.len() >= 16384 {
                return None;
            }
            io.read_exact(&mut byte).ok()?;
            head.push(byte[0]);
        }
        let mut lines = std::str::from_utf8(&head).ok()?.lines();
        let status = lines.next()?.split_whitespace().nth(1)?.parse().ok()?;
        let mut headers = vec![];
        let mut len = None;
        for line in lines.filter(|s| !s.is_empty()) {
            let (k, v) = line.split_once(':')?;
            if k.eq_ignore_ascii_case("transfer-encoding") {
                return None;
            }
            if k.eq_ignore_ascii_case("content-length") {
                if len.is_some() {
                    return None;
                }
                len = Some(v.trim().parse::<usize>().ok()?);
            }
            headers.push((k.to_owned(), v.trim().to_owned()));
        }
        let mut body = Vec::new();
        if let Some(n) = len {
            if n > req.max_response_bytes {
                return None;
            }
            body.resize(n, 0);
            io.read_exact(&mut body).ok()?;
        } else {
            io.take(req.max_response_bytes as u64 + 1)
                .read_to_end(&mut body)
                .ok()?;
            if body.len() > req.max_response_bytes {
                return None;
            }
        }
        Some(OutboundResponse {
            status,
            headers,
            body,
        })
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

//! Regional live sharing. Each document has one ordered mailbox. The Loro
//! engine and the synchronous Postgres clients stay on the blocking side.
use crate::ws::{self, Frame};
use axum::{body::Body, extract::Request, response::Response};
use maktab_collab::{adapters::live::Surface, engine::EngineCapabilities, semantic::SemanticDoc};
use maktab_crypto::{
    blob::WorkspaceBlobKeys, sha256, OsRandom, RegionalKeyring, SecretString, SecureRandom,
};
use maktab_protocol::{
    auth::ClientId,
    collab::{decode_frame, encode_frame, EffectSet, EntityId, FrameBody, PeerId, WireErrorCode},
    drive::DriveScope,
    ActorId, DocumentId, DocumentRole, TenantId,
};
use maktab_server::{
    audit::api::{LIVE_PATH as AUDIT_LIVE, PATH as AUDIT},
    auth::{
        ledger::Startup, ledger_files::FileIdentityLedger, pg_restore::PgIdentityRestore,
        store::StoreError,
    },
    clock::{Clock, SystemClock},
    collab::{
        self, AuthSessionRef, AuthenticatedSession, CollabSocketSession, PostgresRoomWalStore,
        RoomActor, RoomCipherKey, RoomPolicyGuard, RoomScope, RoomWalStore, WsMessage,
    },
    db,
    drive::{
        acl::{AclAuthority, ShareOrgPolicy},
        pg::{
            live::{Access, LiveLedger},
            verify_runtime_login_role, PgDriveTx,
        },
        DriveDbRole, DriveError,
    },
    http::{live as api, origin::RegionalSite, Method, RequestHead},
};
use postgres::Client;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

// Choose a fixed emitter before moving the request into the handler. The
// returned function has no access to request headers, URLs, identities or data.
macro_rules! outcome {
    ($name:literal) => {
        |status: u16| tracing::info!(name:$name, accepted = (status < 400), status = u64::from(status))
    };
}

#[path = "live_auth.rs"]
mod auth;
#[path = "live_history.rs"]
mod history;
#[path = "live_model.rs"]
mod model;
#[path = "live_organization.rs"]
mod organization;
#[path = "live_policy.rs"]
mod policy;
#[path = "live_recovery.rs"]
mod recovery;

const CAPS: EngineCapabilities = EngineCapabilities {
    loro_enabled: true,
    yrs_enabled: false,
};
const SEATS: usize = 100;
const ORGANIZATION: &str = "/v1/live/organization";
#[derive(Clone)]
pub struct Config {
    pub site: RegionalSite,
    pub scope: DriveScope,
    pub key: RoomCipherKey,
    pub root: PathBuf,
    pub client: ClientId,
    pub secret: SecretString,
    pub keys: Arc<RegionalKeyring>,
    /// Seals what goes into the outbox of the workspace.
    pub outbox: Arc<WorkspaceBlobKeys>,
    /// Accounts of the service itself that may set how the organization signs in.
    pub operators: Vec<String>,
    /// For the sign-in of the organization, if it has a provider of its own.
    pub organization_secret: Option<SecretString>,
    /// Tells when the lease of a room has to be renewed and when a room was left alone.
    pub now: fn() -> Instant,
}
pub type Connections = Arc<dyn Fn(&str) -> Option<Client> + Send + Sync>;

#[derive(Clone, Copy, Debug)]
struct Failure(u16, &'static str);
const BUSY: Failure = Failure(503, "unavailable");
const DENIED: Failure = Failure(403, "denied");
const INVALID: Failure = Failure(400, "invalid");
const LIMIT: Failure = Failure(413, "limit");
const CHANGED: Failure = Failure(409, "changed");
const LOGIN: Failure = Failure(401, "login");
/// The request is meant for another account than the one that is signed in.
const OTHER: Failure = Failure(412, "actor");
/// In a request, whom it is meant for. In an answer, the account that it was given to. So a
/// browser whose account changes meanwhile writes nothing in another name, and knows whom a
/// refusal was about.
const ACTOR: &str = "live-actor";
type Result<T> = std::result::Result<T, Failure>;
impl From<postgres::Error> for Failure {
    fn from(_: postgres::Error) -> Self {
        BUSY
    }
}
impl From<DriveError> for Failure {
    fn from(e: DriveError) -> Self {
        if e.code == maktab_protocol::drive::DriveErrorCode::Forbidden {
            DENIED
        } else {
            BUSY
        }
    }
}
impl From<StoreError> for Failure {
    fn from(_: StoreError) -> Self {
        BUSY
    }
}
impl From<WireErrorCode> for Failure {
    fn from(e: WireErrorCode) -> Self {
        match e {
            WireErrorCode::Denied | WireErrorCode::Revoked | WireErrorCode::SessionExpired => {
                DENIED
            }
            WireErrorCode::BudgetExceeded => LIMIT,
            _ => BUSY,
        }
    }
}
fn uuid() -> Result<Uuid> {
    let mut bytes = maktab_crypto::random_array::<16>(&OsRandom).map_err(|_| BUSY)?;
    bytes[6] = bytes[6] & 15 | 64;
    bytes[8] = bytes[8] & 63 | 128;
    Ok(Uuid::from_bytes(bytes))
}
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(&mut s, "{b:02x}").expect("string");
    }
    s
}
fn reply(status: u16, content: &str, data: Vec<u8>) -> Response {
    axum::http::Response::builder()
        .status(status)
        .header("content-type", content)
        .header("cache-control", "no-store")
        .header("referrer-policy", "no-referrer")
        .header("x-content-type-options", "nosniff")
        .body(Body::from(data))
        .expect("fixed headers")
}
fn header(mut res: Response, name: &'static str, value: &str) -> Result<Response> {
    res.headers_mut()
        .append(name, value.parse().map_err(|_| INVALID)?);
    Ok(res)
}
fn json_reply(status: u16, v: Value) -> Response {
    reply(status, "application/json", v.to_string().into_bytes())
}
fn error(e: Failure) -> Response {
    json_reply(e.0, json!({"error":e.1}))
}

struct Store {
    ledger: Arc<LiveLedger>,
    /// Remembers outside the database how the sign-in of the organization moved.
    identity: Arc<FileIdentityLedger>,
    /// Whether the database has been brought up to that ledger since the server started.
    reconciled: Arc<Mutex<bool>>,
    authority: Arc<AclAuthority>,
    cfg: Config,
    connect: Connections,
    // Only the blocking room workers retain clients. The HTTP registry itself
    // may be dropped by Tokio and must never own a synchronous connection.
    idle: Option<Mutex<HashMap<&'static str, Client>>>,
}
impl Store {
    /// Make again what the ledger has and the database lacks, and open a database that was
    /// restored. That is done once, as the server starts. If it fails, for the ledger or the
    /// database is not there, nobody gets in and the next request tries again.
    fn reconcile(&self) -> Result<()> {
        let mut done = self.reconciled.lock().map_err(|_| BUSY)?;
        if *done {
            return Ok(());
        }
        let run = || -> Result<()> {
            let client = (self.connect)(db::IDENTITY_RESTORE_SERVICE_ROLE).ok_or(BUSY)?;
            let region = self.cfg.scope.region;
            let ledger = self.identity.clone();
            let (restore, startup) =
                PgIdentityRestore::open(region, client, ledger, SystemClock.now())?;
            if startup == Startup::Fenced {
                restore.reconcile(SystemClock.now())?;
            }
            Ok(())
        };
        let result = run();
        *done = result.is_ok();
        if *done {
            tracing::info!(name:"live.organization.reconciled", accepted = true);
        } else {
            tracing::warn!(name:"live.organization.reconciled", accepted = false);
        }
        result
    }
    /// The only way to the database for everything that answers a request.
    fn client(&self, role: &str) -> Result<Client> {
        self.reconcile()?;
        let mut client = (self.connect)(role).ok_or(BUSY)?;
        let row = client.query_one(db::RUNTIME_ROLE_POSTURE_SQL, &[&role])?;
        db::RolePosture::from_row(&row)
            .verify(role)
            .map_err(|_| BUSY)?;
        Ok(client)
    }
    fn with_client<T>(
        &self,
        role: &'static str,
        f: impl FnOnce(&mut Client) -> Result<T>,
    ) -> Result<T> {
        let Some(idle) = &self.idle else {
            return f(&mut self.client(role)?);
        };
        let cached = idle.lock().map_err(|_| BUSY)?.remove(role);
        let mut conn = match cached {
            Some(client) if !client.is_closed() => client,
            _ => self.client(role)?,
        };
        let result = f(&mut conn)?;
        idle.lock().map_err(|_| BUSY)?.insert(role, conn);
        Ok(result)
    }
    fn drive<T>(
        &self,
        actor: ActorId,
        f: impl FnOnce(&mut PgDriveTx<'_>) -> Result<T>,
    ) -> Result<T> {
        self.with_client(db::DRIVE_APP_SERVICE_ROLE, |conn| {
            let verified = verify_runtime_login_role(conn, DriveDbRole::App)?;
            let mut tx = PgDriveTx::begin_as(conn, &verified, self.cfg.scope, actor)?;
            if self.ledger.fence_missing(&mut tx)? {
                // Commit the workspace fence even though the request is refused.
                tx.commit()?;
                return Err(BUSY);
            }
            let result = f(&mut tx)?;
            tx.commit()?;
            Ok(result)
        })
    }
    fn scope(&self, id: Uuid) -> RoomScope {
        let DriveScope {
            tenant_id,
            workspace_id,
            region,
        } = self.cfg.scope;
        RoomScope {
            tenant_id,
            workspace_id,
            region,
            doc_id: DocumentId(id),
        }
    }
}

struct Guard(Arc<Store>);
impl RoomPolicyGuard for Guard {
    fn policy_rev(&self, _: RoomScope) -> u64 {
        1
    }
    fn check_footprint(
        &self,
        scope: RoomScope,
        actor: ActorId,
        role: DocumentRole,
        rev: u64,
        before: &SemanticDoc,
        after: &SemanticDoc,
        _: &EffectSet,
        _: &BTreeSet<EntityId>,
    ) -> std::result::Result<(), WireErrorCode> {
        let current = self
            .0
            .drive(actor, |tx| {
                Ok(tx.live_access(scope.doc_id.0, actor, false)?)
            })
            .map_err(|_| WireErrorCode::Denied)?;
        if current.role != Some(role)
            || !edits(role)
            || rev != self.policy_rev(scope)
            || before.metadata != after.metadata
            || before.private_views != after.private_views
            || before.lists != after.lists
        {
            return Err(WireErrorCode::Protected);
        }
        model::validate(after, current.limit)
    }
}
fn edits(role: DocumentRole) -> bool {
    matches!(role, DocumentRole::Owner | DocumentRole::Editor)
}
type Actor = RoomActor<PostgresRoomWalStore, model::Files, Guard>;

struct Peer {
    head: RequestHead,
    account: Option<Uuid>,
    person: Option<ActorId>,
    /// What the others see of them.
    name: String,
    role: DocumentRole,
    waiting: bool,
    editor: bool,
    driver: Option<CollabSocketSession>,
    seen: Option<u64>,
    /// The number of the policy they know, and whether it lets them see earlier versions.
    told: Option<(u64, bool)>,
    notices: Vec<Value>,
    alive: Weak<()>,
    started: Instant,
}
struct Room {
    actor: Actor,
    peers: BTreeMap<Uuid, Peer>,
    review: history::Review,
    now: fn() -> Instant,
    renewed: Instant,
    last: Instant,
}
impl Room {
    fn prune(&mut self) {
        self.peers.retain(|id, p| {
            let live = p.alive.strong_count() != 0;
            if !live {
                self.actor.disconnect_subscriber(*id);
            }
            live
        });
    }
    fn renew(&mut self) -> std::result::Result<(), WireErrorCode> {
        if (self.now)().saturating_duration_since(self.renewed) >= Duration::from_secs(5) {
            self.actor.renew_lease()?;
            self.renewed = (self.now)();
        }
        Ok(())
    }
    fn refresh(&mut self) -> Result<()> {
        self.prune();
        self.renew()?;
        // Not before the answer about the lease. Otherwise the room is let go while the
        // database still has the lease, and the next owner has to wait for its end.
        self.last = (self.now)();
        self.actor.sync_access_from_store()?;
        if self.actor.room().restore_fenced
            || self.actor.room().trashed
            || self.actor.room().is_vault
        {
            return Err(DENIED);
        }
        Ok(())
    }
    fn waiting(&self, role: DocumentRole) -> bool {
        role == DocumentRole::Editor && self.peers.values().filter(|p| p.editor).count() >= SEATS
    }
}
struct Runtime {
    store: Arc<Store>,
    rooms: HashMap<Uuid, Room>,
    start: Instant,
}
impl Runtime {
    /// Before a request or a new connection does anything in a room. One that was left alone is
    /// kept for longer than its lease lasts, as only its use renews that. It is opened again
    /// from the log then, once, under a lease of its own. Whether the document may be open, and
    /// whether somebody else writes to it by now, is for the database to say. With somebody
    /// connected nothing is opened here: they end with the lease they came in under.
    /// Tells if that took place, for what was read about the caller is from before.
    fn reopen(&mut self, id: Uuid) -> Result<bool> {
        let Some(room) = self.rooms.get_mut(&id) else {
            return Ok(false);
        };
        room.prune();
        if !room.peers.is_empty() {
            return Ok(false);
        }
        let Err(e) = room.renew() else {
            return Ok(false);
        };
        self.rooms.remove(&id);
        if e != WireErrorCode::LeaseLost {
            return Err(e.into());
        }
        self.room(id)?;
        Ok(true)
    }
    fn room(&mut self, id: Uuid) -> Result<&mut Room> {
        if let Some(room) = self.rooms.get_mut(&id) {
            if let Err(e) = room.refresh() {
                self.rooms.remove(&id);
                return Err(e);
            }
        }
        if let std::collections::hash_map::Entry::Vacant(slot) = self.rooms.entry(id) {
            let wal = PostgresRoomWalStore::new(self.store.client(db::COLLAB_SERVICE_ROLE)?);
            let actor = RoomActor::open(
                self.store.scope(id),
                uuid()?,
                wal,
                model::Files(self.store.cfg.root.clone()),
                Guard(self.store.clone()),
                self.store.cfg.key.clone(),
                CAPS,
            )?;
            let now = self.store.cfg.now;
            slot.insert(Room {
                actor,
                peers: BTreeMap::new(),
                review: history::Review::default(),
                now,
                renewed: now(),
                last: now(),
            });
        }
        self.rooms.get_mut(&id).ok_or(BUSY)
    }
}

type Job = Box<dyn FnOnce(&mut Runtime) + Send>;
#[derive(Clone)]
pub struct RoomRegistry {
    workers: Arc<Vec<mpsc::Sender<Job>>>,
    store: Arc<Store>,
}

pub struct Socket {
    registry: RoomRegistry,
    id: Uuid,
    sid: Uuid,
    _alive: Arc<()>,
}
impl Socket {
    pub async fn step(&mut self, input: Option<Frame>) -> Vec<Frame> {
        let (id, sid) = (self.id, self.sid);
        match self
            .registry
            .run(id, move |rt| rt.step(id, sid, input))
            .await
        {
            Ok(frames) => frames,
            Err(e) => vec![Frame::close(match e.0 {
                401 | 403 => 4003,
                409 => 4001,
                400 => 4002,
                _ => 1011,
            })],
        }
    }
}

fn route(method: &str, path: &str) -> Option<Uuid> {
    if matches!(
        (method, path),
        (
            "GET",
            "/v1/live" | "/v1/live/login" | "/v1/live/callback" | ORGANIZATION | AUDIT | AUDIT_LIVE
        ) | (
            "POST",
            "/v1/live" | "/v1/live/logout" | "/v1/live/signout" | ORGANIZATION
        )
    ) {
        return Some(Uuid::nil());
    }
    if let Some(secret) = path.strip_prefix("/s/") {
        if !matches!(method, "GET" | "POST")
            || secret.len() != 96
            || !secret
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return None;
        }
        return Uuid::parse_str(&secret[..32])
            .ok()
            .filter(|id| !id.is_nil());
    }
    let (raw, leaf) = path.strip_prefix("/v1/live/")?.split_once('/')?;
    let id = Uuid::parse_str(raw).ok()?;
    if id.is_nil() || id.to_string() != raw {
        return None;
    }
    if let Some(rest) = recovery::asked(path) {
        return recovery::route(method, rest).then_some(id);
    }
    matches!(
        (method, leaf),
        (
            "GET",
            "room"
                | "checkpoint"
                | "projection"
                | "comments"
                | "versions"
                | "conflicts"
                | "people"
                | "access"
                | "mentions"
        ) | (
            "POST",
            "comments"
                | "invite"
                | "link"
                | "revoke"
                | "stop"
                | "checkpoint"
                | "versions"
                | "restore"
                | "settle"
                | "access"
                | "mentions"
        )
    )
    .then_some(id)
}
/// Whether a path takes this query. What a value has to look like is for whoever reads it.
fn answers(path: &str, query: &str) -> bool {
    let keys: &[&str] = match path {
        // What the provider adds to the way back is up to it.
        "/v1/live/callback" => return true,
        "/v1/live/login" => &["org"],
        ORGANIZATION => &["handle"],
        AUDIT | AUDIT_LIVE => &["after"],
        _ => match path.rsplit('/').next() {
            Some("versions") => &["rev", "before"],
            Some("mentions") => &["cursor"],
            // A browser cannot give a socket the header.
            Some("room") => &["actor"],
            _ => &[],
        },
    };
    // One question at a time.
    query.len() <= 256
        && query
            .split_once('=')
            .is_some_and(|(key, value)| keys.contains(&key) && !value.contains(['&', '=']))
}
pub fn allowed(req: &Request) -> bool {
    let (uri, get) = (req.uri(), req.method() == "GET");
    uri.query()
        .is_none_or(|query| get && answers(uri.path(), query))
        && route(req.method().as_str(), uri.path()).is_some()
}

fn http_outcome(req: &Request) -> fn(u16) {
    if req.headers().contains_key("upgrade") {
        return outcome!("live.ws.upgrade");
    }
    let path = req.uri().path();
    match (req.method().as_str(), path) {
        ("POST", "/v1/live") => outcome!("live.room.create"),
        ("GET", "/v1/live/login" | "/v1/live/callback")
        | ("POST", "/v1/live/logout" | "/v1/live/signout") => auth::outcome_for(path),
        ("POST", _) if path.starts_with("/v1/live/") => policy::outcome_for(path),
        _ => |_| {},
    }
}

impl RoomRegistry {
    pub fn new(cfg: Config, connect: Connections) -> Self {
        let ledger = Arc::new(LiveLedger::new(cfg.scope, cfg.root.join("revocations")));
        let authority = AclAuthority::new(Arc::new(SystemClock), ShareOrgPolicy::default())
            .with_revocation_ledger(ledger.clone());
        let DriveScope {
            tenant_id, region, ..
        } = cfg.scope;
        let entries = cfg.root.join("identity-revocations");
        let store = Arc::new(Store {
            ledger,
            identity: Arc::new(FileIdentityLedger::new(region, tenant_id, entries)),
            reconciled: Arc::default(),
            authority: Arc::new(authority),
            cfg,
            connect,
            idle: None,
        });
        // Not with the first request: a restore should be over before anybody comes.
        let starting = store.clone();
        tokio::task::spawn_blocking(move || starting.reconcile());
        let workers = (0..4)
            .map(|_| {
                let (tx, mut rx) = mpsc::channel::<Job>(128);
                let store = store.clone();
                tokio::task::spawn_blocking(move || {
                    let mut rt = Runtime {
                        store: Arc::new(Store {
                            ledger: store.ledger.clone(),
                            identity: store.identity.clone(),
                            reconciled: store.reconciled.clone(),
                            authority: store.authority.clone(),
                            cfg: store.cfg.clone(),
                            connect: store.connect.clone(),
                            idle: Some(Mutex::new(HashMap::new())),
                        }),
                        rooms: HashMap::new(),
                        start: Instant::now(),
                    };
                    while let Some(job) = rx.blocking_recv() {
                        let now = (rt.store.cfg.now)();
                        rt.rooms.retain(|_, r| {
                            now.saturating_duration_since(r.last) < Duration::from_secs(15)
                        });
                        job(&mut rt);
                    }
                });
                tx
            })
            .collect();
        Self {
            store,
            workers: Arc::new(workers),
        }
    }
    async fn run<T: Send + 'static>(
        &self,
        id: Uuid,
        f: impl FnOnce(&mut Runtime) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        self.workers[id.as_bytes()[0] as usize % self.workers.len()]
            .try_send(Box::new(move |rt| {
                let _ = tx.send(f(rt));
            }))
            .map_err(|_| BUSY)?;
        rx.await.map_err(|_| BUSY)?
    }
    pub async fn serve(&self, req: Request) -> Response {
        let record = http_outcome(&req);
        let response = self.dispatch(req).await.unwrap_or_else(error);
        record(response.status().as_u16());
        response
    }

    async fn dispatch(&self, req: Request) -> Result<Response> {
        if !allowed(&req) {
            return Err(DENIED);
        }
        let path = req.uri().path();
        let id = route(req.method().as_str(), path).ok_or(DENIED)?;
        let post = req.method() == "POST";
        let recovery = recovery::asked(path).is_some();
        let method = match req.method().as_str() {
            "GET" => Method::Get,
            "POST" => Method::Post,
            "PUT" => Method::Put,
            "DELETE" => Method::Delete,
            _ => return Err(DENIED),
        };
        let mut head = RequestHead::new(method, req.uri().to_string());
        for (k, v) in req.headers() {
            head = head.with_header(k.as_str(), v.to_str().map_err(|_| DENIED)?);
        }
        let site = self.store.cfg.site;
        site.verify_host(&head).map_err(|_| DENIED)?;
        if method != Method::Get || req.headers().contains_key("upgrade") {
            site.verify_origin(&head).map_err(|_| DENIED)?;
        }
        if req.headers().contains_key("upgrade") {
            if !path.ends_with("/room") {
                return Err(DENIED);
            }
            let hs = ws::handshake(&req).ok_or(INVALID)?;
            let editor = hs.protocol == ws::COLLAB;
            let alive = Arc::new(());
            let weak = Arc::downgrade(&alive);
            let sid = self
                .run(id, move |rt| rt.join(id, head, editor, weak))
                .await?;
            return Ok(ws::upgrade(
                req,
                hs,
                Socket {
                    registry: self.clone(),
                    id,
                    sid,
                    _alive: alive,
                },
            ));
        }
        let max = if path == "/v1/live" {
            50_000_000
        } else if method == Method::Put {
            recovery::MAX
        } else {
            65536
        };
        if post
            && !recovery
            && !matches!(path, "/v1/live/logout" | "/v1/live/signout")
            && head.single_header("content-type").ok().flatten() != Some("application/json")
        {
            return Err(INVALID);
        }
        let data = axum::body::to_bytes(req.into_body(), max)
            .await
            .map_err(|_| LIMIT)?;
        if id.is_nil() {
            let store = self.store.clone();
            return tokio::task::spawn_blocking(move || {
                match head.path() {
                    "/v1/live" => {}
                    ORGANIZATION if post => return store.configure(&head, &data),
                    ORGANIZATION => return store.settings(&head),
                    AUDIT | AUDIT_LIVE => return store.audit(&head),
                    _ => return store.oidc(&head),
                }
                // The name of the account here belongs to no document. Two accounts can have
                // the same `subject`, and a new document is of the one that began it.
                let account = store.account(&head)?.ok_or(LOGIN)?;
                let name = policy::name_of(Uuid::nil(), &account);
                let answer = match policy::meant(&head)? {
                    Some(meant) if meant != name => Err(OTHER),
                    _ if post => store.create(account.actor, &data),
                    _ => {
                        let session = store.session_name(&head)?.ok_or(LOGIN)?;
                        let known = json!({"subject":account.subject,"account":name,
                            "originalUploadFormats":[]});
                        Ok(header(json_reply(200, known), auth::SESSION, &session))
                    }
                };
                header(answer.unwrap_or_else(error), ACTOR, &name)
            })
            .await
            .map_err(|_| BUSY)?;
        }
        self.run(id, move |rt| rt.http(id, head, &data)).await
    }
}

impl Runtime {
    fn http(&mut self, id: Uuid, head: RequestHead, data: &[u8]) -> Result<Response> {
        if head.path().starts_with("/s/") || recovery::asked(head.path()).is_some() {
            return self.answer(id, head, data, None);
        }
        let account = self.store.account(&head)?;
        let name = account.as_ref().map(|a| policy::name_of(id, a));
        let response = self.answer(id, head, data, account).unwrap_or_else(error);
        match name {
            Some(name) => header(response, ACTOR, &name),
            None => Ok(response),
        }
    }

    /// `account` is who asks. Nobody else is looked up, or the name on the answer could be wrong.
    fn answer(
        &mut self,
        id: Uuid,
        head: RequestHead,
        data: &[u8],
        account: Option<auth::Account>,
    ) -> Result<Response> {
        let body = || {
            serde_json::from_slice::<Value>(data)
                .ok()
                .filter(Value::is_object)
                .ok_or(INVALID)
        };
        let store = &self.store;
        if let Some(token) = head.path().strip_prefix("/s/") {
            return if head.method == Method::Get {
                header(
                    reply(303, "text/plain", vec![]),
                    "location",
                    &format!("{}/#s/{token}", store.cfg.site.origin()),
                )
            } else {
                store.enter(id, token, &head, &body()?)
            };
        }
        if let Some(rest) = recovery::asked(head.path()) {
            return store.recover(id, &head, rest, data);
        }
        let asking = account.as_ref().map(|a| a.id);
        let mut visitor = store.visit(id, &head, account)?;
        let leaf = head.path().rsplit('/').next().ok_or(INVALID)?;
        let post = head.method == Method::Post;
        if matches!(leaf, "invite" | "link" | "stop" | "revoke" | "access") {
            if visitor.role != DocumentRole::Owner {
                return Err(DENIED);
            }
            if !post {
                return store.given(id, &visitor);
            }
            let done = store.manage(id, &visitor, leaf, &body()?)?;
            if let (true, Some(owner)) = (leaf != "access", &visitor.account) {
                store.forget(id, owner, leaf == "stop");
            }
            return Ok(done);
        }
        let store = store.clone();
        if self.reopen(id)? {
            let account = store.account(&head)?;
            if account.as_ref().map(|a| a.id) != asking {
                return Err(CHANGED);
            }
            visitor = store.visit(id, &head, account)?;
        }
        let room = self.room(id)?;
        let actor = &room.actor;
        let rev = actor.room().head_lsn;
        if visitor.access.revision != rev {
            return Err(CHANGED);
        }
        let seated = visitor.account.as_ref().is_some_and(|account| {
            room.peers
                .values()
                .any(|peer| peer.editor && peer.account == Some(account.id))
        });
        let waiting = !seated && room.waiting(visitor.role);
        let role = if waiting {
            DocumentRole::Viewer
        } else {
            visitor.role
        };
        visitor.role = role;
        if matches!(
            leaf,
            "versions" | "restore" | "settle" | "conflicts" | "people" | "mentions"
        ) {
            let access = match visitor.account {
                Some(_) => api::Access::Account(role),
                None => api::Access::Link,
            };
            let endpoint = api::route(head.method, head.path()).ok_or(DENIED)?;
            if !access.permits(endpoint) {
                return Err(DENIED);
            }
            let body = post.then(body).transpose()?;
            return room.past(&store, id, &visitor, leaf, &head, body);
        }
        if leaf == "checkpoint" {
            if !edits(role) {
                return Err(DENIED);
            }
            let session = visitor.session(actor, uuid()?, PeerId(2))?;
            if post {
                return Ok(reply(
                    200,
                    "application/json",
                    collab::checkpoint::mobile_recovery_page(actor.wal(), &session, data)?,
                ));
            }
            return model::download(actor, &session);
        }
        // An editor resumes at a WAL LSN. A projection must also refresh after a
        // comment-only change, which doesn't advance the editor's LSN.
        let rev = if edits(role) {
            rev
        } else {
            visitor.projection_rev()
        };
        let doc = actor.project()?;
        if leaf == "room" {
            // `bound` is the account. Browsers from before it go by `actor`, also for the edits
            // that they have kept, so that one stays as it was. It proves whose they are only if
            // it is `sole`.
            let bound = visitor.account.as_ref().map(|_| visitor.actor.clone());
            let (actor_name, sole) = match &visitor.account {
                Some(account) => (
                    policy::former(id, account),
                    Some(store.sole(&account.subject)?),
                ),
                None => (visitor.actor, None),
            };
            return Ok(json_reply(
                200,
                json!({
                    "role":role, "waiting":waiting, "rev":rev, "app":model::surface(&doc)?,
                    // An offer names the policy of the log. The others learn of the owner's.
                    "policy_rev":if edits(role) { actor.room().policy_rev } else { visitor.policy_rev },
                    "actor":actor_name, "history":visitor.history,
                    "account":bound.is_some(), "bound":bound, "sole":sole
                }),
            ));
        }
        if post {
            if waiting {
                return Err(DENIED);
            }
            let (response, named) = store.remark(id, &visitor, &body()?, &doc)?;
            if let Some(mention) = named {
                room.announce(&mention);
            }
            return Ok(response);
        }
        let threads = store.discussion(id, &visitor)?;
        Ok(json_reply(
            200,
            model::projection(&doc, role, rev, threads)?,
        ))
    }

    fn join(&mut self, id: Uuid, head: RequestHead, editor: bool, alive: Weak<()>) -> Result<Uuid> {
        let store = self.store.clone();
        let mut who = store.visitor(id, &head)?;
        if self.reopen(id)? {
            who = store.visitor(id, &head)?;
        }
        let room = self.room(id)?;
        let waiting = room.waiting(who.role);
        if editor && (waiting || !edits(who.role)) {
            return Err(DENIED);
        }
        if editor && room.peers.values().all(|peer| !peer.editor) {
            // Nobody was writing. What there is now is what a new round of work begins with.
            if room.milestone(&store, id).is_err() {
                tracing::warn!(name:"live.version.failed", accepted = false);
            }
        }
        let sid = uuid()?;
        room.peers.insert(
            sid,
            Peer {
                head,
                account: who.account.as_ref().map(|a| a.id),
                person: who.account.as_ref().map(|a| a.actor),
                name: who.actor,
                role: who.role,
                waiting,
                editor,
                driver: None,
                seen: None,
                told: None,
                notices: Vec::new(),
                alive,
                started: Instant::now(),
            },
        );
        Ok(sid)
    }

    fn step(&mut self, id: Uuid, sid: Uuid, input: Option<Frame>) -> Result<Vec<Frame>> {
        let store = self.store.clone();
        if !self.rooms.contains_key(&id) {
            return Err(DENIED);
        }
        let mono = self.start.elapsed().as_millis() as u64;
        let room = self.room(id)?;
        let peer = room.peers.get(&sid).ok_or(DENIED)?;
        let who = store.visitor(id, &peer.head)?;
        if who.account.as_ref().map(|a| a.id) != peer.account
            || who.role != peer.role
            || (!peer.editor && room.waiting(who.role) != peer.waiting)
        {
            return Err(CHANGED);
        }
        let peer = room.peers.get_mut(&sid).ok_or(DENIED)?;
        if !peer.editor {
            return peer.projection(sid, &who, input);
        }
        let actor = &mut room.actor;
        if peer.driver.is_none() {
            let Some(Frame(2, bytes)) = input else {
                if input.is_some() || peer.started.elapsed() > Duration::from_secs(10) {
                    return Err(INVALID);
                }
                return Ok(Vec::new());
            };
            // The browser announces its persistent writer number in HELLO.
            // Its zero generation asks for the current, just-authorized ACL.
            let frame = decode_frame(&bytes, Some(DocumentId(id))).map_err(|_| INVALID)?;
            let FrameBody::Hello(mut hello) = frame.body else {
                return Err(INVALID);
            };
            if frame.header.seq != 1 || !hello.peer.is_valid_writer() {
                return Err(INVALID);
            }
            if hello.generation == 0 {
                hello.generation = actor.room().acl_generation;
            }
            let session = who.session(actor, sid, hello.peer)?;
            let mut driver = api::upgrade(
                &*store,
                &peer.head,
                store.cfg.site.origin(),
                true,
                session,
                actor.room(),
                SystemClock.now_ms(),
            )?;
            let first = encode_frame(
                DocumentId(id),
                frame.header.epoch,
                1,
                &FrameBody::Hello(hello),
            )
            .map_err(|_| INVALID)?;
            let frames = api::message(
                actor,
                &mut driver,
                WsMessage::Binary(first),
                mono,
                &OsRandom,
            );
            peer.driver = Some(driver);
            return Ok(outbound(frames));
        }
        let driver = peer.driver.as_mut().ok_or(DENIED)?;
        if driver.session().acl_generation != actor.room().acl_generation
            || driver.session().restore_generation != actor.room().restore_generation
        {
            return Err(CHANGED);
        }
        let frames = match input {
            None => driver.on_tick(mono, actor),
            Some(Frame(2, bytes)) => {
                api::message(actor, driver, WsMessage::Binary(bytes), mono, &OsRandom)
            }
            Some(_) => return Err(INVALID),
        };
        if actor
            .room()
            .head_lsn
            .saturating_sub(actor.active_checkpoint_record().at_lsn)
            >= 200
        {
            actor.compact_full(&OsRandom, collab::CompactionConfig::default())?;
            if room.milestone(&store, id).is_err() {
                tracing::warn!(name:"live.version.failed", accepted = false);
            }
        }
        // A change is in the log by now. That a notice about it has to wait does not undo it.
        if room.compare(&store, id).is_err() {
            tracing::warn!(name:"live.cell.review_failed", accepted = false);
        }
        let mut frames = outbound(frames);
        // Nothing comes after the end.
        if frames.iter().all(|Frame(op, _)| *op != 8) {
            let peer = room.peers.get_mut(&sid).ok_or(DENIED)?;
            frames.extend(peer.beside(&who));
        }
        Ok(frames)
    }
}

fn outbound(messages: Vec<WsMessage>) -> Vec<Frame> {
    messages
        .into_iter()
        .map(|msg| match msg {
            WsMessage::Binary(bytes) => Frame(2, bytes),
            WsMessage::Text(s) => Frame(1, s.into_bytes()),
            WsMessage::Close => Frame::close(4002),
        })
        .collect()
}
impl Peer {
    /// What an editor hears besides the frames of the document, for comments are kept beside
    /// it: that there are new ones, which are then asked for, and what waits for this person.
    /// It is text, so nobody takes it for a frame.
    fn beside(&mut self, who: &policy::Visitor) -> Vec<Frame> {
        let rev = who.notes_rev();
        let news = self.seen.unwrap_or(0) != rev;
        self.seen = Some(rev);
        news.then(|| json!({"kind":"comments","rev":rev}))
            .into_iter()
            .chain(self.notices.drain(..))
            .map(|notice| Frame(1, notice.to_string().into_bytes()))
            .collect()
    }

    // A revision notification instructs the browser to refresh /projection.
    // The socket has no path to a checkpoint, raw update or the editor queue.
    fn projection(
        &mut self,
        sid: Uuid,
        who: &policy::Visitor,
        input: Option<Frame>,
    ) -> Result<Vec<Frame>> {
        let json_frame = |v: Value| Frame(2, v.to_string().into_bytes());
        let mut replies = vec![];
        if let Some(Frame(op, bytes)) = input {
            if op != 2 || bytes.len() > 4096 {
                return Err(INVALID);
            }
            let msg: Value = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
            match msg["kind"].as_str() {
                Some("ping") => replies.push(json_frame(json!({"kind":"pong"}))),
                Some("presence") => {}
                _ => return Err(INVALID),
            }
        }
        let rev = who.projection_rev();
        if self.seen != Some(rev) {
            replies.push(json_frame(
                json!({"kind":"ready","session":sid,"rev":rev,"waiting":self.waiting}),
            ));
            self.seen = Some(rev);
        }
        let policy = (who.policy_rev, who.history);
        // Whoever has just come has read it with the room.
        if self.told.is_some_and(|told| told != policy) {
            replies.push(json_frame(
                json!({"kind":"policy","policy_rev":policy.0,"history":policy.1}),
            ));
        }
        self.told = Some(policy);
        replies.extend(self.notices.drain(..).map(json_frame));
        Ok(replies)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_is_one_question_that_the_path_answers() {
        const DOC: &str = "/v1/live/af81117a-bc7c-411e-b777-12f9af801171";
        let get = |method: &str, path: &str| {
            let req = axum::http::Request::builder().uri(path).method(method);
            allowed(&req.body(Body::empty()).unwrap())
        };
        for path in [
            "/v1/live/login?org=example",
            "/v1/live/callback?code=a&state=b&iss=https%3A%2F%2Fa.example",
            "/v1/live/organization?handle=example",
            "/v1/audit",
            "/v1/audit?after=500",
            "/v1/live/audit?after=500",
        ] {
            assert!(get("GET", path), "{path}");
            assert!(!get("DELETE", path), "{path}");
        }
        assert!(get("POST", "/v1/live/organization"));
        assert!(!get("POST", "/v1/live/organization?handle=example"));
        assert!(!get("POST", "/v1/audit"));
        for (leaf, right) in [
            ("versions", true),
            ("versions?rev=1", true),
            ("versions?before=1", true),
            ("versions?rev=1&before=2", false),
            ("versions?rev=1=2", false),
            ("versions?rev", false),
            ("versions?", false),
            ("versions?after=1", false),
            (
                "mentions?cursor=1_af81117a-bc7c-411e-b777-12f9af801171",
                true,
            ),
            ("mentions?rev=1", false),
            ("people", true),
            ("people?rev=1", false),
            ("conflicts", true),
            ("access", true),
            ("room?rev=1", false),
            ("room?actor=0123456789ab", true),
            ("room?actor=0123456789ab&rev=1", false),
            ("projection?actor=0123456789ab", false),
            ("restore", false),
            ("settle", false),
            ("unknown", false),
        ] {
            assert_eq!(get("GET", &format!("{DOC}/{leaf}")), right, "{leaf}");
        }
        for leaf in ["versions", "restore", "settle", "access", "mentions"] {
            assert!(get("POST", &format!("{DOC}/{leaf}")), "{leaf}");
            assert!(!get("POST", &format!("{DOC}/{leaf}?rev=1")), "{leaf}");
        }
        let copy = "recovery/af81117a-bc7c-411e-b777-12f9af801171";
        for (method, leaf, right) in [
            ("GET", "recovery", true),
            ("POST", "recovery/key", true),
            ("GET", copy, true),
            ("PUT", copy, true),
            ("DELETE", copy, true),
            ("POST", copy, false),
            ("GET", "recovery/key", false),
            ("PUT", "recovery/key", false),
            ("DELETE", "recovery", false),
            ("GET", "recovery/", false),
            ("GET", "recovery/..", false),
            ("GET", "recoveryx", false),
            (
                "PUT",
                "recovery/AF81117A-BC7C-411E-B777-12F9AF801171",
                false,
            ),
            (
                "PUT",
                "recovery/00000000-0000-0000-0000-000000000000",
                false,
            ),
            ("GET", "recovery?rev=1", false),
            ("PUT", "room", false),
        ] {
            assert_eq!(
                get(method, &format!("{DOC}/{leaf}")),
                right,
                "{method} {leaf}"
            );
        }
        for leaf in ["people", "conflicts"] {
            assert!(!get("POST", &format!("{DOC}/{leaf}")), "{leaf}");
        }
        let long = format!("/v1/live/login?org={}", "a".repeat(260));
        assert!(!get("GET", &long));
    }

    #[test]
    fn regional_outcomes_are_redacted_by_the_server_subscriber() {
        let dir = tempfile::tempdir().unwrap();
        let subscriber = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
            log_dir: dir.path().into(),
        })
        .unwrap();
        let cases = [
            ("POST", "", "live.room.create", 201),
            ("POST", "/invite", "live.policy.invite", 400),
            ("POST", "/link", "live.policy.link", 200),
            ("POST", "/revoke", "live.policy.revoke", 403),
            ("POST", "/stop", "live.policy.stop", 409),
            ("POST", "/comments", "live.comment", 200),
            ("POST", "/access", "live.policy.access", 200),
            ("POST", "/versions", "live.version.named", 200),
            ("POST", "/restore", "live.version.restored", 409),
            ("POST", "/settle", "live.cell.settled", 409),
            ("POST", "/mentions", "live.mention.seen", 200),
            ("POST", "/organization", "live.organization.saved", 422),
            ("GET", "/login", "live.oidc.login", 302),
            ("GET", "/callback?code=canary", "live.oidc.callback", 403),
            ("POST", "/logout", "live.oidc.logout", 204),
            ("POST", "/signout", "live.oidc.logout", 412),
            ("GET", "/room", "live.ws.upgrade", 101),
            ("GET", "/room", "live.ws.upgrade", 400),
        ];
        tracing::subscriber::with_default(subscriber, || {
            for (method, leaf, _, status) in cases {
                let doc = if matches!(
                    leaf,
                    "/invite"
                        | "/link"
                        | "/revoke"
                        | "/stop"
                        | "/comments"
                        | "/access"
                        | "/versions"
                        | "/restore"
                        | "/settle"
                        | "/mentions"
                        | "/room"
                ) {
                    "/af81117a-bc7c-411e-b777-12f9af801171"
                } else {
                    ""
                };
                let mut req = axum::http::Request::builder()
                    .uri(format!("/v1/live{doc}{leaf}"))
                    .method(method)
                    .header("cookie", "session=canary")
                    .header("live-session", "canary")
                    .header("sec-websocket-key", "canary");
                if leaf == "/room" {
                    req = req.header("upgrade", "websocket");
                }
                let req = req.body(Body::from("canary@example.test")).unwrap();
                http_outcome(&req)(status);
            }
            ws::protocol_error(1009);
            ws::record_close(4003);
            // Probe the filter itself, even if a future emitter adds unsafe fields.
            tracing::info!(name:"live.policy.link", accepted=true, status=200_u64,
                subject="canary", url="/s/canary", filename="canary.txt",
                cookie="canary", websocket_key="canary", payload=?b"canary",
                close_code=4003_u64, "canary");
            tracing::info!(name:"live.mention.queued", accepted=true, recipient="canary",
                comment="canary", "canary");
            tracing::warn!(name:"live.organization.reapplied", accepted=true, issuer="canary",
                entry="canary", "canary");
            tracing::warn!(name:"live.organization.reconciled", accepted=false, path="canary",
                reason="canary", "canary");
            tracing::info!(name:"live.other", accepted=true, status=200_u64, close_code=1000_u64);
        });
        let mut output = String::new();
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            output.push_str(&std::fs::read_to_string(entry.unwrap().path()).unwrap());
        }
        assert!(!output.contains("canary"));
        let logs: Vec<Value> = output
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(logs.len(), cases.len() + 7);
        for (_, _, name, status) in cases {
            assert!(
                logs.iter().any(|v| v["event"] == name
                    && v["status"] == status
                    && v["accepted"] == (status < 400)
                    && v.as_object().unwrap().len() == 5),
                "{name}"
            );
        }
        for (event, code) in [("live.ws.protocol_error", 1009), ("live.ws.close", 4003)] {
            assert!(
                logs.iter().any(|v| v["event"] == event
                    && v["close_code"] == code
                    && v.as_object().unwrap().len() == 4),
                "{event}"
            );
        }
        assert!(logs
            .iter()
            .all(|v| v["event"] != "live.policy.link" || v.get("close_code").is_none()));
        for (event, accepted) in [
            ("live.mention.queued", true),
            ("live.organization.reapplied", true),
            ("live.organization.reconciled", false),
        ] {
            assert!(
                logs.iter().any(|v| v["event"] == event
                    && v["accepted"] == accepted
                    && v.as_object().unwrap().len() == 4),
                "{event}"
            );
        }
        assert!(logs
            .iter()
            .any(|v| v["event"] == "live.other" && v.as_object().unwrap().len() == 3));
    }
}

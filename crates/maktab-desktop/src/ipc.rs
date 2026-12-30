//! Decode only after authenticating the local peer and checking its scope.
//! The same link validator is used for direct OS activation without the Hub.
use maktab_protocol::{AppType, DocumentId, HomeRegion, WorkspaceId};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io::{Read, Write},
    process::ExitCode,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const MAX_FRAME: usize = 65536;
const MAX_IDS: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HubMode {
    Select,
    Request,
    Recent,
}
impl HubMode {
    /// Pass only the arguments after the executable name.
    pub fn parse(args: &[std::ffi::OsString]) -> Option<Self> {
        let [flag] = args else { return None };
        match flag.to_str()? {
            "--hub-select" => Some(Self::Select),
            "--hub-request" => Some(Self::Request),
            "--hub-recent" => Some(Self::Recent),
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Recent {
    pub doc: Uuid,
    pub title: String,
    pub app: AppType,
}

/// Opaque references and display labels only. Local entries belong to the selected host.
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub handle: Uuid,
    pub workspace: Uuid,
    pub region: HomeRegion,
    pub expires: u64,
    pub sequence: u64,
    pub account: String,
    pub shared: Vec<Recent>,
    pub local: Vec<Recent>,
}
impl Scope {
    pub fn valid(&self, now: u64) -> bool {
        validate_scope(self, now)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecentRequest {
    pub v: u8,
    pub request_id: Uuid,
    pub expires: u64,
    pub scope_handle: Uuid,
    pub bookmark: Uuid,
}

pub fn validate_label(s: &str) -> bool {
    !s.trim().is_empty()
        && s.len() <= 512
        && !s.chars().any(|c| {
            c.is_control() || matches!(c,'/'|'\\'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
}

pub fn validate_scope(scope: &Scope, now: u64) -> bool {
    scope.expires > now
        && scope.region != HomeRegion::Ae
        && !scope.handle.is_nil()
        && !scope.workspace.is_nil()
        && validate_label(&scope.account)
        && scope.shared.len() + scope.local.len() <= 100
        && scope.shared.iter().chain(&scope.local).all(|r| {
            !r.doc.is_nil()
                && validate_label(&r.title)
                && r.title
                    .rsplit_once('.')
                    .and_then(|(_, ext)| maktab_protocol::web::LocalFormat::from_extension(ext))
                    .is_none_or(|format| format.engine().to_app_type() == r.app)
        })
}

/// Read exactly one frame, including its prefix. The sender closes its end
/// after writing. Never accept a second message or unframed console noise.
pub fn read_frame(mut input: impl Read) -> Result<Vec<u8>, Rejected> {
    let mut prefix = [0; 4];
    input.read_exact(&mut prefix).map_err(|_| Rejected)?;
    let size = u32::from_be_bytes(prefix) as usize;
    if !(1..=MAX_FRAME).contains(&size) {
        return Err(Rejected);
    }
    let mut bytes = vec![0; size + 4];
    bytes[..4].copy_from_slice(&prefix);
    input.read_exact(&mut bytes[4..]).map_err(|_| Rejected)?;
    std::str::from_utf8(&bytes[4..]).map_err(|_| Rejected)?;
    eof(input)?;
    Ok(bytes)
}

fn eof(mut input: impl Read) -> Result<(), Rejected> {
    match input.read(&mut [0]) {
        Ok(0) => Ok(()),
        _ => Err(Rejected),
    }
}

pub fn write_frame(mut output: impl Write, value: &impl Serialize) -> Result<(), Rejected> {
    let body = serde_json::to_vec(value).map_err(|_| Rejected)?;
    if body.len() > MAX_FRAME {
        return Err(Rejected);
    }
    output
        .write_all(&(body.len() as u32).to_be_bytes())
        .and_then(|()| output.write_all(&body))
        .and_then(|()| output.flush())
        .map_err(|_| Rejected)
}

/// Atomically reserve an ID across processes before delivering an action.
/// Reject live duplicates, more than 4096 unexpired IDs, or storage failures.
/// Use a host-owned store shared across modes, never a path from the peer.
pub trait ReplayStore: Send + Sync {
    fn reserve(&mut self, id: Uuid, expires: u64, now: u64) -> Result<(), Rejected>;
}

/// The app owns authentication and grants. Never construct a router from
/// the incoming handle. OpenRef needs fresh regional ACL and type checks,
/// and bookmarks must be resolved against the current local OS grant.
pub trait HubHost {
    fn authenticate_parent(&mut self) -> Result<AppType, Rejected>;
    fn select_scope(&mut self) -> Result<Scope, Rejected>;
    fn router(&mut self) -> Result<&mut Router, Rejected>;
    fn accept_request(&mut self, action: Action) -> (Outcome, Option<u32>);
    fn accept_recent(&mut self, bookmark: Uuid) -> Outcome;
}

fn now() -> Result<u64, Rejected> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| Rejected)
}

pub fn run_child_mode(
    mode: HubMode,
    host: &mut impl HubHost,
    stdin: impl Read,
    stdout: impl Write,
) -> ExitCode {
    let result = serve(mode, host, stdin, stdout);
    let success = result.is_ok();
    match mode {
        HubMode::Select => tracing::info!(name: "hub.select", accepted = success),
        HubMode::Request => tracing::info!(name: "hub.request", accepted = success),
        HubMode::Recent => tracing::info!(name: "hub.recent", accepted = success),
    }
    if success {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn serve(
    mode: HubMode,
    host: &mut impl HubHost,
    stdin: impl Read,
    mut stdout: impl Write,
) -> Result<(), Rejected> {
    let app = host.authenticate_parent()?;
    if mode == HubMode::Select {
        eof(stdin)?;
        let scope = host.select_scope()?;
        if !scope.valid(now()?) || scope.local.iter().any(|row| row.app != app) {
            return Err(Rejected);
        }
        return write_frame(stdout, &scope);
    }
    let frame = read_frame(stdin)?;
    let router = host.router()?;
    if router.app != app || router.scope.is_none() || router.store.is_none() {
        return Err(Rejected);
    }
    let (id, result, count) = if mode == HubMode::Recent {
        let (id, bookmark) = router.accept_recent(&frame, now()?)?;
        (id, host.accept_recent(bookmark), None)
    } else {
        let (id, action) = router.accept(&frame, now()?)?;
        let (result, count) = host.accept_request(action);
        (id, result, count)
    };
    stdout
        .write_all(&reply(id, result, count)?)
        .and_then(|()| stdout.flush())
        .map_err(|_| Rejected)
}

fn payload(frame: &[u8]) -> Result<&[u8], Rejected> {
    let (prefix, body) = frame.split_first_chunk::<4>().ok_or(Rejected)?;
    if body.len() > MAX_FRAME || u32::from_be_bytes(*prefix) as usize != body.len() {
        return Err(Rejected);
    }
    Ok(body)
}

#[derive(Debug)]
pub struct Rejected;
pub struct RegionalRef {
    region: HomeRegion,
    workspace: WorkspaceId,
    doc: DocumentId,
}

fn id(text: &str) -> Result<Uuid, Rejected> {
    let id = Uuid::parse_str(text).map_err(|_| Rejected)?;
    if id.is_nil() || id.to_string() != text {
        return Err(Rejected);
    }
    Ok(id)
}
impl RegionalRef {
    pub fn parse(url: &str) -> Result<Self, Rejected> {
        let result = Self::decode(url);
        tracing::info!(name: "activation.route",origin="protocol",accepted=result.is_ok());
        result
    }
    fn decode(url: &str) -> Result<Self, Rejected> {
        if url.len() > 128 {
            return Err(Rejected);
        }
        let mut parts = url
            .strip_prefix("maktab://open/")
            .ok_or(Rejected)?
            .split('/');
        let region = match parts.next() {
            Some("us") => HomeRegion::Us,
            Some("eu") => HomeRegion::Eu,
            Some("me-ksa") => HomeRegion::MeKsa,
            _ => return Err(Rejected),
        };
        let workspace = WorkspaceId(id(parts.next().ok_or(Rejected)?)?);
        let doc = DocumentId(id(parts.next().ok_or(Rejected)?)?);
        if parts.next().is_some() {
            return Err(Rejected);
        }
        Ok(Self {
            region,
            workspace,
            doc,
        })
    }
    /// Lookup must return the type only for documents readable in this active workspace.
    pub fn authorize(
        self,
        region: HomeRegion,
        workspace: WorkspaceId,
        app: AppType,
        lookup: impl FnOnce(DocumentId) -> Option<AppType>,
    ) -> Result<DocumentId, Rejected> {
        if self.region != region || self.workspace != workspace || lookup(self.doc) != Some(app) {
            return Err(Rejected);
        }
        Ok(self.doc)
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request<'a> {
    v: u8,
    request_id: &'a str,
    expires: u64,
    target_app: AppType,
    kind: &'a str,
    reference: Option<&'a str>,
    scope_handle: Option<&'a str>,
    change_seq: Option<u64>,
}
#[derive(Serialize, Deserialize)]
pub enum Outcome {
    Accepted,
    Rejected,
    Busy,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    v: u8,
    request_id: Uuid,
    result: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_count: Option<u32>,
}
pub fn reply(
    request_id: Uuid,
    result: Outcome,
    pending_count: Option<u32>,
) -> Result<Vec<u8>, Rejected> {
    if request_id.is_nil() {
        return Err(Rejected);
    }
    let mut frame = Vec::new();
    write_frame(
        &mut frame,
        &Reply {
            v: 1,
            request_id,
            result,
            pending_count,
        },
    )?;
    Ok(frame)
}
pub enum Action {
    OpenRef(RegionalRef),
    Wake,
    ScopedWake(u64),
    Status,
}
pub struct Router {
    app: AppType,
    scope: Option<Uuid>,
    seen: HashMap<Uuid, u64>,
    store: Option<Box<dyn ReplayStore>>,
}
impl Router {
    pub fn new(app: AppType) -> Self {
        Self {
            app,
            scope: None,
            seen: HashMap::new(),
            store: None,
        }
    }
    /// Bind to a grant validated by the receiving host on its private channel.
    pub fn scoped(app: AppType, scope: Uuid) -> Result<Self, Rejected> {
        if scope.is_nil() {
            return Err(Rejected);
        }
        Ok(Self {
            scope: Some(scope),
            ..Self::new(app)
        })
    }
    /// One complete big-endian frame. Times are Unix seconds.
    pub fn accept(&mut self, frame: &[u8], now: u64) -> Result<(Uuid, Action), Rejected> {
        let result = self.decode(frame, now);
        tracing::info!(name:"ipc.result",accepted=result.is_ok());
        result
    }
    fn decode(&mut self, frame: &[u8], now: u64) -> Result<(Uuid, Action), Rejected> {
        let body = payload(frame)?;
        let req: Request<'_> = serde_json::from_slice(body).map_err(|_| Rejected)?;
        if req.v != 1 || req.target_app != self.app {
            return Err(Rejected);
        }
        let request_id = id(req.request_id)?;
        if req.scope_handle.map(id).transpose()? != self.scope
            || (req.kind == "Wake" && self.scope.is_some()) != req.change_seq.is_some()
        {
            return Err(Rejected);
        }
        let action = match (req.kind, req.reference) {
            ("OpenRef", Some(url)) => Action::OpenRef(RegionalRef::parse(url)?),
            ("Wake", None) => req.change_seq.map_or(Action::Wake, Action::ScopedWake),
            ("Status", None) => Action::Status,
            _ => return Err(Rejected),
        };
        self.reserve(request_id, req.expires, now)?;
        Ok((request_id, action))
    }

    pub fn with_replay_store(mut self, store: impl ReplayStore + 'static) -> Self {
        self.store = Some(Box::new(store));
        self
    }

    pub fn accept_recent(&mut self, frame: &[u8], now: u64) -> Result<(Uuid, Uuid), Rejected> {
        let result = self.decode_recent(frame, now);
        tracing::info!(name:"ipc.result",accepted=result.is_ok());
        result
    }

    fn decode_recent(&mut self, frame: &[u8], now: u64) -> Result<(Uuid, Uuid), Rejected> {
        let req: RecentRequest = serde_json::from_slice(payload(frame)?).map_err(|_| Rejected)?;
        if req.v != 1 || Some(req.scope_handle) != self.scope || req.bookmark.is_nil() {
            return Err(Rejected);
        }
        self.reserve(req.request_id, req.expires, now)?;
        Ok((req.request_id, req.bookmark))
    }

    fn reserve(&mut self, request_id: Uuid, expires: u64, now: u64) -> Result<(), Rejected> {
        if request_id.is_nil() || expires <= now || expires - now > 60 {
            return Err(Rejected);
        }
        self.seen.retain(|_, expiry| *expiry > now);
        if self.seen.len() >= MAX_IDS || self.seen.contains_key(&request_id) {
            return Err(Rejected);
        }
        if let Some(store) = &mut self.store {
            store.reserve(request_id, expires, now)?;
        }
        self.seen.insert(request_id, expires);
        Ok(())
    }
}

/// Single-use correlation for an authenticated, scope-bound v1 channel.
/// Neither the scope handle nor the transport result enters the UI model.
pub struct PendingStatus {
    request_id: Uuid,
    scope_handle: Uuid,
    expires: u64,
}
impl PendingStatus {
    pub fn new(request_id: Uuid, scope_handle: Uuid, expires: u64) -> Result<Self, Rejected> {
        if request_id.is_nil() || scope_handle.is_nil() {
            return Err(Rejected);
        }
        Ok(Self {
            request_id,
            scope_handle,
            expires,
        })
    }
    pub fn complete(self, scope_handle: Uuid, now: u64, frame: &[u8]) -> Result<u32, Rejected> {
        self.accepted(scope_handle, now, frame)?.ok_or(Rejected)
    }
    pub fn accepted(
        self,
        scope_handle: Uuid,
        now: u64,
        frame: &[u8],
    ) -> Result<Option<u32>, Rejected> {
        let body = payload(frame)?;
        if self.scope_handle != scope_handle || now >= self.expires {
            return Err(Rejected);
        }
        let reply: Reply = serde_json::from_slice(body).map_err(|_| Rejected)?;
        if reply.v != 1
            || reply.request_id != self.request_id
            || !matches!(reply.result, Outcome::Accepted)
        {
            return Err(Rejected);
        }
        Ok(reply.pending_count)
    }
}

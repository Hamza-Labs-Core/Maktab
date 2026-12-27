//! Decode only after authenticating the local peer and checking its scope.
//! The same link validator is used for direct OS activation without the Hub.
use maktab_protocol::{AppType, DocumentId, HomeRegion, WorkspaceId};
use serde::Deserialize;
use std::collections::HashMap;
use uuid::Uuid;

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
#[derive(serde::Serialize, Deserialize)]
pub enum Outcome {
    Accepted,
    Rejected,
    Busy,
}
#[derive(serde::Serialize, Deserialize)]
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
    let body = serde_json::to_vec(&Reply {
        v: 1,
        request_id,
        result,
        pending_count,
    })
    .map_err(|_| Rejected)?;
    let mut frame = (body.len() as u32).to_be_bytes().to_vec();
    frame.extend(body);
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
}
impl Router {
    pub fn new(app: AppType) -> Self {
        Self {
            app,
            scope: None,
            seen: HashMap::new(),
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
        let (prefix, body) = frame.split_first_chunk::<4>().ok_or(Rejected)?;
        if body.len() > 65536 || u32::from_be_bytes(*prefix) as usize != body.len() {
            return Err(Rejected);
        }
        let req: Request<'_> = serde_json::from_slice(body).map_err(|_| Rejected)?;
        if req.v != 1 || req.target_app != self.app || req.expires <= now || req.expires - now > 60
        {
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
        self.seen.retain(|_, expiry| *expiry > now);
        if self.seen.len() >= 4096 || self.seen.contains_key(&request_id) {
            return Err(Rejected);
        }
        self.seen.insert(request_id, req.expires);
        Ok((request_id, action))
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
        let (prefix, body) = frame.split_first_chunk::<4>().ok_or(Rejected)?;
        if self.scope_handle != scope_handle
            || now >= self.expires
            || body.len() > 65536
            || u32::from_be_bytes(*prefix) as usize != body.len()
        {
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

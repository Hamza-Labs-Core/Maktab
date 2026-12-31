//! Transport-independent live endpoints shared with the edge adapter. Only editors
//! may upgrade to the raw CRDT stream. Lower privileges use current projections.
use super::{Method, RequestHead};
use crate::auth::session::SessionManager;
use crate::collab::{
    validate_ws_upgrade_at, AuthenticatedSession, CheckpointBlobStore, CollabSocketSession,
    RoomActor, RoomPolicyGuard, RoomRow, RoomWalStore, UpgradeAuth, WsMessage, WsUpgradeRequest,
};
use maktab_collab::adapters::live::{project, Surface, Visible};
use maktab_crypto::SecureRandom;
use maktab_protocol::{collab::WireErrorCode, DocumentRole};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Endpoint {
    Share,
    Projection,
    Room,
    Comments,
    /// The comments that name this account.
    Mentions,
    /// Earlier versions, for reading. Whether a viewer may is the owner's choice, which the
    /// host asks for as well.
    Versions,
    /// Who may be here, for whoever may call them in a comment.
    People,
    Manage,
    Changes,
}

#[derive(Clone, Copy)]
pub enum Access {
    Link,
    Account(DocumentRole),
}

impl Access {
    pub fn permits(self, endpoint: Endpoint) -> bool {
        use DocumentRole::{Commenter, Editor, Owner};
        match endpoint {
            Endpoint::Projection | Endpoint::Share => true,
            Endpoint::Room | Endpoint::Changes => matches!(self, Self::Account(Owner | Editor)),
            Endpoint::Comments | Endpoint::People => {
                matches!(self, Self::Account(Owner | Editor | Commenter))
            }
            Endpoint::Mentions | Endpoint::Versions => matches!(self, Self::Account(_)),
            Endpoint::Manage => matches!(self, Self::Account(Owner)),
        }
    }
}

pub fn route(method: Method, path: &str) -> Option<Endpoint> {
    let mut parts = path.strip_prefix('/')?.split('/');
    if let Some(token) = path.strip_prefix("/s/") {
        return (matches!(method, Method::Get | Method::Post)
            && (32..=128).contains(&token.len())
            && token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
        .then_some(Endpoint::Share);
    }
    if parts.next()? != "v1" || parts.next()? != "live" {
        return None;
    }
    Uuid::parse_str(parts.next()?).ok()?;
    let leaf = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    match (method, leaf) {
        // Values that are no longer in the document are a part of its history.
        (Method::Get, "room" | "conflicts") => Some(Endpoint::Room),
        (Method::Get | Method::Post, "mentions") => Some(Endpoint::Mentions),
        (Method::Get, "projection" | "comments") => Some(Endpoint::Projection),
        (Method::Post, "comments") => Some(Endpoint::Comments),
        (Method::Get, "versions") => Some(Endpoint::Versions),
        (Method::Get, "people") => Some(Endpoint::People),
        // To name a version, to bring one back and to settle a conflict are changes.
        (Method::Post, "changes" | "versions" | "restore" | "settle") => Some(Endpoint::Changes),
        (Method::Get, "access") => Some(Endpoint::Manage),
        (Method::Post, "invite" | "link" | "stop" | "revoke" | "access") => Some(Endpoint::Manage),
        _ => None,
    }
}

/// Identity authenticated against the regional session store on upgrade.
pub trait WebSessions {
    fn identity(
        &self,
        head: &RequestHead,
    ) -> Option<(maktab_protocol::ActorId, maktab_protocol::TenantId, Uuid)>;
}

impl WebSessions for SessionManager {
    fn identity(
        &self,
        head: &RequestHead,
    ) -> Option<(maktab_protocol::ActorId, maktab_protocol::TenantId, Uuid)> {
        let active = self.authenticate(head).ok()?;
        Some((active.actor(), active.tenant(), active.session_id()))
    }
}

/// The session comes from the regional BFF. The host supplies its configured
/// origin and the transport's TLS flag, independent of any forwarding headers.
pub fn upgrade(
    sessions: &impl WebSessions,
    head: &RequestHead,
    expected_origin: &str,
    tls: bool,
    session: AuthenticatedSession,
    room: &RoomRow,
    now_ms: u64,
) -> Result<CollabSocketSession, WireErrorCode> {
    let header = |name| {
        head.single_header(name)
            .ok()
            .flatten()
            .ok_or(WireErrorCode::Denied)
    };
    if route(head.method, head.path()) != Some(Endpoint::Room)
        || head.path() != format!("/v1/live/{}/room", room.scope.doc_id.0)
        || !header("upgrade")?.eq_ignore_ascii_case("websocket")
        || !session.can_write()
    {
        return Err(WireErrorCode::Denied);
    }
    let (actor, tenant, id) = sessions.identity(head).ok_or(WireErrorCode::Denied)?;
    if actor != session.actor_id
        || tenant != room.scope.tenant_id
        || session.auth_session != crate::collab::AuthSessionRef::WebSession(id)
    {
        return Err(WireErrorCode::Denied);
    }
    let req = WsUpgradeRequest {
        tls,
        host_region: room.scope.region,
        subprotocol: header("sec-websocket-protocol")?.to_owned(),
        auth: UpgradeAuth::WebSession {
            origin: header("origin")?.to_owned(),
            expected_origin: expected_origin.to_owned(),
        },
        session,
    };
    validate_ws_upgrade_at(&req, room, Some(now_ms))?;
    tracing::info!(name:"live.upgrade",outcome="ok","room connected");
    Ok(CollabSocketSession::new(req.session, now_ms))
}

pub fn message<W: RoomWalStore, B: CheckpointBlobStore, P: RoomPolicyGuard>(
    room: &mut RoomActor<W, B, P>,
    socket: &mut CollabSocketSession,
    frame: WsMessage,
    now_ms: u64,
    rng: &dyn SecureRandom,
) -> Vec<WsMessage> {
    tracing::trace!(name:"live.message","process room frame");
    if !socket.session().can_write() {
        return vec![WsMessage::Close];
    }
    socket.on_message(frame, now_ms, room, rng)
}

pub fn current<W: RoomWalStore, B: CheckpointBlobStore, P: RoomPolicyGuard>(
    room: &RoomActor<W, B, P>,
    session: &AuthenticatedSession,
    surface: Surface,
    now_ms: u64,
) -> Result<Vec<Visible>, WireErrorCode> {
    crate::collab::authorize_session_for_room_at(session, room.room(), false, Some(now_ms))?;
    Ok(project(surface, &room.project()?))
}

/// Regional account requests use the existing discussion routes so mentions,
/// optimistic revisions, and ACL checks are identical in every app.
#[cfg(not(target_arch = "wasm32"))]
pub fn comments(
    sessions: &SessionManager,
    service: &crate::drive::comments::Discussions<'_>,
    mut tx: crate::drive::pg::PgDriveTx<'_>,
    site: &super::origin::RegionalSite,
    head: &RequestHead,
    body: &[u8],
) -> Result<
    (super::ResponseHead, Vec<u8>),
    (super::ResponseHead, maktab_protocol::drive::DriveApiError),
> {
    use crate::drive::http::{bilingual_error_response, handle_comments};
    use maktab_protocol::drive::DriveErrorCode;
    let denied = || bilingual_error_response(DriveErrorCode::Forbidden.into());
    let active = if head.method == Method::Get {
        sessions.authenticate(head)
    } else {
        sessions.verify_mutation(head)
    }
    .map_err(|_| denied())?;
    if tx.scoped().scope().tenant_id != active.tenant() {
        return Err(denied());
    }
    tracing::info!(name: "live.comments", "authenticated discussion request");
    handle_comments(service, tx, site, active.actor(), head, body)
}

/// The locator has already selected the primary. Settle even a refusal, which
/// can carry an attempt count. The caller receives the cookie only after commit.
#[cfg(not(target_arch = "wasm32"))]
pub fn redeem(
    gateway: &crate::drive::share_gateway::ShareGateway,
    mut tx: crate::drive::pg::PgDriveTx<'_>,
    location: crate::drive::share_gateway::LinkLocation,
    input: &crate::drive::share_gateway::Redemption<'_>,
) -> Result<
    crate::drive::share_gateway::Gate<crate::drive::share_gateway::OpaqueSession>,
    crate::drive::DriveError,
> {
    if tx.scoped().scope() != location.scope {
        return Err(maktab_protocol::drive::DriveErrorCode::Forbidden.into());
    }
    let outcome = gateway.redeem(&mut tx.scoped(), location, input)?;
    tracing::info!(name:"live.redeem", "settling link redemption");
    outcome.settle(|| tx.commit())
}

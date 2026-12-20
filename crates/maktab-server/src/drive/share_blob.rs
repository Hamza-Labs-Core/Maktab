//! One authority for blob access: the Drive ACL and the share links decide, and the
//! signed-grant blob gateway (S03-01) serves what they decided.
//!
//! The blob gateway keeps one `drive_access_grants` row per document and subject. With
//! [`crate::drive::gateway::pg_store::PgDriveStore::with_acl_authority`] that row is a
//! projection written here, never a second source of truth:
//!
//! - `user:<actor id>` is resolved by the ACL resolver on the primary, exactly as every
//!   other Drive read is.
//! - `share:<link id>` is taken from the live share link: its role, its tiles-only flag
//!   and its expiry, and only for an item the link reaches.
//!
//! The row's generation is the workspace ACL epoch. Every grant, membership and link
//! change raises that epoch in its own transaction, so a grant issued before the change
//! is refused when the Worker asks to use it.
//!
//! A link session never reaches the issuer on its own word: [`admit_link_blob`] runs
//! `ShareGateway::check` for the tile, range or download first, and only its result can
//! ask for a grant.

use crate::drive::acl::Denied;
use crate::drive::gateway::grants::{IssueGrantRequest, LinkBlobCaller};
use crate::drive::gateway::RlsScope;
use crate::drive::share_gateway::{LinkLocation, ShareGateway};
use crate::drive::ScopedTx;
use maktab_crypto::share::ShareToken;
use maktab_protocol::drive::ItemId;
use maktab_protocol::drive_gateway::{BlobMethod, BlobRepresentation};
use maktab_protocol::sharing::{LinkId, ShareAction, ShareChannel};
use maktab_protocol::{ActorId, RequestId};
use uuid::Uuid;

/// Subject prefix of a signed-in account: `user:<actor id>`.
pub const USER_SUBJECT_PREFIX: &str = "user:";
/// Subject prefix of a share-link session: `share:<link id>`.
pub const LINK_SUBJECT_PREFIX: &str = "share:";

/// The blob-gateway subject of an account.
pub fn user_subject(actor: ActorId) -> String {
    format!("{USER_SUBJECT_PREFIX}{}", actor.0)
}

/// The blob-gateway subject of a share link.
pub fn link_subject(link: LinkId) -> String {
    link_subject_of(link.0)
}

pub(crate) fn link_subject_of(link: Uuid) -> String {
    format!("{LINK_SUBJECT_PREFIX}{link}")
}

/// Deciding a subject's access and writing it as the blob gateway's row. Needs the
/// PostgreSQL primary, so it is not built for the browser.
#[cfg(not(target_arch = "wasm32"))]
mod projection {
    use super::{LINK_SUBJECT_PREFIX, USER_SUBJECT_PREFIX};
    use crate::drive::acl::{cap_role, AclAuthority, BlobAccess, Denied, RowLock};
    use crate::drive::share_gateway::link_scope_allows;
    use crate::drive::{DriveError, ScopedTx};
    use maktab_protocol::drive::{DriveErrorCode, ItemId};
    use maktab_protocol::sharing::{LinkId, ShareRole};
    use maktab_protocol::ActorId;
    use uuid::Uuid;

    /// The id behind `<prefix><uuid>`, accepted in its canonical spelling only, so one
    /// account or link has exactly one subject.
    fn canonical_id(prefix: &str, subject: &str) -> Option<Uuid> {
        let id = Uuid::parse_str(subject.strip_prefix(prefix)?).ok()?;
        (format!("{prefix}{id}") == subject).then_some(id)
    }

    /// The link behind a `share:<link id>` subject.
    pub(crate) fn link_of_subject(subject: &str) -> Option<Uuid> {
        canonical_id(LINK_SUBJECT_PREFIX, subject)
    }

    fn unavailable() -> DriveError {
        DriveError::new(DriveErrorCode::Unavailable)
    }

    /// What `subject` may fetch of `item_id` right now, or `None`.
    fn blob_access_of(
        authority: &AclAuthority,
        tx: &mut ScopedTx<'_>,
        item_id: ItemId,
        subject: &str,
    ) -> Result<Option<BlobAccess>, DriveError> {
        let scope = tx.scope();
        if let Some(actor) = canonical_id(USER_SUBJECT_PREFIX, subject) {
            return match authority.resolve_in(tx.backend(), scope, ActorId(actor), item_id, false) {
                Ok(effective) if effective.role != ShareRole::None => Ok(Some(BlobAccess {
                    actor,
                    role: effective.role,
                    view_only: false,
                    generation: u64::try_from(effective.epoch.0).map_err(|_| unavailable())?,
                    expires_at: None,
                })),
                Ok(_) | Err(Denied::Hidden | Denied::Forbidden) => Ok(None),
                Err(Denied::Unavailable) => Err(unavailable()),
            };
        }
        let Some(link_id) = link_of_subject(subject) else {
            return Ok(None);
        };
        // The account path is capped inside the resolver; a link is capped here.
        let (epoch, ceiling) = match AclAuthority::primary_policy(tx.backend(), scope) {
            Ok((epoch, ceiling)) => (u64::try_from(epoch.0).map_err(|_| unavailable())?, ceiling),
            Err(Denied::Unavailable) => return Err(unavailable()),
            Err(_) => return Ok(None),
        };
        let Some(link) = tx
            .backend()
            .link_get(scope, LinkId(link_id), RowLock::None)?
        else {
            return Ok(None);
        };
        let role = cap_role(link.role, ceiling);
        if !link.is_live(authority.now()) || role == ShareRole::None {
            return Ok(None);
        }
        let path = tx.backend().acl_path(scope, item_id)?;
        if !link_scope_allows(&path, link.item_id) {
            return Ok(None);
        }
        Ok(Some(BlobAccess {
            actor: link_id,
            role,
            view_only: link.tiles_only,
            generation: epoch,
            expires_at: Some(link.expires_at),
        }))
    }

    /// Decide `subject`'s access to `item_id` and write it as the blob gateway's row.
    /// Returns whether the subject has access now.
    pub(crate) fn project_blob_access(
        authority: &AclAuthority,
        tx: &mut ScopedTx<'_>,
        item_id: ItemId,
        subject: &str,
    ) -> Result<bool, DriveError> {
        let scope = tx.scope();
        let access = blob_access_of(authority, tx, item_id, subject)?;
        tx.backend()
            .blob_access_project(scope, item_id, subject, access.as_ref())?;
        Ok(access.is_some())
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use projection::{link_of_subject, project_blob_access};

/// How a link session wants the native bytes of a file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkBlobIntent {
    /// Read a byte range to show the file.
    Range,
    /// Save the file.
    Download,
}

/// Admit one link session for one blob request. Runs `ShareGateway::check` for the tile,
/// the range or the download under the caller's transaction, and returns the only value
/// `BlobGrantIssuer::issue_for_link` accepts. Commit the transaction, then issue.
pub fn admit_link_blob(
    gateway: &ShareGateway,
    tx: &mut ScopedTx<'_>,
    request_id: RequestId,
    location: LinkLocation,
    cookie: &ShareToken,
    request: &IssueGrantRequest,
    intent: LinkBlobIntent,
) -> Result<LinkBlobCaller, Denied> {
    let (action, channel) = match (request.representation, intent) {
        (BlobRepresentation::WatermarkedTile, _) => (ShareAction::Tile, ShareChannel::Tile),
        (BlobRepresentation::CiphertextChunk, LinkBlobIntent::Range) => {
            (ShareAction::Range, ShareChannel::Range)
        }
        (BlobRepresentation::CiphertextChunk, LinkBlobIntent::Download) => {
            (ShareAction::Download, ShareChannel::Range)
        }
        // A link never uploads.
        (BlobRepresentation::StagedPart, _) => return Err(Denied::Forbidden),
    };
    if !matches!(request.method, BlobMethod::Get | BlobMethod::Head) {
        return Err(Denied::Forbidden);
    }
    let scope = tx.scope();
    if location.scope != scope {
        return Err(Denied::Hidden);
    }
    let permit = gateway.check(
        tx,
        location,
        cookie,
        ItemId(request.doc_id.0),
        action,
        channel,
    )?;
    let session = permit.session().ok_or(Denied::Hidden)?;
    let generation = permit.generation().ok_or(Denied::Hidden)?;
    let acl_epoch = u64::try_from(permit.epoch().0).map_err(|_| Denied::Unavailable)?;
    Ok(LinkBlobCaller::new(
        request_id,
        RlsScope {
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            region: scope.region,
        },
        request.doc_id,
        request.representation,
        session.link_id.0,
        generation,
        acl_epoch,
    ))
}

//! Share-link management (S06-02): `POST I/links`, `GET I/links/{id}`,
//! `PATCH I/links/{id}` and `DELETE I/links/{id}`. For holders of `ManageLinks` on the item.
//!
//! A link secret is 32 CSPRNG bytes in canonical unpadded base64url. The gateway looks a
//! link up by the secret's keyed digest. The secret itself is kept only as an AES-256-GCM
//! box under a regional key, bound to its tenant, workspace, link and generation, so a
//! holder of link management can copy the URL again without rotating it. Every policy or
//! secret change raises the link generation, which invalidates its challenges and
//! sessions and re-seals the box, and bumps the workspace epoch in the same transaction.
//! Links never grant signing or history, and Private Vault items cannot be linked.
//!
//! Every mutation takes the caller's `Idempotency-Key`. Its receipt and audit record are
//! written in the same transaction as the change. A retry is authorized again under the
//! workspace and item locks and then gets the stored result, without a second secret. A
//! retried create returns the link's URL again, read from the box.
//!
//! The caller is authorized before any Argon2id work, and that work runs in a bounded
//! lane ([`PasscodeLanes`]) before the workspace lock is taken.

use crate::drive::acl::{
    decide, epoch_result, stored_epoch, AclAuthority, AclRevocation, Actor, Authority, Authorizer,
    LinkRow, RowLock, ShareAuditEvent, ShareOutbox, Unwire, Wire, TOPIC_LINK_DISCONNECT,
};
use crate::drive::share_gateway::PasscodeLanes;
use crate::drive::{DriveError, ScopedTx};
use maktab_crypto::share::{hash_passcode, PasscodeProfile, ShareToken};
use maktab_crypto::SealedBox;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{AclEpoch, DriveErrorCode, DriveScope, ItemId};
use maktab_protocol::sharing::{
    CreateLinkRequest, CreateLinkResponse, EpochResponse, LinkAudience, LinkId, LinkResponse,
    PatchLinkRequest, PatchLinkResponse, ShareAction, ShareRole, MAX_PASSCODE_BYTES,
};
use maktab_protocol::OperationId;
use std::sync::Arc;

fn invalid() -> DriveError {
    DriveError::new(DriveErrorCode::InvalidInput)
}

fn unavailable() -> DriveError {
    DriveError::new(DriveErrorCode::Unavailable)
}

fn not_found() -> DriveError {
    DriveError::new(DriveErrorCode::NotFound)
}

fn passcode_is_valid(passcode: &str) -> bool {
    !passcode.is_empty() && passcode.len() <= MAX_PASSCODE_BYTES
}

/// The stored result of a link creation or change: its generation and the epoch.
fn link_result(generation: u64, epoch: AclEpoch) -> Vec<u8> {
    Wire::new().u64(generation).i64(epoch.0).done()
}

fn stored_link(stored: &[u8]) -> Result<(u64, AclEpoch), DriveError> {
    let mut wire = Unwire::new(stored);
    let generation = wire.u64()?;
    let epoch = AclEpoch(wire.i64()?);
    wire.finish()?;
    Ok((generation, epoch))
}

/// Share-link lifecycle.
pub struct LinkService {
    authority: Arc<AclAuthority>,
    outbox: ShareOutbox,
    profile: PasscodeProfile,
    origin: String,
    lanes: Arc<PasscodeLanes>,
}

impl LinkService {
    /// `origin` is the regional origin (`https://{regional-host}`) links are minted for.
    /// `lanes` bounds concurrent Argon2id work and should be the gateway's own lanes.
    pub fn new(
        authority: Arc<AclAuthority>,
        outbox: ShareOutbox,
        profile: PasscodeProfile,
        origin: impl Into<String>,
        lanes: Arc<PasscodeLanes>,
    ) -> Self {
        Self {
            authority,
            outbox,
            profile,
            origin: origin.into(),
            lanes,
        }
    }

    fn url(&self, token: &ShareToken) -> String {
        format!("{}/s/{}", self.origin, token.to_base64url().expose())
    }

    /// Seal a link secret for one generation of one link.
    fn seal(
        &self,
        scope: DriveScope,
        link_id: LinkId,
        generation: u64,
        token: &ShareToken,
    ) -> Result<Vec<u8>, DriveError> {
        self.outbox
            .keys()
            .seal_link_secret(
                self.outbox.rng(),
                &[
                    scope.tenant_id.0.as_bytes(),
                    scope.workspace_id.0.as_bytes(),
                    link_id.0.as_bytes(),
                    &generation.to_be_bytes(),
                ],
                token,
            )
            .map(|sealed| sealed.as_bytes().to_vec())
            .map_err(|_| unavailable())
    }

    /// Open the stored secret of a link at its current generation.
    fn unseal(&self, scope: DriveScope, link: &LinkRow) -> Result<ShareToken, DriveError> {
        self.outbox
            .keys()
            .open_link_secret(
                &[
                    scope.tenant_id.0.as_bytes(),
                    scope.workspace_id.0.as_bytes(),
                    link.link_id.0.as_bytes(),
                    &link.generation.to_be_bytes(),
                ],
                &SealedBox::from_bytes(link.token_box.clone()),
            )
            .map_err(|_| unavailable())
    }

    /// The current URL of a link of `item_id`, unless it is gone, revoked or (with
    /// `at_generation`) has changed since.
    fn current_url(
        &self,
        tx: &mut ScopedTx<'_>,
        item_id: ItemId,
        link_id: LinkId,
        at_generation: Option<u64>,
    ) -> Result<Option<String>, DriveError> {
        let scope = tx.scope();
        let link = tx
            .backend()
            .link_get(scope, link_id, RowLock::None)?
            .filter(|link| {
                link.item_id == item_id
                    && link.revoked_at.is_none()
                    && at_generation.is_none_or(|generation| generation == link.generation)
            });
        match link {
            Some(link) => Ok(Some(self.url(&self.unseal(scope, &link)?))),
            None => Ok(None),
        }
    }

    /// `GET I/links/{id}`: the link's policy and its URL, for "Copy link". For holders of
    /// `ManageLinks` on the item.
    /// A revoked link is gone.
    pub fn get(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        item_id: ItemId,
        link_id: LinkId,
    ) -> Result<LinkResponse, DriveError> {
        self.may_manage(tx, actor, item_id)?;
        let scope = tx.scope();
        let link = tx
            .backend()
            .link_get(scope, link_id, RowLock::None)?
            .filter(|link| link.item_id == item_id && link.revoked_at.is_none())
            .ok_or_else(not_found)?;
        let token = self.unseal(scope, &link)?;
        Ok(LinkResponse {
            link_id,
            url: self.url(&token),
            audience: link.audience,
            role: link.role,
            expires_at: link.expires_at,
            has_passcode: link.passcode_phc.is_some(),
            otp_required: link.otp_required,
            tiles_only: link.tiles_only,
            generation: link.generation,
        })
    }

    /// Hash a passcode in a bounded lane. With every lane busy the caller retries.
    fn hash(&self, passcode: &str) -> Result<String, DriveError> {
        if !passcode_is_valid(passcode) {
            return Err(invalid());
        }
        let Some(_lane) = self.lanes.try_acquire() else {
            return Err(DriveError::rate_limited(1));
        };
        hash_passcode(self.outbox.rng(), self.profile, passcode.as_bytes())
            .map_err(|_| unavailable())
    }

    /// Authorize link management before any slow work. The same check runs again under
    /// the workspace and item locks.
    fn may_manage(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        item_id: ItemId,
    ) -> Result<(), DriveError> {
        let effective = self.authority.resolve(tx, actor, item_id)?;
        decide(
            &Authority::Account { item_id, effective },
            ShareAction::ManageLinks,
            self.authority.policy(),
        )?;
        Ok(())
    }

    /// Policy rules shared by create and patch: role within the organization cap, `anyone`
    /// and tiles-only links are Viewer, and the expiry is in the future within the cap.
    fn check_policy(
        &self,
        audience: LinkAudience,
        role: ShareRole,
        tiles_only: bool,
        expires_at: UnixTime,
        now: UnixTime,
    ) -> Result<(), DriveError> {
        let policy = self.authority.policy();
        if role < ShareRole::Viewer
            || role > ShareRole::Editor
            || role > policy.max_link_role
            || (tiles_only && role != ShareRole::Viewer)
            || (audience == LinkAudience::Anyone && role != ShareRole::Viewer)
            || expires_at.secs() <= now.secs()
            || expires_at.secs() > now.plus(policy.max_link_ttl_secs).secs()
        {
            return Err(invalid());
        }
        if audience == LinkAudience::Anyone && !policy.allow_anyone_links {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        Ok(())
    }

    /// `POST I/links` -> 201 with the regional URL.
    pub fn create(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        op_id: OperationId,
        item_id: ItemId,
        link_id: LinkId,
        request: &CreateLinkRequest,
    ) -> Result<CreateLinkResponse, DriveError> {
        let now = self.authority.now();
        self.check_policy(
            request.audience,
            request.role,
            request.tiles_only,
            request.expires_at,
            now,
        )?;
        if request
            .passcode
            .as_deref()
            .is_some_and(|passcode| !passcode_is_valid(passcode))
        {
            return Err(invalid());
        }
        // Authorization first: nobody without the right to manage links costs a hash.
        self.may_manage(tx, actor, item_id)?;

        let scope = tx.scope();
        let passcode = request.passcode.as_deref().unwrap_or_default();
        let receipt = self.outbox.receipt(
            scope,
            op_id,
            actor.actor_id,
            "share.link.create.v1",
            item_id.0,
            &[
                link_id.0.as_bytes(),
                request.audience.as_str().as_bytes(),
                &request.role.rank().to_be_bytes(),
                &request.expires_at.secs().to_be_bytes(),
                &[
                    u8::from(request.otp_required),
                    u8::from(request.tiles_only),
                    u8::from(request.passcode.is_some()),
                ],
                passcode.as_bytes(),
            ],
        );
        // A receipt never changes once written, so an early look can skip the hash. The
        // answer is taken again under the locks below before anything is returned.
        let seen = self.outbox.replay(tx, &receipt)?;
        let passcode_phc = if seen.is_some() {
            None
        } else {
            // Before any lock: Argon2id is deliberately slow.
            request
                .passcode
                .as_deref()
                .map(|passcode| self.hash(passcode))
                .transpose()?
        };

        let (item, _) =
            self.authority
                .guard_mutation(tx, actor, item_id, ShareAction::ManageLinks)?;
        let stored = match seen {
            Some(stored) => Some(stored),
            None => self.outbox.replay(tx, &receipt)?,
        };
        if let Some(stored) = stored {
            let (generation, epoch) = stored_link(&stored)?;
            return Ok(CreateLinkResponse {
                link_id,
                url: self.current_url(tx, item_id, link_id, None)?,
                generation,
                epoch,
            });
        }
        if item.vault {
            // Private Vault content is excluded from direct public sharing.
            return Err(DriveError::new(DriveErrorCode::VaultBoundaryViolation));
        }
        let token = ShareToken::generate(self.outbox.rng()).map_err(|_| unavailable())?;
        let link = LinkRow {
            link_id,
            item_id,
            token_mac: self.outbox.keys().link_token_mac(&token),
            audience: request.audience,
            role: request.role,
            tiles_only: request.tiles_only,
            passcode_phc,
            otp_required: request.otp_required,
            expires_at: request.expires_at,
            generation: 1,
            revoked_at: None,
            token_box: self.seal(scope, link_id, 1, &token)?,
        };
        tx.backend().link_insert(scope, &link)?;
        let epoch = self.outbox.bump_epoch(tx, item_id, now)?;
        self.outbox.audit(
            tx,
            ShareAuditEvent::LinkCreate,
            Some(actor.actor_id),
            Some(item_id),
            Some(link_id.0),
            now,
        )?;
        self.outbox
            .record(tx, &receipt, &link_result(link.generation, epoch), now)?;
        Ok(CreateLinkResponse {
            link_id,
            url: Some(self.url(&token)),
            generation: link.generation,
            epoch,
        })
    }

    /// `PATCH I/links/{id}`: rotate policy or secret. The generation always rises, open
    /// challenges are consumed and sessions are revoked.
    pub fn patch(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        op_id: OperationId,
        item_id: ItemId,
        link_id: LinkId,
        request: &PatchLinkRequest,
    ) -> Result<PatchLinkResponse, DriveError> {
        let now = self.authority.now();
        if let Some(Some(passcode)) = &request.passcode {
            if !passcode_is_valid(passcode) {
                return Err(invalid());
            }
        }
        self.may_manage(tx, actor, item_id)?;

        let scope = tx.scope();
        let mut shape = Wire::new();
        shape = match request.audience {
            Some(audience) => shape.byte(1).bytes(audience.as_str().as_bytes()).byte(0),
            None => shape.byte(0),
        };
        shape = match request.role {
            Some(role) => shape.byte(1).bytes(&role.rank().to_be_bytes()),
            None => shape.byte(0),
        };
        shape = match request.expires_at {
            Some(expires_at) => shape.byte(1).u64(expires_at.secs()),
            None => shape.byte(0),
        };
        shape = match request.otp_required {
            Some(otp_required) => shape.byte(1).byte(u8::from(otp_required)),
            None => shape.byte(0),
        };
        shape = match request.tiles_only {
            Some(tiles_only) => shape.byte(1).byte(u8::from(tiles_only)),
            None => shape.byte(0),
        };
        shape = shape.byte(u8::from(request.rotate_secret));
        // The passcode goes last, so its free length cannot shift another field.
        shape = match &request.passcode {
            Some(Some(passcode)) => shape.byte(2).bytes(passcode.as_bytes()),
            Some(None) => shape.byte(1),
            None => shape.byte(0),
        };
        let shape = shape.done();
        let receipt = self.outbox.receipt(
            scope,
            op_id,
            actor.actor_id,
            "share.link.patch.v1",
            item_id.0,
            &[link_id.0.as_bytes(), &shape],
        );
        let seen = self.outbox.replay(tx, &receipt)?;
        let new_passcode = match &request.passcode {
            Some(Some(passcode)) if seen.is_none() => Some(Some(self.hash(passcode)?)),
            Some(Some(_)) => None,
            Some(None) => Some(None),
            None => None,
        };
        let new_token = if request.rotate_secret && seen.is_none() {
            Some(ShareToken::generate(self.outbox.rng()).map_err(|_| unavailable())?)
        } else {
            None
        };

        self.authority
            .guard_mutation(tx, actor, item_id, ShareAction::ManageLinks)?;
        let stored = match seen {
            Some(stored) => Some(stored),
            None => self.outbox.replay(tx, &receipt)?,
        };
        if let Some(stored) = stored {
            let (generation, epoch) = stored_link(&stored)?;
            // The rotated URL is returned again while that rotation is still current.
            let url = if request.rotate_secret {
                self.current_url(tx, item_id, link_id, Some(generation))?
            } else {
                None
            };
            return Ok(PatchLinkResponse {
                url,
                generation,
                epoch,
            });
        }
        let mut link = tx
            .backend()
            .link_get(scope, link_id, RowLock::Exclusive)?
            .filter(|link| link.item_id == item_id && link.revoked_at.is_none())
            .ok_or_else(not_found)?;
        // A change that narrows the link or replaces its secret is a revocation, kept
        // across a restore: the restored link would be wider, or open to the old secret.
        let narrows = narrows_link(&link, request, new_token.is_some());
        if let Some(audience) = request.audience {
            link.audience = audience;
        }
        if let Some(role) = request.role {
            link.role = role;
        }
        if let Some(expires_at) = request.expires_at {
            link.expires_at = expires_at;
        }
        if let Some(passcode_phc) = new_passcode {
            link.passcode_phc = passcode_phc;
        }
        if let Some(otp_required) = request.otp_required {
            link.otp_required = otp_required;
        }
        if let Some(tiles_only) = request.tiles_only {
            link.tiles_only = tiles_only;
        }
        // The box is bound to the generation, so it is sealed again on every change:
        // with the new secret when rotating, otherwise with the one it already holds.
        let token = match &new_token {
            Some(token) => token.clone(),
            None => self.unseal(scope, &link)?,
        };
        if new_token.is_some() {
            link.token_mac = self.outbox.keys().link_token_mac(&token);
        }
        self.check_policy(
            link.audience,
            link.role,
            link.tiles_only,
            link.expires_at,
            now,
        )?;
        link.generation = link.generation.checked_add(1).ok_or_else(unavailable)?;
        link.token_box = self.seal(scope, link_id, link.generation, &token)?;

        tx.backend().link_update(scope, &link)?;
        tx.backend()
            .challenges_invalidate(scope, link_id, None, now)?;
        tx.backend().sessions_revoke(scope, link_id, now)?;
        let epoch = self.outbox.bump_epoch(tx, item_id, now)?;
        if narrows {
            self.authority.ledger_revocation(
                tx,
                scope,
                AclRevocation::LinkChanged {
                    item_id,
                    link: link_id,
                },
                epoch,
            )?;
        }
        self.disconnect(tx, &link, now)?;
        self.outbox.audit(
            tx,
            ShareAuditEvent::LinkPatch,
            Some(actor.actor_id),
            Some(item_id),
            Some(link_id.0),
            now,
        )?;
        self.outbox
            .record(tx, &receipt, &link_result(link.generation, epoch), now)?;
        Ok(PatchLinkResponse {
            url: new_token.as_ref().map(|token| self.url(token)),
            generation: link.generation,
            epoch,
        })
    }

    /// `DELETE I/links/{id}`: mark revoked, raise the generation and the epoch, revoke the
    /// link's sessions and queue disconnect and purge. Nothing is released under the link
    /// after this commits. Bytes already delivered cannot be recalled.
    pub fn revoke(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        op_id: OperationId,
        item_id: ItemId,
        link_id: LinkId,
    ) -> Result<EpochResponse, DriveError> {
        let now = self.authority.now();
        self.authority
            .guard_mutation(tx, actor, item_id, ShareAction::ManageLinks)?;
        let scope = tx.scope();
        let receipt = self.outbox.receipt(
            scope,
            op_id,
            actor.actor_id,
            "share.link.revoke.v1",
            item_id.0,
            &[link_id.0.as_bytes()],
        );
        if let Some(stored) = self.outbox.replay(tx, &receipt)? {
            return stored_epoch(&stored);
        }
        let mut link = tx
            .backend()
            .link_get(scope, link_id, RowLock::Exclusive)?
            .filter(|link| link.item_id == item_id)
            .ok_or_else(not_found)?;
        if link.revoked_at.is_some() {
            return Err(not_found());
        }
        link.revoked_at = Some(now);
        link.generation = link.generation.checked_add(1).ok_or_else(unavailable)?;
        tx.backend().link_update(scope, &link)?;
        tx.backend()
            .challenges_invalidate(scope, link_id, None, now)?;
        tx.backend().sessions_revoke(scope, link_id, now)?;
        let epoch = self.outbox.bump_epoch(tx, item_id, now)?;
        // Kept across a restore: the reconcile revokes the link again.
        self.authority.ledger_revocation(
            tx,
            scope,
            AclRevocation::LinkRevoked {
                item_id,
                link: link_id,
            },
            epoch,
        )?;
        self.disconnect(tx, &link, now)?;
        self.outbox.audit(
            tx,
            ShareAuditEvent::LinkRevoke,
            Some(actor.actor_id),
            Some(item_id),
            Some(link_id.0),
            now,
        )?;
        self.outbox
            .record(tx, &receipt, &epoch_result(epoch), now)?;
        Ok(EpochResponse { epoch })
    }

    /// Queue the disconnect-and-purge message. It only accelerates cleanup: every release
    /// is already fenced by the generation on the primary.
    fn disconnect(
        &self,
        tx: &mut ScopedTx<'_>,
        link: &LinkRow,
        now: UnixTime,
    ) -> Result<(), DriveError> {
        let mut reference = link.link_id.0.as_bytes().to_vec();
        reference.extend_from_slice(&link.generation.to_be_bytes());
        self.outbox.publish(
            tx,
            TOPIC_LINK_DISCONNECT,
            reference.clone(),
            &reference,
            now,
        )
    }
}

/// How far a link audience reaches: a higher rank lets more people in.
const fn audience_rank(audience: LinkAudience) -> u8 {
    match audience {
        LinkAudience::Restricted => 0,
        LinkAudience::Workspace => 1,
        LinkAudience::Anyone => 2,
    }
}

/// Whether `request` lets fewer people do less through `link` than before, or replaces
/// its secret. Clearing a passcode or the one-time code requirement, or a later expiry,
/// only widens it.
fn narrows_link(link: &LinkRow, request: &PatchLinkRequest, rotates: bool) -> bool {
    rotates
        || matches!(request.passcode, Some(Some(_)))
        || request
            .audience
            .is_some_and(|audience| audience_rank(audience) < audience_rank(link.audience))
        || request.role.is_some_and(|role| role < link.role)
        || request
            .expires_at
            .is_some_and(|expires_at| expires_at.secs() < link.expires_at.secs())
        || request
            .otp_required
            .is_some_and(|otp| otp && !link.otp_required)
        || request
            .tiles_only
            .is_some_and(|tiles_only| tiles_only && !link.tiles_only)
}

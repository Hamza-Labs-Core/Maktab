//! Share-link management (S06-02): `POST I/links`, `PATCH I/links/{id}` and
//! `DELETE I/links/{id}`. Owner only.
//!
//! A link secret is 32 CSPRNG bytes in canonical unpadded base64url. The regional URL is
//! returned once; only the secret's keyed digest is stored. Every policy or secret change
//! raises the link generation, which invalidates its challenges and sessions, and bumps
//! the workspace epoch in the same transaction. Links never grant signing or history, and
//! Private Vault items cannot be linked.

use crate::drive::acl::{
    AclAuthority, Actor, LinkRow, RowLock, ShareOutbox, TOPIC_LINK_DISCONNECT,
};
use crate::drive::{DriveError, ScopedTx};
use maktab_crypto::share::{hash_passcode, PasscodeProfile, ShareToken};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{DriveErrorCode, ItemId};
use maktab_protocol::sharing::{
    CreateLinkRequest, CreateLinkResponse, EpochResponse, LinkAudience, LinkId, PatchLinkRequest,
    PatchLinkResponse, ShareAction, ShareRole, MAX_PASSCODE_BYTES,
};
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

/// Share-link lifecycle.
pub struct LinkService {
    authority: Arc<AclAuthority>,
    outbox: ShareOutbox,
    profile: PasscodeProfile,
    origin: String,
}

impl LinkService {
    /// `origin` is the regional origin (`https://{regional-host}`) links are minted for.
    pub fn new(
        authority: Arc<AclAuthority>,
        outbox: ShareOutbox,
        profile: PasscodeProfile,
        origin: impl Into<String>,
    ) -> Self {
        Self {
            authority,
            outbox,
            profile,
            origin: origin.into(),
        }
    }

    fn url(&self, token: &ShareToken) -> String {
        format!("{}/s/{}", self.origin, token.to_base64url().expose())
    }

    fn hash(&self, passcode: &str) -> Result<String, DriveError> {
        if passcode.is_empty() || passcode.len() > MAX_PASSCODE_BYTES {
            return Err(invalid());
        }
        hash_passcode(self.outbox.rng(), self.profile, passcode.as_bytes())
            .map_err(|_| unavailable())
    }

    /// Policy rules shared by create and patch: role within the organization cap, `anyone`
    /// and tiles-only links are Viewer, and the expiry is in the future within the cap.
    fn check_policy(&self, link: &LinkRow, now: UnixTime) -> Result<(), DriveError> {
        let policy = self.authority.policy();
        if link.role < ShareRole::Viewer
            || link.role > ShareRole::Editor
            || link.role > policy.max_link_role
            || (link.tiles_only && link.role != ShareRole::Viewer)
            || (link.audience == LinkAudience::Anyone && link.role != ShareRole::Viewer)
            || link.expires_at.secs() <= now.secs()
            || link.expires_at.secs() > now.plus(policy.max_link_ttl_secs).secs()
        {
            return Err(invalid());
        }
        if link.audience == LinkAudience::Anyone && !policy.allow_anyone_links {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        Ok(())
    }

    /// `POST I/links` -> 201 with the regional URL, once.
    pub fn create(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        item_id: ItemId,
        link_id: LinkId,
        request: &CreateLinkRequest,
    ) -> Result<CreateLinkResponse, DriveError> {
        let now = self.authority.now();
        // Hash the passcode before taking any lock: Argon2id is deliberately slow.
        let passcode_phc = request
            .passcode
            .as_deref()
            .map(|passcode| self.hash(passcode))
            .transpose()?;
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
        };
        self.check_policy(&link, now)?;

        let (item, _) =
            self.authority
                .guard_mutation(tx, actor, item_id, ShareAction::ManageLinks)?;
        if item.vault {
            // Private Vault content is excluded from direct public sharing.
            return Err(DriveError::new(DriveErrorCode::VaultBoundaryViolation));
        }
        let scope = tx.scope();
        tx.backend().link_insert(scope, &link)?;
        let epoch = self.outbox.bump_epoch(tx, item_id, now)?;
        Ok(CreateLinkResponse {
            link_id,
            url: self.url(&token),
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
        item_id: ItemId,
        link_id: LinkId,
        request: &PatchLinkRequest,
    ) -> Result<PatchLinkResponse, DriveError> {
        let now = self.authority.now();
        let new_passcode = match &request.passcode {
            Some(Some(passcode)) => Some(Some(self.hash(passcode)?)),
            Some(None) => Some(None),
            None => None,
        };
        let new_token = if request.rotate_secret {
            Some(ShareToken::generate(self.outbox.rng()).map_err(|_| unavailable())?)
        } else {
            None
        };

        self.authority
            .guard_mutation(tx, actor, item_id, ShareAction::ManageLinks)?;
        let scope = tx.scope();
        let mut link = tx
            .backend()
            .link_get(scope, link_id, RowLock::Exclusive)?
            .filter(|link| link.item_id == item_id && link.revoked_at.is_none())
            .ok_or_else(not_found)?;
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
        if let Some(token) = &new_token {
            link.token_mac = self.outbox.keys().link_token_mac(token);
        }
        self.check_policy(&link, now)?;
        link.generation = link.generation.checked_add(1).ok_or_else(unavailable)?;

        tx.backend().link_update(scope, &link)?;
        tx.backend()
            .challenges_invalidate(scope, link_id, None, now)?;
        tx.backend().sessions_revoke(scope, link_id, now)?;
        let epoch = self.outbox.bump_epoch(tx, item_id, now)?;
        self.disconnect(tx, &link, now)?;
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
        item_id: ItemId,
        link_id: LinkId,
    ) -> Result<EpochResponse, DriveError> {
        let now = self.authority.now();
        self.authority
            .guard_mutation(tx, actor, item_id, ShareAction::ManageLinks)?;
        let scope = tx.scope();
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
        self.disconnect(tx, &link, now)?;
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

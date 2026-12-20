//! Direct invitations (S06-02).
//!
//! `POST I/invites` records an invitation bound to a canonical mailbox (keyed digest for
//! lookup, AES-256-GCM box for delivery) and queues an encrypted outbox reference. The
//! leased mail worker mints the one-time 32-byte secret at delivery, stores only its keyed
//! digest and rotates it on every new send. `GET /invite/{token}` is inert: it serves a
//! static shell and touches no state, so mail scanners cannot consume an invitation.
//! Acceptance is an authenticated `POST /v1/invites/accept` with the secret in the body.
//!
//! Create, accept and cancel take the caller's `Idempotency-Key`; the receipt, and the
//! audit record of an acceptance or cancellation, commit with the change. Before any mail
//! leaves, the worker checks again that the item is live and the issuer may still share it.

use crate::drive::acl::{
    AclAuthority, AclEntryRow, AclRevocation, AclSubject, Actor, Authority, Authorizer, InviteRow,
    RowLock, ShareAuditEvent, ShareOutbox, Unwire, Wire, TOPIC_INVITE_MAIL,
};
use crate::drive::{DriveDbRole, DriveError, ScopedTx};
use crate::http::origin::with_auth_security_headers;
use crate::http::ResponseHead;
use maktab_crypto::share::ShareToken;
use maktab_crypto::{SealedBox, SecretString};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{AclEpoch, DriveErrorCode, DriveScope, ItemId};
use maktab_protocol::sharing::{
    AcceptInviteResponse, CreateInviteRequest, CreateInviteResponse, InviteId, ShareAction,
    ShareDecision, ShareRole, MAX_EMAIL_BYTES,
};
use maktab_protocol::{ActorId, HomeRegion, OperationId};
use std::sync::{Arc, Mutex};

/// The identity service's mailbox canonicalization.
pub trait MailboxCanonicalizer: Send + Sync {
    /// Canonical form of a mailbox address, or `None` when it is not a mailbox.
    fn canonicalize(&self, raw: &str) -> Option<String>;
}

/// Conservative canonicalization: trim, ASCII-lowercase, exactly one `@`, a non-empty
/// local part and a dotted domain, no whitespace or control characters.
#[derive(Clone, Copy, Debug, Default)]
pub struct BasicMailboxCanonicalizer;

impl MailboxCanonicalizer for BasicMailboxCanonicalizer {
    fn canonicalize(&self, raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_EMAIL_BYTES
            || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return None;
        }
        let (local, domain) = trimmed.split_once('@')?;
        if local.is_empty()
            || domain.contains('@')
            || !domain.contains('.')
            || domain.starts_with('.')
            || domain.ends_with('.')
        {
            return None;
        }
        Some(trimmed.to_ascii_lowercase())
    }
}

/// Regional mail delivery. Implementations must stay inside the workspace's home region.
pub trait ShareMailer: Send + Sync {
    /// Deliver an invitation secret to a mailbox.
    fn send_invite(
        &self,
        region: HomeRegion,
        mailbox: &SecretString,
        token: &SecretString,
    ) -> Result<(), DriveError>;

    /// Deliver a one-time code to a mailbox.
    fn send_code(
        &self,
        region: HomeRegion,
        mailbox: &SecretString,
        code: &SecretString,
    ) -> Result<(), DriveError>;
}

/// What an [`InMemoryMailer`] delivered.
#[derive(Clone, Eq, PartialEq)]
pub struct DeliveredMail {
    pub region: HomeRegion,
    pub mailbox: SecretString,
    pub secret: SecretString,
    pub is_code: bool,
}

/// In-memory mail double for tests.
#[derive(Default)]
pub struct InMemoryMailer {
    delivered: Mutex<Vec<DeliveredMail>>,
    fail_next: Mutex<bool>,
}

impl InMemoryMailer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Make the next delivery fail, to exercise rollback.
    pub fn fail_next(&self) {
        *self.fail_next.lock().unwrap_or_else(|e| e.into_inner()) = true;
    }

    /// Take everything delivered so far.
    pub fn take(&self) -> Vec<DeliveredMail> {
        std::mem::take(&mut *self.delivered.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn delivered_count(&self) -> usize {
        self.delivered
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    fn deliver(&self, mail: DeliveredMail) -> Result<(), DriveError> {
        let mut fail = self.fail_next.lock().unwrap_or_else(|e| e.into_inner());
        if *fail {
            *fail = false;
            return Err(DriveError::new(DriveErrorCode::Unavailable));
        }
        self.delivered
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(mail);
        Ok(())
    }
}

impl ShareMailer for InMemoryMailer {
    fn send_invite(
        &self,
        region: HomeRegion,
        mailbox: &SecretString,
        token: &SecretString,
    ) -> Result<(), DriveError> {
        self.deliver(DeliveredMail {
            region,
            mailbox: mailbox.clone(),
            secret: token.clone(),
            is_code: false,
        })
    }

    fn send_code(
        &self,
        region: HomeRegion,
        mailbox: &SecretString,
        code: &SecretString,
    ) -> Result<(), DriveError> {
        self.deliver(DeliveredMail {
            region,
            mailbox: mailbox.clone(),
            secret: code.clone(),
            is_code: true,
        })
    }
}

/// Where the locator found an invitation. Carries routing only, never authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InviteLocation {
    pub scope: DriveScope,
    pub invite_id: InviteId,
}

/// A signed-in caller with the mailbox the identity service verified for the session.
#[derive(Clone)]
pub struct VerifiedIdentity {
    pub actor: Actor,
    pub mailbox: SecretString,
}

/// Inert response for `GET /invite/{token}` and `GET /s/{token}`: a static shell with no
/// caching, no referrer and no third-party assets. Building it reads and writes nothing.
pub fn inert_shell_response() -> ResponseHead {
    with_auth_security_headers(ResponseHead::new(200))
        .with_header("content-type", "text/html; charset=utf-8")
        .with_header("x-robots-tag", "noindex, nofollow")
        .with_header("x-content-type-options", "nosniff")
}

fn unavailable() -> DriveError {
    DriveError::new(DriveErrorCode::Unavailable)
}

fn not_found() -> DriveError {
    DriveError::new(DriveErrorCode::NotFound)
}

fn invite_context(scope: DriveScope, invite_id: InviteId) -> [[u8; 16]; 3] {
    [
        *scope.tenant_id.0.as_bytes(),
        *scope.workspace_id.0.as_bytes(),
        *invite_id.0.as_bytes(),
    ]
}

/// Invitation lifecycle.
pub struct InviteService {
    authority: Arc<AclAuthority>,
    outbox: ShareOutbox,
    mailer: Arc<dyn ShareMailer>,
    canon: Arc<dyn MailboxCanonicalizer>,
}

impl InviteService {
    pub fn new(
        authority: Arc<AclAuthority>,
        outbox: ShareOutbox,
        mailer: Arc<dyn ShareMailer>,
        canon: Arc<dyn MailboxCanonicalizer>,
    ) -> Self {
        Self {
            authority,
            outbox,
            mailer,
            canon,
        }
    }

    fn emit(scope: DriveScope, item_id: Option<ItemId>, decision: ShareDecision, epoch: u64) {
        match item_id {
            Some(item_id) => tracing::info!(
                name: "invite.accept",
                tenant_id = scope.tenant_id.0.as_u128(),
                workspace_id = scope.workspace_id.0.as_u128(),
                doc_id = item_id.0.as_u128(),
                region = scope.region.as_str(),
                decision = decision.as_str(),
                epoch = epoch,
                channel = "api",
            ),
            None => tracing::info!(
                name: "invite.accept",
                tenant_id = scope.tenant_id.0.as_u128(),
                workspace_id = scope.workspace_id.0.as_u128(),
                region = scope.region.as_str(),
                decision = decision.as_str(),
                epoch = epoch,
                channel = "api",
            ),
        }
    }

    /// `POST I/invites {email, role, signer, expiry}` -> 202. Owner only.
    ///
    /// Stores the mailbox digest and box, a placeholder secret digest nobody holds, and an
    /// encrypted outbox reference for the mail worker. No secret exists until delivery.
    pub fn create(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        op_id: OperationId,
        item_id: ItemId,
        invite_id: InviteId,
        request: &CreateInviteRequest,
    ) -> Result<CreateInviteResponse, DriveError> {
        let invalid = || DriveError::new(DriveErrorCode::InvalidInput);
        let now = self.authority.now();
        let policy = *self.authority.policy();
        if !request.role.is_grantable() || (request.role == ShareRole::None && !request.signer) {
            return Err(invalid());
        }
        if request.expires_at.secs() <= now.secs()
            || request.expires_at.secs() > now.plus(policy.max_invite_ttl_secs).secs()
        {
            return Err(invalid());
        }
        let mailbox = self
            .canon
            .canonicalize(&request.email)
            .ok_or_else(invalid)?;

        self.authority
            .guard_mutation(tx, actor, item_id, ShareAction::ManageAccess)?;
        let scope = tx.scope();
        let receipt = self.outbox.receipt(
            scope,
            op_id,
            actor.actor_id,
            "share.invite.create.v1",
            item_id.0,
            &[
                invite_id.0.as_bytes(),
                &request.role.rank().to_be_bytes(),
                &[u8::from(request.signer)],
                &request.expires_at.secs().to_be_bytes(),
                mailbox.as_bytes(),
            ],
        );
        if let Some(stored) = self.outbox.replay(tx, &receipt)? {
            let mut wire = Unwire::new(&stored);
            let expires_at = UnixTime(wire.u64()?);
            wire.finish()?;
            return Ok(CreateInviteResponse {
                invite_id,
                expires_at,
            });
        }
        let keys = self.outbox.keys();
        let context = invite_context(scope, invite_id);
        let sealed = keys
            .seal_mailbox(
                self.outbox.rng(),
                &[&context[0], &context[1], &context[2]],
                &mailbox,
            )
            .map_err(|_| unavailable())?;
        let placeholder = ShareToken::generate(self.outbox.rng()).map_err(|_| unavailable())?;
        tx.backend().invite_insert(
            scope,
            &InviteRow {
                invite_id,
                item_id,
                issuer_id: actor.actor_id,
                email_mac: keys.mailbox_mac(scope.tenant_id.0, &mailbox),
                email_cipher: sealed.as_bytes().to_vec(),
                token_mac: keys.invite_token_mac(&placeholder),
                role: request.role,
                signer: request.signer,
                expires_at: request.expires_at,
                accepted_by: None,
                revoked_at: None,
            },
        )?;
        let reference = invite_id.0.as_bytes().to_vec();
        self.outbox
            .publish(tx, TOPIC_INVITE_MAIL, reference.clone(), &reference, now)?;
        self.outbox.record(
            tx,
            &receipt,
            &Wire::new().u64(request.expires_at.secs()).done(),
            now,
        )?;
        Ok(CreateInviteResponse {
            invite_id,
            expires_at: request.expires_at,
        })
    }

    /// Whether `issuer` may still manage access on the live item.
    fn issuer_may_share(&self, tx: &mut ScopedTx<'_>, issuer: ActorId, item_id: ItemId) -> bool {
        self.authority
            .resolve(tx, &Actor::bound(issuer), item_id)
            .is_ok_and(|effective| {
                crate::drive::acl::decide(
                    &Authority::Account { item_id, effective },
                    ShareAction::ManageAccess,
                    self.authority.policy(),
                )
                .is_ok()
            })
    }

    /// Mail worker step: mint a fresh one-time secret, store only its digest (replacing
    /// any earlier one) and deliver it. A failed delivery rolls the rotation back with the
    /// caller's transaction. Returns `false`, and mails nothing, when the invitation is no
    /// longer pending, its item is no longer live or its issuer may no longer share it.
    pub fn deliver(&self, tx: &mut ScopedTx<'_>, invite_id: InviteId) -> Result<bool, DriveError> {
        if tx.role() != DriveDbRole::App {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();
        let now = self.authority.now();
        let Some(invite) = tx
            .backend()
            .invite_get(scope, invite_id, RowLock::Exclusive)?
        else {
            return Ok(false);
        };
        if invite.accepted_by.is_some()
            || invite.revoked_at.is_some()
            || now.secs() >= invite.expires_at.secs()
        {
            return Ok(false);
        }
        // Checked again here, after the outbox delay: trashing the item or removing the
        // issuer in the meantime stops the mail.
        if !tx.backend().is_item_live(scope, invite.item_id)?
            || !self.issuer_may_share(tx, invite.issuer_id, invite.item_id)
        {
            return Ok(false);
        }
        let keys = self.outbox.keys();
        let context = invite_context(scope, invite_id);
        let mailbox = keys
            .open_mailbox(
                &[&context[0], &context[1], &context[2]],
                &SealedBox::from_bytes(invite.email_cipher),
            )
            .map_err(|_| unavailable())?;
        let token = ShareToken::generate(self.outbox.rng()).map_err(|_| unavailable())?;
        tx.backend()
            .invite_set_token(scope, invite_id, &keys.invite_token_mac(&token))?;
        self.mailer
            .send_invite(scope.region, &mailbox, &token.to_base64url())?;
        Ok(true)
    }

    /// `POST /v1/invites/accept`: the secret arrives in the body of an authenticated
    /// request, routed by the locator.
    ///
    /// Under the workspace and invitation locks: the secret digest matches in constant
    /// time, the invitation is unused, unrevoked and unexpired, the caller's verified
    /// mailbox is the invited one, the item is live and the issuer may still manage its
    /// access. Then the direct grant is upserted without lowering an existing one, the
    /// acceptance is recorded and the epoch is bumped, atomically. Every refusal is the
    /// same 404.
    pub fn accept(
        &self,
        tx: &mut ScopedTx<'_>,
        op_id: OperationId,
        location: InviteLocation,
        identity: &VerifiedIdentity,
        token: &ShareToken,
    ) -> Result<AcceptInviteResponse, DriveError> {
        let scope = tx.scope();
        if tx.role() != DriveDbRole::App || location.scope != scope {
            return Err(not_found());
        }
        let refuse = |item_id: Option<ItemId>, decision: ShareDecision| {
            Self::emit(scope, item_id, decision, 0);
            not_found()
        };
        let now = self.authority.now();
        let keys = self.outbox.keys();

        tx.backend().lock_workspace(scope)?;
        let Some(invite) =
            tx.backend()
                .invite_get(scope, location.invite_id, RowLock::Exclusive)?
        else {
            return Err(refuse(None, ShareDecision::Invalid));
        };
        let item_id = invite.item_id;
        let token_mac = keys.invite_token_mac(token);
        if token_mac != invite.token_mac {
            return Err(refuse(Some(item_id), ShareDecision::Invalid));
        }
        let mailbox_matches = identity.actor.tenant_bound
            && self
                .canon
                .canonicalize(identity.mailbox.expose())
                .is_some_and(|mailbox| {
                    keys.mailbox_mac(scope.tenant_id.0, &mailbox) == invite.email_mac
                });
        if !mailbox_matches {
            return Err(refuse(Some(item_id), ShareDecision::IdentityMismatch));
        }
        // The caller is the invited identity holding the current secret. A retry of the
        // request that accepted gets the stored result, not "already used".
        let receipt = self.outbox.receipt(
            scope,
            op_id,
            identity.actor.actor_id,
            "share.invite.accept.v1",
            invite.invite_id.0,
            &[token_mac.as_bytes()],
        );
        if let Some(stored) = self.outbox.replay(tx, &receipt)? {
            // The stored result describes a grant. If the owner removed it since, a
            // replay must not report it as held.
            if !tx.backend().acl_entry_exists(
                scope,
                item_id,
                AclSubject::User(identity.actor.actor_id),
            )? {
                return Err(refuse(Some(item_id), ShareDecision::Revoked));
            }
            let mut wire = Unwire::new(&stored);
            let role = ShareRole::from_rank(i16::from_be_bytes([wire.byte()?, wire.byte()?]))
                .ok_or_else(unavailable)?;
            let signer = wire.byte()? != 0;
            let epoch = AclEpoch(wire.i64()?);
            wire.finish()?;
            return Ok(AcceptInviteResponse {
                item_id,
                role,
                signer,
                epoch,
            });
        }
        if invite.revoked_at.is_some() {
            return Err(refuse(Some(item_id), ShareDecision::Revoked));
        }
        if invite.accepted_by.is_some() {
            return Err(refuse(Some(item_id), ShareDecision::AlreadyUsed));
        }
        if now.secs() >= invite.expires_at.secs() {
            return Err(refuse(Some(item_id), ShareDecision::Expired));
        }

        if tx
            .backend()
            .lock_items_sorted(scope, &[item_id])?
            .is_empty()
        {
            return Err(refuse(Some(item_id), ShareDecision::Hidden));
        }
        // The issuer must still be able to manage access on the live item.
        if !self.issuer_may_share(tx, invite.issuer_id, item_id) {
            return Err(refuse(Some(item_id), ShareDecision::IssuerRevoked));
        }

        let acceptor = identity.actor.actor_id;
        match tx.backend().acl_member(scope, acceptor)? {
            None => tx.backend().acl_insert_guest(scope, acceptor)?,
            Some(member) if member.is_current(now) => {}
            Some(_) => return Err(refuse(Some(item_id), ShareDecision::Hidden)),
        }
        tx.backend().acl_upsert_entry(
            scope,
            &AclEntryRow {
                item_id,
                subject: AclSubject::User(acceptor),
                role: invite.role,
                signer: invite.signer,
            },
            true,
        )?;
        tx.backend()
            .invite_mark_accepted(scope, invite.invite_id, acceptor)?;
        let epoch = self.outbox.bump_epoch(tx, item_id, now)?;

        // Report what the acceptor now holds on the item, which may exceed the invitation.
        let held = self
            .authority
            .resolve(tx, &identity.actor, item_id)
            .map_err(|_| unavailable())?;
        self.outbox.audit(
            tx,
            ShareAuditEvent::InviteAccept,
            Some(acceptor),
            Some(item_id),
            Some(invite.invite_id.0),
            now,
        )?;
        self.outbox.record(
            tx,
            &receipt,
            &Wire::new()
                .bytes(&held.role.rank().to_be_bytes())
                .byte(u8::from(held.signer))
                .i64(epoch.0)
                .done(),
            now,
        )?;
        Self::emit(
            scope,
            Some(item_id),
            ShareDecision::Accepted,
            u64::try_from(epoch.0).unwrap_or(0),
        );
        Ok(AcceptInviteResponse {
            item_id,
            role: held.role,
            signer: held.signer,
            epoch,
        })
    }

    /// `DELETE I/invites/{id}`: owner only, pending invitations only. Access already
    /// accepted is removed through the ACL, not here.
    pub fn cancel(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        op_id: OperationId,
        item_id: ItemId,
        invite_id: InviteId,
    ) -> Result<(), DriveError> {
        let (_, effective) =
            self.authority
                .guard_mutation(tx, actor, item_id, ShareAction::ManageAccess)?;
        let scope = tx.scope();
        let receipt = self.outbox.receipt(
            scope,
            op_id,
            actor.actor_id,
            "share.invite.cancel.v1",
            item_id.0,
            &[invite_id.0.as_bytes()],
        );
        if self.outbox.replay(tx, &receipt)?.is_some() {
            return Ok(());
        }
        let now = self.authority.now();
        let invite = tx
            .backend()
            .invite_get(scope, invite_id, RowLock::Exclusive)?
            .filter(|invite| invite.item_id == item_id)
            .ok_or_else(not_found)?;
        if invite.accepted_by.is_some() {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        }
        if invite.revoked_at.is_none() {
            tx.backend().invite_mark_revoked(scope, invite_id, now)?;
            // Kept across a restore: the emailed secret would work again.
            self.authority.ledger_revocation(
                tx,
                scope,
                AclRevocation::InviteCancelled {
                    item_id,
                    invite: invite_id,
                },
                effective.epoch,
            )?;
            self.outbox.audit(
                tx,
                ShareAuditEvent::InviteCancel,
                Some(actor.actor_id),
                Some(item_id),
                Some(invite_id.0),
                now,
            )?;
        }
        self.outbox.record(tx, &receipt, &[], now)
    }
}

/// Seconds an invitation may still be accepted, for client countdowns.
pub fn invite_seconds_left(expires_at: UnixTime, now: UnixTime) -> u64 {
    expires_at.secs().saturating_sub(now.secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizer_lowercases_and_rejects_non_mailboxes() {
        let canon = BasicMailboxCanonicalizer;
        assert_eq!(
            canon.canonicalize("  Reviewer@Example.TEST "),
            Some(String::from("reviewer@example.test"))
        );
        assert_eq!(
            canon.canonicalize("مراجع@example.test"),
            Some(String::from("مراجع@example.test"))
        );
        for bad in [
            "",
            "   ",
            "no-at-sign",
            "@example.test",
            "a@b",
            "a@@example.test",
            "a@.example.test",
            "a@example.test.",
            "a b@example.test",
            "a@exam\nple.test",
        ] {
            assert_eq!(canon.canonicalize(bad), None, "{bad:?}");
        }
        let long = format!("{}@example.test", "a".repeat(MAX_EMAIL_BYTES));
        assert_eq!(canon.canonicalize(&long), None);
    }

    #[test]
    fn inert_shell_is_uncached_referrerless_and_self_contained() {
        let head = inert_shell_response();
        assert_eq!(head.status, 200);
        assert_eq!(head.get("cache-control"), Some("private, no-store"));
        assert_eq!(head.get("referrer-policy"), Some("no-referrer"));
        assert!(head
            .get("content-security-policy")
            .is_some_and(|csp| csp.contains("default-src 'self'")));
        assert_eq!(head.get("set-cookie"), None);
        assert_eq!(head.get("location"), None);
    }

    #[test]
    fn in_memory_mailer_records_and_can_fail_once() {
        let mailer = InMemoryMailer::new();
        let mailbox = SecretString::new("reviewer@example.test");
        let secret = SecretString::new("12345678");
        mailer.fail_next();
        assert!(mailer
            .send_code(HomeRegion::MeKsa, &mailbox, &secret)
            .is_err());
        assert_eq!(mailer.delivered_count(), 0);
        mailer
            .send_code(HomeRegion::MeKsa, &mailbox, &secret)
            .unwrap();
        mailer
            .send_invite(HomeRegion::MeKsa, &mailbox, &secret)
            .unwrap();
        let delivered = mailer.take();
        assert_eq!(delivered.len(), 2);
        assert!(delivered[0].is_code);
        assert!(!delivered[1].is_code);
        assert!(delivered[0].region == HomeRegion::MeKsa);
        assert_eq!(mailer.delivered_count(), 0);
        assert_eq!(invite_seconds_left(UnixTime(10), UnixTime(4)), 6);
        assert_eq!(invite_seconds_left(UnixTime(10), UnixTime(40)), 0);
    }
}

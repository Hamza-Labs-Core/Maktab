//! Regional guest boundary. Context identity and assurance come from the
//! recipient challenge, never from a browser-supplied identity or role.
use super::*;
use maktab_crypto::secret::{RegionalKey, SecretString};
pub struct Post<'a> {
    pub origin: &'a str,
    pub csrf: &'a [u8],
    pub expected_csrf: &'a SecretBytes,
}
impl Post<'_> {
    fn check(&self, origin: &str) -> Result<(), Error> {
        if !origin.starts_with("https://")
            || self.origin != origin
            || self.expected_csrf.len() < 32
            || !constant_time_eq(self.csrf, self.expected_csrf.expose())
        {
            return Err(Error::Forbidden);
        }
        Ok(())
    }
}
/// Issued by the regional dispatcher. Store only the MAC in sign_grant.
pub struct Grant {
    slot: Uuid,
    generation: u64,
    scope: Scope,
    digest: Hash,
    expires: u64,
}
impl Grant {
    pub fn issue(e: &Envelope, slot: Uuid, key: &RegionalKey, now: u64) -> Result<Self, Error> {
        let token = e.invitation(slot).ok_or(Error::Forbidden)?;
        if key.region() != e.scope().region || now >= e.draft.expires {
            return Err(Error::Forbidden);
        }
        let generation = e.progress[e.index(slot)?].generation;
        let expires = e.draft.expires.min(now.saturating_add(86400));
        let binding = audit::canonical(&(e.scope(), slot, generation, expires));
        Ok(Self {
            slot,
            generation,
            scope: e.scope(),
            expires,
            digest: *key
                .mac(&[b"sign-grant-v1", &binding, token.expose()])
                .as_bytes(),
        })
    }
}
pub struct GuestHost<'a> {
    pub origin: &'a str,
    pub key: &'a RegionalKey,
    pub random: &'a dyn SecureRandom,
    pub verifier: &'a dyn Verifier,
}
pub struct Session {
    context: Context,
    slot: Uuid,
    generation: u64,
    until: u64,
}
impl GuestHost<'_> {
    /// Hold the parent lock through this call. Rechecking the live invitation
    /// before apply prevents an idempotent Open retry minting another session.
    pub fn redeem(
        &self,
        e: &mut Envelope,
        mut c: Context,
        post: Post<'_>,
        grant: &Grant,
        token: SecretBytes,
        now: u64,
    ) -> Result<Session, Error> {
        post.check(self.origin)?;
        let binding = audit::canonical(&(grant.scope, grant.slot, grant.generation, grant.expires));
        if grant.scope != e.scope()
            || grant.scope.region != self.key.region()
            || now >= grant.expires
            || e.invitation(grant.slot).is_none()
            || e.progress[e.index(grant.slot)?].generation != grant.generation
            || !constant_time_eq(
                self.key
                    .mac(&[b"sign-grant-v1", &binding, token.expose()])
                    .as_bytes(),
                &grant.digest,
            )
        {
            return Err(Error::Forbidden);
        }
        c.sender = false;
        c.worker = false;
        let bytes = self.random.generate(16).map_err(|_| Error::Entropy)?;
        c.session = Uuid::from_slice(&bytes).map_err(|_| Error::Entropy)?;
        e.apply(
            c,
            Action::Open(grant.slot, token),
            || now,
            self.random,
            self.verifier,
        )?;
        Ok(Session {
            context: c,
            slot: grant.slot,
            generation: grant.generation,
            until: (now + 900).min(e.draft.expires),
        })
    }
}
impl Session {
    pub fn cookie(&self) -> SecretString {
        SecretString::new(format!(
            "__Host-maktab_session={}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=900",
            self.context.session.simple()
        ))
    }
    /// Resolve the host-only cookie against this server-side session first.
    pub fn context(
        &self,
        e: &Envelope,
        now: u64,
        key: Uuid,
        expected: u64,
    ) -> Result<Context, Error> {
        if now >= self.until
            || self.context.scope != e.scope()
            || e.progress[e.index(self.slot)?].session != Some(self.context.session)
        {
            return Err(Error::Forbidden);
        }
        Ok(Context {
            key,
            expected,
            ..self.context
        })
    }
    /// The signing session is retired on completion. Only release the two
    /// published artifacts to the original participant within its lifetime.
    pub fn downloads(&self, e: &Envelope, now: u64) -> Option<(Hash, Hash)> {
        let i = e.index(self.slot).ok()?;
        if now >= self.until
            || e.state != State::Completed
            || e.progress[i].generation != self.generation
            || !e.progress[i].done
            || e.draft.slots[i].identity != self.context.actor
        {
            return None;
        }
        e.download(self.context)
    }
    /// MFA is independently verified against the operation by the adapter.
    pub fn submit(
        &self,
        host: &GuestHost<'_>,
        e: &mut Envelope,
        post: Post<'_>,
        command: Submission,
        now: u64,
    ) -> Result<Receipt, Error> {
        post.check(host.origin)?;
        if !command.confirmed || !command.online {
            return Err(Error::Forbidden);
        }
        let c = self.context(e, now, command.key, command.expected)?;
        match command.decision {
            Decision::Consent(data) if command.independent_mfa => {
                let i = e.index(self.slot)?;
                if e.progress[i].preview != Some(data) {
                    return Err(Error::Stale);
                }
                // Consent and lease acquisition are one transaction. A busy
                // writer leaves no half-consented guest behind.
                let mut next = e.clone();
                let digest = sha256(&audit::canonical(&("guest-consent-v1", c.key)));
                let consent_key = Uuid::from_slice(&digest[..16]).map_err(|_| Error::Invalid)?;
                next.apply(
                    Context {
                        key: consent_key,
                        ..c
                    },
                    Action::Consent(self.slot, data),
                    || now,
                    host.random,
                    host.verifier,
                )?;
                let action = if next.draft.slots[i].role == Role::Approve {
                    Action::Approve(self.slot)
                } else {
                    Action::Claim(self.slot)
                };
                let result = next.apply(
                    Context {
                        expected: next.version(),
                        ..c
                    },
                    action,
                    || now,
                    host.random,
                    host.verifier,
                )?;
                *e = next;
                Ok(result)
            }
            Decision::Decline => e.apply(
                c,
                Action::Decline(self.slot),
                || now,
                host.random,
                host.verifier,
            ),
            _ => Err(Error::Forbidden),
        }
    }
}
pub enum Decision {
    Consent(Consent),
    Decline,
}
pub struct Submission {
    pub key: Uuid,
    pub expected: u64,
    pub confirmed: bool,
    pub online: bool,
    pub independent_mfa: bool,
    pub decision: Decision,
}

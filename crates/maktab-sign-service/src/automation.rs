//! The caller locks the regional parent and persists changes with its outbox.
use crate::{webhooks::host, Action, Context, Draft, Envelope, Error, Hash, Policy, Verifier};
use maktab_crypto::{
    secret::{constant_time_eq, sha256, SecretBytes},
    SecureRandom,
};
use maktab_protocol::sign::{
    automation::{Dispatch, Embedded, Preview},
    fields::Field,
};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Manifest {
    pub source: Uuid,
    pub draft: Draft,
    pub pages: Vec<Uuid>,
    pub fields: Vec<Field>,
    pub en: String,
    pub ar: String,
}
pub struct Published {
    manifest: Manifest,
    policy: Policy,
    pub digest: Hash,
}
impl Manifest {
    pub fn publish(&self, c: Context, revision: u64, policy: Policy) -> Result<Published, Error> {
        if c.expected != revision {
            return Err(Error::Stale);
        }
        if self.source.is_nil()
            || self.pages.is_empty()
            || self.en.trim().is_empty()
            || self.ar.trim().is_empty()
        {
            return Err(Error::Invalid);
        }
        let mut e = Envelope::new(self.draft.clone(), policy)?;
        e.replace_fields(
            Context { expected: 0, ..c },
            &self.pages,
            self.fields.clone(),
            false,
        )?;
        Ok(Published {
            manifest: self.clone(),
            policy,
            digest: sha256(&crate::audit::canonical(&(self, revision, policy))),
        })
    }
}
pub struct Instance<'a> {
    pub actor: Context,
    pub roles: &'a BTreeMap<Uuid, Uuid>,
    pub source_hash: Hash,
    pub pages: &'a [Uuid],
    pub now: u64,
}
impl Published {
    pub fn send(
        &self,
        input: Instance<'_>,
        rng: &dyn SecureRandom,
        verifier: &dyn Verifier,
    ) -> Result<Envelope, Error> {
        let m = &self.manifest;
        let mut draft = m.draft.clone();
        let c = input.actor;
        if draft.scope.workspace != c.scope.workspace
            || draft.scope.tenant != c.scope.tenant
            || draft.scope.region != c.scope.region
            || draft.scope.envelope == c.scope.envelope
            || draft.original != input.source_hash
            || m.pages != input.pages
            || input.roles.len() != draft.slots.len()
            || draft.expires <= input.now
        {
            return Err(Error::Stale);
        }
        draft.scope = c.scope;
        for slot in &mut draft.slots {
            slot.identity = *input.roles.get(&slot.id).ok_or(Error::Invalid)?;
        }
        let mut e = Envelope::new(draft, self.policy)?;
        let version = e.replace_fields(
            Context { expected: 0, ..c },
            input.pages,
            m.fields.clone(),
            false,
        )?;
        e.apply(
            Context {
                expected: e.version(),
                ..c
            },
            Action::SendPlan(version),
            || input.now,
            rng,
            verifier,
        )?;
        Ok(e)
    }
}
/// Digest includes the raw upload digest, immutable template and policy, and exact role mapping.
pub fn preview_digest(
    source: Hash,
    version: Hash,
    policy: Hash,
    map: &BTreeMap<String, String>,
) -> Hash {
    sha256(&crate::audit::canonical(&(
        "sign.preview.v1",
        source,
        version,
        policy,
        map,
    )))
}
pub fn selection(preview: &Preview, request: &Dispatch) -> Result<Hash, Error> {
    let rows: BTreeSet<_> = request.rows.iter().copied().collect();
    if preview.preview_sha != request.preview_sha
        || rows.is_empty()
        || rows.len() != request.rows.len()
        || preview
            .rows
            .iter()
            .filter(|r| r.error.is_none() && rows.contains(&r.row))
            .count()
            != rows.len()
    {
        return Err(Error::Conflict);
    }
    Ok(sha256(&crate::audit::canonical(&(
        preview.job,
        preview.preview_sha,
        rows,
    ))))
}
pub fn command(job: Uuid, row: u32) -> Uuid {
    let hash = sha256(&crate::audit::canonical(&("sign.bulk.v1", job, row)));
    Uuid::from_slice(&hash[..16]).expect("16 bytes")
}
/// Verified by the integration and recipient adapters, never deserialized.
pub struct Grant {
    pub scoped: bool,
    pub binding: Embedded,
    pub audience: Uuid,
}
pub struct Launch {
    digest: Hash,
    binding: Embedded,
    audience: Uuid,
    issued: u64,
    used: bool,
}
impl Grant {
    pub fn issue(
        self,
        request: Embedded,
        now: u64,
        rng: &dyn SecureRandom,
    ) -> Result<(Launch, SecretBytes), Error> {
        if !self.scoped
            || self.audience.is_nil()
            || request.envelope.is_nil()
            || request.slot.is_nil()
            || request.nonce.is_nil()
            || host(&request.origin).is_none()
            || request.origin != self.binding.origin
            || request.envelope != self.binding.envelope
            || request.slot != self.binding.slot
            || request.nonce != self.binding.nonce
        {
            return Err(Error::Forbidden);
        }
        let code = SecretBytes::random(rng, 32).map_err(|_| Error::Entropy)?;
        Ok((
            Launch {
                digest: sha256(code.expose()),
                binding: request,
                audience: self.audience,
                issued: now,
                used: false,
            },
            code,
        ))
    }
}
impl Launch {
    pub fn csp(&self) -> String {
        format!(
            "default-src 'none'; frame-ancestors {}; base-uri 'none'",
            self.binding.origin
        )
    }
    pub fn redeem(
        &mut self,
        code: &SecretBytes,
        origin: &str,
        nonce: Uuid,
        audience: Uuid,
        now: u64,
    ) -> Result<(Uuid, Uuid), Error> {
        if self.used
            || now < self.issued
            || now - self.issued >= 60
            || self.binding.origin != origin
            || nonce != self.binding.nonce
            || self.audience != audience
            || !constant_time_eq(&self.digest, &sha256(code.expose()))
        {
            return Err(Error::Forbidden);
        }
        self.used = true;
        Ok((self.binding.envelope, self.binding.slot))
    }
}

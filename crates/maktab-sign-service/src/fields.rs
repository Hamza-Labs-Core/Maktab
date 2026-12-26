//! Commands run under the same regional envelope lock as SendPlan.
use super::*;
use maktab_protocol::sign::fields::{evaluate, validate, Answers, Field, Kind as FieldKind, Value};
#[derive(Clone, Default)]
pub(crate) struct Studio {
    pub version: u64,
    pub plan: Vec<Field>,
    edits: HashMap<Uuid, (Hash, u64)>,
}
/// Trusted adapter resolves scanned attachments and processor confirmations
/// against this exact envelope, role, field, amount and currency.
pub trait Renderer {
    fn settled(&self, scope: Scope, field: &Field) -> Option<Hash>;
    /// Persist the encrypted manifest and render the exact document with terms.
    fn render(
        &self,
        scope: Scope,
        consent: Consent,
        plan: &[Field],
        values: &Answers,
    ) -> Result<Hash, Error>;
}
impl Envelope {
    /// Pages come from the authoritative source layout. Context.expected is
    /// If-Match for the field collection (zero before the first edit).
    pub fn replace_fields(
        &mut self,
        c: Context,
        pages: &[Uuid],
        plan: Vec<Field>,
        advanced: bool,
    ) -> Result<u64, Error> {
        if c.scope != self.scope() || !self.owner(c) || c.key.is_nil() || c.session.is_nil() {
            return Err(Error::Forbidden);
        }
        let digest = sha256(&audit::canonical(&(c.expected, &plan)));
        if let Some((body, v)) = self.studio.edits.get(&c.key) {
            return if body == &digest {
                Ok(*v)
            } else {
                Err(Error::Conflict)
            };
        }
        if self.state != State::Draft || self.studio.version != c.expected {
            return Err(Error::Stale);
        }
        let roles: Vec<_> = self
            .draft
            .slots
            .iter()
            .filter(|s| s.role != Role::Copy)
            .map(|s| s.id)
            .collect();
        let result = validate(&plan, pages, &roles, advanced);
        tracing::info!(name:"studio.validate",version=c.expected,outcome=if result.is_ok(){"ok"}else{"rejected"});
        result.map_err(|_| Error::Invalid)?;
        self.studio.version += 1;
        self.studio.plan = plan;
        self.studio
            .edits
            .insert(c.key, (digest, self.studio.version));
        Ok(self.studio.version)
    }
    pub fn review_fields(&self, c: Context, slot: Uuid, now: u64) -> Result<Vec<Field>, Error> {
        let i = self.index(slot)?;
        let p = &self.progress[i];
        let s = self.draft.slots[i];
        if c.scope != self.scope()
            || c.actor != s.identity
            || c.assurance < s.assurance
            || p.session != Some(c.session)
            || now >= p.session_until
            || self.state != State::Delivered
            || p.done
        {
            return Err(Error::Forbidden);
        }
        Ok(self
            .studio
            .plan
            .iter()
            .filter(|f| f.role == slot)
            .cloned()
            .collect())
    }
    pub fn freeze(
        &mut self,
        c: Context,
        slot: Uuid,
        locale: Locale,
        input: &Answers,
        now: u64,
        renderer: &dyn Renderer,
    ) -> Result<Consent, Error> {
        let plan = self.review_fields(c, slot, now)?;
        let i = self.index(slot)?;
        if c.expected != self.version() || self.progress[i].consent.is_some() {
            return Err(Error::Stale);
        }
        self.progress[i].preview = None;
        let first = evaluate(&plan, slot, input, &Answers::new()).map_err(|_| Error::Invalid)?;
        let mut managed = Answers::new();
        for f in &plan {
            if !first.visible.contains(&f.id) {
                continue;
            }
            let v = match f.kind {
                FieldKind::DateSigned => Value::Date(now),
                FieldKind::Payment { minor, currency } => Value::Verified(self.capture(
                    i,
                    crate::integrations::Fee {
                        field: f.id,
                        minor,
                        currency,
                    },
                )?),
                FieldKind::Attachment => {
                    Value::Verified(renderer.settled(c.scope, f).ok_or(Error::Verification)?)
                }
                _ => continue,
            };
            managed.insert(f.id, v);
        }
        let review = evaluate(&plan, slot, input, &managed).map_err(|_| Error::Invalid)?;
        tracing::info!(name:"field.evaluate",rule_count=plan.iter().map(|f|u64::from(f.visible_if.is_some())+u64::from(f.required_if.is_some())).sum::<u64>(),outcome=if review.missing.is_empty(){"ok"}else{"rejected"});
        if !review.missing.is_empty() {
            return Err(Error::Invalid);
        }
        let mut consent = Consent {
            locale,
            version: self.draft.terms_version,
            terms: self.draft.terms,
            reviewed: self.head,
            fields: sha256(&audit::canonical(&(
                "fields-v1",
                c.scope,
                slot,
                self.studio.version,
                &plan,
                &review.values,
            ))),
            evidence: self.witness_digest(slot),
        };
        let preview = renderer.render(c.scope, consent, &plan, &review.values)?;
        if preview == [0; 32] {
            return Err(Error::Verification);
        }
        consent.fields = sha256(&audit::canonical(&(
            consent.fields,
            preview,
            c.session,
            self.progress[i].generation,
        )));
        self.progress[i].preview = Some(consent);
        tracing::info!(name:"preview.freeze",version=self.studio.version,outcome="ok");
        Ok(consent)
    }
}

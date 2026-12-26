//! Regional host supplies approved routes and authenticated provider results
//! under the same transaction lock as Envelope::apply. No raw provider data.
use super::*;
use maktab_protocol::sign::integration::*;
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Purpose {
    Delivery(Channel),
    Idv,
    Payment,
    Telemetry,
}
/// Domestic approval covers routing, capture, storage, support and telemetry.
#[derive(Clone, Copy)]
pub struct Route {
    pub scope: Scope,
    pub adapter: Uuid,
    pub merchant: Uuid,
    pub purpose: Purpose,
    pub enabled: bool,
    pub domestic: bool,
}
impl Route {
    pub fn permits(self, scope: Scope, purpose: Purpose) -> bool {
        self.enabled
            && self.scope == scope
            && self.purpose == purpose
            && !self.adapter.is_nil()
            && !self.merchant.is_nil()
            && (self.domestic || !matches!(scope.region, HomeRegion::MeKsa | HomeRegion::Ae))
    }
}
#[derive(Clone, Copy)]
pub struct Permission {
    pub consented: bool,
    pub destination: bool,
    pub approved_template: bool,
    pub quiet: bool,
    pub limited: bool,
}
impl Permission {
    pub fn allowed(self) -> bool {
        self.consented && self.destination && self.approved_template && !self.quiet && !self.limited
    }
}
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fee {
    pub field: Uuid,
    pub minor: u64,
    pub currency: [u8; 3],
}
#[derive(Clone, Copy, Default, serde::Serialize)]
pub struct Requirements {
    pub fee: Option<Fee>,
    pub idv: bool,
    pub national_eid: bool,
}
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Intent {
    pub scope: Scope,
    pub slot: Uuid,
    pub generation: u64,
    pub id: Uuid,
    pub nonce: Hash,
    pub terms: Hash,
    pub adapter: Uuid,
    pub merchant: Uuid,
    pub fee: Option<Fee>,
    pub command: Command,
    pub issued: u64,
    pub expires: u64,
}
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Outcome {
    Authorized,
    Captured(Uuid),
    Refunded,
    Disputed,
    Matched {
        evidence: Uuid,
        live: bool,
        holder: bool,
        valid: bool,
    },
    Delivered,
}
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Callback {
    pub intent: Intent,
    pub event: Uuid,
    pub at: u64,
    pub result: Outcome,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Pending,
    Authorized,
    Captured,
    RefundReview,
    Refunded,
    Disputed,
    Matched,
    Review,
    Dispatched,
    Delivered,
}
#[derive(Clone)]
struct Operation {
    intent: Intent,
    status: Status,
    evidence: Option<Uuid>,
    delete_at: Option<u64>,
}
#[derive(Clone, Copy, serde::Serialize)]
pub struct Ceremony {
    pub scope: Scope,
    pub slot: Uuid,
    pub session: Uuid,
    pub generation: u64,
    pub subject_seq: u64,
    pub subject_digest: Hash,
    pub revision: Hash,
    pub subject_person: Uuid,
    pub witness_person: Uuid,
    pub evidence: Uuid,
    pub issued: u64,
    pub live: bool,
    pub licensed: bool,
}
/// Projection for the regional transactional outbox. No actor, merchant,
/// evidence, contact or transaction references cross the delivery boundary.
#[derive(Clone, Copy, serde::Serialize)]
pub struct Notice {
    pub v: u8,
    pub id: Uuid,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub envelope: Uuid,
    pub seq: u64,
    pub region: HomeRegion,
    pub at: u64,
}
#[derive(Clone, Default)]
pub(crate) struct Ledger {
    outbox: Vec<Notice>,
    rules: HashMap<Uuid, Requirements>,
    ops: HashMap<Uuid, Operation>,
    seen: HashSet<(Uuid, Uuid)>,
    ceremonies: HashMap<Uuid, Ceremony>,
    eid: HashSet<(Uuid, u64, Uuid)>,
    requests: HashMap<(Uuid, Uuid), (Hash, Uuid)>,
}
/// Regional adapters return only opaque, single-use session handles.
pub trait Delivery {
    fn permission(
        &self,
        scope: Scope,
        slot: Uuid,
        channel: Channel,
        locale: Language,
    ) -> Permission;
    fn send(&self, job: Intent, grant: &SecretBytes) -> Result<(), Error>;
}
pub trait GovIdv {
    fn start(&self, intent: Intent) -> Result<SecretBytes, Error>;
}
pub trait Checkout {
    fn create(&self, intent: Intent) -> Result<SecretBytes, Error>;
    fn reconcile(&self, intent: Intent) -> Result<Callback, Error>;
    fn refund(&self, intent: Intent, capture: Uuid) -> Result<Callback, Error>;
}

impl Envelope {
    pub fn notices(&self) -> &[Notice] {
        &self.integrations.outbox
    }
    fn notify(&mut self, kind: &'static str, at: u64) {
        let seq = self.integrations.outbox.len() as u64 + 1;
        let digest = sha256(&audit::canonical(&(
            "sign-integration-v1",
            self.scope(),
            seq,
            kind,
        )));
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&digest[..16]);
        self.integrations.outbox.push(Notice {
            v: 1,
            id: Uuid::from_bytes(bytes),
            kind,
            envelope: self.draft.scope.envelope,
            seq,
            region: self.draft.scope.region,
            at,
        });
    }

    /// Frozen by the trusted policy resolver before sending.
    pub fn require(&mut self, slot: Uuid, rules: Requirements) -> Result<(), Error> {
        let i = self.index(slot)?;
        if rules.fee.is_some_and(|fee| {
            self.integrations
                .rules
                .iter()
                .any(|(s, r)| *s != slot && r.fee.is_some_and(|f| f.field == fee.field))
        }) {
            return Err(Error::Conflict);
        }
        if self.state != State::Draft
            || self.draft.slots[i].role == Role::Copy
            || rules.fee.is_some_and(|f| {
                f.field.is_nil()
                    || f.minor == 0
                    || f.minor > i64::MAX as u64
                    || !f.currency.iter().all(u8::is_ascii_uppercase)
            })
        {
            return Err(Error::Invalid);
        }
        self.integrations.rules.insert(slot, rules);
        Ok(())
    }
    pub(crate) fn freeze_payments(&mut self) -> Result<(), Error> {
        for field in &self.studio.plan {
            if let maktab_protocol::sign::fields::Kind::Payment { minor, currency } = field.kind {
                let fee = Fee {
                    field: field.id,
                    minor,
                    currency,
                };
                if self.integrations.rules.iter().any(|(slot, r)| {
                    *slot != field.role && r.fee.is_some_and(|other| other.field == field.id)
                }) {
                    return Err(Error::Conflict);
                }
                let rule = self.integrations.rules.entry(field.role).or_default();
                if minor > i64::MAX as u64 || rule.fee.is_some_and(|f| f != fee) {
                    return Err(Error::Invalid);
                }
                rule.fee = Some(fee);
            }
        }
        Ok(())
    }
    pub(crate) fn rotate_payment(&mut self, slot: Uuid) {
        for op in self.integrations.ops.values_mut() {
            if op.intent.slot == slot && op.status == Status::Captured {
                op.status = Status::RefundReview;
            }
        }
    }
    fn active_slot(&self, c: Context, slot: Uuid, now: u64) -> Result<usize, Error> {
        let i = self.index(slot)?;
        let s = self.draft.slots[i];
        let p = &self.progress[i];
        if c.scope != self.scope()
            || c.actor != s.identity
            || c.assurance < s.assurance
            || p.session != Some(c.session)
            || now >= p.session_until
            || p.done
            || self.state != State::Delivered
        {
            return Err(Error::Forbidden);
        }
        Ok(i)
    }
    /// Called only after regional Nafath / UAE Pass verification.
    pub fn national_identity(&mut self, c: Context, slot: Uuid, now: u64) -> Result<(), Error> {
        let i = self.active_slot(c, slot, now)?;
        self.integrations
            .eid
            .insert((slot, self.progress[i].generation, c.session));
        Ok(())
    }
    pub fn status(&self, id: Uuid) -> Option<Status> {
        Some(self.integrations.ops.get(&id)?.status)
    }
    /// Return due evidence references for deletion in the same scoped transaction.
    pub fn purge_due(&mut self, now: u64) -> Vec<Uuid> {
        self.integrations
            .ops
            .values_mut()
            .filter(|op| op.delete_at.is_some_and(|at| at <= now))
            .filter_map(|op| op.evidence.take())
            .collect()
    }
    pub fn deletion_deadline(&self, id: Uuid) -> Option<u64> {
        self.integrations.ops.get(&id)?.delete_at
    }
    pub fn begin(
        &mut self,
        c: Context,
        cmd: Command,
        r: Route,
        now: u64,
        rng: &dyn SecureRandom,
    ) -> Result<Intent, Error> {
        let (slot, purpose, fee) = match cmd {
            Command::Challenge {
                slot,
                consent: Some(_),
                ..
            } if self.integrations.rules.get(&slot).is_some_and(|x| x.idv) => {
                (slot, Purpose::Idv, None)
            }
            Command::Checkout {
                field,
                terms_version,
            } if terms_version == self.draft.terms_version => {
                let (slot, fee) = self
                    .integrations
                    .rules
                    .iter()
                    .find_map(|(s, x)| x.fee.filter(|f| f.field == field).map(|f| (*s, f)))
                    .ok_or(Error::Invalid)?;
                (slot, Purpose::Payment, Some(fee))
            }
            _ => return Err(Error::Invalid),
        };
        let i = self.active_slot(c, slot, now)?;
        if !r.permits(self.scope(), purpose) || c.key.is_nil() {
            return Err(Error::Forbidden);
        }
        let digest = sha256(&audit::canonical(&(cmd, c.session)));
        if let Some((d, id)) = self.integrations.requests.get(&(c.actor, c.key)) {
            let op = self.integrations.ops.get(id).ok_or(Error::Conflict)?;
            return if *d == digest
                && op.intent.generation == self.progress[i].generation
                && op.intent.expires > now
                && op.intent.adapter == r.adapter
                && op.intent.merchant == r.merchant
                && op.status == Status::Pending
            {
                Ok(op.intent)
            } else {
                Err(Error::Conflict)
            };
        }
        if c.expected != self.version() {
            return Err(Error::Stale);
        }
        let generation = self.progress[i].generation;
        if self.integrations.ops.values().any(|o| {
            o.intent.slot == slot
                && o.intent.generation == generation
                && matches!(
                    o.intent.command,
                    Command::Challenge { .. } | Command::Checkout { .. }
                )
                && o.intent.fee == fee
                && (fee.is_some() || o.intent.expires > now)
        }) {
            return Err(Error::Busy);
        }
        let nonce: Hash = rng
            .generate(32)
            .map_err(|_| Error::Entropy)?
            .try_into()
            .map_err(|_| Error::Entropy)?;
        let id = Uuid::from_bytes(nonce[..16].try_into().map_err(|_| Error::Entropy)?);
        if id.is_nil() || self.integrations.ops.contains_key(&id) {
            return Err(Error::Entropy);
        }
        let intent = Intent {
            scope: c.scope,
            slot,
            generation,
            id,
            nonce,
            terms: sha256(&audit::canonical(&(
                self.draft.terms,
                self.draft.terms_version,
                self.draft.slots[i],
                self.integrations.rules[&slot],
            ))),
            adapter: r.adapter,
            merchant: r.merchant,
            fee,
            command: cmd,
            issued: now,
            expires: (now + 600).min(self.draft.expires),
        };
        self.integrations
            .requests
            .insert((c.actor, c.key), (digest, id));
        self.record_op(intent);
        Ok(intent)
    }
    fn record_op(&mut self, intent: Intent) {
        self.integrations.ops.insert(
            intent.id,
            Operation {
                intent,
                status: Status::Pending,
                evidence: None,
                delete_at: None,
            },
        );
    }
    /// Only pass native-authenticated results or authenticated broker pulls here.
    pub fn receive(&mut self, cb: Callback, now: u64) -> Result<bool, Error> {
        let t = cb.intent;
        if t.scope != self.scope()
            || cb.event.is_nil()
            || cb.at > now
            || now - cb.at > 300
            || cb.at < t.issued
            || now > MAX_TIME
        {
            return Err(Error::Verification);
        }
        let i = self.index(t.slot)?;
        let current = self.progress[i].generation == t.generation;
        let active = current
            && matches!(self.state, State::Sent | State::Delivered)
            && now < self.draft.expires;
        if let Outcome::Captured(reference) = cb.result {
            if self.integrations.ops.values().any(|other| {
                other.intent.id != t.id
                    && other.intent.adapter == t.adapter
                    && other.intent.merchant == t.merchant
                    && other.evidence == Some(reference)
            }) {
                return Err(Error::Conflict);
            }
        }
        let op = self
            .integrations
            .ops
            .get_mut(&t.id)
            .ok_or(Error::Forbidden)?;
        if op.intent != t {
            return Err(Error::Verification);
        }
        let key = (t.adapter, cb.event);
        if self.integrations.seen.contains(&key) {
            return Ok(false);
        }
        use Status::*;
        op.status = match (t.command, op.status, cb.result) {
            (Command::Checkout { .. }, Pending, Outcome::Authorized) => Authorized,
            (Command::Checkout { .. }, Pending | Authorized, Outcome::Captured(reference))
                if !reference.is_nil() =>
            {
                op.evidence = Some(reference);
                if active && now < t.expires {
                    Captured
                } else {
                    RefundReview
                }
            }
            (
                Command::Checkout { .. },
                Captured | RefundReview | Refunded | Disputed,
                Outcome::Captured(reference),
            ) if op.evidence == Some(reference) => {
                self.integrations.seen.insert(key);
                return Ok(false);
            }
            (Command::Checkout { .. }, RefundReview, Outcome::Refunded) => Refunded,
            (Command::Checkout { .. }, Captured | RefundReview, Outcome::Disputed) => Disputed,
            (
                Command::Challenge { .. },
                Pending,
                Outcome::Matched {
                    evidence,
                    live,
                    holder,
                    valid,
                },
            ) if active && now < t.expires && !evidence.is_nil() => {
                op.delete_at = Some(now + 86400);
                op.evidence = Some(evidence);
                tracing::info!(name:"idv.result",outcome=if live&&holder&&valid{"ok"}else{"rejected"});
                if live && holder && valid {
                    Matched
                } else {
                    Review
                }
            }
            (Command::Remind { .. }, Dispatched, Outcome::Delivered) => Delivered,
            _ => return Err(Error::Transition),
        };
        if t.fee.is_some() {
            tracing::info!(name:"payment.reconcile",outcome="ok");
        }
        let kind = match op.status {
            Captured => "payment.captured",
            RefundReview => "payment.refund_review",
            Refunded => "payment.refunded",
            Disputed => "payment.disputed",
            Authorized => "payment.authorized",
            Matched => "idv.matched",
            Review => "idv.review",
            Delivered => "delivery.receipt",
            Pending | Dispatched => return Err(Error::Transition),
        };
        self.integrations.seen.insert(key);
        self.notify(kind, now);
        Ok(true)
    }
    pub fn reconcile(
        &mut self,
        id: Uuid,
        now: u64,
        processor: &dyn Checkout,
    ) -> Result<bool, Error> {
        let op = self
            .integrations
            .ops
            .get(&id)
            .filter(|o| o.intent.fee.is_some())
            .ok_or(Error::Invalid)?;
        let result = processor.reconcile(op.intent)?;
        if result.intent != op.intent {
            return Err(Error::Verification);
        }
        self.receive(result, now)
    }
    pub fn refund(&mut self, id: Uuid, now: u64, processor: &dyn Checkout) -> Result<bool, Error> {
        let op = self
            .integrations
            .ops
            .get(&id)
            .filter(|o| o.status == Status::RefundReview)
            .ok_or(Error::Invalid)?;
        let result = processor.refund(op.intent, op.evidence.ok_or(Error::Invalid)?)?;
        if result.intent != op.intent || !matches!(result.result, Outcome::Refunded) {
            return Err(Error::Verification);
        }
        self.receive(result, now)
    }
    pub(crate) fn review_refunds(&mut self, now: u64) {
        let mut changed = false;
        for op in self.integrations.ops.values_mut() {
            if op.status == Status::Captured {
                op.status = Status::RefundReview;
                changed = true;
            }
        }
        if changed {
            self.notify("payment.refund_review", now);
        }
    }

    pub fn remind(
        &mut self,
        c: Context,
        cmd: Command,
        r: Route,
        now: u64,
        host: &ReminderHost<'_>,
    ) -> Result<Intent, Error> {
        let Command::Remind {
            slot,
            channel,
            locale,
        } = cmd
        else {
            return Err(Error::Invalid);
        };
        if c.session.is_nil()
            || c.key.is_nil()
            || !self.owner(c)
            || !r.permits(self.scope(), Purpose::Delivery(channel))
            || c.scope != self.scope()
            || !host
                .delivery
                .permission(c.scope, slot, channel, locale)
                .allowed()
        {
            return Err(Error::Forbidden);
        }
        if let Some(o) = self.integrations.ops.get(&c.key) {
            return if o.intent.command == cmd
                && o.intent.adapter == r.adapter
                && o.intent.merchant == r.merchant
            {
                Ok(o.intent)
            } else {
                Err(Error::Conflict)
            };
        }
        if now >= self.draft.expires || self.receipts.contains_key(&(c.actor, c.key)) {
            return Err(Error::Stale);
        }
        let i = self.index(slot)?;
        self.apply(c, Action::Resend(slot), || now, host.rng, host.verifier)?;
        let intent = Intent {
            scope: c.scope,
            slot,
            generation: self.progress[i].generation,
            id: c.key,
            nonce: [0; 32],
            terms: self.draft.terms,
            adapter: r.adapter,
            merchant: r.merchant,
            fee: None,
            command: cmd,
            issued: now,
            expires: self.draft.expires,
        };
        self.record_op(intent);
        Ok(intent)
    }
    pub fn dispatch(
        &mut self,
        id: Uuid,
        r: Route,
        now: u64,
        d: &dyn Delivery,
    ) -> Result<(), Error> {
        let op = self.integrations.ops.get(&id).ok_or(Error::Invalid)?;
        let t = op.intent;
        let Command::Remind {
            slot,
            channel,
            locale,
        } = t.command
        else {
            return Err(Error::Invalid);
        };
        let i = self.index(slot)?;
        if op.status != Status::Pending
            || !matches!(self.state, State::Sent | State::Delivered)
            || now < t.issued
            || now >= t.expires
            || self.progress[i].generation != t.generation
            || !r.permits(self.scope(), Purpose::Delivery(channel))
            || r.adapter != t.adapter
            || r.merchant != t.merchant
            || !d.permission(t.scope, slot, channel, locale).allowed()
        {
            return Err(Error::Forbidden);
        }
        d.send(t, self.invitation(slot).ok_or(Error::Forbidden)?)?;
        self.integrations
            .ops
            .get_mut(&id)
            .ok_or(Error::Invalid)?
            .status = Status::Dispatched;
        self.notify("delivery.dispatched", now);
        tracing::info!(name:"delivery.dispatch",outcome="ok");
        Ok(())
    }
    /// Ceremony is supplied by the trusted co-signing authority, never decoded
    /// from the browser. Person references must resolve delegated identities.
    pub fn attest(
        &mut self,
        c: Context,
        cmd: Command,
        proof: Ceremony,
        now: u64,
    ) -> Result<(), Error> {
        let Command::Attest {
            slot,
            subject_seq,
            subject_digest,
            revision,
        } = cmd
        else {
            return Err(Error::Invalid);
        };
        let i = self.active_slot(c, slot, now)?;
        let s = self.draft.slots[i];
        let event = self
            .events
            .iter()
            .find(|e| e.body.seq == subject_seq)
            .ok_or(Error::Verification)?;
        if c.key.is_nil()
            || !matches!(s.role, Role::Witness | Role::Notary)
            || s.role == Role::Notary && !proof.licensed
            || !proof.live
            || proof.evidence.is_nil()
            || proof.witness_person.is_nil()
            || proof.subject_person.is_nil()
            || proof.witness_person == proof.subject_person
            || event.body.kind != Kind::Signed
            || event.body.slot.map(|x| x.id) != s.predecessor
            || event.digest != subject_digest
            || proof.subject_seq != subject_seq
            || proof.subject_digest != subject_digest
            || proof.revision != revision
            || revision != self.head
            || proof.scope != self.scope()
            || proof.slot != slot
            || proof.generation != self.progress[i].generation
            || proof.session != c.session
            || proof.issued < event.body.at
            || proof.issued > now
            || now - proof.issued >= 300
        {
            return Err(Error::Verification);
        }
        let digest = sha256(&audit::canonical(&(cmd, c.session)));
        if let Some((d, _)) = self.integrations.requests.get(&(c.actor, c.key)) {
            return if *d == digest {
                Ok(())
            } else {
                Err(Error::Conflict)
            };
        }
        if c.expected != self.version() {
            return Err(Error::Stale);
        }
        if self.progress[i].consent.is_some() {
            if self
                .integrations
                .ceremonies
                .get(&slot)
                .is_none_or(|old| now.saturating_sub(old.issued) < 300)
            {
                return Err(Error::Conflict);
            }
            self.progress[i].consent = None;
            self.progress[i].preview = None;
            if self.lease.is_some_and(|lease| lease.slot == slot) {
                self.lease = None;
            }
        }
        self.integrations
            .requests
            .insert((c.actor, c.key), (digest, slot));
        self.integrations.ceremonies.insert(slot, proof);
        self.notify("witness.bound", now);
        tracing::info!(name:"witness.bind",outcome="ok");
        Ok(())
    }
    pub(crate) fn witness_digest(&self, slot: Uuid) -> Option<Hash> {
        self.integrations
            .ceremonies
            .get(&slot)
            .map(|a| sha256(&audit::canonical(a)))
    }
    pub(crate) fn capture(&self, i: usize, fee: Fee) -> Result<Hash, Error> {
        let op = self
            .integrations
            .ops
            .values()
            .find(|o| {
                o.intent.slot == self.draft.slots[i].id
                    && o.intent.generation == self.progress[i].generation
                    && o.intent.fee == Some(fee)
                    && o.status == Status::Captured
            })
            .ok_or(Error::Verification)?;
        Ok(sha256(&audit::canonical(&(op.intent, op.evidence))))
    }
    pub(crate) fn gates(&self, i: usize, now: u64) -> Result<Option<Hash>, Error> {
        let s = self.draft.slots[i];
        let p = &self.progress[i];
        let rules = self
            .integrations
            .rules
            .get(&s.id)
            .copied()
            .unwrap_or_default();
        let payment = rules.fee.map(|f| self.capture(i, f)).transpose()?;
        if !p.done {
            if rules.national_eid
                && !self.integrations.eid.contains(&(
                    s.id,
                    p.generation,
                    p.session.ok_or(Error::Forbidden)?,
                ))
            {
                return Err(Error::Verification);
            }
            if rules.idv
                && !self.integrations.ops.values().any(|o| {
                    o.intent.slot == s.id
                        && o.intent.generation == p.generation
                        && o.status == Status::Matched
                        && now < o.intent.expires
                })
            {
                return Err(Error::Verification);
            }
        }
        let witness = if matches!(s.role, Role::Witness | Role::Notary) {
            let proof = self
                .integrations
                .ceremonies
                .get(&s.id)
                .ok_or(Error::Verification)?;
            if !p.done
                && (proof.generation != p.generation
                    || Some(proof.session) != p.session
                    || proof.revision != self.head
                    || now < proof.issued
                    || now - proof.issued >= 300
                    || p.consent.and_then(|x| x.evidence) != self.witness_digest(s.id))
            {
                return Err(Error::Verification);
            }
            self.witness_digest(s.id)
        } else {
            None
        };
        Ok((payment.is_some() || witness.is_some())
            .then(|| sha256(&audit::canonical(&(self.draft.terms, payment, witness)))))
    }
    pub(crate) fn check_seal(&self, now: u64) -> Result<(), Error> {
        for (i, s) in self.draft.slots.iter().enumerate() {
            if s.role != Role::Copy {
                if !self.progress[i].done {
                    return Err(Error::Transition);
                }
                self.gates(i, now)?;
            }
        }
        Ok(())
    }
}
pub struct ReminderHost<'a> {
    pub delivery: &'a dyn Delivery,
    pub rng: &'a dyn SecureRandom,
    pub verifier: &'a dyn Verifier,
}

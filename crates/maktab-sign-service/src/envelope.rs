use super::*;

fn code(state: State) -> &'static str {
    match state {
        State::Draft => "draft",
        State::Sent => "sent",
        State::Delivered => "delivered",
        State::Finalizing => "finalizing",
        State::Completed => "completed",
        State::Declined => "declined",
        State::Voided => "voided",
        State::Expired => "expired",
    }
}

impl Envelope {
    /// Call under the scoped row lock. Exact retries return the original receipt
    /// without generating another invitation, revision or event.
    pub fn apply(
        &mut self,
        c: Context,
        action: Action,
        clock: impl FnOnce() -> u64,
        rng: &dyn SecureRandom,
        verifier: &dyn Verifier,
    ) -> Result<Receipt, Error> {
        if c.scope != self.scope() || c.actor.is_nil() || c.session.is_nil() || c.key.is_nil() {
            return Err(Error::Forbidden);
        }
        let key = (c.actor, c.key);
        let body = sha256(&audit::canonical(&(
            c.session,
            c.assurance,
            c.sender,
            c.worker,
            &action,
        )));
        if let Some((prior, receipt)) = self.receipts.get(&key) {
            return if prior == &body {
                Ok(*receipt)
            } else {
                Err(Error::Conflict)
            };
        }
        let now = clock();
        if now > MAX_TIME || self.events.last().is_some_and(|e| e.body.at > now) {
            return Err(Error::Invalid);
        }
        let live = matches!(self.state, State::Sent | State::Delivered);
        let expired = live && now >= self.draft.expires;
        if !expired && c.expected != self.version() {
            return Err(Error::Stale);
        }
        let _span = tracing::info_span!(
            "sign.apply",
            tenant_id = c.scope.tenant.as_u128(),
            workspace_id = c.scope.workspace.as_u128(),
            doc_id = c.scope.envelope.as_u128(),
            region = c.scope.region.as_str(),
            op_id = c.key.as_u128()
        )
        .entered();
        // Stage changes so entropy or verifier failure cannot leave half a group active.
        let mut next = self.clone();
        let (kind, index) = if expired {
            next.state = State::Expired;
            (Kind::Expired, None)
        } else {
            next.transition(c, action, now, rng, verifier)?
        };
        if matches!(
            next.state,
            State::Expired | State::Declined | State::Voided | State::Completed
        ) {
            if next.state != State::Completed {
                next.review_refunds(now);
            }
            next.lease = None;
            for p in &mut next.progress {
                p.token = None;
                p.session = None;
            }
        }
        let slot = index.map(|i| next.draft.slots[i]);
        let consent = index.and_then(|i| next.progress[i].consent);
        let manifest = if kind == Kind::Sent || kind == Kind::Reassigned {
            Some(if next.studio.version == 0 {
                sha256(&audit::canonical(&(&next.draft, next.policy)))
            } else {
                sha256(&audit::canonical(&(
                    &next.draft,
                    next.policy,
                    next.studio.version,
                    &next.studio.plan,
                )))
            })
        } else {
            consent.map(|consent| sha256(&audit::canonical(&(c.scope, slot, consent))))
        };
        let event = Body {
            scope: c.scope,
            seq: self.version(),
            actor: c.actor,
            at: now,
            kind,
            state: next.state,
            slot,
            assurance: c.assurance,
            consent,
            revision: next.head,
            manifest,
            certificate: next.published,
            operation: c.key,
        };
        audit::append(&mut next.events, event);
        let receipt = Receipt {
            state: next.state,
            version: next.version(),
            lease: if kind == Kind::Claimed {
                next.lease
            } else {
                None
            },
        };
        next.receipts.insert(key, (body, receipt));
        tracing::info!(name:"env.transition",prior=code(self.state),next=code(next.state),fence=next.fence);
        tracing::debug!(name:"audit.anchor",seq=next.anchor().seq);
        if kind == Kind::Completed {
            tracing::info!(name:"cert.publish",outcome="ok");
        }
        *self = next;
        Ok(receipt)
    }

    fn transition(
        &mut self,
        c: Context,
        a: Action,
        now: u64,
        rng: &dyn SecureRandom,
        v: &dyn Verifier,
    ) -> Result<(Kind, Option<usize>), Error> {
        use Action::*;
        match (self.state, a) {
            (State::Draft, action @ (Send | SendPlan(_)))
                if self.owner(c) && now < self.draft.expires =>
            {
                let version = if let SendPlan(n) = action { n } else { 0 };
                if self.studio.version != version {
                    return Err(Error::Stale);
                }
                self.freeze_payments()?;
                self.state = State::Sent;
                self.release(rng)?;
                Ok((Kind::Sent, None))
            }
            (State::Sent | State::Delivered, Void) | (State::Finalizing, EmergencyVoid)
                if self.owner(c) =>
            {
                self.state = State::Voided;
                self.sealed = false;
                Ok((Kind::Voided, None))
            }
            (State::Finalizing, Seal(output)) if c.worker && !self.sealed => {
                self.check_seal(now)?;
                if !v.verify(
                    c.scope,
                    Proof::Agreement {
                        head: self.head,
                        checkpoint: self.anchor(),
                    },
                    output,
                ) {
                    return Err(Error::Verification);
                }
                self.head = output;
                self.sealed = true;
                Ok((Kind::AgreementSealed, None))
            }
            (State::Finalizing, Publish(output)) if c.worker && self.sealed => {
                self.check_seal(now)?;
                let cert = self.certificate().ok_or(Error::Verification)?;
                let proof = Proof::Certificate {
                    render_digest: sha256(cert.render().as_bytes()),
                    agreement: self.head,
                    checkpoint: cert.cutoff,
                };
                if output == self.head || !v.verify(c.scope, proof, output) {
                    return Err(Error::Verification);
                }
                self.published = Some(output);
                self.state = State::Completed;
                Ok((Kind::Completed, None))
            }
            (State::Sent | State::Delivered, action) => self.recipient(c, action, now, rng, v),
            _ => Err(Error::Transition),
        }
    }

    fn recipient(
        &mut self,
        c: Context,
        a: Action,
        now: u64,
        rng: &dyn SecureRandom,
        v: &dyn Verifier,
    ) -> Result<(Kind, Option<usize>), Error> {
        use Action::*;
        let id = match &a {
            Open(id, _)
            | Consent(id, _)
            | Approve(id)
            | Decline(id)
            | Claim(id)
            | Resend(id)
            | Reassign(id, ..) => *id,
            Commit(l, _) => l.slot,
            _ => return Err(Error::Transition),
        };
        let i = self.index(id)?;
        let s = self.draft.slots[i];
        let p = &self.progress[i];
        if p.done || (p.token.is_none() && p.session.is_none()) {
            return Err(Error::Transition);
        }
        if matches!(a, Resend(_) | Reassign(..)) {
            if !self.owner(c) {
                return Err(Error::Forbidden);
            }
            let generation = p.generation + 1;
            let kind = if let Reassign(_, identity, assurance) = a {
                if self.policy.frozen_identity || assurance < s.assurance {
                    return Err(Error::Forbidden);
                }
                self.draft.slots[i] = Slot {
                    identity,
                    assurance,
                    ..s
                };
                routing::validate(&self.draft, self.policy)?;
                Kind::Reassigned
            } else {
                Kind::Resent
            };
            if self.lease.is_some_and(|l| l.slot == id) {
                self.lease = None;
            }
            self.rotate_payment(id);
            self.progress[i] = Progress {
                generation,
                ..Progress::default()
            };
            self.release(rng)?;
            return Ok((kind, Some(i)));
        }
        if c.actor != s.identity
            || c.assurance < s.assurance
            || (s.role == Role::InPerson && c.sender)
        {
            return Err(Error::Forbidden);
        }
        if let Open(_, token) = a {
            if !p
                .token
                .as_ref()
                .is_some_and(|t| constant_time_eq(t.expose(), token.expose()))
            {
                return Err(Error::Forbidden);
            }
            self.progress[i].token = None;
            self.progress[i].session = Some(c.session);
            self.progress[i].session_until = (now + 900).min(self.draft.expires);
            tracing::info!(name:"guest.redeem",outcome="ok",assurance=u64::from(c.assurance));
            self.state = State::Delivered;
            return Ok((Kind::Opened, Some(i)));
        }
        if p.session != Some(c.session) || now >= p.session_until {
            return Err(Error::Forbidden);
        }
        let commitment = if matches!(a, Claim(_) | Commit(..) | Approve(_)) {
            self.gates(i, now)?
        } else {
            None
        };
        let kind = match a {
            Decline(_) => {
                self.state = State::Declined;
                Kind::Declined
            }
            Consent(_, data) => {
                if (self.studio.version != 0 && p.preview != Some(data))
                    || data.reviewed != self.head
                    || data.version != self.draft.terms_version
                    || data.terms != self.draft.terms
                    || (matches!(s.role, Role::Witness | Role::Notary)
                        && (data.evidence.is_none() || data.evidence != self.witness_digest(id)))
                {
                    return Err(Error::Invalid);
                }
                if p.consent.is_some() {
                    return Err(Error::Transition);
                }
                tracing::info!(name:"guest.confirm",outcome="ok",version=u64::from(data.version),locale=if data.locale==Locale::Ar{"ar"}else{"en"});
                self.progress[i].consent = Some(data);
                Kind::Consented
            }
            Approve(_) if s.role == Role::Approve && p.consent.is_some() => Kind::Approved,
            Claim(_) if s.role != Role::Approve && p.consent.is_some() => {
                if self.lease.is_some_and(|l| l.until > now) {
                    return Err(Error::Busy);
                }
                self.fence += 1;
                self.lease = Some(Lease {
                    slot: id,
                    operation: c.key,
                    generation: p.generation,
                    fence: self.fence,
                    until: (now + 300).min(self.draft.expires),
                    base: self.head,
                });
                tracing::info!(name:"lease.claim",fence=self.fence);
                Kind::Claimed
            }
            Commit(l, output)
                if self.lease == Some(l)
                    && l.until > now
                    && l.base == self.head
                    && l.generation == p.generation =>
            {
                let consent = p.consent.ok_or(Error::Transition)?;
                if output == self.head
                    || !v.verify(
                        c.scope,
                        Proof::Revision {
                            lease: l,
                            identity: c.actor,
                            commitment,
                            consent,
                        },
                        output,
                    )
                {
                    return Err(Error::Verification);
                }
                self.head = output;
                self.lease = None;
                // Other active recipients must review this new revision.
                for other in &mut self.progress {
                    if !other.done {
                        other.consent = None;
                        other.preview = None;
                    }
                }
                self.progress[i].consent = Some(consent);
                Kind::Signed
            }
            _ => return Err(Error::Transition),
        };
        if matches!(kind, Kind::Signed | Kind::Approved) {
            self.progress[i].done = true;
            self.progress[i].session = None;
            self.release(rng)?;
        }
        Ok((kind, Some(i)))
    }
}

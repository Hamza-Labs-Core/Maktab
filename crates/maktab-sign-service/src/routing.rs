use super::*;
#[derive(Clone, Copy, Default, serde::Serialize)]
pub struct Policy {
    pub witness: bool,
    pub notary: bool,
    pub frozen_identity: bool,
}

pub(crate) fn validate(d: &Draft, p: Policy) -> Result<(), Error> {
    if d.sender.is_nil()
        || d.scope.tenant.is_nil()
        || d.scope.workspace.is_nil()
        || d.scope.envelope.is_nil()
        || d.slots.len() > 256
        || d.expires > MAX_TIME
        || d.terms_version == 0
    {
        return Err(Error::Invalid);
    }
    let mut required = false;
    for (i, s) in d.slots.iter().enumerate() {
        if s.identity.is_nil()
            || s.id.is_nil()
            || s.group == 0
            || s.assurance == 0
            || d.slots[..i].iter().any(|x| x.id == s.id)
        {
            return Err(Error::Invalid);
        }
        required |= s.role != Role::Copy;
        match s.role {
            Role::Witness | Role::Notary => {
                if !(if s.role == Role::Witness {
                    p.witness
                } else {
                    p.notary
                }) || !d.slots.iter().any(|x| {
                    Some(x.id) == s.predecessor
                        && x.group < s.group
                        && x.identity != s.identity
                        && matches!(x.role, Role::Sign | Role::InPerson)
                }) {
                    return Err(Error::Invalid);
                }
            }
            Role::InPerson if s.identity == d.sender => return Err(Error::Invalid),
            _ if s.predecessor.is_some() => return Err(Error::Invalid),
            _ => {}
        }
    }
    required.then_some(()).ok_or(Error::Invalid)
}
#[derive(Clone, Default)]
pub(crate) struct Progress {
    pub generation: u64,
    pub token: Option<SecretBytes>,
    pub session: Option<Uuid>,
    pub consent: Option<Consent>,
    pub preview: Option<Consent>,
    pub session_until: u64,
    pub done: bool,
}
impl Envelope {
    pub(crate) fn release(&mut self, rng: &dyn SecureRandom) -> Result<(), Error> {
        let group = self
            .draft
            .slots
            .iter()
            .zip(&self.progress)
            .filter(|(s, p)| s.role != Role::Copy && !p.done)
            .map(|(s, _)| s.group)
            .min();
        let Some(group) = group else {
            self.state = State::Finalizing;
            return Ok(());
        };
        let mut released = 0_u64;
        for (s, p) in self.draft.slots.iter().zip(&mut self.progress) {
            if s.group == group
                && s.role != Role::Copy
                && !p.done
                && p.token.is_none()
                && p.session.is_none()
            {
                p.token = Some(SecretBytes::random(rng, 32).map_err(|_| Error::Entropy)?);
                released += 1;
            }
        }
        if released > 0 {
            tracing::info!(name:"route.release",group = u64::from(group), released = released);
        }
        Ok(())
    }
}

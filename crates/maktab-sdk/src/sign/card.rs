//! Verify an immutable decoded PDF snapshot locally. No network or fallback parser.
use maktab_crypto::{audit::verify_checkpoint, secret::sha256};
pub use maktab_protocol::sign::integration::{Artifact, Binding, Claims, SignedManifest};

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Card {
    Verified,
    Signed,
    Modified,
    Unavailable(Reason),
}
impl Card {
    pub fn labels(self) -> (&'static str, &'static str) {
        match self {
            Self::Verified => ("Verified", "موثّق"),
            Self::Signed => ("Signed", "موقّع"),
            Self::Modified => ("Modified", "تم التعديل"),
            Self::Unavailable(_) => ("Unavailable", "تعذر التحقق"),
        }
    }
}
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Reason {
    Budget,
    Format,
    Manifest,
    Stale,
    Revoked,
    Invalid,
    Incomplete,
    Cancelled,
}
pub enum Report {
    Unsigned,
    Trusted,
    IntactUntrusted,
    Modified,
    Failed(Reason),
}
pub struct Limits {
    pub bytes: usize,
    pub pages: u32,
    pub decompressed: usize,
    pub previous: u32,
}
/// Trusted network-free sandbox. Stop at the supplied limits. Trusted requires
/// all revisions, signature mathematics, change policy and fresh trust evidence.
pub trait AttachmentVerifier {
    fn inspect(&self, pdf: &[u8], limits: Limits) -> Report;
}
/// From authenticated regional configuration and current selection only.
pub struct Snapshot {
    pub binding: Binding,
    pub key: [u8; 32],
    pub now: u64,
    pub fresh_until: u64,
    pub max_bytes: usize,
    pub cancelled: bool,
}
pub fn verify(
    pdf: &[u8],
    manifest: Option<&SignedManifest>,
    p: &Snapshot,
    engine: &dyn AttachmentVerifier,
) -> Option<Card> {
    let result = evaluate(pdf, manifest, p, engine);
    tracing::info!(name:"bareed.verify",outcome=match result{Some(Card::Verified)=>"ok",Some(Card::Unavailable(_)|Card::Modified)=>"rejected",_=>"limited"});
    result
}
fn evaluate(
    pdf: &[u8],
    manifest: Option<&SignedManifest>,
    p: &Snapshot,
    engine: &dyn AttachmentVerifier,
) -> Option<Card> {
    use Card::*;
    let limits = Limits {
        bytes: p.max_bytes.min(64 << 20),
        pages: 1000,
        decompressed: 128 << 20,
        previous: 16,
    };
    if p.cancelled {
        return Some(Unavailable(Reason::Cancelled));
    }
    if pdf.len() > limits.bytes {
        return Some(Unavailable(Reason::Budget));
    }
    if !pdf.starts_with(b"%PDF-") {
        return Some(Unavailable(Reason::Format));
    }
    let mut invalid = false;
    if let Some(m) = manifest {
        let c = m.claims;
        invalid = c.binding != p.binding
            || c.issued > p.now
            || p.now >= c.exp
            || c.exp.saturating_sub(c.issued) > 300
            || c.binding.purpose == Artifact::Review
            || !verify_checkpoint(&p.key, &c.message(), &m.signature);
        if !invalid
            && sha256(pdf)
                != if c.binding.purpose == Artifact::Certificate {
                    c.certificate
                } else {
                    c.agreement
                }
        {
            return Some(Modified);
        }
    }
    match engine.inspect(pdf, limits) {
        Report::Modified => Some(Modified),
        _ if invalid => Some(Unavailable(Reason::Manifest)),
        Report::Unsigned if manifest.is_none() => None,
        Report::Unsigned => Some(Unavailable(Reason::Invalid)),
        Report::Failed(r) => Some(Unavailable(r)),
        _ if p.now >= p.fresh_until => Some(Unavailable(Reason::Stale)),
        Report::Trusted if manifest.is_some() => Some(Verified),
        _ => Some(Signed),
    }
}
/// Local selection identity, independent of untrusted display names.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub message: uuid::Uuid,
    pub attachment: uuid::Uuid,
    pub generation: u64,
    pub trust_version: u64,
}
/// Keep background results opaque until the active selection and bytes
/// have been rechecked. The caller advances trust_version on revocation.
pub struct PendingCard {
    selection: Selection,
    binding: Binding,
    digest: [u8; 32],
    key: [u8; 32],
    until: u64,
    card: Option<Card>,
}
impl PendingCard {
    pub fn inspect(
        selection: Selection,
        pdf: &[u8],
        manifest: Option<&SignedManifest>,
        p: &Snapshot,
        engine: &dyn AttachmentVerifier,
    ) -> Option<Self> {
        if p.cancelled || pdf.len() > p.max_bytes.min(64 << 20) {
            return None;
        }
        let card = verify(pdf, manifest, p, engine);
        let until = manifest.map_or(p.fresh_until, |m| m.claims.exp.min(p.fresh_until));
        Some(Self {
            selection,
            binding: p.binding,
            digest: sha256(pdf),
            key: p.key,
            until,
            card,
        })
    }
    pub fn current(&self, selection: Selection, pdf: &[u8], p: &Snapshot) -> Option<Card> {
        if selection != self.selection
            || p.cancelled
            || p.binding != self.binding
            || p.key != self.key
            || pdf.len() > p.max_bytes.min(64 << 20)
            || sha256(pdf) != self.digest
        {
            return None;
        }
        if p.now >= self.until.min(p.fresh_until) {
            return Some(Card::Unavailable(Reason::Stale));
        }
        self.card
    }
}
#[cfg(test)]
mod tests;

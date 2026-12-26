use super::*;
use std::fmt::Write;
/// Input to the independent regional PDF renderer and organizational seal.
/// Never includes the certificate's own digest or any bearer capability.
#[derive(Clone, PartialEq, Eq)]
pub struct Certificate {
    pub scope: Scope,
    pub original: Hash,
    pub agreement: Hash,
    pub cutoff: Anchor,
    pub timeline: Vec<Body>,
}
fn hex(hash: Hash) -> String {
    let mut out = String::with_capacity(64);
    for b in hash {
        write!(out, "{b:02x}").unwrap();
    }
    out
}
impl Certificate {
    pub(crate) fn from_events(events: &[Event]) -> Option<Self> {
        let last = &events.last()?.body;
        if last.kind != Kind::AgreementSealed || events.first()?.body.kind != Kind::Sent {
            return None;
        }
        Some(Self {
            scope: last.scope,
            original: events[0].body.revision,
            agreement: last.revision,
            cutoff: audit::anchor(events),
            timeline: events.iter().map(|e| e.body.clone()).collect(),
        })
    }
    pub fn verify(&self, events: &[Event], agreement: Hash) -> bool {
        let Some(prefix) = events.get(..self.cutoff.seq as usize) else {
            return false;
        };
        agreement == self.agreement
            && audit::verify(prefix, self.cutoff)
            && Self::from_events(prefix).as_ref() == Some(self)
    }
    pub fn render(&self) -> String {
        let mut out=format!("Certificate of Completion / شهادة إتمام التوقيع\nEnvelope / المظروف: {} ({})\nOriginal / الأصل SHA-256: {}\nFinal / النهائي SHA-256: {}\nCutoff / نقطة التحقق: {} {}\n",self.scope.envelope,self.scope.region.as_str(),hex(self.original),hex(self.agreement),self.cutoff.seq,hex(self.cutoff.digest));
        out.push_str("UTC / التوقيت العالمي | Participant / المشارك | Role / الدور | Assurance / التحقق | Action / الإجراء | Revision / النسخة\n");
        for b in &self.timeline {
            let Some(s) = b.slot else { continue };
            let action = match b.kind {
                Kind::Opened => "Opened / فتح",
                Kind::Consented => "Consented / وافق على الشروط",
                Kind::Signed => "Signed / وقّع",
                Kind::Approved => "Approved / اعتمد",
                _ => continue,
            };
            let role = match s.role {
                Role::Sign => "Signer / موقّع",
                Role::Approve => "Approver / معتمد",
                Role::Copy => "Copy / نسخة",
                Role::InPerson => "In person / حضوري",
                Role::Witness => "Witness / شاهد",
                Role::Notary => "Remote notary / موثّق عن بُعد",
            };
            writeln!(
                out,
                "{} | {} | {} | {} | {} | {}",
                b.at,
                b.actor,
                role,
                b.assurance,
                action,
                hex(b.revision)
            )
            .unwrap();
            if let Some(c) = b.consent {
                writeln!(
                    out,
                    "Consent / الموافقة: {:?} v{} {}\nReviewed / تمت المراجعة: {}",
                    c.locale,
                    c.version,
                    hex(c.terms),
                    hex(c.reviewed)
                )
                .unwrap();
            }
        }
        out
    }
}

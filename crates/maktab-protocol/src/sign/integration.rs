//! Fixed schemas. No destinations, free text, capture URLs or provider payloads.
use super::commands::{Hash, Scope};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Email,
    Sms,
    Whatsapp,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    En,
    Ar,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Document {
    Passport,
    Iqama,
    EmiratesId,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Privacy {
    ArabicEnglishV1,
}
impl Privacy {
    pub fn notice(self) -> (&'static str, &'static str) {
        ("I consent to document, liveness and holder checks. The evidence reference is retained for 24 hours.",
         "أوافق على التحقق من الوثيقة والحيوية وهوية حاملها. يُحتفظ بمرجع الإثبات لمدة ٢٤ ساعة.")
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "purpose", rename_all = "lowercase", deny_unknown_fields)]
pub enum Command {
    Remind {
        slot: Uuid,
        channel: Channel,
        locale: Language,
    },
    #[serde(rename = "idv")]
    Challenge {
        slot: Uuid,
        document: Document,
        consent: Option<Privacy>,
    },
    Checkout {
        field: Uuid,
        terms_version: u32,
    },
    Attest {
        slot: Uuid,
        subject_seq: u64,
        subject_digest: Hash,
        revision: Hash,
    },
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Artifact {
    Agreement,
    Certificate,
    Review,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub scope: Scope,
    pub account: Uuid,
    pub version: u64,
    pub policy: u64,
    pub purpose: Artifact,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claims {
    pub binding: Binding,
    pub issued: u64,
    pub exp: u64,
    pub agreement: Hash,
    pub certificate: Hash,
}
impl Claims {
    /// Domain and audience separated, fixed-width identifiers and big-endian counters.
    pub fn message(&self) -> Vec<u8> {
        let b = self.binding;
        let mut v = b"maktab.sign.manifest.v1\0bareed\0".to_vec();
        v.extend_from_slice(b.scope.region.as_str().as_bytes());
        v.push(0);
        for id in [
            b.scope.tenant,
            b.scope.workspace,
            b.scope.envelope,
            b.account,
        ] {
            v.extend_from_slice(id.as_bytes());
        }
        v.push(match b.purpose {
            Artifact::Agreement => 1,
            Artifact::Certificate => 2,
            Artifact::Review => 3,
        });
        for n in [b.version, b.policy, self.issued, self.exp] {
            v.extend_from_slice(&n.to_be_bytes());
        }
        v.extend_from_slice(&self.agreement);
        v.extend_from_slice(&self.certificate);
        v
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedManifest {
    pub claims: Claims,
    pub signature: Vec<u8>,
}

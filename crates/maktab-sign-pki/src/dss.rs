//! PDF Document Security Store (ETSI EN 319 142-1 section 5.4) validation material.
//!
//! [`DssEvidence`] mirrors the Wathaeq type: untrusted DER streams read from `/DSS`.
//! [`DssStore`] merges evidence for B-LT and B-LTA renewals: streams are deduplicated by
//! SHA-256, bounded in count and size, and prior evidence is never dropped. A merge that
//! would exceed a bound leaves the store unchanged.

use crate::path::{self, Certificate};
use crate::{
    PkiError, VerificationReason, MAX_CERT_BYTES, MAX_CMS_BYTES, MAX_DSS_BYTES, MAX_DSS_ITEMS,
    MAX_REVOCATION_BYTES,
};
use core::fmt;
use maktab_crypto::sign::{sha256_slices, Digest32};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Untrusted, decoded validation material from a `/DSS` dictionary.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct DssEvidence {
    pub certs: Vec<Vec<u8>>,
    pub ocsps: Vec<Vec<u8>>,
    pub crls: Vec<Vec<u8>>,
    /// Optional hints keyed by the uppercase SHA-1 of the unpadded signature DER.
    pub vri: BTreeMap<String, Arc<VriEvidence>>,
}

/// Untrusted per-signature material. `tu` is a claimed PDF date, `ts` a timestamp stream.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct VriEvidence {
    pub certs: Vec<Vec<u8>>,
    pub ocsps: Vec<Vec<u8>>,
    pub crls: Vec<Vec<u8>>,
    pub tu: Option<Vec<u8>>,
    pub ts: Option<Vec<u8>>,
}

impl fmt::Debug for DssEvidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DssEvidence")
            .field("certs", &self.certs.len())
            .field("ocsps", &self.ocsps.len())
            .field("crls", &self.crls.len())
            .field("vri", &self.vri.len())
            .finish()
    }
}

impl fmt::Debug for VriEvidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VriEvidence")
            .field("certs", &self.certs.len())
            .field("ocsps", &self.ocsps.len())
            .field("crls", &self.crls.len())
            .field("tu", &self.tu.is_some())
            .field("ts", &self.ts.is_some())
            .finish()
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum EvidenceKind {
    Certificate,
    Ocsp,
    Crl,
}

impl EvidenceKind {
    const fn max_bytes(self) -> usize {
        match self {
            Self::Certificate => MAX_CERT_BYTES,
            Self::Ocsp | Self::Crl => MAX_REVOCATION_BYTES,
        }
    }
}

/// Counts of what a merge added.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MergeSummary {
    pub certs: usize,
    pub ocsps: usize,
    pub crls: usize,
    pub vri: usize,
    pub duplicates: usize,
}

fn limit() -> PkiError {
    PkiError::indeterminate(VerificationReason::EvidenceLimit)
}

/// Append-only, deduplicated, bounded validation material. VRI `TU` and `TS` bytes count
/// toward the byte bound.
#[derive(Clone, Debug, Default)]
pub struct DssStore {
    certs: Vec<Vec<u8>>,
    ocsps: Vec<Vec<u8>>,
    crls: Vec<Vec<u8>>,
    vri: BTreeMap<String, Arc<VriEvidence>>,
    seen: BTreeSet<(EvidenceKind, Digest32)>,
    bytes: usize,
}

impl DssStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start from existing evidence, applying the same bounds as [`Self::merge`].
    pub fn from_evidence(evidence: &DssEvidence) -> Result<Self, PkiError> {
        let mut store = Self::new();
        store.merge(evidence)?;
        Ok(store)
    }

    /// Number of stored items, VRI entries included.
    pub fn len(&self) -> usize {
        self.certs.len() + self.ocsps.len() + self.crls.len() + self.vri.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub const fn total_bytes(&self) -> usize {
        self.bytes
    }

    pub fn certs(&self) -> &[Vec<u8>] {
        &self.certs
    }

    pub fn ocsps(&self) -> &[Vec<u8>] {
        &self.ocsps
    }

    pub fn crls(&self) -> &[Vec<u8>] {
        &self.crls
    }

    pub fn contains(&self, kind: EvidenceKind, der: &[u8]) -> bool {
        self.seen.contains(&(kind, sha256_slices(&[der])))
    }

    fn insert(
        &mut self,
        kind: EvidenceKind,
        der: &[u8],
        summary: &mut MergeSummary,
    ) -> Result<(), PkiError> {
        if der.is_empty() || der.len() > kind.max_bytes() {
            return Err(limit());
        }
        let digest = sha256_slices(&[der]);
        if self.seen.contains(&(kind, digest)) {
            summary.duplicates += 1;
            return Ok(());
        }
        if kind == EvidenceKind::Certificate {
            Certificate::from_der(der)?;
        } else {
            crate::asn1::validate_der(der)?;
        }
        if self.len() >= MAX_DSS_ITEMS || self.bytes + der.len() > MAX_DSS_BYTES {
            return Err(limit());
        }
        self.seen.insert((kind, digest));
        self.bytes += der.len();
        let (list, counter) = match kind {
            EvidenceKind::Certificate => (&mut self.certs, &mut summary.certs),
            EvidenceKind::Ocsp => (&mut self.ocsps, &mut summary.ocsps),
            EvidenceKind::Crl => (&mut self.crls, &mut summary.crls),
        };
        list.push(der.to_vec());
        *counter += 1;
        Ok(())
    }

    fn merge_inner(
        &mut self,
        evidence: &DssEvidence,
        summary: &mut MergeSummary,
    ) -> Result<(), PkiError> {
        for der in &evidence.certs {
            self.insert(EvidenceKind::Certificate, der, summary)?;
        }
        for der in &evidence.ocsps {
            self.insert(EvidenceKind::Ocsp, der, summary)?;
        }
        for der in &evidence.crls {
            self.insert(EvidenceKind::Crl, der, summary)?;
        }
        for (key, vri) in &evidence.vri {
            let valid_key = key.len() == 40
                && key
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b));
            if !valid_key {
                return Err(limit());
            }
            // VRI material also lands in the shared pools so it can be found offline, even
            // when the entry itself is already known.
            for der in &vri.certs {
                self.insert(EvidenceKind::Certificate, der, summary)?;
            }
            for der in &vri.ocsps {
                self.insert(EvidenceKind::Ocsp, der, summary)?;
            }
            for der in &vri.crls {
                self.insert(EvidenceKind::Crl, der, summary)?;
            }
            if self.vri.contains_key(key) {
                summary.duplicates += 1;
                continue;
            }
            let tu = vri.tu.as_ref().map_or(0, Vec::len);
            let ts = vri.ts.as_ref().map_or(0, Vec::len);
            if ts > MAX_CMS_BYTES
                || self.len() >= MAX_DSS_ITEMS
                || self.bytes + tu + ts > MAX_DSS_BYTES
            {
                return Err(limit());
            }
            self.bytes += tu + ts;
            self.vri.insert(key.clone(), Arc::clone(vri));
            summary.vri += 1;
        }
        Ok(())
    }

    /// Merge `evidence` atomically: on any error nothing is added and nothing is lost.
    pub fn merge(&mut self, evidence: &DssEvidence) -> Result<MergeSummary, PkiError> {
        let mut next = self.clone();
        let mut summary = MergeSummary::default();
        match next.merge_inner(evidence, &mut summary) {
            Ok(()) => {
                *self = next;
                tracing::info!(name: "dss.merge", outcome = "merged", "dss evidence merged");
                Ok(summary)
            }
            Err(error) => {
                tracing::info!(
                    name: "dss.merge",
                    outcome = "limit",
                    reason = error.reason.as_str(),
                    "dss merge refused"
                );
                Err(error)
            }
        }
    }

    /// Snapshot for writing a new `/DSS` revision. Optional VRI entries are carried over.
    pub fn to_evidence(&self) -> DssEvidence {
        DssEvidence {
            certs: self.certs.clone(),
            ocsps: self.ocsps.clone(),
            crls: self.crls.clone(),
            vri: self.vri.clone(),
        }
    }

    /// Every stored certificate, parsed.
    pub fn certificates(&self) -> Vec<Certificate> {
        path::parse_pool(self.certs.iter().map(Vec::as_slice))
    }

    /// Stored certificates whose subject matches `cert`'s issuer.
    pub fn issuer_candidates(&self, cert: &Certificate) -> Vec<Certificate> {
        self.certificates()
            .into_iter()
            .filter(|candidate| candidate.subject() == cert.issuer())
            .collect()
    }
}

/// Borrowed DER streams gathered from one or more DSS snapshots.
#[derive(Clone, Debug, Default)]
pub(crate) struct Streams<'a> {
    pub certs: Vec<&'a [u8]>,
    pub ocsps: Vec<&'a [u8]>,
    pub crls: Vec<&'a [u8]>,
}

impl<'a> Streams<'a> {
    /// Add every stream of `evidence`, including VRI material.
    pub fn add(&mut self, evidence: &'a DssEvidence) {
        self.add_lists(&evidence.certs, &evidence.ocsps, &evidence.crls);
        for vri in evidence.vri.values() {
            self.add_vri(vri);
        }
    }

    pub fn add_vri(&mut self, vri: &'a VriEvidence) {
        self.add_lists(&vri.certs, &vri.ocsps, &vri.crls);
    }

    fn add_lists(&mut self, certs: &'a [Vec<u8>], ocsps: &'a [Vec<u8>], crls: &'a [Vec<u8>]) {
        self.certs.extend(certs.iter().map(Vec::as_slice));
        self.ocsps.extend(ocsps.iter().map(Vec::as_slice));
        self.crls.extend(crls.iter().map(Vec::as_slice));
    }
}

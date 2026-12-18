//! Revision-aware PAdES verification: B-B, B-T, offline B-LT and B-LTA.
//!
//! Each signature is judged against the bytes it covered. Integrity, current trust,
//! historical trust, trusted time, revocation and profile are computed independently, and
//! a profile is only claimed when every lower level is independently proven:
//!
//! * B-B: a valid CMS signature with PAdES baseline attributes.
//! * B-T: plus a valid RFC 3161 signature timestamp over the signature value whose TSA is
//!   trusted at `genTime` and is still relied upon now (valid, or re-stamped).
//! * B-LT: plus valid revocation status for the whole signer chain found in the DSS alone.
//! * B-LTA: plus a valid `/DocTimeStamp` in a later revision whose own signed DSS
//!   independently proves the status of the whole signer chain.
//!
//! Every timestamp, signature or document, counts only while its TSA chain is unrevoked.
//!
//! Incomplete or unverifiable evidence lowers the result; it is never elevated.

use crate::asn1::oid;
use crate::cms;
use crate::dss::Streams;
use crate::path::{self, Certificate, Purpose, TrustSnapshot};
use crate::revocation::{self, RevocationCheck, RevocationPolicy, RevocationSources};
use crate::tsa::{self, TimestampBinding, VerifiedToken};
use crate::{
    CryptoCheckOutcome, DssEvidence, EvidenceVerifier, PadesProfile, PkiError, SignatureKind,
    SignedSlices, TrustPolicy, UnixTime, VerificationReason, VerificationStatus,
};
use const_oid::ObjectIdentifier;
use maktab_crypto::sign::sha256_slices;
use maktab_protocol::sign::{EvidenceAgeBucket, LaterChanges, RevisionReport};

/// Validation inputs. `trust` is the only source of trust; `now` is the validation clock.
#[derive(Clone, Debug)]
pub struct VerifierConfig {
    pub trust: TrustSnapshot,
    pub now: UnixTime,
    pub trust_policy: TrustPolicy,
    pub revocation: RevocationPolicy,
    /// Accepted TSA policies; empty accepts any policy of a trusted TSA.
    pub timestamp_policies: Vec<ObjectIdentifier>,
}

impl VerifierConfig {
    /// Historical acceptance (`AtTrustedTime`) with the default revocation policy.
    pub fn new(trust: TrustSnapshot, now: UnixTime) -> Self {
        Self {
            trust,
            now,
            trust_policy: TrustPolicy::AtTrustedTime,
            revocation: RevocationPolicy::default(),
            timestamp_policies: Vec::new(),
        }
    }
}

/// A document timestamp that verified and whose TSA chain is not revoked.
#[derive(Clone, Copy, Debug)]
struct Stamp<'a> {
    revision: usize,
    gen_time: u64,
    not_after: u64,
    current_valid: bool,
    /// The DSS inside the revision this timestamp covers.
    signed_dss: Option<&'a DssEvidence>,
}

/// Archive chain: each stamp is relied upon now when its TSA is valid now, or when a later
/// relied-upon stamp was applied while this stamp's TSA chain was still valid.
fn protection(stamps: &[Stamp<'_>]) -> Vec<bool> {
    let mut order: Vec<usize> = (0..stamps.len()).collect();
    order.sort_by_key(|&index| std::cmp::Reverse(stamps[index].revision));
    let mut protected = vec![false; stamps.len()];
    for index in order {
        let stamp = stamps[index];
        let relied = stamp.current_valid
            || later_protects(
                stamp.revision,
                stamp.gen_time,
                stamp.not_after,
                stamps,
                &protected,
            );
        protected[index] = relied;
    }
    protected
}

fn later_protects(
    revision: usize,
    gen_time: u64,
    not_after: u64,
    stamps: &[Stamp<'_>],
    protected: &[bool],
) -> bool {
    stamps.iter().zip(protected).any(|(later, &relied)| {
        relied && later.revision > revision && (gen_time..=not_after).contains(&later.gen_time)
    })
}

fn first_reason(
    candidates: &[(VerificationStatus, Option<VerificationReason>)],
) -> Option<VerificationReason> {
    candidates
        .iter()
        .find(|(status, reason)| !status.is_valid() && reason.is_some())
        .and_then(|(_, reason)| *reason)
}

/// Revision-aware PAdES verifier. Holds no keys; verification is network-free.
#[derive(Clone, Debug)]
pub struct PadesVerifier {
    config: VerifierConfig,
}

impl PadesVerifier {
    pub fn new(config: VerifierConfig) -> Self {
        Self { config }
    }

    pub const fn config(&self) -> &VerifierConfig {
        &self.config
    }

    /// Verify every signature and document timestamp of one document, in revision order.
    /// Later document timestamps are taken into account for B-LTA and archive renewal.
    pub fn verify_document(&self, items: &[SignedSlices<'_>]) -> Vec<CryptoCheckOutcome> {
        let mut stamps = Vec::new();
        let mut doc_results: Vec<Option<Result<VerifiedToken, PkiError>>> = vec![None; items.len()];
        for (index, item) in items.iter().enumerate() {
            if item.kind != SignatureKind::DocTimeStamp {
                continue;
            }
            let result = self.verify_doc_timestamp(item);
            if let Ok(token) = &result {
                // A revoked TSA cannot extend the archive chain.
                if self
                    .tsa_revocation(token, &Self::streams(item))
                    .status
                    .is_valid()
                {
                    stamps.push(Stamp {
                        revision: item.revision_index,
                        gen_time: token.gen_time().secs().min(self.config.now.secs()),
                        not_after: token.tsa_not_after().secs(),
                        current_valid: token.tsa_current().is_valid(),
                        signed_dss: item.signed_dss,
                    });
                }
            }
            doc_results[index] = Some(result);
        }
        let protected = protection(&stamps);
        let mut outcomes = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            let (outcome, newest) = match doc_results[index].take() {
                Some(result) => self.doc_timestamp_outcome(item, result, &stamps, &protected),
                None => self.signature_outcome(item, &stamps, &protected),
            };
            self.record(item, &outcome, newest);
            outcomes.push(outcome);
        }
        outcomes
    }

    fn record(&self, item: &SignedSlices<'_>, outcome: &CryptoCheckOutcome, newest: Option<u64>) {
        let now = self.config.now.secs();
        let bucket = EvidenceAgeBucket::from_age_secs(newest.map(|at| now.saturating_sub(at)));
        tracing::info!(
            name: "verify.revision",
            revision = item.revision_index as u64,
            policy_version = self.config.trust.policy_version(),
            trust_version = self.config.trust.version(),
            kind = item.kind.as_str(),
            profile = outcome.profile.as_str(),
            outcome = outcome.status().as_str(),
            reason = outcome.reason.map_or("none", VerificationReason::as_str),
            evidence_age_bucket = bucket.as_str(),
            "revision verified"
        );
    }

    fn streams<'a>(item: &SignedSlices<'a>) -> Streams<'a> {
        let mut streams = Streams::default();
        if let Some(dss) = item.dss {
            streams.add(dss);
        }
        if let Some(dss) = item.signed_dss {
            streams.add(dss);
        }
        if let Some(vri) = item.vri {
            streams.add_vri(vri);
        }
        streams
    }

    fn verify_doc_timestamp(&self, item: &SignedSlices<'_>) -> Result<VerifiedToken, PkiError> {
        let digest = sha256_slices(&[item.before, item.after]);
        if digest.0 != item.range_digest {
            return Err(PkiError::invalid(VerificationReason::StructureInvalid));
        }
        let der = cms::parse_envelope(item.cms_der)?;
        let streams = Self::streams(item);
        let pool = path::parse_pool(streams.certs.iter().copied());
        let mut binding = TimestampBinding::new(digest);
        binding.policies = self.config.timestamp_policies.clone();
        tsa::verify_token(der, &binding, &self.config.trust, &pool, self.config.now)
    }

    fn tsa_revocation(&self, token: &VerifiedToken, streams: &Streams<'_>) -> RevocationCheck {
        let sources = RevocationSources {
            ocsps: streams.ocsps.clone(),
            crls: streams.crls.clone(),
        };
        let pool = path::parse_pool(streams.certs.iter().copied());
        let now = self.config.now.secs();
        let proven_time = token.gen_time().secs().min(now);
        // Evaluate each link independently so a missing status on the TSA leaf (when
        // `!require_tsa_status`) cannot mask a hold, unknown, or stale status on an
        // intermediate CA.
        let mut combined: Option<RevocationCheck> = None;
        for pair in token.tsa_chain().windows(2) {
            let mut check = revocation::check_certificate(
                &pair[0],
                &pair[1],
                &sources,
                &pool,
                &self.config.revocation,
                Some(proven_time),
                now,
            );
            if check.reason == Some(VerificationReason::RevocationMissing)
                && !self.config.revocation.require_tsa_status
            {
                check = RevocationCheck {
                    status: VerificationStatus::Valid,
                    reason: None,
                    newest: check.newest,
                };
            }
            combined = Some(match combined {
                None => check,
                Some(previous) => {
                    let worse = check.status.severity() > previous.status.severity();
                    RevocationCheck {
                        status: previous.status.worst(check.status),
                        reason: if worse {
                            check.reason
                        } else {
                            previous.reason.or(check.reason)
                        },
                        newest: previous.newest.max(check.newest),
                    }
                }
            });
        }
        combined.unwrap_or(RevocationCheck {
            status: VerificationStatus::NotChecked,
            reason: None,
            newest: None,
        })
    }

    fn doc_timestamp_outcome(
        &self,
        item: &SignedSlices<'_>,
        result: Result<VerifiedToken, PkiError>,
        stamps: &[Stamp<'_>],
        protected: &[bool],
    ) -> (CryptoCheckOutcome, Option<u64>) {
        let policy = self.config.trust_policy;
        let token = match result {
            Ok(token) => token,
            Err(error) => return (CryptoCheckOutcome::failed(policy, error), None),
        };
        let relied = stamps
            .iter()
            .zip(protected)
            .find(|(stamp, _)| stamp.revision == item.revision_index)
            .is_some_and(|(_, &relied)| relied);
        let historical = if relied {
            (VerificationStatus::Valid, None)
        } else {
            (
                VerificationStatus::Indeterminate,
                Some(VerificationReason::TimestampUntrusted),
            )
        };
        let current = if token.tsa_current().is_valid() {
            (VerificationStatus::Valid, None)
        } else {
            (
                token.tsa_current(),
                Some(VerificationReason::CertificateExpired),
            )
        };
        let streams = Self::streams(item);
        let revocation = self.tsa_revocation(&token, &streams);
        let mut outcome = CryptoCheckOutcome::not_checked(policy);
        outcome.integrity = VerificationStatus::Valid;
        outcome.trusted_time = VerificationStatus::Valid;
        outcome.current_trust = current.0;
        outcome.historical_trust = historical.0;
        outcome.revocation = revocation.status;
        outcome.proven_time = Some(UnixTime(
            token.gen_time().secs().min(self.config.now.secs()),
        ));
        outcome.profile = if relied && revocation.status.is_valid() {
            PadesProfile::BLTA
        } else {
            PadesProfile::Unknown
        };
        let governing = match policy {
            TrustPolicy::Current => current,
            TrustPolicy::AtTrustedTime => historical,
            TrustPolicy::Both if current.0.severity() > historical.0.severity() => current,
            TrustPolicy::Both => historical,
        };
        outcome.reason = first_reason(&[
            governing,
            (revocation.status, revocation.reason),
            current,
            historical,
        ]);
        (outcome, revocation.newest)
    }

    /// Trusted time from signature timestamps: the earliest relied-upon `genTime` of a
    /// token whose TSA chain is unrevoked. A TSA clock up to
    /// [`tsa::MAX_TSA_CLOCK_SKEW_SECS`] ahead proves existence no later than `now`.
    fn signature_time(
        &self,
        item: &SignedSlices<'_>,
        view: &cms::SignedDataView,
        pool: &[Certificate],
        streams: &Streams<'_>,
        stamps: &[Stamp<'_>],
        protected: &[bool],
    ) -> (VerificationStatus, Option<VerificationReason>, Option<u64>) {
        let tokens = &view.signer.timestamp_tokens;
        if tokens.is_empty() {
            return (
                VerificationStatus::Indeterminate,
                Some(VerificationReason::TimestampMissing),
                None,
            );
        }
        let mut binding = TimestampBinding::for_signature(&view.signer.signature);
        binding.policies = self.config.timestamp_policies.clone();
        let mut best: Option<u64> = None;
        let mut failure = PkiError::indeterminate(VerificationReason::TimestampUntrusted);
        for token in tokens {
            match tsa::verify_token(token, &binding, &self.config.trust, pool, self.config.now) {
                Ok(verified) => {
                    let revocation = self.tsa_revocation(&verified, streams);
                    if !revocation.status.is_valid() {
                        let error = PkiError {
                            status: revocation.status,
                            reason: revocation
                                .reason
                                .unwrap_or(VerificationReason::TimestampUntrusted),
                        };
                        if error.status.severity() >= failure.status.severity() {
                            failure = error;
                        }
                        continue;
                    }
                    let gen_time = verified.gen_time().secs().min(self.config.now.secs());
                    let relied = verified.tsa_current().is_valid()
                        || later_protects(
                            item.revision_index,
                            gen_time,
                            verified.tsa_not_after().secs(),
                            stamps,
                            protected,
                        );
                    if relied {
                        best = Some(best.map_or(gen_time, |earlier| earlier.min(gen_time)));
                    }
                }
                Err(error) => {
                    if error.status.severity() >= failure.status.severity() {
                        failure = error;
                    }
                }
            }
        }
        match best {
            Some(at) => (VerificationStatus::Valid, None, Some(at)),
            None => (failure.status, Some(failure.reason), None),
        }
    }

    /// True when `dss` alone, as covered by a document timestamp, proves the status of every
    /// certificate of `chain` at `proven`.
    fn archived_status(
        &self,
        dss: &DssEvidence,
        chain: &[Certificate],
        proven: Option<u64>,
    ) -> bool {
        let mut streams = Streams::default();
        streams.add(dss);
        let pool = path::parse_pool(streams.certs.iter().copied());
        let sources = RevocationSources {
            ocsps: streams.ocsps,
            crls: streams.crls,
        };
        !sources.is_empty()
            && revocation::check_chain(
                chain,
                &sources,
                &pool,
                &self.config.revocation,
                proven,
                self.config.now.secs(),
            )
            .status
            .is_valid()
    }

    fn signature_outcome(
        &self,
        item: &SignedSlices<'_>,
        stamps: &[Stamp<'_>],
        protected: &[bool],
    ) -> (CryptoCheckOutcome, Option<u64>) {
        let config = &self.config;
        let policy = config.trust_policy;
        let now = config.now.secs();
        let failed = |error| (CryptoCheckOutcome::failed(policy, error), None);
        let digest = sha256_slices(&[item.before, item.after]);
        if digest.0 != item.range_digest {
            return failed(PkiError::invalid(VerificationReason::StructureInvalid));
        }
        let view = match cms::parse_envelope(item.cms_der).and_then(cms::parse_signed_data) {
            Ok(view) => view,
            Err(error) => return failed(error),
        };
        if view.econtent.is_some() {
            return failed(PkiError::invalid(VerificationReason::EncapsulatedContent));
        }
        if view.econtent_type != oid::DATA.as_bytes() {
            return failed(PkiError::invalid(VerificationReason::ContentTypeMismatch));
        }
        let streams = Self::streams(item);
        let pool = path::parse_pool(
            view.certificates
                .iter()
                .map(Vec::as_slice)
                .chain(streams.certs.iter().copied()),
        );
        let signer = match cms::verify_signer(&view, &oid::DATA, &digest, &pool) {
            Ok(signer) => signer,
            Err(error) => return failed(error),
        };

        let (trusted_time, time_reason, proven) =
            self.signature_time(item, &view, &pool, &streams, stamps, protected);
        let path =
            path::validate_path(&signer, &pool, &config.trust, Purpose::Signing, now, proven);

        let dss_sources = RevocationSources {
            ocsps: streams.ocsps.clone(),
            crls: streams.crls.clone(),
        };
        let (revocation, long_term) = if path.chain.len() < 2 {
            (
                RevocationCheck {
                    status: VerificationStatus::NotChecked,
                    reason: None,
                    newest: None,
                },
                false,
            )
        } else {
            // CRLs embedded in the CMS always count: a revocation there is never hidden
            // by good status in the DSS.
            let mut all = dss_sources.clone();
            all.crls.extend(view.crls.iter().map(Vec::as_slice));
            let combined =
                revocation::check_chain(&path.chain, &all, &pool, &config.revocation, proven, now);
            // B-LT additionally needs the DSS alone to prove the status.
            let offline = revocation::check_chain(
                &path.chain,
                &dss_sources,
                &pool,
                &config.revocation,
                proven,
                now,
            );
            let long_term =
                combined.status.is_valid() && offline.status.is_valid() && !dss_sources.is_empty();
            (combined, long_term)
        };

        let baseline = !view.signer.signing_time;
        let timed = trusted_time.is_valid();
        let lt = timed && long_term && revocation.status.is_valid();
        let lta = lt
            && stamps.iter().zip(protected).any(|(stamp, &relied)| {
                relied
                    && stamp.revision > item.revision_index
                    && stamp
                        .signed_dss
                        .is_some_and(|dss| self.archived_status(dss, &path.chain, proven))
            });
        let profile = match (baseline, timed, lt, lta) {
            (false, ..) => PadesProfile::Unknown,
            (true, _, _, true) => PadesProfile::BLTA,
            (true, _, true, false) => PadesProfile::BLT,
            (true, true, false, false) => PadesProfile::BT,
            (true, false, false, false) => PadesProfile::BB,
        };

        let current = (path.current, path.current_reason);
        let historical = (path.historical, path.historical_reason);
        let governing = match policy {
            TrustPolicy::Current => current,
            TrustPolicy::AtTrustedTime => historical,
            TrustPolicy::Both if current.0.severity() > historical.0.severity() => current,
            TrustPolicy::Both => historical,
        };
        let non_baseline = if baseline {
            (VerificationStatus::Valid, None)
        } else {
            (
                VerificationStatus::Indeterminate,
                Some(VerificationReason::SigningTimeAttribute),
            )
        };
        let outcome = CryptoCheckOutcome {
            integrity: VerificationStatus::Valid,
            current_trust: path.current,
            historical_trust: path.historical,
            trust_policy: policy,
            trusted_time,
            revocation: revocation.status,
            profile,
            reason: first_reason(&[
                governing,
                (trusted_time, time_reason),
                (revocation.status, revocation.reason),
                current,
                historical,
                non_baseline,
            ]),
            proven_time: proven.map(UnixTime),
        };
        (outcome, revocation.newest)
    }
}

impl EvidenceVerifier for PadesVerifier {
    /// Single-signature entry point used by Wathaeq. Without the rest of the document it
    /// cannot see later document timestamps, so it never reports more than B-LT.
    fn verify(&self, slices: SignedSlices<'_>) -> CryptoCheckOutcome {
        self.verify_document(core::slice::from_ref(&slices))
            .pop()
            .unwrap_or(CryptoCheckOutcome::not_checked(self.config.trust_policy))
    }
}

/// Combine structural PDF results with the cryptographic outcome into the wire report.
pub fn revision_report(
    slices: &SignedSlices<'_>,
    outcome: &CryptoCheckOutcome,
    structure: VerificationStatus,
    changes: LaterChanges,
    covers_whole_document: bool,
) -> RevisionReport {
    // A structure that was not checked is not a structural failure.
    let structure_failure = match structure {
        VerificationStatus::NotChecked => VerificationStatus::Valid,
        other => other,
    };
    let reason = first_reason(&[
        (
            structure_failure,
            Some(VerificationReason::StructureInvalid),
        ),
        (
            changes.status(),
            Some(if changes == LaterChanges::Disallowed {
                VerificationReason::DisallowedChange
            } else {
                VerificationReason::UnverifiableChange
            }),
        ),
    ])
    .or(outcome.reason);
    RevisionReport {
        revision: u32::try_from(slices.revision_index).unwrap_or(u32::MAX),
        kind: slices.kind,
        byte_range: slices.byte_range.map(|value| value as u64),
        covers_whole_document,
        structure,
        integrity: outcome.integrity,
        changes,
        current_trust: outcome.current_trust,
        historical_trust: outcome.historical_trust,
        trust_policy: outcome.trust_policy,
        trusted_time: outcome.trusted_time,
        revocation: outcome.revocation,
        profile: outcome.profile,
        reason,
    }
}

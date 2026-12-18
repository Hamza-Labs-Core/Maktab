use super::*;
use alloc::vec;
use alloc::vec::Vec;
use serde_json::{json, Value};
use uuid::Uuid;

fn valid_revision(revision: u32) -> RevisionReport {
    RevisionReport {
        revision,
        kind: SignatureKind::Approval,
        byte_range: [0, 100, 300, 50],
        covers_whole_document: false,
        structure: VerificationStatus::Valid,
        integrity: VerificationStatus::Valid,
        changes: LaterChanges::AllowedFormOrSignature,
        current_trust: VerificationStatus::Indeterminate,
        historical_trust: VerificationStatus::Valid,
        trust_policy: TrustPolicy::AtTrustedTime,
        trusted_time: VerificationStatus::Valid,
        revocation: VerificationStatus::Valid,
        profile: PadesProfile::BLT,
        reason: Some(VerificationReason::CertificateExpired),
    }
}

#[test]
fn codes_round_trip_and_are_unique_snake_case() {
    let mut seen = Vec::new();
    for reason in VerificationReason::ALL {
        let code = reason.as_str();
        assert!(code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'));
        assert_eq!(VerificationReason::from_code(code), Some(*reason));
        assert_eq!(json!(reason), code);
        assert!(!seen.contains(&code), "duplicate reason code");
        seen.push(code);
    }
    for profile in PadesProfile::ALL {
        assert_eq!(PadesProfile::from_code(profile.as_str()), Some(*profile));
        assert_eq!(json!(profile), profile.as_str());
    }
    assert_eq!(json!(PadesProfile::BLTA), "b_lta");
    assert_eq!(json!(SignatureKind::DocTimeStamp), "doc_timestamp");
    assert_eq!(json!(TrustPolicy::AtTrustedTime), "at_trusted_time");
    assert_eq!(json!(LaterChanges::AllowedFormOrSignature), "allowed");
    assert_eq!(VerificationReason::from_code("Status_Stale"), None);
    assert_eq!(
        EvidenceAgeBucket::from_age_secs(Some(2 * 86_400)),
        EvidenceAgeBucket::Le7d
    );
    assert_eq!(
        EvidenceAgeBucket::from_age_secs(None),
        EvidenceAgeBucket::None
    );
}

#[test]
fn severity_matches_wathaeq_and_never_upgrades() {
    use VerificationStatus::*;
    let order = [Valid, NotChecked, Unsupported, Indeterminate, Invalid];
    for pair in order.windows(2) {
        assert!(pair[0].severity() < pair[1].severity());
        assert_eq!(pair[0].worst(pair[1]), pair[1]);
        assert_eq!(pair[1].worst(pair[0]), pair[1]);
    }
}

#[test]
fn revision_status_fails_closed_per_trust_policy() {
    let mut report = valid_revision(2);
    assert!(report.is_fully_verified());
    report.trust_policy = TrustPolicy::Current;
    assert_eq!(report.status(), VerificationStatus::Indeterminate);
    report.trust_policy = TrustPolicy::Both;
    assert_eq!(report.status(), VerificationStatus::Indeterminate);
    report.trust_policy = TrustPolicy::AtTrustedTime;
    report.trusted_time = VerificationStatus::NotChecked;
    assert_eq!(report.status(), VerificationStatus::NotChecked);
    report.trusted_time = VerificationStatus::Valid;
    report.changes = LaterChanges::Disallowed;
    assert_eq!(report.status(), VerificationStatus::Invalid);
    report.changes = LaterChanges::Unverifiable;
    assert_eq!(report.status(), VerificationStatus::Indeterminate);
    let structural = RevisionReport::not_checked(0, SignatureKind::Approval);
    assert!(!structural.is_fully_verified());
}

#[test]
fn aggregate_is_not_checked_when_empty_and_worst_otherwise() {
    assert_eq!(
        SignatureReport::new(Vec::new()).overall(),
        VerificationStatus::NotChecked
    );
    let mut revoked = valid_revision(3);
    revoked.revocation = VerificationStatus::Invalid;
    revoked.reason = Some(VerificationReason::RevokedBeforeSigning);
    let report = SignatureReport::new(vec![valid_revision(1), revoked]);
    assert_eq!(report.overall(), VerificationStatus::Invalid);
    assert_eq!(
        SignatureReport::new(vec![valid_revision(1)]).overall(),
        VerificationStatus::Valid
    );
}

#[test]
fn received_reports_cannot_claim_a_better_overall() {
    let mut stale = valid_revision(3);
    stale.revocation = VerificationStatus::Indeterminate;
    stale.reason = Some(VerificationReason::StatusStale);
    let report = SignatureReport::new(vec![stale]);
    let mut value = serde_json::to_value(&report).unwrap();
    assert_eq!(value["overall"], "indeterminate");
    assert_eq!(
        serde_json::from_value::<SignatureReport>(value.clone()).unwrap(),
        report
    );
    value["overall"] = Value::from("valid");
    assert!(serde_json::from_value::<SignatureReport>(value).is_err());
}

#[test]
fn verification_wire_shapes_match_the_story() {
    let artifact = ArtifactId(Uuid::from_u128(0xa1));
    let request: VerificationRequest = serde_json::from_value(json!({
        "artifact": "00000000-0000-0000-0000-0000000000a1",
        "version": 7
    }))
    .unwrap();
    assert_eq!(request.artifact, artifact);
    assert!(request.is_well_formed());
    assert!(serde_json::from_value::<VerificationRequest>(json!({
        "artifact": "00000000-0000-0000-0000-0000000000a1",
        "version": 7,
        "trust": "embedded"
    }))
    .is_err());

    let mut revision = valid_revision(3);
    revision.revocation = VerificationStatus::Indeterminate;
    revision.reason = Some(VerificationReason::StatusStale);
    let digest = ArtifactDigest([0xab; 32]);
    let response = VerificationResponse::new(digest, SignatureReport::new(vec![revision]));
    let value = serde_json::to_value(&response).unwrap();
    assert_eq!(value["digest"], "ab".repeat(32));
    assert_eq!(value["overall"], "indeterminate");
    assert_eq!(value["signatures"][0]["revision"], 3);
    assert_eq!(value["signatures"][0]["integrity"], "valid");
    assert_eq!(value["signatures"][0]["changes"], "allowed");
    assert_eq!(value["signatures"][0]["reason"], "status_stale");
    assert_eq!(
        serde_json::from_value::<VerificationResponse>(value.clone()).unwrap(),
        response
    );
    let mut upper = value.clone();
    upper["digest"] = Value::from("AB".repeat(32));
    assert!(serde_json::from_value::<VerificationResponse>(upper).is_err());
    let mut forged = value;
    forged["overall"] = Value::from("valid");
    assert!(serde_json::from_value::<VerificationResponse>(forged).is_err());
    assert!(!alloc::format!("{digest:?}").contains("abab"));

    let event = VerificationFinishedEvent {
        artifact,
        outcome: VerificationStatus::Indeterminate,
    };
    assert_eq!(
        serde_json::to_value(event).unwrap(),
        json!({
            "type": "verification.finished",
            "artifact": "00000000-0000-0000-0000-0000000000a1",
            "outcome": "indeterminate"
        })
    );
    let parsed: VerificationFinishedEvent = serde_json::from_value(json!({
        "type": "verification.finished",
        "artifact": "00000000-0000-0000-0000-0000000000a1",
        "outcome": "indeterminate"
    }))
    .unwrap();
    assert_eq!(parsed, event);
}

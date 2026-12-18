use super::*;
use alloc::format;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

fn round_trip<T: Serialize + DeserializeOwned + PartialEq + core::fmt::Debug>(value: T) {
    let bytes = serde_json::to_vec(&value).unwrap();
    assert_eq!(serde_json::from_slice::<T>(&bytes).unwrap(), value);
}

#[test]
fn region_codes_and_hosts_are_canonical() {
    for (region, code, host) in [
        (HomeRegion::MeKsa, "me-ksa", "me.maktab.hamzalabs.dev"),
        (HomeRegion::Eu, "eu", "eu.maktab.hamzalabs.dev"),
        (HomeRegion::Us, "us", "us.maktab.hamzalabs.dev"),
        (HomeRegion::Ae, "ae", "ae.maktab.hamzalabs.dev"),
    ] {
        assert_eq!(region.hostname(), host);
        assert_eq!(region.as_str(), code);
        assert_eq!(json!(region), code);
        round_trip(region);
    }
    assert!(serde_json::from_value::<HomeRegion>(json!("me")).is_err());
}

fn ksa() -> Value {
    json!({
        "region": "me-ksa",
        "storage_url": "https://me.maktab.hamzalabs.dev/storage",
        "backup_url": "https://me.maktab.hamzalabs.dev/backup",
        "telemetry_url": "https://me.maktab.hamzalabs.dev/telemetry"
    })
}

#[test]
fn approved_endpoints_survive_startup() {
    let config: RegionConfig = serde_json::from_value(ksa()).unwrap();
    assert_eq!(config.region(), HomeRegion::MeKsa);
    assert_eq!(config.validate_residency(), Ok(()));
    assert_eq!(json!(config), ksa());
    round_trip(config);
}

#[test]
fn ksa_rejects_unapproved_destinations_for_every_service() {
    for service in ["storage", "backup", "telemetry"] {
        let key = format!("{service}_url");
        for origin in [
            "https://r2.cloudflarestorage.com",
            "https://bucket.eu.r2.cloudflarestorage.com",
            "https://ACCOUNT.R2.CLOUDFLARESTORAGE.COM",
            "https://eu.maktab.hamzalabs.dev",
            "https://us.maktab.hamzalabs.dev",
            "https://ae.maktab.hamzalabs.dev",
            "https://maktab.hamzalabs.dev",
            "https://me.maktab.hamzalabs.dev.evil.example",
            "https://me.maktab.hamzalabs.dev@foreign.example",
            "https://riyadh-1.untrusted.sa",
            "https://me.maktab.hamzalabs.dev:444",
            "http://me.maktab.hamzalabs.dev",
            "https://127.0.0.1",
            "https://[::1]",
            "not a URL",
        ] {
            let mut config = ksa();
            config[&key] = json!(format!("{origin}/{service}"));
            assert!(
                serde_json::from_value::<RegionConfig>(config).is_err(),
                "{key}: {origin}"
            );
        }
        for suffix in [
            "?url=https://foreign.example",
            "#fragment",
            "/../other",
            "\n",
            "%00",
        ] {
            let mut config = ksa();
            config[&key] = json!(format!("https://me.maktab.hamzalabs.dev/{service}{suffix}"));
            assert!(serde_json::from_value::<RegionConfig>(config).is_err());
        }
        let mut config = ksa();
        config.as_object_mut().unwrap().remove(&key);
        assert!(serde_json::from_value::<RegionConfig>(config).is_err());
    }
}

#[test]
fn startup_rejects_extra_sinks_and_wrong_purpose() {
    let mut config = ksa();
    config["fallback_url"] = json!("https://foreign.example");
    assert!(serde_json::from_value::<RegionConfig>(config).is_err());
    let mut config = ksa();
    config["backup_url"] = config["storage_url"].clone();
    assert!(serde_json::from_value::<RegionConfig>(config).is_err());
    assert_eq!(
        RegionConfig::new(
            HomeRegion::MeKsa,
            String::new(),
            String::new(),
            String::new()
        )
        .err(),
        Some(MaktabErrorCode::ResidencyViolation)
    );
}

#[test]
fn eu_and_us_allow_their_own_r2_storage() {
    for region in [HomeRegion::Eu, HomeRegion::Us] {
        let host = region.hostname();
        let config = RegionConfig::new(
            region,
            "https://account.r2.cloudflarestorage.com".into(),
            format!("https://{host}/backup"),
            format!("https://{host}/telemetry"),
        )
        .unwrap();
        round_trip(config);
    }
}

#[test]
fn updates_cannot_convert_either_mode_or_relocate_a_workspace() {
    use EncryptionMode::{Standard, Vault};
    for mode in [Standard, Vault] {
        assert_eq!(mode.validate_update(mode), Ok(()));
        round_trip(mode);
    }
    assert_eq!(
        Standard.validate_update(Vault),
        Err(MaktabErrorCode::ImmutableEncryptionMode)
    );
    assert_eq!(
        Vault.validate_update(Standard),
        Err(MaktabErrorCode::ImmutableEncryptionMode)
    );
    assert_eq!(HomeRegion::MeKsa.validate_update(HomeRegion::MeKsa), Ok(()));
    assert_eq!(
        HomeRegion::MeKsa.validate_update(HomeRegion::Eu),
        Err(MaktabErrorCode::ImmutableHomeRegion)
    );
    assert!(serde_json::from_value::<EncryptionMode>(json!("unknown")).is_err());
}

#[test]
fn wire_types_round_trip_without_granting_unknown_roles() {
    for app in [
        AppType::Wathaeq,
        AppType::Nosos,
        AppType::Jadawel,
        AppType::Shara2e7,
        AppType::Rosoom,
    ] {
        round_trip(app);
    }
    round_trip(WorkspaceRole::Admin);
    round_trip(DocumentRole::Commenter);
    round_trip(SigningAssurance::ElectronicAcceptance);
    round_trip(SigningAssurance::SaudiRegulated);
    round_trip(AuditEvent::DocumentCreated);
    round_trip(MaktabErrorCode::ResidencyViolation);
    assert!(serde_json::from_value::<DocumentRole>(json!("signer")).is_err());
    assert!(serde_json::from_value::<WorkspaceRole>(json!("superuser")).is_err());
    let id = uuid::Uuid::from_u128(123);
    round_trip(RequestId(id));
    round_trip(TenantId(id));
    round_trip(WorkspaceId(id));
    round_trip(DocumentId(id));
    round_trip(ActorId(id));
    round_trip(OperationId(id));
    assert!(serde_json::from_value::<ActorId>(json!("name@example.com")).is_err());
}

//! Verified app-link association files served from approved regional origins.
//!
//! - iOS: `/.well-known/apple-app-site-association` lists exact `TEAMID.bundle.id` app IDs
//!   and only the `/app/auth/callback` component.
//! - Android: `/.well-known/assetlinks.json` lists the exact package and SHA-256 signing
//!   certificate fingerprints for `handle_all_urls`.
//!
//! Configuration is validated strictly; a mismatched team, bundle, package or
//! fingerprint is not interceptable, so the OS never routes the callback to that app.

use maktab_protocol::native::APP_LINK_CALLBACK_PATH;
use serde_json::{json, Value};

pub const APPLE_ASSOCIATION_PATH: &str = "/.well-known/apple-app-site-association";
pub const ANDROID_ASSET_LINKS_PATH: &str = "/.well-known/assetlinks.json";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssociationError {
    InvalidAppleAppId,
    InvalidAndroidPackage,
    InvalidFingerprint,
    Empty,
}

/// Approved native app identities for one regional origin.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppAssociation {
    apple_app_ids: Vec<String>,
    android_package: String,
    android_fingerprints: Vec<String>,
}

fn valid_team_id(team: &str) -> bool {
    team.len() == 10
        && team
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

fn valid_reverse_dns(value: &str, allow_hyphen: bool) -> bool {
    let segments: Vec<&str> = value.split('.').collect();
    segments.len() >= 2
        && value.len() <= 255
        && segments.iter().all(|segment| {
            !segment.is_empty()
                && segment.as_bytes()[0].is_ascii_alphabetic()
                && segment.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || byte == b'_' || (allow_hyphen && byte == b'-')
                })
        })
}

/// `TEAMID.bundle.identifier`.
pub fn valid_apple_app_id(app_id: &str) -> bool {
    app_id
        .split_once('.')
        .is_some_and(|(team, bundle)| valid_team_id(team) && valid_reverse_dns(bundle, true))
}

/// Upper-case colon-separated SHA-256 fingerprint (`AA:BB:..`, 32 bytes).
pub fn valid_fingerprint(fingerprint: &str) -> bool {
    let pairs: Vec<&str> = fingerprint.split(':').collect();
    pairs.len() == 32
        && pairs.iter().all(|pair| {
            pair.len() == 2
                && pair
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte))
        })
}

impl AppAssociation {
    pub fn new(
        apple_app_ids: Vec<String>,
        android_package: String,
        android_fingerprints: Vec<String>,
    ) -> Result<Self, AssociationError> {
        if apple_app_ids.is_empty() || android_fingerprints.is_empty() {
            return Err(AssociationError::Empty);
        }
        if !apple_app_ids.iter().all(|id| valid_apple_app_id(id)) {
            return Err(AssociationError::InvalidAppleAppId);
        }
        if !valid_reverse_dns(&android_package, false) {
            return Err(AssociationError::InvalidAndroidPackage);
        }
        if !android_fingerprints.iter().all(|fp| valid_fingerprint(fp)) {
            return Err(AssociationError::InvalidFingerprint);
        }
        Ok(Self {
            apple_app_ids,
            android_package,
            android_fingerprints,
        })
    }

    /// `apple-app-site-association` body (served as `application/json`).
    pub fn apple_document(&self) -> Value {
        json!({
            "applinks": {
                "details": [{
                    "appIDs": self.apple_app_ids,
                    "components": [{ "/": APP_LINK_CALLBACK_PATH, "?": {}, "#": "" }],
                }],
            },
        })
    }

    /// `assetlinks.json` body.
    pub fn android_document(&self) -> Value {
        json!([{
            "relation": ["delegate_permission/common.handle_all_urls"],
            "target": {
                "namespace": "android_app",
                "package_name": self.android_package,
                "sha256_cert_fingerprints": self.android_fingerprints,
            },
        }])
    }

    /// Exact app ID match, as the OS performs it.
    pub fn routes_ios(&self, app_id: &str) -> bool {
        self.apple_app_ids.iter().any(|id| id == app_id)
    }

    /// Exact package and signing-certificate match, as the OS performs it.
    pub fn routes_android(&self, package: &str, fingerprint: &str) -> bool {
        self.android_package == package
            && self
                .android_fingerprints
                .iter()
                .any(|known| known == fingerprint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fingerprint(byte: u8) -> String {
        (0..32)
            .map(|_| format!("{byte:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    }

    #[test]
    fn association_files_pin_exact_identities() {
        let association = AppAssociation::new(
            vec![String::from("ABCDE12345.dev.hamzalabs.maktab")],
            String::from("dev.hamzalabs.maktab"),
            vec![fingerprint(0xAB)],
        )
        .unwrap();
        let apple = association.apple_document();
        assert_eq!(
            apple["applinks"]["details"][0]["appIDs"][0],
            "ABCDE12345.dev.hamzalabs.maktab"
        );
        assert_eq!(
            apple["applinks"]["details"][0]["components"][0]["/"],
            "/app/auth/callback"
        );
        let android = association.android_document();
        assert_eq!(android[0]["target"]["package_name"], "dev.hamzalabs.maktab");
        assert!(association.routes_ios("ABCDE12345.dev.hamzalabs.maktab"));
        assert!(!association.routes_ios("ZZZZZ99999.dev.hamzalabs.maktab"));
        assert!(!association.routes_ios("ABCDE12345.dev.hamzalabs.maktab.evil"));
        assert!(association.routes_android("dev.hamzalabs.maktab", &fingerprint(0xAB)));
        assert!(!association.routes_android("dev.hamzalabs.maktab", &fingerprint(0xAC)));
        assert!(!association.routes_android("dev.hamzalabs.evil", &fingerprint(0xAB)));
    }

    #[test]
    fn configuration_is_validated() {
        let ok_fp = fingerprint(0xAB);
        let cases = [
            (
                vec!["abcde12345.dev.hamzalabs.maktab"],
                "dev.hamzalabs.maktab",
                ok_fp.clone(),
                AssociationError::InvalidAppleAppId,
            ),
            (
                vec!["ABCDE1234.dev.hamzalabs.maktab"],
                "dev.hamzalabs.maktab",
                ok_fp.clone(),
                AssociationError::InvalidAppleAppId,
            ),
            (
                vec!["ABCDE12345"],
                "dev.hamzalabs.maktab",
                ok_fp.clone(),
                AssociationError::InvalidAppleAppId,
            ),
            (
                vec!["ABCDE12345.dev.hamzalabs.maktab"],
                "maktab",
                ok_fp.clone(),
                AssociationError::InvalidAndroidPackage,
            ),
            (
                vec!["ABCDE12345.dev.hamzalabs.maktab"],
                "dev.hamzalabs.mak-tab",
                ok_fp.clone(),
                AssociationError::InvalidAndroidPackage,
            ),
            (
                vec!["ABCDE12345.dev.hamzalabs.maktab"],
                "dev.hamzalabs.maktab",
                ok_fp.to_lowercase(),
                AssociationError::InvalidFingerprint,
            ),
            (
                vec!["ABCDE12345.dev.hamzalabs.maktab"],
                "dev.hamzalabs.maktab",
                String::from("AB:CD"),
                AssociationError::InvalidFingerprint,
            ),
        ];
        for (apple, package, fp, expected) in cases {
            let result = AppAssociation::new(
                apple.into_iter().map(String::from).collect(),
                String::from(package),
                vec![fp],
            );
            assert_eq!(result.unwrap_err(), expected);
        }
        assert_eq!(
            AppAssociation::new(
                Vec::new(),
                String::from("dev.hamzalabs.maktab"),
                vec![ok_fp]
            )
            .unwrap_err(),
            AssociationError::Empty
        );
    }
}

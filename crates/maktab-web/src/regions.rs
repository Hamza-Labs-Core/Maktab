//! Regional cloud BFF handoff allowlist for the anonymous launcher.
//!
//! The anonymous host (`app.maktab.hamzalabs.dev`) carries no session, auth, or R2 bindings.
//! Users who want cloud sync navigate directly to a fixed, allowlisted regional BFF origin
//! with `rel="noopener noreferrer"` and zero tokens, query strings, or return URLs.

use maktab_protocol::web::{
    regional_cloud_status, validate_regional_handoff_url, RegionalCloudStatus,
};
use maktab_protocol::{HomeRegion, MaktabErrorCode};

/// Static regional cloud destination shown in the right-rail chooser.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RegionalCloudTarget {
    pub region: HomeRegion,
    pub host: &'static str,
    pub origin_url: &'static str,
    pub status: RegionalCloudStatus,
    pub supports_domestic_identity_override: bool,
}

/// Ordered allowlist of regional cloud destinations rendered by the launcher.
pub const REGIONAL_TARGETS: [RegionalCloudTarget; 4] = [
    RegionalCloudTarget {
        region: HomeRegion::MeKsa,
        host: HomeRegion::MeKsa.hostname(),
        origin_url: "https://me.maktab.hamzalabs.dev",
        status: regional_cloud_status(HomeRegion::MeKsa),
        supports_domestic_identity_override: true,
    },
    RegionalCloudTarget {
        region: HomeRegion::Eu,
        host: HomeRegion::Eu.hostname(),
        origin_url: "https://eu.maktab.hamzalabs.dev",
        status: regional_cloud_status(HomeRegion::Eu),
        supports_domestic_identity_override: false,
    },
    RegionalCloudTarget {
        region: HomeRegion::Us,
        host: HomeRegion::Us.hostname(),
        origin_url: "https://us.maktab.hamzalabs.dev",
        status: regional_cloud_status(HomeRegion::Us),
        supports_domestic_identity_override: false,
    },
    RegionalCloudTarget {
        region: HomeRegion::Ae,
        host: HomeRegion::Ae.hostname(),
        origin_url: "https://ae.maktab.hamzalabs.dev",
        status: regional_cloud_status(HomeRegion::Ae),
        supports_domestic_identity_override: false,
    },
];

/// Resolve the validated direct regional BFF origin URL for an active region.
pub fn resolve_handoff_url(region: HomeRegion) -> Result<&'static str, MaktabErrorCode> {
    let target = REGIONAL_TARGETS
        .iter()
        .find(|entry| entry.region == region)
        .ok_or(MaktabErrorCode::NotFound)?;
    validate_regional_handoff_url(target.region, target.origin_url)?;
    Ok(target.origin_url)
}

/// Validate an externally supplied regional navigation target against the strict allowlist.
pub fn validate_navigation_target(
    region: HomeRegion,
    candidate_url: &str,
) -> Result<(), MaktabErrorCode> {
    validate_regional_handoff_url(region, candidate_url)
}

//! Bilingual keyboard-accessible region picker & exact-host route inventory (`S03-01`).
//!
//! Builds directly on S01-01's [`crate::regions::REGIONAL_TARGETS`] and [`crate::locale`]
//! without duplicating the regional allowlist. Guarantees:
//! - Direct fixed links to `me.`, `eu.`, and `us.` with `rel="noopener noreferrer"` and
//!   `Referrer-Policy: no-referrer`.
//! - `ae.` remains explicitly disabled (`href: None`, `aria_disabled: true`).
//! - Zero tracking, zero storage, zero login callbacks, zero geolocation, and zero R2
//!   blob routes for `me-ksa` or `ae`.

use crate::locale::{Direction, Locale, LocaleStrings};
use crate::regions::{resolve_handoff_url, REGIONAL_TARGETS};
use maktab_protocol::drive_gateway::BlobRegion;
use maktab_protocol::web::RegionalCloudStatus;
use maktab_protocol::HomeRegion;

/// Exact static anonymous shell host served by `maktab-shell`.
pub const STATIC_SHELL_HOST: &str = "app.maktab.hamzalabs.dev";
/// Exact rel attribute for anonymous regional handoff links.
pub const PICKER_LINK_REL: &str = "noopener noreferrer";
/// Exact referrer policy for anonymous regional handoff links.
pub const PICKER_REFERRER_POLICY: &str = "no-referrer";

/// Keyboard-accessible entry rendered by the anonymous bilingual region picker.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegionPickerEntry {
    pub region: HomeRegion,
    pub host: &'static str,
    pub href: Option<&'static str>,
    pub disabled: bool,
    pub label: String,
    pub aria_label: String,
    pub rel: &'static str,
    pub referrer_policy: &'static str,
    pub direction: Direction,
    /// Dedicated R2 blob gateway host (`None` for `me-ksa` and `ae`).
    pub r2_blob_host: Option<&'static str>,
}

/// Complete anonymous edge route inventory for S03-01 verification.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EdgeRouteInventory {
    pub shell_host: &'static str,
    pub blob_hosts: [&'static str; 2],
    pub active_regional_origins: [&'static str; 3],
    pub disabled_regions: [HomeRegion; 1],
}

/// Canonical three-host Cloudflare Worker deployment inventory:
/// `app.maktab.hamzalabs.dev`, `blobs.eu.maktab.hamzalabs.dev`, `blobs.us.maktab.hamzalabs.dev`.
pub const EDGE_ROUTE_INVENTORY: EdgeRouteInventory = EdgeRouteInventory {
    shell_host: STATIC_SHELL_HOST,
    blob_hosts: [BlobRegion::Eu.blob_host(), BlobRegion::Us.blob_host()],
    active_regional_origins: [
        "https://me.maktab.hamzalabs.dev",
        "https://eu.maktab.hamzalabs.dev",
        "https://us.maktab.hamzalabs.dev",
    ],
    disabled_regions: [HomeRegion::Ae],
};

/// Build the ordered bilingual region picker entries for `locale` from `REGIONAL_TARGETS`.
pub fn region_picker_entries(locale: Locale) -> Vec<RegionPickerEntry> {
    let strings = LocaleStrings::load(locale);
    let direction = locale.dir();
    REGIONAL_TARGETS
        .iter()
        .map(|target| {
            let label = match target.region {
                HomeRegion::MeKsa => strings.region_sa.clone(),
                HomeRegion::Eu => strings.region_eu.clone(),
                HomeRegion::Us => strings.region_us.clone(),
                HomeRegion::Ae => strings.region_ae.clone(),
            };
            let disabled = target.status != RegionalCloudStatus::Active;
            let href = if disabled {
                None
            } else {
                resolve_handoff_url(target.region).ok()
            };
            let aria_label = if disabled {
                format!("{label} ({}) · {}", target.host, strings.coming_soon)
            } else {
                format!("{label} ({})", target.host)
            };
            let r2_blob_host = BlobRegion::try_from(target.region)
                .ok()
                .map(BlobRegion::blob_host);
            RegionPickerEntry {
                region: target.region,
                host: target.host,
                href,
                disabled,
                label,
                aria_label,
                rel: PICKER_LINK_REL,
                referrer_policy: PICKER_REFERRER_POLICY,
                direction,
                r2_blob_host,
            }
        })
        .collect()
}

use super::{Deserialize, MaktabErrorCode, Serialize, String};
use alloc::format;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HomeRegion {
    MeKsa,
    Eu,
    Us,
    Ae,
}

impl HomeRegion {
    pub const fn hostname(self) -> &'static str {
        match self {
            Self::MeKsa => "me.maktab.hamzalabs.dev",
            Self::Eu => "eu.maktab.hamzalabs.dev",
            Self::Us => "us.maktab.hamzalabs.dev",
            Self::Ae => "ae.maktab.hamzalabs.dev",
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MeKsa => "me-ksa",
            Self::Eu => "eu",
            Self::Us => "us",
            Self::Ae => "ae",
        }
    }

    pub fn validate_update(self, requested: Self) -> Result<(), MaktabErrorCode> {
        let _span =
            tracing::debug_span!("region.validate_update", region = self.as_str()).entered();
        if self != requested {
            tracing::warn!(name: "region.change_rejected", "immutable home region");
            return Err(MaktabErrorCode::ImmutableHomeRegion);
        }
        Ok(())
    }
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoints {
    region: HomeRegion,
    storage_url: String,
    backup_url: String,
    telemetry_url: String,
}

/// Startup configuration. Both construction and deserialization enforce the same guard.
/// Endpoint values are deliberately excluded from diagnostics.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Endpoints")]
pub struct RegionConfig(Endpoints);

impl core::fmt::Debug for RegionConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RegionConfig")
            .field("region", &self.region())
            .finish_non_exhaustive()
    }
}

impl TryFrom<Endpoints> for RegionConfig {
    type Error = MaktabErrorCode;

    fn try_from(endpoints: Endpoints) -> Result<Self, Self::Error> {
        let config = Self(endpoints);
        config.validate_residency()?;
        Ok(config)
    }
}

impl RegionConfig {
    pub fn new(
        region: HomeRegion,
        storage_url: String,
        backup_url: String,
        telemetry_url: String,
    ) -> Result<Self, MaktabErrorCode> {
        Endpoints {
            region,
            storage_url,
            backup_url,
            telemetry_url,
        }
        .try_into()
    }

    pub fn region(&self) -> HomeRegion {
        self.0.region
    }
    pub fn storage_url(&self) -> &str {
        &self.0.storage_url
    }
    pub fn backup_url(&self) -> &str {
        &self.0.backup_url
    }
    pub fn telemetry_url(&self) -> &str {
        &self.0.telemetry_url
    }

    /// Pin complete Saudi service URLs. No substring or suffix match can admit R2,
    /// userinfo, redirects in query parameters, or a different port or purpose.
    /// Deployment must separately attest the network route and disable redirects.
    pub fn validate_residency(&self) -> Result<(), MaktabErrorCode> {
        let region = self.region();
        let _span =
            tracing::info_span!("region.validate_residency", region = region.as_str()).entered();
        for (service, url) in [
            ("storage", self.storage_url()),
            ("backup", self.backup_url()),
            ("telemetry", self.telemetry_url()),
        ] {
            if region == HomeRegion::MeKsa
                && url != format!("https://{}/{service}", region.hostname())
            {
                tracing::error!(name: "region.residency_rejected", service);
                return Err(MaktabErrorCode::ResidencyViolation);
            }
        }
        tracing::info!(name: "region.residency_checked", "checked regional endpoints");
        Ok(())
    }
}

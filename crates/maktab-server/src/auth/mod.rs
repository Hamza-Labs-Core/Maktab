//! Hamza Labs OIDC relying party, login transactions, CSRF and regional web sessions, plus
//! S04-02 native (desktop/mobile) PKCE, DPoP-bound regional tokens and device revocation.

pub mod account_events;
pub mod csrf;
pub mod discovery;
mod hamza;
#[cfg(all(unix, not(target_arch = "wasm32")))]
pub mod inventory;
pub mod ledger;
#[cfg(not(target_arch = "wasm32"))]
pub mod ledger_files;
pub mod native;
pub mod oidc;
#[cfg(not(target_arch = "wasm32"))]
pub mod pg_restore;
#[cfg(not(target_arch = "wasm32"))]
pub mod provider;
pub mod regional_identity;
pub mod session;
pub mod store;
pub mod transactions;

use crate::clock::Clock;
use crate::http::BackChannel;
use maktab_crypto::{RegionalKeyring, SecureRandom};
use maktab_protocol::auth::{AuthEnvironment, OrgIdentityMode};
use maktab_protocol::{ActorId, HomeRegion, TenantId, WorkspaceRole};
use session::StreamRegistry;
use std::sync::Arc;
use store::AuthStore;

/// Injected regional runtime shared by every auth component.
#[derive(Clone)]
pub struct AuthRuntime {
    pub keys: Arc<RegionalKeyring>,
    pub store: Arc<dyn AuthStore>,
    pub clock: Arc<dyn Clock>,
    pub rng: Arc<dyn SecureRandom>,
    pub backchannel: Arc<dyn BackChannel>,
    pub streams: Arc<dyn StreamRegistry>,
}

/// Opaque organization handle used on the regional host (`[a-z0-9-]{1,64}`).
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct OrgHandle(String);

impl OrgHandle {
    pub fn parse(value: &str) -> Option<Self> {
        let valid = (1..=64).contains(&value.len())
            && value
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
        if valid {
            Some(Self(value.to_owned()))
        } else {
            None
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Authoritative organization identity binding, read from regional storage before any
/// identity collection or discovery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OrgBinding {
    pub tenant: TenantId,
    pub region: HomeRegion,
    pub environment: AuthEnvironment,
    pub mode: OrgIdentityMode,
    pub binding_ver: u64,
    pub enabled: bool,
}

impl OrgBinding {
    /// Default consumer SSO on `me.` processes identity outside KSA and must say so first.
    pub fn external_identity_disclosure(&self) -> bool {
        self.region == HomeRegion::MeKsa && self.mode == OrgIdentityMode::DefaultHamzaSso
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MemberStatus {
    Active,
    Suspended,
    Removed,
}

impl MemberStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Suspended => "suspended",
            Self::Removed => "removed",
        }
    }
}

/// Organization membership. Roles come from here, never from ID token claims.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Membership {
    pub tenant: TenantId,
    pub actor: ActorId,
    pub role: WorkspaceRole,
    pub status: MemberStatus,
}

impl Membership {
    pub fn is_active(&self) -> bool {
        self.status == MemberStatus::Active
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn org_handles_are_opaque_path_segments() {
        assert!(OrgHandle::parse("acme-01").is_some());
        let long = "a".repeat(65);
        for bad in ["", "Acme", "acme/x", "acme?x", "../x", "a b", long.as_str()] {
            assert!(OrgHandle::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn only_default_me_sso_requires_external_disclosure() {
        let mut binding = OrgBinding {
            tenant: TenantId(Uuid::from_u128(1)),
            region: HomeRegion::MeKsa,
            environment: AuthEnvironment::Qa,
            mode: OrgIdentityMode::DefaultHamzaSso,
            binding_ver: 1,
            enabled: true,
        };
        assert!(binding.external_identity_disclosure());
        binding.mode = OrgIdentityMode::KsaLocalOnly;
        assert!(!binding.external_identity_disclosure());
        binding.mode = OrgIdentityMode::DefaultHamzaSso;
        binding.region = HomeRegion::Eu;
        assert!(!binding.external_identity_disclosure());
    }
}

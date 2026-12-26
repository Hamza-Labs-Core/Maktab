use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Subject {
    Organization,
    Individual,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Service {
    GlobalSign,
    ESigner,
    SaudiSeal,
    Dga,
    Ibram,
    UaePass,
    Qtsp,
}
impl Service {
    pub fn code(self) -> &'static str {
        match self {
            Self::GlobalSign => "globalsign",
            Self::ESigner => "esigner",
            Self::SaudiSeal => "saudi_seal",
            Self::Dga => "dga",
            Self::Ibram => "ibram",
            Self::UaePass => "uae_pass",
            Self::Qtsp => "qtsp",
        }
    }
    pub fn supports(self, region: HomeRegion, subject: Subject) -> bool {
        use HomeRegion::*;
        use Subject::*;
        matches!(
            (self, region, subject),
            (Self::GlobalSign | Self::ESigner, Eu | Us, _)
                | (Self::SaudiSeal, MeKsa, Organization)
                | (Self::Dga | Self::Ibram, MeKsa, Individual)
                | (Self::UaePass, Ae, Individual)
                | (Self::Qtsp, Eu, Individual)
        )
    }
    pub fn label(self, subject: Subject) -> (&'static str, &'static str) {
        match (self, subject) {
            (Self::SaudiSeal, _) => ("Electronic acceptance", "قبول إلكتروني"),
            (_, Subject::Organization) => ("Organization seal", "ختم المؤسسة"),
            (_, Subject::Individual) => ("Individual signature", "توقيع شخصي"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Authority {
    Aatl,
    Dga,
    Tdra,
    EuTrustedList,
    DomesticSeal,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Authentication {
    Nafath,
    Sop2,
    Sop3,
    ContactOtpMfa,
    Enterprise,
}

/// Each opaque deployment ID pins a single contracted endpoint, protocol
/// version, mTLS/KMS configuration, TSA, status broker and egress allowlist.
#[derive(Clone, Serialize)]
pub struct Approval {
    pub tenant: Uuid,
    pub workspace: Uuid,
    pub region: HomeRegion,
    pub deployment: Uuid,
    pub service: Service,
    pub subject: Subject,
    pub authority: Authority,
    pub authentication: Authentication,
    pub issuer: Uuid,
    pub audience: Uuid,
    pub callback: Uuid,
    pub qualified: bool,
    pub enabled: bool,
    pub version: u64,
    pub from: u64,
    pub until: u64,
    pub listing: Hash,
    pub independent_report: Hash,
    pub locations: Locations,
}
#[derive(Clone, Copy, Serialize)]
pub struct Locations {
    pub endpoint: HomeRegion,
    pub hsm: HomeRegion,
    pub identity: HomeRegion,
    pub tsa: HomeRegion,
    pub status: HomeRegion,
    pub evidence: HomeRegion,
    pub operations: HomeRegion,
}
impl Approval {
    pub fn signed_bytes(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(&("maktab.sign.approval.v1.p256-prehash", self))
            .map_err(|_| Error::Denied)
    }
    fn eligible(&self) -> bool {
        use Authentication::*;
        use Authority::{Aatl, DomesticSeal, EuTrustedList, Tdra};
        use Service::*;
        let l = self.locations;
        self.enabled
            && self.version > 0
            && self.from < self.until
            && self.listing != [0; 32]
            && self.independent_report != [0; 32]
            && [
                self.tenant,
                self.workspace,
                self.deployment,
                self.issuer,
                self.audience,
                self.callback,
            ]
            .iter()
            .all(|id| !id.is_nil())
            && [
                l.endpoint,
                l.hsm,
                l.identity,
                l.tsa,
                l.status,
                l.evidence,
                l.operations,
            ]
            .iter()
            .all(|r| *r == self.region)
            && self.service.supports(self.region, self.subject)
            && matches!(
                (
                    self.service,
                    self.authority,
                    self.authentication,
                    self.qualified
                ),
                (GlobalSign | ESigner, Aatl, Enterprise, false)
                    | (SaudiSeal, DomesticSeal, ContactOtpMfa, false)
                    | (Service::Dga | Ibram, Authority::Dga, Nafath, false)
                    | (UaePass, Tdra, Sop2 | Sop3, _)
                    | (Qtsp, EuTrustedList, Enterprise, true)
            )
    }
}

/// Read from the authenticated workspace's current contract, never the request.
/// The exact pin prevents substitution or rollback to another signed policy.
pub struct Contract<'a> {
    pub scope: Scope,
    pub approval_sha: Hash,
    pub regional_key: &'a [u8],
}
pub struct Route {
    pub(super) policy: Approval,
    pub(super) pin: Hash,
}
impl Route {
    pub fn resolve(
        contract: Contract<'_>,
        policy: Approval,
        signature: &[u8],
        now: u64,
    ) -> Result<Self> {
        let bytes = policy.signed_bytes()?;
        let route = Self {
            policy,
            pin: sha256(&bytes),
        };
        route.trace("route.resolve", || {
            route.check(contract.scope, now)?;
            if route.pin != contract.approval_sha
                || !route.policy.eligible()
                || !verify_p256_sha256_der(contract.regional_key, &bytes, signature).is_valid()
            {
                return Err(Error::Denied);
            }
            Ok(())
        })?;
        Ok(route)
    }
    pub(super) fn check(&self, scope: Scope, now: u64) -> Result<()> {
        let p = &self.policy;
        if scope.tenant != p.tenant
            || scope.workspace != p.workspace
            || scope.region != p.region
            || now < p.from
            || now >= p.until
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
    pub(super) fn trace<T>(
        &self,
        stage: &'static str,
        run: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        #[cfg(not(target_arch = "wasm32"))]
        let start = std::time::Instant::now();
        let result = run();
        #[cfg(not(target_arch = "wasm32"))]
        tracing::info!(name:"sign.provider",stage,adapter=self.policy.service.code(),
            policy_version=self.policy.version,region=self.policy.region.as_str(),
            class=if self.policy.subject==Subject::Individual {"individual"} else {"organization"},
            duration_ms=start.elapsed().as_millis() as u64,outcome=if result.is_ok() {"ok"} else {"failed"});
        #[cfg(target_arch = "wasm32")]
        tracing::info!(name:"sign.provider",stage,success=result.is_ok());
        result
    }
}

//! Regional Drive HTTP route guards, host/residency checks, `Idempotency-Key` / `If-Match`
//! parsing and the S06-01 closed-until-S06-02 data-route gate.

use crate::drive::DriveError;
use crate::http::origin::{with_auth_security_headers, RegionalSite};
use crate::http::{Method, RequestHead, ResponseHead};
use maktab_protocol::drive::{DriveApiError, DriveErrorCode, Revision};
use maktab_protocol::{HomeRegion, OperationId, RegionConfig};
use uuid::Uuid;

/// Parsed Drive route under `https://{regional-host}/v1/workspaces/{w}`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DriveRoute {
    ListItems,
    CreateItem,
    PatchItem,
    DeleteItem,
    ListTrash,
    RestoreItem,
    GetQuota,
    GetContent,
    CreateUpload,
    StageUpload,
    CommitUpload,
    Search,
    ListTemplates,
    GetTemplateEdition,
    PublishTemplate,
    RetireTemplate,
    InstantiateTemplate,
}

/// Gate keeping all Drive data routes closed until S06-02 wires live ACL resolution.
#[derive(Clone, Debug)]
pub struct DriveRouteGate {
    site: RegionalSite,
    residency: RegionConfig,
    data_routes_enabled: bool,
}

impl DriveRouteGate {
    /// Construct a Drive route gate. `data_routes_enabled` is ALWAYS `false` in S06-01
    /// until S06-02 wires the live ACL resolver.
    pub fn closed(site: RegionalSite, residency: RegionConfig) -> Result<Self, DriveError> {
        if residency.region() != site.region() {
            return Err(DriveError::new(DriveErrorCode::WrongRegion));
        }
        residency
            .validate_residency()
            .map_err(|_| DriveError::new(DriveErrorCode::WrongRegion))?;
        Ok(Self {
            site,
            residency,
            data_routes_enabled: false,
        })
    }

    pub fn region(&self) -> HomeRegion {
        self.site.region()
    }

    pub fn residency(&self) -> &RegionConfig {
        &self.residency
    }

    pub fn is_open(&self) -> bool {
        self.data_routes_enabled
    }

    /// Enforce regional host matching before any data access, apply `Cache-Control: private, no-store`
    /// and reject closed data routes with 503 bilingual errors.
    pub fn check_request(
        &self,
        head: &RequestHead,
        workspace_region: HomeRegion,
        _route: DriveRoute,
    ) -> Result<(), (ResponseHead, DriveApiError)> {
        if self.site.verify_host(head).is_err() || workspace_region != self.site.region() {
            let err = DriveError::new(DriveErrorCode::WrongRegion);
            return Err(bilingual_error_response(err));
        }
        if head.method == Method::Post && self.site.verify_origin(head).is_err() {
            let err = DriveError::new(DriveErrorCode::Forbidden);
            return Err(bilingual_error_response(err));
        }
        if !self.data_routes_enabled {
            let err = DriveError::new(DriveErrorCode::RouteClosed);
            return Err(bilingual_error_response(err));
        }
        Ok(())
    }
}

/// Build an HTTP response head + bilingual error payload with `Cache-Control: private, no-store`
/// and optional `Retry-After` on 429.
pub fn bilingual_error_response(err: DriveError) -> (ResponseHead, DriveApiError) {
    let mut head = with_auth_security_headers(ResponseHead::new(err.http_status()))
        .with_header("content-type", "application/json; charset=utf-8");
    if let Some(retry_after) = err.retry_after_secs {
        head = head.with_header("retry-after", retry_after.to_string());
    }
    (head, err.to_api_error())
}

/// Parse required `Idempotency-Key` UUID header for mutating Drive requests.
pub fn parse_idempotency_key(head: &RequestHead) -> Result<OperationId, DriveError> {
    let raw = head
        .single_header("idempotency-key")
        .map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?
        .ok_or_else(|| DriveError::new(DriveErrorCode::InvalidInput))?;
    let uuid =
        Uuid::parse_str(raw.trim()).map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
    Ok(OperationId(uuid))
}

/// Parse `If-Match` revision header (`"42"` or `W/"42"` or `42`).
pub fn parse_if_match_revision(head: &RequestHead) -> Result<Revision, DriveError> {
    let raw = head
        .single_header("if-match")
        .map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?
        .ok_or_else(|| DriveError::new(DriveErrorCode::InvalidInput))?;
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("W/")
        .unwrap_or(trimmed)
        .trim_matches('"');
    let rev = stripped
        .parse::<i64>()
        .map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
    if rev <= 0 {
        return Err(DriveError::new(DriveErrorCode::InvalidInput));
    }
    Ok(Revision(rev))
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_protocol::auth::AuthEnvironment;

    fn ksa_gate() -> DriveRouteGate {
        let site = RegionalSite::new(AuthEnvironment::Production, HomeRegion::MeKsa).unwrap();
        let residency = RegionConfig::new(
            HomeRegion::MeKsa,
            String::from("https://me.maktab.hamzalabs.dev/storage"),
            String::from("https://me.maktab.hamzalabs.dev/backup"),
            String::from("https://me.maktab.hamzalabs.dev/telemetry"),
        )
        .unwrap();
        DriveRouteGate::closed(site, residency).unwrap()
    }

    #[test]
    fn closed_gate_rejects_wrong_host_and_keeps_data_routes_closed_with_no_store() {
        let gate = ksa_gate();
        assert!(!gate.is_open());

        // Wrong host rejected before data access.
        let wrong_host = RequestHead::new(Method::Get, "/v1/workspaces/1/items")
            .with_header("host", "eu.maktab.hamzalabs.dev");
        let (head, body) = gate
            .check_request(&wrong_host, HomeRegion::MeKsa, DriveRoute::ListItems)
            .unwrap_err();
        assert_eq!(head.status, 403);
        assert_eq!(head.get("cache-control"), Some("private, no-store"));
        assert_eq!(body.code, DriveErrorCode::WrongRegion);
        assert!(!body.message_ar.is_empty());
        assert!(!body.message_en.is_empty());

        // Right host, wrong workspace region rejected.
        let right_host = RequestHead::new(Method::Get, "/v1/workspaces/1/items")
            .with_header("host", "me.maktab.hamzalabs.dev");
        let (head, body) = gate
            .check_request(&right_host, HomeRegion::Eu, DriveRoute::ListItems)
            .unwrap_err();
        assert_eq!(head.status, 403);
        assert_eq!(body.code, DriveErrorCode::WrongRegion);

        // Right host and region still closed until S06-02 wires ACLs.
        let (head, body) = gate
            .check_request(&right_host, HomeRegion::MeKsa, DriveRoute::ListItems)
            .unwrap_err();
        assert_eq!(head.status, 503);
        assert_eq!(head.get("cache-control"), Some("private, no-store"));
        assert_eq!(body.code, DriveErrorCode::RouteClosed);
    }

    #[test]
    fn ksa_residency_blocks_r2_and_foreign_targets() {
        for bad_storage in [
            "https://r2.cloudflarestorage.com/maktab-ksa",
            "https://eu.maktab.hamzalabs.dev/storage",
            "https://me.maktab.hamzalabs.dev/storage?redirect=https://evil.example",
        ] {
            assert!(RegionConfig::new(
                HomeRegion::MeKsa,
                String::from(bad_storage),
                String::from("https://me.maktab.hamzalabs.dev/backup"),
                String::from("https://me.maktab.hamzalabs.dev/telemetry"),
            )
            .is_err());
        }
    }

    #[test]
    fn parses_idempotency_key_and_if_match_and_rate_limit_header() {
        let op = Uuid::from_u128(42);
        let head = RequestHead::new(Method::Post, "/v1/workspaces/1/items")
            .with_header("Idempotency-Key", op.to_string())
            .with_header("If-Match", "\"7\"");
        assert_eq!(parse_idempotency_key(&head), Ok(OperationId(op)));
        assert_eq!(parse_if_match_revision(&head), Ok(Revision(7)));

        let bad_rev = RequestHead::new(Method::Post, "/").with_header("if-match", "0");
        assert_eq!(
            parse_if_match_revision(&bad_rev),
            Err(DriveError::new(DriveErrorCode::InvalidInput))
        );

        let (rl_head, rl_body) = bilingual_error_response(DriveError::rate_limited(30));
        assert_eq!(rl_head.status, 429);
        assert_eq!(rl_head.get("retry-after"), Some("30"));
        assert_eq!(rl_body.retry_after_secs, Some(30));
    }
}

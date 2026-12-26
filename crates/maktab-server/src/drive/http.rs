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

#[cfg(not(target_arch = "wasm32"))]
mod discussions {
    use super::*;
    use crate::drive::{
        comments::{Action, Discussions},
        pg::PgDriveTx,
    };
    use maktab_protocol::{
        comments::{Anchor, Binding, CommentBody, MentionSpan},
        drive::{ItemId, VersionId},
        ActorId,
    };
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Create {
        version: VersionId,
        frontier: Vec<u8>,
        anchor: Anchor,
        body: String,
        #[serde(default)]
        mentions: Vec<MentionSpan>,
    }
    fn parse(
        head: &RequestHead,
        body: &[u8],
        workspace: Uuid,
    ) -> Result<(ItemId, Action), DriveError> {
        let bad = DriveError::new(DriveErrorCode::InvalidInput);
        let missing = DriveError::new(DriveErrorCode::NotFound);
        let parts: Vec<_> = head.path().split('/').collect();
        let ["", "v1", "workspaces", w, "items", i, tail @ ..] = parts.as_slice() else {
            return Err(missing);
        };
        if Uuid::parse_str(w).ok() != Some(workspace) {
            return Err(missing);
        }
        let item = ItemId(Uuid::parse_str(i).map_err(|_| missing)?);
        if body.len() > 1024 * 1024 {
            return Err(DriveErrorCode::PayloadTooLarge.into());
        }
        let action = match (head.method, tail) {
            (Method::Get, ["threads"]) => {
                let (mut state, mut after) = (None, None);
                if let Some(query) = head.query() {
                    for (key, value) in crate::http::parse_query(query).map_err(|_| bad)? {
                        match key.as_str() {
                            "state"
                                if state.is_none()
                                    && matches!(value.as_str(), "open" | "resolved") =>
                            {
                                state = Some(value)
                            }
                            "after" if after.is_none() => {
                                after = Some(Uuid::parse_str(&value).map_err(|_| bad)?)
                            }
                            _ => return Err(bad),
                        }
                    }
                }
                Action::List { state, after }
            }
            (Method::Post, ["threads"]) => {
                let c: Create = serde_json::from_slice(body).map_err(|_| bad)?;
                Action::Create(
                    Binding {
                        version: c.version,
                        frontier: c.frontier,
                        anchor: c.anchor,
                    },
                    CommentBody {
                        body: c.body,
                        mentions: c.mentions,
                    },
                )
            }
            (Method::Post, ["threads", id, verb]) => {
                let thread = Uuid::parse_str(id).map_err(|_| missing)?;
                match *verb {
                    "comments" => {
                        Action::Reply(thread, serde_json::from_slice(body).map_err(|_| bad)?)
                    }
                    "resolve" | "reopen" => {
                        Action::Resolve(thread, parse_if_match_revision(head)?, *verb == "resolve")
                    }
                    "reattach" => Action::Reattach(
                        thread,
                        parse_if_match_revision(head)?,
                        serde_json::from_slice(body).map_err(|_| bad)?,
                    ),
                    _ => return Err(missing),
                }
            }
            (Method::Put | Method::Delete, ["mute"]) => Action::Mute(head.method == Method::Put),
            _ => return Err(missing),
        };
        Ok((item, action))
    }

    /// For authenticated, CSRF-checked regional sessions only. Never pass a share-link principal.
    pub fn handle_comments(
        service: &Discussions<'_>,
        mut tx: PgDriveTx<'_>,
        site: &RegionalSite,
        actor: ActorId,
        head: &RequestHead,
        body: &[u8],
    ) -> Result<(ResponseHead, Vec<u8>), (ResponseHead, DriveApiError)> {
        let scope = tx.scoped().scope();
        if site.region() != scope.region || site.verify_host(head).is_err() {
            return Err(bilingual_error_response(DriveErrorCode::WrongRegion.into()));
        }
        let op = if head.method == Method::Get {
            None
        } else {
            if site.verify_origin(head).is_err() {
                return Err(bilingual_error_response(DriveErrorCode::Forbidden.into()));
            }
            Some(parse_idempotency_key(head).map_err(bilingual_error_response)?)
        };
        let (item, action) =
            parse(head, body, scope.workspace_id.0).map_err(bilingual_error_response)?;
        let status = match action {
            Action::Create(..) | Action::Reply(..) => 201,
            Action::Mute(_) => 204,
            _ => 200,
        };
        let bytes = service
            .execute(tx, actor, item, op, action)
            .map_err(bilingual_error_response)?;
        let mut response = with_auth_security_headers(ResponseHead::new(status));
        if status != 204 {
            response = response.with_header("content-type", "application/json; charset=utf-8")
        }
        Ok((response, bytes))
    }

    #[test]
    fn scoped_routes_require_revision_for_transitions() {
        let id = Uuid::from_u128(1);
        let root = format!("/v1/workspaces/{id}/items/{id}");
        for verb in ["resolve", "reopen", "reattach"] {
            let head = RequestHead::new(Method::Post, format!("{root}/threads/{id}/{verb}"));
            assert!(parse(&head, b"", id).is_err());
            if verb != "reattach" {
                assert!(matches!(
                    parse(&head.with_header("if-match", "7"), b"", id),
                    Ok((_, Action::Resolve(_, Revision(7), _)))
                ));
            }
        }
        for method in [Method::Put, Method::Delete] {
            let head = RequestHead::new(method, format!("{root}/mute"));
            assert!(
                matches!(parse(&head,b"",id),Ok((_,Action::Mute(on))) if on==(method==Method::Put))
            );
            assert!(parse(&head, b"", Uuid::nil()).is_err());
        }
        let head = RequestHead::new(
            Method::Get,
            format!("{root}/threads?state=resolved&after={id}"),
        );
        assert!(matches!(
            parse(&head, b"", id),
            Ok((_, Action::List { after: Some(_), .. }))
        ));
    }
}
#[cfg(not(target_arch = "wasm32"))]
pub use discussions::handle_comments;

/// For authenticated, CSRF-checked account sessions. Link principals cannot export.
#[cfg(not(target_arch = "wasm32"))]
pub fn handle_pdf_exports(
    service: &super::exports::Exports<'_>,
    mut tx: super::pg::PgDriveTx<'_>,
    site: &RegionalSite,
    actor: maktab_protocol::ActorId,
    head: &RequestHead,
    body: &[u8],
) -> Result<(ResponseHead, Vec<u8>), (ResponseHead, DriveApiError)> {
    use super::exports::Request;
    use maktab_protocol::drive::{ItemId, VersionId};
    let scope = tx.scoped().scope();
    let run = || -> Result<_, DriveError> {
        if site.region() != scope.region || site.verify_host(head).is_err() {
            return Err(DriveErrorCode::WrongRegion.into());
        }
        if head.method != Method::Get && site.verify_origin(head).is_err() {
            return Err(DriveErrorCode::Forbidden.into());
        }
        if body.len() > 4096 || head.path().len() > 512 {
            return Err(DriveErrorCode::PayloadTooLarge.into());
        }
        if head.query().is_some() || head.method != Method::Post && !body.is_empty() {
            return Err(DriveErrorCode::InvalidInput.into());
        }
        let parts: Vec<_> = head.path().split('/').collect();
        let missing = DriveError::new(DriveErrorCode::NotFound);
        let parse = |v: &str| Uuid::parse_str(v).map_err(|_| missing);
        let ["", "v1", "workspaces", w, tail @ ..] = parts.as_slice() else {
            return Err(missing);
        };
        if parse(w)? != scope.workspace_id.0 {
            return Err(missing);
        }
        let (status, progress) = match (head.method, tail) {
            (Method::Post, ["items", i, "versions", v, "pdf-exports"]) => {
                let r = Request {
                    actor,
                    source: ItemId(parse(i)?),
                    version: VersionId(parse(v)?),
                    op: parse_idempotency_key(head)?,
                    body: serde_json::from_slice(body).map_err(|_| DriveErrorCode::InvalidInput)?,
                };
                (202, service.enqueue(tx, r)?)
            }
            (Method::Get, ["pdf-exports", id]) => (200, service.status(tx, actor, parse(id)?)?),
            (Method::Delete, ["pdf-exports", id]) => {
                service.cancel(tx, actor, parse(id)?, parse_idempotency_key(head)?)?;
                return Ok((
                    with_auth_security_headers(ResponseHead::new(204)),
                    Vec::new(),
                ));
            }
            _ => return Err(missing),
        };
        let bytes = serde_json::to_vec(&progress).map_err(|_| DriveErrorCode::Unavailable)?;
        Ok((
            with_auth_security_headers(ResponseHead::new(status))
                .with_header("content-type", "application/json; charset=utf-8"),
            bytes,
        ))
    };
    run().map_err(bilingual_error_response)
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

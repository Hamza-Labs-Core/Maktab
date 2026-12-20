//! Upload quarantine API (S04-05).
//!
//! [`quarantine`] holds the intake service. This module is its transport-neutral HTTP
//! adapter:
//!
//! * `POST /workspaces/{workspace}/uploads` reserves an upload. `Idempotency-Key` is
//!   required and the JSON body names the engine, the exact length and the version.
//!   Returns `201` with an opaque upload identifier.
//! * `PUT /uploads/{upload}/content` sends the bytes as `application/octet-stream` with
//!   `Content-Digest: sha-256=:<base64>:`. Returns `202` once the upload is quarantined.
//! * `GET /uploads/{upload}` returns a sanitized status.
//!
//! The caller authenticates the request first (session cookie with Origin and CSRF
//! guards, or a DPoP-bound access token) and passes the resulting [`RequestScope`]. Every
//! call is charged to the actor and tenant API buckets before any other work. Failures
//! are generic bilingual JSON: `413` for size, `415` for an unsupported type, `422` for
//! failed validation, `429` with `Retry-After` when throttled and `503` with
//! `Retry-After` when a regional dependency is down.

#[cfg(not(target_arch = "wasm32"))]
pub mod pg;
pub mod quarantine;
pub(crate) mod telemetry;

pub use quarantine::{
    InMemoryUploadStore, QuarantineService, UploadError, UploadRow, UploadStore, UploadStoreError,
};

use crate::authz::policy::RequestScope;
use crate::drive::version_api::{json_response, parse_id, ApiResponse, IDEMPOTENCY_HEADER};
use crate::http::{Method, RequestHead};
use maktab_protocol::upload::{
    CreateUploadRequest, UploadErrorCode, UploadId, UploadStatus, MAX_UPLOAD_REQUEST_BYTES,
};
use maktab_protocol::WorkspaceId;
use serde_json::json;

pub const DIGEST_HEADER: &str = "content-digest";

/// Generic bilingual error. It never carries identifiers, names or scan detail.
pub fn error_response(error: UploadError) -> ApiResponse {
    let code = error.code;
    let mut response = json_response(
        code.http_status(),
        &json!({
            "error": code.as_str(),
            "message": { "en": code.message_en(), "ar": code.message_ar() },
        }),
    );
    if let Some(seconds) = error.retry_after_secs {
        response.head = response
            .head
            .with_header("retry-after", seconds.to_string());
    }
    response
}

fn status_response(status: u16, upload: &UploadStatus) -> ApiResponse {
    json_response(
        status,
        &json!({
            "upload_id": upload.upload_id.0,
            "status": upload.status.as_str(),
        }),
    )
}

/// `sha-256=:<base64>:` with exactly one SHA-256 value. Other algorithms, lists and
/// parameters are refused.
fn parse_digest(value: &str) -> Option<[u8; 32]> {
    let encoded = value.strip_prefix("sha-256=:")?.strip_suffix(':')?;
    if encoded.len() != 44 {
        return None;
    }
    let decoded =
        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, encoded).ok()?;
    decoded.try_into().ok()
}

/// Plain decimal `Content-Length`.
fn parse_length(value: &str) -> Option<u64> {
    let plain = !value.is_empty()
        && value.len() <= 20
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && (value == "0" || !value.starts_with('0'));
    if plain {
        value.parse().ok()
    } else {
        None
    }
}

fn media_type(head: &RequestHead) -> Result<Option<&str>, UploadError> {
    head.single_header("content-type")
        .map(|value| value.map(|value| value.split(';').next().unwrap_or_default().trim()))
        .map_err(|_| INVALID)
}

#[derive(Debug, Eq, PartialEq)]
enum Route {
    Reserve(WorkspaceId),
    Content(UploadId),
    Status(UploadId),
}

fn route(head: &RequestHead) -> Option<Route> {
    if head.query().is_some() {
        return None;
    }
    let mut segments = head.path().strip_prefix('/')?.split('/');
    let found = match (head.method, segments.next()?) {
        (Method::Post, "workspaces") => {
            let workspace = WorkspaceId(parse_id(segments.next()?)?);
            if segments.next()? != "uploads" {
                return None;
            }
            Route::Reserve(workspace)
        }
        (Method::Put, "uploads") => {
            let upload = UploadId(parse_id(segments.next()?)?);
            if segments.next()? != "content" {
                return None;
            }
            Route::Content(upload)
        }
        (Method::Get, "uploads") => Route::Status(UploadId(parse_id(segments.next()?)?)),
        _ => return None,
    };
    segments.next().is_none().then_some(found)
}

const INVALID: UploadError = UploadError::new(UploadErrorCode::InvalidRequest);

fn reserve(
    service: &QuarantineService,
    scope: &RequestScope,
    workspace: WorkspaceId,
    head: &RequestHead,
    body: &[u8],
) -> Result<ApiResponse, UploadError> {
    let key = head
        .single_header(IDEMPOTENCY_HEADER)
        .map_err(|_| INVALID)?
        .ok_or(INVALID)?;
    let json_body =
        media_type(head)?.is_some_and(|media| media.eq_ignore_ascii_case("application/json"));
    if !json_body || body.len() > MAX_UPLOAD_REQUEST_BYTES {
        return Err(INVALID);
    }
    // The engine, the length and the version are explicit. Nothing is inferred.
    let request: CreateUploadRequest = serde_json::from_slice(body).map_err(|_| INVALID)?;
    let reserved = service.reserve(scope, workspace, key, &request)?;
    Ok(status_response(201, &reserved))
}

fn content(
    service: &QuarantineService,
    scope: &RequestScope,
    upload: UploadId,
    head: &RequestHead,
    body: &[u8],
) -> Result<ApiResponse, UploadError> {
    let octets = media_type(head)?
        .is_some_and(|media| media.eq_ignore_ascii_case("application/octet-stream"));
    if !octets {
        return Err(UploadError::new(UploadErrorCode::UnsupportedType));
    }
    let length = match head.single_header("content-length").map_err(|_| INVALID)? {
        Some(value) => Some(parse_length(value).ok_or(INVALID)?),
        None => None,
    };
    let digest = head
        .single_header(DIGEST_HEADER)
        .map_err(|_| INVALID)?
        .and_then(parse_digest)
        .ok_or(INVALID)?;
    let quarantined = service.receive(scope, upload, length, &digest, [body])?;
    Ok(status_response(202, &quarantined))
}

/// Dispatch one authenticated upload API request.
pub fn handle(
    service: &QuarantineService,
    scope: &RequestScope,
    head: &RequestHead,
    body: &[u8],
) -> ApiResponse {
    let result = service
        .limiter()
        .api_call(scope.tenant, scope.actor, false)
        .map_err(UploadError::from)
        .and_then(|()| match route(head) {
            Some(Route::Reserve(workspace)) => reserve(service, scope, workspace, head, body),
            Some(Route::Content(upload)) => content(service, scope, upload, head, body),
            Some(Route::Status(upload)) => service
                .status(scope, upload)
                .map(|status| status_response(200, &status)),
            None => Err(UploadError::new(UploadErrorCode::NotFound)),
        });
    result.unwrap_or_else(error_response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digests_and_lengths_parse_strictly() {
        let zero = "sha-256=:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=:";
        assert_eq!(parse_digest(zero), Some([0; 32]));
        for bad in [
            "sha-256=:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            "sha-256=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=:",
            "sha-512=:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=:",
            "SHA-256=:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=:",
            "sha-256=:AAAA:",
            "sha-256=:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=:, sha-512=:AA==:",
            "sha-256=:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA*=:",
            "",
        ] {
            assert_eq!(parse_digest(bad), None, "{bad}");
        }
        assert_eq!(parse_length("0"), Some(0));
        assert_eq!(parse_length("1048576"), Some(1_048_576));
        for bad in [
            "",
            "01",
            "-1",
            "1 ",
            "1,2",
            "0x10",
            "99999999999999999999999",
        ] {
            assert_eq!(parse_length(bad), None, "{bad}");
        }
    }

    #[test]
    fn routes_are_exact() {
        let ws = "0190f3a0-7c1e-7b6a-9d3e-5a1b2c3d4e5f";
        let up = "0190f3a0-7c1e-7b6a-9d3e-5a1b2c3d4e60";
        let head = |method, target: String| RequestHead::new(method, target);
        assert!(matches!(
            route(&head(Method::Post, format!("/workspaces/{ws}/uploads"))),
            Some(Route::Reserve(_))
        ));
        assert!(matches!(
            route(&head(Method::Put, format!("/uploads/{up}/content"))),
            Some(Route::Content(_))
        ));
        assert!(matches!(
            route(&head(Method::Get, format!("/uploads/{up}"))),
            Some(Route::Status(_))
        ));
        for (method, target) in [
            (Method::Get, format!("/workspaces/{ws}/uploads")),
            (Method::Put, format!("/workspaces/{ws}/uploads")),
            (Method::Post, format!("/workspaces/{ws}/uploads/")),
            (
                Method::Post,
                format!("/workspaces/{ws}/uploads?engine=nosos"),
            ),
            (Method::Post, format!("/uploads/{up}/content")),
            (Method::Get, format!("/uploads/{up}/content")),
            (Method::Put, format!("/uploads/{up}")),
            (Method::Put, format!("/uploads/{up}/content/")),
            (Method::Get, format!("/uploads/{up}/")),
            (Method::Get, String::from("/uploads/../content")),
            (Method::Get, format!("uploads/{up}")),
            (Method::Get, String::from("/")),
        ] {
            assert_eq!(route(&head(method, target.clone())), None, "{target}");
        }
    }

    #[test]
    fn errors_are_generic_bilingual_and_say_when_to_retry() {
        for code in UploadErrorCode::all() {
            let response = error_response(UploadError::new(*code));
            assert_eq!(response.head.status, code.http_status());
            assert_eq!(
                response.head.get("cache-control"),
                Some("private, no-store")
            );
            assert_eq!(response.head.get("x-content-type-options"), Some("nosniff"));
            assert_eq!(
                response.head.get("retry-after").is_some(),
                *code == UploadErrorCode::Unavailable
            );
            let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            assert_eq!(body["error"], code.as_str());
            assert!(!body["message"]["en"].as_str().unwrap().is_empty());
            assert!(!body["message"]["ar"].as_str().unwrap().is_empty());
        }
        let throttled = error_response(UploadError {
            code: UploadErrorCode::RateLimited,
            retry_after_secs: Some(7),
        });
        assert_eq!(throttled.head.status, 429);
        assert_eq!(throttled.head.get("retry-after"), Some("7"));
    }
}

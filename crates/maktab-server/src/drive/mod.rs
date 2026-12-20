//! Drive storage API (S04-04): object creation and immutable-mode version writes.
//!
//! [`versions`] holds the service. This module is its transport-neutral HTTP adapter:
//!
//! * `POST /workspaces/{workspace}/objects` creates an object. `Idempotency-Key` is
//!   required and the JSON body names the permanent protection mode explicitly.
//! * `POST /workspaces/{workspace}/objects/{object}/versions` writes the next version.
//!   `If-Match: "<head>"` and `Maktab-Encryption-Mode` are required. The stored mode
//!   decides what happens to the bytes; a request naming the other mode is a `409` and
//!   never converts the object.
//!
//! The caller authenticates the request first (session cookie, CSRF and Origin guards of
//! S04-01) and passes the resulting [`RequestScope`]. Every failure is a generic bilingual
//! JSON error. Hidden and missing objects are the same `404`, and a regional dependency
//! failure is a retryable `503` with no plaintext or cross-region fallback.

pub mod versions;

pub use versions::{DriveError, DriveService, MAX_IDEMPOTENCY_KEY_BYTES};

use crate::authz::policy::RequestScope;
use crate::http::{Method, RequestHead, ResponseHead};
use maktab_protocol::objects::{CreateObjectRequest, ObjectHead, StorageErrorCode};
use maktab_protocol::{EncryptionMode, ObjectId, WorkspaceId};
use serde_json::json;
use uuid::Uuid;

pub const IDEMPOTENCY_HEADER: &str = "idempotency-key";
pub const MODE_HEADER: &str = "maktab-encryption-mode";
/// Largest accepted object-creation body.
pub const MAX_CREATE_BODY_BYTES: usize = 1024;
/// `Retry-After` of a `503`.
pub const RETRY_AFTER_SECS: u64 = 5;

/// Response head and body of one storage API call.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApiResponse {
    pub head: ResponseHead,
    pub body: Vec<u8>,
}

pub(crate) fn json_response(status: u16, body: &serde_json::Value) -> ApiResponse {
    ApiResponse {
        head: ResponseHead::new(status)
            .with_header("content-type", "application/json; charset=utf-8")
            .with_header("cache-control", "private, no-store")
            .with_header("x-content-type-options", "nosniff"),
        body: body.to_string().into_bytes(),
    }
}

/// Generic bilingual error. It never carries identifiers, paths or upstream detail.
pub fn error_response(code: StorageErrorCode) -> ApiResponse {
    let mut response = json_response(
        code.http_status(),
        &json!({
            "error": code.as_str(),
            "message": { "en": code.message_en(), "ar": code.message_ar() },
        }),
    );
    if code == StorageErrorCode::Unavailable {
        response.head = response
            .head
            .with_header("retry-after", RETRY_AFTER_SECS.to_string());
    }
    response
}

fn head_response(status: u16, head: &ObjectHead) -> ApiResponse {
    let mut response = json_response(
        status,
        &json!({
            "object_id": head.object_id.0,
            "mode": head.mode.as_str(),
            "head_version": head.head_version,
        }),
    );
    response.head = response
        .head
        .with_header("etag", format!("\"{}\"", head.head_version));
    response
}

/// Canonical lowercase hyphenated UUID only.
pub(crate) fn parse_id(segment: &str) -> Option<Uuid> {
    let canonical = segment.len() == 36
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f' | b'-'));
    if !canonical {
        return None;
    }
    Uuid::try_parse(segment)
        .ok()
        .filter(|id| id.hyphenated().to_string() == segment)
}

/// Strong entity tag `"<head>"` only. Weak tags, lists and `*` are refused.
fn parse_if_match(value: &str) -> Option<u64> {
    let digits = value.strip_prefix('"')?.strip_suffix('"')?;
    let plain = !digits.is_empty()
        && digits.len() <= 20
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'));
    if plain {
        digits.parse().ok()
    } else {
        None
    }
}

fn parse_mode(value: &str) -> Option<EncryptionMode> {
    match value {
        "standard" => Some(EncryptionMode::Standard),
        "vault" => Some(EncryptionMode::Vault),
        _ => None,
    }
}

enum Route {
    CreateObject(WorkspaceId),
    WriteVersion(WorkspaceId, ObjectId),
}

fn route(head: &RequestHead) -> Option<Route> {
    if head.method != Method::Post || head.query().is_some() {
        return None;
    }
    let mut segments = head.path().strip_prefix('/')?.split('/');
    if segments.next()? != "workspaces" {
        return None;
    }
    let workspace = WorkspaceId(parse_id(segments.next()?)?);
    if segments.next()? != "objects" {
        return None;
    }
    let Some(object) = segments.next() else {
        return Some(Route::CreateObject(workspace));
    };
    let object = ObjectId(parse_id(object)?);
    if segments.next()? != "versions" || segments.next().is_some() {
        return None;
    }
    Some(Route::WriteVersion(workspace, object))
}

const INVALID: DriveError = DriveError(StorageErrorCode::InvalidRequest);

fn create_object(
    service: &DriveService,
    scope: &RequestScope,
    workspace: WorkspaceId,
    head: &RequestHead,
    body: &[u8],
) -> Result<ApiResponse, DriveError> {
    let key = head
        .single_header(IDEMPOTENCY_HEADER)
        .map_err(|_| INVALID)?
        .ok_or(INVALID)?;
    let json_body = head
        .single_header("content-type")
        .map_err(|_| INVALID)?
        .is_some_and(|value| {
            let media = value.split(';').next().unwrap_or_default().trim();
            media.eq_ignore_ascii_case("application/json")
        });
    if !json_body || body.len() > MAX_CREATE_BODY_BYTES {
        return Err(INVALID);
    }
    // An absent or unknown mode is refused: the mode is never inferred or defaulted.
    let request: CreateObjectRequest = serde_json::from_slice(body).map_err(|_| INVALID)?;
    let created = service.create_object(scope, workspace, key, &request)?;
    Ok(head_response(201, &created))
}

fn write_version(
    service: &DriveService,
    scope: &RequestScope,
    target: (WorkspaceId, ObjectId),
    head: &RequestHead,
    body: &[u8],
) -> Result<ApiResponse, DriveError> {
    let declared = head
        .single_header(MODE_HEADER)
        .map_err(|_| INVALID)?
        .and_then(parse_mode)
        .ok_or(INVALID)?;
    let if_match = match head.single_header("if-match").map_err(|_| INVALID)? {
        Some(value) => Some(parse_if_match(value).ok_or(INVALID)?),
        // Reported as `428` after authorization, so that it reveals nothing by itself.
        None => None,
    };
    let (workspace, object) = target;
    let published = service.write_version(scope, workspace, object, declared, if_match, body)?;
    Ok(head_response(201, &published))
}

/// Dispatch one authenticated storage API request.
pub fn handle(
    service: &DriveService,
    scope: &RequestScope,
    head: &RequestHead,
    body: &[u8],
) -> ApiResponse {
    let result = match route(head) {
        Some(Route::CreateObject(workspace)) => {
            create_object(service, scope, workspace, head, body)
        }
        Some(Route::WriteVersion(workspace, object)) => {
            write_version(service, scope, (workspace, object), head, body)
        }
        None => Err(DriveError(StorageErrorCode::NotFound)),
    };
    result.unwrap_or_else(|error| error_response(error.code()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_and_preconditions_parse_strictly() {
        let id = "0190f3a0-7c1e-7b6a-9d3e-5a1b2c3d4e5f";
        assert!(parse_id(id).is_some());
        for bad in [
            "0190F3A0-7C1E-7B6A-9D3E-5A1B2C3D4E5F",
            "0190f3a07c1e7b6a9d3e5a1b2c3d4e5f",
            "{0190f3a0-7c1e-7b6a-9d3e-5a1b2c3d4e5f}",
            "0190f3a0-7c1e-7b6a-9d3e-5a1b2c3d4e5",
            "0190f3a07-c1e-7b6a-9d3e-5a1b2c3d4e5f",
            "",
        ] {
            assert!(parse_id(bad).is_none(), "{bad}");
        }
        assert_eq!(parse_if_match("\"0\""), Some(0));
        assert_eq!(parse_if_match("\"17\""), Some(17));
        for bad in [
            "17",
            "W/\"17\"",
            "*",
            "\"\"",
            "\"01\"",
            "\"1\", \"2\"",
            "\"-1\"",
            "\"1 \"",
        ] {
            assert_eq!(parse_if_match(bad), None, "{bad}");
        }
        assert_eq!(parse_mode("standard"), Some(EncryptionMode::Standard));
        assert_eq!(parse_mode("vault"), Some(EncryptionMode::Vault));
        for bad in ["Standard", "VAULT", "", "auto", "standard,vault"] {
            assert_eq!(parse_mode(bad), None, "{bad}");
        }
    }

    #[test]
    fn routes_are_exact() {
        let ws = "0190f3a0-7c1e-7b6a-9d3e-5a1b2c3d4e5f";
        let obj = "0190f3a0-7c1e-7b6a-9d3e-5a1b2c3d4e60";
        let post = |target: String| RequestHead::new(Method::Post, target);
        assert!(matches!(
            route(&post(format!("/workspaces/{ws}/objects"))),
            Some(Route::CreateObject(_))
        ));
        assert!(matches!(
            route(&post(format!("/workspaces/{ws}/objects/{obj}/versions"))),
            Some(Route::WriteVersion(..))
        ));
        for target in [
            format!("/workspaces/{ws}/objects/"),
            format!("/workspaces/{ws}/objects/{obj}"),
            format!("/workspaces/{ws}/objects/{obj}/versions/"),
            format!("/workspaces/{ws}/objects/{obj}/versions?mode=vault"),
            format!("/workspaces/{ws}/objects?mode=vault"),
            String::from("/workspaces/../objects"),
            format!("workspaces/{ws}/objects"),
            String::from("/"),
        ] {
            assert!(route(&post(target.clone())).is_none(), "{target}");
        }
        let get = RequestHead::new(Method::Get, format!("/workspaces/{ws}/objects"));
        assert!(route(&get).is_none());
    }

    #[test]
    fn errors_are_generic_and_bilingual() {
        for code in StorageErrorCode::all() {
            let response = error_response(*code);
            assert_eq!(response.head.status, code.http_status());
            assert_eq!(
                response.head.get("cache-control"),
                Some("private, no-store")
            );
            assert_eq!(response.head.get("x-content-type-options"), Some("nosniff"));
            assert_eq!(
                response.head.get("retry-after").is_some(),
                *code == StorageErrorCode::Unavailable
            );
            let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            assert_eq!(body["error"], code.as_str());
            assert!(!body["message"]["en"].as_str().unwrap().is_empty());
            assert!(!body["message"]["ar"].as_str().unwrap().is_empty());
        }
    }
}

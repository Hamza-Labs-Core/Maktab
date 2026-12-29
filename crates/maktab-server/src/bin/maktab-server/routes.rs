//! The HTTP routes.
//!
//! `GET /livez` says that the process runs and touches nothing else. `GET /readyz` checks
//! the database. Every other route of this crate is known here and answers `503
//! route_closed`: sign-in, devices, sharing, storage, the blob gateway and connected agents
//! have handlers in the library, but no durable store, key service or outgoing client to run
//! them on yet. Opening one means replacing its prefix below with its handler.

use crate::database::Readiness;
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use maktab_protocol::drive::DriveErrorCode;
use maktab_server::drive::http::bilingual_error_response;
use maktab_server::drive::DriveError;
use maktab_server::http::origin::RegionalSite;
use maktab_server::http::{Method, RequestHead, ResponseHead};
use std::sync::Arc;

/// Path prefixes of the routes that exist in the library. One without a slash at its end is a
/// whole path.
const CLOSED: [&str; 10] = [
    "/mcp",
    "/v1/agents/",
    "/sign/",
    "/v1/sign/",
    "/auth/",
    "/internal/blob/",
    "/s/",
    "/uploads/",
    "/v1/workspaces/",
    "/workspaces/",
];

struct App {
    site: RegionalSite,
    readiness: Readiness,
}

pub fn router(site: RegionalSite, readiness: Readiness) -> Router {
    Router::new()
        .route("/livez", get(|| async { "ok\n" }))
        .route("/readyz", get(ready))
        .fallback(closed)
        .with_state(Arc::new(App { site, readiness }))
}

async fn ready(State(app): State<Arc<App>>) -> Response {
    let (status, body) = match app.readiness.check().await {
        Ok(()) => (200, String::from("{\"ready\":true}\n")),
        Err(reason) => (
            503,
            format!("{{\"ready\":false,\"reason\":\"{reason}\"}}\n"),
        ),
    };
    let head = ResponseHead::new(status)
        .with_header("content-type", "application/json")
        .with_header("cache-control", "no-store");
    respond(&head, body.into_bytes())
}

async fn closed(State(app): State<Arc<App>>, uri: Uri, headers: HeaderMap) -> Response {
    let hosts: Vec<&str> = headers
        .get_all(header::HOST)
        .iter()
        .map(|host| host.to_str().unwrap_or_default())
        .collect();
    let (head, body) =
        bilingual_error_response(DriveError::new(refusal(&app.site, uri.path(), &hosts)));
    respond(&head, serde_json::to_vec(&body).unwrap_or_default())
}

/// Nothing is served here, so only the host and the path matter, never the method.
fn refusal(site: &RegionalSite, path: &str, hosts: &[&str]) -> DriveErrorCode {
    let head = hosts
        .iter()
        .fold(RequestHead::new(Method::Get, path), |head, host| {
            head.with_header("host", *host)
        });
    if site.verify_host(&head).is_err() {
        DriveErrorCode::WrongRegion
    } else if CLOSED
        .iter()
        .any(|prefix| path == *prefix || prefix.ends_with('/') && path.starts_with(prefix))
    {
        DriveErrorCode::RouteClosed
    } else {
        DriveErrorCode::NotFound
    }
}

fn respond(head: &ResponseHead, body: Vec<u8>) -> Response {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() =
        StatusCode::from_u16(head.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    for (name, value) in &head.headers {
        if let (Ok(name), Ok(value)) = (
            header::HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            response.headers_mut().append(name, value);
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_protocol::auth::AuthEnvironment;
    use maktab_protocol::drive_gateway::{
        INTERNAL_AUTHORIZE_PATH, INTERNAL_COMMIT_PATH, INTERNAL_GC_CONFIRM_PATH,
        INTERNAL_GC_SWEEP_PATH,
    };
    use maktab_protocol::HomeRegion;
    use maktab_server::auth::native::{device_code, exchange, refresh, revocation};
    use maktab_server::auth::oidc;

    #[test]
    fn every_route_of_the_library_is_closed_on_its_own_host_only() {
        let site = RegionalSite::new(AuthEnvironment::Qa, HomeRegion::Eu).unwrap();
        let own = [site.host()];
        let wrong: [&[&str]; 3] = [&[], &["us.maktab.qa.hamzalabs.dev"], &[own[0], own[0]]];
        for path in [
            oidc::START_PATH,
            oidc::CALLBACK_PATH,
            "/auth/session",
            "/auth/logout",
            exchange::NATIVE_START_PATH,
            exchange::NATIVE_EXCHANGE_PATH,
            refresh::NATIVE_REFRESH_PATH,
            device_code::DEVICE_AUTHORIZATION_PATH,
            device_code::DEVICE_TOKEN_PATH,
            device_code::DEVICE_CANCEL_PATH,
            revocation::DEVICES_PATH_PREFIX,
            revocation::NATIVE_LOGOUT_PATH,
            INTERNAL_AUTHORIZE_PATH,
            INTERNAL_COMMIT_PATH,
            INTERNAL_GC_SWEEP_PATH,
            INTERNAL_GC_CONFIRM_PATH,
            "/s/token",
            "/uploads/id/content",
            "/v1/workspaces/id/items",
            "/workspaces/id/objects",
            "/mcp",
            "/v1/agents/documents",
            "/v1/agents/documents/id/undo",
        ] {
            assert_eq!(
                refusal(&site, path, &own),
                DriveErrorCode::RouteClosed,
                "{path}"
            );
            for hosts in wrong {
                assert_eq!(refusal(&site, path, hosts), DriveErrorCode::WrongRegion);
            }
        }
        assert_eq!(refusal(&site, "/", &own), DriveErrorCode::NotFound);
        assert_eq!(refusal(&site, "/mcpx", &own), DriveErrorCode::NotFound);
    }
}

#[test]
fn mobile_gateway_does_not_forward_arbitrary_routes() {
    assert!(mobile_path("/auth/native/refresh"));
    assert!(mobile_path("/v1/sign/trust-list"));
    assert!(mobile_path(
        "/v1/sign/envelopes/c048c763-31c3-4a92-8d46-4e1872a11da9/approve"
    ));
    assert!(!mobile_path("/auth/native/../internal"));
    assert!(!mobile_path("/v1/sign/envelopes/fake/approve"));
}

//! The health endpoints are always available. Regional routes are closed by default.
//! A deployment may opt into a loopback service for native authentication, mobile
//! Drive and Sign. Host checks run before the service can see any request.

use crate::database::Readiness;
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode};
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
const CLOSED: [&str; 14] = [
    "/v1/audit",
    "/v1/live",
    "/v1/live/",
    "/v1/mobile/",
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
    live: Option<crate::live::RoomRegistry>,
    mobile_port: Option<u16>,
    web: Option<crate::web::Pages>,
}

pub fn router(
    site: RegionalSite,
    readiness: Readiness,
    live: Option<crate::live::RoomRegistry>,
    mobile_port: Option<u16>,
    web: Option<crate::web::Pages>,
) -> Router {
    Router::new()
        .route("/livez", get(|| async { "ok\n" }))
        .route("/readyz", get(ready))
        .fallback(closed)
        .with_state(Arc::new(App {
            site,
            readiness,
            live,
            mobile_port,
            web,
        }))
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

async fn closed(State(app): State<Arc<App>>, request: axum::extract::Request) -> Response {
    let uri = request.uri();
    let hosts: Vec<&str> = request
        .headers()
        .get_all(header::HOST)
        .iter()
        .map(|host| host.to_str().unwrap_or_default())
        .collect();
    let code = refusal(&app.site, uri.path(), &hosts);
    // The editor itself: the right host, and no path of the service. It needs no database, so a
    // page that is only opened wakes none.
    if let (DriveErrorCode::NotFound, Some(web)) = (code, &app.web) {
        let query = uri.query().is_some();
        if let Some(page) = web.answer(request.method(), uri.path(), query, request.headers()) {
            return page;
        }
    }
    if let Some(live) = &app.live {
        let native = app.mobile_port.is_some()
            && mobile_path(uri.path())
            && request.headers().contains_key("dpop");
        if code == DriveErrorCode::RouteClosed && !native && crate::live::allowed(&request) {
            if let Err(reason) = app.readiness.check().await {
                return respond(
                    &ResponseHead::new(503).with_header("cache-control", "no-store"),
                    reason.as_bytes().to_vec(),
                );
            }
            return live.serve(request).await;
        }
    }
    if let Some(port) = app.mobile_port {
        if code == DriveErrorCode::RouteClosed && uri.query().is_none() && mobile_path(uri.path()) {
            let socket = uri.path().ends_with("/sync");
            let read = socket || uri.path().ends_with("/checkpoint");
            if (read && request.method() == axum::http::Method::GET)
                || (!read && request.method() == axum::http::Method::POST)
            {
                if let Ok(Some(response)) = tokio::time::timeout(
                    std::time::Duration::from_secs(20),
                    forward(port, request, socket),
                )
                .await
                {
                    return response;
                }
            }
        }
    }
    let (head, body) = bilingual_error_response(DriveError::new(code));
    respond(&head, serde_json::to_vec(&body).unwrap_or_default())
}

fn mobile_path(path: &str) -> bool {
    if matches!(
        path,
        "/auth/native/start"
            | "/auth/native/exchange"
            | "/auth/native/refresh"
            | "/auth/native/logout"
            | "/v1/sign/trust-list"
            | "/v1/mobile/shared"
    ) {
        return true;
    }
    let Some((prefix, action)) = path.rsplit_once('/') else {
        return false;
    };
    let Some((base, id)) = prefix.rsplit_once('/') else {
        return false;
    };
    matches!(
        (base, action),
        ("/v1/sign/envelopes", "challenge" | "approve")
            | ("/v1/mobile/documents", "content" | "sync" | "recovery")
            | ("/v1/live", "checkpoint")
    ) && uuid::Uuid::parse_str(id).is_ok_and(|u| !u.is_nil() && u.to_string() == id)
}

/// Relay only the explicitly configured regional service on this machine. Preserve the
/// public Host for DPoP and never follow redirects or pass through cookies.
#[tracing::instrument(skip_all)]
async fn forward(port: u16, mut request: axum::extract::Request, socket: bool) -> Option<Response> {
    use hyper_util::rt::TokioIo;
    let stream = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .ok()?;
    let (mut tx, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .ok()?;
    tokio::spawn(async move {
        let _ = connection.with_upgrades().await;
    });
    let inbound = socket.then(|| hyper::upgrade::on(&mut request));
    let (mut parts, body) = request.into_parts();
    parts.uri = parts.uri.path().parse().ok()?;
    let mut safe = axum::http::HeaderMap::new();
    for key in [
        "host",
        "content-type",
        "authorization",
        "dpop",
        "idempotency-key",
    ] {
        if let Some(v) = parts.headers.get(key) {
            safe.insert(key, v.clone());
        }
    }
    if socket {
        for key in [
            "upgrade",
            "connection",
            "sec-websocket-key",
            "sec-websocket-version",
            "sec-websocket-protocol",
        ] {
            if let Some(v) = parts.headers.get(key) {
                safe.insert(key, v.clone());
            }
        }
    }
    parts.headers = safe;
    let data = axum::body::to_bytes(body, 128 * 1024).await.ok()?;
    let mut reply = tx
        .send_request(axum::http::Request::from_parts(parts, Body::from(data)))
        .await
        .ok()?;
    if reply.status().is_redirection() {
        return None;
    }
    if let Some(inbound) = inbound {
        if reply.status() == StatusCode::SWITCHING_PROTOCOLS {
            let outbound = hyper::upgrade::on(&mut reply);
            tokio::spawn(async move {
                if let (Ok(client), Ok(service)) = tokio::join!(inbound, outbound) {
                    let _ = tokio::io::copy_bidirectional(
                        &mut TokioIo::new(client),
                        &mut TokioIo::new(service),
                    )
                    .await;
                }
            });
        }
    } else if reply.status() == StatusCode::SWITCHING_PROTOCOLS {
        return None;
    }
    reply.headers_mut().remove(header::SET_COOKIE);
    reply.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    Some(reply.map(Body::new))
}

/// Validate the region before deciding whether an opt-in route can be served.
fn refusal(site: &RegionalSite, path: &str, hosts: &[&str]) -> DriveErrorCode {
    let head = hosts
        .iter()
        .fold(RequestHead::new(Method::Get, path), |head, host| {
            head.with_header("host", *host)
        });
    if site.verify_host(&head).is_err() {
        DriveErrorCode::WrongRegion
    } else if mobile_path(path)
        || CLOSED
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

#[test]
fn mobile_gateway_does_not_forward_arbitrary_routes() {
    let id = "c048c763-31c3-4a92-8d46-4e1872a11da9";
    assert!(mobile_path(&format!("/v1/live/{id}/checkpoint")));
    assert!(mobile_path(&format!("/v1/mobile/documents/{id}/recovery")));
    assert!(!mobile_path(&format!("/v1/live/{id}/room")));
    assert!(!mobile_path("/v1/live/fake/checkpoint"));
    assert!(mobile_path("/auth/native/refresh"));
    assert!(mobile_path("/v1/sign/trust-list"));
    assert!(mobile_path(
        "/v1/sign/envelopes/c048c763-31c3-4a92-8d46-4e1872a11da9/approve"
    ));
    assert!(!mobile_path("/auth/native/../internal"));
    assert!(!mobile_path("/v1/sign/envelopes/fake/approve"));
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
            "/v1/audit",
            "/v1/live",
            "/v1/live/audit",
            "/v1/live/organization",
            "/v1/live/login",
            "/v1/live/callback",
            "/v1/live/logout",
            "/v1/live/signout",
            "/v1/live/c048c763-31c3-4a92-8d46-4e1872a11da9/room",
            "/v1/live/unknown",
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
        // The paths of the web editor are open only when there is one, and on this host only.
        for path in ["/", "/manifest.json", "/assets/a.js"] {
            assert_eq!(refusal(&site, path, &own), DriveErrorCode::NotFound);
            for hosts in wrong {
                assert_eq!(refusal(&site, path, hosts), DriveErrorCode::WrongRegion);
            }
        }
        assert_eq!(refusal(&site, "/mcpx", &own), DriveErrorCode::NotFound);
    }
}

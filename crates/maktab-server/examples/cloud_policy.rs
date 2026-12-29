//! Stateless policy module for the Durable Object. The Worker supplies verified
//! claims and owns I/O, time and randomness. No native Postgres or TLS here.
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub fn allows(role: &str, method: &str, path: &str) -> bool {
    use maktab_protocol::DocumentRole;
    use maktab_server::http::{
        live::{route, Access},
        Method,
    };
    let role = match role {
        "owner" => Access::Account(DocumentRole::Owner),
        "editor" => Access::Account(DocumentRole::Editor),
        "commenter" => Access::Account(DocumentRole::Commenter),
        "viewer" => Access::Account(DocumentRole::Viewer),
        "link" => Access::Link,
        _ => return false,
    };
    let method = match method {
        "GET" => Method::Get,
        "POST" => Method::Post,
        _ => return false,
    };
    route(method, path).is_some_and(|e| role.permits(e))
}

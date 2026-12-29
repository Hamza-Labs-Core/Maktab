//! Agents that people connect to their shared documents (`S09-08`).
//!
//! A person approves a grant: which documents, what the agent may do there and until when.
//! The agent then calls the fifteen operations of [`maktab_protocol::agents`] over MCP
//! ([`mcp`]) or REST ([`rest`]). Every call checks the grant and the person's live role again
//! ([`operations`]), so an agent never does more than its person can do right now. Agents
//! can't share, delete, invite or approve: those operations don't exist here.
//!
//! The host gives documents, storage, time and randomness as traits. [`pg`] keeps grants and
//! journals in PostgreSQL.
//!
//! Events (`agent.grant.create`, `agent.grant.revoke`, `agent.mcp.call`, `agent.rest.call`,
//! `agent.undo` and `agent.loop.pause`) carry ids and fixed codes only.

pub mod grants;
pub mod mcp;
pub mod operations;
#[cfg(not(target_arch = "wasm32"))]
pub mod pg;
pub mod rest;

use crate::http::{
    origin::{with_auth_security_headers, RegionalSite},
    RequestHead, ResponseHead,
};
use maktab_protocol::agents::{AgentError, AgentErrorCode};
use operations::{AgentService, Caller};
use serde::Serialize;

type Reply<T> = Result<T, AgentError>;

/// A response head with its body.
pub type HttpAnswer = (ResponseHead, Vec<u8>);

/// Larger requests are refused.
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

fn invalid(hint: &'static str) -> AgentError {
    AgentError::hinted(AgentErrorCode::InvalidRequest, hint)
}

/// Find out which agent sent a request, and refuse requests from places that may not ask.
fn admit(
    service: &AgentService,
    site: &RegionalSite,
    head: &RequestHead,
    body: &[u8],
) -> Reply<Caller> {
    check_host(service, site, head)?;
    // Programs send no origin. A browser does, and only this region's own pages may ask.
    if head.header_values("origin").next().is_some() && site.verify_origin(head).is_err() {
        return Err(AgentErrorCode::Forbidden.into());
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(AgentErrorCode::TooLarge.into());
    }
    let key = bearer(head).ok_or(AgentErrorCode::Unauthorized)?;
    let caller = service.authenticate(key)?;
    service.grant(&caller)?;
    Ok(caller)
}

fn check_host(service: &AgentService, site: &RegionalSite, head: &RequestHead) -> Reply<()> {
    if site.region() == service.region && site.verify_host(head).is_ok() {
        Ok(())
    } else {
        Err(invalid("this is not the address of this region"))
    }
}

fn bearer(head: &RequestHead) -> Option<&str> {
    let value = head.single_header("authorization").ok()??;
    let (scheme, key) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| key.trim())
}

fn json_answer<T: Serialize>(status: u16, value: &T) -> HttpAnswer {
    let (status, body) = match serde_json::to_vec(value) {
        Ok(body) => (status, body),
        Err(_) => (500, Vec::new()),
    };
    let head = with_auth_security_headers(ResponseHead::new(status))
        .with_header("content-type", "application/json");
    (head, body)
}

fn refusal(error: &AgentError) -> HttpAnswer {
    let (mut head, body) = json_answer(error.code.http_status(), error);
    if let Some(secs) = error.retry_after_secs {
        head = head.with_header("retry-after", secs.to_string());
    }
    if head.status == 401 {
        head = head.with_header("www-authenticate", "Bearer");
    }
    (head, body)
}

/// The path exists, but not with this method.
fn not_allowed(allow: &str) -> HttpAnswer {
    let (head, body) = json_answer(405, &invalid("this address needs another method"));
    (head.with_header("allow", allow), body)
}

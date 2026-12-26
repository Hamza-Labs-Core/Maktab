//! Regional Sign HTTP adapter. Object grants are resolved by the authenticated
//! host for this exact target before entering the command transaction.
use crate::http::{origin::RegionalSite, Method, RequestHead, ResponseHead};
use maktab_crypto::secret::sha256;
use maktab_protocol::sign::automation::{Dispatch, Embedded};
use maktab_sign_service::{Error, Hash};
use serde::Deserialize;
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub manifest: Uuid,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Publish {
    pub draft_version: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    pub challenge: String,
    pub contact: String,
    pub proof: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Import {
    pub upload: Uuid,
    pub template: Uuid,
    pub version: u64,
    pub map: BTreeMap<String, String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subscription {
    pub destination: Uuid,
    pub events: Vec<maktab_protocol::sign::events::Kind>,
    pub key_ref: Uuid,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replay {
    pub reason: Uuid,
}
pub enum Command {
    Create(Draft),
    Publish(Uuid, Publish),
    Start(Uuid, Start),
    Embed(Embedded),
    Preview(Import),
    Dispatch(Uuid, Dispatch),
    Retry(Uuid, Dispatch),
    Subscribe(Subscription),
    Replay(Uuid, Replay),
}
pub struct Request {
    pub key: Uuid,
    pub digest: Hash,
    pub command: Command,
}
pub struct Grants {
    pub sender: bool,
    pub integration: bool,
    pub admin: bool,
}
fn id(s: &str) -> Result<Uuid, Error> {
    Uuid::parse_str(s)
        .ok()
        .filter(|v| !v.is_nil())
        .ok_or(Error::Invalid)
}
fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Error> {
    serde_json::from_slice(body).map_err(|_| Error::Invalid)
}
fn parts(path: &str) -> Result<Vec<&str>, Error> {
    Ok(path
        .strip_prefix("/v1/sign/")
        .ok_or(Error::Invalid)?
        .split('/')
        .collect())
}
pub fn post(
    site: RegionalSite,
    head: &RequestHead,
    body: &[u8],
    grants: Grants,
) -> Result<Request, Error> {
    if head.method != Method::Post
        || body.len() > 128000
        || site.verify_host(head).is_err()
        || site.verify_origin(head).is_err()
    {
        return Err(Error::Forbidden);
    }
    let header = |name: &str| {
        head.single_header(name)
            .ok()
            .flatten()
            .ok_or(Error::Invalid)
    };
    let key = id(header("Idempotency-Key")?)?;
    let command = match parts(&head.target)?.as_slice() {
        ["templates"] if grants.sender => Command::Create(parse(body)?),
        ["templates", t, "versions"] if grants.sender => {
            let p: Publish = parse(body)?;
            if p.draft_version == 0 || header("If-Match")? != format!("\"{}\"", p.draft_version) {
                return Err(Error::Stale);
            }
            Command::Publish(id(t)?, p)
        }
        ["powerforms", f, "starts"] => Command::Start(id(f)?, parse(body)?),
        ["embedded-sessions"] if grants.integration => Command::Embed(parse(body)?),
        ["bulk", "preview"] if grants.sender => {
            tracing::info!(name:"bulk.preview",requested=true);
            Command::Preview(parse(body)?)
        }
        ["bulk", j, "dispatch"] if grants.sender => Command::Dispatch(id(j)?, parse(body)?),
        ["bulk", j, "retry"] if grants.sender => Command::Retry(id(j)?, parse(body)?),
        ["subscriptions"] if grants.admin => Command::Subscribe(parse(body)?),
        ["deliveries", d, "replay"] if grants.admin => Command::Replay(id(d)?, parse(body)?),
        _ => return Err(Error::Forbidden),
    };
    Ok(Request {
        key,
        digest: sha256(body),
        command,
    })
}
pub fn rows(site: RegionalSite, head: &RequestHead, grants: Grants) -> Result<(Uuid, u32), Error> {
    if head.method != Method::Get || site.verify_host(head).is_err() || !grants.sender {
        return Err(Error::Forbidden);
    }
    let (path, cursor) = head
        .target
        .split_once("?cursor=")
        .unwrap_or((&head.target, "0"));
    match parts(path)?.as_slice() {
        ["bulk", j, "rows"] => Ok((id(j)?, cursor.parse().map_err(|_| Error::Invalid)?)),
        _ => Err(Error::Invalid),
    }
}
pub fn landing(path: &str) -> Result<(ResponseHead, &'static str), Error> {
    id(path.strip_prefix("/forms/").ok_or(Error::Invalid)?)?;
    Ok((
        ResponseHead::new(200)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_header("Cache-Control", "private, no-store")
            .with_header("Referrer-Policy", "no-referrer")
            .with_header(
                "Content-Security-Policy",
                "default-src 'none'; frame-ancestors 'none'; base-uri 'none'",
            ),
        r#"<!doctype html><html lang="en"><title>Maktab Sign</title><main><h1>Start a signing request</h1><p lang="ar" dir="rtl">بدء طلب توقيع</p></main></html>"#,
    ))
}
pub fn pending() -> (ResponseHead, &'static str) {
    (
        ResponseHead::new(202)
            .with_header("Cache-Control", "private, no-store")
            .with_header("Content-Type", "application/json"),
        r#"{"status":"pending"}"#,
    )
}

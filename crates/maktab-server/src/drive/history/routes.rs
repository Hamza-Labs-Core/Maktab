use super::*;
use crate::{
    drive::http::{bilingual_error_response, parse_idempotency_key},
    http::{
        origin::{with_auth_security_headers, RegionalSite},
        Method, RequestHead, ResponseHead,
    },
};
use maktab_protocol::drive::DriveApiError;

fn parse(head: &RequestHead, body: &[u8], workspace: Uuid) -> Result<(ItemId, Action)> {
    let bad = DriveError::new(Code::InvalidInput);
    let missing = DriveError::new(Code::NotFound);
    let parts: Vec<_> = head.path().split('/').collect();
    let ["", "v1", "workspaces", w, "items", i, tail @ ..] = parts.as_slice() else {
        return Err(missing);
    };
    let uuid = |s: &str| super::super::version_api::parse_id(s).ok_or(missing);
    if uuid(w)? != workspace {
        return Err(missing);
    }
    let item = ItemId(uuid(i)?);
    if body.len() > 65536 {
        return Err(Code::PayloadTooLarge.into());
    }
    if head.method != Method::Post && !body.is_empty() {
        return Err(bad);
    }
    let mut params = std::collections::BTreeMap::new();
    if let Some(query) = head.query() {
        for (k, v) in crate::http::parse_query(query).map_err(|_| bad)? {
            if params.insert(k, v).is_some() {
                return Err(bad);
            }
        }
    }
    let action = match (head.method, tail) {
        (Method::Get, ["versions"]) => {
            let before = params
                .remove("before_seq")
                .map(|s| s.parse::<i64>())
                .transpose()
                .map_err(|_| bad)?;
            let limit = params
                .remove("limit")
                .map(|s| s.parse::<i64>())
                .transpose()
                .map_err(|_| bad)?
                .unwrap_or(50);
            if before.is_some_and(|n| n <= 0) || !(1..=100).contains(&limit) {
                return Err(bad);
            }
            Action::List(before, limit)
        }
        (Method::Get, ["versions", v]) => Action::Preview(VersionId(uuid(v)?)),
        (Method::Post, ["versions"]) => {
            let c: Checkpoint = serde_json::from_slice(body).map_err(|_| bad)?;
            if !(1..=120).contains(&c.label.chars().count())
                || c.label.trim().is_empty()
                || c.label.chars().any(char::is_control)
            {
                return Err(bad);
            }
            Action::Name(c)
        }
        (Method::Post, ["versions", v, "restore"]) => {
            let raw = head
                .single_header("if-match")
                .map_err(|_| bad)?
                .ok_or(bad)?;
            let n = raw
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .and_then(|v| v.parse::<i64>().ok())
                .ok_or(bad)?;
            if n <= 0 || raw != format!("\"{n}\"") {
                return Err(bad);
            }
            Action::Restore(
                VersionId(uuid(v)?),
                serde_json::from_slice(body).map_err(|_| bad)?,
                Revision(n),
            )
        }
        (Method::Post, ["comparisons"]) => {
            Action::Compare(serde_json::from_slice(body).map_err(|_| bad)?)
        }
        (Method::Get, ["comparisons", id]) => {
            let mode = match params.remove("mode").as_deref() {
                Some("inline") => Mode::Inline,
                Some("side_by_side") => Mode::SideBySide,
                _ => return Err(bad),
            };
            let cursor = params.remove("cursor");
            if cursor.as_ref().is_some_and(|c| c.len() != 48) {
                return Err(bad);
            }
            Action::Page(uuid(id)?, mode, cursor)
        }
        (Method::Delete, ["comparisons", id]) => Action::Cancel(uuid(id)?),
        _ => return Err(missing),
    };
    if !params.is_empty() {
        return Err(bad);
    }
    Ok((item, action))
}

/// Mount behind the regional session/CSRF or DPoP middleware. Never accept share sessions.
pub fn handle_history(
    service: &History<'_>,
    mut tx: PgDriveTx<'_>,
    site: &RegionalSite,
    actor: ActorId,
    head: &RequestHead,
    body: &[u8],
) -> std::result::Result<(ResponseHead, Vec<u8>), (ResponseHead, DriveApiError)> {
    let s = tx.scoped().scope();
    if s.region != site.region() || site.verify_host(head).is_err() {
        return Err(bilingual_error_response(Code::WrongRegion.into()));
    }
    let op = if head.method == Method::Get {
        None
    } else {
        if site.verify_origin(head).is_err() {
            return Err(bilingual_error_response(Code::Forbidden.into()));
        }
        Some(parse_idempotency_key(head).map_err(bilingual_error_response)?)
    };
    let (item, action) = parse(head, body, s.workspace_id.0).map_err(bilingual_error_response)?;
    let (status, event) = match action {
        Action::Name(_) => (201, "snapshot.seal"),
        Action::Restore(..) => (201, "version.restore"),
        Action::Compare(_) => (202, "diff.queued"),
        Action::Cancel(_) => (204, "diff.cancel"),
        Action::Page(..) => (200, "diff.page"),
        _ => (200, "history.read"),
    };
    let started = std::time::Instant::now();
    let result = service.execute(tx, actor, item, op, action);
    tracing::info!(name:"history.request",operation=event,tenant_id=%s.tenant_id.0,workspace_id=%s.workspace_id.0,doc_id=%item.0,region=?s.region,op_id=?op.map(|o|o.0),outcome=if result.is_ok(){"ok"}else{"denied_or_failed"},latency_ms=started.elapsed().as_millis() as u64);
    let bytes = result.map_err(bilingual_error_response)?;
    let mut response = with_auth_security_headers(ResponseHead::new(status));
    if status != 204 {
        response = response.with_header("content-type", "application/json; charset=utf-8")
    }
    Ok((response, bytes))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scoped_and_fenced() {
        let id = Uuid::from_u128(1);
        let root = format!("/v1/workspaces/{id}/items/{id}");
        let post = RequestHead::new(Method::Post, format!("{root}/versions/{id}/restore"));
        let body = br#"{"expected_epoch":2,"expected_frontier":[1]}"#;
        for tag in ["*", "2", "W/\"2\"", "\"02\""] {
            assert!(parse(&post.clone().with_header("if-match", tag), body, id).is_err())
        }
        assert!(parse(&post.with_header("if-match", "\"2\""), body, id).is_ok());
        for query in [
            "limit=0",
            "limit=101",
            "limit=1&limit=2",
            "before_seq=-1",
            "target=x",
        ] {
            assert!(parse(
                &RequestHead::new(Method::Get, format!("{root}/versions?{query}")),
                b"",
                id
            )
            .is_err())
        }
        let get = RequestHead::new(Method::Get, format!("{root}/versions"));
        assert!(parse(&get, b"", Uuid::nil()).is_err());
    }
}

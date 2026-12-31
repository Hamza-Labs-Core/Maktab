//! Reading the audit chain over HTTP: `GET /v1/audit?after=<seq>`, or the same under the
//! paths of live sharing.
//!
//! The answer has what [`maktab_protocol::audit::AuditRecord`] is hashed from, so that the
//! administrator's browser recomputes every hash itself and does not have to believe this
//! server. The live service answers in the same form about its own chains.
//!
//! The caller authenticates the request first and builds the [`AuditReader`] from the
//! session and the auditor allowlist. The read is recorded before anything is served.

use super::chain::{AuditChain, AuditError, AuditReader, StoredEntry};
use crate::drive::version_api::{json_response, ApiResponse, RETRY_AFTER_SECS};
use crate::http::{Method, RequestHead};
use maktab_protocol::audit::AuditHead;
use serde_json::{json, Value};

pub const PATH: &str = "/v1/audit";
/// For a host that only passes on the paths of live sharing.
pub const LIVE_PATH: &str = "/v1/live/audit";
/// Records in one answer. The reader asks again after the last one it got.
pub const PAGE_RECORDS: usize = 500;

fn hex(hash: &[u8; 32]) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn record(entry: &StoredEntry) -> Value {
    let record = &entry.record;
    json!({
        "seq": record.seq,
        "prev": hex(&record.prev_hash),
        "time_ms": record.time_ms,
        "actor": record.actor_id,
        "event": record.event.as_str(),
        "target": record.target_id,
        "outcome": record.outcome.as_str(),
        "policy": record.policy_ver,
        "op": record.op_id.0,
        "hash": hex(&entry.entry_hash),
    })
}

/// `after=<seq>` and nothing else. Without a query, from the first record on.
fn after(head: &RequestHead) -> Option<u64> {
    let Some(query) = head.query() else {
        return Some(0);
    };
    let digits = query.strip_prefix("after=")?;
    let plain = (1..=15).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit());
    plain.then(|| digits.parse().ok()).flatten()
}

fn error(status: u16, code: &str) -> ApiResponse {
    json_response(status, &json!({ "error": code }))
}

pub fn handle(chain: &AuditChain, reader: &AuditReader, head: &RequestHead) -> ApiResponse {
    if !matches!(head.path(), PATH | LIVE_PATH) {
        return error(404, "missing");
    }
    if head.method != Method::Get {
        return error(405, "method");
    }
    let Some(after) = after(head) else {
        return error(400, "invalid");
    };
    let page = chain
        .read(reader, after, PAGE_RECORDS)
        // The last page ends at its own last record. Events since would look cut off.
        .and_then(|records| match records.last() {
            Some(last) if records.len() < PAGE_RECORDS => {
                let (seq, hash) = (last.record.seq, last.entry_hash);
                Ok((records, AuditHead { seq, hash }))
            }
            _ => Ok((records, chain.head(reader.tenant)?)),
        });
    let (response, outcome) = match page {
        Ok((records, end)) => {
            let records: Vec<Value> = records.iter().map(record).collect();
            let body = json!({
                "region": chain.region().as_str(),
                "tenant": reader.tenant.0,
                "head": { "seq": end.seq, "hash": hex(&end.hash) },
                "records": records,
            });
            (json_response(200, &body), "ok")
        }
        // Without a second factor the way on is to sign in again, not to ask for a right.
        Err(AuditError::Denied) if reader.approved => (error(403, "mfa"), "denied"),
        Err(AuditError::Denied) => (error(403, "denied"), "denied"),
        Err(AuditError::Unavailable | AuditError::Frozen) => {
            let mut response = error(503, "unavailable");
            response.head = response
                .head
                .with_header("retry-after", RETRY_AFTER_SECS.to_string());
            (response, "failed")
        }
    };
    tracing::info!(name: "audit.served", outcome);
    response
}

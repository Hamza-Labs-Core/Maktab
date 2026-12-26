//! The default save path needs no transport or credentials.
pub use maktab_collab::print::{FrozenVersion, Line, Page, Paint, Projection, VerifiedPdf};
use maktab_protocol::{
    drive::{ItemId, VersionId},
    export::{ExportError, SharePdf},
    OperationId, WorkspaceId,
};
use std::sync::atomic::AtomicBool;

pub fn save_to_device(
    input: &FrozenVersion,
    reviewed: VersionId,
    font: &[u8],
    cancel: &AtomicBool,
) -> Result<Vec<u8>, ExportError> {
    if input.version != reviewed {
        return Err(ExportError::Conflict);
    }
    maktab_collab::print::compose(input, font, cancel).map(VerifiedPdf::into_bytes)
}

/// Relative paths only. The authenticated transport supplies the regional origin.
pub fn share_request(
    workspace: WorkspaceId,
    item: ItemId,
    version: VersionId,
    op: OperationId,
    request: SharePdf,
) -> Result<ShareRequest, ExportError> {
    if request.reviewed_version != version || op.0.is_nil() {
        return Err(ExportError::Conflict);
    }
    Ok(ShareRequest {
        path: format!(
            "/v1/workspaces/{}/items/{}/versions/{}/pdf-exports",
            workspace.0, item.0, version.0
        ),
        idempotency_key: op,
        body: request,
    })
}
pub struct ShareRequest {
    pub path: String,
    pub idempotency_key: OperationId,
    pub body: SharePdf,
}

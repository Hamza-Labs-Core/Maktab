//! Install one subscriber per native process or browser worker.
use maktab_protocol::{
    ActorId, DocumentId, HomeRegion, OperationId, RequestId, TenantId, WorkspaceId,
};
use tracing::Subscriber;

#[cfg(not(target_arch = "wasm32"))]
mod file;
#[cfg(not(target_arch = "wasm32"))]
pub use file::init_desktop;
mod layer;
#[cfg(any(test, target_arch = "wasm32"))]
mod page;
mod secret;

pub use secret::SecretString;

/// Opaque correlation IDs only. Never put user names or document data in a span.
pub struct RequestContext {
    pub request_id: RequestId,
    pub region: HomeRegion,
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub doc_id: DocumentId,
    pub actor_id: ActorId,
    pub op_id: OperationId,
}

impl RequestContext {
    /// Enter synchronously or attach to a future with `tracing::Instrument`.
    pub fn span(&self) -> tracing::Span {
        tracing::info_span!(
            "maktab.request",
            request_id = self.request_id.0.as_u128(),
            region = self.region.as_str(),
            tenant_id = self.tenant_id.0.as_u128(),
            workspace_id = self.workspace_id.0.as_u128(),
            doc_id = self.doc_id.0.as_u128(),
            actor_id = self.actor_id.0.as_u128(),
            op_id = self.op_id.0.as_u128(),
        )
    }
}

/// Anonymous browser-local correlation scope. Leaves unavailable identity and
/// regional fields absent so local sessions never leak account or residency state.
pub struct LocalWebContext {
    pub request_id: RequestId,
    pub op_id: OperationId,
}

impl LocalWebContext {
    pub fn span(&self) -> tracing::Span {
        tracing::info_span!(
            "maktab.request",
            request_id = self.request_id.0.as_u128(),
            op_id = self.op_id.0.as_u128(),
        )
    }
}

pub struct TelemetryConfig {
    #[cfg(not(target_arch = "wasm32"))]
    pub log_dir: std::path::PathBuf,
}

impl TelemetryConfig {
    /// Require an explicit directory on native hosts. Browser workers use the console.
    pub fn from_env() -> std::io::Result<Self> {
        Ok(Self {
            #[cfg(not(target_arch = "wasm32"))]
            log_dir: std::env::var_os("MAKTAB_LOG_DIR")
                .filter(|path| !path.is_empty())
                .ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "MAKTAB_LOG_DIR is required",
                    )
                })?
                .into(),
        })
    }
}

pub type InitError = Box<dyn std::error::Error + Send + Sync>;

/// Fail startup if the file cannot be opened or another global subscriber exists.
pub fn init_telemetry(config: TelemetryConfig) -> Result<(), InitError> {
    tracing::subscriber::set_global_default(subscriber(config)?)?;
    tracing::info!(name: "telemetry.started", "logging initialized");
    Ok(())
}

/// Install the console-only structured subscriber in a browser realm.
#[cfg(target_arch = "wasm32")]
pub fn init_web_telemetry() -> Result<(), InitError> {
    init_telemetry(TelemetryConfig {})
}

#[cfg(not(target_arch = "wasm32"))]
pub fn subscriber(config: TelemetryConfig) -> Result<impl Subscriber + Send + Sync, InitError> {
    use tracing_subscriber::layer::SubscriberExt;
    Ok(tracing_subscriber::registry().with(file::JsonLayer::new(config)?))
}

#[cfg(target_arch = "wasm32")]
pub fn subscriber(_: TelemetryConfig) -> Result<impl Subscriber + Send + Sync, InitError> {
    let write = |line: &str| web_sys::console::log_1(&line.into());
    Ok(page::PageSubscriber::new(write))
}

#[cfg(test)]
mod tests;

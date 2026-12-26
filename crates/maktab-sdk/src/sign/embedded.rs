use uuid::Uuid;
pub const CREATE: &str = "/v1/sign/embedded-sessions";
pub const PREVIEW: &str = "/v1/sign/bulk/preview";
pub fn bulk_path(job: Uuid, retry: bool) -> String {
    format!(
        "/v1/sign/bulk/{job}/{}",
        if retry { "retry" } else { "dispatch" }
    )
}
/// Only accept completion notifications from the exact regional iframe WindowProxy.
pub fn completed(
    expected_origin: &str,
    event_origin: &str,
    same_window: bool,
    nonce: Uuid,
    received: Uuid,
) -> bool {
    same_window
        && expected_origin.starts_with("https://")
        && expected_origin == event_origin
        && !nonce.is_nil()
        && nonce == received
}

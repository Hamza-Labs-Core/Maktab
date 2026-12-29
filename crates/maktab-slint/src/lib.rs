//! Connected chrome only. Hosts retain ownership of the platform and telemetry guard.
#![cfg(feature = "cloud")]
#![deny(unsafe_code)]
pub mod bridge;
pub mod geometry;
pub mod reducer;

/// A known document ending and its advertised media type must name the same app.
pub fn document_app(extension: &str, mime: Option<&str>) -> Option<maktab_protocol::AppType> {
    use maktab_protocol::web::LocalFormat;
    let format = LocalFormat::from_extension(extension)?;
    if mime.is_some_and(|m| LocalFormat::from_mime(m) != Some(format)) {
        return None;
    }
    tracing::debug!(name:"hub.open_format",format=format.as_str());
    Some(format.engine().to_app_type())
}

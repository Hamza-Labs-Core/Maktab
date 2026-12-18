//! Entry point for the `maktab-web` Leptos 0.8 CSR shell.

#[cfg(target_arch = "wasm32")]
fn main() {
    let _ = maktab_telemetry::init_web_telemetry();
    leptos::prelude::mount_to_body(maktab_web::app::AppShell);
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    // Native workspace builds run unit and integration tests against `maktab_web` library modules.
    let _ = maktab_web::locale::verify_locale_key_parity();
}

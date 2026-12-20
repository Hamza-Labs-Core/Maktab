//! Worker entry point. `wasm-bindgen` runs `main` when the module is instantiated.

fn main() {
    #[cfg(target_arch = "wasm32")]
    maktab_wasm::worker::run();
}

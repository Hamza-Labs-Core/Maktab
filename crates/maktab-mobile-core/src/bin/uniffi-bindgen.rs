//! Generates the Swift and Kotlin bindings of the library built from the same lockfile.

fn main() {
    uniffi::uniffi_bindgen_main();
}

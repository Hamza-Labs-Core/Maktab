#![deny(unsafe_code)]
fn main() {
    let kit = std::path::PathBuf::from(std::env::var_os("DEP_MAKTAB_SLINT_V1_INCLUDE").unwrap());
    println!("cargo:rerun-if-changed={}", kit.display());
    let chrome = std::path::PathBuf::from(std::env::var_os("DEP_MAKTAB_KIT_UI_DIR").unwrap());
    println!("cargo:rerun-if-changed={}", chrome.display());
    let config = slint_build::CompilerConfiguration::new()
        .with_edition((1, 19))
        .with_debug_info(true)
        .with_library_paths([("maktab".into(), kit), ("maktab-kit".into(), chrome)].into());
    slint_build::compile_with_config("ui/hub.slint", config).unwrap();
}

fn main() {
    let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("ui");
    println!("cargo:include={}", root.display());
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-changed=i18n");
    #[cfg(feature = "fixtures")]
    {
        println!("cargo:rerun-if-env-changed=MAKTAB_HOST");
        let host = std::env::var("MAKTAB_HOST").unwrap_or_else(|_| "jadawel".into());
        assert!(matches!(
            host.as_str(),
            "jadawel" | "wathaeq" | "nosos" | "shara2e7" | "rosoom"
        ));
        let config = slint_build::CompilerConfiguration::new()
            .with_edition((1, 19))
            .with_library_paths([("maktab".into(), root)].into());
        slint_build::compile_with_config(format!("tests/hosts/{host}.slint"), config).unwrap();
    }
}

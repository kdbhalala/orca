fn main() {
    if std::env::var_os("CARGO_CFG_UNIX").is_some() {
        let source = "../../../native/provider-exec/provider-exec.c";
        println!("cargo:rerun-if-changed={source}");
        cc::Build::new()
            .file(source)
            .define("main", "orca_provider_main")
            .compile("orca_provider");
    }
}

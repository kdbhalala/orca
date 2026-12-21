fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/ports/darwin.c");
        cc::Build::new()
            .file("src/ports/darwin.c")
            .compile("orca_ports");
    }
}

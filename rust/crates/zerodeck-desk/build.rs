fn main() {
    println!("cargo:rerun-if-changed=src/vpn/capture.c");
    if std::env::var_os("CARGO_FEATURE_ZBAR").is_some() {
        println!("cargo:rerun-if-changed=src/vpn/zbar.c");
        cc::Build::new().file("src/vpn/zbar.c").compile("vpn_zbar");
        println!("cargo:rustc-link-lib=zbar");
    }
    cc::Build::new()
        .file("src/vpn/capture.c")
        .compile("vpn_capture");
}

//! Compiles moonlight-common-c (with its enet and nanors submodules) for the
//! device only. Other targets (the host, for tests and screenshots) get no C
//! code; the crate then reports `AVAILABLE = false`.

use std::path::PathBuf;

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../../third_party/moonlight-common-c");
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    println!("cargo::rustc-check-cfg=cfg(moonlight)");
    println!("cargo::rerun-if-changed=src/shim.c");
    println!("cargo::rerun-if-changed={}", root.join("src").display());
    if !(arch == "aarch64" && os == "linux") {
        return;
    }
    println!("cargo::rustc-cfg=moonlight");

    let mut b = cc::Build::new();
    b.std("gnu11")
        .warnings(false)
        .define("NDEBUG", None)
        .flag_if_supported("-Wno-maybe-uninitialized");
    for d in [
        "HAS_FCNTL",
        "HAS_IOCTL",
        "HAS_POLL",
        "HAS_GETADDRINFO",
        "HAS_GETNAMEINFO",
        "HAS_GETHOSTBYNAME_R",
        "HAS_GETHOSTBYADDR_R",
        "HAS_INET_PTON",
        "HAS_INET_NTOP",
        "HAS_MSGHDR_FLAGS",
        "HAS_SOCKLEN_T",
    ] {
        b.define(d, Some("1"));
    }
    b.include(root.join("src"))
        .include(root.join("enet/include"))
        .include(root.join("nanors"))
        .include(root.join("nanors/deps"))
        .include(root.join("nanors/deps/obl"));
    let mut files: Vec<PathBuf> = std::fs::read_dir(root.join("src"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "c"))
        .collect();
    for f in [
        "callbacks.c",
        "compress.c",
        "host.c",
        "list.c",
        "packet.c",
        "peer.c",
        "protocol.c",
        "unix.c",
    ] {
        files.push(root.join("enet").join(f));
    }
    for f in ["rs.c", "deps/obl/oblas_common.c", "deps/obl/oblas_lite.c"] {
        files.push(root.join("nanors").join(f));
    }
    files.sort();
    b.files(&files)
        .file("src/shim.c")
        .compile("moonlight-common-c");
    println!("cargo::rustc-link-lib=crypto");
    println!("cargo::rustc-link-lib=opus");
}

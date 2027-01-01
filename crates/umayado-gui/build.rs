fn main() {
    println!("cargo::rerun-if-env-changed=UMAYADO_RELEASE_BUILD");
    println!("cargo::rustc-check-cfg=cfg(umayado_release_build)");
    if std::env::var("UMAYADO_RELEASE_BUILD").as_deref() == Ok("1") {
        println!("cargo::rustc-cfg=umayado_release_build");
    }
}

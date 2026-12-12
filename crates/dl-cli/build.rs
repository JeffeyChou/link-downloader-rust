fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // Debug builds of the async CLI dispatcher can exhaust a 1 MiB main stack
    // before the loopback listener starts. Reserve 8 MiB for the Windows CLI.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let stack = match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => "/STACK:8388608",
            Ok("gnu") => "-Wl,--stack,8388608",
            _ => return,
        };
        println!("cargo::rustc-link-arg-bin=dl={stack}");
    }
}

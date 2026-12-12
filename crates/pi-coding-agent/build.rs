fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    // The single-threaded CLI polls the full RPC startup future on the main stack.
    // Reserve the same 8 MiB as a Linux worker instead of the MSVC default of 1 MiB.
    let reserve = 8 * 1024 * 1024;
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo::rustc-link-arg-bin=pi=/STACK:{reserve}");
    } else {
        println!("cargo::rustc-link-arg-bin=pi=-Wl,--stack,{reserve}");
    }
}

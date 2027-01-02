fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        // NDK r27 still defaults to 4 KiB ELF segments. ZIP alignment alone is insufficient.
        // https://developer.android.com/guide/practices/page-sizes
        println!(
            "cargo::rustc-link-arg-cdylib=-Wl,-z,max-page-size=16384,-z,common-page-size=16384"
        );
    }
}

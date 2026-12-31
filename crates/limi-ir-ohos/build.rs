fn main() {
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "ohos" {
        println!("cargo:rustc-link-lib=dylib=ace_napi.z");
    }
}

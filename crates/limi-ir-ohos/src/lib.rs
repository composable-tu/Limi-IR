//! Pure-Rust HarmonyOS N-API bridge (`liblimi_ir_ohos.so`) for cross-platform `Limi-IR`.
//!
//! Consumes `limi-ir-core` and `limi-ir-adapters` directly via Cargo Git Tag and exposes
//! a memory-safe, non-blocking ArkTS Node-API module linking directly against `libace_napi.z.so`.

pub mod engine_registry;

#[cfg(target_env = "ohos")]
mod napi_bridge;
#[cfg(target_env = "ohos")]
mod napi_sys;

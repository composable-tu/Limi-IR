//! Pure-Rust JNI bridge for `personal.limi.ir.LimiIrNativeBridge` on Android ART and JVM host tests.
//!
//! Compiles to:
//! - `liblimi_ir_jni.so` on Android (`arm64-v8a`, `armeabi-v7a`, `x86_64`) via `cargo-ndk`
//! - `liblimi_ir_jni.dylib` / `.so` on macOS / Linux for JVM unit tests (`testAndroidHostTest`)
//!
//! Safety guarantees:
//! - All engine handles are managed via a synchronized opaque ID registry (`Arc<LimiIrEngine>`),
//!   making double-destroy, stale-handle use, and concurrent destroy-during-clean completely safe.
//! - Oversized JNI string payloads are rejected before deserialization.
//! - Malformed non-empty `RuleOverrides` JSON throws `IllegalArgumentException` instead of
//!   silently falling back to default overrides.
//! - Host network callbacks execute inside a JNI local frame (no local-reference exhaustion),
//!   enforce public HTTP(S) SSRF checks, and report callback exceptions in `callbackErrors`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use jni::objects::{JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jint, jlong, jstring, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use limi_ir_adapters::{compile_single_source, IrSourceInputs, LimiIrEngine};
use limi_ir_core::{
    is_safe_public_network_url, IrBundle, IrConflictPolicy, IrModule, IrNetworkResolver,
    LimiIrLinker, RuleOverrides, Url, LIMI_IR_VERSION,
};

/// Documented JNI payload bounds protecting mobile hosts against oversized/hostile inputs.
pub const MAX_INPUTS_JSON_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_SINGLE_SOURCE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_BUNDLE_JSON_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_OVERRIDES_JSON_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_URL_BYTES: usize = 64 * 1024;

static NEXT_HANDLE: AtomicI64 = AtomicI64::new(1);
static ENGINES: OnceLock<RwLock<HashMap<jlong, Arc<LimiIrEngine>>>> = OnceLock::new();

fn engines_table() -> &'static RwLock<HashMap<jlong, Arc<LimiIrEngine>>> {
    ENGINES.get_or_init(|| RwLock::new(HashMap::new()))
}

fn register_engine(engine: LimiIrEngine) -> jlong {
    let id = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    if id <= 0 {
        return 0;
    }
    let mut map = engines_table()
        .write()
        .unwrap_or_else(|poison| poison.into_inner());
    map.insert(id, Arc::new(engine));
    id
}

fn lookup_engine(handle: jlong) -> Option<Arc<LimiIrEngine>> {
    if handle <= 0 {
        return None;
    }
    let map = engines_table()
        .read()
        .unwrap_or_else(|poison| poison.into_inner());
    map.get(&handle).cloned()
}

fn remove_engine(handle: jlong) -> bool {
    if handle <= 0 {
        return false;
    }
    let mut map = engines_table()
        .write()
        .unwrap_or_else(|poison| poison.into_inner());
    map.remove(&handle).is_some()
}

fn throw_illegal_arg(env: &mut JNIEnv<'_>, message: &str) {
    if !env.exception_check().unwrap_or(false) {
        let _ = env.throw_new("java/lang/IllegalArgumentException", message);
    }
}

fn read_jstring_bounded(
    env: &mut JNIEnv<'_>,
    s: &JString<'_>,
    field: &str,
    max_bytes: usize,
) -> Result<Option<String>, String> {
    if s.is_null() {
        return Ok(None);
    }
    // Pre-check UTF-16 length before allocating Rust memory; each UTF-16 code unit encodes to
    // >= 1 UTF-8 byte, so `utf16_len > max_bytes` guarantees the UTF-8 payload exceeds `max_bytes`.
    let utf16_len = env
        .call_method(s, "length", "()I", &[])
        .and_then(|v| v.i())
        .map_err(|e| {
            let _ = env.exception_clear();
            format!("failed to inspect {field} length: {e}")
        })?;
    if utf16_len < 0 || (utf16_len as usize) > max_bytes {
        return Err(format!(
            "{field} exceeds maximum size limit ({max_bytes} bytes)"
        ));
    }
    let raw: String = env
        .get_string(s)
        .map_err(|e| {
            let _ = env.exception_clear();
            format!("failed to read {field}: {e}")
        })?
        .into();
    if raw.len() > max_bytes {
        return Err(format!(
            "{field} exceeds maximum UTF-8 byte limit ({max_bytes} bytes)"
        ));
    }
    Ok(Some(raw))
}

fn new_jstring_or_null(env: &mut JNIEnv<'_>, value: &str) -> jstring {
    match env.new_string(value) {
        Ok(js) => js.into_raw(),
        Err(_) => ptr::null_mut(),
    }
}

fn parse_policy(code: jint) -> IrConflictPolicy {
    match code {
        1 => IrConflictPolicy::ExemptionWins,
        _ => IrConflictPolicy::PerSourceExact,
    }
}

fn parse_overrides(
    env: &mut JNIEnv<'_>,
    overrides_json: &JString<'_>,
) -> Result<RuleOverrides, String> {
    match read_jstring_bounded(
        env,
        overrides_json,
        "overridesJson",
        MAX_OVERRIDES_JSON_BYTES,
    )? {
        Some(raw) if !raw.trim().is_empty() => serde_json::from_str::<RuleOverrides>(&raw)
            .map_err(|e| format!("invalid overridesJson: {e}")),
        _ => Ok(RuleOverrides::default()),
    }
}

fn validate_source_inputs_bounds(inputs: &IrSourceInputs) -> Result<(), String> {
    let fields: [(&str, usize); 6] = [
        ("firefoxJson", inputs.firefox_json.len()),
        ("braveCleanUrlsRaw", inputs.brave_clean_urls_raw.len()),
        ("braveDebounceRaw", inputs.brave_debounce_raw.len()),
        ("braveQueryFilterRaw", inputs.brave_query_filter_raw.len()),
        ("clearUrlsRaw", inputs.clear_urls_raw.len()),
        ("untrackerRaw", inputs.untracker_raw.len()),
    ];
    for (name, len) in fields {
        if len > MAX_SINGLE_SOURCE_BYTES {
            return Err(format!(
                "{name} exceeds single-source limit ({MAX_SINGLE_SOURCE_BYTES} bytes)"
            ));
        }
    }
    Ok(())
}

/// Synchronous stack-scoped JNI callback wrapper invoking Kotlin/Java's
/// `LimiIrNativeNetworkCallback.fetchRedirectLocation(String)` and `fetchBodyText(String)`.
struct JniNetworkResolver<'local, 'obj> {
    env: RefCell<JNIEnv<'local>>,
    callback: &'obj JObject<'local>,
    errors: RefCell<Vec<String>>,
}

// SAFETY: `JniNetworkResolver` stays strictly on the calling JNI thread stack for the duration
// of `LimiIrEngine::clean_url` and is never transferred to another thread.
unsafe impl Send for JniNetworkResolver<'_, '_> {}
unsafe impl Sync for JniNetworkResolver<'_, '_> {}

impl JniNetworkResolver<'_, '_> {
    fn invoke_string_method(&self, method: &str, url: &Url) -> Option<String> {
        if !is_safe_public_network_url(url) {
            return None;
        }
        let mut env = self.env.borrow_mut();
        let mut recorded_error: Option<String> = None;

        // Execute every callback inside a bounded JNI local frame so repeated probes cannot
        // exhaust the JVM/ART local reference table even when callbacks return null or throw.
        let result = env
            .with_local_frame(16, |env| -> jni::errors::Result<Option<String>> {
                let j_url = env.new_string(url.as_str())?;
                let call_result = env.call_method(
                    self.callback,
                    method,
                    "(Ljava/lang/String;)Ljava/lang/String;",
                    &[JValue::Object(&j_url)],
                );
                let obj = match call_result {
                    Ok(val) => val.l()?,
                    Err(err) => {
                        let detail =
                            capture_and_clear_jni_exception(env).unwrap_or_else(|| err.to_string());
                        recorded_error = Some(format!("{method}({url}): {detail}"));
                        return Ok(None);
                    }
                };
                if obj.is_null() {
                    return Ok(None);
                }
                let j_str = JString::from(obj);
                let out: String = env.get_string(&j_str)?.into();
                Ok(Some(out))
            })
            .unwrap_or_else(|err| {
                let _ = env.exception_clear();
                recorded_error = Some(format!("{method}({url}): {err}"));
                None
            });

        if let Some(err_msg) = recorded_error {
            self.errors.borrow_mut().push(err_msg);
        }
        result
    }

    fn take_errors(&self) -> Vec<String> {
        std::mem::take(&mut *self.errors.borrow_mut())
    }
}

fn capture_and_clear_jni_exception(env: &mut JNIEnv<'_>) -> Option<String> {
    if !env.exception_check().unwrap_or(false) {
        return None;
    }
    let exc = env.exception_occurred().ok()?;
    let _ = env.exception_clear();
    if exc.is_null() {
        return Some("unknown JNI exception".to_string());
    }
    let desc = env
        .call_method(&exc, "toString", "()Ljava/lang/String;", &[])
        .and_then(|v| v.l())
        .ok()
        .filter(|o| !o.is_null())
        .and_then(|o| {
            let js = JString::from(o);
            env.get_string(&js).ok().map(Into::into)
        });
    let _ = env.exception_clear();
    Some(desc.unwrap_or_else(|| "host callback threw exception".to_string()))
}

impl IrNetworkResolver for JniNetworkResolver<'_, '_> {
    fn fetch_redirect_location(&self, url: &Url) -> Option<String> {
        self.invoke_string_method("fetchRedirectLocation", url)
    }

    fn fetch_body_text(&self, url: &Url) -> Option<String> {
        self.invoke_string_method("fetchBodyText", url)
    }
}

#[no_mangle]
pub extern "system" fn Java_personal_limi_ir_LimiIrNativeBridge_nativeVersion(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) -> jint {
    LIMI_IR_VERSION as jint
}

#[no_mangle]
pub extern "system" fn Java_personal_limi_ir_LimiIrNativeBridge_nativeCreateEngine(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) -> jlong {
    catch_unwind(|| register_engine(LimiIrEngine::new())).unwrap_or(0)
}

#[no_mangle]
pub extern "system" fn Java_personal_limi_ir_LimiIrNativeBridge_nativeCreateEngineFromBundle<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    bundle_json: JString<'local>,
) -> jlong {
    catch_unwind(AssertUnwindSafe(|| {
        let raw =
            match read_jstring_bounded(&mut env, &bundle_json, "bundleJson", MAX_BUNDLE_JSON_BYTES)
            {
                Ok(Some(s)) => s,
                Ok(None) => {
                    throw_illegal_arg(&mut env, "bundleJson must not be null");
                    return 0;
                }
                Err(msg) => {
                    throw_illegal_arg(&mut env, &msg);
                    return 0;
                }
            };
        let bundle = match serde_json::from_str::<IrBundle>(&raw) {
            Ok(b) => b,
            Err(e) => {
                throw_illegal_arg(&mut env, &format!("invalid bundleJson: {e}"));
                return 0;
            }
        };
        register_engine(LimiIrEngine::from_bundle(bundle))
    }))
    .unwrap_or(0)
}

#[no_mangle]
pub extern "system" fn Java_personal_limi_ir_LimiIrNativeBridge_nativeDestroyEngine(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    handle: jlong,
) {
    let _ = catch_unwind(|| {
        remove_engine(handle);
    });
}

#[no_mangle]
pub extern "system" fn Java_personal_limi_ir_LimiIrNativeBridge_nativeUpdateSources<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    inputs_json: JString<'local>,
) -> jboolean {
    let ok = catch_unwind(AssertUnwindSafe(|| -> bool {
        let Some(engine) = lookup_engine(handle) else {
            return false;
        };
        let raw =
            match read_jstring_bounded(&mut env, &inputs_json, "inputsJson", MAX_INPUTS_JSON_BYTES)
            {
                Ok(Some(s)) => s,
                Ok(None) => return false,
                Err(msg) => {
                    throw_illegal_arg(&mut env, &msg);
                    return false;
                }
            };
        let inputs = match serde_json::from_str::<IrSourceInputs>(&raw) {
            Ok(parsed) => parsed,
            Err(e) => {
                throw_illegal_arg(&mut env, &format!("invalid inputsJson: {e}"));
                return false;
            }
        };
        if let Err(msg) = validate_source_inputs_bounds(&inputs) {
            throw_illegal_arg(&mut env, &msg);
            return false;
        }
        engine.update_sources(inputs)
    }))
    .unwrap_or(false);
    if ok {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

#[no_mangle]
pub extern "system" fn Java_personal_limi_ir_LimiIrNativeBridge_nativeCleanUrlSync<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    url: JString<'local>,
    active_mask: jint,
    overrides_json: JString<'local>,
    conflict_policy: jint,
    collect_trace: jboolean,
) -> jstring {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(engine) = lookup_engine(handle) else {
            return ptr::null_mut();
        };
        let url_str = match read_jstring_bounded(&mut env, &url, "url", MAX_URL_BYTES) {
            Ok(Some(s)) => s,
            Ok(None) => return ptr::null_mut(),
            Err(msg) => {
                throw_illegal_arg(&mut env, &msg);
                return ptr::null_mut();
            }
        };
        let overrides = match parse_overrides(&mut env, &overrides_json) {
            Ok(o) => o,
            Err(msg) => {
                throw_illegal_arg(&mut env, &msg);
                return ptr::null_mut();
            }
        };
        let policy = parse_policy(conflict_policy);
        let result = engine.clean_url_sync(
            &url_str,
            active_mask as u32,
            &overrides,
            policy,
            collect_trace != JNI_FALSE,
        );
        match serde_json::to_string(&result) {
            Ok(json) => new_jstring_or_null(&mut env, &json),
            Err(_) => ptr::null_mut(),
        }
    }))
    .unwrap_or(ptr::null_mut())
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_personal_limi_ir_LimiIrNativeBridge_nativeCleanUrlWithNetwork<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    url: JString<'local>,
    active_mask: jint,
    overrides_json: JString<'local>,
    conflict_policy: jint,
    collect_trace: jboolean,
    callback: JObject<'local>,
) -> jstring {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(engine) = lookup_engine(handle) else {
            return ptr::null_mut();
        };
        let url_str = match read_jstring_bounded(&mut env, &url, "url", MAX_URL_BYTES) {
            Ok(Some(s)) => s,
            Ok(None) => return ptr::null_mut(),
            Err(msg) => {
                throw_illegal_arg(&mut env, &msg);
                return ptr::null_mut();
            }
        };
        let overrides = match parse_overrides(&mut env, &overrides_json) {
            Ok(o) => o,
            Err(msg) => {
                throw_illegal_arg(&mut env, &msg);
                return ptr::null_mut();
            }
        };
        let policy = parse_policy(conflict_policy);

        let resolver_holder = if callback.is_null() {
            None
        } else {
            // SAFETY: cloned `JNIEnv` is used strictly on the current JNI thread while `env` is idle.
            let cloned = unsafe { env.unsafe_clone() };
            Some(JniNetworkResolver {
                env: RefCell::new(cloned),
                callback: &callback,
                errors: RefCell::new(Vec::new()),
            })
        };
        let resolver_ref = resolver_holder
            .as_ref()
            .map(|r| r as &dyn IrNetworkResolver);

        let mut result = engine.clean_url(
            &url_str,
            active_mask as u32,
            &overrides,
            policy,
            resolver_ref,
            collect_trace != JNI_FALSE,
        );
        if let Some(holder) = resolver_holder {
            result.callback_errors.extend(holder.take_errors());
        }
        match serde_json::to_string(&result) {
            Ok(json) => new_jstring_or_null(&mut env, &json),
            Err(_) => ptr::null_mut(),
        }
    }))
    .unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_personal_limi_ir_LimiIrNativeBridge_nativeListGroups<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    source_id: JString<'local>,
) -> jstring {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(engine) = lookup_engine(handle) else {
            return ptr::null_mut();
        };
        let sid = match read_jstring_bounded(&mut env, &source_id, "sourceId", 256) {
            Ok(Some(s)) => s,
            Ok(None) => return ptr::null_mut(),
            Err(msg) => {
                throw_illegal_arg(&mut env, &msg);
                return ptr::null_mut();
            }
        };
        let groups = engine.groups_for_source(&sid);
        match serde_json::to_string(&groups) {
            Ok(json) => new_jstring_or_null(&mut env, &json),
            Err(_) => ptr::null_mut(),
        }
    }))
    .unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_personal_limi_ir_LimiIrNativeBridge_nativeExportBundle<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(engine) = lookup_engine(handle) else {
            return ptr::null_mut();
        };
        let bundle = engine.export_bundle();
        match serde_json::to_string(&bundle) {
            Ok(json) => new_jstring_or_null(&mut env, &json),
            Err(_) => ptr::null_mut(),
        }
    }))
    .unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_personal_limi_ir_LimiIrNativeBridge_nativeCompileSource<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    source_id: JString<'local>,
    raw_payload: JString<'local>,
) -> jstring {
    catch_unwind(AssertUnwindSafe(|| {
        let sid = match read_jstring_bounded(&mut env, &source_id, "sourceId", 256) {
            Ok(Some(s)) => s,
            Ok(None) => {
                throw_illegal_arg(&mut env, "sourceId must not be null");
                return ptr::null_mut();
            }
            Err(msg) => {
                throw_illegal_arg(&mut env, &msg);
                return ptr::null_mut();
            }
        };
        let raw = match read_jstring_bounded(
            &mut env,
            &raw_payload,
            "rawPayload",
            MAX_SINGLE_SOURCE_BYTES,
        ) {
            Ok(Some(s)) => s,
            Ok(None) => String::new(),
            Err(msg) => {
                throw_illegal_arg(&mut env, &msg);
                return ptr::null_mut();
            }
        };
        let Some(module) = compile_single_source(&sid, &raw) else {
            throw_illegal_arg(&mut env, &format!("unknown IrSource id: {sid}"));
            return ptr::null_mut();
        };
        match serde_json::to_string(&module) {
            Ok(json) => new_jstring_or_null(&mut env, &json),
            Err(_) => ptr::null_mut(),
        }
    }))
    .unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_personal_limi_ir_LimiIrNativeBridge_nativeLinkModules<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    modules_json: JString<'local>,
) -> jstring {
    catch_unwind(AssertUnwindSafe(|| {
        let raw = match read_jstring_bounded(
            &mut env,
            &modules_json,
            "modulesJson",
            MAX_BUNDLE_JSON_BYTES,
        ) {
            Ok(Some(s)) => s,
            Ok(None) => {
                throw_illegal_arg(&mut env, "modulesJson must not be null");
                return ptr::null_mut();
            }
            Err(msg) => {
                throw_illegal_arg(&mut env, &msg);
                return ptr::null_mut();
            }
        };
        let modules = match serde_json::from_str::<Vec<IrModule>>(&raw) {
            Ok(m) => m,
            Err(e) => {
                throw_illegal_arg(&mut env, &format!("invalid modulesJson: {e}"));
                return ptr::null_mut();
            }
        };
        let bundle = LimiIrLinker::link(modules);
        match serde_json::to_string(&bundle) {
            Ok(json) => new_jstring_or_null(&mut env, &json),
            Err(_) => ptr::null_mut(),
        }
    }))
    .unwrap_or(ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handle_registry_rejects_stale_and_double_destroy() {
        let id = register_engine(LimiIrEngine::new());
        assert!(id > 0);
        let first = lookup_engine(id).expect("live handle");
        assert!(remove_engine(id));
        // Double destroy must be a safe no-op returning false.
        assert!(!remove_engine(id));
        // Stale handle lookup returns None.
        assert!(lookup_engine(id).is_none());
        // Previously acquired Arc remains valid for in-flight calls.
        let res = first.clean_url_sync(
            "https://example.com/?utm_source=x&id=1",
            1,
            &RuleOverrides::default(),
            IrConflictPolicy::PerSourceExact,
            false,
        );
        assert_eq!(res.cleaned_url, "https://example.com/?id=1");
    }

    #[test]
    fn oversized_single_source_rejected() {
        let inputs = IrSourceInputs {
            clear_urls_raw: "a".repeat(MAX_SINGLE_SOURCE_BYTES + 1),
            ..Default::default()
        };
        assert!(validate_source_inputs_bounds(&inputs).is_err());
    }
}

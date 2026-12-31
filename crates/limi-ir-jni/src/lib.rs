//! Pure-Rust JNI bridge for `personal.limi.ir.LimiIrNativeBridge` on Android ART and JVM host tests.
//!
//! Compiles to:
//! - `liblimi_ir_jni.so` on Android (`arm64-v8a`, `armeabi-v7a`, `x86_64`) via `cargo-ndk`
//! - `liblimi_ir_jni.dylib` / `.so` on macOS / Linux for JVM unit tests (`testAndroidHostTest`)

use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

use jni::objects::{JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jint, jlong, jstring, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use limi_ir_adapters::{IrSourceInputs, LimiIrEngine};
use limi_ir_core::{IrConflictPolicy, IrNetworkResolver, RuleOverrides, Url, LIMI_IR_VERSION};

fn read_jstring(env: &mut JNIEnv<'_>, s: &JString<'_>) -> Option<String> {
    if s.is_null() {
        return None;
    }
    env.get_string(s).ok().map(Into::into)
}

fn new_jstring_or_null(env: &JNIEnv<'_>, value: &str) -> jstring {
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

fn parse_overrides(env: &mut JNIEnv<'_>, overrides_json: &JString<'_>) -> RuleOverrides {
    match read_jstring(env, overrides_json) {
        Some(raw) if !raw.trim().is_empty() => {
            serde_json::from_str::<RuleOverrides>(&raw).unwrap_or_default()
        }
        _ => RuleOverrides::default(),
    }
}

/// Synchronous stack-scoped JNI callback wrapper invoking Kotlin's
/// `LimiIrNativeNetworkCallback.fetchRedirectLocation(String)` and `fetchBodyText(String)`.
struct JniNetworkResolver<'local, 'obj> {
    env: RefCell<JNIEnv<'local>>,
    callback: &'obj JObject<'local>,
}

// SAFETY: `JniNetworkResolver` stays strictly on the calling JNI thread stack for the duration
// of `LimiIrEngine::clean_url` and is never transferred to another thread.
unsafe impl Send for JniNetworkResolver<'_, '_> {}
unsafe impl Sync for JniNetworkResolver<'_, '_> {}

impl JniNetworkResolver<'_, '_> {
    fn invoke_string_method(&self, method: &str, url: &Url) -> Option<String> {
        let mut env = self.env.borrow_mut();
        let j_url = env.new_string(url.as_str()).ok()?;
        let call_result = env.call_method(
            self.callback,
            method,
            "(Ljava/lang/String;)Ljava/lang/String;",
            &[JValue::Object(&j_url)],
        );
        let obj = match call_result {
            Ok(val) => val.l().ok()?,
            Err(_) => {
                let _ = env.exception_clear();
                return None;
            }
        };
        if obj.is_null() {
            return None;
        }
        let j_str = JString::from(obj);
        let out = env.get_string(&j_str).ok().map(Into::into);
        let _ = env.delete_local_ref(j_url);
        let _ = env.delete_local_ref(j_str);
        out
    }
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
    catch_unwind(|| Box::into_raw(Box::new(LimiIrEngine::new())) as jlong).unwrap_or(0)
}

#[no_mangle]
pub extern "system" fn Java_personal_limi_ir_LimiIrNativeBridge_nativeDestroyEngine(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    handle: jlong,
) {
    if handle == 0 {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `handle` must come from `nativeCreateEngine` and be freed at most once.
        unsafe {
            drop(Box::from_raw(handle as *mut LimiIrEngine));
        }
    }));
}

#[no_mangle]
pub extern "system" fn Java_personal_limi_ir_LimiIrNativeBridge_nativeUpdateSources<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    inputs_json: JString<'local>,
) -> jboolean {
    if handle == 0 {
        return JNI_FALSE;
    }
    let ok = catch_unwind(AssertUnwindSafe(|| -> bool {
        let Some(raw) = read_jstring(&mut env, &inputs_json) else {
            return false;
        };
        let Ok(inputs) = serde_json::from_str::<IrSourceInputs>(&raw) else {
            return false;
        };
        // SAFETY: `handle` is owned by the caller and valid during this call.
        let engine = unsafe { &*(handle as *const LimiIrEngine) };
        engine.update_sources(inputs);
        true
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
    if handle == 0 {
        return ptr::null_mut();
    }
    catch_unwind(AssertUnwindSafe(|| {
        let Some(url_str) = read_jstring(&mut env, &url) else {
            return ptr::null_mut();
        };
        let overrides = parse_overrides(&mut env, &overrides_json);
        let policy = parse_policy(conflict_policy);
        // SAFETY: `handle` is valid during this call.
        let engine = unsafe { &*(handle as *const LimiIrEngine) };
        let result = engine.clean_url_sync(
            &url_str,
            active_mask as u32,
            &overrides,
            policy,
            collect_trace != JNI_FALSE,
        );
        match serde_json::to_string(&result) {
            Ok(json) => new_jstring_or_null(&env, &json),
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
    if handle == 0 {
        return ptr::null_mut();
    }
    catch_unwind(AssertUnwindSafe(|| {
        let Some(url_str) = read_jstring(&mut env, &url) else {
            return ptr::null_mut();
        };
        let overrides = parse_overrides(&mut env, &overrides_json);
        let policy = parse_policy(conflict_policy);
        // SAFETY: `handle` is valid during this call.
        let engine = unsafe { &*(handle as *const LimiIrEngine) };

        let resolver_holder = if callback.is_null() {
            None
        } else {
            // SAFETY: cloned `JNIEnv` is used strictly on the current JNI thread while `env` is idle.
            let cloned = unsafe { env.unsafe_clone() };
            Some(JniNetworkResolver {
                env: RefCell::new(cloned),
                callback: &callback,
            })
        };
        let resolver_ref = resolver_holder
            .as_ref()
            .map(|r| r as &dyn IrNetworkResolver);

        let result = engine.clean_url(
            &url_str,
            active_mask as u32,
            &overrides,
            policy,
            resolver_ref,
            collect_trace != JNI_FALSE,
        );
        match serde_json::to_string(&result) {
            Ok(json) => new_jstring_or_null(&env, &json),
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
    if handle == 0 {
        return ptr::null_mut();
    }
    catch_unwind(AssertUnwindSafe(|| {
        let Some(sid) = read_jstring(&mut env, &source_id) else {
            return ptr::null_mut();
        };
        // SAFETY: `handle` is valid during this call.
        let engine = unsafe { &*(handle as *const LimiIrEngine) };
        let groups = engine.groups_for_source(&sid);
        match serde_json::to_string(&groups) {
            Ok(json) => new_jstring_or_null(&env, &json),
            Err(_) => ptr::null_mut(),
        }
    }))
    .unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_personal_limi_ir_LimiIrNativeBridge_nativeExportBundle<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    if handle == 0 {
        return ptr::null_mut();
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `handle` is valid during this call.
        let engine = unsafe { &*(handle as *const LimiIrEngine) };
        let bundle = engine.export_bundle();
        match serde_json::to_string(&bundle) {
            Ok(json) => new_jstring_or_null(&env, &json),
            Err(_) => ptr::null_mut(),
        }
    }))
    .unwrap_or(ptr::null_mut())
}

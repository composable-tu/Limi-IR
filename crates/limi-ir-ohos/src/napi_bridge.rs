//! HarmonyOS N-API bindings exposing `liblimi_ir_ohos.so` to ArkTS.

use std::ffi::{c_char, c_void, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use limi_ir_adapters::LimiIrEngine;
use limi_ir_core::{
    is_safe_public_network_url, IrConflictPolicy, IrNetworkResolver, RuleOverrides, Url,
};

use crate::engine_registry::{
    self, MAX_BUNDLE_JSON_BYTES, MAX_INPUTS_JSON_BYTES, MAX_OVERRIDES_JSON_BYTES,
    MAX_SINGLE_SOURCE_BYTES, MAX_SOURCE_ID_BYTES, MAX_URL_BYTES,
};
use crate::napi_sys::*;

const NETWORK_CALLBACK_TIMEOUT: Duration = Duration::from_secs(15);

unsafe fn js_undefined(env: napi_env) -> napi_value {
    let mut out: napi_value = ptr::null_mut();
    let _ = napi_get_undefined(env, &mut out);
    out
}

unsafe fn throw_type_err(env: napi_env, msg: &str) -> napi_value {
    let mut pending = false;
    if napi_is_exception_pending(env, &mut pending) == NAPI_OK && !pending {
        let c_msg = CString::new(msg).unwrap_or_else(|_| CString::new("invalid argument").unwrap());
        let _ = napi_throw_type_error(env, ptr::null(), c_msg.as_ptr());
    }
    ptr::null_mut()
}

unsafe fn throw_err(env: napi_env, msg: &str) -> napi_value {
    let mut pending = false;
    if napi_is_exception_pending(env, &mut pending) == NAPI_OK && !pending {
        let c_msg = CString::new(msg).unwrap_or_else(|_| CString::new("native error").unwrap());
        let _ = napi_throw_error(env, ptr::null(), c_msg.as_ptr());
    }
    ptr::null_mut()
}

unsafe fn create_js_string(env: napi_env, value: &str) -> napi_value {
    let mut out: napi_value = ptr::null_mut();
    if napi_create_string_utf8(env, value.as_ptr() as *const c_char, value.len(), &mut out)
        == NAPI_OK
    {
        out
    } else {
        js_undefined(env)
    }
}

unsafe fn value_type(env: napi_env, val: napi_value) -> napi_valuetype {
    let mut ty: napi_valuetype = NAPI_UNDEFINED;
    if !val.is_null() && napi_typeof(env, val, &mut ty) == NAPI_OK {
        ty
    } else {
        NAPI_UNDEFINED
    }
}

unsafe fn read_js_string_bounded(
    env: napi_env,
    val: napi_value,
    field: &str,
    max_bytes: usize,
) -> Result<Option<String>, String> {
    let ty = value_type(env, val);
    if ty == NAPI_UNDEFINED || ty == NAPI_NULL {
        return Ok(None);
    }
    if ty != NAPI_STRING {
        return Err(format!("{field} must be a string"));
    }
    let mut len: usize = 0;
    if napi_get_value_string_utf8(env, val, ptr::null_mut(), 0, &mut len) != NAPI_OK {
        return Err(format!("failed to inspect {field} length"));
    }
    if len > max_bytes {
        return Err(format!(
            "{field} exceeds maximum UTF-8 byte limit ({max_bytes} bytes)"
        ));
    }
    let mut buf = vec![0u8; len + 1];
    let mut copied: usize = 0;
    if napi_get_value_string_utf8(
        env,
        val,
        buf.as_mut_ptr() as *mut c_char,
        buf.len(),
        &mut copied,
    ) != NAPI_OK
    {
        return Err(format!("failed to read {field}"));
    }
    buf.truncate(copied);
    String::from_utf8(buf)
        .map(Some)
        .map_err(|e| format!("{field} contains invalid UTF-8: {e}"))
}

unsafe fn read_required_string(
    env: napi_env,
    val: napi_value,
    field: &str,
    max_bytes: usize,
) -> Result<String, String> {
    match read_js_string_bounded(env, val, field, max_bytes)? {
        Some(s) => Ok(s),
        None => Err(format!("{field} must not be null or undefined")),
    }
}

unsafe fn read_i64(env: napi_env, val: napi_value, field: &str) -> Result<i64, String> {
    let mut out: i64 = 0;
    if napi_get_value_int64(env, val, &mut out) == NAPI_OK {
        Ok(out)
    } else {
        Err(format!("{field} must be a number"))
    }
}

unsafe fn read_u32(env: napi_env, val: napi_value, field: &str) -> Result<u32, String> {
    let mut out: u32 = 0;
    if napi_get_value_uint32(env, val, &mut out) == NAPI_OK {
        Ok(out)
    } else {
        Err(format!("{field} must be an unsigned integer"))
    }
}

unsafe fn read_bool(env: napi_env, val: napi_value, field: &str) -> Result<bool, String> {
    let mut out = false;
    if napi_get_value_bool(env, val, &mut out) == NAPI_OK {
        Ok(out)
    } else {
        Err(format!("{field} must be a boolean"))
    }
}

unsafe fn coerce_error_message(env: napi_env, val: napi_value) -> String {
    let mut str_val: napi_value = ptr::null_mut();
    if napi_coerce_to_string(env, val, &mut str_val) == NAPI_OK {
        if let Ok(Some(s)) = read_js_string_bounded(env, str_val, "error", 2048) {
            return s;
        }
    }
    "ArkTS callback rejected".to_string()
}

unsafe fn take_pending_exception_message(env: napi_env) -> Option<String> {
    let mut pending = false;
    if napi_is_exception_pending(env, &mut pending) != NAPI_OK || !pending {
        return None;
    }
    let mut exc: napi_value = ptr::null_mut();
    if napi_get_and_clear_last_exception(env, &mut exc) != NAPI_OK || exc.is_null() {
        return Some("unknown ArkTS exception".to_string());
    }
    Some(coerce_error_message(env, exc))
}

unsafe fn get_args<const N: usize>(
    env: napi_env,
    info: napi_callback_info,
) -> Result<([napi_value; N], usize), String> {
    let mut argv = [ptr::null_mut(); N];
    let mut argc = N;
    if napi_get_cb_info(
        env,
        info,
        &mut argc,
        argv.as_mut_ptr(),
        ptr::null_mut(),
        ptr::null_mut(),
    ) != NAPI_OK
    {
        return Err("failed to read N-API callback arguments".to_string());
    }
    Ok((argv, argc))
}

// ── Synchronous N-API methods ──────────────────────────────────────────────

unsafe extern "C" fn fn_native_version(env: napi_env, _info: napi_callback_info) -> napi_value {
    let mut out: napi_value = ptr::null_mut();
    let _ = napi_create_int32(env, engine_registry::version(), &mut out);
    out
}

unsafe extern "C" fn fn_native_create_engine(
    env: napi_env,
    _info: napi_callback_info,
) -> napi_value {
    let id = catch_unwind(engine_registry::create_engine).unwrap_or(0);
    let mut out: napi_value = ptr::null_mut();
    let _ = napi_create_int64(env, id, &mut out);
    out
}

unsafe extern "C" fn fn_native_create_engine_from_bundle(
    env: napi_env,
    info: napi_callback_info,
) -> napi_value {
    catch_unwind(AssertUnwindSafe(|| {
        let (argv, argc) = match get_args::<1>(env, info) {
            Ok(v) => v,
            Err(e) => return throw_err(env, &e),
        };
        if argc < 1 {
            return throw_type_err(env, "bundleJson is required");
        }
        let raw = match read_required_string(env, argv[0], "bundleJson", MAX_BUNDLE_JSON_BYTES) {
            Ok(s) => s,
            Err(e) => return throw_type_err(env, &e),
        };
        match engine_registry::create_engine_from_bundle_str(&raw) {
            Ok(id) => {
                let mut out: napi_value = ptr::null_mut();
                let _ = napi_create_int64(env, id, &mut out);
                out
            }
            Err(e) => throw_type_err(env, &e),
        }
    }))
    .unwrap_or_else(|_| throw_err(env, "panic in nativeCreateEngineFromBundle"))
}

unsafe extern "C" fn fn_native_destroy_engine(
    env: napi_env,
    info: napi_callback_info,
) -> napi_value {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Ok((argv, argc)) = get_args::<1>(env, info) {
            if argc >= 1 {
                if let Ok(handle) = read_i64(env, argv[0], "handle") {
                    engine_registry::remove_engine(handle);
                }
            }
        }
    }));
    js_undefined(env)
}

unsafe extern "C" fn fn_native_update_sources(
    env: napi_env,
    info: napi_callback_info,
) -> napi_value {
    catch_unwind(AssertUnwindSafe(|| {
        let (argv, argc) = match get_args::<2>(env, info) {
            Ok(v) => v,
            Err(e) => return throw_err(env, &e),
        };
        if argc < 2 {
            return throw_type_err(env, "handle and inputsJson are required");
        }
        let handle = match read_i64(env, argv[0], "handle") {
            Ok(h) => h,
            Err(e) => return throw_type_err(env, &e),
        };
        let inputs_json =
            match read_required_string(env, argv[1], "inputsJson", MAX_INPUTS_JSON_BYTES) {
                Ok(s) => s,
                Err(e) => return throw_type_err(env, &e),
            };
        match engine_registry::update_sources_str(handle, &inputs_json) {
            Ok(ok) => {
                let mut out: napi_value = ptr::null_mut();
                let _ = napi_get_boolean(env, ok, &mut out);
                out
            }
            Err(e) => throw_type_err(env, &e),
        }
    }))
    .unwrap_or_else(|_| throw_err(env, "panic in nativeUpdateSources"))
}

unsafe extern "C" fn fn_native_clean_url_sync(
    env: napi_env,
    info: napi_callback_info,
) -> napi_value {
    catch_unwind(AssertUnwindSafe(|| {
        let (argv, argc) = match get_args::<6>(env, info) {
            Ok(v) => v,
            Err(e) => return throw_err(env, &e),
        };
        if argc < 6 {
            return throw_type_err(env, "6 arguments required for nativeCleanUrlSync");
        }
        let handle = match read_i64(env, argv[0], "handle") {
            Ok(v) => v,
            Err(e) => return throw_type_err(env, &e),
        };
        let url = match read_required_string(env, argv[1], "url", MAX_URL_BYTES) {
            Ok(v) => v,
            Err(e) => return throw_type_err(env, &e),
        };
        let active_mask = match read_u32(env, argv[2], "activeMask") {
            Ok(v) => v,
            Err(e) => return throw_type_err(env, &e),
        };
        let overrides_opt =
            match read_js_string_bounded(env, argv[3], "overridesJson", MAX_OVERRIDES_JSON_BYTES) {
                Ok(v) => v,
                Err(e) => return throw_type_err(env, &e),
            };
        let conflict_policy = match read_i64(env, argv[4], "conflictPolicy") {
            Ok(v) => v as i32,
            Err(e) => return throw_type_err(env, &e),
        };
        let collect_trace = match read_bool(env, argv[5], "collectTrace") {
            Ok(v) => v,
            Err(e) => return throw_type_err(env, &e),
        };
        match engine_registry::clean_url_sync_str(
            handle,
            &url,
            active_mask,
            overrides_opt.as_deref(),
            conflict_policy,
            collect_trace,
        ) {
            Ok(json) => create_js_string(env, &json),
            Err(e) => throw_type_err(env, &e),
        }
    }))
    .unwrap_or_else(|_| throw_err(env, "panic in nativeCleanUrlSync"))
}

unsafe extern "C" fn fn_native_list_groups(env: napi_env, info: napi_callback_info) -> napi_value {
    catch_unwind(AssertUnwindSafe(|| {
        let (argv, argc) = match get_args::<2>(env, info) {
            Ok(v) => v,
            Err(e) => return throw_err(env, &e),
        };
        if argc < 2 {
            return throw_type_err(env, "handle and sourceId are required");
        }
        let handle = match read_i64(env, argv[0], "handle") {
            Ok(v) => v,
            Err(e) => return throw_type_err(env, &e),
        };
        let source_id = match read_required_string(env, argv[1], "sourceId", MAX_SOURCE_ID_BYTES) {
            Ok(v) => v,
            Err(e) => return throw_type_err(env, &e),
        };
        match engine_registry::list_groups_str(handle, &source_id) {
            Ok(json) => create_js_string(env, &json),
            Err(e) => throw_type_err(env, &e),
        }
    }))
    .unwrap_or_else(|_| throw_err(env, "panic in nativeListGroups"))
}

unsafe extern "C" fn fn_native_export_bundle(
    env: napi_env,
    info: napi_callback_info,
) -> napi_value {
    catch_unwind(AssertUnwindSafe(|| {
        let (argv, argc) = match get_args::<1>(env, info) {
            Ok(v) => v,
            Err(e) => return throw_err(env, &e),
        };
        if argc < 1 {
            return throw_type_err(env, "handle is required");
        }
        let handle = match read_i64(env, argv[0], "handle") {
            Ok(v) => v,
            Err(e) => return throw_type_err(env, &e),
        };
        match engine_registry::export_bundle_str(handle) {
            Ok(json) => create_js_string(env, &json),
            Err(e) => throw_type_err(env, &e),
        }
    }))
    .unwrap_or_else(|_| throw_err(env, "panic in nativeExportBundle"))
}

unsafe extern "C" fn fn_native_compile_source(
    env: napi_env,
    info: napi_callback_info,
) -> napi_value {
    catch_unwind(AssertUnwindSafe(|| {
        let (argv, argc) = match get_args::<2>(env, info) {
            Ok(v) => v,
            Err(e) => return throw_err(env, &e),
        };
        if argc < 2 {
            return throw_type_err(env, "sourceId and rawPayload are required");
        }
        let source_id = match read_required_string(env, argv[0], "sourceId", MAX_SOURCE_ID_BYTES) {
            Ok(v) => v,
            Err(e) => return throw_type_err(env, &e),
        };
        let raw_payload =
            match read_js_string_bounded(env, argv[1], "rawPayload", MAX_SINGLE_SOURCE_BYTES) {
                Ok(v) => v.unwrap_or_default(),
                Err(e) => return throw_type_err(env, &e),
            };
        match engine_registry::compile_source_str(&source_id, &raw_payload) {
            Ok(json) => create_js_string(env, &json),
            Err(e) => throw_type_err(env, &e),
        }
    }))
    .unwrap_or_else(|_| throw_err(env, "panic in nativeCompileSource"))
}

unsafe extern "C" fn fn_native_link_modules(env: napi_env, info: napi_callback_info) -> napi_value {
    catch_unwind(AssertUnwindSafe(|| {
        let (argv, argc) = match get_args::<1>(env, info) {
            Ok(v) => v,
            Err(e) => return throw_err(env, &e),
        };
        if argc < 1 {
            return throw_type_err(env, "modulesJson is required");
        }
        let raw = match read_required_string(env, argv[0], "modulesJson", MAX_BUNDLE_JSON_BYTES) {
            Ok(v) => v,
            Err(e) => return throw_type_err(env, &e),
        };
        match engine_registry::link_modules_str(&raw) {
            Ok(json) => create_js_string(env, &json),
            Err(e) => throw_type_err(env, &e),
        }
    }))
    .unwrap_or_else(|_| throw_err(env, "panic in nativeLinkModules"))
}

// ── Async network-backed URL cleaning (Promise + AsyncWork + TSFN) ─────────

type SharedCallbackTx = Arc<Mutex<Option<Sender<Result<Option<String>, String>>>>>;

struct CallbackRequest {
    url: String,
    tx: SharedCallbackTx,
}

fn send_once(tx_slot: &SharedCallbackTx, value: Result<Option<String>, String>) {
    if let Ok(mut guard) = tx_slot.lock() {
        if let Some(sender) = guard.take() {
            let _ = sender.send(value);
        }
    }
}

unsafe extern "C" fn on_promise_fulfilled(env: napi_env, info: napi_callback_info) -> napi_value {
    let mut argc: usize = 1;
    let mut argv: [napi_value; 1] = [ptr::null_mut()];
    let mut data: *mut c_void = ptr::null_mut();
    if napi_get_cb_info(
        env,
        info,
        &mut argc,
        argv.as_mut_ptr(),
        ptr::null_mut(),
        &mut data,
    ) == NAPI_OK
        && !data.is_null()
    {
        let tx_slot = &*(data as *const SharedCallbackTx);
        let result = if argc >= 1 {
            read_js_string_bounded(env, argv[0], "callbackResult", MAX_SINGLE_SOURCE_BYTES)
        } else {
            Ok(None)
        };
        send_once(tx_slot, result);
    }
    js_undefined(env)
}

unsafe extern "C" fn on_promise_rejected(env: napi_env, info: napi_callback_info) -> napi_value {
    let mut argc: usize = 1;
    let mut argv: [napi_value; 1] = [ptr::null_mut()];
    let mut data: *mut c_void = ptr::null_mut();
    if napi_get_cb_info(
        env,
        info,
        &mut argc,
        argv.as_mut_ptr(),
        ptr::null_mut(),
        &mut data,
    ) == NAPI_OK
        && !data.is_null()
    {
        let tx_slot = &*(data as *const SharedCallbackTx);
        let msg = if argc >= 1 {
            coerce_error_message(env, argv[0])
        } else {
            "ArkTS callback rejected".to_string()
        };
        send_once(tx_slot, Err(msg));
    }
    js_undefined(env)
}

unsafe extern "C" fn finalize_promise_ctx(
    _env: napi_env,
    finalize_data: *mut c_void,
    _finalize_hint: *mut c_void,
) {
    if !finalize_data.is_null() {
        let _ = Box::from_raw(finalize_data as *mut SharedCallbackTx);
    }
}

unsafe extern "C" fn invoke_async_string_callback(
    env: napi_env,
    js_callback: napi_value,
    _context: *mut c_void,
    data: *mut c_void,
) {
    if data.is_null() {
        return;
    }
    let req = Box::from_raw(data as *mut CallbackRequest);
    if env.is_null() || js_callback.is_null() {
        send_once(&req.tx, Err("ArkTS runtime shutting down".to_string()));
        return;
    }

    let js_url = create_js_string(env, &req.url);
    let recv = js_undefined(env);
    let argv = [js_url];
    let mut ret_val: napi_value = ptr::null_mut();

    let call_status = napi_call_function(env, recv, js_callback, 1, argv.as_ptr(), &mut ret_val);
    if call_status != NAPI_OK {
        let detail = take_pending_exception_message(env)
            .unwrap_or_else(|| format!("napi_call_function failed ({call_status})"));
        send_once(&req.tx, Err(detail));
        return;
    }
    if let Some(detail) = take_pending_exception_message(env) {
        send_once(&req.tx, Err(detail));
        return;
    }

    let mut is_promise = false;
    if napi_is_promise(env, ret_val, &mut is_promise) == NAPI_OK && is_promise {
        let mut then_fn: napi_value = ptr::null_mut();
        let then_name = b"then\0";
        if napi_get_named_property(
            env,
            ret_val,
            then_name.as_ptr() as *const c_char,
            &mut then_fn,
        ) != NAPI_OK
            || value_type(env, then_fn) != NAPI_FUNCTION
        {
            send_once(&req.tx, Err("callback Promise missing .then()".to_string()));
            return;
        }

        let ctx_box = Box::new(Arc::clone(&req.tx));
        let ctx_ptr = Box::into_raw(ctx_box) as *mut c_void;

        let mut on_res: napi_value = ptr::null_mut();
        let mut on_rej: napi_value = ptr::null_mut();
        let res_name = b"limiOnResolve\0";
        let rej_name = b"limiOnReject\0";
        let ok_res = napi_create_function(
            env,
            res_name.as_ptr() as *const c_char,
            NAPI_AUTO_LENGTH,
            Some(on_promise_fulfilled),
            ctx_ptr,
            &mut on_res,
        );
        let ok_rej = napi_create_function(
            env,
            rej_name.as_ptr() as *const c_char,
            NAPI_AUTO_LENGTH,
            Some(on_promise_rejected),
            ctx_ptr,
            &mut on_rej,
        );
        if ok_res != NAPI_OK || ok_rej != NAPI_OK {
            let _ = Box::from_raw(ctx_ptr as *mut SharedCallbackTx);
            send_once(
                &req.tx,
                Err("failed to create Promise handlers".to_string()),
            );
            return;
        }

        let then_args = [on_res, on_rej];
        let mut chained_promise: napi_value = ptr::null_mut();
        let then_status = napi_call_function(
            env,
            ret_val,
            then_fn,
            2,
            then_args.as_ptr(),
            &mut chained_promise,
        );
        if then_status != NAPI_OK {
            let _ = Box::from_raw(ctx_ptr as *mut SharedCallbackTx);
            let detail = take_pending_exception_message(env)
                .unwrap_or_else(|| format!("Promise.then failed ({then_status})"));
            send_once(&req.tx, Err(detail));
            return;
        }

        // Tie ctx_ptr lifetime to the chained promise so GC reclaims it cleanly even if unsettled.
        if napi_add_finalizer(
            env,
            chained_promise,
            ctx_ptr,
            Some(finalize_promise_ctx),
            ptr::null_mut(),
            ptr::null_mut(),
        ) != NAPI_OK
        {
            // Fall back to attaching finalizer on the original promise if chained_promise fails.
            if napi_add_finalizer(
                env,
                ret_val,
                ctx_ptr,
                Some(finalize_promise_ctx),
                ptr::null_mut(),
                ptr::null_mut(),
            ) != NAPI_OK
            {
                // Cannot safely free ctx_ptr while callbacks might still run; leak tiny Arc rather than UAF.
            }
        }
        return;
    }

    // Synchronous non-Promise return value (string | null | undefined)
    let result = read_js_string_bounded(env, ret_val, "callbackResult", MAX_SINGLE_SOURCE_BYTES);
    send_once(&req.tx, result);
}

struct OhosNetworkResolver {
    redirect_tsfn: Option<napi_threadsafe_function>,
    body_tsfn: Option<napi_threadsafe_function>,
    errors: Mutex<Vec<String>>,
}

// SAFETY: `napi_threadsafe_function` handles are designed by Node-API to be invoked from any worker thread.
unsafe impl Send for OhosNetworkResolver {}
unsafe impl Sync for OhosNetworkResolver {}

impl OhosNetworkResolver {
    fn invoke_tsfn(
        &self,
        tsfn: napi_threadsafe_function,
        method: &str,
        url: &Url,
    ) -> Option<String> {
        if !is_safe_public_network_url(url) {
            return None;
        }
        let (tx, rx) = mpsc::channel::<Result<Option<String>, String>>();
        let req = Box::new(CallbackRequest {
            url: url.as_str().to_string(),
            tx: Arc::new(Mutex::new(Some(tx))),
        });
        let req_ptr = Box::into_raw(req) as *mut c_void;
        let status = unsafe { napi_call_threadsafe_function(tsfn, req_ptr, NAPI_TSFN_BLOCKING) };
        if status != NAPI_OK {
            unsafe {
                let _ = Box::from_raw(req_ptr as *mut CallbackRequest);
            }
            if let Ok(mut errs) = self.errors.lock() {
                errs.push(format!("{method}({url}): TSFN dispatch failed ({status})"));
            }
            return None;
        }

        match rx.recv_timeout(NETWORK_CALLBACK_TIMEOUT) {
            Ok(Ok(val)) => val,
            Ok(Err(err)) => {
                if let Ok(mut errs) = self.errors.lock() {
                    errs.push(format!("{method}({url}): {err}"));
                }
                None
            }
            Err(err) => {
                if let Ok(mut errs) = self.errors.lock() {
                    errs.push(format!("{method}({url}): callback wait failed ({err})"));
                }
                None
            }
        }
    }

    fn take_errors(&self) -> Vec<String> {
        self.errors
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default()
    }
}

impl IrNetworkResolver for OhosNetworkResolver {
    fn fetch_redirect_location(&self, url: &Url) -> Option<String> {
        let tsfn = self.redirect_tsfn?;
        self.invoke_tsfn(tsfn, "fetchRedirectLocation", url)
    }

    fn fetch_body_text(&self, url: &Url) -> Option<String> {
        let tsfn = self.body_tsfn?;
        self.invoke_tsfn(tsfn, "fetchBodyText", url)
    }
}

struct CleanAsyncWork {
    work: napi_async_work,
    deferred: napi_deferred,
    engine: Arc<LimiIrEngine>,
    url: String,
    active_mask: u32,
    overrides: RuleOverrides,
    policy: IrConflictPolicy,
    collect_trace: bool,
    redirect_tsfn: Option<napi_threadsafe_function>,
    body_tsfn: Option<napi_threadsafe_function>,
    outcome: Result<String, String>,
}

unsafe extern "C" fn execute_clean_work(_env: napi_env, data: *mut c_void) {
    if data.is_null() {
        return;
    }
    let work_data = &mut *(data as *mut CleanAsyncWork);
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let resolver_holder = if work_data.redirect_tsfn.is_some() || work_data.body_tsfn.is_some()
        {
            Some(OhosNetworkResolver {
                redirect_tsfn: work_data.redirect_tsfn,
                body_tsfn: work_data.body_tsfn,
                errors: Mutex::new(Vec::new()),
            })
        } else {
            None
        };
        let resolver_ref = resolver_holder
            .as_ref()
            .map(|r| r as &dyn IrNetworkResolver);
        let mut res = engine_registry::clean_url_with_resolver(
            &work_data.engine,
            &work_data.url,
            work_data.active_mask,
            &work_data.overrides,
            work_data.policy,
            resolver_ref,
            work_data.collect_trace,
        );
        if let Some(holder) = resolver_holder {
            res.callback_errors.extend(holder.take_errors());
        }
        serde_json::to_string(&res).map_err(|e| format!("failed to serialize IrCleanResult: {e}"))
    }))
    .unwrap_or_else(|_| Err("panic inside nativeCleanUrlWithNetwork worker".to_string()));
    work_data.outcome = outcome;
}

unsafe extern "C" fn complete_clean_work(env: napi_env, status: napi_status, data: *mut c_void) {
    if data.is_null() {
        return;
    }
    let work_data = Box::from_raw(data as *mut CleanAsyncWork);
    if let Some(tsfn) = work_data.redirect_tsfn {
        let _ = napi_release_threadsafe_function(tsfn, NAPI_TSFN_RELEASE);
    }
    if let Some(tsfn) = work_data.body_tsfn {
        let _ = napi_release_threadsafe_function(tsfn, NAPI_TSFN_RELEASE);
    }
    if !work_data.work.is_null() {
        let _ = napi_delete_async_work(env, work_data.work);
    }

    if status != NAPI_OK {
        let err_val = create_js_string(env, &format!("async work cancelled ({status})"));
        let _ = napi_reject_deferred(env, work_data.deferred, err_val);
        return;
    }

    match work_data.outcome {
        Ok(json) => {
            let val = create_js_string(env, &json);
            let _ = napi_resolve_deferred(env, work_data.deferred, val);
        }
        Err(err) => {
            let err_val = create_js_string(env, &err);
            let _ = napi_reject_deferred(env, work_data.deferred, err_val);
        }
    }
}

unsafe fn create_optional_tsfn(
    env: napi_env,
    val: napi_value,
    name: &str,
) -> Result<Option<napi_threadsafe_function>, String> {
    let ty = value_type(env, val);
    if ty == NAPI_UNDEFINED || ty == NAPI_NULL {
        return Ok(None);
    }
    if ty != NAPI_FUNCTION {
        return Err(format!("{name} must be a function, null, or undefined"));
    }
    let resource_name = create_js_string(env, name);
    let mut tsfn: napi_threadsafe_function = ptr::null_mut();
    let status = napi_create_threadsafe_function(
        env,
        val,
        ptr::null_mut(),
        resource_name,
        0,
        1,
        ptr::null_mut(),
        None,
        ptr::null_mut(),
        Some(invoke_async_string_callback),
        &mut tsfn,
    );
    if status != NAPI_OK || tsfn.is_null() {
        return Err(format!(
            "failed to create threadsafe function for {name} ({status})"
        ));
    }
    Ok(Some(tsfn))
}

unsafe extern "C" fn fn_native_clean_url_with_network(
    env: napi_env,
    info: napi_callback_info,
) -> napi_value {
    catch_unwind(AssertUnwindSafe(|| {
        let (argv, argc) = match get_args::<8>(env, info) {
            Ok(v) => v,
            Err(e) => return throw_err(env, &e),
        };
        if argc < 6 {
            return throw_type_err(
                env,
                "at least 6 arguments required for nativeCleanUrlWithNetwork",
            );
        }
        let handle = match read_i64(env, argv[0], "handle") {
            Ok(v) => v,
            Err(e) => return throw_type_err(env, &e),
        };
        let Some(engine) = engine_registry::lookup_engine(handle) else {
            return throw_type_err(
                env,
                &format!("invalid or destroyed LimiIrEngine handle: {handle}"),
            );
        };
        let url = match read_required_string(env, argv[1], "url", MAX_URL_BYTES) {
            Ok(v) => v,
            Err(e) => return throw_type_err(env, &e),
        };
        let active_mask = match read_u32(env, argv[2], "activeMask") {
            Ok(v) => v,
            Err(e) => return throw_type_err(env, &e),
        };
        let overrides_opt =
            match read_js_string_bounded(env, argv[3], "overridesJson", MAX_OVERRIDES_JSON_BYTES) {
                Ok(v) => v,
                Err(e) => return throw_type_err(env, &e),
            };
        let overrides = match engine_registry::parse_overrides_str(overrides_opt.as_deref()) {
            Ok(v) => v,
            Err(e) => return throw_type_err(env, &e),
        };
        let conflict_policy = match read_i64(env, argv[4], "conflictPolicy") {
            Ok(v) => v as i32,
            Err(e) => return throw_type_err(env, &e),
        };
        let collect_trace = match read_bool(env, argv[5], "collectTrace") {
            Ok(v) => v,
            Err(e) => return throw_type_err(env, &e),
        };

        let redirect_tsfn = if argc >= 7 {
            match create_optional_tsfn(env, argv[6], "fetchRedirectLocation") {
                Ok(v) => v,
                Err(e) => return throw_type_err(env, &e),
            }
        } else {
            None
        };

        let body_tsfn = if argc >= 8 {
            match create_optional_tsfn(env, argv[7], "fetchBodyText") {
                Ok(v) => v,
                Err(e) => {
                    if let Some(tsfn) = redirect_tsfn {
                        let _ = napi_release_threadsafe_function(tsfn, NAPI_TSFN_RELEASE);
                    }
                    return throw_type_err(env, &e);
                }
            }
        } else {
            None
        };

        let mut deferred: napi_deferred = ptr::null_mut();
        let mut promise: napi_value = ptr::null_mut();
        if napi_create_promise(env, &mut deferred, &mut promise) != NAPI_OK {
            if let Some(tsfn) = redirect_tsfn {
                let _ = napi_release_threadsafe_function(tsfn, NAPI_TSFN_RELEASE);
            }
            if let Some(tsfn) = body_tsfn {
                let _ = napi_release_threadsafe_function(tsfn, NAPI_TSFN_RELEASE);
            }
            return throw_err(env, "failed to create Promise");
        }

        let work_box = Box::new(CleanAsyncWork {
            work: ptr::null_mut(),
            deferred,
            engine,
            url,
            active_mask,
            overrides,
            policy: engine_registry::parse_policy(conflict_policy),
            collect_trace,
            redirect_tsfn,
            body_tsfn,
            outcome: Err("uninitialized".to_string()),
        });
        let work_ptr = Box::into_raw(work_box);
        let work_name = create_js_string(env, "LimiIrCleanUrlWithNetwork");

        let mut work_handle: napi_async_work = ptr::null_mut();
        if napi_create_async_work(
            env,
            ptr::null_mut(),
            work_name,
            Some(execute_clean_work),
            Some(complete_clean_work),
            work_ptr as *mut c_void,
            &mut work_handle,
        ) != NAPI_OK
        {
            let reclaimed = Box::from_raw(work_ptr);
            if let Some(tsfn) = reclaimed.redirect_tsfn {
                let _ = napi_release_threadsafe_function(tsfn, NAPI_TSFN_RELEASE);
            }
            if let Some(tsfn) = reclaimed.body_tsfn {
                let _ = napi_release_threadsafe_function(tsfn, NAPI_TSFN_RELEASE);
            }
            return throw_err(env, "failed to create async work");
        }

        (*work_ptr).work = work_handle;
        if napi_queue_async_work(env, work_handle) != NAPI_OK {
            let _ = napi_delete_async_work(env, work_handle);
            let reclaimed = Box::from_raw(work_ptr);
            if let Some(tsfn) = reclaimed.redirect_tsfn {
                let _ = napi_release_threadsafe_function(tsfn, NAPI_TSFN_RELEASE);
            }
            if let Some(tsfn) = reclaimed.body_tsfn {
                let _ = napi_release_threadsafe_function(tsfn, NAPI_TSFN_RELEASE);
            }
            return throw_err(env, "failed to queue async work");
        }

        promise
    }))
    .unwrap_or_else(|_| throw_err(env, "panic in nativeCleanUrlWithNetwork"))
}

// ── Module registration ────────────────────────────────────────────────────

const fn prop_desc(name: &'static [u8], method: napi_callback) -> napi_property_descriptor {
    napi_property_descriptor {
        utf8name: name.as_ptr() as *const c_char,
        name: ptr::null_mut(),
        method,
        getter: None,
        setter: None,
        value: ptr::null_mut(),
        attributes: NAPI_DEFAULT,
        data: ptr::null_mut(),
    }
}

unsafe extern "C" fn init_module(env: napi_env, exports: napi_value) -> napi_value {
    let descriptors = [
        prop_desc(b"nativeVersion\0", Some(fn_native_version)),
        prop_desc(b"nativeCreateEngine\0", Some(fn_native_create_engine)),
        prop_desc(
            b"nativeCreateEngineFromBundle\0",
            Some(fn_native_create_engine_from_bundle),
        ),
        prop_desc(b"nativeDestroyEngine\0", Some(fn_native_destroy_engine)),
        prop_desc(b"nativeUpdateSources\0", Some(fn_native_update_sources)),
        prop_desc(b"nativeCleanUrlSync\0", Some(fn_native_clean_url_sync)),
        prop_desc(
            b"nativeCleanUrlWithNetwork\0",
            Some(fn_native_clean_url_with_network),
        ),
        prop_desc(b"nativeListGroups\0", Some(fn_native_list_groups)),
        prop_desc(b"nativeExportBundle\0", Some(fn_native_export_bundle)),
        prop_desc(b"nativeCompileSource\0", Some(fn_native_compile_source)),
        prop_desc(b"nativeLinkModules\0", Some(fn_native_link_modules)),
    ];
    let _ = napi_define_properties(env, exports, descriptors.len(), descriptors.as_ptr());
    exports
}

const MOD_NAME: &[u8] = b"limi_ir_ohos\0";

static mut NAPI_MODULE: napi_module = napi_module {
    nm_version: NAPI_MODULE_VERSION,
    nm_flags: 0,
    nm_filename: ptr::null(),
    nm_register_func: Some(init_module),
    nm_modname: MOD_NAME.as_ptr() as *const c_char,
    nm_priv: ptr::null_mut(),
    reserved: [ptr::null_mut(); 4],
};

extern "C" fn register_limi_ir_ohos_module() {
    unsafe {
        napi_module_register(ptr::addr_of_mut!(NAPI_MODULE));
    }
}

#[used]
#[link_section = ".init_array"]
static INIT_ARRAY_ENTRY: extern "C" fn() = register_limi_ir_ohos_module;

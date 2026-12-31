use std::ffi::{c_char, c_void, CStr, CString};
use std::fs;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};

use limi_ir_core::{IrBundle, IrCleanResult, IrModule, IrRuleGroupInfo, IrSource, LIMI_IR_VERSION};
use limi_ir_ffi::{
    limi_ir_compile_source, limi_ir_engine_clean_url_sync, limi_ir_engine_clean_url_with_network,
    limi_ir_engine_export_bundle, limi_ir_engine_free, limi_ir_engine_list_groups,
    limi_ir_engine_new, limi_ir_engine_new_from_bundle, limi_ir_engine_update_sources,
    limi_ir_last_error, limi_ir_link_modules, limi_ir_string_free, limi_ir_version,
    LIMI_IR_CONFLICT_PER_SOURCE_EXACT, LIMI_IR_ERR_INVALID_JSON, LIMI_IR_ERR_NULL_PTR,
    LIMI_IR_ERR_PAYLOAD_TOO_LARGE, LIMI_IR_OK, MAX_URL_BYTES,
};

unsafe fn take_json_string(ptr: *mut c_char) -> String {
    assert!(!ptr.is_null(), "expected non-null C string");
    let s = CStr::from_ptr(ptr)
        .to_str()
        .expect("valid UTF-8")
        .to_string();
    limi_ir_string_free(ptr);
    s
}

#[test]
fn ffi_full_lifecycle_and_error_handling() {
    unsafe {
        assert_eq!(limi_ir_version(), LIMI_IR_VERSION);

        // Null handle reports error
        assert_eq!(
            limi_ir_engine_update_sources(ptr::null_mut(), ptr::null()),
            LIMI_IR_ERR_NULL_PTR
        );
        assert!(!limi_ir_last_error().is_null());

        let handle = limi_ir_engine_new();
        assert!(!handle.is_null());

        // Invalid JSON rejected cleanly
        let bad_json = CString::new("{invalid").unwrap();
        assert_eq!(
            limi_ir_engine_update_sources(handle, bad_json.as_ptr()),
            LIMI_IR_ERR_INVALID_JSON
        );

        // Load real Untracker corpus via JSON inputs
        let fixture_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/BuiltinRuleList.kt");
        let untracker_raw = fs::read_to_string(fixture_path).unwrap();
        let inputs_json = serde_json::json!({
            "untrackerRaw": untracker_raw,
        })
        .to_string();
        let c_inputs = CString::new(inputs_json).unwrap();
        assert_eq!(
            limi_ir_engine_update_sources(handle, c_inputs.as_ptr()),
            LIMI_IR_OK
        );

        // List Untracker groups
        let src_untracker = CString::new("untracker").unwrap();
        let groups_json =
            take_json_string(limi_ir_engine_list_groups(handle, src_untracker.as_ptr()));
        let groups: Vec<IrRuleGroupInfo> = serde_json::from_str(&groups_json).unwrap();
        assert_eq!(groups.len(), 30);

        // Export bundle
        let bundle_json = take_json_string(limi_ir_engine_export_bundle(handle));
        let bundle: IrBundle = serde_json::from_str(&bundle_json).unwrap();
        assert_eq!(bundle.ir_version, LIMI_IR_VERSION);
        assert!(!bundle.rules.is_empty());

        // Synchronous cleaning
        let url = CString::new(
            "https://www.bilibili.com/video/BV1xx411c7mD?p=1&vd_source=abc&utm_source=test&t=12",
        )
        .unwrap();
        let mask = IrSource::Utm.mask() | IrSource::Untracker.mask();
        let clean_json = take_json_string(limi_ir_engine_clean_url_sync(
            handle,
            url.as_ptr(),
            mask,
            ptr::null(),
            LIMI_IR_CONFLICT_PER_SOURCE_EXACT,
            true,
        ));
        let result: IrCleanResult = serde_json::from_str(&clean_json).unwrap();
        assert_eq!(
            result.cleaned_url,
            "https://www.bilibili.com/video/BV1xx411c7mD?t=12"
        );
        assert!(result.changed);
        assert!(!result.traces.is_empty());

        // Network callback cleaning with destructor verification
        static FREE_COUNT: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn mock_redirect(url: *const c_char, _ud: *mut c_void) -> *mut c_char {
            let s = CStr::from_ptr(url).to_str().unwrap_or("");
            if s.contains("b23.tv") {
                CString::new("https://www.bilibili.com/video/BV1xx411c7mD?vd_source=xyz&t=5")
                    .unwrap()
                    .into_raw()
            } else {
                ptr::null_mut()
            }
        }

        unsafe extern "C" fn mock_free(ptr: *mut c_char, _ud: *mut c_void) {
            if !ptr.is_null() {
                FREE_COUNT.fetch_add(1, Ordering::SeqCst);
                let _ = CString::from_raw(ptr);
            }
        }

        let short_url = CString::new("https://b23.tv/short123").unwrap();
        let net_json = take_json_string(limi_ir_engine_clean_url_with_network(
            handle,
            short_url.as_ptr(),
            IrSource::Untracker.mask(),
            ptr::null(),
            LIMI_IR_CONFLICT_PER_SOURCE_EXACT,
            false,
            Some(mock_redirect),
            None,
            Some(mock_free),
            ptr::null_mut(),
        ));
        let net_res: IrCleanResult = serde_json::from_str(&net_json).unwrap();
        assert_eq!(
            net_res.cleaned_url,
            "https://www.bilibili.com/video/BV1xx411c7mD?t=5"
        );
        assert_eq!(FREE_COUNT.load(Ordering::SeqCst), 1);

        limi_ir_engine_free(handle);
        limi_ir_engine_free(ptr::null_mut());
        limi_ir_string_free(ptr::null_mut());
    }
}

#[test]
fn ffi_compile_link_from_bundle_and_bounds() {
    unsafe {
        // Compile built-in UTM source with NULL payload
        let utm_id = CString::new("utm").unwrap();
        let utm_json = take_json_string(limi_ir_compile_source(utm_id.as_ptr(), ptr::null()));
        let utm_mod: IrModule = serde_json::from_str(&utm_json).unwrap();
        assert_eq!(utm_mod.source, IrSource::Utm);
        assert!(!utm_mod.rules.is_empty());

        // Unknown source returns NULL and sets last_error
        let bad_id = CString::new("nonexistent").unwrap();
        assert!(limi_ir_compile_source(bad_id.as_ptr(), ptr::null()).is_null());
        assert!(!limi_ir_last_error().is_null());

        // Link modules into bundle
        let modules_arr = CString::new(format!("[{utm_json}]")).unwrap();
        let bundle_json = take_json_string(limi_ir_link_modules(modules_arr.as_ptr()));
        let bundle: IrBundle = serde_json::from_str(&bundle_json).unwrap();
        assert_eq!(bundle.ir_version, LIMI_IR_VERSION);
        assert!(!bundle.rules.is_empty());

        // Invalid bundle rejected cleanly
        let bad_bundle = CString::new("{not json").unwrap();
        assert!(limi_ir_engine_new_from_bundle(bad_bundle.as_ptr()).is_null());
        assert!(!limi_ir_last_error().is_null());

        // Engine constructed directly from linked bundle cleans URLs properly
        let c_bundle = CString::new(bundle_json).unwrap();
        let handle = limi_ir_engine_new_from_bundle(c_bundle.as_ptr());
        assert!(!handle.is_null());

        let url = CString::new("https://example.com/?utm_campaign=launch&page=2").unwrap();
        let res_json = take_json_string(limi_ir_engine_clean_url_sync(
            handle,
            url.as_ptr(),
            IrSource::Utm.mask(),
            ptr::null(),
            LIMI_IR_CONFLICT_PER_SOURCE_EXACT,
            false,
        ));
        let res: IrCleanResult = serde_json::from_str(&res_json).unwrap();
        assert_eq!(res.cleaned_url, "https://example.com/?page=2");
        assert!(res.changed);

        // Oversized URL is rejected safely
        let huge_url =
            CString::new(format!("https://example.com/{}", "a".repeat(MAX_URL_BYTES))).unwrap();
        assert!(limi_ir_engine_clean_url_sync(
            handle,
            huge_url.as_ptr(),
            IrSource::Utm.mask(),
            ptr::null(),
            LIMI_IR_CONFLICT_PER_SOURCE_EXACT,
            false,
        )
        .is_null());
        assert!(!limi_ir_last_error().is_null());

        // Oversized single source payload inside inputs_json is rejected
        let huge_inputs = CString::new(format!(
            "{{\"clearUrlsRaw\":\"{}\"}}",
            "x".repeat(8 * 1024 * 1024 + 16)
        ))
        .unwrap();
        assert_eq!(
            limi_ir_engine_update_sources(handle, huge_inputs.as_ptr()),
            LIMI_IR_ERR_PAYLOAD_TOO_LARGE
        );

        limi_ir_engine_free(handle);
    }
}

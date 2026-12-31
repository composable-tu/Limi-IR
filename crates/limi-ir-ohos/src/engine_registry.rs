//! Synchronized opaque handle registry and bounded JSON entry points shared by the
//! HarmonyOS N-API bridge and host unit tests.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use limi_ir_adapters::{compile_single_source, IrSourceInputs, LimiIrEngine};
use limi_ir_core::{
    IrBundle, IrCleanResult, IrConflictPolicy, IrModule, IrNetworkResolver, LimiIrLinker,
    RuleOverrides, LIMI_IR_VERSION,
};

pub const MAX_INPUTS_JSON_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_SINGLE_SOURCE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_BUNDLE_JSON_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_OVERRIDES_JSON_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_URL_BYTES: usize = 64 * 1024;
pub const MAX_SOURCE_ID_BYTES: usize = 256;

static NEXT_HANDLE: AtomicI64 = AtomicI64::new(1);
static ENGINES: OnceLock<RwLock<HashMap<i64, Arc<LimiIrEngine>>>> = OnceLock::new();

fn engines_table() -> &'static RwLock<HashMap<i64, Arc<LimiIrEngine>>> {
    ENGINES.get_or_init(|| RwLock::new(HashMap::new()))
}

pub fn version() -> i32 {
    LIMI_IR_VERSION as i32
}

pub fn register_engine(engine: LimiIrEngine) -> i64 {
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

pub fn lookup_engine(handle: i64) -> Option<Arc<LimiIrEngine>> {
    if handle <= 0 {
        return None;
    }
    let map = engines_table()
        .read()
        .unwrap_or_else(|poison| poison.into_inner());
    map.get(&handle).cloned()
}

pub fn remove_engine(handle: i64) -> bool {
    if handle <= 0 {
        return false;
    }
    let mut map = engines_table()
        .write()
        .unwrap_or_else(|poison| poison.into_inner());
    map.remove(&handle).is_some()
}

pub fn parse_policy(code: i32) -> IrConflictPolicy {
    match code {
        1 => IrConflictPolicy::ExemptionWins,
        _ => IrConflictPolicy::PerSourceExact,
    }
}

pub fn parse_overrides_str(raw: Option<&str>) -> Result<RuleOverrides, String> {
    match raw {
        Some(s) if !s.trim().is_empty() => {
            if s.len() > MAX_OVERRIDES_JSON_BYTES {
                return Err(format!(
                    "overridesJson exceeds maximum UTF-8 byte limit ({MAX_OVERRIDES_JSON_BYTES} bytes)"
                ));
            }
            serde_json::from_str::<RuleOverrides>(s)
                .map_err(|e| format!("invalid overridesJson: {e}"))
        }
        _ => Ok(RuleOverrides::default()),
    }
}

pub fn validate_source_inputs_bounds(inputs: &IrSourceInputs) -> Result<(), String> {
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

pub fn create_engine() -> i64 {
    register_engine(LimiIrEngine::new())
}

pub fn create_engine_from_bundle_str(bundle_json: &str) -> Result<i64, String> {
    if bundle_json.len() > MAX_BUNDLE_JSON_BYTES {
        return Err(format!(
            "bundleJson exceeds maximum size limit ({MAX_BUNDLE_JSON_BYTES} bytes)"
        ));
    }
    let bundle = serde_json::from_str::<IrBundle>(bundle_json)
        .map_err(|e| format!("invalid bundleJson: {e}"))?;
    Ok(register_engine(LimiIrEngine::from_bundle(bundle)))
}

pub fn update_sources_str(handle: i64, inputs_json: &str) -> Result<bool, String> {
    let Some(engine) = lookup_engine(handle) else {
        return Ok(false);
    };
    if inputs_json.len() > MAX_INPUTS_JSON_BYTES {
        return Err(format!(
            "inputsJson exceeds maximum size limit ({MAX_INPUTS_JSON_BYTES} bytes)"
        ));
    }
    let inputs = serde_json::from_str::<IrSourceInputs>(inputs_json)
        .map_err(|e| format!("invalid inputsJson: {e}"))?;
    validate_source_inputs_bounds(&inputs)?;
    Ok(engine.update_sources(inputs))
}

pub fn clean_url_sync_str(
    handle: i64,
    url: &str,
    active_mask: u32,
    overrides_json: Option<&str>,
    conflict_policy: i32,
    collect_trace: bool,
) -> Result<String, String> {
    let Some(engine) = lookup_engine(handle) else {
        return Err(format!(
            "invalid or destroyed LimiIrEngine handle: {handle}"
        ));
    };
    if url.len() > MAX_URL_BYTES {
        return Err(format!(
            "url exceeds maximum size limit ({MAX_URL_BYTES} bytes)"
        ));
    }
    let overrides = parse_overrides_str(overrides_json)?;
    let policy = parse_policy(conflict_policy);
    let result = engine.clean_url_sync(url, active_mask, &overrides, policy, collect_trace);
    serde_json::to_string(&result).map_err(|e| format!("failed to serialize clean result: {e}"))
}

pub fn clean_url_with_resolver(
    engine: &LimiIrEngine,
    url: &str,
    active_mask: u32,
    overrides: &RuleOverrides,
    policy: IrConflictPolicy,
    resolver: Option<&dyn IrNetworkResolver>,
    collect_trace: bool,
) -> IrCleanResult {
    engine.clean_url(url, active_mask, overrides, policy, resolver, collect_trace)
}

pub fn list_groups_str(handle: i64, source_id: &str) -> Result<String, String> {
    let Some(engine) = lookup_engine(handle) else {
        return Err(format!(
            "invalid or destroyed LimiIrEngine handle: {handle}"
        ));
    };
    if source_id.len() > MAX_SOURCE_ID_BYTES {
        return Err(format!(
            "sourceId exceeds maximum size limit ({MAX_SOURCE_ID_BYTES} bytes)"
        ));
    }
    let groups = engine.groups_for_source(source_id);
    serde_json::to_string(&groups).map_err(|e| format!("failed to serialize groups: {e}"))
}

pub fn export_bundle_str(handle: i64) -> Result<String, String> {
    let Some(engine) = lookup_engine(handle) else {
        return Err(format!(
            "invalid or destroyed LimiIrEngine handle: {handle}"
        ));
    };
    let bundle = engine.export_bundle();
    serde_json::to_string(&bundle).map_err(|e| format!("failed to serialize bundle: {e}"))
}

pub fn compile_source_str(source_id: &str, raw_payload: &str) -> Result<String, String> {
    if source_id.len() > MAX_SOURCE_ID_BYTES {
        return Err(format!(
            "sourceId exceeds maximum size limit ({MAX_SOURCE_ID_BYTES} bytes)"
        ));
    }
    if raw_payload.len() > MAX_SINGLE_SOURCE_BYTES {
        return Err(format!(
            "rawPayload exceeds maximum size limit ({MAX_SINGLE_SOURCE_BYTES} bytes)"
        ));
    }
    let Some(module) = compile_single_source(source_id, raw_payload) else {
        return Err(format!("unknown IrSource id: {source_id}"));
    };
    serde_json::to_string(&module).map_err(|e| format!("failed to serialize module: {e}"))
}

pub fn link_modules_str(modules_json: &str) -> Result<String, String> {
    if modules_json.len() > MAX_BUNDLE_JSON_BYTES {
        return Err(format!(
            "modulesJson exceeds maximum size limit ({MAX_BUNDLE_JSON_BYTES} bytes)"
        ));
    }
    let modules = serde_json::from_str::<Vec<IrModule>>(modules_json)
        .map_err(|e| format!("invalid modulesJson: {e}"))?;
    let bundle = LimiIrLinker::link(modules);
    serde_json::to_string(&bundle).map_err(|e| format!("failed to serialize bundle: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handle_lifecycle_and_utm_clean() {
        assert_eq!(version(), 1);
        let id = create_engine();
        assert!(id > 0);

        let res_json = clean_url_sync_str(
            id,
            "https://example.com/item?utm_source=wechat&utm_medium=share&id=42",
            1,
            None,
            0,
            true,
        )
        .expect("clean ok");
        let parsed: IrCleanResult = serde_json::from_str(&res_json).expect("valid result json");
        assert_eq!(parsed.cleaned_url, "https://example.com/item?id=42");
        assert!(parsed.changed);

        assert!(remove_engine(id));
        assert!(!remove_engine(id));
        assert!(clean_url_sync_str(id, "https://example.com", 1, None, 0, false).is_err());
    }

    #[test]
    fn rejects_malformed_overrides_and_oversized_inputs() {
        let id = create_engine();
        assert!(
            clean_url_sync_str(id, "https://example.com", 1, Some("{broken"), 0, false).is_err()
        );
        let oversized = IrSourceInputs {
            clear_urls_raw: "x".repeat(MAX_SINGLE_SOURCE_BYTES + 1),
            ..Default::default()
        };
        assert!(validate_source_inputs_bounds(&oversized).is_err());
        assert!(remove_engine(id));
    }

    #[test]
    fn compiles_clearurls_and_lists_groups_with_overrides() {
        let id = create_engine();
        let clear_urls = r#"{
            "providers": {
                "example": {
                    "urlPattern": "^https?://(?:www\\.)?example\\.com",
                    "rules": ["track_id"]
                }
            }
        }"#;
        let inputs = serde_json::json!({
            "revision": 1,
            "clearUrlsRaw": clear_urls
        })
        .to_string();
        assert!(update_sources_str(id, &inputs).expect("update ok"));

        let groups_json = list_groups_str(id, "clear_urls").expect("groups ok");
        assert!(groups_json.contains("\"groupKey\":\"example\""));

        // Enabled by default
        let r1 = clean_url_sync_str(
            id,
            "https://example.com/?track_id=1&keep=2",
            1 << 6,
            None,
            0,
            false,
        )
        .expect("clean ok");
        let p1: IrCleanResult = serde_json::from_str(&r1).unwrap();
        assert_eq!(p1.cleaned_url, "https://example.com/?keep=2");

        // Disabled via RuleOverrides
        let overrides = r#"{"disabledGroups":["clear_urls:example"]}"#;
        let r2 = clean_url_sync_str(
            id,
            "https://example.com/?track_id=1&keep=2",
            1 << 6,
            Some(overrides),
            0,
            false,
        )
        .expect("clean ok");
        let p2: IrCleanResult = serde_json::from_str(&r2).unwrap();
        assert_eq!(p2.cleaned_url, "https://example.com/?track_id=1&keep=2");

        assert!(remove_engine(id));
    }
}

use std::sync::{Arc, RwLock};

use limi_ir_core::{
    IrBundle, IrCleanResult, IrConflictPolicy, IrModule, IrNetworkResolver, IrRuleGroupInfo,
    IrSource, LimiIrLinker, LimiIrRuntime, RuleOverrides,
};
use serde::{Deserialize, Serialize};

use crate::{
    compile_brave_clean_urls_json, compile_brave_debounce_json, compile_brave_query_filter_json,
    compile_clearurls_json, compile_firefox_json, compile_firefox_lists, compile_untracker_kotlin,
    utm_enhanced_module, utm_module,
};

/// Snapshot of all persisted upstream rule payloads compiled on-device into Limi IR.
///
/// Supports either raw Firefox Remote Settings JSON (`firefox_json`) or pre-extracted
/// `firefox_strip_list` / `firefox_allow_list` (matching Limi-Android's DataStore layout).
///
/// Supply a monotonically increasing `revision` (> 0) from async callers so out-of-order stale
/// snapshots cannot overwrite newer rules. Leave `revision = 0` to bypass revision gating.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IrSourceInputs {
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub firefox_json: String,
    #[serde(default)]
    pub firefox_strip_list: Vec<String>,
    #[serde(default)]
    pub firefox_allow_list: Vec<String>,
    #[serde(default)]
    pub firefox_last_modified: u64,
    #[serde(default)]
    pub brave_clean_urls_raw: String,
    #[serde(default)]
    pub brave_debounce_raw: String,
    #[serde(default)]
    pub brave_query_filter_raw: String,
    #[serde(default)]
    pub clear_urls_raw: String,
    #[serde(default)]
    pub untracker_raw: String,
}

impl IrSourceInputs {
    fn payload_eq(&self, other: &Self) -> bool {
        self.firefox_json == other.firefox_json
            && self.firefox_strip_list == other.firefox_strip_list
            && self.firefox_allow_list == other.firefox_allow_list
            && self.firefox_last_modified == other.firefox_last_modified
            && self.brave_clean_urls_raw == other.brave_clean_urls_raw
            && self.brave_debounce_raw == other.brave_debounce_raw
            && self.brave_query_filter_raw == other.brave_query_filter_raw
            && self.clear_urls_raw == other.clear_urls_raw
            && self.untracker_raw == other.untracker_raw
    }
}

struct CachedSourceModule {
    raw_key: String,
    module: IrModule,
}

struct EngineState {
    last_revision: u64,
    last_inputs: Option<IrSourceInputs>,
    firefox_cache: Option<CachedSourceModule>,
    brave_clean_cache: Option<CachedSourceModule>,
    brave_debounce_cache: Option<CachedSourceModule>,
    brave_filter_cache: Option<CachedSourceModule>,
    clearurls_cache: Option<CachedSourceModule>,
    untracker_cache: Option<CachedSourceModule>,
    runtime: Arc<LimiIrRuntime>,
}

/// Compiles a single upstream source payload into a declarative `IrModule` without mutating any
/// running engine instance (used for sync validation, group preview, and testing).
pub fn compile_single_source(source_id: &str, raw: &str) -> Option<IrModule> {
    match source_id {
        "utm" => Some(utm_module()),
        "utm_enhanced" => Some(utm_enhanced_module()),
        "firefox" => Some(compile_firefox_json(raw)),
        "brave_clean_urls" => Some(compile_brave_clean_urls_json(raw, "")),
        "brave_debounce" => Some(compile_brave_debounce_json(raw, "")),
        "brave_query_filter" => Some(compile_brave_query_filter_json(raw, "")),
        "clear_urls" => Some(compile_clearurls_json(raw, "")),
        "untracker" => Some(compile_untracker_kotlin(raw, "")),
        _ => None,
    }
}

/// Thread-safe on-device Limi IR compilation, incremental caching, and execution façade.
///
/// Designed to live as a long-lived singleton behind JNI (Android) or N-API / Cangjie FFI
/// (HarmonyOS). Switching rule toggles or per-group `RuleOverrides` never triggers
/// recompilation; updating a single cloud source only recompiles that source's `IrModule`.
pub struct LimiIrEngine {
    state: RwLock<EngineState>,
}

impl Default for LimiIrEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl LimiIrEngine {
    pub fn new() -> Self {
        let builtin_bundle = LimiIrLinker::link(vec![utm_module(), utm_enhanced_module()]);
        Self::from_bundle(builtin_bundle)
    }

    /// Creates an engine directly backed by a pre-built or deserialized declarative `IrBundle`.
    pub fn from_bundle(bundle: IrBundle) -> Self {
        Self {
            state: RwLock::new(EngineState {
                last_revision: 0,
                last_inputs: None,
                firefox_cache: None,
                brave_clean_cache: None,
                brave_debounce_cache: None,
                brave_filter_cache: None,
                clearurls_cache: None,
                untracker_cache: None,
                runtime: Arc::new(LimiIrRuntime::new(bundle)),
            }),
        }
    }

    /// Incrementally recompiles any modified rule sources, re-links the `IrBundle`,
    /// and atomically swaps the indexed `LimiIrRuntime`.
    ///
    /// Returns `false` if `inputs.revision > 0` and is strictly older than the latest applied
    /// revision (leaving the newer runtime untouched). Returns `true` otherwise.
    pub fn update_sources(&self, inputs: IrSourceInputs) -> bool {
        let mut guard = self
            .state
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        if inputs.revision > 0 && inputs.revision < guard.last_revision {
            return false;
        }
        if let Some(prev) = guard.last_inputs.as_ref() {
            if prev.payload_eq(&inputs) {
                if inputs.revision > guard.last_revision {
                    guard.last_revision = inputs.revision;
                }
                return true;
            }
        }

        let mut modules = vec![utm_module(), utm_enhanced_module()];

        // Firefox: prefer raw JSON when present, otherwise use pre-extracted lists
        let firefox_mod = if !inputs.firefox_json.trim().is_empty() {
            decode_cached(&mut guard.firefox_cache, &inputs.firefox_json, |raw| {
                compile_firefox_json(raw)
            })
        } else if !inputs.firefox_strip_list.is_empty() || !inputs.firefox_allow_list.is_empty() {
            compile_firefox_lists(
                inputs.firefox_strip_list.iter().map(String::as_str),
                inputs.firefox_allow_list.iter().map(String::as_str),
                inputs.firefox_last_modified,
            )
        } else {
            IrModule::empty(IrSource::Firefox)
        };
        if !firefox_mod.rules.is_empty() || !firefox_mod.source_exemptions.is_empty() {
            modules.push(firefox_mod);
        }

        let clean_urls = decode_cached(
            &mut guard.brave_clean_cache,
            &inputs.brave_clean_urls_raw,
            |raw| compile_brave_clean_urls_json(raw, ""),
        );
        if !clean_urls.rules.is_empty() {
            modules.push(clean_urls);
        }

        let debounce = decode_cached(
            &mut guard.brave_debounce_cache,
            &inputs.brave_debounce_raw,
            |raw| compile_brave_debounce_json(raw, ""),
        );
        if !debounce.rules.is_empty() {
            modules.push(debounce);
        }

        let query_filter = decode_cached(
            &mut guard.brave_filter_cache,
            &inputs.brave_query_filter_raw,
            |raw| compile_brave_query_filter_json(raw, ""),
        );
        if !query_filter.rules.is_empty() {
            modules.push(query_filter);
        }

        let clearurls = decode_cached(&mut guard.clearurls_cache, &inputs.clear_urls_raw, |raw| {
            compile_clearurls_json(raw, "")
        });
        if !clearurls.rules.is_empty() || !clearurls.groups.is_empty() {
            modules.push(clearurls);
        }

        let untracker = decode_cached(&mut guard.untracker_cache, &inputs.untracker_raw, |raw| {
            compile_untracker_kotlin(raw, "")
        });
        if !untracker.rules.is_empty() || !untracker.groups.is_empty() {
            modules.push(untracker);
        }

        let bundle = LimiIrLinker::link(modules);
        guard.runtime = Arc::new(LimiIrRuntime::new(bundle));
        if inputs.revision > guard.last_revision {
            guard.last_revision = inputs.revision;
        }
        guard.last_inputs = Some(inputs);
        true
    }

    /// Returns a lock-free `Arc<LimiIrRuntime>` snapshot for concurrent URL cleaning.
    pub fn runtime(&self) -> Arc<LimiIrRuntime> {
        let guard = self
            .state
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        Arc::clone(&guard.runtime)
    }

    pub fn clean_url_sync(
        &self,
        url_str: &str,
        active_mask: u32,
        overrides: &RuleOverrides,
        conflict_policy: IrConflictPolicy,
        collect_trace: bool,
    ) -> IrCleanResult {
        self.runtime().clean_url_sync(
            url_str,
            active_mask,
            overrides,
            conflict_policy,
            collect_trace,
        )
    }

    pub fn clean_url(
        &self,
        url_str: &str,
        active_mask: u32,
        overrides: &RuleOverrides,
        conflict_policy: IrConflictPolicy,
        network_resolver: Option<&dyn IrNetworkResolver>,
        collect_trace: bool,
    ) -> IrCleanResult {
        self.runtime().clean_url(
            url_str,
            active_mask,
            overrides,
            conflict_policy,
            network_resolver,
            collect_trace,
        )
    }

    pub fn groups_for_source(&self, source_id: &str) -> Vec<IrRuleGroupInfo> {
        self.runtime()
            .bundle()
            .groups_by_source
            .get(source_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn export_bundle(&self) -> IrBundle {
        self.runtime().bundle().clone()
    }
}

fn decode_cached(
    slot: &mut Option<CachedSourceModule>,
    raw: &str,
    compile: impl FnOnce(&str) -> IrModule,
) -> IrModule {
    if let Some(cached) = slot.as_ref() {
        if cached.raw_key == raw {
            return cached.module.clone();
        }
    }
    let module = compile(raw);
    *slot = Some(CachedSourceModule {
        raw_key: raw.to_string(),
        module: module.clone(),
    });
    module
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_revision_does_not_overwrite_newer_rules() {
        let engine = LimiIrEngine::new();
        let newer = IrSourceInputs {
            revision: 5,
            firefox_strip_list: vec!["fbclid".to_string()],
            ..Default::default()
        };
        assert!(engine.update_sources(newer));

        let stale = IrSourceInputs {
            revision: 3,
            firefox_strip_list: vec!["old_param".to_string()],
            ..Default::default()
        };
        assert!(!engine.update_sources(stale));

        let cleaned = engine.clean_url_sync(
            "https://example.com/?fbclid=1&old_param=2",
            IrSource::Firefox.mask(),
            &RuleOverrides::default(),
            IrConflictPolicy::PerSourceExact,
            false,
        );
        assert_eq!(cleaned.cleaned_url, "https://example.com/?old_param=2");
    }

    #[test]
    fn hostless_untracker_network_rule_is_rejected() {
        let hostile = r#"
        Rule(
            id = "hostless-net",
            name = "Hostless Network",
            script = """
                if ($.matches(url, null, '/go')) {
                    return $.fetch(url, { redirect: 'manual' }).headers.get('location') || url;
                }
                return url;
            """
        )
        "#;
        let module = compile_untracker_kotlin(hostile, "test");
        assert!(module.rules.is_empty());
        assert_eq!(module.groups.len(), 1);
        assert!(!module.groups[0].supported);
    }
}

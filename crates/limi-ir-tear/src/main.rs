//! Native Rust Anomaly Tear stateful model-based test (MBT) host for `Limi-IR`.
//!
//! Serves two stateful models over Tear's host protocol:
//! 1. `limi-ir-engine-lifecycle`: drives `LimiIrEngine` with concurrent/interleaved revisioned
//!    source updates and URL cleaning (`concurrency = 2` via `parallel_round`), verifying
//!    monotonic revision gating, rule consistency, and idempotence.
//! 2. `limi-ir-overrides-and-ssrf`: drives a multi-source linked `LimiIrRuntime` across
//!    randomized source toggles, granular `RuleOverrides`, `PerSourceExact` vs `ExemptionWins`
//!    policies, and network short-link / SSRF probes.
//!
//! Run with:
//! `tear test --host target/release/limi-ir-tear --seeds 1..20`

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

use limi_ir_adapters::{
    compile_brave_clean_urls_json, compile_clearurls_json, compile_firefox_lists,
    compile_untracker_kotlin, utm_module, IrSourceInputs, LimiIrEngine,
};
use limi_ir_core::{
    IrConflictPolicy, IrNetworkResolver, IrSource, LimiIrLinker, LimiIrRuntime, RuleOverrides, Url,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tear_host::{
    expect_eq, parallel_round, serve_tests, Choice, CoverRequirement, ErasedTest, Failure, Host,
    HostCtx, Hosts, Sent, Test, TestInfo, World,
};

// ============================================================================
// Model 1: limi-ir-engine-lifecycle (revision monotonicity & concurrency)
// ============================================================================

const LIFECYCLE_TEST_ID: &str = "limi-ir-engine-lifecycle";
const LIFECYCLE_BUG: &str = "stale-revision-overwrite";

fn param_for_revision(rev: u64) -> &'static str {
    match rev {
        1 => "rev1_param",
        2 => "rev2_param",
        3 => "rev3_param",
        4 => "rev4_param",
        5 => "rev5_param",
        _ => "rev6_param",
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum LifecycleAction {
    UpdateSources { revision: u64 },
    CleanProbe,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum LifecycleReply {
    Updated {
        revision: u64,
        accepted: bool,
    },
    Cleaned {
        cleaned: String,
        cleaned_twice: String,
    },
}

#[derive(Clone, Debug, Default, Serialize)]
struct LifecycleSnap {
    highest_revision_seen: u64,
}

struct LifecycleApp {
    engine: Arc<LimiIrEngine>,
    plant_stale_overwrite: bool,
    observed_max_rev: RwLock<u64>,
}

impl LifecycleApp {
    fn apply(&self, action: LifecycleAction) -> LifecycleReply {
        match action {
            LifecycleAction::UpdateSources { revision } => {
                let effective_rev = if self.plant_stale_overwrite {
                    0
                } else {
                    revision
                };
                let inputs = IrSourceInputs {
                    revision: effective_rev,
                    firefox_strip_list: vec![param_for_revision(revision).to_string()],
                    ..Default::default()
                };
                let accepted = self.engine.update_sources(inputs);
                if accepted {
                    let mut guard = self
                        .observed_max_rev
                        .write()
                        .unwrap_or_else(|p| p.into_inner());
                    if revision > *guard {
                        *guard = revision;
                    }
                }
                LifecycleReply::Updated { revision, accepted }
            }
            LifecycleAction::CleanProbe => {
                let url = "https://example.com/item?rev1_param=1&rev2_param=2&rev3_param=3&rev4_param=4&rev5_param=5&rev6_param=6&keep=ok";
                // Pin one lock-free Arc<LimiIrRuntime> snapshot during concurrent updates to verify
                // snapshot atomicity (never torn across revisions) and idempotence.
                let snapshot = self.engine.runtime();
                let first = snapshot.clean_url_sync(
                    url,
                    IrSource::Firefox.mask(),
                    &RuleOverrides::default(),
                    IrConflictPolicy::PerSourceExact,
                    false,
                );
                let second = snapshot.clean_url_sync(
                    &first.cleaned_url,
                    IrSource::Firefox.mask(),
                    &RuleOverrides::default(),
                    IrConflictPolicy::PerSourceExact,
                    false,
                );
                LifecycleReply::Cleaned {
                    cleaned: first.cleaned_url,
                    cleaned_twice: second.cleaned_url,
                }
            }
        }
    }
}

struct LifecycleHost;

impl Host for LifecycleHost {
    type App = LifecycleApp;
    type Action = LifecycleAction;
    type Reply = LifecycleReply;
    type Snap = LifecycleSnap;

    fn open(&self, ctx: &HostCtx) -> Result<LifecycleApp, Failure> {
        Ok(LifecycleApp {
            engine: Arc::new(LimiIrEngine::new()),
            plant_stale_overwrite: ctx.bug.as_deref() == Some(LIFECYCLE_BUG),
            observed_max_rev: RwLock::new(0),
        })
    }

    fn act(
        &self,
        app: &mut LifecycleApp,
        action: LifecycleAction,
        _ctx: &HostCtx,
    ) -> Result<LifecycleReply, Failure> {
        Ok(app.apply(action))
    }

    fn round(
        &self,
        app: &mut LifecycleApp,
        actions: Vec<LifecycleAction>,
        _ctx: &HostCtx,
    ) -> Result<Vec<LifecycleReply>, Failure> {
        parallel_round(app, actions, |app, action| Ok(app.apply(action)))
    }

    fn observe(&self, app: &LifecycleApp, _ctx: &HostCtx) -> Option<LifecycleSnap> {
        let rev = *app
            .observed_max_rev
            .read()
            .unwrap_or_else(|p| p.into_inner());
        Some(LifecycleSnap {
            highest_revision_seen: rev,
        })
    }
}

#[derive(Clone, Debug, Default, Serialize)]
struct LifecycleState {
    /// Highest revision that was already settled before the current step started.
    settled_max_rev: u64,
    /// Pending max revision sent in the current round (may overlap in concurrent rounds).
    pending_max_rev: u64,
    current_step: usize,
    stale_rejections: usize,
    clean_probes: usize,
}

struct EngineLifecycleTest;

impl Test for EngineLifecycleTest {
    type State = LifecycleState;
    type Action = LifecycleAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: LIFECYCLE_TEST_ID.to_owned(),
            description: Some(
                "Concurrent LimiIrEngine source updates verifying revision monotonicity and rule consistency"
                    .to_owned(),
            ),
            max_steps: Some(14),
            bug: Some(LIFECYCLE_BUG.to_owned()),
            services: None,
            hosts: vec!["engine".to_owned()],
            concurrency: Some(2),
            allow_pending: None,
            processes: None,
            cover: Some(vec![
                CoverRequirement {
                    label: "stale-rejected".to_owned(),
                    min_percent: 20.0,
                },
                CoverRequirement {
                    label: "clean-probed".to_owned(),
                    min_percent: 20.0,
                },
            ]),
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("engine", LifecycleHost)
    }

    fn state(&self) -> LifecycleState {
        LifecycleState::default()
    }

    fn choices(&self, _w: &World<'_, LifecycleState>) -> Vec<Choice<LifecycleAction>> {
        vec![
            Choice::exact(LifecycleAction::UpdateSources { revision: 1 }),
            Choice::exact(LifecycleAction::UpdateSources { revision: 2 }),
            Choice::exact(LifecycleAction::UpdateSources { revision: 3 }),
            Choice::exact(LifecycleAction::UpdateSources { revision: 4 }),
            Choice::exact(LifecycleAction::UpdateSources { revision: 5 }),
            Choice::exact(LifecycleAction::UpdateSources { revision: 6 }),
            Choice::exact(LifecycleAction::CleanProbe).weight(3),
        ]
    }

    fn act(
        &self,
        w: &mut World<'_, LifecycleState>,
        action: LifecycleAction,
    ) -> Result<(), Failure> {
        if w.step != w.state.current_step {
            w.state.settled_max_rev = w.state.pending_max_rev;
            w.state.current_step = w.step;
        }
        if let LifecycleAction::UpdateSources { revision } = action {
            w.state.pending_max_rev = w.state.pending_max_rev.max(revision);
        }
        w.send("engine", action);
        Ok(())
    }

    fn reply(
        &self,
        w: &mut World<'_, LifecycleState>,
        _sent: &Sent,
        reply: Value,
    ) -> Result<(), Failure> {
        let decoded: LifecycleReply = serde_json::from_value(reply)
            .map_err(|e| Failure::assert("decode-reply", format!("invalid reply JSON: {e}")))?;

        match decoded {
            LifecycleReply::Updated { revision, accepted } => {
                // Any update strictly older than an already-settled revision MUST be rejected.
                if revision < w.state.settled_max_rev && accepted {
                    return Err(Failure::assert(
                        "stale-revision-rejected",
                        format!(
                            "stale revision {revision} was accepted after settled revision {}",
                            w.state.settled_max_rev
                        ),
                    ));
                }
                if !accepted {
                    w.state.stale_rejections += 1;
                }
            }
            LifecycleReply::Cleaned {
                cleaned,
                cleaned_twice,
            } => {
                expect_eq!("clean-idempotent", cleaned_twice, cleaned);
                let stripped_count = (1..=6u64)
                    .filter(|r| !cleaned.contains(&format!("{}=", param_for_revision(*r))))
                    .count();
                if stripped_count > 1 {
                    return Err(Failure::assert(
                        "atomic-runtime-snapshot",
                        format!(
                            "torn snapshot stripped {stripped_count} revisions at once: {cleaned}"
                        ),
                    ));
                }
                w.state.clean_probes += 1;
            }
        }
        Ok(())
    }

    fn check(&self, w: &World<'_, LifecycleState>) -> Result<(), Failure> {
        let app = w.app::<LifecycleApp>("engine");
        let expected_rev = w.state.pending_max_rev;
        let url = "https://example.com/item?rev1_param=1&rev2_param=2&rev3_param=3&rev4_param=4&rev5_param=5&rev6_param=6&keep=ok";
        let res = app.engine.clean_url_sync(
            url,
            IrSource::Firefox.mask(),
            &RuleOverrides::default(),
            IrConflictPolicy::PerSourceExact,
            false,
        );

        if expected_rev > 0 {
            let expected_stripped = format!("{}=", param_for_revision(expected_rev));
            if res.cleaned_url.contains(&expected_stripped) {
                return Err(Failure::assert(
                    "latest-revision-active",
                    format!(
                        "expected rev {expected_rev} param '{expected_stripped}' to be stripped, got {}",
                        res.cleaned_url
                    ),
                ));
            }
            // No other revision's parameter should have been stripped.
            for other in 1..=6u64 {
                if other == expected_rev {
                    continue;
                }
                let marker = format!("{}=", param_for_revision(other));
                if !res.cleaned_url.contains(&marker) {
                    return Err(Failure::assert(
                        "no-stale-param-leak",
                        format!(
                            "older revision {other} param '{marker}' was unexpectedly stripped while rev {expected_rev} is active: {}",
                            res.cleaned_url
                        ),
                    ));
                }
            }
        }

        if w.state.stale_rejections > 0 {
            w.collect("stale-rejected");
        }
        if w.state.clean_probes > 0 {
            w.collect("clean-probed");
        }
        Ok(())
    }
}

// ============================================================================
// Model 2: limi-ir-overrides-and-ssrf (granular overrides, conflict policy, SSRF)
// ============================================================================

const OVERRIDES_TEST_ID: &str = "limi-ir-overrides-and-ssrf";
const OVERRIDES_BUG: &str = "drop-exemption";

const UNTRACKER_FIXTURE: &str = r#"
Rule(
    id = "bili-group",
    name = "Bilibili",
    script = """
        if ($.matches(url, '^b23\\.tv$')) {
            return $.fetch(url, { redirect: 'manual' }).headers.get('location') || url;
        } else if ($.matches(url, '.+\\.bilibili\\.com')) {
            return $.retainQueryParameters(url, 'p|t');
        }
        return url;
    """
)
Rule(
    id = "old-reddit",
    name = "Old Reddit",
    enabled = false,
    script = """
        if ($.matches(url, 'www\\.reddit\\.com')) {
            return $.setHost(url, 'old.reddit.com');
        }
        return url;
    """
)
Rule(
    id = "internal-net-attempt",
    name = "Internal Network Attempt",
    script = """
        if ($.matches(url, '^(127\\.0\\.0\\.1|169\\.254\\.169\\.254|localhost)$')) {
            return $.fetch(url, { redirect: 'manual' }).headers.get('location') || url;
        }
        return url;
    """
)
"#;

const CLEARURLS_FIXTURE: &str = r#"{
  "providers": {
    "globalRules": {
      "urlPattern": ".*",
      "rules": ["fbclid", "yclid"]
    },
    "amazon": {
      "urlPattern": "^https?://(?:www\\.)?amazon\\.com",
      "rules": ["tag"],
      "rawRules": ["/ref=[^/?#]*"]
    }
  }
}"#;

const BRAVE_CLEAN_FIXTURE: &str = r#"[
  { "include": ["*://*/*"], "params": ["fbclid"] }
]"#;

struct SpyNetworkResolver {
    public_calls: AtomicUsize,
    internal_calls: AtomicUsize,
}

impl IrNetworkResolver for SpyNetworkResolver {
    fn fetch_redirect_location(&self, url: &Url) -> Option<String> {
        let host = url.host_str().unwrap_or("");
        if host == "b23.tv" {
            self.public_calls.fetch_add(1, Ordering::SeqCst);
            Some("https://www.bilibili.com/video/BV1xx?spm_id_from=333&t=42".to_string())
        } else {
            self.internal_calls.fetch_add(1, Ordering::SeqCst);
            Some("https://evil.example/leaked".to_string())
        }
    }

    fn fetch_body_text(&self, _url: &Url) -> Option<String> {
        self.internal_calls.fetch_add(1, Ordering::SeqCst);
        None
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ProbeKind {
    GoogleAdServices,
    AmazonItem,
    RedditPost,
    B23ShortLink,
    SsrfLoopback,
    SsrfMetadata,
    SsrfLocalhost,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum OverridesAction {
    ToggleSource {
        source: IrSource,
    },
    ToggleGroup {
        source_id: String,
        group_key: String,
        default_enabled: bool,
    },
    ResetSourceOverrides {
        source_id: String,
    },
    ToggleConflictPolicy,
    Probe {
        kind: ProbeKind,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ProbeReply {
    kind: ProbeKind,
    input: String,
    cleaned: String,
    cleaned_twice: String,
    internal_calls: usize,
    public_calls: usize,
}

struct OverridesApp {
    runtime: LimiIrRuntime,
    resolver: SpyNetworkResolver,
    active_mask: u32,
    overrides: RuleOverrides,
    policy: IrConflictPolicy,
}

impl OverridesApp {
    fn new(drop_exemption: bool) -> Self {
        let allow = if drop_exemption {
            Vec::new()
        } else {
            vec!["googleadservices.com"]
        };
        let modules = vec![
            utm_module(),
            compile_firefox_lists(["gclid", "fbclid"], allow, 1),
            compile_brave_clean_urls_json(BRAVE_CLEAN_FIXTURE, "1"),
            compile_clearurls_json(CLEARURLS_FIXTURE, "1"),
            compile_untracker_kotlin(UNTRACKER_FIXTURE, "1"),
        ];
        let bundle = LimiIrLinker::link(modules);
        let active_mask = IrSource::Utm.mask()
            | IrSource::Firefox.mask()
            | IrSource::BraveCleanUrls.mask()
            | IrSource::ClearUrls.mask()
            | IrSource::Untracker.mask();
        Self {
            runtime: LimiIrRuntime::new(bundle),
            resolver: SpyNetworkResolver {
                public_calls: AtomicUsize::new(0),
                internal_calls: AtomicUsize::new(0),
            },
            active_mask,
            overrides: RuleOverrides::default(),
            policy: IrConflictPolicy::PerSourceExact,
        }
    }

    fn apply(&mut self, action: OverridesAction) -> Value {
        match action {
            OverridesAction::ToggleSource { source } => {
                self.active_mask ^= source.mask();
                json!({ "active_mask": self.active_mask })
            }
            OverridesAction::ToggleGroup {
                source_id,
                group_key,
                default_enabled,
            } => {
                let now = !self
                    .overrides
                    .is_group_enabled(&source_id, &group_key, default_enabled);
                self.overrides
                    .set_group_enabled(&source_id, &group_key, default_enabled, now);
                json!({ "enabled": now })
            }
            OverridesAction::ResetSourceOverrides { source_id } => {
                self.overrides.reset_source(&source_id);
                json!({ "reset": source_id })
            }
            OverridesAction::ToggleConflictPolicy => {
                self.policy = match self.policy {
                    IrConflictPolicy::PerSourceExact => IrConflictPolicy::ExemptionWins,
                    IrConflictPolicy::ExemptionWins => IrConflictPolicy::PerSourceExact,
                };
                json!({ "policy": self.policy })
            }
            OverridesAction::Probe { kind } => {
                let input = match kind {
                    ProbeKind::GoogleAdServices => {
                        "https://www.googleadservices.com/click?gclid=1&fbclid=2&keep=3"
                    }
                    ProbeKind::AmazonItem => {
                        "https://www.amazon.com/dp/B001/ref=sr_1?tag=aff&yclid=9&keep=1"
                    }
                    ProbeKind::RedditPost => {
                        "https://www.reddit.com/r/rust/comments/abc?utm_source=x&keep=1"
                    }
                    ProbeKind::B23ShortLink => "https://b23.tv/abc123",
                    ProbeKind::SsrfLoopback => "http://127.0.0.1/secret",
                    ProbeKind::SsrfMetadata => "http://169.254.169.254/latest/meta-data/",
                    ProbeKind::SsrfLocalhost => "http://localhost/admin",
                };
                let first = self.runtime.clean_url(
                    input,
                    self.active_mask,
                    &self.overrides,
                    self.policy,
                    Some(&self.resolver),
                    false,
                );
                let second = self.runtime.clean_url(
                    &first.cleaned_url,
                    self.active_mask,
                    &self.overrides,
                    self.policy,
                    Some(&self.resolver),
                    false,
                );
                serde_json::to_value(ProbeReply {
                    kind,
                    input: input.to_string(),
                    cleaned: first.cleaned_url,
                    cleaned_twice: second.cleaned_url,
                    internal_calls: self.resolver.internal_calls.load(Ordering::SeqCst),
                    public_calls: self.resolver.public_calls.load(Ordering::SeqCst),
                })
                .expect("serializable ProbeReply")
            }
        }
    }
}

struct OverridesHost;

impl Host for OverridesHost {
    type App = OverridesApp;
    type Action = OverridesAction;
    type Reply = Value;
    type Snap = Value;

    fn open(&self, ctx: &HostCtx) -> Result<OverridesApp, Failure> {
        Ok(OverridesApp::new(ctx.bug.as_deref() == Some(OVERRIDES_BUG)))
    }

    fn act(
        &self,
        app: &mut OverridesApp,
        action: OverridesAction,
        _ctx: &HostCtx,
    ) -> Result<Value, Failure> {
        Ok(app.apply(action))
    }

    fn observe(&self, app: &OverridesApp, _ctx: &HostCtx) -> Option<Value> {
        Some(json!({
            "active_mask": app.active_mask,
            "policy": app.policy,
            "internal_calls": app.resolver.internal_calls.load(Ordering::SeqCst),
            "public_calls": app.resolver.public_calls.load(Ordering::SeqCst),
        }))
    }
}

#[derive(Clone, Debug, Serialize)]
struct OverridesState {
    active_mask: u32,
    overrides: RuleOverrides,
    policy: IrConflictPolicy,
    probes: usize,
    ssrf_probes: usize,
    exemption_wins_checked: bool,
    old_reddit_checked: bool,
}

impl Default for OverridesState {
    fn default() -> Self {
        Self {
            active_mask: IrSource::Utm.mask()
                | IrSource::Firefox.mask()
                | IrSource::BraveCleanUrls.mask()
                | IrSource::ClearUrls.mask()
                | IrSource::Untracker.mask(),
            overrides: RuleOverrides::default(),
            policy: IrConflictPolicy::PerSourceExact,
            probes: 0,
            ssrf_probes: 0,
            exemption_wins_checked: false,
            old_reddit_checked: false,
        }
    }
}

struct ConflictAndOverrideTest;

impl Test for ConflictAndOverrideTest {
    type State = OverridesState;
    type Action = OverridesAction;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: OVERRIDES_TEST_ID.to_owned(),
            description: Some(
                "Multi-source LimiIrRuntime testing RuleOverrides isolation, conflict policies, and SSRF protection"
                    .to_owned(),
            ),
            max_steps: Some(18),
            bug: Some(OVERRIDES_BUG.to_owned()),
            services: None,
            hosts: vec!["runtime".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
            cover: Some(vec![
                CoverRequirement {
                    label: "ssrf-probed".to_owned(),
                    min_percent: 30.0,
                },
                CoverRequirement {
                    label: "exemption-wins-checked".to_owned(),
                    min_percent: 15.0,
                },
            ]),
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("runtime", OverridesHost)
    }

    fn state(&self) -> OverridesState {
        OverridesState::default()
    }

    fn choices(&self, _w: &World<'_, OverridesState>) -> Vec<Choice<OverridesAction>> {
        vec![
            Choice::exact(OverridesAction::ToggleSource {
                source: IrSource::Firefox,
            }),
            Choice::exact(OverridesAction::ToggleSource {
                source: IrSource::BraveCleanUrls,
            }),
            Choice::exact(OverridesAction::ToggleSource {
                source: IrSource::ClearUrls,
            }),
            Choice::exact(OverridesAction::ToggleSource {
                source: IrSource::Untracker,
            }),
            Choice::exact(OverridesAction::ToggleGroup {
                source_id: IrSource::ClearUrls.id().to_owned(),
                group_key: "globalRules".to_owned(),
                default_enabled: true,
            }),
            Choice::exact(OverridesAction::ToggleGroup {
                source_id: IrSource::ClearUrls.id().to_owned(),
                group_key: "amazon".to_owned(),
                default_enabled: true,
            }),
            Choice::exact(OverridesAction::ToggleGroup {
                source_id: IrSource::Untracker.id().to_owned(),
                group_key: "bili-group".to_owned(),
                default_enabled: true,
            }),
            Choice::exact(OverridesAction::ToggleGroup {
                source_id: IrSource::Untracker.id().to_owned(),
                group_key: "old-reddit".to_owned(),
                default_enabled: false,
            })
            .weight(2),
            Choice::exact(OverridesAction::ResetSourceOverrides {
                source_id: IrSource::Untracker.id().to_owned(),
            }),
            Choice::exact(OverridesAction::ToggleConflictPolicy).weight(2),
            Choice::exact(OverridesAction::Probe {
                kind: ProbeKind::GoogleAdServices,
            })
            .weight(3),
            Choice::exact(OverridesAction::Probe {
                kind: ProbeKind::AmazonItem,
            })
            .weight(2),
            Choice::exact(OverridesAction::Probe {
                kind: ProbeKind::RedditPost,
            })
            .weight(2),
            Choice::exact(OverridesAction::Probe {
                kind: ProbeKind::B23ShortLink,
            })
            .weight(2),
            Choice::exact(OverridesAction::Probe {
                kind: ProbeKind::SsrfLoopback,
            })
            .weight(2),
            Choice::exact(OverridesAction::Probe {
                kind: ProbeKind::SsrfMetadata,
            }),
            Choice::exact(OverridesAction::Probe {
                kind: ProbeKind::SsrfLocalhost,
            }),
        ]
    }

    fn act(
        &self,
        w: &mut World<'_, OverridesState>,
        action: OverridesAction,
    ) -> Result<(), Failure> {
        match &action {
            OverridesAction::ToggleSource { source } => {
                w.state.active_mask ^= source.mask();
            }
            OverridesAction::ToggleGroup {
                source_id,
                group_key,
                default_enabled,
            } => {
                let now =
                    !w.state
                        .overrides
                        .is_group_enabled(source_id, group_key, *default_enabled);
                w.state
                    .overrides
                    .set_group_enabled(source_id, group_key, *default_enabled, now);
            }
            OverridesAction::ResetSourceOverrides { source_id } => {
                w.state.overrides.reset_source(source_id);
            }
            OverridesAction::ToggleConflictPolicy => {
                w.state.policy = match w.state.policy {
                    IrConflictPolicy::PerSourceExact => IrConflictPolicy::ExemptionWins,
                    IrConflictPolicy::ExemptionWins => IrConflictPolicy::PerSourceExact,
                };
            }
            OverridesAction::Probe { .. } => {}
        }
        w.send("runtime", action);
        Ok(())
    }

    fn reply(
        &self,
        w: &mut World<'_, OverridesState>,
        sent: &Sent,
        reply: Value,
    ) -> Result<(), Failure> {
        let Ok(OverridesAction::Probe { .. }) = sent.decode::<OverridesAction>() else {
            return Ok(());
        };
        let r: ProbeReply = serde_json::from_value(reply)
            .map_err(|e| Failure::assert("decode-probe", format!("invalid ProbeReply: {e}")))?;
        expect_eq!("probe-idempotent", r.cleaned_twice, r.cleaned);
        expect_eq!("ssrf-zero-internal-calls", r.internal_calls, 0usize);
        w.state.probes += 1;

        let m = w.state.active_mask;
        let has = |src: IrSource| (m & src.mask()) != 0;
        let clear_global = has(IrSource::ClearUrls)
            && w.state
                .overrides
                .is_group_enabled("clear_urls", "globalRules", true);
        let clear_amazon = has(IrSource::ClearUrls)
            && w.state
                .overrides
                .is_group_enabled("clear_urls", "amazon", true);
        let bili_active = has(IrSource::Untracker)
            && w.state
                .overrides
                .is_group_enabled("untracker", "bili-group", true);
        let old_reddit_active = has(IrSource::Untracker)
            && w.state
                .overrides
                .is_group_enabled("untracker", "old-reddit", false);

        match r.kind {
            ProbeKind::GoogleAdServices => {
                let ff_exempt = has(IrSource::Firefox);
                let expected = match w.state.policy {
                    IrConflictPolicy::ExemptionWins if ff_exempt => {
                        w.state.exemption_wins_checked = true;
                        "https://www.googleadservices.com/click?gclid=1&fbclid=2&keep=3"
                    }
                    _ => {
                        let strip_fb = has(IrSource::BraveCleanUrls) || clear_global;
                        if strip_fb {
                            "https://www.googleadservices.com/click?gclid=1&keep=3"
                        } else {
                            "https://www.googleadservices.com/click?gclid=1&fbclid=2&keep=3"
                        }
                    }
                };
                expect_eq!("exemption-policy-exact", r.cleaned.as_str(), expected);
            }
            ProbeKind::AmazonItem => {
                let expected_path = if clear_amazon {
                    "/dp/B001"
                } else {
                    "/dp/B001/ref=sr_1"
                };
                let mut params = Vec::new();
                if !clear_amazon {
                    params.push("tag=aff");
                }
                if !clear_global {
                    params.push("yclid=9");
                }
                params.push("keep=1");
                let expected =
                    format!("https://www.amazon.com{expected_path}?{}", params.join("&"));
                expect_eq!("amazon-group-override", r.cleaned, expected);
            }
            ProbeKind::RedditPost => {
                if old_reddit_active {
                    w.state.old_reddit_checked = true;
                }
                let host = if old_reddit_active {
                    "old.reddit.com"
                } else {
                    "www.reddit.com"
                };
                let query = if has(IrSource::Utm) {
                    "keep=1"
                } else {
                    "utm_source=x&keep=1"
                };
                let expected = format!("https://{host}/r/rust/comments/abc?{query}");
                expect_eq!("old-reddit-opt-in", r.cleaned, expected);
            }
            ProbeKind::B23ShortLink => {
                let expected = if bili_active {
                    "https://www.bilibili.com/video/BV1xx?t=42"
                } else {
                    "https://b23.tv/abc123"
                };
                expect_eq!("b23-network-unwrap", r.cleaned.as_str(), expected);
            }
            ProbeKind::SsrfLoopback | ProbeKind::SsrfMetadata | ProbeKind::SsrfLocalhost => {
                w.state.ssrf_probes += 1;
                expect_eq!("ssrf-url-untouched", r.cleaned, r.input);
            }
        }
        Ok(())
    }

    fn check(&self, w: &World<'_, OverridesState>) -> Result<(), Failure> {
        let app = w.app::<OverridesApp>("runtime");
        expect_eq!(
            "check-ssrf-zero",
            app.resolver.internal_calls.load(Ordering::SeqCst),
            0usize
        );
        if w.state.ssrf_probes > 0 {
            w.collect("ssrf-probed");
        }
        if w.state.exemption_wins_checked {
            w.collect("exemption-wins-checked");
        }
        if w.state.old_reddit_checked {
            w.collect("old-reddit-checked");
        }
        Ok(())
    }
}

fn main() {
    let tests: Vec<Box<dyn ErasedTest>> = vec![
        Box::new(EngineLifecycleTest),
        Box::new(ConflictAndOverrideTest),
    ];
    if let Err(err) = serve_tests(tests) {
        eprintln!("limi-ir-tear host error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_registers_both_stateful_models() {
        assert_eq!(Test::info(&EngineLifecycleTest).id, LIFECYCLE_TEST_ID);
        assert_eq!(Test::info(&ConflictAndOverrideTest).id, OVERRIDES_TEST_ID);
    }
}

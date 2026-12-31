//! Native Rust Anomaly Tear property-based tests (`tear-pbt`) executed directly via `cargo test`.

use std::collections::BTreeSet;

use limi_ir_adapters::{
    compile_brave_clean_urls_json, compile_clearurls_json, compile_firefox_lists,
    compile_untracker_kotlin, utm_enhanced_module, utm_module,
};
use limi_ir_core::{
    is_safe_public_network_url, IrBundle, IrConflictPolicy, LimiIrLinker, LimiIrRuntime,
    RuleOverrides, Url,
};
use tear_pbt::prelude::*;

const SAMPLE_CLEARURLS: &str = r#"{
  "providers": {
    "globalRules": {
      "urlPattern": ".*",
      "rules": ["fbclid", "yclid", "utm_[a-z_]+"]
    },
    "amazon": {
      "urlPattern": "^https?://(?:www\\.)?amazon\\.com",
      "rules": ["tag", "pd_rd_w"],
      "rawRules": ["/ref=[^/?#]*"],
      "exceptions": ["^https?://www\\.amazon\\.com/gp/keep"]
    }
  }
}"#;

const SAMPLE_UNTRACKER: &str = r#"
Rule(
    id = "bili",
    name = "Bilibili",
    script = """
        if ($.matches(url, '.+\\.bilibili\\.com')) {
            url = $.retainQueryParameters(url, 'p|t');
            return $.removeQueryParameters(url, 'p', '1');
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
"#;

fn build_multi_source_runtime() -> LimiIrRuntime {
    let modules = vec![
        utm_module(),
        utm_enhanced_module(),
        compile_firefox_lists(
            ["gclid", "fbclid", "utm_source", "mkt_tok"],
            ["googleadservices.com"],
            1,
        ),
        compile_brave_clean_urls_json(
            r#"[{"include":["*://*/*"],"params":["fbclid","utm_source","mc_eid"]}]"#,
            "1",
        ),
        compile_clearurls_json(SAMPLE_CLEARURLS, "1"),
        compile_untracker_kotlin(SAMPLE_UNTRACKER, "1"),
    ];
    LimiIrRuntime::new(LimiIrLinker::link(modules))
}

#[tear_pbt::test(runs = 120)]
fn linker_dedup_and_bundle_json_roundtrip() {
    let params_gen = gens::vec(
        gens::constant_from([
            "utm_source",
            "fbclid",
            "gclid",
            "yclid",
            "mc_eid",
            "mkt_tok",
        ]),
        1..=6,
    );
    let allow_gen = gens::vec(
        gens::constant_from(["googleadservices.com", "docs.example.com", "safe.example"]),
        0..=3,
    );

    property((params_gen, allow_gen), |cx, (params, allows)| {
        let ff = compile_firefox_lists(params.iter().copied(), allows.iter().copied(), 42);
        let brave_json = serde_json::json!([{
            "include": ["*://*/*"],
            "params": params,
        }])
        .to_string();
        let brave = compile_brave_clean_urls_json(&brave_json, "1");
        let modules = vec![utm_module(), ff, brave];
        let raw_rules: usize = modules.iter().map(|m| m.rules.len()).sum();

        let bundle = LimiIrLinker::link(modules);
        cx.collect(if bundle.rules.len() < raw_rules {
            "deduplicated"
        } else {
            "unique"
        });

        // Deduplication never inflates rule count.
        prop_assert!(bundle.rules.len() <= raw_rules);
        // Every surviving rule has a non-zero source mask matching its provenances.
        for rule in &bundle.rules {
            let prov_mask = rule
                .provenances
                .iter()
                .fold(0u32, |acc, p| acc | p.source_mask());
            prop_assert_eq!(rule.source_mask, prov_mask);
            prop_assert!(rule.source_mask != 0);
        }
        // Declarative IR bundle round-trips through JSON losslessly.
        let encoded = serde_json::to_string(&bundle).expect("serialize IrBundle");
        let decoded: IrBundle = serde_json::from_str(&encoded).expect("deserialize IrBundle");
        prop_assert_eq!(decoded, bundle);
    })
    .check();
}

#[tear_pbt::test(runs = 150)]
fn cleaning_idempotence_and_changed_flag_contract() {
    let runtime = build_multi_source_runtime();

    let scheme_gen = gens::constant_from(["https://", "http://", ""]);
    let host_gen = gens::constant_from([
        "example.com",
        "www.amazon.com",
        "www.googleadservices.com",
        "www.bilibili.com",
        "www.reddit.com",
    ]);
    let path_gen = gens::constant_from([
        "/dp/B001/ref=sr_1",
        "/gp/keep/ref=nav",
        "/video/BV1xx",
        "/p",
    ]);
    let track_gen = gens::vec(
        gens::constant_from([
            "utm_source=x",
            "utm_custom=y",
            "gclid=1",
            "fbclid=2",
            "yclid=3",
            "tag=aff",
            "spm_id_from=333",
            "p=1",
            "t=30",
            "keep=ok",
        ]),
        0..=5,
    );
    let mask_gen = gens::u32_range(0..=255);
    let policy_gen = gens::bool();

    property(
        (
            scheme_gen, host_gen, path_gen, track_gen, mask_gen, policy_gen,
        ),
        |cx, (scheme, host, path, params, mask, exemption_wins)| {
            let url = if params.is_empty() {
                format!("{scheme}{host}{path}")
            } else {
                format!("{scheme}{host}{path}?{}", params.join("&"))
            };
            let policy = if exemption_wins {
                IrConflictPolicy::ExemptionWins
            } else {
                IrConflictPolicy::PerSourceExact
            };

            let first =
                runtime.clean_url_sync(&url, mask, &RuleOverrides::default(), policy, false);
            let second = runtime.clean_url_sync(
                &first.cleaned_url,
                mask,
                &RuleOverrides::default(),
                policy,
                false,
            );

            cx.collect(if first.changed {
                "changed"
            } else {
                "unchanged"
            });

            // `changed` flag must strictly equal inequality with input.
            prop_assert_eq!(first.changed, first.cleaned_url != url);
            // Cleaning must always be idempotent.
            prop_assert_eq!(second.cleaned_url, first.cleaned_url);
            prop_assert!(!second.changed);
            // Scheme-less inputs never gain a synthetic scheme on local cleaning.
            if scheme.is_empty() {
                prop_assert!(!first.cleaned_url.starts_with("http://"));
                prop_assert!(!first.cleaned_url.starts_with("https://"));
            }
        },
    )
    .check();
}

#[tear_pbt::test(runs = 120)]
fn conflict_policy_monotonicity_on_exempt_host() {
    let runtime = build_multi_source_runtime();
    let mask_gen = gens::u32_range(0..=255);
    let params_gen = gens::vec(
        gens::constant_from(["gclid=1", "fbclid=2", "utm_source=3", "yclid=4", "keep=5"]),
        1..=5,
    );

    property((mask_gen, params_gen), |_cx, (mask, params)| {
        let url = format!(
            "https://www.googleadservices.com/click?{}",
            params.join("&")
        );
        let exact = runtime.clean_url_sync(
            &url,
            mask,
            &RuleOverrides::default(),
            IrConflictPolicy::PerSourceExact,
            false,
        );
        let exempt_wins = runtime.clean_url_sync(
            &url,
            mask,
            &RuleOverrides::default(),
            IrConflictPolicy::ExemptionWins,
            false,
        );

        let count_params = |u: &str| {
            u.split_once('?')
                .map(|(_, q)| q.split('&').filter(|s| !s.is_empty()).count())
                .unwrap_or(0)
        };
        // ExemptionWins is strictly at least as conservative as PerSourceExact.
        prop_assert!(count_params(&exempt_wins.cleaned_url) >= count_params(&exact.cleaned_url));
    })
    .check();
}

#[tear_pbt::test(runs = 150)]
fn ssrf_guard_rejects_generated_private_and_local_urls() {
    let ipv4_case = gens::one_of([
        // 127.0.0.0/8 loopback
        gens::tuple((
            gens::u8_range(0..=255),
            gens::u8_range(0..=255),
            gens::u8_range(0..=255),
        ))
        .map(|(b, c, d)| format!("http://127.{b}.{c}.{d}/x")),
        // 10.0.0.0/8 private
        gens::tuple((
            gens::u8_range(0..=255),
            gens::u8_range(0..=255),
            gens::u8_range(0..=255),
        ))
        .map(|(b, c, d)| format!("http://10.{b}.{c}.{d}/x")),
        // 172.16.0.0/12 private
        gens::tuple((
            gens::u8_range(16..=31),
            gens::u8_range(0..=255),
            gens::u8_range(0..=255),
        ))
        .map(|(b, c, d)| format!("http://172.{b}.{c}.{d}/x")),
        // 192.168.0.0/16 private
        gens::tuple((gens::u8_range(0..=255), gens::u8_range(0..=255)))
            .map(|(c, d)| format!("http://192.168.{c}.{d}/x")),
        // 169.254.0.0/16 link-local / cloud metadata
        gens::tuple((gens::u8_range(0..=255), gens::u8_range(0..=255)))
            .map(|(c, d)| format!("http://169.254.{c}.{d}/latest")),
        // 100.64.0.0/10 CGNAT
        gens::tuple((
            gens::u8_range(64..=127),
            gens::u8_range(0..=255),
            gens::u8_range(0..=255),
        ))
        .map(|(b, c, d)| format!("http://100.{b}.{c}.{d}/x")),
        // IPv6 loopback / link-local / unique-local / IPv4-mapped loopback
        gens::constant_from([
            "http://[::1]/x",
            "http://[fe80::1]/x",
            "http://[fc00::1]/x",
            "http://[fd12:3456::1]/x",
            "http://[::ffff:127.0.0.1]/x",
            "http://[::ffff:10.0.0.1]/x",
            "http://localhost/x",
            "https://sub.localhost/x",
            "http://printer.local/x",
            "http://service.internal/x",
            "http://intranet/x",
            "ftp://b23.tv/abc",
        ])
        .map(str::to_string),
    ]);

    property(ipv4_case, |_cx, raw| {
        let parsed = Url::parse(&raw).expect("generated valid URL");
        prop_assert!(
            !is_safe_public_network_url(&parsed),
            "internal URL must be rejected by SSRF guard: {raw}"
        );
    })
    .check();
}

#[tear_pbt::test(runs = 120)]
fn rule_overrides_source_isolation_and_json_roundtrip() {
    let ops_gen = gens::vec(
        gens::tuple((
            gens::constant_from(["clear_urls", "untracker"]),
            gens::constant_from(["g1", "g2", "g3"]),
            gens::bool(),
            gens::bool(),
        )),
        0..=12,
    );

    property(ops_gen, |_cx, ops| {
        let mut overrides = RuleOverrides::default();
        for (src, key, default_on, desired) in ops {
            overrides.set_group_enabled(src, key, default_on, desired);
            prop_assert_eq!(overrides.is_group_enabled(src, key, default_on), desired);
        }

        // JSON round-trip preserves exact state.
        let encoded = serde_json::to_string(&overrides).expect("serialize RuleOverrides");
        let decoded: RuleOverrides =
            serde_json::from_str(&encoded).expect("deserialize RuleOverrides");
        prop_assert_eq!(decoded, overrides);

        // Snapshot ClearURLs keys before resetting Untracker.
        let clear_before: BTreeSet<String> = overrides
            .disabled_groups
            .iter()
            .chain(overrides.enabled_default_off_groups.iter())
            .filter(|k| k.starts_with("clear_urls:"))
            .cloned()
            .collect();

        overrides.reset_source("untracker");

        let clear_after: BTreeSet<String> = overrides
            .disabled_groups
            .iter()
            .chain(overrides.enabled_default_off_groups.iter())
            .filter(|k| k.starts_with("clear_urls:"))
            .cloned()
            .collect();
        let untracker_after = overrides
            .disabled_groups
            .iter()
            .chain(overrides.enabled_default_off_groups.iter())
            .filter(|k| k.starts_with("untracker:"))
            .count();

        prop_assert_eq!(clear_after, clear_before);
        prop_assert_eq!(untracker_after, 0);
    })
    .check();
}

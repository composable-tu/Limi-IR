# Limi-IR

Limi 中间表示与运行时。

## Android / JVM 接入（GitHub Packages Maven）

```kotlin
// settings.gradle.kts
maven {
  url = uri("https://maven.pkg.github.com/limi-app/Limi-IR")
  credentials {
    username = providers.gradleProperty("gpr.user").orNull ?: System.getenv("GITHUB_ACTOR")
    password = providers.gradleProperty("gpr.key").orNull ?: System.getenv("GITHUB_TOKEN")
  }
}

// build.gradle.kts（版本号格式：<Cargo版本>-<7位commit hash>，如 0.1.0-6536ebe）
implementation("personal.limi:limi-ir-android:0.1.0-<short-hash>")
testImplementation("personal.limi:limi-ir-host:0.1.0-<short-hash>")
```

公开 JNI 契约由 `limi-ir-android` 内置提供：
- `personal.limi.ir.LimiIrNativeBridge`（静态加载 `limi_ir_jni` 并提供引擎管理、增量编译、同步/带回调清理、规则组查询、Bundle 导出与无状态编译/链接方法）
- `personal.limi.ir.LimiIrNativeNetworkCallback`（`fetchRedirectLocation(String)` / `fetchBodyText(String)` 回调接口）

## HarmonyOS / Rust 接入

```toml
# Cargo.toml
[dependencies]
limi-ir-core = { git = "https://github.com/limi-app/Limi-IR.git", tag = "sha-<short-hash>" }
limi-ir-adapters = { git = "https://github.com/limi-app/Limi-IR.git", tag = "sha-<short-hash>" }
```

## 测试与本地打包

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p limi-ir-tear && tear test --host target/release/limi-ir-tear --seeds 1..20
cargo build --release -p limi-ir-jni
bash scripts/package_maven.sh --version 0.1.0 \
  --darwin-aarch64 target/release/liblimi_ir_jni.dylib \
  --smoke-test --install-local
```

## 致谢

本项目的云端规则来源于以下项目：

### Mozilla Firefox Query Parameter Stripping

- 规则来源：https://firefox.settings.services.mozilla.com/v1/buckets/main/collections/query-stripping/records
- Mozilla Public License 2.0：https://www.mozilla.org/MPL/2.0/

### Brave Adblock Lists

- 规则来源：https://github.com/brave/adblock-lists
- Mozilla Public License 2.0：https://github.com/brave/adblock-lists/blob/master/LICENSE

### ClearURLs.xyz

- 规则来源：https://rules1.clearurls.xyz/data.minify.json
- 项目主页：https://clearurls.xyz
- GNU Lesser General Public License v3.0：https://gitlab.com/ClearURLs/ClearUrls/-/blob/master/LICENSE

### Untracker App

- 规则来源：https://raw.githubusercontent.com/zhanghai/Untracker/master/app/src/main/java/me/zhanghai/android/untracker/BuiltinRuleList.kt
- 项目主页：https://github.com/zhanghai/Untracker
- Apache License 2.0：https://github.com/zhanghai/Untracker/blob/master/LICENSE

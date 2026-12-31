# Limi-IR

面向 **Limi-Android** 与 **Limi-HarmonyOS** 的跨平台 Rust 声明式 URL 清理中间表示（IR v1）与高性能运行时：Android 通过 **GitHub Packages（Maven）** 直接接入预编译 `.aar` / 主机测试 `.jar`，HarmonyOS / Rust 工程通过 **Cargo Git Tag** 或 **C99 FFI** 直接依赖。

## 模块结构

| 路径 | 说明 |
|---|---|
| `crates/limi-ir-core` | 声明式 IR v1 模型、跨源去重链接器（`LimiIrLinker`）、倒排索引与分组运行时（`LimiIrRuntime`） |
| `crates/limi-ir-adapters` | 六大规则源端侧编译器（内置 UTM、Firefox、Brave、ClearURLs、Untracker 零 JS 转译）与增量缓存引擎 |
| `crates/limi-ir-ffi` | Panic-safe C99 ABI（`cdylib` / `staticlib`），短链网络请求通过回调交由宿主平台处理 |
| `crates/limi-ir-jni` | 纯 Rust Android / JVM JNI 动态库（`liblimi_ir_jni.so` / `.dylib`），免 CMake 直接接入 Kotlin |
| `crates/limi-ir-cli` | 命令行与压测工具（`clean` / `compile` / `groups` / `bench`） |
| `crates/limi-ir-tear` | Rust 原生 Anomaly Tear 属性测试（`tear-pbt`）与并发状态机模型（`tear-host`） |
| `bindings/android` | Android / JVM Java 桥接类（`personal.limi.ir.LimiIrNativeBridge` / `LimiIrNativeNetworkCallback`）与消费者 R8 规则 |
| `include/limi_ir.h` | 配套 C99 头文件（适配 HarmonyOS N-API / 仓颉 FFI 与桌面端 cinterop） |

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
# Cargo.toml（直接按自动生成的 sha-<7位hash> Tag 或 rev 依赖，不经公域 crates.io）
[dependencies]
limi-ir-core = { git = "https://github.com/limi-app/Limi-IR.git", tag = "sha-<short-hash>" }
limi-ir-adapters = { git = "https://github.com/limi-app/Limi-IR.git", tag = "sha-<short-hash>" }
```

## 发版方式

向 `main` 分支提交（或 Squash Merge PR 标题）以 `[publish]` 开头时，GitHub Actions 会自动编译 Android 3 ABI + Linux/macOS 宿主库，发布 Maven 制品 `0.1.0-<7位hash>` 至 GitHub Packages，并自动创建 `sha-<7位hash>` Tag 与 GitHub Release（亦可在 Actions 页通过 `workflow_dispatch` 手动触发）。

```bash
# C99 静态/动态库交叉编译（HarmonyOS NEXT，需在 .cargo/config.toml 配置 OHOS NDK clang 链接器）
cargo build --release -p limi-ir-ffi --target aarch64-unknown-linux-ohos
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

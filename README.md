# Limi-IR

Limi 跨平台声明式规则中间表示与 Rust 运行时，原生提供 **Kotlin Multiplatform SDK**（Android / JVM Desktop / iOS）与 **HarmonyOS N-API / Rust Crate**。

## Kotlin Multiplatform 接入（Android / JVM Desktop / iOS）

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
kotlin {
  sourceSets {
    commonMain.dependencies {
      implementation("personal.limi:limi-ir:0.1.0-<short-hash>")
    }
    // 仅 Android 主机单元测试（androidHostTest / testImplementation）需要额外引入桌面原生库
    getByName("androidHostTest").dependencies {
      implementation("personal.limi:limi-ir-host:0.1.0-<short-hash>")
    }
  }
}
```

多平台制品说明：
- **Android**（`limi-ir-android`）：AAR，内置 16 KB 对齐 `arm64-v8a` / `armeabi-v7a` / `x86_64` `liblimi_ir_jni.so` 与 R8 消费者规则
- **JVM Desktop**（`limi-ir-jvm`）：自动传递依赖 `limi-ir-host`，内置 macOS (`arm64` / `x86_64`)、Linux (`x86_64` / `aarch64`)、Windows (`x86_64`) 原生库并按需解压加载
- **iOS**（`limi-ir-iosarm64` / `limi-ir-iossimulatorarm64` / `limi-ir-iosx64`）：通过 Kotlin/Native `cinterop` 直接静态链接 `liblimi_ir_ffi.a`

公开 KMP API（`personal.limi.ir`）：
- `LimiIrEngine`（增量编译缓存、单源编译、链接、规则组查询与 `RuleOverrides` 编解码）
- `LimiIrRuntime` & `IrNetworkResolver`（同步与异步短链展开清理运行时）
- `personal.limi.ir.model.*`（声明式 IR 模型：`IrSource`、`IrBundle`、`IrModule`、`IrCleanResult`、`RuleOverrides` 等）

## HarmonyOS / Rust 接入

```toml
# Cargo.toml
[dependencies]
limi-ir-core = { git = "https://github.com/limi-app/Limi-IR.git", tag = "sha-<short-hash>" }
limi-ir-adapters = { git = "https://github.com/limi-app/Limi-IR.git", tag = "sha-<short-hash>" }
```

## 测试与本地构建

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p limi-ir-tear && tear test --host target/release/limi-ir-tear --seeds 1..20
bash scripts/build_kmp_local.sh --version 0.1.0-local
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

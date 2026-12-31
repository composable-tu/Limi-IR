import java.io.File
import org.gradle.api.publish.maven.MavenPublication
import org.gradle.api.tasks.testing.Test
import org.jetbrains.kotlin.gradle.ExperimentalKotlinGradlePluginApi
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    alias(libs.plugins.kotlinMultiplatform)
    alias(libs.plugins.kotlinSerialization)
    alias(libs.plugins.androidMultiplatformLibrary)
    `maven-publish`
}

val prebuiltDir: File =
    providers
        .gradleProperty("limi.ir.prebuiltDir")
        .map { rootProject.file(it) }
        .orElse(rootProject.layout.projectDirectory.dir("prebuilt").asFile)
        .get()

val androidPrebuiltDir: File = prebuiltDir.resolve("android")
val iosPrebuiltDir: File = prebuiltDir.resolve("ios")
val repoIncludeDir: File = rootProject.file("../../include")

fun hasXcodeIosSdk(): Boolean {
    if (!System.getProperty("os.name").lowercase().contains("mac")) return false
    return runCatching {
        val process =
            ProcessBuilder("xcrun", "--sdk", "iphoneos", "--show-sdk-path")
                .redirectErrorStream(true)
                .start()
        process.waitFor() == 0
    }.getOrDefault(false)
}

val enableIos: Boolean =
    when (providers.gradleProperty("limi.ir.enableIos").orNull?.lowercase()) {
        "true" -> true
        "false" -> false
        else -> hasXcodeIosSdk()
    }

@OptIn(ExperimentalKotlinGradlePluginApi::class)
kotlin {
    applyDefaultHierarchyTemplate()

    compilerOptions {
        freeCompilerArgs.add("-Xexpect-actual-classes")
    }

    android {
        namespace = "personal.limi.ir"
        compileSdk = libs.versions.android.compileSdk.get().toInt()
        minSdk = libs.versions.android.minSdk.get().toInt()

        compilerOptions {
            jvmTarget.set(JvmTarget.JVM_11)
        }

        optimization {
            consumerKeepRules.publish = true
            consumerKeepRules.file("consumer-rules.pro")
        }

        withHostTest {}
    }

    jvm {
        compilerOptions {
            jvmTarget.set(JvmTarget.JVM_11)
        }
    }

    if (enableIos) {
        val iosTargets = listOf(iosArm64(), iosSimulatorArm64(), iosX64())
        iosTargets.forEach { target ->
            val rustTriple =
                when (target.name) {
                    "iosArm64" -> "aarch64-apple-ios"
                    "iosSimulatorArm64" -> "aarch64-apple-ios-sim"
                    "iosX64" -> "x86_64-apple-ios"
                    else -> error("Unsupported iOS target: ${target.name}")
                }
            target.compilations.getByName("main") {
                cinterops.create("limiIr") {
                    defFile(project.file("src/nativeInterop/cinterop/limi_ir.def"))
                    includeDirs(repoIncludeDir)
                    extraOpts("-libraryPath", iosPrebuiltDir.resolve(rustTriple).absolutePath)
                }
            }
        }
    }

    sourceSets {
        commonMain.dependencies {
            api(libs.kotlinx.serialization.json)
            api(libs.kotlinx.coroutines.core)
        }
        commonTest.dependencies {
            implementation(libs.kotlin.test)
            implementation(libs.kotlinx.coroutines.test)
        }

        val jvmCommonMain = create("jvmCommonMain") {
            dependsOn(commonMain.get())
        }

        androidMain.get().dependsOn(jvmCommonMain)

        jvmMain {
            dependsOn(jvmCommonMain)
            dependencies {
                runtimeOnly(project(":limi-ir-host"))
            }
        }

        getByName("androidHostTest").dependencies {
            runtimeOnly(project(":limi-ir-host"))
        }
    }
}

// Package prebuilt Android ABI shared libraries (`arm64-v8a`, `armeabi-v7a`, `x86_64`) into the AAR.
androidComponents {
    onVariants { variant ->
        if (androidPrebuiltDir.isDirectory) {
            variant.sources.jniLibs?.addStaticSourceDirectory(androidPrebuiltDir.absolutePath)
        }
    }
}

tasks.withType<Test>().configureEach {
    jvmArgs("--enable-native-access=ALL-UNNAMED")
}

publishing {
    publications.withType<MavenPublication>().configureEach {
        pom {
            name.set(artifactId)
            description.set(
                "Cross-platform Rust-backed Limi IR SDK for Kotlin Multiplatform (Android, JVM Desktop, iOS).",
            )
            url.set("https://github.com/limi-app/Limi-IR")
            licenses {
                license {
                    name.set("Apache-2.0")
                    url.set("https://www.apache.org/licenses/LICENSE-2.0.txt")
                }
            }
            scm {
                url.set("https://github.com/limi-app/Limi-IR")
                connection.set("scm:git:https://github.com/limi-app/Limi-IR.git")
                developerConnection.set("scm:git:ssh://git@github.com/limi-app/Limi-IR.git")
            }
        }
    }

    repositories {
        val gprUrl =
            providers.gradleProperty("gpr.url").orNull
                ?: providers.environmentVariable("GITHUB_REPOSITORY").orNull?.let {
                    "https://maven.pkg.github.com/$it"
                }
        val gprUser =
            providers.gradleProperty("gpr.user").orNull
                ?: providers.environmentVariable("GITHUB_ACTOR").orNull
        val gprKey =
            providers.gradleProperty("gpr.key").orNull
                ?: providers.environmentVariable("GITHUB_TOKEN").orNull
        if (!gprUrl.isNullOrBlank() && !gprUser.isNullOrBlank() && !gprKey.isNullOrBlank()) {
            maven {
                name = "GitHubPackages"
                url = uri(gprUrl)
                credentials {
                    username = gprUser
                    password = gprKey
                }
            }
        }

        val stagingDir = providers.gradleProperty("limi.ir.stagingRepo").orNull
        if (!stagingDir.isNullOrBlank()) {
            maven {
                name = "LocalStaging"
                url = uri(rootProject.file(stagingDir))
            }
        }
    }
}

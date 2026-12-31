plugins {
    alias(libs.plugins.androidMultiplatformLibrary) apply false
    alias(libs.plugins.kotlinMultiplatform) apply false
    alias(libs.plugins.kotlinSerialization) apply false
}

val sdkVersion: String =
    providers.gradleProperty("limi.ir.version").orNull?.takeIf { it.isNotBlank() }
        ?: run {
            val cargoToml = rootDir.resolve("../../Cargo.toml")
            if (cargoToml.isFile) {
                Regex("""(?m)^version\s*=\s*"([^"]+)"""")
                    .find(cargoToml.readText())
                    ?.groupValues
                    ?.get(1)
                    ?: "0.1.0"
            } else {
                "0.1.0"
            }
        }

allprojects {
    group = "personal.limi"
    version = sdkVersion
}

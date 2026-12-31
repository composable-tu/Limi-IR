import org.gradle.api.publish.maven.MavenPublication
import org.gradle.jvm.tasks.Jar

plugins {
    `java-library`
    `maven-publish`
}

val prebuiltDir =
    providers
        .gradleProperty("limi.ir.prebuiltDir")
        .map { rootProject.file(it) }
        .orElse(rootProject.layout.projectDirectory.dir("prebuilt").asFile)
        .get()

val hostPrebuiltDir = prebuiltDir.resolve("host")

java {
    sourceCompatibility = JavaVersion.VERSION_11
    targetCompatibility = JavaVersion.VERSION_11
}

tasks.named<Jar>("jar") {
    archiveBaseName.set("limi-ir-host")
    if (hostPrebuiltDir.isDirectory) {
        from(hostPrebuiltDir) {
            into("native")
            include("**/liblimi_ir_jni.dylib", "**/liblimi_ir_jni.so", "**/limi_ir_jni.dll")
        }
    }
}

publishing {
    publications {
        create<MavenPublication>("mavenJava") {
            from(components["java"])
            artifactId = "limi-ir-host"
            pom {
                name.set("limi-ir-host")
                description.set(
                    "Desktop host JVM native libraries (macOS, Linux, Windows) for Limi-IR JNI.",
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

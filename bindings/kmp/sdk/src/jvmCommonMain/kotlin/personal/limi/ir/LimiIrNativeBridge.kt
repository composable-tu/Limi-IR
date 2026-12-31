package personal.limi.ir

import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.util.Locale

/**
 * JNI bridge for the Rust `limi-ir-jni` native library (`liblimi_ir_jni` / `limi_ir_jni.dll`).
 *
 * Native library loading order:
 * 1. Explicit path configured via system property `limi.ir.native.lib`.
 * 2. Classpath-bundled desktop host binary under `/native/<os>-<arch>/(lib)limi_ir_jni.<ext>`
 *    (provided automatically by `personal.limi:limi-ir-host` on JVM Desktop and Android host tests).
 * 3. Standard [System.loadLibrary] lookup for `"limi_ir_jni"` (used on Android ART via the AAR's
 *    `jni/<abi>/` directory).
 */
object LimiIrNativeBridge {
    private const val LIB_BASE_NAME = "limi_ir_jni"
    private const val NATIVE_LIB_PROPERTY = "limi.ir.native.lib"

    @Volatile private var loaded = false

    init {
        ensureLoaded()
    }

    /** Ensures `limi_ir_jni` is loaded into the current JVM/ART process. */
    @JvmStatic
    fun ensureLoaded() {
        if (loaded) return
        synchronized(this) {
            if (loaded) return
            val explicitPath = System.getProperty(NATIVE_LIB_PROPERTY)?.trim()
            if (!explicitPath.isNullOrEmpty()) {
                System.load(explicitPath)
                loaded = true
                return
            }

            if (tryLoadFromClasspath()) {
                loaded = true
                return
            }

            System.loadLibrary(LIB_BASE_NAME)
            loaded = true
        }
    }

    private fun tryLoadFromClasspath(): Boolean {
        val os = detectHostOs() ?: return false
        val arch = detectHostArch() ?: return false
        val (prefix, ext) =
            when (os) {
                "darwin" -> "lib" to "dylib"
                "windows" -> "" to "dll"
                else -> "lib" to "so"
            }
        val fileName = "$prefix$LIB_BASE_NAME.$ext"
        val resourcePath = "/native/$os-$arch/$fileName"
        val stream = LimiIrNativeBridge::class.java.getResourceAsStream(resourcePath) ?: return false
        return try {
            stream.use { input ->
                val tempFile = File.createTempFile("$prefix$LIB_BASE_NAME-", ".$ext")
                tempFile.deleteOnExit()
                FileOutputStream(tempFile).use { output ->
                    val buffer = ByteArray(16 * 1024)
                    while (true) {
                        val read = input.read(buffer)
                        if (read == -1) break
                        output.write(buffer, 0, read)
                    }
                }
                System.load(tempFile.absolutePath)
            }
            true
        } catch (e: IOException) {
            throw UnsatisfiedLinkError(
                "Failed to extract native library from classpath resource $resourcePath: $e",
            )
        }
    }

    private fun detectHostOs(): String? {
        val vmName = (System.getProperty("java.vm.name") ?: "").lowercase(Locale.ROOT)
        val runtimeName = (System.getProperty("java.runtime.name") ?: "").lowercase(Locale.ROOT)
        if ("dalvik" in vmName || "android" in runtimeName) {
            return null
        }
        val osName = (System.getProperty("os.name") ?: "").lowercase(Locale.ROOT)
        return when {
            "mac" in osName || "darwin" in osName -> "darwin"
            "linux" in osName -> "linux"
            "win" in osName -> "windows"
            else -> null
        }
    }

    private fun detectHostArch(): String? {
        val arch = (System.getProperty("os.arch") ?: "").lowercase(Locale.ROOT)
        return when (arch) {
            "aarch64", "arm64" -> "aarch64"
            "x86_64", "amd64" -> "x86_64"
            else -> null
        }
    }

    @JvmStatic external fun nativeVersion(): Int

    @JvmStatic external fun nativeCreateEngine(): Long

    @JvmStatic external fun nativeCreateEngineFromBundle(bundleJson: String): Long

    @JvmStatic external fun nativeDestroyEngine(handle: Long)

    @JvmStatic external fun nativeUpdateSources(handle: Long, inputsJson: String): Boolean

    @JvmStatic
    external fun nativeCleanUrlSync(
        handle: Long,
        url: String,
        activeMask: Int,
        overridesJson: String,
        conflictPolicy: Int,
        collectTrace: Boolean,
    ): String?

    @JvmStatic
    external fun nativeCleanUrlWithNetwork(
        handle: Long,
        url: String,
        activeMask: Int,
        overridesJson: String,
        conflictPolicy: Int,
        collectTrace: Boolean,
        callback: LimiIrNativeNetworkCallback?,
    ): String?

    @JvmStatic external fun nativeListGroups(handle: Long, sourceId: String): String?

    @JvmStatic external fun nativeExportBundle(handle: Long): String?

    @JvmStatic external fun nativeCompileSource(sourceId: String, rawPayload: String): String?

    @JvmStatic external fun nativeLinkModules(modulesJson: String): String?
}

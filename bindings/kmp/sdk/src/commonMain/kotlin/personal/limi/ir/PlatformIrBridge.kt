package personal.limi.ir

import kotlinx.coroutines.CoroutineDispatcher
import personal.limi.ir.runtime.IrNetworkResolver

/**
 * Multiplatform native bridge into the cross-platform Rust `Limi-IR` engine:
 * - Android & JVM Desktop: `liblimi_ir_jni` via JNI
 * - iOS (`iosArm64`, `iosSimulatorArm64`, `iosX64`): `liblimi_ir_ffi.a` via Kotlin/Native `cinterop`
 */
internal expect object PlatformIrBridge {
    val ioDispatcher: CoroutineDispatcher

    fun version(): Int

    fun nextRevision(): Long

    fun createEngine(): Long

    fun createEngineFromBundle(bundleJson: String): Long

    fun destroyEngine(handle: Long)

    /**
     * Registers an ad-hoc owned native handle for GC cleanup if a caller omits [AutoCloseable.close].
     * Callers MUST retain the returned opaque guard object for the lifetime of [owner] (required on
     * Kotlin/Native where `createCleaner` tracks reachability of the returned `Cleaner` instance).
     */
    fun trackOwnedHandle(owner: Any, handle: Long): Any?

    fun updateSources(handle: Long, inputsJson: String): Boolean

    fun cleanUrlSync(
        handle: Long,
        url: String,
        activeMask: Int,
        overridesJson: String,
        conflictPolicyCode: Int,
        collectTrace: Boolean,
    ): String

    fun cleanUrlWithNetwork(
        handle: Long,
        url: String,
        activeMask: Int,
        overridesJson: String,
        conflictPolicyCode: Int,
        collectTrace: Boolean,
        networkResolver: IrNetworkResolver?,
    ): String

    fun listGroups(handle: Long, sourceId: String): String

    fun exportBundle(handle: Long): String

    fun compileSource(sourceId: String, rawPayload: String): String

    fun linkModules(modulesJson: String): String
}

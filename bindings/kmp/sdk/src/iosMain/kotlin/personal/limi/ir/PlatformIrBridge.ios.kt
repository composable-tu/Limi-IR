@file:OptIn(ExperimentalForeignApi::class)

package personal.limi.ir

import kotlin.experimental.ExperimentalNativeApi
import kotlin.native.ref.createCleaner
import kotlinx.cinterop.ByteVar
import kotlinx.cinterop.COpaquePointer
import kotlinx.cinterop.CPointer
import kotlinx.cinterop.ExperimentalForeignApi
import kotlinx.cinterop.StableRef
import kotlinx.cinterop.asStableRef
import kotlinx.cinterop.staticCFunction
import kotlinx.cinterop.toKString
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.IO
import kotlinx.coroutines.runBlocking
import personal.limi.ir.cinterop.LIMI_IR_ERR_STALE_REVISION
import personal.limi.ir.cinterop.LIMI_IR_OK
import personal.limi.ir.cinterop.LimiIrEngineHandle
import personal.limi.ir.cinterop.limi_ir_compile_source
import personal.limi.ir.cinterop.limi_ir_engine_clean_url_sync
import personal.limi.ir.cinterop.limi_ir_engine_clean_url_with_network
import personal.limi.ir.cinterop.limi_ir_engine_export_bundle
import personal.limi.ir.cinterop.limi_ir_engine_free
import personal.limi.ir.cinterop.limi_ir_engine_list_groups
import personal.limi.ir.cinterop.limi_ir_engine_new
import personal.limi.ir.cinterop.limi_ir_engine_new_from_bundle
import personal.limi.ir.cinterop.limi_ir_engine_update_sources
import personal.limi.ir.cinterop.limi_ir_last_error
import personal.limi.ir.cinterop.limi_ir_link_modules
import personal.limi.ir.cinterop.limi_ir_string_free
import personal.limi.ir.cinterop.limi_ir_version
import personal.limi.ir.model.IrCleanResult
import personal.limi.ir.model.limiIrJson
import personal.limi.ir.runtime.IrNetworkResolver
import platform.Foundation.NSLock
import platform.posix.free
import platform.posix.strdup

private class IosNetworkContext(
    val resolver: IrNetworkResolver,
    val errors: MutableList<String> = mutableListOf(),
)

private fun iosFetchRedirectCallback(
    urlPtr: CPointer<ByteVar>?,
    userData: COpaquePointer?,
): CPointer<ByteVar>? {
    val url = urlPtr?.toKString() ?: return null
    val ctx = userData?.asStableRef<IosNetworkContext>()?.get() ?: return null
    val result =
        try {
            runBlocking { ctx.resolver.fetchRedirectLocation(url) }
        } catch (t: Throwable) {
            ctx.errors.add("fetchRedirectLocation($url): $t")
            null
        }
    return if (result != null) strdup(result) else null
}

private fun iosFetchBodyCallback(
    urlPtr: CPointer<ByteVar>?,
    userData: COpaquePointer?,
): CPointer<ByteVar>? {
    val url = urlPtr?.toKString() ?: return null
    val ctx = userData?.asStableRef<IosNetworkContext>()?.get() ?: return null
    val result =
        try {
            runBlocking { ctx.resolver.fetchBodyText(url) }
        } catch (t: Throwable) {
            ctx.errors.add("fetchBodyText($url): $t")
            null
        }
    return if (result != null) strdup(result) else null
}

private fun iosFreeCallbackString(
    ptr: CPointer<ByteVar>?,
    @Suppress("UNUSED_PARAMETER") userData: COpaquePointer?,
) {
    if (ptr != null) {
        free(ptr)
    }
}

private fun destroyIosHandle(handle: Long) {
    PlatformIrBridge.destroyEngine(handle)
}

internal actual object PlatformIrBridge {
    actual val ioDispatcher: CoroutineDispatcher = Dispatchers.IO

    private class RefCountedHandle(
        val ptr: CPointer<LimiIrEngineHandle>,
        var activeCalls: Int = 0,
        var destroyRequested: Boolean = false,
    )

    private val lock = NSLock()
    private var revisionSeq = 0L
    private var nextHandleId = 1L
    private val handles = mutableMapOf<Long, RefCountedHandle>()

    private inline fun <T> withLock(block: () -> T): T {
        lock.lock()
        return try {
            block()
        } finally {
            lock.unlock()
        }
    }

    private fun registerHandle(ptr: CPointer<LimiIrEngineHandle>): Long =
        withLock {
            val id = nextHandleId++
            handles[id] = RefCountedHandle(ptr)
            id
        }

    private inline fun <T> withEngine(handle: Long, block: (CPointer<LimiIrEngineHandle>) -> T): T {
        val entry =
            withLock {
                val found = handles[handle]
                if (found != null && !found.destroyRequested) {
                    found.activeCalls++
                    found
                } else {
                    null
                }
            } ?: error("Invalid or closed LimiIrEngine handle ($handle)")

        return try {
            block(entry.ptr)
        } finally {
            val ptrToFree =
                withLock {
                    entry.activeCalls--
                    if (entry.destroyRequested && entry.activeCalls == 0) entry.ptr else null
                }
            if (ptrToFree != null) {
                limi_ir_engine_free(ptrToFree)
            }
        }
    }

    private fun lastError(): String? = limi_ir_last_error()?.toKString()

    private fun takeCString(ptr: CPointer<ByteVar>?, opName: String): String {
        if (ptr == null) {
            val detail = lastError() ?: "Native LimiIrEngine returned null for $opName"
            throw IllegalArgumentException(detail)
        }
        return try {
            ptr.toKString()
        } finally {
            limi_ir_string_free(ptr)
        }
    }

    actual fun version(): Int = limi_ir_version().toInt()

    actual fun nextRevision(): Long = withLock { ++revisionSeq }

    actual fun createEngine(): Long {
        val ptr =
            limi_ir_engine_new()
                ?: error(lastError() ?: "Failed to allocate native LimiIrEngine handle")
        return registerHandle(ptr)
    }

    actual fun createEngineFromBundle(bundleJson: String): Long {
        val ptr =
            limi_ir_engine_new_from_bundle(bundleJson)
                ?: throw IllegalArgumentException(
                    lastError() ?: "Failed to allocate native LimiIrEngine from bundle JSON",
                )
        return registerHandle(ptr)
    }

    actual fun destroyEngine(handle: Long) {
        if (handle <= 0L) return
        val ptrToFree =
            withLock {
                val entry = handles.remove(handle) ?: return@withLock null
                entry.destroyRequested = true
                if (entry.activeCalls == 0) entry.ptr else null
            }
        if (ptrToFree != null) {
            limi_ir_engine_free(ptrToFree)
        }
    }

    @OptIn(ExperimentalNativeApi::class)
    actual fun trackOwnedHandle(owner: Any, handle: Long): Any? {
        if (handle <= 0L) return null
        return createCleaner(handle, ::destroyIosHandle)
    }

    actual fun updateSources(handle: Long, inputsJson: String): Boolean {
        val rc = withEngine(handle) { ptr -> limi_ir_engine_update_sources(ptr, inputsJson) }
        return when (rc) {
            LIMI_IR_OK -> true
            LIMI_IR_ERR_STALE_REVISION -> false
            else -> throw IllegalArgumentException(lastError() ?: "updateSources failed (code=$rc)")
        }
    }

    actual fun cleanUrlSync(
        handle: Long,
        url: String,
        activeMask: Int,
        overridesJson: String,
        conflictPolicyCode: Int,
        collectTrace: Boolean,
    ): String =
        withEngine(handle) { ptr ->
            val raw =
                limi_ir_engine_clean_url_sync(
                    handle = ptr,
                    url = url,
                    active_mask = activeMask.toUInt(),
                    overrides_json = overridesJson.ifEmpty { null },
                    conflict_policy = conflictPolicyCode.toUInt(),
                    collect_trace = collectTrace,
                )
            takeCString(raw, "cleanUrlSync(handle=$handle)")
        }

    actual fun cleanUrlWithNetwork(
        handle: Long,
        url: String,
        activeMask: Int,
        overridesJson: String,
        conflictPolicyCode: Int,
        collectTrace: Boolean,
        networkResolver: IrNetworkResolver?,
    ): String {
        if (networkResolver == null) {
            return cleanUrlSync(
                handle,
                url,
                activeMask,
                overridesJson,
                conflictPolicyCode,
                collectTrace,
            )
        }

        val ctx = IosNetworkContext(networkResolver)
        val stableRef = StableRef.create(ctx)
        val json =
            try {
                withEngine(handle) { ptr ->
                    val raw =
                        limi_ir_engine_clean_url_with_network(
                            handle = ptr,
                            url = url,
                            active_mask = activeMask.toUInt(),
                            overrides_json = overridesJson.ifEmpty { null },
                            conflict_policy = conflictPolicyCode.toUInt(),
                            collect_trace = collectTrace,
                            fetch_redirect_cb = staticCFunction(::iosFetchRedirectCallback),
                            fetch_body_cb = staticCFunction(::iosFetchBodyCallback),
                            free_cb = staticCFunction(::iosFreeCallbackString),
                            user_data = stableRef.asCPointer(),
                        )
                    takeCString(raw, "cleanUrlWithNetwork(handle=$handle)")
                }
            } finally {
                stableRef.dispose()
            }

        if (ctx.errors.isEmpty()) return json
        val parsed = limiIrJson.decodeFromString<IrCleanResult>(json)
        return limiIrJson.encodeToString(
            parsed.copy(callbackErrors = parsed.callbackErrors + ctx.errors),
        )
    }

    actual fun listGroups(handle: Long, sourceId: String): String =
        withEngine(handle) { ptr ->
            takeCString(limi_ir_engine_list_groups(ptr, sourceId), "listGroups(handle=$handle)")
        }

    actual fun exportBundle(handle: Long): String =
        withEngine(handle) { ptr ->
            takeCString(limi_ir_engine_export_bundle(ptr), "exportBundle(handle=$handle)")
        }

    actual fun compileSource(sourceId: String, rawPayload: String): String =
        takeCString(
            limi_ir_compile_source(sourceId, rawPayload),
            "compileSource(sourceId=$sourceId)",
        )

    actual fun linkModules(modulesJson: String): String =
        takeCString(limi_ir_link_modules(modulesJson), "linkModules")
}

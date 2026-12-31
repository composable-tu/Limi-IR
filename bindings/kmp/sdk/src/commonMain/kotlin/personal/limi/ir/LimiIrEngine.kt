package personal.limi.ir

import kotlin.concurrent.Volatile
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import personal.limi.ir.model.IrBundle
import personal.limi.ir.model.IrModule
import personal.limi.ir.model.IrRuleGroupInfo
import personal.limi.ir.model.IrSource
import personal.limi.ir.model.RuleOverrides
import personal.limi.ir.model.limiIrJson
import personal.limi.ir.runtime.LimiIrRuntime

/** Snapshot of all persisted upstream rule payloads compiled on-device into Rust Limi IR. */
@Serializable
data class IrSourceInputs(
    val revision: Long = 0L,
    val firefoxJson: String = "",
    val firefoxStripList: Set<String> = emptySet(),
    val firefoxAllowList: Set<String> = emptySet(),
    val firefoxLastModified: Long = 0L,
    val braveCleanUrlsRaw: String = "",
    val braveDebounceRaw: String = "",
    val braveQueryFilterRaw: String = "",
    val clearUrlsRaw: String = "",
    val untrackerRaw: String = "",
)

private class SingleEntryDecodeCache<V>(
    private val emptyValue: V,
    private val decodeFn: (String) -> V,
) {
    @Volatile private var cached: Pair<String, V>? = null

    fun decode(raw: String): V {
        if (raw.isBlank()) return emptyValue
        val snapshot = cached
        if (snapshot != null && snapshot.first == raw) return snapshot.second
        val parsed = runCatching { decodeFn(raw) }.getOrDefault(emptyValue)
        cached = raw to parsed
        return parsed
    }
}

/**
 * Multiplatform on-device Limi IR compilation & caching façade backed by the Rust `Limi-IR` library
 * across Android, JVM Desktop, and iOS.
 *
 * Rust handles all source compilation, cross-source deduplication, host inverted indexing, and
 * per-source incremental module caching. Switching rule toggles or per-group [RuleOverrides] never
 * triggers recompilation.
 */
object LimiIrEngine {

    private val sharedHandle: Long by lazy { PlatformIrBridge.createEngine() }

    private val clearUrlsGroupsCache =
        SingleEntryDecodeCache<List<IrRuleGroupInfo>>(emptyList()) { raw ->
            compileSource(IrSource.CLEAR_URLS, raw).groups
        }

    private val untrackerGroupsCache =
        SingleEntryDecodeCache<List<IrRuleGroupInfo>>(emptyList()) { raw ->
            compileSource(IrSource.UNTRACKER, raw).groups
        }

    @Volatile private var cachedRuntime: Pair<IrSourceInputs, LimiIrRuntime>? = null

    /** Returns the native Rust Limi IR wire schema version. */
    fun nativeVersion(): Int = PlatformIrBridge.version()

    /** Compiles a single upstream source payload into a declarative [IrModule] via Rust. */
    fun compileSource(source: IrSource, rawPayload: String = ""): IrModule {
        val json = PlatformIrBridge.compileSource(source.id, rawPayload)
        return limiIrJson.decodeFromString(json)
    }

    /** Links a list of declarative [IrModule]s into a deduplicated [IrBundle] via Rust. */
    fun linkModules(modules: List<IrModule>): IrBundle {
        val modulesJson = limiIrJson.encodeToString(ListSerializer(IrModule.serializer()), modules)
        val bundleJson = PlatformIrBridge.linkModules(modulesJson)
        return limiIrJson.decodeFromString(bundleJson)
    }

    /**
     * Compiles and links a full [IrSourceInputs] snapshot into an [IrBundle] without mutating
     * shared engine state.
     */
    fun compileBundle(inputs: IrSourceInputs): IrBundle {
        val handle = PlatformIrBridge.createEngine()
        return try {
            val payload = limiIrJson.encodeToString(inputs.copy(revision = 0L))
            PlatformIrBridge.updateSources(handle, payload)
            limiIrJson.decodeFromString(PlatformIrBridge.exportBundle(handle))
        } finally {
            PlatformIrBridge.destroyEngine(handle)
        }
    }

    /**
     * Returns a cached [LimiIrRuntime] for [inputs], incrementally updating the underlying Rust
     * engine only when [inputs] changes.
     */
    fun getRuntime(inputs: IrSourceInputs): LimiIrRuntime {
        val normalized = inputs.copy(revision = 0L)
        val snapshot = cachedRuntime
        if (snapshot != null && snapshot.first == normalized) return snapshot.second

        val rev = PlatformIrBridge.nextRevision()
        val payload = limiIrJson.encodeToString(normalized.copy(revision = rev))
        val applied = PlatformIrBridge.updateSources(sharedHandle, payload)
        val runtime = LimiIrRuntime(handle = sharedHandle, ownsHandle = false)
        if (applied) {
            cachedRuntime = normalized to runtime
        }
        return runtime
    }

    /** Lists native ClearURLs rule groups parsed from [clearUrlsRaw] with single-entry caching. */
    fun clearUrlsGroups(clearUrlsRaw: String): List<IrRuleGroupInfo> =
        clearUrlsGroupsCache.decode(clearUrlsRaw)

    /** Lists native Untracker rule groups parsed from [untrackerRaw] with single-entry caching. */
    fun untrackerGroups(untrackerRaw: String): List<IrRuleGroupInfo> =
        untrackerGroupsCache.decode(untrackerRaw)

    /** Decodes persisted [RuleOverrides] JSON, safely returning defaults on blank/malformed input. */
    fun decodeRuleOverrides(raw: String): RuleOverrides {
        if (raw.isBlank()) return RuleOverrides()
        return runCatching { limiIrJson.decodeFromString<RuleOverrides>(raw) }
            .getOrDefault(RuleOverrides())
    }

    /** Encodes [RuleOverrides] into canonical JSON for persistence. */
    fun encodeRuleOverrides(overrides: RuleOverrides): String = limiIrJson.encodeToString(overrides)
}

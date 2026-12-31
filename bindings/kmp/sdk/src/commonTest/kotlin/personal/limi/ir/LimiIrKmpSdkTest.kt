package personal.limi.ir

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest
import personal.limi.ir.model.IrConflictPolicy
import personal.limi.ir.model.IrSource
import personal.limi.ir.model.LIMI_IR_VERSION
import personal.limi.ir.model.RuleOverrides
import personal.limi.ir.runtime.IrNetworkResolver
import personal.limi.ir.runtime.LimiIrRuntime

class LimiIrKmpSdkTest {

    @Test
    fun versionAndBuiltinUtmCleaning() {
        assertEquals(LIMI_IR_VERSION, LimiIrEngine.nativeVersion())

        val runtime = LimiIrEngine.getRuntime(IrSourceInputs())
        val result =
            runtime.cleanUrlSync(
                urlString = "https://example.com/post?utm_source=x&utm_medium=y&id=42",
                activeMask = IrSource.UTM.mask,
                collectTrace = true,
            )
        assertEquals("https://example.com/post?id=42", result.cleanedUrl)
        assertTrue(result.changed)
        assertTrue(result.traces.isNotEmpty())
    }

    @Test
    fun compileLinkAndStandaloneOwnedRuntimeLifecycle() {
        val utm = LimiIrEngine.compileSource(IrSource.UTM)
        val utmEnhanced = LimiIrEngine.compileSource(IrSource.UTM_ENHANCED)
        val bundle = LimiIrEngine.linkModules(listOf(utm, utmEnhanced))
        assertEquals(LIMI_IR_VERSION, bundle.irVersion)
        assertTrue(bundle.rules.isNotEmpty())

        LimiIrRuntime(bundle).use { runtime ->
            val cleaned =
                runtime.cleanUrlSync(
                    urlString = "https://example.org/?utm_custom_track=1&keep=yes",
                    activeMask = IrSource.UTM_ENHANCED.mask,
                )
            assertEquals("https://example.org/?keep=yes", cleaned.cleanedUrl)
            assertTrue(cleaned.changed)
        }
    }

    @Test
    fun conflictPolicyPerSourceExactVsExemptionWins() {
        val inputs =
            IrSourceInputs(
                firefoxStripList = setOf("fbclid"),
                firefoxAllowList = setOf("exempt.example"),
                braveCleanUrlsRaw = """[{"include":["*://*/*"],"params":["fbclid"]}]""",
            )
        val bundle = LimiIrEngine.compileBundle(inputs)
        val mask = IrSource.FIREFOX.mask or IrSource.BRAVE_CLEAN_URLS.mask

        LimiIrRuntime(bundle).use { runtime ->
            val perSource =
                runtime.cleanUrlSync(
                    urlString = "https://exempt.example/a?fbclid=123&ok=1",
                    activeMask = mask,
                    conflictPolicy = IrConflictPolicy.PER_SOURCE_EXACT,
                )
            assertEquals("https://exempt.example/a?ok=1", perSource.cleanedUrl)

            val exemptionWins =
                runtime.cleanUrlSync(
                    urlString = "https://exempt.example/a?fbclid=123&ok=1",
                    activeMask = mask,
                    conflictPolicy = IrConflictPolicy.EXEMPTION_WINS,
                )
            assertEquals("https://exempt.example/a?fbclid=123&ok=1", exemptionWins.cleanedUrl)
            assertFalse(exemptionWins.changed)
        }
    }

    @Test
    fun clearUrlsGroupListingAndRuleOverrides() {
        val clearUrlsPayload =
            """
            {
              "providers": {
                "shop": {
                  "urlPattern": "^https?:\\/\\/(?:[a-z0-9-]+\\.)*?shop\\.example",
                  "rules": ["ref_id", "track"]
                }
              }
            }
            """.trimIndent()

        val groups = LimiIrEngine.clearUrlsGroups(clearUrlsPayload)
        assertEquals(1, groups.size)
        assertEquals("clear_urls:shop", groups.first().fullKey)

        val runtime = LimiIrEngine.getRuntime(IrSourceInputs(clearUrlsRaw = clearUrlsPayload))
        val url = "https://www.shop.example/item?ref_id=99&sku=42"

        val stripped = runtime.cleanUrlSync(url, IrSource.CLEAR_URLS.mask)
        assertEquals("https://www.shop.example/item?sku=42", stripped.cleanedUrl)

        val disabled =
            RuleOverrides().withGroupEnabled("clear_urls", "shop", defaultEnabled = true, enabled = false)
        val encoded = LimiIrEngine.encodeRuleOverrides(disabled)
        assertEquals(disabled, LimiIrEngine.decodeRuleOverrides(encoded))

        val preserved = runtime.cleanUrlSync(url, IrSource.CLEAR_URLS.mask, overrides = disabled)
        assertEquals(url, preserved.cleanedUrl)
        assertFalse(preserved.changed)
    }

    @Test
    fun networkShortLinkExpansionAndCallbackErrorCapture() = runTest {
        val untrackerSnippet =
            """
            Rule(
                id = "b23-test",
                name = "Bilibili Short",
                script = ${"\"\"\""}
                if (${'$'}.matches(url, '^b23\\.tv${'$'}')) {
                    return ${'$'}.fetch(url, { redirect: 'manual' }).headers.get('location') || url;
                }
                return url;
                ${"\"\"\""}
            )
            """.trimIndent()

        val bundle =
            LimiIrEngine.compileBundle(IrSourceInputs(untrackerRaw = untrackerSnippet))
        val mask = IrSource.UTM.mask or IrSource.UNTRACKER.mask

        LimiIrRuntime(bundle).use { runtime ->
            val okResolver =
                object : IrNetworkResolver {
                    override suspend fun fetchRedirectLocation(url: String): String? =
                        if (url == "https://b23.tv/abc") {
                            "https://www.bilibili.com/video/BV1xx?utm_source=share&t=30"
                        } else {
                            null
                        }

                    override suspend fun fetchBodyText(url: String): String? = null
                }

            val expanded =
                runtime.cleanUrl(
                    urlString = "https://b23.tv/abc",
                    activeMask = mask,
                    networkResolver = okResolver,
                )
            assertEquals("https://www.bilibili.com/video/BV1xx?t=30", expanded.cleanedUrl)
            assertTrue(expanded.changed)
            assertTrue(expanded.callbackErrors.isEmpty())

            val failingResolver =
                object : IrNetworkResolver {
                    override suspend fun fetchRedirectLocation(url: String): String? {
                        throw RuntimeException("simulated-network-error")
                    }

                    override suspend fun fetchBodyText(url: String): String? = null
                }

            val failed =
                runtime.cleanUrl(
                    urlString = "https://b23.tv/fail",
                    activeMask = mask,
                    networkResolver = failingResolver,
                )
            assertEquals("https://b23.tv/fail", failed.cleanedUrl)
            assertTrue(failed.callbackErrors.any { "simulated-network-error" in it })
        }
    }

    @Test
    fun corruptedInputsAndBlankOverridesHandledSafely() {
        assertEquals(RuleOverrides(), LimiIrEngine.decodeRuleOverrides(""))
        assertEquals(RuleOverrides(), LimiIrEngine.decodeRuleOverrides("{broken"))
        assertTrue(LimiIrEngine.clearUrlsGroups("{broken").isEmpty())
        assertTrue(LimiIrEngine.untrackerGroups("<html>502</html>").isEmpty())
    }

    @Test
    fun braveSourcesIncrementalCacheAndSchemelessPreservation() {
        val braveDebounce =
            """[{"include":["*://redirect.example/*"],"action":"redirect","param":"dest"}]"""
        val braveQueryFilter =
            """[{"include":["*://*/*"],"params":["gclid","yclid"]}]"""

        val inputs =
            IrSourceInputs(
                braveDebounceRaw = braveDebounce,
                braveQueryFilterRaw = braveQueryFilter,
            )
        val r1 = LimiIrEngine.getRuntime(inputs)
        val r2 = LimiIrEngine.getRuntime(inputs)
        assertTrue(r1 === r2, "identical IrSourceInputs must hit runtime cache")

        val mask = IrSource.BRAVE_DEBOUNCE.mask or IrSource.BRAVE_QUERY_FILTER.mask
        val unwrapped =
            r1.cleanUrlSync(
                "https://redirect.example/go?dest=https%3A%2F%2Ftarget.example%2Fp%3Fgclid%3D9%26ok%3D1",
                mask,
            )
        assertEquals("https://target.example/p?ok=1", unwrapped.cleanedUrl)
        assertTrue(unwrapped.changed)

        val schemeless = r1.cleanUrlSync("example.com/a?gclid=1&keep=2", mask)
        assertEquals("example.com/a?keep=2", schemeless.cleanedUrl)
        assertTrue(schemeless.changed)
    }

    @Test
    fun networkResolverBlocksPrivateTargetsViaRustSsrfGuard() = runTest {
        val untrackerSnippet =
            """
            Rule(
                id = "ssrf-test",
                name = "SSRF Short",
                script = ${"\"\"\""}
                if (${'$'}.matches(url, '^127\\.0\\.0\\.1${'$'}')) {
                    return ${'$'}.fetch(url, { redirect: 'manual' }).headers.get('location') || url;
                }
                return url;
                ${"\"\"\""}
            )
            """.trimIndent()
        val bundle = LimiIrEngine.compileBundle(IrSourceInputs(untrackerRaw = untrackerSnippet))
        var invoked = false
        val resolver =
            object : IrNetworkResolver {
                override suspend fun fetchRedirectLocation(url: String): String? {
                    invoked = true
                    return "https://should-not-run.example/"
                }

                override suspend fun fetchBodyText(url: String): String? = null
            }

        LimiIrRuntime(bundle).use { runtime ->
            val res =
                runtime.cleanUrl(
                    urlString = "http://127.0.0.1/secret",
                    activeMask = IrSource.UNTRACKER.mask,
                    networkResolver = resolver,
                )
            assertEquals("http://127.0.0.1/secret", res.cleanedUrl)
            assertFalse(invoked, "Rust SSRF guard must block private/loopback network callbacks")
        }
    }
}

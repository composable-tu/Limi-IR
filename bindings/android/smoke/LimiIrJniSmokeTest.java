import personal.limi.ir.LimiIrNativeBridge;
import personal.limi.ir.LimiIrNativeNetworkCallback;

/** End-to-end JVM JNI smoke test executed during CI and Maven packaging. */
public final class LimiIrJniSmokeTest {
  private static void check(boolean cond, String message) {
    if (!cond) {
      throw new AssertionError("Smoke test failed: " + message);
    }
  }

  public static void main(String[] args) {
    int version = LimiIrNativeBridge.nativeVersion();
    check(version == 1, "expected IR version 1, got " + version);

    long handle = LimiIrNativeBridge.nativeCreateEngine();
    check(handle > 0, "expected positive engine handle, got " + handle);

    // 1. Built-in UTM cleaning
    String utmJson =
        LimiIrNativeBridge.nativeCleanUrlSync(
            handle, "https://example.com/?utm_source=x&id=42", 1, "", 0, true);
    check(utmJson != null && utmJson.contains("https://example.com/?id=42"), "UTM clean: " + utmJson);
    check(utmJson.contains("\"changed\":true"), "expected changed=true: " + utmJson);

    // 2. Malformed overrides JSON must throw IllegalArgumentException (never silently fallback)
    boolean threw = false;
    try {
      LimiIrNativeBridge.nativeCleanUrlSync(
          handle, "https://example.com/?utm_source=x", 1, "{not valid json", 0, false);
    } catch (IllegalArgumentException expected) {
      threw = true;
    }
    check(threw, "expected IllegalArgumentException on malformed overridesJson");

    // 3. Revision monotonicity: revision 2 applies, stale revision 1 is rejected
    String untrackerSample =
        "Rule(id = \"b23-test\", name = \"Bilibili Short\", script = \"\"\"\n"
            + "if ($.matches(url, '^b23\\\\.tv$')) {\n"
            + "  return $.fetch(url, { redirect: 'manual' }).headers.get('location') || url;\n"
            + "}\n"
            + "return url;\n"
            + "\"\"\")";
    String rev2Json =
        "{\"revision\":2,\"firefoxStripList\":[\"fbclid\"],\"untrackerRaw\":"
            + jsonQuote(untrackerSample)
            + "}";
    check(LimiIrNativeBridge.nativeUpdateSources(handle, rev2Json), "revision 2 should succeed");

    String staleRev1Json = "{\"revision\":1,\"firefoxStripList\":[\"stale_only\"]}";
    check(
        !LimiIrNativeBridge.nativeUpdateSources(handle, staleRev1Json),
        "stale revision 1 must be rejected");

    String ffCleaned =
        LimiIrNativeBridge.nativeCleanUrlSync(
            handle, "https://example.com/?fbclid=abc&stale_only=1", 4, "", 0, false);
    check(
        ffCleaned != null && ffCleaned.contains("https://example.com/?stale_only=1"),
        "revision 2 rules should remain active: " + ffCleaned);

    // 4. Groups listing & bundle export
    String groupsJson = LimiIrNativeBridge.nativeListGroups(handle, "untracker");
    check(groupsJson != null && groupsJson.contains("b23-test"), "groups: " + groupsJson);
    String bundleJson = LimiIrNativeBridge.nativeExportBundle(handle);
    check(bundleJson != null && bundleJson.contains("\"irVersion\":1"), "bundle: " + bundleJson);

    // 5. Network callback success
    String netCleaned =
        LimiIrNativeBridge.nativeCleanUrlWithNetwork(
            handle,
            "https://b23.tv/abc",
            1 | 128,
            "",
            0,
            true,
            new LimiIrNativeNetworkCallback() {
              @Override
              public String fetchRedirectLocation(String url) {
                return "https://www.bilibili.com/video/BV1xx?utm_source=share";
              }

              @Override
              public String fetchBodyText(String url) {
                return null;
              }
            });
    check(
        netCleaned != null && netCleaned.contains("https://www.bilibili.com/video/BV1xx"),
        "network clean: " + netCleaned);

    // 6. Network callback exception is captured in callbackErrors
    String netErrJson =
        LimiIrNativeBridge.nativeCleanUrlWithNetwork(
            handle,
            "https://b23.tv/fail",
            128,
            "",
            0,
            false,
            new LimiIrNativeNetworkCallback() {
              @Override
              public String fetchRedirectLocation(String url) {
                throw new RuntimeException("simulated-timeout");
              }

              @Override
              public String fetchBodyText(String url) {
                return null;
              }
            });
    check(
        netErrJson != null
            && netErrJson.contains("\"callbackErrors\"")
            && netErrJson.contains("simulated-timeout"),
        "expected callbackErrors diagnostic: " + netErrJson);

    // 7. Stateless compile + link + fromBundle round-trip
    String compiledMod = LimiIrNativeBridge.nativeCompileSource("utm", "");
    check(compiledMod != null && compiledMod.contains("\"source\":\"utm\""), "compileSource: " + compiledMod);
    String linkedBundle = LimiIrNativeBridge.nativeLinkModules("[" + compiledMod + "]");
    check(linkedBundle != null && linkedBundle.contains("\"irVersion\":1"), "linkModules: " + linkedBundle);
    long bundleHandle = LimiIrNativeBridge.nativeCreateEngineFromBundle(linkedBundle);
    check(bundleHandle > 0, "expected positive bundle handle");
    String fromBundleClean =
        LimiIrNativeBridge.nativeCleanUrlSync(
            bundleHandle, "https://example.com/?utm_medium=email&k=1", 1, "", 0, false);
    check(
        fromBundleClean != null && fromBundleClean.contains("https://example.com/?k=1"),
        "fromBundle clean: " + fromBundleClean);
    LimiIrNativeBridge.nativeDestroyEngine(bundleHandle);

    // 8. Double-destroy and stale-handle safety
    LimiIrNativeBridge.nativeDestroyEngine(handle);
    LimiIrNativeBridge.nativeDestroyEngine(handle);
    check(
        LimiIrNativeBridge.nativeCleanUrlSync(handle, "https://example.com/", 1, "", 0, false)
            == null,
        "stale handle must return null safely");

    System.out.println("LimiIrJniSmokeTest PASSED (all 8 checks verified against Rust JNI)");
  }

  private static String jsonQuote(String raw) {
    StringBuilder sb = new StringBuilder(raw.length() + 16);
    sb.append('"');
    for (int i = 0; i < raw.length(); i++) {
      char c = raw.charAt(i);
      if (c == '\\') sb.append("\\\\");
      else if (c == '"') sb.append("\\\"");
      else if (c == '\n') sb.append("\\n");
      else if (c == '\r') sb.append("\\r");
      else if (c == '\t') sb.append("\\t");
      else sb.append(c);
    }
    sb.append('"');
    return sb.toString();
  }
}

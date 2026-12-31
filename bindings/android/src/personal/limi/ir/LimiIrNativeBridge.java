package personal.limi.ir;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.Locale;

/**
 * JNI bridge for the Rust {@code limi-ir-jni} native library ({@code liblimi_ir_jni}).
 *
 * <p>Native library loading order:
 * <ol>
 *   <li>Explicit path configured via system property {@code limi.ir.native.lib}.</li>
 *   <li>Classpath-bundled host binary under {@code /native/<os>-<arch>/liblimi_ir_jni.<ext>}
 *       (provided by {@code personal.limi:limi-ir-host} for Gradle/JVM host tests).</li>
 *   <li>Standard {@link System#loadLibrary(String)} lookup for {@code "limi_ir_jni"} (used on
 *       Android ART via {@code personal.limi:limi-ir-android}'s {@code jni/<abi>/} directory).</li>
 * </ol>
 */
public final class LimiIrNativeBridge {
  private static final String LIB_BASE_NAME = "limi_ir_jni";
  private static final String NATIVE_LIB_PROPERTY = "limi.ir.native.lib";
  private static volatile boolean loaded = false;

  static {
    ensureLoaded();
  }

  private LimiIrNativeBridge() {}

  /** Ensures {@code liblimi_ir_jni} is loaded into the current JVM/ART process. */
  public static void ensureLoaded() {
    if (loaded) {
      return;
    }
    synchronized (LimiIrNativeBridge.class) {
      if (loaded) {
        return;
      }
      String explicitPath = System.getProperty(NATIVE_LIB_PROPERTY);
      if (explicitPath != null && !explicitPath.trim().isEmpty()) {
        System.load(explicitPath.trim());
        loaded = true;
        return;
      }

      if (tryLoadFromClasspath()) {
        loaded = true;
        return;
      }

      System.loadLibrary(LIB_BASE_NAME);
      loaded = true;
    }
  }

  private static boolean tryLoadFromClasspath() {
    String os = detectHostOs();
    String arch = detectHostArch();
    if (os == null || arch == null) {
      return false;
    }
    String ext = "darwin".equals(os) ? "dylib" : "so";
    String resourcePath = "/native/" + os + "-" + arch + "/lib" + LIB_BASE_NAME + "." + ext;
    InputStream stream = LimiIrNativeBridge.class.getResourceAsStream(resourcePath);
    if (stream == null) {
      return false;
    }
    try (InputStream in = stream) {
      File tempFile = File.createTempFile("lib" + LIB_BASE_NAME + "-", "." + ext);
      tempFile.deleteOnExit();
      try (FileOutputStream out = new FileOutputStream(tempFile)) {
        byte[] buf = new byte[16 * 1024];
        int read;
        while ((read = in.read(buf)) != -1) {
          out.write(buf, 0, read);
        }
      }
      System.load(tempFile.getAbsolutePath());
      return true;
    } catch (IOException e) {
      throw new UnsatisfiedLinkError(
          "Failed to extract native library from classpath resource " + resourcePath + ": " + e);
    }
  }

  private static String detectHostOs() {
    String vmName = System.getProperty("java.vm.name", "").toLowerCase(Locale.ROOT);
    String runtimeName = System.getProperty("java.runtime.name", "").toLowerCase(Locale.ROOT);
    if (vmName.contains("dalvik") || runtimeName.contains("android")) {
      return null;
    }
    String osName = System.getProperty("os.name", "").toLowerCase(Locale.ROOT);
    if (osName.contains("mac") || osName.contains("darwin")) {
      return "darwin";
    }
    if (osName.contains("linux")) {
      return "linux";
    }
    return null;
  }

  private static String detectHostArch() {
    String arch = System.getProperty("os.arch", "").toLowerCase(Locale.ROOT);
    if ("aarch64".equals(arch) || "arm64".equals(arch)) {
      return "aarch64";
    }
    if ("x86_64".equals(arch) || "amd64".equals(arch)) {
      return "x86_64";
    }
    return null;
  }

  /** Returns the Limi IR wire schema version (currently {@code 1}). */
  public static native int nativeVersion();

  /** Creates a thread-safe engine preloaded with built-in UTM rules and returns its opaque ID. */
  public static native long nativeCreateEngine();

  /** Creates a thread-safe engine directly backed by a JSON-encoded {@code IrBundle}. */
  public static native long nativeCreateEngineFromBundle(String bundleJson);

  /** Destroys an engine handle. Safe to call on zero, stale, or already-destroyed handles. */
  public static native void nativeDestroyEngine(long handle);

  /**
   * Incrementally compiles and links upstream rule payloads encoded as {@code IrSourceInputs} JSON.
   * Returns {@code false} if the handle is invalid or the snapshot revision is older than the
   * currently applied revision.
   */
  public static native boolean nativeUpdateSources(long handle, String inputsJson);

  /**
   * Cleans {@code url} synchronously using local rules and returns JSON-encoded
   * {@code IrCleanResult}. Throws {@link IllegalArgumentException} on malformed non-empty
   * {@code overridesJson} or oversized inputs.
   */
  public static native String nativeCleanUrlSync(
      long handle,
      String url,
      int activeMask,
      String overridesJson,
      int conflictPolicy,
      boolean collectTrace);

  /**
   * Cleans {@code url} using local rules plus optional host HTTP callbacks for short-link
   * expansion, returning JSON-encoded {@code IrCleanResult}. Callback exceptions are reported in
   * {@code callbackErrors}.
   */
  public static native String nativeCleanUrlWithNetwork(
      long handle,
      String url,
      int activeMask,
      String overridesJson,
      int conflictPolicy,
      boolean collectTrace,
      LimiIrNativeNetworkCallback callback);

  /** Lists native rule groups as a JSON array of {@code IrRuleGroupInfo} for {@code sourceId}. */
  public static native String nativeListGroups(long handle, String sourceId);

  /** Exports the linked declarative {@code IrBundle} as JSON. */
  public static native String nativeExportBundle(long handle);

  /** Compiles a single upstream source payload into a JSON-encoded {@code IrModule}. */
  public static native String nativeCompileSource(String sourceId, String rawPayload);

  /** Links a JSON array of {@code IrModule} objects into a deduplicated {@code IrBundle} JSON. */
  public static native String nativeLinkModules(String modulesJson);
}

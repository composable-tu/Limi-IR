package personal.limi.ir;

/**
 * Host-provided HTTP callback interface invoked synchronously by Rust {@code liblimi_ir_jni}
 * when expanding network-backed short-link rules (for example {@code b23.tv} or {@code tb.cn}).
 */
public interface LimiIrNativeNetworkCallback {
  /**
   * Performs a single non-redirecting HTTP GET against {@code url} and returns the HTTP 3xx
   * {@code Location} header value, or {@code null} if unavailable.
   */
  String fetchRedirectLocation(String url);

  /**
   * Fetches the HTTP response body text for {@code url} (used by {@code NetworkBodyRegex}
   * extractors), or returns {@code null} if unavailable.
   */
  String fetchBodyText(String url);
}

package personal.limi.ir

/**
 * Host-provided HTTP callback interface invoked synchronously by Rust `liblimi_ir_jni` when
 * expanding network-backed short-link rules (for example `b23.tv` or `tb.cn`).
 */
interface LimiIrNativeNetworkCallback {
    /**
     * Performs a single non-redirecting HTTP GET against [url] and returns the HTTP 3xx `Location`
     * header value, or `null` if unavailable.
     */
    fun fetchRedirectLocation(url: String): String?

    /**
     * Fetches the HTTP response body text for [url] (used by `NetworkBodyRegex` extractors), or
     * returns `null` if unavailable.
     */
    fun fetchBodyText(url: String): String?
}

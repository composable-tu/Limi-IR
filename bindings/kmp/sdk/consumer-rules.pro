# Consumer R8/ProGuard rules for Limi-IR KMP SDK (Android JNI bridge)
-keep class personal.limi.ir.LimiIrNativeBridge {
    public static native <methods>;
}
-keep interface personal.limi.ir.LimiIrNativeNetworkCallback {
    public java.lang.String fetchRedirectLocation(java.lang.String);
    public java.lang.String fetchBodyText(java.lang.String);
}
-keep class * implements personal.limi.ir.LimiIrNativeNetworkCallback {
    public java.lang.String fetchRedirectLocation(java.lang.String);
    public java.lang.String fetchBodyText(java.lang.String);
}

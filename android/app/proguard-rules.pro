# JNA and the UniFFI bindings are reached through reflection.
-keep class com.sun.jna.** { *; }
-keep class * implements com.sun.jna.** { *; }
-keep class uniffi.** { *; }
-dontwarn java.awt.**
# Called from Rust to check certificates.
-keep, includedescriptorclasses class org.rustls.platformverifier.** { *; }
-keepclasseswithmembernames class * { native <methods>; }

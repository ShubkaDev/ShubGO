# --- UniFFI / JNA bridge (ru.shubka.shubgo.core.ffi) ---
-keep class ru.shubka.shubgo.core.ffi.** { *; }
-keep class com.sun.jna.** { *; }
-keepclassmembers class * extends com.sun.jna.Structure { *; }
-dontwarn com.sun.jna.**

# --- ML Kit barcode scanning ---
-keep class com.google.mlkit.vision.barcode.** { *; }
-keep class com.google.android.gms.internal.mlkit_vision_barcode.** { *; }

# --- Media3 ---
-dontwarn com.google.android.exoplayer2.**

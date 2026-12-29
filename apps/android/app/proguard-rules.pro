# JNA finds the generated bindings and their structures by name.
-keep class com.sun.jna.** { *; }
-keep class dev.hamzalabs.maktab.core.generated.** { *; }
-keepclassmembers class * extends com.sun.jna.** { public *; }
-dontwarn java.awt.**
# Called from Rust by its exact name.
-keep class dev.hamzalabs.maktab.core.NativePixelBridge { *; }

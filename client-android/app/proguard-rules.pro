# Preserve attributes required by JNA reflection & UniFFI under R8 Full Mode
-keepattributes *Annotation*,Signature,InnerClasses,EnclosingMethod

# Standard JNA rules for Android / R8 (used by UniFFI Kotlin bindings)
-dontwarn java.awt.**
-dontwarn javax.swing.**
-dontwarn com.sun.jna.**

-keep class com.sun.jna.** { *; }
-keep class * implements com.sun.jna.Library { *; }
-keep class * implements com.sun.jna.Callback { *; }
-keep class * extends com.sun.jna.Structure {
    public <fields>;
    <init>(...);
    java.util.List getFieldOrder();
}
-keep class * implements com.sun.jna.Structure$ByValue { *; }
-keep class * implements com.sun.jna.Structure$ByReference { *; }

# Preserve generated UniFFI bindings and native callback implementations for libvelox_core_ffi.so
-keep class com.velox.remote.ffi.** { *; }
-keep class * implements com.velox.remote.ffi.ClientSessionCallback { *; }
-keep class * implements com.velox.remote.ffi.PhoneHostCallback { *; }
-keep class * implements com.velox.remote.ffi.PhoneFriendRequestCallback { *; }
-keep class * implements com.velox.remote.ffi.PhoneConnectionApprovalCallback { *; }

# R8 rules for the unified inbox.
#
# The app ships no Java or Kotlin of its own (the manifest sets hasCode="false"); the only Java
# that exists is the helper the Slint Android backend compiles in and calls over JNI, so it and
# anything reachable from NativeActivity must survive shrinking.
-keep class com.slint.** { *; }
-keep class android.app.NativeActivity { *; }
-keepclasseswithmembers,allownative class * {
    native <methods>;
}
-dontwarn org.slf4j.**

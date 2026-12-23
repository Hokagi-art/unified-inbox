# R8 rules for the unified inbox.
#
# The app ships no Java or Kotlin of its own (the manifest sets hasCode="false"); the only Java
# that exists is the helper the Slint Android backend compiles in and calls over JNI, so it and
# anything reachable from NativeActivity must survive shrinking.
-keep class com.slint.** { *; }
-keep class android.app.NativeActivity { *; }
# Native methods are looked up by name over JNI, so they must keep both their names and their
# classes. `-keepclasseswithmembernames` is the directive R8 accepts here; the earlier
# `-keepclasseswithmembers,allownative` was not a valid modifier and R8 stopped with
# "Expected [!]interface|@interface|class|enum" at this line.
-keepclasseswithmembernames,includedescriptorclasses class * {
    native <methods>;
}
-dontwarn org.slf4j.**

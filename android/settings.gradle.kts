// Gradle settings for the Android shell.
//
// The Rust libraries are built by cargo-ndk into app/src/main/jniLibs; Gradle only packages them.
// See README.md for the local build and the CI job.

pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "unified-inbox"
include(":app")

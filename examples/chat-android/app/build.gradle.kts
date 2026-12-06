// The app: plain Android Views in Kotlin (AGP compiles it), and the Rust half (../rust) built for arm64 by `cargo ndk`
// into src/main/jniLibs before each build.
plugins {
    id("com.android.application")
}

android {
    namespace = "com.example.corridorchat"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.example.corridorchat"
        minSdk = 26
        targetSdk = 36
        versionCode = 1
        versionName = "0.0.0"
        ndk {
            abiFilters += "arm64-v8a"
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
        }
    }
}

val jniLibs = layout.projectDirectory.dir("src/main/jniLibs")

val cargoNdk = tasks.register<Exec>("cargoNdk") {
    description = "Builds the Rust half for arm64 Android phones"
    workingDir = rootProject.file("rust")
    commandLine(
        "cargo", "ndk",
        "--target", "arm64-v8a",
        "--platform", "26",
        "--output-dir", jniLibs.asFile.absolutePath,
        "build", "--release",
    )
    doFirst {
        // Where cargo-ndk finds the NDK: the SDK this build uses (local.properties' sdk.dir, or ANDROID_HOME).
        environment("ANDROID_HOME", androidComponents.sdkComponents.sdkDirectory.get().asFile.absolutePath)
    }
}

tasks.named("preBuild") {
    dependsOn(cargoNdk)
}

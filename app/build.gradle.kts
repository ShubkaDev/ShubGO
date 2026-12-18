// ShubGO — Android app module (Jetpack Compose + UniFFI bridge to shubgo_core)

import java.io.FileInputStream
import java.util.Properties

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.compose)
}

val keystorePropertiesFile = rootProject.file("keystore.properties")
val keystoreProperties = Properties().apply {
    if (keystorePropertiesFile.exists()) {
        FileInputStream(keystorePropertiesFile).use { load(it) }
    }
}

android {
    namespace = "ru.shubka.shubgo"
    compileSdk = 36

    defaultConfig {
        applicationId = "ru.shubka.shubgo"
        minSdk = 26
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"

        ndk {
            abiFilters += listOf("arm64-v8a", "armeabi-v7a")
        }
    }

    signingConfigs {
        create("release") {
            if (keystorePropertiesFile.exists()) {
                storeFile = file(keystoreProperties.getProperty("storeFile"))
                storePassword = keystoreProperties.getProperty("storePassword")
                keyAlias = keystoreProperties.getProperty("keyAlias")
                keyPassword = keystoreProperties.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        debug {
            isMinifyEnabled = false
        }
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            signingConfig = signingConfigs.getByName("release")
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    buildFeatures {
        compose = true
        buildConfig = true
    }

    packaging {
        jniLibs {
            useLegacyPackaging = false
            keepDebugSymbols += "**/libshubgo_core.so"
        }
        resources {
            excludes += "/META-INF/{AL2.0,LGPL2.1}"
        }
    }

    lint {
        abortOnError = false
    }
}

dependencies {
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.activity.compose)

    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.ui)
    implementation(libs.androidx.ui.graphics)
    implementation(libs.androidx.ui.tooling.preview)
    implementation(libs.androidx.material3)
    implementation(libs.androidx.material.icons.extended)
    debugImplementation(libs.androidx.ui.tooling)

    implementation(libs.androidx.lifecycle.runtime.ktx)
    implementation(libs.androidx.lifecycle.runtime.compose)
    implementation(libs.androidx.lifecycle.viewmodel.compose)
    implementation(libs.androidx.navigation.compose)

    implementation(libs.androidx.camera.core)
    implementation(libs.androidx.camera.camera2)
    implementation(libs.androidx.camera.lifecycle)
    implementation(libs.androidx.camera.view)
    implementation(libs.mlkit.barcode.scanning)

    implementation(libs.coil.compose)
    implementation(libs.coil.gif)
    implementation(libs.coil.svg)
    implementation(libs.androidx.media3.exoplayer)
    implementation(libs.androidx.media3.ui)

    // UniFFI 0.29 Kotlin bindings load `libshubgo_core.so` through JNA.
    implementation(variantOf(libs.jna) { artifactType("aar") })

    // Renders the smart QR code on the "Send" screen.
    implementation(libs.zxing.core)
}

// ---------------------------------------------------------------------------
// Rust core integration (Stage 1 foundation)
// ---------------------------------------------------------------------------
// `-Pshubgo.buildRust=true` makes Gradle call `cargo ndk` before assembling and
// places libshubgo_core.so into app/src/main/jniLibs/{arm64-v8a,armeabi-v7a}.
// Requires: rustup targets aarch64-linux-android + armv7-linux-androideabi,
// `cargo install cargo-ndk`, and ANDROID_NDK_HOME pointing to NDK 27.x.
val buildRust = (project.findProperty("shubgo.buildRust") as String?)?.toBoolean() ?: false
val rustWorkspace = rootProject.file("core-rust")

if (buildRust) {
    tasks.register<Exec>("cargoBuildAndroid") {
        group = "shubgo"
        description = "Builds shubgo_core for arm64-v8a and armeabi-v7a via cargo-ndk"
        workingDir = rustWorkspace
        commandLine(
            listOf(
                "cargo", "ndk",
                "-t", "arm64-v8a",
                "-t", "armeabi-v7a",
                "-o", layout.projectDirectory.dir("src/main/jniLibs").asFile.absolutePath,
                "build", "-p", "shubgo_core", "--release",
            ),
        )
    }
    tasks.named("preBuild") {
        dependsOn("cargoBuildAndroid")
    }
}

// Regenerates Kotlin UniFFI bindings from the compiled Rust library.
// Usage (after `cargo build -p shubgo_core --features cli`):
//   ./gradlew :app:uniffiBindings -Pshubgo.rustLib=<path to libshubgo_core.so>
tasks.register<Exec>("uniffiBindings") {
    group = "shubgo"
    description = "Generates app/src/main/java/ru/shubka/shubgo/core/ffi/shubgo_core.kt from the Rust library"
    workingDir = rustWorkspace
    val lib = project.findProperty("shubgo.rustLib") as String?
        ?: "${rustWorkspace}/target/debug/libshubgo_core.so"
    commandLine(
        "cargo", "run", "-p", "shubgo_core", "--features", "cli", "--bin", "uniffi-bindgen",
        "--", "generate", "--library", lib, "--language", "kotlin",
        "--out-dir", layout.projectDirectory.dir("src/main/java").asFile.absolutePath,
    )
}

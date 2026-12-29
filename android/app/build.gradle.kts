import javax.inject.Inject
import org.gradle.process.ExecOperations

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

// In step with ffi/Cargo.toml.
val appVersion = "0.10.0"

android {
    namespace = "io.github.michaelmassoni.chainmail"
    compileSdk { version = release(37) { minorApiLevel = 2 } }
    buildToolsVersion = "37.0.0"

    defaultConfig {
        applicationId = "io.github.michaelmassoni.Chainmail"
        minSdk = 31
        targetSdk = 37
        versionName = appVersion
        // 1.2.3 -> 10203
        versionCode = appVersion.split(".").map { it.toInt() }
            .let { (a, b, c) -> a * 10000 + b * 100 + c }
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }

    val keystore = System.getenv("CHAINMAIL_KEYSTORE")
    if (keystore != null) {
        signingConfigs.create("release") {
            storeFile = file(keystore)
            storePassword = System.getenv("CHAINMAIL_KEYSTORE_PASSWORD")
            keyAlias = System.getenv("CHAINMAIL_KEY_ALIAS") ?: "satchel"
            keyPassword = System.getenv("CHAINMAIL_KEYSTORE_PASSWORD")
        }
    }

    buildTypes {
        release {
            // build-aux/release-android.sh signs with the release key; other builds use the debug key.
            signingConfig = signingConfigs.findByName("release") ?: signingConfigs.getByName("debug")
            isMinifyEnabled = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }
    buildFeatures { compose = true }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    val bom = platform("androidx.compose:compose-bom:2026.12.00")
    implementation(bom)
    implementation("androidx.activity:activity-compose:1.13.0")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.ui:ui")
    // UniFFI's Kotlin bindings call the Rust library through JNA.
    implementation("net.java.dev.jna:jna:5.19.1@aar")
    // Signs in to Gmail with the phone's Google account.
    implementation("com.google.android.gms:play-services-auth:22.0.0")
    // Must be the version of rustls-platform-verifier-android in ffi/Cargo.lock.
    implementation("org.rustls:rustls-platform-verifier:0.2.0")

}

/**
 * Builds ../ffi for each ABI with cargo-ndk, then generates the Kotlin
 * bindings from the built library. Needs the `android` devShell.
 */
abstract class CargoNdk @Inject constructor(private val exec: ExecOperations) : DefaultTask() {
    @get:InputFiles abstract val sources: ConfigurableFileCollection
    @get:Internal abstract val ffiDir: DirectoryProperty
    @get:OutputDirectory abstract val jniLibs: DirectoryProperty
    @get:OutputDirectory abstract val bindings: DirectoryProperty

    @TaskAction
    fun run() {
        val ffi = ffiDir.get().asFile
        exec.exec {
            workingDir = ffi
            commandLine(
                "cargo", "ndk", "-t", "arm64-v8a", "-t", "x86_64",
                "-o", jniLibs.get().asFile.path, "build", "--release", "-p", "chainmail-ffi",
            )
        }
        // The release libraries are stripped of UniFFI's metadata, so read it
        // from an unstripped host build.
        exec.exec {
            workingDir = ffi
            commandLine("cargo", "build", "-q", "-p", "chainmail-ffi")
        }
        exec.exec {
            workingDir = ffi
            commandLine(
                "cargo", "run", "-q", "-p", "uniffi-bindgen", "--", "generate",
                "--library", "target/debug/libchainmail_ffi.so",
                "--language", "kotlin", "--no-format", "--out-dir", bindings.get().asFile.path,
            )
        }
    }
}

val ffi = rootProject.layout.projectDirectory.dir("../ffi")
val cargoNdk = tasks.register<CargoNdk>("cargoNdk") {
    ffiDir.set(ffi)
    sources.from(
        fileTree(ffi) { include("src/**", "uniffi-bindgen/**", "Cargo.*"); exclude("target/**") },
        fileTree(ffi.dir("../core")) { include("src/**", "Cargo.toml") },
    )
    jniLibs.set(layout.buildDirectory.dir("generated/cargo/jniLibs"))
    bindings.set(layout.buildDirectory.dir("generated/cargo/kotlin"))
}

androidComponents {
    onVariants { variant ->
        variant.sources.jniLibs?.addGeneratedSourceDirectory(cargoNdk, CargoNdk::jniLibs)
        variant.sources.kotlin?.addGeneratedSourceDirectory(cargoNdk, CargoNdk::bindings)
    }
}

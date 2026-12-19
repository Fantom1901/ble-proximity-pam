import org.jetbrains.kotlin.gradle.dsl.JvmTarget

// Release signing is driven entirely by the environment so that CI can inject a
// throwaway or repository-wide keystore without any file being committed.
val releaseKeystorePath: String? = System.getenv("ANDROID_KEYSTORE_PATH")
val releaseKeystorePassword: String? = System.getenv("ANDROID_KEYSTORE_PASSWORD")
val releaseKeyAlias: String? = System.getenv("ANDROID_KEY_ALIAS")
val releaseKeyPassword: String? = System.getenv("ANDROID_KEY_PASSWORD")

val hasReleaseKeystore = !releaseKeystorePath.isNullOrBlank() &&
    !releaseKeystorePassword.isNullOrBlank() &&
    !releaseKeyAlias.isNullOrBlank() &&
    !releaseKeyPassword.isNullOrBlank()

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

android {
    // With AGP 8+, the package name lives here; the `package` attribute in
    // AndroidManifest.xml is no longer supported.
    namespace = "com.bleprox.beacon"
    compileSdk = 35

    defaultConfig {
        applicationId = "com.bleprox.beacon"
        minSdk = 26
        targetSdk = 35
        versionCode = 2
        versionName = "0.2.0"
    }

    signingConfigs {
        create("release") {
            // Only populated when the environment supplies a keystore. An empty
            // signing config is never applied to a build type, so AGP does not
            // validate it.
            if (hasReleaseKeystore) {
                storeFile = file(releaseKeystorePath!!)
                storePassword = releaseKeystorePassword
                keyAlias = releaseKeyAlias
                keyPassword = releaseKeyPassword
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
            // With a keystore in the environment, sign for real. Otherwise fall
            // back to the debug key so `./gradlew assembleRelease` still emits an
            // installable APK locally, with no apksigner follow-up needed.
            signingConfig = if (hasReleaseKeystore) {
                signingConfigs.getByName("release")
            } else {
                signingConfigs.getByName("debug")
            }
        }
    }

    splits {
        abi {
            isEnable = true
            reset()
            include("arm64-v8a", "armeabi-v7a", "x86_64")
            isUniversalApk = true
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures {
        compose = true
    }
}

// Target Java 17 bytecode. Deliberately *not* `jvmToolchain(17)`: that would
// require a locally installed JDK 17, and the build already produces 17-level
// bytecode from whatever JDK runs Gradle.
kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_17)
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.8.7")
    implementation("androidx.activity:activity-compose:1.9.3")

    // Compose BOM pins the versions of all `androidx.compose.*` artifacts below.
    val composeBom = platform("androidx.compose:compose-bom:2024.12.01")
    implementation(composeBom)
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-tooling-preview")
    implementation("androidx.compose.material3:material3")
    debugImplementation("androidx.compose.ui:ui-tooling")

    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")

    // Google Code Scanner: a QR scanner hosted entirely by Google Play services.
    // It runs outside the app process, so the app never declares or requests the
    // CAMERA permission and needs no bundled CameraX/ZXing stack. 16.1.0 is the
    // first release with enableAutoZoom().
    implementation("com.google.android.gms:play-services-code-scanner:16.1.0")

    // The code scanner pulls androidx.fragment:1.0.0 in through
    // play-services-base. That 2018 release fails `lintVitalRelease`
    // (InvalidFragmentVersionForActivityResult) and should not ship, so force a
    // current version. Nothing in this app uses fragments directly.
    constraints {
        implementation("androidx.fragment:fragment:1.8.5")
    }

    testImplementation("junit:junit:4.13.2")
}

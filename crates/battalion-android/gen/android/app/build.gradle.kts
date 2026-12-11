import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("rust")
}

val tauriProperties = Properties().apply {
    val propFile = file("tauri.properties")
    if (propFile.exists()) {
        propFile.inputStream().use { load(it) }
    }
}

// PHONE-DEV-1: the owner's local phone build ("BattalionOS Dev"), on only with -PbosDev=true (or the env var
// ORG_GRADLE_PROJECT_bosDev=true, which scripts/android-dev-build.sh sets). It installs next to the released app:
// app id + ".dev", versionName + "-dev", its own label, and the release build type signed with the Android DEBUG key.
// Off (the CI release path), nothing below changes.
val bosDev = (findProperty("bosDev") as? String)?.toBoolean() == true
// OS-MODULES-1: QA test APK (adb shell run-as). On only with -PbosDebuggable=true, which the android-release workflow sets from its
// `debuggable` input and never with publish=true. Off, the release build is exactly as before.
val bosDebuggable = (findProperty("bosDebuggable") as? String)?.toBoolean() == true
// PHONE-DEV-1: -PbosBuildDir=<dir> puts this module's build outputs on another disk (the dev script's --build-dir).
(findProperty("bosBuildDir") as? String)?.takeIf { it.isNotBlank() }?.let { layout.buildDirectory.set(file(it)) }

android {
    compileSdk = 37
    namespace = "org.battalionos.os"
    defaultConfig {
        manifestPlaceholders["usesCleartextTraffic"] = "true"   // BOS-CLEARTEXT-1: release too (ws:// to the PC)
        applicationId = "org.battalionos.os"
        minSdk = 28
        targetSdk = 37
        versionCode = tauriProperties.getProperty("tauri.android.versionCode", "1").toInt()
        versionName = tauriProperties.getProperty("tauri.android.versionName", "1.0")
        // BOS-AND-SAFE-1: the recovery screen reads the same APK feed as the OS (os-feed.json beside the crate, data, not code).
        val feedUrl = ((groovy.json.JsonSlurper().parse(file("../../../os-feed.json")) as Map<*, *>)["url"] as String?).orEmpty()
        buildConfigField("String", "OS_FEED_URL", "\"$feedUrl\"")
        // BOS-AND-SAFE-1 proof builds only: -PbosCrashTest=<kotlin|app|workmanager> forces that layer to fail on every start.
        // Empty in every release build: the release workflow never sets it.
        buildConfigField("String", "CRASH_TEST", "\"${(findProperty("bosCrashTest") as String?).orEmpty()}\"")
    }
    buildTypes {
        getByName("debug") {
            manifestPlaceholders["usesCleartextTraffic"] = "true"
            isDebuggable = true
            isJniDebuggable = true
            isMinifyEnabled = false
            packaging {
                jniLibs.keepDebugSymbols.add("*/arm64-v8a/*.so")
                jniLibs.keepDebugSymbols.add("*/armeabi-v7a/*.so")
                jniLibs.keepDebugSymbols.add("*/x86/*.so")
                jniLibs.keepDebugSymbols.add("*/x86_64/*.so")
            }
        }
        getByName("release") {
            if (bosDebuggable) isDebuggable = true
            if (bosDev) {
                applicationIdSuffix = ".dev"
                versionNameSuffix = "-dev"
                signingConfig = signingConfigs.getByName("debug")
            }
            optimization {
               enable = true
            }
            proguardFiles(
                *fileTree(".") {
                  include("**/*.pro")
                  exclude("build/**")
                }.files.toTypedArray()
            )
        }
    }
    if (bosDev) {
        // A build type's res overrides main's: app_name and main_activity_title read "BattalionOS Dev".
        sourceSets.getByName("release").res.srcDir("src/dev/res")
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
    buildFeatures {
        buildConfig = true
    }
}

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_1_8
    }
}

rust {
    rootDirRel = "../../../"
}

dependencies {
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("com.google.android.material:material:1.12.0")
    implementation("androidx.lifecycle:lifecycle-process:2.10.0")
    // PUSH-1: the background job that fetches the paired PC's notices while BattalionOS is closed (PcNotices.kt).
    implementation("androidx.work:work-runtime-ktx:2.10.1")
    // AND-4: os_scan_code (QR only); Google's scanner shows the camera, the page gets only the text.
    implementation("com.google.android.gms:play-services-code-scanner:16.1.0")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.1.4")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.5.0")
}

apply(from = file("tauri.build.gradle.kts"))

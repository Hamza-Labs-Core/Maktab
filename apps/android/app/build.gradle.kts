import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.compose)
}

android {
    namespace = "dev.hamzalabs.maktab"
    compileSdk = 36

    defaultConfig {
        applicationId = "dev.hamzalabs.maktab"
        minSdk = 28
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        // The ABIs that scripts/mobile/build-android.sh makes. JNA brings more.
        ndk { abiFilters += listOf("arm64-v8a", "x86_64", "x86") }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures { compose = true }

    // The bindings that scripts/mobile/build-android.sh generates.
    sourceSets["main"].kotlin.srcDir("src/generated/kotlin")
    // The licences of the fonts inside the core travel with them.
    sourceSets["main"].assets.srcDir("../../../crates/maktab-mobile-core/assets/fonts/licences")

    packaging {
        // Stored as they are, so the system maps them from the package at 16 KiB pages.
        jniLibs { useLegacyPackaging = false }
        resources { excludes += "/META-INF/{AL2.0,LGPL2.1}" }
    }

    // The language is chosen in the app, so the store must not leave one of them out.
    bundle { language { enableSplit = false } }

    androidResources {
        generateLocaleConfig = false
        localeFilters += listOf("en", "ar")
    }

    lint {
        abortOnError = true
        // Versions move on purpose, together with a build that proves them.
        disable += listOf("GradleDependency", "AndroidGradlePluginVersion", "OldTargetApi", "NewerVersionAvailable")
    }

    testOptions {
        unitTests.isReturnDefaultValues = true
        unitTests.all { test ->
            // The unit tests run against the real core, built for this machine.
            System.getenv("MAKTAB_HOST_LIBRARY")?.let { test.systemProperty("jna.library.path", it) }
            test.testLogging { events("failed", "skipped") }
        }
    }
}

kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_17)
        freeCompilerArgs.add("-opt-in=androidx.compose.material3.ExperimentalMaterial3Api")
    }
}

dependencies {
    implementation(platform(libs.compose.bom))
    implementation(libs.compose.ui)
    implementation(libs.compose.material3)
    implementation(libs.activity.compose)
    implementation(libs.core.ktx)
    implementation(libs.lifecycle.runtime.compose)
    implementation(libs.lifecycle.viewmodel.compose)
    implementation(libs.fragment)
    implementation(libs.biometric)
    implementation(libs.browser)
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    implementation(libs.exifinterface)
    implementation(libs.coroutines.android)
    implementation(libs.jna) { artifact { type = "aar" } }

    testImplementation(libs.junit)
    testImplementation(libs.coroutines.test)
    // The same JNA with the native part for desktop machines.
    testImplementation(libs.jna)

    androidTestImplementation(platform(libs.compose.bom))
    androidTestImplementation(libs.compose.test.junit4)
    androidTestImplementation(libs.test.ext)
    androidTestImplementation(libs.test.runner)
    debugImplementation(libs.compose.test.manifest)
}

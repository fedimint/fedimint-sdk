import com.vanniktech.maven.publish.AndroidSingleVariantLibrary
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    alias(libs.plugins.android.library)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.maven.publish)
}

android {
    namespace = "org.fedimint.sdk"
    compileSdk = 36

    // Pinned rather than left to AGP's default (35.0.0). The `.#android` nix
    // shell supplies exactly one build-tools, 36.0.0, in a read-only nix
    // store, so a default AGP cannot find would send it off to download one
    // and fail on an unwritable SDK directory. Keep this in step with
    // `buildToolsVersions` in flake.nix.
    buildToolsVersion = "36.0.0"

    defaultConfig {
        // Keep in sync with MIN_SDK in scripts/build-android-sdk.sh, which
        // passes it to cargo-ndk as the native library's target platform.
        minSdk = 28

        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        consumerProguardFiles("consumer-rules.pro")

        // The ABIs the Nix build ships. Anything else would package an empty
        // ABI directory and fail at load time on that device.
        ndk {
            abiFilters += listOf("arm64-v8a", "x86_64")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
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

    // src/main/jniLibs is AGP's default JNI location, so the .so files the Nix
    // build (or scripts/build-android-sdk.sh) places there are packaged with no
    // extra configuration. They are build outputs and are gitignored.
}

// The Kotlin side of `compileOptions` above, and it must agree with it. Set through the Kotlin
// plugin's own `compilerOptions` rather than AGP's `android.kotlinOptions`, which Kotlin 2.x
// deprecates.
kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_17
    }
}

dependencies {
    // JNA loads libfedimint_sdk.so and marshals calls across the
    // boundary. It must be the `aar` artifact: the plain jar has no Android
    // native libraries and fails at runtime.
    implementation(libs.jna) {
        artifact { type = "aar" }
    }

    // The generated bindings expose the crate's async methods as `suspend fun`
    // and import kotlinx.coroutines directly (GlobalScope, Job, launch,
    // suspendCancellableCoroutine), so this is a compile requirement of the
    // generated code, not a convenience. `-android` is not needed here: only
    // the wallet app (android/app) touches Dispatchers.Main.
    implementation(libs.kotlinx.coroutines.core)

    implementation(libs.androidx.core.ktx)

    testImplementation(libs.junit)
    androidTestImplementation(libs.androidx.junit)
    androidTestImplementation(libs.androidx.espresso.core)
}

// Maven Central, through the Sonatype Central Portal. The coordinates are
// org.fedimint:sdk, so an app depends on `org.fedimint:sdk:<version>` and
// imports `org.fedimint.sdk.*`: the artifact name matches the Kotlin package
// (uniffi.toml's package_name), with nothing added. The Gradle module is
// still :fedimint-sdk; only the published name differs.
//
// The org.fedimint namespace has to be verified on central.sonatype.com
// before the first upload. The version is `libs.versions.fedimintSdk`, which
// the SDK Version Bump workflow sets (see "Versions" in RELEASING.md, at the
// repository root).
//
// `-Psnapshot=<name>` publishes `<name>-SNAPSHOT` instead, to Central's
// snapshots repository. .github/workflows/android-sdk-snapshot.yaml passes
// the branch and the commit, so a snapshot names exactly what it was built
// from, e.g. `main-85bd33d6df4b-SNAPSHOT`. It is not tied to the release
// version, so it is never bumped along with the releases.
// Snapshots have to be enabled for the namespace on central.sonatype.com.
//
// Credentials and the signing key are never in the repository. Gradle reads
// them from project properties, which CI supplies as environment variables
// (see .github/workflows/android-sdk-release.yaml):
//
//   ORG_GRADLE_PROJECT_mavenCentralUsername      Central Portal user token name
//   ORG_GRADLE_PROJECT_mavenCentralPassword      Central Portal user token secret
//   ORG_GRADLE_PROJECT_signingInMemoryKey        ASCII-armored GPG private key
//   ORG_GRADLE_PROJECT_signingInMemoryKeyPassword
//
// A release version is always signed, so `publishToMavenLocal` needs a
// signing key too, though any throwaway key will do. That is how to check the
// POM and the artifact set before a release. A snapshot is signed only if a
// key is given; Central does not require it.
//
// `-PsdkFlavor=legacy-compat` and `-PsdkFlavor=omni` publish that flavor
// (RELEASING.md, "Flavors") as org.fedimint:sdk-<flavor>: the same Kotlin
// package, built from the native libraries and bindings of that flavor's
// features, which the release workflow puts in src/main in place of the
// default ones. The default is `default`, org.fedimint:sdk.
//
// A release does not upload with `publishToMavenCentral`, which would make
// each flavor a deployment of its own, one of which Central could publish
// without the other. It publishes every flavor of the release into one local
// repository, `-PcentralBundle=<directory>`, with
// `publishAllPublicationsToCentralBundleRepository`, signed like any release,
// and scripts/android-sdk-central.sh uploads that directory as a single
// deployment, which Central publishes whole or not at all. Snapshots still go
// through `publishToMavenCentral`.
val snapshotName = providers.gradleProperty("snapshot").orNull
require(snapshotName == null || Regex("[A-Za-z0-9._-]+").matches(snapshotName)) {
    "-Psnapshot=$snapshotName: use only letters, digits, '.', '_' and '-'"
}
val sdkFlavor = providers.gradleProperty("sdkFlavor").orNull ?: "default"
require(sdkFlavor in listOf("default", "legacy-compat", "omni")) {
    "-PsdkFlavor=$sdkFlavor: use default, legacy-compat or omni"
}
// What the flavor's artifact id, and the name and description of its POM, add to the default
// flavor's.
val flavorSuffix = if (sdkFlavor == "default") "" else "-$sdkFlavor"
val flavorDescription = when (sdkFlavor) {
    "legacy-compat" -> " The legacy-compat flavor, with the v1 modules as well as the v2 ones."
    "omni" -> " The omni flavor, with every module and every optional feature of the SDK."
    else -> ""
}
val publishedVersion = snapshotName?.let { "$it-SNAPSHOT" } ?: libs.versions.fedimintSdk.get()

// Every flavor holds the same classes and the same native library, so an app can have only one
// of them. The other flavors' published metadata therefore also provides the capability of the
// default one: Gradle then reports two of them in one build as a conflict, which the app settles
// by choosing one, and not as duplicate classes at the end of the build. Only the configurations
// that are published carry it, not the ones the other projects of this build consume.
if (sdkFlavor != "default") {
    configurations.configureEach {
        if (name.endsWith("Publication")) {
            outgoing.capability("org.fedimint:sdk$flavorSuffix:$publishedVersion")
            outgoing.capability("org.fedimint:sdk:$publishedVersion")
        }
    }
}

publishing {
    repositories {
        maven {
            name = "centralBundle"
            url = uri(
                providers.gradleProperty("centralBundle").orNull
                    ?: layout.buildDirectory.dir("central-bundle").get().asFile,
            )
        }
    }
}

mavenPublishing {
    // Only the release variant. The AAR carries jniLibs. The publishing
    // workflows assemble it from the same native libraries and generated
    // bindings that android-sdk.yaml tested, though not as the same archive
    // file. The sources jar is the generated bindings. AGP builds the javadoc
    // jar with its bundled Dokka, from those same bindings. Central requires
    // both jars.
    configure(
        AndroidSingleVariantLibrary(
            variant = "release",
            sourcesJar = true,
            publishJavadocJar = true,
        ),
    )

    // What a snapshot is published with: it has no deployment and goes
    // straight to Central's snapshots repository. A release is uploaded by
    // scripts/android-sdk-central.sh instead, as the comment above says.
    publishToMavenCentral(automaticRelease = true)

    // Central rejects unsigned releases.
    signAllPublications()

    coordinates(
        groupId = "org.fedimint",
        artifactId = "sdk$flavorSuffix",
        version = publishedVersion,
    )

    pom {
        name.set(
            "Fedimint SDK for Android" + if (sdkFlavor == "default") "" else ", $sdkFlavor flavor",
        )
        description.set(
            "Kotlin bindings for Android over fedimint-sdk, the high-level Fedimint client SDK, " +
                "generated with UniFFI." + flavorDescription,
        )
        inceptionYear.set("2024")
        url.set("https://github.com/fedimint/fedimint-sdk")
        licenses {
            license {
                name.set("MIT License")
                url.set("https://opensource.org/licenses/MIT")
                distribution.set("repo")
            }
        }
        developers {
            developer {
                id.set("fedimint")
                name.set("The Fedimint Developers")
                url.set("https://github.com/fedimint")
            }
        }
        scm {
            url.set("https://github.com/fedimint/fedimint-sdk")
            connection.set("scm:git:https://github.com/fedimint/fedimint-sdk.git")
            developerConnection.set("scm:git:ssh://git@github.com/fedimint/fedimint-sdk.git")
        }
    }
}

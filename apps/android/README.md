# Maktab for Android

One Rust core, `crates/maktab-mobile-core`, opens, draws and changes the documents. This folder is a
Compose app around it, for Android 9 (API 28) and newer.

## Build

On Linux with the Android SDK, an NDK and Java 17:

```sh
rustup target add aarch64-linux-android x86_64-linux-android i686-linux-android
scripts/mobile/build-android.sh         # three libraries and the Kotlin bindings
cd apps/android
MAKTAB_HOST_LIBRARY="$PWD/../../target/debug" ./gradlew testDebugUnitTest assembleDebug
```

`gradlew` is a script that fetches the pinned Gradle and checks it. The usual wrapper jar would be a
program in the repository. Every Mobile run on
GitHub Actions has a ready `maktab-android-debug-apk` that also runs on x86 emulators.

## Rules

- Tiles go from Rust into a `Bitmap` with one call, `NativePixelBridge.nativeCopyTile`.
- Files come as descriptors from the system. The app never asks for a path.
- Every 64-bit library is aligned to 16 KiB. CI checks the libraries and the package.

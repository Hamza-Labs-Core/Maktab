#!/usr/bin/env bash
# Build the Rust core for Android and put it, with its Kotlin bindings, into apps/android.
# It runs on Linux in GitHub Actions. The NDK is the one of the runner image.
#   build-android.sh                    everything
#   build-android.sh core <target>...   only these libraries, into target/mobile-core/<abi>. The
#                                       target `host` is this machine and also makes the bindings.
#   build-android.sh package            the bindings and every library that is built, into the app
set -euo pipefail
cd "$(dirname "$0")/../.."

app=apps/android/app/src
built=target/mobile-core
min_sdk=28

core() {
  for target in "$@"; do
    local abi name clang ndk tools
    if [ "$target" = host ]; then
      # The generator reads the symbols of the library, so it gets one that still has them. The
      # interface is the same on every target. The unit tests of the app load this library too.
      cargo build -p maktab-mobile-core --features bindgen-cli --lib --bin uniffi-bindgen
      target/debug/uniffi-bindgen generate --library target/debug/libmaktab_mobile.so \
        --language kotlin --no-format --out-dir "$built/host/kotlin"
      find "$built/host" -name '*.kt' | grep .
      continue
    fi
    ndk="${ANDROID_NDK_LATEST_HOME:-${ANDROID_NDK_HOME:-}}"
    if [ -z "$ndk" ]; then
      ndk="$(ls -d "${ANDROID_HOME:-/usr/local/lib/android/sdk}"/ndk/* | sort -V | tail -n 1)"
    fi
    tools="$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin"
    echo "NDK: $(basename "$ndk")"
    case "$target" in
      aarch64-linux-android) abi=arm64-v8a ;;
      x86_64-linux-android) abi=x86_64 ;;
      i686-linux-android) abi=x86 ;;
      *) echo "Unknown target $target" >&2; return 1 ;;
    esac
    name="${target//-/_}"
    clang="$tools/${target}${min_sdk}-clang"
    test -x "$clang"
    # SQLite is C code, so it needs the same compiler as the linker step.
    export "CC_$name=$clang" "AR_$name=$tools/llvm-ar"
    export "CARGO_TARGET_${name^^}_LINKER=$clang"
    # 16 KiB pages: the newer NDKs do it by themselves, the older ones only when asked.
    # The app loads this one kind of library, so the other two are not made.
    RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-Wl,-z,max-page-size=16384" \
      cargo rustc -p maktab-mobile-core --lib --crate-type cdylib --profile mobile-release --target "$target"
    mkdir -p "$built/$abi"
    cp "target/$target/mobile-release/libmaktab_mobile.so" "$built/$abi/"
    python3 scripts/mobile/check_elf_alignment.py "$built/$abi/libmaktab_mobile.so"
  done
}

package() {
  rm -rf "$app/main/jniLibs" "$app/generated"
  mkdir -p "$app/main/jniLibs" "$app/generated"
  cp -R "$built/host/kotlin" "$app/generated/"
  for abi in arm64-v8a x86_64 x86; do
    if [ -d "$built/$abi" ]; then
      echo "Library for $abi"
      cp -R "$built/$abi" "$app/main/jniLibs/"
    fi
  done
}

case "${1:-all}" in
  all)
    core host aarch64-linux-android x86_64-linux-android i686-linux-android
    package
    ;;
  core) shift; core "$@" ;;
  package) package ;;
  *) sed -n '2,8p' "$0" >&2; exit 2 ;;
esac

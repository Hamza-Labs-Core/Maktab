#!/usr/bin/env bash
# Build the Rust core for Android and put it, with its Kotlin bindings, into apps/android.
# It runs on Linux in GitHub Actions. The NDK is the one of the runner image.
set -euo pipefail
cd "$(dirname "$0")/../.."

app=apps/android/app/src
min_sdk=28
ndk="${ANDROID_NDK_LATEST_HOME:-${ANDROID_NDK_HOME:-}}"
if [ -z "$ndk" ]; then
  ndk="$(ls -d "${ANDROID_HOME:-/usr/local/lib/android/sdk}"/ndk/* | sort -V | tail -n 1)"
fi
tools="$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin"
echo "NDK: $(basename "$ndk")"

targets=(aarch64-linux-android x86_64-linux-android i686-linux-android)
abis=(arm64-v8a x86_64 x86)
arguments=()
for target in "${targets[@]}"; do
  name="${target//-/_}"
  clang="$tools/${target}${min_sdk}-clang"
  test -x "$clang"
  # SQLite is C code, so it needs the same compiler as the linker step.
  export "CC_$name=$clang" "AR_$name=$tools/llvm-ar"
  export "CARGO_TARGET_${name^^}_LINKER=$clang"
  arguments+=(--target "$target")
done

# 16 KiB pages: the newer NDKs do it by themselves, the older ones only when asked.
RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-Wl,-z,max-page-size=16384" \
  cargo build -p maktab-mobile-core --lib --profile mobile-release "${arguments[@]}"

rm -rf "$app/main/jniLibs"
for index in "${!targets[@]}"; do
  folder="$app/main/jniLibs/${abis[$index]}"
  mkdir -p "$folder"
  cp "target/${targets[$index]}/mobile-release/libmaktab_mobile.so" "$folder/"
done
python3 scripts/mobile/check_elf_alignment.py "$app"/main/jniLibs/*/libmaktab_mobile.so

# The generator reads the symbols of the library, so it gets one of this machine that still
# has them. The interface is the same on every target.
cargo build -p maktab-mobile-core --features bindgen-cli --lib --bin uniffi-bindgen
rm -rf "$app/generated"
target/debug/uniffi-bindgen generate --library target/debug/libmaktab_mobile.so \
  --language kotlin --no-format --out-dir "$app/generated/kotlin"
find "$app/generated" -name '*.kt' | grep .

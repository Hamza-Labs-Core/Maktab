#!/usr/bin/env bash
# Build the Rust core for iPhones, simulators and this Mac, and put it with its Swift bindings
# into apps/ios. It runs on a Mac with Xcode, in GitHub Actions too.
#   build-ios.sh                    everything
#   build-ios.sh core <target>...   only these, into target/mobile-core/<target>. The target
#                                   `host` is this Mac and also makes the bindings.
#   build-ios.sh package            the bindings and an XCFramework of every library that is
#                                   built, into the app
set -euo pipefail
cd "$(dirname "$0")/../.."

app=apps/ios
built=target/mobile-core
# The same versions as in Package.swift and project.yml. SQLite is C code and reads them too.
export IPHONEOS_DEPLOYMENT_TARGET=17.4
export MACOSX_DEPLOYMENT_TARGET=14.4

core() {
  for target in "$@"; do
    mkdir -p "$built/$target"
    if [ "$target" = host ]; then
      # The generator reads the symbols of the library, so it gets one that still has them.
      # `swift test` runs with this library too.
      cargo build -p maktab-mobile-core --features bindgen-cli --lib --bin uniffi-bindgen
      target/debug/uniffi-bindgen generate --library target/debug/libmaktab_mobile.dylib \
        --language swift --no-format --out-dir "$built/$target"
      cp target/debug/libmaktab_mobile.a "$built/$target/"
    else
      # The app links this one kind of library, so the other two are not made.
      cargo rustc -p maktab-mobile-core --lib --crate-type staticlib --profile mobile-release --target "$target"
      cp "target/$target/mobile-release/libmaktab_mobile.a" "$built/$target/"
    fi
  done
}

package() {
  # One module for the functions of UniFFI and for the pixels.
  local headers="$built/headers"
  rm -rf "$headers" "$app/Generated" "$app/Artifacts"
  mkdir -p "$headers" "$app/Generated" "$app/Artifacts"
  cp "$built/host/MaktabMobileFFI.h" crates/maktab-mobile-core/include/mk_pixels.h "$app/Core/module.modulemap" "$headers/"
  cp "$built/host/MaktabMobile.swift" "$app/Generated/"
  local libraries=()
  for target in host aarch64-apple-ios aarch64-apple-ios-sim; do
    if [ -f "$built/$target/libmaktab_mobile.a" ]; then
      libraries+=(-library "$built/$target/libmaktab_mobile.a" -headers "$headers")
    fi
  done
  xcodebuild -create-xcframework "${libraries[@]}" -output "$app/Artifacts/MaktabMobileFFI.xcframework"
  du -sh "$app"/Artifacts/MaktabMobileFFI.xcframework/*/
}

case "${1:-all}" in
  all)
    core host aarch64-apple-ios aarch64-apple-ios-sim
    package
    ;;
  core) shift; core "$@" ;;
  package) package ;;
  *) sed -n '2,9p' "$0" >&2; exit 2 ;;
esac

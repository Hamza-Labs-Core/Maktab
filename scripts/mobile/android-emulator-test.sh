#!/usr/bin/env bash
# Run the app and its tests on an emulator with Android 11 for 32-bit x86, the smallest phone we
# support in practice, and keep the pictures the tests take. Then start the release build, whose
# code is shrunk, to see that it still reaches the core.
#   android-emulator-test.sh app-debug.apk app-debug-androidTest.apk app-release.apk <pictures>
set -euo pipefail
app="$1" tests="$2" release="$3" pictures="$4"
sdk="${ANDROID_HOME:-/usr/local/lib/android/sdk}"
image="system-images;android-30;google_apis;x86"
package=dev.hamzalabs.maktab

# The download fails now and then.
for try in 1 2 3; do
  (yes 2> /dev/null || true) | "$sdk/cmdline-tools/latest/bin/sdkmanager" --install emulator platform-tools "$image" > /dev/null && break
  test "$try" != 3
  sleep 15
done
export ANDROID_AVD_HOME="${RUNNER_TEMP:-/tmp}/avd"
mkdir -p "$ANDROID_AVD_HOME" "$pictures"
echo no | "$sdk/cmdline-tools/latest/bin/avdmanager" create avd --force --name maktab --package "$image" --device pixel_3a
"$sdk/emulator/emulator" -avd maktab -no-window -no-audio -no-boot-anim -no-snapshot \
  -gpu swiftshader_indirect -memory 2048 > "$pictures/emulator.log" 2>&1 &
trap '"$sdk/platform-tools/adb" emu kill > /dev/null 2>&1 || true' EXIT
adb="$sdk/platform-tools/adb"

"$adb" wait-for-device
for _ in $(seq 150); do
  [ "$("$adb" shell getprop sys.boot_completed 2> /dev/null | tr -d '\r')" = 1 ] && break
  sleep 2
done
test "$("$adb" shell getprop sys.boot_completed | tr -d '\r')" = 1
for scale in window_animation_scale transition_animation_scale animator_duration_scale; do
  "$adb" shell settings put global "$scale" 0
done

"$adb" install -r "$app"
"$adb" install -r -t "$tests"
"$adb" shell am instrument -w "$package.test/androidx.test.runner.AndroidJUnitRunner" | tee "$pictures/result.txt"
"$adb" shell dumpsys meminfo "$package" > "$pictures/memory.txt" || true
"$adb" logcat -d -s AndroidRuntime:E DEBUG:F libc:F TestRunner:E > "$pictures/crashes.txt" || true
"$adb" pull "/sdcard/Android/data/$package/files/pictures/." "$pictures/" || true

# The names of the samples come out of the core.
"$adb" uninstall "$package" > /dev/null
"$adb" install "$release"
"$adb" shell am start -W -n "$package/.MainActivity"
started=no
for _ in $(seq 20); do
  case "$("$adb" exec-out uiautomator dump /dev/tty 2> /dev/null || true)" in
    *"Loom Yard"*) started=yes; break ;;
  esac
  sleep 2
done
"$adb" exec-out screencap -p > "$pictures/release-home.png"
"$adb" logcat -d -s AndroidRuntime:E DEBUG:F libc:F > "$pictures/release-crashes.txt" || true
echo "The release build lists the samples: $started"

# The runner reports failures only in its text.
grep -q '^OK (' "$pictures/result.txt"
test "$started" = yes

#!/usr/bin/env bash
# Run the app and its tests on an emulator with Android 11 for 32-bit x86, the smallest phone we
# support in practice, and keep the pictures the tests take. Then open every sample in the release
# build, whose code is shrunk, and note what memory it needs.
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
"$adb" logcat -d -s AndroidRuntime:E DEBUG:F libc:F TestRunner:E > "$pictures/crashes.txt" || true
"$adb" exec-out run-as "$package" tar -cf - -C files pictures | tar -xf - -C "$pictures" --strip-components=1 || true

screen() { "$adb" exec-out uiautomator dump /dev/tty 2> /dev/null || true; }
# Wait until the screen shows $1.
shows() {
  for _ in $(seq 30); do
    case "$(screen)" in *"$1"*) return 0 ;; esac
    sleep 1
  done
  echo "Never seen: $1"
  return 1
}
# Tap what begins with the text $1.
press() {
  local left top right bottom
  read -r left top right bottom < <(screen | grep -o "<node [^>]*\"$1[^>]*>" | head -1 |
    sed 's/.*bounds="\[\([0-9]*\),\([0-9]*\)\]\[\([0-9]*\),\([0-9]*\)\]".*/\1 \2 \3 \4/')
  [ -n "$bottom" ] || { echo "Not on the screen: $1"; return 1; }
  "$adb" shell input tap $(((left + right) / 2)) $(((top + bottom) / 2))
}

# The names of the samples come out of the core.
"$adb" uninstall "$package" > /dev/null
"$adb" install "$release"
"$adb" shell am start -W -n "$package/.MainActivity"
opened=0
if shows "Loom Yard"; then
  "$adb" exec-out screencap -p > "$pictures/release-home.png"
  for name in "Loom Yard" Sales Tideline Agreement "Contract approval"; do
    press "$name" && shows '"Back"' || break
    sleep 5
    "$adb" exec-out screencap -p > "$pictures/release-${name// /-}.png"
    # An empty page has a handful of colours.
    "$adb" exec-out screencap | python3 -c '
import struct, sys
raw = sys.stdin.buffer.read()
width, height = struct.unpack("<II", raw[:8])
pixels = len(raw) - width * height * 4
seen = {raw[at:at + 4] for y in range(height // 4, height * 3 // 4, 5)
        for at in range(pixels + y * width * 4, pixels + (y + 1) * width * 4, 20)}
sys.exit(len(seen) <= 20)' || { echo "Nothing is drawn: $name"; break; }
    # The whole process must stay below the 180 MiB of the design.
    memory="$("$adb" shell dumpsys meminfo "$package" | tr -d '\r' | sed -n '/App Summary/,/TOTAL/p')"
    printf '%s\n%s\n' "$name" "$memory" >> "$pictures/release-memory.txt"
    total="$(sed -n 's/^ *TOTAL[A-Z ]*: *\([0-9]*\).*/\1/p' <<< "$memory")"
    echo "$name: $((total / 1024)) MiB"
    [ "$total" -gt 0 ] && [ "$total" -le $((180 * 1024)) ] || { echo "More than 180 MiB"; break; }
    "$adb" shell input keyevent BACK
    shows "Open a file" || break
    opened=$((opened + 1))
  done
fi
"$adb" logcat -d -s AndroidRuntime:E DEBUG:F libc:F > "$pictures/release-crashes.txt" || true
echo "The release build opened $opened of 5 samples"

# The runner reports failures only in its text.
grep -q '^OK (' "$pictures/result.txt"
test "$opened" = 5

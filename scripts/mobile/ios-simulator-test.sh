#!/usr/bin/env bash
# Use independent products, test bundles, crash snapshots and pictures for each configuration.
set -euo pipefail
mode="$1"
case "$mode" in Debug|Release) ;; *) exit 2 ;; esac
metrics=scripts/ci/app_metrics.py
result="$RUNNER_TEMP/$mode.xcresult"
reports="$RUNNER_TEMP/$mode-reports.json"
pictures="pictures/$mode"
build=(-project apps/ios/App/Maktab.xcodeproj -scheme Maktab -configuration "$mode"
       -destination "id=$PHONE" -derivedDataPath "$RUNNER_TEMP/simulator-$mode"
       -parallel-testing-enabled NO CODE_SIGN_IDENTITY=-)
xcodebuild build-for-testing -quiet "${build[@]}"
python3 "$metrics" ios-before "$reports" "$PHONE"
status=0
xcodebuild test-without-building "${build[@]}" -resultBundlePath "$result" || status=$?
# Extract evidence and look for reports even if XCTest failed or the app died.
mkdir -p pictures
if xcrun xcresulttool export attachments --path "$result" --output-path "$pictures"; then
  python3 "$metrics" ios-memory "$mode" "$pictures" || status=1
  python3 scripts/mobile/ios_pictures.py "$pictures" || status=1
else
  status=1
fi
python3 "$metrics" ios-after "$reports" "$PHONE" || status=1
exit "$status"

#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
output="${1:-$root/../libclash/ios/ConcordIOS.xcframework}"

deployment_target="${IPHONEOS_DEPLOYMENT_TARGET:-15.0}"
min_version="-miphoneos-version-min=$deployment_target"
export IPHONEOS_DEPLOYMENT_TARGET="$deployment_target"
export CMAKE_OSX_DEPLOYMENT_TARGET="$deployment_target"
export CFLAGS="${CFLAGS:+$CFLAGS }$min_version"
export CXXFLAGS="${CXXFLAGS:+$CXXFLAGS }$min_version"
export ASMFLAGS="${ASMFLAGS:+$ASMFLAGS }$min_version"

cd "$root"
cargo build --locked --release -p concord-ios --target aarch64-apple-ios
mkdir -p "$(dirname "$output")"
rm -rf "$output"
xcodebuild -create-xcframework \
  -library "$target_dir/aarch64-apple-ios/release/libconcord_ios.a" \
  -headers "$root/bins/ios/include" \
  -output "$output"

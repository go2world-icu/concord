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

ca_bundle="${CA_BUNDLE:-cacert-2026-09-25.pem}"
ca_bundle_sha256="${CA_BUNDLE_SHA256:-a41b5d356aea97a529fe27e0f7316d2f9d946d75927476cf9cf1b90637d00505}"
ca_file="$root/assets/ca-certificates.crt"
restore_ca=false
restore_ca_file() {
  if [[ "$restore_ca" == true ]]; then
    : > "$ca_file"
  fi
}
trap restore_ca_file EXIT
if [[ ! -s "$ca_file" ]]; then
  restore_ca=true
  curl -fsSL --retry 3 -o "$ca_file" "https://curl.se/ca/$ca_bundle"
fi
echo "$ca_bundle_sha256  $ca_file" | shasum -a 256 -c -

cd "$root"
cargo build --locked --release -p concord-ios --target aarch64-apple-ios
mkdir -p "$(dirname "$output")"
rm -rf "$output"
xcodebuild -create-xcframework \
  -library "$target_dir/aarch64-apple-ios/release/libconcord_ios.a" \
  -headers "$root/bins/ios/include" \
  -output "$output"

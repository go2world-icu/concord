#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
output="${1:-$root/../libclash/ios/ConcordIOS.xcframework}"

deployment_target="${IPHONEOS_DEPLOYMENT_TARGET:-15.0}"
base_cflags="${CFLAGS:-}"
base_cxxflags="${CXXFLAGS:-}"
base_asmflags="${ASMFLAGS:-}"
export IPHONEOS_DEPLOYMENT_TARGET="$deployment_target"
export CMAKE_OSX_DEPLOYMENT_TARGET="$deployment_target"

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
certificate_count="$(grep -c '^-----BEGIN CERTIFICATE-----$' "$ca_file" || true)"
if [[ "$certificate_count" -lt 1 ]]; then
  echo "CA bundle $ca_file contains no PEM certificates" >&2
  exit 1
fi
echo "CA bundle: $certificate_count certificates"

cd "$root"
target=aarch64-apple-ios
export SDKROOT="$(xcrun --sdk iphoneos --show-sdk-path)"
export IPHONEOS_DEPLOYMENT_TARGET="$deployment_target"
min_version="-miphoneos-version-min=$deployment_target"
export CFLAGS="${base_cflags:+$base_cflags }$min_version"
export CXXFLAGS="${base_cxxflags:+$base_cxxflags }$min_version"
export ASMFLAGS="${base_asmflags:+$base_asmflags }$min_version"
CONCORD_TSNET_REQUIRED=1 cargo build --locked --release -p concord-ios-host --target "$target"
mkdir -p "$(dirname "$output")"
rm -rf "$output"
xcodebuild -create-xcframework \
  -library "$target_dir/$target/release/libconcord_ios_host.a" \
  -headers "$root/bins/ios-host/include" \
  -output "$output"

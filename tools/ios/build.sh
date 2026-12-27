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
targets=(aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios)
for target in "${targets[@]}"; do
  case "$target" in
    *-sim|x86_64-apple-ios)
      sdk=iphonesimulator
      min_version="-mios-simulator-version-min=$deployment_target"
      ;;
    *)
      sdk=iphoneos
      min_version="-miphoneos-version-min=$deployment_target"
      ;;
  esac
  export SDKROOT="$(xcrun --sdk "$sdk" --show-sdk-path)"
  export IPHONEOS_DEPLOYMENT_TARGET="$deployment_target"
  export CFLAGS="${base_cflags:+$base_cflags }$min_version"
  export CXXFLAGS="${base_cxxflags:+$base_cxxflags }$min_version"
  export ASMFLAGS="${base_asmflags:+$base_asmflags }$min_version"
  CONCORD_TSNET_REQUIRED=1 cargo build --locked --release -p concord-ios-host --target "$target"
done
mkdir -p "$(dirname "$output")"
rm -rf "$output"
simulator_dir="$target_dir/ios-simulator"
mkdir -p "$simulator_dir"
simulator_lib="$simulator_dir/libconcord_ios_host.a"
lipo -create \
  "$target_dir/aarch64-apple-ios-sim/release/libconcord_ios_host.a" \
  "$target_dir/x86_64-apple-ios/release/libconcord_ios_host.a" \
  -output "$simulator_lib"
xcodebuild -create-xcframework \
  -library "$target_dir/aarch64-apple-ios/release/libconcord_ios_host.a" \
  -headers "$root/bins/ios-host/include" \
  -library "$simulator_lib" \
  -headers "$root/bins/ios-host/include" \
  -output "$output"

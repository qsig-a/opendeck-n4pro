#!/usr/bin/env bash
# Builds and signs the macOS executable. Must run on a Mac: binaries that were
# cross-built and merged elsewhere can end up with a signature macOS rejects.
#
#   scripts/build-mac.sh              this Mac's architecture only
#   scripts/build-mac.sh --universal  Intel + Apple silicon (needs rustup targets)
set -euo pipefail
cd "$(dirname "$0")/.."

export MACOSX_DEPLOYMENT_TARGET=11.3
target_dir=${CARGO_TARGET_DIR:-target}
output=build/binaries/opendeck-n4pro-mac
mkdir -p build/binaries

if [[ "${1:-}" == --universal ]]; then
    slices=()
    for target in x86_64-apple-darwin aarch64-apple-darwin; do
        cargo build --release --locked --target "$target"
        slices+=("$target_dir/$target/release/opendeck-n4pro")
    done
    lipo -create "${slices[@]}" -output "$output"
    lipo "$output" -verify_arch x86_64 arm64
else
    cargo build --release --locked
    # Replace the file, because macOS caches signatures of executables it has run.
    rm -f "$output"
    cp "$target_dir/release/opendeck-n4pro" "$output"
fi

codesign --force --sign - "$output"
codesign --verify --strict --all-architectures "$output"

# macOS kills executables with a bad signature at launch (status 137). Without
# OpenDeck's arguments the plugin exits by itself with another status.
status=0
"$output" >/dev/null 2>&1 || status=$?
if (( status >= 126 )); then
    echo "The executable does not launch (status $status)" >&2
    exit 1
fi
echo "Built $output"

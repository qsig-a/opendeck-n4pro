#!/usr/bin/env bash
# Packages the binaries in build/binaries for installing on this computer.
# Unlike a release, the archive may lack other platforms.
set -euo pipefail
cd "$(dirname "$0")/.."

id=com.github.qsig-a.opendeck-n4pro.sdPlugin
archive=$PWD/build/opendeck-n4pro-local.plugin.zip
stage=$(mktemp -d)
trap 'rm -r -- "$stage"' EXIT

mkdir "$stage/$id"
cp -R manifest.json assets build/binaries/opendeck-n4pro-* "$stage/$id/"
rm -f "$archive"
(cd "$stage" && zip -qr "$archive" "$id")
echo "Packaged $archive"

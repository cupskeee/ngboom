#!/bin/bash
# Build dist/Ngboom.app around the release CLI and sign it ad hoc. Never launches it.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
app="$root/dist/Ngboom.app"
cd "$root"

target=${CARGO_TARGET_DIR:-$root/target}
cargo build --release --package ngboom-cli --target-dir "$target"
version=$(cargo pkgid --package ngboom-cli)
version=${version##*[@#]}

rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp "$target/release/ngboom" "$app/Contents/MacOS/ngboom"
cp "$here/Info.plist" "$app/Contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$version" "$app/Contents/Info.plist"

codesign --force --sign - "$app"
codesign --verify --strict "$app"
echo "$app ($version)"

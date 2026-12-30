#!/bin/bash
# Build dist/Ngboom.app, the menu bar app, and sign it ad hoc. Never launches it.
# `bundle.sh cli` builds dist/Ngboom CLI.app around the command instead.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
cd "$root"

case "${1:-app}" in
app) name="Ngboom" package=ngboom-app program=ngboom-app id=io.github.ngboom ;;
cli) name="Ngboom CLI" package=ngboom-cli program=ngboom id=io.github.ngboom.cli ;;
*) echo "usage: bundle.sh [app|cli]" >&2 && exit 2 ;;
esac
app="$root/dist/$name.app"

target=${CARGO_TARGET_DIR:-$root/target}
cargo build --release --package "$package" --target-dir "$target"
version=$(cargo pkgid --package "$package")
version=${version##*[@#]}

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$target/release/$program" "$app/Contents/MacOS/$program"
cp LICENSE-MIT LICENSE-APACHE "$app/Contents/Resources/"
if [ "$package" = ngboom-app ]; then
    cp crates/ngboom-app/fonts/OFL*.txt "$app/Contents/Resources/"
fi
plist="$app/Contents/Info.plist"
cp "$here/Info.plist" "$plist"
plutil -replace CFBundleName -string "$name" "$plist"
plutil -replace CFBundleExecutable -string "$program" "$plist"
plutil -replace CFBundleIdentifier -string "$id" "$plist"
plutil -replace CFBundleShortVersionString -string "$version" "$plist"
plutil -replace CFBundleVersion -string "$version" "$plist"

codesign --force --sign - "$app"
codesign --verify --strict "$app"
echo "$app ($version)"

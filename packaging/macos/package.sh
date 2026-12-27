#!/usr/bin/env bash
# Apple Silicon app and DMG. Run on a Mac with the arm64 release binary built.
set -euo pipefail
version=${1:?usage: package.sh VERSION [OUTPUT_DIR]}
out=${2:-dist}
root=$(cd "$(dirname "$0")/../.." && pwd)
mkdir -p "$out"
out=$(cd "$out" && pwd)
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
app="$stage/mdeditor.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$root/target/aarch64-apple-darwin/release/mdeditor" "$app/Contents/MacOS/mdeditor"
cp "$root/target/aarch64-apple-darwin/release/mdeditor-pdf" "$app/Contents/MacOS/mdeditor-pdf"
lipo "$app/Contents/MacOS/mdeditor" -verify_arch arm64
lipo "$app/Contents/MacOS/mdeditor-pdf" -verify_arch arm64
cp "$root/packaging/macos/Info.plist" "$app/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" "$app/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $version" "$app/Contents/Info.plist"
mkdir "$stage/icon.iconset"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$root/assets/icon.png" --out "$stage/icon.iconset/icon_${size}x${size}.png" >/dev/null
    twice=$((size * 2))
    sips -z "$twice" "$twice" "$root/assets/icon.png" --out "$stage/icon.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$stage/icon.iconset" -o "$app/Contents/Resources/mdeditor.icns"
cp "$root/README.md" "$app/Contents/Resources/"
cp "$root/docs/releases.md" "$app/Contents/Resources/RELEASES.md"
identity=${MACOS_SIGN_IDENTITY:--}
if [[ $identity == - ]]; then
    codesign --force --sign - "$app/Contents/MacOS/mdeditor-pdf"
    codesign --force --sign - "$app"
else
    codesign --force --options runtime --timestamp --sign "$identity" "$app/Contents/MacOS/mdeditor-pdf"
    codesign --force --options runtime --timestamp --sign "$identity" "$app"
fi
codesign --verify --deep --strict "$app"
"$app/Contents/MacOS/mdeditor" --help
"$app/Contents/MacOS/mdeditor-pdf" --help
ln -s /Applications "$stage/Applications"
# Only app + Applications symlink belong in the mounted image.
rm -rf "$stage/icon.iconset"
dmg="$out/mdeditor-v$version-macos-arm64.dmg"
hdiutil create -volname mdeditor -srcfolder "$stage" -ov -format UDZO "$dmg"
if [[ $identity != - ]]; then
    codesign --timestamp --sign "$identity" "$dmg"
    notary_args=(--keychain-profile mdeditor-notary)
    if [[ -n ${MACOS_KEYCHAIN:-} ]]; then notary_args+=(--keychain "$MACOS_KEYCHAIN"); fi
    xcrun notarytool submit "$dmg" "${notary_args[@]}" --wait
    xcrun stapler staple "$dmg"
    xcrun stapler validate "$dmg"
fi
# Verify the actual distribution artifact, not just its staging directory.
mount=$(mktemp -d)
hdiutil attach "$dmg" -nobrowse -readonly -mountpoint "$mount"
trap 'hdiutil detach "$mount" >/dev/null || true; rmdir "$mount"; rm -rf "$stage"' EXIT
codesign --verify --deep --strict "$mount/mdeditor.app"
"$mount/mdeditor.app/Contents/MacOS/mdeditor" --help
"$mount/mdeditor.app/Contents/MacOS/mdeditor-pdf" --help
if [[ $identity != - ]]; then
    spctl --assess --type execute --verbose "$mount/mdeditor.app"
fi

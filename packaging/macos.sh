#!/bin/sh
# Makes a macOS package from a wisp binary: packaging/macos.sh BINARY OUTPUT.pkg
# It installs /Applications/wisp.app and links /usr/local/bin/wisp to the program inside.
set -eu
binary=$1
out=$2
source=$(cd "$(dirname "$0")/.." && pwd)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$source/Cargo.toml" | head -n 1)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
app="$tmp/root/Applications/wisp.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$tmp/root/usr/local/bin"
install -m755 "$binary" "$app/Contents/MacOS/wisp"
cp "$source/LICENSE" "$app/Contents/Resources/"
ln -s /Applications/wisp.app/Contents/MacOS/wisp "$tmp/root/usr/local/bin/wisp"
cat > "$app/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>wisp</string>
  <key>CFBundleDisplayName</key><string>wisp</string>
  <key>CFBundleIdentifier</key><string>io.github.aaronytdev.wisp</string>
  <key>CFBundleExecutable</key><string>wisp</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
P
# Apple processors only run signed programs. "-" signs without an identity.
codesign --force --sign - "$app"
# Otherwise the installer would update a copy of wisp.app elsewhere instead of installing this one.
pkgbuild --analyze --root "$tmp/root" "$tmp/parts.plist"
plutil -replace 0.BundleIsRelocatable -bool NO "$tmp/parts.plist"
pkgbuild --root "$tmp/root" --component-plist "$tmp/parts.plist" --identifier io.github.aaronytdev.wisp --version "$version" --install-location / "$out"

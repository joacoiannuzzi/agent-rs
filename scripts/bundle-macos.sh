#!/bin/sh
# Builds target/bundle/agent-rs.app, a macOS app bundle holding a universal
# (arm64 and x86_64) release binary.
# Usage: scripts/bundle-macos.sh [--native]
#   --native  builds for this Mac's architecture only, which is quicker.
# AGENT_RS_SIGN_IDENTITY, when set, names the identity to sign with instead
# of an ad-hoc signature.
set -eu

cd "$(dirname "$0")/.."

# On macOS, linking fails until the Xcode license is accepted; the Command
# Line Tools link fine without it.
if [ -z "${DEVELOPER_DIR:-}" ] \
    && ! xcodebuild -license check >/dev/null 2>&1 \
    && [ -d /Library/Developer/CommandLineTools ]; then
    export DEVELOPER_DIR=/Library/Developer/CommandLineTools
fi

name=agent-rs
identifier=dev.agent-rs.app
minimum_macos=11.0
# The first `version = "…"` line is the [package] one.
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
export MACOSX_DEPLOYMENT_TARGET="$minimum_macos"

case "${1:-}" in
    --native) targets="$(uname -m | sed 's/^arm64$/aarch64/')-apple-darwin" ;;
    "") targets="aarch64-apple-darwin x86_64-apple-darwin" ;;
    *)
        echo "Usage: scripts/bundle-macos.sh [--native]" >&2
        exit 2
        ;;
esac

binaries=""
for target in $targets; do
    printf '\n==> Building for %s\n' "$target"
    cargo build --release --locked --target "$target"
    binaries="$binaries target/$target/release/$name"
done

app="target/bundle/$name.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
# shellcheck disable=SC2086 # one argument per binary
lipo -create $binaries -output "$app/Contents/MacOS/$name"
printf 'APPL????' >"$app/Contents/PkgInfo"
# Made from assets/icon.svg by scripts/make-icon.sh.
cp assets/icon.icns "$app/Contents/Resources/AppIcon.icns"
cat >"$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleDisplayName</key>
	<string>$name</string>
	<key>CFBundleIconFile</key>
	<string>AppIcon</string>
	<key>CFBundleExecutable</key>
	<string>$name</string>
	<key>CFBundleIdentifier</key>
	<string>$identifier</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>$name</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>$version</string>
	<key>CFBundleVersion</key>
	<string>$version</string>
	<key>LSApplicationCategoryType</key>
	<string>public.app-category.developer-tools</string>
	<key>LSMinimumSystemVersion</key>
	<string>$minimum_macos</string>
	<key>NSHighResolutionCapable</key>
	<true/>
</dict>
</plist>
EOF
plutil -lint "$app/Contents/Info.plist" >/dev/null
# An ad-hoc signature seals the bundle so an unsigned download isn't reported
# as damaged; the release workflow signs it again with a real identity.
# macOS ties privacy permissions (Accessibility, Screen Recording) to the
# signature, and an ad-hoc one changes with every build: set
# AGENT_RS_SIGN_IDENTITY to a code signing identity (see
# `security find-identity -v -p codesigning`) to keep them across rebuilds.
codesign --force --sign "${AGENT_RS_SIGN_IDENTITY:--}" "$app"

printf '\n==> Built %s (%s)\n' "$app" "$(lipo -archs "$app/Contents/MacOS/$name")"

#!/usr/bin/env bash
# Assemble an unsigned Desktop Rust .app directory from an already-built binary.
#
# This script only lays out the bundle and writes metadata. It does not sign,
# harden, notarize, or prove that the result launches on macOS. See ADR-0004.
set -euo pipefail

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
REPO_ROOT=$(CDPATH= cd -- "$SCRIPT_DIR/../.." && pwd)

APP_NAME="Desktop Rust"
EXECUTABLE_NAME="ghd-desktop"
BUNDLE_ID="io.github.pangu-cn.desktop-rust"
MIN_MACOS="12.0"
VERSION=""
BINARY="$REPO_ROOT/target/release/ghd-desktop"
OUTPUT_DIR="$REPO_ROOT/packaging/.artifacts/macos"
ICON="$REPO_ROOT/packaging/icons/desktop-rust.icns"

usage() {
    cat <<'EOF'
Usage: packaging/macos/bundle.sh [options]

Build an unsigned "Desktop Rust.app" directory. Must be run on macOS for a
releasable Mach-O bundle; on other hosts it warns and only assembles the layout.

Options:
  --binary PATH       Mach-O executable to wrap
                      (default: <repo>/target/release/ghd-desktop)
  --output DIR        Parent directory for "Desktop Rust.app"
                      (default: <repo>/packaging/.artifacts/macos)
  --version VERSION   Must match [workspace.package].version in Cargo.toml
  --bundle-id ID      CFBundleIdentifier (default: io.github.pangu-cn.desktop-rust)
  --min-macos VERSION Proposed LSMinimumSystemVersion (default: 12.0)
  --icon PATH         .icns file (default: packaging/icons/desktop-rust.icns)
  -h, --help          Show this help

The default bundle identifier is provisional: confirm ownership and freeze it
before Developer ID signing, notarization, or any update scheme. The minimum
macOS value is a policy placeholder and has not been validated on old systems.
The script does not accept or produce signing credentials.
EOF
}

die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

warn() {
    printf 'warning: %s\n' "$*" >&2
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --binary)
            [ "$#" -ge 2 ] || die "--binary needs a value"
            BINARY=$2
            shift 2
            ;;
        --output)
            [ "$#" -ge 2 ] || die "--output needs a value"
            OUTPUT_DIR=$2
            shift 2
            ;;
        --version)
            [ "$#" -ge 2 ] || die "--version needs a value"
            VERSION=$2
            shift 2
            ;;
        --bundle-id)
            [ "$#" -ge 2 ] || die "--bundle-id needs a value"
            BUNDLE_ID=$2
            shift 2
            ;;
        --min-macos)
            [ "$#" -ge 2 ] || die "--min-macos needs a value"
            MIN_MACOS=$2
            shift 2
            ;;
        --icon)
            [ "$#" -ge 2 ] || die "--icon needs a value"
            ICON=$2
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            printf 'error: unknown argument: %s\n\n' "$1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

read_workspace_version() {
    awk '
        /^\[workspace\.package\]/ { in_section = 1; next }
        /^\[/ { in_section = 0 }
        in_section && /^[[:space:]]*version[[:space:]]*=/ {
            if (match($0, /"[^"]+"/)) {
                print substr($0, RSTART + 1, RLENGTH - 2)
                exit
            }
        }
    ' "$REPO_ROOT/Cargo.toml"
}

CARGO_VERSION=$(read_workspace_version)
[ -n "$CARGO_VERSION" ] || die "could not read [workspace.package].version from Cargo.toml"
if [ -z "$VERSION" ]; then
    VERSION=$CARGO_VERSION
fi
if [ "$VERSION" != "$CARGO_VERSION" ]; then
    die "refusing to label the bundle '$VERSION': workspace version is '$CARGO_VERSION'; bump Cargo.toml first"
fi
printf '%s\n' "$VERSION" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$' \
    || die "unsupported version string: $VERSION"

# CFBundleVersion is numeric (up to three period-separated integers). The
# human-facing prerelease suffix stays in CFBundleShortVersionString.
BUILD_VERSION=${VERSION%%-*}
BUILD_VERSION=${BUILD_VERSION%%+*}
printf '%s\n' "$BUILD_VERSION" | grep -Eq '^[0-9]+(\.[0-9]+){0,2}$' \
    || die "version does not yield a numeric CFBundleVersion: $VERSION"
printf '%s\n' "$MIN_MACOS" | grep -Eq '^[0-9]+(\.[0-9]+){0,2}$' \
    || die "invalid --min-macos value: $MIN_MACOS"
printf '%s\n' "$BUNDLE_ID" | grep -Eq '^[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$' \
    || die "invalid --bundle-id value: $BUNDLE_ID"

[ -f "$BINARY" ] || die "binary not found: $BINARY"
[ -s "$BINARY" ] || die "binary is empty: $BINARY"
[ -f "$ICON" ] || die "icon not found: $ICON"

case "$OUTPUT_DIR" in
    /*) ;;
    *) OUTPUT_DIR="$PWD/$OUTPUT_DIR" ;;
esac
APP_DIR="$OUTPUT_DIR/$APP_NAME.app"

if [ "$(uname -s)" = "Darwin" ]; then
    FILE_DESCRIPTION=$(file -b "$BINARY")
    case "$FILE_DESCRIPTION" in
        *Mach-O*) ;;
        *) die "not a Mach-O executable: $BINARY ($FILE_DESCRIPTION)" ;;
    esac
    BINARY_ARCHS=$(lipo -archs "$BINARY" 2>/dev/null || true)
    [ -n "$BINARY_ARCHS" ] || die "lipo could not report architectures for $BINARY"
else
    warn "host is not macOS; skipping Mach-O/lipo validation and assembling layout only"
    BINARY_ARCHS="not checked (non-macOS host)"
fi

if [ -e "$APP_DIR" ]; then
    rm -rf -- "$APP_DIR"
fi
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp "$BINARY" "$APP_DIR/Contents/MacOS/$EXECUTABLE_NAME"
chmod 755 "$APP_DIR/Contents/MacOS/$EXECUTABLE_NAME"
cp "$ICON" "$APP_DIR/Contents/Resources/AppIcon.icns"
cp "$REPO_ROOT/LICENSE" "$APP_DIR/Contents/Resources/LICENSE"
printf 'APPL????' > "$APP_DIR/Contents/PkgInfo"

# Validate every value interpolated into XML and escape the display name. The
# executable name is a fixed basename; versions and bundle id are validated above.
case "$APP_NAME" in
    *'&'*|*'<'*|*'>'*|*'"'*|*"'"*) die "app name contains XML metacharacters" ;;
esac

cat > "$APP_DIR/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleDisplayName</key>
	<string>$APP_NAME</string>
	<key>CFBundleExecutable</key>
	<string>$EXECUTABLE_NAME</string>
	<key>CFBundleIconFile</key>
	<string>AppIcon</string>
	<key>CFBundleIdentifier</key>
	<string>$BUNDLE_ID</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>$APP_NAME</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>$VERSION</string>
	<key>CFBundleSignature</key>
	<string>????</string>
	<key>CFBundleVersion</key>
	<string>$BUILD_VERSION</string>
	<key>LSApplicationCategoryType</key>
	<string>public.app-category.developer-tools</string>
	<key>LSMinimumSystemVersion</key>
	<string>$MIN_MACOS</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSPrincipalClass</key>
	<string>NSApplication</string>
</dict>
</plist>
EOF

printf 'Bundle: %s\n' "$APP_DIR"
printf 'Version: %s (CFBundleVersion %s)\n' "$VERSION" "$BUILD_VERSION"
printf 'Bundle identifier: %s\n' "$BUNDLE_ID"
printf 'Architectures: %s\n' "$BINARY_ARCHS"
printf 'Proposed LSMinimumSystemVersion: %s (not validated)\n' "$MIN_MACOS"
printf 'Signature: NONE (unsigned skeleton; no hardened runtime, notarization, or Gatekeeper check)\n'
printf 'Signing/notarization is intentionally not run here. packaging/macos/sign-and-notarize.sh is an unvalidated skeleton.\n'

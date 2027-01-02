#!/usr/bin/env bash
# UNVALIDATED SKELETON - NOT RUN ON macOS OR AGAINST APPLE'S NOTARY SERVICE.
#
# This file documents the intended Developer ID flow in executable form. It is
# NOT wired into CI, has never signed a real .app here, and must not be treated
# as release-ready until tested by a maintainer with Apple Developer Program
# membership, a Developer ID Application certificate, and notarization
# credentials. It handles only the single-executable bundle produced by
# bundle.sh today. If frameworks, dylibs, helpers, or other nested code are
# added, sign each nested item inside-out first (and revisit this script);
# Apple discourages relying on --deep for signing.
#
# Prerequisites (documented, not verified by this spike):
#   * Apple Developer Program membership and a "Developer ID Application"
#     certificate plus its private key in the login keychain.
#   * An app-specific password / API key / App Store Connect key stored as a
#     notarytool keychain profile, for example:
#       xcrun notarytool store-credentials "desktop-rust-notary" \
#         --apple-id "you@example.com" --team-id "TEAMID" --password "app-specific-password"
#   * An Apple silicon / macOS host with Xcode command line tools and network.
#
# Usage:
#   packaging/macos/sign-and-notarize.sh \
#     --app "packaging/.artifacts/macos/Desktop Rust.app" \
#     --identity "Developer ID Application: Example Name (TEAMID)" \
#     --notary-profile "desktop-rust-notary" \
#     --output-zip "packaging/.artifacts/macos/Desktop-Rust-0.1.0-macos-unsigned-to-be-signed.zip" \
#     [--entitlements PATH] [--dry-run]
#
# The --dry-run mode only prints commands; it does not inspect or sign anything.
set -euo pipefail

APP=""
IDENTITY=""
NOTARY_PROFILE=""
OUTPUT_ZIP=""
ENTITLEMENTS=""
DRY_RUN=0

usage() {
    cat <<'EOF'
Unvalidated signing/notarization skeleton. Read the header before using it.

Required:
  --app PATH             Signed-candidate "Desktop Rust.app" from bundle.sh
  --identity NAME        Developer ID Application identity for codesign
  --notary-profile NAME  notarytool keychain profile
  --output-zip PATH      Final stapled distribution zip to create
Optional:
  --entitlements PATH    Entitlements plist passed to codesign (none by default)
  --dry-run              Print the documented command sequence without running it
  -h, --help             Show this help

This script does not create certificates, keychain profiles, or App Store
Connect API keys, and it has not been validated against Apple's services.
EOF
}

die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --app)
            [ "$#" -ge 2 ] || die "--app needs a value"
            APP=$2
            shift 2
            ;;
        --identity)
            [ "$#" -ge 2 ] || die "--identity needs a value"
            IDENTITY=$2
            shift 2
            ;;
        --notary-profile)
            [ "$#" -ge 2 ] || die "--notary-profile needs a value"
            NOTARY_PROFILE=$2
            shift 2
            ;;
        --output-zip)
            [ "$#" -ge 2 ] || die "--output-zip needs a value"
            OUTPUT_ZIP=$2
            shift 2
            ;;
        --entitlements)
            [ "$#" -ge 2 ] || die "--entitlements needs a value"
            ENTITLEMENTS=$2
            shift 2
            ;;
        --dry-run)
            DRY_RUN=1
            shift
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

for required_name in APP IDENTITY NOTARY_PROFILE OUTPUT_ZIP; do
    eval "required_value=\${$required_name}"
    [ -n "$required_value" ] || die "--$(printf '%s' "$required_name" | tr 'A-Z_' 'a-z-') is required"
done

run() {
    if [ "$DRY_RUN" -eq 1 ]; then
        printf 'DRY-RUN:'
        printf ' %q' "$@"
        printf '\n'
        return 0
    fi
    "$@"
}

if [ "$DRY_RUN" -eq 0 ]; then
    [ "$(uname -s)" = "Darwin" ] || die "signing/notarization requires macOS (use --dry-run to print the plan)"
    for tool_name in codesign ditto spctl security xcrun; do
        command -v "$tool_name" >/dev/null 2>&1 || die "required tool not found: $tool_name"
    done
    [ -d "$APP" ] || die "app bundle not found: $APP"
    [ -f "$APP/Contents/Info.plist" ] || die "Info.plist not found in $APP"
    [ -x "$APP/Contents/MacOS/ghd-desktop" ] || die "main executable missing or not executable in $APP"
    if [ -n "$ENTITLEMENTS" ] && [ ! -f "$ENTITLEMENTS" ]; then
        die "entitlements file not found: $ENTITLEMENTS"
    fi
    if ! security find-identity -v -p codesigning | grep -Fq "$IDENTITY"; then
        die "codesigning identity not found in keychain: $IDENTITY"
    fi
    command -v xcrun >/dev/null 2>&1 && xcrun --find notarytool >/dev/null 2>&1 \
        || die "xcrun notarytool is not available"
fi

SIGN_ARGS=(--force --options runtime --timestamp --sign "$IDENTITY")
if [ -n "$ENTITLEMENTS" ]; then
    SIGN_ARGS+=(--entitlements "$ENTITLEMENTS")
fi

# 1. Sign with the hardened runtime and a secure timestamp. This bundle has no
#    nested frameworks today; only the main executable and the outer bundle are
#    signed. Add inside-out signing for nested code before shipping frameworks.
run codesign "${SIGN_ARGS[@]}" "$APP/Contents/MacOS/ghd-desktop"
run codesign "${SIGN_ARGS[@]}" "$APP"
run codesign --verify --deep --strict --verbose=2 "$APP"
run codesign --display --verbose=4 "$APP"

# 2. Submit a zip of the signed app to Apple's notary service and wait. This is
#    a network operation and requires a valid notarytool keychain profile.
TEMP_ZIP="$OUTPUT_ZIP.notarization.zip"
run mkdir -p "$(dirname -- "$OUTPUT_ZIP")"
run rm -f "$TEMP_ZIP" "$OUTPUT_ZIP"
run ditto -c -k --keepParent "$APP" "$TEMP_ZIP"
run xcrun notarytool submit "$TEMP_ZIP" --keychain-profile "$NOTARY_PROFILE" --wait

# 3. Accept only a successful submission, then staple and verify the ticket.
#    notarytool must exit successfully; inspect its reported status as well.
run xcrun stapler staple "$APP"
run xcrun stapler validate "$APP"
run spctl --assess --type execute --verbose=4 "$APP"

# 4. Re-zip the stapled app for distribution.
run rm -f "$OUTPUT_ZIP"
run ditto -c -k --keepParent "$APP" "$OUTPUT_ZIP"

if [ "$DRY_RUN" -eq 1 ]; then
    printf '\nDry run only. No signature, notarization submission, or artifact was produced.\n'
else
    printf 'Finished the unvalidated skeleton flow. Review notarytool output and verify the stapled zip on a clean Mac.\n'
fi

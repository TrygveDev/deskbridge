#!/usr/bin/env bash
# Builds Deskbridge.app (universal: Apple silicon + Intel) and Deskbridge-<version>-macos-universal.dmg.
#
#   packaging/macos/build-dmg.sh            from the repository root, on a Mac with Xcode's tools
#
# Signing and notarization happen only when their secrets are set; without them the app and the
# .dmg are ad-hoc signed, and the log says so.
#
#   Signing (Developer ID Application certificate):
#     MACOS_SIGNING_IDENTITY      e.g. "Developer ID Application: Jane Doe (AB12CD34EF)"
#     MACOS_CERTIFICATE           base64 of the certificate + private key exported as .p12 (CI);
#                                 leave unset to use one already in your login keychain
#     MACOS_CERTIFICATE_PASSWORD  the .p12's password
#   Notarization (needs signing), one of:
#     APPLE_ID, APPLE_TEAM_ID, APPLE_APP_PASSWORD      Apple ID + app-specific password
#     APPLE_API_KEY, APPLE_API_KEY_ID, APPLE_API_ISSUER App Store Connect API key (.p8 text,
#                                                       base64 of it, or a path to it)
#     NOTARY_KEYCHAIN_PROFILE     a profile saved with `xcrun notarytool store-credentials`
#
#   Other:
#     VERSION   defaults to the deskbridge package version in Cargo.toml
#     OUT_DIR   where the .dmg goes (default dist)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"

log() { printf '\n==> %s\n' "$*"; }
warn() {
    if [[ -n "${GITHUB_ACTIONS:-}" ]]; then echo "::warning::$*"; else echo "WARNING: $*" >&2; fi
}

VERSION="${VERSION:-$(cargo metadata --no-deps --format-version 1 |
    python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "deskbridge"))')}"
SHORT_VERSION="${VERSION%%-*}" # CFBundleShortVersionString must be numeric
OUT_DIR="${OUT_DIR:-$ROOT/dist}"
WORK="$ROOT/target/macos-package"
APP="$WORK/Deskbridge.app"
DMG="$OUT_DIR/Deskbridge-$VERSION-macos-universal.dmg"
ENTITLEMENTS="$ROOT/packaging/macos/Deskbridge.entitlements"
TARGETS=(aarch64-apple-darwin x86_64-apple-darwin)
DMGBUILD_VERSION=2.0.0 # needs Python 3.11 or later

log "Deskbridge $VERSION"

# ---- Build ----------------------------------------------------------------------------------
export MACOSX_DEPLOYMENT_TARGET=13.0
for t in "${TARGETS[@]}"; do
    log "Building $t"
    rustup target add "$t" >/dev/null
    cargo build --release --locked -p deskbridge --target "$t"
done

# ---- Bundle ---------------------------------------------------------------------------------
log "Assembling Deskbridge.app"
rm -rf "$WORK"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$OUT_DIR"
lipo -create -output "$APP/Contents/MacOS/deskbridge" \
    target/aarch64-apple-darwin/release/deskbridge target/x86_64-apple-darwin/release/deskbridge
lipo -info "$APP/Contents/MacOS/deskbridge"
for arch in arm64 x86_64; do
    lipo "$APP/Contents/MacOS/deskbridge" -verify_arch "$arch" || { echo "missing $arch slice" >&2; exit 1; }
done
cp packaging/macos/Deskbridge.icns "$APP/Contents/Resources/Deskbridge.icns"
sed -e "s/@VERSION@/$SHORT_VERSION/g" -e "s/@BUILD@/$SHORT_VERSION/g" \
    packaging/macos/Info.plist >"$APP/Contents/Info.plist"
printf 'APPL????' >"$APP/Contents/PkgInfo"
plutil -lint "$APP/Contents/Info.plist"

# ---- Signing identity -----------------------------------------------------------------------
SIGN=0
KEYCHAIN=""
KEYCHAIN_ARGS=()
OLD_KEYCHAINS=()
cleanup() {
    if [[ -n "$KEYCHAIN" ]]; then
        if ((${#OLD_KEYCHAINS[@]})); then security list-keychains -d user -s ${OLD_KEYCHAINS[@]+"${OLD_KEYCHAINS[@]}"} || true; fi
        security delete-keychain "$KEYCHAIN" 2>/dev/null || true
    fi
    rm -f "$WORK/cert.p12" "$WORK/api-key.p8"
}
trap cleanup EXIT

if [[ -n "${MACOS_SIGNING_IDENTITY:-}" ]]; then
    SIGN=1
    if [[ -n "${MACOS_CERTIFICATE:-}" ]]; then
        log "Importing the signing certificate into a temporary keychain"
        KEYCHAIN="$WORK/signing.keychain-db"
        KEYCHAIN_PASSWORD="$(uuidgen)"
        while IFS= read -r k; do OLD_KEYCHAINS+=("$k"); done < <(security list-keychains -d user | sed 's/^ *"//; s/"$//')
        security create-keychain -p "$KEYCHAIN_PASSWORD" "$KEYCHAIN"
        security set-keychain-settings -lut 21600 "$KEYCHAIN"
        security unlock-keychain -p "$KEYCHAIN_PASSWORD" "$KEYCHAIN"
        printf '%s' "$MACOS_CERTIFICATE" | base64 --decode >"$WORK/cert.p12"
        security import "$WORK/cert.p12" -k "$KEYCHAIN" -P "${MACOS_CERTIFICATE_PASSWORD:-}" \
            -T /usr/bin/codesign -T /usr/bin/security
        rm -f "$WORK/cert.p12"
        security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$KEYCHAIN_PASSWORD" "$KEYCHAIN" >/dev/null
        security list-keychains -d user -s "$KEYCHAIN" ${OLD_KEYCHAINS[@]+"${OLD_KEYCHAINS[@]}"}
        KEYCHAIN_ARGS=(--keychain "$KEYCHAIN")
    fi
    security find-identity -v -p codesigning ${KEYCHAIN:+"$KEYCHAIN"} | grep -F "$MACOS_SIGNING_IDENTITY" >/dev/null ||
        { echo "signing identity \"$MACOS_SIGNING_IDENTITY\" not found" >&2; exit 1; }
fi

NOTARY_AUTH=()
if ((SIGN)); then
    if [[ -n "${NOTARY_KEYCHAIN_PROFILE:-}" ]]; then
        NOTARY_AUTH=(--keychain-profile "$NOTARY_KEYCHAIN_PROFILE")
    elif [[ -n "${APPLE_API_KEY:-}" && -n "${APPLE_API_KEY_ID:-}" && -n "${APPLE_API_ISSUER:-}" ]]; then
        if [[ -f "$APPLE_API_KEY" ]]; then
            key="$APPLE_API_KEY"
        else
            key="$WORK/api-key.p8"
            if [[ "$APPLE_API_KEY" == -----BEGIN* ]]; then
                printf '%s\n' "$APPLE_API_KEY" >"$key"
            else
                printf '%s' "$APPLE_API_KEY" | base64 --decode >"$key"
            fi
        fi
        NOTARY_AUTH=(--key "$key" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER")
    elif [[ -n "${APPLE_ID:-}" && -n "${APPLE_TEAM_ID:-}" && -n "${APPLE_APP_PASSWORD:-}" ]]; then
        NOTARY_AUTH=(--apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" --password "$APPLE_APP_PASSWORD")
    fi
fi

# Submits $1 to Apple's notary service and waits; fails with Apple's log if it isn't accepted.
notarize() {
    log "Notarizing $(basename "$1")"
    local out id status
    out="$(xcrun notarytool submit "$1" ${NOTARY_AUTH[@]+"${NOTARY_AUTH[@]}"} --wait --timeout 1h --output-format json)" || true
    echo "$out"
    id="$(python3 -c 'import json,sys; print(json.load(sys.stdin).get("id",""))' <<<"$out" 2>/dev/null || true)"
    status="$(python3 -c 'import json,sys; print(json.load(sys.stdin).get("status",""))' <<<"$out" 2>/dev/null || true)"
    if [[ "$status" != "Accepted" ]]; then
        [[ -n "$id" ]] && xcrun notarytool log "$id" ${NOTARY_AUTH[@]+"${NOTARY_AUTH[@]}"} || true
        echo "notarization of $(basename "$1") failed (status: ${status:-unknown})" >&2
        exit 1
    fi
}

# ---- Sign and notarize the app --------------------------------------------------------------
if ((SIGN)); then
    log "Signing Deskbridge.app with \"$MACOS_SIGNING_IDENTITY\" (hardened runtime)"
    codesign --force --timestamp --options runtime --entitlements "$ENTITLEMENTS" \
        --sign "$MACOS_SIGNING_IDENTITY" ${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"} "$APP"
else
    warn "No signing secrets (MACOS_SIGNING_IDENTITY): building an UNSIGNED (ad-hoc signed) app and .dmg. Gatekeeper will block it until people allow it, and macOS asks for Screen Recording and Accessibility again after every update."
    codesign --force --sign - "$APP"
fi
codesign --verify --strict --verbose=2 "$APP"
codesign --display --verbose=2 "$APP" 2>&1

if ((${#NOTARY_AUTH[@]})); then
    ditto -c -k --keepParent "$APP" "$WORK/Deskbridge.zip"
    notarize "$WORK/Deskbridge.zip"
    rm -f "$WORK/Deskbridge.zip"
    xcrun stapler staple "$APP"
    xcrun stapler validate "$APP"
elif ((SIGN)); then
    warn "Signed but not notarized: no APPLE_ID/APPLE_TEAM_ID/APPLE_APP_PASSWORD, APPLE_API_KEY/APPLE_API_KEY_ID/APPLE_API_ISSUER or NOTARY_KEYCHAIN_PROFILE."
fi

# ---- Disk image -----------------------------------------------------------------------------
# A styled window (background, icon positions, no toolbar) made by dmgbuild, which writes the
# Finder settings itself: no Finder scripting, so it works headless.
log "Creating $(basename "$DMG")"
# dmgbuild needs Python 3.11 or later; Apple's own python3 is older.
PYTHON=""
for c in ${PYTHON_FOR_DMGBUILD:-} python3.14 python3.13 python3.12 python3.11 python3; do
    if command -v "$c" >/dev/null && "$c" -c 'import sys; sys.exit(sys.version_info < (3, 11))' 2>/dev/null; then
        PYTHON="$c"
        break
    fi
done
[[ -n "$PYTHON" ]] || { echo "dmgbuild needs Python 3.11 or later (set PYTHON_FOR_DMGBUILD)" >&2; exit 1; }
VENV="$WORK/dmgbuild-venv"
"$PYTHON" -m venv "$VENV"
"$VENV/bin/pip" install --quiet --disable-pip-version-check "dmgbuild==$DMGBUILD_VERSION"
"$VENV/bin/dmgbuild" --version
rm -f "$DMG"
"$VENV/bin/dmgbuild" -s packaging/macos/dmg-settings.py \
    -D app="$APP" \
    -D background="$ROOT/packaging/macos/dmg/background.png" \
    -D icon="$ROOT/packaging/macos/Deskbridge.icns" \
    "Deskbridge" "$DMG"

if ((SIGN)); then
    codesign --force --timestamp --sign "$MACOS_SIGNING_IDENTITY" ${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"} "$DMG"
    codesign --verify --verbose=2 "$DMG"
    if ((${#NOTARY_AUTH[@]})); then
        notarize "$DMG"
        xcrun stapler staple "$DMG"
        xcrun stapler validate "$DMG"
    fi
else
    codesign --force --sign - "$DMG"
fi

# ---- Report ---------------------------------------------------------------------------------
log "Bundle contents"
find "$APP" -print | sed "s|^$WORK/||"
log "Info.plist"
plutil -p "$APP/Contents/Info.plist"
log "Gatekeeper assessment"
spctl --assess --type execute --verbose=4 "$APP" 2>&1 || echo "(rejected: expected unless signed and notarized)"
spctl --assess --type open --context context:primary-signature --verbose=4 "$DMG" 2>&1 ||
    echo "(rejected: expected unless signed and notarized)"
log "Disk image"
hdiutil imageinfo "$DMG" | grep -E '^Format' || true
ls -l "$DMG"
MNT="$(mktemp -d)"
if hdiutil attach -nobrowse -readonly -mountpoint "$MNT" "$DMG" >/dev/null; then
    ls -la "$MNT"
    hdiutil detach "$MNT" >/dev/null || hdiutil detach -force "$MNT" >/dev/null || true
fi
if ((SIGN)) && ((${#NOTARY_AUTH[@]})); then
    echo "Signed, notarized and stapled."
elif ((SIGN)); then
    echo "Signed with Developer ID, NOT notarized."
else
    echo "UNSIGNED (ad-hoc): no Developer ID secrets were set."
fi

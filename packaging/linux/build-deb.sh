#!/usr/bin/env bash
# Packages a built Deskbridge for Linux as deskbridge_<version>_amd64.deb and
# deskbridge-<version>-linux-x86_64.tar.gz.
#
#   cargo build --release --locked -p deskbridge
#   packaging/linux/build-deb.sh [path/to/deskbridge]      (default target/release/deskbridge)
#
# Needs dpkg-deb (and dpkg-shlibdeps from dpkg-dev, for the shared-library dependencies).
#   VERSION   defaults to the deskbridge package version in Cargo.toml
#   OUT_DIR   where the packages go (default dist)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"

BIN="${1:-target/release/deskbridge}"
VERSION="${VERSION:-$(cargo metadata --no-deps --format-version 1 |
    python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "deskbridge"))')}"
DEB_VERSION="$(echo "$VERSION" | tr - '~')" # 0.3.0-beta.1 -> 0.3.0~beta.1, which sorts before 0.3.0
OUT_DIR="${OUT_DIR:-$ROOT/dist}"
ARCH=amd64
WORK="$ROOT/target/linux-package"
PKG="$WORK/deb"
SIZES=(16 32 48 64 128 256 512)

# Libraries Deskbridge needs that the binary doesn't link directly (gpui loads Vulkan, Wayland
# and xkbcommon at run time), plus the ones it does. dpkg-shlibdeps adds anything else it links.
BASE_DEPENDS=(
    "libasound2t64 | libasound2"
    "libxkbcommon0"
    "libxkbcommon-x11-0"
    "libwayland-client0"
    "libvulkan1"
    "libfontconfig1"
    "libfreetype6"
)

rm -rf "$WORK"
mkdir -p "$PKG/DEBIAN" "$PKG/usr/bin" "$PKG/usr/share/applications" "$PKG/usr/share/doc/deskbridge" "$OUT_DIR"

install -m 0755 "$BIN" "$PKG/usr/bin/deskbridge"
strip --strip-unneeded "$PKG/usr/bin/deskbridge" 2>/dev/null || true
install -m 0644 packaging/linux/deskbridge.desktop "$PKG/usr/share/applications/deskbridge.desktop"
# AppStream metadata, for software centres: this version, dated by the commit it's built from.
METAINFO=io.github.trygvedev.deskbridge.metainfo.xml
RELEASE_DATE="$(git log -1 --format=%cs 2>/dev/null || date -u +%F)"
RELEASE_TYPE=stable
[[ "$VERSION" == *-* ]] && RELEASE_TYPE=development
mkdir -p "$PKG/usr/share/metainfo"
sed -e "s/@VERSION@/$VERSION/" -e "s/@DATE@/$RELEASE_DATE/" \
    -e "s/<release version=\"$VERSION\"/<release type=\"$RELEASE_TYPE\" version=\"$VERSION\"/" \
    "packaging/linux/$METAINFO" >"$PKG/usr/share/metainfo/$METAINFO"
chmod 0644 "$PKG/usr/share/metainfo/$METAINFO"
for s in "${SIZES[@]}"; do
    install -D -m 0644 "packaging/linux/deskbridge-$s.png" "$PKG/usr/share/icons/hicolor/${s}x${s}/apps/deskbridge.png"
done
{
    echo "Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/"
    echo "Upstream-Name: Deskbridge"
    echo "Source: https://github.com/TrygveDev/deskbridge"
    echo
    echo "Files: *"
    echo "License: MIT"
    sed 's/^$/./; s/^/ /' LICENSE
} >"$PKG/usr/share/doc/deskbridge/copyright"
chmod 0644 "$PKG/usr/share/doc/deskbridge/copyright"

# ---- Depends: the base list, plus what dpkg-shlibdeps finds (minus what the base list covers) ----
DEPENDS="$(printf '%s, ' "${BASE_DEPENDS[@]}")"
DEPENDS="${DEPENDS%, }"
if command -v dpkg-shlibdeps >/dev/null; then
    mkdir -p "$WORK/shlibs/debian"
    printf 'Source: deskbridge\n\nPackage: deskbridge\nArchitecture: any\n' >"$WORK/shlibs/debian/control"
    found="$(cd "$WORK/shlibs" && dpkg-shlibdeps -O "$PKG/usr/bin/deskbridge" 2>/dev/null | sed -n 's/^shlibs:Depends=//p')"
    echo "dpkg-shlibdeps: $found"
    covered=" $(printf '%s\n' "${BASE_DEPENDS[@]}" | tr '|' '\n' | awk '{print $1}' | tr '\n' ' ') "
    IFS=',' read -ra parts <<<"$found"
    for p in "${parts[@]}"; do
        p="$(echo "$p" | sed 's/^ *//; s/ *$//')"
        [[ -z "$p" ]] && continue
        name="${p%% *}"
        case "$covered" in *" $name "*) continue ;; esac
        # libasound2 on older releases is libasound2t64 on newer ones: the base list has both.
        [[ "$name" == libasound2* ]] && continue
        DEPENDS="$DEPENDS, $p"
    done
else
    echo "dpkg-shlibdeps not found: Depends is the base list only" >&2
fi

INSTALLED_SIZE="$(du -sk --exclude=DEBIAN "$PKG" | cut -f1)"
cat >"$PKG/DEBIAN/control" <<EOF
Package: deskbridge
Version: $DEB_VERSION
Architecture: $ARCH
Maintainer: Deskbridge contributors <57544728+TrygveDev@users.noreply.github.com>
Installed-Size: $INSTALLED_SIZE
Depends: $DEPENDS
Recommends: tailscale
Section: net
Priority: optional
Homepage: https://github.com/TrygveDev/deskbridge
Description: use your other computers from this one, over Tailscale
 Deskbridge shows another computer's screen in a window and sends it this
 computer's keyboard, mouse and sound, with low latency, over your Tailscale
 network. It can also share this computer with your other ones.
 .
 Tailscale (https://tailscale.com/download/linux) must be installed and
 signed in on every computer.
EOF

DEB="$OUT_DIR/deskbridge_${VERSION}_${ARCH}.deb"
dpkg-deb --root-owner-group -Zxz --build "$PKG" "$DEB"

# ---- Tarball ----------------------------------------------------------------------------------
TARNAME="deskbridge-$VERSION-linux-x86_64"
TARDIR="$WORK/$TARNAME"
mkdir -p "$TARDIR"
install -m 0755 "$PKG/usr/bin/deskbridge" "$TARDIR/deskbridge"
install -m 0644 packaging/linux/deskbridge.desktop "$TARDIR/deskbridge.desktop"
install -m 0644 packaging/linux/deskbridge-512.png "$TARDIR/deskbridge.png"
install -m 0644 "$PKG/usr/share/metainfo/$METAINFO" "$TARDIR/$METAINFO"
install -m 0644 LICENSE "$TARDIR/LICENSE"
install -m 0644 README.md "$TARDIR/README.md"
TGZ="$OUT_DIR/$TARNAME.tar.gz"
tar -C "$WORK" --owner=0 --group=0 -czf "$TGZ" "$TARNAME"

echo
echo "==> $(basename "$DEB")"
dpkg-deb -I "$DEB"
echo
dpkg-deb -c "$DEB"
echo
echo "==> $(basename "$TGZ")"
tar -tzvf "$TGZ"
echo
ls -l "$DEB" "$TGZ"

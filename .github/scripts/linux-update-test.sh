#!/usr/bin/env bash
# Tests the in-app update path of an installed .deb (release.yml runs it after installing one).
#
#   linux-update-test.sh dist/deskbridge_<version>_amd64.deb
#
# Serves a fake release list on 127.0.0.1 offering the same .deb as v99.0.0, then runs
# `deskbridge --check-update --download`: it must download the package and accept it against
# SHA256SUMS.txt. With a tampered SHA256SUMS.txt it must refuse it and keep nothing. (Installing
# goes through pkexec, which needs someone to type a password, so it isn't run here.)
set -euo pipefail

DEB="$(realpath "$1")"
NAME=deskbridge_99.0.0_amd64.deb
WORK="$(mktemp -d)"
FEED="$WORK/feed"
PORT=8765
BASE="http://127.0.0.1:$PORT"
mkdir -p "$FEED"
cp "$DEB" "$FEED/$NAME"
(cd "$FEED" && sha256sum "$NAME" >SHA256SUMS.txt)
HASH="$(cut -d' ' -f1 "$FEED/SHA256SUMS.txt")"

python3 - "$FEED" "$BASE" "$NAME" <<'EOF'
import json, os, sys
feed, base, name = sys.argv[1:]
assets = [{"name": n, "browser_download_url": f"{base}/{n}", "size": os.path.getsize(os.path.join(feed, n))}
          for n in (name, "SHA256SUMS.txt")]
release = {"tag_name": "v99.0.0", "html_url": "https://example.invalid/v99.0.0", "body": "Test release",
           "draft": False, "prerelease": False, "assets": assets}
json.dump([release], open(os.path.join(feed, "releases.json"), "w"), indent=2)
EOF
cat "$FEED/releases.json"
python3 -m http.server "$PORT" --bind 127.0.0.1 --directory "$FEED" >"$WORK/server.log" 2>&1 &
SERVER=$!
trap 'kill $SERVER 2>/dev/null || true' EXIT
for _ in $(seq 30); do curl -fs "$BASE/releases.json" >/dev/null && break; sleep 1; done
export DESKBRIDGE_UPDATE_FEED="$BASE/releases.json"

echo
echo "==> Update with the right checksum"
XDG_CONFIG_HOME="$WORK/config" deskbridge --check-update --download | tee "$WORK/good.txt"
grep -q "LinuxDeb" "$WORK/good.txt" || { echo "FAILED: didn't see itself as a .deb install"; exit 1; }
grep -q "newer: 99.0.0" "$WORK/good.txt" || { echo "FAILED: didn't find v99.0.0"; exit 1; }
grep -q "downloaded and checked" "$WORK/good.txt" || { echo "FAILED: not downloaded and checked"; exit 1; }
GOT="$(sha256sum "$WORK/config/deskbridge/updates/$NAME" | cut -d' ' -f1)"
[[ "$GOT" == "$HASH" ]] || { echo "FAILED: downloaded file's hash $GOT, expected $HASH"; exit 1; }
echo "ok: found v99.0.0, downloaded it and accepted its checksum"

echo
echo "==> Update with a tampered SHA256SUMS.txt"
printf '%064d  %s\n' 0 "$NAME" >"$FEED/SHA256SUMS.txt"
XDG_CONFIG_HOME="$WORK/config2" deskbridge --check-update --download | tee "$WORK/bad.txt"
if grep -q "downloaded and checked" "$WORK/bad.txt"; then echo "FAILED: accepted a download that doesn't match"; exit 1; fi
grep -qi "match" "$WORK/bad.txt" || { echo "FAILED: no checksum error"; exit 1; }
if ls "$WORK/config2/deskbridge/updates/" 2>/dev/null | grep -q .; then
    echo "FAILED: kept a file:"; ls -l "$WORK/config2/deskbridge/updates/"; exit 1
fi
echo "ok: refused it and kept nothing"

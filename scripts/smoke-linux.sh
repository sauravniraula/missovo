#!/bin/sh
# Installs the .deb, then opens and closes both packages the way a user would.
# For a throwaway machine: it runs as root and installs packages.
# Usage: smoke-linux.sh <file.deb> <file.AppImage>
# SCREENS=<folder> keeps a picture of each.
set -eu
deb=$(realpath "$1") appimage=$(realpath "$2")
chmod +x "$appimage"
apt-get install -y --no-install-recommends "$deb" >/dev/null
command -v opentelex >/dev/null

cat > /tmp/opentelex-smoke.sh <<'END'
set -eu
openbox >/dev/null 2>&1 &
export OPENTELEX_LOG=opentelex=debug,opentelex_app=debug
OPENTELEX_DATA_DIR=$(mktemp -d)
export OPENTELEX_DATA_DIR
log=$OPENTELEX_DATA_DIR/log.txt
"$1" > "$log" 2>&1 &
pid=$!
fail() { echo "FAILED: $2 ($1)"; cat "$log"; kill "$pid" 2>/dev/null || true; exit 1; }
n=0
until wmctrl -l | grep -q "Opentelex$"; do
  n=$((n + 1))
  [ "$n" -lt 60 ] || fail "$1" "no window"
  sleep 0.5
done
sleep 4
kill -0 "$pid" 2>/dev/null || fail "$1" "it stopped by itself"
[ -z "${SCREENS:-}" ] || import -window root "$SCREENS/$(basename "$1").png"
wmctrl -c Opentelex
n=0
while kill -0 "$pid" 2>/dev/null; do
  n=$((n + 1))
  [ "$n" -lt 20 ] || fail "$1" "closing the window did not quit it"
  sleep 0.5
done
# The page has to be up to give this answer.
grep -q "everything saved: true" "$log" || fail "$1" "the page did not answer"
grep -q "stopped" "$log" || fail "$1" "it did not stop cleanly"
echo "ok: $1"
END
for app in opentelex "$appimage"; do
  dbus-run-session -- xvfb-run -a -s "-screen 0 1280x900x24" sh /tmp/opentelex-smoke.sh "$app"
done

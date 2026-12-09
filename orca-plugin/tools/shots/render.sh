#!/bin/sh
# Renders the cover and screenshots from the real panel code with sample data, in headless Chrome
# (no window opens) with a throwaway profile folder, served from this folder over 127.0.0.1 only.
#   sh tools/shots/render.sh <out-dir> <profile-dir>
set -eu
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
OUT=${1:-"$ROOT/.orca/shots"}
PROFILE=${2:-"$ROOT/.orca/chrome-profile"}
CHROME=${CHROME:-"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"}
PORT=${PORT:-47811}
mkdir -p "$OUT" "$PROFILE"
node "$ROOT/tools/shots/dump-demo.ts"
python3 -m http.server "$PORT" --bind 127.0.0.1 --directory "$ROOT" >/dev/null 2>&1 &
SERVER=$!
trap 'kill $SERVER 2>/dev/null' EXIT
sleep 1
BASE="http://127.0.0.1:$PORT/tools/shots/sheet.html"

shot() { # name width height query [scale]
  "$CHROME" --headless=new --incognito --disable-gpu --hide-scrollbars --no-first-run --no-default-browser-check \
    --user-data-dir="$PROFILE" --force-device-scale-factor="${5:-2}" --window-size="$2,$3" \
    --virtual-time-budget=4000 --screenshot="$OUT/$1.png" "$BASE?$4" >/dev/null 2>&1
  echo "$OUT/$1.png"
}

shot simple-dark 1280 800 'theme=dark&f=view%3Dsimple&f=view%3Dsimple%26open%3Dp-aurora%26scroll%3Dbottom'
shot advanced-dark 1280 800 'theme=dark&f=view%3Dadvanced%26tab%3Dguards&f=view%3Dadvanced%26tab%3Dhealth'
shot simple-light 1280 800 'theme=light&f=view%3Dsimple&f=view%3Dsimple%26open%3Dp-aurora%26scroll%3Dbottom'
shot advanced-light 1280 800 'theme=light&f=view%3Dadvanced%26tab%3Dsettings&f=missing%3D1'
shot cover 1280 800 'theme=dark&cover=1&h=700&f=view%3Dsimple&f=view%3Dadvanced%26tab%3Dguards' 1.25
"$CHROME" --headless=new --incognito --disable-gpu --hide-scrollbars --no-first-run --user-data-dir="$PROFILE" \
  --force-device-scale-factor=1 --window-size=512,512 --default-background-color=00000000 \
  --screenshot="$OUT/icon.png" "http://127.0.0.1:$PORT/tools/shots/icon.html" >/dev/null 2>&1
echo "$OUT/icon.png"

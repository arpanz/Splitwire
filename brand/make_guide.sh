#!/bin/bash
# Renders the picture install guides (1200 px wide, as tall as the page):
#   brand/guide/start-here-windows.html -> windows/Start here.png        (in the Windows zip)
#   brand/guide/start-here-mac.html     -> brand/guide/Start here (Mac).png (build.sh copies it into the app)
#   brand/guide/start-here-linux.html   -> linux/Start here.png          (in the Linux download)
# Pass windows, mac or linux to render only those.
# Needs Google Chrome and python3. Serves the repo over 127.0.0.1 so the guides' font and the
# hotspot art load. Each page is measured first (it sets data-height on <html> once its font
# has loaded), then screenshotted at exactly that height.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
CHROME=${CHROME:-"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"}
PORT=${PORT:-8793}
PROFILE=$(mktemp -d)

python3 -m http.server "$PORT" --bind 127.0.0.1 --directory "$ROOT" >/dev/null 2>&1 &
SERVER=$!
disown $SERVER
trap 'kill $SERVER 2>/dev/null; rm -rf "$PROFILE"' EXIT
for _ in 1 2 3 4 5 6 7 8 9 10; do curl -s "http://127.0.0.1:$PORT/" >/dev/null && break; sleep 0.3; done

chrome() {
  "$CHROME" --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=1 \
    --user-data-dir="$PROFILE" --no-first-run --no-default-browser-check \
    --virtual-time-budget=4000 "$@" 2>/dev/null
}

render() {
  local page=$1 out=$2 url height
  url="http://127.0.0.1:$PORT/brand/guide/$page"
  height=$(chrome --window-size=1200,2000 --dump-dom "$url" | sed -n 's/.*<html[^>]* data-height="\([0-9]*\)".*/\1/p' | head -1)
  [[ -n $height ]] || { echo "couldn't measure $page" >&2; exit 1; }
  rm -f "$out"
  chrome --window-size="1200,$height" --screenshot="$out" "$url"
  python3 - "$out" "$height" <<'EOF'
import struct, sys
path, want = sys.argv[1], int(sys.argv[2])
with open(path, "rb") as f:
    head = f.read(24)
w, h = struct.unpack(">II", head[16:24])
if (w, h) != (1200, want):
    sys.exit(f"{path}: {w}x{h}, expected 1200x{want}")
EOF
  echo "wrote ${out#"$ROOT"/} (1200x$height, $(wc -c < "$out" | tr -d ' ') bytes)"
}

for which in "${@:-windows mac linux}"; do
  for w in $which; do
    case $w in
      windows) render start-here-windows.html "$ROOT/windows/Start here.png" ;;
      mac) render start-here-mac.html "$ROOT/brand/guide/Start here (Mac).png" ;;
      linux) render start-here-linux.html "$ROOT/linux/Start here.png" ;;
      *) echo "usage: $0 [windows] [mac] [linux]" >&2; exit 2 ;;
    esac
  done
done

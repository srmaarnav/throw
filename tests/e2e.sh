#!/usr/bin/env bash
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
cargo build --workspace

PAYLOAD=$(mktemp)
LARGE_PAYLOAD=$(mktemp)
printf 'throw end-to-end payload\n' > "$PAYLOAD"
dd if=/dev/zero of="$LARGE_PAYLOAD" bs=1M count=9 status=none

target/debug/throw -t 120 -p 18090 "$PAYLOAD" >/tmp/throw-server.log 2>&1 &
SERVER_PID=$!
LARGE_SERVER_PID=0
trap 'if [ "$SERVER_PID" -ne 0 ]; then kill "$SERVER_PID" 2>/dev/null || true; fi; if [ "$LARGE_SERVER_PID" -ne 0 ]; then kill "$LARGE_SERVER_PID" 2>/dev/null || true; fi; rm -f "$PAYLOAD" "$LARGE_PAYLOAD" /tmp/throw-server.log /tmp/throw-server-large.log /tmp/throw-head.txt /tmp/throw-downloaded /tmp/throw-range-match /tmp/throw-range-mismatch' EXIT
sleep 1

LINK=$(sed -n 's#.*throw pull \(http[^ ]*\).*#\1#p' /tmp/throw-server.log | head -n1)
curl -fsSI "$LINK" >/tmp/throw-head.txt
ETAG=$(awk 'tolower($1) == "etag:" { sub("\r$", "", $2); print $2; exit }' /tmp/throw-head.txt)
test -n "$ETAG"
MATCH_STATUS=$(curl -sS -o /tmp/throw-range-match -w '%{http_code}' -H 'Range: bytes=0-4' -H "If-Range: $ETAG" "$LINK")
test "$MATCH_STATUS" = "206"
test "$(wc -c </tmp/throw-range-match)" -eq 5
MISMATCH_STATUS=$(curl -sS -o /tmp/throw-range-mismatch -w '%{http_code}' -H 'Range: bytes=0-4' -H 'If-Range: "not-current"' "$LINK")
test "$MISMATCH_STATUS" = "200"
cmp "$PAYLOAD" /tmp/throw-range-mismatch
curl -fsS -o /tmp/throw-downloaded "$LINK"
cmp "$PAYLOAD" /tmp/throw-downloaded

target/debug/throw pull -c 1 "$LINK"

target/debug/throw -t 120 -p 18091 "$LARGE_PAYLOAD" >/tmp/throw-server-large.log 2>&1 &
LARGE_SERVER_PID=$!
sleep 1
LARGE_LINK=$(sed -n 's#.*throw pull \(http[^ ]*\).*#\1#p' /tmp/throw-server-large.log | head -n1)
DOWNLOAD_OUTPUT=$(target/debug/throw pull -c 4 "$LARGE_LINK")
LARGE_DOWNLOADED=$(printf '%s\n' "$DOWNLOAD_OUTPUT" | sed -n 's/^Saved to: //p')
cmp "$LARGE_PAYLOAD" "$LARGE_DOWNLOADED"

target/debug/throw -v
target/debug/throw logs --path
echo "End-to-end HTTP, single-stream, and parallel pull checks passed"

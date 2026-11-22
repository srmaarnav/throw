#!/usr/bin/env bash
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
cargo build --workspace

PAYLOAD=$(mktemp)
printf 'throw end-to-end payload\n' > "$PAYLOAD"

target/debug/throw -t 120 -p 18090 "$PAYLOAD" >/tmp/throw-server.log 2>&1 &
SERVER_PID=$!
trap 'kill "$SERVER_PID" 2>/dev/null || true; rm -f "$PAYLOAD"; rm -f /tmp/throw-server.log' EXIT
sleep 1

LINK=$(sed -n 's#.*throw pull \(http[^ ]*\).*#\1#p' /tmp/throw-server.log | head -n1)
curl -fsSI "$LINK" >/tmp/throw-head.txt
curl -fsS -o /tmp/throw-downloaded "$LINK"
cmp "$PAYLOAD" /tmp/throw-downloaded

target/debug/throw pull -c 1 "$LINK"

target/debug/throw -v
target/debug/throw logs --path
echo "End-to-end HTTP and pull checks passed"

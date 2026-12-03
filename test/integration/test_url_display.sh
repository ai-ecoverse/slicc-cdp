#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TMPDIR_TEST=$(mktemp -d /tmp/slicc-url-display-XXXXXX)
PIDS=()
cleanup() {
  for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null || true; done
  sleep 1
  rm -rf "$TMPDIR_TEST" 2>/dev/null || true
}
trap cleanup EXIT

cargo build --manifest-path "$ROOT/Cargo.toml" -p slicc-cdp 2>/dev/null
PW="$ROOT/target/debug/playwright-cli"

PORT_FILE="$TMPDIR_TEST/http-port"
python3 -c "
import http.server, socketserver, sys, os
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.end_headers()
        self.wfile.write(b'<html><head><title>Test Page</title></head><body>ok</body></html>')
    def log_message(self, *a): pass
srv = socketserver.TCPServer(('127.0.0.1', 0), H)
port = srv.server_address[1]
with open('$PORT_FILE', 'w') as f:
    f.write(str(port))
srv.serve_forever()
" &
HTTP_PID=$!
PIDS+=("$HTTP_PID")

for i in $(seq 1 30); do [ -f "$PORT_FILE" ] && break; sleep 0.1; done
HTTP_PORT=$(cat "$PORT_FILE")
echo "HTTP server on port $HTTP_PORT"

PAGE_URL="http://127.0.0.1:${HTTP_PORT}/callback?code=CODE_VALUE_XYZ&session_state=STATE_VALUE_ABC#/inbox"
PROFILE="$TMPDIR_TEST/chrome-profile"

/Applications/Google\ Chrome.app/Contents/MacOS/Google\ Chrome \
  --headless --disable-gpu --no-sandbox \
  --remote-debugging-port=0 \
  --password-store=basic --use-mock-keychain \
  --user-data-dir="$PROFILE" \
  "$PAGE_URL" >/dev/null 2>&1 &
CHROME_PID=$!
PIDS+=("$CHROME_PID")

CDP_PORT=""
for i in $(seq 1 60); do
  if [ -f "$PROFILE/DevToolsActivePort" ]; then
    CDP_PORT=$(head -1 "$PROFILE/DevToolsActivePort")
    if [ -n "$CDP_PORT" ] && [ "$CDP_PORT" != "0" ]; then
      break
    fi
  fi
  sleep 0.5
done

if [ -z "$CDP_PORT" ]; then
  echo "FAIL: Chrome did not start"
  exit 1
fi

echo "CDP on port $CDP_PORT"
CDP_URL="http://127.0.0.1:${CDP_PORT}"
sleep 1

FAILS=0
fail() { echo "FAIL: $1"; FAILS=$((FAILS + 1)); }

echo "=== tab-list (default, should show the query and fragment) ==="
TAB_LIST=$("$PW" --cdp "$CDP_URL" tab-list 2>&1 || true)
echo "$TAB_LIST"
if ! grep -q "code=CODE_VALUE_XYZ&session_state=STATE_VALUE_ABC" <<<"$TAB_LIST"; then
  fail "tab-list should show query values"
fi
if ! grep -q "#/inbox" <<<"$TAB_LIST"; then
  fail "tab-list should show the fragment"
fi

removed=full-urls
echo "=== --$removed (removed) ==="
if "$PW" --cdp "$CDP_URL" "--$removed" tab-list >/dev/null 2>&1; then
  fail "--$removed should be an unknown option"
fi

echo "=== tab-list with PLAYWRIGHT_MCP_REDACT_URL_PARAMS=code ==="
TAB_LIST_REDACTED=$(PLAYWRIGHT_MCP_REDACT_URL_PARAMS=code "$PW" --cdp "$CDP_URL" tab-list 2>&1 || true)
echo "$TAB_LIST_REDACTED"
if ! grep -q "code=<redacted>&session_state=STATE_VALUE_ABC" <<<"$TAB_LIST_REDACTED"; then
  fail "PLAYWRIGHT_MCP_REDACT_URL_PARAMS=code should redact only code"
fi

echo "=== eval location.href (should show the query) ==="
HREF=$("$PW" --cdp "$CDP_URL" eval 'location.href' 2>&1 || true)
echo "$HREF"
if [ "$HREF" != "$PAGE_URL" ]; then
  fail "eval location.href should print the full URL"
fi

echo "=== snapshot (should show the query in Page URL) ==="
SNAP=$("$PW" --cdp "$CDP_URL" snapshot 2>&1 || true)
echo "$SNAP" | head -5
if ! grep -q "Page URL: .*code=CODE_VALUE_XYZ" <<<"$SNAP"; then
  fail "snapshot Page URL should show query values"
fi

echo "=== goto then requests ==="
"$PW" --cdp "$CDP_URL" goto "$PAGE_URL" >/dev/null 2>&1 || true
sleep 0.5
REQS=$("$PW" --cdp "$CDP_URL" requests --static 2>&1 || true)
echo "$REQS"
if grep -q "CODE_VALUE_XYZ" <<<"$REQS"; then
  echo "OK: requests shows the query"
elif grep -q "No network" <<<"$REQS"; then
  echo "SKIP: no network requests captured (tracing race)"
else
  fail "requests should show query values or have no requests"
fi

echo ""
if [ "$FAILS" -gt 0 ]; then
  echo "FAILED: $FAILS test(s)"
  exit 1
else
  echo "ALL PASSED"
  exit 0
fi

# Shared by scripts/stand/<ticket>.sh. Source it: `. "$(dirname "$0")/lib.sh"`.
# Starts the mock Redmine (mock_redmine.py), writes a throwaway config, stores the API key.
# Provides: $BIN, $PORT, $HERDR_PLUGIN_CONFIG_DIR, step/ok/fail helpers, stand_start/stand_end.
set -u
STAND_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$STAND_DIR/../.." && pwd)"
export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH"
BIN="$ROOT/target/debug/herdr-redmine"
FAILS=0
step() { printf '\n$ %s\n' "$*"; }
ok() { printf 'PASS: %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*"; FAILS=$((FAILS + 1)); }

stand_start() {
  (cd "$ROOT" && cargo build -q) || { echo "build failed"; exit 1; }
  local log; log="$(mktemp)"
  python3 -I "$STAND_DIR/mock_redmine.py" >"$log" &
  MOCK_PID=$!
  for _ in $(seq 50); do PORT="$(sed -n 's/^PORT=//p' "$log")"; [ -n "$PORT" ] && break; sleep 0.1; done
  [ -n "${PORT:-}" ] || { echo "mock did not start"; exit 1; }
  HERDR_PLUGIN_CONFIG_DIR="$(mktemp -d)"; export HERDR_PLUGIN_CONFIG_DIR
  # Secrets go to a file store inside the throwaway config dir: the OS keychain is never read or written (ADR-0015).
  HERDR_REDMINE_SECRET_FILE="$HERDR_PLUGIN_CONFIG_DIR/secrets.json"; export HERDR_REDMINE_SECRET_FILE
  printf 'active = "stand"\npage_size = 25\n[[connection]]\nname = "stand"\nurl = "http://127.0.0.1:%s"\nauth = "apikey"\nallow_http = true\n' "$PORT" >"$HERDR_PLUGIN_CONFIG_DIR/config.toml"
  printf k3y | "$BIN" --store-secret stand api_key
  trap stand_stop EXIT
  echo "mock Redmine on 127.0.0.1:$PORT, config in $HERDR_PLUGIN_CONFIG_DIR"
}
stand_stop() {
  kill "$MOCK_PID" 2>/dev/null
}
stand_end() { echo; if [ "$FAILS" -eq 0 ]; then echo "STAND OK"; else echo "STAND FAILED ($FAILS)"; exit 1; fi; }

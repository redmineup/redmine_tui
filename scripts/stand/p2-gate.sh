#!/usr/bin/env bash
# P2 gate (#46271 onward; p2-1.sh TUI without Herdr, p2-3.sh env credentials and CLI OAuth). Run: scripts/stand/p2-gate.sh
# Runs the whole P1 gate (fmt, clippy, cargo test, smoke, every P0 and P1 stand), then every scripts/stand/p2-[0-9]*.sh stand,
# and prints one PASS/FAIL line per step. Exit 0 only when everything passed. macOS only; secrets go to a file store, never the keychain.
set -u
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH"
cd "$ROOT" || exit 1
LOG="$(mktemp -d)"
RC=0

echo "== p1-gate"
if "$HERE/p1-gate.sh" >"$LOG/p1-gate.log" 2>&1; then echo "   PASS"; else echo "   FAIL"; tail -30 "$LOG/p1-gate.log"; RC=1; fi
for s in "$HERE"/p2-[0-9]*.sh; do
  n="$(basename "$s" .sh)"
  echo "== stand-$n"
  if bash "$s" >"$LOG/$n.log" 2>&1; then echo "   PASS"; else echo "   FAIL"; tail -25 "$LOG/$n.log"; RC=1; fi
done
echo "logs: $LOG"
if [ "$RC" -eq 0 ]; then echo; echo "P2 GATE: PASS"; else echo; echo "P2 GATE: FAIL"; fi
exit "$RC"

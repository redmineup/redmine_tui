#!/usr/bin/env bash
# P1 gate (#46242 onward; p1-1.sh time/versions/categories, p1-2.sh wiki/attachments, p1-3.sh memberships/roles, p1-4.sh delta/batch, p1-5.sh context/benchmarks, p1-6.sh extensions). Run: scripts/stand/p1-gate.sh
# Runs scripts/fmt-new.sh (rustfmt --check on CLI files only), clippy -D warnings, cargo test, scripts/smoke.py, every P0 stand and every scripts/stand/p1-[0-9]*.sh stand,
# then prints one PASS/FAIL line per step. Exit 0 only when everything passed. macOS only (API keys go through the keychain).
set -u
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH"
cd "$ROOT" || exit 1
LOG="$(mktemp -d)"

run() { # run <label> <cmd...>: records PASS/FAIL, keeps the log in $LOG
  local label="$1"; shift
  printf '== %s\n' "$label"
  if "$@" >"$LOG/$label.log" 2>&1; then echo PASS >"$LOG/$label.status"; else echo FAIL >"$LOG/$label.status"; tail -25 "$LOG/$label.log"; fi
  echo "   $(cat "$LOG/$label.status")"
}

run fmt scripts/fmt-new.sh
run clippy cargo clippy --all-targets -- -D warnings
run cargo-test cargo test
run smoke python3 scripts/smoke.py
for s in "$HERE"/p0-[0-9]*.sh "$HERE"/p1-[0-9]*.sh; do run "stand-$(basename "$s" .sh)" bash "$s"; done

# P1 acceptance scenarios (spec section 12): every integration test named <letter>_* in tests/cli.rs must pass and the
# stands that print the scenario's output must pass. G: p1-4. H: p1-5. J: p1-6.
RC=0
scenario() { # scenario <letter> <description> <required step...>
  local letter="$1" desc="$2"; shift 2
  local total pass res=PASS low
  low="$(echo "$letter" | tr A-Z a-z)"
  total="$(grep -cE "^test ${low}_.* \.\.\. " "$LOG/cargo-test.log")"
  pass="$(grep -cE "^test ${low}_.* \.\.\. ok$" "$LOG/cargo-test.log")"
  [ "$total" -gt 0 ] && [ "$total" -eq "$pass" ] || res=FAIL
  for st in "$@"; do [ "$(cat "$LOG/$st.status" 2>/dev/null)" = PASS ] || res=FAIL; done
  printf '%-4s %-4s %-62s %s tests, steps: %s\n' "$letter" "$res" "$desc" "$pass/$total" "${*:-none}"
  [ "$res" = PASS ]
}
echo; echo "P1 acceptance scenarios"
scenario G "20-operation batch: stable order, partial failure exit 11, no writes" stand-p1-4 || RC=1
scenario H "context issue: deterministic bytes, omitted sections, untrusted wrapper" stand-p1-5 || RC=1
scenario J "extension mock: in commands/schema, permissions enforced, no token" stand-p1-6 || RC=1

echo; echo "Steps"
for f in "$LOG"/*.status; do
  k="$(basename "$f" .status)"; printf '%-18s %s\n' "$k" "$(cat "$f")"; [ "$(cat "$f")" = PASS ] || RC=1
done
echo "logs: $LOG"
if [ "$RC" -eq 0 ]; then echo; echo "P1 GATE: PASS"; else echo; echo "P1 GATE: FAIL"; fi
exit "$RC"

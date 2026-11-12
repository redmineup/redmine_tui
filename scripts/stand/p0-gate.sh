#!/usr/bin/env bash
# P0 release gate (#46241). Run: scripts/stand/p0-gate.sh
# Runs scripts/fmt-new.sh (rustfmt --check on CLI files only), clippy -D warnings, cargo test, scripts/smoke.py, every scripts/stand/p0-[0-9]*.sh stand, then prints a
# table of the P0 acceptance scenarios (spec section 12) A-F and I as PASS/FAIL. Exit 0 only when everything passed.
# macOS only (API keys go through the keychain). Scenarios G, H, J are P1 and not part of this gate.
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
for s in "$HERE"/p0-[0-9]*.sh; do run "stand-$(basename "$s" .sh)" bash "$s"; done

# Scenario results: every integration test named <letter>_* in tests/cli.rs must pass; the scenario also needs the
# stands that print its output (A,B: p0-4; C,D,E: p0-5; F: none; I: smoke + p0-1).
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

echo; echo "P0 acceptance scenarios"
RC=0
scenario A "issue list: my open issues in one call, compact" stand-p0-4 || RC=1
scenario B "issue get --section notes --last N: newest, completeness" stand-p0-4 || RC=1
scenario C "issue update --status: resolved, policy checked, verified" stand-p0-5 || RC=1
scenario D "issue delete under developer: denied before DELETE" stand-p0-5 || RC=1
scenario E "timeout on write: ambiguous, never retried" stand-p0-5 || RC=1
scenario F "two connections, same issue id: isolated" || RC=1
scenario I "TUI and Herdr plugin keep working" smoke stand-p0-1 || RC=1
echo "G, H, J   P1, not run (batch, context, extension mock)"

echo; echo "Steps"
for f in "$LOG"/*.status; do
  k="$(basename "$f" .status)"; printf '%-18s %s\n' "$k" "$(cat "$f")"; [ "$(cat "$f")" = PASS ] || RC=1
done
echo "logs: $LOG"
if [ "$RC" -eq 0 ]; then echo; echo "P0 GATE: PASS"; else echo; echo "P0 GATE: FAIL"; fi
exit "$RC"

#!/usr/bin/env bash
# Stand for ADR-0016: extension Screens, Scopes and Moves in the TUI. Run: scripts/stand/p2-4.sh
# Registers the agile extension against the mock Redmine and prints (1) what `ext list` shows it declares, (2) the real
# output of a Board and a chart as the TUI draws them in a pty, (3) the policy for a Move: refused under readonly, allowed
# under developer (a declared move), and every other extension write still refused under developer. macOS only.
. "$(dirname "$0")/lib.sh"
stand_start
AGILE="$(cd "$STAND_DIR/../.." && pwd)/extensions/agile/agile"
ERR="$(mktemp)"

step "$BIN --profile operator ext register agile $AGILE"
$BIN --profile operator ext register agile "$AGILE" --format json --fields name,status >/dev/null && ok "registered" || fail "register"

step "$BIN ext list --format json --fields name,screens,scopes"
OUT="$($BIN ext list --format json --fields name,screens,scopes)"; echo "$OUT"
echo "$OUT" | grep -q '"board"' && echo "$OUT" | grep -q '"agile_sprints"' && ok "screens and the sprint Scope are declared" || fail "declarations"

step "TUI in a pty: B (board) then Tab (burndown), real screen text"
python3 -I - "$BIN" "$STAND_DIR" <<'PY'
import fcntl, os, pty, re, select, signal, struct, sys, termios, time
exe, stand_dir = sys.argv[1:3]
sys.path.insert(0, stand_dir)
from vt import screen
env = {k: v for k, v in os.environ.items() if not k.startswith("HERDR_") or k in ("REDMINE_TUI_CONFIG_DIR", "REDMINE_TUI_SECRET_FILE")}
env.update(TERM="xterm-256color")
pid, fd = pty.fork()
if pid == 0:
    os.execve(exe, [exe], env)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 120, 0, 0))
out = b""
def pump(t):
    global out
    end = time.time() + t
    while time.time() < end:
        if select.select([fd], [], [], 0.1)[0]:
            try: out += os.read(fd, 65536)
            except OSError: return
def rows(): return [r.rstrip() for r in screen(out, 30, 120) if r.strip()]
def send(k, t=0.8): os.write(fd, k.encode()); pump(t)
end = time.time() + 20
while time.time() < end and not any("Printer on fire" in r for r in rows()): pump(0.3)
send("P"); send("/"); send("alpha"); send("\r"); send("\r", 1.0)
send("S", 1.5); send("j"); send("\r", 1.5)
send("B", 0.5); send("\r", 4.0)
print("\n".join(rows()[:12])); print("...")
send("\t", 4.0)
print("\n".join(rows()[:18]))
os.kill(pid, signal.SIGKILL)
PY

step "policy of a Move: readonly refused, developer allowed (declared move), developer still refused for any other write"
ARGS='{"id":1,"value":"2"}'
$BIN --profile readonly ext run agile.move_status --args "$ARGS" 2>"$ERR"; rc=$?; cat "$ERR"
[ $rc -eq 4 ] && ok "readonly: policy_denied (exit 4)" || fail "readonly move: exit $rc"
$BIN --profile developer ext run agile.move_status --args "$ARGS" --format json 2>"$ERR" | head -c 300; echo
$BIN --profile developer ext run agile.move_status --args "$ARGS" >/dev/null 2>&1 && ok "developer: the declared move runs, verified from a re-read" || fail "developer move"
$BIN --profile developer ext run agile.sprint_create --args '{"project":"1","name":"S9","start_date":"2026-02-01","end_date":"2026-02-14"}' 2>"$ERR" >/dev/null; rc=$?; cat "$ERR"
[ $rc -eq 4 ] && ok "developer: another extension write is still policy_denied" || fail "developer sprint_create: exit $rc"

stand_end

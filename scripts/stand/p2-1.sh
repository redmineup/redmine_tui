#!/usr/bin/env bash
# Stand for #46271 P2-1: the TUI with and without Herdr. Run: scripts/stand/p2-1.sh
# Starts the real TUI in a pty against the mock Redmine twice: once with the env Herdr sets in a pane (HERDR_PANE_ID,
# HERDR_WORKSPACE_ID, a reachable herdr stub) and once without. Prints the issue tabs and the key hints of each run and asserts
# the difference: Agents tab, agent hints (a, 1-3) and agent help entries only inside Herdr; browsing and the herdr binary
# never touched outside Herdr. Also checks `--action open` outside Herdr. macOS only (keychain).
. "$(dirname "$0")/lib.sh"
stand_start

STUB_DIR="$(mktemp -d)"
CALLS="$STUB_DIR/calls.txt"
printf '#!/bin/sh\necho "$@" >> %s\necho "{}"\n' "$CALLS" >"$STUB_DIR/herdr"
chmod +x "$STUB_DIR/herdr"

SHOT="$(mktemp -d)"
run_tui() { # run_tui <herdr|standalone>: opens an issue, presses 3 a g ?, saves what the screen showed into $SHOT/<mode>.txt
  python3 -I - "$BIN" "$1" "$STUB_DIR" "$SHOT/$1.txt" "$STAND_DIR" <<'PY'
import fcntl, os, pty, re, select, signal, struct, sys, termios, time
exe, mode, stub, dest, stand_dir = sys.argv[1:6]
sys.path.insert(0, stand_dir)
from vt import screen
env = {k: v for k, v in os.environ.items() if not k.startswith("HERDR_") or k in ("REDMINE_TUI_CONFIG_DIR", "REDMINE_TUI_SECRET_FILE")}
env.update(TERM="xterm-256color", PATH=f"{stub}:{os.environ['PATH']}")
if mode == "herdr":
    env.update(HERDR_PANE_ID="p1", HERDR_WORKSPACE_ID="w1", HERDR_BIN_PATH=f"{stub}/herdr")
pid, fd = pty.fork()
if pid == 0:
    os.execve(exe, [exe], env)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 180, 0, 0))
out = b""
def pump(t):
    global out
    end = time.time() + t
    while time.time() < end:
        if select.select([fd], [], [], 0.1)[0]:
            try: out += os.read(fd, 65536)
            except OSError: return
def rows(): return screen(out, 40, 180)
def squeeze(x): return re.sub(r"\s{2,}", "  ", x).strip()
end = time.time() + 20
while time.time() < end and not any("Printer on fire" in r for r in rows()): pump(0.3)
listed = any("Printer on fire" in r for r in rows())
pump(0.5)
os.write(fd, b"\r"); pump(1.2)
r = rows()
tabs = next((squeeze(x[x.index("1 Overview"):]) for x in r if "1 Overview" in x), "?")
footer = squeeze(r[-1])
for k in (b"3", b"a", b"g"): os.write(fd, k); pump(0.6)
agent_ui = any(w in "\n".join(rows()) for w in ("Work with agent", "Agent sessions in workspace", "No agent sessions", "No issue↔agent"))
os.write(fd, b"\x1b"); pump(0.6)  # closes the agent picker inside Herdr
os.write(fd, b"?"); pump(0.8); os.write(fd, b"/work with"); pump(0.6)
help_agents = "work with agent" in "\n".join(rows())
os.kill(pid, signal.SIGKILL)
open(dest, "w").write("\n".join([
    "list shown: " + ("yes" if listed else "no"),
    "tabs: " + tabs,
    "footer: " + footer,
    "after pressing 3, a, g: " + ("agent modal/view" if agent_ui else "nothing agent-related"),
    "help mentions agents: " + ("yes" if help_agents else "no"),
]) + "\n")
PY
}

for mode in herdr standalone; do
  rm -f "$CALLS"
  if [ "$mode" = herdr ]; then step "TUI in a pty WITH Herdr env (HERDR_PANE_ID, HERDR_WORKSPACE_ID, herdr stub reachable)"; else step "TUI in a pty WITHOUT Herdr env (no HERDR_*; the herdr stub on PATH must never run)"; fi
  run_tui "$mode"; cat "$SHOT/$mode.txt"
done

H="$SHOT/herdr.txt"; S="$SHOT/standalone.txt"
step "assertions"
grep -q '^tabs: 1 Overview  2 Conversation ([0-9]*)  3 Agents$' "$H" && ok "Herdr: Agents tab shown" || fail "Herdr: Agents tab"
grep -q '^footer: .*1-3 section' "$H" && grep -q '^footer: .* a agent' "$H" && ok "Herdr: footer has 1-3 and agent hints" || fail "Herdr: footer hints"
grep -q '^help mentions agents: yes' "$H" && ok "Herdr: help has the agent entries" || fail "Herdr: help"
grep -q '^tabs: 1 Overview  2 Conversation ([0-9]*)$' "$S" && ok "standalone: no Agents tab" || fail "standalone: tabs"
grep -q '^footer: .*1-2 section' "$S" && ! grep -q '^footer: .*\(agent\|1-3 section\)' "$S" && ok "standalone: footer without agent hints (1-2)" || fail "standalone: footer hints"
grep -q 'nothing agent-related' "$S" && ok "standalone: 3, a, g do nothing" || fail "standalone: agent keys"
grep -q '^help mentions agents: no' "$S" && ok "standalone: help without agent entries" || fail "standalone: help"
grep -q '^list shown: yes' "$S" && ok "standalone: issue browsing works" || fail "standalone: list"
[ ! -e "$CALLS" ] && ok "standalone: the herdr binary was never run" || fail "standalone ran herdr: $(cat "$CALLS")"

step "$BIN --action open   (no Herdr: expect a clear error, exit 1)"
ERR="$(HERDR_BIN_PATH=/nonexistent/herdr env -u HERDR_PANE_ID -u HERDR_WORKSPACE_ID "$BIN" --action open 2>&1)"; rc=$?; echo "$ERR"
[ $rc -eq 1 ] && echo "$ERR" | grep -q 'requires Herdr' && ok "--action open outside Herdr: clear error" || fail "--action open error"

step "the CLI needs no Herdr"
env -u HERDR_PANE_ID -u HERDR_WORKSPACE_ID "$BIN" commands --format json >/dev/null && ok "CLI runs without Herdr env" || fail "CLI"

stand_end

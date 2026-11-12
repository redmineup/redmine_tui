#!/usr/bin/env bash
# Stand for #46236 P0-1: CLI foundation. Run: scripts/stand/p0-1.sh
. "$(dirname "$0")/lib.sh"
stand_start
ERR="$(mktemp)"

step "$BIN commands --format json"
out="$("$BIN" commands --format json)"; rc=$?; echo "$out"
[ $rc -eq 0 ] && echo "$out" | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; assert any(o["name"]=="commands" for o in d)' && ok "commands lists itself in a JSON envelope" || fail "commands json"

step "$BIN commands   (piped => JSON by default)"
"$BIN" commands | python3 -c 'import json,sys; json.load(sys.stdin)' && ok "non-TTY defaults to JSON" || fail "default format"

step "$BIN commands --format text --resource meta"
"$BIN" commands --format text --resource meta && ok "text format" || fail "text format"

step "$BIN --connection stand --profile readonly commands --format json   (global options accepted)"
"$BIN" --connection stand --profile readonly commands --format json >/dev/null && ok "global options" || fail "global options"

step "$BIN commands --resource nope   (expect exit 2, JSON error on stderr, empty stdout)"
stdout="$("$BIN" commands --resource nope 2>"$ERR")"; rc=$?; cat "$ERR"
[ $rc -eq 2 ] && [ -z "$stdout" ] && python3 -c 'import json,sys; e=json.load(open(sys.argv[1]))["error"]; assert e["code"]=="unknown_resource"' "$ERR" && ok "validation error exit 2" || fail "validation error"

step "$BIN bogus   (expect clap usage error, exit 2)"
"$BIN" bogus >"$ERR" 2>&1; rc=$?; head -3 "$ERR"
[ $rc -eq 2 ] && ok "usage exit 2" || fail "usage exit"

step "$BIN --help"
"$BIN" --help | head -8 && ok "help" || fail "help"

step "$BIN --action bogus   (legacy flag preserved, exit 2)"
"$BIN" --action bogus; [ $? -eq 2 ] && ok "--action routed" || fail "--action"

step "--store-secret stand api_key   (secret on stdin; done in stand_start)"
ok "--store-secret exit 0 during setup"

step "no args opens the TUI (pty), reading issues from the mock"
python3 -I - "$BIN" <<'PY' && ok "TUI starts with no args" || fail "TUI start"
import fcntl, os, pty, select, signal, struct, sys, termios, time
exe = sys.argv[1]
pid, fd = pty.fork()
if pid == 0:
    os.execve(exe, [exe], dict(os.environ, TERM="xterm-256color"))
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 140, 0, 0))
out, end = b"", time.time() + 8
while time.time() < end and b"Printer" not in out:
    if select.select([fd], [], [], 0.2)[0]:
        try: out += os.read(fd, 65536)
        except OSError: break
os.kill(pid, signal.SIGKILL)
assert b"\x1b[?1049h" in out, "no alternate screen"
assert b"Printer" in out, "issue list not shown"
print("alt-screen entered, issue list rendered from mock")
PY

stand_end

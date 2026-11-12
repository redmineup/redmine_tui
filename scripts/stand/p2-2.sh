#!/usr/bin/env bash
# Stand for #46272 P2-2: Y copies the issue Context to the clipboard. Run: scripts/stand/p2-2.sh
# Starts the real TUI in a pty against the mock Redmine with a stub pbcopy first on PATH (it saves stdin to a file) and a stub herdr
# (it saves the text of `agent prompt`). Presses Y in the issue list, in the issue detail and in the context preview, prints what
# was copied, and asserts it equals the Context sent to an agent (Herdr) and the same text standalone; a failing clipboard shows
# the error. macOS only.
. "$(dirname "$0")/lib.sh"
stand_start

W="$(mktemp -d)"; mkdir "$W/bin" "$W/out"
printf '#!/bin/sh\nif [ -e "%s/clip-fails" ]; then cat >/dev/null; exit 1; fi\ncat > "%s/out/clip.txt"\n' "$W" "$W" >"$W/bin/pbcopy"
cat >"$W/bin/herdr" <<STUB
#!/bin/sh
if [ "\$1 \$2" = "agent prompt" ]; then n=\$(ls "$W/out" | grep -c '^prompt'); printf %s "\$4" > "$W/out/prompt\$((n + 1)).txt"; echo '{}'
elif [ "\$1 \$2" = "pane split" ]; then echo '{"result":{"pane_id":"p2"}}'
elif [ "\$1 \$2" = "agent get" ]; then echo '{"result":{"agent":{"agent":"claude","pane_id":"p2","workspace_id":"w1","agent_session":{"value":"s1"}}}}'
else echo '{}'; fi
STUB
chmod +x "$W/bin/pbcopy" "$W/bin/herdr"

run_tui() { # run_tui <herdr|standalone>
  python3 -I - "$BIN" "$1" "$W" "$STAND_DIR" <<'PY'
import fcntl, os, pty, re, select, signal, struct, sys, termios, time
exe, mode, w, stand_dir = sys.argv[1:5]
sys.path.insert(0, stand_dir)
from vt import screen
out_dir = f"{w}/out"
for f in os.listdir(out_dir): os.remove(f"{out_dir}/{f}")
env = {k: v for k, v in os.environ.items() if not k.startswith("HERDR_") or k in ("HERDR_PLUGIN_CONFIG_DIR", "HERDR_REDMINE_SECRET_FILE")}
env.update(TERM="xterm-256color", PATH=f"{w}/bin:{os.environ['PATH']}")
if mode == "herdr": env.update(HERDR_PANE_ID="p1", HERDR_WORKSPACE_ID="w1", HERDR_BIN_PATH=f"{w}/bin/herdr")
pid, fd = pty.fork()
if pid == 0: os.execve(exe, [exe], env)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 180, 0, 0))
out = b""
def pump(t):
    global out
    end = time.time() + t
    while time.time() < end:
        if select.select([fd], [], [], 0.1)[0]:
            try: out += os.read(fd, 65536)
            except OSError: return
def key(k, t=0.9): os.write(fd, k); pump(t)
def text(): return "\n".join(screen(out, 40, 180))
def squeeze(x): return re.sub(r"\s{2,}", "  ", x).strip()
def status(): return next((squeeze(r) for r in reversed(screen(out, 40, 180)) if "Copied #" in r or "Cannot copy" in r), "")
clip_path = f"{out_dir}/clip.txt"
def clip(): return open(clip_path).read() if os.path.exists(clip_path) else ""
def forget():
    if os.path.exists(clip_path): os.remove(clip_path)
def save(name, data): open(f"{out_dir}/{name}", "w").write(data)
end = time.time() + 20
while time.time() < end and "Printer on fire" not in text(): pump(0.3)
pump(0.8)
save("footer-list.txt", squeeze(screen(out, 40, 180)[-1]))
key(b"Y"); save("list.txt", clip()); save("status-list.txt", status())
key(b"\r", 1.5)  # open the issue (focus the Detail pane)
save("footer-detail.txt", squeeze(screen(out, 40, 180)[-1]))
forget()
key(b"Y"); save("detail.txt", clip()); save("status-detail.txt", status())
open(f"{w}/clip-fails", "w").close()
key(b"Y"); save("status-error.txt", status())
os.remove(f"{w}/clip-fails")
if mode == "herdr":
    key(b"a"); key(b"\r", 1.2)  # Work with agent > new Claude session > context preview
    forget()
    key(b"Y"); save("preview.txt", clip()); save("status-preview.txt", status())
    key(b"\r", 2.0)  # send
    key(b"1"); key(b"a"); key(b"\r", 1.2)
    forget()
    key(b" "); key(b"Y"); save("preview-toggled.txt", clip())  # Description left out: copy exactly what the preview shows
    key(b"\r", 2.0)
    for n in (1, 2):
        p = f"{out_dir}/prompt{n}.txt"
        save(f"sent{n}.txt", open(p).read() if os.path.exists(p) else "")
os.kill(pid, signal.SIGKILL)
PY
}

for mode in herdr standalone; do
  step "TUI in a pty, mode: $mode (stub pbcopy first on PATH)"
  run_tui "$mode"; O="$W/out"
  echo "footer (list):   $(cat "$O/footer-list.txt")"
  echo "footer (detail): $(cat "$O/footer-detail.txt")"
  echo "status after Y in the list:   $(cat "$O/status-list.txt")"
  echo "status after Y in the detail: $(cat "$O/status-detail.txt")"
  echo "status when the clipboard fails: $(cat "$O/status-error.txt")"
  mkdir -p "$W/$mode"; cp "$O"/* "$W/$mode/"
done
H="$W/herdr"; S="$W/standalone"

step "assertions"
for m in "$H" "$S"; do
  n="$(basename "$m")"
  [ -s "$m/list.txt" ] && grep -q "^You are helping with Redmine issue #1 on 'stand': Printer on fire" "$m/list.txt" && grep -q '<redmine-data>' "$m/list.txt" && ok "$n: Y in the list copied the full Context (header, untrusted wrapper)" || fail "$n: list copy"
  cmp -s "$m/list.txt" "$m/detail.txt" && ok "$n: Y in the detail copied the same Context" || fail "$n: detail copy differs"
  grep -q 'Copied #1 context ([0-9]* characters); left out: Related issues, Attachments' "$m/status-list.txt" && ok "$n: status names issue, size, omitted sections" || fail "$n: status: $(cat "$m/status-list.txt")"
  grep -q 'Cannot copy #1 context: pbcopy failed' "$m/status-error.txt" && ok "$n: clipboard failure shows the error" || fail "$n: error status: $(cat "$m/status-error.txt")"
  grep -q 'Y copy' "$m/footer-list.txt" && grep -q 'Y copy' "$m/footer-detail.txt" && ok "$n: footer hint Y" || fail "$n: footer hint"
  if grep -qi 'api[_ -]*key\|k3y\|token' "$m/list.txt"; then fail "$n: credential in the Context"; else ok "$n: no credential in the Context"; fi
done
cmp -s "$H/list.txt" "$S/list.txt" && ok "Herdr and standalone copy the same Context" || fail "Herdr/standalone differ"
grep -q ' a agent' "$H/footer-detail.txt" && ! grep -q ' a agent' "$S/footer-detail.txt" && ok "agent hint only in Herdr; Y hint in both" || fail "agent hint gating"
[ -s "$H/sent1.txt" ] && cmp -s "$H/sent1.txt" "$H/list.txt" && ok "copied Context == Context sent to the agent (same issue)" || fail "copy != sent"
[ -s "$H/preview.txt" ] && cmp -s "$H/preview.txt" "$H/sent1.txt" && ok "Y in the preview copied the previewed text" || fail "preview copy"
[ -s "$H/preview-toggled.txt" ] && cmp -s "$H/preview-toggled.txt" "$H/sent2.txt" && ! cmp -s "$H/sent1.txt" "$H/sent2.txt" && ! grep -q '## Description' "$H/sent2.txt" && ok "preview with Description toggled off: copied == sent" || fail "toggled preview"
[ ! -e "$S/sent1.txt" ] && ok "standalone: nothing sent to an agent" || fail "standalone sent a prompt"

step "what Y copied in Herdr mode (full Context)"; cat "$H/list.txt"
stand_end

#!/usr/bin/env python3
"""End-to-end smoke: mock Redmine on localhost, real TUI in a pty (API-key auth, macOS keychain)."""
import json, os, pty, re, select, subprocess, sys, tempfile, threading, time, urllib.parse, urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "stand"))
from mock_redmine import LOG, GETS, RAW, ISSUES, start
srv, port = start()
cfgdir = tempfile.mkdtemp()
open(f"{cfgdir}/config.toml", "w").write(f'active = "smoke"\npage_size = 25\n[[connection]]\nname = "smoke"\nurl = "http://127.0.0.1:{port}"\nauth = "apikey"\nallow_http = true\n')
exe = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "target", "debug", "redmine_tui"))
os.environ["REDMINE_TUI_SECRET_FILE"] = f"{cfgdir}/secrets.json"  # file store: the OS keychain is never touched (ADR-0015)
subprocess.run([exe, "--store-secret", "smoke", "api_key"], input=b"k3y", check=True, env=dict(os.environ, REDMINE_TUI_CONFIG_DIR=cfgdir))
fakebin = tempfile.mkdtemp(); clip = f"{fakebin}/clip.txt"
open(f"{fakebin}/pbcopy", "w").write(f"#!/bin/sh\ncat > {clip}\n"); os.chmod(f"{fakebin}/pbcopy", 0o755)
herdr_calls = f"{fakebin}/herdr_calls.txt"
open(f"{fakebin}/herdr", "w").write(f"#!/bin/sh\necho \"$@\" >> {herdr_calls}\necho '{{}}'\n"); os.chmod(f"{fakebin}/herdr", 0o755)
# Herdr mode: the env Herdr sets in a pane plus a reachable herdr CLI (stub)
env = dict(os.environ, REDMINE_TUI_CONFIG_DIR=cfgdir, HERDR_PANE_ID="p1", HERDR_WORKSPACE_ID="w1", HERDR_BIN_PATH=f"{fakebin}/herdr", TERM="xterm-256color", PATH=f"{fakebin}:{os.environ['PATH']}")
pid, fd = pty.fork()
if pid == 0:
    os.execve(exe, [exe], env)
import fcntl, struct, termios
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 140, 0, 0))
out = b""
def pump(t=0.6):
    global out
    end = time.time() + t
    while time.time() < end:
        r, _, _ = select.select([fd], [], [], 0.1)
        if r:
            try: out += os.read(fd, 65536)
            except OSError: return
def send(s, t=0.6): os.write(fd, s.encode()); pump(t)
def click(col, row, t=0.8): send(f"\x1b[<0;{col};{row}M\x1b[<0;{col};{row}m", t)
import unicodedata
ROWS, COLS = 40, 140
def screen():
    g = [[" "] * COLS for _ in range(ROWS)]
    r = c = 0
    txt = out.decode("utf-8", "replace")
    i = 0
    while i < len(txt):
        ch = txt[i]
        if ch == "\x1b" and i + 1 < len(txt) and txt[i + 1] == "[":
            j = i + 2
            while j < len(txt) and not txt[j].isalpha(): j += 1
            params, fin = txt[i + 2:j], txt[j] if j < len(txt) else ""
            if fin == "H":
                p = [x for x in re.split("[;]", params.lstrip("?")) if x != ""]
                r, c = (int(p[0]) - 1, int(p[1]) - 1) if len(p) == 2 else (0, 0)
            elif fin == "J": g = [[" "] * COLS for _ in range(ROWS)]
            elif fin == "K":
                for x in range(c, COLS): g[r][x] = " "
            i = j + 1
            continue
        if ch == "\x1b": i += 2; continue
        if ch in "\r\n": i += 1; continue
        w = 2 if unicodedata.east_asian_width(ch) in "WF" else (0 if unicodedata.combining(ch) else 1)
        if 0 <= r < ROWS and 0 <= c < COLS and w:
            g[r][c] = ch
            if w == 2 and c + 1 < COLS: g[r][c + 1] = ""
        c += w
        i += 1
    return ["".join(row) for row in g]
def plain(): return re.sub(r"\s+", "", "".join(screen())).encode()
def seen(x): return re.sub(r"\s+", "", x).encode() in plain()
def mark(): pass
fails = []
snaps = {}
def check(c, m):
    if not c:
        fails.append(m)
        if os.environ.get("DBG"): snaps[m] = "\n".join(l.rstrip() for l in screen() if l.strip())
def delay(path, s=0, status=None):
    urllib.request.build_opener(urllib.request.ProxyHandler({})).open(f"http://127.0.0.1:{port}/__delay?" + urllib.parse.urlencode(dict(path=path, s=s, **({"status": status} if status else {})))).read()
def last_issues(): return [q for p, q in GETS if p == "/issues.json"][-1]

t0 = time.time()
while time.time() - t0 < 20 and not seen("Printer on fire"): pump(0.3)
print("first list after %.1fs" % (time.time() - t0))
check(seen("Printer on fire") and seen("Plain bug"), "issue list")
pump(0.6)
check(seen("1-33/300") and seen("page1/10") and last_issues().get("limit") == "33", "page = window rows (33) + bottom bar 1-33/300")
pump(0.6)
check(seen("Assigned to me") and seen("All projects"), "header chips")
pump(1.0)
check(seen("Steps") and not seen("h2.Steps") and seen("puts 1") and seen("Customerref"), "right pane: full issue, rendered description, custom fields")
check("Status" not in screen()[3] and "Updated" not in screen()[3], "beside the issue pane the list shows only # and subject")
send("e", 0.8); check("Status" in screen()[3] and "Updated" in screen()[3], "issue not visible (compact): list shows fields"); send("e", 0.8)
# Tab swaps panes, 1/2/3 pick sections
send("\t"); check(seen("prev/next"), "Tab focuses the issue pane")
def bar(): return re.sub(r"\s+", " ", screen()[ROWS - 1])
check("n link" in bar() and "d download" in bar() and "b back" not in bar(), "footer: link and download for an issue that has them, no back without a trail")
check(seen("3Agents") and seen("1-3section") and seen("agent"), "Herdr mode: Agents tab and agent hints shown")
send("2", 0.8); check(seen("Hi,weareonit") and seen("secondnote") and not seen("status_id") and "────" in "".join(screen()), "Conversation: notes only, separated by rules")
send("1", 0.8); check(seen("Steps"), "1 = Overview")
# links
send("n", 0.5); send("\r", 1.2); check(seen("#1›#2Plainbug"), "Enter on #2 link opens it (trail #1 › #2)")
check("b back" in bar() and "n link" not in bar(), "footer: back on a trail, no link hint without links")
send("b", 1.2); check(seen("#1Printeronfire") and not seen("#1›#2"), "b goes back")
row = next((n for n, l in enumerate(screen()) if l.find("#3", 60) > 0 and "see" in l), None)
check(row is not None, "#3 link visible in description")
if row is not None:
    mark(); click(screen()[row].find("#3", 60) + 1, row + 1, 1.2)
    check(seen("permissiondenied") or seen("403"), "403 on a linked issue is shown")
send("\t", 0.5)
# selection on a forbidden issue shows the error in the pane
send("j"); send("j", 1.5); check(seen("#3:") and (seen("permissiondenied") or seen("403")), "pane shows 403 for the selected issue")
send("k"); send("k", 1.0)
# double click on a list row: opens the issue and copies "#id subject"
row = next(n for n, l in enumerate(screen()) if "Printer on fire" in l[:50])
col = screen()[row].index("Printer on fire") + 1
click(col, row + 1, 0.1); click(col, row + 1, 1.2)
check(open(clip).read() == "#1 Printer on fire", "double click on a list row copies number and subject")
send("b", 0.8)
# mouse: click header "Subject" -> server sort
click(14, 4, 1.0)
check(last_issues().get("sort", "").startswith("subject"), "header click sorts by subject")
send("G"); send("\x1b[B"); send("\r", 1.0)
check(last_issues().get("sort", "").startswith("status,"), "group sorts server-side by status first")
check(seen("▾New") or seen("▾InProgress"), "group header rows")
send("x", 1.0); q = last_issues()
check("assigned_to_id" not in q and q.get("sort") == "updated_on:desc", "x clears filters/sort/group")
send("P", 0.8); check(seen("Alpha") and seen("Gamma") and not seen("Beta"), "tree starts collapsed")
send("/"); send("beta"); check(seen("Beta") and seen("Alpha"), "filter shows match with parent")
send("\r"); send("\r", 1.0)
check(last_issues().get("project_id") == "2" and seen("Project:Beta"), "project picked -> filter + chip")
send("q", 0.8); send("\r", 1.0); check(last_issues().get("query_id") == "7" and seen("Query:Mybugs"), "saved query")
send("x", 1.0)
# search = subject filter inside /issues.json, full rows, status/mine kept
def raw_gets(): return [u for p, u in RAW if p == "/issues.json"][-1]
send("m", 1.0); send("/"); send("Plain"); send("\r", 1.0)
r = raw_gets()
check("f%5B%5D=subject" in r and "op%5Bsubject%5D=%7E" in r and "Plain" in r and "op%5Bstatus_id%5D=o" in r and "v%5Bassigned_to_id%5D%5B%5D=me" in r, "search = subject filter + status + mine in /issues.json")
check(seen("Subject:Plain") and seen("Assignedtome") and seen("Status:open"), "search chip next to status/mine chips")
send("e", 0.8); check("Status" in screen()[3] and "Assignee" in screen()[3], "search results keep Status/Assignee columns"); send("e", 0.8)
click(14, 4, 1.0); check(last_issues().get("sort", "").startswith("subject"), "sort works after search")
send("\x1b", 1.0); check(not seen("Subject:Plain"), "Esc clears the search")
# issue number opens the issue with focus in the pane
send("/"); send("2"); send("\r", 1.2); check(seen("#2Plainbug") and seen("prev/next"), "number search opens the issue, pane focused")
send("\t", 0.5)
# mouse selection in the detail pane copies to the clipboard
send("\x1b", 0.5); send("x", 1.0); send("\r", 1.0)
r0 = next((n for n, l in enumerate(screen()) if "Assignee" in l and l.find("Assignee") > 50), None)
if r0 is not None:
    c0 = screen()[r0].find("Assignee"); send(f"\x1b[<0;{c0+1};{r0+1}M", 0.2); send(f"\x1b[<32;{c0+8};{r0+1}M", 0.2); send(f"\x1b[<0;{c0+8};{r0+1}m", 1.5)
    check(os.path.exists(clip) and open(clip).read().startswith("Assignee"), "drag in the issue pane copies the selected text")
    send(f"\x1b[<0;{c0+1};{r0+1}M\x1b[<0;{c0+1};{r0+1}m", 0.1); send(f"\x1b[<0;{c0+1};{r0+1}M\x1b[<0;{c0+1};{r0+1}m", 0.8)
    check(open(clip).read() == "Assignee:", "double click copies the word")
else: check(False, "Assignee row visible in the issue pane")
send("\t", 0.4)
send("]", 1.0); check(last_issues().get("offset") == "33", "next page offset 33")
send("\x1b[D", 1.0); check(last_issues().get("offset") == "0", "Left arrow = previous page")
send("\x1b[C", 1.0); check(last_issues().get("offset") == "33", "Right arrow = next page")
send("[", 0.8)
before = screen()[2].find("┐")
send("\x1b[<0;58;10M", 0.3); send("\x1b[<32;90;10M", 0.3); send("\x1b[<0;90;10m", 0.8)
after = screen()[2].find("┐")
check(before < 70 < 80 < after < 100, f"divider drag resizes panes ({before}->{after})")
send("\r", 0.8)
send("\x1b[C", 1.2); check(seen("#2Plainbug"), "Right arrow in detail = next issue")
check(seen("…"), "wide table is shrunk to the pane (ellipsis, no wrap)")
send("\x1b[D", 1.2); check(seen("#1Printeronfire"), "Left arrow in detail = previous issue")
send("c"); send("hello note"); send("\x13", 1.0)
check(any(m == "PUT" and b.get("issue", {}).get("notes") == "hello note" for m, _, b in LOG), "note PUT")
send("s"); send("\r", 1.0); check(any(b.get("issue", {}).get("status_id") == 2 for _, _, b in LOG), "status PUT")
# a tall window needs more than one request (Redmine caps a page at 100 rows)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 130, 140, 0, 0)); ROWS = 130; pump(4.0)
reqs = [q for p, q in GETS if p == "/issues.json"]
send("Q", 0.5)
# standalone mode: no pane/workspace env; the herdr stub on PATH must never be called
os.waitpid(pid, 0)
env = {k: v for k, v in os.environ.items() if not k.startswith("HERDR_") or k == "REDMINE_TUI_SECRET_FILE"}
env.update(REDMINE_TUI_CONFIG_DIR=cfgdir, TERM="xterm-256color", PATH=f"{fakebin}:{os.environ['PATH']}")
os.remove(herdr_calls) if os.path.exists(herdr_calls) else None
out = b""
pid, fd = pty.fork()
if pid == 0:
    os.execve(exe, [exe], env)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 140, 0, 0)); ROWS = 40
t0 = time.time()
while time.time() - t0 < 20 and not seen("Printer on fire"): pump(0.3)
check(seen("Printer on fire") and seen("Plain bug"), "standalone: issue list")
check(not seen("Agent") and not seen("pane"), "standalone: no agent text or pane error banner")
send("\r", 1.0)
bar = re.sub(r"\s+", "", screen()[ROWS - 1])
check(seen("1Overview") and seen("2Conversation") and not seen("3Agents") and not seen("Agents"), "standalone: no Agents tab")
check("1-2section" in bar and "agent" not in bar and "1-3section" not in bar, "standalone: footer without agent hints")
send("3", 0.6); send("a", 0.6); send("g", 0.6)
check(not seen("Workwithagent") and not seen("Agentsessions") and not seen("Noagentsessions"), "standalone: 3, a and g do nothing")
send("2", 0.8); check(seen("Hi,weareonit"), "standalone: Conversation section still works")
send("?", 0.8); check(seen("Help") and seen("issue list") and not seen("agent"), "standalone: help opens without agent entries")
send("/agent", 0.6); check(seen("nothing matches"), "standalone: no agent entry anywhere in help"); send("\x1b", 0.3); send("\x1b", 0.5)
send("c", 0.8); check(seen("Noteon#1"), "standalone: editing still works")
send("\x1b[200~" + "\n".join(f"line{i:02}" for i in range(50)) + "\x1b[201~", 0.8); check(seen("line49") and not seen("line00"), "editor: follows the text being typed")
send("\x1b[5~" * 6, 0.8); check(seen("line00") and not seen("line49"), "editor: PgUp scrolls to the start"); send("\x1b", 0.5)
check(not os.path.exists(herdr_calls), "standalone: the herdr binary is never run")
send("\x1b", 0.4); send("Q", 0.5)
# standalone without REDMINE_TUI_CONFIG_DIR: the Connections come from $HOME/.config/redmine-tui (no herdr lookup)
os.waitpid(pid, 0)
home = tempfile.mkdtemp(); os.makedirs(f"{home}/.config/redmine-tui")
open(f"{home}/.config/redmine-tui/config.toml", "w").write(open(f"{cfgdir}/config.toml").read())
env.pop("REDMINE_TUI_CONFIG_DIR"); env["HOME"] = home
out = b""
pid, fd = pty.fork()
if pid == 0:
    os.execve(exe, [exe], env)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 140, 0, 0)); ROWS = 40
t0 = time.time()
while time.time() - t0 < 20 and not seen("Printer on fire"): pump(0.3)
# the secret store is a file (not the per-HOME keychain), so reaching the issue list proves the Connection came from $HOME/.config/redmine-tui
check(seen("Printer on fire") and not seen("Agent"), "standalone: config fallback is $HOME/.config/redmine-tui")
check(not os.path.exists(herdr_calls), "standalone: the herdr binary is still never run")
send("Q", 0.5)
open(f"{cfgdir}/config.toml", "a").write(f'[[connection]]\nname = "oa"\nurl = "http://127.0.0.1:{port}"\nauth = "oauth"\nclient_id = "cid"\nallow_http = true\n')
granted = "view_issues add_issues edit_issues view_wiki_pages view_wiki_edits edit_wiki_pages view_time_entries log_time view_news view_files view_documents view_calendar view_gantt admin helpdesk_view_tickets view_project"
subprocess.run([exe, "--store-secret", "oa", "tokens"], input=json.dumps({"access": "a", "refresh": None, "expires_at": 0, "scope": granted}).encode(), check=True, env=dict(os.environ, REDMINE_TUI_CONFIG_DIR=cfgdir))
# slow and failing Server (ADR-0019): the mock delays or refuses one path at a time
os.waitpid(pid, 0)
env = {k: v for k, v in os.environ.items() if not k.startswith("HERDR_")}
env.update(REDMINE_TUI_CONFIG_DIR=cfgdir, TERM="xterm-256color", PATH=f"{fakebin}:{os.environ['PATH']}")
delay("/users/current.json", 3)
out = b""
pid, fd = pty.fork()
if pid == 0:
    os.execve(exe, [exe], env)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 140, 0, 0)); ROWS = 40
pump(1.0); send("?", 0.6); check(seen("Help"), "slow: keys work while connecting"); send("\x1b", 0.3)
check(seen("Connectingto"), "slow: the header says it is connecting")
delay("/users/current.json"); pump(3.5)
check(seen("Printer on fire") and seen("Steps"), "slow: the list and the first issue arrive")
delay("/issues/2.json", 3)
send("j", 0.8); check(seen("#2Plainbug") and seen("loadingfullissue"), "slow: the list's summary shows at once")
send("\t", 0.4); send("s", 0.4); check(seen("Loading#2") and not seen("Changestatus"), "slow: nothing is changed from a summary"); send("\t", 0.4)
send("k", 3.5); check(seen("Steps") and not seen("loadingfullissue"), "slow: the late answer for #2 does not replace #1")
delay("/issues/2.json")
delay("/issues.json", 0, 500); send("r", 1.0)
check(seen("Refreshfailed") and seen("STALE") and seen("Plain bug"), "failing: a refused refresh keeps the list")
delay("/issues.json"); send("r", 1.0); check(not seen("STALE") and not seen("Refreshfailed"), "failing: r retries")
delay("/issues.json", 8); send("r", 0.5); check(seen("Loadingissues"), "slow: the header says the list is loading")
t0 = time.time(); send("Q", 0.3); os.waitpid(pid, 0); check(time.time() - t0 < 3, "slow: quit does not wait for the Server")
delay("/issues.json")
# extension Screens, a Scope and a Move (ADR-0016): the agile extension registered in the config dir, standalone mode
agile = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "extensions", "agile", "agile"))
reg = subprocess.run([exe, "--profile", "operator", "ext", "register", "agile", agile], capture_output=True, env=dict(os.environ, REDMINE_TUI_CONFIG_DIR=cfgdir), text=True)
check(reg.returncode == 0, "agile extension registers: " + reg.stderr[:200])
env = {k: v for k, v in os.environ.items() if not k.startswith("HERDR_")}
env.update(REDMINE_TUI_CONFIG_DIR=cfgdir, TERM="xterm-256color", PATH=f"{fakebin}:{os.environ['PATH']}")
out = b""
pid, fd = pty.fork()
if pid == 0:
    os.execve(exe, [exe], env)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 140, 0, 0)); ROWS = 40
t0 = time.time()
while time.time() - t0 < 20 and not seen("Printer on fire"): pump(0.3)
check(not seen("Scope:none") and "S scope" not in re.sub(r"\s+", " ", screen()[ROWS - 1]), "screens: no Scope chip or hint without a project")
send("B", 0.6); check(not seen("InProgress1") and "screens" not in re.sub(r"\s+", " ", screen()[ROWS - 1]), "screens: no B hint and B does nothing without a project")
send("P", 0.8); send("/"); send("alpha"); send("\r"); send("\r", 1.0)
check(seen("Scope:none") and "S scope" in re.sub(r"\s+", " ", screen()[ROWS - 1]), "screens: the Scope chip and hint appear with a project")
send("B", 0.6); check(not seen("InProgress1") and "B screens" not in re.sub(r"\s+", " ", screen()[ROWS - 1]), "screens: no B hint and B does nothing until a Scope is chosen")
send("S", 1.5)
check(seen("Sprints:Sprint1") and seen("Sprints:Sprint0"), "screens: S lists the extension's choices")
send("j"); send("\r", 1.5)
check(seen("Sprints:Sprint1") and "agile_sprints" in str(last_issues()) or any("agile_sprints" in u for p, u in RAW if p == "/issues.json"), "screens: the Scope narrows the issue list through its Server filter")
check("B screens" in re.sub(r"\s+", " ", screen()[ROWS - 1]), "screens: the B hint appears once a Scope is chosen")
send("B", 0.5); send("\r", 4.0)
check(seen("Alpha·Sprints:Sprint1") and seen("InProgress1") and seen("#1Bug") and seen("Printeronfire") and seen("0/1done"), "screens: the board shows the sprint's card in its status column")
check(not seen("Closed") and not seen("New0"), "screens: no column for a status the card cannot reach")
check(seen("5sp") and seen("MockUser"), "screens: the card shows story points and assignee")
send("\t", 4.0); check(seen("Burndown:Sprint1") and seen("Remaining") and seen("Ideal") and seen("01-05"), "screens: Tab shows a chart with axis labels and legend")
send("\t"); send("\t"); send("\t", 4.0); check(seen("Velocity:Sprint1") and seen("Added") and seen("Burned"), "screens: the sprint's velocity, per day, with a legend")
send("\t", 4.0); check(seen("InProgress1") and seen("#1Bug"), "screens: Tab wraps around to the board")
send("?", 0.6); send("/screens", 0.6); check(seen("drag a card"), "screens: help describes them"); send("\x1b", 0.3); send("\x1b", 0.4)
def moves(): return [b for m, pth, b in LOG if m == "PUT" and pth == "/issues/1.json" and "status_id" in b.get("issue", {})]  # not the position writes
def find(t): return next((n + 1, l.index(t) + 1) for n, l in enumerate(screen()) if t in l)
def mouse(button, x, y, end="M", t=0.4): send(f"\x1b[<{button};{x};{y}{end}", t)
before = len(moves())
y, x = find("#1 Bug")
mouse(2, x, y)
check(seen("Movetostatus") and seen("Assignto") and seen("Copy#idsubject"), "screens: a right click opens the card menu")
send("\x1b", 0.6); check(not seen("Movetostatus"), "screens: Esc closes the card menu")
_, tx = find("Resolved 0"); mouse(0, x, y); mouse(32, tx, y + 6)
check(screen()[y + 5].count("#1 Bug") == 1, "screens: the held card follows the pointer")
send("\x1b", 0.6); mouse(0, tx, y + 6, "m")
check(len(moves()) == before, "screens: Esc cancels a drag, nothing is written")
_, tx = find("Resolved 0"); y, x = find("#1 Bug"); mouse(0, x, y); mouse(32, tx + 2, y); mouse(0, tx + 2, y, "m", 4.0)
check(len(moves()) == before + 1 and moves()[-1].get("issue", {}).get("status_id") == 4, "screens: a drop writes the new status once, without asking")
check(seen("Resolved1") and seen("Moved#1"), "screens: the card is in its new column")
send("m", 0.8); send("\r", 4.0)
check(len(moves()) == before + 2 and moves()[-1].get("issue", {}).get("status_id") == 2, "screens: m moves to the chosen column")
send("C", 1.0); check(seen("Connections") and seen("● smoke"), "popup: C opens over a board"); send("\x1b", 0.6); check(seen("InProgress1") and not seen("esc close"), "popup: Esc goes back to the board")
send("\x1b", 0.6); check(seen("·Issues") and not seen("InProgress1"), "screens: Esc goes back to the list")
# Connections popup: over the list, live status, Esc restores what was there
send("C", 1.5)
check(seen("Connections") and seen("● smoke") and seen("Connected") and seen("Permissions inherited from user role"), "C: popup with the active Connection, its live status and Auth mode")
check(seen("refresh") and seen("filter") and not seen("login with code"), "popup: only the keys that can act on an API-key Connection")
if os.environ.get("SHOW"): print("\n".join(l.rstrip() for l in screen()))
send("/", 0.3); send("zzz", 0.4); check(seen("nothing matches"), "popup: the filter narrows the list"); send("\x1b", 0.4); check(seen("● smoke"), "popup: Esc clears the filter first")
delay("/users/current.json", 2); send("r", 0.5); check(seen("Checking"), "popup: r asks again"); send("j", 0.2); send("\x1b", 0.5)
check(not seen("Connections") and seen("·Issues"), "popup: Esc closes it while a check is still running")
delay("/users/current.json", 0, 503); send("C", 1.0); send("r", 1.0); check(seen("Server error 503"), "popup: a failing Server is named")
send("\r", 1.0); check(seen("Connections") and seen("smoke:"), "popup: a failed connect keeps the popup and says why"); delay("/users/current.json"); send("\x1b", 0.5)
check(seen("smoke (Mock User)") and not seen("● smoke"), "popup: and keeps the current Connection")
# attachment download: the metadata's content_url (http://x/...) is another host; only the Server's own path by id is used
send("/"); send("\x15"); send("2"); send("\r", 1.5)
y, x = find("#1      Printer"); mouse(0, x, y); mouse(0, x, y, "m"); send("\r", 1.0)  # the attachment is on #1
saved = os.path.join(tempfile.mkdtemp(), "log.txt")
send("d", 0.6); send("\r", 0.6); send(f"\x15{saved}"); send("\r", 1.5)
check(os.path.exists(saved) and os.path.getsize(saved) == 120, "d saves an attachment whose content_url is on another host")
send("x", 1.0)
# Granted scopes: a compact summary in the popup, everything in the viewer
send("C", 1.2); send("j", 0.6)
check(seen("Granted scopes (16)") and seen("s Details") and not seen("view_wiki_edits"), "popup: scopes are summarised, not dumped")
if os.environ.get("SHOW"): print("\n".join(l.rstrip() for l in screen()))
send("s", 0.8); check(seen("Issues (3)") and seen("add_issues") and seen("Your Redmine roles"), "scopes: grouped by module, one identifier per line")
if os.environ.get("SHOW"): print("\n".join(l.rstrip() for l in screen()))
send("/", 0.3); send("helpdesk", 0.4); check(seen("Other / plugin scopes (1)") and seen("helpdesk_view_tickets") and not seen("add_issues"), "scopes: search; unknown ones are under Other")
send("\r", 0.3); send("j", 0.3); send("y", 0.6); check(open(clip).read() == "helpdesk_view_tickets", "scopes: y copies the exact name")
send("\x1b", 0.4); send("\x1b", 0.5); check(seen("Connections") and seen("s Details") and not seen("Your Redmine roles"), "scopes: Esc returns to the same popup row")
send("\x1b", 0.5)
# logout, delete, and a new API-key Connection chosen with the arrows
send("C", 1.0); send("j", 0.4); send("x", 1.2); check(seen("Not logged in") and seen("Logged out of oa"), "popup: x logs out and the status follows")
send("D", 0.6); check(seen("Delete connection 'oa'"), "popup: D asks first"); send("k", 0.3); send("\r", 0.8); check(seen("Deleted oa") and not seen("○ oa"), "popup: D deletes")
send("n", 0.6); send("two\r"); send(f"\x15http://127.0.0.1:{port}\r"); send("\x1b[C", 0.4)
check(seen("‹ API key ›") and not seen("OAuth client ID"), "new connection: the arrows choose API key and the OAuth fields go")
send("\r"); send("k3y\r", 2.5)
check(seen("two (Mock User)") and not seen("esc close"), "new connection: save & connect switches and closes the popup")
# edit: rename keeps the API key for the same Server; another address must not receive it
send("C", 1.0); send("e", 0.6); check(seen("Edit connection 'two'") and seen(f"127.0.0.1:{port}"), "edit: e opens the filled form")
send("\x15three\r"); send("\r"); send("\r"); send("\r", 2.5)
check(seen("three (Mock User)") and not seen("esc close"), "edit: a rename keeps the stored key and reconnects")
send("C", 1.0); check(seen("● three") and not seen("○ two"), "edit: the old name is gone")
send("e", 0.6); send("\t"); send(f"\x15http://localhost:{port}\r"); send("\r"); send("\r", 1.0)
check(seen("type the API key again"), "edit: a stored key is not sent to another address")
send("\x1b", 0.5); send("\x1b", 0.5)
check(seen("three (Mock User)"), "edit: cancelling leaves the Connection as it was")
# new OAuth Connection (ADR-0017): short form, scopes asked for only when the Server does not tell them
send("C", 0.6); send("n", 0.6)
form = "\n".join(screen())
if os.environ.get("SHOW"): print(form)
check("OAuth client ID" in form and "Scopes (empty" not in form and "API key  " not in form, "oauth form: only name, URL, auth, client ID, secret and redirect")
send("\x01", 0.4); check("Scopes (empty" in "\n".join(screen()), "oauth form: Ctrl+A shows the advanced fields")
send("\x01", 0.4)
send("fresh\r"); send(f"\x15http://127.0.0.1:{port}\r"); send("\r"); send("cid\r"); send("\r"); send("\r", 1.5)
check("does not tell" in "\n".join(screen()), "oauth: a Server without metadata asks how to get the scopes")
send("j", 0.3); send("\r", 0.5)
send("\x1b[200~view_issues\nlog_time\n\x1b[201~", 0.5)
check("view_issues log_time" in "\n".join(screen()), "oauth: a list pasted as lines stays separate names")
send("\x1b", 0.5)
send("Q", 0.5)
os.waitpid(pid, 0)
# no Connection yet: the popup over an empty workspace; Esc stays, q quits
env["REDMINE_TUI_CONFIG_DIR"] = tempfile.mkdtemp()
out = b""
pid, fd = pty.fork()
if pid == 0:
    os.execve(exe, [exe], env)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 140, 0, 0)); ROWS = 40
pump(1.5); send("\x1b", 0.5)
check(seen("No connections yet") and seen("q quit") and not seen("esc close"), "no connection: the popup is shown and Esc keeps it")
send("q", 0.5)
check(os.waitpid(pid, os.WNOHANG)[0] == pid, "no connection: q quits")
if os.environ.get("DBG"):
    for m, sn in list(snaps.items())[:int(os.environ.get("DBG"))]: print("=== FAIL:", m); print(sn[:900]); print("[...]"); print(sn[-900:])
print("FAIL: " + "; ".join(fails) if fails else "smoke OK"); sys.exit(1 if fails else 0)

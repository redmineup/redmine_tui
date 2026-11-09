#!/usr/bin/env python3
"""End-to-end smoke: mock Redmine on localhost, real TUI in a pty (API-key auth, macOS keychain)."""
import json, os, pty, re, select, subprocess, sys, tempfile, threading, time, urllib.parse
from http.server import BaseHTTPRequestHandler, HTTPServer

LOG, GETS, RAW = [], [], []
TOTAL = 300
def issue(i, subj, status, desc):
    return {"id": i, "subject": subj, "description": desc, "created_on": "2026-01-01T10:00:00Z", "updated_on": f"2026-01-{(i % 28) + 1:02d}T10:00:00Z",
            "project": {"id": 1, "name": "Alpha"}, "tracker": {"name": "Bug"}, "status": {"id": 1 if status == "New" else 2, "name": status}, "priority": {"name": "Normal"},
            "author": {"name": "Cust"}, "assigned_to": {"name": "Me"}, "attachments": [], "allowed_statuses": [{"id": 2, "name": "In Progress"}],
            "custom_fields": [{"id": 1, "name": "Customer ref", "value": "ACME-42"}],
            "journals": [{"id": 10 * i, "created_on": "2026-01-01T11:00:00Z", "user": {"name": "Agent"}, "notes": "Hi, we are on it", "details": []},
                         {"id": 10 * i + 1, "created_on": "2026-01-01T12:00:00Z", "user": {"name": "Agent"}, "notes": "", "details": [{"property": "attr", "name": "status_id", "old_value": "1", "new_value": "2"}]},
                         {"id": 10 * i + 2, "created_on": "2026-01-01T13:00:00Z", "user": {"name": "Agent"}, "notes": "second note about #3", "details": []}]}
ISSUES = {1: issue(1, "Printer on fire", "New", "h2. Steps\n\n* one *bold*\n\nsee #2 and #3\n\n<pre><code class=\"ruby\">puts 1\n</code></pre>\n\nbad \x1b[31mred"),
          2: issue(2, "Plain bug", "In Progress", "# Plain heading\n\n```ruby\nputs 2\n```\n\n| name | value |\n|---|---|\n| aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa | bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb |"),
          3: issue(3, "Another one", "New", "third")}
ISSUES[1]["relations"] = [{"id": 1, "issue_id": 1, "issue_to_id": 3, "relation_type": "relates"}]
ISSUES[1]["children"] = [{"id": 2, "subject": "Child bug"}]
def listed(offset, limit):
    out = []
    for n in range(offset + 1, min(offset + limit, TOTAL) + 1):
        out.append(ISSUES.get(n) or issue(n, f"Issue {n}", "New", "x"))
    return out
PROJECTS = [{"id": 1, "name": "Alpha", "identifier": "alpha"}, {"id": 2, "name": "Beta", "identifier": "beta", "parent": {"id": 1}}, {"id": 3, "name": "Gamma", "identifier": "gamma"}]

class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def send(self, code, obj=None):
        b = json.dumps(obj).encode() if obj is not None else b""
        self.send_response(code); self.send_header("Content-Length", str(len(b))); self.send_header("Content-Type", "application/json"); self.end_headers(); self.wfile.write(b)
    def do_GET(self):
        u = urllib.parse.urlparse(self.path); p = u.path; q = dict(urllib.parse.parse_qsl(u.query)); GETS.append((p, q)); RAW.append((p, u.query))
        if self.headers.get("X-Redmine-API-Key") != "k3y": return self.send(401, {})
        if p == "/users/current.json": return self.send(200, {"user": {"firstname": "Mock", "lastname": "User"}})
        if p == "/issue_statuses.json": return self.send(200, {"issue_statuses": [{"id": 1, "name": "New"}, {"id": 2, "name": "In Progress"}]})
        if p == "/enumerations/issue_priorities.json": return self.send(200, {"issue_priorities": [{"id": 5, "name": "Normal"}]})
        if p == "/issues.json": return self.send(200, {"issues": listed(int(q.get("offset", 0)), int(q.get("limit", 25))), "total_count": TOTAL})
        if p == "/projects.json": return self.send(200, {"projects": PROJECTS, "total_count": 3})
        if p == "/queries.json": return self.send(200, {"queries": [{"id": 7, "name": "My bugs", "is_public": True}], "total_count": 1})
        m = re.match(r"/issues/(\d+)\.json", p)
        if m and int(m[1]) == 3: return self.send(403, {})  # revoked access: must be shown
        if m and int(m[1]) in ISSUES: return self.send(200, {"issue": ISSUES[int(m[1])]})
        self.send(404, {})
    def body(self): return json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
    def do_PUT(self): LOG.append(("PUT", self.path, self.body())); self.send(204)

srv = HTTPServer(("127.0.0.1", 0), H); port = srv.server_address[1]
threading.Thread(target=srv.serve_forever, daemon=True).start()
cfgdir = tempfile.mkdtemp()
open(f"{cfgdir}/config.toml", "w").write(f'active = "smoke"\npage_size = 25\n[[connection]]\nname = "smoke"\nurl = "http://127.0.0.1:{port}"\nauth = "apikey"\nallow_http = true\n')
exe = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "target", "debug", "herdr-redmine"))
subprocess.run([exe, "--store-secret", "smoke", "api_key"], input=b"k3y", check=True, env=dict(os.environ, HERDR_PLUGIN_CONFIG_DIR=cfgdir))
fakebin = tempfile.mkdtemp(); clip = f"{fakebin}/clip.txt"
open(f"{fakebin}/pbcopy", "w").write(f"#!/bin/sh\ncat > {clip}\n"); os.chmod(f"{fakebin}/pbcopy", 0o755)
env = dict(os.environ, HERDR_PLUGIN_CONFIG_DIR=cfgdir, TERM="xterm-256color", PATH=f"{fakebin}:{os.environ['PATH']}")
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
send("\t"); check(seen("prev/next") and seen("back"), "Tab focuses the issue pane")
send("2", 0.8); check(seen("Hi,weareonit") and seen("secondnote") and not seen("status_id") and "────" in "".join(screen()), "Conversation: notes only, separated by rules")
send("1", 0.8); check(seen("Steps"), "1 = Overview")
# links
send("n", 0.5); send("\r", 1.2); check(seen("#1›#2Plainbug"), "Enter on #2 link opens it (trail #1 › #2)")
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
subprocess.run(["security", "delete-generic-password", "-s", "herdr-redmine", "-a", "smoke:api_key"], capture_output=True)
if os.environ.get("DBG"):
    for m, sn in list(snaps.items())[:int(os.environ.get("DBG"))]: print("=== FAIL:", m); print(sn[:2500])
print("FAIL: " + "; ".join(fails) if fails else "smoke OK"); sys.exit(1 if fails else 0)

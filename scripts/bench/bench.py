#!/usr/bin/env python3
"""Token and call benchmarks of the herdr-redmine CLI against the mock Redmine (stdlib only, macOS: API keys use the keychain).

Run from the repository root after `cargo build`:   python3 scripts/bench/bench.py [--runs 3] [--bin target/debug/herdr-redmine]
Writes docs/benchmarks.md and docs/benchmarks.raw.json (override with --out-md / --out-json). See docs/benchmarks.md for the
method and its limits. What is measured is TASKS: each task has a success check, and the headline number is tokens per
SUCCESSFULLY completed task, not bytes per response.
"""
import argparse, json, math, os, re, shutil, statistics, subprocess, sys, tempfile, time, urllib.error, urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
MOCK = os.path.join(ROOT, "scripts", "stand", "mock_redmine.py")
KEY = "bench-key"
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))  # the mock is on localhost: never via a proxy
TOKENIZER = "heuristic-v1"

# ---- tokenizer -------------------------------------------------------------------------------------------------------

_PIECE = re.compile(r"[A-Za-z]+|\d+|\s+|[^\sA-Za-z\d]")


def tokens(text):
    """Deterministic offline estimate, `heuristic-v1`: a letter run costs ceil(len/4), a digit run ceil(len/3), every other
    non-space character 1, a whitespace run 0 when it is one plain space and 1 otherwise. It is NOT any model's tokenizer
    (no vocabulary is available offline); it is stable, monotone in content and good enough to rank formats."""
    n = 0
    for m in _PIECE.finditer(text):
        p = m.group()
        if p[0].isalpha():
            n += math.ceil(len(p) / 4)
        elif p[0].isdigit():
            n += math.ceil(len(p) / 3)
        elif p[0].isspace():
            n += 0 if p == " " else 1
        else:
            n += 1
    return n


# ---- a fresh mock Server and CLI configuration per measured variant ------------------------------------------------------

_seq = [0]


class Stand:
    def __init__(self, binary):
        self.bin = binary
        _seq[0] += 1
        self.name = f"bench-{os.getpid()}-{_seq[0]}"
        env = dict(os.environ, MOCK_API_KEY=KEY)
        self.mock = subprocess.Popen([sys.executable, "-I", MOCK], stdout=subprocess.PIPE, env=env, text=True)
        self.port = int(self.mock.stdout.readline().strip().split("=")[1])
        self.dir = tempfile.mkdtemp(prefix="bench-cfg-")
        with open(os.path.join(self.dir, "config.toml"), "w") as f:
            f.write(f'active = "{self.name}"\npage_size = 25\n[[connection]]\nname = "{self.name}"\n'
                    f'url = "http://127.0.0.1:{self.port}"\nauth = "apikey"\nallow_http = true\n')
        self.env = dict(os.environ, HERDR_PLUGIN_CONFIG_DIR=self.dir, HERDR_REDMINE_SECRET_FILE=os.path.join(self.dir, "secrets.json"))
        self.env.pop("HERDR_REDMINE_PROFILE", None)
        subprocess.run([self.bin, "--store-secret", self.name, "api_key"], input=KEY, text=True, env=self.env, check=True)

    def close(self):
        self.mock.kill()
        self.mock.wait()
        shutil.rmtree(self.dir, ignore_errors=True)

    def base(self):
        return f"http://127.0.0.1:{self.port}"

    def peek(self, path):
        """Mock-only endpoints (/__raw, /__log) are not Redmine requests and are not logged by the mock."""
        return json.load(OPENER.open(self.base() + path))

    def http_requests(self):
        return len(self.peek("/__raw")["gets"]) + len(self.peek("/__log")["writes"])

    def state(self, issue):
        req = urllib.request.Request(f"{self.base()}/issues/{issue}.json", headers={"X-Redmine-API-Key": KEY})
        return json.load(OPENER.open(req))["issue"]

    # --- the two kinds of step an agent performs ---
    def cli(self, *args, profile=None, stdin=None):
        argv = [self.bin] + (["--profile", profile] if profile else []) + list(args)
        t = time.perf_counter()
        p = subprocess.run(argv, input=stdin, capture_output=True, text=True, env=self.env)
        ms = (time.perf_counter() - t) * 1000
        shown = "redmine " + " ".join(([f"--profile {profile}"] if profile else []) + list(args))
        if stdin:
            shown += "\n" + stdin  # the agent also has to write the input file
        return {"cmd": shown, "out": p.stdout, "rc": p.returncode, "ms": ms, "err": p.stderr}

    def http(self, method, path, body=None):
        data = json.dumps(body).encode() if body is not None else None
        req = urllib.request.Request(self.base() + path, data=data, method=method,
                                     headers={"X-Redmine-API-Key": KEY, "Content-Type": "application/json"})
        t = time.perf_counter()
        rc, out = 0, ""
        try:
            with OPENER.open(req) as r:
                out = r.read().decode()
        except urllib.error.HTTPError as e:
            rc, out = 1, e.read().decode()
        ms = (time.perf_counter() - t) * 1000
        shown = f"{method} {path}" + (f" {json.dumps(body, separators=(',', ':'))}" if body is not None else "")
        return {"cmd": shown, "out": out, "rc": rc, "ms": ms, "err": ""}


# ---- extraction helpers for the success checks -------------------------------------------------------------------------

def issue_rows(out):
    """{id: (subject, status)} from a raw Redmine body, a CLI json envelope or compact output."""
    rows = {}
    try:
        j = json.loads(out)
        for r in j.get("issues") or j.get("data") or []:
            rows[r["id"]] = (r.get("subject"), (r.get("status") or {}).get("name"))
        return rows
    except (ValueError, AttributeError, TypeError):
        pass
    fields = []
    for line in out.splitlines():
        if line.startswith("@fields "):
            fields = line[8:].split(",")
        elif line.startswith("["):
            r = dict(zip(fields, json.loads(line)))
            rows[r["id"]] = (r.get("subject"), r.get("status.name"))
    return rows


def has_all(out, needles):
    return all(n in out for n in needles)


# ---- tasks ---------------------------------------------------------------------------------------------------------------
# Each variant: (name, steps(stand) -> [call...], check(calls, stand) -> bool). Every variant of a task reaches the same
# end state / answer; `check` decides whether it really did.

LIST_FIELDS = "id,subject,status.name"
# the mock implements only Redmine's f[]/op[]/v[] filter syntax (the short assigned_to_id=me form is ignored by it)
RAW_LIST = "/issues.json?f[]=status_id&op[status_id]=o&f[]=assigned_to_id&op[assigned_to_id]==&v[assigned_to_id][]=me&limit=25"


def truth_list(st):
    return issue_rows(st.http("GET", RAW_LIST)["out"])


def t1_variants():
    list_args = ["issue", "list", "--assignee", "me", "--status", "open", "--limit", "25"]

    def ok(calls, st):
        return len(calls) == 1 and calls[0]["rc"] == 0 and issue_rows(calls[0]["out"]) == truth_list(st)

    return [
        ("raw Redmine JSON", lambda st: [st.http("GET", RAW_LIST)], ok),
        ("CLI --view full", lambda st: [st.cli(*list_args, "--view", "full", "--format", "json")], ok),
        ("CLI projected JSON", lambda st: [st.cli(*list_args, "--fields", LIST_FIELDS, "--format", "json")], ok),
        ("CLI compact", lambda st: [st.cli(*list_args, "--fields", LIST_FIELDS, "--format", "compact")], ok),
    ]


NOTES5 = [f"note number {k}" for k in range(3, 8)]


def t2_variants():
    def ok(calls, st):
        return all(c["rc"] == 0 for c in calls) and has_all(calls[-1]["out"], NOTES5)

    get = ["issue", "get", "4", "--section", "notes"]
    return [
        ("raw Redmine JSON", lambda st: [st.http("GET", "/issues/4.json?include=journals")], ok),
        ("CLI notes, all (full)", lambda st: [st.cli(*get, "--view", "full", "--format", "json")], ok),
        ("CLI projected JSON", lambda st: [st.cli(*get, "--last", "5", "--fields", "id,notes", "--format", "json")], ok),
        ("CLI compact", lambda st: [st.cli(*get, "--last", "5", "--fields", "id,notes", "--format", "compact")], ok),
        ("CLI context (coding)", lambda st: [st.cli("context", "issue", "4", "--preset", "coding", "--max-notes", "5",
                                                      "--format", "text")], ok),
    ]


def t3_variants():
    def ok_raw(calls, st):
        # the last GET is the agent's verification: it must show the new status, and so must the Server
        return (all(c["rc"] == 0 for c in calls) and "Resolved" in calls[-1]["out"]
                and st.state(2)["status"]["name"] == "Resolved")

    def ok_cli(calls, st):
        # the CLI reloads the issue itself: `verified` must be true in its answer and the Server must agree
        return (len(calls) == 1 and calls[0]["rc"] == 0 and "true" in calls[0]["out"]
                and st.state(2)["status"]["name"] == "Resolved")

    def raw(st):
        return [st.http("GET", "/issue_statuses.json"), st.http("PUT", "/issues/2.json", {"issue": {"status_id": 4}}),
                st.http("GET", "/issues/2.json")]

    upd = ["issue", "update", "2", "--status", "Resolved"]
    return [
        ("raw Redmine JSON (3 requests)", raw, ok_raw),
        ("CLI --view full", lambda st: [st.cli(*upd, "--view", "full", "--format", "json", profile="developer")], ok_cli),
        ("CLI projected JSON", lambda st: [st.cli(*upd, "--fields", "id,changed,verified", "--format", "json",
                                                  profile="developer")], ok_cli),
        ("CLI compact", lambda st: [st.cli(*upd, "--fields", "id,changed,verified", "--format", "compact",
                                           profile="developer")], ok_cli),
    ]


def t4_variants():
    def ok(calls, st):
        return calls[-1]["rc"] == 0 and has_all(calls[-1]["out"], ["after the second", "late note"])

    return [
        ("raw Redmine JSON", lambda st: [st.http("GET", "/issues/777.json?include=journals")], ok),
        ("CLI journals, all (full)", lambda st: [st.cli("issue", "get", "777", "--section", "journals", "--view", "full",
                                                         "--format", "json")], ok),
        ("CLI delta (issue changes)", lambda st: [st.cli("issue", "changes", "777", "--after-journal", "7703",
                                                         "--format", "json")], ok),
        ("CLI delta, minimal compact", lambda st: [st.cli("issue", "changes", "777", "--after-journal", "7703",
                                                          "--view", "minimal", "--format", "compact")], ok),
    ]


T5_NEEDLES = ["second note about #3", "note number 6", "note number 7"]


def t5_variants():
    def ok(calls, st):
        text = "".join(c["out"] for c in calls)
        return all(c["rc"] == 0 for c in calls) and has_all(text, T5_NEEDLES)

    ids = ["1", "2", "4"]
    one = lambda st, i: st.cli("issue", "get", i, "--section", "notes", "--last", "2", "--fields", "id,notes",
                               "--format", "json")
    ops = json.dumps([{"id": i, "args": ["issue", "get", i, "--section", "notes", "--last", "2", "--fields", "id,notes"]}
                      for i in ids], separators=(",", ":"))

    def batch(st):
        path = os.path.join(st.dir, "ops.json")
        open(path, "w").write(ops)
        c = st.cli("batch", "--input", path, "--format", "json")
        c["cmd"] = "redmine batch --input ops.json --format json\n" + ops  # the agent also writes the file (path not counted)
        return [c]

    return [
        ("raw Redmine JSON (3 requests)", lambda st: [st.http("GET", f"/issues/{i}.json?include=journals") for i in ids], ok),
        ("CLI, 3 separate calls", lambda st: [one(st, i) for i in ids], ok),
        ("CLI batch, 1 call", batch, ok),
    ]


TASKS = [
    ("T1", "Find my open issues (first 25: id, subject, status)", t1_variants),
    ("T2", "Read the latest 5 notes of issue 4", t2_variants),
    ("T3", "Move issue 2 to Resolved and verify it", t3_variants),
    ("T4", "Sync issue 777: journals after cursor 7703", t4_variants),
    ("T5", "Read the latest 2 notes of issues 1, 2 and 4", t5_variants),
]


# ---- running -------------------------------------------------------------------------------------------------------------

def measure(binary, steps, check):
    st = Stand(binary)
    try:
        before = st.http_requests()
        calls = steps(st)
        http = st.http_requests() - before
        success = bool(check(calls, st))
    finally:
        st.close()
    out_tok = sum(tokens(c["out"]) for c in calls)
    cmd_tok = sum(tokens(c["cmd"]) for c in calls)
    return {
        "calls": len(calls),
        "http_requests": http,
        "output_tokens": out_tok,
        "command_tokens": cmd_tok,
        "total_task_tokens": out_tok + cmd_tok,
        "output_bytes": sum(len(c["out"].encode()) for c in calls),
        "latency_ms": sum(c["ms"] for c in calls),
        "success": success,
        "errors": sum(1 for c in calls if c["rc"] != 0),
    }


def run_all(binary, runs, only):
    results = []
    for tid, title, variants in TASKS:
        if only and tid not in only:
            continue
        for name, steps, check in variants():
            rs = [measure(binary, steps, check) for _ in range(runs)]
            det = {k: rs[0][k] for k in ("calls", "http_requests", "output_tokens", "command_tokens", "total_task_tokens",
                                         "output_bytes", "success", "errors")}
            stable = all(all(r[k] == v for k, v in det.items()) for r in rs)
            ok = sum(r["success"] for r in rs)
            results.append({"task": tid, "title": title, "variant": name, **det, "stable_across_runs": stable,
                            "runs": runs, "successes": ok,
                            "latency_ms_median": round(statistics.median(r["latency_ms"] for r in rs), 1),
                            "tokens_per_success": round(det["total_task_tokens"] * runs / ok, 1) if ok else None})
    return results


def fmt(v):
    return "n/a" if v is None else (f"{v:,.1f}".rstrip("0").rstrip(".") if isinstance(v, float) else f"{v:,}")


def markdown(results, runs):
    out = []
    for tid, title, _ in TASKS:
        rows = [r for r in results if r["task"] == tid]
        if not rows:
            continue
        base = rows[0]["total_task_tokens"]
        out += [f"### {tid}. {title}", "",
                "| Variant | Calls | HTTP | Output tokens | Command tokens | **Total task tokens** | vs raw | Bytes | Latency ms (median) | Success | Errors | **Tokens per success** |",
                "|---|---|---|---|---|---|---|---|---|---|---|---|"]
        for r in rows:
            out.append(f"| {r['variant']} | {r['calls']} | {r['http_requests']} | {fmt(r['output_tokens'])} | {fmt(r['command_tokens'])} "
                       f"| **{fmt(r['total_task_tokens'])}** | {r['total_task_tokens'] / base:.2f}x | {fmt(r['output_bytes'])} "
                       f"| {fmt(r['latency_ms_median'])} | {r['successes']}/{r['runs']} | {r['errors']} | **{fmt(r['tokens_per_success'])}** |")
        out.append("")
    return "\n".join(out)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", default=os.path.join(ROOT, "target", "debug", "herdr-redmine"))
    ap.add_argument("--runs", type=int, default=3)
    ap.add_argument("--tasks", default="", help="comma separated, e.g. T1,T4 (default all)")
    ap.add_argument("--out-md", default=os.path.join(ROOT, "docs", "benchmarks.md"),
                    help="when the file has <!-- tables:start --> and <!-- tables:end --> markers only the text between "
                         "them is replaced; otherwise the file is written with the tables alone")
    ap.add_argument("--out-json", default=os.path.join(ROOT, "docs", "benchmarks.raw.json"))
    a = ap.parse_args()
    results = run_all(a.bin, a.runs, set(filter(None, a.tasks.split(","))))
    table = markdown(results, a.runs)
    with open(a.out_json, "w") as f:
        json.dump({"tokenizer": TOKENIZER, "runs": a.runs, "binary": os.path.relpath(a.bin, ROOT) if a.bin.startswith(ROOT) else a.bin,
                   "results": results}, f, indent=1, sort_keys=True)
        f.write("\n")
    start, end = "<!-- tables:start -->", "<!-- tables:end -->"
    old = open(a.out_md).read() if os.path.exists(a.out_md) else ""
    if start in old and end in old:
        text = old[:old.index(start) + len(start)] + "\n\n" + table + "\n" + old[old.index(end):]
    else:
        text = table + "\n"
    with open(a.out_md, "w") as f:
        f.write(text)
    print(table)
    bad = [r for r in results if not r["stable_across_runs"]]
    if bad:
        print("UNSTABLE metrics across runs: " + ", ".join(f"{r['task']} {r['variant']}" for r in bad), file=sys.stderr)
        return 1
    failed = [r for r in results if r["successes"] != r["runs"]]
    if failed:
        print("task not completed: " + ", ".join(f"{r['task']} {r['variant']}" for r in failed), file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())

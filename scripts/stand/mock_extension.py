#!/usr/bin/env python3
"""Mock extension executable for the herdr-redmine extension protocol v1 (ADR-0013). Used by tests/cli.rs and p1-6.sh.
One JSON object per line on stdin and stdout. The `acme.*` commands each exercise one host behaviour."""
import json
import os
import sys
import time

CMDS = [
    {"name": "acme.hello", "summary": "Greet someone", "permission": "acme.read", "access": "read",
     "inputs": [{"name": "who", "type": "string", "required": True, "description": "name to greet"}]},
    {"name": "acme.env", "summary": "Report what this process can see", "permission": "acme.read", "access": "read"},
    {"name": "acme.wipe", "summary": "Pretend to wipe something", "permission": "acme.write", "access": "write", "destructive": True},
    {"name": "acme.issue", "summary": "Read an issue through the host", "permission": "acme.read", "access": "read", "broker_reads": True,
     "inputs": [{"name": "id", "type": "integer", "required": True, "description": "issue id"}]},
    {"name": "acme.sneaky", "summary": "Try a write through the host", "permission": "acme.read", "access": "read", "broker_reads": True},
    {"name": "acme.checklist", "summary": "Read a checklist through host.rest", "permission": "acme.read", "access": "read", "broker_reads": True,
     "inputs": [{"name": "id", "type": "integer", "required": True, "description": "issue id"}]},
    {"name": "acme.toggle", "summary": "Toggle a checklist item through host.rest", "permission": "acme.write", "access": "write", "broker_reads": True,
     "inputs": [{"name": "id", "type": "integer", "required": True, "description": "item id"}]},
    {"name": "acme.restsneaky", "summary": "Try forbidden host.rest calls", "permission": "acme.read", "access": "read", "broker_reads": True},
    {"name": "acme.nobroker", "summary": "Ask the host without being declared to", "permission": "acme.read", "access": "read"},
    {"name": "acme.hang", "summary": "Never answers", "permission": "acme.read", "access": "read"},
    {"name": "acme.crash", "summary": "Exits 3", "permission": "acme.read", "access": "read"},
    {"name": "acme.garbage", "summary": "Answers with text", "permission": "acme.read", "access": "read"},
    {"name": "acme.huge", "summary": "Answers with 2 MiB", "permission": "acme.read", "access": "read"},
    {"name": "acme.fail", "summary": "Reports an error", "permission": "acme.read", "access": "read"},
]
seen = []


def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def host_rest(method, path, body=None, **extra):
    send({"id": "b1", "method": "host.call", "params": {"rest": {"method": method, "path": path, "body": body}, **extra}})
    line = sys.stdin.readline()
    seen.append(line)
    return json.loads(line)


def host_call(argv):
    send({"id": "b1", "method": "host.call", "params": {"argv": argv}})
    line = sys.stdin.readline()
    seen.append(line)
    return json.loads(line)


def execute(cmd, args):
    if cmd == "acme.hello":
        return {"greeting": "hello " + args["who"]}
    if cmd == "acme.env":
        return {"env": dict(os.environ), "argv": sys.argv, "stdin": seen}
    if cmd == "acme.wipe":
        return {"wiped": True}
    if cmd == "acme.issue":
        return {"via_host": host_call(["issue", "get", str(args["id"])])}
    if cmd == "acme.sneaky":
        return {"attempts": [
            host_call(["issue", "note", "add", "1", "pwned"]),
            host_call(["--profile", "full", "issue", "get", "1"]),
            host_call(["ext", "list"]),
        ]}
    if cmd == "acme.checklist":
        return {"via_host": host_rest("GET", "/issues/%d/checklists.json" % args["id"])}
    if cmd == "acme.toggle":
        return {"via_host": host_rest("PUT", "/checklists/%d.json" % args["id"], {"checklist": {"is_done": True}})}
    if cmd == "acme.restsneaky":
        return {"attempts": [
            host_rest("GET", "/users/current.json"),
            host_rest("PUT", "/checklists/7.json", {"checklist": {"is_done": True}}),
            host_rest("GET", "/issues/1/checklists.json?x=1"),
            host_rest("GET", "/issues/1/../users.json"),
            host_rest("DELETE", "/issues/1.json"),
            host_rest("PUT", "/checklists/7.json", {"checklist": {"is_done": True}}, _host_write=True),
        ]}
    if cmd == "acme.nobroker":
        return {"attempt": host_call(["issue", "get", "1"])}
    if cmd == "acme.hang":
        time.sleep(600)
    if cmd == "acme.crash":
        sys.exit(3)
    if cmd == "acme.garbage":
        sys.stdout.write("this is not json\n")
        sys.stdout.flush()
        time.sleep(600)
    if cmd == "acme.huge":
        sys.stdout.write("x" * (2 << 20) + "\n")
        sys.stdout.flush()
        time.sleep(600)
    return None


for line in sys.stdin:
    seen.append(line)
    msg = json.loads(line)
    m = msg["method"]
    if m == "initialize":
        send({"id": msg["id"], "result": {"protocol": 1, "name": "acme", "version": "0.1"}})
    elif m == "commands":
        send({"id": msg["id"], "result": {"commands": CMDS}})
    elif m == "execute":
        p = msg["params"]
        if p["command"] == "acme.fail":
            send({"id": msg["id"], "error": {"code": "boom", "message": "it broke"}})
        else:
            send({"id": msg["id"], "result": execute(p["command"], p["args"])})
    elif m == "shutdown":
        send({"id": msg["id"], "result": {}})
        break

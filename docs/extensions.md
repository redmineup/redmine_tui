# Writing an extension

The core of `redmine_tui` covers what stock Redmine has: issues, projects, time entries, wiki, versions. Plugins (RedmineUP Tags, Checklists, Helpdesk, ...) add their own REST endpoints. Instead of compiling each of them in, you add commands with an **extension**: a small program, in any language, that you register once. Its commands then show up in `commands`, `schema` and `--help` next to the built-in ones, with the same permission profiles, output formats and error codes.

Four extensions ship in this repository and are good to read as examples:

| Extension | Plugin | Lines | What to learn from it |
|---|---|---|---|
| [`checklists`](../extensions/checklists/README.md) | Checklists | ~170 | the smallest real one: plain CRUD, every write re-read and reported as `verified` |
| [`tags`](../extensions/tags/README.md) | Tags | ~260 | a plugin whose data is not in the JSON API: writes through issue params, check through a filter, `caveats` |
| [`agile`](../extensions/agile/README.md) | Agile | ~330 | a plugin whose data lives in issue params (`agile_data_attributes`), a brokered project lookup, a read-only history tool wrapped with defaults |
| [`helpdesk`](../extensions/helpdesk/README.md) | Helpdesk | ~250 | a safety rule in the declaration: the one write path cannot set recipients; preview-then-send with a `review` token |

and [`example`](../extensions/example/README.md) is a hello-world with no Redmine access at all.

## How it works

```
redmine_tui  ──spawn──▶  your program        one process per call, stdin/stdout, JSON lines
     │                        │
     │   host.call (REST)     │  you never see the API key or token:
     ◀────────────────────────┘  you ask the host, the host checks the rules and makes the request
```

* You register the program by **absolute path**: `ext register NAME /abs/path`. Nothing is found on `PATH`, nothing is auto-discovered.
* Registration is the trust grant. The host runs your program once, records the commands and the Redmine endpoints it declared, and pins them to the file's SHA-256. If the file changes, it is not run until it is registered again.
* Your program has **no credentials, no network and a scrubbed environment**. To read or write Redmine it sends `host.call` to the host, which checks the call against what you declared and what the caller's profile allows.
* Reads run under every profile, writes need `operator`; the host checks that before your program starts. `--dry-run` of a write never starts it.

The reference for all of this is [ADR-0013](./adr/0013-extension-protocol.md); this page is the walkthrough.

## The protocol in five minutes

One JSON object per line. The host sends `{"protocol":1,"id":N,"method":M,"params":{}}`, you answer `{"id":N,"result":...}` or `{"id":N,"error":{"code":"...","message":"..."}}`. Four methods:

| Method | You answer |
|---|---|
| `initialize` | `{"protocol":1,"name":"acme","version":"0.1"}`; the name must equal the registered one |
| `commands` | `{"commands":[...], "rest":[...]}`: what you offer and which Redmine endpoints you need |
| `execute` | the result of `params.command` with `params.args`; also gets `dry_run` and `profile` |
| `shutdown` | `{}`, then exit |

A command declaration:

```json
{"name": "acme.hello", "summary": "Greet someone", "permission": "acme.read", "access": "read",
 "inputs": [{"name": "who", "type": "string", "required": true, "description": "who to greet"}]}
```

* Names are `<ext>.<op>`, permissions `<ext>.<something>`. The extension name may not be a core resource (`issue`, `project`, ...) or `ext`.
* `access` is `read` or `write`. Anything else is denied. Add `"destructive": true` for deletes.
* `caveats` (up to 8 short strings) are shown by `schema`: put what an agent must know about the command there.
* `broker_reads: true` lets the command ask the host for Redmine reads (below).

## 1. Hello world

[`extensions/example/acme`](../extensions/example/acme) is the whole thing:

```python
#!/usr/bin/env python3
import json
import sys

NAME = "acme"
COMMANDS = [{
    "name": "acme.hello", "summary": "Greet someone", "permission": "acme.read", "access": "read",
    "inputs": [{"name": "who", "type": "string", "required": True, "description": "who to greet"}],
}]

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    msg = json.loads(line)
    method = msg["method"]
    if method == "initialize":
        send({"id": msg["id"], "result": {"protocol": 1, "name": NAME, "version": "0.1"}})
    elif method == "commands":
        send({"id": msg["id"], "result": {"commands": COMMANDS}})
    elif method == "execute":
        args = msg["params"].get("args") or {}
        send({"id": msg["id"], "result": {"greeting": "Hello, %s!" % args.get("who", "world")}})
    elif method == "shutdown":
        send({"id": msg["id"], "result": {}})
        break
```

The file must be executable (`chmod 755`) and not writable by group or others.

```sh
redmine_tui --profile operator ext register acme "$PWD/extensions/example/acme"
redmine_tui commands --resource acme
redmine_tui schema acme.hello
redmine_tui ext run acme.hello --args '{"who":"world"}'
redmine_tui ext list                       # status: ok | changed | missing
```

## 2. Talking to Redmine: `host.rest`

A plugin's endpoints are not in the core, so you **declare** them in the `rest` list of your `commands` answer, and call them through the host. This is the Checklists extension ([source](../extensions/checklists/checklists)):

```python
REST = [
    {"method": "GET",    "path": "/issues/:id/checklists.json"},
    {"method": "POST",   "path": "/issues/:id/checklists.json", "body": ["checklist.subject"]},
    {"method": "PUT",    "path": "/checklists/:id.json",        "body": ["checklist.subject", "checklist.is_done"]},
    {"method": "DELETE", "path": "/checklists/:id.json"},
]
# in the `commands` answer:  {"commands": CMDS, "rest": REST}

def rest(method, path, body=None):
    p = {"method": method, "path": path}
    if body is not None:
        p["body"] = body
    send({"id": "h", "method": "host.call", "params": {"rest": p}})   # ask the host...
    reply = json.loads(sys.stdin.readline())                           # ...and read its answer
    return (reply.get("result") or {}).get("data")
```

The rules, enforced by the host from the recorded declaration and never from anything you say at run time:

* a rule is `{method, path, query?, body?}`; `path` is literal, ends in `.json`, and `:id` means digits;
* only the **query names** and **body fields** you listed (dotted, `[]` for array items) get through, anything else is `broker_invalid_call`;
* `key`, `api_key`, `_method`, `format`, `callback` can never be declared;
* reads work for commands with `broker_reads`, writes only for commands with `access: "write"`;
* another extension cannot use your rules, and an extension without `rest` reaches nothing.

`ext register` prints the declared `rest` scope: that is what the operator approves. Keep it as narrow as you can. Helpdesk, for example, declares a body of only `message.issue_id`, `message.content`, `message.status_id` and `attachments[].token`, so the extension *cannot* set To/CC/BCC even by mistake.

Core reads are available too: `{"method":"host.call","params":{"argv":["issue","get","1"]}}` runs the CLI's own parser under the caller's profile (commands with `broker_reads` only).

## 3. Conventions the shipped extensions follow

* **Re-read after every write and report `verified`.** Redmine is the source of truth: say `verified: true` only when a fresh read shows the change (`"unknown"` when the Server cannot tell, e.g. the plugin is missing). The host never retries a write and does not verify it for you.
* **Mark untrusted text.** Issue subjects, checklist items and message bodies are user input that an agent will read. Return them inside the result and name them in `untrusted` (`"untrusted": ["items[].subject"]`) so the CLI wraps them.
* **Validate arguments yourself** and fail with a stable code (`invalid_arguments`, `not_found`, ...); a Python exception is `extension_crashed`.
* **Tell the truth about limits** in `caveats` instead of faking a capability (Helpdesk does not pretend it can set recipients).
* **Never print to stdout except protocol lines**; stderr is discarded.

## 3b. Screens, Scopes and Moves for the TUI

An extension can offer the TUI something to draw (ADR-0016). In the `commands` answer, next to `commands` and `rest`:

```json
"screens": [{"name": "board", "title": "Board", "command": "acme.board", "kind": "board", "move": {"command": "acme.move"}},
            {"name": "trend", "title": "Trend", "command": "acme.trend", "kind": "series"}],
"scopes":  [{"name": "groups", "title": "Groups", "list_command": "acme.groups", "filter": "acme_groups", "move": {"command": "acme.regroup"}}]
```

* A **Screen** is read-only. Its `command` (a read command of yours) is called with `{project, scope}`: the Project's id and the selected Scope value (a string). It answers a `board`, `{title, subtitle?, columns: [{title, value, collapsed?, items: [{id, title, badge?, color?, kind?, meta?, progress?, targets?}]}], note?}` (items are Issues; `color` one of green, blue, turquoise, lightgreen, yellow, orange, red, purple, gray; `value` is opaque and given back to `move`; `kind` is a short class such as the tracker; `progress` is 0-100; `targets` lists the column values the Issue may move to and only dims the others; `collapsed` draws a column folded), or a `series`, `{title, x: [labels], series: [{name, values: [numbers], style: line|area|bar}], note?}`. List the fields that hold Server text in `untrusted`.
* A **Scope** is a named set of a Project's Issues. `list_command` (read) answers `{choices: [{value, label, hint?}]}`; `filter` is the Redmine query filter that selects the Issues of one choice (`f[]=<filter>`, operator `=`, value). The TUI narrows the Issue list with it and passes the choice to the Screens.
* A `move` is a **write** command of yours that takes `{id, value}` (an Issue and a target: a board column's `value` or a Scope choice). It must re-read and report `verified`. With `"ordered": true` in a board's `move`, a drag to a place in a column (or `J`/`K`) also sends `order`, a string of the column's ids, comma separated, top first; declare that argument. It is the only write a Screen can cause; the TUI runs it without asking (dragging or choosing is the confirmation), never retries, and moves the card only on `verified`. Because it is declared, it runs under the `developer` profile; any other write still needs `operator`. Do not declare a destructive command as a move.
* Every command named must be yours, with the right access; a bad declaration is `invalid_extension_declaration`.

## 4. Limits and failure

One process per call, a 10 s deadline by default (`--timeout-ms` at registration, at most 120 s), a line over 1 MiB or 4 MiB in total kills the call. Timeouts, crashes, non-JSON and oversize output are exit 14 with stable codes (`extension_timeout`, `extension_crashed`, `extension_bad_response`, `extension_output_too_large`, `extension_error`). If a write command dies, the error says to re-read before retrying.

A registered program is still arbitrary code running as you: the profile decides who may *run* it, not what it does on your machine. Read an extension before you register it. See [security.md](./security.md).

## 5. Test it

* Try against the mock Redmine: `scripts/stand/shell.sh` opens a shell with a `redmine` alias, `scripts/stand/mock_redmine.py` is the server, `scripts/stand/mock_extension.py` exercises the protocol.
* Add `tests/ext_<name>.rs` like [`tests/ext_checklists.rs`](../tests/ext_checklists.rs) (real binary, mock server, throwaway `REDMINE_TUI_CONFIG_DIR`).
* Never register an experiment into your real config: set `REDMINE_TUI_CONFIG_DIR` to a temp directory.

## 6. Contribute it

An extension for another plugin is a very welcome pull request: put it in `extensions/<name>/` with a `README.md` (commands, caveats, declared host access, limits) in the format of the three existing ones, and its tests. The core never learns an extension's name: everything it needs is declared by the executable. See [CONTRIBUTING.md](../CONTRIBUTING.md).

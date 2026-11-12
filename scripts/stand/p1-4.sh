#!/usr/bin/env bash
# Stand for #46245 P1-4: incremental journal changes and read-only batches. Run: scripts/stand/p1-4.sh
# Prints the real output of `issue changes` at the timestamp boundaries (same-second journals, an edited note, the id
# cursor and paging by --limit), `issue list --updated-since`, and acceptance scenario G: a 20-operation batch with
# partial failure (exit 11), a refused write item and a request limit. Hands-on: scripts/stand/shell.sh.
. "$(dirname "$0")/lib.sh"
stand_start
ERR="$(mktemp)"
WORK="$(mktemp -d)"
nwrites() { curl -s "http://127.0.0.1:$PORT/__log" | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["writes"]))'; }
ngets() { curl -s "http://127.0.0.1:$PORT/__raw" | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["gets"]))'; }
expect() { local rc="$1" code="$2"; shift 3; local out; out="$("$@" 2>"$ERR")"; local got=$?; cat "$ERR"
  if [ "$got" -eq "$rc" ] && [ -z "$out" ] && python3 -c 'import json,sys; assert json.load(open(sys.argv[1]))["error"]["code"]==sys.argv[2]' "$ERR" "$code"; then ok "exit $rc, code $code"; else fail "expected exit $rc/$code, got $got"; fi; }
# ids: prints the journal ids of an `issue changes` call and compares them with the expectation
ids() { local want="$1"; shift 2; local out; out="$("$@")"; echo "$out" | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; print("journals:", [j["id"] for j in d["journals"]], "next_cursor:", d["next_cursor"], "issue_updated_on:", d["issue_updated_on"])'
  if echo "$out" | python3 -c 'import json,sys; assert [j["id"] for j in json.load(sys.stdin)["data"]["journals"]]==json.loads(sys.argv[1])' "$want"; then ok "journals $want"; else fail "wanted journals $want"; fi; }

echo "=== issue changes: the Server lists issue 777's journals newest first; two share one second; 7705 is hidden (private); 7700 is an old note edited later ==="
step "$BIN issue changes 777 --since 2026-11-10T12:00:00Z --format json   (inclusive: 7702 and 7703 both returned, edit 7700 flagged, oldest first)"
ids '[7700,7702,7703,7704,7706]' -- $BIN issue changes 777 --since 2026-11-10T12:00:00Z --format json
step "same with --since 2026-11-10T12:00:01Z   (one second later: the same-second pair drops out, the edit stays)"
ids '[7700,7704,7706]' -- $BIN issue changes 777 --since 2026-11-10T12:00:01Z --format json
step "same with an offset: --since 2026-11-10T14:00:00+02:00   (= 12:00:00Z)"
ids '[7700,7702,7703,7704,7706]' -- $BIN issue changes 777 --since 2026-11-10T14:00:00+02:00 --format json
step "$BIN issue changes 777 --since 2026-11-10T12:00:00Z --jq '.journals | map({id, edited, notes})'   (what each journal says)"
$BIN issue changes 777 --since 2026-11-10T12:00:00Z --format json --jq '.journals | map({id, edited, notes})'

echo; echo "=== the id cursor: exclusive, exactly once, gaps are normal ==="
step "$BIN issue changes 777 --after-journal 7703 --format json"
ids '[7704,7706]' -- $BIN issue changes 777 --after-journal 7703 --format json
step "$BIN issue changes 777 --after-journal 7706 --format json   (drained: the cursor stays at 7706)"
ids '[]' -- $BIN issue changes 777 --after-journal 7706 --format json

echo; echo "=== paging with --limit 2: meta.complete=false until drained ==="
step "$BIN issue changes 777 --after-journal 0 --limit 2 --format json --fields issue_id,next_cursor,sections"
$BIN issue changes 777 --after-journal 0 --limit 2 --format json --fields issue_id,next_cursor,sections
out="$($BIN issue changes 777 --after-journal 0 --limit 2 --format json)"
echo "$out" | python3 -c 'import json,sys; j=json.load(sys.stdin); assert j["meta"]=={"complete":False,"omitted":{"journals":4},"untrusted":["journals.notes","journals.user.name"]} and j["data"]["next_cursor"]["after_journal"]==7701' && ok "meta says 4 journals are still to come; cursor 7701" || fail "paging meta"
step "$BIN issue changes 777 --after-journal 0 --limit 2 --strict   (expect exit 13)"
expect 13 incomplete_output -- $BIN issue changes 777 --after-journal 0 --limit 2 --strict --format json
step "follow the cursor: --after-journal 7701 --limit 4"
ids '[7702,7703,7704,7706]' -- $BIN issue changes 777 --after-journal 7701 --limit 4 --format json

echo; echo "=== refusals, nothing guessed ==="
n="$(ngets)"
expect 2 cursor_required -- $BIN issue changes 777
expect 2 conflicting_cursors -- $BIN issue changes 777 --since 2026-11-10 --after-journal 1
expect 2 invalid_timestamp -- $BIN issue changes 777 --since yesterday
expect 2 invalid_timestamp -- $BIN issue changes 777 --since 2026-11-10T12:00:00
[ "$(ngets)" = "$n" ] && ok "no request sent for any of them" || fail "a request was sent"
expect 5 not_found -- $BIN issue changes 9999 --after-journal 0

echo; echo "=== issue list --updated-since: inclusive at the second, closed issues included, every filter kept ==="
step "$BIN issue list --updated-since 2026-01-27T10:00:00Z --fields id,status.name,updated_on --format compact --limit 4"
$BIN issue list --updated-since 2026-01-27T10:00:00Z --fields id,status.name,updated_on --format compact --limit 4
step "the request carries the instant, a sort and status=all"
curl -s "http://127.0.0.1:$PORT/__raw" | python3 -c 'import json,sys; print([g[1] for g in json.load(sys.stdin)["gets"] if g[0]=="/issues.json"][-1])'
step "--updated-since 2026-01-28T10:00:01Z   (one second after the newest: empty, honest total 0)"
out="$($BIN issue list --updated-since 2026-01-28T10:00:01Z --format json)"; echo "$out"
echo "$out" | python3 -c 'import json,sys; j=json.load(sys.stdin); assert j["page"]["total"]==0 and j["data"]==[]' && ok "empty" || fail "expected an empty result"
expect 2 conflicting_filters -- $BIN issue list --updated-since 2026-01-01 --updated today
expect 10 unsupported_capability -- $BIN issue list --updated-since 2026-01-01 --query 7

echo; echo "=== scenario G: a 20-operation batch ==="
python3 - "$WORK/ops.json" <<'PY'
import json, sys
ops = [["issue", "get", n] for n in ("1", "2", "4", "777")] * 3          # 0-11
ops[8] = ["issue", "get", "1", "--section", "notes", "--last", "1"]       # a partial (incomplete) result
ops += [["issue", "get", "3"],                                            # 12: the Server answers 403
        ["issue", "get", "9999"],                                         # 13: 404
        ["issue", "update", "1", "--status", "Closed"],                   # 14: a write: refused
        ["issue", "note", "add", "1", "text"],                            # 15: a write: refused
        ["project", "list", "--fields", "id,name"],                       # 16
        ["issue", "changes", "777", "--after-journal", "7703"],           # 17: delta inside a batch
        ["issue", "get", "1", "--fields", "nope"],                        # 18: validation
        ["status", "list"]]                                               # 19
json.dump([{"id": f"op{i}", "args": a} for i, a in enumerate(ops)], open(sys.argv[1], "w"))
PY
w="$(nwrites)"
step "$BIN --profile developer batch --input ops.json --format json   (developer may write, but a batch never does)"
out="$($BIN --profile developer batch --input "$WORK/ops.json" --format json 2>"$ERR")"; rc=$?
OUT="$out" python3 - <<'PY'
import json, os
j = json.loads(os.environ["OUT"])
for r in j["data"]["results"]:
    head = "%2d %-5s %-14s" % (r["index"], r["id"], r.get("operation", "-"))
    if r["ok"]:
        print(head, "ok", "(partial: meta.complete=false)" if r["result"]["meta"]["complete"] is False else "")
    else:
        print(head, "FAILED exit", r["exit"], r["error"]["code"], "-", r["error"]["message"][:70])
print("summary:", json.dumps(j["data"]["summary"], sort_keys=True))
print("meta:", json.dumps(j["meta"]))
PY
echo "exit code: $rc"; echo "stderr:"; cat "$ERR"
[ "$rc" -eq 11 ] && ok "exit 11 (partial failure)" || fail "expected exit 11, got $rc"
if OUT="$out" python3 - <<'PY'
import json, os
j = json.loads(os.environ["OUT"]); r = j["data"]["results"]; s = j["data"]["summary"]
assert [x["index"] for x in r] == list(range(20)), "order"
assert [x["index"] for x in r if not x["ok"]] == [12, 13, 14, 15, 18]
assert r[14]["error"]["code"] == r[15]["error"]["code"] == "write_not_allowed"
assert (s["total"], s["ok"], s["failed"], s["incomplete"], s["atomic"]) == (20, 15, 5, 1, False)
assert j["meta"]["complete"] is False and j["meta"]["omitted"] == {"items": 6}
assert "results.result.data.subject" in j["meta"]["untrusted"]
PY
then ok "20 results in input order; failed items 12 13 14 15 18; 1 partial result"; else fail "batch shape"; fi
python3 -c 'import json,sys; e=json.load(open(sys.argv[1]))["error"]; assert e["code"]=="partial_failure" and e["details"]["failed_indexes"]==[12,13,14,15,18]' "$ERR" && ok "stderr: partial_failure with the failed indexes" || fail "stderr"
[ "$(nwrites)" = "$w" ] && ok "no write reached the Server (the two write items were refused)" || fail "a write was sent"

step "the same batch of reads only, from stdin: exit 0"
out="$(python3 -c 'import json; print(json.dumps([{"args": ["issue", "get", n, "--fields", "id,subject"]} for n in ("1", "2", "4")]))' | $BIN batch --input - --format json)"; rc=$?
echo "$out"; echo "exit code: $rc"
[ "$rc" -eq 0 ] && ok "exit 0" || fail "expected exit 0"

echo; echo "=== request and size limits ==="
python3 -c 'import json,sys; json.dump([{"id": f"r{i}", "args": ["issue", "get", "1", "--fields", "id"]} for i in range(5)], open(sys.argv[1], "w"))' "$WORK/five.json"
n="$(ngets)"
step "$BIN batch --input five.json --concurrency 1 --max-requests 3   (operations 3 and 4 are cut off)"
out="$($BIN batch --input "$WORK/five.json" --concurrency 1 --max-requests 3 --format json --jq '.results | map(.error.code // "ok")' 2>"$ERR")"; rc=$?
echo "$out"; cat "$ERR"
[ "$rc" -eq 11 ] && echo "$out" | grep -q request_limit_reached && [ $(( $(ngets) - n )) -eq 3 ] && ok "exit 11, the Server saw exactly 3 requests" || fail "request limit"
printf '%s' '[{"args":["issue","get","1"]' >"$WORK/bad.json"
expect 2 invalid_batch_input -- $BIN batch --input "$WORK/bad.json"
expect 2 invalid_concurrency -- $BIN batch --input "$WORK/five.json" --concurrency 20

stand_end

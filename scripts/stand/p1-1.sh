#!/usr/bin/env bash
# Stand for #46242 P1-1: time entries, versions, issue categories. Run: scripts/stand/p1-1.sh
# Prints the real output of time list/get/summary/log/update/delete, versions and categories against the mock Redmine
# (230 seeded time entries, so the summary has to page three times). Hands-on: scripts/stand/shell.sh.
. "$(dirname "$0")/lib.sh"
stand_start
ERR="$(mktemp)"
DEV="$BIN --profile developer"
OPS="$BIN --profile operator"
nwrites() { curl -s "http://127.0.0.1:$PORT/__log" | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["writes"]))'; }
# lastwrite: METHOD PATH BODY of the last write the mock saw
lastwrite() { curl -s "http://127.0.0.1:$PORT/__bodies" | python3 -c 'import json,sys; w=json.load(sys.stdin)["writes"][-1]; print(w[0], w[1], json.dumps(w[2], sort_keys=True))'; }
ngets() { curl -s "http://127.0.0.1:$PORT/__raw" | python3 -c 'import json,sys; print(len([g for g in json.load(sys.stdin)["gets"] if g[0]==sys.argv[1]]))' "$1"; }
expect() { local rc="$1" code="$2"; shift 3; local out; out="$("$@" 2>"$ERR")"; local got=$?; cat "$ERR"
  if [ "$got" -eq "$rc" ] && [ -z "$out" ] && python3 -c 'import json,sys; assert json.load(open(sys.argv[1]))["error"]["code"]==sys.argv[2]' "$ERR" "$code"; then ok "exit $rc, code $code"; else fail "expected exit $rc/$code, got $got"; fi; }
# check '<python assertion; j = whole response, d = data>' -- cmd ...
check() { local a="$1"; shift 2; local out; out="$("$@")"; echo "$out"
  if echo "$out" | python3 -c 'import json,sys; j=json.load(sys.stdin); d=j["data"]; assert '"$a" 2>/dev/null; then ok "$a"; else fail "$a"; fi; }
lastis() { local got; got="$(lastwrite)"; echo "sent: $got"; if [ "$got" = "$1" ]; then ok "request is exactly what was supplied"; else fail "wanted: $1"; fi; }

echo "=== time entries: reads ==="
step "$BIN time activity list --format json"
check '[a["name"] for a in d]==["Development","Design"]' -- $BIN time activity list --format json
step "$BIN time list --user @me --project alpha --activity Design --from 2026-03-01 --to 2026-03-03 --format compact"
$BIN time list --user @me --project alpha --activity Design --from 2026-03-01 --to 2026-03-03 --format compact
step "same, JSON, ids and hours only"
check 'all(r["hours"]==1.25 for r in d) and j["page"]["total"]==len(d)' -- $BIN time list --user @me --activity Design --from 2026-03-01 --to 2026-03-03 --fields id,user.name,hours,spent_on --format json
step "$BIN time get 2 --format json"
check 'd["id"]==2 and d["hours"]==1.25 and d["activity"]["name"]=="Design"' -- $BIN time get 2 --format json
step "bad date, unknown activity (nothing is guessed)"
expect 2 invalid_date -- $BIN time list --from next-week
expect 5 unknown_ref -- $BIN time list --activity Testing

echo; echo "=== summary: every page is read before 'complete' is claimed ==="
step "$BIN time summary --by user --format json   (230 entries = 3 requests of 100)"
before="$(ngets /time_entries.json)"
check 'd["entries"]==230 and d["total_hours"]==201.25 and d["complete"] is True and j["meta"]["complete"] is True and d["groups"][0]["key"]=="Mock User" and d["groups"][0]["hours"]==143.75' -- $BIN time summary --by user --format json
after="$(ngets /time_entries.json)"; [ $((after - before)) -eq 3 ] && ok "3 page requests" || fail "expected 3 requests, saw $((after - before))"
step "$BIN time summary --by date --from 2026-03-01 --to 2026-03-02 --format compact"
$BIN time summary --by date --from 2026-03-01 --to 2026-03-02 --fields total_hours,entries,groups --format compact
step "$BIN time summary --max-entries 100 --format json   (cut short: must say so)"
check 'd["complete"] is False and d["entries"]==100 and j["meta"]=={"complete":False,"omitted":{"entries":130}}' -- $BIN time summary --max-entries 100 --format json
step "same with --strict (expect exit 13)"
expect 13 incomplete_output -- $BIN time summary --max-entries 100 --strict --format json

echo; echo "=== time entries: writes ==="
n="$(nwrites)"
step "$BIN time log --issue 1 --hours 1.5 ...   (default readonly: expect policy_denied, no request)"
expect 4 policy_denied -- $BIN time log --issue 1 --hours 1.5
[ "$(nwrites)" = "$n" ] && ok "nothing sent" || fail "a write was sent"
step "$DEV time log --issue 1 --hours 1.5 --activity Design --date 2026-03-10 --comments 'stand run' --format json"
out="$($DEV time log --issue 1 --hours 1.5 --activity Design --date 2026-03-10 --comments 'stand run' --format json)"; echo "$out"
ID="$(echo "$out" | python3 -c 'import json,sys; print(json.load(sys.stdin)["data"]["id"])')"
echo "$out" | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; assert d["verified"] is True and d["changed"]==["issue","hours","activity","date","comments"]' && ok "verified by reload" || fail "not verified"
lastis 'POST /time_entries.json {"time_entry": {"activity_id": 10, "comments": "stand run", "hours": 1.5, "issue_id": 1, "spent_on": "2026-03-10"}}'
step "$DEV time update $ID --hours 2 --comments '' --format json"
check 'd=={"id":'"$ID"',"changed":["hours","comments"],"verified":True}' -- $DEV time update "$ID" --hours 2 --comments '' --format json
lastis 'PUT /time_entries/'"$ID"'.json {"time_entry": {"comments": "", "hours": 2.0}}'
step "validation before any request: 1:30, missing hours, Server reason for a bad issue"
expect 2 invalid_hours -- $DEV time log --issue 1 --hours 1:30
expect 2 missing_field -- $DEV time log --issue 1
expect 2 rejected_by_server -- $DEV time log --issue 999 --hours 1
step "dry-run"
n="$(nwrites)"
check 'd["dry_run"] is True and d["would_send"]["body"]=={"time_entry":{"issue_id":1,"hours":0.25}}' -- $DEV --dry-run time log --issue 1 --hours 0.25 --format json
[ "$(nwrites)" = "$n" ] && ok "dry-run sent nothing" || fail "dry-run wrote"
step "timeout during log: ambiguous, exactly one POST"
n="$(ngets /nothing)"; posts() { curl -s "http://127.0.0.1:$PORT/__log" | python3 -c 'import json,sys; print(len([w for w in json.load(sys.stdin)["writes"] if w[0]=="POST"]))'; }
p0="$(posts)"
expect 9 ambiguous_write -- $DEV time log --issue 1 --hours 1 --comments TIMEOUT
[ $(( $(posts) - p0 )) -eq 1 ] && ok "sent once, not retried" || fail "retried"
step "delete: developer denied before the request, operator verified"
n="$(nwrites)"
expect 4 policy_denied -- $DEV time delete "$ID"
[ "$(nwrites)" = "$n" ] && ok "nothing sent" || fail "a write was sent"
check 'd=={"id":'"$ID"',"verified":True}' -- $OPS time delete "$ID" --format json
expect 5 not_found -- $BIN time get "$ID"

echo; echo "=== versions ==="
step "$BIN version list --project alpha --format compact"
$BIN version list --project alpha --format compact
step "$BIN version get 2.0 --project alpha   (by exact name)"
check 'd["id"]==10 and d["due_date"]=="2026-12-01"' -- $BIN version get 2.0 --project alpha --format json
expect 2 project_required -- $BIN version get 2.0
step "$DEV version create ...   (developer: expect policy_denied)"
expect 4 policy_denied -- $DEV version create --project alpha --name 3.0
step "$OPS version create --project alpha --name 3.0 --status locked --sharing system --due 2026-09-01   (Redmine drops 'system': verified must say false)"
out="$($OPS version create --project alpha --name 3.0 --status locked --sharing system --due 2026-09-01 --format json)"; echo "$out"
VID="$(echo "$out" | python3 -c 'import json,sys; print(json.load(sys.stdin)["data"]["id"])')"
echo "$out" | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; assert d["verified"] is False and d["mismatched"]==["sharing"]' && ok "dropped sharing reported" || fail "sharing mismatch not reported"
step "$OPS version update $VID --due none --status closed"
check 'd["verified"] is True' -- $OPS version update "$VID" --due none --status closed --format json
lastis 'PUT /versions/'"$VID"'.json {"version": {"due_date": "", "status": "closed"}}'
step "version in use cannot be deleted (Server reason shown), unused one can"
$DEV issue update 2 --fixed-version 2.0 --format json
expect 2 rejected_by_server -- $OPS version delete 2.0 --project alpha
check 'd["verified"] is True' -- $OPS version delete "$VID" --format json
expect 5 not_found -- $BIN version get "$VID"

echo; echo "=== issue categories ==="
step "$BIN category list --project alpha --format compact"
$BIN category list --project alpha --format compact
step "$OPS category create --project alpha --name Docs --assignee 'Ann Lee'"
out="$($OPS category create --project alpha --name Docs --assignee 'Ann Lee' --format json)"; echo "$out"
CID="$(echo "$out" | python3 -c 'import json,sys; print(json.load(sys.stdin)["data"]["id"])')"
echo "$out" | python3 -c 'import json,sys; assert json.load(sys.stdin)["data"]["verified"] is True' && ok "verified" || fail "not verified"
lastis 'POST /projects/alpha/issue_categories.json {"issue_category": {"assigned_to_id": 8, "name": "Docs"}}'
step "$OPS category update $CID --assignee none"
check 'd["verified"] is True' -- $OPS category update "$CID" --assignee none --format json
check 'd=={"name":"Docs","assigned_to":{"name":None}}' -- $BIN category get Docs --project alpha --fields name,assigned_to.name --format json
step "delete UI with --reassign-to API: its issue moves, developer denied"
$DEV issue update 2 --category UI --format json
expect 4 policy_denied -- $DEV category delete UI --project alpha
check 'd["verified"] is True' -- $OPS category delete UI --project alpha --reassign-to API --format json
lastis 'DELETE /issue_categories/4.json?reassign_to_id=5 null'
check 'd["category"]["name"]=="API"' -- $BIN issue get 2 --fields category.name --format json

echo; echo "=== discovery ==="
step "$BIN schema time.summary --format json   (permission, inputs, caveats)"
check 'd["permission"]=="time.read" and any(i["name"]=="max_entries" for i in d["inputs"])' -- $BIN schema time.summary --format json
check 'd["permission"]=="time.delete" and d["destructive"] is True' -- $BIN schema time.delete --format json
check 'd["permission"]=="projects.write"' -- $BIN schema category.create --format json
stand_end

#!/usr/bin/env bash
# Stand for #46239 P0-4: core read (projects, users, metadata, issues, search, saved queries). Run: scripts/stand/p0-4.sh
# Prints the real output of acceptance scenarios A and B, then ambiguity and capability errors.
. "$(dirname "$0")/lib.sh"
stand_start
ERR="$(mktemp)"
raw() { curl -s "http://127.0.0.1:$PORT/__raw"; }
nraw() { raw | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["gets"]))'; }
lastraw() { raw | python3 -c 'import json,sys,urllib.parse as u; g=json.load(sys.stdin)["gets"]; p,q=[x for x in g if x[0]==sys.argv[1]][-1]; print(u.unquote(q))' "$1"; }
# chk '<python assertion over j, the whole stdout JSON>' -- cmd ...
chk() { local a="$1"; shift 2; local out; out="$("$@")"; echo "$out"
  if echo "$out" | python3 -c 'import json,sys; j=json.load(sys.stdin); d=j["data"]; assert '"$a" 2>/dev/null; then ok "$a"; else fail "$a"; fi; }
# expect <exit> <error code> -- cmd ...   (stdout empty, JSON error on stderr)
expect() { local rc="$1" code="$2"; shift 3; local out; out="$("$@" 2>"$ERR")"; local got=$?; cat "$ERR"
  if [ "$got" -eq "$rc" ] && [ -z "$out" ] && python3 -c 'import json,sys; assert json.load(open(sys.argv[1]))["error"]["code"]==sys.argv[2]' "$ERR" "$code"; then ok "exit $rc, code $code"; else fail "expected exit $rc/$code, got $got"; fi; }
R="$BIN"

echo; echo "=== Scenario A: find my open issues in one call ==="
step "$R issue list --project Alpha --status open --assignee @me --fields id,subject,status --format compact --limit 5"
before="$(nraw)"
"$R" issue list --project Alpha --status open --assignee @me --fields id,subject,status --format compact --limit 5 | tee "$ERR.a"
after="$(nraw)"
tail -1 "$ERR.a" | grep -q 'returned=5 total=90 more=true' && ok "server total 90 with has_more" || fail "page footer"
[ $((after - before)) -eq 2 ] && ok "2 GETs: project name lookup + the one issues call (an identifier would be 1)" || fail "calls: $((after - before))"
step "request actually sent to /issues.json"
lastraw /issues.json
lastraw /issues.json | grep -q 'op\[status_id\]=o' && lastraw /issues.json | grep -q 'v\[assigned_to_id\]\[\]=me' && lastraw /issues.json | grep -q 'project_id=1' && ok "f[] status+assignee, project_id" || fail "request shape"
step "$R issue list --project alpha --assignee @me --limit 1   (identifier: no lookup, 1 GET)"
before="$(nraw)"; "$R" issue list --project alpha --assignee @me --limit 1 --format compact; after="$(nraw)"
[ $((after - before)) -eq 1 ] && ok "1 GET" || fail "calls: $((after - before))"

step "$R issue list --status closed --limit 2 --fields id,status.name --format json"
chk 'j["page"]["total"]==30 and all(r["status"]["name"]=="Closed" for r in d)' -- "$R" issue list --status closed --limit 2 --fields id,status.name --format json
step "$R issue list --status all --limit 1 --format json   (default would be open only)"
chk 'j["page"]["total"]==300' -- "$R" issue list --status all --limit 1 --fields id --format json
step "$R issue list --offset 30 --limit 3 --assignee @me --fields id --format json   (real server paging)"
chk 'j["page"]=={"offset":30,"limit":3,"returned":3,"total":90,"has_more":True}' -- "$R" issue list --offset 30 --limit 3 --assignee @me --fields id --format json
step "$R issue list --sort id:desc --limit 1 --fields id --format json"
chk 'd[0]["id"]==299' -- "$R" issue list --sort id:desc --limit 1 --fields id --format json
step "$R issue list --updated '>=2026-01-20' --limit 3 --fields id,updated_on --format json"
chk 'j["page"]["total"]>0 and all(r["updated_on"]>="2026-01-20" for r in d)' -- "$R" issue list --updated '>=2026-01-20' --limit 3 --fields id,updated_on --format json
step "$R issue list --tracker bug --priority Normal --limit 1 --fields id,tracker.name --format json   (names resolved, exact beats Bugfix)"
chk 'j["page"]["total"]>0' -- "$R" issue list --tracker bug --priority Normal --limit 1 --fields id,tracker.name --format json
step "$R issue list --query 7 --limit 1 --fields id --format json   (saved query run by the Server)"
chk 'j["page"]["total"]==90' -- "$R" issue list --query 7 --limit 1 --fields id --format json
step "$R issue list --view minimal --limit 2 --format compact"
"$R" issue list --view minimal --limit 2 --format compact

echo; echo "=== Scenario B: newest notes with completeness ==="
step "$R issue get 4 --section notes --last 5 --format json"
before="$(nraw)"
"$R" issue get 4 --section notes --last 5 --fields id,subject,notes,sections --format json | tee "$ERR.b"
python3 -I -c '
import json,sys; j=json.load(open(sys.argv[1])); n=j["data"]["notes"]
assert [x["notes"] for x in n]==[f"note number {k}" for k in range(3,8)], n
assert j["data"]["sections"]["notes"]=={"total":7,"returned":5,"complete":False,"omitted":2}
assert j["meta"]=={"complete":False,"omitted":{"notes":2},"untrusted":["notes.notes","notes.user.name","subject"]}' "$ERR.b" && ok "newest 5 of 7, oldest first, meta.complete=false" || fail "scenario B"
lastraw /issues/4.json | grep -qx 'include=journals' && ok "only include=journals requested" || fail "include"
step "$R issue get 4 --section notes --last 5 --strict   (partial output under --strict => exit 13)"
expect 13 incomplete_output -- "$R" issue get 4 --section notes --last 5 --strict
step "$R issue get 4 --section notes --last 9 --fields id,sections   (all notes: complete)"
chk 'j["meta"]=={"complete":True} and d["sections"]["notes"]["complete"]' -- "$R" issue get 4 --section notes --last 9 --fields id,sections --format json
step "$R issue get 1 --format json   (no associations fetched, no include)"
"$R" issue get 1 --format json | tee "$ERR.g"
python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1]))["data"]; assert not any(k in d for k in ("notes","journals","relations","attachments","children","sections"))' "$ERR.g" && lastraw /issues/1.json | grep -qx '' && ok "bare issue, standard view" || fail "bare issue"
grep -q $'\x1b' "$ERR.g" && fail "ANSI in output" || ok "terminal escapes in the description are stripped"
step "$R issue get 1 --section relations,attachments,children,allowed_statuses --fields id,relations,attachments,children,allowed_statuses,sections --format json"
chk 'd["relations"][0]["relation_type"]=="relates" and d["attachments"][0]["filename"]=="log.txt" and d["children"][0]["id"]==2 and d["allowed_statuses"][0]["name"]=="In Progress"' -- "$R" issue get 1 --section relations,attachments,children,allowed_statuses --fields id,relations,attachments,children,allowed_statuses,sections --format json
step "$R issue get 1 --section journals --last 1 --fields journals --format json"
chk 'len(d["journals"])==1 and "details" in d["journals"][0]' -- "$R" issue get 1 --section journals --last 1 --fields journals --format json
step "$R issue allowed-statuses 1 --format compact"
"$R" issue allowed-statuses 1 --format compact
step "$R issue get 3   (the Server says 403: shown, not hidden)"
expect 4 server_denied -- "$R" issue get 3
step "$R issue get 99999   (not found)"
expect 5 not_found -- "$R" issue get 99999

echo; echo "=== Projects, users, metadata ==="
step "$R project list --format compact"
"$R" project list --view minimal --format compact
step "$R project get alpha / by id / by name"
chk 'd["identifier"]=="alpha"' -- "$R" project get alpha --format json
chk 'd["name"]=="Beta"' -- "$R" project get 2 --format json
chk 'd["identifier"]=="alpha-sales"' -- "$R" project get "Alpha Sales" --fields identifier --format json
step "$R user me / user get @me"
chk 'd["login"]=="mock"' -- "$R" user me --format json
chk 'd["login"]=="mock"' -- "$R" user get @me --fields login --format json
step "$R user list   (stock Redmine: administrators only)"
expect 4 server_denied -- "$R" user list
step "$R status list / tracker list / priority list"
"$R" status list --format compact; "$R" tracker list --format compact; "$R" priority list --format compact
step "$R field list   (not an administrator: capability error)"
expect 10 unsupported_capability -- "$R" field list

echo; echo "=== Search ==="
step "$R search all printer --format compact --fields id,title,type"
"$R" search all printer --format compact --fields id,title,type
step "$R search all printer --type wiki_pages --format compact --fields title,type"
"$R" search all printer --type wiki_pages --format compact --fields title,type
lastraw /search.json | grep -q 'wiki_pages=1' && ok "type flag sent" || fail "type flag"
step "$R issue search plain --project alpha --format compact --fields id,title"
"$R" issue search plain --project alpha --format compact --fields id,title
lastraw /projects/alpha/search.json | grep -q 'issues=1' && ok "project-scoped search path" || fail "search path"

echo; echo "=== Saved queries ==="
step "$R query list --format compact"
"$R" query list --format compact
step "$R query get 'my bugs' --format json"
chk 'd["id"]==7' -- "$R" query get "my bugs" --format json

echo; echo "=== Ambiguity errors (exit 6, alternatives) ==="
step "$R issue list --tracker Bu"
expect 6 ambiguous_ref -- "$R" issue list --tracker Bu
python3 -I -c 'import json,sys; a=json.load(open(sys.argv[1]))["error"]["details"]["alternatives"]; assert [x["name"] for x in a]==["Bug","Bugfix"]' "$ERR" && ok "alternatives listed" || fail "alternatives"
step "$R issue list --project 'Alpha S'"
expect 6 ambiguous_ref -- "$R" issue list --project "Alpha S"
step "$R issue list --status In   (partial match is never accepted silently)"
expect 6 ambiguous_ref -- "$R" issue list --status In
step "$R issue list --status Nope"
expect 5 unknown_ref -- "$R" issue list --status Nope

echo; echo "=== Capability and validation errors ==="
step "$R issue list --query 7 --status closed   (would discard criteria)"
expect 10 unsupported_capability -- "$R" issue list --query 7 --status closed
step "$R issue list --query 8 --project alpha   (project query)"
expect 10 unsupported_capability -- "$R" issue list --query 8 --project alpha
step "$R issue list --cf 1=ACME   (cannot be verified without /custom_fields.json)"
expect 10 unsupported_capability -- "$R" issue list --cf 1=ACME
step "$R issue list --updated yesterdayish / --sort bogus / issue get 1 --last 3 / --section bogus"
expect 2 invalid_date -- "$R" issue list --updated yesterdayish
expect 2 invalid_sort -- "$R" issue list --sort bogus
expect 2 last_without_section -- "$R" issue get 1 --last 3
expect 2 invalid_section -- "$R" issue get 1 --section bogus
expect 2 unknown_field -- "$R" issue list --fields id,notes

stand_end

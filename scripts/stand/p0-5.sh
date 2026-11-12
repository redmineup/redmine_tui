#!/usr/bin/env bash
# Stand for #46240 P0-5: core write (issue create/update/delete, notes, relations). Run: scripts/stand/p0-5.sh
# Prints the real output of acceptance scenarios C, D, E, then the create and relation flows.
# For a hands-on session against the same mock: scripts/stand/shell.sh, then HERDR_REDMINE_PROFILE=developer (see its banner).
. "$(dirname "$0")/lib.sh"
stand_start
ERR="$(mktemp)"
R="$BIN --profile developer"
writes() { curl -s "http://127.0.0.1:$PORT/__log"; }
nwrites() { writes | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["writes"]))'; }
# lastbody <METHOD> <path>: JSON body of the last such write the mock saw
lastbody() { curl -s "http://127.0.0.1:$PORT/__bodies" | python3 -c 'import json,sys; w=[x for x in json.load(sys.stdin)["writes"] if x[0]==sys.argv[1] and x[1]==sys.argv[2]]; print(json.dumps(w[-1][2], sort_keys=True))' "$1" "$2"; }
ncalls() { curl -s "http://127.0.0.1:$PORT/__bodies" | python3 -c 'import json,sys; print(len([x for x in json.load(sys.stdin)["writes"] if x[0]==sys.argv[1] and x[1]==sys.argv[2]]))' "$1" "$2"; }
# expect <exit> <error code> -- cmd ...   (stdout empty, stderr is a JSON error with that code)
expect() { local rc="$1" code="$2"; shift 3; local out; out="$("$@" 2>"$ERR")"; local got=$?; cat "$ERR"
  if [ "$got" -eq "$rc" ] && [ -z "$out" ] && python3 -c 'import json,sys; assert json.load(open(sys.argv[1]))["error"]["code"]==sys.argv[2]' "$ERR" "$code"; then ok "exit $rc, code $code"; else fail "expected exit $rc/$code, got $got"; fi; }
# check '<python assertion on d>' -- cmd ...   (prints the JSON data, asserts on it; d = data)
check() { local a="$1"; shift 2; local out; out="$("$@")"; echo "$out"
  if echo "$out" | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; assert '"$a" 2>/dev/null; then ok "$a"; else fail "$a"; fi; }
# body '<expected JSON>' <METHOD> <path>: the last write body equals this exactly (proves only supplied fields were sent)
body() { local got; got="$(lastbody "$2" "$3")"; echo "sent: $got"; if [ "$got" = "$(python3 -c 'import json,sys; print(json.dumps(json.loads(sys.argv[1]), sort_keys=True))' "$1")" ]; then ok "body is exactly the supplied fields"; else fail "unexpected body, wanted $1"; fi; }

echo "=== C: issue update --status Resolved: resolves the name, checks the workflow, sends only that field, verifies by reload ==="
step "$R issue get 1 --fields id,status.name --format json"
check 'd["status"]["name"]=="New"' -- $R issue get 1 --fields id,status.name --format json
step "$R issue update 1 --status Resolved --format json"
check 'd["id"]==1 and d["changed"]==["status"] and d["verified"] is True' -- $R issue update 1 --status Resolved --format json
body '{"issue":{"status_id":4}}' PUT /issues/1.json
step "$R issue get 1 --fields status.name --format json"
check 'd["status"]["name"]=="Resolved"' -- $R issue get 1 --fields status.name --format json

step "workflow: status Closed is not allowed for issue 1 (expect invalid_status listing the allowed statuses, no write)"
n="$(nwrites)"
expect 2 invalid_status -- $R issue update 1 --status Closed
python3 -c 'import json,sys; d=json.load(open(sys.argv[1]))["error"]["details"]["allowed"]; print("allowed:", [a["name"] for a in d]); assert [a["name"] for a in d]==["In Progress","Resolved"]' "$ERR" && ok "allowed statuses listed" || fail "allowed list"
[ "$(nwrites)" = "$n" ] && ok "nothing sent" || fail "a write was sent"
step "ambiguous name: --status Res (partial match only: alternatives, no guess)"
expect 6 ambiguous_ref -- $R issue update 1 --status Res
step "no fields at all"
expect 2 no_changes -- $R issue update 1

step "several fields by name: assignee, version, category, date, ratio, custom field"
check 'd["changed"]==["assignee","category","version","due","done_ratio","custom_fields"] and d["verified"] is True' -- $R issue update 1 --assignee "Ann Lee" --category ui --fixed-version 1.0 --due 2026-03-01 --done-ratio 50 --cf 1=ZZZ --format json
body '{"issue":{"assigned_to_id":8,"category_id":4,"fixed_version_id":9,"due_date":"2026-03-01","done_ratio":50,"custom_fields":[{"id":1,"value":"ZZZ"}]}}' PUT /issues/1.json
step "unassign with none"
check 'd["verified"] is True' -- $R issue update 1 --assignee none --format json
body '{"issue":{"assigned_to_id":""}}' PUT /issues/1.json

step "dry-run update: shows the request, sends nothing"
n="$(nwrites)"
check 'd["dry_run"] and d["guaranteed"] is False and d["would_send"]["body"]=={"issue":{"subject":"Dry"}}' -- $R --dry-run issue update 1 --subject Dry --format json
[ "$(nwrites)" = "$n" ] && ok "dry-run sent nothing" || fail "dry-run wrote"
check 'd["subject"]!="Dry"' -- $R issue get 1 --fields subject --format json

echo; echo "=== D: policy is checked before any HTTP ==="
n="$(nwrites)"
step "$BIN --profile developer issue delete 2   (expect policy_denied, zero requests)"
expect 4 policy_denied -- $R issue delete 2
step "$BIN issue create ...   (default profile readonly)"
expect 4 policy_denied -- "$BIN" issue create --project alpha --subject nope
step "$BIN issue relation add ...   (readonly)"
expect 4 policy_denied -- "$BIN" issue relation add 1 --target 2
step "$BIN --profile readonly --dry-run issue update 1 --subject x   (dry-run does not bypass policy)"
expect 4 policy_denied -- "$BIN" --profile readonly --dry-run issue update 1 --subject x
[ "$(nwrites)" = "$n" ] && ok "no write reached the server" || fail "a denied write was sent"
step "$BIN --profile operator issue delete 2   (allowed; verified by reload)"
check 'd["id"]==2 and d["verified"] is True' -- "$BIN" --profile operator issue delete 2 --format json

echo; echo "=== Create: description from file and stdin, names resolved, id returned ==="
DESC="$(mktemp)"; printf 'h2. Steps\n\nline two\n' >"$DESC"
step "$R issue create --project alpha --subject 'Stand issue' --tracker Feature --priority High --assignee @me --description-file $DESC --format json"
out="$($R issue create --project alpha --subject 'Stand issue' --tracker Feature --priority High --assignee @me --description-file "$DESC" --format json)"; echo "$out"
NEW="$(echo "$out" | python3 -c 'import json,sys; print(json.load(sys.stdin)["data"]["id"])')"
echo "$out" | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; assert d["id"]>1000 and d["verified"] is True and d["changed"]==["project","tracker","subject","description","priority","assignee"]' && ok "created #$NEW, verified" || fail "create"
body '{"issue":{"project_id":1,"tracker_id":3,"subject":"Stand issue","description":"h2. Steps\n\nline two\n","priority_id":6,"assigned_to_id":5}}' POST /issues.json
step "$R issue get $NEW --fields id,subject,description,tracker.name,priority.name,assigned_to.name --format json"
check 'd["description"].startswith("h2. Steps") and d["tracker"]["name"]=="Feature" and d["assigned_to"]["name"]=="Mock User"' -- $R issue get "$NEW" --fields id,subject,description,tracker.name,priority.name,assigned_to.name --format json
step "description from stdin: printf 'from stdin' | $R issue create --project alpha --subject S2 --description-file -"
check 'd["verified"] is True' -- sh -c "printf 'from stdin' | $R issue create --project alpha --subject S2 --description-file - --format json"
body '{"issue":{"project_id":1,"subject":"S2","description":"from stdin"}}' POST /issues.json
step "create without --subject (validation, nothing sent)"
n="$(nwrites)"
expect 2 missing_field -- $R issue create --project alpha
[ "$(nwrites)" = "$n" ] && ok "nothing sent" || fail "a write was sent"
step "create with an unknown tracker name"
expect 5 unknown_ref -- $R issue create --project alpha --subject x --tracker Nope
step "create with a bad date"
expect 2 invalid_date -- $R issue create --project alpha --subject x --start 2026-1-2
step "server refusal is shown with the server's reason (rejected_by_server, exit 2)"
expect 2 rejected_by_server -- $R issue update 1 --subject ""

echo; echo "=== Notes: journal view, private only when explicit, no confusion with older identical notes ==="
step "$R issue note add 4 'stand note' --format json"
check 'd["verified"] is True and d["private"] is False and d["note_id"]>0' -- $R issue note add 4 'stand note' --format json
body '{"issue":{"notes":"stand note"}}' PUT /issues/4.json
step "same text again: a new journal, still verified, different note_id"
check 'd["verified"] is True' -- $R issue note add 4 'stand note' --format json
step "private note, explicit"
check 'd["verified"] is True and d["private"] is True' -- $R issue note add 4 'secret' --private --format json
body '{"issue":{"notes":"secret","private_notes":true}}' PUT /issues/4.json
NOTE="$(mktemp)"; printf 'note from a file\n' >"$NOTE"
step "$R issue note add 4 --file $NOTE"
check 'd["verified"] is True' -- $R issue note add 4 --file "$NOTE" --format json
step "$R issue note list 4 --last 3 --format json   (newest three, oldest first)"
check '[n["notes"].strip() for n in d]==["stand note","secret","note from a file"] and d[1]["private_notes"] is True and d[0]["private_notes"] is False' -- $R issue note list 4 --last 3 --format json
step "empty note"
expect 2 empty_note -- $R issue note add 4 "  "
step "dry-run note"
n="$(nwrites)"
check 'd["dry_run"] and d["would_send"]["body"]=={"issue":{"notes":"preview"}}' -- $R --dry-run issue note add 4 preview --format json
[ "$(nwrites)" = "$n" ] && ok "dry-run sent nothing" || fail "dry-run wrote"

echo; echo "=== E: a timeout after sending is an ambiguous write and is never retried ==="
step "$R issue note add 900 x   (server drops the connection after receiving the write)"
expect 9 ambiguous_write -- $R issue note add 900 x
grep -q '"retryable":false' "$ERR" && ok "not retryable" || fail "retryable flag"
[ "$(ncalls PUT /issues/900.json)" = 1 ] && ok "note sent exactly once (no retry, no duplicate)" || fail "note PUT repeated"
step "$R issue create --project alpha --subject TIMEOUT   (same for create)"
expect 9 ambiguous_write -- $R issue create --project alpha --subject TIMEOUT
[ "$(ncalls POST /issues.json)" = 3 ] && ok "create POST sent once more, not retried" || fail "create was retried ($(ncalls POST /issues.json) POSTs in total)"

echo; echo "=== Relations: relation ids are distinct from issue ids ==="
step "$R issue relation list 1 --format json   (seeded relation id 1: 1 relates 3)"
check 'd[0]["id"]==1 and d[0]["issue_to_id"]==3 and d[0]["relation_type"]=="relates"' -- $R issue relation list 1 --format json
step "$R issue relation add 1 --target 2 --type blocks --format json"
out="$($R issue relation add 1 --target 2 --type blocks --format json)"; echo "$out"
REL="$(echo "$out" | python3 -c 'import json,sys; print(json.load(sys.stdin)["data"]["id"])')"
echo "$out" | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; assert d["id"]>2 and d["issue_id"]==1 and d["issue_to_id"]==2 and d["relation_type"]=="blocks" and d["verified"] is True' && ok "relation $REL created (not an issue id), verified" || fail "relation add"
body '{"relation":{"issue_to_id":2,"relation_type":"blocks"}}' POST /issues/1/relations.json
step "$R issue relation add 1 --target 4 --type precedes --delay 3 --format json"
check 'd["relation_type"]=="precedes" and d["delay"]==3 and d["verified"] is True' -- $R issue relation add 1 --target 4 --type precedes --delay 3 --format json
body '{"relation":{"delay":3,"issue_to_id":4,"relation_type":"precedes"}}' POST /issues/1/relations.json
step "--delay on a type that has none; unknown type"
expect 2 delay_not_allowed -- $R issue relation add 1 --target 2 --type blocks --delay 1
expect 2 invalid_relation_type -- $R issue relation add 1 --target 2 --type blocking
step "$R issue relation remove $REL --format json"
check 'd["id"]=='"$REL"' and d["verified"] is True' -- $R issue relation remove "$REL" --format json
step "$R issue relation list 1 --format compact"
$R issue relation list 1 --format compact
check 'len(d)==2 and all(r["id"]!='"$REL"' for r in d)' -- $R issue relation list 1 --format json
step "remove again: the relation is gone (not_found)"
expect 5 not_found -- $R issue relation remove "$REL"
step "dry-run relation add"
check 'd["dry_run"] and d["would_send"]["path"]=="/issues/1/relations.json"' -- $R --dry-run issue relation add 1 --target 2 --format json

echo; echo "writes seen by the mock server in total: $(nwrites)"
stand_end

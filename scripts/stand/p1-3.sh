#!/usr/bin/env bash
# Stand for #46244 P1-3: project memberships and roles. Run: scripts/stand/p1-3.sh
# Prints the real output of role list/get, membership list/get (users and groups), add (roles by name, user by id, the
# administrator-only name lookup), update (--role REPLACES, --add-role/--remove-role change, before/after, inherited roles),
# remove, dry-run previews, a role the Server silently ignores, ambiguity (exit 6) and timeouts (exit 9) against the mock
# Redmine. Hands-on: scripts/stand/shell.sh.
. "$(dirname "$0")/lib.sh"
stand_start
ERR="$(mktemp)"
DEV="$BIN --profile developer"
OPS="$BIN --profile operator"
nwrites() { curl -s "http://127.0.0.1:$PORT/__log" | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["writes"]))'; }
lastwrite() { curl -s "http://127.0.0.1:$PORT/__bodies" | python3 -c 'import json,sys; w=json.load(sys.stdin)["writes"][-1]; print(w[0], w[1], json.dumps(w[2], sort_keys=True))'; }
countwrites() { curl -s "http://127.0.0.1:$PORT/__log" | python3 -c 'import json,sys; print(len([w for w in json.load(sys.stdin)["writes"] if w[0]==sys.argv[1] and w[1]==sys.argv[2]]))' "$1" "$2"; }
expect() { local rc="$1" code="$2"; shift 3; local out; out="$("$@" 2>"$ERR")"; local got=$?; cat "$ERR"
  if [ "$got" -eq "$rc" ] && [ -z "$out" ] && python3 -c 'import json,sys; assert json.load(open(sys.argv[1]))["error"]["code"]==sys.argv[2]' "$ERR" "$code"; then ok "exit $rc, code $code"; else fail "expected exit $rc/$code, got $got"; fi; }
check() { local a="$1"; shift 2; local out; out="$("$@")"; echo "$out"
  if echo "$out" | python3 -c 'import json,sys; j=json.load(sys.stdin); d=j["data"]; assert '"$a" 2>/dev/null; then ok "$a"; else fail "$a"; fi; }
lastis() { local got; got="$(lastwrite)"; echo "sent: $got"; if [ "$got" = "$1" ]; then ok "request is exactly what was supplied"; else fail "wanted: $1"; fi; }
nothing_sent() { [ "$(nwrites)" = "$1" ] && ok "nothing sent" || fail "a write was sent"; }

echo "=== roles ==="
step "$BIN role list --format compact"
$BIN role list --format compact
step "$BIN role get reporter --format json"
check 'd["id"]==5 and d["permissions"]==["view_issues","add_issues"]' -- $BIN role get reporter --format json
step "$BIN role get Dev   (partial name: ambiguous, exit 6, alternatives listed)"
expect 6 ambiguous_ref -- $BIN role get Dev
echo "alternatives: $(python3 -c 'import json,sys; print([a["name"] for a in json.load(open(sys.argv[1]))["error"]["details"]["alternatives"]])' "$ERR")"

echo; echo "=== memberships: reads (a group is a member too; inherited roles are flagged) ==="
step "$BIN membership list --project alpha --format compact"
$BIN membership list --project alpha --format compact
step "$BIN membership list --project alpha --format json --fields id,principal,roles"
check 'len(j["data"])==4 and j["page"]["total"]==4 and d[2]["principal"]=={"type":"group","id":20,"name":"Support Team"} and d[3]["roles"][1]=={"id":5,"name":"Reporter","inherited":True}' -- $BIN membership list --project alpha --format json --fields id,principal,roles
step "$BIN membership get 'ann lee' --project alpha   (a name needs --project; the number is the MEMBERSHIP id)"
check 'd["id"]==2 and d["principal"]["id"]==8' -- $BIN membership get 'ann lee' --project alpha --format json
expect 2 project_required -- $BIN membership get 'Ann Lee'
expect 6 ambiguous_ref -- $BIN membership get Lee --project alpha
expect 5 not_found -- $BIN membership get 999

echo; echo "=== add ==="
n="$(nwrites)"
step "$DEV membership add --project alpha --user 10 --role Developer   (developer: expect policy_denied, no request)"
expect 4 policy_denied -- $DEV membership add --project alpha --user 10 --role Developer
nothing_sent "$n"
step "$OPS membership add --project alpha --user 10 --role Dev   (ambiguous role: refused before any request)"
expect 6 ambiguous_ref -- $OPS membership add --project alpha --user 10 --role Dev
nothing_sent "$n"
step "$OPS membership add --project alpha --user 'New Hire' --role Developer   (users.json is administrator-only: explicit error, not a guess)"
expect 4 user_lookup_unavailable -- $OPS membership add --project alpha --user 'New Hire' --role Developer
echo "message: $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["error"]["message"])' "$ERR")"
nothing_sent "$n"
step "$OPS membership add --project alpha --user 'Ann Lee' --role Manager   (already a member: found among the members, refused with the membership id)"
expect 7 already_member -- $OPS membership add --project alpha --user 'Ann Lee' --role Manager
nothing_sent "$n"
step "$OPS membership add --project alpha --user 10 --role Developer --role reporter"
check 'd["verified"] is True and d["principal"]["name"]=="New Hire" and [r["name"] for r in d["roles"]]==["Developer","Reporter"]' -- $OPS membership add --project alpha --user 10 --role Developer --role reporter --format json
lastis 'POST /projects/alpha/memberships.json {"membership": {"role_ids": [4, 5], "user_id": 10}}'
step "a group is added by its id; the reload shows it as a group"
check 'd["principal"]["type"]=="group" and d["verified"] is True' -- $OPS membership add --project alpha --user 21 --role Reporter --format json
step "$OPS membership add --project beta --user 9 --role Developer,Auditor   (the Server silently ignores Auditor: verified=false, not success)"
check 'd["verified"] is False and d["mismatched"]==["roles"] and d["requested_roles"]==["Developer","Auditor"] and [r["name"] for r in d["roles"]]==["Developer"]' -- $OPS membership add --project beta --user 9 --role Developer,Auditor --format json

echo; echo "=== update: --role REPLACES the whole set; --add-role/--remove-role change it ==="
step "$BIN membership list --project alpha --format compact --fields id,principal.name,roles"
$BIN membership list --project alpha --format compact --fields id,principal.name,roles
step "$OPS --dry-run membership update 'Ann Lee' --project alpha --role Manager   (preview, nothing sent)"
w="$(nwrites)"
$OPS --dry-run membership update 'Ann Lee' --project alpha --role Manager --format json
check 'd["dry_run"] is True and d["guaranteed"] is False and [r["name"] for r in d["preview"]["before"]]==["Developer","Reporter"] and [r["name"] for r in d["preview"]["after"]]==["Manager"]' -- $OPS --dry-run membership update 'Ann Lee' --project alpha --role Manager --format json
nothing_sent "$w"
step "$OPS membership update 'Ann Lee' --project alpha --role Manager   (Developer and Reporter are REMOVED: replace, not merge)"
check '[r["name"] for r in d["before"]]==["Developer","Reporter"] and [r["name"] for r in d["after"]]==["Manager"] and d["verified"] is True' -- $OPS membership update 'Ann Lee' --project alpha --role Manager --format json
lastis 'PUT /memberships/2.json {"membership": {"role_ids": [3]}}'
step "$OPS membership update 2 --add-role Developer --add-role Reporter --remove-role Manager"
check '[r["name"] for r in d["after"]]==["Developer","Reporter"] and d["verified"] is True' -- $OPS membership update 2 --add-role Developer --add-role Reporter --remove-role Manager --format json
lastis 'PUT /memberships/2.json {"membership": {"role_ids": [4, 5]}}'
step "a group-inherited role survives a replace (membership 4 inherits Reporter) and still verifies"
check 'd["verified"] is True and [r["name"] for r in d["after"]]==["Reporter","Manager"] and d["after"][0].get("inherited") is True' -- $OPS membership update 4 --role Manager --format json
w="$(nwrites)"
step "refused before any request: mixed flags, nothing to do, inherited role, role not held, last role, no-op"
expect 2 conflicting_roles -- $OPS membership update 2 --role Manager --add-role Reporter
expect 2 no_changes -- $OPS membership update 2
expect 2 inherited_role -- $OPS membership update 4 --remove-role Reporter
expect 2 role_not_held -- $OPS membership update 2 --remove-role Manager
expect 2 no_roles_left -- $OPS membership update 1 --remove-role Manager
expect 2 no_changes -- $OPS membership update 1 --role Manager
nothing_sent "$w"
step "$DEV membership update 2 --role Manager   (developer: policy_denied)"
expect 4 policy_denied -- $DEV membership update 2 --role Manager
nothing_sent "$w"

echo; echo "=== remove (operator only; shows who was removed; the Server may refuse) ==="
step "$DEV membership remove 2   (developer: policy_denied)"
expect 4 policy_denied -- $DEV membership remove 2
step "$OPS --dry-run membership remove 'Ann Lee' --project alpha"
check 'd["preview"]["removes"]["principal"]["name"]=="Ann Lee"' -- $OPS --dry-run membership remove 'Ann Lee' --project alpha --format json
step "$OPS membership remove 'Ann Lee' --project alpha"
check 'd["id"]==2 and d["verified"] is True and d["removed"]["principal"]["name"]=="Ann Lee"' -- $OPS membership remove 'Ann Lee' --project alpha --format json
expect 5 not_found -- $BIN membership get 2
step "$OPS membership remove 4   (inherits a role from a group: the Server refuses, its reason is explained)"
expect 2 rejected_by_server -- $OPS membership remove 4
expect 5 not_found -- $OPS membership remove 999
[ "$(countwrites DELETE /memberships/999.json)" = 0 ] && ok "an unknown membership never reached DELETE" || fail "DELETE was sent"

echo; echo "=== ambiguous writes: a timeout is exit 9, sent exactly once, never retried ==="
w="$(nwrites)"
expect 9 ambiguous_write -- $OPS membership add --project alpha --user 66 --role Manager
[ $(( $(nwrites) - w )) -eq 1 ] && ok "add sent once" || fail "add retried"
expect 9 ambiguous_write -- $OPS membership update 5 --role Manager
[ "$(countwrites PUT /memberships/5.json)" = 1 ] && ok "update sent once" || fail "update retried"
expect 9 ambiguous_write -- $OPS membership remove 5
[ "$(countwrites DELETE /memberships/5.json)" = 1 ] && ok "remove sent once" || fail "remove retried"

echo; echo "=== discovery ==="
step "$BIN schema membership.update --format json   (permission, destructive, inputs)"
check 'd["permission"]=="memberships.write" and d["destructive"] is False and "REPLACES" in json.dumps(d)' -- $BIN schema membership.update --format json
check 'd["permission"]=="memberships.write" and d["destructive"] is True' -- $BIN schema membership.remove --format json
check 'd["permission"]=="projects.read"' -- $BIN schema membership.list --format json
stand_end

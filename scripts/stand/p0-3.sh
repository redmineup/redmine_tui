#!/usr/bin/env bash
# Stand for #46238 P0-3: output formats, projection, discovery. Run: scripts/stand/p0-3.sh
# The only list operation so far is `commands`; later tickets reuse the same presenters for issues.
. "$(dirname "$0")/lib.sh"
stand_start
ERR="$(mktemp)"
py() { python3 -I -c "$@"; }

step "$BIN commands --view minimal --limit 100 --format json"
J="$("$BIN" commands --view minimal --limit 100 --format json)"; echo "$J"
echo "$J" | py 'import json,sys; d=json.load(sys.stdin); assert set(d)=={"data","page","meta"} and d["meta"]["complete"] is True and d["page"]["total"]==len(d["data"])' && ok "json envelope data/page/meta" || fail "json envelope"

step "$BIN commands --view minimal --limit 100 --format compact   (same data)"
C="$("$BIN" commands --view minimal --limit 100 --format compact)"; echo "$C"
printf '%s\n---\n%s\n' "$J" "$C" | py '
import json,sys
j,c=sys.stdin.read().split("\n---\n"); j=json.loads(j); c=c.strip().split("\n")
assert c[0].startswith("@schema ") and c[-1].startswith("@page ")
fields=c[1].split(" ",1)[1].split(",")
rows=[json.loads(l) for l in c[2:-1]]
assert rows==[[r[f] for f in fields] for r in j["data"]]' && ok "compact rows equal the JSON records" || fail "compact vs json"

step "$BIN commands --fields name,permission --limit 2 --format compact"
"$BIN" commands --fields name,permission --limit 2 --format compact && ok "--fields + --limit" || fail "fields/limit"

step "$BIN commands --view minimal --limit 1 --offset 1 --format json"
"$BIN" commands --view minimal --limit 1 --offset 1 --format json | py 'import json,sys; d=json.load(sys.stdin); assert d["page"]["offset"]==1 and d["page"]["has_more"] is True' && ok "paging" || fail "paging"

step "$BIN commands --format table --view minimal"
"$BIN" commands --format table --view minimal && ok "table" || fail "table"

step "$BIN commands --jq '.[] | select(.destructive|not) | .name'"
"$BIN" commands --jq '.[] | select(.destructive|not) | .name' && ok "--jq filters locally" || fail "jq"

step "$BIN commands --fields name,bogus   (expect exit 2, JSON error on stderr)"
stdout="$("$BIN" commands --fields name,bogus 2>"$ERR")"; rc=$?; cat "$ERR"
[ $rc -eq 2 ] && [ -z "$stdout" ] && py 'import json,sys; e=json.load(open(sys.argv[1]))["error"]; assert e["code"]=="unknown_field" and e["details"]["unknown"]==["bogus"]' "$ERR" && ok "invalid field rejected" || fail "invalid field"

step "$BIN schema commands --format json"
"$BIN" schema commands --format json | tee "$ERR.s"
py 'import json,sys; d=json.load(open(sys.argv[1]))["data"]; assert d["permission"]=="discovery" and d["inputs"][0]["name"]=="resource" and d["output"]["fields"]' "$ERR.s" && ok "schema: inputs, permission, output" || fail "schema"

step "$BIN schema issue.delete --fields name,permission,destructive,inputs --format json   (P0-2 operation described by the same contract)"
"$BIN" schema issue.delete --fields name,permission,destructive,inputs --format json | tee "$ERR.d"
py 'import json,sys; d=json.load(open(sys.argv[1]))["data"]; assert d["destructive"] is True and d["permission"]=="issues.delete" and d["inputs"][0]["required"]' "$ERR.d" && ok "schema of a destructive write" || fail "schema issue.delete"

step "$BIN connection list --fields name,url --format compact   (real connection from the stand config)"
"$BIN" connection list --fields name,url --format compact && ok "connection list through the shared presenters" || fail "connection list"

step "$BIN schema nope   (expect exit 2)"
"$BIN" schema nope 2>"$ERR"; rc=$?; cat "$ERR"; [ $rc -eq 2 ] && ok "unknown operation" || fail "unknown operation"

step "$BIN capabilities --format json"
"$BIN" capabilities --format json | py 'import json,sys; d=json.load(sys.stdin)["data"]; print(json.dumps(d["operations"][0])); assert d["operations"][0]["server"]=="unknown" and "compact" in d["cli"]["formats"]' && ok "capabilities with unknown states" || fail "capabilities"

step "$BIN commands --max-output-chars 300 --format compact   (budget: whole rows dropped, flagged)"
"$BIN" commands --max-output-chars 300 --format compact | tee "$ERR.b"
tail -1 "$ERR.b" | grep -q 'complete=false omitted=' && ok "truncated output flagged" || fail "budget flag"

step "$BIN commands --max-output-chars 400 --strict   (expect exit 13, empty stdout)"
stdout="$("$BIN" commands --max-output-chars 400 --strict 2>"$ERR")"; rc=$?; cat "$ERR"
[ $rc -eq 13 ] && [ -z "$stdout" ] && ok "strict incomplete => exit 13" || fail "strict"

step "no ANSI in any machine output"
"$BIN" commands --format json | grep -q $'\x1b' && fail "ANSI found" || ok "no ANSI"

stand_end

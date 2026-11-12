#!/usr/bin/env bash
# Stand for #46246 P1-5: deterministic agent context and the token benchmarks. Run: scripts/stand/p1-5.sh
# Prints the real output of `context issue` twice with a byte-equality check (acceptance scenario H), the omitted-section
# metadata, the budget and --strict behaviour, the untrusted wrapper, and a short benchmark run (scripts/bench/bench.py).
# Hands-on: scripts/stand/shell.sh, then `redmine context issue 4 --preset coding --max-notes 5`.
. "$(dirname "$0")/lib.sh"
stand_start
ERR="$(mktemp)"
WORK="$(mktemp -d)"
nwrites() { curl -s "http://127.0.0.1:$PORT/__log" | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["writes"]))'; }
ngets() { curl -s "http://127.0.0.1:$PORT/__raw" | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["gets"]))'; }
expect() { local rc="$1" code="$2"; shift 3; local out; out="$("$@" 2>"$ERR")"; local got=$?; cat "$ERR"
  if [ "$got" -eq "$rc" ] && [ -z "$out" ] && python3 -c 'import json,sys; assert json.load(open(sys.argv[1]))["error"]["code"]==sys.argv[2]' "$ERR" "$code"; then ok "exit $rc, code $code"; else fail "expected exit $rc/$code, got $got"; fi; }

echo "=== scenario H: context issue 4 --preset coding --max-notes 5, twice (issue 4 has 7 notes) ==="
step "$BIN context issue 4 --preset coding --max-notes 5 --format text   (run 1)"
w="$(nwrites)"; g="$(ngets)"
$BIN context issue 4 --preset coding --max-notes 5 --format text | tee "$WORK/run1.txt"
step "the same again (run 2), compared byte for byte"
$BIN context issue 4 --preset coding --max-notes 5 --format text >"$WORK/run2.txt"
if cmp -s "$WORK/run1.txt" "$WORK/run2.txt"; then ok "same bytes on two runs ($(wc -c <"$WORK/run1.txt" | tr -d ' ') bytes)"; else fail "the two runs differ"; fi
[ $(( $(ngets) - g )) -eq 2 ] && ok "one Server request per run" || fail "request count"
[ "$(nwrites)" = "$w" ] && ok "no write reached the Server" || fail "a write was sent"
grep -q "note number 7" "$WORK/run1.txt" && grep -q "note number 3" "$WORK/run1.txt" && ! grep -q "note number 2" "$WORK/run1.txt" && ok "the newest 5 notes, oldest first; 2 older notes left out" || fail "note selection"
grep -q "k3y" "$WORK/run1.txt" && fail "the API key leaked into the context" || ok "no credential in the context"
[ "$(wc -c <"$WORK/run1.txt")" -lt 2500 ] && ok "concise (under 2500 bytes)" || fail "not concise"

echo; echo "=== the omitted-section metadata (json): what was dropped and how many ==="
step "$BIN context issue 4 --preset coding --max-notes 5 --format json --fields sections,not_included,truncated,chars,budget"
out="$($BIN context issue 4 --preset coding --max-notes 5 --format json --fields sections,not_included,truncated,chars,budget)"
echo "$out"
echo "$out" | python3 -c 'import json,sys; j=json.load(sys.stdin); n=j["data"]["sections"]["notes"]; assert (n["total"],n["returned"],n["omitted"],n["by_max_notes"],n["by_budget"])==(7,5,2,2,0); assert j["meta"]=={"complete":False,"omitted":{"notes":2}}' && ok "notes 5 of 7: 2 omitted by --max-notes; meta.complete=false" || fail "metadata"
step "--strict turns an incomplete context into exit 13"
expect 13 incomplete_output -- $BIN context issue 4 --preset coding --max-notes 5 --strict --format json

echo; echo "=== presets and sections: minimal, review, --include ==="
for p in minimal review full; do
  step "$BIN context issue 1 --preset $p --format json --jq '{included, not_included, relations: .sections.relations.returned, attachments: .sections.attachments.returned}'"
  $BIN context issue 1 --preset $p --format json --jq '{included, not_included, relations: .sections.relations.returned, attachments: .sections.attachments.returned}'
done
step "$BIN context issue 1 --include description,attachments --format text   (issue 1 has a relation, a child and an attachment)"
$BIN context issue 1 --include description,attachments --format text

echo; echo "=== the size budget: whole old notes are dropped, newest kept first ==="
step "$BIN context issue 4 --preset full --max-output-chars 1000 --format json --jq '.sections.notes, .chars'"
out="$($BIN context issue 4 --preset full --max-output-chars 1000 --format json)"
echo "$out" | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; print(d["sections"]["notes"], "chars:", d["chars"]); assert d["chars"]<=1000 and d["sections"]["notes"]["by_budget"]>0 and "note number 7" in d["text"]' && ok "document within 1000 characters, by_budget > 0, newest note kept" || fail "budget"
expect 2 budget_too_small -- $BIN context issue 4 --max-output-chars 40

echo; echo "=== untrusted content stays wrapped; redaction; refusals ==="
python3 -c '
import json,sys
print(json.dumps([{"id":"x","args":["context","issue","1","--preset","minimal"]}]))' >"$WORK/ops.json"
step "the wrapper in the output (issue 1 subject and description are inside <redmine-data>)"
$BIN context issue 1 --preset minimal --format text | head -12
$BIN context issue 1 --preset minimal --format text | python3 -c '
import sys; t=sys.stdin.read(); o=t.index("<redmine-data>"); c=t.rindex("</redmine-data>")
assert t.index("Printer on fire")>o and t.index("Printer on fire")<c and "\x1b" not in t and t.count("</redmine-data>")==1' && ok "subject and description inside the wrapper, no terminal escapes" || fail "wrapper"
expect 2 invalid_include -- $BIN context issue 4 --include notes,bogus
expect 5 not_found -- $BIN context issue 9999
step "a batch can carry a context read"
$BIN batch --input "$WORK/ops.json" --format json --jq '.results[0] | {ok, operation, chars: .result.data.chars}'
step "a read-only profile may read it, too: $BIN --profile readonly context issue 4 --preset minimal"
$BIN --profile readonly context issue 4 --preset minimal --format json --jq '{issue_id, preset, chars}'

echo; echo "=== short benchmark run: tokens per successfully completed task (scripts/bench/bench.py, --runs 1) ==="
step "python3 scripts/bench/bench.py --runs 1 --tasks T1,T2,T4"
if python3 "$ROOT/scripts/bench/bench.py" --bin "$BIN" --runs 1 --tasks T1,T2,T4 --out-md "$WORK/bench.md" --out-json "$WORK/bench.json"; then ok "every benchmark variant completed its task"; else fail "benchmark run"; fi
python3 -c '
import json,sys
r=json.load(open(sys.argv[1]))["results"]
by={(x["task"],x["variant"]):x for x in r}
raw=by[("T1","raw Redmine JSON")]["total_task_tokens"]; cmp_=by[("T1","CLI compact")]["total_task_tokens"]
assert cmp_<raw, (cmp_, raw)
ctx=by[("T2","CLI context (coding)")]; rawn=by[("T2","raw Redmine JSON")]
assert ctx["success"] and rawn["success"]
print("T1 compact %d vs raw %d tokens; T2 context %d vs raw %d tokens" % (cmp_, raw, ctx["total_task_tokens"], rawn["total_task_tokens"]))' "$WORK/bench.json" && ok "the compact list costs fewer tokens than the raw API for the same answer" || fail "benchmark ordering"
python3 -I -m unittest discover -s "$ROOT/scripts/bench" 2>&1 | tail -3 && ok "benchmark helper tests" || fail "benchmark helper tests"

stand_end

#!/usr/bin/env bash
# Stand for #46237 P0-2: connections, auth, policy profiles, safe writes. Run: scripts/stand/p0-2.sh
. "$(dirname "$0")/lib.sh"
stand_start
ERR="$(mktemp)"
CFG="$HERDR_PLUGIN_CONFIG_DIR/config.toml"
printf '[[connection]]\nname = "dead"\nurl = "http://127.0.0.1:1"\nauth = "apikey"\nallow_http = true\n[[connection]]\nname = "nokey"\nurl = "http://127.0.0.1:%s"\nauth = "apikey"\nallow_http = true\n' "$PORT" >>"$CFG"
printf k3y | "$BIN" --store-secret dead api_key
trap stand_stop EXIT
writes() { curl -s "http://127.0.0.1:$PORT/__log"; }
nwrites() { writes | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["writes"]))'; }
# expect <exit> <error code> -- cmd ...   (stdout must be empty, stderr is a JSON error with that code)
expect() { local rc="$1" code="$2"; shift 3; local out; out="$("$@" 2>"$ERR")"; local got=$?; cat "$ERR"
  if [ "$got" -eq "$rc" ] && [ -z "$out" ] && python3 -c 'import json,sys; assert json.load(open(sys.argv[1]))["error"]["code"]==sys.argv[2]' "$ERR" "$code"; then ok "exit $rc, code $code"; else fail "expected exit $rc/$code, got $got"; fi; }
# check '<python assertion on d>' -- cmd ...   (prints the JSON data, asserts on it)
check() { local a="$1"; shift 2; local out; out="$("$@")"; echo "$out"
  if echo "$out" | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; assert '"$a" ; then ok "$a"; else fail "$a"; fi; }

step "$BIN connection list --format json"
check '[c["name"] for c in d]==["stand","dead","nokey"] and d[0]["active"] and "k3y" not in json.dumps(d)' -- "$BIN" connection list --format json

step "$BIN connection current --format json"
check 'd["name"]=="stand"' -- "$BIN" connection current --format json

step "$BIN --profile operator connection use dead; then current; then back to stand"
check 'd["active"]=="dead"' -- "$BIN" --profile operator connection use dead --format json
check 'd["name"]=="dead"' -- "$BIN" connection current --format json
check 'd["active"]=="stand"' -- "$BIN" --profile operator connection use stand --format json

step "$BIN connection use dead   (default readonly: expect policy_denied)"
expect 4 policy_denied -- "$BIN" connection use dead

step "$BIN auth status --format json"
check 'd["authenticated"] and d["user"]["login"]=="mock" and "k3y" not in json.dumps(d)' -- "$BIN" auth status --format json

step "$BIN --connection nokey auth status   (no stored credential)"
check 'd["credentials"]["state"]=="missing" and not d["authenticated"]' -- "$BIN" --connection nokey auth status --format json

step "$BIN user me --format json"
check 'd["login"]=="mock"' -- "$BIN" user me --format json

step "$BIN --connection nope user me   (expect unknown_connection, exit 2)"
expect 2 unknown_connection -- "$BIN" --connection nope user me

before="$(nwrites)"
step "POLICY: $BIN --profile developer issue delete 1   (expect denied, ZERO requests sent)"
expect 4 policy_denied -- "$BIN" --profile developer issue delete 1
step "POLICY: $BIN issue note add 1 hi   (default profile readonly)"
expect 4 policy_denied -- "$BIN" issue note add 1 hi
step "POLICY: --profile readonly --dry-run issue delete 1   (dry-run does not bypass policy)"
expect 4 policy_denied -- "$BIN" --profile readonly --dry-run issue delete 1
step "POLICY: --profile bogus user me"
expect 2 unknown_profile -- "$BIN" --profile bogus user me
step "POLICY: --profile developer --connection dead issue delete 1   (policy_denied, not a network error, although the server is down)"
expect 4 policy_denied -- "$BIN" --profile developer --connection dead issue delete 1
step "writes seen by the mock server so far"; writes; echo
if [ "$(nwrites)" = "$before" ]; then ok "no write reached the server on denial"; else fail "a denied write was sent"; fi

step "$BIN --profile developer --dry-run issue note add 1 hello"
check 'd["dry_run"] and d["guaranteed"] is False' -- "$BIN" --profile developer --dry-run issue note add 1 hello --format json
if [ "$(nwrites)" = "$before" ]; then ok "dry-run sent nothing"; else fail "dry-run sent a request"; fi

step "$BIN --profile developer issue note add 1 'stand note'   (allowed write, verified by reload)"
check 'd["verified"]' -- "$BIN" --profile developer issue note add 1 'stand note' --format json

step "$BIN --profile operator issue delete 2   (allowed destructive, verified gone)"
check 'd["verified"]' -- "$BIN" --profile operator issue delete 2 --format json

step "$BIN --profile operator issue delete 2   (now gone: not_found, exit 5)"
expect 5 not_found -- "$BIN" --profile operator issue delete 2

step "NETWORK: --connection dead user me   (nothing listening: exit 8, retryable)"
expect 8 network -- "$BIN" --connection dead user me
if grep -q '"retryable":true' "$ERR"; then ok "network failure is retryable"; else fail "retryable flag"; fi

step "NETWORK: --profile developer --connection dead issue note add 1 x   (request never sent: network, not ambiguous)"
expect 8 network -- "$BIN" --profile developer --connection dead issue note add 1 x

step "AMBIGUOUS: --profile developer issue note add 900 x   (server drops the connection after receiving the write)"
expect 9 ambiguous_write -- "$BIN" --profile developer issue note add 900 x
if grep -q '"retryable":false' "$ERR"; then ok "ambiguous write is not retryable"; else fail "ambiguous retryable"; fi
if [ "$(writes | grep -o '/issues/900.json' | wc -l | tr -d ' ')" = 1 ]; then ok "sent exactly once (no blind retry)"; else fail "ambiguous write was retried"; fi

step "AUTH: wrong key => auth_failed (exit 3)"
printf bad | "$BIN" --store-secret stand api_key
expect 3 auth_failed -- "$BIN" user me
check 'd["authenticated"] is False' -- "$BIN" auth status --format json
printf k3y | "$BIN" --store-secret stand api_key

stand_end

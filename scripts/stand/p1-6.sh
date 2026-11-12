#!/usr/bin/env bash
# Stand for #46247 P1-6: external extension executables (ADR-0013). Run: scripts/stand/p1-6.sh
# Registers scripts/stand/mock_extension.py and prints the real output of: commands/schema/capabilities with the extension's
# namespaced commands, per-profile enforcement by the host, the scrubbed environment (acceptance scenario J: no raw token
# reaches the extension), host-authorized Redmine reads (brokered writes refused), timeout/crash/garbage/oversize isolation
# and the changed-executable refusal. Hands-on: scripts/stand/shell.sh.
. "$(dirname "$0")/lib.sh"
stand_start
ERR="$(mktemp)"
MOCK_EXT="$STAND_DIR/mock_extension.py"
WORK="$(mktemp -d)"
nwrites() { curl -s "http://127.0.0.1:$PORT/__log" | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["writes"]))'; }
# expect <exit> <error code> -- cmd...: stdout empty, JSON error on stderr
expect() { local rc="$1" code="$2"; shift 3; local out; out="$("$@" 2>"$ERR")"; local got=$?; cat "$ERR"
  if [ "$got" -eq "$rc" ] && [ -z "$out" ] && python3 -c 'import json,sys; assert json.loads(open(sys.argv[1]).read().strip().splitlines()[-1])["error"]["code"]==sys.argv[2]' "$ERR" "$code"; then ok "exit $rc, code $code"; else fail "expected exit $rc/$code, got $got"; fi; }

echo "=== register: runs the executable once (initialize, commands, shutdown), records its SHA-256; needs operator ==="
step "$BIN --profile readonly ext register acme $MOCK_EXT   (expect policy_denied, exit 4)"
expect 4 policy_denied -- $BIN --profile readonly ext register acme "$MOCK_EXT"
step "$BIN ext register acme mock_extension.py   (a relative path is refused: never looked up on PATH)"
expect 2 extension_path_invalid -- $BIN --profile operator ext register acme mock_extension.py
step "$BIN --profile operator ext register acme $MOCK_EXT --format json"
$BIN --profile operator ext register acme "$MOCK_EXT" --format json --fields name,version,status,sha256,commands && ok "registered"

echo; echo "=== discovery: the extension's commands and permissions sit next to the core ones (nothing is executed) ==="
step "$BIN commands --resource acme --format table"
$BIN commands --resource acme --format table
step "$BIN schema acme.hello --format json"
$BIN schema acme.hello --format json
step "$BIN schema acme.wipe --format json --fields permission,destructive"
$BIN schema acme.wipe --format json --fields permission,destructive
step "$BIN capabilities --format json --jq '.operations | map(select(.name | startswith(\"acme.\"))) | length'"
$BIN capabilities --format json --jq '.operations | map(select(.name | startswith("acme.")))  | length'
step "$BIN ext list --format json"
$BIN ext list --format json

echo; echo "=== the host enforces the profile before it starts the executable ==="
step "$BIN ext run acme.hello --args '{\"who\":\"stand\"}' --format json   (read: runs under readonly)"
$BIN ext run acme.hello --args '{"who":"stand"}' --format json && ok "read ran"
step "$BIN --profile developer ext run acme.wipe   (a write needs operator)"
expect 4 policy_denied -- $BIN --profile developer ext run acme.wipe
step "$BIN --profile operator ext run acme.wipe --format json"
$BIN --profile operator ext run acme.wipe --format json && ok "operator ran the write"
step "$BIN --profile operator --dry-run ext run acme.wipe --format json   (never started)"
$BIN --profile operator --dry-run ext run acme.wipe --format json
step "$BIN ext run acme.hello --args '{}'   (declared input missing)"
expect 2 invalid_arguments -- $BIN ext run acme.hello --args '{}'
step "$BIN ext run ghost.hello   (nothing unregistered is run)"
expect 2 unknown_extension_command -- $BIN ext run ghost.hello

echo; echo "=== scenario J: no raw token reaches the extension (the caller's environment is full of secrets) ==="
step "REDMINE_API_KEY=k3y AWS_SECRET_ACCESS_KEY=s3cret-value $BIN ext run acme.env --format json   (what the extension saw: env, argv, every message on stdin)"
out="$(REDMINE_API_KEY=k3y AWS_SECRET_ACCESS_KEY=s3cret-value HERDR_REDMINE_API_KEY=k3y $BIN ext run acme.env --format json)"
echo "$out" | python3 -c 'import json,sys; r=json.load(sys.stdin)["data"]["result"]; print(json.dumps({"env_keys": sorted(r["env"]), "argv_len": len(r["argv"]), "messages_received": [json.loads(m)["method"] for m in r["stdin"]]}, indent=1))'
echo "(the host sets only PATH, HERDR_REDMINE_EXTENSION and HERDR_REDMINE_PROTOCOL; CPATH, LIBRARY_PATH, MANPATH, SDKROOT, LC_CTYPE and __CF_USER_TEXT_ENCODING are added by macOS's /usr/bin/python3 shim itself)"
if echo "$out" | grep -q 'k3y\|s3cret-value'; then fail "a secret reached the extension"; else ok "neither the stored API key nor the caller's secrets are in what the extension saw"; fi

echo; echo "=== host-authorized reads: same policy, no credential handed over, writes refused ==="
w="$(nwrites)"
step "$BIN ext run acme.issue --args '{\"id\":1}' --format json --jq '.result.via_host.result.data | {id, subject}'"
$BIN ext run acme.issue --args '{"id":1}' --format json --jq '.result.via_host.result.data | {id, subject}'
step "$BIN --profile full ext run acme.sneaky --format json --jq '.result.attempts | map(.error.code)'   (note add, --profile full, ext list: all refused)"
$BIN --profile full ext run acme.sneaky --format json --jq '.result.attempts | map(.error.code)'
step "$BIN ext run acme.nobroker --format json --jq '.result.attempt.error.code'   (host call without broker_reads in its declaration)"
$BIN ext run acme.nobroker --format json --jq '.result.attempt.error.code'
[ "$(nwrites)" = "$w" ] && ok "the Server saw no write" || fail "a write reached the Server"

echo; echo "=== isolation: the host stays alive and the error is stable (exit 14) ==="
step "$BIN ext run acme.crash";   expect 14 extension_crashed -- $BIN ext run acme.crash
step "$BIN ext run acme.garbage"; expect 14 extension_bad_response -- $BIN ext run acme.garbage
step "$BIN ext run acme.huge";    expect 14 extension_output_too_large -- $BIN ext run acme.huge
step "$BIN ext run acme.fail";    expect 14 extension_error -- $BIN ext run acme.fail
step "$BIN --profile operator ext register slow $MOCK_EXT --timeout-ms 100   (the executable calls itself acme, not slow)"
expect 2 extension_name_mismatch -- $BIN --profile operator ext register slow "$MOCK_EXT" --timeout-ms 100
cp "$MOCK_EXT" "$WORK/tool.py"; chmod 755 "$WORK/tool.py"
step "$BIN --profile operator ext register acme $WORK/tool.py --timeout-ms 1500; $BIN ext run acme.hang   (killed at the deadline)"
$BIN --profile operator ext register acme "$WORK/tool.py" --timeout-ms 1500 --format json --fields name,timeout_ms
expect 14 extension_timeout -- $BIN ext run acme.hang
step "$BIN ext run acme.hello --args '{\"who\":\"still alive\"}' --format json --jq '.result'"
$BIN ext run acme.hello --args '{"who":"still alive"}' --format json --jq '.result'

echo; echo "=== a changed executable is refused until it is registered again ==="
printf '\n# edited after registration\n' >>"$WORK/tool.py"
step "$BIN ext list --format json --jq 'map({name, status})'"
$BIN ext list --format json --jq 'map({name, status})'
step "$BIN ext run acme.hello --args '{\"who\":\"x\"}'"
expect 4 extension_changed -- $BIN ext run acme.hello --args '{"who":"x"}'
step "$BIN commands --resource acme   (hidden from discovery, a warning says why)"
$BIN commands --resource acme --format json --jq 'length'
step "$BIN --profile operator ext register acme $WORK/tool.py   (re-registering approves the new content)"
$BIN --profile operator ext register acme "$WORK/tool.py" --format json --fields name,status
$BIN ext run acme.hello --args '{"who":"approved"}' --format json --jq '.result' && ok "runs again"
step "$BIN --profile operator ext remove acme"
$BIN --profile operator ext remove acme --format json && ok "removed"
stand_end

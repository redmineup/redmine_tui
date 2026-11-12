#!/usr/bin/env bash
# Stand for #46273 P2-3: credentials from the environment and OAuth login/refresh/logout from the CLI. Run: scripts/stand/p2-3.sh
# Everything runs against the mock Redmine (scripts/stand/mock_redmine.py), which now speaks the OAuth endpoints (authorize,
# token with PKCE S256, rotating refresh tokens). The browser step is scripted with curl. NOT verified against a real
# Redmine 6.1 server. Secrets live in a file store inside a throwaway dir (HERDR_REDMINE_SECRET_FILE); the OS keychain is never touched.
. "$(dirname "$0")/lib.sh"
stand_start
LOG="$(mktemp)"            # every byte the commands printed; grepped for secrets at the end
CS=cs3cret                 # the mock's OAuth client secret
J() { python3 -I -c 'import json,sys; d=json.load(sys.stdin); print(json.dumps(d.get("data", d), sort_keys=True))'; }
run() { # run <cmd...>: shows the command, prints stdout/stderr, records them, sets RC
  step "$*"; OUT="$(mktemp)"; ERRF="$(mktemp)"
  "$@" >"$OUT" 2>"$ERRF"; RC=$?
  cat "$OUT"; sed 's/^/stderr: /' "$ERRF"; echo "exit: $RC"; cat "$OUT" "$ERRF" >>"$LOG"
}
has() { grep -q -- "$1" "$OUT" "$ERRF"; }
expect_rc() { [ "$RC" -eq "$1" ] && ok "$2 (exit $1)" || fail "$2 (exit $RC, wanted $1)"; }
expect_has() { has "$1" && ok "$2" || fail "$2 (missing: $1)"; }
free_port() { python3 -I -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])'; }
mock() { curl -s "http://127.0.0.1:$PORT$1"; }
secrets_file_values() { python3 -I -c 'import json,sys; [print(v) for k,v in json.load(open(sys.argv[1])).items() if k.endswith((":tokens"))]' "$HERDR_REDMINE_SECRET_FILE" 2>/dev/null; }

echo; echo "=== 1. API key from the environment, empty secret store"
rm -f "$HERDR_REDMINE_SECRET_FILE"
run "$BIN" auth status --format json
expect_has '"state":"missing"' "no variable, no stored key: credentials missing"
expect_has 'REDMINE_API_KEY_STAND' "the message names the per-Connection variable"
run env REDMINE_API_KEY_STAND=k3y "$BIN" auth status --format json
expect_has '"authenticated":true' "REDMINE_API_KEY_STAND authenticates with an empty store"
expect_has '"source":"env"' "status reports the source (env), not the value"
run env REDMINE_API_KEY_OTHER=k3y REDMINE_API_KEY=k3y "$BIN" auth status --format json
expect_has '"state":"missing"' "another Connection's variable and the unsuffixed one do not apply to 'stand'"
run env REDMINE_API_KEY_STAND=wr0ng-k3 "$BIN" auth status --format json
expect_has '"authenticated":false' "a wrong key in the env is used as is; no silent fallback"
step "env-only Connection: REDMINE_URL + REDMINE_API_KEY (+ REDMINE_ALLOW_HTTP=1 for the plain-http mock); no saved config used"
run env REDMINE_URL="http://127.0.0.1:$PORT" REDMINE_API_KEY=k3y REDMINE_ALLOW_HTTP=1 "$BIN" connection current --format json
expect_has '"name":"env"' "the env-only Connection is the default when REDMINE_URL is set"
run env REDMINE_URL="http://127.0.0.1:$PORT" REDMINE_API_KEY=k3y REDMINE_ALLOW_HTTP=1 "$BIN" user me --format json
expect_has '"login":"mock"' "it reads the Server"
run env REDMINE_URL="http://127.0.0.1:$PORT" REDMINE_API_KEY=k3y "$BIN" user me
expect_has 'HTTPS required' "plain http without REDMINE_ALLOW_HTTP=1 is refused"

echo; echo "=== 2. OAuth against the mock: login (headless), status, use"
CBPORT="$(free_port)"
printf '[[connection]]\nname = "oauth"\nurl = "http://127.0.0.1:%s"\nauth = "oauth"\nclient_id = "cid"\nscopes = "view_issues"\nport = %s\nallow_http = true\n' "$PORT" "$CBPORT" >>"$HERDR_PLUGIN_CONFIG_DIR/config.toml"
export REDMINE_OAUTH_CLIENT_SECRET_OAUTH="$CS"
run "$BIN" --connection oauth auth status --format json
expect_has '"state":"missing"' "before login: no tokens"
step "$BIN --profile operator --connection oauth auth login --no-browser --format json   (browser step scripted with curl)"
OUT="$(mktemp)"; ERRF="$(mktemp)"
"$BIN" --profile operator --connection oauth auth login --no-browser --format json >"$OUT" 2>"$ERRF" &
LP=$!
URL=""; for _ in $(seq 50); do URL="$(sed -n 's/^Authorize at: //p' "$ERRF")"; [ -n "$URL" ] && break; sleep 0.1; done
echo "printed on stderr: Authorize at: ${URL%%\?*}?..."
REDIR="$(curl -s -o /dev/null -w '%{redirect_url}' "$URL")"
echo "server redirects the browser to: ${REDIR%%\?*}?code=...&state=..."
for _ in $(seq 20); do curl -s -o /dev/null "$REDIR" && break; sleep 0.1; done
wait "$LP"; RC=$?
cat "$OUT"; sed 's/^/stderr: /' "$ERRF"; echo "exit: $RC"; cat "$OUT" "$ERRF" >>"$LOG"
expect_rc 0 "login"
expect_has '"logged_in":true' "result says logged in"
expect_has '"stored":"keyring"' "tokens stored (keyring / the secret store), none printed"
run "$BIN" --connection oauth auth status --format json
expect_has '"authenticated":true' "status: authenticated via OAuth"
expect_has '"refreshable":true' "status: refreshable"
expect_has '"expires_at"' "status: expiry shown"
run "$BIN" --connection oauth user me --format json
expect_has '"login":"mock"' "user me with the bearer token"

echo; echo "=== 3. refresh on 401 (access token expired), headless, persisted"
BEFORE="$(secrets_file_values)"
mock /__oauth/expire >/dev/null
run "$BIN" --connection oauth user me --format json
expect_has '"login":"mock"' "401 -> refresh -> retry succeeded"
echo "grants the Server saw: $(mock /__oauth | J)"
[ "$(secrets_file_values)" != "$BEFORE" ] && ok "refreshed tokens replaced the stored ones" || fail "stored tokens unchanged"

echo; echo "=== 4. refresh refused by the Server"
mock /__oauth/expire >/dev/null; mock "/__oauth/fail_refresh?on=1" >/dev/null
KEPT="$(secrets_file_values)"
run "$BIN" --connection oauth user me --format json
expect_rc 3 "refresh failure is auth_failed"
expect_has "auth login" "the message says to log in again"
[ "$(secrets_file_values)" = "$KEPT" ] && ok "stored tokens kept untouched" || fail "tokens changed on failure"
run "$BIN" --connection oauth auth status --format json
expect_has '"authenticated":false' "status reports it instead of failing"
mock "/__oauth/fail_refresh?on=0" >/dev/null

echo; echo "=== 5. tokens from the environment: refreshed in memory, never persisted"
TOK="$(secrets_file_values)"
run "$BIN" --profile operator --connection oauth auth logout --format json
expect_has '"logged_out":true' "logout removed the stored tokens"
mock /__oauth/expire >/dev/null
export REDMINE_OAUTH_TOKENS_OAUTH="$TOK"   # exported, not written on a command line: tokens never go in argv
run "$BIN" --connection oauth user me --format json
expect_has '"login":"mock"' "env tokens refreshed on 401"
expect_has 'REDMINE_OAUTH_TOKENS_OAUTH' "stderr says the env tokens were refreshed in memory only (names the variable)"
[ -z "$(secrets_file_values)" ] && ok "nothing was written to the store" || fail "env tokens were persisted"
run "$BIN" --profile operator --connection oauth auth logout --format json
expect_has '"env_tokens_set":"REDMINE_OAUTH_TOKENS_OAUTH"' "logout cannot remove env tokens and says so"
unset REDMINE_OAUTH_TOKENS_OAUTH

echo; echo "=== 6. denied under readonly (default profile), before any request or listener"
GR="$(mock /__oauth | J)"
run "$BIN" --connection oauth auth login --no-browser
expect_rc 4 "default profile (readonly): login denied"
expect_has policy_denied "policy_denied"
run "$BIN" --profile readonly --connection oauth auth logout
expect_rc 4 "readonly: logout denied"
run env HERDR_REDMINE_PROFILE=readonly "$BIN" --connection oauth auth login --no-browser
expect_rc 4 "HERDR_REDMINE_PROFILE=readonly: login denied"
[ "$(mock /__oauth | J)" = "$GR" ] && ok "the Server saw no OAuth request from the denied commands" || fail "a denied command reached the Server"
run "$BIN" --connection oauth auth status --format json
expect_rc 0 "auth status stays available to readonly"

echo; echo "=== 7. Redmine < 6.1 (no /oauth routes) and an API-key Connection"
M2LOG="$(mktemp)"; MOCK_NO_OAUTH=1 python3 -I "$STAND_DIR/mock_redmine.py" >"$M2LOG" & M2=$!
for _ in $(seq 50); do P2="$(sed -n 's/^PORT=//p' "$M2LOG")"; [ -n "$P2" ] && break; sleep 0.1; done
printf '[[connection]]\nname = "old"\nurl = "http://127.0.0.1:%s"\nauth = "oauth"\nclient_id = "cid"\nport = %s\nallow_http = true\n' "$P2" "$(free_port)" >>"$HERDR_PLUGIN_CONFIG_DIR/config.toml"
run env REDMINE_OAUTH_CLIENT_SECRET_OLD="$CS" "$BIN" --profile operator --connection old auth login --no-browser
kill "$M2" 2>/dev/null
expect_rc 10 "oauth_unsupported"
expect_has oauth_unsupported "error code oauth_unsupported"
expect_has 'API key' "the message points to the API key"
run "$BIN" --profile operator --connection stand auth login --no-browser
expect_has not_oauth "an API-key Connection has nothing to log in to"

echo; echo "=== 8. no secret in any output above"
SECRETS="$CS wr0ng-k3"; for t in "$TOK" "$KEPT" "$BEFORE"; do
  for v in $(printf '%s' "$t" | python3 -I -c 'import json,sys; d=json.loads(sys.stdin.read() or "{}"); print(d.get("access",""), d.get("refresh",""))' 2>/dev/null); do SECRETS="$SECRETS $v"; done
done
LEAK=0; for sct in $SECRETS; do grep -q -- "$sct" "$LOG" && { echo "LEAK: a secret value appears in the output"; LEAK=1; }; done
grep -q 'k3y' "$LOG" && { echo "LEAK: the API key appears in the output"; LEAK=1; }
[ $LEAK -eq 0 ] && ok "client secret, API key and token values never appeared in stdout/stderr" || fail "secret leaked"

stand_end

#!/usr/bin/env bash
# Stand for #46243 P1-2: wiki pages and attachments. Run: scripts/stand/p1-2.sh
# Prints the real output of wiki list/get/update (version conflict, create, overwrite), delete, attachment download
# (hostile filename, overwrite refusal, redirect to another host, short transfer), upload-then-associate (the token
# step and the association are separate outcomes) against the mock Redmine. Hands-on: scripts/stand/shell.sh.
. "$(dirname "$0")/lib.sh"
stand_start
ERR="$(mktemp)"
WORK="$(mktemp -d)"
DEV="$BIN --profile developer"
OPS="$BIN --profile operator"
nwrites() { curl -s "http://127.0.0.1:$PORT/__log" | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["writes"]))'; }
lastwrite() { curl -s "http://127.0.0.1:$PORT/__bodies" | python3 -c 'import json,sys; w=json.load(sys.stdin)["writes"][-1]; print(w[0], w[1], json.dumps(w[2], sort_keys=True))'; }
expect() { local rc="$1" code="$2"; shift 3; local out; out="$("$@" 2>"$ERR")"; local got=$?; cat "$ERR"
  if [ "$got" -eq "$rc" ] && [ -z "$out" ] && python3 -c 'import json,sys; assert json.load(open(sys.argv[1]))["error"]["code"]==sys.argv[2]' "$ERR" "$code"; then ok "exit $rc, code $code"; else fail "expected exit $rc/$code, got $got"; fi; }
check() { local a="$1"; shift 2; local out; out="$("$@")"; echo "$out"
  if echo "$out" | python3 -c 'import json,sys; j=json.load(sys.stdin); d=j["data"]; assert '"$a" 2>/dev/null; then ok "$a"; else fail "$a"; fi; }
lastis() { local got; got="$(lastwrite)"; echo "sent: $got"; if [ "$got" = "$1" ]; then ok "request is exactly what was supplied"; else fail "wanted: $1"; fi; }
errfield() { python3 -c 'import json,sys; e=json.load(open(sys.argv[1]))["error"]; print(eval(sys.argv[2]))' "$ERR" "$1"; }

echo "=== wiki: reads (raw source, no conversion) ==="
step "$BIN wiki list --project alpha --format compact"
$BIN wiki list --project alpha --format compact
step "$BIN wiki get Home --project alpha --format json    (CRLF, a tab and an ESC byte must survive as stored)"
check 'd["version"]==3 and d["text"]=="h1. Home\r\n\r\n* *bold* item\r\n\ttabbed line\r\n{{toc}}\r\nbad \x1b[31mred" and d["untrusted"]==["text","comments"]' -- $BIN wiki get Home --project alpha --format json
step "$BIN wiki get Home --project alpha --version 1 --fields version,text"
check 'd=={"version":1,"text":"h1. Home\r\n\r\nFirst draft"}' -- $BIN wiki get Home --project alpha --version 1 --fields version,text --format json
step "a title cannot escape the URL path"
expect 5 not_found -- $BIN wiki get '../../etc/passwd' --project alpha
curl -s "http://127.0.0.1:$PORT/__raw" | python3 -c 'import json,sys; print("mock saw:", [g[0] for g in json.load(sys.stdin)["gets"] if "etc" in g[0]][-1])'
expect 2 invalid_title -- $BIN wiki get .. --project alpha

echo; echo "=== wiki: guarded writes ==="
printf 'h1. Home\r\n\r\n* edited by the stand\r\n' >"$WORK/home.txt"
n="$(nwrites)"
step "$DEV wiki update Home --project alpha --file home.txt --version 3   (developer: expect policy_denied, no request)"
expect 4 policy_denied -- $DEV wiki update Home --project alpha --file "$WORK/home.txt" --version 3
[ "$(nwrites)" = "$n" ] && ok "nothing sent" || fail "a write was sent"
step "$OPS wiki update Home --project alpha --file home.txt   (no guard: refused before any request)"
expect 2 guard_required -- $OPS wiki update Home --project alpha --file "$WORK/home.txt"
[ "$(nwrites)" = "$n" ] && ok "nothing sent" || fail "a write was sent"
step "$OPS wiki update Home --project alpha --file home.txt --version 3 --comments 'stand edit'"
check 'd=={"title":"Home","mode":"version","created":False,"version":4,"changed":["text","comments"],"verified":True}' -- $OPS wiki update Home --project alpha --file "$WORK/home.txt" --version 3 --comments 'stand edit' --format json
lastis 'PUT /projects/alpha/wiki/Home.json {"wiki_page": {"comments": "stand edit", "text": "h1. Home\r\n\r\n* edited by the stand\r\n", "version": 3}}'
step "a second writer still holding version 3: conflict (exit 7), the first edit survives"
w="$(nwrites)"
expect 7 conflict -- $OPS wiki update Home --project alpha --text 'lost update' --version 3
echo "details.current_version = $(errfield 'e["details"]["current_version"]')"
[ "$(errfield 'e["details"]["current_version"]')" = "4" ] && ok "conflict names the current version" || fail "no current_version"
[ $(( $(nwrites) - w )) -eq 1 ] && ok "one attempt, no retry" || fail "retried"
check '"edited by the stand" in d["text"]' -- $BIN wiki get Home --project alpha --format json
step "--create on an existing page is refused without writing; on a new page it works"
w="$(nwrites)"
expect 7 page_exists -- $OPS wiki update Home --project alpha --text x --create
[ "$(nwrites)" = "$w" ] && ok "nothing sent" || fail "a write was sent"
check 'd["created"] is True and d["verified"] is True and d["version"]==1' -- $OPS wiki update Fresh --project alpha --text 'h1. Fresh' --create --format json
step "--overwrite is explicit and labelled"
check 'd["mode"]=="overwrite" and d["version"]==2' -- $OPS wiki update Fresh --project alpha --text 'h1. Fresh again' --overwrite --format json
step "Server refusal (protected page) keeps its status; timeout is ambiguous and sent once"
expect 4 server_denied -- $OPS wiki update Protected --project alpha --text x --overwrite
p0="$(curl -s "http://127.0.0.1:$PORT/__log" | python3 -c 'import json,sys; print(len([w for w in json.load(sys.stdin)["writes"] if w[0]=="PUT"]))')"
expect 9 ambiguous_write -- $OPS wiki update Fresh --project alpha --text x --version 2 --comments TIMEOUT
p1="$(curl -s "http://127.0.0.1:$PORT/__log" | python3 -c 'import json,sys; print(len([w for w in json.load(sys.stdin)["writes"] if w[0]=="PUT"]))')"
[ $((p1 - p0)) -eq 1 ] && ok "sent once, not retried" || fail "retried"
step "dry-run"
w="$(nwrites)"
check 'd["dry_run"] is True and d["would_send"]["body"]=={"wiki_page":{"text":"t","version":4}}' -- $OPS --dry-run wiki update Home --project alpha --text t --version 4 --format json
[ "$(nwrites)" = "$w" ] && ok "dry-run sent nothing" || fail "dry-run wrote"
step "delete: developer denied, operator verified; the child page becomes top-level"
expect 4 policy_denied -- $DEV wiki delete Home --project alpha
check 'd=={"title":"Home","verified":True}' -- $OPS wiki delete Home --project alpha --format json
check 'd=={"title":"Setup","parent":{"title":None}}' -- $BIN wiki get Setup --project alpha --fields title,parent.title --format json

echo; echo "=== attachments: metadata and a safe download ==="
mkdir "$WORK/dl"
step "$BIN attachment get 32 --format json    (the Server's filename is attacker-controlled text)"
check 'd["filename"]=="../../evil.sh" and d["untrusted"]==["filename","description"]' -- $BIN attachment get 32 --format json
step "$BIN attachment download 32 --dir \$WORK/dl"
check 'd["filename"]=="evil.sh" and d["sanitized"] is True and d["size_matches"] is True and d["path"].endswith("/dl/evil.sh")' -- $BIN attachment download 32 --dir "$WORK/dl" --format json
ls -la "$WORK/dl"
[ -f "$WORK/dl/evil.sh" ] && [ ! -e "$WORK/evil.sh" ] && [ ! -e "$(dirname "$WORK")/evil.sh" ] && ok "written inside the directory only (not two levels up)" || fail "path escaped"
step "again: never overwrites (path-safety refusal)"
expect 2 file_exists -- $BIN attachment download 32 --dir "$WORK/dl"
[ "$(cat "$WORK/dl/evil.sh")" = "$(printf '#!/bin/sh\necho pwned')" ] && ok "existing file untouched" || fail "file changed"
step "missing directory, short transfer (Server says 500 bytes, sends 11)"
expect 2 invalid_dir -- $BIN attachment download 31 --dir "$WORK/nope"
expect 8 download_incomplete -- $BIN attachment download 35 --dir "$WORK/dl"
[ ! -e "$WORK/dl/short.bin" ] && ok "partial file removed" || fail "partial file left"
step "attachment 33 redirects to another host: refused, credentials not sent"
expect 8 redirect_refused -- $BIN attachment download 33 --dir "$WORK/dl"
[ ! -e "$WORK/dl/elsewhere.bin" ] && ok "nothing saved" || fail "file saved"
step "attachment 34 redirects within the Server's own origin: followed"
check 'd["bytes"]==120 and d["size_matches"] is True' -- $BIN attachment download 34 --dir "$WORK/dl" --format json

echo; echo "=== attachments: upload token, then association ==="
printf 'hello from the stand\n' >"$WORK/note.txt"
n="$(nwrites)"
step "$DEV attachment upload note.txt --issue 2   (developer: expect policy_denied)"
expect 4 policy_denied -- $DEV attachment upload "$WORK/note.txt" --issue 2
[ "$(nwrites)" = "$n" ] && ok "nothing sent" || fail "a write was sent"
expect 2 invalid_file -- $OPS attachment upload "$WORK/missing.txt"
step "$OPS attachment upload note.txt    (token step only: uploaded=true, associated=false)"
out="$($OPS attachment upload "$WORK/note.txt" --format json)"; echo "$out"
TOKEN="$(echo "$out" | python3 -c 'import json,sys; print(json.load(sys.stdin)["data"]["token"])')"
echo "$out" | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; assert d["uploaded"] is True and d["associated"] is False and d["size"]==21' && ok "uploaded, not associated" || fail "wrong upload result"
check 'len(d["attachments"])==1' -- $BIN issue get 2 --section attachments --format json
step "$OPS attachment attach 2 --token <token> --description 'from stand'"
check 'd["associated"] is True and d["verified"] is True and d["attachment"]["filename"]=="note.txt"' -- $OPS attachment attach 2 --token "$TOKEN" --description 'from stand' --format json
check 'len(d["attachments"])==2' -- $BIN issue get 2 --section attachments --format json
step "the same (now consumed) token on another issue: the Server answers 204 but skips it; the reload catches it"
expect 12 not_associated -- $OPS attachment attach 1 --token "$TOKEN"
echo "details.uploaded = $(errfield 'e["details"]["uploaded"]')"
step "$OPS attachment upload note.txt --issue 1 --name renamed.txt   (both steps in one command)"
check 'd["uploaded"] is True and d["associated"] is True and d["attachment"]["filename"]=="renamed.txt"' -- $OPS attachment upload "$WORK/note.txt" --issue 1 --name renamed.txt --format json
step "bogus token on a real issue: uploaded=true is still reported in the error"
out="$($OPS attachment attach 1 --token 999.deadbeef 2>&1 >/dev/null)"; echo "$out"
echo "$out" | python3 -c 'import json,sys; e=json.load(sys.stdin)["error"]; assert e["code"]=="not_associated" and e["details"]["uploaded"] is True' && ok "not_associated with uploaded=true" || fail "wrong error"
step "Server limit (1 MiB in the mock) shows the Server's reason; a timeout is ambiguous and never retried"
head -c 1048577 /dev/zero >"$WORK/big.bin"
out="$($OPS attachment upload "$WORK/big.bin" 2>&1 >/dev/null)"; echo "$out"
echo "$out" | python3 -c 'import json,sys; e=json.load(sys.stdin)["error"]; assert e["code"]=="rejected_by_server" and "too large" in e["message"]' && ok "reason shown" || fail "reason hidden"
printf x >"$WORK/TIMEOUT"
posts() { curl -s "http://127.0.0.1:$PORT/__log" | python3 -c 'import json,sys; print(len([w for w in json.load(sys.stdin)["writes"] if w[0]=="POST" and w[1].startswith("/uploads")]))'; }
p0="$(posts)"
expect 9 ambiguous_write -- $OPS attachment upload "$WORK/TIMEOUT" --issue 1
[ $(( $(posts) - p0 )) -eq 1 ] && ok "uploaded once, not retried" || fail "retried"
step "delete: developer denied, operator verified"
expect 4 policy_denied -- $DEV attachment delete 31
check 'd=={"id":31,"verified":True}' -- $OPS attachment delete 31 --format json
expect 5 not_found -- $BIN attachment get 31

echo; echo "=== discovery ==="
check 'd["permission"]=="wiki.write" and any(i["name"]=="version" for i in d["inputs"])' -- $BIN schema wiki.update --format json
check 'd["permission"]=="attachments.read"' -- $BIN schema attachment.download --format json
check 'd["permission"]=="attachments.write" and d["destructive"] is True' -- $BIN schema attachment.delete --format json
rm -rf "$WORK"
stand_end

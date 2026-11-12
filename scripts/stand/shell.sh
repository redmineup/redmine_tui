#!/usr/bin/env bash
# Interactive shell against the mock Redmine: `redmine ...` works as the real CLI (debug build), cleaned up on exit.
# Run: scripts/stand/shell.sh        (then try: redmine issue list --assignee @me --limit 5 --format compact)
. "$(dirname "$0")/lib.sh"
stand_start
BINDIR="$(mktemp -d)"
printf '#!/bin/sh\nexec "%s" "$@"\n' "$BIN" >"$BINDIR/redmine"
chmod +x "$BINDIR/redmine"
trap 'stand_stop; rm -rf "$BINDIR"' EXIT
export PATH="$BINDIR:$PATH"
export HERDR_REDMINE_PROFILE="${HERDR_REDMINE_PROFILE:-readonly}"
export PS1='(redmine-stand) \w $ '
cat <<EOF

Mock Redmine is running on 127.0.0.1:$PORT (connection "stand", API key in a file store (HERDR_REDMINE_SECRET_FILE), profile $HERDR_REDMINE_PROFILE).
Try:
  redmine commands --resource issue
  redmine issue list --project Alpha --status open --assignee @me --fields id,subject,status --format compact
  redmine issue get 4 --section notes --last 5
  redmine search all printer
Writes (default profile is readonly; pick one per call or export HERDR_REDMINE_PROFILE=developer):
  redmine --profile developer issue update 1 --status Resolved --assignee @me
  redmine --profile developer issue create --project alpha --subject "Try it" --tracker Feature
  redmine --profile developer issue note add 4 "hello" --private
  redmine --profile developer issue relation add 1 --target 2 --type blocks
  redmine --profile developer --dry-run issue update 1 --subject Preview
  redmine --profile developer issue delete 1      (denied: needs operator)
Exit the shell (ctrl-d) to stop the mock and remove the stand credentials.
EOF
"${SHELL:-/bin/bash}" -i

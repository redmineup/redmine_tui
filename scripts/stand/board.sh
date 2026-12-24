#!/usr/bin/env bash
# The TUI against the mock Redmine with a filled sprint, to try the Board by hand. Nothing leaves this machine; moves are
# kept only while it runs. Run: scripts/stand/board.sh
# Then: P -> alpha, S -> Sprint 11, B -> Board.
export MOCK_BOARD=1
. "$(dirname "$0")/lib.sh"
stand_start
"$BIN" --profile operator ext register agile "$ROOT/extensions/agile/agile" >/dev/null || exit 1
env -u HERDR_PANE_ID -u HERDR_WORKSPACE_ID "$BIN"

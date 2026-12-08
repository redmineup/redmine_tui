#!/bin/bash
# Signs bin/redmine_tui with the local self-signed identity so the macOS keychain "Always Allow" survives rebuilds.
set -e
cd "$(dirname "$0")/.."
codesign --force --sign "redmine-tui-local-signing" --identifier bkv.redmine.redmine_tui bin/redmine_tui
codesign -dr - bin/redmine_tui 2>&1 | grep designated

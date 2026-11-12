#!/usr/bin/env bash
# rustfmt --check for the CLI files only. The pre-CLI TUI files (agent, app, auth, cfg, rich, select, store, tree, ui)
# are deliberately not reformatted so the TUI diff stays minimal; context.rs, main.rs and rm.rs are mixed old/new and
# also left out. Every other src file and tests/ is new with the CLI and must be rustfmt-clean.
set -eu
cd "$(dirname "${BASH_SOURCE[0]}")/.."
OLD=" agent app auth cfg context main rich rm select store tree ui "
files=()
for f in src/*.rs tests/*.rs; do
  n="$(basename "$f" .rs)"
  case "$f" in src/*) case "$OLD" in *" $n "*) continue ;; esac ;; esac
  files+=("$f")
done
rustfmt --check --edition 2024 "${files[@]}"

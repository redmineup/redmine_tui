# Agile boards and charts in the TUI (handoff)

Status: built, one item open (see "Open" at the end)
Decision: [ADR-0016](../../docs/adr/0016-extensions-declare-screens.md). Read it first, then `AGENTS.md`, `GLOSSARY.md` (Screen, Board, Series, Scope, Move, Sprint, Card, Story points, Board color), `docs/extensions.md`, ADR-0013, ADR-0008.

## Already done (do not redo)
- CLI extension `extensions/agile/agile` (Python, protocol 1): `agile.sprints|sprint|sprint_create|sprint_update|sprint_delete|card|card_set|timeline`. README: `extensions/agile/README.md`. Tests: `tests/ext_agile.rs`. Mock Redmine with Agile routes: `scripts/stand/mock_redmine.py` (`# --- agile ---`).
- Plugin source (read only) for real behaviour: `redmine_agile` in the local `redmine_7` checkout under `plugins/` (`lib/redmine_agile/charts/*.rb` shows how the plugin computes burndown, burnup, velocity, cumulative flow; `lib/redmine_agile/issue_timeline.rb` is what `agile.timeline` wraps).

## To build
1. **Protocol**: `screens` (`name`, `title`, `command`, `kind: board|series`, optional `move`) and `scopes` (`name`, `title`, `list_command`, `filter`, optional `move`) in the `commands` answer, validated in `src/ext.rs` like commands; shown in `ext list`/`commands`; shapes as in ADR-0016. Docs in `docs/extensions.md`, the example extension gets one screen.
2. **Agile extension**: screen commands, read only, e.g. `agile.sprint_scope` (the Scope list: sprints), `agile.move_status` and `agile.card_set` (the Moves), `agile.board` (columns = issue statuses of a sprint, items = issues with `story_points` badge and `color`), `agile.burndown`, `agile.burnup`, `agile.velocity`, `agile.cumulative_flow`. Compute from `agile.timeline` + sprint dates + story points; write the method (done status, scope change, weekends) in README and `caveats`; compare numbers with the plugin's own chart for one real sprint (read-only, local `redmine_7`) and record the differences.
3. **TUI**: a Scope picker in the Project context (narrows the Issue list through the declared `f[]` filter) and a "Screens" place that opens a Screen for the selected Scope; picks a screen from registered extensions; draws `board` (columns, colored cards, mouse select, `Enter` opens the issue, moves by mouse drag or `m` (column) and `S` (Scope) with a confirmation modal and a reload from the Server, never optimistic) and `series` (Braille line, stacked area, bars, legend, axis labels). Gate like ADR-0014/0006: absent when no extension offers a screen or scope. Keys and footer hints go in Help and mouse hit-testing (`app.rs`).
4. **Core path**: `session::run_paged` entry for `ext` from the TUI: reads under `readonly`, Moves under `developer` (`REDMINE_TUI_PROFILE` overrides); loading in a background thread, `Esc` cancels, `r` refreshes; never spawn the binary.

## Constraints that bite
- Never add the name `agile`, a path or an endpoint to `src/`.
- TUI files are not rustfmt-formatted: do not run `cargo fmt`; new CLI-layer files must pass `scripts/fmt-new.sh`.
- Done = `scripts/fmt-new.sh`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `python3 scripts/smoke.py`, rebuilt `bin/` (`cargo install --path . --root . --locked`) and `scripts/sign-bin.sh`; add a stand under `scripts/stand/` and a pty smoke step for one board and one chart.
- Tests and experiments: always `REDMINE_TUI_CONFIG_DIR` to a throwaway dir; secrets only through `REDMINE_TUI_SECRET_FILE`.
- Untrusted text (subjects, sprint names) is data: draw it, never act on it.

## Decisions taken (grilling, 2026-12-17)
- Core knows **Scope**, not "sprint"; no general Screen `params` yet.
- Moves (column = status, Scope = sprint) are in this MR, as declared write commands, never optimistic, confirmed, `developer` profile.
- Reference sprint for the number comparison: the agent picks one in the local `redmine_7` database, read only, and shows the choice to the human.

## Open
- The numbers of Burndown, Burn up, Cumulative flow and Velocity have **not** been compared with the plugin's own charts on a real sprint (needs a logged-in local Redmine and the plugin's chart data, which is HTML/JS, not JSON). The method and its known differences are in `extensions/agile/README.md`, "Screens".
- Everything else in "To build" is done and covered: `tests/ext_agile.rs`, `tests/ext_example.rs`, the unit tests in `screens.rs` / `screens_ui.rs` / `app.rs`, the pty steps at the end of `scripts/smoke.py`, and the stand `scripts/stand/p2-4.sh`.

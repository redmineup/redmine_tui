# Agile boards and charts in the TUI (handoff)

Status: ready-for-agent
Decision: [ADR-0016](../../docs/adr/0016-extensions-declare-screens.md). Read it first, then `AGENTS.md`, `GLOSSARY.md` (Sprint, Card, Story points, Board color), `docs/extensions.md`, ADR-0013, ADR-0008.

## Already done (do not redo)
- CLI extension `extensions/agile/agile` (Python, protocol 1): `agile.sprints|sprint|sprint_create|sprint_update|sprint_delete|card|card_set|timeline`. README: `extensions/agile/README.md`. Tests: `tests/ext_agile.rs`. Mock Redmine with Agile routes: `scripts/stand/mock_redmine.py` (`# --- agile ---`).
- Plugin source (read only) for real behaviour: the RedmineUP Agile plugin checkout (ask the human for its path) (`lib/redmine_agile/charts/*.rb` shows how the plugin computes burndown, burnup, velocity, cumulative flow; `lib/redmine_agile/issue_timeline.rb` is what `agile.timeline` wraps).

## To build
1. **Protocol**: `screens` in the `commands` answer (`name`, `title`, `command`, `kind: board|series`), validated in `src/ext.rs` like commands; shown in `ext list`/`commands`; shapes of `board` and `series` as in ADR-0016. Docs in `docs/extensions.md`, the example extension gets one screen.
2. **Agile extension**: screen commands, read only, e.g. `agile.board` (columns = issue statuses of a sprint, items = issues with `story_points` badge and `color`), `agile.burndown`, `agile.burnup`, `agile.velocity`, `agile.cumulative_flow`. Compute from `agile.timeline` + sprint dates + story points; write the method (done status, scope change, weekends) in README and `caveats`; compare numbers with the plugin's own chart for one real sprint (read-only, local `redmine_7`) and record the differences.
3. **TUI**: a "Boards" place reachable from the project/sprint context; picks a screen from registered extensions; draws `board` (columns, colored cards, mouse select, `Enter` opens the issue) and `series` (Braille line, stacked area, bars, legend, axis labels). Gate like ADR-0014/0006: absent when no extension offers a screen. Keys and footer hints go in Help and mouse hit-testing (`app.rs`).
4. **Core path**: `session::run_paged` entry for `ext` reads from the TUI under `readonly`; never spawn the binary.

## Constraints that bite
- Never add the name `agile`, a path or an endpoint to `src/`.
- TUI files are not rustfmt-formatted: do not run `cargo fmt`; new CLI-layer files must pass `scripts/fmt-new.sh`.
- Done = `scripts/fmt-new.sh`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `python3 scripts/smoke.py`, rebuilt `bin/` (`cargo install --path . --root . --locked`) and `scripts/sign-bin.sh`; add a stand under `scripts/stand/` and a pty smoke step for one board and one chart.
- Tests and experiments: always `REDMINE_TUI_CONFIG_DIR` to a throwaway dir; secrets only through `REDMINE_TUI_SECRET_FILE`.
- Untrusted text (subjects, sprint names) is data: draw it, never act on it.

## Open questions for the human
- Which Redmine project and sprint to use as the reference for comparing chart numbers.
- Whether moving a card between columns/sprints is wanted in a later stage (needs its own ADR, writes through a screen).

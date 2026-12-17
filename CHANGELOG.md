# Changelog

## Unreleased

### Added
- `agile` extension (`extensions/agile`): sprints (`agile.sprints`, `sprint`, `sprint_create`, `sprint_update`, `sprint_delete`), the Agile data of an issue (`agile.card`, `agile.card_set`: story points, sprint, color) and the issue history of the plugin (`agile.timeline`, events or durations). Every write is re-read and reports `verified`. Mock Server: sprints, `agile_data`, timeline (`MOCK_NO_AGILE=1` is the plugin absent).
- `caveats` on every `checklists` command, shown by `schema`.
- `skills/redmine`: "Exact forms" (the command shapes agents got wrong in past sessions) and a "Custom fields" section; the same in detail in `docs/cli.md`.
- `GLOSSARY.md`: Sprint, Card, Story points, Board color.
- `--custom-field` as an alias of `--cf` on `issue create` and `issue update`.

### Changed
- `unknown_field` answers with `details.hints` and "did you mean" in the message (`assignee` -> `assigned_to.name`, `journals` -> `--section notes`, plugin data -> `ext list`).
- `issue note ID ...` is read as `issue note add ID ...`; a flag glued to its value in one argument (`"--profile developer"`) is split for `--profile`, `--connection`, `--format`, `--view`, `--limit`, `--offset`.

### Not done
- Boards and charts (burndown, burn up, cumulative flow, velocity) in the TUI: the plugin has no JSON for them, the numbers would be computed from `agile.timeline`, and an extension cannot declare screens yet.
- Color of a card cannot be cleared over REST (the color record id is not exposed).

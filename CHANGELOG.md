# Changelog

## Unreleased

### Added
- OAuth scopes are found out at login instead of typed (ADR-0017): automatic where the Server narrows the request, else a choice between the application page and a pasted list (`auth login --app-page`, `--scopes`). Granted scopes are shown in Connections and `auth status`.
- Login with a pasted code (`urn:ietf:wg:oauth:2.0:oob`) for any OAuth Connection: `o` in Connections, `auth login --oob`. When the Server wants a client secret, the login says so and the TUI asks for it.
- `connection add`: save an OAuth Connection and log in without the TUI.
- `agile` extension (`extensions/agile`): sprints (`agile.sprints`, `sprint`, `sprint_create`, `sprint_update`, `sprint_delete`), the Agile data of an issue (`agile.card`, `agile.card_set`: story points, sprint, color) and the issue history of the plugin (`agile.timeline`, events or durations). Every write is re-read and reports `verified`. Mock Server: sprints, `agile_data`, timeline (`MOCK_NO_AGILE=1` is the plugin absent).
- `caveats` on every `checklists` command, shown by `schema`.
- `skills/redmine`: "Exact forms" (the command shapes agents got wrong in past sessions) and a "Custom fields" section; the same in detail in `docs/cli.md`.
- `GLOSSARY.md`: Sprint, Card, Story points, Board color.
- `--custom-field` as an alias of `--cf` on `issue create` and `issue update`.

### Changed
- TUI colors are Herdr's and herdr-reviewr's default theme (Catppuccin Mocha) in true color instead of the terminal's 16 colors.
- Help (`?`) is laid out as Herdr's: sections, one key per line, `/` filters, it scrolls; Esc, Enter, `q` or `?` closes it (no longer any key).
- The bottom bar shows only the keys that can do something now: no `S scope` without a project, no `d download` without attachments, no `b back` without a trail, and so on. On the Agents section it shows what `f` `l` `p` `d` do there.
- Every modal has the frame of Help: one width, centered, an Esc button, key hints at the bottom, a scrollbar. The note editor scrolls (arrows, PgUp/PgDn, wheel); a long note used to run off the screen.
- macOS: secrets are kept in the keychain through `/usr/bin/security`, as `gh` and `glab` do, so a rebuilt binary keeps its login (ADR-0018). `secrets = "file"` in `config.toml` keeps them in a 0600 file instead.
- The New connection form asks only for what the chosen auth needs; scopes and port are under Ctrl+A. A login in the TUI no longer insists on a client secret. A busy default redirect port is replaced by a free one. The browser page says "logged in" only after the token was received.
- `unknown_field` answers with `details.hints` and "did you mean" in the message (`assignee` -> `assigned_to.name`, `journals` -> `--section notes`, plugin data -> `ext list`).
- `issue note ID ...` is read as `issue note add ID ...`; a flag glued to its value in one argument (`"--profile developer"`) is split for `--profile`, `--connection`, `--format`, `--view`, `--limit`, `--offset`.

### Not done
- Boards and charts (burndown, burn up, cumulative flow, velocity) in the TUI: the plugin has no JSON for them, the numbers would be computed from `agile.timeline`, and an extension cannot declare screens yet.
- Color of a card cannot be cleared over REST (the color record id is not exposed).

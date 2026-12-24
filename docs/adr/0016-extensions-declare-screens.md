# Extensions declare screens; the TUI draws them

Status: accepted (built: protocol in `ext.rs`, `screens.rs`, `screens_ui.rs`, the `agile` and `example` extensions). Follows [ADR-0013](./0013-extension-protocol.md).

## Context

The `agile` extension gives agents sprints, story points, color and issue history. A person wants the same in the TUI: an Agile board, and charts (burndown, burn up, velocity, cumulative flow). Two rules stand in the way: the core knows no extension by name (ADR-0013), and the TUI does not use the CLI operation layer or `ext` yet.

The Agile plugin has no JSON for boards or charts (they are rendered on its pages), so every number has to be computed from what REST gives: sprints, `agile.card` and `agile.timeline`.

## Decision

1. **The extension declares screens, the core draws them.** In its `commands` answer an extension may add `screens`: each has a `name`, a `title`, a `command` (a read command of the same extension that returns the data, called with `{project, scope}`: the Project id as a string and the selected Scope value, empty when the extension declares no Scope), a `kind`, and optionally `move` (see 4). The core never learns the word "agile".
2. **Two kinds only, both generic.**
   - `board`: `{title, subtitle?, columns: [{title, value, collapsed?, items: [{id, title, badge?, color?, kind?, meta?, progress?, targets?}]}], note?}`. Items are Issues; `color` is one of the nine Board colors; `badge` is short text (story points), `kind` a short class (tracker), `progress` 0-100, `targets` the column values the Issue may move to (a drawing hint only: the Server decides). `collapsed` draws a column folded until the user opens it.
   - `series`: `{title, x: [labels], series: [{name, values: [numbers], style: line|area|bar}], note?}`. One chart is one `series`; stacked `area` is cumulative flow, `bar` is velocity, `line` is burndown and burn up.
3. **Drawing is the core's job and has no dependency.** ratatui blocks and Braille for lines; no image protocol, no new crate unless the Braille canvas of ratatui is not enough. A terminal without color shows the same data with letters.
4. **Scopes and Moves.** An extension may also declare `scopes`: `{name, title, list_command, filter, move?}`. `list_command` is a read command returning `[{value, label, hint?}]`; `filter` is the Server filter that selects the Issues of one choice (`f[]`). The user picks a Scope in the Project context; it narrows the Issue list and is the parameter of every Screen (`scope: true`), so the core knows no word like "sprint". A Board may declare `move: {command}` (columns carry an opaque `value`); a Scope may declare `move: {command}`. A move command is `access: write`, takes `{id, value}` and is the only write a Screen can cause. A Board move declared `ordered` also takes `order`: the ids of the target column as dropped, so cards can be reordered within a column; the core only sends the list, the extension decides what an order is (Agile positions).
5. **Profiles.** Screens are read under `readonly`; a Move runs under `developer`, the same rights as the TUI's own edits (this relaxes the rule that every extension write needs `operator`: a non-destructive command declared as a `move` is `developer` material, in the CLI too; every other extension write still needs `operator`); `REDMINE_TUI_PROFILE` overrides, as in the CLI. A Move runs without a confirmation: dragging a card or choosing from a list is the confirmation, and a mistaken move is moved back the same way. It is never retried after an unanswered request and a card changes column only when the command reports `verified` from a re-read (ADR-0012); then the Screen is reloaded behind what is drawn. A Server Refusal is shown with its reason.
6. **Loading.** A Screen loads in a background thread with a "Loading" line; `Esc` cancels, `r` refreshes, nothing is cached between runs.
7. **Hidden when unusable** ([ADR-0006](./0006-hide-extension-data-when-unusable.md)): a screen is listed only when its extension is registered and its command answered; a Refusal from the Server is shown with the Server's reason.
8. **Computed series are labelled.** Burndown, burn up, velocity and cumulative flow are computed by the extension from `agile.timeline` (status changes, sprint entries, story points). They can differ from the plugin's own charts: the screen's `note` says so, and the extension's `caveats` carry the method.
9. **The TUI calls the same code as the CLI.** The TUI gets a thin path into `session::run_paged` for `ext` requests (the shared operations layer, ADR-0008) under the profiles of 5; it does not spawn the binary and does not read extension files itself.

## Alternatives rejected

- Draw boards and charts in `src/` as built-in Agile screens: breaks "the core knows no extension by name", and every other plugin would ask for the same.
- Parse the plugin's HTML or chart script: brittle, not a documented API.
- Images in the terminal (sixel, kitty): not portable inside Herdr panes.
- A general `params` with a `choices_command` per Screen: not needed while every Screen takes a Scope; add it with the first Screen that does not.
- Let the extension draw ANSI text itself: no mouse, no resize, no theme.

## Consequences

- A protocol change: `screens` in `commands`, a result shape per `kind`, a version bump of the declaration (protocol stays 1; unknown keys are ignored by old hosts).
- The extension must be fast: a screen runs one or a few `ext` calls on opening and on refresh; paging and a time budget are the extension's job (`agile.timeline` is paged).
- Cumulative flow and burndown need a defined method (which status counts as done, how scope change is shown); that goes to the extension's README, not here.

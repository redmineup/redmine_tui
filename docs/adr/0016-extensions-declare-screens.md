# Extensions declare screens; the TUI draws them

Status: proposed (not built). Follows [ADR-0013](./0013-extension-protocol.md).

## Context

The `agile` extension gives agents sprints, story points, color and issue history. A person wants the same in the TUI: an Agile board, and charts (burndown, burn up, velocity, cumulative flow). Two rules stand in the way: the core knows no extension by name (ADR-0013), and the TUI does not use the CLI operation layer or `ext` yet.

The Agile plugin has no JSON for boards or charts (they are rendered on its pages), so every number has to be computed from what REST gives: sprints, `agile.card` and `agile.timeline`.

## Decision

1. **The extension declares screens, the core draws them.** In its `commands` answer an extension may add `screens`: each has a `name`, a `title`, a `command` (a read command of the same extension that returns the data) and a `kind`. The core never learns the word "agile".
2. **Two kinds only, both generic.**
   - `board`: `{columns: [{title, items: [{id, title, badge?, color?, meta?}]}]}`. Items are Issues; `color` is one of the nine Board colors; `badge` is short text (story points).
   - `series`: `{title, x: [labels], series: [{name, values: [numbers], style: line|area|bar}], note?}`. One chart is one `series`; stacked `area` is cumulative flow, `bar` is velocity, `line` is burndown and burn up.
3. **Drawing is the core's job and has no dependency.** ratatui blocks and Braille for lines; no image protocol, no new crate unless the Braille canvas of ratatui is not enough. A terminal without color shows the same data with letters.
4. **Reads only.** A screen command is `access: read`; the TUI never writes through a screen in the first version. Moving a card is a later ADR.
5. **Hidden when unusable** ([ADR-0006](./0006-hide-extension-data-when-unusable.md)): a screen is listed only when its extension is registered and its command answered; a Refusal from the Server is shown with the Server's reason.
6. **Computed series are labelled.** Burndown, burn up, velocity and cumulative flow are computed by the extension from `agile.timeline` (status changes, sprint entries, story points). They can differ from the plugin's own charts: the screen's `note` says so, and the extension's `caveats` carry the method.
7. **The TUI calls the same code as the CLI.** The TUI gets a thin path into `session::run_paged` for `ext` requests (the shared operations layer, ADR-0008) under the `readonly` profile; it does not spawn the binary and does not read extension files itself.

## Alternatives rejected

- Draw boards and charts in `src/` as built-in Agile screens: breaks "the core knows no extension by name", and every other plugin would ask for the same.
- Parse the plugin's HTML or chart script: brittle, not a documented API.
- Images in the terminal (sixel, kitty): not portable inside Herdr panes.
- Let the extension draw ANSI text itself: no mouse, no resize, no theme.

## Consequences

- A protocol change: `screens` in `commands`, a result shape per `kind`, a version bump of the declaration (protocol stays 1; unknown keys are ignored by old hosts).
- The extension must be fast: a screen runs one or a few `ext` calls on opening and on refresh; paging and a time budget are the extension's job (`agile.timeline` is paged).
- Cumulative flow and burndown need a defined method (which status counts as done, how scope change is shown); that goes to the extension's README, not here.

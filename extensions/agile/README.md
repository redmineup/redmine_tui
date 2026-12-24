# agile extension

Agile plugin (RedmineUP): sprints, the Agile data of an issue (story points, sprint, color) and the history of issues. Register by absolute path (the Board and a card move read every card, so give a large sprint more than the default 10 s):

```sh
redmine_tui --profile operator ext register agile "$PWD/extensions/agile/agile" --timeout-ms 60000
redmine_tui commands --resource agile
redmine_tui ext run agile.card --args '{"issue_id":46660}'
```

The inputs are JSON (`--args`). Story points, sprint and color are not in `issue get`: read them with `agile.card`.

| Command | Access | What it does | Caveats |
|---|---|---|---|
| `agile.sprints` | read | Sprints of a project (`project` is an id, identifier or exact name), filter by `name`, `status`, `from`, `to`, `include_shared` | Names and descriptions are Untrusted content |
| `agile.sprint` | read | One sprint; with `issues:true` its issues, story points, done ratio and hours | Hours need the right to view time entries |
| `agile.sprint_create`, `sprint_update` | write | Create (name, `start_date`, `end_date` required) or change a sprint; `status` open, active or closed, `sharing` none, descendants, hierarchy, tree or system | Needs `manage_sprints`; `verified` from a re-read; closing a sprint is refused while it has open issues (close or move them first) |
| `agile.sprint_delete` | write, destructive | Delete a sprint | The Server refuses one that still has issues; `verified` when the re-read is `not_found` |
| `agile.card` | read | Story points, sprint, color and position of an issue | Color is null when the Server has issue colors off |
| `agile.card_set` | write | `story_points` (0 or more) or `clear_story_points`, `sprint_id` (0 takes the issue out of its sprint), `color` | A color can be set, not cleared; the sprint must be shared with the project; read `verified` and `mismatched` |
| `agile.timeline` | read | History of issues by `issues` (ids) or `sprint`: status, assignee, sprint, estimates, dates as events, or with `durations:true` the seconds per status and assignee | Times are UTC; page with `limit`/`offset`; names in `refs` are Untrusted content |

`agile.timeline` is the plugin's `get_issues_timeline` tool. Default sections: events `initial,events,final,refs`, durations `span,in_status,transitions,refs`; `include` takes any of `initial, events, final, refs, span, in_status, by_assignee, in_status_by_assignee, transitions, sprint_enters`.

| `agile.sprint_scope` | read | The sprints of a project as the choices of the **Scope** (`value`, `label`, `hint`) | Active first, then open, then closed; shared sprints included; labels are Untrusted content |
| `agile.move_status`, `agile.move_sprint` | write | Move an issue (`id`, `value`) to a status or to a sprint: the **Move** of the board columns and of the Scope | `verified` from a re-read; the Server's workflow decides and its refusal is shown; `agile.move_status` with `order` saves the column's order as Agile positions (0, 1, 2…, only the changed ones, one `PUT` each, needs `edit_issues`); allowed under `developer` because they are declared moves |
| `agile.board`, `agile.burndown`, `agile.burnup`, `agile.cumulative_flow`, `agile.velocity` | read | **Screens** (ADR-0016): data for the TUI to draw, called with `project` and `scope` (a sprint id) | Computed here, see below |

## Screens

The plugin has no JSON for its boards and charts, so these are computed from what REST gives: the sprint, `/issue_statuses.json` and `agile.timeline` (`fields[status_id]=all`, `fields[story_points]=all`, the sprint as `agile_sprint_id` values, all pages).

* **Board**: cards are the issues the sprint has now (`/issues.json` with the `agile_sprints` filter, closed ones included), ordered by their Agile position, in the column of their status. Columns are, in the Server's order, only the statuses these cards have or may move to; core Redmine has no REST for a project's workflow, so they are read from `allowed_statuses` of one card per tracker and status (a sprint with no cards shows all open statuses). Closed statuses start folded. `color` and story points come from `agile_data` (one read per card; null when issue colors are off), `kind` is the tracker, `targets` the card's allowed statuses. The plugin's own board can also narrow columns by its saved query, which REST does not give.
* **Per day**: one point per UTC calendar day from the sprint's start date to its end date or today, whichever is earlier; the state of an issue at the end of a day is its `initial` state plus the events up to that day. Weekends are not skipped. An issue counts only on the days it was in the sprint (`sprint_member` entered/left), so scope changes show as scope.
* **Unit**: story points, taken from the issue history at that day; when no issue of the sprint has points, issues are counted (the `note` says which).
* **Done** is a status the Server marks closed (`is_closed`), not a status named "Done".
* **Burndown**: remaining = scope not done; the ideal line goes straight from the first day's remaining to 0 on the end date. **Burn up**: done and scope. **Cumulative flow**: points per status (statuses never used are left out).
* **Velocity**: the chosen sprint only, per day: points Added (scope that appeared), Burned and, when any, Reverted (work that stopped being done), with per-working-day averages in the `note` (weekends are not counted in a sprint of up to 31 days). Partial work counts by `done_ratio` when the unit is story points. The plugin counts from the sprint's activation, which REST does not give, and draws trendlines; this does neither.
* The numbers can differ from the plugin's own charts (they use created/closed dates of issues and their own periods); each Screen's `note` says so.

**Not compared yet:** the numbers have not been compared with the plugin's own charts on a real sprint; see the handoff spec.

**Declared host access** (`REST` in the executable): the sprint endpoints of one project (a body of only the seven sprint fields), `GET /issues/:id/agile_data.json`, `PUT /issues/:id.json` with only `issue.agile_data_attributes.story_points`, `issue.agile_data_attributes.agile_sprint_id`, `issue.agile_data_attributes.position` and `issue.agile_color_attributes.color`, `GET /issues/:id.json` and `GET /issue_statuses.json` (the Moves re-read and the columns), `GET /issues.json` with a sprint filter only (the Board's cards), `issue.status_id` on the same `PUT` (the status Move), and `GET /agile/issues_timeline.json`. A project identifier is resolved with the core's `project get` (a brokered read).

Tests: `tests/ext_agile.rs`; the mock Server is `scripts/stand/mock_redmine.py` (`MOCK_NO_AGILE=1` is the plugin absent).

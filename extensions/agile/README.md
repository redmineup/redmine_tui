# agile extension

Agile plugin (RedmineUP): sprints, the Agile data of an issue (story points, sprint, color) and the history of issues. Register by absolute path:

```sh
redmine_tui --profile operator ext register agile "$PWD/extensions/agile/agile"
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

**What is not here.** The plugin has no JSON for boards and charts (burndown, velocity, burn up, cumulative flow): they are rendered on its own pages, so this extension has nothing to read them from. They would have to be computed from `agile.timeline`.

**Declared host access** (`REST` in the executable): the sprint endpoints of one project (a body of only the seven sprint fields), `GET /issues/:id/agile_data.json`, `PUT /issues/:id.json` with only `issue.agile_data_attributes.story_points`, `issue.agile_data_attributes.agile_sprint_id` and `issue.agile_color_attributes.color`, and `GET /agile/issues_timeline.json`. A project identifier is resolved with the core's `project get` (a brokered read).

Tests: `tests/ext_agile.rs`; the mock Server is `scripts/stand/mock_redmine.py` (`MOCK_NO_AGILE=1` is the plugin absent).

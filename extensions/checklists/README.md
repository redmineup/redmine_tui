# checklists extension

Checklists plugin: the checklist items of an issue. Register by absolute path:

```sh
redmine_tui --profile operator ext register checklists "$PWD/extensions/checklists/checklists"
redmine_tui ext run checklists.list --args '{"issue_id":40}'
```

| Command | Access | What it does | Caveats |
|---|---|---|---|
| `checklists.list` | read | Items by position, sections marked (`kind`), `progress` | Item text is Untrusted content |
| `checklists.done`, `undone` | write | Set `is_done` only | Server needs `edit_checklists`; the plugin's `/done` action is not reachable over REST |
| `checklists.add`, `update` | write | Append an item; change an item's `subject` | `verified` from a re-read; no position or section control |
| `checklists.delete` | write, destructive | Delete an item | `verified` when the re-read is `not_found` |

**Declared host access:** the checklist endpoints of an issue and an item, with only `checklist.subject` and `checklist.is_done` in a body.

Tests: `tests/ext_checklists.rs`.

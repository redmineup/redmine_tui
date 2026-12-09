# tags extension

Tags plugin (`redmineup_tags`): the tag dictionary and the tags of an issue. Register by absolute path:

```sh
redmine_tui --profile operator ext register tags "$PWD/extensions/tags/tags"
redmine_tui commands --resource tags
```

| Command | Access | What it does | Caveats |
|---|---|---|---|
| `tags.list`, `tags.get` | read | Tags with usage counts; one tag | Administrator, except `list` with a `kind` |
| `tags.find` | read | Issues carrying any of the given tags, any status (`issue_tags` filter) | Needs the Tags plugin; subjects are Untrusted content |
| `tags.set` | write | Replace (`tag_list`, `none` clears), add (`add_tag_list`) or remove (`remove_tag_list`) the tags of one issue | See below |
| `tags.create`, `tags.rename` | write | Create a tag; change name and/or color | Administrator; `verified` from a re-read |
| `tags.delete` | write, destructive | Delete a tag everywhere | Administrator; `verified` when the re-read is `not_found` |

**Tags on an issue.** The plugin accepts `tag_list`, `add_tag_list` and `remove_tag_list` in the issue params but keeps tags out of the issue JSON, so `issue get` cannot show them. `tags.set` checks its write through the `issue_tags` filter of `/issues.json`: one request per tag (issue id, any status) plus a control request. `verified:true` means every added or replacing tag was found on the issue and every removed one is gone (`tag_list: none` is checked as "no tags"). `tag_list` cannot see an old extra tag it should have removed. A Server that ignores the filter (no plugin) gives `verified:"unknown"`, never `true`. A new tag name needs the right to create tags. To create an issue with tags, create it, then `tags.set`.

**Declared host access** (`REST` in the executable): the tag endpoints; `GET /issues.json` with only the `issue_id`, `status_id` and `issue_tags` filters; `PUT /issues/:id.json` with only `issue.tag_list[]`, `issue.add_tag_list[]` and `issue.remove_tag_list[]`.

Tests: `tests/ext_tags.rs`; the mock Server is `scripts/stand/mock_redmine.py` (`MOCK_NO_TAGS=1` is the plugin absent).
